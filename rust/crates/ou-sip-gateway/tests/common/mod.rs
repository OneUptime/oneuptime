//! What the gateway's tests share: an HTTP server standing in for the app
//! (it records what the gateway posts and answers as told), a JSON client,
//! and SIP helpers for the PBXs the tests play.

#![allow(dead_code)]

pub mod calls;

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::Value;
use tokio::net::{TcpListener, ToSocketAddrs, UdpSocket};
use tokio::task::JoinHandle;

use ou_sip_gateway::sip_message::{serialize_sip_request, serialize_sip_response, SipMessage};

pub mod proxy;
pub mod telephone_system;

pub type TestError = Box<dyn std::error::Error + Send + Sync>;
pub type TestResult = Result<(), TestError>;

/// One request the app's stand-in received.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub path: String,
    pub signature: Option<String>,
    pub raw_body: String,
    pub json: Value,
}

/// The status and the text a request is answered with.
type Responder = Arc<dyn Fn(&str, &Value) -> (u16, String) + Send + Sync>;

/// An HTTP server standing in for the app: it records every POST and answers
/// with what its responder returns, as JSON.
pub struct HttpRecorder {
    pub base_url: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
    responder: Arc<Mutex<Responder>>,
    task: JoinHandle<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl HttpRecorder {
    pub async fn start() -> Result<Self, TestError> {
        Self::start_on("127.0.0.1:0").await
    }

    /// One that listens on `address`: the app that comes back.
    pub async fn start_on(address: impl ToSocketAddrs) -> Result<Self, TestError> {
        let listener = TcpListener::bind(address).await?;
        let base_url = format!("http://{}", listener.local_addr()?);
        let requests: Arc<Mutex<Vec<Recorded>>> = Arc::new(Mutex::new(Vec::new()));
        let responder: Arc<Mutex<Responder>> =
            Arc::new(Mutex::new(Arc::new(|_: &str, _: &Value| {
                (200, r#"{"ok":true}"#.to_string())
            })));
        let (task_requests, task_responder) = (Arc::clone(&requests), Arc::clone(&responder));
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    continue;
                };
                let requests = Arc::clone(&task_requests);
                let responder = Arc::clone(&task_responder);
                tokio::spawn(async move {
                    let service =
                        service_fn(move |request: http::Request<hyper::body::Incoming>| {
                            let requests = Arc::clone(&requests);
                            let responder = Arc::clone(&responder);
                            async move {
                                let path = request.uri().path().to_string();
                                let signature = request
                                    .headers()
                                    .get("x-oneuptime-signature")
                                    .and_then(|value| value.to_str().ok())
                                    .map(str::to_string);
                                let body = request
                                    .into_body()
                                    .collect()
                                    .await
                                    .map(|collected| collected.to_bytes())
                                    .unwrap_or_default();
                                let raw_body = String::from_utf8_lossy(&body).into_owned();
                                let json = serde_json::from_str(&raw_body).unwrap_or(Value::Null);
                                let (status, answer) = {
                                    let responder = lock(&responder).clone();
                                    responder(&path, &json)
                                };
                                lock(&requests).push(Recorded {
                                    path,
                                    signature,
                                    raw_body,
                                    json,
                                });
                                let mut response =
                                    http::Response::new(Full::new(Bytes::from(answer)));
                                *response.status_mut() =
                                    http::StatusCode::from_u16(status).unwrap_or_default();
                                response.headers_mut().insert(
                                    http::header::CONTENT_TYPE,
                                    http::HeaderValue::from_static("application/json"),
                                );
                                Ok::<_, Infallible>(response)
                            }
                        });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Ok(Self {
            base_url,
            requests,
            responder,
            task,
        })
    }

    /// Answers each request with `responder(path, json)`.
    pub fn respond_with(&self, responder: impl Fn(&str, &Value) -> String + Send + Sync + 'static) {
        self.answer_with(move |path, json| (200, responder(path, json)));
    }

    /// Answers each request with the status and the text of `responder(path, json)`.
    pub fn answer_with(
        &self,
        responder: impl Fn(&str, &Value) -> (u16, String) + Send + Sync + 'static,
    ) {
        *lock(&self.responder) = Arc::new(responder);
    }

    pub fn recorded(&self) -> Vec<Recorded> {
        lock(&self.requests).clone()
    }

    pub fn clear(&self) {
        lock(&self.requests).clear();
    }

    pub fn find(&self, path: &str) -> Option<Recorded> {
        self.recorded()
            .into_iter()
            .find(|request| request.path == path)
    }

    /// The first request to `path`, waiting up to `limit` for it.
    pub async fn wait_for(&self, path: &str, limit: Duration) -> Option<Recorded> {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            if let Some(found) = self.find(path) {
                return Some(found);
            }
            if tokio::time::Instant::now() >= deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for HttpRecorder {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A client of the tests' own, with no proxy.
pub fn http() -> Result<reqwest::Client, TestError> {
    Ok(reqwest::Client::builder().no_proxy().build()?)
}

/// POSTs `body` as JSON to `url`, signed with `secret` when there is one:
/// the status and the JSON answered.
pub async fn post_json(
    url: &str,
    body: &Value,
    secret: Option<&str>,
) -> Result<(u16, Value), TestError> {
    let raw = body.to_string();
    let mut request = http()?
        .post(url)
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(raw.clone());
    if let Some(secret) = secret {
        request = request.header(
            "X-OneUptime-Signature",
            ou_sip_gateway::sign_gateway_body(&raw, secret),
        );
    }
    let response = request.send().await?;
    let status = response.status().as_u16();
    let json = response.json::<Value>().await.unwrap_or(Value::Null);
    Ok((status, json))
}

/// GETs `url`: the status and the JSON answered.
pub async fn get_json(url: &str) -> Result<(u16, Value), TestError> {
    let response = http()?.get(url).send().await?;
    let status = response.status().as_u16();
    let json = response.json::<Value>().await.unwrap_or(Value::Null);
    Ok((status, json))
}

/// A UDP socket on loopback.
pub async fn udp() -> Result<Arc<UdpSocket>, TestError> {
    Ok(Arc::new(UdpSocket::bind("127.0.0.1:0").await?))
}

pub fn port_of(socket: &UdpSocket) -> Result<u16, TestError> {
    Ok(socket.local_addr()?.port())
}

/// A response to `request` that copies its Via, Record-Route, From, Call-ID and
/// CSeq, with `to` as its To.
pub fn reply(
    request: &SipMessage,
    code: u16,
    reason: &str,
    to: &str,
    extra: &[(&str, &str)],
    body: Option<&str>,
) -> Vec<u8> {
    let mut headers: Vec<(&str, &str)> = Vec::new();
    for (name, copied) in [("Via", "via"), ("Record-Route", "record-route")] {
        let values = request.header_values(copied).iter();
        headers.extend(values.map(|value| (name, value.as_str())));
    }
    headers.extend([
        ("From", request.header("from").unwrap_or_default()),
        ("To", to),
        ("Call-ID", request.header("call-id").unwrap_or_default()),
        ("CSeq", request.header("cseq").unwrap_or_default()),
    ]);
    headers.extend_from_slice(extra);
    serialize_sip_response(code, reason, &headers, body)
}

/// What confirms the 200 OK of a call.
pub fn ack(answer: &SipMessage) -> Vec<u8> {
    let copied = |name: &str| answer.header(name).unwrap_or_default();
    serialize_sip_request(
        "ACK",
        "sip:oncall@127.0.0.1",
        &[
            ("Via", "SIP/2.0/UDP 127.0.0.1;branch=z9hG4bKack"),
            ("From", copied("from")),
            ("To", copied("to")),
            ("Call-ID", copied("call-id")),
            ("CSeq", &copied("cseq").replace("INVITE", "ACK")),
        ],
        None,
    )
}

/// Receives one datagram, up to `limit`.
pub async fn recv_from(socket: &UdpSocket, limit: Duration) -> Option<(Vec<u8>, SocketAddr)> {
    let mut buf = vec![0_u8; 65_536];
    match tokio::time::timeout(limit, socket.recv_from(&mut buf)).await {
        Ok(Ok((len, from))) => Some((buf[..len].to_vec(), from)),
        _ => None,
    }
}

/// Waits up to `limit` for `done` to hold.
pub async fn eventually(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// A shared value the tests' PBXs and their assertions both see.
#[derive(Debug, Default)]
pub struct Shared<T>(Mutex<T>);

impl<T: Clone> Shared<T> {
    pub fn new(value: T) -> Arc<Self> {
        Arc::new(Self(Mutex::new(value)))
    }

    pub fn get(&self) -> T {
        lock(&self.0).clone()
    }

    pub fn set(&self, value: T) {
        *lock(&self.0) = value;
    }

    pub fn update(&self, change: impl FnOnce(&mut T)) {
        change(&mut lock(&self.0));
    }
}

/// The digest a PBX expects, as the Node.js tests' `verifyDigestHeader` computed it.
pub fn digest_hex(sha256: bool, input: &str) -> String {
    use md5::Digest as _;
    if sha256 {
        hex::encode(sha2::Sha256::digest(input.as_bytes()))
    } else {
        hex::encode(md5::Md5::digest(input.as_bytes()))
    }
}

/// The quoted or bare value of `name=` in a Digest answer.
pub fn digest_param(header: &str, name: &str) -> Option<String> {
    let start = header.find(&format!("{name}="))? + name.len() + 1;
    let rest = &header[start..];
    if let Some(quoted) = rest.strip_prefix('"') {
        Some(quoted[..quoted.find('"')?].to_string())
    } else {
        Some(
            rest[..rest
                .find(|c: char| c == ',' || c.is_whitespace())
                .unwrap_or(rest.len())]
                .to_string(),
        )
    }
}

/// Whether a Digest answer is right for these credentials.
#[allow(clippy::too_many_arguments)]
pub fn verify_digest(
    header: &str,
    sha256: bool,
    username: &str,
    password: &str,
    realm: &str,
    nonce: &str,
    method: &str,
    uri: &str,
    with_qop: bool,
) -> bool {
    if digest_param(header, "username").as_deref() != Some(username) {
        return false;
    }
    let Some(response) = digest_param(header, "response") else {
        return false;
    };
    let ha1 = digest_hex(sha256, &format!("{username}:{realm}:{password}"));
    let ha2 = digest_hex(sha256, &format!("{method}:{uri}"));
    let expected = if with_qop {
        let (Some(cnonce), Some(nc)) = (digest_param(header, "cnonce"), digest_param(header, "nc"))
        else {
            return false;
        };
        digest_hex(sha256, &format!("{ha1}:{nonce}:{nc}:{cnonce}:auth:{ha2}"))
    } else {
        digest_hex(sha256, &format!("{ha1}:{nonce}:{ha2}"))
    };
    response.to_lowercase() == expected
}
