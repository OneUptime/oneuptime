//! The sandbox's axios answers as VMRunner's does. VMHttpBridge's axios keeps
//! the default `validateStatus` (a function cannot cross into the host), so a
//! status outside 2xx rejects with the AxiosError VMRunner's shim rebuilds,
//! unless the script gives a falsy `validateStatus`; every response carries
//! the config the request ran under and an opaque request; its headers are
//! merged as Node's http module merges them, and its body decoded as the
//! shim decodes it. Every expectation here is what VMRunner answered.

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner, MAX_HTTP_REQUEST_BYTES, MAX_HTTP_RESPONSE_BYTES,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use url::Url;

/// Answers every request with one status, header lines and body, and keeps
/// what it was asked.
#[derive(Debug)]
struct Answering {
    status: u16,
    status_text: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    asked: Mutex<Vec<HttpBridgeRequest>>,
}

impl Answering {
    /// A JSON response of `data`.
    fn new(status: u16, status_text: &'static str, data: Value) -> Arc<Self> {
        Self::raw(
            status,
            status_text,
            &[("content-type", "application/json")],
            data.to_string().into_bytes(),
        )
    }

    fn raw(
        status: u16,
        status_text: &'static str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Arc<Self> {
        Arc::new(Self {
            status,
            status_text,
            headers: headers
                .iter()
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
            body,
            asked: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl HttpBridge for Answering {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        self.asked.lock().push(request);
        Ok(HttpBridgeResponse {
            status: self.status,
            status_text: self.status_text.to_string(),
            headers: self.headers.clone(),
            body: self.body.clone(),
            body_failure: None,
        })
    }
}

/// Answers each request with the status and body bytes its URL names
/// (`?status=503&hex=68656c6c6f`), as the server VMRunner was run against.
#[derive(Debug)]
struct Echoing;

#[async_trait]
impl HttpBridge for Echoing {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        let url = Url::parse(&request.url).map_err(|e| SandboxError::HttpError(e.to_string()))?;
        let param = |name: &str| {
            url.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        let status = param("status").map_or(Ok(200), |status| status.parse());
        let body = hex::decode(param("hex").unwrap_or_default());
        match (status, body) {
            (Ok(status), Ok(body)) => Ok(HttpBridgeResponse {
                status,
                status_text: String::new(),
                headers: vec![(
                    "content-type".to_string(),
                    "application/octet-stream".to_string(),
                )],
                body,
                body_failure: None,
            }),
            _ => Err(SandboxError::HttpError(format!("bad URL {url}"))),
        }
    }
}

async fn run(code: &str, bridge: &Arc<Answering>) -> SandboxResult {
    run_with(code, Arc::clone(bridge) as Arc<dyn HttpBridge>).await
}

async fn run_with(code: &str, bridge: Arc<dyn HttpBridge>) -> SandboxResult {
    SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                http_bridge: Some(bridge),
                ..SandboxOptions::default()
            },
        )
        .await
}

const MONITOR: &str = "
    try {
        await axios.get('https://status.example.com/health');
        return { up: true };
    } catch (error) {
        return { up: false };
    }";

#[tokio::test]
async fn a_monitor_that_catches_a_failed_request_sees_a_500_as_down() {
    let down = run(
        MONITOR,
        &Answering::new(500, "Internal Server Error", json!("x")),
    )
    .await;
    assert_eq!(down.script_error, None, "{down:?}");
    assert_eq!(down.return_value, json!({ "up": false }));

    let up = run(MONITOR, &Answering::new(200, "OK", json!({ "ok": true }))).await;
    assert_eq!(up.return_value, json!({ "up": true }));
}

#[tokio::test]
async fn a_refused_status_rejects_with_the_axios_error_vmrunner_rebuilds() {
    let bridge = Answering::new(500, "Internal Server Error", json!({ "error": "boom" }));
    let caught = run(
        "try {
             await axios.get('https://status.example.com/health?x=1', { params: { verbose: 1 } });
             return 'resolved';
         } catch (e) {
             return {
                 name: e.name, message: e.message, code: e.code, status: e.status,
                 isAxiosError: e.isAxiosError, recognised: axios.isAxiosError(e),
                 config: e.config, request: e.request, response: e.response,
             };
         }",
        &bridge,
    )
    .await;
    assert_eq!(caught.script_error, None, "{caught:?}");
    let config = json!({
        "method": "get",
        "url": "https://status.example.com/health?x=1",
        "maxContentLength": MAX_HTTP_RESPONSE_BYTES,
        "maxBodyLength": MAX_HTTP_REQUEST_BYTES,
    });
    let request = json!({ "__oneuptimeOpaqueRequest": true });
    assert_eq!(
        caught.return_value,
        json!({
            "name": "AxiosError",
            "message": "Request failed with status code 500",
            "code": "ERR_BAD_RESPONSE",
            "status": 500,
            "isAxiosError": true,
            "recognised": true,
            "config": config,
            "request": request,
            "response": {
                "status": 500,
                "statusText": "Internal Server Error",
                "headers": { "content-type": "application/json" },
                "config": config,
                "request": request,
                "data": { "error": "boom" },
            },
        })
    );
    // The request was made (with its params) before its status was judged.
    assert_eq!(
        bridge
            .asked
            .lock()
            .iter()
            .map(|asked| asked.url.clone())
            .collect::<Vec<_>>(),
        ["https://status.example.com/health?x=1&verbose=1"]
    );

    let uncaught = run(
        "await axios.get('https://status.example.com/'); return 'resolved';",
        &bridge,
    )
    .await;
    assert_eq!(
        uncaught.script_error.as_deref(),
        Some("Request failed with status code 500")
    );
    assert_eq!(uncaught.return_value, json!(null));
}

#[tokio::test]
async fn only_a_2xx_status_resolves_and_a_4xx_is_a_bad_request() {
    let code = "try {
                    const r = await axios.get('https://api.example.com/');
                    return ['resolved', r.status];
                } catch (e) {
                    return [e.code, e.response.status];
                }";
    for (status, expected) in [
        (200, json!(["resolved", 200])),
        (204, json!(["resolved", 204])),
        (299, json!(["resolved", 299])),
        (302, json!(["ERR_BAD_RESPONSE", 302])),
        (304, json!(["ERR_BAD_RESPONSE", 304])),
        (400, json!(["ERR_BAD_REQUEST", 400])),
        (404, json!(["ERR_BAD_REQUEST", 404])),
        (499, json!(["ERR_BAD_REQUEST", 499])),
        (503, json!(["ERR_BAD_RESPONSE", 503])),
    ] {
        let result = run(code, &Answering::new(status, "", json!(""))).await;
        assert_eq!(result.script_error, None, "{status}: {result:?}");
        assert_eq!(result.return_value, expected, "{status}");
    }
}

#[tokio::test]
async fn a_falsy_validate_status_accepts_every_status() {
    let bridge = Answering::new(500, "Internal Server Error", json!("down"));
    for falsy in ["null", "false", "0", "''"] {
        let result = run(
            &format!(
                "const r = await axios.get('https://api.example.com/', {{ validateStatus: {falsy} }});
                 return [r.status, r.data];"
            ),
            &bridge,
        )
        .await;
        assert_eq!(result.script_error, None, "{falsy}: {result:?}");
        assert_eq!(result.return_value, json!([500, "down"]), "{falsy}");
    }
    // Left undefined, it is axios's default.
    let undefined = run(
        "await axios.get('https://api.example.com/', { validateStatus: undefined });",
        &bridge,
    )
    .await;
    assert_eq!(
        undefined.script_error.as_deref(),
        Some("Request failed with status code 500")
    );

    // axios calls a truthy one, which fails when it is no function. (There
    // VMRunner's host process dies of the TypeError instead.)
    for truthy in ["true", "1", "'yes'", "[]", "{}"] {
        let result = run(
            &format!(
                "try {{
                     await axios.get('https://api.example.com/', {{ validateStatus: {truthy} }});
                 }} catch (e) {{
                     return [e.name, e.message];
                 }}"
            ),
            &bridge,
        )
        .await;
        assert_eq!(
            result.return_value,
            json!(["TypeError", "validateStatus is not a function"]),
            "{truthy}"
        );
    }
}

#[tokio::test]
async fn max_redirects_is_forced_to_zero_rather_than_refused() {
    let bridge = Answering::new(302, "Found", json!("moved"));
    let followed = run(
        "const r = await axios.get('https://api.example.com/old', { maxRedirects: 5, validateStatus: null });
         return r.status;",
        &bridge,
    )
    .await;
    assert_eq!(followed.script_error, None, "{followed:?}");
    assert_eq!(followed.return_value, json!(302));

    let refused = run(
        "await axios.get('https://api.example.com/old', { maxRedirects: 5 });",
        &bridge,
    )
    .await;
    assert_eq!(
        refused.script_error.as_deref(),
        Some("Request failed with status code 302")
    );
}

#[tokio::test]
async fn a_response_carries_the_config_its_request_ran_under() -> Result<(), String> {
    let bridge = Answering::new(201, "Created", json!({ "id": 7 }));
    let result = run(
        "const r = await axios({
             method: 'POST', url: 'HTTPS://API.Example.com/v1/items', data: { a: 1 },
             responseType: 'json', responseEncoding: 'utf8',
             maxContentLength: 2048.9, maxBodyLength: -1,
         });
         return { status: r.status, data: r.data, config: r.config, request: r.request };",
        &bridge,
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!({
            "status": 201,
            "data": { "id": 7 },
            "config": {
                "method": "post",
                "url": "https://api.example.com/v1/items",
                "maxContentLength": 2048,
                "maxBodyLength": MAX_HTTP_REQUEST_BYTES,
                "responseType": "json",
                "responseEncoding": "utf8",
            },
            "request": { "__oneuptimeOpaqueRequest": true },
        })
    );
    // The response may be no longer than the script's maxContentLength.
    let asked = bridge.asked.lock();
    let request = asked.first().ok_or("the bridge was not asked")?;
    assert_eq!(request.max_response_bytes, 2048);
    assert_eq!(request.method, "POST");
    Ok(())
}

#[tokio::test]
async fn a_body_over_max_body_length_is_never_sent() {
    let bridge = Answering::new(200, "OK", json!("ok"));
    let result = run(
        "await axios.post('https://api.example.com/', { a: 1 }, { maxBodyLength: 2 });",
        &bridge,
    )
    .await;
    assert_eq!(
        result.script_error.as_deref(),
        Some("Request body larger than maxBodyLength limit")
    );
    assert!(bridge.asked.lock().is_empty());
}

#[tokio::test]
async fn is_axios_error_recognises_what_vmrunners_shim_does() {
    let result = run(
        "return [
             axios.isAxiosError({ isAxiosError: true }),
             axios.isAxiosError({ isAxiosError: 'yes' }),
             axios.isAxiosError(new Error('x')),
             axios.isAxiosError(null),
             axios.isAxiosError(),
         ];",
        &Answering::new(200, "OK", json!("")),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([true, false, false, false, false])
    );
}

#[tokio::test]
async fn response_headers_are_merged_as_nodes_http_module_merges_them() {
    let bridge = Answering::raw(
        200,
        "OK",
        &[
            ("set-cookie", "a=1; Path=/"),
            ("x-multi", "one"),
            ("content-type", "text/plain"),
            ("set-cookie", "b=2; Path=/"),
            ("x-multi", "two"),
            ("content-type", "application/json"),
            ("cookie", "c=1"),
            ("cookie", "d=2"),
            ("etag", "\"e1\""),
            ("etag", "\"e2\""),
            ("vary", "accept"),
            ("vary", "origin"),
        ],
        b"ok".to_vec(),
    );
    let result = run(
        "const h = (await axios.get('https://api.example.com/')).headers;
         return { sc: h['set-cookie'], xm: h['x-multi'], ct: h['content-type'],
                  ck: h['cookie'], et: h['etag'], va: h['vary'] };",
        &bridge,
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!({
            "sc": ["a=1; Path=/", "b=2; Path=/"],
            "xm": "one, two",
            "ct": "text/plain",
            "ck": "c=1; d=2",
            "et": "\"e1\"",
            "va": "accept, origin",
        })
    );
}

#[tokio::test]
async fn the_body_reads_as_its_response_type_and_encoding_ask() {
    let result = run_with(
        "const get = async (hex, config) => {
             try {
                 const r = await axios.get('https://api.example.com/bytes?hex=' + hex, config);
                 return [typeof r.data, r.data];
             } catch (e) {
                 return ['error', e.name, e.message, e.code, e.isAxiosError, e.status,
                         e.response && Object.keys(e.response), e.response && e.response.data];
             }
         };
         return [
             await get('efbbbf7b2261223a317d'),
             await get('efbbbf7b2261223a317d', { responseEncoding: 'utf8' }),
             await get('efbbbf7b2261223a317d', { responseEncoding: 'UTF8' }),
             await get('61e282412cc3'),
             await get('e9ff41', { responseEncoding: 'latin1' }),
             await get('e9ff41', { responseEncoding: 'ascii' }),
             await get('6100e9003dd800de41', { responseEncoding: 'utf16le' }),
             await get('68656c6c6f', { responseEncoding: 'base64' }),
             await get('fbff', { responseEncoding: 'base64url' }),
             await get('fbff', { responseEncoding: 'hex' }),
             await get('fbff', { responseEncoding: 'klingon' }),
             await get('7b2261223a317d', { responseType: 'text' }),
             await get('7b2261223a317d', { responseType: 'json' }),
             await get('68656c6c6f', { responseType: 'json' }),
             await get('68656c6c6f', { responseType: 'json', transitional: { silentJSONParsing: false } }),
             await get('7b2261223a317d', { transitional: { forcedJSONParsing: false } }),
             await get('7b2261223a317d', { responseType: 'blob' }),
             await get('7b2261223a317d', { responseType: '' }),
             await get('', {}),
             await get('5b315d', { responseEncoding: '' }),
         ];",
        Arc::new(Echoing),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let keys = json!(["status", "statusText", "headers", "config", "request"]);
    assert_eq!(
        result.return_value,
        json!([
            ["object", { "a": 1 }],
            ["object", { "a": 1 }],
            // Only an encoding of exactly 'utf8' (or none) drops the mark.
            ["string", "\u{feff}{\"a\":1}"],
            // Each byte of what is not UTF-8 is a U+FFFD of its own.
            ["string", "a\u{fffd}\u{fffd}A,\u{fffd}"],
            ["string", "éÿA"],
            ["string", "i\u{7f}A"],
            ["string", "aé😀"],
            ["string", "aGVsbG8="],
            ["string", "-_8"],
            ["string", "fbff"],
            ["error", "TypeError", "Unknown encoding: klingon", null, true, 200, keys, null],
            ["string", "{\"a\":1}"],
            ["object", { "a": 1 }],
            ["string", "hello"],
            [
                "error",
                "SyntaxError",
                "Unexpected token 'h', \"hello\" is not valid JSON",
                "ERR_BAD_RESPONSE",
                true,
                200,
                ["status", "statusText", "headers", "config", "request", "data"],
                "hello"
            ],
            ["string", "{\"a\":1}"],
            ["string", "{\"a\":1}"],
            ["object", { "a": 1 }],
            ["string", ""],
            ["object", [1]],
        ])
    );
}

#[tokio::test]
async fn an_arraybuffer_response_is_its_bytes() {
    let result = run_with(
        "const r = await axios.get('https://api.example.com/bytes?hex=00ff41', { responseType: 'arraybuffer' });
         return [typeof r.data, r.data.length, r.data[0], r.data[1], r.data[2], r.config.responseType];",
        Arc::new(Echoing),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!(["object", 3, 0, 255, 65, "arraybuffer"])
    );
}

/// The data of an `arraybuffer` response is a Uint8Array in VMRunner: its
/// elements are the bytes, it prints them as a list and writes them out as
/// an object of index to byte, whatever `toString` is asked for. There is no
/// `Buffer` to make one of. Every answer is VMRunner's.
#[tokio::test]
async fn arraybuffer_data_is_a_uint8array_as_vmrunner_hands_it_over() {
    let result = run_with(
        "const r = await axios.get('https://api.example.com/bytes?hex=414243', { responseType: 'arraybuffer' });
         const e = await axios.get('https://api.example.com/bytes?hex=', { responseType: 'arraybuffer' });
         const d = r.data;
         console.log(d);
         let buffer;
         try { Buffer.from('a'); } catch (error) { buffer = [error.name, error.message]; }
         return [typeof d, d.length, d.toString(), d.toString('hex'), JSON.stringify(d), String(d), `${d}`,
                 Array.from(d), Object.keys(d), Object.values(d), d == '65,66,67', d + '', e.data.length,
                 String(e.data), JSON.stringify(e.data), d, typeof Buffer, buffer];",
        Arc::new(Echoing),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            "object",
            3,
            "65,66,67",
            "65,66,67",
            "{\"0\":65,\"1\":66,\"2\":67}",
            "65,66,67",
            "65,66,67",
            [65, 66, 67],
            ["0", "1", "2"],
            [65, 66, 67],
            true,
            "65,66,67",
            0,
            "",
            "{}",
            { "0": 65, "1": 66, "2": 67 },
            "undefined",
            ["ReferenceError", "Buffer is not defined"]
        ])
    );
    assert_eq!(result.log_messages, ["{\"0\":65,\"1\":66,\"2\":67}"]);

    // Indented, as any object is.
    let result = run_with(
        "const r = await axios.get('https://api.example.com/bytes?hex=4142', { responseType: 'arraybuffer' });
         const e = await axios.get('https://api.example.com/bytes?hex=', { responseType: 'arraybuffer' });
         return [JSON.stringify(r.data, null, 1), JSON.stringify({ d: r.data, e: e.data }, null, '--')];",
        Arc::new(Echoing),
    )
    .await;
    assert_eq!(
        result.return_value,
        json!([
            "{\n \"0\": 65,\n \"1\": 66\n}",
            "{\n--\"d\": {\n----\"0\": 65,\n----\"1\": 66\n--},\n--\"e\": {}\n}"
        ])
    );
}

/// A body goes out as VMRunner's axios sends it: a string as it is, an
/// object or an array as JSON, a number or a boolean not at all; post, put
/// and patch say they send a form unless the data is JSON or the script
/// names its type, and any other call sends its config's `data`. Every
/// answer is VMRunner's, against a server that echoes what it got.
#[tokio::test]
async fn a_body_is_sent_as_vmrunners_axios_sends_it() {
    let result = run_with(
        "const out = [];
         const show = async (label, f) => {
           try { const r = await f(); out.push([label, r.data.body || '', r.data.headers['content-type'] || null]); }
           catch (e) { out.push([label, e.message]); }
         };
         const url = 'https://api.example.com/echo';
         await show('post text', () => axios.post(url, 'plain text'));
         await show('post typed', () => axios.post(url, { a: 1 }, { headers: { 'Content-Type': 'text/plain' } }));
         await show('post json', () => axios.post(url, { a: 1 }));
         await show('put', () => axios.put(url, 'x'));
         await show('patch', () => axios.patch(url, 'y'));
         await show('post empty', () => axios.post(url, ''));
         await show('post number', () => axios.post(url, 5));
         await show('post boolean', () => axios.post(url, true));
         await show('post array', () => axios.post(url, [1, 2]));
         await show('post null', () => axios.post(url, null));
         await show('post none', () => axios.post(url));
         await show('request', () => axios.request({ url, method: 'post', data: 'z' }));
         await show('request put', () => axios.request({ url, method: 'PUT', data: 'q' }));
         await show('get data', () => axios.get(url, { data: 'g' }));
         await show('delete data', () => axios.delete(url, { data: 'x' }));
         await show('delete object', () => axios.delete(url, { data: { a: 1 } }));
         await show('get none', () => axios.get(url));
         await show('post lower', () => axios.post(url, 'w', { headers: { 'content-type': 'text/csv' } }));
         await show('post 0', () => axios.post(url, 0));
         await show('post false', () => axios.post(url, false));
         await show('post NaN', () => axios.post(url, NaN));
         await show('get data 0', () => axios.get(url, { data: 0 }));
         await show('get data false', () => axios.get(url, { data: false }));
         await show('get data 5', () => axios.get(url, { data: 5 }));
         await show('get data true', () => axios.get(url, { data: true }));
         await show('get data empty', () => axios.get(url, { data: '' }));
         await show('get data null', () => axios.get(url, { data: null }));
         await show('request post 0', () => axios.request({ url, method: 'post', data: 0 }));
         await show('request post false', () => axios.request({ url, method: 'post', data: false }));
         await show('request post 5', () => axios.request({ url, method: 'post', data: 5 }));
         await show('request post empty', () => axios.request({ url, method: 'post', data: '' }));
         await show('request post object', () => axios.request({ url, method: 'post', data: { a: 1 } }));
         await show('delete data 5', () => axios.delete(url, { data: 5 }));
         await show('post data in config', () => axios.post(url, undefined, { data: 'cfg' }));
         await show('post both', () => axios.post(url, 'arg', { data: 'cfg' }));
         return out;",
        Arc::new(EchoingRequest),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    let form = "application/x-www-form-urlencoded";
    let not_sent =
        "Data after transformation must be a string, an ArrayBuffer, a Buffer, or a Stream";
    assert_eq!(
        result.return_value,
        json!([
            ["post text", "plain text", form],
            ["post typed", "{\"a\":1}", "text/plain"],
            ["post json", "{\"a\":1}", "application/json"],
            ["put", "x", form],
            ["patch", "y", form],
            ["post empty", "", form],
            ["post number", not_sent],
            ["post boolean", not_sent],
            ["post array", "[1,2]", "application/json"],
            ["post null", "", form],
            ["post none", "", form],
            ["request", "z", form],
            ["request put", "q", form],
            ["get data", "g", null],
            ["delete data", "x", null],
            ["delete object", "{\"a\":1}", "application/json"],
            ["get none", "", null],
            ["post lower", "w", "text/csv"],
            ["post 0", "", form],
            ["post false", "", form],
            ["post NaN", "", form],
            ["get data 0", "", null],
            ["get data false", "", null],
            ["get data 5", not_sent],
            ["get data true", not_sent],
            ["get data empty", "", null],
            ["get data null", "", null],
            ["request post 0", "", form],
            ["request post false", "", form],
            ["request post 5", not_sent],
            ["request post empty", "", form],
            ["request post object", "{\"a\":1}", "application/json"],
            ["delete data 5", not_sent],
            ["post data in config", "", form],
            ["post both", "arg", form]
        ])
    );
}

/// What a script does with a Uint8Array of response data: takes it apart,
/// reads what it has not got, calls what it has not got, compares it with
/// itself and hashes it, and what JSON data holds. Every answer is VMRunner's.
#[tokio::test]
async fn response_data_is_used_as_in_vmrunner() {
    let result = run_with(
        "const r = await axios.get('https://api.example.com/bytes?hex=414243', { responseType: 'arraybuffer' });
         const d = r.data;
         const [a, b] = d;
         let call;
         try { d.foo(); } catch (e) { call = e.message; }
         const j = await axios.get('https://api.example.com/bytes?hex=5b6e756c6c2c747275652c66616c73655d');
         return [a, b, d.foo, d[-1], d['x'], d[null], d['1'], d === d, call,
                 crypto.createHash('sha256').update(d).digest('hex'), j.data];",
        Arc::new(Echoing),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            65,
            66,
            null,
            null,
            null,
            null,
            66,
            true,
            "d.foo is not a function",
            "b5d4045c3f466fa91fe2cc6abe79232a1a57cdf104f7a26e716e0a1e2789df78",
            [null, true, false]
        ])
    );
}

#[tokio::test]
async fn a_body_that_cannot_be_read_rejects_before_its_status_is_judged() {
    let caught = |config: &str| {
        format!(
            "try {{
                 await axios.get('https://api.example.com/bytes?status=503&hex=' + {config});
             }} catch (e) {{
                 return [e.name, e.message, e.code, e.status, e.response.data];
             }}"
        )
    };
    let cases = [
        (
            "'7b2261223a317d', { responseEncoding: 'klingon' }",
            json!(["TypeError", "Unknown encoding: klingon", null, 503, null]),
        ),
        (
            "'68656c6c6f', { responseType: 'json', transitional: { silentJSONParsing: false } }",
            json!([
                "SyntaxError",
                "Unexpected token 'h', \"hello\" is not valid JSON",
                "ERR_BAD_RESPONSE",
                503,
                "hello"
            ]),
        ),
        (
            "'7b2261223a317d'",
            json!([
                "AxiosError",
                "Request failed with status code 503",
                "ERR_BAD_RESPONSE",
                503,
                { "a": 1 }
            ]),
        ),
    ];
    for (config, expected) in cases {
        let result = run_with(&caught(config), Arc::new(Echoing)).await;
        assert_eq!(result.script_error, None, "{config}: {result:?}");
        assert_eq!(result.return_value, expected, "{config}");
    }

    let uncaught = run_with(
        "await axios.get('https://api.example.com/bytes?hex=fbff', { responseEncoding: 'Klingon' });",
        Arc::new(Echoing),
    )
    .await;
    assert_eq!(
        uncaught.script_error.as_deref(),
        Some("Unknown encoding: Klingon")
    );
}

#[tokio::test]
async fn a_json_body_is_read_within_the_memory_the_run_has_left() {
    // Under a megabyte of `0,` reads into tens of megabytes of values.
    let mut body = b"[".to_vec();
    body.extend(b"0,".repeat(400_000));
    body.extend(b"0]");
    let bridge: Arc<dyn HttpBridge> = Answering::raw(200, "OK", &[], body);
    let code = "return (await axios.get('https://api.example.com/')).data.length;";
    let result = SandboxRunner::new()
        .run_code(
            code,
            SandboxOptions {
                http_bridge: Some(Arc::clone(&bridge)),
                memory_limit_bytes: 4 * 1024 * 1024,
                ..SandboxOptions::default()
            },
        )
        .await;
    assert!(
        result
            .script_error
            .as_deref()
            .is_some_and(|error| error.starts_with("Script memory limit exceeded")),
        "{result:?}"
    );
    assert!(result.peak_memory_bytes <= 4 * 1024 * 1024, "{result:?}");

    let result = run_with(code, bridge).await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(result.return_value, json!(400_001));
}

/// Answers with what it was asked, as the Node probe's echo server does.
#[derive(Debug)]
struct EchoingRequest;

#[async_trait]
impl HttpBridge for EchoingRequest {
    async fn execute(
        &self,
        request: HttpBridgeRequest,
    ) -> Result<HttpBridgeResponse, SandboxError> {
        let url = Url::parse(&request.url).map_err(|e| SandboxError::HttpError(e.to_string()))?;
        let path = match url.query() {
            Some(query) => format!("{}?{query}", url.path()),
            None => url.path().to_string(),
        };
        let headers: serde_json::Map<String, Value> = request
            .headers
            .iter()
            .map(|(name, value)| (name.to_ascii_lowercase(), json!(value)))
            .collect();
        let body = request
            .body
            .map(|body| String::from_utf8_lossy(&body).into_owned());
        let echo = json!({
            "path": path,
            "method": request.method,
            "headers": headers,
            "body": body,
            "rejectUnauthorized": request.reject_unauthorized,
        });
        Ok(HttpBridgeResponse {
            status: 200,
            status_text: "OK".to_string(),
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: echo.to_string().into_bytes(),
            body_failure: None,
        })
    }
}

#[tokio::test]
async fn an_instance_merges_its_defaults_as_vmrunners_shim_does() {
    let result = SandboxRunner::new()
        .run_code(
            "const base = 'http://example.com';
             const c = axios.create({ baseURL: base, headers: { 'x-a': '1', 'x-o': 'base' }, params: { p: 'base' } });
             const r1 = await c.get('/one', { headers: { 'x-b': '2', 'x-o': 'call' } });
             const r2 = await c.post('/two', { n: 1 });
             const c2 = c.create({ headers: { 'x-c': '3' } });
             const r3 = await c2.request({ url: '/three', method: 'put' });
             const r4 = await c2('/four');
             const r5 = await axios(base + '/five', { method: 'delete' });
             const r6 = await axios(base + '/six');
             const r7 = await c2.delete('/seven', { params: { q: 1 } });
             let refused; try { axios.create({ headers: { x: () => 1 } }); } catch (e) { refused = [e.name, e.message]; }
             let inCall; try { await c.get('/x', { transformResponse: [() => 1] }); } catch (e) { inCall = e.message; }
             return [
               [r1.data.path, r1.data.method, r1.data.headers['x-a'], r1.data.headers['x-b'], r1.data.headers['x-o']],
               [r2.data.path, r2.data.method, r2.data.body, r2.data.headers['x-a'], r2.data.headers['x-o']],
               [r3.data.path, r3.data.method, r3.data.headers['x-a'], r3.data.headers['x-c']],
               [r4.data.path, r4.data.method, r4.data.headers['x-c']],
               [r5.data.path, r5.data.method, r5.data.headers['x-a'] === undefined],
               [r6.data.path, r6.data.method],
               [r7.data.path, r7.data.method],
               typeof c, typeof c2.get, c.isAxiosError({ isAxiosError: true }), refused, inCall,
             ];",
            SandboxOptions {
                http_bridge: Some(Arc::new(EchoingRequest)),
                ..SandboxOptions::default()
            },
        )
        .await;
    let found = |path: &str| {
        format!("Functions are not supported in axios config because of security. Found a function at \"{path}\". Please remove it or replace it with a plain value.")
    };
    assert_eq!(
        result.return_value,
        json!([
            ["/one?p=base", "GET", "1", "2", "call"],
            ["/two?p=base", "POST", "{\"n\":1}", "1", "base"],
            ["/three?p=base", "PUT", "1", "3"],
            ["/four?p=base", "GET", "3"],
            ["/five", "DELETE", true],
            ["/six", "GET"],
            ["/seven?q=1", "DELETE"],
            "function",
            "function",
            true,
            ["Error", found("defaults.headers.x")],
            found("config.transformResponse[0]"),
        ]),
        "{result:?}"
    );
}

/// Only an agent `https.Agent` made (or an object marked as one) says how
/// TLS is checked, and only `rejectUnauthorized: false` turns checking off.
/// VMRunner, asked against a server with a self-signed certificate, reached
/// it only for `agentFalse` and `handMade`. Where nothing is said (`null`), the
/// installation decides, as `tls.connect` did (#17957).
#[tokio::test]
async fn only_an_https_agent_turns_tls_checking_off() {
    let result = run_with(
        "const out = [];
         const agents = [
           ['none', undefined],
           ['agentFalse', new https.Agent({ rejectUnauthorized: false })],
           ['agentEmpty', new https.Agent({})],
           ['agentNone', new https.Agent()],
           ['agentZero', new https.Agent({ rejectUnauthorized: 0 })],
           ['plainFalse', { rejectUnauthorized: false }],
           ['handMade', { __agentType: '__https_agent__', options: { rejectUnauthorized: false } }],
           ['httpAgentFalse', new http.Agent({ rejectUnauthorized: false })],
           ['optionsOnly', { options: { rejectUnauthorized: false } }],
           ['agentStringFalse', new https.Agent({ rejectUnauthorized: 'false' })],
         ];
         for (const [name, httpsAgent] of agents) {
           const r = await axios.get('https://example.com/', { httpsAgent });
           out.push([name, r.data.rejectUnauthorized]);
         }
         return out;",
        Arc::new(EchoingRequest),
    )
    .await;
    assert_eq!(
        result.return_value,
        json!([
            ["none", null],
            ["agentFalse", false],
            ["agentEmpty", null],
            ["agentNone", null],
            ["agentZero", true],
            ["plainFalse", null],
            ["handMade", false],
            ["httpAgentFalse", null],
            ["optionsOnly", null],
            ["agentStringFalse", true]
        ]),
        "{result:?}"
    );
}

/// How a URL is joined to `baseURL`, which URLs axios takes as absolute,
/// and how params and header values of each type go out. Every answer is
/// VMRunner's, against a server that echoes the path it was asked for.
#[tokio::test]
async fn urls_params_and_header_values_go_out_as_in_vmrunner() {
    let result = run_with(
        "const base = 'http://example.com';
         const out = [];
         const show = async (label, f) => { try { const r = await f(); out.push([label, r.data.path]); } catch (e) { out.push([label, e.message]); } };
         await show('protocol relative', () => axios.get('//example.com/x', { baseURL: base }));
         await show('digit scheme', () => axios.get('1abc://x/y', { baseURL: base }));
         await show('empty scheme', () => axios.get('://x', { baseURL: base }));
         await show('empty url', () => axios.get('', { baseURL: base + '/base' }));
         await show('absolute', () => axios.get(base + '/abs', { baseURL: base + '/base' }));
         await show('not absolute allowed', () => axios.get(base + '/abs', { baseURL: base + '/base', allowAbsoluteUrls: false }));
         await show('params', () => axios.get(base + '/echo', { params: { a: true, b: null, c: 5, d: 'x y' } }));
         const h = await axios.get(base + '/echo', { headers: { 'x-a': true, 'x-b': null, 'x-d': 5, 'x-f': 'text' } });
         out.push(['headers', h.data.headers['x-a'] || null, h.data.headers['x-b'] || null, h.data.headers['x-d'] || null, h.data.headers['x-f'] || null]);
         return out;",
        Arc::new(EchoingRequest),
    )
    .await;
    assert_eq!(result.script_error, None, "{result:?}");
    assert_eq!(
        result.return_value,
        json!([
            [
                "protocol relative",
                "Request URL must be an absolute http or https URL."
            ],
            ["digit scheme", "/1abc://x/y"],
            ["empty scheme", "/://x"],
            ["empty url", "/base"],
            ["absolute", "/abs"],
            ["not absolute allowed", "/base/http://example.com/abs"],
            ["params", "/echo?a=true&c=5&d=x+y"],
            ["headers", "true", null, "5", "text"]
        ])
    );
}
