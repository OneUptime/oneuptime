//! How the Cloud AI agent talks HTTP (Node's `Executors/Cloud/CloudHttp.ts`): one request in, one
//! answer (or a [`CloudTransportError`]) out, through a [`CloudTransport`] tests replace with a
//! fake.
//!
//! Two roads, chosen by the URL:
//! - `https://` (the cloud's APIs: AWS, Azure Resource Manager, Google Cloud): through the egress
//!   proxy the agent's environment names, so an agent that reaches the internet only through a
//!   proxy reaches its cloud's APIs the same way; TLS stays end to end.
//! - `http://` (the credential and metadata endpoints: the ECS container credentials, the
//!   Container Apps identity endpoint, Azure's IMDS, Google's metadata server): a connection of
//!   its own, NEVER a proxy - a proxy would answer from its own host and would see the tokens in
//!   the clear. They are link-local or loopback addresses, which only the platform answers.
//!
//! Both: no redirect is ever followed, the whole call is bounded by its timeout, and the answer
//! is read up to its size limit (anything beyond is dropped and `truncated` says so).

use ou_config::EnvSource;
use reqwest::header::CONTENT_LENGTH;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// A method the agent sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudHttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
}

impl CloudHttpMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            CloudHttpMethod::Get => "GET",
            CloudHttpMethod::Post => "POST",
            CloudHttpMethod::Put => "PUT",
            CloudHttpMethod::Patch => "PATCH",
            CloudHttpMethod::Delete => "DELETE",
        }
    }

    /// Whether a request of this method is about what its body says, so that one without a body
    /// has to say that it has none.
    const fn is_about_its_body(self) -> bool {
        matches!(
            self,
            CloudHttpMethod::Post | CloudHttpMethod::Put | CloudHttpMethod::Patch
        )
    }
}

/// One request exactly as it is sent (`CloudHttpRequest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudHttpRequest {
    pub method: CloudHttpMethod,
    /// Absolute, query string included.
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// `None`: no body.
    pub body: Option<String>,
    pub timeout: Duration,
    pub max_response_bytes: usize,
}

impl CloudHttpRequest {
    /// A header it carries, by name in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// One answer (`CloudHttpResponse`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CloudHttpResponse {
    pub status: u16,
    /// Header names lowercased.
    pub headers: BTreeMap<String, String>,
    /// At most the request's limit of the body, as UTF-8.
    pub body: String,
    pub truncated: bool,
}

impl CloudHttpResponse {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }
}

/// Why a call got no answer (`CloudTransportFailureKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudTransportFailureKind {
    /// No connection (refused, unresolvable, unreachable, TLS): the request was never sent.
    Connect,
    /// No (complete) answer in time: it may have been sent.
    Timeout,
    /// The connection failed after the request went out.
    Reset,
}

/// A call that got no answer (`CloudTransportError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudTransportError {
    pub kind: CloudTransportFailureKind,
    pub message: String,
}

impl CloudTransportError {
    pub fn new(kind: CloudTransportFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// The request may have reached the API (and a change may have landed).
    pub fn may_have_been_sent(&self) -> bool {
        self.kind != CloudTransportFailureKind::Connect
    }
}

/// What a transport answers.
pub type CloudTransportFuture =
    Pin<Box<dyn Future<Output = Result<CloudHttpResponse, CloudTransportError>> + Send>>;

/// Sends one request (`CloudTransport`): the real one, or a test's fake.
pub type CloudTransport = Arc<dyn Fn(CloudHttpRequest) -> CloudTransportFuture + Send + Sync>;

/// The most of an answer the agent reads (`MAX_CLOUD_RESPONSE_BYTES`).
pub const MAX_CLOUD_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// The longest text from an API quoted in a message (`MAX_CLOUD_MESSAGE_CHARS`).
pub const MAX_CLOUD_MESSAGE_CHARS: usize = 500;

/// The error chain of a failed call, as one line.
fn describe_reqwest_error(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        let said = cause.to_string();
        if !text.contains(&said) {
            text.push_str(": ");
            text.push_str(&said);
        }
        source = cause.source();
    }
    text
}

async fn send_with(
    client: &reqwest::Client,
    request: CloudHttpRequest,
) -> Result<CloudHttpResponse, CloudTransportError> {
    let method = match request.method {
        CloudHttpMethod::Get => reqwest::Method::GET,
        CloudHttpMethod::Post => reqwest::Method::POST,
        CloudHttpMethod::Put => reqwest::Method::PUT,
        CloudHttpMethod::Patch => reqwest::Method::PATCH,
        CloudHttpMethod::Delete => reqwest::Method::DELETE,
    };
    let timeout = request.timeout.max(Duration::from_millis(1));
    let mut builder = client.request(method, &request.url).timeout(timeout);
    for (name, value) in &request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    if let Some(body) = request.body.clone() {
        builder = builder.body(body);
    }
    // Google Cloud and Azure ask every change for its length, also one without a body, and the
    // library leaves that one's out on HTTP/1.1.
    let has_no_body = request.body.as_deref().is_none_or(str::is_empty);
    if has_no_body && request.method.is_about_its_body() {
        builder = builder.header(CONTENT_LENGTH, "0");
    }
    let call = async {
        let mut response = builder.send().await.map_err(|error| {
            let kind = if error.is_timeout() {
                CloudTransportFailureKind::Timeout
            } else if error.is_connect() || error.is_builder() {
                CloudTransportFailureKind::Connect
            } else {
                CloudTransportFailureKind::Reset
            };
            CloudTransportError::new(kind, describe_reqwest_error(&error))
        })?;
        let status = response.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in response.headers() {
            let value = String::from_utf8_lossy(value.as_bytes()).to_string();
            headers
                .entry(name.as_str().to_lowercase())
                .and_modify(|existing: &mut String| {
                    existing.push_str(", ");
                    existing.push_str(&value);
                })
                .or_insert(value);
        }
        let mut body: Vec<u8> = Vec::new();
        let mut truncated = false;
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    let room = request.max_response_bytes.saturating_sub(body.len());
                    if chunk.len() > room {
                        body.extend_from_slice(chunk.get(..room).unwrap_or_default());
                        truncated = true;
                        break;
                    }
                    body.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(error) => {
                    let kind = if error.is_timeout() {
                        CloudTransportFailureKind::Timeout
                    } else {
                        CloudTransportFailureKind::Reset
                    };
                    return Err(CloudTransportError::new(
                        kind,
                        if kind == CloudTransportFailureKind::Timeout {
                            format!("no complete answer within {}ms", timeout.as_millis())
                        } else {
                            describe_reqwest_error(&error)
                        },
                    ));
                }
            }
        }
        Ok(CloudHttpResponse {
            status,
            headers,
            body: String::from_utf8_lossy(&body).to_string(),
            truncated,
        })
    };
    match tokio::time::timeout(timeout, call).await {
        Ok(answer) => answer,
        Err(_) => Err(CloudTransportError::new(
            CloudTransportFailureKind::Timeout,
            format!("no answer within {}ms", timeout.as_millis()),
        )),
    }
}

/// The real transport (`cloudTransport`): the cloud's APIs through the egress proxy the
/// environment names, a direct connection for the platform's metadata endpoints. Never a
/// redirect.
pub fn cloud_transport(env: &EnvSource) -> Result<CloudTransport, String> {
    let read = |upper: &str, lower: &str| {
        env.get_non_empty(upper)
            .or_else(|| env.get_non_empty(lower))
    };
    let api = crate::framework::build_http_client_with_proxy(
        read("HTTP_PROXY", "http_proxy").as_deref(),
        read("HTTPS_PROXY", "https_proxy").as_deref(),
        read("NO_PROXY", "no_proxy").as_deref(),
        Duration::from_secs(60),
        false,
    )
    .map_err(|error| format!("the agent could not build its HTTP client: {error}"))?;
    let direct = crate::framework::agent_http_builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|error| format!("the agent could not build its HTTP client: {error}"))?;
    Ok(Arc::new(move |request: CloudHttpRequest| {
        let client = if request.url.starts_with("http://") {
            direct.clone()
        } else {
            api.clone()
        };
        Box::pin(async move { send_with(&client, request).await })
    }))
}

// ---- Reading answers ------------------------------------------------------------------------

/// The answer's JSON, or `None` when it is not JSON (or was cut) (`parseJsonBody`).
pub fn parse_json_body(response: &CloudHttpResponse) -> Option<Value> {
    if response.truncated || response.body.trim().is_empty() {
        return None;
    }
    serde_json::from_str(&response.body).ok()
}

/// The answer's JSON object, or `None` (`isPlainObject(parseJsonBody(...))`).
pub fn parse_json_object(response: &CloudHttpResponse) -> Option<Map<String, Value>> {
    match parse_json_body(response) {
        Some(Value::Object(object)) => Some(object),
        _ => None,
    }
}

/// A string member (`readString`).
pub fn read_string<'a>(object: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    object
        .and_then(|object| object.get(key))
        .and_then(Value::as_str)
}

/// An object member (`readObject`).
pub fn read_object<'a>(
    object: Option<&'a Map<String, Value>>,
    key: &str,
) -> Option<&'a Map<String, Value>> {
    object
        .and_then(|object| object.get(key))
        .and_then(Value::as_object)
}

/// An array member, or none (`readArray`).
pub fn read_array<'a>(object: Option<&'a Map<String, Value>>, key: &str) -> &'a [Value] {
    object
        .and_then(|object| object.get(key))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A whole number, or a string of digits as Google Cloud writes int64s (`readInteger`).
pub fn read_integer(object: Option<&Map<String, Value>>, key: &str) -> Option<i64> {
    match object.and_then(|object| object.get(key))? {
        Value::Number(number) => number.as_i64().or_else(|| {
            number
                .as_f64()
                .filter(|value| value.fract() == 0.0)
                .map(|value| value as i64)
        }),
        Value::String(text) => {
            let digits = text.strip_prefix('-').unwrap_or(text);
            if (1..=15).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
            {
                text.parse().ok()
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Text from an API, on one line and cut when long (`shortenCloudText`).
pub fn shorten_cloud_text(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.encode_utf16().count() > MAX_CLOUD_MESSAGE_CHARS {
        format!(
            "{}...",
            ou_resource_policy::core::utf16_prefix(&flat, MAX_CLOUD_MESSAGE_CHARS)
        )
    } else {
        flat
    }
}

/// Whether an `http://` endpoint is one only the platform answers: a loopback address (the
/// Container Apps identity endpoint, a sidecar) or a link-local one (169.254.169.254, the ECS
/// endpoints; metadata.google.internal resolves there too) (`isPlatformHost`).
pub fn is_platform_host(host: &str) -> bool {
    let bare = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    if matches!(
        bare.as_str(),
        "localhost" | "::1" | "metadata.google.internal"
    ) {
        return true;
    }
    if let Ok(address) = bare.parse::<Ipv4Addr>() {
        let [first, second, ..] = address.octets();
        return first == 127 || (first == 169 && second == 254);
    }
    if let Ok(address) = bare.parse::<Ipv6Addr>() {
        let segments = address.segments();
        return address == Ipv6Addr::LOCALHOST
            || segments.first().is_some_and(|first| *first == 0xfe80)
            || address == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x23);
    }
    false
}

/// Whether a header value is one line of printable text (`isHeaderSafe`).
pub fn is_header_safe(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_http_kit::testing::{run_again, TestCa};
    use std::io;
    use tokio::io::{
        AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
    };
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    /// Where the child of the test below finds its two servers.
    const SERVERS: &str = "OU_AGENT_TEST_CLOUD_SERVERS";

    /// A request's method and its body, and the lengths it has to state.
    const REQUESTS: [(CloudHttpMethod, Option<&str>, &str); 7] = [
        (CloudHttpMethod::Post, None, r#"["0"]"#),
        (CloudHttpMethod::Post, Some(""), r#"["0"]"#),
        (CloudHttpMethod::Post, Some("{}"), r#"["2"]"#),
        (CloudHttpMethod::Put, None, r#"["0"]"#),
        (CloudHttpMethod::Patch, None, r#"["0"]"#),
        (CloudHttpMethod::Get, None, "[]"),
        (CloudHttpMethod::Delete, None, "[]"),
    ];

    /// Answers the request on `stream` with its first line and the lengths it states.
    async fn mirror(stream: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
        let mut stream = BufReader::new(stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if stream.read_line(&mut head).await? == 0 {
                return Ok(());
            }
        }
        let lengths: Vec<&str> = head
            .lines()
            .filter_map(|line| line.strip_prefix("content-length: "))
            .collect();
        let length = lengths.first().and_then(|length| length.parse().ok());
        let mut body = vec![0_u8; length.unwrap_or(0)];
        stream.read_exact(&mut body).await?;
        let said = format!("{} {lengths:?}", head.lines().next().unwrap_or_default());
        let answer = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{said}",
            said.len()
        );
        stream.write_all(answer.as_bytes()).await?;
        stream.shutdown().await
    }

    /// A server on 127.0.0.1 that answers with [`mirror`], over `tls` if there is one: its port.
    async fn serve(tls: Option<TlsAcceptor>) -> io::Result<u16> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let tls = tls.clone();
                tokio::spawn(async move {
                    match tls {
                        Some(tls) => mirror(tls.accept(stream).await?).await,
                        None => mirror(stream).await,
                    }
                });
            }
        });
        Ok(port)
    }

    /// The client the agent has for a cloud's API, and the one for the platform's own addresses,
    /// in a process that trusts the test's certificate. The API offers HTTP/2 too, and the agent
    /// speaks HTTP/1.1 to it whatever its HTTP library was built with.
    #[tokio::test]
    async fn a_change_without_a_body_states_a_length_of_0(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if let Ok(servers) = std::env::var(SERVERS) {
            let send = cloud_transport(&EnvSource::new())?;
            for server in servers.split(' ') {
                for (method, body, lengths) in REQUESTS {
                    let answer = send(CloudHttpRequest {
                        method,
                        url: format!("{server}/vm-1/stop"),
                        headers: Vec::new(),
                        body: body.map(str::to_string),
                        timeout: Duration::from_secs(20),
                        max_response_bytes: 1_000,
                    })
                    .await
                    .map_err(|error| error.message)?;
                    let arrived = format!("{} /vm-1/stop HTTP/1.1 {lengths}", method.as_str());
                    assert_eq!(answer.body, arrived, "{server} with {body:?}");
                }
            }
            return Ok(());
        }

        let ca = TestCa::new("A cloud's API")?;
        let trusted = ca.pem_file()?;
        let mut tls = ca.server_config(&["127.0.0.1"])?;
        tls.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let api = serve(Some(TlsAcceptor::from(Arc::new(tls)))).await?;
        let platform = serve(None).await?;
        let servers = format!("https://127.0.0.1:{api} http://127.0.0.1:{platform}");
        run_again(
            "cloud_ai::http::tests::a_change_without_a_body_states_a_length_of_0",
            &[
                (SERVERS, servers.into()),
                (
                    "NODE_EXTRA_CA_CERTS",
                    trusted.path().as_os_str().to_os_string(),
                ),
            ],
            &["SSL_CERT_FILE", "SSL_CERT_DIR"],
        )
        .await?;
        Ok(())
    }

    #[test]
    fn only_the_platforms_own_addresses_are_reached_without_a_proxy() {
        for host in [
            "localhost",
            "127.0.0.1",
            "169.254.169.254",
            "169.254.170.2",
            "[::1]",
            "metadata.google.internal",
            "fe80::1",
            "[fd00:ec2::23]",
        ] {
            assert!(is_platform_host(host), "{host}");
        }
        for host in [
            "10.0.0.1",
            "example.com",
            "169.255.0.1",
            "fd00:ec2::24",
            "metadata.google.internal.evil",
        ] {
            assert!(!is_platform_host(host), "{host}");
        }
    }

    #[test]
    fn an_answer_is_read_as_node_read_it() {
        let response = CloudHttpResponse {
            status: 200,
            body: "{\"a\":\"x\",\"n\":\"12\",\"m\":7}".to_string(),
            ..CloudHttpResponse::default()
        };
        let object = parse_json_object(&response);
        assert_eq!(read_string(object.as_ref(), "a"), Some("x"));
        assert_eq!(read_integer(object.as_ref(), "n"), Some(12));
        assert_eq!(read_integer(object.as_ref(), "m"), Some(7));
        assert_eq!(read_integer(object.as_ref(), "a"), None);
        let cut = CloudHttpResponse {
            truncated: true,
            ..response
        };
        assert_eq!(parse_json_body(&cut), None);
        assert_eq!(shorten_cloud_text("  a \n\t b  "), "a b");
        assert_eq!(shorten_cloud_text(&"x".repeat(600)).len(), 503);
        assert!(!is_header_safe("a\nb"));
        assert!(!is_header_safe(""));
        assert!(is_header_safe("Bearer abc"));
    }

    #[tokio::test]
    async fn send_with_classifies_mid_body_reset_and_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let reset_listener = TcpListener::bind("127.0.0.1:0").await?;
        let reset_port = reset_listener.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = reset_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nshort")
                    .await;
                let _ = socket.shutdown().await;
            }
        });

        let stall_listener = TcpListener::bind("127.0.0.1:0").await?;
        let stall_port = stall_listener.local_addr()?.port();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = stall_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npart")
                    .await;
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?;

        let reset_err = send_with(
            &client,
            CloudHttpRequest {
                method: CloudHttpMethod::Get,
                url: format!("http://127.0.0.1:{reset_port}/truncated"),
                headers: Vec::new(),
                body: None,
                timeout: Duration::from_secs(5),
                max_response_bytes: 1_024,
            },
        )
        .await
        .err()
        .ok_or("expected mid-body reset")?;
        assert_eq!(reset_err.kind, CloudTransportFailureKind::Reset);

        let timeout_err = send_with(
            &client,
            CloudHttpRequest {
                method: CloudHttpMethod::Get,
                url: format!("http://127.0.0.1:{stall_port}/stalled"),
                headers: Vec::new(),
                body: None,
                timeout: Duration::from_millis(80),
                max_response_bytes: 1_024,
            },
        )
        .await
        .err()
        .ok_or("expected mid-body timeout")?;
        assert_eq!(timeout_err.kind, CloudTransportFailureKind::Timeout);
        Ok(())
    }
}
