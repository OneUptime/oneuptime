//! `/api/admin/log-level` (#12835, `App/API/AdminLogLevel.ts` &
//! `Common/Server/Utils/RaisedLogLevelStore.ts`):
//! master-admin dynamic tracing log level inspection, temporary level raises,
//! and early cancellation, kept in Valkey (when configured) for every process
//! of the service raised and applied to this process's own logs through
//! `ou_runtime`'s log level switch ([`DynamicLogLevelController`]). A raise the
//! cache cannot keep is refused, not claimed.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use ou_cache::{CacheBackend, CacheError};
use ou_runtime::log_level;
pub use ou_runtime::log_level::{LogLevelSwitch, RaiseApplied, RaisedLogLevel};
use ou_wire::ExceptionCode;
use parking_lot::RwLock;
use serde_json::{json, Value};
use tracing::level_filters::LevelFilter;

use crate::answers::{exception_answer, express_body, request_id, unexplained_answer};
use crate::master_admin_auth::MasterAdminPrincipal;
use crate::AdminState;

/// Maximum duration a raised log level may hold (4 hours, matching Node's `MAX_RAISED_LOG_LEVEL_MINUTES`).
pub const MAX_RAISED_LOG_LEVEL_MINUTES: u64 = 240;

/// Supported services matching Node's `RAISED_LOG_LEVEL_SERVICES`.
pub const RAISED_LOG_LEVEL_SERVICES: &[&str] = &log_level::RAISED_LOG_LEVEL_SERVICES;

/// The levels a service may be raised to, as Node's `RAISED_LOG_LEVEL_NAMES` lists them:
/// a raise to any other would be stored and then read by no process as one.
pub const VALID_LOG_LEVELS: &[&str] = &log_level::RAISED_LOG_LEVEL_NAMES;

/// Converts a canonical level string (`"DEBUG"`, `"INFO"`, etc.) into a [`LevelFilter`].
pub fn parse_level_filter(level: &str) -> Option<LevelFilter> {
    log_level::level_of(level)
}

/// Formats a [`LevelFilter`] into its canonical uppercase string.
pub fn level_filter_name(filter: LevelFilter) -> &'static str {
    log_level::level_name(filter)
}

/// Whose logs follow the raises a controller applies.
#[derive(Debug, Clone)]
pub enum RaisedLogsOf {
    /// This process's, through the switch `ou_runtime::init_tracing_on` set them up with
    /// (`ou_runtime::log_level::log_level_switch`): none where they were set up otherwise.
    ThisProcess,
    /// The logs filtered through `switch`: a test's.
    Switch(LogLevelSwitch),
}

impl RaisedLogsOf {
    fn switch(&self) -> Option<&LogLevelSwitch> {
        match self {
            Self::ThisProcess => log_level::log_level_switch(),
            Self::Switch(switch) => Some(switch),
        }
    }
}

/// The raises of a process (Node's `RaisedLogLevelStore`): sets and ends them in the
/// cache every replica reads (`log-level-<service>`), reads them back every 10 seconds
/// ([`Self::refresh_every`]), and logs at the one for the process's own services.
pub struct DynamicLogLevelController {
    base_level: String,
    services: Vec<&'static str>,
    logs: RaisedLogsOf,
    known: RwLock<BTreeMap<String, RaisedLogLevel>>,
    key_prefix: String,
}

impl std::fmt::Debug for DynamicLogLevelController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DynamicLogLevelController")
            .field("base_level", &self.base_level)
            .field("services", &self.services)
            .field("logs", &self.logs)
            .field("key_prefix", &self.key_prefix)
            .finish()
    }
}

impl Default for DynamicLogLevelController {
    fn default() -> Self {
        Self::new("INFO", vec!["app"], RaisedLogsOf::ThisProcess)
    }
}

impl DynamicLogLevelController {
    /// The raises of a process configured at `base_level` (`LOG_LEVEL`) that is
    /// `services` (`ou_runtime::log_level::services_of`), applied to `logs`.
    pub fn new(
        base_level: impl Into<String>,
        services: Vec<&'static str>,
        logs: RaisedLogsOf,
    ) -> Self {
        let filter = parse_level_filter(&base_level.into()).unwrap_or(LevelFilter::INFO);
        Self {
            base_level: level_filter_name(filter).to_string(),
            services,
            logs,
            known: RwLock::new(BTreeMap::new()),
            key_prefix: log_level::RAISED_LOG_LEVEL_KEY_PREFIX.to_string(),
        }
    }

    /// Sets a custom Valkey key prefix (useful for isolated tests on shared Valkey).
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.key_prefix = prefix.into();
        self
    }

    /// Returns the configured base log level name.
    pub fn base_level(&self) -> String {
        self.base_level.clone()
    }

    /// The kinds of service this process is.
    pub fn services(&self) -> &[&'static str] {
        &self.services
    }

    /// Returns the level this process's OneUptime lines are let through at: a raise's
    /// while one holds and its logs follow it, else `LOG_LEVEL`'s.
    pub fn current_filter(&self) -> LevelFilter {
        match self.logs.switch() {
            Some(switch) => switch.current_level(),
            None => parse_level_filter(&self.base_level).unwrap_or(LevelFilter::INFO),
        }
    }

    /// Returns the current effective log level name.
    pub fn current_level_name(&self) -> &'static str {
        level_filter_name(self.current_filter())
    }

    /// `service`'s raise as this process read it last, while it holds (Node's `getRaise`).
    pub fn known(&self, service: &str) -> Option<RaisedLogLevel> {
        self.known
            .read()
            .get(service)
            .filter(|raise| raise.is_active(Utc::now()))
            .cloned()
    }

    /// What the server's start-up report says of it: whether its raises are applied to
    /// this process's own logs, and whether this process's logs can follow them.
    pub fn wiring(&self) -> Vec<(&'static str, bool)> {
        vec![
            (
                "applies_raises_to_this_process",
                matches!(self.logs, RaisedLogsOf::ThisProcess),
            ),
            ("logs_follow_raises", self.logs.switch().is_some()),
        ]
    }

    fn cache_key(&self, service: &str) -> String {
        format!("{}{service}", self.key_prefix)
    }

    /// A stored raise of `service`, or `None`: one that is not, or another service's.
    fn parse(raw: &str, service: &str) -> Option<RaisedLogLevel> {
        let value = serde_json::from_str::<Value>(raw).ok()?;
        RaisedLogLevel::parse(&value).filter(|raise| raise.service == service)
    }

    /// Every raise that holds now, read from `cache` (Node's `readAll`).
    ///
    /// # Errors
    ///
    /// When the cache cannot be read.
    pub async fn read_all(
        &self,
        cache: Option<&Arc<dyn CacheBackend>>,
    ) -> Result<Vec<RaisedLogLevel>, CacheError> {
        let now = Utc::now();
        let Some(cache) = cache else {
            return Ok(self
                .known
                .read()
                .values()
                .filter(|raise| raise.is_active(now))
                .cloned()
                .collect());
        };
        let mut raises = Vec::new();
        for service in RAISED_LOG_LEVEL_SERVICES {
            if let Some(raise) = cache
                .get(&self.cache_key(service))
                .await?
                .and_then(|raw| Self::parse(&raw, service))
                .filter(|raise| raise.is_active(now))
            {
                raises.push(raise);
            }
        }
        Ok(raises)
    }

    /// Reads the raises again and logs at the one for this process's services (Node's
    /// `refresh`): when the cache cannot be read, those read last stay, each to its end.
    pub async fn refresh(&self, cache: Option<&Arc<dyn CacheBackend>>) -> RaiseApplied {
        match self.read_all(cache).await {
            Ok(raises) => {
                *self.known.write() = raises
                    .into_iter()
                    .map(|raise| (raise.service.clone(), raise))
                    .collect();
            }
            Err(error) => {
                tracing::debug!(%error, "Could not read the raised log levels from Valkey.");
            }
        }
        self.apply()
    }

    /// Refreshes the raises every [`log_level::RAISED_LOG_LEVEL_REFRESH`], from now on
    /// (Node's `RaisedLogLevelStore.start`): what a process that serves runs while it lives.
    pub async fn refresh_every(self: Arc<Self>, cache: Option<Arc<dyn CacheBackend>>) {
        let mut ticks = tokio::time::interval(log_level::RAISED_LOG_LEVEL_REFRESH);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticks.tick().await;
            self.refresh(cache.as_ref()).await;
        }
    }

    /// Logs at the raise for this process's services, if one holds (Node's `apply`).
    pub fn apply(&self) -> RaiseApplied {
        let raises: Vec<RaisedLogLevel> = self.known.read().values().cloned().collect();
        let raise = log_level::raise_for(&raises, &self.services, Utc::now());
        match self.logs.switch() {
            Some(switch) => switch.apply(raise.as_ref()),
            None => RaiseApplied::NotSwitchable,
        }
    }

    /// Raises `service`'s level to `level` for `minutes` (Node's `raise`): kept in the
    /// cache for that long, applied here at once, and in every other process within 10
    /// seconds, a probe's or a Runner's at its next check-in.
    ///
    /// # Errors
    ///
    /// When the cache cannot keep it: then no process is raised.
    pub async fn raise(
        &self,
        service: &str,
        level: &str,
        minutes: u64,
        raised_by_user_id: Option<String>,
        cache: Option<&Arc<dyn CacheBackend>>,
    ) -> Result<RaisedLogLevel, CacheError> {
        let minutes = minutes.min(MAX_RAISED_LOG_LEVEL_MINUTES);
        let raise = RaisedLogLevel::new(
            service,
            &level.to_ascii_uppercase(),
            Utc::now(),
            i64::try_from(minutes).unwrap_or(60),
            raised_by_user_id,
        );
        if let Some(cache) = cache {
            let stored = serde_json::to_string(&raise)
                .map_err(|error| CacheError::Backend(error.to_string()))?;
            let lasts = Duration::from_secs(minutes.saturating_mul(60).max(60));
            cache.set(&self.cache_key(service), stored, lasts).await?;
        }
        self.known
            .write()
            .insert(service.to_string(), raise.clone());
        self.apply();
        Ok(raise)
    }

    /// Ends `service`'s raise now, before its time is up (Node's `end`): the raise that
    /// held, or `None` when none did.
    ///
    /// # Errors
    ///
    /// When the cache cannot be read or changed.
    pub async fn end(
        &self,
        service: &str,
        cache: Option<&Arc<dyn CacheBackend>>,
    ) -> Result<Option<RaisedLogLevel>, CacheError> {
        let mut ended = self.known.write().remove(service);
        if let Some(cache) = cache {
            let key = self.cache_key(service);
            let stored = cache.get(&key).await?;
            cache.delete(&key).await?;
            ended = stored.and_then(|raw| Self::parse(&raw, service));
        }
        self.apply();
        Ok(ended.filter(|raise| raise.is_active(Utc::now())))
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
pub(crate) async fn handle_get(State(state): State<AdminState>, headers: HeaderMap) -> Response {
    let controller = state.log_level();
    let raises = match controller.read_all(state.cache_backend()).await {
        Ok(raises) => raises,
        Err(error) => {
            tracing::error!(%error, "Could not read the raised log levels.");
            return unexplained_answer(&request_id(&headers));
        }
    };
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
    let raise = match controller
        .raise(
            service,
            &level_upper,
            minutes,
            principal.user_id,
            state.cache_backend(),
        )
        .await
    {
        Ok(raise) => raise,
        Err(error) => {
            tracing::error!(%error, service, "Could not raise the log level: the cache did not keep it.");
            return unexplained_answer(&req_id);
        }
    };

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
    let ended = match controller.end(service, state.cache_backend()).await {
        Ok(ended) => ended,
        Err(error) => {
            tracing::error!(%error, service, "Could not end the raised log level.");
            return unexplained_answer(&req_id);
        }
    };

    json_ok_no_store(json!({
        "ended": ended,
        "currentLevel": controller.current_level_name(),
    }))
}
