//! Each request is worked on to its end, in a task of its own.
//!
//! hyper drops what answers a request as soon as its client closes the connection: a script
//! with a short timeout, a closed tab, a phone that lost its network. Dropped between two
//! writes, an incident had no state and paged nobody (#16913). Node ran a handler to its end
//! whoever listened, and none of what a handler does is written for being cut off, so
//! [`work_to_the_end`] lets no client cut it off.
//!
//! A task of its own also ends alone: a handler that panics answers its request 500, and the
//! server goes on (#16911, [`crate::faults`]).
//!
//! What is of no use to a client that left still ends with it ([`end_with_client`]): a poll
//! for live updates, an agent's claim that waits for a job.
//!
//! Every line logged for a request names it, also one of a task it started ([`spawn`]), and an
//! answer that tells of a failure has a line that says which request failed, and with what: an
//! error message gives the person its request's reference to look for (#17494).
//!
//! What a route answers an error with is made here ([`answer_error`], [`answer_unexplained`]), so
//! that no route shows the database's own words to a person, or forgets the reference (#17624).

use crate::answer_memory::AnswerMemory;
use crate::app_metrics::health::{fault_for_http_status, RecordedFault};
use crate::faults::Panicked;
use crate::own_telemetry::{is_ingest_request_path, note_failure};
use crate::NotedRoute;
use axum::body::{to_bytes, Body, HttpBody as _};
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_wire::{
    build_error_response, ErrorField, ExceptionCode, HEADER_REQUEST_ID, UNEXPLAINED_SERVER_ERROR,
};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tracing::Instrument as _;

/// Held by each request while it is worked on, also once its client left: a server that stops
/// waits until none is held, as it waits for its connections. The server puts it on the
/// requests it takes in, a receiver of the channel whose sender it waits on.
#[derive(Debug, Clone)]
pub struct AtWork {
    _held: watch::Receiver<()>,
}

impl AtWork {
    /// What a server whose `requests` channel this is waits for (`Sender::closed`).
    pub fn new(requests: watch::Receiver<()>) -> Self {
        Self { _held: requests }
    }
}

/// Whether the request's client still waits for the answer: the other end is dropped once it
/// left.
#[derive(Debug, Clone)]
struct Client(watch::Receiver<()>);

impl Client {
    /// Resolves once the client left.
    async fn left(mut self) {
        while self.0.changed().await.is_ok() {}
    }
}

tokio::task_local! {
    static ASKED: Arc<Asked>;
}

/// The request a task works for: each line the task logs names it.
#[derive(Debug)]
pub(crate) struct Asked {
    id: Option<String>,
    /// The last error logged for it: what a failure its answer does not explain came of.
    last_error: Mutex<Option<String>>,
    pub(crate) memory: AnswerMemory,
}

impl Asked {
    /// The request this task works for, if it works for one.
    pub(crate) fn now() -> Option<Arc<Self>> {
        ASKED.try_with(Arc::clone).ok()
    }

    pub(crate) fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    pub(crate) fn note_error(&self, message: &str) {
        *self.last_error.lock() = Some(message.to_string());
    }
}

/// Starts `work` in a task of its own, as `tokio::spawn` does. What it logs names the request it
/// was started for, as it did in Node wherever a handler's work went on; started for none, it
/// names none. What it does stays in the trace of whoever started it.
pub fn spawn<F>(work: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    spawn_on(&Handle::current(), work)
}

/// [`spawn`] on `runtime`, for code that also runs without one.
pub fn spawn_on<F>(runtime: &Handle, work: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match Asked::now() {
        Some(asked) => runtime.spawn(ASKED.scope(asked, work).in_current_span()),
        None => runtime.spawn(work.in_current_span()),
    }
}

/// [`spawn`] in `set`, for tasks that are waited for together.
pub fn spawn_in<F>(set: &mut JoinSet<F::Output>, work: F)
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match Asked::now() {
        Some(asked) => set.spawn(ASKED.scope(asked, work).in_current_span()),
        None => set.spawn(work.in_current_span()),
    };
}

/// Notes why the request this task works for fails, where its answer does not say: the line that
/// tells of the failure does. A task that works for no request logs it at once.
pub fn failed_because(why: impl std::fmt::Display) {
    match Asked::now() {
        Some(asked) => asked.note_error(&why.to_string()),
        None => tracing::error!("{why}"),
    }
}

/// Answers with an error as Node answered one: `message` in `field`, `details` beside it, and when
/// to come back in `Retry-After`. A failure of the server's own (a 5xx) also gives the request's
/// reference, by which its line is found in the log.
pub fn answer_error(
    code: ExceptionCode,
    message: &str,
    field: ErrorField,
    details: Option<&Map<String, Value>>,
    retry_after_seconds: Option<u64>,
) -> Response {
    let asked = Asked::now();
    let request_id = asked.as_deref().and_then(Asked::id);
    let wire = build_error_response(code, message, field, details, request_id, None);
    let status = StatusCode::from_u16(wire.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut answer = (status, Json(Value::Object(wire.body))).into_response();
    if let Some(seconds) = retry_after_seconds.filter(|seconds| *seconds > 0) {
        let seconds = HeaderValue::from(seconds);
        answer.headers_mut().insert(RETRY_AFTER, seconds);
    }
    answer
}

/// Answers with a failure nobody can explain to the person: with the sentence that says so, and
/// the request's reference. `why` is a developer's, often the database's own text: the person does
/// not get it, and the line of the log that has the reference does.
pub fn answer_unexplained(why: impl std::fmt::Display, field: ErrorField) -> Response {
    failed_because(why);
    answer_error(ExceptionCode::ServerException, "", field, None, None)
}

/// Works on `request` to its end in a task of its own, whatever its client does, and answers
/// 500 when that panics: with the request's reference, as any error nothing explains.
pub async fn work_to_the_end(mut request: Request, next: Next) -> Response {
    // Handed on to a router of the server's own, it is at work already.
    if Asked::now().is_some() {
        return next.run(request).await;
    }
    let method = request.method().clone();
    let route = request
        .extensions()
        .get::<NotedRoute>()
        .cloned()
        .unwrap_or_default();
    let is_ingest = is_ingest_request_path(request.uri().path());
    let asked = Arc::new(Asked {
        id: request
            .headers()
            .get(HEADER_REQUEST_ID)
            .and_then(|id| id.to_str().ok())
            .map(ToString::to_string),
        last_error: Mutex::default(),
        memory: AnswerMemory::default(),
    });
    let at_work = request.extensions().get::<AtWork>().cloned();
    // Dropped with this future, which the client's leaving drops.
    let (_waits, client) = watch::channel(());
    request.extensions_mut().insert(Client(client));

    // The route, not the path: a path may hold a secret key.
    let name = move || format!("{method} {}", route.route());
    let work = ASKED.scope(Arc::clone(&asked), {
        let (asked, name) = (Arc::clone(&asked), name.clone());
        async move {
            let answer = next.run(request).await;
            let answer = say_if_it_failed(answer, name, &asked, is_ingest).await;
            let answer = asked.memory.keep(answer);
            drop(at_work);
            answer
        }
    });
    let ended = match tokio::spawn(work.in_current_span()).await {
        Ok(answer) => return answer,
        Err(ended) => ended,
    };
    let why = match ended.try_into_panic() {
        Ok(panic) => Panicked::from_payload(panic.as_ref()).to_string(),
        Err(cancelled) => cancelled.to_string(),
    };
    tracing::error!(
        request_id = asked.id().unwrap_or_default(),
        "{} was answered 500: {why}",
        name()
    );
    note_failure("Panic", &why, "");
    let unexplained = ExceptionCode::ServerException;
    let mut response = ASKED.sync_scope(asked, || {
        answer_error(unexplained, "", ErrorField::Message, None, None)
    });
    // Counted when the panic was.
    response.extensions_mut().insert(RecordedFault);
    response
}

/// The most bytes read of an answer for what it says: no error answer has more.
const MOST_OF_AN_ANSWER: usize = 64 * 1024;

/// Logs which request failed, and with what, where its answer says that the server failed or
/// gives the request's reference: whoever was given it finds this line. `name` is the request.
async fn say_if_it_failed(
    answer: Response,
    name: impl FnOnce() -> String,
    asked: &Asked,
    is_ingest: bool,
) -> Response {
    let status = answer.status();
    if !status.is_server_error() {
        return answer;
    }
    let (answer, body) = read_json(answer).await;
    // A server that is not ready yet says so too: nothing failed.
    if status != StatusCode::INTERNAL_SERVER_ERROR && !body.contains_key("reference") {
        return answer;
    }
    let said = ["message", "error_description", "error"]
        .iter()
        .find_map(|field| body.get(*field)?.as_str())
        .unwrap_or("nothing says why");
    let last_error = asked.last_error.lock().clone();
    let why = last_error
        .as_deref()
        .filter(|_| body.is_empty() || said.starts_with(UNEXPLAINED_SERVER_ERROR))
        .unwrap_or(said);
    let name = format!("{} was answered {}", name(), status.as_u16());
    // Whoever sends telemetry sends it again, and a server that cannot take it says so to
    // thousands a minute: one line a minute stands for them, and each other line is at DEBUG.
    let more = if is_ingest && status == StatusCode::SERVICE_UNAVAILABLE {
        silent_since_last_said(&name, Instant::now())
    } else {
        Some(0)
    };
    match more {
        Some(0) => tracing::error!("{name}: {why}"),
        Some(more) => {
            tracing::error!("{name}: {why} ({more} more were since this was last said)");
        }
        None => tracing::debug!("{name}: {why}"),
    }
    if more.is_some() {
        let fault = fault_for_http_status(status.as_u16());
        note_failure(fault.map_or("ServerException", |(_, kind)| kind), why, "");
    }
    answer
}

/// `answer`, and its body where that is a JSON object.
async fn read_json(answer: Response) -> (Response, Map<String, Value>) {
    let is_json = answer
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .is_some_and(|kind| kind.starts_with("application/json"));
    let is_short = answer
        .body()
        .size_hint()
        .upper()
        .is_some_and(|bytes| bytes <= MOST_OF_AN_ANSWER as u64);
    if !is_json || !is_short {
        return (answer, Map::new());
    }
    let (parts, body) = answer.into_parts();
    // In memory already, as its size is known: reading it does not fail.
    let bytes = to_bytes(body, MOST_OF_AN_ANSWER).await.unwrap_or_default();
    let object = serde_json::from_slice(&bytes).unwrap_or_default();
    (Response::from_parts(parts, Body::from(bytes)), object)
}

/// How long the line of telemetry that was turned away stands for the others like it.
const SAID_EVERY: Duration = Duration::from_secs(60);

/// None while `name` was said in the minute before `now`. Else how often it was silent since it
/// was last said.
fn silent_since_last_said(name: &str, now: Instant) -> Option<u64> {
    /// When each was last said, and how often it was silent since: one for each ingest route.
    static SAID: LazyLock<Mutex<HashMap<String, (Instant, u64)>>> = LazyLock::new(Mutex::default);

    let mut said = SAID.lock();
    match said.get_mut(name) {
        Some((at, silent)) if now.duration_since(*at) < SAID_EVERY => {
            *silent += 1;
            None
        }
        Some(last) => Some(std::mem::replace(last, (now, 0)).1),
        None => {
            said.insert(name.to_string(), (now, 0));
            Some(0)
        }
    }
}

/// Layered on a route whose work is of no use to a client that left: it is dropped where it is
/// then, so a poll takes no messages, and a waiting claim no job, for nobody.
pub async fn end_with_client(request: Request, next: Next) -> Response {
    let Some(client) = request.extensions().get::<Client>().cloned() else {
        return next.run(request).await;
    };
    tokio::select! {
        answer = next.run(request) => answer,
        // Heard by nobody.
        () = client.left() => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_metrics::health;
    use crate::own_telemetry::{
        own_telemetry_collector, OtlpAttributeValue, OtlpSpanRecord, OtlpSpanStatus,
    };
    use crate::testing::{answered, unexplained, PrintedLog};
    use crate::{build_runtime_router, RuntimeState};
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use axum::middleware::from_fn;
    use axum::routing::get;
    use axum::Router;
    use http_body_util::BodyExt as _;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::sync::Notify;
    use tower::ServiceExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn served(routes: Router) -> Router {
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
        state.gate().open();
        build_runtime_router(state, routes)
    }

    fn ask(path: &str) -> Result<HttpRequest<Body>, axum::http::Error> {
        HttpRequest::builder()
            .uri(path)
            .header(HEADER_REQUEST_ID, "0f1e2d3c-4b5a-4697-8877-665544332211")
            .body(Body::empty())
    }

    /// A handler that writes twice, waiting for `go_on` between, and says that it began.
    #[derive(Clone, Default)]
    struct TwoWrites {
        begun: Arc<Notify>,
        go_on: Arc<Notify>,
        written: Arc<AtomicUsize>,
    }

    impl TwoWrites {
        async fn write(self) -> &'static str {
            self.written.fetch_add(1, Ordering::SeqCst);
            self.begun.notify_one();
            self.go_on.notified().await;
            self.written.fetch_add(1, Ordering::SeqCst);
            "written"
        }

        /// Asks for `path` and leaves once the first write is made.
        async fn asked_and_left(&self, app: Router, request: HttpRequest<Body>) {
            tokio::select! {
                _ = app.oneshot(request) => {}
                () = self.begun.notified() => {}
            }
        }
    }

    #[tokio::test]
    async fn a_handler_whose_client_left_between_two_writes_makes_both() -> TestResult {
        let writes = TwoWrites::default();
        let handler = writes.clone();
        let app = served(Router::new().route("/api/incident", get(move || handler.write())));
        let (requests, held) = watch::channel(());
        let mut request = ask("/api/incident")?;
        request.extensions_mut().insert(AtWork::new(held));
        writes.asked_and_left(app, request).await;
        assert_eq!(writes.written.load(Ordering::SeqCst), 1);
        // A server that stops now waits for it.
        assert!(!requests.is_closed());

        writes.go_on.notify_one();
        tokio::time::timeout(Duration::from_secs(10), requests.closed()).await?;
        assert_eq!(writes.written.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[tokio::test]
    async fn a_route_that_ends_with_its_client_is_dropped_where_it_is() -> TestResult {
        let writes = TwoWrites::default();
        let (handler, answered) = (writes.clone(), writes.clone());
        let polls = Router::new()
            .route("/realtime/poll", get(move || handler.write()))
            .layer(from_fn(end_with_client));
        let app = served(polls.clone());
        let (requests, held) = watch::channel(());
        let mut request = ask("/realtime/poll")?;
        request.extensions_mut().insert(AtWork::new(held));
        writes.asked_and_left(app.clone(), request).await;
        tokio::time::timeout(Duration::from_secs(10), requests.closed()).await?;
        writes.go_on.notify_one();
        assert_eq!(writes.written.load(Ordering::SeqCst), 1);

        // A client that waits is answered, also where no server says whether it does.
        for app in [app, polls] {
            answered.go_on.notify_one();
            let answer = app.oneshot(ask("/realtime/poll")?).await?;
            assert_eq!(answer.status(), StatusCode::OK);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_request_whose_handler_panics_is_answered_500_and_the_next_one_is_served(
    ) -> TestResult {
        fn panics() -> StatusCode {
            std::panic::resume_unwind(Box::new("recursion limit exceeded"))
        }
        let app = served(
            Router::new()
                .route("/api/hook/{secret}", get(|| async { panics() }))
                .route("/api/fine", get(|| async { "fine" })),
        );
        let faults = || {
            health::FAULT_COUNT.sum_of(&[
                ("error.class", "code-fault"),
                ("error.type", "ServerException"),
            ])
        };
        let faults_before = faults();
        let answer = app.clone().oneshot(ask("/api/hook/s3cret")?).await?;
        assert_eq!(answer.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(answer.extensions().get::<RecordedFault>().is_some());
        let body: Value = serde_json::from_slice(&answer.into_body().collect().await?.to_bytes())?;
        assert_eq!(body["reference"], json!("0f1e2d3c"));
        let message = body["message"].as_str().ok_or("no message")?;
        assert!(message.contains("0f1e2d3c"), "{message}");
        assert!(!message.contains("recursion"), "{message}");
        // The panic counts it; its answer does not count it again.
        assert_eq!(faults(), faults_before);

        let next = app.oneshot(ask("/api/fine")?).await?;
        assert_eq!(next.status(), StatusCode::OK);
        Ok(())
    }

    /// What was printed, each line without its time.
    fn said(log: &PrintedLog) -> Vec<String> {
        let lines = log.lines();
        let without_time = |line: &String| line.split_once(' ').map(|(_, rest)| rest.to_string());
        lines.iter().filter_map(without_time).collect()
    }

    #[tokio::test]
    async fn a_request_is_named_by_each_line_logged_for_it_also_in_a_task_it_started() -> TestResult
    {
        async fn works() -> StatusCode {
            tracing::warn!("at once");
            tokio::time::sleep(Duration::from_millis(1)).await;
            tracing::warn!("after a wait");
            let started = spawn(async {
                tokio::task::yield_now().await;
                tracing::warn!("in a task it started");
            });
            let mut together = JoinSet::new();
            let ended = started.await.is_ok();
            spawn_in(&mut together, async { tracing::warn!("in one of several") });
            match together.join_next().await {
                Some(Ok(())) if ended => StatusCode::OK,
                _ => StatusCode::BAD_REQUEST,
            }
        }
        let log = PrintedLog::default();
        let _listening = log.listen(None);
        let app = served(Router::new().route("/api/work", get(works)));
        assert_eq!(
            app.oneshot(ask("/api/work")?).await?.status(),
            StatusCode::OK
        );
        spawn(async { tracing::warn!("for no request") }).await?;
        assert_eq!(
            said(&log),
            [
                "WARN [ref 0f1e2d3c] at once",
                "WARN [ref 0f1e2d3c] after a wait",
                "WARN [ref 0f1e2d3c] in a task it started",
                "WARN [ref 0f1e2d3c] in one of several",
                "WARN for no request",
            ]
        );
        Ok(())
    }

    /// An answer that failed, in OneUptime's words where `message` is empty, with the reference
    /// of the request [`ask`] makes.
    fn failure(status: StatusCode, message: &str) -> Response {
        let mut body = build_error_response(
            ExceptionCode::ServerException,
            message,
            ErrorField::Message,
            None,
            Some("0f1e2d3c-4b5a-4697-8877-665544332211"),
            None,
        )
        .body;
        body.insert("reference".into(), "0f1e2d3c".into());
        (status, Json(Value::Object(body))).into_response()
    }

    #[tokio::test]
    async fn a_failed_request_has_a_line_that_says_which_it_was_and_what_failed() -> TestResult {
        const FAILED: StatusCode = StatusCode::INTERNAL_SERVER_ERROR;
        async fn logged() -> Response {
            tracing::error!("connection refused");
            failure(FAILED, "")
        }
        async fn noted() -> Response {
            failed_because("no database");
            failure(FAILED, "")
        }
        async fn answered() -> Response {
            tracing::error!("connection refused");
            failure(StatusCode::BAD_GATEWAY, "Slack did not answer.")
        }
        async fn bare() -> StatusCode {
            FAILED
        }
        async fn not_ready() -> Response {
            let body = Json(json!({ "status": "not-ready" }));
            (StatusCode::SERVICE_UNAVAILABLE, body).into_response()
        }
        async fn refused() -> StatusCode {
            StatusCode::BAD_REQUEST
        }
        let app = served(
            Router::new()
                .route("/api/logged/{id}", get(logged))
                .route("/api/noted", get(noted))
                .route("/api/answered", get(answered))
                .route("/api/bare", get(bare))
                .route("/api/not-ready", get(not_ready))
                .route("/api/refused", get(refused)),
        );
        let refused_connection = "ERROR [ref 0f1e2d3c] connection refused";
        let cases: [(&str, &[&str]); 6] = [
            (
                "/api/logged/7",
                &[
                    refused_connection,
                    "ERROR [ref 0f1e2d3c] GET /api/logged/:id was answered 500: connection refused",
                ],
            ),
            (
                "/api/noted",
                &["ERROR [ref 0f1e2d3c] GET /api/noted was answered 500: no database"],
            ),
            (
                "/api/answered",
                &[
                    refused_connection,
                    "ERROR [ref 0f1e2d3c] GET /api/answered was answered 502: Slack did not answer.",
                ],
            ),
            (
                "/api/bare",
                &["ERROR [ref 0f1e2d3c] GET /api/bare was answered 500: nothing says why"],
            ),
            ("/api/not-ready", &[]),
            ("/api/refused", &[]),
        ];
        for (path, lines) in cases {
            let log = PrintedLog::default();
            let listening = log.listen(None);
            let answer = app.clone().oneshot(ask(path)?).await?;
            // The answer is handed on whole.
            let body = answer.into_body().collect().await?.to_bytes();
            drop(listening);
            assert_eq!(said(&log), lines, "{path}");
            assert_eq!(
                body.is_empty(),
                path.ends_with("bare") || path.ends_with("refused")
            );
        }

        // Work for no request says it at once.
        let log = PrintedLog::default();
        let _listening = log.listen(None);
        failed_because("no database");
        assert_eq!(said(&log), ["ERROR no database"]);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_that_fails_has_its_error_in_its_trace() -> TestResult {
        let collector = own_telemetry_collector();
        collector.configure(false, true, false, 1.0);
        let tee = collector.tee_subscriber(tracing_subscriber::Registry::default().into());
        let _guard = tracing::subscriber::set_default(tee);
        let routes = Router::new()
            .route(
                "/api/fails",
                get(|| async { answer_unexplained("the disk is full", ErrorField::Message) }),
            )
            .route(
                "/api/panics",
                get(|| async {
                    let none: Vec<StatusCode> = Vec::new();
                    none[0]
                }),
            )
            .route(
                "/api/goes-on",
                get(|| async {
                    spawn(async { tracing::error!("one of a hundred was refused") })
                        .await
                        .map_or(StatusCode::IM_A_TEAPOT, |()| StatusCode::OK)
                }),
            );
        let app = served(routes);
        let mut spans = Vec::new();
        for path in ["/api/fails", "/api/panics", "/api/goes-on"] {
            let request = HttpRequest::builder().uri(path).body(Body::empty())?;
            app.clone().oneshot(request).await?;
            spans.extend(collector.drain_spans(10));
        }
        let said = |span: &OtlpSpanRecord| {
            let said = span.events.iter().flat_map(|event| &event.attributes);
            said.map(|(_, value)| value.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(spans.len(), 3, "{spans:?}");
        assert_eq!(said(&spans[0]), ["ServerException", "the disk is full"]);
        let failed = OtlpSpanStatus::Error("HTTP 500".to_string());
        assert_eq!(spans[0].status, failed);
        assert_eq!(said(&spans[1])[0], "Panic");
        assert!(said(&spans[1])[1].contains("index out of bounds"));
        assert_eq!(spans[1].status, failed);
        // It was answered as asked: a line logged on the way is no failure.
        assert_eq!(spans[2].status, OtlpSpanStatus::Unset);
        assert!(spans[2].events.is_empty());
        let status = ("http.response.status_code", OtlpAttributeValue::Int(200));
        let mut attributes = spans[2].attributes.iter();
        assert!(attributes.any(|(key, value)| (key.as_str(), value) == (status.0, &status.1)));
        collector.configure(false, false, false, 1.0);
        Ok(())
    }

    #[tokio::test]
    async fn an_error_is_answered_with_what_the_person_may_read() -> TestResult {
        const NOT_FOR_PEOPLE: &str = "relation \"Monitor\" does not exist";
        let failed = answered(|| answer_unexplained(NOT_FOR_PEOPLE, ErrorField::Error)).await?;
        let told = format!(
            "{UNEXPLAINED_SERVER_ERROR} Try again, and if it keeps failing, give this reference to \
             your administrator or OneUptime support: 0f1e2d3c."
        );
        assert_eq!(failed.status, 500);
        assert_eq!(
            failed.body,
            json!({ "error": told, "reference": "0f1e2d3c" })
        );
        assert_eq!(failed.body, unexplained(ErrorField::Error));
        let line = "ERROR [ref 0f1e2d3c] GET /api/asked was answered";
        assert_eq!(failed.log, [format!("{line} 500: {NOT_FOR_PEOPLE}")]);

        // Words meant for the person are the answer, with the reference beside them.
        let code = ExceptionCode::ServiceUnavailableException;
        let busy = "The database is busy.";
        let away =
            answered(move || answer_error(code, busy, ErrorField::Message, None, Some(5))).await?;
        assert_eq!(away.status, 503);
        assert_eq!(away.retry_after.as_deref(), Some("5"));
        assert_eq!(
            away.body,
            json!({ "message": busy, "reference": "0f1e2d3c" })
        );
        assert_eq!(away.log, [format!("{line} 503: {busy}")]);

        // A refusal has neither a reference nor a line: nothing of the server's failed.
        let code = ExceptionCode::BadDataException;
        let details = Map::from_iter([("refusalCode".to_string(), json!("name_taken"))]);
        let taken = "This name is taken.";
        let refused = answered(move || {
            answer_error(code, taken, ErrorField::Message, Some(&details), Some(0))
        })
        .await?;
        assert_eq!(refused.status, 400);
        assert_eq!(refused.retry_after, None);
        assert_eq!(
            refused.body,
            json!({ "message": taken, "refusalCode": "name_taken" })
        );
        assert!(refused.log.is_empty(), "{:?}", refused.log);

        // Asked by no request, there is no reference to give.
        let answer = answer_unexplained(NOT_FOR_PEOPLE, ErrorField::Message);
        let bytes = answer.into_body().collect().await?.to_bytes();
        let told = format!("{UNEXPLAINED_SERVER_ERROR} Try again in a moment.");
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            json!({ "message": told })
        );
        Ok(())
    }

    #[tokio::test]
    async fn telemetry_that_is_turned_away_has_one_line_a_minute() -> TestResult {
        async fn full() -> Response {
            failure(StatusCode::SERVICE_UNAVAILABLE, "The buffer is full.")
        }
        let log = PrintedLog::default();
        let _listening = log.listen(None);
        let app = served(Router::new().route("/otlp/v1/a-test-s-own", get(full)));
        for _ in 0..3 {
            app.clone().oneshot(ask("/otlp/v1/a-test-s-own")?).await?;
        }
        let line = "GET /otlp/v1/a-test-s-own was answered 503";
        assert_eq!(
            said(&log),
            [format!("ERROR [ref 0f1e2d3c] {line}: The buffer is full.")]
        );
        let later = Instant::now() + SAID_EVERY;
        assert_eq!(silent_since_last_said(line, later), Some(2));
        assert_eq!(silent_since_last_said(line, later), None);
        Ok(())
    }
}
