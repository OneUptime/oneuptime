//! A stand-in for a marketplace's API on 127.0.0.1: it records every request it
//! is sent, as sent, and answers each with the next answer queued (`200 {}` when
//! none is).

#![allow(dead_code)]

use axum::body::Bytes;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::Router;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

/// One request, as the fake received it.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub uri: String,
    pub headers: HeaderMap,
    pub body: String,
}

impl Seen {
    /// A header's value, `""` when it was not sent.
    pub fn header(&self, name: &str) -> String {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }

    /// The body as JSON.
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }

    /// The body as form fields.
    pub fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    /// One form field.
    pub fn field(&self, name: &str) -> String {
        self.form()
            .into_iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
            .unwrap_or_default()
    }
}

/// The fake: what it saw, and what it answers next.
#[derive(Debug, Clone, Default)]
pub struct FakeMarketplace {
    seen: Arc<Mutex<Vec<Seen>>>,
    answers: Arc<Mutex<VecDeque<(u16, String)>>>,
}

impl FakeMarketplace {
    /// Queues an answer.
    pub fn answer(&self, status: u16, body: impl Into<String>) {
        self.answers.lock().push_back((status, body.into()));
    }

    /// Queues a JSON answer.
    pub fn answer_json(&self, status: u16, body: Value) {
        self.answer(status, body.to_string());
    }

    /// Every request received so far.
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    /// The last request received.
    pub fn last(&self) -> Option<Seen> {
        self.seen.lock().last().cloned()
    }

    /// Every request received, once `count` have arrived: for what is sent in the background.
    pub async fn arrived(&self, count: usize) -> Vec<Seen> {
        for _ in 0..600 {
            if self.seen.lock().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        self.seen()
    }

    /// The texts it was sent as a Slack webhook, once `count` have arrived (such posts go in the
    /// background, each on its own), in order.
    pub async fn slack_texts(&self, count: usize) -> Vec<String> {
        let text = |seen: Seen| {
            let message = seen.json();
            let text = message["blocks"][0]["text"]["text"].as_str();
            text.unwrap_or_default().to_string()
        };
        let mut texts: Vec<String> = self.arrived(count).await.into_iter().map(text).collect();
        texts.sort();
        texts
    }

    /// Forgets what it saw.
    pub fn clear(&self) {
        self.seen.lock().clear();
    }

    /// Serves on 127.0.0.1 and returns its origin (`http://127.0.0.1:port`).
    pub async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
        let fake = self.clone();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
                let fake = fake.clone();
                async move {
                    fake.seen.lock().push(Seen {
                        method: method.to_string(),
                        uri: uri.to_string(),
                        headers,
                        body: String::from_utf8_lossy(&body).into_owned(),
                    });
                    let (status, body) = fake
                        .answers
                        .lock()
                        .pop_front()
                        .unwrap_or((200, "{}".to_string()));
                    (StatusCode::from_u16(status).unwrap_or(StatusCode::OK), body)
                }
            },
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(format!("http://{addr}"))
    }
}

/// An origin nothing listens on: port 1, which only root may listen on and nothing here does.
/// A free port picked and let go could be taken by another test's server meanwhile, which
/// would then answer.
pub async fn closed_origin() -> Result<String, Box<dyn std::error::Error>> {
    Ok("http://127.0.0.1:1".to_string())
}
