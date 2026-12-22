//! Telemetry ingestion budgets today (#14411): how many bytes of each signal
//! a project - each of its ingestion keys, teams and labels with a budget of
//! their own, and all its signals together - may send in the budget day and
//! how fast, where each limit comes from, and how much of it the day has
//! used, from the counters the ingest gate keeps in Valkey. A port of Node's
//! `TelemetryIngestionBudgetAPI` and `TelemetryIngestionBudgetStatusReader`,
//! and of the parts of `Types/Telemetry/TelemetryIngestionBudget`,
//! `TelemetryIngestionBudgetSettings` and `Types/Telemetry/TelemetryIngestRefusal`
//! they read with:
//!
//! - `GET /telemetry-ingestion-budget/project`: the caller's project, for the
//!   Usage page and the telemetry explorers;
//! - `GET /telemetry-ingestion-budget/admin/projects/:projectId`: any
//!   project's, for the instance admin.
//!
//! Both also tell what the telemetry queue refused of each signal in the
//! past day (#11440). A figure the counters could not be read for is null,
//! never 0.

use crate::state::CoreDomainState;
use crate::telemetry_usage::{caller_project, can_read_project_telemetry_usage, js_number};
use crate::{assert_credentials_present, assert_master_admin, authenticate, DomainError};
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use fred::interfaces::ClientLike;
use fred::prelude::Error as FredError;
use fred::types::{ClusterHash, CustomCommand};
use ou_base_api::session_token::is_uuid_text;
use ou_cache::ValkeyCacheBackend;
use ou_config::js;
use ou_telemetry::{
    budget_day_key, compute_budget_day, BUDGET_TOTAL_SIGNAL_SLUG, GLOBAL_CONFIG_ID,
};
use ou_tz::Tz;
use ou_wire::pagination::LIMIT_MAX;
use serde_json::{Map, Value};
use sqlx::Row as _;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The caller's project's status, under `/api`
/// (`TELEMETRY_INGESTION_BUDGET_PROJECT_ROUTE`).
pub const TELEMETRY_INGESTION_BUDGET_PROJECT_ROUTE: &str = "/telemetry-ingestion-budget/project";

/// Any project's, then `/<projectId>`, for the instance admin
/// (`TELEMETRY_INGESTION_BUDGET_ADMIN_PROJECTS_ROUTE`).
pub const TELEMETRY_INGESTION_BUDGET_ADMIN_PROJECTS_ROUTE: &str =
    "/telemetry-ingestion-budget/admin/projects";

/// What a caller who reads neither the project's telemetry nor its billing
/// is told (`TELEMETRY_INGESTION_BUDGET_READ_REFUSAL`).
pub const TELEMETRY_INGESTION_BUDGET_READ_REFUSAL: &str = "You need a role that reads this project's telemetry across the whole project (Project Owner, Project Admin, Project Member, Viewer or a Telemetry role), or a billing role, to see its ingestion budgets.";

/// GiB, as the Usage page measures usage against it.
const BYTES_PER_GB: f64 = 1024.0 * 1024.0 * 1024.0;
/// MiB.
const BYTES_PER_MB: f64 = 1024.0 * 1024.0;

const DEFAULT_RESET_TIME: &str = "00:00";
const DEFAULT_TIMEZONE: &str = "UTC";
const DEFAULT_WARNING_PERCENT: f64 = 80.0;
const MIN_WARNING_PERCENT: f64 = 1.0;
const MAX_WARNING_PERCENT: f64 = 99.0;

/// How far back the status looks for what the queue refused: a day
/// (`TELEMETRY_INGESTION_QUEUE_REFUSAL_LOOKBACK_MS`).
const QUEUE_REFUSAL_LOOKBACK_MS: i64 = 24 * 60 * 60 * 1000;

/// A refusal later than this after the one before begins a new stretch
/// (`TELEMETRY_INGEST_REFUSAL_STRETCH_GAP_MS`).
const REFUSAL_STRETCH_GAP_MS: i64 = 15 * 60 * 1000;

/// The fields of a day hash, in the order they are read (`DAY_FIELDS`).
const DAY_FIELDS: [&str; 8] = [
    "used",
    "dropped",
    "droppedRequests",
    "throttledRequests",
    "warnedAt",
    "exhaustedAt",
    "warningNoticeAt",
    "exhaustedNoticeAt",
];

/// One day hash's fields, as `HMGET` reads them (the server's commands on
/// hashes are reached through scripts, as the rest of its Valkey reads are).
const HMGET_LUA: &str = "return redis.call('HMGET', KEYS[1], unpack(ARGV))";

/// How many day hashes one pipeline reads (`DAY_COUNTERS_PIPELINE_CHUNK`).
const DAY_COUNTERS_PIPELINE_CHUNK: usize = 500;

/// How long a pipeline of day hashes may take before the counters are
/// told as unread.
const DAY_COUNTERS_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether this server's ingest keeps the day counters of team and label
/// budgets. It does not yet (#14525: ingest does not read those budgets),
/// so their usage is told as unknown - never as the 0 an uncounted hash
/// would read as - until it does.
const TEAM_LABEL_COUNTERS_KEPT: bool = false;

/// The routes, merged under `/api`.
pub fn routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route(
            TELEMETRY_INGESTION_BUDGET_PROJECT_ROUTE,
            get(get_project_status),
        )
        .route(
            "/telemetry-ingestion-budget/admin/projects/{projectId}",
            get(get_admin_project_status),
        )
}

// ============================================================================
// Signals, scopes and sources
// ============================================================================

/// A signal a budget can be set for (`TelemetryIngestionBudgetSignal`).
/// Session replay has budgets of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BudgetSignal {
    /// Logs.
    Logs,
    /// Traces.
    Traces,
    /// Metrics.
    Metrics,
    /// Profiles.
    Profiles,
    /// Security events.
    SecurityEvents,
}

impl BudgetSignal {
    /// Every signal, in the order they are shown
    /// (`TELEMETRY_INGESTION_BUDGET_SIGNALS`).
    pub const ALL: [Self; 5] = [
        Self::Logs,
        Self::Traces,
        Self::Metrics,
        Self::Profiles,
        Self::SecurityEvents,
    ];

    /// The signals a team or a label may have a budget of: those filed under
    /// a service (`TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS`).
    pub const TEAM_LABEL: [Self; 4] = [Self::Logs, Self::Traces, Self::Metrics, Self::Profiles];

    /// Its product type, as the status names it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Traces => "Traces",
            Self::Metrics => "Metrics",
            Self::Profiles => "Profiles",
            Self::SecurityEvents => "Security Events",
        }
    }

    /// The signal its slug spells, if any (`getTelemetryIngestionBudgetSignalFromSlug`).
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|signal| signal.slug() == slug)
    }

    /// How it reads inside a sentence (`getTelemetryIngestionBudgetSignalWords`).
    pub const fn words(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
            Self::Metrics => "metrics",
            Self::Profiles => "profiles",
            Self::SecurityEvents => "security events",
        }
    }

    /// How the counters' keys spell it (`getTelemetryIngestionBudgetSignalSlug`).
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
            Self::Metrics => "metrics",
            Self::Profiles => "profiles",
            Self::SecurityEvents => "security-events",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::Logs => 0,
            Self::Traces => 1,
            Self::Metrics => 2,
            Self::Profiles => 3,
            Self::SecurityEvents => 4,
        }
    }

    /// The column a level keeps its daily budget in, GB.
    const fn daily_column(self) -> &'static str {
        match self {
            Self::Logs => "logsDailyIngestionBudgetInGB",
            Self::Traces => "tracesDailyIngestionBudgetInGB",
            Self::Metrics => "metricsDailyIngestionBudgetInGB",
            Self::Profiles => "profilesDailyIngestionBudgetInGB",
            Self::SecurityEvents => "securityEventsDailyIngestionBudgetInGB",
        }
    }

    /// The column a level keeps its rate in, MB per second.
    const fn rate_column(self) -> &'static str {
        match self {
            Self::Logs => "logsIngestionRateLimitInMBPerSecond",
            Self::Traces => "tracesIngestionRateLimitInMBPerSecond",
            Self::Metrics => "metricsIngestionRateLimitInMBPerSecond",
            Self::Profiles => "profilesIngestionRateLimitInMBPerSecond",
            Self::SecurityEvents => "securityEventsIngestionRateLimitInMBPerSecond",
        }
    }

    /// The column a project's own admins keep its share in, GB (#11838).
    const fn share_column(self) -> &'static str {
        match self {
            Self::Logs => "projectLogsDailyIngestionBudgetInGB",
            Self::Traces => "projectTracesDailyIngestionBudgetInGB",
            Self::Metrics => "projectMetricsDailyIngestionBudgetInGB",
            Self::Profiles => "projectProfilesDailyIngestionBudgetInGB",
            Self::SecurityEvents => "projectSecurityEventsDailyIngestionBudgetInGB",
        }
    }

    /// The surface the queue's refusals of it are counted under
    /// (`QUEUE_REFUSAL_SURFACE_FOR_SIGNAL`).
    const fn queue_surface(self) -> &'static str {
        match self {
            Self::Logs => "otel-logs",
            Self::Traces => "otel-traces",
            Self::Metrics => "otel-metrics",
            Self::Profiles => "otel-profiles",
            Self::SecurityEvents => "security-events",
        }
    }
}

/// Whose budget (`TelemetryIngestionBudgetScope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetScope {
    /// The project's.
    Project,
    /// One ingestion key's.
    IngestionKey,
    /// A team's, inside the project (#6386).
    Team,
    /// A label's, inside the project.
    Label,
}

impl BudgetScope {
    /// As the status and the counters' keys spell it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::IngestionKey => "ingestion-key",
            Self::Team => "team",
            Self::Label => "label",
        }
    }

    /// The scope a counter's key spells, if any.
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Project, Self::IngestionKey, Self::Team, Self::Label]
            .into_iter()
            .find(|scope| scope.as_str() == text)
    }
}

/// Where a limit in force was set (`TelemetryIngestionBudgetLimitSource`).
pub mod source {
    /// The instance's default.
    pub const INSTANCE: &str = "instance";
    /// The instance admin's override for the project.
    pub const PROJECT: &str = "project";
    /// A share the project's own admins set (#11838).
    pub const PROJECT_SHARE: &str = "project-share";
    /// The ingestion key's own.
    pub const INGESTION_KEY: &str = "ingestion-key";
    /// A team's own.
    pub const TEAM: &str = "team";
    /// A label's own.
    pub const LABEL: &str = "label";
}

// ============================================================================
// Stored settings
// ============================================================================

/// One signal's limits as a row stores them: none is "not set"
/// (`TelemetryIngestionBudgetStoredLimits`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StoredLimits {
    /// GB a day.
    pub daily_budget_in_gb: Option<f64>,
    /// MB a second.
    pub rate_limit_in_mb_per_second: Option<f64>,
}

impl StoredLimits {
    fn is_set(&self) -> bool {
        self.daily_budget_in_gb.is_some() || self.rate_limit_in_mb_per_second.is_some()
    }
}

/// Every signal's stored limits (`TelemetryIngestionBudgetStoredSettings`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StoredSettings([StoredLimits; 5]);

impl StoredSettings {
    /// One signal's.
    pub fn get(&self, signal: BudgetSignal) -> StoredLimits {
        self.0.get(signal.index()).copied().unwrap_or_default()
    }

    fn set(&mut self, signal: BudgetSignal, limits: StoredLimits) {
        if let Some(slot) = self.0.get_mut(signal.index()) {
            *slot = limits;
        }
    }

    /// Whether any signal has a limit set, 0 counted
    /// (`hasAnyTelemetryIngestionBudgetSetting`).
    pub fn has_any(&self) -> bool {
        self.0.iter().any(StoredLimits::is_set)
    }
}

/// A stored value, read leniently: none for anything negative, not a number
/// or not finite (`readTelemetryIngestionBudgetStoredValue`).
pub fn stored_value(text: Option<&str>) -> Option<f64> {
    let text = js::trim(text?);
    if text.is_empty() {
        return None;
    }
    text.parse::<f64>()
        .ok()
        .filter(|value| value.is_finite() && *value >= 0.0)
}

/// The instance's settings (`TelemetryIngestionBudgetInstanceSettings`).
#[derive(Debug, Clone, PartialEq)]
pub struct InstanceSettings {
    /// Every project's default limits.
    pub budgets: StoredSettings,
    /// The default total across every signal.
    pub total: StoredLimits,
    /// At what share of a budget a project is warned, percent.
    pub warning_percent: f64,
    /// When the budget day starts again, `HH:MM`.
    pub reset_time: String,
    /// In which IANA time zone.
    pub timezone: String,
}

impl Default for InstanceSettings {
    fn default() -> Self {
        Self {
            budgets: StoredSettings::default(),
            total: StoredLimits::default(),
            warning_percent: DEFAULT_WARNING_PERCENT,
            reset_time: DEFAULT_RESET_TIME.to_string(),
            timezone: DEFAULT_TIMEZONE.to_string(),
        }
    }
}

/// A project's overrides: the instance admin's limits and total, and its own
/// admins' shares (`TelemetryIngestionBudgetProjectOverrides`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProjectOverrides {
    /// Per signal.
    pub budgets: StoredSettings,
    /// The total across every signal, when one is set.
    pub total: Option<StoredLimits>,
    /// Each signal's share, GB, when any is set.
    pub shares: Option<[Option<f64>; 5]>,
}

/// The time of day a budget day resets at, `HH:MM` on the 24-hour clock
/// (`/^([01]?\d|2[0-3]):([0-5]\d)$/`).
fn parse_reset_time(value: &str) -> Option<(u32, u32)> {
    let (hour, minute) = js::trim(value).split_once(':')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(hour) || hour.len() > 2 || !digits(minute) || minute.len() != 2 {
        return None;
    }
    let (hour, minute) = (hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?);
    (hour <= 23 && minute <= 59).then_some((hour, minute))
}

/// The reset time in force: the saved one, or 00:00
/// (`getTelemetryIngestionBudgetResetTime`).
pub fn reset_time_in_force(configured: Option<&str>) -> String {
    configured.and_then(parse_reset_time).map_or_else(
        || DEFAULT_RESET_TIME.to_string(),
        |(hour, minute)| format!("{hour:02}:{minute:02}"),
    )
}

/// The time zone in force: the saved one, when it is one, or UTC
/// (`getTelemetryIngestionBudgetTimezone`).
pub fn timezone_in_force(configured: Option<&str>) -> String {
    configured
        .map(js::trim)
        .filter(|zone| !zone.is_empty() && zone.parse::<Tz>().is_ok())
        .map_or_else(|| DEFAULT_TIMEZONE.to_string(), str::to_string)
}

/// The warning threshold in force: a whole percent from 1 to 99, or 80
/// (`getTelemetryIngestionBudgetWarningPercent`).
pub fn warning_percent_in_force(configured: Option<&str>) -> f64 {
    configured
        .map(js::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| text.parse::<f64>().ok())
        .filter(|percent| {
            percent.fract() == 0.0 && (MIN_WARNING_PERCENT..=MAX_WARNING_PERCENT).contains(percent)
        })
        .unwrap_or(DEFAULT_WARNING_PERCENT)
}

// ============================================================================
// Resolving the limits in force (TelemetryIngestionBudget)
// ============================================================================

/// A limit in force: bytes (a day's) or bytes a second (a rate), and where
/// it was set (`TelemetryIngestionBudgetLimit`). No bytes is "no limit".
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Limit {
    /// The bytes, or none for no limit.
    pub bytes: Option<f64>,
    /// Where it was set: none with no limit, except a project's 0 that lifted
    /// the instance's default.
    pub source: Option<&'static str>,
}

const NO_LIMIT: Limit = Limit {
    bytes: None,
    source: None,
};

/// A scope's limits (`TelemetryIngestionBudgetResolvedScope`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScopeLimits {
    /// A day's.
    pub daily_budget: Limit,
    /// A second's.
    pub rate_limit: Limit,
}

/// One signal's limits in force (`TelemetryIngestionBudgetResolved`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolved {
    /// The project's.
    pub project: ScopeLimits,
    /// The key's, when it sets any.
    pub ingestion_key: Option<ScopeLimits>,
    /// The project's total across every signal.
    pub project_total: ScopeLimits,
    /// The admins' own daily cap of the signal, before a project's share.
    pub admin_project_daily_budget: Limit,
}

fn gb_to_bytes(gigabytes: f64) -> f64 {
    (gigabytes * BYTES_PER_GB).floor()
}

fn mb_to_bytes(megabytes: f64) -> f64 {
    (megabytes * BYTES_PER_MB).floor()
}

/// The tighter of two limits, the first on a tie
/// (`getTighterTelemetryIngestionBudgetLimit`).
pub fn tighter(first: Limit, second: Limit) -> Limit {
    match (first.bytes, second.bytes) {
        (None, _) => second,
        (_, None) => first,
        (Some(one), Some(other)) if one <= other => first,
        _ => second,
    }
}

/// A project's limit of one kind: the admin's override (0 lifts the
/// default), else the instance's default, else none (`resolveProjectLimit`).
fn resolve_project_limit(
    override_value: Option<f64>,
    instance_default: Option<f64>,
    to_bytes: fn(f64) -> f64,
) -> Limit {
    if let Some(value) = override_value {
        let bytes = to_bytes(value);
        return Limit {
            bytes: (bytes > 0.0).then_some(bytes),
            source: Some(source::PROJECT),
        };
    }
    match instance_default.map(to_bytes) {
        Some(bytes) if bytes > 0.0 => Limit {
            bytes: Some(bytes),
            source: Some(source::INSTANCE),
        },
        _ => NO_LIMIT,
    }
}

/// A project's total across every signal
/// (`resolveTelemetryIngestionTotalBudget`).
pub fn resolve_total(instance: Option<StoredLimits>, project: Option<StoredLimits>) -> ScopeLimits {
    ScopeLimits {
        daily_budget: resolve_project_limit(
            project.and_then(|limits| limits.daily_budget_in_gb),
            instance.and_then(|limits| limits.daily_budget_in_gb),
            gb_to_bytes,
        ),
        rate_limit: resolve_project_limit(
            project.and_then(|limits| limits.rate_limit_in_mb_per_second),
            instance.and_then(|limits| limits.rate_limit_in_mb_per_second),
            mb_to_bytes,
        ),
    }
}

/// A share the project's own admins set, against the admins' cap and the
/// total (`resolveProjectSignalDailyBudget`).
fn resolve_share(admin_daily: Limit, total_daily: Limit, share_in_gb: Option<f64>) -> Limit {
    let Some(share) = share_in_gb else {
        return admin_daily;
    };
    let share_bytes = gb_to_bytes(share);
    if share_bytes <= 0.0 {
        return admin_daily;
    }
    if admin_daily.bytes.is_some_and(|bytes| bytes <= share_bytes) {
        return admin_daily;
    }
    if total_daily.bytes.is_some_and(|bytes| bytes < share_bytes) {
        return total_daily;
    }
    Limit {
        bytes: Some(share_bytes),
        source: Some(source::PROJECT_SHARE),
    }
}

/// A key's limit: its own, held to the project's (`resolveKeyLimit`).
fn resolve_key_limit(own: Option<f64>, project_limit: Limit, to_bytes: fn(f64) -> f64) -> Limit {
    let Some(bytes) = own.map(to_bytes).filter(|bytes| *bytes > 0.0) else {
        return NO_LIMIT;
    };
    if project_limit.bytes.is_some_and(|limit| limit < bytes) {
        return project_limit;
    }
    Limit {
        bytes: Some(bytes),
        source: Some(source::INGESTION_KEY),
    }
}

/// The limits in force for one signal (`resolveTelemetryIngestionBudget`).
pub fn resolve(
    signal: BudgetSignal,
    instance: &InstanceSettings,
    project: Option<&ProjectOverrides>,
    key: Option<&StoredSettings>,
) -> Resolved {
    let own = instance.budgets.get(signal);
    let overrides = project.map(|project| project.budgets.get(signal));
    let total = resolve_total(
        Some(instance.total),
        project.and_then(|project| project.total),
    );
    let admin_daily = resolve_project_limit(
        overrides.and_then(|limits| limits.daily_budget_in_gb),
        own.daily_budget_in_gb,
        gb_to_bytes,
    );
    let share = project
        .and_then(|project| project.shares)
        .and_then(|shares| shares.get(signal.index()).copied().flatten());
    let project_scope = ScopeLimits {
        daily_budget: resolve_share(admin_daily, total.daily_budget, share),
        rate_limit: resolve_project_limit(
            overrides.and_then(|limits| limits.rate_limit_in_mb_per_second),
            own.rate_limit_in_mb_per_second,
            mb_to_bytes,
        ),
    };
    let ingestion_key = key.map(|key| key.get(signal)).and_then(|key| {
        let scope = ScopeLimits {
            daily_budget: resolve_key_limit(
                key.daily_budget_in_gb,
                tighter(project_scope.daily_budget, total.daily_budget),
                gb_to_bytes,
            ),
            rate_limit: resolve_key_limit(
                key.rate_limit_in_mb_per_second,
                tighter(project_scope.rate_limit, total.rate_limit),
                mb_to_bytes,
            ),
        };
        (scope.daily_budget.bytes.is_some() || scope.rate_limit.bytes.is_some()).then_some(scope)
    });
    Resolved {
        project: project_scope,
        ingestion_key,
        project_total: total,
        admin_project_daily_budget: admin_daily,
    }
}

/// A team's or a label's daily budget: its own, held to the project's
/// (`resolveTelemetryIngestionTeamLabelBudget`).
pub fn resolve_team_label(
    scope: BudgetScope,
    own_in_gb: Option<f64>,
    project_daily: Limit,
) -> Limit {
    let Some(bytes) = own_in_gb.map(gb_to_bytes).filter(|bytes| *bytes > 0.0) else {
        return NO_LIMIT;
    };
    if project_daily.bytes.is_some_and(|limit| limit < bytes) {
        return project_daily;
    }
    Limit {
        bytes: Some(bytes),
        source: Some(if scope == BudgetScope::Label {
            source::LABEL
        } else {
            source::TEAM
        }),
    }
}

/// Percent of a day's budget used, rounded down to 0.01 and never capped
/// (`computeTelemetryIngestionBudgetPercentUsed`).
pub fn percent_used(used_bytes: Option<f64>, daily_budget_bytes: Option<f64>) -> Option<f64> {
    let (used, budget) = (used_bytes?, daily_budget_bytes?);
    if !used.is_finite() || !budget.is_finite() || budget <= 0.0 {
        return None;
    }
    Some((used.max(0.0) / budget * 10_000.0).floor() / 100.0)
}

/// How a signal stands today (`getTelemetryIngestionBudgetState`).
pub fn budget_state(
    used_bytes: Option<f64>,
    daily_budget_bytes: Option<f64>,
    warning_percent: f64,
) -> &'static str {
    let Some(budget) = daily_budget_bytes else {
        return "no-budget";
    };
    let Some(used) = used_bytes else {
        return "unknown";
    };
    if used >= budget {
        return "exhausted";
    }
    if used >= (budget * warning_percent / 100.0).ceil().max(1.0) {
        return "warning";
    }
    "ok"
}

// ============================================================================
// Today's counters, and what the queue refused
// ============================================================================

/// A day hash's counters (`TelemetryIngestionBudgetDayCounters`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DayCounters {
    /// Bytes used.
    pub used_bytes: f64,
    /// Bytes dropped once used up.
    pub dropped_bytes: f64,
    /// Requests dropped.
    pub dropped_requests: f64,
    /// Requests refused for the rate.
    pub throttled_requests: f64,
    /// When the warning was crossed, ms.
    pub warning_crossed_at: Option<i64>,
    /// When it was used up, ms.
    pub exhausted_at: Option<i64>,
    /// When the owners were told of the warning, ms.
    pub warning_notice_sent_at: Option<i64>,
    /// When the owners were told it was used up, ms.
    pub exhausted_notice_sent_at: Option<i64>,
}

/// A counter's value: 0 for anything that is not a number (`toCount`).
fn to_count(value: Option<&str>) -> f64 {
    value
        .map(js::trim)
        .map_or(Some(0.0), |text| {
            if text.is_empty() {
                Some(0.0)
            } else {
                text.parse::<f64>().ok()
            }
        })
        .filter(|count| count.is_finite())
        .unwrap_or(0.0)
}

/// A stamp's instant: none for anything that is not a time after 1970
/// (`toDate`).
fn to_instant(value: Option<&str>) -> Option<i64> {
    let millis = js::trim(value?).parse::<f64>().ok()?;
    if !millis.is_finite() || millis <= 0.0 {
        return None;
    }
    // A finite millisecond count; JavaScript's Date keeps its whole part.
    #[allow(clippy::cast_possible_truncation)]
    Some(millis.trunc() as i64)
}

/// The counters of `keys`, in their order: a hash that does not exist reads
/// as all zero; none when Valkey cannot be read, or any read fails - a
/// counter that could not be read is never shown as 0
/// (`TelemetryIngestionBudgetCounter.readDayCounters`).
pub(crate) async fn read_day_counters(
    valkey: Option<&ValkeyCacheBackend>,
    keys: &[String],
) -> Option<Vec<DayCounters>> {
    if keys.is_empty() {
        return Some(Vec::new());
    }
    let client = valkey?.client();
    if !client.is_connected() {
        return None;
    }
    let mut counters = Vec::with_capacity(keys.len());
    for chunk in keys.chunks(DAY_COUNTERS_PIPELINE_CHUNK) {
        let read = async {
            let pipeline = client.pipeline();
            for key in chunk {
                // EVAL, sent to the node that holds the key.
                let command = CustomCommand::new_static(
                    "EVAL",
                    ClusterHash::Custom(fred::util::redis_keyslot(key.as_bytes())),
                    false,
                );
                let mut arguments = vec![HMGET_LUA.to_string(), "1".to_string(), key.clone()];
                arguments.extend(DAY_FIELDS.iter().map(|field| (*field).to_string()));
                let () = pipeline.custom(command, arguments).await?;
            }
            Ok::<_, FredError>(pipeline.try_all::<Vec<Option<String>>>().await)
        };
        let results = match tokio::time::timeout(DAY_COUNTERS_READ_TIMEOUT, read).await {
            Ok(Ok(results)) if results.len() == chunk.len() => results,
            Ok(Ok(results)) => {
                tracing::warn!(
                    "TelemetryIngestionBudgetStatus: the pipeline answered {} for {} day counters",
                    results.len(),
                    chunk.len()
                );
                return None;
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "TelemetryIngestionBudgetStatus: could not read {} budget counter(s)", keys.len());
                return None;
            }
            Err(_) => {
                tracing::warn!(
                    "TelemetryIngestionBudgetStatus: reading {} budget counter(s) timed out",
                    keys.len()
                );
                return None;
            }
        };
        for result in results {
            let fields = match result {
                Ok(fields) => fields,
                Err(error) => {
                    tracing::warn!(%error, "TelemetryIngestionBudgetStatus: could not read {} budget counter(s)", keys.len());
                    return None;
                }
            };
            let field = |index: usize| fields.get(index).and_then(|value| value.as_deref());
            counters.push(DayCounters {
                used_bytes: to_count(field(0)),
                dropped_bytes: to_count(field(1)),
                dropped_requests: to_count(field(2)),
                throttled_requests: to_count(field(3)),
                warning_crossed_at: to_instant(field(4)),
                exhausted_at: to_instant(field(5)),
                warning_notice_sent_at: to_instant(field(6)),
                exhausted_notice_sent_at: to_instant(field(7)),
            });
        }
    }
    Some(counters)
}

/// One key's count of queue refusals, as its row holds it
/// (`TelemetryIngestQueueRefusalRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct QueueRefusalRow {
    /// Why: `queue-backlogged` or `queue-full`.
    pub reason: String,
    /// The surface it was counted under.
    pub surface: String,
    /// How many.
    pub count: f64,
    /// When the row's stretch began, ms.
    pub first_refused_at: i64,
    /// The latest, ms.
    pub last_refused_at: i64,
}

/// What the queue refused of a signal, its latest stretch
/// (`TelemetryIngestionQueueRefusalStatus`).
#[derive(Debug, Clone, PartialEq)]
pub struct QueueRefusal {
    /// The signal.
    pub signal: BudgetSignal,
    /// `queue-backlogged` or `queue-full`.
    pub kind: &'static str,
    /// Requests refused in the stretch.
    pub refused_requests: f64,
    /// When the stretch began, ms.
    pub first_refused_at: i64,
    /// Its latest refusal, ms.
    pub last_refused_at: i64,
}

/// A row's refusals: from, to (ms), and how many.
type RefusalSpan = (i64, i64, f64);

/// A signal's refusals of one kind, every key's rows of them.
type RefusalStream = ((BudgetSignal, &'static str), Vec<RefusalSpan>);

/// Per signal and kind, the latest stretch of every key's rows that ran on
/// into one another, their counts added up; the latest refusal first
/// (`summarizeTelemetryQueueRefusals`).
pub fn summarize_queue_refusals(rows: &[QueueRefusalRow]) -> Vec<QueueRefusal> {
    let mut streams: Vec<RefusalStream> = Vec::new();
    for row in rows {
        let kind = match row.reason.as_str() {
            "queue-backlogged" => "queue-backlogged",
            "queue-full" => "queue-full",
            _ => continue,
        };
        let Some(signal) = BudgetSignal::ALL
            .into_iter()
            .find(|signal| signal.queue_surface() == row.surface)
        else {
            continue;
        };
        let span = (
            row.first_refused_at.min(row.last_refused_at),
            row.last_refused_at,
            if row.count.is_finite() && row.count >= 1.0 {
                row.count.floor()
            } else {
                1.0
            },
        );
        match streams.iter_mut().find(|(id, _)| *id == (signal, kind)) {
            Some((_, spans)) => spans.push(span),
            None => streams.push(((signal, kind), vec![span])),
        }
    }
    let mut latest: Vec<QueueRefusal> = Vec::new();
    for ((signal, kind), mut spans) in streams {
        spans.sort_by_key(|(first_at, _, _)| *first_at);
        let mut stretch: Option<QueueRefusal> = None;
        for (first_at, last_at, count) in spans {
            match stretch.as_mut() {
                Some(current) if first_at <= current.last_refused_at + REFUSAL_STRETCH_GAP_MS => {
                    current.refused_requests += count;
                    current.last_refused_at = current.last_refused_at.max(last_at);
                }
                _ => {
                    stretch = Some(QueueRefusal {
                        signal,
                        kind,
                        refused_requests: count,
                        first_refused_at: first_at,
                        last_refused_at: last_at,
                    });
                }
            }
        }
        latest.extend(stretch);
    }
    latest.sort_by_key(|refusal| std::cmp::Reverse(refusal.last_refused_at));
    latest
}

// ============================================================================
// The status (TelemetryIngestionBudgetStatusReader)
// ============================================================================

/// A key with a budget or a rate of its own (`BudgetedKey`).
#[derive(Debug, Clone, PartialEq)]
struct BudgetedKey {
    id: String,
    name: String,
    budgets: StoredSettings,
}

/// A team or a label with a budget of its own (`BudgetedTeamOrLabel`).
#[derive(Debug, Clone, PartialEq)]
struct BudgetedOwner {
    scope: BudgetScope,
    id: String,
    name: String,
    color: Option<String>,
    budgets: StoredSettings,
}

/// Names as `localeCompare` orders them: letters as letters, whatever their
/// case, then a lower case letter before its capital.
fn locale_order(first: &str, second: &str) -> Ordering {
    let swapped = |text: &str| -> String {
        text.chars()
            .map(|character| {
                if character.is_lowercase() {
                    character.to_uppercase().collect::<String>()
                } else {
                    character.to_lowercase().collect::<String>()
                }
            })
            .collect()
    };
    first
        .to_lowercase()
        .cmp(&second.to_lowercase())
        .then_with(|| swapped(first).cmp(&swapped(second)))
}

fn read_failed(what: &str, error: sqlx::Error) -> DomainError {
    DomainError::Internal(format!("reading {what}: {error}"))
}

/// The selects of a level's budget columns, as text.
pub(crate) fn budget_columns_sql(
    alias: &str,
    signals: &[BudgetSignal],
    with_rates: bool,
) -> String {
    let mut columns = Vec::new();
    for signal in signals {
        columns.push(format!(
            r#"{alias}"{column}"::text AS "{column}""#,
            column = signal.daily_column()
        ));
        if with_rates {
            columns.push(format!(
                r#"{alias}"{column}"::text AS "{column}""#,
                column = signal.rate_column()
            ));
        }
    }
    columns.join(", ")
}

/// A row's budget columns (`readTelemetryIngestionBudgetStoredSettings`):
/// a column the row was not read with is not set.
pub(crate) fn read_stored_settings(row: &sqlx::postgres::PgRow) -> StoredSettings {
    let mut settings = StoredSettings::default();
    for signal in BudgetSignal::ALL {
        let text = |column: &str| -> Option<String> {
            row.try_get::<Option<String>, _>(column).ok().flatten()
        };
        settings.set(
            signal,
            StoredLimits {
                daily_budget_in_gb: stored_value(text(signal.daily_column()).as_deref()),
                rate_limit_in_mb_per_second: stored_value(text(signal.rate_column()).as_deref()),
            },
        );
    }
    settings
}

fn read_total(row: &sqlx::postgres::PgRow) -> StoredLimits {
    let text = |column: &str| -> Option<String> {
        row.try_get::<Option<String>, _>(column).ok().flatten()
    };
    StoredLimits {
        daily_budget_in_gb: stored_value(text("totalDailyIngestionBudgetInGB").as_deref()),
        rate_limit_in_mb_per_second: stored_value(
            text("totalIngestionRateLimitInMBPerSecond").as_deref(),
        ),
    }
}

/// The instance's settings, read fresh; the defaults when they cannot be
/// read (`readInstanceSettings`).
pub(crate) async fn read_instance_settings(pool: &sqlx::PgPool) -> InstanceSettings {
    let sql = format!(
        r#"SELECT {budgets}, "totalDailyIngestionBudgetInGB"::text AS "totalDailyIngestionBudgetInGB", "totalIngestionRateLimitInMBPerSecond"::text AS "totalIngestionRateLimitInMBPerSecond", "telemetryIngestionBudgetWarningPercent"::text AS "warningPercent", "telemetryIngestionBudgetResetTime"::text AS "resetTime", "telemetryIngestionBudgetResetTimezone"::text AS "timezone" FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        budgets = budget_columns_sql("", &BudgetSignal::ALL, true)
    );
    let row = match sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(pool)
        .await
    {
        Ok(row) => row,
        Err(error) => {
            tracing::warn!(%error, "TelemetryIngestionBudgetStatus: could not read the instance's ingestion budgets; answering with the defaults");
            return InstanceSettings::default();
        }
    };
    let Some(row) = row else {
        return InstanceSettings::default();
    };
    let text = |column: &str| -> Option<String> {
        row.try_get::<Option<String>, _>(column).ok().flatten()
    };
    InstanceSettings {
        budgets: read_stored_settings(&row),
        total: read_total(&row),
        warning_percent: warning_percent_in_force(text("warningPercent").as_deref()),
        reset_time: reset_time_in_force(text("resetTime").as_deref()),
        timezone: timezone_in_force(text("timezone").as_deref()),
    }
}

/// The project's overrides, or none when it sets nothing
/// (`readTelemetryIngestionBudgetProjectOverrides`) - or when they cannot be
/// read, as Node's settings cache answers then (`loadProjectOverrides`).
pub(crate) async fn read_project_overrides(
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> Option<ProjectOverrides> {
    let shares = BudgetSignal::ALL
        .iter()
        .map(|signal| {
            format!(
                r#""{column}"::text AS "{column}""#,
                column = signal.share_column()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        r#"SELECT {budgets}, "totalDailyIngestionBudgetInGB"::text AS "totalDailyIngestionBudgetInGB", "totalIngestionRateLimitInMBPerSecond"::text AS "totalIngestionRateLimitInMBPerSecond", {shares} FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        budgets = budget_columns_sql("", &BudgetSignal::ALL, true)
    );
    let row = match sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_optional(pool)
        .await
    {
        Ok(row) => row?,
        Err(error) => {
            tracing::warn!(%error, "TelemetryIngestionBudgetStatus: could not read project {project_id}'s ingestion budgets; answering without them");
            return None;
        }
    };
    let budgets = read_stored_settings(&row);
    let total = read_total(&row);
    let mut shares = [None; 5];
    for signal in BudgetSignal::ALL {
        let value = row
            .try_get::<Option<String>, _>(signal.share_column())
            .ok()
            .flatten();
        if let Some(slot) = shares.get_mut(signal.index()) {
            *slot = stored_value(value.as_deref()).filter(|share| *share > 0.0);
        }
    }
    let has_shares = shares.iter().any(Option::is_some);
    if !budgets.has_any() && !total.is_set() && !has_shares {
        return None;
    }
    Some(ProjectOverrides {
        budgets,
        total: total.is_set().then_some(total),
        shares: has_shares.then_some(shares),
    })
}

/// The project's keys that set a budget or a rate of their own, by name
/// (`readBudgetedKeys`).
async fn read_budgeted_keys(
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> Result<Vec<BudgetedKey>, DomainError> {
    let sql = format!(
        r#"SELECT "_id"::text AS "_id", "name", {budgets} FROM "TelemetryIngestionKey" WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT {LIMIT_MAX}"#,
        budgets = budget_columns_sql("", &BudgetSignal::ALL, true)
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|error| read_failed("the project's ingestion keys", error))?;
    let mut keys = Vec::new();
    for row in &rows {
        let budgets = read_stored_settings(row);
        let id: Option<String> = row.try_get("_id").ok().flatten();
        let (Some(id), true) = (id, budgets.has_any()) else {
            continue;
        };
        keys.push(BudgetedKey {
            id,
            name: row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_default(),
            budgets,
        });
    }
    keys.sort_by(|first, second| locale_order(&first.name, &second.name));
    Ok(keys)
}

/// The project's teams and labels with a budget of their own, the teams
/// first, each by name (`readBudgetedTeamsAndLabels`).
async fn read_budgeted_owners(
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> Result<Vec<BudgetedOwner>, DomainError> {
    let sql = format!(
        r#"SELECT b."teamId"::text AS "teamId", b."labelId"::text AS "labelId", t."name" AS "teamName", l."name" AS "labelName", l."color" AS "labelColor", {budgets} FROM "TelemetryIngestionTeamLabelBudget" b LEFT JOIN "Team" t ON t."_id" = b."teamId" AND t."deletedAt" IS NULL LEFT JOIN "Label" l ON l."_id" = b."labelId" AND l."deletedAt" IS NULL WHERE b."projectId" = $1 AND b."deletedAt" IS NULL ORDER BY b."createdAt" DESC LIMIT {LIMIT_MAX}"#,
        budgets = budget_columns_sql("b.", &BudgetSignal::TEAM_LABEL, false)
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|error| read_failed("the project's team and label budgets", error))?;
    let mut owners = Vec::new();
    for row in &rows {
        let budgets = read_stored_settings(row);
        if !budgets.has_any() {
            continue;
        }
        let text = |column: &str| -> Option<String> {
            row.try_get::<Option<String>, _>(column).ok().flatten()
        };
        if let Some(team_id) = text("teamId") {
            owners.push(BudgetedOwner {
                scope: BudgetScope::Team,
                id: team_id,
                name: text("teamName").unwrap_or_default(),
                color: None,
                budgets,
            });
        } else if let Some(label_id) = text("labelId") {
            owners.push(BudgetedOwner {
                scope: BudgetScope::Label,
                id: label_id,
                name: text("labelName").unwrap_or_default(),
                color: text("labelColor").filter(|color| !color.is_empty()),
                budgets,
            });
        }
    }
    owners.sort_by(|first, second| match (first.scope, second.scope) {
        (BudgetScope::Team, BudgetScope::Label) => Ordering::Less,
        (BudgetScope::Label, BudgetScope::Team) => Ordering::Greater,
        _ => locale_order(&first.name, &second.name),
    });
    Ok(owners)
}

/// What the queue refused of the project in the past day; nothing when it
/// cannot be read (`readQueueRefusals`).
async fn read_queue_refusals(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    now_ms: i64,
) -> Vec<QueueRefusal> {
    let since = DateTime::<Utc>::from_timestamp_millis(now_ms - QUEUE_REFUSAL_LOOKBACK_MS);
    let sql = format!(
        r#"SELECT "reason", "surface", "refusedCount", "firstRefusedAt", "lastRefusedAt" FROM "TelemetryIngestionKeyRefusal" WHERE "projectId" = $1 AND "reason" IN ('queue-backlogged', 'queue-full') AND "lastRefusedAt" > $2 AND "deletedAt" IS NULL ORDER BY "createdAt" DESC LIMIT {LIMIT_MAX}"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(since)
        .fetch_all(pool)
        .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "TelemetryIngestionBudgetStatus: could not read what the telemetry queue refused of project {project_id}");
            return Vec::new();
        }
    };
    let rows: Vec<QueueRefusalRow> = rows
        .iter()
        .filter_map(|row| {
            let last: DateTime<Utc> = row.try_get("lastRefusedAt").ok()?;
            let first: Option<DateTime<Utc>> = row.try_get("firstRefusedAt").ok().flatten();
            Some(QueueRefusalRow {
                reason: row
                    .try_get::<Option<String>, _>("reason")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                surface: row
                    .try_get::<Option<String>, _>("surface")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                count: row
                    .try_get::<Option<i32>, _>("refusedCount")
                    .ok()
                    .flatten()
                    .map_or(f64::NAN, f64::from),
                first_refused_at: first.unwrap_or(last).timestamp_millis(),
                last_refused_at: last.timestamp_millis(),
            })
        })
        .collect();
    summarize_queue_refusals(&rows)
}

fn iso(millis: i64) -> Value {
    DateTime::<Utc>::from_timestamp_millis(millis).map_or(Value::Null, |instant| {
        Value::String(instant.to_rfc3339_opts(SecondsFormat::Millis, true))
    })
}

fn optional_number(value: Option<f64>) -> Value {
    value.map_or(Value::Null, js_number)
}

fn optional_text(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |text| Value::String(text.to_string()))
}

/// The figures of one scope's day: its limits, counters and state
/// (`buildTelemetryIngestionBudgetSignalStatus` and `...TotalStatus`).
fn day_figures(
    limits: &ScopeLimits,
    counters: Option<&DayCounters>,
    warning_percent: f64,
) -> Map<String, Value> {
    let used = counters.map(|counters| counters.used_bytes);
    let daily = limits.daily_budget.bytes;
    let mut figures = Map::new();
    figures.insert("dailyBudgetBytes".to_string(), optional_number(daily));
    figures.insert(
        "dailyBudgetSource".to_string(),
        optional_text(limits.daily_budget.source),
    );
    figures.insert(
        "rateLimitBytesPerSecond".to_string(),
        optional_number(limits.rate_limit.bytes),
    );
    figures.insert(
        "rateLimitSource".to_string(),
        optional_text(limits.rate_limit.source),
    );
    figures.insert("usedBytes".to_string(), optional_number(used));
    figures.insert(
        "droppedBytes".to_string(),
        optional_number(counters.map(|counters| counters.dropped_bytes)),
    );
    figures.insert(
        "droppedRequests".to_string(),
        optional_number(counters.map(|counters| counters.dropped_requests)),
    );
    figures.insert(
        "throttledRequests".to_string(),
        optional_number(counters.map(|counters| counters.throttled_requests)),
    );
    figures.insert(
        "percentUsed".to_string(),
        optional_number(percent_used(used, daily)),
    );
    figures.insert(
        "state".to_string(),
        Value::String(budget_state(used, daily, warning_percent).to_string()),
    );
    figures.insert(
        "warningCrossedAt".to_string(),
        counters
            .and_then(|counters| counters.warning_crossed_at)
            .map_or(Value::Null, iso),
    );
    figures.insert(
        "exhaustedAt".to_string(),
        counters
            .and_then(|counters| counters.exhausted_at)
            .map_or(Value::Null, iso),
    );
    figures
}

/// What one scope of the status is.
enum ScopeOwner<'a> {
    Project,
    Key(&'a BudgetedKey),
    Owner(&'a BudgetedOwner),
}

/// A project's budgets today (`TelemetryIngestionBudgetStatusReader.getProjectStatus`).
pub async fn read_project_budget_status(
    pool: &sqlx::PgPool,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    now_ms: i64,
) -> Result<Value, String> {
    project_status_at(pool, valkey, project_id, now_ms)
        .await
        .map_err(|err| err.to_string())
}

/// A project's budgets today (`TelemetryIngestionBudgetStatusReader.getProjectStatus`).
async fn project_status(
    state: &CoreDomainState,
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> Result<Value, DomainError> {
    let valkey = state.cache.as_ref().and_then(|cache| cache.as_valkey());
    project_status_at(pool, valkey, project_id, state.now_ms()).await
}

async fn project_status_at(
    pool: &sqlx::PgPool,
    valkey: Option<&ValkeyCacheBackend>,
    project_id: Uuid,
    now_ms: i64,
) -> Result<Value, DomainError> {
    let now = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let instance = read_instance_settings(pool).await;
    let project = read_project_overrides(pool, project_id).await;
    let keys = read_budgeted_keys(pool, project_id).await?;
    let owners = read_budgeted_owners(pool, project_id).await?;
    let total_limits = resolve_total(
        Some(instance.total),
        project.as_ref().and_then(|project| project.total),
    );
    let has_project_total =
        total_limits.daily_budget.bytes.is_some() || total_limits.rate_limit.bytes.is_some();
    let day = compute_budget_day(now, Some(&instance.reset_time), Some(&instance.timezone));
    let project_scope_id = project_id.to_string();

    let mut scopes: Vec<(BudgetScope, String, ScopeOwner<'_>, &[BudgetSignal])> = vec![(
        BudgetScope::Project,
        project_scope_id.clone(),
        ScopeOwner::Project,
        &BudgetSignal::ALL,
    )];
    for key in &keys {
        scopes.push((
            BudgetScope::IngestionKey,
            key.id.clone(),
            ScopeOwner::Key(key),
            &BudgetSignal::ALL,
        ));
    }
    for owner in &owners {
        scopes.push((
            owner.scope,
            owner.id.clone(),
            ScopeOwner::Owner(owner),
            &BudgetSignal::TEAM_LABEL,
        ));
    }
    // Each scope's signal's place among the counters read, or none for a
    // counter this server does not keep.
    let mut day_keys: Vec<String> = Vec::new();
    let mut counter_places: Vec<Vec<Option<usize>>> = Vec::with_capacity(scopes.len());
    for (scope, scope_id, owner, signals) in &scopes {
        let kept = TEAM_LABEL_COUNTERS_KEPT || !matches!(owner, ScopeOwner::Owner(_));
        let mut places = Vec::with_capacity(signals.len());
        for signal in *signals {
            if kept {
                places.push(Some(day_keys.len()));
                day_keys.push(budget_day_key(
                    &day.id,
                    scope.as_str(),
                    scope_id,
                    signal.slug(),
                ));
            } else {
                places.push(None);
            }
        }
        counter_places.push(places);
    }
    let total_place = has_project_total.then_some(day_keys.len());
    if has_project_total {
        day_keys.push(budget_day_key(
            &day.id,
            BudgetScope::Project.as_str(),
            &project_scope_id,
            BUDGET_TOTAL_SIGNAL_SLUG,
        ));
    }
    let counters = read_day_counters(valkey, &day_keys).await;
    let queue_refusals = read_queue_refusals(pool, project_id, now_ms).await;

    let counters_at = |place: Option<usize>| -> Option<&DayCounters> {
        counters
            .as_ref()
            .zip(place)
            .and_then(|(counters, place)| counters.get(place))
    };
    let mut statuses: Vec<Value> = Vec::new();
    for ((scope, _, owner, signals), places) in scopes.iter().zip(&counter_places) {
        let mut signal_statuses = Vec::new();
        for (signal, place) in signals.iter().zip(places) {
            let signal_counters = counters_at(*place);
            let mut figures = match owner {
                ScopeOwner::Owner(owner) => {
                    let resolved = resolve(*signal, &instance, project.as_ref(), None);
                    let limits = ScopeLimits {
                        daily_budget: resolve_team_label(
                            owner.scope,
                            owner.budgets.get(*signal).daily_budget_in_gb,
                            tighter(
                                resolved.project.daily_budget,
                                resolved.project_total.daily_budget,
                            ),
                        ),
                        rate_limit: NO_LIMIT,
                    };
                    day_figures(&limits, signal_counters, instance.warning_percent)
                }
                ScopeOwner::Key(key) => {
                    let resolved =
                        resolve(*signal, &instance, project.as_ref(), Some(&key.budgets));
                    day_figures(
                        &resolved.ingestion_key.unwrap_or_default(),
                        signal_counters,
                        instance.warning_percent,
                    )
                }
                ScopeOwner::Project => {
                    let resolved = resolve(*signal, &instance, project.as_ref(), None);
                    let mut figures =
                        day_figures(&resolved.project, signal_counters, instance.warning_percent);
                    figures.insert(
                        "adminDailyBudgetBytes".to_string(),
                        optional_number(resolved.admin_project_daily_budget.bytes),
                    );
                    figures
                }
            };
            figures.insert(
                "signal".to_string(),
                Value::String(signal.name().to_string()),
            );
            signal_statuses.push(Value::Object(figures));
        }
        let mut status = Map::new();
        status.insert(
            "scope".to_string(),
            Value::String(scope.as_str().to_string()),
        );
        match owner {
            ScopeOwner::Key(key) => {
                status.insert("ingestionKeyId".to_string(), Value::String(key.id.clone()));
                status.insert(
                    "ingestionKeyName".to_string(),
                    Value::String(key.name.clone()),
                );
            }
            ScopeOwner::Owner(owner) if owner.scope == BudgetScope::Team => {
                status.insert("teamId".to_string(), Value::String(owner.id.clone()));
                status.insert("teamName".to_string(), Value::String(owner.name.clone()));
            }
            ScopeOwner::Owner(owner) => {
                status.insert("labelId".to_string(), Value::String(owner.id.clone()));
                status.insert("labelName".to_string(), Value::String(owner.name.clone()));
                if let Some(color) = &owner.color {
                    status.insert("labelColor".to_string(), Value::String(color.clone()));
                }
            }
            ScopeOwner::Project => {}
        }
        status.insert("signals".to_string(), Value::Array(signal_statuses));
        statuses.push(Value::Object(status));
    }

    let mut answer = Map::new();
    answer.insert(
        "dayStartsAt".to_string(),
        iso(day.starts_at.timestamp_millis()),
    );
    answer.insert(
        "resetsAt".to_string(),
        iso(day.resets_at.timestamp_millis()),
    );
    answer.insert(
        "resetTime".to_string(),
        Value::String(instance.reset_time.clone()),
    );
    answer.insert(
        "timezone".to_string(),
        Value::String(instance.timezone.clone()),
    );
    answer.insert(
        "warningPercent".to_string(),
        js_number(instance.warning_percent),
    );
    answer.insert(
        "countersAvailable".to_string(),
        Value::Bool(counters.is_some()),
    );
    if has_project_total {
        let total_counters = counters_at(total_place);
        answer.insert(
            "projectTotal".to_string(),
            Value::Object(day_figures(
                &total_limits,
                total_counters,
                instance.warning_percent,
            )),
        );
    }
    let mut statuses = statuses.into_iter();
    answer.insert(
        "project".to_string(),
        statuses.next().unwrap_or(Value::Null),
    );
    let key_statuses: Vec<Value> = statuses.by_ref().take(keys.len()).collect();
    answer.insert("ingestionKeys".to_string(), Value::Array(key_statuses));
    answer.insert(
        "teamsAndLabels".to_string(),
        Value::Array(statuses.collect()),
    );
    answer.insert(
        "queueRefusals".to_string(),
        Value::Array(
            queue_refusals
                .iter()
                .map(|refusal| {
                    let mut entry = Map::new();
                    entry.insert(
                        "signal".to_string(),
                        Value::String(refusal.signal.name().to_string()),
                    );
                    entry.insert("kind".to_string(), Value::String(refusal.kind.to_string()));
                    entry.insert(
                        "refusedRequests".to_string(),
                        js_number(refusal.refused_requests),
                    );
                    entry.insert("firstRefusedAt".to_string(), iso(refusal.first_refused_at));
                    entry.insert("lastRefusedAt".to_string(), iso(refusal.last_refused_at));
                    Value::Object(entry)
                })
                .collect(),
        ),
    );
    Ok(Value::Object(answer))
}

/// The store the budgets are read from.
fn pool(state: &CoreDomainState) -> Result<&sqlx::PgPool, DomainError> {
    state.store.pg_pool().ok_or_else(|| {
        DomainError::ServiceUnavailable(
            "Ingestion budgets are kept in the database, which this server is not connected to."
                .to_string(),
        )
    })
}

async fn get_project_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), query, None).await?;
    // UserMiddleware.requireUserAuthentication: nobody signed in.
    assert_credentials_present(&props)?;
    let project_id = caller_project(&props)?;
    if !can_read_project_telemetry_usage(&props, &project_id.to_string()) {
        return Err(DomainError::NotAuthorized(
            TELEMETRY_INGESTION_BUDGET_READ_REFUSAL.to_string(),
        ));
    }
    let pool = pool(&state)?;
    Ok(Json(project_status(&state, pool, project_id).await?))
}

async fn get_admin_project_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    // The project the path names is the one asked about, never the
    // request's own: Node reads this route's caller with the master admin's
    // check alone.
    let props = authenticate(&state, &headers, HashMap::new(), query, None).await?;
    assert_master_admin(&props)?;
    let project_id = Some(project_id.to_ascii_lowercase())
        .filter(|id| is_uuid_text(id))
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(|| DomainError::BadData("projectId must be a project's ID.".to_string()))?;
    let pool = pool(&state)?;
    let exists: Option<i32> =
        sqlx::query_scalar(r#"SELECT 1 FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|error| read_failed("the project", error))?;
    if exists.is_none() {
        return Err(DomainError::NotFound("Project not found.".to_string()));
    }
    Ok(Json(project_status(&state, pool, project_id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    // `minutes` after `start`, in ms.
    fn after(start: DateTime<Utc>, minutes: i64) -> i64 {
        (start + Duration::minutes(minutes)).timestamp_millis()
    }

    const GB: f64 = BYTES_PER_GB;

    fn settings(signal: BudgetSignal, daily: Option<f64>, rate: Option<f64>) -> StoredSettings {
        let mut settings = StoredSettings::default();
        settings.set(
            signal,
            StoredLimits {
                daily_budget_in_gb: daily,
                rate_limit_in_mb_per_second: rate,
            },
        );
        settings
    }

    #[test]
    fn a_project_override_wins_over_the_default_and_0_lifts_it() {
        let instance = InstanceSettings {
            budgets: settings(BudgetSignal::Logs, Some(10.0), Some(5.0)),
            ..InstanceSettings::default()
        };
        let resolved = resolve(BudgetSignal::Logs, &instance, None, None);
        assert_eq!(
            resolved.project.daily_budget,
            Limit {
                bytes: Some(10.0 * GB),
                source: Some(source::INSTANCE)
            }
        );
        assert_eq!(
            resolved.project.rate_limit,
            Limit {
                bytes: Some(5.0 * BYTES_PER_MB),
                source: Some(source::INSTANCE)
            }
        );
        let lifted = ProjectOverrides {
            budgets: settings(BudgetSignal::Logs, Some(0.0), None),
            ..ProjectOverrides::default()
        };
        let resolved = resolve(BudgetSignal::Logs, &instance, Some(&lifted), None);
        assert_eq!(
            resolved.project.daily_budget,
            Limit {
                bytes: None,
                source: Some(source::PROJECT)
            }
        );
        assert_eq!(
            resolved.admin_project_daily_budget,
            resolved.project.daily_budget
        );
    }

    #[test]
    fn a_share_holds_below_the_admins_cap_and_the_total() {
        let instance = InstanceSettings {
            budgets: settings(BudgetSignal::Traces, Some(8.0), None),
            total: StoredLimits {
                daily_budget_in_gb: Some(6.0),
                rate_limit_in_mb_per_second: None,
            },
            ..InstanceSettings::default()
        };
        let mut shares = [None; 5];
        shares[1] = Some(4.0);
        let project = ProjectOverrides {
            shares: Some(shares),
            ..ProjectOverrides::default()
        };
        let resolved = resolve(BudgetSignal::Traces, &instance, Some(&project), None);
        assert_eq!(
            resolved.project.daily_budget,
            Limit {
                bytes: Some(4.0 * GB),
                source: Some(source::PROJECT_SHARE)
            }
        );
        // A share above the total is held to it; one above the cap, to the cap.
        shares[1] = Some(7.0);
        let project = ProjectOverrides {
            shares: Some(shares),
            ..ProjectOverrides::default()
        };
        let resolved = resolve(BudgetSignal::Traces, &instance, Some(&project), None);
        assert_eq!(resolved.project.daily_budget.bytes, Some(6.0 * GB));
        assert_eq!(resolved.project.daily_budget.source, Some(source::INSTANCE));
        shares[1] = Some(9.0);
        let instance = InstanceSettings {
            total: StoredLimits::default(),
            ..instance
        };
        let project = ProjectOverrides {
            shares: Some(shares),
            ..ProjectOverrides::default()
        };
        let resolved = resolve(BudgetSignal::Traces, &instance, Some(&project), None);
        assert_eq!(resolved.project.daily_budget.bytes, Some(8.0 * GB));
    }

    #[test]
    fn a_key_and_a_team_only_subdivide_the_project() {
        let instance = InstanceSettings {
            budgets: settings(BudgetSignal::Metrics, Some(2.0), None),
            ..InstanceSettings::default()
        };
        let key = settings(BudgetSignal::Metrics, Some(1.0), Some(3.0));
        let resolved = resolve(BudgetSignal::Metrics, &instance, None, Some(&key));
        assert_eq!(
            resolved.ingestion_key,
            Some(ScopeLimits {
                daily_budget: Limit {
                    bytes: Some(GB),
                    source: Some(source::INGESTION_KEY)
                },
                rate_limit: Limit {
                    bytes: Some(3.0 * BYTES_PER_MB),
                    source: Some(source::INGESTION_KEY)
                },
            })
        );
        let greedy = settings(BudgetSignal::Metrics, Some(5.0), None);
        let resolved = resolve(BudgetSignal::Metrics, &instance, None, Some(&greedy));
        assert_eq!(
            resolved.ingestion_key.map(|key| key.daily_budget),
            Some(Limit {
                bytes: Some(2.0 * GB),
                source: Some(source::INSTANCE)
            })
        );
        // A key that sets nothing for the signal has no limits of its own.
        let other = settings(BudgetSignal::Logs, Some(1.0), None);
        assert_eq!(
            resolve(BudgetSignal::Metrics, &instance, None, Some(&other)).ingestion_key,
            None
        );
        let project_daily = Limit {
            bytes: Some(2.0 * GB),
            source: Some(source::INSTANCE),
        };
        assert_eq!(
            resolve_team_label(BudgetScope::Label, Some(1.0), project_daily),
            Limit {
                bytes: Some(GB),
                source: Some(source::LABEL)
            }
        );
        assert_eq!(
            resolve_team_label(BudgetScope::Team, Some(3.0), project_daily),
            project_daily
        );
        assert_eq!(
            resolve_team_label(BudgetScope::Team, Some(0.0), project_daily),
            NO_LIMIT
        );
    }

    #[test]
    fn the_state_and_percent_of_a_day() {
        let budget = Some(1000.0);
        assert_eq!(percent_used(Some(333.0), budget), Some(33.3));
        assert_eq!(percent_used(Some(1500.0), budget), Some(150.0));
        assert_eq!(percent_used(None, budget), None);
        assert_eq!(budget_state(Some(10.0), None, 80.0), "no-budget");
        assert_eq!(budget_state(None, budget, 80.0), "unknown");
        assert_eq!(budget_state(Some(799.0), budget, 80.0), "ok");
        assert_eq!(budget_state(Some(800.0), budget, 80.0), "warning");
        assert_eq!(budget_state(Some(1000.0), budget, 80.0), "exhausted");
    }

    #[test]
    fn the_settings_in_force_fall_back_to_the_defaults() {
        assert_eq!(reset_time_in_force(Some(" 6:05 ")), "06:05");
        assert_eq!(reset_time_in_force(Some("24:00")), "00:00");
        assert_eq!(reset_time_in_force(Some("6:5")), "00:00");
        assert_eq!(reset_time_in_force(None), "00:00");
        assert_eq!(timezone_in_force(Some(" Europe/Berlin ")), "Europe/Berlin");
        assert_eq!(timezone_in_force(Some("Mars/Base")), "UTC");
        assert_eq!(warning_percent_in_force(Some("90")), 90.0);
        assert_eq!(warning_percent_in_force(Some("100")), 80.0);
        assert_eq!(warning_percent_in_force(Some("50.5")), 80.0);
        assert_eq!(stored_value(Some(" 2.5 ")), Some(2.5));
        assert_eq!(stored_value(Some("-1")), None);
        assert_eq!(stored_value(Some("")), None);
        assert_eq!(to_count(Some("12")), 12.0);
        assert_eq!(to_count(None), 0.0);
        assert_eq!(to_instant(Some("0")), None);
        assert_eq!(to_instant(Some("1767225600000")), Some(1_767_225_600_000));
    }

    #[test]
    fn queue_refusals_are_told_by_their_latest_stretch() {
        let start = DateTime::<Utc>::from_timestamp_millis(1_767_225_600_000).unwrap_or_default();
        let row =
            |reason: &str, surface: &str, count: f64, first: i64, last: i64| QueueRefusalRow {
                reason: reason.to_string(),
                surface: surface.to_string(),
                count,
                first_refused_at: after(start, first),
                last_refused_at: after(start, last),
            };
        let summary = summarize_queue_refusals(&[
            // Logs: an old stretch, then two keys' rows that run into each other.
            row("queue-backlogged", "otel-logs", 5.0, 0, 10),
            row("queue-backlogged", "otel-logs", 3.0, 60, 70),
            row("queue-backlogged", "otel-logs", 2.0, 80, 90),
            // Traces, the latest of all.
            row("queue-full", "otel-traces", 0.0, 100, 120),
            // Not the queue's, and a surface no signal's refusals are under.
            row("key-disabled", "otel-logs", 9.0, 0, 200),
            row("queue-full", "unnamed", 9.0, 0, 200),
        ]);
        assert_eq!(
            summary,
            vec![
                QueueRefusal {
                    signal: BudgetSignal::Traces,
                    kind: "queue-full",
                    refused_requests: 1.0,
                    first_refused_at: after(start, 100),
                    last_refused_at: after(start, 120),
                },
                QueueRefusal {
                    signal: BudgetSignal::Logs,
                    kind: "queue-backlogged",
                    refused_requests: 5.0,
                    first_refused_at: after(start, 60),
                    last_refused_at: after(start, 90),
                },
            ]
        );
    }

    #[test]
    fn names_are_ordered_as_people_read_them() {
        let mut names = vec!["beta", "Alpha", "alpha", "Gamma"];
        names.sort_by(|first, second| locale_order(first, second));
        assert_eq!(names, vec!["alpha", "Alpha", "beta", "Gamma"]);
    }

    #[tokio::test]
    async fn read_project_budget_status_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>>
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'IngBud', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ib-{}", pid.simple()))
        .execute(&pool)
        .await?;
        let status = read_project_budget_status(&pool, None, pid, Utc::now().timestamp_millis())
            .await
            .map_err(|e| format!("{e:?}"))?;
        assert!(status.is_object());
        Ok(())
    }
}
