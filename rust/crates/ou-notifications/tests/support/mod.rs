//! Local fakes for the notification transports' tests: an HTTP server on
//! `127.0.0.1:0` that records every request and answers from a script, an address
//! nothing listens on, and a server that hangs up on every connection.
#![allow(dead_code)]

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::routing::any;
use axum::Router;
use ou_http_kit::testing::TestCa;
use ou_notifications::router::ProjectCallSmsConfigRecord;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket};
use tokio_rustls::TlsAcceptor;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One request the fake server received.
#[derive(Debug, Clone)]
pub struct Captured {
    pub method: Method,
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Captured {
    /// A header's value, or `""`.
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
    }

    /// The body as JSON.
    pub fn json(&self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// The body as a decoded form.
    pub fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(&self.body)
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect()
    }

    /// A form field's value, or `""`.
    pub fn form_field(&self, name: &str) -> String {
        self.form()
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
            .unwrap_or_default()
    }
}

/// One scripted answer.
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: StatusCode,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Answer {
    pub fn new(status: u16, body: impl Into<String>) -> Self {
        Self {
            status: StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            headers: Vec::new(),
            body: body.into(),
        }
    }

    pub fn json(status: u16, body: &serde_json::Value) -> Self {
        Self::new(status, body.to_string()).with_header("content-type", "application/json")
    }

    pub fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

/// A local HTTP server that records every request and answers each from `script` in
/// turn, its last answer once the script runs out.
#[derive(Debug, Clone)]
pub struct FakeServer {
    pub base: String,
    requests: Arc<Mutex<Vec<Captured>>>,
}

impl FakeServer {
    pub async fn start(script: Vec<Answer>) -> std::io::Result<Self> {
        Self::serve(TcpListener::bind("127.0.0.1:0").await?, script)
    }

    fn serve(listener: TcpListener, script: Vec<Answer>) -> std::io::Result<Self> {
        let requests: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let answers = Arc::new(Mutex::new(VecDeque::from(script)));
        let recorded = Arc::clone(&requests);
        let app = Router::new().fallback(any(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let recorded = Arc::clone(&recorded);
                let answers = Arc::clone(&answers);
                async move {
                    recorded.lock().push(Captured {
                        method,
                        path: uri.path().to_owned(),
                        query: uri.query().map(str::to_owned),
                        headers,
                        body,
                    });
                    let answer = {
                        let mut answers = answers.lock();
                        if answers.len() > 1 {
                            answers.pop_front()
                        } else {
                            answers.front().cloned()
                        }
                    }
                    .unwrap_or_else(|| Answer::new(200, ""));
                    let mut response_headers = HeaderMap::new();
                    for (name, value) in answer.headers {
                        // Bytes as they are: obs-text included, as some servers send it.
                        if let Ok(value) = axum::http::HeaderValue::from_bytes(value.as_bytes()) {
                            response_headers.insert(name, value);
                        }
                    }
                    (answer.status, response_headers, answer.body)
                }
            },
        ));
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            base: format!("http://{addr}"),
            requests,
        })
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<Captured> {
        self.requests.lock().clone()
    }

    /// The `index`-th request received.
    pub fn request(&self, index: usize) -> Result<Captured, String> {
        self.requests
            .lock()
            .get(index)
            .cloned()
            .ok_or_else(|| format!("no request #{index}"))
    }

    pub fn hits(&self) -> usize {
        self.requests.lock().len()
    }
}

/// A local port held but not listened on: every connection to it is refused — nothing
/// of a request is sent — and no other test can take it while this lives. Reads as its
/// base URL.
#[derive(Debug)]
pub struct RefusedPort {
    socket: TcpSocket,
    url: String,
}

impl RefusedPort {
    /// Starts listening at the port that refused: a server that comes up late.
    pub fn start_server(self, script: Vec<Answer>) -> std::io::Result<FakeServer> {
        FakeServer::serve(self.socket.listen(1_024)?, script)
    }
}

impl std::ops::Deref for RefusedPort {
    type Target = str;

    fn deref(&self) -> &str {
        &self.url
    }
}

impl std::fmt::Display for RefusedPort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.url)
    }
}

/// A base URL every connection to is refused, for as long as it lives.
pub async fn refused_url() -> std::io::Result<RefusedPort> {
    let socket = TcpSocket::new_v4()?;
    socket.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))?;
    let url = format!("http://{}", socket.local_addr()?);
    Ok(RefusedPort { socket, url })
}

/// A server that reads each request and hangs up without answering: the request
/// reached it, so it must never be sent again. Counts the connections it took.
pub async fn hang_up_server() -> std::io::Result<(String, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            drop(socket);
        }
    });
    Ok((format!("http://{addr}"), connections))
}

/// Where `bytes` holds `needle` first.
fn find(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes
        .windows(needle.len())
        .position(|window| window == needle)
}

/// An HTTPS server on 127.0.0.1 presenting a certificate `ca` signed for `names`, answering
/// every request it reads in full 200: its base URL, and how many it took.
pub async fn https_server(
    ca: &TestCa,
    names: &[&str],
) -> Result<(String, Arc<AtomicUsize>), Box<dyn std::error::Error + Send + Sync>> {
    let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(names)?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("https://127.0.0.1:{}", listener.local_addr()?.port());
    let taken = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&taken);
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let (acceptor, counted) = (acceptor.clone(), Arc::clone(&counted));
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(socket).await else {
                    return;
                };
                let mut read = Vec::new();
                let mut chunk = [0_u8; 4096];
                // The request's head, then as much body as it says it has.
                loop {
                    let Ok(count) = stream.read(&mut chunk).await else {
                        return;
                    };
                    if count == 0 {
                        return;
                    }
                    read.extend_from_slice(&chunk[..count]);
                    let Some(end) = find(&read, b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&read[..end]).to_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if read.len() >= end + 4 + length {
                        break;
                    }
                }
                counted.fetch_add(1, Ordering::SeqCst);
                let answer = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                let _ = stream.write_all(answer).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    Ok((base, taken))
}

/// What a project saved for `provider` (Node's name of it) with the dashboard's form.
pub fn project_config(
    provider: &str,
    settings: serde_json::Value,
    secrets: &serde_json::Value,
) -> ProjectCallSmsConfigRecord {
    ProjectCallSmsConfigRecord {
        id: "c2b7d1c4-0c39-4a8c-9e6a-6d2f0e7a1b22".to_owned(),
        project_id: "5a0d4d6e-6c0e-4e38-8a55-1f8f5f0b9c11".to_owned(),
        provider_type: Some(provider.to_owned()),
        twilio_account_sid: None,
        twilio_auth_token: None,
        twilio_primary_phone_number: None,
        twilio_call_voice: None,
        provider_config: Some(settings),
        provider_secrets: Some(secrets.to_string()),
    }
}
