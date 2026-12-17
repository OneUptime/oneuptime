//! A fake product for tests: it answers each request and keeps it, so a test checks what was
//! asked as well as what was made of the answers.

use crate::transport::{ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use url::Url;

type Answer = dyn Fn(&HttpRequest, usize) -> Result<HttpResponse, TransportError> + Send + Sync;

/// A product's API that answers as a test says.
pub struct FakeApi {
    requests: Mutex<Vec<HttpRequest>>,
    answer: Box<Answer>,
}

impl fmt::Debug for FakeApi {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeApi")
            .field("requests", &self.requests.lock().len())
            .finish_non_exhaustive()
    }
}

impl FakeApi {
    /// An API that answers each request with `answer`, told how many of the same path it was
    /// asked before.
    pub fn new(
        answer: impl Fn(&HttpRequest, usize) -> Result<HttpResponse, TransportError>
            + Send
            + Sync
            + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::new(Vec::new()),
            answer: Box::new(answer),
        })
    }

    /// Every request it was sent, in order.
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().clone()
    }
}

#[async_trait]
impl ConnectorTransport for FakeApi {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let before = {
            let mut requests = self.requests.lock();
            let before = requests
                .iter()
                .filter(|r| path_of(r) == path_of(&request))
                .count();
            requests.push(request.clone());
            before
        };
        (self.answer)(&request, before)
    }
}

/// The path a request was sent to.
pub fn path_of(request: &HttpRequest) -> String {
    Url::parse(&request.url).map_or_else(|_| request.url.clone(), |url| url.path().to_owned())
}

/// A parameter of a request's query.
pub fn query_of(request: &HttpRequest, name: &str) -> Option<String> {
    Url::parse(&request.url)
        .ok()?
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The names of the parameters of a request's query, sorted.
pub fn query_names(request: &HttpRequest) -> Vec<String> {
    let mut names: Vec<String> = Url::parse(&request.url)
        .map(|url| url.query_pairs().map(|(key, _)| key.into_owned()).collect())
        .unwrap_or_default();
    names.sort();
    names
}

/// A request's JSON body.
pub fn json_of(request: &HttpRequest) -> Value {
    match &request.body {
        Some(HttpBody::Text(text)) => serde_json::from_str(text).unwrap_or_default(),
        _ => Value::Null,
    }
}

/// A field of the form a request carries.
pub fn field_of(request: &HttpRequest, name: &str) -> Option<String> {
    match &request.body {
        Some(HttpBody::Form(fields)) => fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone()),
        _ => None,
    }
}

/// The answer `status` with a JSON `body`.
pub fn answer(status: u16, body: &Value) -> HttpResponse {
    HttpResponse::new(status, body.to_string(), BTreeMap::new())
}

/// The same answer, with a header.
pub fn with_header(mut response: HttpResponse, name: &str, value: &str) -> HttpResponse {
    response
        .headers
        .insert(name.to_lowercase(), value.to_owned());
    response
}

/// An answer that never came: the request ran out of time.
pub fn timed_out() -> TransportError {
    TransportError("Could not reach data source: Timeout Error.".to_owned())
}
