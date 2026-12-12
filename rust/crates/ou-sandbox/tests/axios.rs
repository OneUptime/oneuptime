//! The sandbox's axios answers as VMRunner's does. VMHttpBridge's axios keeps
//! the default `validateStatus` (a function cannot cross into the host), so a
//! status outside 2xx rejects with the AxiosError VMRunner's shim rebuilds,
//! unless the script gives a falsy `validateStatus`; and every response
//! carries the config the request ran under and an opaque request.

use async_trait::async_trait;
use ou_sandbox::{
    HttpBridge, HttpBridgeRequest, HttpBridgeResponse, SandboxError, SandboxOptions, SandboxResult,
    SandboxRunner, MAX_HTTP_REQUEST_BYTES, MAX_HTTP_RESPONSE_BYTES,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Answers every request with one status and body, and keeps what it was asked.
#[derive(Debug)]
struct Answering {
    status: u16,
    status_text: &'static str,
    data: Value,
    asked: Mutex<Vec<HttpBridgeRequest>>,
}

impl Answering {
    fn new(status: u16, status_text: &'static str, data: Value) -> Arc<Self> {
        Arc::new(Self {
            status,
            status_text,
            data,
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
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            data: self.data.clone(),
            raw_bytes: self.data.to_string().len(),
        })
    }
}

async fn run(code: &str, bridge: &Arc<Answering>) -> SandboxResult {
    let bridge: Arc<dyn HttpBridge> = Arc::clone(bridge) as Arc<dyn HttpBridge>;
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

    // axios calls a truthy one, which fails when it is no function.
    let truthy = run(
        "try {
             await axios.get('https://api.example.com/', { validateStatus: true });
         } catch (e) {
             return [e.name, e.message];
         }",
        &bridge,
    )
    .await;
    assert_eq!(
        truthy.return_value,
        json!(["TypeError", "validateStatus is not a function"])
    );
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
