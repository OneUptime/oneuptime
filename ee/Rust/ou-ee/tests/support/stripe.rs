//! A scripted Stripe: answers each `METHOD /path` from a queue of replies
//! (200 `{}` once the queue is empty) and records every request it is sent,
//! with its query, headers and form.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::IntoFuture;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::Barrier;

/// A request the scripted Stripe was sent.
#[derive(Debug, Clone)]
pub struct Call {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub body: String,
}

impl Call {
    /// `METHOD /path`.
    pub fn route(&self) -> String {
        format!("{} {}", self.method, self.path)
    }

    /// The form it was sent, in order.
    pub fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .into_owned()
            .collect()
    }

    /// A header it was sent.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }
}

/// `pairs` as owned strings, to compare with a form or a query.
pub fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

/// How Stripe lists the subscription `call` asked it for, under `id`.
pub fn made_for(call: &Call, id: &str) -> Value {
    let form: HashMap<String, String> = call.form().into_iter().collect();
    json!({
        "id": id,
        "customer": form.get("customer"),
        "status": "active",
        "items": { "data": [{ "id": format!("si_{id}"), "price": { "id": form.get("items[0][price]") } }] },
        "metadata": {
            "projectId": form.get("metadata[projectId]"),
            "replacedSubscriptionId": form.get("metadata[replacedSubscriptionId]"),
        },
    })
}

/// One answer the scripted Stripe gives.
#[derive(Debug, Clone)]
pub struct Reply {
    status: u16,
    body: String,
    headers: Vec<(&'static str, String)>,
}

impl Reply {
    /// The answer with a header added.
    pub fn with_header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_string()));
        self
    }
}

/// An answer with a JSON body.
pub fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        body: body.to_string(),
        headers: Vec::new(),
    }
}

/// An answer with any body.
pub fn raw(status: u16, body: &str) -> Reply {
    Reply {
        status,
        body: body.to_string(),
        headers: Vec::new(),
    }
}

/// Stripe's refusal: `{"error": {...}}` with `status`.
pub fn refusal(status: u16, error_type: &str, code: Option<&str>, message: &str) -> Reply {
    let mut error = json!({"type": error_type, "message": message});
    if let Some(code) = code {
        error["code"] = json!(code);
    }
    reply(status, json!({ "error": error }))
}

/// A list answer.
pub fn list(data: Value, has_more: bool) -> Reply {
    reply(
        200,
        json!({"object": "list", "data": data, "has_more": has_more}),
    )
}

/// Told of each request before it is answered.
type Listener = Arc<dyn Fn(&Call) + Send + Sync>;

#[derive(Default)]
struct Script {
    replies: HashMap<String, VecDeque<Reply>>,
    /// The cards customers hold, the default first.
    cards: HashMap<String, Vec<String>>,
    calls: Vec<Call>,
    listener: Option<Listener>,
    /// The routes that are answered to several requests at once.
    together: HashMap<String, Arc<Barrier>>,
}

impl Script {
    /// What Stripe says of the cards a customer holds, to a request that reads them.
    fn cards_held(&self, call: &Call) -> Option<Reply> {
        let route = call.route();
        if route == "GET /payment_methods" {
            let query: HashMap<String, String> = url::form_urlencoded::parse(call.query.as_bytes())
                .into_owned()
                .collect();
            let cards = self.cards.get(query.get("customer")?)?;
            let is_card = query.get("type").is_some_and(|kind| kind == "card");
            let held: Vec<Value> = cards
                .iter()
                .filter(|_| is_card)
                .map(|id| json!({"id": id, "card": {"brand": "visa", "last4": "4242"}}))
                .collect();
            return Some(list(json!(held), false));
        }
        let customer = route.strip_prefix("GET /customers/")?;
        let default = self.cards.get(customer)?.first();
        Some(reply(
            200,
            json!({"id": customer, "invoice_settings": {"default_payment_method": default}}),
        ))
    }
}

impl fmt::Debug for Script {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Script")
            .field("replies", &self.replies)
            .field("calls", &self.calls)
            .finish_non_exhaustive()
    }
}

/// The scripted Stripe.
#[derive(Debug, Clone, Default)]
pub struct MockStripe(Arc<Mutex<Script>>);

impl MockStripe {
    /// Queues `replies` for `route` (`METHOD /path`, without the query).
    pub fn on(&self, route: &str, replies: Vec<Reply>) {
        self.0
            .lock()
            .replies
            .entry(route.to_string())
            .or_default()
            .extend(replies);
    }

    /// Queues `replies` for `route` in place of what is left of its queue.
    pub fn reset(&self, route: &str, replies: Vec<Reply>) {
        self.0.lock().replies.remove(route);
        self.on(route, replies);
    }

    /// From now on `customer` holds `cards`, the first its default: what a read of them is
    /// answered where no reply is queued for it.
    pub fn customer_holds(&self, customer: &str, cards: &[&str]) {
        let cards = cards.iter().map(|card| card.to_string()).collect();
        self.0.lock().cards.insert(customer.to_string(), cards);
    }

    /// Tells `listener` of each request from now on, before it is answered.
    pub fn listen(&self, listener: impl Fn(&Call) + Send + Sync + 'static) {
        self.0.lock().listener = Some(Arc::new(listener));
    }

    /// Answers `route` from now on once `count` requests for it have come, and all of them then.
    /// Nothing else may keep them apart: where one waits for a lock another holds, all wait here
    /// until the client gives up.
    pub fn answers_together(&self, route: &str, count: usize) {
        let gate = Arc::new(Barrier::new(count));
        self.0.lock().together.insert(route.to_string(), gate);
    }

    /// The requests sent so far.
    pub fn calls(&self) -> Vec<Call> {
        self.0.lock().calls.clone()
    }

    /// The routes of the requests sent so far.
    pub fn routes(&self) -> Vec<String> {
        self.0.lock().calls.iter().map(Call::route).collect()
    }

    /// The requests sent so far, forgotten.
    pub fn take_calls(&self) -> Vec<Call> {
        std::mem::take(&mut self.0.lock().calls)
    }

    /// Serves it on a free port: its API base (`http://<addr>/v1`).
    pub async fn serve(&self) -> Result<String, std::io::Error> {
        let app = Router::new().fallback(answer).with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(format!("http://{address}/v1"))
    }
}

async fn answer(State(mock): State<MockStripe>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    let path = parts
        .uri
        .path()
        .strip_prefix("/v1")
        .unwrap_or_default()
        .to_string();
    let call = Call {
        method: parts.method.to_string(),
        path,
        query: parts.uri.query().unwrap_or_default().to_string(),
        headers: parts.headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    };
    let listener = mock.0.lock().listener.clone();
    if let Some(listener) = listener {
        listener(&call);
    }
    let gate = mock.0.lock().together.get(&call.route()).cloned();
    if let Some(gate) = gate {
        gate.wait().await;
    }
    let next = {
        let mut script = mock.0.lock();
        let next = script
            .replies
            .get_mut(&call.route())
            .and_then(VecDeque::pop_front)
            .or_else(|| script.cards_held(&call));
        script.calls.push(call);
        next
    }
    .unwrap_or_else(|| reply(200, json!({})));
    let mut response = (
        StatusCode::from_u16(next.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        next.body,
    )
        .into_response();
    for (name, value) in next.headers {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response
                .headers_mut()
                .insert(HeaderName::from_static(name), value);
        }
    }
    response
}
