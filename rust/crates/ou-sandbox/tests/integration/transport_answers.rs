//! What a script's axios rejects with when the request fails on the way, or
//! its body cannot be handed over (#13958): Node's words, and the error's
//! shape. A request that got no response rejects with a plain Error; one
//! whose body was cut short, or is over a limit, with an AxiosError holding
//! the response, its status, and an empty body. `rejectUnauthorized: false`
//! takes any certificate for that request.
//!
//! Every expectation is what Node 26's VMRunner answered for the same script
//! against a server answering the same bytes; a `date` and a `connection`
//! header Node's servers added are left out. So is the order of
//! `Object.keys`, and what it lists of an error: the interpreter keeps an
//! object's keys sorted, and lists an error's `message` and `name` among
//! them, whatever made the error.

use async_trait::async_trait;
use ou_http_kit::testing::run_again;
use ou_http_kit::{AllowlistEntry, SsrfPolicy, TrustRoots};
use ou_sandbox::{
    DnsLookup, HttpBridge, PinnedHttpBridge, SandboxError, SandboxOptions, SandboxRunner,
};
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::RootCertStore;
use serde_json::{json, Value};
use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

type TestResultOf<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
type TestResult = TestResultOf<()>;

/// Set in the child of the test of the default roots: its server's port.
const DEFAULT_ROOTS_CHILD_PORT: &str = "OU_SANDBOX_DEFAULT_ROOTS_CHILD_PORT";

/// The function every script below calls, as Node ran it: what a call
/// returned, or what it rejected with.
const PROBE: &str = r#"
  async function probe(call) {
    try {
      const r = await call();
      return { ok: true, status: r.status, statusText: r.statusText, data: typeof r.data === 'string' ? r.data.slice(0, 40) : r.data };
    } catch (e) {
      const out = {
        message: e.message,
        code: e.code === undefined ? '<undefined>' : e.code,
        name: e.name,
        isAxiosError: e.isAxiosError === undefined ? '<undefined>' : e.isAxiosError,
        status: e.status === undefined ? '<undefined>' : e.status,
        keys: Object.keys(e),
        hasResponse: e.response !== undefined,
      };
      if (e.response) {
        out.responseStatus = e.response.status;
        out.responseStatusText = e.response.statusText;
        out.responseHeaders = e.response.headers;
        out.responseData = typeof e.response.data === 'string' ? e.response.data.slice(0, 40) : (e.response.data && e.response.data.length !== undefined ? 'len:' + e.response.data.length : e.response.data);
        out.responseKeys = Object.keys(e.response);
        out.config = e.config;
      }
      return out;
    }
  }
"#;

/// Names a script's requests use, and the addresses they stand for.
#[derive(Debug)]
struct Names;

#[async_trait]
impl DnsLookup for Names {
    async fn lookup(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        let v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let v6 = IpAddr::V6(Ipv6Addr::LOCALHOST);
        match host {
            "multi.test" => Ok(vec![v6, v4]),
            "multi4.test" => Ok(vec![v4, v6]),
            "localhost" | "leaf.test" | "sni-leaf.test" => Ok(vec![v4]),
            "mixed-timeout.test" => Ok(vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), v4]),
            _ => Ok(vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)), v4]),
        }
    }
}

/// Runs `script` after [`PROBE`], with the loopback addresses allowed, and
/// returns what it returned, without the headers Node's servers added.
async fn run(script: &str) -> Result<Value, String> {
    let policy = SsrfPolicy {
        allowlist: ["127.0.0.0/8", "::1", "192.0.2.1/32", "localhost"]
            .iter()
            .filter_map(|entry| AllowlistEntry::parse(entry))
            .collect(),
        ..SsrfPolicy::default()
    };
    let bridge: Arc<dyn HttpBridge> = Arc::new(PinnedHttpBridge::with_dns(policy, Arc::new(Names)));
    let runner = SandboxRunner::new();
    let code = format!("{PROBE}\n{script}");
    let run = runner.run_code(
        &code,
        SandboxOptions {
            http_bridge: Some(bridge),
            ..SandboxOptions::default()
        },
    );
    let result = tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .map_err(|_| format!("{script} did not end"))?;
    if let Some(error) = result.script_error {
        return Err(format!("{script} failed: {error}"));
    }
    Ok(comparable(result.return_value.into()))
}

/// `answer` without what is left out of the comparison: the `date` and
/// `connection` headers, an error's keys, and the order of a response's.
fn comparable(mut answer: Value) -> Value {
    if let Some(object) = answer.as_object_mut() {
        if let Some(Value::Object(headers)) = object.get_mut("responseHeaders") {
            headers.remove("date");
            headers.remove("connection");
        }
        object.remove("keys");
        if let Some(Value::Array(keys)) = object.get_mut("responseKeys") {
            keys.sort_by_key(Value::to_string);
        }
        for value in object.values_mut() {
            *value = comparable(value.take());
        }
    }
    answer
}

/// A plain Error, as a request that got no response rejects with.
fn plain(message: &str) -> Value {
    json!({
        "message": message, "code": "<undefined>", "name": "Error",
        "isAxiosError": "<undefined>", "status": "<undefined>", "keys": [], "hasResponse": false
    })
}

/// The AxiosError a response whose body was not handed over rejects with.
fn body_error(
    message: &str,
    (status, status_text): (u16, &str),
    headers: Value,
    data: &str,
    config: Value,
) -> Value {
    json!({
        "message": message, "code": "ERR_BAD_RESPONSE", "name": "Error", "isAxiosError": true,
        "status": status,
        "keys": ["name", "code", "config", "request", "response", "isAxiosError", "status"],
        "hasResponse": true, "responseStatus": status, "responseStatusText": status_text,
        "responseHeaders": headers, "responseData": data,
        "responseKeys": ["status", "statusText", "headers", "config", "request", "data"],
        "config": config
    })
}

/// The config a GET of `url` holds, with `max` its `maxContentLength`.
fn get_config(url: &str, max: u64) -> Value {
    json!({ "method": "get", "url": url, "maxContentLength": max, "maxBodyLength": 10485760 })
}

/// A server that ends with the test.
struct Server(JoinHandle<()>);

impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What a server does with a request for a path.
enum Answer {
    /// Writes these bytes, then closes the connection.
    Close(Vec<u8>),
    /// Writes these bytes, then resets the connection.
    Reset(Vec<u8>),
}

/// The request's path, once its head is read; `None` if the connection
/// ended first.
async fn read_path<S: AsyncRead + Unpin>(stream: &mut S) -> Option<String> {
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream
            .read(&mut buffer)
            .await
            .ok()
            .filter(|&read| read > 0)?;
        request.extend_from_slice(&buffer[..read]);
    }
    let head = String::from_utf8_lossy(&request);
    head.split(' ').nth(1).map(str::to_string)
}

/// A server on 127.0.0.1 answering each request by its path as `answer` says.
async fn server(answer: fn(&str) -> Answer) -> Result<(u16, Server), std::io::Error> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Some(path) = read_path(&mut socket).await else {
                    return;
                };
                match answer(&path) {
                    Answer::Close(bytes) => {
                        let _ = socket.write_all(&bytes).await;
                        let _ = socket.shutdown().await;
                    }
                    Answer::Reset(bytes) => {
                        let _ = socket.write_all(&bytes).await;
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        let _ = socket.set_zero_linger();
                    }
                }
            });
        }
    });
    Ok((port, Server(task)))
}

/// A response with these head lines and body, as Node's servers wrote it.
fn response(status_line: &str, headers: &[(&str, String)], body: &[u8]) -> Vec<u8> {
    let mut bytes = format!("HTTP/1.1 {status_line}\r\n").into_bytes();
    for (name, value) in headers {
        bytes.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    bytes.extend_from_slice(b"\r\n");
    bytes.extend_from_slice(body);
    bytes
}

/// A body of `length` bytes, sent with its length.
fn sized(status_line: &str, mark: Option<&str>, length: usize) -> Vec<u8> {
    let mut headers = vec![("content-length", length.to_string())];
    headers.extend(mark.map(|mark| ("x-mark", mark.to_string())));
    response(status_line, &headers, &vec![b'a'; length])
}

/// A body of 100 bytes in two chunks.
fn chunked(status_line: &str, mark: &str) -> Vec<u8> {
    let half = "a".repeat(50);
    let headers = [
        ("x-mark", mark.to_string()),
        ("transfer-encoding", "chunked".to_string()),
    ];
    let body = format!("32\r\n{half}\r\n32\r\n{half}\r\n0\r\n\r\n");
    response(status_line, &headers, body.as_bytes())
}

/// Node's `big` server: bodies of every size by path.
fn big(path: &str) -> Answer {
    const MIB: usize = 1024 * 1024;
    Answer::Close(match path {
        "/cl100" | "/cl100?q=1&a=b" => sized("200 OK", Some("cl"), 100),
        "/chunked100" => chunked("200 OK", "chunked"),
        "/s500" => sized("500 Internal Server Error", Some("five"), 100),
        "/s404big" => chunked("404 Not Found", "four"),
        "/m8" => sized("200 OK", None, 8 * MIB),
        "/m10" => sized("200 OK", None, 10 * MIB),
        "/m11" => sized("200 OK", None, 10 * MIB + 1),
        "/m6" => sized("200 OK", None, 6 * MIB),
        "/m6b" => sized("200 OK", None, 4 * MIB),
        "/zero" => sized("200 OK", None, 0),
        "/zero204" => response("204 No Content", &[], b""),
        _ => response("200 OK", &[("content-length", "5".to_string())], b"small"),
    })
}

/// Node's `cut` server: responses the connection ends in the middle of.
fn cut(path: &str) -> Answer {
    let head = b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\nx-mark: cut\r\n\r\nabc".to_vec();
    match path {
        "/fin" => Answer::Close(head),
        "/rst" => Answer::Reset(head),
        "/chunkcut" => Answer::Close(
            b"HTTP/1.1 201 Created\r\ntransfer-encoding: chunked\r\n\r\n3\r\nabc\r\n".to_vec(),
        ),
        "/reset" => Answer::Reset(Vec::new()),
        _ => Answer::Close(Vec::new()),
    }
}

#[tokio::test]
async fn a_request_that_gets_no_response_rejects_with_nodes_plain_error() -> TestResult {
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = closed.local_addr()?.port();
    drop(closed);
    let (cut_port, _cut) = server(cut).await?;
    for (script, expected) in [
        (
            format!("return await probe(() => axios.get('http://127.0.0.1:{port}/'));"),
            plain(&format!("connect ECONNREFUSED 127.0.0.1:{port}")),
        ),
        (
            format!("return await probe(() => axios.get('http://[::1]:{port}/'));"),
            plain(&format!("connect ECONNREFUSED ::1:{port}")),
        ),
        (
            format!(
                "return await probe(() => axios.post('http://127.0.0.1:{port}/', {{ a: 1 }}));"
            ),
            plain(&format!("connect ECONNREFUSED 127.0.0.1:{port}")),
        ),
        (
            format!("return await probe(() => axios.get('http://multi.test:{port}/'));"),
            plain(&format!(
                "connect ECONNREFUSED ::1:{port}; connect ECONNREFUSED 127.0.0.1:{port}"
            )),
        ),
        (
            format!("return await probe(() => axios.get('http://multi4.test:{port}/'));"),
            plain(&format!(
                "connect ECONNREFUSED 127.0.0.1:{port}; connect ECONNREFUSED ::1:{port}"
            )),
        ),
        (
            format!("return await probe(() => axios.get('http://multi6.test:{port}/'));"),
            plain(&format!(
                "connect ECONNREFUSED 127.0.0.2:{port}; connect ECONNREFUSED 127.0.0.1:{port}"
            )),
        ),
        (
            format!("return await probe(() => axios.get('http://127.0.0.1:{cut_port}/hangup'));"),
            plain("socket hang up"),
        ),
        (
            format!("return await probe(() => axios.get('http://127.0.0.1:{cut_port}/reset'));"),
            plain("read ECONNRESET"),
        ),
    ] {
        assert_eq!(run(&script).await?, comparable(expected), "{script}");
    }
    Ok(())
}

#[tokio::test]
async fn a_body_cut_short_rejects_with_the_response_and_no_data() -> TestResult {
    let (port, _cut) = server(cut).await?;
    let cut_headers = json!({ "content-length": "100", "x-mark": "cut" });
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let max = 10_485_760;
    let mut arraybuffer = get_config(&url("/fin"), max);
    arraybuffer["responseType"] = json!("arraybuffer");
    let mut bad_encoding = body_error(
        "Unknown encoding: nope",
        (200, "OK"),
        cut_headers.clone(),
        "",
        get_config(&url("/fin"), max),
    );
    bad_encoding["code"] = json!("<undefined>");
    bad_encoding["name"] = json!("TypeError");
    bad_encoding["config"]["responseEncoding"] = json!("nope");
    bad_encoding["responseKeys"] = json!(["status", "statusText", "headers", "config", "request"]);
    if let Some(answer) = bad_encoding.as_object_mut() {
        answer.remove("responseData");
    }
    for (script, expected) in [
        (
            format!("return await probe(() => axios.get('{}'));", url("/fin")),
            body_error(
                "aborted",
                (200, "OK"),
                cut_headers.clone(),
                "",
                get_config(&url("/fin"), max),
            ),
        ),
        (
            format!("return await probe(() => axios.get('{}'));", url("/rst")),
            body_error(
                "aborted",
                (200, "OK"),
                cut_headers.clone(),
                "",
                get_config(&url("/rst"), max),
            ),
        ),
        (
            format!(
                "return await probe(() => axios.get('{}'));",
                url("/chunkcut")
            ),
            body_error(
                "aborted",
                (201, "Created"),
                json!({ "transfer-encoding": "chunked" }),
                "",
                get_config(&url("/chunkcut"), max),
            ),
        ),
        (
            format!(
                "return await probe(() => axios.get('{}', {{ responseType: 'arraybuffer' }}));",
                url("/fin")
            ),
            body_error(
                "aborted",
                (200, "OK"),
                cut_headers.clone(),
                "len:0",
                arraybuffer,
            ),
        ),
        (
            format!(
                "return await probe(() => axios.get('{}', {{ responseEncoding: 'nope' }}));",
                url("/fin")
            ),
            bad_encoding,
        ),
    ] {
        assert_eq!(run(&script).await?, comparable(expected), "{script}");
    }
    Ok(())
}

#[tokio::test]
async fn a_body_over_a_limit_rejects_with_the_response_whatever_its_status() -> TestResult {
    let (port, _big) = server(big).await?;
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let too_large = "Remote response exceeded the allowed size.";
    let declared = |mark: &str| json!({ "content-length": "100", "x-mark": mark });
    let streamed = |mark: &str| json!({ "x-mark": mark, "transfer-encoding": "chunked" });
    let max = 10_485_760;
    let mut arraybuffer = get_config(&url("/cl100"), 10);
    arraybuffer["responseType"] = json!("arraybuffer");
    let mut posted = get_config(&url("/cl100?q=1"), 10);
    posted["method"] = json!("post");
    for (script, expected) in [
        (
            format!("return await probe(() => axios.get('{}', {{ maxContentLength: 10 }}));", url("/cl100")),
            body_error(too_large, (200, "OK"), declared("cl"), "", get_config(&url("/cl100"), 10)),
        ),
        (
            format!("return await probe(() => axios.get('{}', {{ maxContentLength: 10 }}));", url("/chunked100")),
            body_error(too_large, (200, "OK"), streamed("chunked"), "", get_config(&url("/chunked100"), 10)),
        ),
        (
            format!("return await probe(() => axios.get('{}', {{ maxContentLength: 10 }}));", url("/s500")),
            body_error(
                too_large,
                (500, "Internal Server Error"),
                declared("five"),
                "",
                get_config(&url("/s500"), 10),
            ),
        ),
        (
            format!("return await probe(() => axios.get('{}', {{ maxContentLength: 10 }}));", url("/s404big")),
            body_error(too_large, (404, "Not Found"), streamed("four"), "", get_config(&url("/s404big"), 10)),
        ),
        (
            format!(
                "return await probe(() => axios.get('{}', {{ maxContentLength: 10, validateStatus: null }}));",
                url("/s500")
            ),
            body_error(
                too_large,
                (500, "Internal Server Error"),
                declared("five"),
                "",
                get_config(&url("/s500"), 10),
            ),
        ),
        (
            format!(
                "return await probe(() => axios.get('{}', {{ maxContentLength: 10, responseType: 'arraybuffer' }}));",
                url("/cl100")
            ),
            body_error(too_large, (200, "OK"), declared("cl"), "len:0", arraybuffer),
        ),
        (
            format!(
                "return await probe(() => axios.request({{ url: '{}', method: 'POST', maxContentLength: 10, params: {{ a: 'b' }} }}));",
                url("/cl100?q=1")
            ),
            body_error(too_large, (200, "OK"), declared("cl"), "", posted),
        ),
        (
            format!("return await probe(() => axios.get('{}', {{ maxContentLength: 0 }}));", url("/small")),
            body_error(
                too_large,
                (200, "OK"),
                json!({ "content-length": "5" }),
                "",
                get_config(&url("/small"), 0),
            ),
        ),
        (
            format!("return await probe(() => axios.get('{}'));", url("/m11")),
            body_error(
                too_large,
                (200, "OK"),
                json!({ "content-length": "10485761" }),
                "",
                get_config(&url("/m11"), max),
            ),
        ),
        (
            format!("return await probe(() => axios.head('{}', {{ maxContentLength: 10 }}));", url("/cl100")),
            json!({ "ok": true, "status": 200, "statusText": "OK", "data": "" }),
        ),
    ] {
        assert_eq!(run(&script).await?, comparable(expected), "{script}");
    }
    Ok(())
}

#[tokio::test]
async fn one_answer_may_hold_the_ten_megabytes_of_a_run() -> TestResult {
    let (port, _big) = server(big).await?;
    for (path, read_as, bytes) in [
        ("/m8", "text", 8 * 1024 * 1024),
        ("/m10", "arraybuffer", 10 * 1024 * 1024),
    ] {
        let script = format!(
            "const answer = await axios.get('http://127.0.0.1:{port}{path}', {{ responseType: '{read_as}' }});
             return answer.data.length;"
        );
        assert_eq!(run(&script).await?, json!(bytes), "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn the_run_s_response_budget_is_spent_as_node_spends_it() -> TestResult {
    let (port, _big) = server(big).await?;
    let url = |path: &str| format!("http://127.0.0.1:{port}{path}");
    let max = 10_485_760;

    // A body over what is left is refused by its length, and costs nothing.
    let over = run(&format!(
        "const a = await probe(() => axios.get('{}', {{ responseType: 'arraybuffer' }}));
         const b = await probe(() => axios.get('{}'));
         const c = await probe(() => axios.get('{}'));
         return {{ a: a.ok ? 'ok' : a, b: b.ok ? 'ok' : b, c }};",
        url("/m6"),
        url("/m6"),
        url("/small")
    ))
    .await?;
    assert_eq!(
        over,
        comparable(json!({
            "a": "ok",
            "b": body_error(
                "Remote response exceeded the allowed size.",
                (200, "OK"),
                json!({ "content-length": "6291456" }),
                "",
                get_config(&url("/m6"), max),
            ),
            "c": { "ok": true, "status": 200, "statusText": "OK", "data": "small" }
        }))
    );

    // Once it is spent, every response is refused, even one with no body.
    let spent = run(&format!(
        "const a = await probe(() => axios.get('{}', {{ responseType: 'arraybuffer' }}));
         const b = await probe(() => axios.get('{}', {{ responseType: 'arraybuffer' }}));
         const c = await probe(() => axios.get('{}'));
         const d = await probe(() => axios.get('{}'));
         return {{ a: a.ok ? 'ok' : a, b: b.ok ? 'ok' : b, c, d }};",
        url("/m6"),
        url("/m6b"),
        url("/zero"),
        url("/zero204")
    ))
    .await?;
    let cumulative = "Remote response exceeded the allowed cumulative size.";
    assert_eq!(
        spent,
        comparable(json!({
            "a": "ok",
            "b": "ok",
            "c": body_error(
                cumulative,
                (200, "OK"),
                json!({ "content-length": "0" }),
                "",
                get_config(&url("/zero"), max),
            ),
            "d": body_error(cumulative, (204, "No Content"), json!({}), "", get_config(&url("/zero204"), max)),
        }))
    );
    Ok(())
}

/// A CA made for one test.
fn ca(
    name: &str,
    parent: Option<&CertifiedIssuer<'static, KeyPair>>,
) -> Result<CertifiedIssuer<'static, KeyPair>, rcgen::Error> {
    let mut params = CertificateParams::new(Vec::<String>::new())?;
    params.distinguished_name.push(DnType::CommonName, name);
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    match parent {
        Some(parent) => CertifiedIssuer::signed_by(params, KeyPair::generate()?, parent),
        None => CertifiedIssuer::self_signed(params, KeyPair::generate()?),
    }
}

/// A server certificate for 127.0.0.1, valid from `from` to `to` (years).
fn leaf(
    issuer: Option<&CertifiedIssuer<'static, KeyPair>>,
    (from, to): (i32, i32),
) -> Result<(CertificateDer<'static>, KeyPair), rcgen::Error> {
    let mut params = CertificateParams::new(vec!["127.0.0.1".to_string()])?;
    params
        .distinguished_name
        .push(DnType::CommonName, "leaf.test");
    params.not_before = rcgen::date_time_ymd(from, 1, 1);
    params.not_after = rcgen::date_time_ymd(to, 1, 1);
    let key = KeyPair::generate()?;
    let cert = match issuer {
        Some(issuer) => params.signed_by(&key, issuer)?,
        None => params.self_signed(&key)?,
    };
    Ok((cert.der().clone(), key))
}

/// An HTTPS server on 127.0.0.1 presenting `chain`, answering `tls ok`.
async fn tls_server(
    chain: Vec<CertificateDer<'static>>,
    key: &KeyPair,
) -> TestResultOf<(u16, Server)> {
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(
        chain,
        PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let Ok(mut stream) = acceptor.accept(socket).await else {
                continue;
            };
            if read_path(&mut stream).await.is_some() {
                let ok = response("200 OK", &[("content-length", "6".to_string())], b"tls ok");
                let _ = stream.write_all(&ok).await;
                let _ = stream.shutdown().await;
            }
        }
    });
    Ok((port, Server(task)))
}

#[tokio::test]
async fn a_certificate_is_refused_in_nodes_words_unless_the_agent_says_not_to() -> TestResult {
    let root = ca("Test Root", None)?;
    let intermediate = ca("Test Intermediate", Some(&root))?;
    let self_signed = leaf(None, (2000, 3000))?;
    let by_root = leaf(Some(&root), (2000, 3000))?;
    let by_intermediate = leaf(Some(&intermediate), (2000, 3000))?;
    let expired_self = leaf(None, (2000, 2001))?;
    let expired_leaf = leaf(Some(&root), (2000, 2001))?;
    let future_self = leaf(None, (2999, 3000))?;
    let hint = "; if the root CA is installed locally, try running Node.js with --use-system-ca";
    let (root_der, intermediate_der) = (root.der().clone(), intermediate.der().clone());
    let cases: [(Vec<CertificateDer<'static>>, &KeyPair, String); 8] = [
        (
            vec![self_signed.0.clone()],
            &self_signed.1,
            format!("self-signed certificate{hint}"),
        ),
        (
            vec![by_root.0.clone()],
            &by_root.1,
            format!("unable to verify the first certificate{hint}"),
        ),
        (
            vec![by_root.0.clone(), root_der.clone()],
            &by_root.1,
            "self-signed certificate in certificate chain".to_string(),
        ),
        (
            vec![by_intermediate.0.clone(), intermediate_der.clone()],
            &by_intermediate.1,
            "unable to get local issuer certificate".to_string(),
        ),
        (
            vec![by_intermediate.0.clone(), intermediate_der, root_der],
            &by_intermediate.1,
            "self-signed certificate in certificate chain".to_string(),
        ),
        (
            vec![expired_self.0],
            &expired_self.1,
            "certificate has expired".to_string(),
        ),
        (
            vec![expired_leaf.0],
            &expired_leaf.1,
            "certificate has expired".to_string(),
        ),
        (
            vec![future_self.0],
            &future_self.1,
            "certificate is not yet valid".to_string(),
        ),
    ];
    for (chain, key, message) in cases {
        let (port, _server) = tls_server(chain, key).await?;
        let script = format!("return await probe(() => axios.get('https://127.0.0.1:{port}/'));");
        assert_eq!(
            run(&script).await?,
            comparable(plain(&message)),
            "{message}"
        );
    }

    let (port, _server) = tls_server(vec![self_signed.0], &self_signed.1).await?;
    let unchecked = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{port}/', {{ httpsAgent: new https.Agent({{ rejectUnauthorized: false }}) }}));"
    ))
    .await?;
    assert_eq!(
        unchecked,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );
    Ok(())
}

#[tokio::test]
async fn a_certificate_a_root_the_runner_trusts_signed_is_taken() -> TestResult {
    // A Runner trusts what Node's did (#14099): a private CA in its
    // NODE_EXTRA_CA_CERTS is trusted by the script's requests too.
    let root = ca("Private Root", None)?;
    let by_root = leaf(Some(&root), (2000, 3000))?;
    let (port, _server) = tls_server(vec![by_root.0], &by_root.1).await?;
    let extra = std::env::temp_dir().join(format!(
        "ou-sandbox-trusted-root-{}-{port}.pem",
        std::process::id()
    ));
    std::fs::write(&extra, root.pem())?;
    let (trusted, warning) = TrustRoots::openssl_store(Some(&extra));
    std::fs::remove_file(&extra)?;
    assert_eq!(warning, None);

    let script =
        format!("{PROBE}\nreturn await probe(() => axios.get('https://127.0.0.1:{port}/'));");
    let options = |trust_roots: TrustRoots| SandboxOptions {
        http_policy: SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.0/8").into_iter().collect(),
            ..SsrfPolicy::default()
        },
        trust_roots,
        ..SandboxOptions::default()
    };
    let taken = SandboxRunner::new()
        .run_code(&script, options(trusted))
        .await;
    assert_eq!(taken.script_error, None);
    assert_eq!(
        taken.return_value,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );

    // The web PKI's roots alone do not hold it.
    let refused = SandboxRunner::new()
        .run_code(&script, options(TrustRoots::web_pki()))
        .await;
    let hint = "; if the root CA is installed locally, try running Node.js with --use-system-ca";
    assert_eq!(
        comparable(refused.return_value.into()),
        comparable(plain(&format!(
            "unable to verify the first certificate{hint}"
        )))
    );
    Ok(())
}

#[tokio::test]
async fn by_default_a_script_trusts_the_certificates_node_extra_ca_certs_names() -> TestResult {
    // A script the app runs trusts what Node's app did (#14233): the web
    // PKI's roots and the certificates of the file NODE_EXTRA_CA_CERTS names.
    // A process reads that file once, so the case runs in a child process.
    if let Some(port) = std::env::var_os(DEFAULT_ROOTS_CHILD_PORT) {
        let port: u16 = port.into_string().map_err(|_| "not text")?.parse()?;
        let policy = SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.0/8").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let script =
            format!("{PROBE}\nreturn await probe(() => axios.get('https://127.0.0.1:{port}/'));");
        // The bridge the default options make, and one made apart.
        let made_apart: Arc<dyn HttpBridge> = Arc::new(PinnedHttpBridge::new(policy.clone()));
        for http_bridge in [None, Some(made_apart)] {
            let options = SandboxOptions {
                http_policy: policy.clone(),
                http_bridge,
                ..SandboxOptions::default()
            };
            let taken = SandboxRunner::new().run_code(&script, options).await;
            assert_eq!(taken.script_error, None);
            assert_eq!(
                taken.return_value,
                json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
            );
        }
        return Ok(());
    }
    let root = ca("Private Root", None)?;
    let by_root = leaf(Some(&root), (2000, 3000))?;
    let (port, _server) = tls_server(vec![by_root.0], &by_root.1).await?;
    let extra = std::env::temp_dir().join(format!(
        "ou-sandbox-default-roots-{}-{port}.pem",
        std::process::id()
    ));
    std::fs::write(&extra, root.pem())?;
    let ran = run_again(
        "transport_answers::by_default_a_script_trusts_the_certificates_node_extra_ca_certs_names",
        &[
            (DEFAULT_ROOTS_CHILD_PORT, OsString::from(port.to_string())),
            ("NODE_EXTRA_CA_CERTS", OsString::from(&extra)),
        ],
        &[],
    )
    .await;
    std::fs::remove_file(&extra)?;
    ran?;
    Ok(())
}

/// Generates a leaf certificate with explicit SAN entries signed by `issuer`.
fn leaf_with_sans(
    issuer: &CertifiedIssuer<'static, KeyPair>,
    sans: Vec<String>,
    client_auth: bool,
) -> Result<(CertificateDer<'static>, String, KeyPair), rcgen::Error> {
    let mut params = CertificateParams::new(sans)?;
    params
        .distinguished_name
        .push(DnType::CommonName, "leaf.test");
    params.not_before = rcgen::date_time_ymd(2000, 1, 1);
    params.not_after = rcgen::date_time_ymd(3000, 1, 1);
    if client_auth {
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    }
    let key = KeyPair::generate()?;
    let cert = params.signed_by(&key, issuer)?;
    Ok((cert.der().clone(), cert.pem(), key))
}

#[derive(Debug, Default, Clone)]
struct ObservedHandshake {
    sni: Option<String>,
    alpn: Option<Vec<u8>>,
    host_header: Option<String>,
}

/// Serves HTTPS on `127.0.0.1` with a custom `rustls::ServerConfig`, recording
/// the observed SNI, negotiated ALPN, and HTTP `Host` header of each request.
async fn custom_tls_server(
    config: rustls::ServerConfig,
) -> TestResultOf<(u16, Arc<Mutex<Vec<ObservedHandshake>>>, Server)> {
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let observed_clone = Arc::clone(&observed);
    let task = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let observed = Arc::clone(&observed_clone);
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(socket).await else {
                    return;
                };
                let sni = stream.get_ref().1.server_name().map(str::to_string);
                let alpn = stream.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
                let mut req_buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => req_buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&req_buf);
                let host_header = head.lines().find_map(|line| {
                    let (name, val) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("host")
                        .then(|| val.trim().to_string())
                });
                if let Ok(mut guard) = observed.lock() {
                    guard.push(ObservedHandshake {
                        sni,
                        alpn,
                        host_header,
                    });
                }
                let ok = response("200 OK", &[("content-length", "6".to_string())], b"tls ok");
                let _ = stream.write_all(&ok).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((port, observed, Server(task)))
}

#[tokio::test]
async fn https_agent_ca_mtls_sni_versions_ciphers_and_alpn_are_honoured() -> TestResult {
    let server_ca = ca("Server Root CA", None)?;
    let other_ca = ca("Unrelated Root CA", None)?;
    let client_ca = ca("Client Root CA", None)?;

    // 1. Custom `ca` (string & array) + untrusted `ca` replacing defaults
    let (leaf_der, _, leaf_key) = leaf_with_sans(&server_ca, vec!["127.0.0.1".to_string()], false)?;
    let (port, _server) = tls_server(vec![leaf_der], &leaf_key).await?;
    let ca_json = serde_json::to_string(&server_ca.pem())?;
    let other_ca_json = serde_json::to_string(&other_ca.pem())?;

    let with_ca = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json} }}) }}));"
    ))
    .await?;
    assert_eq!(
        with_ca,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );

    let with_ca_array = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{port}/', {{ httpsAgent: new https.Agent({{ ca: [{other_ca_json}, {ca_json}] }}) }}));"
    ))
    .await?;
    assert_eq!(
        with_ca_array,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );

    let wrong_ca = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{port}/', {{ httpsAgent: new https.Agent({{ ca: {other_ca_json} }}) }}));"
    ))
    .await?;
    let hint = "; if the root CA is installed locally, try running Node.js with --use-system-ca";
    assert_eq!(
        wrong_ca,
        comparable(plain(&format!(
            "unable to verify the first certificate{hint}"
        )))
    );

    // 2. Mutual TLS (`cert` + `key`) enforced by server WebPkiClientVerifier
    let (mtls_server_der, _, mtls_server_key) =
        leaf_with_sans(&server_ca, vec!["127.0.0.1".to_string()], false)?;
    let (_, client_cert_pem, client_key) =
        leaf_with_sans(&client_ca, vec!["client.test".to_string()], true)?;
    let mut client_roots = RootCertStore::empty();
    client_roots.add(client_ca.der().clone())?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let client_verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(client_roots), Arc::clone(&provider))
            .build()?;
    let mtls_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(client_verifier)
        .with_single_cert(
            vec![mtls_server_der],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(mtls_server_key.serialize_der())),
        )?;
    let (mtls_port, _mtls_obs, _mtls_srv) = custom_tls_server(mtls_cfg).await?;

    // Without client cert -> rejected
    let no_cert = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{mtls_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json} }}) }}));"
    ))
    .await?;
    assert_eq!(
        no_cert["ok"],
        Value::Null,
        "expected mTLS refusal: {no_cert}"
    );

    // With client cert + key -> 200 OK
    let cert_json = serde_json::to_string(&client_cert_pem)?;
    let key_json = serde_json::to_string(&client_key.serialize_pem())?;
    let with_mtls = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{mtls_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, cert: {cert_json}, key: {key_json} }}) }}));"
    ))
    .await?;
    assert_eq!(
        with_mtls,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );

    // 3. `servername` SNI override + ALPNProtocols + preserved HTTP Host header
    let (sni_der, _, sni_key) =
        leaf_with_sans(&server_ca, vec!["sni-leaf.test".to_string()], false)?;
    let mut sni_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![sni_der],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(sni_key.serialize_der())),
        )?;
    sni_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let (sni_port, sni_obs, _sni_srv) = custom_tls_server(sni_cfg).await?;

    // Without servername, connecting by IP fails with exact Node IP altname mismatch wording
    let ip_mismatch = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{sni_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json} }}) }}));"
    ))
    .await?;
    assert_eq!(
        ip_mismatch,
        comparable(plain(
            "Hostname/IP does not match certificate's altnames: IP: 127.0.0.1 is not in the cert's list: "
        ))
    );

    // With servername + ALPNProtocols -> succeeds, sends SNI = sni-leaf.test, keeps Host = 127.0.0.1:port
    let with_sni = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{sni_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, servername: 'sni-leaf.test', ALPNProtocols: ['http/1.1'] }}) }}));"
    ))
    .await?;
    assert_eq!(
        with_sni,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );
    let handshakes = sni_obs.lock().map_err(|_| "mutex poisoned")?.clone();
    assert_eq!(handshakes.len(), 1);
    assert_eq!(handshakes[0].sni.as_deref(), Some("sni-leaf.test"));
    assert_eq!(handshakes[0].alpn.as_deref(), Some(b"http/1.1".as_slice()));
    assert_eq!(
        handshakes[0].host_header.as_deref(),
        Some(format!("127.0.0.1:{sni_port}").as_str())
    );

    // 4. `minVersion`, `maxVersion`, `secureProtocol`, `ciphers`, `honorCipherOrder`
    let (v12_der, _, v12_key) = leaf_with_sans(&server_ca, vec!["127.0.0.1".to_string()], false)?;
    let tls12_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS12])?
        .with_no_client_auth()
        .with_single_cert(
            vec![v12_der],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(v12_key.serialize_der())),
        )?;
    let (v12_port, _, _v12_srv) = custom_tls_server(tls12_cfg).await?;

    // Requiring TLSv1.3 against TLS 1.2-only server fails
    let too_high = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{v12_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, minVersion: 'TLSv1.3' }}) }}));"
    ))
    .await?;
    assert_eq!(
        too_high["ok"],
        Value::Null,
        "expected TLSv1.3 mismatch: {too_high}"
    );

    // Matching TLSv1.2 + honorCipherOrder succeeds
    let matched_v12 = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{v12_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, minVersion: 'TLSv1.2', maxVersion: 'TLSv1.2', honorCipherOrder: true }}) }}));"
    ))
    .await?;
    assert_eq!(
        matched_v12,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );

    // secureProtocol TLSv1_2_method succeeds; TLSv1_3_method fails
    let sec_v12 = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{v12_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, secureProtocol: 'TLSv1_2_method' }}) }}));"
    ))
    .await?;
    assert_eq!(
        sec_v12,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );
    let sec_v13 = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{v12_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, secureProtocol: 'TLSv1_3_method' }}) }}));"
    ))
    .await?;
    assert_eq!(
        sec_v13["ok"],
        Value::Null,
        "expected TLSv1_3_method mismatch: {sec_v13}"
    );

    // TLS 1.3-only server with explicit TLS 1.3 cipher suite
    let (v13_der, _, v13_key) = leaf_with_sans(&server_ca, vec!["127.0.0.1".to_string()], false)?;
    let tls13_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(
            vec![v13_der],
            PrivateKeyDer::from(PrivatePkcs8KeyDer::from(v13_key.serialize_der())),
        )?;
    let (v13_port, _, _v13_srv) = custom_tls_server(tls13_cfg).await?;
    let with_cipher = run(&format!(
        "return await probe(() => axios.get('https://127.0.0.1:{v13_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, ciphers: 'TLS_AES_256_GCM_SHA384' }}) }}));"
    ))
    .await?;
    assert_eq!(
        with_cipher,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "tls ok" })
    );

    // 5. `servername` never bypasses SSRF checks
    let ssrf_blocked = run(&format!(
        "return await probe(() => axios.get('https://10.0.0.1/', {{ httpsAgent: new https.Agent({{ ca: {ca_json}, servername: 'sni-leaf.test' }}) }}));"
    ))
    .await?;
    assert_eq!(
        ssrf_blocked,
        comparable(plain(
            "Request URL points to a private network address and is not allowed."
        ))
    );

    Ok(())
}

#[tokio::test]
async fn name_mismatch_non_http_bad_gzip_and_mixed_multi_address_match_nodes_words() -> TestResult {
    // 1. Certificate for another name (exact Node sentence from #14007)
    let root = ca("Altname Root", None)?;
    let (alt_der, _, alt_key) = leaf_with_sans(
        &root,
        vec!["leaf.test".to_string(), "127.0.0.1".to_string()],
        false,
    )?;
    let (alt_port, _alt_srv) = tls_server(vec![alt_der], &alt_key).await?;
    let ca_json = serde_json::to_string(&root.pem())?;
    let mismatch = run(&format!(
        "return await probe(() => axios.get('https://localhost:{alt_port}/', {{ httpsAgent: new https.Agent({{ ca: {ca_json} }}) }}));"
    ))
    .await?;
    assert_eq!(
        mismatch,
        comparable(plain(
            "Hostname/IP does not match certificate's altnames: Host: localhost. is not in the cert's altnames: DNS:leaf.test, IP Address:127.0.0.1"
        ))
    );

    // 2. Non-HTTP server response (exact Node llhttp sentence from #14007)
    let (non_http_port, _non_http_srv) =
        server(|_| Answer::Close(b"NOT HTTP AT ALL\r\n\r\n".to_vec())).await?;
    let parse_err = run(&format!(
        "return await probe(() => axios.get('http://127.0.0.1:{non_http_port}/'));"
    ))
    .await?;
    assert_eq!(
        parse_err,
        comparable(plain("Parse Error: Expected HTTP/, RTSP/ or ICE/"))
    );

    // 3. Bad gzip body rejects with Node's exact "incorrect header check" AxiosError,
    //    while a valid gzip body decompresses cleanly.
    const VALID_GZIP_OK: &[u8] = &[
        31, 139, 8, 0, 122, 220, 32, 107, 2, 255, 75, 175, 202, 44, 80, 200, 207, 6, 0, 74, 191,
        145, 134, 7, 0, 0, 0,
    ];
    // Raw RFC 1951 deflate bytes for "raw deflate ok" (#21666).
    const VALID_RAW_DEFLATE_OK: &[u8] = &[
        43, 74, 44, 87, 72, 73, 77, 203, 73, 44, 73, 85, 200, 207, 6, 0,
    ];
    let (gzip_port, _gzip_srv) = server(|path| match path {
        "/bad-gzip" => Answer::Close(response(
            "200 OK",
            &[
                ("content-encoding", "gzip".to_string()),
                ("content-length", "8".to_string()),
                ("x-gzip", "bad".to_string()),
            ],
            b"not gzip",
        )),
        "/raw-deflate" => Answer::Close(response(
            "200 OK",
            &[
                ("content-encoding", "deflate".to_string()),
                ("content-length", VALID_RAW_DEFLATE_OK.len().to_string()),
            ],
            VALID_RAW_DEFLATE_OK,
        )),
        "/upper-gzip" => Answer::Close(response(
            "200 OK",
            &[
                ("content-encoding", "GZIP".to_string()),
                ("content-length", VALID_GZIP_OK.len().to_string()),
            ],
            VALID_GZIP_OK,
        )),
        "/x-gzip" => Answer::Close(response(
            "200 OK",
            &[
                ("content-encoding", "x-gzip".to_string()),
                ("content-length", VALID_GZIP_OK.len().to_string()),
            ],
            VALID_GZIP_OK,
        )),
        "/multi-gzip" => {
            let multi = [VALID_GZIP_OK, VALID_GZIP_OK].concat();
            Answer::Close(response(
                "200 OK",
                &[
                    ("content-encoding", "gzip".to_string()),
                    ("content-length", multi.len().to_string()),
                ],
                &multi,
            ))
        }
        _ => Answer::Close(response(
            "200 OK",
            &[
                ("content-encoding", "gzip".to_string()),
                ("content-length", VALID_GZIP_OK.len().to_string()),
            ],
            VALID_GZIP_OK,
        )),
    })
    .await?;
    let bad_gzip_url = format!("http://127.0.0.1:{gzip_port}/bad-gzip");
    let bad_gzip = run(&format!(
        "return await probe(() => axios.get('{bad_gzip_url}'));"
    ))
    .await?;
    assert_eq!(
        bad_gzip,
        comparable(body_error(
            "incorrect header check",
            (200, "OK"),
            json!({ "x-gzip": "bad" }),
            "",
            get_config(&bad_gzip_url, 10_485_760),
        ))
    );
    let good_gzip = run(&format!(
        "return await probe(() => axios.get('http://127.0.0.1:{gzip_port}/good-gzip'));"
    ))
    .await?;
    assert_eq!(
        good_gzip,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "gzip ok" })
    );
    for (path, expected_data) in [
        ("/raw-deflate", "raw deflate ok"),
        ("/upper-gzip", "gzip ok"),
        ("/x-gzip", "gzip ok"),
        ("/multi-gzip", "gzip okgzip ok"),
    ] {
        let res = run(&format!(
            "return await probe(() => axios.get('http://127.0.0.1:{gzip_port}{path}'));"
        ))
        .await?;
        assert_eq!(
            res,
            json!({ "ok": true, "status": 200, "statusText": "OK", "data": expected_data }),
            "{path}"
        );
    }

    // 4. Multi-address fallback: first IP refused (127.0.0.2), second IP answers (127.0.0.1)
    let (ok_port, _ok_srv) = server(|_| {
        Answer::Close(response(
            "200 OK",
            &[("content-length", "11".to_string())],
            b"fallback ok",
        ))
    })
    .await?;
    let fallback = run(&format!(
        "return await probe(() => axios.get('http://fallback.test:{ok_port}/'));"
    ))
    .await?;
    assert_eq!(
        fallback,
        json!({ "ok": true, "status": 200, "statusText": "OK", "data": "fallback ok" })
    );

    // 5. Multi-address mixed failures: 192.0.2.1 fails with timeout/unreachable while
    //    127.0.0.1 refuses — each address keeps its own error instead of labeling both ECONNREFUSED.
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let closed_port = closed.local_addr()?.port();
    drop(closed);
    let mixed = run(&format!(
        "return await probe(() => axios.get('http://mixed-timeout.test:{closed_port}/', {{ timeout: 1500 }}));"
    ))
    .await?;
    let mixed_msg = mixed["message"]
        .as_str()
        .ok_or("expected string error message for mixed-timeout.test")?;
    let parts: Vec<&str> = mixed_msg.split("; ").collect();
    assert_eq!(
        parts.len(),
        2,
        "expected per-address AggregateError for both IPs, got: {mixed_msg}"
    );
    assert!(
        parts[0].contains(&format!("192.0.2.1:{closed_port}"))
            && !parts[0].contains("ECONNREFUSED"),
        "first IP should NOT be mislabeled ECONNREFUSED, got: {}",
        parts[0]
    );
    assert_eq!(
        parts[1],
        format!("connect ECONNREFUSED 127.0.0.1:{closed_port}"),
        "second IP should keep ECONNREFUSED, got: {}",
        parts[1]
    );

    Ok(())
}

/// Issue #21676: axios `paramsSerializer` (`indexes: null | true | false`, `dots: true`) formats
/// query parameters as axios does on Node, unsupported `paramsSerializer` keys fail naming the
/// setting instead of being ignored, and `decompress: false` leaves compressed bodies intact.
#[tokio::test]
async fn axios_params_serializer_and_decompress_false() -> TestResult {
    const VALID_GZIP_OK: &[u8] = &[
        31, 139, 8, 0, 122, 220, 32, 107, 2, 255, 75, 175, 202, 44, 80, 200, 207, 6, 0, 74, 191,
        145, 134, 7, 0, 0, 0,
    ];
    let (port, _srv) = server(|path| {
        if path.starts_with("/gzip") {
            Answer::Close(response(
                "200 OK",
                &[
                    ("content-encoding", "gzip".to_string()),
                    ("content-length", VALID_GZIP_OK.len().to_string()),
                ],
                VALID_GZIP_OK,
            ))
        } else {
            Answer::Close(response(
                "200 OK",
                &[("content-length", path.len().to_string())],
                path.as_bytes(),
            ))
        }
    })
    .await?;

    let bare = run(&format!(
        "return await probe(() => axios.get('http://127.0.0.1:{port}/echo', {{ params: {{ status: ['open', 'new'] }}, paramsSerializer: {{ indexes: null }} }}));"
    ))
    .await?;
    assert_eq!(bare["ok"], json!(true));
    assert_eq!(bare["data"], json!("/echo?status=open&status=new"));

    let indexed = run(&format!(
        "return await probe(() => axios.get('http://127.0.0.1:{port}/echo', {{ params: {{ a: [1, 2] }}, paramsSerializer: {{ indexes: true }} }}));"
    ))
    .await?;
    assert_eq!(indexed["ok"], json!(true));
    assert_eq!(indexed["data"], json!("/echo?a%5B0%5D=1&a%5B1%5D=2"));

    let dotted = run(&format!(
        "return await probe(() => axios.get('http://127.0.0.1:{port}/echo', {{ params: {{ filter: {{ status: 'open' }}, a: [1, 2] }}, paramsSerializer: {{ dots: true, indexes: true }} }}));"
    ))
    .await?;
    assert_eq!(dotted["ok"], json!(true));
    assert_eq!(
        dotted["data"],
        json!("/echo?filter.status=open&a.0=1&a.1=2")
    );

    // Unsupported paramsSerializer setting fails by name instead of being silently dropped.
    let unsupported = run(&format!(
        "return await probe(() => axios.get('http://127.0.0.1:{port}/echo', {{ params: {{ a: [1] }}, paramsSerializer: {{ metaTokens: false }} }}));"
    ))
    .await?;
    let err_msg = unsupported["message"].as_str().unwrap_or_default();
    assert!(
        err_msg.contains("paramsSerializer.metaTokens"),
        "expected error naming paramsSerializer.metaTokens, got: {unsupported}"
    );

    // `decompress: false` preserves raw gzip wire bytes and `content-encoding: gzip`.
    let raw_gzip = run(&format!(
        "const r = await axios.get('http://127.0.0.1:{port}/gzip', {{ decompress: false, responseType: 'arraybuffer' }}); return {{ status: r.status, encoding: r.headers['content-encoding'], bytes: Array.from(new Uint8Array(r.data)) }};"
    ))
    .await?;
    assert_eq!(raw_gzip["status"], json!(200));
    assert_eq!(raw_gzip["encoding"], json!("gzip"));
    assert_eq!(raw_gzip["bytes"], json!(VALID_GZIP_OK));
    Ok(())
}
