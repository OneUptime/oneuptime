//! A service of the test's own in place of somebody else's - the push relay, a chat tool, a
//! webhook's endpoint: it keeps what it is asked, and answers what the test says.

use super::leaving_a_project_pg::TestResult;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

/// One request a [`LocalService`] was sent.
#[derive(Debug, Clone)]
pub(super) struct Asked {
    pub(super) path: String,
    pub(super) headers: HeaderMap,
    pub(super) body: Bytes,
}

impl Asked {
    pub(super) fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
struct Kept {
    asked: Vec<Asked>,
    answers: HashMap<String, (StatusCode, Value)>,
}

/// It listens on this machine alone, until the test ends.
pub(super) struct LocalService {
    address: SocketAddr,
    kept: Arc<Mutex<Kept>>,
}

impl LocalService {
    pub(super) async fn start() -> TestResult<Self> {
        let kept = Arc::new(Mutex::new(Kept::default()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let keeping = Arc::clone(&kept);
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
            let mut kept = keeping.lock();
            let path = uri.path().to_string();
            let answer = kept.answers.get(&path).cloned();
            kept.asked.push(Asked {
                path,
                headers,
                body,
            });
            let (status, body) = answer.unwrap_or((StatusCode::OK, json!({})));
            async move { (status, Json(body)) }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { address, kept })
    }

    pub(super) fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }

    /// What it answers at `path` from now on. Everywhere else it says 200 with an empty object.
    pub(super) fn answer(&self, path: &str, status: StatusCode, body: Value) {
        self.kept
            .lock()
            .answers
            .insert(path.to_string(), (status, body));
    }

    /// What it has been asked since this was last read, first to last.
    pub(super) fn take_asked(&self) -> Vec<Asked> {
        std::mem::take(&mut self.kept.lock().asked)
    }
}
