//! What the AI buttons of the exception pages share (Node's `TelemetryAiProgress`,
//! `TelemetryAiStream` and `AiAnswerCache`):
//!
//! - the steps a run reports as each starts and ends ([`ProgressStep`]), read by the Dashboard
//!   in the reader's own language;
//! - the opt-in NDJSON stream of them ([`wants_stream`], [`stream_answer`]): a caller that
//!   accepts `application/x-ndjson`, or asks `?stream=true`, reads one JSON line per step, then
//!   the result or the error; any other caller reads the route's JSON as before;
//! - OneUptime AI's answer kept for what it was written from ([`AnswerCache`]), so asking again
//!   about the same exceptions spends nothing until a new occurrence arrives.

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::header::{ACCEPT, CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use ou_cache::CacheBackend;
use ou_wire::{build_error_response, is_empty_error_phrase, ErrorField, ExceptionCode};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

/// The stream's content type (`TELEMETRY_AI_STREAM_CONTENT_TYPE`).
pub const TELEMETRY_AI_STREAM_CONTENT_TYPE: &str = "application/x-ndjson";

/// A step of a run (`TelemetryAiStepId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepId {
    /// The explanation: the exception itself.
    ReadException,
    /// Its latest occurrence.
    ReadLatestOccurrence,
    /// The service's deploys around it.
    ReadDeploys,
    /// The trace it was thrown in.
    ReadTrace,
    /// The logs around it.
    ReadLogs,
    /// The explanation, written.
    WriteExplanation,
    /// What's new: the exceptions new or back in the window.
    ReadRecentExceptions,
    /// The digest, written.
    WriteDigest,
    /// The duplicate check: the similar exceptions.
    ReadSimilarExceptions,
    /// The comparison, by OneUptime AI.
    CompareExceptions,
}

impl StepId {
    /// As the Dashboard reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadException => "read_exception",
            Self::ReadLatestOccurrence => "read_latest_occurrence",
            Self::ReadDeploys => "read_deploys",
            Self::ReadTrace => "read_trace",
            Self::ReadLogs => "read_logs",
            Self::WriteExplanation => "write_explanation",
            Self::ReadRecentExceptions => "read_recent_exceptions",
            Self::WriteDigest => "write_digest",
            Self::ReadSimilarExceptions => "read_similar_exceptions",
            Self::CompareExceptions => "compare_exceptions",
        }
    }
}

/// Where a step is (`TelemetryAiStepStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    Running,
    Done,
    Skipped,
    Failed,
}

impl StepStatus {
    /// As the Dashboard reads it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Done => "done",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
        }
    }
}

/// What a step found, as counts and names (`TelemetryAiStepDetail`): the Dashboard words them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepDetail {
    pub count: Option<u64>,
    pub regressed_count: Option<u64>,
    pub new_count: Option<u64>,
    pub error_span_count: Option<u64>,
    pub service_name: Option<String>,
    pub release: Option<String>,
    pub has_trace: Option<bool>,
    pub from_cache: Option<bool>,
}

impl StepDetail {
    /// A count, and nothing else.
    pub fn count(count: usize) -> Self {
        Self {
            count: Some(u64::try_from(count).unwrap_or(u64::MAX)),
            ..Self::default()
        }
    }

    /// This detail, with what `next` says in place of what it says.
    fn merged_with(&self, next: &Self) -> Self {
        Self {
            count: next.count.or(self.count),
            regressed_count: next.regressed_count.or(self.regressed_count),
            new_count: next.new_count.or(self.new_count),
            error_span_count: next.error_span_count.or(self.error_span_count),
            service_name: next
                .service_name
                .clone()
                .or_else(|| self.service_name.clone()),
            release: next.release.clone().or_else(|| self.release.clone()),
            has_trace: next.has_trace.or(self.has_trace),
            from_cache: next.from_cache.or(self.from_cache),
        }
    }

    fn to_json(&self) -> Value {
        let mut detail = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                detail.insert(key.to_string(), value);
            }
        };
        put("count", self.count.map(Value::from));
        put("regressedCount", self.regressed_count.map(Value::from));
        put("newCount", self.new_count.map(Value::from));
        put("errorSpanCount", self.error_span_count.map(Value::from));
        put("serviceName", self.service_name.clone().map(Value::from));
        put("release", self.release.clone().map(Value::from));
        put("hasTrace", self.has_trace.map(Value::from));
        put("fromCache", self.from_cache.map(Value::from));
        Value::Object(detail)
    }
}

/// A step as it starts or ends (`TelemetryAiProgressStep`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProgressStep {
    pub id: StepId,
    pub status: StepStatus,
    pub detail: Option<StepDetail>,
}

impl ProgressStep {
    /// `id` at `status`, with nothing found yet.
    pub fn new(id: StepId, status: StepStatus) -> Self {
        Self {
            id,
            status,
            detail: None,
        }
    }

    /// The same, with what it found.
    pub fn with_detail(mut self, detail: StepDetail) -> Self {
        self.detail = Some(detail);
        self
    }

    /// `{ id, status, detail? }`, as the Dashboard reads it.
    pub fn to_json(&self) -> Value {
        let mut step = Map::new();
        step.insert("id".to_string(), json!(self.id.as_str()));
        step.insert("status".to_string(), json!(self.status.as_str()));
        if let Some(detail) = &self.detail {
            step.insert("detail".to_string(), detail.to_json());
        }
        Value::Object(step)
    }
}

/// `steps` with `next` in it (`upsertTelemetryAiProgressStep`): a step seen before is replaced
/// where it stands, its detail merged with the new one's; a new step goes last.
pub fn upsert_step(steps: &mut Vec<ProgressStep>, next: ProgressStep) {
    match steps.iter_mut().find(|step| step.id == next.id) {
        Some(existing) => {
            let detail = match (&existing.detail, &next.detail) {
                (None, None) => None,
                (Some(before), None) => Some(before.clone()),
                (None, Some(after)) => Some(after.clone()),
                (Some(before), Some(after)) => Some(before.merged_with(after)),
            };
            *existing = ProgressStep {
                id: next.id,
                status: next.status,
                detail,
            };
        }
        None => steps.push(next),
    }
}

/// Where a run reports its steps (`TelemetryAiProgressCallback`): nowhere for a JSON answer,
/// the stream's lines for a stream.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    stream: Option<Arc<StreamedSteps>>,
}

#[derive(Debug)]
struct StreamedSteps {
    steps: Mutex<Vec<ProgressStep>>,
    lines: mpsc::UnboundedSender<Bytes>,
}

impl Progress {
    /// Reported nowhere.
    pub fn none() -> Self {
        Self::default()
    }

    /// Reports `step`: a line of the stream, and a step of the result.
    pub fn report(&self, step: ProgressStep) {
        let Some(stream) = &self.stream else {
            return;
        };
        let line = line_of(&json!({"type": "step", "step": step.to_json()}));
        upsert_step(&mut stream.steps.lock(), step);
        // A reader that went away reads nothing more; the run goes on (`closed`).
        let _ = stream.lines.send(line);
    }

    fn steps(&self) -> Vec<Value> {
        self.stream
            .as_ref()
            .map(|stream| {
                stream
                    .steps
                    .lock()
                    .iter()
                    .map(ProgressStep::to_json)
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Whether the caller asked for the stream (`wantsTelemetryAiStream`): `?stream=true` or
/// `?stream=1`, or an `Accept` that names `application/x-ndjson`.
pub fn wants_stream(query: Option<&str>, headers: &HeaderMap) -> bool {
    let streams: Vec<&str> = query
        .unwrap_or_default()
        .split('&')
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (key == "stream").then_some(value)
        })
        .collect();
    if let [only] = streams.as_slice() {
        if *only == "true" || *only == "1" {
            return true;
        }
    }
    let accept: Vec<&str> = headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    !accept.is_empty()
        && accept
            .join(", ")
            .to_lowercase()
            .contains(TELEMETRY_AI_STREAM_CONTENT_TYPE)
}

/// Why a streamed run stopped, as its last line says it (`describeStreamError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamFailure {
    /// What OneUptime says: the exception's own words, or the unexplained-failure sentence.
    pub message: String,
    pub status_code: u16,
    pub reference: Option<String>,
}

impl StreamFailure {
    /// A refusal with `code`, in `message`: its own words when it has some, else the
    /// unexplained-failure sentence.
    pub fn refused(code: ExceptionCode, message: &str, request_id: Option<&str>) -> Self {
        let status = code.http_status();
        let status_code = if status >= 400 { status } else { 500 };
        let message = message.trim();
        if !message.is_empty() && !is_empty_error_phrase(message) {
            return Self {
                message: message.to_string(),
                status_code,
                reference: None,
            };
        }
        Self::unexplained(status_code, request_id)
    }

    /// A failure OneUptime cannot explain: the sentence that says so, with the reference the
    /// log keeps the detail under.
    pub fn unexplained(status_code: u16, request_id: Option<&str>) -> Self {
        let answer = build_error_response(
            ExceptionCode::ServerException,
            "",
            ErrorField::Message,
            None,
            request_id,
            None,
        );
        let text = |key: &str| {
            answer
                .body
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        Self {
            message: text("message").unwrap_or_default(),
            status_code,
            reference: text("reference"),
        }
    }

    fn to_json(&self) -> Value {
        let mut event = Map::new();
        event.insert("type".to_string(), json!("error"));
        event.insert("message".to_string(), json!(self.message));
        event.insert("statusCode".to_string(), json!(self.status_code));
        if let Some(reference) = &self.reference {
            event.insert("reference".to_string(), json!(reference));
        }
        Value::Object(event)
    }
}

fn line_of(event: &Value) -> Bytes {
    let mut line = event.to_string();
    line.push('\n');
    Bytes::from(line)
}

/// The stream of a run (`runTelemetryAiStream`): 200 at once, a line per step as `run` reports
/// it, then `{type: "result", data}` with the steps, or `{type: "error", ...}`. The run goes on
/// to its end when the reader goes away, as Node's does.
pub fn stream_answer<F, Fut>(run: F) -> Response
where
    F: FnOnce(Progress) -> Fut,
    Fut: Future<Output = Result<Map<String, Value>, StreamFailure>> + Send + 'static,
{
    let (lines, mut read) = mpsc::unbounded_channel::<Bytes>();
    let progress = Progress {
        stream: Some(Arc::new(StreamedSteps {
            steps: Mutex::new(Vec::new()),
            lines: lines.clone(),
        })),
    };
    let running = run(progress.clone());
    ou_runtime::requests::spawn(async move {
        let last = match running.await {
            Ok(mut data) => {
                data.insert("steps".to_string(), Value::Array(progress.steps()));
                json!({"type": "result", "data": data})
            }
            Err(failure) => failure.to_json(),
        };
        drop(progress);
        let _ = lines.send(line_of(&last));
    });
    let body = Body::from_stream(futures::stream::poll_fn(move |context| {
        read.poll_recv(context)
            .map(|line| line.map(Ok::<Bytes, Infallible>))
    }));
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson; charset=utf-8"),
    );
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store, no-transform"),
    );
    // Nginx and other proxies pass each line on as it is written.
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    response
}

/// OneUptime AI's answers, kept for what they were written from (`AiAnswerCache`): a new
/// occurrence changes the key, and a person who may read other exceptions reads them under
/// another. Best effort: with the cache down, every ask writes a new answer.
#[derive(Clone)]
pub struct AnswerCache {
    backend: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for AnswerCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnswerCache").finish_non_exhaustive()
    }
}

impl AnswerCache {
    /// The answers in `backend`, under Node's keys.
    pub fn new(backend: Arc<dyn CacheBackend>) -> Self {
        Self { backend }
    }

    /// The key of the exact inputs an answer is written from (`AiAnswerCache.key`): the
    /// SHA-256 of their JSON, in hex.
    pub fn key(parts: &[String]) -> String {
        let json = serde_json::to_string(parts).unwrap_or_default();
        hex::encode(Sha256::digest(json.as_bytes()))
    }

    /// The answer kept under `key`, when one is (`GlobalCache.getJSONObject`).
    pub async fn get(&self, namespace: &str, key: &str) -> Option<Map<String, Value>> {
        match self.backend.get(&format!("{namespace}-{key}")).await {
            Ok(Some(text)) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(answer)) => Some(answer),
                _ => None,
            },
            Ok(None) => None,
            Err(error) => {
                tracing::debug!("AI answer cache read failed ({namespace}): {error}");
                None
            }
        }
    }

    /// Keeps `value` under `key` for `expires_in` (`GlobalCache.setJSON`).
    pub async fn set(&self, namespace: &str, key: &str, value: &Value, expires_in: Duration) {
        if let Err(error) = self
            .backend
            .set(&format!("{namespace}-{key}"), value.to_string(), expires_in)
            .await
        {
            tracing::debug!("AI answer cache write failed ({namespace}): {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_seen_again_is_replaced_where_it_stands_with_its_detail_merged() {
        let mut steps = Vec::new();
        upsert_step(
            &mut steps,
            ProgressStep::new(StepId::ReadSimilarExceptions, StepStatus::Running),
        );
        upsert_step(
            &mut steps,
            ProgressStep::new(StepId::CompareExceptions, StepStatus::Running)
                .with_detail(StepDetail::count(3)),
        );
        upsert_step(
            &mut steps,
            ProgressStep::new(StepId::CompareExceptions, StepStatus::Done).with_detail(
                StepDetail {
                    from_cache: Some(true),
                    ..StepDetail::default()
                },
            ),
        );
        let read: Vec<Value> = steps.iter().map(ProgressStep::to_json).collect();
        assert_eq!(
            read,
            vec![
                json!({"id": "read_similar_exceptions", "status": "running"}),
                json!({"id": "compare_exceptions", "status": "done", "detail": {"count": 3, "fromCache": true}}),
            ]
        );
    }

    #[test]
    fn the_stream_is_asked_for_by_the_query_or_the_accept_header() {
        let none = HeaderMap::new();
        assert!(wants_stream(Some("stream=true"), &none));
        assert!(wants_stream(Some("a=b&stream=1"), &none));
        assert!(!wants_stream(Some("stream=yes"), &none));
        assert!(!wants_stream(Some("stream=true&stream=1"), &none));
        assert!(!wants_stream(None, &none));
        let mut accept = HeaderMap::new();
        accept.insert(
            ACCEPT,
            HeaderValue::from_static("Application/X-NDJSON, */*"),
        );
        assert!(wants_stream(None, &accept));
    }

    #[test]
    fn a_refusal_keeps_its_words_and_an_empty_one_gets_the_unexplained_sentence() {
        let refused = StreamFailure::refused(ExceptionCode::BadDataException, " No. ", None);
        assert_eq!(
            (refused.message.as_str(), refused.status_code),
            ("No.", 400)
        );
        let empty = StreamFailure::refused(ExceptionCode::BadDataException, "", None);
        assert_eq!(empty.status_code, 400);
        assert!(
            empty.message.contains("could not explain"),
            "{}",
            empty.message
        );
    }

    #[test]
    fn the_cache_key_is_the_sha256_of_the_parts_as_json() {
        // JSON.stringify(["a", "b|1"]) === '["a","b|1"]'
        assert_eq!(
            AnswerCache::key(&["a".to_string(), "b|1".to_string()]),
            hex::encode(Sha256::digest(br#"["a","b|1"]"#))
        );
    }
}
