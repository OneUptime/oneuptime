//! AI Insights' scan (Node's `Utils/AI/SRE/Insights`): the `AIInsight:ScanForInsights` job.
//!
//! Every 15 minutes the scan goes through the projects with AI Insights
//! (`enableAiInsights`) or a telemetry lane's insights switch on, runs the detectors each one
//! has on, files what they find through the store (one row per finding, refreshed while it
//! stays open, quiet for a while after a person resolves or dismisses it, at most
//! [`store::MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN`] new rows a project a scan), ends those whose
//! problem has stopped ([`over`]) and has those ask for attention that hurt somebody and last
//! ([`attention`]); the others are noted. What waits for a triage then gets one
//! ([`crate::insight_triage`]). Nothing runs while the server has AI Insights switched off.
//!
//! The detectors that run here are [`PORTED_INSIGHT_TYPES`]: AI Insights' new and rising
//! exceptions, trace latency regressions ([`latency`]), error log spikes, regressions right after a
//! deploy ([`deploys`]), the AI calls' bad answers, tool loops and cost regressions
//! ([`llm_bad_answers`], [`llm_tool_loops`], [`llm_costs`]), spikes of user frustration and Core
//! Web Vitals regressions in web and mobile apps ([`rum_frustration`], [`rum_web_vitals`]), drops
//! in their product funnels ([`product_funnel`]), its metric and data drift (each one look a day,
//! [`metric_drift`], [`data_drift`]) and the feature flag variants that regressed a service
//! ([`feature_flags`]); the Exceptions lane's missing stack traces, the Profiles lane's slow code,
//! the Traces lane's failing, slow and untraced operations (one look at the project's traces an
//! hour, shared by the lane's three detectors, [`lane_look`]), the Logs lane's error, missing and
//! noisy logs (one look at its logs an hour, [`logs`]) and the Metrics lane's high-cardinality
//! metrics, histogram buckets that do not fit, and missing metrics and request metrics (one look at
//! its metrics an hour, [`metrics`]): every one of Node's detectors, AI Insights' own
//! (`Detectors/Index.ts` `getAllDetectors`) and the telemetry lanes' (`getTelemetryAiDetectors`).
//! An hourly look at profiles, traces, logs or metrics reads a few services closely, which take
//! turns ([`turns`]).
//! Each detector runs as people's verdicts on what it filed tuned it
//! ([`crate::adaptive_autonomy::detectors`]): to a higher bar while they keep dismissing its
//! findings, and not at all while they dismiss nearly all. Before filing under the per-scan cap,
//! candidate findings are ranked by business & user impact priority ([`priority_ranker`],
//! [`impact_priority`]). Those that show one cause take one row, one triage and one fix: the
//! others wait behind the one that names the cause best ([`related`]). What a finding tells beside
//! its own service is what everybody may read ([`set_apart`]). A finding's fix pull request opens
//! on its own as the product's AI rules or AI Insights' fix switch say
//! ([`crate::code_fix::telemetry_ai_routing`], [`crate::code_fix::insight_fix_routing`]), and
//! deploy regressions trigger [`deploy_regression_responder`] (offending PR resolution,
//! deterministic Kubernetes rollback proposals via [`change_rollback`], one-click or opt-in
//! automatic Git revert PR creation, and privacy-safe PR regression alert comments).

pub mod about;
pub(crate) mod attention;
pub mod change_rollback;
pub mod connected_services;
pub mod data_drift;
pub mod deploy_regression_responder;
pub mod deploys;
pub mod error_logs;
pub mod exception_text;
pub mod exceptions;
pub mod feature_flags;
pub mod funnel_read;
pub mod impact_priority;
pub mod lane_look;
pub mod latency;
pub mod llm_bad_answers;
pub mod llm_calls;
pub mod llm_costs;
pub mod llm_tool_loops;
pub mod log_insight;
pub mod log_pattern;
pub mod logs;
pub mod looks;
pub mod metric_drift;
pub mod metric_insight;
pub mod metrics;
pub(crate) mod over;
pub mod priority_ranker;
pub mod product_funnel;
pub mod profiles;
pub mod related;
pub mod rum_frustration;
pub mod rum_ux;
pub mod rum_web_vitals;
pub mod scanner;
pub mod set_apart;
pub mod stack_traces;
pub mod store;
pub mod trace_insight;
pub mod traces;
pub mod turns;

use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::ai_tool_services::restricted_ai_services;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

pub use scanner::{InsightScanSummary, InsightScanner, ScannedProject};
pub use set_apart::SetApart;
pub use store::{UpsertCandidatesResult, MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN};

/// `AIInsightType.NewException`.
pub const NEW_EXCEPTION: &str = "NewException";
/// `AIInsightType.ExceptionSpike`.
pub const EXCEPTION_SPIKE: &str = "ExceptionSpike";
/// `AIInsightType.ErrorLogSpike`.
pub const ERROR_LOG_SPIKE: &str = "ErrorLogSpike";
/// `AIInsightType.ExceptionMissingStackTrace`.
pub const EXCEPTION_MISSING_STACK_TRACE: &str = "ExceptionMissingStackTrace";
/// `AIInsightType.ProfileHotspot`.
pub const PROFILE_HOTSPOT: &str = "ProfileHotspot";
/// `AIInsightType.TraceSlowOperation`.
pub const TRACE_SLOW_OPERATION: &str = "TraceSlowOperation";
/// `AIInsightType.TraceFailingOperation`.
pub const TRACE_FAILING_OPERATION: &str = "TraceFailingOperation";
/// `AIInsightType.TraceMissingTracing`.
pub const TRACE_MISSING_TRACING: &str = "TraceMissingTracing";
/// `AIInsightType.LogErrorPattern`.
pub const LOG_ERROR_PATTERN: &str = "LogErrorPattern";
/// `AIInsightType.LogMissingLogging`.
pub const LOG_MISSING_LOGGING: &str = "LogMissingLogging";
/// `AIInsightType.LogNoisyPattern`.
pub const LOG_NOISY_PATTERN: &str = "LogNoisyPattern";
/// `AIInsightType.TraceLatencyRegression`.
pub const TRACE_LATENCY_REGRESSION: &str = "TraceLatencyRegression";
/// `AIInsightType.DeployRegression`.
pub const DEPLOY_REGRESSION: &str = "DeployRegression";
/// `AIInsightType.LlmBadAnswerSpike`.
pub const LLM_BAD_ANSWER_SPIKE: &str = "LlmBadAnswerSpike";
/// `AIInsightType.LlmToolLoop`.
pub const LLM_TOOL_LOOP: &str = "LlmToolLoop";
/// `AIInsightType.LlmCostRegression`.
pub const LLM_COST_REGRESSION: &str = "LlmCostRegression";
/// `AIInsightType.FeatureFlagRegression`.
pub const FEATURE_FLAG_REGRESSION: &str = "FeatureFlagRegression";
/// `AIInsightType.MetricDrift`.
pub const METRIC_DRIFT: &str = "MetricDrift";
/// `AIInsightType.DataDrift`.
pub const DATA_DRIFT: &str = "DataDrift";
/// `AIInsightType.RumFrustrationSpike`.
pub const RUM_FRUSTRATION_SPIKE: &str = "RumFrustrationSpike";
/// `AIInsightType.RumWebVitalsRegression`.
pub const RUM_WEB_VITALS_REGRESSION: &str = "RumWebVitalsRegression";
/// `AIInsightType.ProductFunnelDrop`.
pub const PRODUCT_FUNNEL_DROP: &str = "ProductFunnelDrop";
/// `AIInsightType.MetricHighCardinality`.
pub const METRIC_HIGH_CARDINALITY: &str = "MetricHighCardinality";
/// `AIInsightType.MetricHistogramBuckets`.
pub const METRIC_HISTOGRAM_BUCKETS: &str = "MetricHistogramBuckets";
/// `AIInsightType.MetricMissingMetrics`.
pub const METRIC_MISSING_METRICS: &str = "MetricMissingMetrics";
/// `AIInsightType.MetricMissingRequestMetrics`.
pub const METRIC_MISSING_REQUEST_METRICS: &str = "MetricMissingRequestMetrics";

/// The insight types whose detectors run on this server.
#[cfg(any(test, feature = "testkit"))]
pub const PORTED_INSIGHT_TYPES: [&str; 26] = [
    NEW_EXCEPTION,
    EXCEPTION_SPIKE,
    TRACE_LATENCY_REGRESSION,
    ERROR_LOG_SPIKE,
    DEPLOY_REGRESSION,
    LLM_BAD_ANSWER_SPIKE,
    LLM_TOOL_LOOP,
    LLM_COST_REGRESSION,
    RUM_FRUSTRATION_SPIKE,
    RUM_WEB_VITALS_REGRESSION,
    PRODUCT_FUNNEL_DROP,
    METRIC_DRIFT,
    DATA_DRIFT,
    FEATURE_FLAG_REGRESSION,
    EXCEPTION_MISSING_STACK_TRACE,
    PROFILE_HOTSPOT,
    TRACE_FAILING_OPERATION,
    TRACE_SLOW_OPERATION,
    TRACE_MISSING_TRACING,
    LOG_ERROR_PATTERN,
    LOG_MISSING_LOGGING,
    LOG_NOISY_PATTERN,
    METRIC_HIGH_CARDINALITY,
    METRIC_HISTOGRAM_BUCKETS,
    METRIC_MISSING_METRICS,
    METRIC_MISSING_REQUEST_METRICS,
];

/// `AIInsightSeverity.High`.
pub const SEVERITY_HIGH: &str = "High";
/// `AIInsightSeverity.Medium`.
pub const SEVERITY_MEDIUM: &str = "Medium";
/// `AIInsightSeverity.Low`.
pub const SEVERITY_LOW: &str = "Low";

/// The place of a severity among the others, the worst first.
pub(crate) fn severity_rank(severity: &str) -> u8 {
    match severity {
        SEVERITY_HIGH => 0,
        SEVERITY_MEDIUM => 1,
        SEVERITY_LOW => 2,
        _ => 3,
    }
}

/// What the insights of a web application's own readings are of: the clicks and pages of its
/// visitors, and the steps of its funnels.
const OF_WEB_APPLICATIONS: [&str; 3] = [
    RUM_FRUSTRATION_SPIKE,
    RUM_WEB_VITALS_REGRESSION,
    PRODUCT_FUNNEL_DROP,
];

/// Whether an insight is about a resource that is no service, so that no service is looked for by
/// its name: a host or a cluster may be called like one. The insights of a web application's own
/// readings go by the application's name.
pub(crate) fn is_about_no_service(
    insight_type: &str,
    names_a_resource: bool,
    names_a_service: bool,
) -> bool {
    names_a_resource && !names_a_service && !OF_WEB_APPLICATIONS.contains(&insight_type)
}

/// One finding a detector hands the store (Node's `InsightCandidate`).
#[derive(Debug, Clone, PartialEq)]
pub struct InsightCandidate {
    /// `AIInsightType`.
    pub insight_type: &'static str,
    /// The finding's identity in its project: the row it refreshes while open.
    pub fingerprint: String,
    /// The row's title (plain text).
    pub title: String,
    /// The finding's evidence as a person reads it (Markdown).
    pub detail_markdown: String,
    /// `High`, `Medium` or `Low`.
    pub severity: &'static str,
    /// The evidence JSON the Dashboard and the triage read.
    pub evidence: Value,
    /// What it was found in, by name: a service, or a host, a cluster or another resource.
    pub service_name: Option<String>,
    /// What it is about: a resource of any kind, a data check for its table, or the project itself
    /// by its own id. Whoever may read that reads the insight ([`about`]). `None` where that is the
    /// service below, or where the finding does not tell.
    pub resource_id: Option<Uuid>,
    /// The service it was found in, when the id is a `Service`'s.
    pub telemetry_service_id: Option<Uuid>,
    /// The exception group it is about.
    pub telemetry_exception_id: Option<Uuid>,
    /// A trace showing it.
    pub trace_id: Option<String>,
    /// The metric it is about.
    pub metric_name: Option<String>,
}

impl InsightCandidate {
    /// Whether it is about a resource that is no service ([`is_about_no_service`]).
    pub(crate) fn is_about_no_service(&self) -> bool {
        is_about_no_service(
            self.insight_type,
            self.resource_id.is_some(),
            self.telemetry_service_id.is_some(),
        )
    }
}

/// What a detector reads a project's telemetry with, for one scan (Node's
/// `InsightScanContext`).
#[derive(Clone, Copy)]
pub struct DetectorContext<'a> {
    /// The server's database.
    pub pool: &'a PgPool,
    /// The telemetry database; the detectors that read it fail without one.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// The project scanned.
    pub project_id: Uuid,
    /// The scan's one clock: every window is measured from it.
    pub now: DateTime<Utc>,
    /// The Profiler's reads, as OneUptime: the detectors that read profiles fail without them.
    pub telemetry: Option<&'a (dyn crate::code_task::telemetry::TelemetryReads + 'static)>,
    /// The scan's cache, for what a detector keeps between scans (a change already checked);
    /// without one, a detector reads it all again.
    pub cache: Option<&'a (dyn ou_cache::AtomicCacheBackend + 'static)>,
    /// The same cache, for what the hourly looks remember of the services they read ([`turns`]);
    /// without one, a look knows of none before it.
    pub kept: Option<&'a (dyn ou_cache::CacheBackend + 'static)>,
    /// What the detector's thresholds are multiplied by (`sensitivityMultiplier`): raised for a
    /// detector whose findings people keep dismissing ([`crate::adaptive_autonomy::detectors`]),
    /// 1 for one nobody judged.
    pub sensitivity_multiplier: f64,
    /// What an insight tells of only when it is about it.
    pub set_apart: &'a SetApart,
}

impl<'a> DetectorContext<'a> {
    /// The telemetry database. A detector that reads it fails without one: that it found nothing
    /// would say that the problems it found before are gone.
    fn telemetry_database(&self) -> Result<&'a ClickHouseClient, String> {
        self.clickhouse
            .ok_or_else(|| "no telemetry database to read".to_string())
    }
}

/// The reads are a service, not data: only what the scan is about is printed.
impl std::fmt::Debug for DetectorContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DetectorContext")
            .field("project_id", &self.project_id)
            .field("now", &self.now)
            .field("reads_profiles", &self.telemetry.is_some())
            .field("sensitivity_multiplier", &self.sensitivity_multiplier)
            .finish_non_exhaustive()
    }
}

/// A deterministic sensor over one project's telemetry (Node's `InsightDetector`).
#[async_trait]
pub trait InsightDetector: Send + Sync + std::fmt::Debug {
    /// The `AIInsightType` it files.
    fn insight_type(&self) -> &'static str;

    /// What it finds in the project now.
    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String>;
}

/// The project's services whose company AI tool's conversations only owners and admins read
/// (`LlmConversationPrivacy.getRestrictedServiceIds`), a deleted connection's too, lower-cased:
/// a detector leaves them out, since an insight is read by people who may not read those, and so
/// does whatever else OneUptime reads for others.
pub async fn restricted_service_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<HashSet<String>, String> {
    let services = restricted_ai_services(pool, project_id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(services.iter().map(Uuid::to_string).collect())
}

/// A time as ClickHouse reads a `DateTime64(9)` parameter (UTC).
pub(crate) fn clickhouse_time(at: DateTime<Utc>) -> String {
    ou_db_ch::format_clickhouse_datetime64(at)
}

/// JavaScript's `toFixed`: `digits` decimals, an exact half of the last one away from zero
/// (where Rust's formatting breaks it to even).
pub(crate) fn to_fixed(value: f64, digits: usize) -> String {
    let value = if value.is_finite() { value } else { 0.0 };
    crate::production_review::composer::text::to_fixed(value, digits)
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod coverage_tests;
