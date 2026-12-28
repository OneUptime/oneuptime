//! OpenStack service HTTP client with pacing, retries, pagination, service run accounting,
//! round-robin read turns, and rolling-send gate (`OpenStackServiceClient.ts`,
//! `OpenStackServiceRun.ts`, `OpenStackReadTurns.ts`, `OpenStackRollingSend.ts` at
//! `9d77202ce4e`).

use crate::openstack::keystone::{
    compute_retry_delay_in_ms, OpenStackCollectorMemory, OpenStackKeystoneSession,
    MAX_ATTEMPTS_PER_REQUEST,
};
use crate::openstack::transport::{
    classify_openstack_error, read_error_message, ClassifiedOpenStackError, OpenStackApiErrorKind,
    OpenStackHttpRequest, OpenStackHttpResponse, OpenStackTransport, OpenStackTransportError,
};
use crate::openstack::types::{
    OpenStackCollectionErrorCode, OpenStackServiceOutcome, OpenStackServiceType,
};
use async_trait::async_trait;
use ou_openstack::instance_metrics::InstanceMetricsMode;
use parking_lot::Mutex;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;

// =========================================================================
// Clock (`OpenStackClock`)
// =========================================================================

#[async_trait]
pub trait OpenStackClock: Send + Sync {
    fn now_ms(&self) -> i64;
    async fn sleep(&self, milliseconds: u64);
    fn random(&self) -> f64;
}

#[derive(Debug, Default)]
pub struct SystemOpenStackClock;

#[async_trait]
impl OpenStackClock for SystemOpenStackClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    async fn sleep(&self, milliseconds: u64) {
        if milliseconds > 0 {
            tokio::time::sleep(Duration::from_millis(milliseconds)).await;
        }
    }

    fn random(&self) -> f64 {
        rand::random::<f64>()
    }
}

// =========================================================================
// Query building & Service Client (`OpenStackServiceClient.ts`)
// =========================================================================

pub const DEFAULT_OPENSTACK_PAGE_SIZE: usize = 1_000;
pub const OPENSTACK_REQUEST_TIMEOUT_IN_MS: u64 = 60_000;
pub const SLOW_ANSWER_THRESHOLD_IN_MS: i64 = 5_000;
pub const MAX_PACE_IN_MS: i64 = 30_000;
pub const LATENCY_CLIMB_FACTOR: f64 = 3.0;
pub const LATENCY_CLIMB_FLOOR_IN_MS: f64 = 1_000.0;
pub const MAX_PAGES_PER_LIST: usize = 1_000;

/// JS `encodeURIComponent`-equivalent unreserved character set (`A-Z a-z 0-9 - _ . ! ~ * ' ( )`).
const JS_URI_COMPONENT: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

pub fn encode_uri_component(input: &str) -> String {
    utf8_percent_encode(input, JS_URI_COMPONENT).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenStackQueryValue {
    Scalar(String),
    List(Vec<String>),
}

impl OpenStackQueryValue {
    pub fn str(s: impl Into<String>) -> Self {
        Self::Scalar(s.into())
    }

    pub fn num(n: usize) -> Self {
        Self::Scalar(n.to_string())
    }

    pub fn list(items: Vec<String>) -> Self {
        Self::List(items)
    }
}

pub type OpenStackQuery = Vec<(String, OpenStackQueryValue)>;

/// Builds a URL query string matching `buildOpenStackQueryString`.
pub fn build_openstack_query_string(query: &[(String, OpenStackQueryValue)]) -> String {
    if query.is_empty() {
        return String::new();
    }
    let mut parts = Vec::new();
    for (key, value) in query {
        let ek = encode_uri_component(key);
        match value {
            OpenStackQueryValue::Scalar(s) => {
                parts.push(format!("{ek}={}", encode_uri_component(s)));
            }
            OpenStackQueryValue::List(items) => {
                for item in items {
                    parts.push(format!("{ek}={}", encode_uri_component(item)));
                }
            }
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenStackPaging {
    /// `<key>_links` holds a `rel: "next"` (Nova, Neutron, Cinder).
    Links,
    /// Top-level `next` string (Glance).
    Next,
    /// `<key>_links` holds a `rel: "next"`, paged with `offset` (Manila).
    Offset,
    /// Top-level `links` array or `{ next }` object (Trove, Designate).
    BodyLinks,
    /// Bare JSON array response (Swift); full page means more may follow.
    BareList,
    /// No paging (Keystone, Placement, small Nova/Neutron endpoints).
    None,
}

#[derive(Debug, Clone)]
pub struct OpenStackJsonAnswer {
    pub body: Map<String, Value>,
    pub date: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OpenStackListAnswer<T = Value> {
    pub items: Vec<T>,
    pub date: Option<String>,
    pub is_truncated: bool,
    pub page_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackGetOptions {
    pub read: String,
    pub path: Option<String>,
    pub url: Option<String>,
    pub query: OpenStackQuery,
    pub without_token: bool,
    pub accepts_multiple_choices: bool,
    pub bare_list_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct OpenStackListOptions {
    pub read: String,
    pub path: String,
    pub key: String,
    pub paging: OpenStackPaging,
    pub query: OpenStackQuery,
    pub id_field: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug)]
struct ClientMutableState {
    request_count: usize,
    headers: BTreeMap<String, String>,
    slowest_answer_in_ms: i64,
    paused_for_in_ms: i64,
    pace_until: i64,
    last_pace_in_ms: i64,
    waiting_for_pace: i64,
    answer_count: usize,
    answer_time_in_ms: i64,
}

/// Service-scoped OpenStack HTTP client with interior-mutable pacing and metrics
/// (`OpenStackServiceClient` in `OpenStackServiceClient.ts`).
pub struct OpenStackServiceClient {
    pub service: OpenStackServiceType,
    pub region_name: String,
    pub base_url: String,
    pub page_size: usize,
    transport: Arc<dyn OpenStackTransport>,
    clock: Arc<dyn OpenStackClock>,
    deadline_at: i64,
    session: Arc<OpenStackKeystoneSession>,
    user_agent: String,
    request_timeout_in_ms: u64,
    usual_answer_in_ms: Option<f64>,
    state: Mutex<ClientMutableState>,
}

impl fmt::Debug for OpenStackServiceClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackServiceClient")
            .field("service", &self.service)
            .field("region_name", &self.region_name)
            .field("base_url", &self.base_url)
            .finish()
    }
}

pub struct OpenStackServiceClientOptions {
    pub service: OpenStackServiceType,
    pub region_name: String,
    pub base_url: String,
    pub transport: Arc<dyn OpenStackTransport>,
    pub clock: Arc<dyn OpenStackClock>,
    pub deadline_at: i64,
    pub session: Arc<OpenStackKeystoneSession>,
    pub user_agent: String,
    pub request_timeout_in_ms: Option<u64>,
    pub headers: BTreeMap<String, String>,
    pub page_size: Option<usize>,
    pub usual_answer_in_ms: Option<f64>,
}

impl fmt::Debug for OpenStackServiceClientOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackServiceClientOptions")
            .field("service", &self.service)
            .field("region_name", &self.region_name)
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl OpenStackServiceClient {
    pub fn new(options: OpenStackServiceClientOptions) -> Self {
        Self {
            service: options.service,
            region_name: options.region_name,
            base_url: options.base_url,
            page_size: options.page_size.unwrap_or(DEFAULT_OPENSTACK_PAGE_SIZE),
            transport: options.transport,
            clock: options.clock,
            deadline_at: options.deadline_at,
            session: options.session,
            user_agent: options.user_agent,
            request_timeout_in_ms: options
                .request_timeout_in_ms
                .unwrap_or(OPENSTACK_REQUEST_TIMEOUT_IN_MS),
            usual_answer_in_ms: options.usual_answer_in_ms,
            state: Mutex::new(ClientMutableState {
                request_count: 0,
                headers: options.headers,
                slowest_answer_in_ms: 0,
                paused_for_in_ms: 0,
                pace_until: 0,
                last_pace_in_ms: 0,
                waiting_for_pace: 0,
                answer_count: 0,
                answer_time_in_ms: 0,
            }),
        }
    }

    pub fn headers_snapshot(&self) -> BTreeMap<String, String> {
        self.state.lock().headers.clone()
    }

    pub fn set_headers(&self, headers: BTreeMap<String, String>) {
        self.state.lock().headers = headers;
    }

    pub fn set_header(&self, key: impl Into<String>, value: impl Into<String>) {
        self.state.lock().headers.insert(key.into(), value.into());
    }

    pub fn remove_header(&self, key: &str) {
        self.state.lock().headers.remove(key);
    }

    pub fn request_count(&self) -> usize {
        self.state.lock().request_count
    }

    pub fn slowest_answer_in_ms(&self) -> i64 {
        self.state.lock().slowest_answer_in_ms
    }

    pub fn paused_for_in_ms(&self) -> i64 {
        self.state.lock().paused_for_in_ms
    }

    pub fn has_been_slow(&self) -> bool {
        self.state.lock().last_pace_in_ms > 0
    }

    pub fn average_answer_in_ms(&self) -> Option<f64> {
        let s = self.state.lock();
        if s.answer_count > 0 {
            Some(s.answer_time_in_ms as f64 / s.answer_count as f64)
        } else {
            None
        }
    }

    pub fn deadline_at(&self) -> i64 {
        self.deadline_at
    }

    pub fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    pub fn describe(&self) -> String {
        format!("{} in {}", self.service.title(), self.region_name)
    }

    fn read_key(&self, read: &str) -> String {
        format!("{}:{read}", self.service.as_str())
    }

    fn slow_answer_line(&self) -> i64 {
        match self.usual_answer_in_ms {
            None => SLOW_ANSWER_THRESHOLD_IN_MS,
            Some(usual) => {
                let scaled = (usual * LATENCY_CLIMB_FACTOR).max(LATENCY_CLIMB_FLOOR_IN_MS);
                (scaled as i64).min(SLOW_ANSWER_THRESHOLD_IN_MS)
            }
        }
    }

    fn pace(&self, latency: i64) {
        let latency = latency.max(0);
        let line = self.slow_answer_line();
        let now = self.clock.now_ms();
        let mut s = self.state.lock();
        s.answer_count += 1;
        s.answer_time_in_ms += latency;
        s.slowest_answer_in_ms = s.slowest_answer_in_ms.max(latency);
        if latency >= line {
            s.last_pace_in_ms = latency.min(MAX_PACE_IN_MS);
            s.pace_until = now.saturating_add(s.last_pace_in_ms);
        }
    }

    async fn wait_for_pace(&self, read: &str) -> Result<(), OpenStackTransportError> {
        let wait = {
            let mut s = self.state.lock();
            let now = self.clock.now_ms();
            let remaining = s.pace_until - now;
            if remaining <= 0 {
                return Ok(());
            }
            let wait =
                remaining.saturating_add(s.waiting_for_pace.saturating_mul(s.last_pace_in_ms));
            if now.saturating_add(wait) >= self.deadline_at {
                return Err(OpenStackTransportError::BudgetExceeded(format!(
                    "The collection ran out of time before {} could be asked for {read}.",
                    self.describe()
                )));
            }
            s.waiting_for_pace += 1;
            s.paused_for_in_ms = s.paused_for_in_ms.saturating_add(wait);
            wait
        };

        self.clock.sleep(wait as u64).await;
        self.state.lock().waiting_for_pace -= 1;
        Ok(())
    }

    fn parse_body(
        &self,
        response: &OpenStackHttpResponse,
        read: &str,
        url: &str,
        bare_list_key: Option<&str>,
    ) -> Result<Map<String, Value>, OpenStackTransportError> {
        let parsed: Option<Value> = serde_json::from_str(&response.body).ok();

        if let Some(key) = bare_list_key {
            if let Some(Value::Array(arr)) = parsed {
                let mut m = Map::new();
                m.insert(key.to_string(), Value::Array(arr));
                return Ok(m);
            }
            if response.body.trim().is_empty() {
                let mut m = Map::new();
                m.insert(key.to_string(), Value::Array(Vec::new()));
                return Ok(m);
            }
        }

        if let Some(Value::Object(obj)) = parsed {
            return Ok(obj);
        }

        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Malformed,
            status: response.status,
            url: url.to_string(),
            message: format!(
                "{} answered {read} with something other than JSON. Is the catalog's URL for it right?",
                self.describe()
            ),
        })
    }

    fn quote_error(response: &OpenStackHttpResponse) -> String {
        match read_error_message(&response.body) {
            Some(msg) => format!(": {msg}"),
            None => ".".to_string(),
        }
    }

    pub async fn get(
        &self,
        data: OpenStackGetOptions,
    ) -> Result<OpenStackJsonAnswer, OpenStackTransportError> {
        let base = match data.url {
            Some(ref u) => u.clone(),
            None => format!("{}{}", self.base_url, data.path.as_deref().unwrap_or("")),
        };
        let url = format!("{base}{}", build_openstack_query_string(&data.query));

        let mut has_renewed = false;
        let mut attempt: usize = 0;

        loop {
            attempt += 1;
            self.wait_for_pace(&data.read).await?;

            let remaining = self.deadline_at - self.clock.now_ms();
            if remaining <= 0 {
                return Err(OpenStackTransportError::BudgetExceeded(format!(
                    "The collection ran out of time before {} answered {}.",
                    self.describe(),
                    data.read
                )));
            }

            let token_id = self.session.get_token().id;
            let started_at = self.clock.now_ms();

            let mut headers = {
                let mut s = self.state.lock();
                s.request_count += 1;
                s.headers.clone()
            };
            headers.insert("Accept".to_string(), "application/json".to_string());
            headers.insert("User-Agent".to_string(), self.user_agent.clone());
            if !data.without_token {
                headers.insert("X-Auth-Token".to_string(), token_id.clone());
            }

            let response = match self
                .transport
                .send(OpenStackHttpRequest {
                    method: "GET".to_string(),
                    url: url.clone(),
                    headers,
                    body: None,
                    timeout_in_ms: self.request_timeout_in_ms.min(remaining as u64),
                })
                .await
            {
                Ok(resp) => resp,
                Err(ref err) if err.is_connection_reset() && attempt == 1 => {
                    continue;
                }
                Err(err) => return Err(err),
            };

            self.pace(self.clock.now_ms() - started_at);

            if (200..300).contains(&response.status)
                || (response.status == 300 && data.accepts_multiple_choices)
            {
                let body =
                    self.parse_body(&response, &data.read, &url, data.bare_list_key.as_deref())?;
                let date = response.header("date").map(ToString::to_string);
                return Ok(OpenStackJsonAnswer { body, date });
            }

            if response.status == 401 && !data.without_token {
                let rkey = self.read_key(&data.read);
                if !has_renewed && !self.session.is_known_refused(&rkey) {
                    has_renewed = true;
                    if self.session.renew(&token_id).await {
                        attempt = 0;
                        continue;
                    }
                }
                self.session.mark_refused(&rkey);
                return Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Refused,
                    status: 401,
                    url,
                    message: format!(
                        "{} refused {} (HTTP 401). With access rules, this path is not listed, or this service's keystonemiddleware has no service_type set.",
                        self.describe(),
                        data.read
                    ),
                });
            }

            if response.status == 403 || response.status == 409 {
                return Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Refused,
                    status: response.status,
                    url,
                    message: format!(
                        "{} refused {} (HTTP {}){}",
                        self.describe(),
                        data.read,
                        response.status,
                        Self::quote_error(&response)
                    ),
                });
            }

            if response.status == 404 {
                return Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Absent,
                    status: 404,
                    url,
                    message: format!("{} has no {} (HTTP 404).", self.describe(), data.read),
                });
            }

            let is_overloaded = matches!(response.status, 429 | 502 | 503 | 504);
            if (is_overloaded || response.status >= 500) && attempt < MAX_ATTEMPTS_PER_REQUEST {
                let delay = compute_retry_delay_in_ms(
                    attempt,
                    response.header("retry-after"),
                    self.clock.now_ms(),
                    self.clock.random(),
                );
                if self.clock.now_ms().saturating_add(delay as i64) < self.deadline_at {
                    self.clock.sleep(delay).await;
                    continue;
                }
            }

            return Err(OpenStackTransportError::Api {
                kind: if is_overloaded {
                    OpenStackApiErrorKind::Overloaded
                } else {
                    OpenStackApiErrorKind::Failing
                },
                status: response.status,
                url,
                message: format!(
                    "{} answered {} with HTTP {}{}",
                    self.describe(),
                    data.read,
                    response.status,
                    Self::quote_error(&response)
                ),
            });
        }
    }

    pub async fn list(
        &self,
        data: OpenStackListOptions,
    ) -> Result<OpenStackListAnswer, OpenStackTransportError> {
        self.list_as(data, Some).await
    }

    /// A list whose items are kept as `read` makes them, a page at a time: as values, the
    /// instances of a large cloud would take gigabytes.
    pub async fn list_as<T>(
        &self,
        data: OpenStackListOptions,
        read: impl Fn(Value) -> Option<T>,
    ) -> Result<OpenStackListAnswer<T>, OpenStackTransportError> {
        let mut items: Vec<T> = Vec::new();
        let mut item_count: usize = 0;
        let id_field = data.id_field.as_deref().unwrap_or("id");
        let mut marker: Option<String> = None;
        let mut date: Option<String> = None;
        let mut is_truncated = false;
        let mut page_count: usize = 0;

        loop {
            let mut query = data.query.clone();
            if data.paging != OpenStackPaging::None {
                query.push((
                    "limit".to_string(),
                    OpenStackQueryValue::num(self.page_size),
                ));
            }
            if let Some(ref m) = marker {
                query.push(("marker".to_string(), OpenStackQueryValue::str(m.clone())));
            }
            if data.paging == OpenStackPaging::Offset && item_count > 0 {
                query.push(("offset".to_string(), OpenStackQueryValue::num(item_count)));
            }

            let mut answer = self
                .get(OpenStackGetOptions {
                    read: data.read.clone(),
                    path: Some(data.path.clone()),
                    url: data.url.clone(),
                    query,
                    without_token: false,
                    accepts_multiple_choices: false,
                    bare_list_key: if data.paging == OpenStackPaging::BareList {
                        Some(data.key.clone())
                    } else {
                        None
                    },
                })
                .await?;

            page_count += 1;
            if page_count == 1 {
                date = answer.date;
            }

            let listed = answer.body.get_mut(&data.key).map(Value::take);
            let Some(Value::Array(page)) = listed else {
                return Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Malformed,
                    status: 200,
                    url: format!("{}{}", self.base_url, data.path),
                    message: format!(
                        "{} answered {} without a list of {}.",
                        self.describe(),
                        data.read,
                        data.key
                    ),
                });
            };

            let page_len = page.len();
            let last_marker = page.last().and_then(|last| {
                last.get(id_field).and_then(|v| match v {
                    Value::String(s) => Some(s.clone()),
                    Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
            });

            item_count += page_len;
            items.extend(page.into_iter().filter_map(&read));

            if answer.body.get("truncated").and_then(Value::as_bool) == Some(true) {
                is_truncated = true;
            }

            let done = page_len == 0
                || if data.paging == OpenStackPaging::BareList {
                    page_len < self.page_size
                } else {
                    !Self::has_next_page(&answer.body, &data.key, data.paging)
                };

            if done {
                return Ok(OpenStackListAnswer {
                    items,
                    date,
                    is_truncated,
                    page_count,
                });
            }

            if data.paging == OpenStackPaging::Offset {
                if page_count >= MAX_PAGES_PER_LIST {
                    return Err(OpenStackTransportError::Api {
                        kind: OpenStackApiErrorKind::Malformed,
                        status: 200,
                        url: format!("{}{}", self.base_url, data.path),
                        message: format!(
                            "{} kept offering another page of {}, so the probe stopped reading it.",
                            self.describe(),
                            data.read
                        ),
                    });
                }
                continue;
            }

            let Some(next_marker) = last_marker else {
                return Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Malformed,
                    status: 200,
                    url: format!("{}{}", self.base_url, data.path),
                    message: format!(
                        "{} kept offering another page of {}, so the probe stopped reading it after {page_count}.",
                        self.describe(),
                        data.read
                    ),
                });
            };

            if marker.as_deref() == Some(next_marker.as_str()) || page_count >= MAX_PAGES_PER_LIST {
                return Err(OpenStackTransportError::Api {
                    kind: OpenStackApiErrorKind::Malformed,
                    status: 200,
                    url: format!("{}{}", self.base_url, data.path),
                    message: format!(
                        "{} kept offering another page of {}, so the probe stopped reading it after {page_count}.",
                        self.describe(),
                        data.read
                    ),
                });
            }

            marker = Some(next_marker);
        }
    }

    fn has_next_page(body: &Map<String, Value>, key: &str, paging: OpenStackPaging) -> bool {
        match paging {
            OpenStackPaging::Next => body
                .get("next")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
            OpenStackPaging::BodyLinks => match body.get("links") {
                Some(Value::Array(links)) => links
                    .iter()
                    .any(|link| link.get("rel").and_then(Value::as_str) == Some("next")),
                Some(Value::Object(obj)) => obj
                    .get("next")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty()),
                _ => false,
            },
            OpenStackPaging::Links | OpenStackPaging::Offset => body
                .get(&format!("{key}_links"))
                .and_then(Value::as_array)
                .is_some_and(|links| {
                    links
                        .iter()
                        .any(|link| link.get("rel").and_then(Value::as_str) == Some("next"))
                }),
            OpenStackPaging::BareList | OpenStackPaging::None => false,
        }
    }
}

// =========================================================================
// Service Run accounting (`OpenStackServiceRun.ts`)
// =========================================================================

const FAILURES_IN_A_ROW_BEFORE_STOPPING: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenStackReadState {
    Ok,
    Refused,
    Absent,
    Failing,
    Skipped,
}

#[derive(Debug, Clone)]
pub struct OpenStackReadOutcome {
    pub name: String,
    pub is_inventory: bool,
    pub is_open_to_anyone: bool,
    pub state: OpenStackReadState,
    pub status: Option<u16>,
    pub message: Option<String>,
    pub duration_in_ms: i64,
}

#[derive(Debug, Clone)]
pub struct OpenStackReadSpec {
    pub name: String,
    pub is_inventory: bool,
    pub is_open_to_anyone: bool,
    pub is_quiet_when_refused: bool,
}

impl OpenStackReadSpec {
    pub fn inventory(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_inventory: true,
            is_open_to_anyone: false,
            is_quiet_when_refused: false,
        }
    }

    pub fn metric(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            is_inventory: false,
            is_open_to_anyone: false,
            is_quiet_when_refused: false,
        }
    }

    pub fn open_to_anyone(mut self) -> Self {
        self.is_open_to_anyone = true;
        self
    }

    pub fn quiet_when_refused(mut self) -> Self {
        self.is_quiet_when_refused = true;
        self
    }
}

#[derive(Debug)]
struct ServiceRunState {
    reads: Vec<OpenStackReadOutcome>,
    warnings: Vec<String>,
    is_overloaded: bool,
    is_out_of_time: bool,
    got_an_answer: bool,
    first_failure: Option<ClassifiedOpenStackError>,
    finished_at: Option<i64>,
    failures_in_a_row: usize,
}

/// Per-service run state shared safely across concurrent reads in one service
/// (`OpenStackServiceRun` in `OpenStackServiceRun.ts`).
#[derive(Debug)]
pub struct OpenStackServiceRun {
    pub service: OpenStackServiceType,
    pub region_name: String,
    pub client: Arc<OpenStackServiceClient>,
    started_at: i64,
    state: Mutex<ServiceRunState>,
}

impl OpenStackServiceRun {
    pub fn new(
        service: OpenStackServiceType,
        region_name: String,
        client: Arc<OpenStackServiceClient>,
    ) -> Self {
        let started_at = client.now();
        Self {
            service,
            region_name,
            client,
            started_at,
            state: Mutex::new(ServiceRunState {
                reads: Vec::new(),
                warnings: Vec::new(),
                is_overloaded: false,
                is_out_of_time: false,
                got_an_answer: false,
                first_failure: None,
                finished_at: None,
                failures_in_a_row: 0,
            }),
        }
    }

    pub fn started_at(&self) -> i64 {
        self.started_at
    }

    pub fn is_stopped(&self) -> bool {
        let s = self.state.lock();
        s.is_overloaded
            || s.is_out_of_time
            || s.failures_in_a_row >= FAILURES_IN_A_ROW_BEFORE_STOPPING
    }

    pub fn push_warning(&self, warning: String) {
        self.state.lock().warnings.push(warning);
    }

    pub fn warnings(&self) -> Vec<String> {
        self.state.lock().warnings.clone()
    }

    pub fn reads(&self) -> Vec<OpenStackReadOutcome> {
        self.state.lock().reads.clone()
    }

    pub fn first_failure(&self) -> Option<ClassifiedOpenStackError> {
        self.state.lock().first_failure.clone()
    }

    pub fn is_overloaded(&self) -> bool {
        self.state.lock().is_overloaded
    }

    pub fn is_out_of_time(&self) -> bool {
        self.state.lock().is_out_of_time
    }

    pub async fn read<T, F, Fut>(&self, spec: OpenStackReadSpec, run: F) -> Option<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, OpenStackTransportError>>,
    {
        let started_at = self.client.now();
        if self.is_stopped() {
            self.state.lock().reads.push(OpenStackReadOutcome {
                name: spec.name,
                is_inventory: spec.is_inventory,
                is_open_to_anyone: spec.is_open_to_anyone,
                state: OpenStackReadState::Skipped,
                status: None,
                message: None,
                duration_in_ms: 0,
            });
            return None;
        }

        match run().await {
            Ok(val) => {
                let mut s = self.state.lock();
                s.got_an_answer = true;
                s.failures_in_a_row = 0;
                s.reads.push(OpenStackReadOutcome {
                    name: spec.name,
                    is_inventory: spec.is_inventory,
                    is_open_to_anyone: spec.is_open_to_anyone,
                    state: OpenStackReadState::Ok,
                    status: None,
                    message: None,
                    duration_in_ms: (self.client.now() - started_at).max(0),
                });
                Some(val)
            }
            Err(err) => {
                let duration = (self.client.now() - started_at).max(0);
                self.record_failure(spec, &err, duration);
                None
            }
        }
    }

    pub fn mark_out_of_time(&self, message: String) {
        let mut s = self.state.lock();
        s.is_out_of_time = true;
        if s.first_failure.is_none() {
            s.first_failure = Some(ClassifiedOpenStackError {
                code: OpenStackCollectionErrorCode::TimedOut,
                message,
                presented_certificate: None,
            });
        }
    }

    pub fn finish(&self) {
        let mut s = self.state.lock();
        if s.finished_at.is_none() {
            s.finished_at = Some(self.client.now());
        }
    }

    pub fn duration_in_ms(&self) -> i64 {
        let end = self
            .state
            .lock()
            .finished_at
            .unwrap_or_else(|| self.client.now());
        (end - self.started_at).max(0)
    }

    fn count_of(reads: &[OpenStackReadOutcome], states: &[OpenStackReadState]) -> usize {
        reads
            .iter()
            .filter(|r| !r.is_open_to_anyone && states.contains(&r.state))
            .count()
    }

    fn has_inventory_hole(reads: &[OpenStackReadOutcome]) -> bool {
        reads.iter().any(|r| {
            r.is_inventory
                && matches!(
                    r.state,
                    OpenStackReadState::Failing | OpenStackReadState::Skipped
                )
        })
    }

    pub fn is_api_up(&self) -> bool {
        let s = self.state.lock();
        if s.is_out_of_time {
            return false;
        }
        !Self::has_inventory_hole(&s.reads)
            && Self::count_of(
                &s.reads,
                &[OpenStackReadState::Ok, OpenStackReadState::Refused],
            ) > 0
    }

    pub fn is_answered(&self) -> bool {
        let s = self.state.lock();
        s.got_an_answer && !s.is_out_of_time
    }

    pub fn outcome(&self) -> OpenStackServiceOutcome {
        let s = self.state.lock();
        let answered = Self::count_of(&s.reads, &[OpenStackReadState::Ok]);
        let refused = Self::count_of(&s.reads, &[OpenStackReadState::Refused]);
        let hole = Self::has_inventory_hole(&s.reads);

        if answered == 0 {
            if refused > 0 && !hole && !s.is_out_of_time {
                OpenStackServiceOutcome::Refused
            } else {
                OpenStackServiceOutcome::Failed
            }
        } else if hole || s.is_out_of_time {
            OpenStackServiceOutcome::Partial
        } else {
            OpenStackServiceOutcome::Succeeded
        }
    }

    pub fn must_back_off(&self) -> bool {
        let outcome = self.outcome();
        let s = self.state.lock();
        s.is_overloaded || s.is_out_of_time || outcome == OpenStackServiceOutcome::Failed
    }

    fn error_context(&self) -> (String, u16) {
        if let Ok(parsed) = Url::parse(&self.client.base_url) {
            let host = parsed
                .host_str()
                .unwrap_or(&self.client.base_url)
                .to_string();
            let port = parsed.port_or_known_default().unwrap_or(443);
            (host, port)
        } else {
            (self.client.base_url.clone(), 443)
        }
    }

    fn record_failure(
        &self,
        spec: OpenStackReadSpec,
        err: &OpenStackTransportError,
        duration_in_ms: i64,
    ) {
        let (host, port) = self.error_context();
        let classified = classify_openstack_error(err, &host, port);

        let mut s = self.state.lock();
        let mut state = OpenStackReadState::Failing;
        let mut status: Option<u16> = None;

        if let OpenStackTransportError::Api {
            kind,
            status: api_status,
            ..
        } = err
        {
            status = Some(*api_status);
            s.got_an_answer = true;
            match kind {
                OpenStackApiErrorKind::Refused => state = OpenStackReadState::Refused,
                OpenStackApiErrorKind::Absent => state = OpenStackReadState::Absent,
                OpenStackApiErrorKind::Overloaded => s.is_overloaded = true,
                OpenStackApiErrorKind::Failing | OpenStackApiErrorKind::Malformed => {}
            }
        }

        if matches!(err, OpenStackTransportError::BudgetExceeded(_)) {
            s.is_out_of_time = true;
            state = OpenStackReadState::Skipped;
        }

        s.reads.push(OpenStackReadOutcome {
            name: spec.name,
            is_inventory: spec.is_inventory,
            is_open_to_anyone: spec.is_open_to_anyone,
            state,
            status,
            message: Some(classified.message.clone()),
            duration_in_ms,
        });

        if state == OpenStackReadState::Refused {
            if !spec.is_quiet_when_refused {
                s.warnings.push(classified.message);
            }
            return;
        }
        if state == OpenStackReadState::Absent {
            return;
        }
        if state == OpenStackReadState::Failing {
            s.failures_in_a_row += 1;
        }
        if s.first_failure.is_none() {
            s.first_failure = Some(classified);
        }
    }
}

// =========================================================================
// Read turns (`OpenStackReadTurns.ts`)
// =========================================================================

const READ_TURNS_REMEMBERED_FOR_IN_MS: i64 = 24 * 60 * 60_000;

#[derive(Debug, Clone)]
struct ReadTurnsMemory<R> {
    records: HashMap<String, R>,
    cursor: usize,
}

/// Takes up to `limit` items starting at `cursor % len`, wrapping around (`takeReadTurn`).
pub fn take_read_turn<T: Clone>(items: &[T], limit: usize, cursor: usize) -> (Vec<T>, usize) {
    if items.len() <= limit || limit == 0 {
        return (
            if limit == 0 {
                Vec::new()
            } else {
                items.to_vec()
            },
            0,
        );
    }
    let start = cursor % items.len();
    let mut turn = Vec::with_capacity(limit);
    for offset in 0..limit {
        turn.push(items[(start + offset) % items.len()].clone());
    }
    let next_cursor = (start + limit) % items.len();
    (turn, next_cursor)
}

/// Persists per-item read results across collections so large lists are sampled in turns
/// (`OpenStackReadTurns` in `OpenStackReadTurns.ts`).
pub struct OpenStackReadTurns<R: Clone + Send + Sync + 'static> {
    memory: Arc<OpenStackCollectorMemory>,
    memory_key: String,
    now_ms: i64,
    state: Arc<Mutex<ReadTurnsMemory<R>>>,
}

impl<R: Clone + Send + Sync + 'static> fmt::Debug for OpenStackReadTurns<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenStackReadTurns")
            .field("memory_key", &self.memory_key)
            .finish()
    }
}

impl<R: Clone + Send + Sync + 'static> OpenStackReadTurns<R> {
    pub fn new(memory: Arc<OpenStackCollectorMemory>, memory_key: String, now_ms: i64) -> Self {
        let state = memory
            .recall::<Arc<Mutex<ReadTurnsMemory<R>>>>(
                &memory_key,
                READ_TURNS_REMEMBERED_FOR_IN_MS,
                now_ms,
            )
            .unwrap_or_else(|| {
                let fresh = Arc::new(Mutex::new(ReadTurnsMemory {
                    records: HashMap::new(),
                    cursor: 0,
                }));
                memory.remember(memory_key.clone(), Arc::clone(&fresh), now_ms);
                fresh
            });
        // Refresh timestamp in memory.
        memory.remember(memory_key.clone(), Arc::clone(&state), now_ms);
        Self {
            memory,
            memory_key,
            now_ms,
            state,
        }
    }

    pub async fn read<T, IdFn, ReadFn, Fut>(
        &self,
        items: &[T],
        limit: usize,
        id_of: IdFn,
        mut read_fn: ReadFn,
    ) -> Result<(), OpenStackTransportError>
    where
        T: Clone,
        IdFn: Fn(&T) -> String,
        ReadFn: FnMut(T) -> Fut,
        Fut: Future<Output = Result<R, OpenStackTransportError>>,
    {
        let turn = {
            let mut s = self.state.lock();
            let (turn, next_cursor) = take_read_turn(items, limit, s.cursor);
            s.cursor = next_cursor;
            turn
        };

        for item in turn {
            let id = id_of(&item);
            let record = read_fn(item).await?;
            self.state.lock().records.insert(id, record);
        }

        self.memory.remember(
            self.memory_key.clone(),
            Arc::clone(&self.state),
            self.now_ms,
        );
        Ok(())
    }

    pub fn get_record(&self, id: &str) -> Option<R> {
        self.state.lock().records.get(id).cloned()
    }

    pub fn get_records<T, IdFn>(&self, items: &[T], id_of: IdFn) -> Vec<R>
    where
        IdFn: Fn(&T) -> String,
    {
        let mut s = self.state.lock();
        let mut out = Vec::new();
        let mut kept = HashMap::new();
        for item in items {
            let id = id_of(item);
            if let Some(rec) = s.records.get(&id).cloned() {
                out.push(rec.clone());
                kept.insert(id, rec);
            }
        }
        s.records = kept;
        out
    }
}

// =========================================================================
// Summary mode & Rolling Send (`OpenStackScale.ts`, `OpenStackRollingSend.ts`)
// =========================================================================

pub const OPENSTACK_SUMMARY_MODE_INSTANCE_LIMIT: usize = 5_000;
pub const OPENSTACK_ROLLING_TARGET_BYTES_PER_COLLECTION: usize = 24 * 1024 * 1024;
pub const OPENSTACK_MAX_ROLLING_TURNS: usize = 30;
pub const OPENSTACK_ROLLING_BYTES_PER_DATAPOINT: usize = 1_100;
pub const OPENSTACK_PER_PART_READS_PER_COLLECTION: usize = 2_000;
pub const OPENSTACK_PROJECT_LIMIT_READS_PER_COLLECTION: usize = 250;
pub const OPENSTACK_CANDIDATE_READS_PER_COLLECTION: usize = 4;
pub const OPENSTACK_CANDIDATE_RESULT_LIMIT: usize = 1_000;
pub const OPENSTACK_INSTANCE_ACTION_READS_PER_COLLECTION: usize = 25;
pub const OPENSTACK_INSTANCE_ACTION_READS_LEFT_FOR_LATER: usize = 500;
pub const OPENSTACK_DHCP_AGENT_READS_PER_ROUND: usize = 20;
pub const OPENSTACK_DHCP_AGENT_ROUND_EVERY_MINUTES: i64 = 10;
pub const OPENSTACK_NEUTRON_EXTENSIONS_EVERY_MINUTES: i64 = 60;
pub const OPENSTACK_FULL_INSTANCE_READ_EVERY_MINUTES: i64 = 30;

pub fn get_openstack_slow_service_every_minutes(collection_interval_in_minutes: i64) -> i64 {
    let minutes = collection_interval_in_minutes.max(1);
    (5 / minutes).max(1) * minutes
}

pub fn is_openstack_summary_mode(
    mode: InstanceMetricsMode,
    instance_count: usize,
    instance_limit: Option<usize>,
) -> bool {
    mode != InstanceMetricsMode::All
        && instance_count > instance_limit.unwrap_or(OPENSTACK_SUMMARY_MODE_INSTANCE_LIMIT)
}

pub fn get_openstack_rolling_turns(
    rolling_datapoints: usize,
    target_bytes_per_collection: Option<usize>,
) -> usize {
    let target =
        target_bytes_per_collection.unwrap_or(OPENSTACK_ROLLING_TARGET_BYTES_PER_COLLECTION);
    if target == 0 {
        return 1;
    }
    let bytes = rolling_datapoints.saturating_mul(OPENSTACK_ROLLING_BYTES_PER_DATAPOINT);
    let turns = bytes.div_ceil(target).max(1);
    turns.min(OPENSTACK_MAX_ROLLING_TURNS)
}

pub fn is_summary_mode_series(metric_name: &str) -> bool {
    matches!(
        metric_name,
        "openstack_nova_server_status"
            | "openstack_nova_server_local_gb"
            | "openstack_placement_resource_provider_allocations"
            | "openstack_cinder_volume_gb"
            | "openstack_cinder_volume_status"
    )
}

pub fn is_series_kept_in_summary_mode(
    metric_name: &str,
    status: Option<&str>,
    project_id: Option<&str>,
    kept_project_ids: &HashSet<String>,
) -> bool {
    if !is_summary_mode_series(metric_name) {
        return true;
    }
    let settled: &[&str] = match metric_name {
        "openstack_nova_server_status" => &[
            "ACTIVE",
            "SHUTOFF",
            "SUSPENDED",
            "PAUSED",
            "SHELVED",
            "SHELVED_OFFLOADED",
        ],
        "openstack_cinder_volume_gb" | "openstack_cinder_volume_status" => &["available", "in-use"],
        _ => return false,
    };
    if let Some(pid) = project_id {
        if !pid.is_empty() && kept_project_ids.contains(pid) {
            return true;
        }
    }
    !settled.contains(&status.unwrap_or(""))
}

struct RollingSeriesSpec {
    id_label: &'static str,
    status_label: Option<&'static str>,
    settled: &'static [&'static str],
}

fn rolling_series_spec(metric_name: &str) -> Option<RollingSeriesSpec> {
    match metric_name {
        "openstack_nova_server_status" => Some(RollingSeriesSpec {
            id_label: "id",
            status_label: None,
            settled: &[],
        }),
        "openstack_cinder_volume_gb" | "openstack_cinder_volume_status" => {
            Some(RollingSeriesSpec {
                id_label: "id",
                status_label: Some("status"),
                settled: &["available", "in-use"],
            })
        }
        "openstack_cinder_snapshot_gb" | "openstack_cinder_backup_gb" => Some(RollingSeriesSpec {
            id_label: "id",
            status_label: Some("status"),
            settled: &["available"],
        }),
        "openstack_neutron_network" | "openstack_neutron_router" => Some(RollingSeriesSpec {
            id_label: "id",
            status_label: Some("status"),
            settled: &["ACTIVE"],
        }),
        "openstack_neutron_subnet"
        | "openstack_glance_image_bytes"
        | "openstack_identity_project_info" => Some(RollingSeriesSpec {
            id_label: "id",
            status_label: None,
            settled: &[],
        }),
        "openstack_neutron_floating_ip" => Some(RollingSeriesSpec {
            id_label: "id",
            status_label: Some("status"),
            settled: &["ACTIVE", "DOWN"],
        }),
        "openstack_glance_image_created_at" => Some(RollingSeriesSpec {
            id_label: "id",
            status_label: Some("status"),
            settled: &["active"],
        }),
        _ => None,
    }
}

/// FNV-1a 32-bit over UTF-16 code units matching JS `hashOf`.
fn fnv1a_hash(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in text.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Deterministic cycle fraction `[0.0, 1.0)` matching `shareOfCycle`.
pub fn share_of_cycle(part_id: &str) -> f64 {
    let mut hash = fnv1a_hash(part_id);
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^= hash >> 16;
    f64::from(hash) / 4_294_967_296.0
}

const FORGOTTEN_AFTER_CYCLES: i64 = 2;
const MINIMUM_REMEMBERED_FOR_IN_MS: i64 = 2 * 60 * 60_000;

#[derive(Debug, Clone)]
pub struct OpenStackRollingEntry {
    pub hash: u32,
    pub due_at: i64,
    pub seen_at: i64,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackRollingState {
    pub entries: HashMap<String, OpenStackRollingEntry>,
    pub is_active: bool,
    pub turns: usize,
    pub cycle_in_ms: i64,
    pub collection_interval_in_ms: i64,
    pub started_at: i64,
    pub first_cycle_ends_at: i64,
    pub vouches_from: i64,
    pub swept_at: i64,
    /// The data points of each list whose parts take turns, and when it was last read.
    pub lists: HashMap<String, (usize, i64)>,
}

impl OpenStackRollingState {
    /// The data points of a whole cycle, once a collection has read `lists`. Slow services are
    /// not read every time: until they are, what they have counts as it was, or the cycle would
    /// change its length each time and no collection would get to vouch for the rows.
    pub fn count_lists(&mut self, lists: Vec<(String, usize)>, now_ms: i64) -> usize {
        for (name, points) in lists {
            self.lists.insert(name, (points, now_ms));
        }
        self.lists
            .retain(|_, (_, read_at)| now_ms - *read_at < MINIMUM_REMEMBERED_FOR_IN_MS);
        self.lists.values().map(|(points, _)| points).sum()
    }
}

pub fn start_openstack_rolling_cycle(
    state: &mut OpenStackRollingState,
    now_ms: i64,
    turns: usize,
    collection_interval_in_ms: i64,
) {
    let turns = turns.max(1);
    let cycle_in_ms = (turns as i64).saturating_mul(collection_interval_in_ms);
    if !state.is_active {
        state.entries.clear();
        state.is_active = true;
        state.started_at = now_ms;
        state.first_cycle_ends_at = now_ms.saturating_add(cycle_in_ms);
        state.vouches_from = state.vouches_from.max(now_ms.saturating_add(cycle_in_ms));
        state.swept_at = now_ms;
    } else if cycle_in_ms < state.cycle_in_ms {
        state.vouches_from = state
            .vouches_from
            .max(now_ms.saturating_add(state.cycle_in_ms));
    }
    state.turns = turns;
    state.cycle_in_ms = cycle_in_ms;
    state.collection_interval_in_ms = collection_interval_in_ms;
}

pub fn stop_openstack_rolling_cycle(
    state: &mut OpenStackRollingState,
    now_ms: i64,
    collection_interval_in_ms: i64,
) {
    if state.is_active {
        state.is_active = false;
        state.entries.clear();
        state.vouches_from = state
            .vouches_from
            .max(now_ms.saturating_add(collection_interval_in_ms));
    }
}

/// The parts whose turn it was wait for the next cycle, so until that is through some rows are
/// older than a cycle although their parts are still there.
pub fn openstack_rolling_turn_was_not_sent(state: &mut OpenStackRollingState, now_ms: i64) {
    state.vouches_from = state
        .vouches_from
        .max(now_ms.saturating_add(state.cycle_in_ms));
}

pub fn gets_to_vouch_for_rows(state: Option<&OpenStackRollingState>, now_ms: i64) -> bool {
    state.is_none_or(|s| now_ms >= s.vouches_from)
}

/// Gate deciding whether a datapoint should be included in the upload (`OpenStackSendGate`).
pub trait OpenStackSendGate: Send {
    fn should_send(
        &mut self,
        metric_name: &str,
        labels: &[(&str, &str)],
        value: Option<f64>,
    ) -> bool;
}

/// Summary-mode gate when rolling is off (drops settled per-instance/volume series).
#[derive(Debug)]
pub struct SummaryOnlySendGate {
    kept_project_ids: HashSet<String>,
}

impl SummaryOnlySendGate {
    pub fn new(kept_project_ids: HashSet<String>) -> Self {
        Self { kept_project_ids }
    }
}

impl OpenStackSendGate for SummaryOnlySendGate {
    fn should_send(
        &mut self,
        metric_name: &str,
        labels: &[(&str, &str)],
        _value: Option<f64>,
    ) -> bool {
        if !is_summary_mode_series(metric_name) {
            return true;
        }
        let status = labels.iter().find(|(k, _)| *k == "status").map(|(_, v)| *v);
        let tenant = labels
            .iter()
            .find(|(k, _)| *k == "tenant_id")
            .map(|(_, v)| *v);
        is_series_kept_in_summary_mode(metric_name, status, tenant, &self.kept_project_ids)
    }
}

/// Rolling-send gate (`OpenStackRollingSend` in `OpenStackRollingSend.ts`).
#[derive(Debug)]
pub struct OpenStackRollingSend<'a> {
    pub held_back: usize,
    state: &'a mut OpenStackRollingState,
    now_ms: i64,
    kept_project_ids: HashSet<String>,
}

impl<'a> OpenStackRollingSend<'a> {
    pub fn new(
        state: &'a mut OpenStackRollingState,
        now_ms: i64,
        kept_project_ids: HashSet<String>,
    ) -> Self {
        let mut gate = Self {
            held_back: 0,
            state,
            now_ms,
            kept_project_ids,
        };
        gate.forget_what_has_gone();
        gate
    }

    fn forget_what_has_gone(&mut self) {
        let remembered_for = self
            .state
            .cycle_in_ms
            .saturating_mul(FORGOTTEN_AFTER_CYCLES)
            .max(MINIMUM_REMEMBERED_FOR_IN_MS);
        if self.now_ms - self.state.swept_at < remembered_for / 2 {
            return;
        }
        self.state.swept_at = self.now_ms;
        let now = self.now_ms;
        self.state
            .entries
            .retain(|_, entry| now - entry.seen_at < remembered_for);
    }

    fn is_watched(
        &self,
        metric_name: &str,
        spec: &RollingSeriesSpec,
        labels: &[(&str, &str)],
    ) -> bool {
        if is_summary_mode_series(metric_name) {
            let status = labels.iter().find(|(k, _)| *k == "status").map(|(_, v)| *v);
            let tenant = labels
                .iter()
                .find(|(k, _)| *k == "tenant_id")
                .map(|(_, v)| *v);
            return is_series_kept_in_summary_mode(
                metric_name,
                status,
                tenant,
                &self.kept_project_ids,
            );
        }
        if metric_name == "openstack_neutron_network"
            && labels
                .iter()
                .any(|(k, v)| *k == "is_external" && *v == "true")
        {
            return true;
        }
        let Some(status_label) = spec.status_label else {
            return false;
        };
        if spec.settled.is_empty() {
            return false;
        }
        let status = labels
            .iter()
            .find(|(k, _)| *k == status_label)
            .map(|(_, v)| *v)
            .unwrap_or("");
        !spec.settled.contains(&status)
    }

    fn sends_what_is_first_seen(&mut self, key: String, part_id: &str, hash: u32) -> bool {
        let moment = (share_of_cycle(part_id) * self.state.cycle_in_ms as f64) as i64;
        if self.now_ms >= self.state.first_cycle_ends_at {
            self.state.entries.insert(
                key,
                OpenStackRollingEntry {
                    hash,
                    due_at: self.now_ms.saturating_add(moment),
                    seen_at: self.now_ms,
                },
            );
            return true;
        }
        let due_at = self
            .state
            .started_at
            .saturating_add(moment)
            .saturating_sub(self.state.collection_interval_in_ms);
        if due_at > self.now_ms {
            self.state.entries.insert(
                key,
                OpenStackRollingEntry {
                    hash,
                    due_at,
                    seen_at: self.now_ms,
                },
            );
            self.held_back += 1;
            return false;
        }
        self.state.entries.insert(
            key,
            OpenStackRollingEntry {
                hash,
                due_at: due_at.saturating_add(self.state.cycle_in_ms),
                seen_at: self.now_ms,
            },
        );
        true
    }
}

impl OpenStackSendGate for OpenStackRollingSend<'_> {
    fn should_send(
        &mut self,
        metric_name: &str,
        labels: &[(&str, &str)],
        value: Option<f64>,
    ) -> bool {
        let Some(spec) = rolling_series_spec(metric_name) else {
            if is_summary_mode_series(metric_name) {
                self.held_back += 1;
                return false;
            }
            return true;
        };

        let part_id = labels
            .iter()
            .find(|(k, _)| *k == spec.id_label)
            .map(|(_, v)| *v)
            .unwrap_or("");

        if part_id.is_empty() || self.is_watched(metric_name, &spec, labels) {
            return true;
        }

        let mut text = match value {
            Some(v) => format!("{v}"),
            None => String::new(),
        };
        for (_, v) in labels {
            text.push('|');
            text.push_str(v);
        }
        let hash = fnv1a_hash(&text);
        let key = format!("{metric_name}/{part_id}");

        let Some(entry) = self.state.entries.get_mut(&key) else {
            return self.sends_what_is_first_seen(key, part_id, hash);
        };

        let is_changed = entry.hash != hash;
        entry.hash = hash;
        entry.seen_at = self.now_ms;

        if entry.due_at <= self.now_ms {
            let cycle = self.state.cycle_in_ms.max(1);
            let steps = 1 + (self.now_ms - entry.due_at) / cycle;
            entry.due_at = entry.due_at.saturating_add(cycle.saturating_mul(steps));
            return true;
        }
        if is_changed {
            return true;
        }
        self.held_back += 1;
        false
    }
}

// =========================================================================
// Concurrency helper (`mapWithLimit`)
// =========================================================================

/// Runs an async closure over `items` with at most `limit` concurrent executions (`mapWithLimit`).
pub async fn map_with_limit<T, F, Fut>(items: Vec<T>, limit: usize, run: F)
where
    T: Send + Sync,
    F: Fn(T) -> Fut + Sync,
    Fut: Future<Output = ()>,
{
    if items.is_empty() || limit == 0 {
        return;
    }
    let items: Vec<Mutex<Option<T>>> = items.into_iter().map(|i| Mutex::new(Some(i))).collect();
    let next = AtomicUsize::new(0);
    let worker_count = limit.min(items.len());
    let mut futs = Vec::with_capacity(worker_count);

    for _ in 0..worker_count {
        let items_ref = &items;
        let next_ref = &next;
        let run_ref = &run;
        futs.push(async move {
            loop {
                let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                if idx >= items_ref.len() {
                    break;
                }
                let item = items_ref[idx].lock().take();
                if let Some(item) = item {
                    run_ref(item).await;
                }
            }
        });
    }

    futures::future::join_all(futs).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_string_encodes_scalars_and_repeated_lists() {
        let q = vec![
            ("all_tenants".to_string(), OpenStackQueryValue::str("1")),
            (
                "fields".to_string(),
                OpenStackQueryValue::list(vec!["id".to_string(), "name".to_string()]),
            ),
            (
                "changes-since".to_string(),
                OpenStackQueryValue::str("2026-01-01T00:00:00Z"),
            ),
        ];
        assert_eq!(
            build_openstack_query_string(&q),
            "?all_tenants=1&fields=id&fields=name&changes-since=2026-01-01T00%3A00%3A00Z"
        );
    }

    #[test]
    fn take_read_turn_wraps_around() {
        let items = vec![1, 2, 3, 4, 5];
        let (t1, c1) = take_read_turn(&items, 2, 0);
        assert_eq!(t1, vec![1, 2]);
        assert_eq!(c1, 2);
        let (t2, c2) = take_read_turn(&items, 2, 4);
        assert_eq!(t2, vec![5, 1]);
        assert_eq!(c2, 1);
    }

    #[test]
    fn rolling_send_keeps_watched_statuses_and_holds_unchanged_settled_rows() {
        let mut state = OpenStackRollingState::default();
        let start = 1_700_000_000_000i64;
        start_openstack_rolling_cycle(&mut state, start, 4, 120_000);
        assert!(!gets_to_vouch_for_rows(Some(&state), start));
        assert!(gets_to_vouch_for_rows(Some(&state), start + 4 * 120_000));

        let mut gate = OpenStackRollingSend::new(&mut state, start, HashSet::new());
        // ERROR server is always sent immediately
        assert!(gate.should_send(
            "openstack_nova_server_status",
            &[("id", "srv-err"), ("status", "ERROR"), ("tenant_id", "p1")],
            Some(5.0)
        ));
        // Placement allocation is always dropped in rolling/summary mode
        assert!(!gate.should_send(
            "openstack_placement_resource_provider_allocations",
            &[("uuid", "rp1")],
            Some(2.0)
        ));
        // External neutron network is always sent
        assert!(gate.should_send(
            "openstack_neutron_network",
            &[
                ("id", "net-ext"),
                ("status", "ACTIVE"),
                ("is_external", "true")
            ],
            Some(1.0)
        ));
    }

    #[tokio::test]
    async fn wait_for_pace_pauses_within_deadline_and_refuses_past_budget() -> Result<(), String> {
        struct StepClock {
            now: std::sync::atomic::AtomicI64,
            slept: std::sync::atomic::AtomicI64,
        }

        #[async_trait]
        impl OpenStackClock for StepClock {
            fn now_ms(&self) -> i64 {
                self.now.load(Ordering::SeqCst)
            }
            async fn sleep(&self, milliseconds: u64) {
                self.slept.fetch_add(milliseconds as i64, Ordering::SeqCst);
                self.now.fetch_add(milliseconds as i64, Ordering::SeqCst);
            }
            fn random(&self) -> f64 {
                0.5
            }
        }

        #[derive(Debug)]
        struct NoopTransport;

        #[async_trait]
        impl OpenStackTransport for NoopTransport {
            async fn send(
                &self,
                _request: OpenStackHttpRequest,
            ) -> Result<OpenStackHttpResponse, OpenStackTransportError> {
                Ok(OpenStackHttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: "{}".to_string(),
                })
            }
        }

        let clock = Arc::new(StepClock {
            now: std::sync::atomic::AtomicI64::new(1_000),
            slept: std::sync::atomic::AtomicI64::new(0),
        });
        let session = Arc::new(OpenStackKeystoneSession::new(
            crate::openstack::OpenStackToken {
                id: "tok".to_string(),
                expires_at: Some(9_999_999),
                project_id: Some("p1".to_string()),
                project_name: Some("demo".to_string()),
                role_names: vec!["reader".to_string()],
                is_admin_project: false,
                is_unrestricted: false,
                has_access_rules: false,
                catalog: Vec::new(),
            },
            true,
            HashSet::new(),
            Arc::new(|| {
                Box::pin(async { Err(OpenStackTransportError::RequestTimedOut("no".to_string())) })
            }),
        ));
        let client = OpenStackServiceClient::new(OpenStackServiceClientOptions {
            service: OpenStackServiceType::Compute,
            region_name: "RegionOne".to_string(),
            base_url: "https://nova.local/v2.1".to_string(),
            transport: Arc::new(NoopTransport),
            clock: Arc::clone(&clock) as Arc<dyn OpenStackClock>,
            deadline_at: 2_000,
            session,
            user_agent: "test".to_string(),
            request_timeout_in_ms: Some(1_000),
            headers: BTreeMap::new(),
            page_size: None,
            usual_answer_in_ms: None,
        });

        // Set a pace window that fits inside deadline_at = 2_000.
        {
            let mut s = client.state.lock();
            s.pace_until = 1_300;
            s.last_pace_in_ms = 300;
            s.slowest_answer_in_ms = 450;
        }
        client
            .wait_for_pace("servers")
            .await
            .map_err(|e| format!("unexpected wait_for_pace err: {e:?}"))?;
        assert_eq!(clock.slept.load(Ordering::SeqCst), 300);
        assert_eq!(client.paused_for_in_ms(), 300);
        assert_eq!(client.slowest_answer_in_ms(), 450);

        // Set a pace window exceeding deadline_at -> BudgetExceeded.
        {
            let mut s = client.state.lock();
            s.pace_until = 2_500;
            s.last_pace_in_ms = 1_200;
        }
        let err = client
            .wait_for_pace("servers")
            .await
            .err()
            .ok_or_else(|| "expected BudgetExceeded".to_string())?;
        assert!(matches!(err, OpenStackTransportError::BudgetExceeded(_)));
        Ok(())
    }
}
