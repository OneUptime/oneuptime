//! What the tests of the deliveries share: exports as a test writes them, a service of the test's
//! own that is asked over HTTP, and what Node sent and said for the same entries.

use super::delivery::{AuditExportDeliveryError, AuditExportDestination};
use super::record::AuditExportRecord;
use crate::pg_governance::audit_export_batch;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::Router;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::sync::Arc;
use std::{error, io};

pub(super) type TestResult = Result<(), Box<dyn error::Error>>;

/// What Node sent for the entries under `rows` and `long`, and what it said of each refusal:
/// written by its own code (OneUptime 18, `ee/Server/AuditLogExport`), with the services it sent
/// to played by the script.
pub(super) fn node() -> serde_json::Result<Value> {
    serde_json::from_str(include_str!("../../tests/fixtures/node_audit_export.json"))
}

/// The items of a list.
pub(super) fn items(list: &Value) -> &[Value] {
    list.as_array().map(Vec::as_slice).unwrap_or_default()
}

/// The text of a value; empty where it is none.
pub(super) fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// The records of `rows` as a run sends them.
pub(super) fn records_of(rows: &Value, version: u8) -> Vec<AuditExportRecord> {
    audit_export_batch(items(rows), version, usize::MAX)
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(object) => object,
        _ => Map::new(),
    }
}

/// An export, as somebody set it up, that may reach this machine.
pub(super) struct Export {
    pub(super) destination_type: String,
    pub(super) config: Map<String, Value>,
    pub(super) secrets: Map<String, Value>,
    pub(super) policy: SsrfPolicy,
    pub(super) host: String,
}

impl Export {
    pub(super) fn new(destination_type: &str, config: Value, secrets: Value) -> Self {
        let own = ["127.0.0.1", "::1", "localhost"].map(AllowlistEntry::parse);
        Self {
            destination_type: destination_type.to_string(),
            config: object(config),
            secrets: object(secrets),
            policy: SsrfPolicy {
                allowlist: own.into_iter().flatten().collect(),
                ..SsrfPolicy::default()
            },
            host: "oneuptime.example.com".to_string(),
        }
    }

    pub(super) fn destination(&self) -> AuditExportDestination<'_> {
        AuditExportDestination {
            destination_type: &self.destination_type,
            config: &self.config,
            secrets: &self.secrets,
            ssrf_policy: self.policy.clone(),
            host: self.host.clone(),
            user_agent: "OneUptime test".to_string(),
        }
    }
}

/// How a delivery that must fail failed.
pub(super) fn failure<T>(
    delivered: Result<T, AuditExportDeliveryError>,
) -> Result<AuditExportDeliveryError, &'static str> {
    delivered.err().ok_or("it was delivered")
}

/// One request the service was sent.
#[derive(Debug, Clone)]
pub(super) struct Asked {
    pub(super) method: Method,
    pub(super) uri: Uri,
    pub(super) headers: HeaderMap,
    pub(super) body: Bytes,
}

impl Asked {
    pub(super) fn header(&self, name: &str) -> &str {
        let value = self.headers.get(name).and_then(|it| it.to_str().ok());
        value.unwrap_or_default()
    }
}

#[derive(Debug, Default)]
struct Held {
    asked: Vec<Asked>,
    answers: VecDeque<(u16, String)>,
}

/// A service that keeps what it is sent and answers as it is told to, else 200 `{}`.
#[derive(Debug, Clone)]
pub(super) struct Service {
    held: Arc<Mutex<Held>>,
    pub(super) url: String,
}

impl Service {
    pub(super) async fn start() -> io::Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let service = Self {
            held: Arc::default(),
            url: format!("http://{}", listener.local_addr()?),
        };
        let app = Router::new().fallback(answer).with_state(service.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(service)
    }

    /// Answers the next request that has no answer yet with `status` and `body`.
    pub(super) fn answer(&self, status: u16, body: impl Into<String>) {
        self.held.lock().answers.push_back((status, body.into()));
    }

    /// What it was asked since this was last called.
    pub(super) fn take_asked(&self) -> Vec<Asked> {
        std::mem::take(&mut self.held.lock().asked)
    }
}

async fn answer(
    State(service): State<Service>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let mut held = service.held.lock();
    held.asked.push(Asked {
        method,
        uri,
        headers,
        body,
    });
    let (status, body) = held.answers.pop_front().unwrap_or((200, "{}".to_string()));
    (StatusCode::from_u16(status).unwrap_or_default(), body)
}
