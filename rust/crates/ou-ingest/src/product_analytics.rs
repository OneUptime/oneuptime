//! A RUM recorder's product analytics batch (`POST /session-replay/v1/events`)
//! as the server keeps it: the session's start, its page views, its `track()`
//! events and its `metric()` points (Node's `parseProductAnalyticsBatch`,
//! `Common/Types/Rum/ProductAnalyticsEvents.ts`), and the rows they become
//! (`ProductAnalyticsEventIngestService`).
//!
//! Nothing a recorder scrubbed is taken on trust: every page, and every value
//! that is an address, is scrubbed again, whoever sent the batch. Who the
//! session's user is, is kept only as a one-way key, and only for an
//! application that captures identity ([`Identity::of`]).

use crate::auth::{KeyType, TelemetryIngestSurface, TelemetryKeyPolicy};
use crate::replay_policy::{
    is_origin_allowed, SessionReplayGatePolicy, SessionReplayPolicyRefusal,
};
use crate::replay_string_map::{string_map, TRAIT_LIMITS};
use crate::replay_valkey::{is_usable_user_ref, ReplayValkey, ValkeyError};
use crate::rum_metrics::{
    Application, Counted, RumMetrics, DEVICE_TYPE_ATTRIBUTE, EVENTS, EVENT_NAME_ATTRIBUTE,
    PAGE_VIEWS, SESSIONS,
};
use crate::session_replay::{
    admit_recorder, derive_identified_user_key, hash_route, is_valid_visitor_id,
    read_replay_headers, scrub_hash_route, scrub_path, scrub_replay_url, trusted_country_code,
    SessionReplayState, APPLICATION_ORIGIN_REFUSED_MESSAGE,
};
use crate::wire::write_ch_rows;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Utc};
use ou_config::{js, js_json};
use ou_db_ch::IngestBuffer;
use ou_telemetry::auth::resolve_telemetry_client_origin;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The most bytes a batch may be (`PRODUCT_ANALYTICS_MAX_BATCH_BYTES`).
pub const MAX_BATCH_BYTES: usize = 64 * 1024;
/// The most events, and the most metric points, a batch may hold
/// (`PRODUCT_ANALYTICS_MAX_EVENTS_PER_BATCH`, `_MAX_METRICS_PER_BATCH`).
const MAX_ITEMS_PER_BATCH: usize = 100;
/// Events older than this when they arrive are dropped: history nobody asked
/// about, which would change a range already read (`PRODUCT_ANALYTICS_MAX_EVENT_AGE_MS`).
const MAX_EVENT_AGE_MS: i64 = 3 * 24 * 60 * 60 * 1000;
/// The events and metric points a project may send in a minute, all its
/// applications together (`PRODUCT_ANALYTICS_MAX_ITEMS_PER_PROJECT_PER_MINUTE`).
pub const MAX_ITEMS_PER_PROJECT_PER_MINUTE: i64 = 60_000;

const MAX_EVENT_NAME_LENGTH: usize = 64;
const MAX_METRIC_NAME_LENGTH: usize = 100;
const MAX_PAGE_LENGTH: usize = 512;
const MAX_CONTEXT_VALUE_LENGTH: usize = 64;
const MAX_USER_REF_LENGTH: usize = 512;

/// Names in OneUptime's own namespace: nothing a page sends can pass for a
/// series OneUptime writes (`PRODUCT_ANALYTICS_RESERVED_METRIC_PREFIX`).
const RESERVED_METRIC_PREFIX: &str = "oneuptime.";

/// What an event is (`ProductAnalyticsEventKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    /// A session started; its name is empty.
    Session,
    /// A page, or a mobile app's screen, was viewed; named by its path.
    Page,
    /// The application called `track()`; named as it said.
    Custom,
}

impl EventKind {
    /// Its name in the batch and in `RumProductAnalyticsEventV1.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Page => "page",
            Self::Custom => "custom",
        }
    }

    fn read(value: Option<&Value>) -> Option<Self> {
        match value.and_then(Value::as_str)? {
            "session" => Some(Self::Session),
            "page" => Some(Self::Page),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// An event, at the server's time.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    /// What it is.
    pub kind: EventKind,
    /// Its name.
    pub name: String,
    /// When it happened.
    pub time: DateTime<Utc>,
    /// The page it happened on.
    pub page: String,
    /// What `track()` gave it.
    pub properties: BTreeMap<String, String>,
}

/// A `metric()` point, at the server's time.
#[derive(Debug, Clone, PartialEq)]
pub struct MetricPoint {
    /// The metric's name.
    pub name: String,
    /// Its value.
    pub value: f64,
    /// When it was measured.
    pub time: DateTime<Utc>,
    /// The attributes the page gave, nothing more: no session and no user, so
    /// a series per person can never be made of them.
    pub attributes: BTreeMap<String, String>,
}

/// What a session runs on; each is empty when unknown.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Context {
    /// `desktop`, `mobile` or `tablet`.
    pub device_type: String,
    /// The browser.
    pub browser_name: String,
    /// The operating system.
    pub os_name: String,
    /// The app's version.
    pub app_version: String,
}

/// A batch: one tab's events and metric points of one session.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    /// Its id, the same on a retry.
    pub batch_id: String,
    /// The session's id.
    pub session_id: String,
    /// The visitor's id, a random token; empty without one.
    pub visitor_id: String,
    // The signed-in user's reference and properties as sent: for
    // [`Identity::of`] alone.
    user_ref: String,
    user_properties: BTreeMap<String, String>,
    /// What the session runs on.
    pub context: Context,
    /// Its events.
    pub events: Vec<Event>,
    /// Its metric points.
    pub metrics: Vec<MetricPoint>,
}

/// Who a session's user is, as far as it is kept; nobody by default.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    /// The reference's one-way key, the one the session's recording carries.
    pub user_key: String,
    /// The properties the application keeps for analytics.
    pub user_properties: BTreeMap<String, String>,
}

impl Identity {
    /// What `policy`'s application keeps of the batch's user: nothing unless
    /// it captures identity. The reference itself is never stored.
    pub fn of(policy: &SessionReplayGatePolicy, batch: &Batch, encryption_secret: &str) -> Self {
        if !policy.capture_user_identity || !is_usable_user_ref(&batch.user_ref) {
            return Self::default();
        }
        Self {
            user_key: derive_identified_user_key(
                encryption_secret,
                &policy.project_id,
                &batch.user_ref,
            ),
            user_properties: batch.user_properties.clone(),
        }
    }
}

/// `text` cut to `max`, as JavaScript counts.
fn cut(text: &str, max: usize) -> String {
    js::substring(text, max)
}

fn is_id(value: Option<&Value>) -> Option<String> {
    let id = value?.as_str()?;
    (id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| id.to_string())
}

/// Where an address's path begins, when it names a scheme ("https://",
/// "app://").
fn after_scheme(address: &str) -> Option<&str> {
    let (scheme, rest) = address.split_once("://")?;
    let is_scheme = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
    is_scheme.then_some(rest)
}

/// A page as stored (`toProductAnalyticsPage`): its scrubbed path from the
/// first "/", without a query or a fragment, and for a hash router the route
/// after the page's own path ("https://shop.example.com/app/#/cart" is
/// "/app/cart"); a mobile app's screen "Checkout" is "/Checkout". Empty when
/// there is none. Running it over its own result changes nothing.
pub fn page(value: Option<&Value>) -> String {
    let Some(text) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let mut address = js::trim(text);
    let without_scheme = after_scheme(address);
    if let Some(rest) = without_scheme {
        address = rest
            .find(['/', '?', '#'])
            .map_or("", |host_end| &rest[host_end..]);
    }
    let (before, route) = match address.find('#') {
        Some(at) => (&address[..at], hash_route(&address[at..])),
        None => (address, None),
    };
    let path = before.split('?').next().unwrap_or_default();
    // An address with no path ("https://shop.example.com") is its root.
    if path.is_empty() && without_scheme.is_none() && route.is_none() {
        return String::new();
    }
    let mut kept = if path.starts_with('/') {
        scrub_path(path)
    } else {
        scrub_path(&format!("/{path}"))
    };
    if let Some(route) = route {
        // A fragment inside the route ("#/a#b") is no route of its own.
        if kept.ends_with('/') {
            kept.pop();
        }
        kept.push_str(&scrub_path(route.split('#').next().unwrap_or("/")));
    }
    if js::utf16_len(&kept) <= MAX_PAGE_LENGTH {
        return kept;
    }
    // Scrubbed before the cut, so an email past it is not cut into a shape
    // the rules miss, and after, so the cut leaves none they catch.
    cut(&scrub_path(&cut(&kept, MAX_PAGE_LENGTH)), MAX_PAGE_LENGTH)
}

/// Whether a value is an address: an http(s) URL, one written without its
/// scheme, or a path from the root. Anything else is the application's own
/// words (`ADDRESS_VALUE_PATTERN`).
fn is_address(value: &str) -> bool {
    let starts = |prefix: &str| {
        value
            .get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    (value.starts_with('/') || starts("http://") || starts("https://"))
        && !value.contains(js::is_whitespace)
}

fn scrub_address(address: &str) -> String {
    if !address.starts_with('/') || address.starts_with("//") {
        return scrub_replay_url(address);
    }
    // A path is read as a path: a URL parser would resolve its "." and "..".
    let (before, fragment) = address.split_once('#').unzip();
    let path = before.unwrap_or(address).split('?').next().unwrap_or("/");
    format!("{}{}", scrub_path(path), scrub_hash_route(fragment))
}

/// A property's value as stored (`toProductAnalyticsPropertyValue`): an
/// address is scrubbed as Session Replay scrubs every address it keeps; any
/// other value is kept as written.
fn property_value(value: &str) -> String {
    let address = js::trim(value);
    if !is_address(address) {
        return cut(value, TRAIT_LIMITS.value_length);
    }
    let scrubbed = scrub_address(address);
    if js::utf16_len(&scrubbed) <= TRAIT_LIMITS.value_length {
        return scrubbed;
    }
    cut(
        &scrub_address(&cut(&scrubbed, TRAIT_LIMITS.value_length)),
        TRAIT_LIMITS.value_length,
    )
}

/// A `track()` call's properties, a metric point's attributes or a user's
/// properties as stored.
fn properties(value: Option<&Value>) -> BTreeMap<String, String> {
    string_map(value, &TRAIT_LIMITS, property_value)
}

fn event_name(value: Option<&Value>) -> Option<String> {
    let printable: String = value?
        .as_str()?
        .chars()
        .filter(|c| !c.is_ascii_control())
        .collect();
    let name = cut(js::trim(&printable), MAX_EVENT_NAME_LENGTH);
    let name = js::trim(&name);
    (!name.is_empty()).then(|| name.to_string())
}

/// A name `metric()` may send: OpenTelemetry's instrument names, outside
/// OneUptime's namespace (`isProductAnalyticsMetricName`).
fn metric_name(value: Option<&Value>) -> Option<&str> {
    let name = value?.as_str()?;
    let is_name = name.len() <= MAX_METRIC_NAME_LENGTH
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b'-'));
    (is_name
        && !name
            .to_ascii_lowercase()
            .starts_with(RESERVED_METRIC_PREFIX))
    .then_some(name)
}

fn context(value: Option<&Value>) -> Context {
    let read = |key: &str| {
        let text = value.and_then(|context| context.get(key)?.as_str());
        cut(js::trim(text.unwrap_or("")), MAX_CONTEXT_VALUE_LENGTH)
    };
    let device_type = read("deviceType");
    let app_version = js::trim(&read("appVersion")).to_string();
    Context {
        device_type: if matches!(device_type.as_str(), "desktop" | "mobile" | "tablet") {
            device_type
        } else {
            String::new()
        },
        browser_name: read("browserName"),
        os_name: read("osName"),
        // One with a character nobody can see is no version anyone typed.
        app_version: if app_version.contains(char::is_control) {
            String::new()
        } else {
            app_version
        },
    }
}

/// The list `value` is, or nothing: what is no list holds no items.
fn items(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map_or(&[], std::vec::Vec::as_slice)
}

/// The events and metric points a batch says it holds, which its project's
/// allowance is asked for before it is read.
pub fn item_count(body: &Value) -> usize {
    items(body.get("events")).len() + items(body.get("metrics")).len()
}

/// The batch as the server keeps it, or the reason it is refused whole: the
/// recorder that sent it is broken, and its next one will be too. An event or
/// a metric point that is wrong is left out alone.
///
/// Times move by the gap between the recorder's clock (`sentAt`) and the
/// server's, so a phone whose clock is a day out files its events when they
/// happened; none lands in the future. The user's properties keep only
/// `user_property_keys`, and there are none without a user.
pub fn read_batch(
    body: &Value,
    received_at: DateTime<Utc>,
    user_property_keys: &[String],
) -> Result<Batch, &'static str> {
    if !body.is_object() {
        return Err("not-an-object");
    }
    if body.get("v").and_then(Value::as_f64) != Some(1.0) {
        return Err("unsupported-version");
    }
    let batch_id = is_id(body.get("batchId")).ok_or("invalid-batch-id")?;
    let session_id = is_id(body.get("sessionId")).ok_or("invalid-session-id")?;
    let visitor_id = match body.get("visitorId") {
        None => "",
        Some(id) => id
            .as_str()
            .filter(|id| id.is_empty() || is_valid_visitor_id(id))
            .ok_or("invalid-visitor-id")?,
    };
    let events = items(body.get("events"));
    let metrics = items(body.get("metrics"));
    if events.len() > MAX_ITEMS_PER_BATCH {
        return Err("too-many-events");
    }
    if metrics.len() > MAX_ITEMS_PER_BATCH {
        return Err("too-many-metrics");
    }

    let received_at_ms = received_at.timestamp_millis();
    let number = |value: Option<&Value>| value.and_then(Value::as_f64);
    let skew = number(body.get("sentAt")).map_or(0.0, |sent| received_at_ms as f64 - sent);
    // None for a time too old to keep.
    let server_time = |at: Option<&Value>| {
        let time = number(at).map_or(received_at_ms, |at| {
            ((at + skew + 0.5).floor() as i64).min(received_at_ms)
        });
        (time >= received_at_ms - MAX_EVENT_AGE_MS)
            .then(|| DateTime::from_timestamp_millis(time))
            .flatten()
    };

    let events = events
        .iter()
        .filter_map(|event| {
            let kind = EventKind::read(event.get("kind"))?;
            let on_page = page(event.get("page"));
            let name = match kind {
                EventKind::Session => String::new(),
                EventKind::Page => Some(page(event.get("name")))
                    .filter(|name| !name.is_empty())
                    .or_else(|| (!on_page.is_empty()).then(|| on_page.clone()))?,
                EventKind::Custom => event_name(event.get("name"))?,
            };
            Some(Event {
                kind,
                time: server_time(event.get("at"))?,
                page: if kind == EventKind::Page {
                    name.clone()
                } else {
                    on_page
                },
                properties: if kind == EventKind::Custom {
                    properties(event.get("properties"))
                } else {
                    BTreeMap::new()
                },
                name,
            })
        })
        .collect();
    let metrics = metrics
        .iter()
        .filter_map(|metric| {
            Some(MetricPoint {
                name: metric_name(metric.get("name"))?.to_string(),
                value: number(metric.get("value"))?,
                time: server_time(metric.get("at"))?,
                attributes: properties(metric.get("attributes")),
            })
        })
        .collect();

    let user_ref = body
        .get("userRef")
        .and_then(Value::as_str)
        .map_or_else(String::new, |text| cut(js::trim(text), MAX_USER_REF_LENGTH));
    let mut user_properties = BTreeMap::new();
    if !user_ref.is_empty() {
        user_properties = properties(body.get("userProperties"));
        user_properties.retain(|key, _| user_property_keys.contains(key));
    }
    Ok(Batch {
        batch_id,
        session_id,
        visitor_id: visitor_id.to_string(),
        user_ref,
        user_properties,
        context: context(body.get("context")),
        events,
        metrics,
    })
}

/// A `RumProductAnalyticsEventV1` row per event (`buildEventRows`).
pub fn event_rows(
    application: &Application,
    batch: &Batch,
    identity: &Identity,
    country_code: &str,
) -> Vec<Value> {
    batch
        .events
        .iter()
        .map(|event| {
            json!({
                "projectId": application.project_id,
                "rumApplicationId": application.id,
                "kind": event.kind.as_str(),
                "name": event.name,
                "time": event.time.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                "sessionId": batch.session_id,
                "visitorId": batch.visitor_id,
                "identifiedUserKey": identity.user_key,
                "page": event.page,
                "deviceType": batch.context.device_type,
                "browserName": batch.context.browser_name,
                "osName": batch.context.os_name,
                "countryCode": country_code,
                "appVersion": batch.context.app_version,
                "properties": event.properties,
                "userProperties": identity.user_properties,
            })
        })
        .collect()
}

/// What each event counts in, in the minute it happened (`bucketOf`).
pub fn event_counts(application: &Application, batch: &Batch) -> Vec<Counted> {
    let device_type = Some(batch.context.device_type.as_str())
        .filter(|device_type| !device_type.is_empty())
        .unwrap_or("unknown");
    batch
        .events
        .iter()
        .map(|event| {
            let (metric, attribute, value) = match event.kind {
                EventKind::Custom => (EVENTS, EVENT_NAME_ATTRIBUTE, event.name.as_str()),
                EventKind::Session => (SESSIONS, DEVICE_TYPE_ATTRIBUTE, device_type),
                EventKind::Page => (PAGE_VIEWS, DEVICE_TYPE_ATTRIBUTE, device_type),
            };
            Counted::new(
                application,
                metric,
                [(attribute, value.to_string())],
                event.time,
            )
        })
        .collect()
}

/// Before the id of a batch that is stored.
const BATCH_CLAIM_KEY_PREFIX: &str = "product-analytics:batch:";
/// Behind it, while a request is storing the batch,
const BATCH_BEING_STORED_KEY_SUFFIX: &str = ":storing";
/// which is as long as it may take: a server that ended lets the batch go by then.
const BATCH_BEING_STORED_SECONDS: u64 = 120;
const BATCH_WRITTEN_KEY_PREFIX: &str = "product-analytics:written:";
const ITEM_RATE_KEY_PREFIX: &str = "product-analytics:rate:";
const ITEM_RATE_TTL_SECONDS: u64 = 120;

/// Why a batch was not filed, and what its recorder does next: on a 204, a
/// 400 and a 403 it stops, on a 409 it holds its events until there is
/// consent, and after a 429 or a 503 it tries again.
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    reason: &'static str,
    message: Option<String>,
    retry_after_seconds: Option<u64>,
}

impl Refusal {
    fn new(status: StatusCode, reason: &'static str) -> Self {
        Self {
            status,
            reason,
            message: None,
            retry_after_seconds: None,
        }
    }

    fn saying(status: StatusCode, reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::new(status, reason)
        }
    }

    fn retry_after(status: StatusCode, reason: &'static str, seconds: u64) -> Self {
        Self {
            retry_after_seconds: Some(seconds),
            ..Self::new(status, reason)
        }
    }

    /// Something the server needs did not answer.
    fn unavailable(reason: &'static str) -> Self {
        Self::retry_after(StatusCode::SERVICE_UNAVAILABLE, reason, 30)
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        // The recorder prints the reason this header gives, whatever the status.
        let reason = [("x-oneuptime-replay-reason", self.reason)];
        if self.status == StatusCode::NO_CONTENT {
            return (self.status, reason).into_response();
        }
        let mut body = json!({ "reason": self.reason });
        if let Some(message) = self.message {
            body["message"] = json!(message);
        }
        let Some(seconds) = self.retry_after_seconds else {
            return (self.status, reason, Json(body)).into_response();
        };
        body["retryAfterSeconds"] = json!(seconds);
        let headers = [(header::RETRY_AFTER, seconds.to_string())];
        (self.status, reason, headers, Json(body)).into_response()
    }
}

/// `POST /session-replay/v1/events` (Node's `ProductAnalyticsEventIngest`):
/// files the batch, and answers 202 once it is stored.
pub(crate) async fn product_analytics_events(
    State(state): State<SessionReplayState>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let (key, body) = match admit_recorder(&state, &headers, body).await {
        Ok(admitted) => admitted,
        Err(response) => return *response,
    };
    match file_batch(&state, &headers, &key, &body).await {
        Ok(reason) => (StatusCode::ACCEPTED, Json(json!({ "reason": reason }))).into_response(),
        Err(refusal) => refusal.into_response(),
    }
}

async fn file_batch(
    state: &SessionReplayState,
    headers: &HeaderMap,
    key: &TelemetryKeyPolicy,
    body: &[u8],
) -> Result<&'static str, Refusal> {
    let received_at = Utc::now();
    if body.len() > MAX_BATCH_BYTES {
        return Err(Refusal::saying(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload-too-large",
            format!("A product analytics batch may not exceed {MAX_BATCH_BYTES} bytes."),
        ));
    }
    let (app_identifier, _) = read_replay_headers(headers)
        .map_err(|(reason, message)| Refusal::saying(StatusCode::BAD_REQUEST, reason, message))?;
    let body: Value = js_json::from_slice(body).unwrap_or_default();
    let Some(valkey) = state.valkey.as_deref() else {
        return Err(Refusal::unavailable("rate-counter-unavailable"));
    };
    let origin = resolve_telemetry_client_origin(
        headers,
        TelemetryIngestSurface::SessionReplay,
        key.key_type != KeyType::Server,
    );
    let policy = decide_batch(
        state,
        valkey,
        &key.project_id,
        app_identifier,
        origin.as_deref(),
        &body,
        received_at,
    )
    .await?;
    let batch = read_batch(
        &body,
        received_at,
        &policy.product_analytics_user_property_keys,
    )
    .map_err(|reason| {
        Refusal::saying(
            StatusCode::BAD_REQUEST,
            reason,
            "The product analytics batch could not be read.",
        )
    })?;

    let stored = format!(
        "{BATCH_CLAIM_KEY_PREFIX}{}:{}",
        policy.project_id, batch.batch_id
    );
    let being_stored = format!("{stored}{BATCH_BEING_STORED_KEY_SUFFIX}");
    match claim_batch(valkey, &stored, &being_stored).await {
        Ok(BatchClaim::New) => {}
        Ok(BatchClaim::Stored) => return Ok("duplicate"),
        Ok(BatchClaim::BeingStored) => {
            let status = StatusCode::SERVICE_UNAVAILABLE;
            return Err(Refusal::retry_after(status, "batch-being-stored", 10));
        }
        Err(error) => {
            tracing::warn!(%error, "could not claim a product analytics batch");
            return Err(Refusal::unavailable("claim-unavailable"));
        }
    }
    // The trusted proxy's country, for an application that captures it, and
    // never what the page says (`captureGeo ? readCountryCode(req) : ""`).
    let country_code = if policy.capture_geo {
        trusted_country_code(headers, state.settings.trusted_geo_header.as_deref())
    } else {
        String::new()
    };
    let application = Application {
        project_id: policy.project_id.clone(),
        id: policy.rum_application_id.clone(),
    };
    let identity = Identity::of(&policy, &batch, &state.settings.encryption_secret);
    let stores = BatchStores {
        events: state.chunk_storage.ingest_buffer(),
        metrics: &state.rum_metrics,
        valkey,
        remembered_for_seconds: state.settings.product_analytics_batch_claim_ttl_seconds,
    };
    let result = stores
        .store(&application, &batch, &identity, &country_code, received_at)
        .await;
    if result.is_ok() {
        if let Err(error) = valkey
            .set_if_absent(&stored, "1", stores.remembered_for_seconds)
            .await
        {
            tracing::warn!(%error, "could not remember that a product analytics batch is stored");
        }
    }
    // One that is not stored lands when its recorder sends it again.
    if let Err(error) = valkey.delete(&being_stored).await {
        tracing::warn!(%error, "could not give a product analytics batch's claim back");
    }
    if let Err(error) = result {
        tracing::error!(%error, "could not store a product analytics batch of project {}", policy.project_id);
        return Err(Refusal::unavailable("staging-failed"));
    }
    Ok("accepted")
}

/// What is known of a batch when it arrives.
enum BatchClaim {
    /// It is new, and the request that asked stores it.
    New,
    /// It is stored already.
    Stored,
    /// Another request stores it just now, and may not get to the end.
    BeingStored,
}

/// Holds a batch for the request that asks, unless the key `stored` or `being_stored` says that
/// it needs no storing.
async fn claim_batch(
    valkey: &dyn ReplayValkey,
    stored: &str,
    being_stored: &str,
) -> Result<BatchClaim, ValkeyError> {
    let is_held = valkey
        .set_if_absent(being_stored, "1", BATCH_BEING_STORED_SECONDS)
        .await?;
    // Read once it is held: who held it before may have stored it by now.
    let noted = valkey.get(stored).await;
    if is_held && !matches!(noted, Ok(None)) {
        valkey.delete(being_stored).await?;
    }
    Ok(match (noted?, is_held) {
        (Some(_), _) => BatchClaim::Stored,
        (None, true) => BatchClaim::New,
        (None, false) => BatchClaim::BeingStored,
    })
}

/// Whether the batch is taken (`gateBatch`): replay's policy, plus the
/// application's product analytics switch, and its project's allowance of
/// events and metric points a minute. A plan without recordings takes them too.
async fn decide_batch(
    state: &SessionReplayState,
    valkey: &dyn ReplayValkey,
    project_id: &str,
    app_identifier: &str,
    origin: Option<&str>,
    body: &Value,
    now: DateTime<Utc>,
) -> Result<Arc<SessionReplayGatePolicy>, Refusal> {
    let stop = |reason| Err(Refusal::new(StatusCode::NO_CONTENT, reason));
    if !state.settings.ingest_enabled || !state.settings.enabled_by_default {
        return stop("ingest-disabled");
    }
    let resolution = state
        .gate
        .resolve_running_policy(project_id, app_identifier)
        .await
        .map_err(|error| {
            tracing::error!(%error, "could not read a RUM application's product analytics policy");
            Refusal::unavailable("policy-unavailable")
        })?;
    let Some(policy) = resolution.events_policy().cloned() else {
        return stop(
            resolution
                .refusal
                .map_or("not-enabled", SessionReplayPolicyRefusal::as_str),
        );
    };
    if !policy.is_product_analytics_enabled {
        return stop("product-analytics-not-enabled");
    }
    if !is_origin_allowed(&policy, origin) {
        return Err(Refusal::saying(
            StatusCode::FORBIDDEN,
            "origin-not-allowed",
            APPLICATION_ORIGIN_REFUSED_MESSAGE,
        ));
    }
    let consent = body.get("consentState").and_then(Value::as_str);
    if policy.consent_mode == "RequireExplicit" && consent != Some("Granted") {
        return Err(Refusal::new(StatusCode::CONFLICT, "consent-required"));
    }

    let seconds = now.timestamp();
    let rate = format!(
        "{ITEM_RATE_KEY_PREFIX}{project_id}:{}",
        seconds.div_euclid(60)
    );
    let sent = i64::try_from(item_count(body)).unwrap_or(i64::MAX).max(1);
    let total = valkey
        .increment(&rate, sent, ITEM_RATE_TTL_SECONDS)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "could not count project {project_id}'s product analytics events");
            Refusal::unavailable("rate-counter-unavailable")
        })?;
    if total > MAX_ITEMS_PER_PROJECT_PER_MINUTE {
        let next_minute = u64::try_from(60 - seconds.rem_euclid(60)).unwrap_or(60);
        return Err(Refusal::retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            "rate-limited",
            next_minute,
        ));
    }
    Ok(policy)
}

/// Where batches are stored.
#[derive(Clone, Copy)]
pub struct BatchStores<'a> {
    /// Their events.
    pub events: &'a dyn IngestBuffer,
    /// Their metric points, and what is counted of their events.
    pub metrics: &'a RumMetrics,
    /// Where it is remembered which batches' events are stored already,
    pub valkey: &'a dyn ReplayValkey,
    /// and for how long.
    pub remembered_for_seconds: u64,
}

impl std::fmt::Debug for BatchStores<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatchStores")
            .field("metrics", &self.metrics)
            .field("valkey", &self.valkey)
            .finish_non_exhaustive()
    }
}

impl BatchStores<'_> {
    /// Writes the batch's events, counts them, and writes its metric points
    /// (`processFromQueue`).
    async fn store(
        &self,
        application: &Application,
        batch: &Batch,
        identity: &Identity,
        country_code: &str,
        received_at: DateTime<Utc>,
    ) -> Result<(), String> {
        // A batch sent again after its metric points failed must not file its
        // events again: that they were written is remembered.
        let written = format!(
            "{BATCH_WRITTEN_KEY_PREFIX}{}:{}",
            application.project_id, batch.batch_id
        );
        let has_both = !batch.events.is_empty() && !batch.metrics.is_empty();
        let are_events_written = has_both && matches!(self.valkey.get(&written).await, Ok(Some(_)));
        if !batch.events.is_empty() && !are_events_written {
            let rows = event_rows(application, batch, identity, country_code);
            write_ch_rows(self.events, "RumProductAnalyticsEventV1", &rows)
                .await
                .map_err(|error| error.to_string())?;
            self.metrics.count(event_counts(application, batch)).await;
        }
        let metrics = self
            .metrics
            .write_gauges(application, &batch.metrics, received_at)
            .await;
        if metrics.is_err() && has_both {
            if let Err(error) = self
                .valkey
                .set_if_absent(&written, "1", self.remembered_for_seconds)
                .await
            {
                tracing::warn!(%error, "could not remember that a product analytics batch's events are written");
            }
        }
        metrics
    }

    /// Stores the batch of `project_id` that a Node.js server had taken and left queued as `job`
    /// (`ProductAnalyticsEventsJobData`): it was checked, and its user made a one-way key, when it
    /// was taken.
    pub async fn store_queued(&self, project_id: &str, job: &Value) -> Result<(), String> {
        let text = |name: &str| {
            let text = job.get(name).and_then(Value::as_str);
            text.unwrap_or_default().to_string()
        };
        let application = Application {
            project_id: project_id.to_string(),
            id: text("rumApplicationId"),
        };
        let identity = Identity {
            user_key: text("identifiedUserKey"),
            user_properties: properties(job.get("userProperties")),
        };
        let batch = Batch {
            batch_id: text("batchId"),
            session_id: text("sessionId"),
            visitor_id: text("visitorId"),
            user_ref: String::new(),
            user_properties: BTreeMap::new(),
            context: context(job.get("context")),
            events: items(job.get("events"))
                .iter()
                .filter_map(queued_event)
                .collect(),
            metrics: items(job.get("metrics"))
                .iter()
                .filter_map(queued_metric)
                .collect(),
        };
        let received_at = queued_time(job, "receivedAtUnixMs").unwrap_or_else(Utc::now);
        self.store(
            &application,
            &batch,
            &identity,
            &text("countryCode"),
            received_at,
        )
        .await
    }
}

/// The time a queued batch holds under `name`, in milliseconds since 1970.
fn queued_time(of: &Value, name: &str) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(of.get(name)?.as_i64()?)
}

fn queued_event(event: &Value) -> Option<Event> {
    Some(Event {
        kind: EventKind::read(event.get("kind"))?,
        name: event.get("name")?.as_str()?.to_string(),
        time: queued_time(event, "time")?,
        page: event.get("page")?.as_str()?.to_string(),
        properties: properties(event.get("properties")),
    })
}

fn queued_metric(metric: &Value) -> Option<MetricPoint> {
    Some(MetricPoint {
        name: metric.get("name")?.as_str()?.to_string(),
        value: metric.get("value")?.as_f64()?,
        time: queued_time(metric, "time")?,
        attributes: properties(metric.get("attributes")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Node's `ProductAnalyticsEvents.ts` made of these: pages, property
    /// values, metric names and batches, each with its answer.
    const NODE: &str = include_str!("../tests/fixtures/node_product_analytics.json");

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The batch as Node's parser answers it, without its counts of what it
    /// left out.
    fn as_node(batch: &Batch) -> Value {
        let events: Vec<Value> = batch
            .events
            .iter()
            .map(|event| {
                json!({
                    "kind": event.kind.as_str(),
                    "name": event.name,
                    "time": event.time.timestamp_millis(),
                    "page": event.page,
                    "properties": event.properties,
                })
            })
            .collect();
        let metrics: Vec<Value> = batch
            .metrics
            .iter()
            .map(|metric| {
                json!({
                    "name": metric.name,
                    "value": metric.value,
                    "time": metric.time.timestamp_millis(),
                    "attributes": metric.attributes,
                })
            })
            .collect();
        json!({
            "batchId": batch.batch_id,
            "sessionId": batch.session_id,
            "visitorId": batch.visitor_id,
            "userRef": batch.user_ref,
            "userProperties": batch.user_properties,
            "context": {
                "deviceType": batch.context.device_type,
                "browserName": batch.context.browser_name,
                "osName": batch.context.os_name,
                "appVersion": batch.context.app_version,
            },
            "events": events,
            "metrics": metrics,
        })
    }

    #[test]
    fn everything_is_read_as_node_read_it() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        for case in items(node.get("pages")) {
            let read = page(case.get(0));
            assert_eq!(Some(read.as_str()), case[1].as_str(), "page {}", case[0]);
            // Read again, as every reader of a page does, it is the same.
            assert_eq!(page(Some(&json!(read))), read);
        }
        for case in items(node.get("values")) {
            let read = property_value(case[0].as_str().unwrap_or_default());
            assert_eq!(Some(read.as_str()), case[1].as_str(), "value {}", case[0]);
            assert_eq!(property_value(&read), read);
        }
        for case in items(node.get("metricNames")) {
            let is_name = metric_name(case.get(0)).is_some();
            assert_eq!(Some(is_name), case[1].as_bool(), "metric {}", case[0]);
        }

        let received_at = node["now"]
            .as_i64()
            .and_then(DateTime::from_timestamp_millis)
            .ok_or("when they were received")?;
        let allowed: Vec<String> = serde_json::from_value(node["allowed"].clone())?;
        let batches = items(node.get("batches"));
        assert_eq!(batches.len(), 18);
        for case in batches {
            let mut expected = case[1].clone();
            let read = match read_batch(&case[0], received_at, &allowed) {
                Ok(batch) => json!({ "isValid": true, "batch": as_node(&batch) }),
                Err(reason) => json!({ "isValid": false, "error": reason }),
            };
            if let Some(batch) = expected.get_mut("batch").and_then(Value::as_object_mut) {
                batch.retain(|name, _| !name.starts_with("dropped"));
            }
            assert_eq!(read, expected, "batch {}", case[0]);
        }
        let unavail = Refusal::unavailable("pg down").into_response();
        assert_eq!(unavail.status(), StatusCode::SERVICE_UNAVAILABLE);
        Ok(())
    }
}
