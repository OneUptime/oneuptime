//! Shared by the `router_*` test binaries: drives the notification router in
//! process and serves fake providers on `127.0.0.1:0` that record what they were
//! sent. Each binary uses part of it.
#![allow(dead_code)]

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::response::IntoResponse;
use axum::Router;
use http_body_util::BodyExt;
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::router::{notification_router, NotificationRouterState};
use parking_lot::Mutex;
use serde_json::Value;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;
pub type BoxError = Box<dyn std::error::Error>;

/// A router answer, read whole.
#[derive(Debug)]
pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The `error` of a `{ "error": "..." }` answer.
    pub fn error(&self) -> Result<String, BoxError> {
        Ok(self.json()?["error"]
            .as_str()
            .ok_or("the answer carries no error")?
            .to_owned())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// A failure answered as Node answers an `Error` it does not explain: `500`, its
/// sentence, and the request's reference, the provider's own words left out.
pub fn assert_unexplained(reply: &Reply) -> Result<(), BoxError> {
    assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
    let answer = reply.json()?;
    let reference = answer["reference"].as_str().ok_or("no reference")?;
    assert_eq!(reference.len(), 8);
    assert_eq!(
        answer["error"],
        format!("The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {reference}.")
    );
    Ok(())
}

pub fn router(state: NotificationRouterState) -> Router {
    keyed_router(Arc::new(state))
}

/// The router, each request it is sent carrying the cluster key its state expects,
/// as OneUptime's own services send it, unless the request names one itself.
pub fn keyed_router(state: Arc<NotificationRouterState>) -> Router {
    let key = state.cluster_key.expected_wire_key();
    notification_router(state).layer(axum::middleware::map_request(
        move |mut request: Request<Body>| {
            let key = key.clone();
            async move {
                let headers = request.headers_mut();
                if !headers.contains_key(CLUSTER_KEY_HEADER) {
                    if let Ok(value) = HeaderValue::from_str(&key) {
                        headers.insert(CLUSTER_KEY_HEADER, value);
                    }
                }
                request
            }
        },
    ))
}

pub async fn send(app: &Router, request: Request<Body>) -> Result<Reply, BoxError> {
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await?.to_bytes().to_vec();
    Ok(Reply {
        status,
        headers,
        body,
    })
}

pub async fn post_json(app: &Router, path: &str, body: &Value) -> Result<Reply, BoxError> {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    send(app, request).await
}

/// One request a fake provider was sent.
#[derive(Debug, Clone)]
pub struct Captured {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Captured {
    pub fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    /// The first value posted under `key` in a form-encoded body.
    pub fn form_value(&self, key: &str) -> Option<String> {
        url::form_urlencoded::parse(&self.body)
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// A fake provider on `127.0.0.1:0` that answers every request with one status and
/// JSON body, and records every request.
#[derive(Debug)]
pub struct FakeProvider {
    pub base_url: String,
    requests: Arc<Mutex<Vec<Captured>>>,
}

impl FakeProvider {
    pub async fn start(status: StatusCode, body: &str) -> Result<Self, std::io::Error> {
        let requests: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let answer = body.to_owned();
        let app = Router::new().fallback(move |request: Request<Body>| {
            let recorded = Arc::clone(&recorded);
            let answer = answer.clone();
            async move {
                let (parts, incoming) = request.into_parts();
                let body = incoming
                    .collect()
                    .await
                    .map(|collected| collected.to_bytes().to_vec())
                    .unwrap_or_default();
                recorded.lock().push(Captured {
                    method: parts.method.to_string(),
                    path: parts.uri.path().to_owned(),
                    query: parts.uri.query().map(str::to_owned),
                    headers: parts.headers,
                    body,
                });
                (status, [(header::CONTENT_TYPE, "application/json")], answer).into_response()
            }
        });
        Ok(Self {
            base_url: serve(app).await?,
            requests,
        })
    }

    pub fn requests(&self) -> Vec<Captured> {
        self.requests.lock().clone()
    }

    /// The only request the provider was sent.
    pub fn single_request(&self) -> Result<Captured, BoxError> {
        let requests = self.requests();
        match requests.as_slice() {
            [only] => Ok(only.clone()),
            _ => Err(format!("expected one request, got {}", requests.len()).into()),
        }
    }
}

/// Serves `app` on `127.0.0.1:0` and returns its base URL.
pub async fn serve(app: Router) -> Result<String, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{addr}"))
}

/// A mail transport that keeps what it is asked to send, and fails for the
/// recipients it is told to.
#[derive(Debug, Default)]
pub struct RecordingMailTransport {
    pub failing_recipients: Vec<String>,
    sent: Mutex<Vec<EmailMessage>>,
}

impl RecordingMailTransport {
    pub fn failing_for(recipients: &[&str]) -> Self {
        Self {
            failing_recipients: recipients.iter().map(|r| (*r).to_owned()).collect(),
            sent: Mutex::new(Vec::new()),
        }
    }

    pub fn sent(&self) -> Vec<EmailMessage> {
        self.sent.lock().clone()
    }
}

#[async_trait]
impl MailTransport for RecordingMailTransport {
    fn provider_name(&self) -> &'static str {
        "Recording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.failing_recipients.contains(&message.to) {
            return Err(EmailError::Transport(format!(
                "mailbox {} is unavailable",
                message.to
            )));
        }
        let mut sent = self.sent.lock();
        sent.push(message.clone());
        Ok(Some(format!("message-{}", sent.len())))
    }
}
