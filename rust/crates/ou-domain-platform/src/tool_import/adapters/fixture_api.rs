//! A stand-in for another tool's API, for the adapters' tests (Node's
//! `ToolImportFixtureTransport`). Every request an adapter makes lands here
//! instead of the network: a route answers by path (and, when it cares, by
//! query), every request is recorded, and a route can answer a sequence
//! (429, 429, 200) to drive the rate-limit handling. A request no route
//! answers fails loudly, so an adapter that calls something its tool's
//! documentation does not list is caught.
//!
//! No test of an adapter calls a real tool: this is the only transport they
//! pass.

use crate::tool_import::http::{
    HttpError, HttpErrorKind, HttpRequest, HttpResponse, Pacer, ToolImportTransport, TransportError,
};
use crate::tool_import::support::ReadContext;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use url::Url;

/// An answer worked out from the request and its parsed URL.
pub type AnswerFn = Arc<dyn Fn(&HttpRequest, &Url) -> HttpResponse + Send + Sync>;

/// What a route answers to one request.
#[derive(Clone)]
pub enum FixtureAnswer {
    /// A status, JSON body and headers (Node's `json(body, status, headers)`).
    Json {
        /// The status.
        status: u16,
        /// The body; `Value::Null` sends no JSON body.
        body: Value,
        /// The headers, as the tool sends them.
        headers: Vec<(String, String)>,
    },
    /// The request never reached the tool (Node's `new Error(...)`).
    Unreachable(String),
    /// Worked out from the request (Node's function answer).
    With(AnswerFn),
}

impl fmt::Debug for FixtureAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Json { status, .. } => write!(f, "Json({status})"),
            Self::Unreachable(message) => write!(f, "Unreachable({message})"),
            Self::With(_) => write!(f, "With(..)"),
        }
    }
}

/// `json(body)`: a 200 with `body`.
pub fn json(body: Value) -> FixtureAnswer {
    json_status(body, 200)
}

/// `json(body, status)`.
pub fn json_status(body: Value, status: u16) -> FixtureAnswer {
    json_with_headers(body, status, &[])
}

/// `json(body, status, headers)`.
pub fn json_with_headers(body: Value, status: u16, headers: &[(&str, &str)]) -> FixtureAnswer {
    FixtureAnswer::Json {
        status,
        body,
        headers: headers
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect(),
    }
}

/// An answer worked out from the request and its parsed URL.
pub fn answer_with(
    answer: impl Fn(&HttpRequest, &Url) -> HttpResponse + Send + Sync + 'static,
) -> FixtureAnswer {
    FixtureAnswer::With(Arc::new(answer))
}

/// A response of `status` with `body`, for [`answer_with`].
pub fn response(body: Value, status: u16) -> HttpResponse {
    HttpResponse {
        status,
        headers: HashMap::new(),
        body_json: (!body.is_null()).then_some(body),
    }
}

#[derive(Debug)]
struct FixtureRoute {
    path: String,
    query: Vec<(String, String)>,
    answers: Vec<FixtureAnswer>,
    calls: usize,
}

/// The fake API (`FixtureApi`): routes, and every request it was sent.
#[derive(Debug, Default)]
pub struct FixtureApi {
    routes: Mutex<Vec<FixtureRoute>>,
    requests: Mutex<Vec<HttpRequest>>,
    urls: Mutex<Vec<Url>>,
}

impl FixtureApi {
    /// An API with no routes yet.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// `add`: requests to `path` (exactly, "/v2/users") get `answers`, in
    /// order, the last one repeating once the list runs out. Later routes
    /// win over earlier ones for the same request.
    pub fn route(&self, path: &str, answers: Vec<FixtureAnswer>) -> &Self {
        self.route_with_query(path, &[], answers)
    }

    /// [`Self::route`], for the requests that carry each of `query` (other
    /// parameters are ignored).
    pub fn route_with_query(
        &self,
        path: &str,
        query: &[(&str, &str)],
        answers: Vec<FixtureAnswer>,
    ) -> &Self {
        self.routes.lock().insert(
            0,
            FixtureRoute {
                path: path.to_string(),
                query: query
                    .iter()
                    .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                    .collect(),
                answers,
                calls: 0,
            },
        );
        self
    }

    /// Every request, in order.
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().clone()
    }

    /// Every request's URL, in order.
    pub fn urls(&self) -> Vec<Url> {
        self.urls.lock().clone()
    }

    /// `callsTo`: the requests to `path`, in order.
    pub fn calls_to(&self, path: &str) -> Vec<Url> {
        self.urls
            .lock()
            .iter()
            .filter(|url| url.path() == path)
            .cloned()
            .collect()
    }

    /// The value of query parameter `name` of `url`, if it has one.
    pub fn query_of(url: &Url, name: &str) -> Option<String> {
        url.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }

    /// This API as the transport an adapter reads through.
    pub fn transport(self: &Arc<Self>) -> Arc<dyn ToolImportTransport> {
        Arc::clone(self) as Arc<dyn ToolImportTransport>
    }
}

#[async_trait]
impl ToolImportTransport for FixtureApi {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests.lock().push(request.clone());
        let url = Url::parse(&request.url).map_err(|_| {
            TransportError::Refused(HttpError {
                kind: HttpErrorKind::Rejected,
                message: "The request address is not valid.".to_string(),
                status: None,
            })
        })?;
        self.urls.lock().push(url.clone());
        let answer = {
            let mut routes = self.routes.lock();
            let route = routes.iter_mut().find(|route| {
                route.path == url.path()
                    && route.query.iter().all(|(name, value)| {
                        Self::query_of(&url, name).as_deref() == Some(value.as_str())
                    })
            });
            let Some(route) = route else {
                return Err(TransportError::Failed(format!(
                    "The fixture API has no route for {}{}",
                    url.path(),
                    url.query()
                        .map(|query| format!("?{query}"))
                        .unwrap_or_default()
                )));
            };
            let index = route.calls.min(route.answers.len().saturating_sub(1));
            route.calls += 1;
            route.answers.get(index).cloned()
        };
        match answer {
            Some(FixtureAnswer::Json {
                status,
                body,
                headers,
            }) => Ok(HttpResponse {
                status,
                headers: headers
                    .into_iter()
                    .map(|(name, value)| (name.to_ascii_lowercase(), value))
                    .collect(),
                body_json: (!body.is_null()).then_some(body),
            }),
            Some(FixtureAnswer::Unreachable(message)) => Err(TransportError::Failed(message)),
            Some(FixtureAnswer::With(answer)) => Ok(answer(&request, &url)),
            None => Err(TransportError::Failed(format!(
                "The fixture route for {} has no answers",
                url.path()
            ))),
        }
    }
}

/// A clock that moves only when the read waits, and records each wait
/// (`RecordingSleep`).
#[derive(Debug)]
pub struct RecordingPacer {
    now: Mutex<i64>,
    waits: Mutex<Vec<u64>>,
}

impl RecordingPacer {
    /// A clock at `now_ms`.
    pub fn at(now_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            now: Mutex::new(now_ms),
            waits: Mutex::new(Vec::new()),
        })
    }

    /// Every wait the read asked for, in milliseconds, in order.
    pub fn waits(&self) -> Vec<u64> {
        self.waits.lock().clone()
    }
}

#[async_trait]
impl Pacer for RecordingPacer {
    fn now_ms(&self) -> i64 {
        *self.now.lock()
    }

    async fn sleep(&self, ms: u64) {
        self.waits.lock().push(ms);
        *self.now.lock() += i64::try_from(ms).unwrap_or(i64::MAX);
    }
}

/// How many requests a test's read may make, as Node's tests allow.
pub const TEST_MAX_REQUESTS: u32 = 500;

/// How long a test's read may take, as Node's tests allow: 15 minutes.
pub const TEST_READ_BUDGET_MS: i64 = 15 * 60 * 1000;

/// The context a test reads `api` with, at `now_ms` (Node's tests'
/// `context(api)`): 500 requests and 15 minutes at most, no request timeout
/// of its own. The pacer is handed back to read the waits from.
pub fn context(api: &Arc<FixtureApi>, now_ms: i64) -> (ReadContext, Arc<RecordingPacer>) {
    let pacer = RecordingPacer::at(now_ms);
    (
        ReadContext {
            transport: api.transport(),
            pacer: Arc::clone(&pacer) as Arc<dyn Pacer>,
            max_requests: TEST_MAX_REQUESTS,
            deadline_at_ms: now_ms + TEST_READ_BUDGET_MS,
            request_timeout_ms: 0,
            progress: None,
            imported_subscriber_ids: None,
        },
        pacer,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json as value;

    fn request(url: &str) -> HttpRequest {
        HttpRequest {
            url: url.to_string(),
            headers: Vec::new(),
            timeout_ms: 0,
        }
    }

    #[tokio::test]
    async fn a_route_answers_by_path_and_query_in_order_and_a_stray_request_fails(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let api = FixtureApi::new();
        api.route(
            "/v2/users",
            vec![json_status(value!({}), 429), json(value!({ "users": [] }))],
        )
        .route_with_query(
            "/v2/users",
            &[("page", "2")],
            vec![json(value!({ "page": 2 }))],
        );
        let transport = api.transport();
        let first = transport
            .send(request("https://api.example.com/v2/users"))
            .await
            .map_err(|_| "first")?;
        assert_eq!(first.status, 429);
        let second = transport
            .send(request("https://api.example.com/v2/users?page=1"))
            .await
            .map_err(|_| "second")?;
        assert_eq!(second.body_json, Some(value!({ "users": [] })));
        let third = transport
            .send(request("https://api.example.com/v2/users"))
            .await
            .map_err(|_| "third")?;
        assert_eq!(third.status, 200, "the last answer repeats");
        let paged = transport
            .send(request("https://api.example.com/v2/users?page=2&limit=5"))
            .await
            .map_err(|_| "paged")?;
        assert_eq!(paged.body_json, Some(value!({ "page": 2 })));
        assert!(matches!(
            transport
                .send(request("https://api.example.com/v2/teams"))
                .await,
            Err(TransportError::Failed(message)) if message.contains("/v2/teams")
        ));
        assert_eq!(api.calls_to("/v2/users").len(), 4);
        assert_eq!(api.requests().len(), 5);
        assert_eq!(api.urls().len(), 5);
        api.route(
            "/echo",
            vec![answer_with(|_, url| {
                response(
                    value!({ "q": FixtureApi::query_of(url, "q") }),
                    if url.query().is_some() { 200 } else { 204 },
                )
            })],
        );
        let echoed = transport
            .send(request("https://api.example.com/echo?q=x"))
            .await
            .map_err(|_| "echo")?;
        assert_eq!(echoed.body_json, Some(value!({ "q": "x" })));
        api.route("/down", vec![FixtureAnswer::Unreachable("down".into())]);
        assert!(matches!(
            transport.send(request("https://api.example.com/down")).await,
            Err(TransportError::Failed(message)) if message == "down"
        ));
        let (context, pacer) = context(&api, 1_000);
        context.pacer.sleep(250).await;
        assert_eq!(context.now_ms(), 1_250);
        assert_eq!(pacer.waits(), vec![250]);
        Ok(())
    }
}
