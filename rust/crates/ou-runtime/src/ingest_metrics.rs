//! The requests telemetry arrives by, counted in the telemetry ingestion metrics of the Monitor
//! OneUptime page (Node's `IngestRequestMetrics.ts`): how many each route took in, by outcome,
//! how long each took to answer, and the size of each payload as it came, before its coding is
//! undone.
//!
//! An ingest router is layered with [`ingest_metrics_middleware`] and a function that names the
//! signal and surface of each of its routes, the way Node mounted `ingestMetricsMiddleware(signal,
//! surface)` on each. The layer sits outside the router's key check, so a request refused for its
//! key is counted as rejected too. A protocol that is no HTTP route (OTLP over gRPC, MQTT, Azure
//! Event Hubs) records each request itself with [`telemetry_ingest::record_request`].

use crate::app_metrics::telemetry_ingest::{self, IngestRoute};
use axum::body::{Body, HttpBody as _};
use axum::extract::{MatchedPath, Request, State};
use axum::http::{header, HeaderMap, Method};
use axum::middleware::Next;
use axum::response::Response;
use http_body_util::BodyExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

/// What an ingest router counts each of its routes under: the signal and surface of a request
/// to a route pattern (`MatchedPath`, as axum writes it) by a method, or `None` for a route that
/// takes in no telemetry, such as a key check or a health probe.
pub type IngestRoutes = fn(&Method, &str) -> Option<IngestRoute>;

/// Marks an answer given while telemetry ingestion is switched off
/// (`DISABLE_TELEMETRY_INGESTION`): Node answered such a request before its metrics were
/// mounted, so it is not counted as a request taken in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IngestionSwitchedOff;

/// The `Content-Length` a request was sent with, when it says one.
fn content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|length| *length > 0)
}

/// One request an ingest route is taking in: counted once when it is answered, or when its
/// client leaves before any answer.
struct IngestRequest {
    route: IngestRoute,
    started: Instant,
    content_length: Option<u64>,
    read: Arc<AtomicU64>,
    finished: bool,
}

impl IngestRequest {
    /// Counts the request, answered with `status_code` (`0` when it was not answered).
    ///
    /// Its payload is the body as it came: its `Content-Length`, or, sent without one, the
    /// bytes read of it. A body never read counts at its `Content-Length` for a request that
    /// was accepted, and not at all for one refused before it was read.
    fn finish(&mut self, status_code: u16) {
        if self.finished {
            return;
        }
        self.finished = true;
        let outcome = telemetry_ingest::outcome_of(status_code);
        let read = self.read.load(Ordering::Relaxed);
        let payload = if read > 0 {
            self.content_length.unwrap_or(read)
        } else if outcome == "accepted" {
            self.content_length.unwrap_or(0)
        } else {
            0
        };
        let duration_ms = self.started.elapsed().as_secs_f64() * 1000.0;
        telemetry_ingest::record_request(self.route, outcome, duration_ms, payload);
    }

    /// A request whose answer was marked as given while ingestion is switched off.
    fn forget(&mut self) {
        self.finished = true;
    }
}

impl Drop for IngestRequest {
    /// A client that left before any answer: an error, as its sender saw no success.
    fn drop(&mut self) {
        self.finish(0);
    }
}

/// Counts each request to a route `routes` names (Node's `ingestMetricsMiddleware`): by its
/// signal, its surface and its outcome (`accepted`, `rejected` or `error`), how long it took to
/// answer, and the size of its payload as it came. A route `routes` does not name passes on
/// uncounted.
pub async fn ingest_metrics_middleware(
    State(routes): State<IngestRoutes>,
    request: Request,
    next: Next,
) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .and_then(|matched| routes(request.method(), matched.as_str()));
    let Some(route) = route else {
        return next.run(request).await;
    };
    let read = Arc::new(AtomicU64::new(0));
    let mut counting = IngestRequest {
        route,
        started: Instant::now(),
        content_length: content_length(request.headers()),
        read: Arc::clone(&read),
        finished: false,
    };
    let (parts, body) = request.into_parts();
    let body = if body.is_end_stream() {
        body
    } else {
        Body::new(body.map_frame(move |frame| {
            if let Some(data) = frame.data_ref() {
                read.fetch_add(data.len() as u64, Ordering::Relaxed);
            }
            frame
        }))
    };
    let response = next.run(Request::from_parts(parts, body)).await;
    if response
        .extensions()
        .get::<IngestionSwitchedOff>()
        .is_some()
    {
        counting.forget();
    } else {
        counting.finish(response.status().as_u16());
    }
    response
}

/// The route among `routes` whose pattern `path` ends with: an ingest router's own routes,
/// wherever the router is mounted (under `/telemetry`, `/probe-ingest` or the root).
pub fn route_ending(path: &str, routes: &[(&str, IngestRoute)]) -> Option<IngestRoute> {
    routes
        .iter()
        .find(|(pattern, _)| path.ends_with(pattern))
        .map(|(_, route)| *route)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_metrics::telemetry_ingest::{
        BYTES, REQUEST_COUNT, REQUEST_DURATION, REQUEST_PAYLOAD_SIZE,
    };
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::Router;
    use tower::ServiceExt;

    /// `path` without the `/telemetry` prefix Node's telemetry routes are also mounted under, and
    /// without a trailing slash.
    fn unprefixed(path: &str) -> &str {
        let path = path.strip_prefix("/telemetry").unwrap_or(path);
        match path.strip_suffix('/') {
            Some(trimmed) if !trimmed.is_empty() => trimmed,
            _ => path,
        }
    }

    const LOGS: IngestRoute = IngestRoute::new("logs", "fluent");

    fn routes(method: &Method, path: &str) -> Option<IngestRoute> {
        match (method, unprefixed(path)) {
            (&Method::POST, "/fluentd/v1/logs" | "/refused" | "/unread" | "/off") => Some(LOGS),
            _ => None,
        }
    }

    async fn read_it(body: Bytes) -> StatusCode {
        if body.is_empty() {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::OK
        }
    }

    fn app() -> Router {
        let prefixed = Router::new()
            .route("/fluentd/v1/logs", post(read_it))
            .route("/refused", post(|| async { StatusCode::UNAUTHORIZED }))
            .route("/unread", post(|| async { StatusCode::OK }))
            .route(
                "/off",
                post(|| async {
                    let mut answer = StatusCode::OK.into_response();
                    answer.extensions_mut().insert(IngestionSwitchedOff);
                    answer
                }),
            )
            .route("/fluentd/v1/health", get(|| async { StatusCode::OK }));
        Router::new()
            .nest("/telemetry", prefixed.clone())
            .merge(prefixed)
            .layer(axum::middleware::from_fn_with_state(
                routes as IngestRoutes,
                ingest_metrics_middleware,
            ))
    }

    async fn send(
        method: Method,
        path: &str,
        body: &'static [u8],
        length: Option<usize>,
    ) -> Result<StatusCode, Box<dyn std::error::Error>> {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(length) = length {
            request = request.header(header::CONTENT_LENGTH, length);
        }
        let answer = app().oneshot(request.body(Body::from(body))?).await?;
        Ok(answer.status())
    }

    fn of(outcome: &str) -> [(&'static str, String); 3] {
        [
            ("telemetry.signal", "logs".to_string()),
            ("telemetry.surface", "fluent".to_string()),
            ("outcome", outcome.to_string()),
        ]
    }

    fn count(outcome: &str) -> f64 {
        let attributes = of(outcome);
        let given: Vec<(&str, &str)> = attributes
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        REQUEST_COUNT.sum_of(&given)
    }

    const PAYLOAD: [(&str, &str); 2] = [
        ("telemetry.signal", "logs"),
        ("telemetry.surface", "fluent"),
    ];

    #[tokio::test]
    async fn each_request_a_route_takes_in_is_counted_by_its_outcome_with_its_payload(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Read, with its length: the length it was sent with, under either mount.
        assert_eq!(
            send(Method::POST, "/fluentd/v1/logs", b"0123456789", Some(10)).await?,
            StatusCode::OK
        );
        assert_eq!(
            send(Method::POST, "/telemetry/fluentd/v1/logs", b"0123", Some(4)).await?,
            StatusCode::OK
        );
        // Read, sent with no length: the bytes read of it.
        assert_eq!(
            send(Method::POST, "/fluentd/v1/logs", b"abcdef", None).await?,
            StatusCode::OK
        );
        assert_eq!(count("accepted"), 3.0);
        assert_eq!(REQUEST_PAYLOAD_SIZE.count_of(&PAYLOAD), 3);
        assert_eq!(BYTES.sum_of(&PAYLOAD), 20.0);

        // Refused before its body was read: rejected, with no payload.
        assert_eq!(
            send(Method::POST, "/refused", b"never read", Some(10)).await?,
            StatusCode::UNAUTHORIZED
        );
        // An empty body read and refused: rejected, nothing to measure.
        assert_eq!(
            send(Method::POST, "/fluentd/v1/logs", b"", None).await?,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(count("rejected"), 2.0);
        assert_eq!(BYTES.sum_of(&PAYLOAD), 20.0);

        // Accepted without reading it: its length.
        assert_eq!(
            send(Method::POST, "/unread", b"12345", Some(5)).await?,
            StatusCode::OK
        );
        assert_eq!(count("accepted"), 4.0);
        assert_eq!(BYTES.sum_of(&PAYLOAD), 25.0);

        // Answered while ingestion is switched off, and a route that takes nothing in: not
        // counted.
        assert_eq!(
            send(Method::POST, "/off", b"x", Some(1)).await?,
            StatusCode::OK
        );
        assert_eq!(
            send(Method::GET, "/fluentd/v1/health", b"", None).await?,
            StatusCode::OK
        );
        assert_eq!(count("accepted"), 4.0);
        let timed: Vec<(&str, &str)> = vec![
            ("telemetry.signal", "logs"),
            ("telemetry.surface", "fluent"),
            ("outcome", "accepted"),
        ];
        assert_eq!(REQUEST_DURATION.count_of(&timed), 4);
        Ok(())
    }

    #[test]
    fn a_client_that_leaves_unanswered_is_counted_an_error() {
        let route = IngestRoute::new("traces", "otel-traces");
        drop(IngestRequest {
            route,
            started: Instant::now(),
            content_length: Some(9),
            read: Arc::new(AtomicU64::new(9)),
            finished: false,
        });
        let attributes = [
            ("telemetry.signal", "traces"),
            ("telemetry.surface", "otel-traces"),
            ("outcome", "error"),
        ];
        assert_eq!(REQUEST_COUNT.sum_of(&attributes), 1.0);
        assert_eq!(
            BYTES.sum_of(&[
                ("telemetry.signal", "traces"),
                ("telemetry.surface", "otel-traces")
            ]),
            9.0
        );
    }

    #[test]
    fn an_answer_is_an_outcome_and_a_path_is_its_route() {
        for (status, outcome) in [
            (200, "accepted"),
            (202, "accepted"),
            (204, "accepted"),
            (400, "rejected"),
            (429, "rejected"),
            (500, "error"),
            (503, "error"),
            (0, "error"),
            (302, "error"),
        ] {
            assert_eq!(telemetry_ingest::outcome_of(status), outcome, "{status}");
        }
        assert_eq!(unprefixed("/telemetry/otlp/v1/logs"), "/otlp/v1/logs");
        assert_eq!(unprefixed("/otlp/v1/logs/"), "/otlp/v1/logs");
        assert_eq!(unprefixed("/"), "/");
        assert_eq!(unprefixed("/telemetry"), "");
        let routes = [
            ("/probe/syslog", IngestRoute::new("logs", "probe-syslog")),
            ("/otlp/v1/logs", IngestRoute::new("logs", "otel-logs")),
        ];
        assert_eq!(
            route_ending("/probe-ingest/probe/syslog", &routes),
            Some(IngestRoute::new("logs", "probe-syslog"))
        );
        assert_eq!(
            route_ending("/telemetry/otlp/v1/logs", &routes).map(|route| route.surface),
            Some("otel-logs")
        );
        assert_eq!(route_ending("/probe/syslog/other", &routes), None);
    }
}
