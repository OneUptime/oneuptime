//! The run of `AIInsight:ScanForInsights` (Node's `InsightScanner.scanAllProjects`).
//!
//! The projects are gone through in id order, [`INSIGHT_SCAN_CONCURRENCY`] at a time, from
//! after the last project the previous run started (its cursor, kept a day in the cache) round
//! to it, and no project is started once the run is out of time: a large server is gone round
//! over several runs, each project once a round. Where a run got to is kept at that moment, not
//! once the projects it still looks at are done: one of them may take longer than the run has.

use std::collections::HashSet;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures::future::{select, Either};
use futures::stream::{self, StreamExt};
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::correlator::{is_duplicate_fix_suppressed, read_episode_key};
use super::data_drift::{DataDriftDetector, DATA_DRIFT_LOOK};
use super::deploy_regression_responder::respond_to_deploy_regression;
use super::deploys::DeployRegressionDetector;
use super::error_logs::ErrorLogSpikeDetector;
use super::exceptions::{ExceptionSpikeDetector, NewExceptionDetector};
use super::feature_flags::FeatureFlagRegressionDetector;
use super::lane_look::{LookKindDetector, SharedLook};
use super::latency::TraceLatencyRegressionDetector;
use super::llm_bad_answers::LlmBadAnswerSpikeDetector;
use super::llm_costs::LlmCostRegressionDetector;
use super::llm_tool_loops::LlmToolLoopDetector;
use super::logs::LogLook;
use super::looks::{claim_look, LookSchedule};
use super::metric_drift::{MetricDriftDetector, METRIC_DRIFT_LOOK};
use super::metrics::MetricLook;
use super::priority_ranker::rank_candidates_for_scan;
use super::product_funnel::ProductFunnelDropDetector;
use super::profiles::ProfileHotspotDetector;
use super::rum_frustration::RumFrustrationSpikeDetector;
use super::rum_web_vitals::RumWebVitalsRegressionDetector;
use super::stack_traces::ExceptionMissingStackTraceDetector;
use super::store::{
    find_stranded_detected_insights, route_new_insight, upsert_candidates, STATUS_DETECTED,
    STATUS_FIX_OPENED,
};
use super::traces::TraceLook;
use super::turns::{come_first, StillFound};
use super::{
    DetectorContext, InsightCandidate, InsightDetector, SetApart, DEPLOY_REGRESSION,
    LOG_ERROR_PATTERN, LOG_MISSING_LOGGING, LOG_NOISY_PATTERN, METRIC_HIGH_CARDINALITY,
    METRIC_HISTOGRAM_BUCKETS, METRIC_MISSING_METRICS, METRIC_MISSING_REQUEST_METRICS,
    TRACE_FAILING_OPERATION, TRACE_LATENCY_REGRESSION, TRACE_MISSING_TRACING, TRACE_SLOW_OPERATION,
};
use crate::adaptive_autonomy::detectors::LOWEST_BAR;
use crate::adaptive_autonomy::kept::Kept;
use crate::code_fix::insight_fix_routing::{route_new_latency_fix, start_waiting_code_fault_fixes};
use crate::code_fix::telemetry_ai_routing::start_waiting_fixes;
use crate::code_task::telemetry::TelemetryReads;
use crate::code_task::CodeTaskApiState;
use crate::insight_triage::start_waiting_triages;
use crate::investigation_start::InvestigationStarter;
use crate::service::ProjectLlm;
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// How many projects are scanned at once.
pub const INSIGHT_SCAN_CONCURRENCY: usize = 5;

/// How many projects are read a page.
pub const INSIGHT_SCAN_PAGE_SIZE: i64 = 100;

/// The cache key of where the last run stopped (Node's `ai-insight-scan` namespace's
/// `cursor`, as Node's cache writes it).
pub const INSIGHT_SCAN_CURSOR_KEY: &str = "ai-insight-scan-cursor";

/// How long the cursor is kept.
pub const INSIGHT_SCAN_CURSOR_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// How often a run looks whether it is out of time while the projects it started are looked at.
const TIME_CHECK: Duration = Duration::from_secs(1);

/// The Profiles lane's look: once an hour (`TELEMETRY_AI_LANES.Profile.scanEveryMinutes`).
pub const PROFILE_LANE_LOOK: LookSchedule = LookSchedule::every(60);

/// The Traces lane's look: once an hour (`TELEMETRY_AI_LANES.Trace.scanEveryMinutes`).
pub const TRACE_LANE_LOOK: LookSchedule = LookSchedule::every(60);

/// The Logs lane's look: once an hour (`TELEMETRY_AI_LANES.Log.scanEveryMinutes`).
pub const LOG_LANE_LOOK: LookSchedule = LookSchedule::every(60);

/// The Metrics lane's look: once an hour (`TELEMETRY_AI_LANES.Metric.scanEveryMinutes`).
pub const METRIC_LANE_LOOK: LookSchedule = LookSchedule::every(60);

/// The Exceptions lane's look: every 15 minutes, which is every scan.
pub const EXCEPTION_LANE_LOOK: LookSchedule = LookSchedule::every(15);

/// A lane's look (`getLaneLook`): when its detectors run, and its problems are worked on.
pub fn look_of_lane(lane: TelemetryAiLane) -> LookSchedule {
    match lane {
        TelemetryAiLane::Profile => PROFILE_LANE_LOOK,
        TelemetryAiLane::Trace => TRACE_LANE_LOOK,
        TelemetryAiLane::Exception => EXCEPTION_LANE_LOOK,
        TelemetryAiLane::Log => LOG_LANE_LOOK,
        TelemetryAiLane::Metric => METRIC_LANE_LOOK,
    }
}

/// A project with the switches the scan reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScannedProject {
    /// `_id`.
    pub id: Uuid,
    /// "Watch telemetry for problems": AI Insights' own detectors.
    pub enable_ai_insights: bool,
    /// The Profiles lane's insights.
    pub enable_profile_insights: bool,
    /// The Traces lane's insights.
    pub enable_trace_insights: bool,
    /// The Exceptions lane's insights: new and rising exceptions, and missing stack traces.
    pub enable_exception_insights: bool,
    /// The Logs lane's insights.
    pub enable_log_insights: bool,
    /// The Metrics lane's insights.
    pub enable_metric_insights: bool,
}

impl ScannedProject {
    /// Whether the scan has anything to do for the project (Node's `isScanned`): AI Insights,
    /// or a lane's insights, on.
    pub fn is_scanned(&self) -> bool {
        self.enable_ai_insights
            || self.enable_profile_insights
            || self.enable_trace_insights
            || self.enable_exception_insights
            || self.enable_log_insights
            || self.enable_metric_insights
    }

    /// The looks that run less often than every scan, each schedule once (`claimDueLooks`):
    /// AI Insights' daily metric and data drift while it is on, and the Profiles, Traces, Logs
    /// and Metrics lanes' hourly one while a lane is.
    pub fn looks(&self) -> Vec<LookSchedule> {
        let mut looks = Vec::new();
        for (on, look) in [
            (self.enable_ai_insights, METRIC_DRIFT_LOOK),
            (self.enable_ai_insights, DATA_DRIFT_LOOK),
            (self.enable_profile_insights, PROFILE_LANE_LOOK),
            (self.enable_trace_insights, TRACE_LANE_LOOK),
            (self.enable_log_insights, LOG_LANE_LOOK),
            (self.enable_metric_insights, METRIC_LANE_LOOK),
        ] {
            if on && !look.is_on_every_scan() && !looks.contains(&look) {
                looks.push(look);
            }
        }
        looks
    }

    /// The detectors that run for the project, each kind once (Node's `getDetectorsForProject`): AI
    /// Insights' while it is on, in Node's order - the likeliest code problems first, so the
    /// per-scan cap drops the softest findings - its metric and data drift only when their daily
    /// look is due, its feature flag regressions last; then each lane's while that is on and its
    /// look is due (`is_due`) - the Profiles lane's slow code; the Traces lane's failing, slow and
    /// untraced operations, the three sharing one look at the project's traces; the Exceptions
    /// lane's AI Insights' own two and the services whose exceptions carry no stack trace; the Logs
    /// lane's error, missing and noisy logs, the three sharing one look at the project's logs; and
    /// the Metrics lane's high-cardinality metrics, histogram buckets that do not fit, and missing
    /// metrics and request metrics, the four sharing one look at the project's metrics.
    pub fn detectors(
        &self,
        is_due: &dyn Fn(LookSchedule) -> bool,
    ) -> Vec<Box<dyn InsightDetector>> {
        let mut detectors: Vec<Box<dyn InsightDetector>> = Vec::new();
        if self.enable_ai_insights {
            detectors.push(Box::new(NewExceptionDetector));
            detectors.push(Box::new(ExceptionSpikeDetector));
            detectors.push(Box::new(TraceLatencyRegressionDetector));
            detectors.push(Box::new(ErrorLogSpikeDetector));
            detectors.push(Box::new(DeployRegressionDetector));
            detectors.push(Box::new(LlmBadAnswerSpikeDetector));
            detectors.push(Box::new(LlmToolLoopDetector));
            detectors.push(Box::new(LlmCostRegressionDetector));
            detectors.push(Box::new(RumFrustrationSpikeDetector));
            detectors.push(Box::new(RumWebVitalsRegressionDetector));
            detectors.push(Box::new(ProductFunnelDropDetector));
            // Two weeks of every series: read once a day, not every scan.
            if is_due(METRIC_DRIFT_LOOK) {
                detectors.push(Box::new(MetricDriftDetector));
            }
            if is_due(DATA_DRIFT_LOOK) {
                detectors.push(Box::new(DataDriftDetector));
            }
            detectors.push(Box::new(FeatureFlagRegressionDetector));
        }
        if self.enable_profile_insights && is_due(PROFILE_LANE_LOOK) {
            detectors.push(Box::new(ProfileHotspotDetector));
        }
        if self.enable_trace_insights && is_due(TRACE_LANE_LOOK) {
            let look = SharedLook::new(TraceLook);
            for insight_type in [
                TRACE_FAILING_OPERATION,
                TRACE_SLOW_OPERATION,
                TRACE_MISSING_TRACING,
            ] {
                detectors.push(Box::new(LookKindDetector::new(insight_type, &look)));
            }
        }
        if self.enable_exception_insights && is_due(EXCEPTION_LANE_LOOK) {
            if !self.enable_ai_insights {
                detectors.push(Box::new(NewExceptionDetector));
                detectors.push(Box::new(ExceptionSpikeDetector));
            }
            detectors.push(Box::new(ExceptionMissingStackTraceDetector));
        }
        if self.enable_log_insights && is_due(LOG_LANE_LOOK) {
            let look = SharedLook::new(LogLook);
            for insight_type in [LOG_ERROR_PATTERN, LOG_MISSING_LOGGING, LOG_NOISY_PATTERN] {
                detectors.push(Box::new(LookKindDetector::new(insight_type, &look)));
            }
        }
        if self.enable_metric_insights && is_due(METRIC_LANE_LOOK) {
            let look = SharedLook::new(MetricLook);
            for insight_type in [
                METRIC_HIGH_CARDINALITY,
                METRIC_HISTOGRAM_BUCKETS,
                METRIC_MISSING_METRICS,
                METRIC_MISSING_REQUEST_METRICS,
            ] {
                detectors.push(Box::new(LookKindDetector::new(insight_type, &look)));
            }
        }
        detectors
    }
}

/// What one run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InsightScanSummary {
    /// Why nothing ran, when nothing did.
    pub skipped: Option<String>,
    /// The projects scanned.
    pub projects_scanned: u64,
    /// The insights created.
    pub created: u64,
    /// The open insights refreshed.
    pub refreshed: u64,
    /// The findings a person closed too recently.
    pub suppressed: u64,
    /// The new findings past a project's per-scan cap.
    pub dropped_by_cap: u64,
    /// The insights moved from `Detected` to `ActionRequired`.
    pub routed: u64,
    /// The triages started.
    pub triages: u64,
    /// The pull requests OneUptime AI opened on its own.
    pub fixes: u64,
    /// Whether the run stopped before every project was reached.
    pub stopped_early: bool,
}

impl InsightScanSummary {
    fn add(&mut self, project: &ProjectScanSummary) {
        self.projects_scanned += 1;
        self.created += project.created;
        self.refreshed += project.refreshed;
        self.suppressed += project.suppressed;
        self.dropped_by_cap += project.dropped_by_cap;
        self.routed += project.routed;
        self.triages += project.triages;
        self.fixes += project.fixes;
    }
}

/// What one project's scan did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectScanSummary {
    /// The insights created.
    pub created: u64,
    /// The open insights refreshed.
    pub refreshed: u64,
    /// The findings a person closed too recently.
    pub suppressed: u64,
    /// The new findings past the per-scan cap.
    pub dropped_by_cap: u64,
    /// The insights moved from `Detected` to `ActionRequired`, stranded ones included.
    pub routed: u64,
    /// The triages started.
    pub triages: u64,
    /// The pull requests OneUptime AI opened on its own.
    pub fixes: u64,
}

/// The `AIInsight:ScanForInsights` job.
#[derive(Clone)]
pub struct InsightScanner {
    pool: PgPool,
    clickhouse: Option<ClickHouseClient>,
    server_products: ServerProducts,
    cache: Option<Arc<dyn CacheBackend>>,
    /// The projects' AI service: with it, the insights that wait for a triage get one.
    project_llm: Option<Arc<dyn ProjectLlm>>,
    /// The Profiler's reads: with them, the Profiles lane finds slow code.
    telemetry: Option<Arc<dyn TelemetryReads>>,
    /// Where a lane's look is claimed for a project's period; without it the clock decides.
    look_claims: Option<Arc<dyn AtomicCacheBackend>>,
    /// Code's state: with it, OneUptime AI opens the pull requests the products' AI rules and
    /// AI Insights' fix switch let it open on its own.
    code: Option<Arc<CodeTaskApiState>>,
}

impl std::fmt::Debug for InsightScanner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InsightScanner").finish_non_exhaustive()
    }
}

struct RoundState {
    /// Where the previous run stopped.
    start_after: Option<Uuid>,
    /// The last project this run started, in id order.
    last_started: Option<Uuid>,
    /// It stopped before every project was reached.
    stopped: bool,
    /// Where it got to is in the cache, for the next run.
    is_place_kept: bool,
    summary: InsightScanSummary,
}

impl RoundState {
    /// Whether the run starts `project`, the next in id order; it stops once it is out of time.
    fn starts(&mut self, project: &ScannedProject, out_of_time: &dyn Fn() -> bool) -> bool {
        if self.stopped || out_of_time() {
            self.stopped = true;
            return false;
        }
        // Every project before it has started too.
        self.last_started = Some(project.id);
        true
    }
}

impl InsightScanner {
    /// A scanner of the server's projects. Without ClickHouse the detectors that read
    /// telemetry there find nothing (and say so in the log); without a cache every run starts
    /// from the first project.
    pub fn new(
        pool: PgPool,
        clickhouse: Option<ClickHouseClient>,
        server_products: ServerProducts,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            server_products,
            cache,
            project_llm: None,
            telemetry: None,
            code: None,
            look_claims: None,
        }
    }

    /// Claims the lanes' looks in `claims` (Node's `InsightScanSchedule.claimLook`), so an
    /// hourly look runs on a project's first scan of the hour, wherever it sits in the list.
    #[must_use]
    pub fn with_look_claims(mut self, claims: Arc<dyn AtomicCacheBackend>) -> Self {
        self.look_claims = Some(claims);
        self
    }

    /// Reads profiles with the Profiler's own reads, as OneUptime.
    #[must_use]
    pub fn with_telemetry_reads(mut self, telemetry: Arc<dyn TelemetryReads>) -> Self {
        self.telemetry = Some(telemetry);
        self
    }

    /// Triages what is found with the projects' AI service.
    #[must_use]
    pub fn with_project_llm(mut self, project_llm: Arc<dyn ProjectLlm>) -> Self {
        self.project_llm = Some(project_llm);
        self
    }

    /// Opens, through Code, the pull requests the products' AI rules and AI Insights' fix
    /// switch let OneUptime AI open on its own.
    #[must_use]
    pub fn with_code_fixes(mut self, code: Arc<CodeTaskApiState>) -> Self {
        self.code = Some(code);
        self
    }

    /// One run across the projects with AI Insights or a lane on. `out_of_time` says when no
    /// further project may start. Never fails: a project's failure is logged and the run goes
    /// on.
    pub async fn scan_all_projects(
        &self,
        out_of_time: &(dyn Fn() -> bool + Send + Sync),
    ) -> InsightScanSummary {
        // No finding is looked for, nor written, while the server has AI Insights off.
        if let Some(reason) = self
            .server_products
            .off_reason_of_server_work(ProductKey::AIInsights)
            .await
        {
            return InsightScanSummary {
                skipped: Some(format!(
                    "AI Insights is switched off on this server ({reason:?})"
                )),
                ..InsightScanSummary::default()
            };
        }

        // What the lanes' looks go by without a cache: when the run began.
        let run_started_at = Utc::now();
        let start_after = self.read_cursor().await;
        let round = Mutex::new(RoundState {
            start_after,
            last_started: None,
            stopped: false,
            is_place_kept: false,
            summary: InsightScanSummary::default(),
        });
        let scan = pin!(self.go_round(&round, out_of_time, run_started_at));
        let time = pin!(self.keep_place_once_out_of_time(&round, out_of_time));
        if let Either::Right(((), scan)) = select(scan, time).await {
            scan.await;
        }

        let mut summary = round.lock().summary.clone();
        summary.stopped_early = round.lock().stopped;
        if summary.stopped_early {
            self.keep_place(&round).await;
        } else {
            // Every project was reached: the next run starts from the top.
            self.save_cursor(None).await;
        }
        summary
    }

    /// Goes through the projects after the last one that the previous run started, then through
    /// those before it, until every one was started or the run stops.
    async fn go_round(
        &self,
        round: &Mutex<RoundState>,
        out_of_time: &(dyn Fn() -> bool + Send + Sync),
        run_started_at: DateTime<Utc>,
    ) {
        let start_after = round.lock().start_after;
        let passes = match start_after {
            Some(cursor) => vec![(Some(cursor), None), (None, Some(cursor))],
            None => vec![(None, None)],
        };
        for (after, before) in passes {
            self.scan_pass(after, before, round, out_of_time, run_started_at)
                .await;
            if round.lock().stopped {
                return;
            }
        }
    }

    /// Keeps the place as soon as the run is out of time. The projects it still looks at may
    /// never be done, and the job is then dropped with them; the next run goes on after them.
    async fn keep_place_once_out_of_time(
        &self,
        round: &Mutex<RoundState>,
        out_of_time: &(dyn Fn() -> bool + Send + Sync),
    ) {
        while !out_of_time() {
            tokio::time::sleep(TIME_CHECK).await;
        }
        self.keep_place(round).await;
    }

    /// Keeps where a run that starts no further project got to: the last project it started, or
    /// where it began itself (Node's `stopRound`).
    async fn keep_place(&self, round: &Mutex<RoundState>) {
        let place = {
            let state = round.lock();
            if state.is_place_kept {
                return;
            }
            state.last_started.or(state.start_after)
        };
        self.save_cursor(place).await;
        round.lock().is_place_kept = true;
    }

    async fn scan_pass(
        &self,
        after: Option<Uuid>,
        before: Option<Uuid>,
        round: &Mutex<RoundState>,
        out_of_time: &(dyn Fn() -> bool + Send + Sync),
        run_started_at: chrono::DateTime<Utc>,
    ) {
        let mut after = after;
        loop {
            if out_of_time() {
                round.lock().stopped = true;
                return;
            }
            let page = match self.list_projects(after).await {
                Ok(page) => page,
                Err(error) => {
                    tracing::error!(
                        error = %error,
                        "AI Insights: could not list the projects to scan; the next run carries on from here"
                    );
                    round.lock().stopped = true;
                    return;
                }
            };
            let page_len = page.len();
            let is_past_end =
                |project: &ScannedProject| before.is_some_and(|end| project.id >= end);
            let reached_end = page.iter().any(is_past_end);
            let to_scan: Vec<ScannedProject> = page
                .iter()
                .filter(|project| !is_past_end(project) && project.is_scanned())
                .copied()
                .collect();

            stream::iter(to_scan)
                .for_each_concurrent(INSIGHT_SCAN_CONCURRENCY, |project| async move {
                    if !round.lock().starts(&project, out_of_time) {
                        self.keep_place(round).await;
                        return;
                    }
                    let summary = self
                        .scan_project_in_run(&project, run_started_at, out_of_time)
                        .await;
                    round.lock().summary.add(&summary);
                })
                .await;

            if round.lock().stopped
                || page_len < usize::try_from(INSIGHT_SCAN_PAGE_SIZE).unwrap_or(usize::MAX)
                || reached_end
            {
                return;
            }
            after = page.last().map(|project| project.id);
        }
    }

    /// A page of the projects after `after`, in id order, with the switches the scan reads
    /// (Node's `listProjectsToScan`).
    pub async fn list_projects(
        &self,
        after: Option<Uuid>,
    ) -> Result<Vec<ScannedProject>, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id",
                      COALESCE("enableAiInsights", FALSE) AS "enableAiInsights",
                      COALESCE("enableProfileInsights", FALSE) AS "enableProfileInsights",
                      COALESCE("enableTraceInsights", FALSE) AS "enableTraceInsights",
                      COALESCE("enableExceptionInsights", FALSE) AS "enableExceptionInsights",
                      COALESCE("enableLogInsights", FALSE) AS "enableLogInsights",
                      COALESCE("enableMetricInsights", FALSE) AS "enableMetricInsights"
               FROM "Project"
               WHERE "deletedAt" IS NULL AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(INSIGHT_SCAN_PAGE_SIZE)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(ScannedProject {
                    id: row.try_get("_id")?,
                    enable_ai_insights: row.try_get("enableAiInsights")?,
                    enable_profile_insights: row.try_get("enableProfileInsights")?,
                    enable_trace_insights: row.try_get("enableTraceInsights")?,
                    enable_exception_insights: row.try_get("enableExceptionInsights")?,
                    enable_log_insights: row.try_get("enableLogInsights")?,
                    enable_metric_insights: row.try_get("enableMetricInsights")?,
                })
            })
            .collect()
    }

    /// One project's scan (Node's `scanProjectForInsights`): the insights an earlier scan left
    /// `Detected` are routed first, then every detector runs on its own - one failing does not
    /// blind the others - the new rows are routed, and what waits for a triage gets one.
    pub async fn scan_project(&self, project: &ScannedProject) -> ProjectScanSummary {
        self.scan_project_in_run(project, Utc::now(), &|| false)
            .await
    }

    /// The same, in a run that began at `run_started_at` and has time until `out_of_time` says
    /// otherwise.
    async fn scan_project_in_run(
        &self,
        project: &ScannedProject,
        run_started_at: chrono::DateTime<Utc>,
        out_of_time: &(dyn Fn() -> bool + Send + Sync),
    ) -> ProjectScanSummary {
        let (mut summary, due) = self.find_insights(project, run_started_at).await;
        let still_found = match self.cache.as_deref() {
            Some(cache) => StillFound::load(cache, project.id).await,
            None => StillFound::default(),
        };
        if let Some(project_llm) = &self.project_llm {
            let starter = InvestigationStarter {
                pool: &self.pool,
                project_llm: Some(project_llm.as_ref()),
                server_products: None,
            };
            match start_waiting_triages(&starter, project.id, &still_found).await {
                Ok(triages) => summary.triages = triages,
                Err(error) => tracing::error!(
                    project_id = %project.id,
                    error = %error,
                    "AI Insights: could not start the triages that wait; the next scan starts them"
                ),
            }
        }
        if let Some(code) = &self.code {
            // A product's pull requests are opened on its own look (`getLaneLook`).
            let is_lane_due = |lane: TelemetryAiLane| {
                let look = look_of_lane(lane);
                look.is_on_every_scan() || due.contains(&look)
            };
            let sweep =
                start_waiting_fixes(code, project.id, &still_found, &is_lane_due, out_of_time);
            match sweep.await {
                Ok(sweep) => summary.fixes += sweep.fixes_started,
                Err(error) => tracing::error!(
                    project_id = %project.id,
                    error = %error,
                    "AI: could not open the pull requests that wait; the next scan opens them"
                ),
            }
            match start_waiting_code_fault_fixes(code, project.id).await {
                Ok(opened) => summary.fixes += opened,
                Err(error) => tracing::error!(
                    project_id = %project.id,
                    error = %error,
                    "AI Insights: could not open the fixes code faults wait for; the next scan opens them"
                ),
            }
        }
        summary
    }

    /// The project's findings, filed and routed, and the looks of this scan that were due.
    async fn find_insights(
        &self,
        project: &ScannedProject,
        run_started_at: chrono::DateTime<Utc>,
    ) -> (ProjectScanSummary, Vec<LookSchedule>) {
        let mut summary = ProjectScanSummary::default();
        let now = Utc::now();
        let mut dispatched_fix_episodes: HashSet<String> = HashSet::new();
        let project_flags = self.read_project_response_flags(project.id).await;

        match find_stranded_detected_insights(&self.pool, project.id).await {
            Ok(stranded_ids) => {
                for insight_id in stranded_ids {
                    self.route_single_insight(
                        project.id,
                        insight_id,
                        project_flags,
                        now,
                        &mut dispatched_fix_episodes,
                        &mut summary,
                    )
                    .await;
                }
            }
            Err(error) => tracing::error!(
                project_id = %project.id,
                error = %error,
                "AI Insights: could not route the insights an earlier scan left Detected; continuing with the scan"
            ),
        }

        let set_apart = match SetApart::read(&self.pool, project.id).await {
            Ok(set_apart) => set_apart,
            Err(error) => {
                tracing::error!(
                    project_id = %project.id,
                    error = %error,
                    "AI Insights: could not read which resources are set apart from somebody in the project; the next scan looks for findings again"
                );
                return (summary, Vec::new());
            }
        };

        // A look that runs less often than every scan runs on the project's first scan of its
        // period (`claimDueLooks`).
        let mut due: Vec<LookSchedule> = Vec::new();
        for look in project.looks() {
            if claim_look(
                self.look_claims.as_deref(),
                project.id,
                look,
                now,
                run_started_at,
            )
            .await
            {
                due.push(look);
            }
        }
        let is_due = |look: LookSchedule| look.is_on_every_scan() || due.contains(&look);
        let ctx = DetectorContext {
            pool: &self.pool,
            clickhouse: self.clickhouse.as_ref(),
            project_id: project.id,
            now,
            telemetry: self.telemetry.as_deref(),
            cache: self.look_claims.as_deref(),
            kept: self.cache.as_deref(),
            sensitivity_multiplier: LOWEST_BAR,
            suppressed_fingerprints: &[],
            set_apart: &set_apart,
        };
        let kept = self.cache.as_deref().map(Kept);
        let mut candidates: Vec<InsightCandidate> = Vec::new();
        for detector in project.detectors(&is_due) {
            let insight_type = detector.insight_type();
            // How people's verdicts on what the detector filed tuned it (Node's
            // `getAllDetectorTunings`): as nobody judged it when nothing is kept, or no cache answers.
            let tuning = match kept {
                Some(kept) => kept.detector_tuning(project.id, insight_type).await,
                None => None,
            };
            if tuning.as_ref().is_some_and(|tuning| tuning.is_silenced) {
                tracing::debug!(
                    project_id = %project.id,
                    insight_type,
                    "AI Insights: the detector is silenced by people's verdicts on what it filed"
                );
                continue;
            }
            let silenced: &[String] = tuning
                .as_ref()
                .map_or(&[], |tuning| tuning.silenced_findings.as_slice());
            let tuned = DetectorContext {
                sensitivity_multiplier: tuning.as_ref().map_or(LOWEST_BAR, |tuning| tuning.bar),
                suppressed_fingerprints: silenced,
                ..ctx
            };
            match detector.detect(&tuned).await {
                // A finding people silenced is not filed again.
                Ok(found) => candidates.extend(
                    found
                        .into_iter()
                        .filter(|candidate| !silenced.contains(&candidate.fingerprint)),
                ),
                Err(error) => tracing::error!(
                    project_id = %project.id,
                    insight_type = detector.insight_type(),
                    error = %error,
                    "AI Insights: a detector failed; continuing with the others"
                ),
            }
        }
        if candidates.is_empty() {
            return (summary, due);
        }

        // Rank candidate findings by business & user impact priority before applying
        // the per-scan cap so highest-impact findings survive and carry `evidence.impactPriority`.
        let ranked_candidates = rank_candidates_for_scan(
            &self.pool,
            self.clickhouse.as_ref(),
            project.id,
            &candidates,
            now,
            &set_apart,
        )
        .await;

        let result =
            upsert_candidates(&self.pool, project.id, &ranked_candidates, now, &set_apart).await;
        summary.created = result.created.len() as u64;
        summary.refreshed = result.refreshed;
        summary.suppressed = result.suppressed;
        summary.dropped_by_cap = result.dropped_by_cap;
        if let Some(cache) = self.cache.as_deref() {
            come_first(cache, project.id, &result.past_cap).await;
        }
        for insight_id in result.created {
            self.route_single_insight(
                project.id,
                insight_id,
                project_flags,
                now,
                &mut dispatched_fix_episodes,
                &mut summary,
            )
            .await;
        }
        (summary, due)
    }

    async fn read_project_response_flags(&self, project_id: Uuid) -> (bool, bool) {
        let row = sqlx::query(
            r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi",
                      COALESCE("enableInsightFixTasks", FALSE) AS "enableInsightFixTasks"
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await;
        match row {
            Ok(Some(row)) => (
                row.try_get::<bool, _>("enableAi").unwrap_or(true),
                row.try_get::<bool, _>("enableInsightFixTasks")
                    .unwrap_or(false),
            ),
            _ => (true, false),
        }
    }

    /// Routes one newly created or stranded `Detected` insight (Node's `routeNewInsight`):
    /// respects correlated-episode duplicate suppression, dispatches `DeployRegressionResponder`
    /// for `DeployRegression` insights and `route_new_latency_fix` for `TraceLatencyRegression`,
    /// and transitions `Detected -> FixOpened` (if a fix run was queued) or `ActionRequired`.
    async fn route_single_insight(
        &self,
        project_id: Uuid,
        insight_id: Uuid,
        (enable_ai, enable_insight_fix_tasks): (bool, bool),
        now: DateTime<Utc>,
        dispatched_fix_episodes: &mut HashSet<String>,
        summary: &mut ProjectScanSummary,
    ) {
        let row = match sqlx::query(
            r#"SELECT "insightType", "evidence"
               FROM "AIInsight"
               WHERE "_id" = $1 AND "projectId" = $2 AND "status" = $3 AND "deletedAt" IS NULL"#,
        )
        .bind(insight_id)
        .bind(project_id)
        .bind(STATUS_DETECTED)
        .fetch_optional(&self.pool)
        .await
        {
            Ok(Some(row)) => row,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(
                    project_id = %project_id,
                    insight_id = %insight_id,
                    error = %error,
                    "AI Insights: could not read a new insight before routing"
                );
                return;
            }
        };

        let insight_type: String = row
            .try_get::<Option<String>, _>("insightType")
            .ok()
            .flatten()
            .unwrap_or_default();
        let evidence: Option<Value> = row.try_get("evidence").ok().flatten();
        let episode_key = read_episode_key(evidence.as_ref());
        let suppressed_by_correlation = is_duplicate_fix_suppressed(evidence.as_ref())
            || episode_key
                .as_deref()
                .is_some_and(|key| dispatched_fix_episodes.contains(key));

        if !suppressed_by_correlation && insight_type == DEPLOY_REGRESSION {
            let response = respond_to_deploy_regression(
                &self.pool,
                self.clickhouse.as_ref(),
                self.code.as_deref(),
                self.look_claims.as_deref(),
                project_id,
                insight_id,
                enable_ai,
                enable_insight_fix_tasks,
                now,
            )
            .await;

            if let Some(fix_run_id) = response.fix_ai_run_id {
                if let Some(key) = episode_key {
                    dispatched_fix_episodes.insert(key);
                }
                match sqlx::query(
                    r#"UPDATE "AIInsight"
                       SET "status" = $2, "fixAiRunId" = $3, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND "status" = $4 AND "deletedAt" IS NULL"#,
                )
                .bind(insight_id)
                .bind(STATUS_FIX_OPENED)
                .bind(fix_run_id)
                .bind(STATUS_DETECTED)
                .execute(&self.pool)
                .await
                {
                    Ok(updated) if updated.rows_affected() > 0 => {
                        summary.routed += 1;
                        summary.fixes += 1;
                        return;
                    }
                    Ok(_) => return,
                    Err(error) => {
                        tracing::error!(
                            project_id = %project_id,
                            insight_id = %insight_id,
                            error = %error,
                            "AI Insights: could not move deploy regression insight to FixOpened"
                        );
                        return;
                    }
                }
            }
        }

        match route_new_insight(&self.pool, insight_id).await {
            Ok(true) => summary.routed += 1,
            Ok(false) => return,
            Err(error) => {
                tracing::error!(
                    project_id = %project_id,
                    insight_id = %insight_id,
                    error = %error,
                    "AI Insights: could not route a new insight; the next scan routes it"
                );
                return;
            }
        }

        if suppressed_by_correlation || insight_type != TRACE_LATENCY_REGRESSION {
            return;
        }
        let Some(code) = &self.code else {
            return;
        };
        match route_new_latency_fix(code, project_id, insight_id).await {
            Ok(Some(_)) => {
                if let Some(key) = episode_key {
                    dispatched_fix_episodes.insert(key);
                }
                summary.fixes += 1;
            }
            Ok(None) => {}
            Err(error) => tracing::error!(
                project_id = %project_id,
                insight_id = %insight_id,
                error = %error,
                "AI Insights: could not open a latency regression's fix"
            ),
        }
    }

    async fn read_cursor(&self) -> Option<Uuid> {
        let cache = self.cache.as_ref()?;
        match cache.get(INSIGHT_SCAN_CURSOR_KEY).await {
            Ok(value) => value.and_then(|value| Uuid::parse_str(value.trim()).ok()),
            Err(error) => {
                tracing::debug!(error = %error, "AI Insights: could not read where the last scan stopped; starting from the top");
                None
            }
        }
    }

    async fn save_cursor(&self, cursor: Option<Uuid>) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        let saved = match cursor {
            Some(cursor) => {
                cache
                    .set(
                        INSIGHT_SCAN_CURSOR_KEY,
                        cursor.to_string(),
                        INSIGHT_SCAN_CURSOR_TTL,
                    )
                    .await
            }
            None => cache.delete(INSIGHT_SCAN_CURSOR_KEY).await,
        };
        if let Err(error) = saved {
            tracing::debug!(error = %error, "AI Insights: could not save where this scan stopped");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(ai: bool, exceptions: bool, traces: bool) -> ScannedProject {
        ScannedProject {
            id: Uuid::from_u128(1),
            enable_ai_insights: ai,
            enable_profile_insights: false,
            enable_trace_insights: traces,
            enable_exception_insights: exceptions,
            enable_log_insights: false,
            enable_metric_insights: false,
        }
    }

    fn kinds(project: &ScannedProject) -> Vec<&'static str> {
        project
            .detectors(&|_| true)
            .iter()
            .map(|detector| detector.insight_type())
            .collect()
    }

    #[test]
    fn a_products_pull_requests_open_on_its_own_look() {
        // Exceptions on every scan, the others once an hour.
        assert!(look_of_lane(TelemetryAiLane::Exception).is_on_every_scan());
        for (lane, look) in [
            (TelemetryAiLane::Profile, PROFILE_LANE_LOOK),
            (TelemetryAiLane::Trace, TRACE_LANE_LOOK),
            (TelemetryAiLane::Log, LOG_LANE_LOOK),
            (TelemetryAiLane::Metric, METRIC_LANE_LOOK),
        ] {
            assert_eq!(look_of_lane(lane), look);
            assert!(!look.is_on_every_scan());
        }
    }

    #[test]
    fn the_profiles_lane_looks_for_slow_code_once_an_hour() {
        let mut profiled = project(false, false, false);
        profiled.enable_profile_insights = true;
        assert!(profiled.is_scanned());
        assert_eq!(profiled.looks(), vec![PROFILE_LANE_LOOK]);
        assert_eq!(kinds(&profiled), ["ProfileHotspot"]);
        // Not due on this scan: nothing runs.
        assert!(profiled
            .detectors(&|look: LookSchedule| look.is_on_every_scan())
            .is_empty());
        assert_eq!(
            project(true, true, false).looks(),
            vec![METRIC_DRIFT_LOOK, DATA_DRIFT_LOOK]
        );
        assert!(project(false, true, false).looks().is_empty());
    }

    #[test]
    fn the_traces_lane_looks_once_an_hour_for_its_three_kinds() {
        let traced = project(false, false, true);
        assert!(traced.is_scanned());
        assert_eq!(traced.looks(), vec![TRACE_LANE_LOOK]);
        assert_eq!(
            kinds(&traced),
            [
                "TraceFailingOperation",
                "TraceSlowOperation",
                "TraceMissingTracing"
            ]
        );
        assert!(traced
            .detectors(&|look: LookSchedule| look.is_on_every_scan())
            .is_empty());
        // The Profiles and Traces lanes share one hourly look: claimed once.
        let mut both = traced;
        both.enable_profile_insights = true;
        assert_eq!(both.looks(), vec![PROFILE_LANE_LOOK]);
        assert_eq!(
            kinds(&both),
            [
                "ProfileHotspot",
                "TraceFailingOperation",
                "TraceSlowOperation",
                "TraceMissingTracing"
            ]
        );
    }

    #[test]
    fn the_logs_lane_looks_once_an_hour_for_its_three_kinds() {
        let mut logged = project(false, false, false);
        logged.enable_log_insights = true;
        assert!(logged.is_scanned());
        assert_eq!(logged.looks(), vec![LOG_LANE_LOOK]);
        assert_eq!(
            kinds(&logged),
            ["LogErrorPattern", "LogMissingLogging", "LogNoisyPattern"]
        );
        assert!(logged
            .detectors(&|look: LookSchedule| look.is_on_every_scan())
            .is_empty());
        // After the Exceptions lane, as Node lists the lanes.
        logged.enable_exception_insights = true;
        assert_eq!(
            kinds(&logged),
            [
                "NewException",
                "ExceptionSpike",
                "ExceptionMissingStackTrace",
                "LogErrorPattern",
                "LogMissingLogging",
                "LogNoisyPattern"
            ]
        );
    }

    #[test]
    fn the_metrics_lane_looks_once_an_hour_for_its_four_kinds() {
        let mut measured = project(false, false, false);
        measured.enable_metric_insights = true;
        assert!(measured.is_scanned());
        assert_eq!(measured.looks(), vec![METRIC_LANE_LOOK]);
        assert_eq!(
            kinds(&measured),
            [
                "MetricHighCardinality",
                "MetricHistogramBuckets",
                "MetricMissingMetrics",
                "MetricMissingRequestMetrics"
            ]
        );
        assert!(measured
            .detectors(&|look: LookSchedule| look.is_on_every_scan())
            .is_empty());
        // The last lane, as Node lists them; the hourly lanes share one look, claimed once.
        measured.enable_log_insights = true;
        assert_eq!(measured.looks(), vec![LOG_LANE_LOOK]);
        assert_eq!(
            kinds(&measured),
            [
                "LogErrorPattern",
                "LogMissingLogging",
                "LogNoisyPattern",
                "MetricHighCardinality",
                "MetricHistogramBuckets",
                "MetricMissingMetrics",
                "MetricMissingRequestMetrics"
            ]
        );
    }

    #[test]
    fn the_switches_choose_the_detectors() {
        assert!(!project(false, false, false).is_scanned());
        assert!(project(false, false, true).is_scanned());
        assert_eq!(
            kinds(&project(false, true, false)),
            [
                "NewException",
                "ExceptionSpike",
                "ExceptionMissingStackTrace"
            ]
        );
        assert_eq!(
            kinds(&project(true, true, false)),
            [
                "NewException",
                "ExceptionSpike",
                "TraceLatencyRegression",
                "ErrorLogSpike",
                "DeployRegression",
                "LlmBadAnswerSpike",
                "LlmToolLoop",
                "LlmCostRegression",
                "RumFrustrationSpike",
                "RumWebVitalsRegression",
                "ProductFunnelDrop",
                "MetricDrift",
                "DataDrift",
                "FeatureFlagRegression",
                "ExceptionMissingStackTrace"
            ]
        );
        assert_eq!(
            kinds(&project(true, false, false)),
            [
                "NewException",
                "ExceptionSpike",
                "TraceLatencyRegression",
                "ErrorLogSpike",
                "DeployRegression",
                "LlmBadAnswerSpike",
                "LlmToolLoop",
                "LlmCostRegression",
                "RumFrustrationSpike",
                "RumWebVitalsRegression",
                "ProductFunnelDrop",
                "MetricDrift",
                "DataDrift",
                "FeatureFlagRegression"
            ]
        );
    }

    #[test]
    fn ai_insights_looks_for_drift_once_a_day_and_for_the_rest_every_scan() {
        let watched = project(true, false, false);
        // Not due on this scan: only what runs every scan.
        let every_scan: Vec<&'static str> = watched
            .detectors(&|look: LookSchedule| look.is_on_every_scan())
            .iter()
            .map(|detector| detector.insight_type())
            .collect();
        assert_eq!(
            every_scan,
            [
                "NewException",
                "ExceptionSpike",
                "TraceLatencyRegression",
                "ErrorLogSpike",
                "DeployRegression",
                "LlmBadAnswerSpike",
                "LlmToolLoop",
                "LlmCostRegression",
                "RumFrustrationSpike",
                "RumWebVitalsRegression",
                "ProductFunnelDrop",
                "FeatureFlagRegression"
            ]
        );
        // Metric drift at 05:00 UTC, data drift an hour later: two looks, each claimed once.
        assert_eq!(METRIC_DRIFT_LOOK.every_minutes, 24 * 60);
        assert_eq!(METRIC_DRIFT_LOOK.offset_minutes, 5 * 60);
        assert_eq!(DATA_DRIFT_LOOK.offset_minutes, 6 * 60);
        let metric_drift_only: Vec<&'static str> = watched
            .detectors(&|look: LookSchedule| look.is_on_every_scan() || look == METRIC_DRIFT_LOOK)
            .iter()
            .map(|detector| detector.insight_type())
            .collect();
        assert!(metric_drift_only.contains(&"MetricDrift"));
        assert!(!metric_drift_only.contains(&"DataDrift"));
    }
}

#[cfg(test)]
#[path = "scanner_tests.rs"]
mod coverage_tests;
