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

use crate::app_metrics::health::RecordedFault;
use crate::faults::Panicked;
use crate::fleet_logs;
use crate::NotedRoute;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_wire::{build_error_response, ErrorField, ExceptionCode, HEADER_REQUEST_ID};
use serde_json::Value;
use tokio::sync::watch;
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

/// Works on `request` to its end in a task of its own, whatever its client does, and answers
/// 500 when that panics: with the request's reference, as any error nothing explains.
pub async fn work_to_the_end(mut request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let route = request.extensions().get::<NotedRoute>().cloned();
    let request_id = request
        .headers()
        .get(HEADER_REQUEST_ID)
        .and_then(|id| id.to_str().ok())
        .map(ToString::to_string);
    let at_work = request.extensions().get::<AtWork>().cloned();
    // Dropped with this future, which the client's leaving drops.
    let (_waits, client) = watch::channel(());
    request.extensions_mut().insert(Client(client));

    let work = fleet_logs::in_request(request_id.as_deref(), async move {
        let answer = next.run(request).await;
        drop(at_work);
        answer
    });
    let ended = match tokio::spawn(work.in_current_span()).await {
        Ok(answer) => return answer,
        Err(ended) => ended,
    };
    let why = match ended.try_into_panic() {
        Ok(panic) => Panicked::from_payload(panic.as_ref()).to_string(),
        Err(cancelled) => cancelled.to_string(),
    };
    // The route, not the path: a path may hold a secret key.
    tracing::error!(
        request_id = request_id.as_deref().unwrap_or_default(),
        "{method} {} was answered 500: {why}",
        route.unwrap_or_default().route()
    );
    let answer = build_error_response(
        ExceptionCode::ServerException,
        "",
        ErrorField::Message,
        None,
        request_id.as_deref(),
        None,
    );
    let mut response = (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(Value::Object(answer.body)),
    )
        .into_response();
    // Counted when the panic was.
    response.extensions_mut().insert(RecordedFault);
    response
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
}
