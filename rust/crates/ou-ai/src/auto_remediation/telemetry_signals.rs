//! Reads what a fix is judged by when its incident or alert has no monitor: the spans and
//! exceptions of the services it names, and the SLOs it names, before the fix and since (the
//! reading half of Node's `TelemetryRemediationVerifier`; the judging is
//! [`super::telemetry_recovery`]'s).
//!
//! Every read is held to the fix's own project. One that fails says the fix cannot be judged
//! yet, never that the service recovered.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::command_plan::CommandPlan;
use super::iso_time;
use super::mcp_plan::McpCallPlan;
use super::suggestion::{Subject, Suggestion};
use super::telemetry_baseline::{
    time, ServiceSnapshot, SloSnapshot, SloStatus, TelemetryBaseline, MAX_VERIFIED_SERVICES,
    MAX_VERIFIED_SLOS,
};
use super::telemetry_recovery::{
    combine, evaluate_services, evaluate_slos, RecoveryEvaluation, RecoveryVerdict,
    PRE_WINDOW_MINUTES, SLO_HISTORY_LOOKBACK_MINUTES,
};
use crate::toolbox::ClickHouseQueryClient;

/// The longest window a burn rate rule looks back over and is still compared with the current
/// burn rate (`SLO_CURRENT_BURN_RATE_COMPARABLE_LONG_WINDOW_MINUTES`).
const COMPARABLE_LONG_WINDOW_MINUTES: i32 = 360;

/// How long a fix's window is taken to be when only its end is known.
const FALLBACK_WINDOW_MINUTES: i32 = 10;

/// When a fix ran, as its record tells: its first change started, and its last ended.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RunTimes {
    /// When it started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub ended_at: Option<DateTime<Utc>>,
}

impl RunTimes {
    /// When the commands of `plan` ran.
    pub fn of_commands(plan: &CommandPlan) -> Self {
        let runs = || {
            plan.commands
                .iter()
                .filter_map(|command| command.execution.as_ref())
        };
        Self {
            started_at: text_time(&plan.execution_started_at)
                .or_else(|| runs().filter_map(|run| text_time(&run.started_at)).min()),
            ended_at: text_time(&plan.execution_completed_at)
                .or_else(|| runs().filter_map(|run| text_time(&run.completed_at)).max()),
        }
    }

    /// When the changes of `plan` through MCP servers were made.
    pub fn of_mcp_calls(plan: &McpCallPlan) -> Self {
        let calls = || plan.calls.iter();
        Self {
            started_at: calls().filter_map(|call| text_time(&call.started_at)).min(),
            ended_at: calls()
                .filter_map(|call| text_time(&call.completed_at))
                .max(),
        }
    }
}

/// What a fix's record tells of its run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FixRun {
    /// When it ran.
    pub times: RunTimes,
    /// The readings from before it that were kept.
    pub baseline: Option<TelemetryBaseline>,
}

/// When a fix started, where the readings from before it end, and when it was done, where those
/// since start (`RemediationTimeAnchors`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixTimes {
    /// When it started.
    pub started_at: DateTime<Utc>,
    /// When it was done: never before it started.
    pub done_at: DateTime<Utc>,
}

impl FixTimes {
    /// The times of `suggestion`, whose run `run` tells (`resolveRemediationTimeAnchors`).
    pub fn of(suggestion: &Suggestion, run: &FixRun, now: DateTime<Utc>) -> Self {
        let RunTimes {
            started_at,
            ended_at,
        } = run.times;
        let window = suggestion
            .verification_window_minutes
            .filter(|minutes| *minutes > 0)
            .unwrap_or(FALLBACK_WINDOW_MINUTES);
        let started_at = run
            .baseline
            .as_ref()
            .and_then(|baseline| time(&baseline.executed_at))
            .or(started_at)
            .or(ended_at)
            .or(suggestion.approved_at)
            .or_else(|| {
                suggestion
                    .verification_deadline_at
                    .map(|at| at - Duration::minutes(i64::from(window)))
            })
            .or(suggestion.created_at)
            .unwrap_or_else(|| now - Duration::minutes(PRE_WINDOW_MINUTES));
        Self {
            started_at,
            done_at: ended_at
                .filter(|at| *at >= started_at)
                .unwrap_or(started_at),
        }
    }
}

fn text_time(text: &Option<String>) -> Option<DateTime<Utc>> {
    text.as_deref().and_then(time)
}

/// Whether the services and SLOs the fix's record names recovered, with the readings from
/// before it when this call is the first to take them.
#[derive(Debug, Clone, PartialEq)]
pub struct JudgedRecovery {
    /// What they say.
    pub evaluation: RecoveryEvaluation,
    /// The readings to keep for the next looks.
    pub captured: Option<TelemetryBaseline>,
}

/// A service or an SLO a record names.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Linked {
    id: Uuid,
    name: Option<String>,
}

/// Where the signals are read from.
#[derive(Debug, Clone, Copy)]
pub struct Signals<'a> {
    /// The primary database: the services and SLOs a record names.
    pub pool: &'a PgPool,
    /// The telemetry store.
    pub clickhouse: Option<&'a dyn ClickHouseQueryClient>,
}

impl Signals<'_> {
    /// Judges `suggestion`, whose run `run` tells, at `now` (`evaluateForSuggestion`): none
    /// when its incident or alert names no service and no SLO, so there is nothing to judge it
    /// by.
    pub async fn judge(
        &self,
        suggestion: &Suggestion,
        run: &FixRun,
        now: DateTime<Utc>,
    ) -> Option<JudgedRecovery> {
        match self.read_and_judge(suggestion, run, now).await {
            Ok(judged) => judged,
            Err(error) => {
                tracing::error!(
                    suggestion_id = %suggestion.id,
                    project_id = %suggestion.project_id,
                    %error,
                    "the telemetry a fix is judged by could not be read"
                );
                Some(JudgedRecovery {
                    evaluation: RecoveryEvaluation {
                        verdict: RecoveryVerdict::InsufficientSignal,
                        signal: None,
                        can_wait: true,
                        summary: "Could not read telemetry or SLO signals to verify recovery yet."
                            .to_string(),
                    },
                    captured: None,
                })
            }
        }
    }

    async fn read_and_judge(
        &self,
        suggestion: &Suggestion,
        run: &FixRun,
        now: DateTime<Utc>,
    ) -> Result<Option<JudgedRecovery>, String> {
        let times = FixTimes::of(suggestion, run, now);
        let project_id = suggestion.project_id;
        let kept = run
            .baseline
            .as_ref()
            .filter(|baseline| baseline.has_signals());
        let (baseline, captured, slos_now) = match kept {
            Some(baseline) => (baseline.clone(), None, None),
            None => {
                let services = self
                    .linked(suggestion, LinkedTable::Services)
                    .await
                    .map_err(|error| error.to_string())?;
                let slos = self
                    .linked(suggestion, LinkedTable::Slos)
                    .await
                    .map_err(|error| error.to_string())?;
                if services.is_empty() && slos.is_empty() {
                    return Ok(None);
                }
                let slos_now = self.read_slos(project_id, &slos, times, now).await?;
                let baseline = self
                    .read_baseline(project_id, &services, &slos_now, times, now)
                    .await?;
                if !baseline.has_signals() {
                    return Ok(None);
                }
                (baseline.clone(), Some(baseline), Some(slos_now))
            }
        };
        let of_services = if baseline.services.is_empty() {
            None
        } else {
            let services: Vec<Linked> = baseline
                .services
                .iter()
                .filter_map(|service| {
                    linked_again(&service.service_id, service.service_name.as_ref())
                })
                .collect();
            let since = if now > times.done_at {
                self.read_services(project_id, &services, times.done_at, now)
                    .await?
            } else {
                Vec::new()
            };
            Some(evaluate_services(&baseline.services, &since))
        };
        let of_slos = if baseline.slos.is_empty() {
            None
        } else {
            let slos_now = match slos_now {
                Some(slos_now) => slos_now,
                None => {
                    let slos: Vec<Linked> = baseline
                        .slos
                        .iter()
                        .filter_map(|slo| linked_again(&slo.slo_id, slo.slo_name.as_ref()))
                        .collect();
                    self.read_slos(project_id, &slos, times, now).await?
                }
            };
            Some(evaluate_slos(&baseline.slos, &slos_now, times.done_at))
        };
        Ok(
            combine(of_slos, of_services).map(|evaluation| JudgedRecovery {
                evaluation,
                captured,
            }),
        )
    }

    /// The services, or the SLOs, the fix's incident or alert names, in its own project, each
    /// once (`readSubjectLinkedSignals`).
    async fn linked(
        &self,
        suggestion: &Suggestion,
        what: LinkedTable,
    ) -> Result<Vec<Linked>, sqlx::Error> {
        let (record, column, id) = match suggestion.subject() {
            Some(Subject::Incident(id)) => ("Incident", "incidentId", id),
            Some(Subject::Alert(id)) => ("Alert", "alertId", id),
            None => return Ok(Vec::new()),
        };
        let (table, linked_column, max) = match what {
            LinkedTable::Services => ("Service", "serviceId", MAX_VERIFIED_SERVICES),
            LinkedTable::Slos => (
                "ServiceLevelObjective",
                "serviceLevelObjectiveId",
                MAX_VERIFIED_SLOS,
            ),
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT DISTINCT linked."_id", linked."name"
               FROM "{record}{table}" link
               INNER JOIN "{record}" record
                 ON record."_id" = link."{column}" AND record."deletedAt" IS NULL
                AND record."projectId" = $2
               INNER JOIN "{table}" linked
                 ON linked."_id" = link."{linked_column}" AND linked."deletedAt" IS NULL
               WHERE link."{column}" = $1
               ORDER BY linked."name", linked."_id"
               LIMIT $3"#
        )))
        .bind(id)
        .bind(suggestion.project_id)
        .bind(i64::try_from(max).unwrap_or(i64::MAX))
        .fetch_all(self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(Linked {
                    id: row.try_get("_id")?,
                    name: row.try_get("name")?,
                })
            })
            .collect()
    }

    /// The services and SLOs as they were before a fix that started at `times.started_at`
    /// (`captureBaselineForSuggestion`).
    async fn read_baseline(
        &self,
        project_id: Uuid,
        services: &[Linked],
        slos_now: &[SloSnapshot],
        times: FixTimes,
        now: DateTime<Utc>,
    ) -> Result<TelemetryBaseline, String> {
        let before = times.started_at - Duration::minutes(PRE_WINDOW_MINUTES);
        let services = self
            .read_services(project_id, services, before, times.started_at)
            .await?;
        let history = if slos_now.is_empty() {
            HashMap::new()
        } else {
            // The history only fills in what the SLOs no longer say of then.
            self.read_slo_history(project_id, slos_now, times.started_at)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%project_id, %error, "the history of a fix's SLOs could not be read");
                    HashMap::new()
                })
        };
        Ok(TelemetryBaseline {
            captured_at: iso_time(now),
            executed_at: iso_time(times.started_at),
            pre_window_minutes: PRE_WINDOW_MINUTES as f64,
            services,
            slos: slos_now
                .iter()
                .map(|slo| {
                    slo_before(
                        slo,
                        history.get(&slo.slo_id.to_ascii_lowercase()),
                        times.started_at,
                    )
                })
                .collect(),
        })
    }

    /// What each service's spans and exceptions came to from `from` to `to`
    /// (`readServiceTelemetryWindow`).
    async fn read_services(
        &self,
        project_id: Uuid,
        services: &[Linked],
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<ServiceSnapshot>, String> {
        if services.is_empty() || to <= from {
            return Ok(Vec::new());
        }
        let clickhouse = self
            .clickhouse
            .ok_or("this server has no telemetry store to read")?;
        let ids = quoted(services.iter().map(|service| service.id));
        let (start, end) = (clickhouse_time(from), clickhouse_time(to));
        // Services only: hosts, clusters and monitors keep their rows under the same column.
        let spans = clickhouse
            .query_json_rows(&format!(
                "SELECT toString(primaryEntityId) AS service, toFloat64(count()) AS spans, \
                 toFloat64(countIf(statusCode = 2)) AS errors, \
                 quantile(0.99)(durationUnixNano) / 1000000 AS p99 \
                 FROM SpanItemV3 \
                 WHERE projectId = '{project_id}' AND startTime >= {start} AND startTime <= {end} \
                 AND retentionDate >= now() \
                 AND assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry') \
                 AND isNotNull(primaryEntityType) \
                 AND primaryEntityId IN ({ids}) \
                 GROUP BY service"
            ))
            .await?;
        // One crash reported twice is one exception.
        let exceptions = clickhouse
            .query_json_rows(&format!(
                "SELECT toString(primaryEntityId) AS service, toFloat64(count()) AS exceptions \
                 FROM ExceptionItemV3 \
                 WHERE projectId = '{project_id}' AND time >= {start} AND time <= {end} \
                 AND retentionDate >= now() AND duplicateOf = '' \
                 AND primaryEntityId IN ({ids}) \
                 GROUP BY service"
            ))
            .await?;
        let minutes = (to - from).num_milliseconds() as f64 / 60_000.0;
        let reading = |rows: &[Value], id: &Uuid, key: &str| -> f64 {
            rows.iter()
                .find(|row| {
                    row.get("service")
                        .and_then(Value::as_str)
                        .is_some_and(|service| service.eq_ignore_ascii_case(&id.to_string()))
                })
                .and_then(|row| row.get(key).and_then(Value::as_f64))
                .filter(|number| number.is_finite())
                .unwrap_or(0.0)
                .max(0.0)
        };
        Ok(services
            .iter()
            .map(|service| {
                let span_count = reading(&spans, &service.id, "spans");
                let errors = reading(&spans, &service.id, "errors").min(span_count);
                let exceptions = reading(&exceptions, &service.id, "exceptions");
                ServiceSnapshot {
                    service_id: service.id.to_string(),
                    service_name: service.name.clone(),
                    window_start: iso_time(from),
                    window_end: iso_time(to),
                    span_count: span_count as u64,
                    error_span_count: errors as u64,
                    error_rate: if span_count > 0.0 {
                        errors / span_count
                    } else {
                        0.0
                    },
                    p99_duration_ms: reading(&spans, &service.id, "p99"),
                    exception_count: exceptions as u64,
                    exception_rate_per_minute: exceptions / minutes,
                }
            })
            .collect())
    }

    /// The last burn rate, SLI and error budget each SLO's history kept before `before`
    /// (`readSloBaselineHistory`), by the SLO's id.
    async fn read_slo_history(
        &self,
        project_id: Uuid,
        slos: &[SloSnapshot],
        before: DateTime<Utc>,
    ) -> Result<HashMap<String, SloReadings>, String> {
        let Some(clickhouse) = self.clickhouse else {
            return Ok(HashMap::new());
        };
        let ids = quoted(
            slos.iter()
                .filter_map(|slo| Uuid::parse_str(&slo.slo_id).ok()),
        );
        let from = clickhouse_time(before - Duration::minutes(SLO_HISTORY_LOOKBACK_MINUTES));
        let to = clickhouse_time(before);
        let rows = clickhouse
            .query_json_rows(&format!(
                "SELECT toString(sloId) AS slo, toString(metricName) AS metric, \
                 argMax(value, tuple(bucketStart, version)) AS latest \
                 FROM SloHistory \
                 WHERE projectId = '{project_id}' AND sloId IN ({ids}) \
                 AND metricName IN ('burn.rate', 'sli.percent', 'error.budget.remaining.percent') \
                 AND bucketStart >= {from} AND bucketStart <= {to} \
                 GROUP BY slo, metric"
            ))
            .await?;
        let mut history: HashMap<String, SloReadings> = HashMap::new();
        for row in &rows {
            let (Some(slo), Some(metric), Some(latest)) = (
                row.get("slo").and_then(Value::as_str),
                row.get("metric").and_then(Value::as_str),
                row.get("latest").and_then(Value::as_f64),
            ) else {
                continue;
            };
            let readings = history.entry(slo.to_ascii_lowercase()).or_default();
            match metric {
                "burn.rate" if latest >= 0.0 => readings.burn_rate = Some(latest),
                "sli.percent" => readings.sli_percentage = Some(latest),
                "error.budget.remaining.percent" => {
                    readings.error_budget_remaining_percentage = Some(latest);
                }
                _ => {}
            }
        }
        Ok(history)
    }

    /// How each of `slos` stands now (`readSloSnapshots`): those that are on, with what their
    /// burn rate rules did around the fix.
    async fn read_slos(
        &self,
        project_id: Uuid,
        slos: &[Linked],
        times: FixTimes,
        now: DateTime<Utc>,
    ) -> Result<Vec<SloSnapshot>, String> {
        if slos.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = slos.iter().map(|slo| slo.id).collect();
        // A rule is open while what it raised last is not resolved; it resolved after the fix
        // when what it raised before the fix was resolved after it.
        let rows = sqlx::query(
            r#"SELECT s."_id", s."name", s."sloStatus", s."lastEvaluatedAt",
                      s."currentBurnRate"::float8 AS "burnRate",
                      s."currentSliPercentage"::float8 AS "sli",
                      s."errorBudgetRemainingPercentage"::float8 AS "budget",
                      s."targetPercentage"::float8 AS "target",
                      min(r."burnRateThreshold"::float8) FILTER (
                          WHERE r."burnRateThreshold" > 0
                            AND (COALESCE(r."longWindowInMinutes", 0) <= 0
                                 OR r."longWindowInMinutes" <= $3)
                      ) AS "threshold",
                      COALESCE(bool_or(
                          (r."lastAlertCreatedAt" IS NOT NULL
                           AND COALESCE(r."lastAlertResolvedAt" < r."lastAlertCreatedAt", TRUE))
                          OR (r."lastIncidentCreatedAt" IS NOT NULL
                           AND COALESCE(r."lastIncidentResolvedAt" < r."lastIncidentCreatedAt", TRUE))
                      ), FALSE) AS "isFiring",
                      COALESCE(bool_or(
                          (r."lastAlertCreatedAt" <= $4 AND r."lastAlertResolvedAt" > $4)
                          OR (r."lastIncidentCreatedAt" <= $4 AND r."lastIncidentResolvedAt" > $4)
                      ), FALSE) AS "resolvedSince"
               FROM "ServiceLevelObjective" s
               LEFT JOIN "ServiceLevelObjectiveBurnRateRule" r
                 ON r."serviceLevelObjectiveId" = s."_id" AND r."projectId" = s."projectId"
                AND r."isEnabled" = TRUE AND r."deletedAt" IS NULL
               WHERE s."projectId" = $1 AND s."_id" = ANY($2) AND s."deletedAt" IS NULL
                 AND s."isEnabled" = TRUE AND s."isArchived" = FALSE
               GROUP BY s."_id"
               ORDER BY s."name", s."_id""#,
        )
        .bind(project_id)
        .bind(&ids)
        .bind(COMPARABLE_LONG_WINDOW_MINUTES)
        .bind(times.started_at)
        .fetch_all(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        rows.iter()
            .map(|row| slo_of_row(row, now))
            .collect::<Result<Vec<SloSnapshot>, sqlx::Error>>()
            .map_err(|error| error.to_string())
    }
}

/// What a record links to: the tables are `<Record><Linked>`.
#[derive(Debug, Clone, Copy)]
enum LinkedTable {
    Services,
    Slos,
}

/// What an SLO's history kept of it before a fix.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct SloReadings {
    burn_rate: Option<f64>,
    sli_percentage: Option<f64>,
    error_budget_remaining_percentage: Option<f64>,
}

fn slo_of_row(row: &sqlx::postgres::PgRow, now: DateTime<Utc>) -> Result<SloSnapshot, sqlx::Error> {
    let id: Uuid = row.try_get("_id")?;
    let status: Option<String> = row.try_get("sloStatus")?;
    let status = status.as_deref().and_then(SloStatus::from_value);
    let finite = |column: &str| -> Result<Option<f64>, sqlx::Error> {
        Ok(row
            .try_get::<Option<f64>, _>(column)?
            .filter(|number| number.is_finite()))
    };
    let is_firing: bool = row.try_get("isFiring")?;
    let resolved_since: bool = row.try_get("resolvedSince")?;
    let last_evaluated_at: Option<DateTime<Utc>> = row.try_get("lastEvaluatedAt")?;
    Ok(SloSnapshot {
        slo_name: row.try_get("name")?,
        slo_status: status,
        current_burn_rate: finite("burnRate")?,
        current_sli_percentage: finite("sli")?,
        error_budget_remaining_percentage: finite("budget")?,
        target_percentage: finite("target")?,
        burn_rate_threshold: finite("threshold")?,
        // An SLO that measured nothing fires no rule.
        has_firing_burn_rate_rule: Some(is_firing && !status.is_some_and(SloStatus::is_unmeasured)),
        rule_resolved_after_remediation: resolved_since.then_some(true),
        last_evaluated_at: last_evaluated_at.map(iso_time),
        ..SloSnapshot::new(id.to_string(), iso_time(now))
    })
}

/// How `slo`, read now, was before a fix that started at `started_at`: as it is when it was
/// last evaluated before the fix, else as its history says - and with neither, only which one
/// it is, so that nothing read since the fix is taken for how it was.
fn slo_before(
    slo: &SloSnapshot,
    history: Option<&SloReadings>,
    started_at: DateTime<Utc>,
) -> SloSnapshot {
    let captured_at = iso_time(started_at);
    let history = history.copied().unwrap_or_default();
    let is_from_before = slo
        .last_evaluated_at
        .as_deref()
        .and_then(time)
        .is_some_and(|at| at <= started_at);
    if is_from_before {
        return SloSnapshot {
            captured_at,
            current_burn_rate: slo.current_burn_rate.or(history.burn_rate),
            current_sli_percentage: slo.current_sli_percentage.or(history.sli_percentage),
            error_budget_remaining_percentage: slo
                .error_budget_remaining_percentage
                .or(history.error_budget_remaining_percentage),
            ..slo.clone()
        };
    }
    let mut before = SloSnapshot {
        slo_name: slo.slo_name.clone(),
        target_percentage: slo.target_percentage,
        burn_rate_threshold: slo.burn_rate_threshold,
        ..SloSnapshot::new(slo.slo_id.clone(), captured_at)
    };
    if history.burn_rate.is_some() {
        before.current_burn_rate = history.burn_rate;
        before.current_sli_percentage = history.sli_percentage;
        before.error_budget_remaining_percentage = history.error_budget_remaining_percentage;
    }
    before
}

fn linked_again(id: &str, name: Option<&String>) -> Option<Linked> {
    Some(Linked {
        id: Uuid::parse_str(id).ok()?,
        name: name.cloned(),
    })
}

/// `ids` as a list of ClickHouse strings. An id is hex and hyphens, so nothing in it needs
/// escaping.
fn quoted(ids: impl Iterator<Item = Uuid>) -> String {
    ids.map(|id| format!("'{id}'"))
        .collect::<Vec<String>>()
        .join(", ")
}

/// `at` as a ClickHouse time, to the millisecond.
fn clickhouse_time(at: DateTime<Utc>) -> String {
    format!("fromUnixTimestamp64Milli({})", at.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STARTED: &str = "2026-12-17T08:00:00.000Z";

    fn at(text: &str) -> DateTime<Utc> {
        time(text).unwrap_or_default()
    }

    fn slo(rate: f64, evaluated_at: &str) -> SloSnapshot {
        SloSnapshot {
            slo_name: Some("Checkout".to_string()),
            slo_status: Some(SloStatus::AtRisk),
            current_burn_rate: Some(rate),
            target_percentage: Some(99.9),
            burn_rate_threshold: Some(6.0),
            has_firing_burn_rate_rule: Some(true),
            last_evaluated_at: Some(evaluated_at.to_string()),
            ..SloSnapshot::new("a-slo", "2026-12-17T08:10:00.000Z")
        }
    }

    #[test]
    fn an_slo_last_evaluated_before_the_fix_is_as_it_was() {
        let before = slo_before(&slo(14.0, "2026-12-17T07:59:00.000Z"), None, at(STARTED));
        assert_eq!(before.captured_at, STARTED);
        assert_eq!(before.current_burn_rate, Some(14.0));
        assert_eq!(before.has_firing_burn_rate_rule, Some(true));
    }

    #[test]
    fn what_was_read_since_the_fix_is_never_taken_for_how_it_was() {
        let since = slo(0.2, "2026-12-17T08:05:00.000Z");
        let unknown = slo_before(&since, None, at(STARTED));
        assert_eq!(unknown.current_burn_rate, None);
        assert_eq!(unknown.slo_status, None);
        assert_eq!(unknown.has_firing_burn_rate_rule, None);
        assert_eq!(unknown.burn_rate_threshold, Some(6.0));

        let history = SloReadings {
            burn_rate: Some(12.0),
            sli_percentage: Some(98.0),
            error_budget_remaining_percentage: None,
        };
        let known = slo_before(&since, Some(&history), at(STARTED));
        assert_eq!(known.current_burn_rate, Some(12.0));
        assert_eq!(known.current_sli_percentage, Some(98.0));
        assert_eq!(known.slo_status, None);
    }
}
