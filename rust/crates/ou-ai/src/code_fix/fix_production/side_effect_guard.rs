//! A fix that fixed what it was for while breaking something else is not verified (Node's
//! `FixProductionSideEffectGuard`, #13178).
//!
//! Before a deployed fix settles as verified, the service's health around the deploy is read,
//! and a fix that solved its target while the service got measurably worse is settled as
//! regressed, saying why:
//!
//! - the service's span error rate, p99 latency or exception rate stepped up, by the
//!   thresholds a suspect change is called by ([`crate::change_impact`]);
//! - exception types first seen in the deployed version;
//! - an SLO covering the service or the monitors burns its error budget much faster.
//!
//! Conservative, and failing open: thin or missing telemetry never fails a fix, and a read that
//! fails is logged and leaves the verdict as it was - an outage of a store never fails a fix
//! nor stops the check.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::statement::{ChParamType, Statement};
use ou_db_ch::{ClickHouseClient, QuerySettings, TimeoutOverflowMode};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::check::FixProductionStatus;
use super::telemetry::{clickhouse_time, count, number, push_services, read_settings};
use super::verdict::{
    describe_deploy, fit_verdict, js_to_fixed, FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS,
    HOUR_IN_MS,
};
use crate::change_impact::{
    assess_change_impact, ChangeImpact, ChangeWindowStats, NewExceptionType, ERROR_RATE_RATIO,
    MAX_REASON_TEXT_LENGTH, MIN_AFTER_WINDOW_MINUTES,
};
use crate::governance::quoted_untrusted_line;
use crate::recent_changes::NEW_EXCEPTION_LEAD_MINUTES;

/// The least burn rate after the deploy that is flagged: twice the sustainable pace
/// (`minSloBurnRateAfter`).
pub const MIN_SLO_BURN_RATE_AFTER: f64 = 2.0;

/// How many times its burn rate before the deploy an SLO must burn after it
/// (`sloBurnRateRatio`, the change's error rate ratio).
pub const SLO_BURN_RATE_RATIO: f64 = ERROR_RATE_RATIO;

/// The least rise of a burn rate that is flagged, so 0.1x to 0.5x never is
/// (`sloBurnRateMinIncrease`).
pub const SLO_BURN_RATE_MIN_INCREASE: f64 = 1.0;

/// The longest window compared on either side of the deploy, in hours
/// (`maxComparisonWindowHours`).
pub const MAX_COMPARISON_WINDOW_HOURS: i64 = 24;

/// The most SLOs checked for one fix (`maxSlosChecked`).
pub const MAX_SLOS_CHECKED: usize = 10;

/// The most SLOs a summary names (`maxSloReasonsCited`).
pub const MAX_SLO_REASONS_CITED: usize = 2;

/// The most new exception types read (`maxNewExceptionsRead`).
pub const MAX_NEW_EXCEPTIONS_READ: i64 = 10;

/// How long the latency profile may run (`LATENCY_PROFILE_MAX_EXECUTION_SECONDS`).
const LATENCY_PROFILE_MAX_EXECUTION_SECONDS: u32 = 45;

/// A latency profile that ran this share of its time limit may be partial
/// (`LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO`).
const LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO: f64 = 0.9;

/// The metric SLO history keeps burn rates under (`SloHistoryMetricName.BurnRate`).
const BURN_RATE_METRIC: &str = "burn.rate";

/// The status code of a failed span (`SpanStatus.Error`).
const SPAN_STATUS_ERROR: &str = "2";

/// The deploy that shipped a fix, as the guard reads around it (`SideEffectDeployInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideEffectDeploy {
    pub deployed_at: DateTime<Utc>,
    pub deployed_version: Option<String>,
    pub deployed_commit_sha: Option<String>,
}

/// The windows compared on either side of a deploy (`SideEffectGuardWindows`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SideEffectGuardWindows {
    pub before_start: DateTime<Utc>,
    pub before_end: DateTime<Utc>,
    pub after_start: DateTime<Utc>,
    pub after_end: DateTime<Utc>,
    pub duration_minutes: f64,
    pub new_exception_first_seen_from: DateTime<Utc>,
    pub new_exception_first_seen_to: DateTime<Utc>,
}

/// One SLO's average burn rate before and after the deploy (`SloBurnComparison`).
#[derive(Debug, Clone, PartialEq)]
pub struct SloBurnComparison {
    pub slo_id: String,
    pub slo_name: String,
    /// None with no history.
    pub burn_rate_before: Option<f64>,
    pub burn_rate_after: Option<f64>,
    /// The history's samples; none is that side missing.
    pub samples_before: Option<u64>,
    pub samples_after: Option<u64>,
}

/// What the guard weighs (`SideEffectGuardSignals`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SideEffectGuardSignals {
    pub before: Option<ChangeWindowStats>,
    pub after: Option<ChangeWindowStats>,
    pub new_exception_types: Vec<NewExceptionType>,
    pub version: Option<String>,
    pub slo_burns: Vec<SloBurnComparison>,
}

/// What the guard found (`SideEffectGuardAssessment`).
#[derive(Debug, Clone, PartialEq)]
pub struct SideEffectGuardAssessment {
    pub has_regression: bool,
    pub reasons: Vec<String>,
    pub change_impact: ChangeImpact,
    pub regressed_slos: Vec<SloBurnComparison>,
}

/// A verdict past the guard (`GuardedFixProductionVerdict`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedFixProductionVerdict {
    pub verdict: FixProductionVerdict,
    /// Whether the target passed and side effects made it regressed.
    pub side_effect_regressed: bool,
    pub side_effect_reasons: Vec<String>,
}

impl GuardedFixProductionVerdict {
    fn untouched(verdict: FixProductionVerdict) -> Self {
        Self {
            verdict,
            side_effect_regressed: false,
            side_effect_reasons: Vec::new(),
        }
    }
}

/// `toFixed(digits)` with the zeros it ends in taken off, and the point when none is left.
fn trim_zeros(fixed: String, only_one_zero: bool) -> String {
    if only_one_zero {
        return fixed
            .strip_suffix(".0")
            .map(str::to_string)
            .unwrap_or(fixed);
    }
    let trimmed = fixed.trim_end_matches('0');
    trimmed.strip_suffix('.').unwrap_or(trimmed).to_string()
}

/// "0x", "0.25x", "3.5x", "14.4x" (`formatBurnRate`).
pub fn format_burn_rate(burn_rate: f64) -> String {
    if !burn_rate.is_finite() || burn_rate <= 0.0 {
        return "0x".to_string();
    }
    if burn_rate < 1.0 {
        return format!("{}x", trim_zeros(js_to_fixed(burn_rate, 2), false));
    }
    format!("{}x", trim_zeros(js_to_fixed(burn_rate, 1), true))
}

/// The windows on either side of a deploy (`computeGuardWindows`): as long as the time since
/// the rollout grace, at most [`MAX_COMPARISON_WINDOW_HOURS`], so daily traffic lines up and
/// a deploy days later is not blamed on this fix. New exception types are read over the whole
/// time since the deploy, from a little before it.
pub fn compute_guard_windows(
    deployed_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> SideEffectGuardWindows {
    let after_start =
        deployed_at + Duration::minutes(FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes);
    let max_window_ms = MAX_COMPARISON_WINDOW_HOURS * HOUR_IN_MS;
    let available_after_ms = (now - after_start).num_milliseconds().max(0);
    let window_ms = available_after_ms.min(max_window_ms);
    SideEffectGuardWindows {
        before_start: deployed_at - Duration::milliseconds(window_ms),
        before_end: deployed_at,
        after_start,
        after_end: after_start + Duration::milliseconds(window_ms),
        duration_minutes: window_ms as f64 / 60_000.0,
        new_exception_first_seen_from: deployed_at - Duration::minutes(NEW_EXCEPTION_LEAD_MINUTES),
        new_exception_first_seen_to: now,
    }
}

/// Whether one SLO burns its error budget much faster since the deploy (`isSloBurnSpike`).
/// Missing history on either side never fails a fix.
pub fn is_slo_burn_spike(comparison: &SloBurnComparison) -> bool {
    let (Some(before), Some(after)) = (comparison.burn_rate_before, comparison.burn_rate_after)
    else {
        return false;
    };
    if !before.is_finite() || !after.is_finite() {
        return false;
    }
    if comparison.samples_before == Some(0) || comparison.samples_after == Some(0) {
        return false;
    }
    let before = before.max(0.0);
    let after = after.max(0.0);
    after >= MIN_SLO_BURN_RATE_AFTER
        && after >= before * SLO_BURN_RATE_RATIO
        && after - before >= SLO_BURN_RATE_MIN_INCREASE
}

/// How much faster an SLO burns since the deploy.
fn burn_increase(comparison: &SloBurnComparison) -> f64 {
    comparison.burn_rate_after.unwrap_or(0.0).max(0.0)
        - comparison.burn_rate_before.unwrap_or(0.0).max(0.0)
}

/// What the signals say (`assessSideEffects`): the change's own thresholds, then the SLOs
/// burning faster, the worst first.
pub fn assess_side_effects(signals: &SideEffectGuardSignals) -> SideEffectGuardAssessment {
    let change_impact = assess_change_impact(
        signals.before,
        signals.after,
        &signals.new_exception_types,
        signals.version.as_deref(),
    );
    let mut reasons = change_impact.reasons.clone();
    let mut regressed_slos: Vec<SloBurnComparison> = signals
        .slo_burns
        .iter()
        .filter(|comparison| is_slo_burn_spike(comparison))
        .cloned()
        .collect();
    regressed_slos.sort_by(|a, b| {
        burn_increase(b)
            .partial_cmp(&burn_increase(a))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let name = |slo: &SloBurnComparison| {
                    if slo.slo_name.is_empty() {
                        slo.slo_id.clone()
                    } else {
                        slo.slo_name.clone()
                    }
                };
                name(a).cmp(&name(b))
            })
    });
    if !regressed_slos.is_empty() {
        for slo in regressed_slos.iter().take(MAX_SLO_REASONS_CITED) {
            let name = if slo.slo_name.is_empty() {
                "SLO"
            } else {
                slo.slo_name.as_str()
            };
            reasons.push(format!(
                "SLO {} error-budget burn {} → {}",
                quoted_untrusted_line(name, MAX_REASON_TEXT_LENGTH),
                format_burn_rate(slo.burn_rate_before.unwrap_or(0.0).max(0.0)),
                format_burn_rate(slo.burn_rate_after.unwrap_or(0.0).max(0.0))
            ));
        }
        let extra = regressed_slos.len().saturating_sub(MAX_SLO_REASONS_CITED);
        if extra > 0 {
            reasons.push(format!(
                "{extra} additional SLO{} burning faster",
                if extra == 1 { "" } else { "s" }
            ));
        }
    }
    SideEffectGuardAssessment {
        has_regression: !reasons.is_empty(),
        reasons,
        change_impact,
        regressed_slos,
    }
}

/// A verified verdict made regressed by side effects, their reasons first so a cut summary
/// never hides them (`applySideEffectAssessment`). Any other verdict, and a clean assessment,
/// pass untouched.
pub fn apply_side_effect_assessment(
    verdict: FixProductionVerdict,
    assessment: &SideEffectGuardAssessment,
    deploy_label: &str,
) -> GuardedFixProductionVerdict {
    if verdict.status != FixProductionStatus::Verified || !assessment.has_regression {
        return GuardedFixProductionVerdict::untouched(verdict);
    }
    let prefix = format!(
        "Regressed due to collateral side effects after {deploy_label} shipped the fix: {}.",
        assessment.reasons.join("; ")
    );
    let target = verdict.summary.trim();
    let combined = if target.is_empty() {
        prefix
    } else {
        format!("{prefix} (Target check passed: {target})")
    };
    GuardedFixProductionVerdict {
        verdict: fit_verdict(FixProductionVerdict::new(
            FixProductionStatus::Regressed,
            combined,
        )),
        side_effect_regressed: true,
        side_effect_reasons: assessment.reasons.clone(),
    }
}

/// What the guard is asked about (`SideEffectGuardInput`).
#[derive(Debug, Clone)]
pub struct SideEffectGuardInput<'a> {
    pub verdict: FixProductionVerdict,
    pub project_id: Uuid,
    pub service_id: Option<Uuid>,
    pub monitor_ids: &'a [Uuid],
    pub shipped: &'a SideEffectDeploy,
    pub now: DateTime<Utc>,
    /// The fingerprints of the exception the fix is for, left out of the new ones.
    pub exclude_exception_fingerprints: &'a [String],
}

/// The guard, reading on ClickHouse and PostgreSQL as OneUptime itself.
#[derive(Clone)]
pub struct FixProductionSideEffectGuard {
    clickhouse: ClickHouseClient,
    pool: PgPool,
}

/// Nothing of the stores is printed.
impl std::fmt::Debug for FixProductionSideEffectGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixProductionSideEffectGuard")
            .finish_non_exhaustive()
    }
}

/// A service's p99 over a window, and whether the read may be partial
/// (`ServiceLatencyProfile`).
struct LatencyProfile {
    p99_ms: Option<f64>,
    is_partial: bool,
}

impl FixProductionSideEffectGuard {
    /// Reads on `clickhouse` and `pool`.
    pub fn new(clickhouse: ClickHouseClient, pool: PgPool) -> Self {
        Self { clickhouse, pool }
    }

    /// `input`'s verdict past the guard (`guardVerdict`): only a verified one with a service
    /// or monitors to read is weighed. Never fails: a failed read leaves the verdict as it was.
    pub async fn guard_verdict(
        &self,
        input: SideEffectGuardInput<'_>,
    ) -> GuardedFixProductionVerdict {
        if input.verdict.status != FixProductionStatus::Verified {
            return GuardedFixProductionVerdict::untouched(input.verdict);
        }
        if input.service_id.is_none() && input.monitor_ids.is_empty() {
            return GuardedFixProductionVerdict::untouched(input.verdict);
        }
        let signals = self
            .read_signals(
                input.project_id,
                input.service_id,
                input.monitor_ids,
                input.shipped,
                input.now,
                input.exclude_exception_fingerprints,
            )
            .await;
        let assessment = assess_side_effects(&signals);
        apply_side_effect_assessment(
            input.verdict,
            &assessment,
            &describe_deploy(
                input.shipped.deployed_version.as_deref(),
                input.shipped.deployed_commit_sha.as_deref(),
            ),
        )
    }

    /// The service's telemetry and the SLOs' burn around the deploy (`readSignals`): each part
    /// fails open on its own, so one store that cannot be read blinds none of the others.
    pub async fn read_signals(
        &self,
        project_id: Uuid,
        service_id: Option<Uuid>,
        monitor_ids: &[Uuid],
        shipped: &SideEffectDeploy,
        now: DateTime<Utc>,
        exclude_fingerprints: &[String],
    ) -> SideEffectGuardSignals {
        let windows = compute_guard_windows(shipped.deployed_at, now);
        let stats = async {
            match service_id {
                Some(service_id) => match self
                    .read_window_stats_pair(project_id, service_id, &windows)
                    .await
                {
                    Ok(pair) => pair,
                    Err(error) => {
                        tracing::warn!(
                            "Fix verification side-effect guardrail: could not read service-wide span stats for service {service_id} (project {project_id}): {error}"
                        );
                        (None, None)
                    }
                },
                None => (None, None),
            }
        };
        let new_types = async {
            match (service_id, shipped.deployed_version.as_deref()) {
                (Some(service_id), Some(version)) if !version.is_empty() => {
                    match self
                        .read_new_exception_types(
                            project_id,
                            service_id,
                            version,
                            windows.new_exception_first_seen_from,
                            windows.new_exception_first_seen_to,
                            exclude_fingerprints,
                        )
                        .await
                    {
                        Ok(types) => types,
                        Err(error) => {
                            tracing::warn!(
                                "Fix verification side-effect guardrail: could not read new exception types for service {service_id} (project {project_id}): {error}"
                            );
                            Vec::new()
                        }
                    }
                }
                _ => Vec::new(),
            }
        };
        let slo_burns = async {
            match self
                .read_slo_burn_comparisons(project_id, service_id, monitor_ids, &windows)
                .await
            {
                Ok(burns) => burns,
                Err(error) => {
                    tracing::warn!(
                        "Fix verification side-effect guardrail: could not read SLO burn-rate comparisons for project {project_id}: {error}"
                    );
                    Vec::new()
                }
            }
        };
        let ((before, after), new_exception_types, slo_burns) =
            tokio::join!(stats, new_types, slo_burns);
        SideEffectGuardSignals {
            before,
            after,
            new_exception_types,
            version: shipped.deployed_version.clone(),
            slo_burns,
        }
    }

    async fn rows(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_rows::<Value>(statement, settings)
            .await
            .map_err(|error| error.to_string())
    }

    /// The service's spans by status over a window, from the minute projection
    /// (`getResourceFacetCounts` for one service).
    async fn status_counts(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<HashMap<String, u64>, String> {
        let mut statement = Statement::from_sql(
            "SELECT primaryEntityId, statusCode, count() AS cnt FROM SpanItemV3 WHERE projectId = ",
        );
        statement
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND toStartOfMinute(startTime) >= toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(") AND toStartOfMinute(startTime) <= toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(end))
            .push_sql(")");
        push_services(&mut statement, &[service_id]);
        statement.push_sql(" GROUP BY primaryEntityId, statusCode");
        let settings = QuerySettings {
            bound_scan_memory: true,
            optimize_use_projections: Some(true),
            ..QuerySettings::interactive()
        };
        let mut counts: HashMap<String, u64> = HashMap::new();
        for row in self.rows(&statement, &settings).await? {
            let status = match row.get("statusCode") {
                Some(Value::Number(code)) => code.to_string(),
                Some(Value::String(code)) => code.clone(),
                _ => continue,
            };
            *counts.entry(status).or_insert(0) += count(&row, "cnt");
        }
        Ok(counts)
    }

    /// The service's p99 over a window, from the projection (`getServiceLatencyProfile` with a
    /// limit of one): a read that ran near its time limit may hold part of the spans only.
    async fn latency_profile(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<LatencyProfile, String> {
        let mut statement = Statement::from_sql(
            "SELECT primaryEntityId, count() AS cnt, quantile(0.99)(durationUnixNano) AS p99_ns \
             FROM SpanItemV3 WHERE projectId = ",
        );
        statement
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND toStartOfMinute(startTime) >= toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(") AND toStartOfMinute(startTime) < toStartOfMinute(")
            .push_param(ChParamType::DateTime64, clickhouse_time(end))
            .push_sql(")");
        push_services(&mut statement, &[service_id]);
        statement.push_sql(" GROUP BY primaryEntityId ORDER BY cnt DESC LIMIT 1");
        let settings = QuerySettings {
            max_execution_time_secs: Some(LATENCY_PROFILE_MAX_EXECUTION_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Break),
            optimize_use_projections: Some(true),
            ..QuerySettings::default()
        };
        let started = std::time::Instant::now();
        let rows = self.rows(&statement, &settings).await?;
        let is_partial = started.elapsed().as_secs_f64()
            >= f64::from(LATENCY_PROFILE_MAX_EXECUTION_SECONDS)
                * LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO;
        let service = service_id.to_string();
        let p99_ms = rows
            .iter()
            .find(|row| {
                row.get("primaryEntityId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case(&service))
            })
            .map(|row| number(row, "p99_ns") / 1_000_000.0);
        Ok(LatencyProfile { p99_ms, is_partial })
    }

    /// The service's exceptions over a half-open window, each once
    /// (`buildServiceExceptionCountStatement`).
    async fn exception_count(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<u64, String> {
        let mut statement =
            Statement::from_sql("SELECT count() AS cnt FROM ExceptionItemV3 WHERE projectId = ");
        statement
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND time < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end))
            .push_sql(" AND retentionDate >= now() AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id.to_string())
            .push_sql(" AND duplicateOf = ''");
        let rows = self.rows(&statement, &read_settings()).await?;
        Ok(rows.first().map_or(0, |row| count(row, "cnt")))
    }

    /// The service's span counts, p99 and exception counts on either side of the deploy
    /// (`readWindowStatsPair`), read together so a failed read of one side is never compared
    /// as nothing against a real reading of the other. A p99 is compared only when both sides
    /// read a whole one.
    pub async fn read_window_stats_pair(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        windows: &SideEffectGuardWindows,
    ) -> Result<(Option<ChangeWindowStats>, Option<ChangeWindowStats>), String> {
        if windows.duration_minutes < MIN_AFTER_WINDOW_MINUTES {
            return Ok((None, None));
        }
        // A minute short of the end, never before the start (`readFacetEnd`).
        let facet_end = |start: DateTime<Utc>, end: DateTime<Utc>| {
            let candidate = end - Duration::minutes(1);
            if candidate >= start {
                candidate
            } else {
                start
            }
        };
        let (before_counts, after_counts, before_latency, after_latency) = tokio::join!(
            self.status_counts(
                project_id,
                service_id,
                windows.before_start,
                facet_end(windows.before_start, windows.before_end)
            ),
            self.status_counts(
                project_id,
                service_id,
                windows.after_start,
                facet_end(windows.after_start, windows.after_end)
            ),
            self.latency_profile(
                project_id,
                service_id,
                windows.before_start,
                windows.before_end
            ),
            self.latency_profile(
                project_id,
                service_id,
                windows.after_start,
                windows.after_end
            ),
        );
        let (before_counts, after_counts, before_latency, after_latency) = (
            before_counts?,
            after_counts?,
            before_latency?,
            after_latency?,
        );
        let exceptions = tokio::try_join!(
            self.exception_count(
                project_id,
                service_id,
                windows.before_start,
                windows.before_end
            ),
            self.exception_count(
                project_id,
                service_id,
                windows.after_start,
                windows.after_end
            ),
        );
        let (before_exceptions, after_exceptions) = exceptions.unwrap_or_else(|error| {
            tracing::warn!(
                "Fix verification side-effect guardrail: could not read service-wide exception counts for service {service_id} (project {project_id}): {error}"
            );
            // Equal zeros: a failed count never reads as a spike.
            (0, 0)
        });
        let whole = |profile: &LatencyProfile| {
            if profile.is_partial {
                None
            } else {
                profile.p99_ms
            }
        };
        let p99 = whole(&before_latency).zip(whole(&after_latency));
        let window =
            |counts: &HashMap<String, u64>, p99_ms: f64, exceptions: u64| ChangeWindowStats {
                duration_minutes: windows.duration_minutes,
                span_count: counts.values().sum(),
                error_span_count: counts.get(SPAN_STATUS_ERROR).copied().unwrap_or(0),
                p99_ms,
                exception_count: exceptions,
            };
        Ok((
            Some(window(
                &before_counts,
                p99.map_or(0.0, |(before, _)| before),
                before_exceptions,
            )),
            Some(window(
                &after_counts,
                p99.map_or(0.0, |(_, after)| after),
                after_exceptions,
            )),
        ))
    }

    /// The exception types first seen in the deployed version since a little before the
    /// deploy, the most frequent first, leaving out the fix's own exception and those merged
    /// into another one (`readNewExceptionTypes`).
    pub async fn read_new_exception_types(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        version: &str,
        first_seen_from: DateTime<Utc>,
        first_seen_to: DateTime<Utc>,
        exclude_fingerprints: &[String],
    ) -> Result<Vec<NewExceptionType>, String> {
        let rows = sqlx::query(
            r#"SELECT "exceptionType", "message", "occuranceCount", "fingerprint"
               FROM "TelemetryException"
               WHERE "projectId" = $1 AND "primaryEntityId" = $2 AND "firstSeenInRelease" = $3
                 AND "firstSeenAt" >= $4 AND "firstSeenAt" <= $5 AND "deletedAt" IS NULL
                 AND "mergedIntoTelemetryExceptionId" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
               ORDER BY "occuranceCount" DESC
               LIMIT $6"#,
        )
        .bind(project_id)
        .bind(service_id)
        .bind(version)
        .bind(first_seen_from)
        .bind(first_seen_to)
        .bind(MAX_NEW_EXCEPTIONS_READ)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| error.to_string())?;
        let excluded: HashSet<&str> = exclude_fingerprints
            .iter()
            .map(String::as_str)
            .filter(|fingerprint| !fingerprint.is_empty())
            .collect();
        let mut types = Vec::new();
        for row in rows {
            let fingerprint: Option<String> =
                row.try_get("fingerprint").map_err(|e| e.to_string())?;
            if fingerprint.as_deref().is_some_and(|fingerprint| {
                !fingerprint.is_empty() && excluded.contains(fingerprint)
            }) {
                continue;
            }
            let text = |column: &str| -> Result<String, String> {
                row.try_get::<Option<String>, _>(column)
                    .map(Option::unwrap_or_default)
                    .map_err(|error| error.to_string())
            };
            types.push(NewExceptionType {
                exception_type: text("exceptionType")?,
                message: text("message")?,
                occurrence_count: row
                    .try_get::<Option<i32>, _>("occuranceCount")
                    .map_err(|error| error.to_string())?
                    .unwrap_or(0)
                    .max(0) as u64,
                stack_trace: None,
            });
        }
        Ok(types)
    }

    /// The enabled SLOs that cover the service or the monitors, each with its average burn rate
    /// before and after the deploy from its history (`readSloBurnComparisons`).
    pub async fn read_slo_burn_comparisons(
        &self,
        project_id: Uuid,
        service_id: Option<Uuid>,
        monitor_ids: &[Uuid],
        windows: &SideEffectGuardWindows,
    ) -> Result<Vec<SloBurnComparison>, String> {
        if windows.duration_minutes < MIN_AFTER_WINDOW_MINUTES {
            return Ok(Vec::new());
        }
        if service_id.is_none() && monitor_ids.is_empty() {
            return Ok(Vec::new());
        }
        let limit = MAX_SLOS_CHECKED as i64;
        let service_slos = async {
            match service_id {
                Some(service_id) => {
                    sqlx::query(
                        r#"SELECT slo."_id", slo."name" FROM "ServiceLevelObjective" slo
                           WHERE slo."projectId" = $1 AND slo."isEnabled" = true
                             AND slo."isArchived" = false AND slo."deletedAt" IS NULL
                             AND EXISTS (SELECT 1 FROM "ServiceLevelObjectiveService" link
                                         WHERE link."serviceLevelObjectiveId" = slo."_id"
                                           AND link."serviceId" = $2)
                           ORDER BY slo."name" ASC LIMIT $3"#,
                    )
                    .bind(project_id)
                    .bind(service_id)
                    .bind(limit)
                    .fetch_all(&self.pool)
                    .await
                }
                None => Ok(Vec::new()),
            }
        };
        let monitor_slos = async {
            if monitor_ids.is_empty() {
                return Ok(Vec::new());
            }
            sqlx::query(
                r#"SELECT slo."_id", slo."name" FROM "ServiceLevelObjective" slo
                   WHERE slo."projectId" = $1 AND slo."isEnabled" = true
                     AND slo."isArchived" = false AND slo."deletedAt" IS NULL
                     AND EXISTS (SELECT 1 FROM "ServiceLevelObjectiveMonitor" link
                                 WHERE link."serviceLevelObjectiveId" = slo."_id"
                                   AND link."monitorId" = ANY($2))
                   ORDER BY slo."name" ASC LIMIT $3"#,
            )
            .bind(project_id)
            .bind(monitor_ids)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
        };
        let (service_slos, monitor_slos) = tokio::join!(service_slos, monitor_slos);
        let (service_slos, monitor_slos) = (
            service_slos.map_err(|error| error.to_string())?,
            monitor_slos.map_err(|error| error.to_string())?,
        );
        let mut slos: Vec<(Uuid, String)> = Vec::new();
        for row in service_slos.iter().chain(monitor_slos.iter()) {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            if slos.iter().any(|(known, _)| *known == id) {
                continue;
            }
            if slos.len() >= MAX_SLOS_CHECKED {
                break;
            }
            let name: Option<String> = row.try_get("name").ok();
            slos.push((id, name.unwrap_or_default()));
        }
        if slos.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = slos.iter().map(|(id, _)| *id).collect();
        let rows = self
            .rows(
                &slo_burn_comparison_statement(project_id, &ids, windows),
                &read_settings(),
            )
            .await?;
        let mut by_slo: HashMap<String, Value> = HashMap::new();
        for row in rows {
            let id = row
                .get("sloId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_lowercase();
            if !id.is_empty() {
                by_slo.insert(id, row);
            }
        }
        Ok(slos
            .into_iter()
            .map(|(id, name)| {
                let id = id.to_string();
                let Some(row) = by_slo.get(&id) else {
                    return SloBurnComparison {
                        slo_id: id,
                        slo_name: name,
                        burn_rate_before: None,
                        burn_rate_after: None,
                        samples_before: Some(0),
                        samples_after: Some(0),
                    };
                };
                let samples_before = count(row, "beforeCnt");
                let samples_after = count(row, "afterCnt");
                SloBurnComparison {
                    burn_rate_before: (samples_before > 0)
                        .then(|| finite_number(row.get("beforeBurn")))
                        .flatten(),
                    burn_rate_after: (samples_after > 0)
                        .then(|| finite_number(row.get("afterBurn")))
                        .flatten(),
                    samples_before: Some(samples_before),
                    samples_after: Some(samples_after),
                    slo_id: id,
                    slo_name: name,
                }
            })
            .collect())
    }
}

/// A finite number ClickHouse wrote, as a number or as text, or none (`readFiniteNumber`).
fn finite_number(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(number) => number.as_f64().filter(|value| value.is_finite()),
        Value::String(text) if !text.trim().is_empty() => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite()),
        _ => None,
    }
}

/// The SLOs' burn rates averaged over the windows on either side of the deploy, one pass over
/// their history with each bucket's newest value (`buildSloBurnComparisonStatement`).
pub fn slo_burn_comparison_statement(
    project_id: Uuid,
    slo_ids: &[Uuid],
    windows: &SideEffectGuardWindows,
) -> Statement {
    let mut statement = Statement::new();
    let window = |statement: &mut Statement, start: DateTime<Utc>, end: DateTime<Utc>| {
        statement
            .push_sql("bucketStart >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(start))
            .push_sql(" AND bucketStart < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(end));
    };
    statement.push_sql("SELECT sloId, avgIf(val, ");
    window(&mut statement, windows.before_start, windows.before_end);
    statement.push_sql(") AS beforeBurn, countIf(");
    window(&mut statement, windows.before_start, windows.before_end);
    statement.push_sql(") AS beforeCnt, avgIf(val, ");
    window(&mut statement, windows.after_start, windows.after_end);
    statement.push_sql(") AS afterBurn, countIf(");
    window(&mut statement, windows.after_start, windows.after_end);
    statement
        .push_sql(
            ") AS afterCnt FROM (SELECT sloId, bucketStart, argMax(value, version) AS val \
             FROM SloHistory WHERE projectId = ",
        )
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND sloId IN (");
    for (index, id) in slo_ids.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_param(ChParamType::String, id.to_string());
    }
    statement
        .push_sql(") AND metricName = ")
        .push_param(ChParamType::String, BURN_RATE_METRIC)
        .push_sql(" AND ");
    window(&mut statement, windows.before_start, windows.after_end);
    statement.push_sql(" GROUP BY sloId, bucketStart) GROUP BY sloId");
    statement
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change_impact::ChangeImpactVerdict;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn merged_at() -> DateTime<Utc> {
        at("2026-11-10T10:00:00.000Z")
    }

    fn deployed_at() -> DateTime<Utc> {
        merged_at() + Duration::hours(2)
    }

    fn stats(
        duration_minutes: f64,
        span_count: u64,
        error_span_count: u64,
        p99_ms: f64,
        exception_count: u64,
    ) -> ChangeWindowStats {
        ChangeWindowStats {
            duration_minutes,
            span_count,
            error_span_count,
            p99_ms,
            exception_count,
        }
    }

    fn healthy() -> ChangeWindowStats {
        stats(1440.0, 2000, 4, 200.0, 5)
    }

    fn slo(id: &str, name: &str, before: f64, after: f64) -> SloBurnComparison {
        SloBurnComparison {
            slo_id: id.to_string(),
            slo_name: name.to_string(),
            burn_rate_before: Some(before),
            burn_rate_after: Some(after),
            samples_before: None,
            samples_after: None,
        }
    }

    fn healthy_signals() -> SideEffectGuardSignals {
        SideEffectGuardSignals {
            before: Some(healthy()),
            after: Some(healthy()),
            new_exception_types: Vec::new(),
            version: Some("2.3.2".to_string()),
            slo_burns: vec![SloBurnComparison {
                samples_before: Some(100),
                samples_after: Some(100),
                ..slo("1", "Checkout Availability", 0.2, 0.3)
            }],
        }
    }

    fn verified(summary: &str) -> FixProductionVerdict {
        FixProductionVerdict::new(FixProductionStatus::Verified, summary)
    }

    const TARGET: &str = "No occurrence in the 24 hours since version 2.3.2 shipped the fix; before the fix it happened 21 times in 7 days.";

    #[test]
    fn the_thresholds_are_pinned_and_reuse_the_changes() {
        assert_eq!(MIN_SLO_BURN_RATE_AFTER, 2.0);
        assert_eq!(SLO_BURN_RATE_RATIO, 2.0);
        assert_eq!(SLO_BURN_RATE_MIN_INCREASE, 1.0);
        assert_eq!(MAX_COMPARISON_WINDOW_HOURS, 24);
        assert_eq!(MAX_SLOS_CHECKED, 10);
        assert_eq!(MAX_SLO_REASONS_CITED, 2);
        assert_eq!(MAX_NEW_EXCEPTIONS_READ, 10);
    }

    #[test]
    fn a_burn_rate_reads_as_people_read_one() {
        for (rate, words) in [
            (0.0, "0x"),
            (-3.0, "0x"),
            (f64::NAN, "0x"),
            (f64::INFINITY, "0x"),
            (0.2, "0.2x"),
            (0.25, "0.25x"),
            (1.0, "1x"),
            (2.0, "2x"),
            (3.5, "3.5x"),
            (14.4, "14.4x"),
            (15.0, "15x"),
        ] {
            assert_eq!(format_burn_rate(rate), words, "{rate}");
        }
    }

    #[test]
    fn the_windows_are_symmetric_capped_at_a_day_and_none_during_the_grace() {
        let grace = Duration::minutes(10);
        let now = deployed_at() + grace + Duration::hours(24);
        let windows = compute_guard_windows(deployed_at(), now);
        assert_eq!(windows.before_start, deployed_at() - Duration::hours(24));
        assert_eq!(windows.before_end, deployed_at());
        assert_eq!(windows.after_start, deployed_at() + grace);
        assert_eq!(windows.after_end, now);
        assert_eq!(windows.duration_minutes, 24.0 * 60.0);
        assert_eq!(
            windows.new_exception_first_seen_from,
            deployed_at() - Duration::minutes(10)
        );
        assert_eq!(windows.new_exception_first_seen_to, now);

        let five_days = deployed_at() + grace + Duration::days(5);
        let long = compute_guard_windows(deployed_at(), five_days);
        assert_eq!(long.duration_minutes, 24.0 * 60.0);
        assert_eq!(long.after_end, deployed_at() + grace + Duration::hours(24));
        assert_eq!(long.new_exception_first_seen_to, five_days);

        let short = compute_guard_windows(deployed_at(), deployed_at() + Duration::minutes(40));
        assert_eq!(short.duration_minutes, 30.0);
        assert_eq!(short.before_start, deployed_at() - Duration::minutes(30));
        assert_eq!(
            compute_guard_windows(deployed_at(), deployed_at() + Duration::minutes(5))
                .duration_minutes,
            0.0
        );
    }

    #[test]
    fn a_healthy_service_leaves_a_verified_fix_verified() {
        let assessment = assess_side_effects(&healthy_signals());
        assert!(!assessment.has_regression);
        assert!(assessment.reasons.is_empty());
        assert_eq!(
            assessment.change_impact.verdict,
            ChangeImpactVerdict::NoStep
        );
        let guarded = apply_side_effect_assessment(verified(TARGET), &assessment, "version 2.3.2");
        assert_eq!(guarded.verdict, verified(TARGET));
        assert!(!guarded.side_effect_regressed);
    }

    #[test]
    fn a_new_exception_type_in_the_deployed_version_makes_it_regressed() {
        let assessment = assess_side_effects(&SideEffectGuardSignals {
            new_exception_types: vec![
                NewExceptionType {
                    exception_type: "TypeError".to_string(),
                    message: "Cannot read properties of undefined".to_string(),
                    occurrence_count: 12,
                    stack_trace: None,
                },
                NewExceptionType {
                    exception_type: "MinorNoiseError".to_string(),
                    message: "below threshold".to_string(),
                    occurrence_count: 2,
                    stack_trace: None,
                },
            ],
            ..healthy_signals()
        });
        assert_eq!(
            assessment.reasons,
            ["1 exception type first seen in \"2.3.2\": \"TypeError\" (x12)"]
        );
        let guarded = apply_side_effect_assessment(verified(TARGET), &assessment, "version 2.3.2");
        assert_eq!(guarded.verdict.status, FixProductionStatus::Regressed);
        assert!(guarded.side_effect_regressed);
        assert!(guarded.verdict.summary.starts_with(
            "Regressed due to collateral side effects after version 2.3.2 shipped the fix: 1 exception type first seen in \"2.3.2\": \"TypeError\" (x12). (Target check passed: "
        ));
    }

    #[test]
    fn a_service_wide_error_latency_or_exception_spike_makes_it_regressed() {
        let errors = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(1440.0, 1000, 2, 200.0, 5)),
            after: Some(stats(1440.0, 1000, 64, 200.0, 5)),
            ..healthy_signals()
        });
        assert_eq!(errors.reasons, ["span error rate 0.2% → 6.4%"]);
        let latency = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(1440.0, 2000, 4, 210.0, 5)),
            after: Some(stats(1440.0, 2000, 4, 1900.0, 5)),
            ..healthy_signals()
        });
        assert_eq!(latency.reasons, ["p99 latency 210 ms → 1.9 s"]);
        let exceptions = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(30.0, 2000, 4, 200.0, 30)),
            after: Some(stats(30.0, 2000, 4, 200.0, 120)),
            ..healthy_signals()
        });
        assert_eq!(exceptions.reasons, ["exceptions 1/min → 4/min"]);
    }

    #[test]
    fn an_slo_burning_its_budget_much_faster_makes_it_regressed() {
        let assessment = assess_side_effects(&SideEffectGuardSignals {
            slo_burns: vec![SloBurnComparison {
                samples_before: Some(120),
                samples_after: Some(120),
                ..slo("1", "Checkout Availability", 0.2, 4.5)
            }],
            ..healthy_signals()
        });
        assert_eq!(
            assessment.reasons,
            ["SLO \"Checkout Availability\" error-budget burn 0.2x → 4.5x"]
        );
        assert_eq!(assessment.regressed_slos.len(), 1);
    }

    #[test]
    fn an_slo_spike_rejects_noise_burn_from_before_and_missing_history() {
        assert!(is_slo_burn_spike(&slo("1", "API", 0.0, 2.0)));
        assert!(!is_slo_burn_spike(&slo("1", "API", 0.0, 1.9)));
        assert!(!is_slo_burn_spike(&slo("1", "API", 1.5, 2.5)));
        assert!(!is_slo_burn_spike(&slo("1", "API", 4.0, 6.0)));
        assert!(!is_slo_burn_spike(&SloBurnComparison {
            burn_rate_before: None,
            ..slo("1", "API", 0.0, 10.0)
        }));
        assert!(!is_slo_burn_spike(&SloBurnComparison {
            burn_rate_after: None,
            ..slo("1", "API", 0.1, 0.0)
        }));
        assert!(!is_slo_burn_spike(&SloBurnComparison {
            samples_before: Some(0),
            samples_after: Some(50),
            ..slo("1", "API", 0.1, 10.0)
        }));
        assert!(!is_slo_burn_spike(&SloBurnComparison {
            samples_before: Some(50),
            samples_after: Some(0),
            ..slo("1", "API", 0.1, 10.0)
        }));
        assert!(!is_slo_burn_spike(&slo("1", "API", f64::NAN, 5.0)));
    }

    #[test]
    fn several_slo_spikes_are_named_worst_first_capped_and_on_one_line() {
        let assessment = assess_side_effects(&SideEffectGuardSignals {
            slo_burns: vec![
                slo("1", "Small Spike", 0.5, 3.0),
                slo("2", "Checkout\n\n\"Injected\" SLO", 0.1, 14.4),
                slo("3", "Medium Spike", 0.2, 6.0),
            ],
            ..SideEffectGuardSignals::default()
        });
        let order: Vec<&str> = assessment
            .regressed_slos
            .iter()
            .map(|slo| slo.slo_id.as_str())
            .collect();
        assert_eq!(order, ["2", "3", "1"]);
        assert_eq!(
            assessment.reasons,
            [
                "SLO \"Checkout \\\"Injected\\\" SLO\" error-budget burn 0.1x → 14.4x",
                "SLO \"Medium Spike\" error-budget burn 0.2x → 6x",
                "1 additional SLO burning faster",
            ]
        );
        assert!(assessment
            .reasons
            .iter()
            .all(|reason| !reason.contains('\n')));
    }

    #[test]
    fn thin_or_missing_telemetry_never_fails_a_fix() {
        let thin_before = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(1440.0, 49, 0, 50.0, 5)),
            after: Some(stats(1440.0, 1000, 500, 5000.0, 5)),
            ..SideEffectGuardSignals::default()
        });
        assert!(!thin_before.has_regression);
        let thin_after = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(1440.0, 1000, 0, 50.0, 5)),
            after: Some(stats(1440.0, 49, 40, 5000.0, 5)),
            ..SideEffectGuardSignals::default()
        });
        assert!(!thin_after.has_regression);
        assert!(!assess_side_effects(&SideEffectGuardSignals::default()).has_regression);
        let short = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(1440.0, 1000, 0, 200.0, 5)),
            after: Some(stats(1.0, 1000, 500, 200.0, 5)),
            ..SideEffectGuardSignals::default()
        });
        assert!(!short.has_regression);
    }

    #[test]
    fn the_summary_fits_its_column_and_names_the_side_effects_first() {
        let assessment = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(1440.0, 1000, 1, 100.0, 5)),
            after: Some(stats(1440.0, 1000, 80, 2500.0, 5)),
            new_exception_types: vec![NewExceptionType {
                exception_type: "TypeError".to_string(),
                message: "boom".to_string(),
                occurrence_count: 25,
                stack_trace: None,
            }],
            ..healthy_signals()
        });
        let guarded =
            apply_side_effect_assessment(verified(&"A".repeat(450)), &assessment, "version 2.3.2");
        assert_eq!(guarded.verdict.status, FixProductionStatus::Regressed);
        assert!(guarded.verdict.summary.chars().count() <= 500);
        for part in [
            "span error rate 0.1% → 8%",
            "p99 latency 100 ms → 2.5 s",
            "\"TypeError\" (x25)",
        ] {
            assert!(guarded.verdict.summary.contains(part), "{part}");
        }
    }

    #[test]
    fn only_a_verified_verdict_is_ever_changed() {
        let assessment = assess_side_effects(&SideEffectGuardSignals {
            before: Some(stats(1440.0, 1000, 1, 200.0, 5)),
            after: Some(stats(1440.0, 1000, 100, 200.0, 5)),
            ..healthy_signals()
        });
        assert!(assessment.has_regression);
        for status in [
            FixProductionStatus::Watching,
            FixProductionStatus::Regressed,
            FixProductionStatus::Unverifiable,
            FixProductionStatus::AwaitingDeploy,
        ] {
            let original =
                FixProductionVerdict::new(status, format!("original {}", status.as_str()));
            let guarded =
                apply_side_effect_assessment(original.clone(), &assessment, "version 2.3.2");
            assert_eq!(guarded.verdict, original);
            assert!(!guarded.side_effect_regressed);
        }
    }

    #[test]
    fn the_slo_statement_keeps_each_buckets_newest_value_and_scopes_both_windows() {
        let windows = compute_guard_windows(deployed_at(), deployed_at() + Duration::hours(30));
        let statement = slo_burn_comparison_statement(
            Uuid::from_u128(1),
            &[Uuid::from_u128(2), Uuid::from_u128(3)],
            &windows,
        );
        let sql = &statement.sql;
        for part in [
            "argMax(value, version) AS val FROM SloHistory WHERE projectId = ",
            "AS beforeBurn",
            "AS beforeCnt",
            "AS afterBurn",
            "AS afterCnt",
            "GROUP BY sloId, bucketStart) GROUP BY sloId",
        ] {
            assert!(sql.contains(part), "{part}: {sql}");
        }

        // Multiple regressed SLOs (including empty slo_name -> fallback to slo_id & "SLO",
        // plus extra count beyond MAX_SLO_REASONS_CITED).
        let multi = assess_side_effects(&SideEffectGuardSignals {
            slo_burns: vec![
                SloBurnComparison {
                    slo_id: "slo-1".to_string(),
                    slo_name: String::new(),
                    burn_rate_before: Some(0.5),
                    burn_rate_after: Some(6.0),
                    samples_before: Some(10),
                    samples_after: Some(10),
                },
                SloBurnComparison {
                    slo_id: "slo-2".to_string(),
                    slo_name: "Checkout API".to_string(),
                    burn_rate_before: Some(0.5),
                    burn_rate_after: Some(6.0),
                    samples_before: Some(10),
                    samples_after: Some(10),
                },
                SloBurnComparison {
                    slo_id: "slo-3".to_string(),
                    slo_name: "Billing API".to_string(),
                    burn_rate_before: Some(0.5),
                    burn_rate_after: Some(5.0),
                    samples_before: Some(10),
                    samples_after: Some(10),
                },
                SloBurnComparison {
                    slo_id: "slo-4".to_string(),
                    slo_name: "Search API".to_string(),
                    burn_rate_before: Some(0.5),
                    burn_rate_after: Some(4.5),
                    samples_before: Some(10),
                    samples_after: Some(10),
                },
            ],
            ..healthy_signals()
        });
        assert!(multi.has_regression);
        assert!(multi.reasons.iter().any(|r| r.contains("\"SLO\"")));
        assert!(multi.reasons.iter().any(|r| r.contains("additional SLO")));
    }
}

#[cfg(test)]
#[path = "side_effect_guard_tests.rs"]
mod coverage_tests;
