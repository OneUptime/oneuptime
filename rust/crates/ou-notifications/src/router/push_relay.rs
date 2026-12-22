//! The push relay, as Node's `App/FeatureSet/Notification/API/PushRelay.ts` serves it:
//! a server without Expo credentials of its own posts each page here, and this server
//! sends it with its own (`PushNotificationService.sendRelayPushNotification`), then
//! answers the receipts of the pushes it sent (`getRelayPushReceipts`).
//!
//! It answers only on a server that relays for others: everywhere else every route of
//! it, and any path under it, answers `404` before the page is read. It is reached by
//! anyone, so each client address, and each IPv6 `/64`, may make only so many requests
//! a minute, each route counted apart.

use super::answers::{
    error_response, exception_answer, express_body, is_json_body, request_id, unexplained_answer,
};
use super::NotificationRouterState;
use crate::messaging_push::{
    is_push_address, scrub_expo_push_tokens, ExpoPushClient, EXPO_DEVICE_NOT_REGISTERED,
    PUSH_TOKEN_MARKER,
};
use crate::rules::is_js_truthy;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, FromRequest, OriginalUri, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use ou_markdown::{fit_push_texts, utf16_len, MAX_PUSH_TEXT_BYTES};
use ou_security::{
    count_client_request, count_rate_limit_refusal, get_ipv6_network_rate_limit, window_index_for,
    ClientCounterSpec, RateLimitClient, RateLimitGranularity, RateLimitScopeName, RateLimitStore,
};
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The push relay's count of each client, as the rate limit metrics name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PushRelayScope;

impl RateLimitScopeName for PushRelayScope {
    fn scope_name(&self) -> &'static str {
        "push-relay"
    }
}

/// What a server that does not relay pushes for others answers on every relay route
/// (`PUSH_RELAY_NOT_SERVED_MESSAGE`).
pub const PUSH_RELAY_NOT_SERVED_MESSAGE: &str =
    "This server does not relay push notifications for other servers.";

/// Whether this server relays pushes for others, as Node reads
/// `PUSH_NOTIFICATION_RELAY_SERVER_ENABLED` (`readPushNotificationRelayServerEnabled`):
/// unset or blank, only where billing is enabled (OneUptime's cloud); `"true"`, on;
/// anything else, off.
pub fn read_push_relay_server_enabled(value: Option<&str>, is_billing_enabled: bool) -> bool {
    match value.map(str::trim).filter(|value| !value.is_empty()) {
        None => is_billing_enabled,
        Some(value) => value == "true",
    }
}

/// What a client over its minute is answered with (`429`).
const RATE_LIMITED_MESSAGE: &str = "Rate limit exceeded. Please try again later.";

/// What the relay answers while it holds no Expo access token.
const NOT_CONFIGURED_MESSAGE: &str =
    "Push relay is not configured. EXPO_ACCESS_TOKEN is not set on this server.";

/// Requests a minute from one client address, per route (`RELAY_RATE_LIMIT_PER_ADDRESS`).
pub const RELAY_RATE_LIMIT_PER_ADDRESS: u64 = 60;

/// The keys a limiter remembers at most, the oldest forgotten first
/// (`RELAY_RATE_LIMITER_MAX_ENTRIES`).
pub const RELAY_RATE_LIMITER_MAX_ENTRIES: usize = 10_000;

/// The window a limiter counts requests in.
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);

/// How often a limiter forgets the keys whose window has passed.
const PRUNE_EVERY: Duration = Duration::from_secs(5 * 60);

/// The longest sound name the relay passes on (`MAX_SOUND_NAME_LENGTH`).
const MAX_SOUND_NAME_LENGTH: usize = 100;

/// The interruption levels Expo takes (`ALLOWED_INTERRUPTION_LEVELS`).
const ALLOWED_INTERRUPTION_LEVELS: [&str; 4] = ["active", "critical", "passive", "time-sensitive"];

/// The categories the On-Call app draws actions under (`PUSH_NOTIFICATION_CATEGORIES`).
const PUSH_NOTIFICATION_CATEGORIES: [&str; 3] =
    ["ON_CALL_PAGE", "ON_CALL_OBSERVER_PAGE", "ON_CALL_TEST_PAGE"];

/// The most receipt ids one request asks for: Expo's own chunk size
/// (`MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST`).
pub const MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST: usize = 300;

/// The words the relay answers a gone device's push with
/// (`PushNotificationService.getRelayDeviceNotRegisteredAnswer`). A sender stops pushing
/// to the token only on a `410` whose `details.error` says `DeviceNotRegistered`
/// (`isRelayDeviceNotRegisteredAnswer`).
const EXPO_DEVICE_NOT_REGISTERED_EXPLANATION: &str = "Expo says this device is no longer registered for push notifications (DeviceNotRegistered): the mobile app was removed from it, or its push token is no longer valid.";

/// One key's requests in its window.
#[derive(Debug, Clone, Copy)]
struct Window {
    count: u64,
    reset_at: Instant,
    /// Where the key stands in the order its windows started in.
    order: u64,
}

#[derive(Debug, Default)]
struct Windows {
    by_key: HashMap<String, Window>,
    /// The keys in the order their windows started in, oldest first.
    oldest: BTreeMap<u64, String>,
    next_order: u64,
    last_pruned: Option<Instant>,
}

/// Node's `RelayRateLimiter`: `max_requests` a minute for each key it counts - a client
/// address, or an IPv6 `/64` - remembering at most `max_entries` keys, the oldest
/// forgotten first, so that addresses that keep changing cannot grow it without limit.
#[derive(Debug)]
pub struct RelayRateLimiter {
    max_requests: u64,
    max_entries: usize,
    windows: Mutex<Windows>,
}

impl RelayRateLimiter {
    /// A limiter of `max_requests` a minute for each of at most `max_entries` keys.
    pub fn new(max_requests: u64, max_entries: usize) -> Self {
        Self {
            max_requests,
            max_entries: max_entries.max(1),
            windows: Mutex::new(Windows::default()),
        }
    }

    /// How many keys it remembers.
    pub fn len(&self) -> usize {
        self.windows.lock().by_key.len()
    }

    /// Whether it remembers no key.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Counts one request of `key` at `now`, and answers whether it is over the minute
    /// (`isRateLimited`). A key whose window has passed starts a new one, as the newest.
    pub fn is_rate_limited(&self, key: &str, now: Instant) -> bool {
        let mut windows = self.windows.lock();
        let Windows {
            by_key,
            oldest,
            next_order,
            last_pruned,
        } = &mut *windows;
        if last_pruned.is_none_or(|pruned| now.saturating_duration_since(pruned) >= PRUNE_EVERY) {
            *last_pruned = Some(now);
            by_key.retain(|_, window| {
                let current = now <= window.reset_at;
                if !current {
                    oldest.remove(&window.order);
                }
                current
            });
        }
        let order = *next_order;
        *next_order += 1;
        let started = Window {
            count: 1,
            reset_at: now + RATE_LIMIT_WINDOW,
            order,
        };
        if let Some(window) = by_key.get_mut(key) {
            if now <= window.reset_at {
                window.count += 1;
                return window.count > self.max_requests;
            }
            oldest.remove(&window.order);
            oldest.insert(order, key.to_owned());
            *window = started;
            return false;
        }
        if by_key.len() >= self.max_entries {
            let forgotten = oldest.pop_first().map(|(_, key)| key).unwrap_or_default();
            by_key.remove(&forgotten);
        }
        oldest.insert(order, key.to_owned());
        by_key.insert(key.to_owned(), started);
        false
    }

    /// Whether `key` is over its minute at `now`, without counting a request
    /// (`isOverLimit`).
    pub fn is_over_limit(&self, key: &str, now: Instant) -> bool {
        self.windows
            .lock()
            .by_key
            .get(key)
            .is_some_and(|window| now <= window.reset_at && window.count > self.max_requests)
    }

    /// Whether the request just refused was the first refused in its key's minute
    /// (`isFirstRefusalInWindow`): the one refusal of the minute that is logged.
    fn is_first_refusal_in_window(&self, key: &str) -> bool {
        self.windows
            .lock()
            .by_key
            .get(key)
            .is_some_and(|window| window.count == self.max_requests + 1)
    }
}

/// A relay route's rate limits: each client address, and each IPv6 `/64` together,
/// with room for ten servers (`getIpv6NetworkRateLimit`).
#[derive(Debug)]
pub struct RelayRouteRateLimit {
    route: &'static str,
    /// Each client address's minute.
    pub per_address: RelayRateLimiter,
    /// Each IPv6 `/64`'s minute, all its addresses together.
    pub per_ipv6_network: RelayRateLimiter,
    /// Optional shared [`RateLimitStore`] (such as Valkey `CacheRateLimitStore`) for multi-replica
    /// deployments; when absent, falls back to the in-process `per_address`/`per_ipv6_network`
    /// limiters.
    shared_store: Option<Arc<dyn RateLimitStore>>,
    /// Prefix prepended to keys written in `shared_store` (defaults to `""`).
    key_prefix: String,
}

impl RelayRouteRateLimit {
    fn new(route: &'static str) -> Self {
        Self {
            route,
            per_address: RelayRateLimiter::new(
                RELAY_RATE_LIMIT_PER_ADDRESS,
                RELAY_RATE_LIMITER_MAX_ENTRIES,
            ),
            per_ipv6_network: RelayRateLimiter::new(
                get_ipv6_network_rate_limit(RELAY_RATE_LIMIT_PER_ADDRESS),
                RELAY_RATE_LIMITER_MAX_ENTRIES,
            ),
            shared_store: None,
            key_prefix: String::new(),
        }
    }

    /// Creates a route rate limiter backed by a shared [`RateLimitStore`] (e.g. Valkey).
    pub fn with_rate_limit_store(route: &'static str, store: Arc<dyn RateLimitStore>) -> Self {
        Self::with_rate_limit_store_and_prefix(route, store, String::new())
    }

    /// Creates a route rate limiter backed by a shared [`RateLimitStore`] with a key prefix.
    pub fn with_rate_limit_store_and_prefix(
        route: &'static str,
        store: Arc<dyn RateLimitStore>,
        key_prefix: impl Into<String>,
    ) -> Self {
        let mut limiter = Self::new(route);
        limiter.shared_store = Some(store);
        limiter.key_prefix = key_prefix.into();
        limiter
    }

    /// Returns whether this route rate limiter is backed by a shared [`RateLimitStore`].
    pub fn has_shared_store(&self) -> bool {
        self.shared_store.is_some()
    }

    /// Counts one request of `key` against `limiter`, and answers whether it is refused;
    /// the first refusal of a key's minute is logged (`isRefusedBy`).
    fn is_refused_by(&self, limiter: &RelayRateLimiter, key: &str, now: Instant) -> bool {
        if !limiter.is_rate_limited(key, now) {
            return false;
        }
        if limiter.is_first_refusal_in_window(key) {
            let warning = format!(
                "Push relay: more than {} {} requests in a minute from {key}. Refusing them until the minute is over.",
                limiter.max_requests, self.route
            );
            tracing::warn!("{warning}");
        }
        true
    }

    /// Counts one request of `client` (its resolved address, or `"unknown"`), and
    /// answers whether it is refused: over its address's minute, or its IPv6 `/64`'s
    /// (`isRefusedByRateLimit`). A `/64` over its minute is refused before anything is
    /// counted, and an address over its own minute is not counted against its `/64`.
    ///
    /// Each refusal is counted as the shared count's are (`oneuptime.rate_limit.rejected.count`,
    /// `push-relay`), by the count that refused it.
    pub fn is_refused(&self, client: &str, now: Instant) -> bool {
        let refused_by = self.refused_by(client, now);
        if let Some(granularity) = refused_by {
            count_rate_limit_refusal(PushRelayScope.scope_name(), granularity);
        }
        refused_by.is_some()
    }

    /// [`Self::is_refused`]: the count that refused `client`'s request, if one did.
    fn refused_by(&self, client: &str, now: Instant) -> Option<RateLimitGranularity> {
        let client = RateLimitClient::from_client_ip(client);
        if let Some(network) = &client.ipv6_network_64 {
            if self.per_ipv6_network.is_over_limit(network, now) {
                return Some(RateLimitGranularity::Ipv6Network);
            }
        }
        if self.is_refused_by(&self.per_address, &client.address, now) {
            return Some(RateLimitGranularity::Address);
        }
        client
            .ipv6_network_64
            .is_some_and(|network| self.is_refused_by(&self.per_ipv6_network, &network, now))
            .then_some(RateLimitGranularity::Ipv6Network)
    }

    /// Asynchronous rate-limit check used by HTTP handlers: delegates to `shared_store`
    /// (e.g. Valkey `CacheRateLimitStore`) when configured, falling back to the local
    /// in-memory limiter if no shared store is attached or if the store is transiently
    /// unavailable.
    pub async fn is_refused_async(&self, client: &str) -> bool {
        let Some(store) = &self.shared_store else {
            return self.is_refused(client, Instant::now());
        };
        let window_secs = RATE_LIMIT_WINDOW.as_secs();
        let window_index = window_index_for(store.now_ms(), window_secs);
        let spec = ClientCounterSpec {
            scope: PushRelayScope,
            limit: self.per_address.max_requests,
            ipv6_network_limit: Some(self.per_ipv6_network.max_requests),
            key_prefix: format!("{}push-relay:{}:", self.key_prefix, self.route),
            window_index,
        };
        match count_client_request(store.as_ref(), client, window_secs, &[], &[spec]).await {
            Ok(None) => false,
            Ok(Some(refusal)) => {
                if refusal.is_first_refusal_in_window {
                    let (limit, subject) = match &refusal.ipv6_network_64 {
                        Some(net) => (self.per_ipv6_network.max_requests, net.as_str()),
                        None => (self.per_address.max_requests, client),
                    };
                    tracing::warn!(
                        "Push relay: more than {limit} {} requests in a minute from {subject}. Refusing them until the minute is over.",
                        self.route
                    );
                }
                true
            }
            Err(error) => {
                tracing::warn!(
                    route = self.route,
                    %error,
                    "Push relay shared rate-limit store unavailable; falling back to local limiter."
                );
                self.is_refused(client, Instant::now())
            }
        }
    }
}

/// The relay's rate limits: `/send`'s and `/receipts`' apart, so the receipts a server
/// asks for never use up the requests its pages are sent with.
#[derive(Debug)]
pub struct PushRelayRateLimits {
    /// `POST /send`.
    pub send: RelayRouteRateLimit,
    /// `POST /receipts`.
    pub receipts: RelayRouteRateLimit,
}

impl PushRelayRateLimits {
    /// Creates push relay rate limits backed by a shared [`RateLimitStore`] (e.g. Valkey).
    pub fn with_rate_limit_store(store: Arc<dyn RateLimitStore>) -> Self {
        Self::with_rate_limit_store_and_prefix(store, String::new())
    }

    /// Creates push relay rate limits backed by a shared [`RateLimitStore`] with a custom key prefix.
    pub fn with_rate_limit_store_and_prefix(
        store: Arc<dyn RateLimitStore>,
        key_prefix: impl Into<String>,
    ) -> Self {
        let prefix = key_prefix.into();
        Self {
            send: RelayRouteRateLimit::with_rate_limit_store_and_prefix(
                "send",
                Arc::clone(&store),
                prefix.clone(),
            ),
            receipts: RelayRouteRateLimit::with_rate_limit_store_and_prefix(
                "receipts", store, prefix,
            ),
        }
    }
}

impl Default for PushRelayRateLimits {
    fn default() -> Self {
        Self {
            send: RelayRouteRateLimit::new("send"),
            receipts: RelayRouteRateLimit::new("receipts"),
        }
    }
}

/// The relay's routes, answering only on a server that relays for others.
pub(super) fn push_relay_routes(state: Arc<NotificationRouterState>) -> Router {
    Router::new()
        .route("/send", post(handle_send))
        .route("/receipts", post(handle_receipts))
        .method_not_allowed_fallback(handle_unknown)
        .fallback(handle_unknown)
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            only_on_a_relay_server,
        ))
        .with_state(state)
}

/// Node's `router.use` ahead of every relay route: a server that does not relay answers
/// `404` with [`PUSH_RELAY_NOT_SERVED_MESSAGE`], whatever the method or path. The App's
/// JSON parser reads a body before any router, so JSON that does not parse is refused
/// first, as it is there.
async fn only_on_a_relay_server(
    State(state): State<Arc<NotificationRouterState>>,
    request: Request,
    next: Next,
) -> Response {
    if state.push_relay_server_enabled {
        return next.run(request).await;
    }
    if is_json_body(request.headers()) {
        let request_id = request_id(request.headers());
        let headers = request.headers().clone();
        let body = Bytes::from_request(request, &()).await.unwrap_or_default();
        if let Err(refused) = express_body(&headers, &body, &request_id) {
            return refused;
        }
    }
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "message": PUSH_RELAY_NOT_SERVED_MESSAGE })),
    )
        .into_response()
}

/// A path or a method under the relay that no route of it answers, on a server that
/// relays: the App's own `404` (`addDefaultRoutes`, `Page not found - <url>`), which
/// answers GET, POST, PUT and DELETE; Express answers any other method `404` itself.
async fn handle_unknown(
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let reaches_default_route = [
        Method::GET,
        Method::HEAD,
        Method::POST,
        Method::PUT,
        Method::DELETE,
    ]
    .contains(&method);
    if !reaches_default_route {
        return StatusCode::NOT_FOUND.into_response();
    }
    error_response(
        ExceptionCode::NotFoundException,
        &format!("Page not found - {uri}"),
        &request_id(&headers),
    )
}

/// The client a request comes from, as Node's `resolveClientIp` places it, or
/// `"unknown"`, the bucket every client that cannot be placed shares.
fn client_of(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
) -> String {
    let peer_ip = peer.map(|Extension(ConnectInfo(address))| address.ip());
    state
        .client_ip_resolver
        .resolve(headers, peer_ip)
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The relay's Expo client, when it holds an access token to send with.
fn expo_with_token(state: &NotificationRouterState) -> Option<&ExpoPushClient> {
    state
        .expo_client
        .as_deref()
        .filter(|client| client.has_access_token())
}

fn rate_limited() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({ "message": RATE_LIMITED_MESSAGE })),
    )
        .into_response()
}

fn bad_data(message: &str, request_id: &str) -> Response {
    exception_answer(ExceptionCode::BadDataException, message, request_id)
}

/// Expo's push token forms (`Expo.isExpoPushToken`): `ExponentPushToken[...]`,
/// `ExpoPushToken[...]`, or the bare 8-4-4-4-12 form of letters and digits.
fn is_expo_push_token(token: &str) -> bool {
    let bracketed = (token.starts_with("ExponentPushToken[")
        || token.starts_with("ExpoPushToken["))
        && token.ends_with(']');
    let bare = token.len() == 36
        && token.bytes().enumerate().all(|(at, byte)| {
            if matches!(at, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_alphanumeric()
            }
        });
    bracketed || bare
}

/// A receipt id the relay answers its sends with, or reads back
/// (`PushNotificationService.isExpoPushReceiptId`): 1 to 128 letters, digits or dashes.
fn is_expo_push_receipt_id(id: &str) -> bool {
    (1..=128).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The relay's `sound` (`parseRelaySound`): absent is `None`, which the relay sends as
/// `"default"`; `null` asks for a silent push; a sound's name; or a critical alert's
/// `critical`, `name` and `volume`, its volume held to `0..=1`. Anything else is refused,
/// never quietly turned into a push that does not ring.
fn parse_relay_sound(raw: Option<&Value>) -> Result<Option<Value>, &'static str> {
    const TOO_LONG: &str = "Push notification sound name is too long.";
    let Some(raw) = raw else {
        return Ok(None);
    };
    let sound = match raw {
        Value::Null => return Ok(Some(Value::Null)),
        Value::String(name) if utf16_len(name) > MAX_SOUND_NAME_LENGTH => return Err(TOO_LONG),
        Value::String(_) => return Ok(Some(raw.clone())),
        Value::Object(sound) => sound,
        _ => {
            return Err(
                "Push notification sound must be a string, null, or a critical-alert object.",
            )
        }
    };
    let mut parsed = Map::new();
    if let Some(critical) = sound.get("critical") {
        if !critical.is_boolean() {
            return Err("Push notification sound 'critical' must be a boolean.");
        }
        parsed.insert("critical".to_owned(), critical.clone());
    }
    if let Some(name) = sound.get("name") {
        match name {
            Value::String(text) if utf16_len(text) > MAX_SOUND_NAME_LENGTH => return Err(TOO_LONG),
            Value::String(_) | Value::Null => {}
            _ => return Err("Push notification sound 'name' must be a string or null."),
        }
        parsed.insert("name".to_owned(), name.clone());
    }
    if let Some(volume) = sound.get("volume") {
        let Some(number) = volume.as_f64() else {
            return Err("Push notification sound 'volume' must be a number between 0 and 1.");
        };
        // Clamped rather than refused: refusing would drop the page. A volume in range
        // keeps the number it was sent as.
        let clamped = if number >= 1.0 {
            Value::from(1)
        } else if number <= 0.0 {
            Value::from(0)
        } else {
            volume.clone()
        };
        parsed.insert("volume".to_owned(), clamped);
    }
    Ok(Some(Value::Object(parsed)))
}

/// The relay's `interruptionLevel` (`parseRelayInterruptionLevel`): absent or `null` is
/// none; any other value must be one Expo takes.
fn parse_relay_interruption_level(raw: Option<&Value>) -> Result<Option<String>, String> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(level)) if ALLOWED_INTERRUPTION_LEVELS.contains(&level.as_str()) => {
            Ok(Some(level.clone()))
        }
        Some(_) => Err(format!(
            "Push notification interruptionLevel must be one of: {}.",
            ALLOWED_INTERRUPTION_LEVELS.join(", ")
        )),
    }
}

/// The relay's `categoryId` (`parseRelayCategoryId`): a category this server knows, or
/// none - an unknown one is left out rather than refused, so the page still goes out.
fn parse_relay_category_id(raw: Option<&Value>) -> Option<String> {
    raw.and_then(Value::as_str)
        .filter(|category| PUSH_NOTIFICATION_CATEGORIES.contains(category))
        .map(str::to_owned)
}

/// The receipt ids a server asks the relay about (`parseRelayReceiptIds`): 1 to
/// [`MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST`] receipt ids, each asked for once, in order.
fn parse_relay_receipt_ids(raw: Option<&Value>) -> Result<Vec<String>, String> {
    let ids = match raw {
        Some(Value::Array(ids)) if !ids.is_empty() => ids,
        _ => {
            return Err(
                "'ids' must be a list of the receipt ids the relay answered its sends with."
                    .to_owned(),
            )
        }
    };
    if ids.len() > MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST {
        return Err(format!(
            "At most {MAX_EXPO_PUSH_RECEIPT_IDS_PER_REQUEST} receipt ids can be asked for at once."
        ));
    }
    let mut unique: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(id) = id.as_str().filter(|id| is_expo_push_receipt_id(id)) else {
            return Err("Each receipt id must be a receipt id.".to_owned());
        };
        if !unique.iter().any(|seen| seen == id) {
            unique.push(id.to_owned());
        }
    }
    Ok(unique)
}

/// A title or a body as the relay reads it (`data.title || ""`): its text, nothing for
/// what JavaScript reads as false, and the JSON of anything else. Node passes a title
/// that is no text on as it is, for Expo to refuse the whole request; Expo takes this.
fn relay_text(raw: Option<&Value>) -> String {
    match raw {
        Some(Value::String(text)) => text.clone(),
        Some(value) if is_js_truthy(value) => value.to_string(),
        _ => String::new(),
    }
}

/// A relayed push's text held to what Expo takes (`PushNotificationService.fitMessage`):
/// its title, its body and the texts of its data together within `MAX_PUSH_TEXT_BYTES`,
/// less what the rest of its data takes as JSON; an address it opens is never cut. Data
/// that is no object is sent as it came.
fn fit_relay_push(title: String, body: String, data: Value) -> (String, String, Value) {
    let Value::Object(mut data) = data else {
        return (title, body, data);
    };
    let text_keys: Vec<String> = data
        .iter()
        .filter(|(_, value)| value.as_str().is_some_and(|text| !is_push_address(text)))
        .map(|(key, _)| key.clone())
        .collect();
    let mut other_data = data.clone();
    let mut texts = vec![title, body];
    for key in &text_keys {
        let text = other_data
            .insert(key.clone(), json!(""))
            .unwrap_or_default();
        texts.push(text.as_str().unwrap_or_default().to_owned());
    }
    let budget = MAX_PUSH_TEXT_BYTES.saturating_sub(Value::Object(other_data).to_string().len());
    let mut fitted = fit_push_texts(&texts, budget).into_iter();
    let title = fitted.next().unwrap_or_default();
    let body = fitted.next().unwrap_or_default();
    for (key, text) in text_keys.into_iter().zip(fitted) {
        data.insert(key, Value::String(text));
    }
    (title, body, Value::Object(data))
}

/// `message` with the push token `to` written in it, and every other push token, taken
/// out (`withoutAnyPushToken(withoutPushToken(message, to))`).
fn without_push_tokens(message: &str, to: &str) -> String {
    scrub_expo_push_tokens(&message.replace(to, PUSH_TOKEN_MARKER))
}

/// The answer to a push Expo gave `ticket` for (`POST /send`): `{ success, receiptId }`
/// for a push it took, `410` with Expo's code for a device that is gone, and `422` with
/// Expo's code and words, the token taken out, for every other refusal.
fn ticket_answer(ticket: &Value, to: &str) -> Response {
    if ticket.get("status").and_then(Value::as_str) == Some("error") {
        let expo_message = without_push_tokens(
            ticket
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            to,
        );
        tracing::error!("Push relay: Expo push notification error: {expo_message}");
        let code = ticket
            .pointer("/details/error")
            .and_then(Value::as_str)
            .filter(|code| !code.is_empty());
        if code == Some(EXPO_DEVICE_NOT_REGISTERED) {
            return (
                StatusCode::GONE,
                Json(json!({
                    "message": EXPO_DEVICE_NOT_REGISTERED_EXPLANATION,
                    "details": { "error": EXPO_DEVICE_NOT_REGISTERED },
                })),
            )
                .into_response();
        }
        let details = code.map_or_else(|| json!({}), |code| json!({ "error": code }));
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "message": expo_message, "details": details })),
        )
            .into_response();
    }
    let receipt_id = ticket
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| is_expo_push_receipt_id(id))
        .filter(|_| ticket.get("status").and_then(Value::as_str) == Some("ok"));
    let answer = match receipt_id {
        Some(id) => json!({ "success": true, "receiptId": id }),
        None => json!({ "success": true }),
    };
    (StatusCode::OK, Json(answer)).into_response()
}

/// `POST /send`: one page, sent with this server's Expo credentials.
async fn handle_send(
    State(state): State<Arc<NotificationRouterState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = request_id(&headers);
    let body = match express_body(&headers, &raw, &request_id) {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    let client = client_of(&state, &headers, peer);
    if state
        .push_relay_rate_limits
        .send
        .is_refused_async(&client)
        .await
    {
        return rate_limited();
    }
    let Some(expo) = expo_with_token(&state) else {
        return bad_data(NOT_CONFIGURED_MESSAGE, &request_id);
    };
    let Some(to) = body
        .get("to")
        .and_then(Value::as_str)
        .filter(|to| is_expo_push_token(to))
    else {
        return bad_data(
            "Invalid or missing push token. Must be a valid Expo push token.",
            &request_id,
        );
    };
    let (title, message_body) = (body.get("title"), body.get("body"));
    if !title.is_some_and(is_js_truthy) && !message_body.is_some_and(is_js_truthy) {
        return bad_data(
            "At least one of 'title' or 'body' must be provided.",
            &request_id,
        );
    }
    let sound = match parse_relay_sound(body.get("sound")) {
        Ok(sound) => sound.unwrap_or_else(|| json!("default")),
        Err(refusal) => return bad_data(refusal, &request_id),
    };
    let interruption_level = match parse_relay_interruption_level(body.get("interruptionLevel")) {
        Ok(level) => level,
        Err(refusal) => return bad_data(&refusal, &request_id),
    };
    let category_id = parse_relay_category_id(body.get("categoryId"));
    let truthy_or = |name: &str, default: &str| {
        body.get(name)
            .filter(|value| is_js_truthy(value))
            .cloned()
            .unwrap_or_else(|| json!(default))
    };
    let data = body
        .get("data")
        .filter(|data| is_js_truthy(data))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let (title, message_body, data) =
        fit_relay_push(relay_text(title), relay_text(message_body), data);
    let mut message = json!({
        "to": to,
        "title": title,
        "body": message_body,
        "data": data,
        "sound": sound,
        "priority": truthy_or("priority", "high"),
        "channelId": truthy_or("channelId", "default"),
    });
    if let Some(level) = interruption_level {
        message["interruptionLevel"] = json!(level);
    }
    if let Some(category) = category_id {
        message["categoryId"] = json!(category);
    }
    let sent = tokio::time::timeout(
        state.expo_send_timeout,
        expo.send_relay_push(&message, &state.expo_rate_limit_waits),
    )
    .await;
    match sent {
        Ok(Ok(ticket)) => ticket_answer(&ticket, to),
        Ok(Err(error)) => {
            tracing::error!("Push relay: Expo did not take the push: {error}");
            unexplained_answer(&request_id)
        }
        Err(_) => {
            let seconds = state.expo_send_timeout.as_secs();
            tracing::error!("Push relay: Expo did not answer the push within {seconds} seconds.");
            unexplained_answer(&request_id)
        }
    }
}

/// A receipt as the relay answers it (`getRelayPushReceipts`): `ok`, or `error` with
/// Expo's words, every push token taken out, and its code when it names one. Anything
/// else is no receipt, and is left out.
fn relay_receipt(receipt: &Value) -> Option<Value> {
    match receipt.get("status").and_then(Value::as_str) {
        Some("ok") => Some(json!({ "status": "ok" })),
        Some("error") => {
            let message = receipt
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut answer = json!({
                "status": "error",
                "message": scrub_expo_push_tokens(message),
            });
            if let Some(code) = receipt
                .get("details")
                .filter(|details| details.is_object())
                .and_then(|details| details.get("error"))
                .and_then(Value::as_str)
                .filter(|code| !code.is_empty())
            {
                answer["details"] = json!({ "error": code });
            }
            Some(answer)
        }
        _ => None,
    }
}

/// `POST /receipts`: whether the pushes a server relayed were delivered, read from Expo
/// with this server's access token. The relay keeps nothing of what it sends.
async fn handle_receipts(
    State(state): State<Arc<NotificationRouterState>>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = request_id(&headers);
    let body = match express_body(&headers, &raw, &request_id) {
        Ok(body) => body,
        Err(refused) => return refused,
    };
    let client = client_of(&state, &headers, peer);
    if state
        .push_relay_rate_limits
        .receipts
        .is_refused_async(&client)
        .await
    {
        return rate_limited();
    }
    let Some(expo) = expo_with_token(&state) else {
        return bad_data(NOT_CONFIGURED_MESSAGE, &request_id);
    };
    let ids = match parse_relay_receipt_ids(body.get("ids")) {
        Ok(ids) => ids,
        Err(refusal) => return bad_data(&refusal, &request_id),
    };
    let fetched =
        tokio::time::timeout(state.expo_receipts_timeout, expo.fetch_receipts(&ids)).await;
    let receipts = match fetched {
        Ok(Ok(receipts)) => receipts,
        Ok(Err(error)) => {
            tracing::error!("Push relay: Expo's receipts could not be read: {error}");
            return unexplained_answer(&request_id);
        }
        Err(_) => {
            let error = format!(
                "Expo did not answer for {} receipt(s) within {} seconds.",
                ids.len(),
                state.expo_receipts_timeout.as_secs()
            );
            tracing::error!("Push relay: {error}");
            return unexplained_answer(&request_id);
        }
    };
    let mut answer = Map::new();
    for id in ids {
        if let Some(receipt) = receipts.get(&id).and_then(relay_receipt) {
            answer.insert(id, receipt);
        }
    }
    (StatusCode::OK, Json(json!({ "receipts": answer }))).into_response()
}
