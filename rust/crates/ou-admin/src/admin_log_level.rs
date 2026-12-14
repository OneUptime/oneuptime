//! `/api/admin/log-level` (#12835, `App/API/AdminLogLevel.ts` &
//! `Common/Server/Utils/RaisedLogLevelStore.ts`):
//! master-admin dynamic tracing log level inspection, temporary level raises,
//! and early cancellation backed by Valkey (when configured) and an atomic
//! in-process [`DynamicLogLevelController`].

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_wire::ExceptionCode;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::level_filters::LevelFilter;

use crate::answers::{exception_answer, express_body, request_id};
use crate::master_admin_auth::MasterAdminPrincipal;
use crate::AdminState;

/// Maximum duration a raised log level may hold (4 hours, matching Node's `MAX_RAISED_LOG_LEVEL_MINUTES`).
pub const MAX_RAISED_LOG_LEVEL_MINUTES: u64 = 240;

/// Supported services matching Node's `RAISED_LOG_LEVEL_SERVICES`.
pub const RAISED_LOG_LEVEL_SERVICES: &[&str] =
    &["app", "worker", "telemetry-writer", "probe", "runner"];

/// Supported raised log level names matching Node's `RAISED_LOG_LEVEL_NAMES` + tracing levels.
pub const VALID_LOG_LEVELS: &[&str] = &["TRACE", "DEBUG", "INFO", "WARN", "ERROR"];

/// Callback invoked whenever the process's effective tracing [`LevelFilter`] changes
/// (e.g. wired to a `tracing_subscriber::reload::Handle`).
pub type LogLevelReloadCallback = Arc<dyn Fn(LevelFilter) + Send + Sync>;

/// A single active log-level raise matching Node's `RaisedLogLevel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RaisedLogLevel {
    /// Service kind (`"app"`, `"worker"`, `"telemetry-writer"`, `"probe"`, `"runner"`).
    pub service: String,
    /// Target level (`"DEBUG"`, `"INFO"`, `"WARN"`, `"ERROR"`, `"TRACE"`).
    pub level: String,
    /// ISO-8601 UTC timestamp when the raise began.
    pub raised_at: String,
    /// ISO-8601 UTC timestamp when the raise expires automatically.
    pub until: String,
    /// Master admin user ID who created the raise, when known.
    pub raised_by_user_id: Option<String>,
}

impl RaisedLogLevel {
    /// Returns `true` if `self.until` is still in the future at `now`.
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        DateTime::parse_from_rfc3339(&self.until)
            .map(|dt| dt.with_timezone(&Utc) > now)
            .unwrap_or(false)
    }
}

/// Converts a canonical level string (`"DEBUG"`, `"INFO"`, etc.) into a [`LevelFilter`].
pub fn parse_level_filter(level: &str) -> Option<LevelFilter> {
    match level.trim().to_ascii_uppercase().as_str() {
        "TRACE" => Some(LevelFilter::TRACE),
        "DEBUG" => Some(LevelFilter::DEBUG),
        "INFO" => Some(LevelFilter::INFO),
        "WARN" | "WARNING" => Some(LevelFilter::WARN),
        "ERROR" => Some(LevelFilter::ERROR),
        "OFF" => Some(LevelFilter::OFF),
        _ => None,
    }
}

/// Formats a [`LevelFilter`] into its canonical uppercase string.
pub fn level_filter_name(filter: LevelFilter) -> &'static str {
    if filter == LevelFilter::TRACE {
        "TRACE"
    } else if filter == LevelFilter::DEBUG {
        "DEBUG"
    } else if filter == LevelFilter::INFO {
        "INFO"
    } else if filter == LevelFilter::WARN {
        "WARN"
    } else if filter == LevelFilter::ERROR {
        "ERROR"
    } else {
        "OFF"
    }
}

fn level_verbosity(level: &str) -> u8 {
    match level.trim().to_ascii_uppercase().as_str() {
        "OFF" => 0,
        "ERROR" => 1,
        "WARN" | "WARNING" => 2,
        "INFO" => 3,
        "DEBUG" => 4,
        "TRACE" => 5,
        _ => 3,
    }
}

/// Thread-safe controller managing the current process's dynamic tracing log level
/// and active per-service raises (mirrored to Valkey when attached).
pub struct DynamicLogLevelController {
    base_level: RwLock<String>,
    current_level: RwLock<LevelFilter>,
    raises: RwLock<BTreeMap<String, RaisedLogLevel>>,
    key_prefix: String,
    reload_callback: Option<LogLevelReloadCallback>,
}

impl std::fmt::Debug for DynamicLogLevelController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DynamicLogLevelController")
            .field("base_level", &*self.base_level.read())
            .field("current_level", &*self.current_level.read())
            .field("key_prefix", &self.key_prefix)
            .field("has_reload_callback", &self.reload_callback.is_some())
            .finish()
    }
}

impl Default for DynamicLogLevelController {
    fn default() -> Self {
        Self::new("INFO")
    }
}

impl DynamicLogLevelController {
    /// Creates a controller starting at `base_level` (e.g. `"INFO"`).
    pub fn new(base_level: impl Into<String>) -> Self {
        let raw = base_level.into().trim().to_ascii_uppercase();
        let filter = parse_level_filter(&raw).unwrap_or(LevelFilter::INFO);
        let canonical = level_filter_name(filter).to_string();
        Self {
            base_level: RwLock::new(canonical),
            current_level: RwLock::new(filter),
            raises: RwLock::new(BTreeMap::new()),
            key_prefix: "log-level-".to_string(),
            reload_callback: None,
        }
    }

    /// Sets a custom Valkey key prefix (useful for isolated tests on shared Valkey).
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.key_prefix = prefix.into();
        self
    }

    /// Registers a reload hook invoked whenever the effective tracing [`LevelFilter`] changes.
    pub fn with_reload_callback(mut self, cb: LogLevelReloadCallback) -> Self {
        self.reload_callback = Some(cb);
        self
    }

    /// Returns the configured base log level name.
    pub fn base_level(&self) -> String {
        self.base_level.read().clone()
    }

    /// Returns the current effective tracing [`LevelFilter`].
    pub fn current_filter(&self) -> LevelFilter {
        *self.current_level.read()
    }

    /// Returns the current effective log level name.
    pub fn current_level_name(&self) -> &'static str {
        level_filter_name(self.current_filter())
    }

    fn cache_key(&self, service: &str) -> String {
        format!("{}{service}", self.key_prefix)
    }

    fn recompute_effective_level(&self, now: DateTime<Utc>) {
        let base = self.base_level.read().clone();
        let mut best_name = base.clone();
        let mut best_rank = level_verbosity(&base);

        // If base is OFF, Node keeps OFF; otherwise any active `"app"` raise that is
        // at least as verbose applies (or replaces when explicitly set).
        if best_rank > 0 {
            if let Some(app_raise) = self.raises.read().get("app") {
                if app_raise.is_active(now) {
                    best_name = app_raise.level.clone();
                    best_rank = level_verbosity(&best_name);
                }
            }
        }
        let _ = best_rank;
        let next = parse_level_filter(&best_name).unwrap_or(LevelFilter::INFO);
        let prev = {
            let mut guard = self.current_level.write();
            let old = *guard;
            *guard = next;
            old
        };
        if prev != next {
            if let Some(ref cb) = self.reload_callback {
                cb(next);
            }
        }
    }

    /// Reads all active raises from Valkey (if provided) and local memory, pruning expired entries.
    pub async fn read_all(&self, cache: Option<&Arc<dyn CacheBackend>>) -> Vec<RaisedLogLevel> {
        let now = Utc::now();
        if let Some(backend) = cache {
            for &service in RAISED_LOG_LEVEL_SERVICES {
                if let Ok(Some(raw)) = backend.get(&self.cache_key(service)).await {
                    if let Ok(raise) = serde_json::from_str::<RaisedLogLevel>(&raw) {
                        if raise.is_active(now) {
                            self.raises.write().insert(service.to_string(), raise);
                        } else {
                            self.raises.write().remove(service);
                        }
                    }
                }
            }
        }

        let mut guard = self.raises.write();
        guard.retain(|_, r| r.is_active(now));
        let list: Vec<RaisedLogLevel> = guard.values().cloned().collect();
        drop(guard);
        self.recompute_effective_level(now);
        list
    }

    /// Applies and persists a raised log level for `service`.
    pub async fn raise(
        &self,
        service: &str,
        level: &str,
        minutes: u64,
        raised_by_user_id: Option<String>,
        cache: Option<&Arc<dyn CacheBackend>>,
    ) -> RaisedLogLevel {
        let now = Utc::now();
        let until = now + ChronoDuration::minutes(i64::try_from(minutes).unwrap_or(60));
        let raise = RaisedLogLevel {
            service: service.to_string(),
            level: level.to_ascii_uppercase(),
            raised_at: now.to_rfc3339(),
            until: until.to_rfc3339(),
            raised_by_user_id,
        };

        self.raises
            .write()
            .insert(service.to_string(), raise.clone());
        self.recompute_effective_level(now);

        if let Some(backend) = cache {
            if let Ok(serialized) = serde_json::to_string(&raise) {
                let ttl = Duration::from_secs(minutes.saturating_mul(60).max(60));
                let _ = backend.set(&self.cache_key(service), serialized, ttl).await;
            }
        }

        raise
    }

    /// Ends any active raise for `service` immediately.
    pub async fn end(
        &self,
        service: &str,
        cache: Option<&Arc<dyn CacheBackend>>,
    ) -> Option<RaisedLogLevel> {
        let now = Utc::now();
        let mut ended = self.raises.write().remove(service);
        if let Some(backend) = cache {
            let key = self.cache_key(service);
            if ended.is_none() {
                if let Ok(Some(raw)) = backend.get(&key).await {
                    ended = serde_json::from_str::<RaisedLogLevel>(&raw).ok();
                }
            }
            let _ = backend.delete(&key).await;
        }
        self.recompute_effective_level(now);
        ended
    }
}

fn json_ok_no_store(value: Value) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    (StatusCode::OK, headers, value.to_string()).into_response()
}

/// `GET /api/admin/log-level`.
pub(crate) async fn handle_get(State(state): State<AdminState>) -> Response {
    let controller = state.log_level();
    let raises = controller.read_all(state.cache_backend()).await;
    json_ok_no_store(json!({
        "currentLevel": controller.current_level_name(),
        "baseLevel": controller.base_level(),
        "raises": raises,
    }))
}

/// `POST /api/admin/log-level`.
pub(crate) async fn handle_post(
    State(state): State<AdminState>,
    Extension(principal): Extension<MasterAdminPrincipal>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let req_id = request_id(&headers);
    let body = match express_body(&headers, &raw_body, &req_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let service = match body.get("service") {
        None | Some(Value::Null) => "app",
        Some(Value::String(s)) if RAISED_LOG_LEVEL_SERVICES.contains(&s.as_str()) => s.as_str(),
        _ => {
            return exception_answer(
                ExceptionCode::BadDataException,
                &format!(
                    "Choose which services to raise the log level of: one of {}.",
                    RAISED_LOG_LEVEL_SERVICES.join(", ")
                ),
                &req_id,
            );
        }
    };

    let Some(level_raw) = body.get("level").and_then(Value::as_str) else {
        return exception_answer(
            ExceptionCode::BadDataException,
            "Choose the level to raise the log level to: DEBUG, INFO or WARN.",
            &req_id,
        );
    };
    let level_upper = level_raw.trim().to_ascii_uppercase();
    if !VALID_LOG_LEVELS.contains(&level_upper.as_str()) {
        return exception_answer(
            ExceptionCode::BadDataException,
            "Choose the level to raise the log level to: DEBUG, INFO or WARN.",
            &req_id,
        );
    }

    let minutes = match body.get("minutes") {
        None | Some(Value::Null) => 60u64,
        Some(Value::Number(n)) => match n.as_u64() {
            Some(m) if (1..=MAX_RAISED_LOG_LEVEL_MINUTES).contains(&m) => m,
            _ => {
                return exception_answer(
                    ExceptionCode::BadDataException,
                    &format!(
                        "Choose how long the log level stays raised: from 1 to {MAX_RAISED_LOG_LEVEL_MINUTES} minutes."
                    ),
                    &req_id,
                );
            }
        },
        _ => {
            return exception_answer(
                ExceptionCode::BadDataException,
                &format!(
                    "Choose how long the log level stays raised: from 1 to {MAX_RAISED_LOG_LEVEL_MINUTES} minutes."
                ),
                &req_id,
            );
        }
    };

    let controller = state.log_level();
    let raise = controller
        .raise(
            service,
            &level_upper,
            minutes,
            principal.user_id,
            state.cache_backend(),
        )
        .await;

    tracing::info!(
        service = %raise.service,
        level = %raise.level,
        until = %raise.until,
        "Admin raised diagnostic log level"
    );

    json_ok_no_store(json!({
        "raise": raise,
        "currentLevel": controller.current_level_name(),
    }))
}

/// `POST /api/admin/log-level/end`.
pub(crate) async fn handle_post_end(
    State(state): State<AdminState>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let req_id = request_id(&headers);
    let body = match express_body(&headers, &raw_body, &req_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let service = match body.get("service") {
        None | Some(Value::Null) => "app",
        Some(Value::String(s)) if RAISED_LOG_LEVEL_SERVICES.contains(&s.as_str()) => s.as_str(),
        _ => {
            return exception_answer(
                ExceptionCode::BadDataException,
                &format!(
                    "Choose which services to end the raised log level of: one of {}.",
                    RAISED_LOG_LEVEL_SERVICES.join(", ")
                ),
                &req_id,
            );
        }
    };

    let controller = state.log_level();
    let ended = controller.end(service, state.cache_backend()).await;

    json_ok_no_store(json!({
        "ended": ended,
        "currentLevel": controller.current_level_name(),
    }))
}
