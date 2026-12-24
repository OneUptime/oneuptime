//! What a process prints to its log, for a test that reads it as an operator does, and what it
//! answers a request with (`ou_runtime::testing`).

use crate::log_lines::LogLines;
use crate::{build_runtime_router, RuntimeState};
use axum::body::{to_bytes, Body};
use axum::http::header::RETRY_AFTER;
use axum::http::Request;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use ou_wire::{build_error_response, ErrorField, ExceptionCode, HEADER_REQUEST_ID};
use parking_lot::Mutex;
use serde_json::Value;
use std::future::ready;
use std::io;
use std::sync::Arc;
use tower::ServiceExt as _;
use tracing::level_filters::LevelFilter;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::fmt::writer::BoxMakeWriter;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::{Layer as _, Registry};

/// What this thread prints while [`PrintedLog::listen`]'s guard lives: the lines at INFO and
/// worse, as a server whose `LOG_LEVEL` is not set.
#[derive(Debug, Clone, Default)]
pub struct PrintedLog(Arc<Mutex<Vec<u8>>>);

impl PrintedLog {
    /// Listens on this thread until the guard is dropped. The lines are text or, with the name
    /// of a process, its JSON.
    #[must_use = "it listens until this is dropped"]
    pub fn listen(&self, json_service: Option<&'static str>) -> DefaultGuard {
        let printed = self.clone();
        let writer = BoxMakeWriter::new(move || printed.clone());
        let lines = LogLines::new(writer, json_service, None).with_filter(LevelFilter::INFO);
        tracing::subscriber::set_default(Registry::default().with(lines))
    }

    /// The lines printed so far.
    pub fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock())
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl io::Write for PrintedLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The id of the request [`answered`] asks with: `0f1e2d3c` is the reference its answer gives.
const REQUEST_ID: &str = "0f1e2d3c-4b5a-4697-8877-665544332211";

/// What a request was answered with, and what the log says of it.
#[derive(Debug)]
pub struct Answered {
    /// The answer's status.
    pub status: u16,
    /// Its `Retry-After`.
    pub retry_after: Option<String>,
    /// Its JSON.
    pub body: Value,
    /// The lines logged for the request, each without its time.
    pub log: Vec<String>,
}

/// Asks a server for `/api/asked`, which answers with what `make` gives.
pub async fn answered<A>(
    make: impl FnOnce() -> A + Clone + Send + Sync + 'static,
) -> io::Result<Answered>
where
    A: IntoResponse + Send + 'static,
{
    let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    state.gate().open();
    let routes = Router::new().route("/api/asked", get(move || ready(make())));
    let request = Request::builder()
        .uri("/api/asked")
        .header(HEADER_REQUEST_ID, REQUEST_ID)
        .body(Body::empty())
        .map_err(io::Error::other)?;
    let printed = PrintedLog::default();
    let listening = printed.listen(None);
    let answer = build_runtime_router(state, routes).oneshot(request).await;
    let answer = answer.map_err(io::Error::other)?;
    drop(listening);
    let status = answer.status().as_u16();
    let retry_after = answer.headers().get(RETRY_AFTER);
    let retry_after = retry_after.map(|seconds| String::from_utf8_lossy(seconds.as_bytes()).into());
    let body = to_bytes(answer.into_body(), usize::MAX).await;
    let body = body.map_err(io::Error::other)?;
    let lines = printed.lines();
    let without_time = |line: &String| line.split_once(' ').map(|(_, rest)| rest.to_string());
    Ok(Answered {
        status,
        retry_after,
        body: serde_json::from_slice(&body)?,
        log: lines.iter().filter_map(without_time).collect(),
    })
}

/// What [`answered`] is told, in `field`, of a failure nobody can explain to the person.
pub fn unexplained(field: ErrorField) -> Value {
    let code = ExceptionCode::ServerException;
    Value::Object(build_error_response(code, "", field, None, Some(REQUEST_ID), None).body)
}
