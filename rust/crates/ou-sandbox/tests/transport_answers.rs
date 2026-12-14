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
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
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
            _ => Ok(vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2)), v4]),
        }
    }
}

/// Runs `script` after [`PROBE`], with the loopback addresses allowed, and
/// returns what it returned, without the headers Node's servers added.
async fn run(script: &str) -> Result<Value, String> {
    let policy = SsrfPolicy {
        allowlist: ["127.0.0.0/8", "::1"]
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
    Ok(comparable(result.return_value))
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
            format!("return await probe(() => axios.get('{}'));", url("/m8")),
            body_error(
                "Remote response exceeded the allowed serialized size.",
                (200, "OK"),
                json!({ "content-length": "8388608" }),
                "",
                get_config(&url("/m8"), max),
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
        comparable(refused.return_value),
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
        "by_default_a_script_trusts_the_certificates_node_extra_ca_certs_names",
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
