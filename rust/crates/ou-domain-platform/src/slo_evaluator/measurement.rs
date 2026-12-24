use super::*;
use crate::slo::{
    compute_burn_rate, compute_event_sli, compute_time_sli, floor_to_request_step,
    plan_request_counting, TimeSliInput, SLO_REQUEST_STEP_MINUTES,
};
use crate::slo_feed::{
    format_js_number, js_round, text, BURN_RATE_ALERT_RAISED, BURN_RATE_ALERT_RESOLVED,
    BURN_RATE_INCIDENT_DECLARED, BURN_RATE_INCIDENT_RESOLVED, ERROR_BUDGET_POLICY_ALERT_RAISED,
    ERROR_BUDGET_POLICY_ALERT_RESOLVED, ERROR_BUDGET_POLICY_INCIDENT_DECLARED,
    ERROR_BUDGET_POLICY_INCIDENT_RESOLVED,
};
use crate::slo_metric_counting::{
    count_metric_steps, newest_metric_point_type, slo_metric_uncounted_reason,
};
use crate::slo_request_filter::{
    normalize_slo_request_filter, request_filter_statement, SloRequestFilterTerm,
};
use crate::state::{
    MonitorTimelineEntry, SliType, SloErrorBudgetPolicyTierRecord, SloEventBucket,
    SloMetricQueryConfig, SloMultiMonitorMode,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::insert_refusals::of_kept_rows;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, parse_datetime_value, to_array_text,
    wire_value_to_f64, ChParamType, ClickHouseClient, QuerySettings, Statement, StatementGenerator,
    TimeoutOverflowMode,
};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::js;
use ou_schema_ir::find_ch_table;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// One burn rate rule (`evaluateBurnRateRule`): it fires on a full long window when both
/// windows breach its threshold (and the long one counted enough requests); a breached long
/// window with a recovered short one holds; otherwise what it has open is resolved.
pub(super) async fn evaluate_burn_rate_rule(
    ctx: &RecordContext<'_>,
    rule: &FullBurnRateRule,
    sli_type: SliType,
    measurement: &MeasuredSli,
    multi_mode: SloMultiMonitorMode,
    target_percentage: f64,
) -> Result<u64, String> {
    let source = RecordSource {
        kind: SourceKind::BurnRateRule,
        table: "ServiceLevelObjectiveBurnRateRule",
        id: rule.id,
        name: &rule.name,
        fingerprint: burn_rate_fingerprint(ctx.slo_id, rule.id),
        noun: "burn rate rule",
        feed_noun: "Burn rate rule",
        short_noun: "rule",
        resolved_by_hand_follow_up: "The burn has recovered, so the rule can fire again.",
        alert_raised: BURN_RATE_ALERT_RAISED,
        alert_resolved: BURN_RATE_ALERT_RESOLVED,
        incident_declared: BURN_RATE_INCIDENT_DECLARED,
        incident_resolved: BURN_RATE_INCIDENT_RESOLVED,
        should_create_alert: rule.should_create_alert,
        should_create_incident: rule.should_create_incident,
        auto_resolve_alert: rule.auto_resolve_alert,
        auto_resolve_incident: rule.auto_resolve_incident,
        // Its long window unless it says otherwise.
        refire_suppression_minutes: rule
            .refire_suppression_minutes
            .map_or(i64::from(rule.long_window_minutes), i64::from),
        lifecycle: rule.lifecycle,
        outputs: &rule.outputs,
    };
    if rule.burn_rate_threshold.is_nan()
        || rule.burn_rate_threshold <= 0.0
        || rule.long_window_minutes == 0
        || rule.short_window_minutes == 0
    {
        let root_cause = text("Auto-resolved because this SLO burn rate rule no longer has a valid threshold and window configuration, so it can no longer justify staying open.");
        return resolve_source_outputs(ctx, &source, &root_cause, false).await;
    }
    let long_minutes = i64::from(rule.long_window_minutes);
    // Both windows end where the measurement's do: a request SLI's at its newest settled
    // step, so a 5-minute window holds the newest counted step rather than none.
    let windows_end = measurement.windows_end;
    let has_full_long_window = measurement
        .earliest_data
        .is_some_and(|earliest| earliest <= windows_end - Duration::minutes(long_minutes));
    if has_full_long_window {
        let (long_burn, long_samples) = measure_subwindow_burn_rate(
            sli_type,
            measurement,
            multi_mode,
            target_percentage,
            windows_end - Duration::minutes(long_minutes),
            windows_end,
        )?;
        let (short_burn, _) = measure_subwindow_burn_rate(
            sli_type,
            measurement,
            multi_mode,
            target_percentage,
            windows_end - Duration::minutes(i64::from(rule.short_window_minutes)),
            windows_end,
        )?;
        // A request SLI's windows are counted in requests: a rule does not fire on fewer
        // than its minimum in its long window. Every second is a sample of a time SLI.
        let enough_samples = sli_type == SliType::MonitorUptime
            || rule
                .minimum_sample_count
                .filter(|m| *m > 0)
                .is_none_or(|minimum| long_samples >= f64::from(minimum));
        let threshold = rule.burn_rate_threshold;
        if long_burn >= threshold && short_burn >= threshold && enough_samples {
            if !is_slo_still_evaluated(&ctx.deps.pool, ctx.slo_id).await? {
                return Ok(0);
            }
            let declaration = build_burn_rate_declaration(ctx, rule, long_burn, short_burn);
            return fire_source(ctx, &source, &declaration).await;
        }
        // A breached long window with a recovered short one is neither firing nor resolved.
        if long_burn >= threshold {
            return Ok(0);
        }
    }
    let root_cause = if has_full_long_window {
        text("Burn rate dropped below threshold.")
    } else if sli_type == SliType::MonitorUptime {
        FeedMarkdown::template(
            &[
                "The SLO no longer has ",
                " minutes of monitoring history, so this burn rate rule can no longer justify an open alert or incident.",
            ],
            &[MarkdownArg::Text(&rule.long_window_minutes.to_string())],
        )
    } else {
        FeedMarkdown::template(
            &[
                "The SLO no longer has ",
                " minutes of counted requests, so this burn rate rule can no longer justify an open alert or incident.",
            ],
            &[MarkdownArg::Text(&rule.long_window_minutes.to_string())],
        )
    };
    resolve_source_outputs(ctx, &source, &root_cause, has_full_long_window).await
}

/// One tier of the error budget policy (`evaluatePolicyTierOutputs`): the tier the SLO is in
/// raises what it is set to raise; any other resolves what it has open - superseded by a
/// more severe tier whatever its auto-resolve switches say, recovered as a burn rate rule
/// recovers.
pub(super) async fn evaluate_policy_tier_outputs(
    ctx: &RecordContext<'_>,
    tier: &FullPolicyTier,
    current_tier: Option<&FullPolicyTier>,
) -> Result<u64, String> {
    let source = RecordSource {
        kind: SourceKind::PolicyTier,
        table: "ServiceLevelObjectiveErrorBudgetPolicyTier",
        id: tier.id_uuid,
        name: &tier.record.name,
        fingerprint: policy_tier_fingerprint(ctx.slo_id, &tier.record.id),
        noun: "error budget policy tier",
        feed_noun: "Error budget policy tier",
        short_noun: "tier",
        resolved_by_hand_follow_up: "The SLO has left the tier, so the tier can raise it again.",
        alert_raised: ERROR_BUDGET_POLICY_ALERT_RAISED,
        alert_resolved: ERROR_BUDGET_POLICY_ALERT_RESOLVED,
        incident_declared: ERROR_BUDGET_POLICY_INCIDENT_DECLARED,
        incident_resolved: ERROR_BUDGET_POLICY_INCIDENT_RESOLVED,
        should_create_alert: tier.should_create_alert,
        should_create_incident: tier.should_create_incident,
        auto_resolve_alert: tier.auto_resolve_alert,
        auto_resolve_incident: tier.auto_resolve_incident,
        // A tier has no re-fire suppression: its hysteresis keeps it from flapping.
        refire_suppression_minutes: 0,
        lifecycle: tier.lifecycle,
        outputs: &tier.outputs,
    };
    let is_current = current_tier.is_some_and(|c| c.id_uuid == tier.id_uuid);
    if is_current {
        if !is_slo_still_evaluated(&ctx.deps.pool, ctx.slo_id).await? {
            return Ok(0);
        }
        let declaration = build_policy_tier_declaration(ctx, tier);
        return fire_source(ctx, &source, &declaration).await;
    }
    let superseded = current_tier
        .filter(|current| current.record.threshold_percentage < tier.record.threshold_percentage);
    let root_cause = match superseded {
        Some(current) => FeedMarkdown::template(
            &[
                "Superseded: SLO \"",
                "\" entered the more severe \"",
                "\" tier of its error budget policy.",
            ],
            &[
                MarkdownArg::Text(ctx.slo_name),
                MarkdownArg::Text(&current.record.name),
            ],
        ),
        None => FeedMarkdown::template(
            &[
                "The error budget of SLO \"",
                "\" recovered out of the \"",
                "\" tier of its error budget policy.",
            ],
            &[
                MarkdownArg::Text(ctx.slo_name),
                MarkdownArg::Text(&tier.record.name),
            ],
        ),
    };
    // Superseded is not a recovery: the record no longer describes the SLO.
    resolve_source_outputs(ctx, &source, &root_cause, superseded.is_none()).await
}

pub(super) struct MonitorUptimeContext {
    /// The monitors the SLO's join rows name, whether they exist or not.
    pub(super) attached_monitor_count: i64,
    pub(super) monitor_ids: Vec<String>,
    /// What the guards read of each monitor that exists.
    pub(super) monitors: Vec<SloMonitorFacts>,
    pub(super) downtime_status_ids: Vec<String>,
    pub(super) first_measured_at: BTreeMap<String, DateTime<Utc>>,
    pub(super) timelines: Vec<MonitorTimelineEntry>,
}

/// What the guards read of one monitor of the SLO.
pub(super) struct SloMonitorFacts {
    /// Archived, or its active monitoring off - by hand, by a manual incident or by a
    /// maintenance event (`MonitorPauseState.isPaused`).
    pub(super) is_paused: bool,
    /// Nothing has measured it yet, and something checks it (`MonitorFirstCheck.isNeverMeasured`).
    pub(super) is_never_measured: bool,
}

impl MonitorUptimeContext {
    /// Whether the SLO waits for its monitors' first check (`areSloMonitorsWaitingForFirstCheck`):
    /// some monitor is not paused, and nothing has measured any of those.
    pub(super) fn is_waiting_for_first_check(&self) -> bool {
        let mut not_paused = self.monitors.iter().filter(|m| !m.is_paused).peekable();
        not_paused.peek().is_some() && not_paused.all(|m| m.is_never_measured)
    }

    /// How far back the monitors' data reaches: the earliest status a monitor recorded
    /// after its first check (`getEarliestEventStartDate`).
    pub(super) fn earliest_data(&self) -> Option<DateTime<Utc>> {
        self.timelines
            .iter()
            .map(|t| match self.first_measured_at.get(&t.monitor_id) {
                Some(first) => t.starts_at.max(*first),
                None => t.starts_at,
            })
            .min()
    }
}

pub(super) struct MeasuredSli {
    pub(super) sli_percentage: f64,
    pub(super) budget_remaining_pct: f64,
    pub(super) budget_total_seconds: Option<f64>,
    pub(super) budget_remaining_seconds: Option<f64>,
    pub(super) good_events: Option<f64>,
    pub(super) total_events: Option<f64>,
    pub(super) budget_total_events: Option<f64>,
    pub(super) budget_remaining_events: Option<f64>,
    pub(super) burn_rate: f64,
    pub(super) monitor_ctx: Option<MonitorUptimeContext>,
    pub(super) event_buckets: Vec<SloEventBucket>,
    /// How far back the measured data reaches, for a burn rate rule's full-window gate.
    pub(super) earliest_data: Option<DateTime<Utc>>,
    /// Where every window of the measurement ends - its burn rates' included: now for a
    /// monitor's time, and the newest settled step for requests or a metric's events
    /// (`countedUntil`), whose steps are summed only once their events have arrived.
    pub(super) windows_end: DateTime<Utc>,
}

pub(super) struct FullPolicyTier {
    pub(super) id_uuid: Uuid,
    pub(super) record: SloErrorBudgetPolicyTierRecord,
    pub(super) is_enabled: bool,
    pub(super) lifecycle: Lifecycle,
    pub(super) should_create_alert: bool,
    pub(super) should_create_incident: bool,
    pub(super) auto_resolve_alert: bool,
    pub(super) auto_resolve_incident: bool,
    pub(super) outputs: SourceOutputs,
}

pub(super) struct FullBurnRateRule {
    pub(super) id: Uuid,
    pub(super) name: String,
    pub(super) burn_rate_threshold: f64,
    pub(super) long_window_minutes: u32,
    pub(super) short_window_minutes: u32,
    pub(super) minimum_sample_count: Option<i32>,
    pub(super) refire_suppression_minutes: Option<i32>,
    pub(super) lifecycle: Lifecycle,
    pub(super) should_create_alert: bool,
    pub(super) should_create_incident: bool,
    pub(super) auto_resolve_alert: bool,
    pub(super) auto_resolve_incident: bool,
    pub(super) outputs: SourceOutputs,
}

pub(super) fn measure_subwindow_burn_rate(
    sli_type: SliType,
    measured: &MeasuredSli,
    multi_mode: SloMultiMonitorMode,
    target_percentage: f64,
    window_start: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<(f64, f64), String> {
    match sli_type {
        SliType::MonitorUptime => {
            let Some(ref m_ctx) = measured.monitor_ctx else {
                return Ok((0.0, 0.0));
            };
            let res = compute_time_sli(TimeSliInput {
                monitor_ids: &m_ctx.monitor_ids,
                timelines: &m_ctx.timelines,
                downtime_status_ids: &m_ctx.downtime_status_ids,
                first_measured_at: &m_ctx.first_measured_at,
                window_start,
                window_end: now,
                now,
                mode: multi_mode,
            });
            let br = compute_burn_rate(res.bad_seconds, res.total_seconds, target_percentage)
                .map_err(|e| e.to_string())?;
            Ok((br, res.total_seconds))
        }
        SliType::RequestSuccess | SliType::RequestLatency | SliType::Metric => {
            let res = compute_event_sli(&measured.event_buckets, window_start, now, None);
            let total_f = res.total_count as f64;
            let good_f = res.good_count as f64;
            let bad = (total_f - good_f).max(0.0);
            let br =
                compute_burn_rate(bad, total_f, target_percentage).map_err(|e| e.to_string())?;
            Ok((br, total_f))
        }
    }
}

pub(super) async fn load_monitor_uptime_context(
    pool: &PgPool,
    project_id: Uuid,
    slo_id: Uuid,
) -> Result<MonitorUptimeContext, String> {
    let attached_monitor_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ServiceLevelObjectiveMonitor"
           WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_one(pool)
    .await
    .map_err(|err| format!("Failed to count SLO monitors: {err}"))?;
    let monitor_rows = sqlx::query(
        r#"SELECT m."_id", m."firstMeasuredAt", m."monitorType",
                  COALESCE(m."isArchived", false) AS "isArchived",
                  COALESCE(m."disableActiveMonitoring", false) AS "disableActiveMonitoring",
                  COALESCE(m."disableActiveMonitoringBecauseOfManualIncident", false)
                      AS "disableActiveMonitoringBecauseOfManualIncident",
                  COALESCE(m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", false)
                      AS "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"
           FROM "ServiceLevelObjectiveMonitor" j
           JOIN "Monitor" m ON m."_id" = j."monitorId" AND m."deletedAt" IS NULL
           WHERE j."serviceLevelObjectiveId" = $1 AND m."projectId" = $2
           ORDER BY m."_id" ASC"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO monitors: {err}"))?;

    let mut monitor_uuids = Vec::with_capacity(monitor_rows.len());
    let mut monitor_ids = Vec::with_capacity(monitor_rows.len());
    let mut monitors = Vec::with_capacity(monitor_rows.len());
    let mut first_measured_at = BTreeMap::new();
    for r in monitor_rows {
        let id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let fm: Option<DateTime<Utc>> = r.try_get("firstMeasuredAt").unwrap_or(None);
        let monitor_type: Option<String> = r.try_get("monitorType").unwrap_or(None);
        let flag = |column: &str| r.try_get::<bool, _>(column).unwrap_or(false);
        monitors.push(SloMonitorFacts {
            is_paused: flag("isArchived")
                || flag("disableActiveMonitoring")
                || flag("disableActiveMonitoringBecauseOfManualIncident")
                || flag("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"),
            is_never_measured: fm.is_none()
                && monitor_type
                    .as_deref()
                    .is_some_and(|t| !t.is_empty() && t != "Manual"),
        });
        monitor_uuids.push(id);
        let id_str = id.to_string();
        if let Some(ts) = fm {
            first_measured_at.insert(id_str.clone(), ts);
        }
        monitor_ids.push(id_str);
    }

    let down_rows = sqlx::query(
        r#"SELECT "monitorStatusId"
           FROM "ServiceLevelObjectiveDownMonitorStatus"
           WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO downtime statuses: {err}"))?;

    let mut downtime_status_ids: Vec<String> = down_rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("monitorStatusId").ok())
        .map(|u| u.to_string())
        .collect();

    // Critical fallback (#14461): when no explicit downtime statuses are attached,
    // ALL non-operational monitor statuses (Degraded, Offline, etc.) count as downtime.
    if downtime_status_ids.is_empty() {
        let non_op = sqlx::query(
            r#"SELECT "_id" FROM "MonitorStatus"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND COALESCE("isOperationalState", false) = false"#,
        )
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("Failed to load fallback non-operational MonitorStatus: {err}"))?;
        downtime_status_ids = non_op
            .iter()
            .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
            .map(|u| u.to_string())
            .collect();
    }

    let timelines = if monitor_uuids.is_empty() {
        Vec::new()
    } else {
        let trows = sqlx::query(
            r#"SELECT "monitorId", "monitorStatusId",
                      COALESCE("startsAt", "createdAt") AS "startsAt",
                      "endsAt", COALESCE("isMonitoringOff", false) AS "isMonitoringOff"
               FROM "MonitorStatusTimeline"
               WHERE "monitorId" = ANY($1) AND "deletedAt" IS NULL
               ORDER BY COALESCE("startsAt", "createdAt") ASC, "_id" ASC"#,
        )
        .bind(&monitor_uuids)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("Failed to load MonitorStatusTimeline: {err}"))?;
        let mut out = Vec::with_capacity(trows.len());
        for t in trows {
            out.push(MonitorTimelineEntry {
                monitor_id: t
                    .try_get::<Uuid, _>("monitorId")
                    .map_err(|e| e.to_string())?
                    .to_string(),
                status_id: t
                    .try_get::<Uuid, _>("monitorStatusId")
                    .map_err(|e| e.to_string())?
                    .to_string(),
                starts_at: t.try_get("startsAt").map_err(|e| e.to_string())?,
                ends_at: t.try_get("endsAt").unwrap_or(None),
                is_monitoring_off: t.try_get("isMonitoringOff").unwrap_or(false),
            });
        }
        out
    };

    Ok(MonitorUptimeContext {
        attached_monitor_count,
        monitor_ids,
        monitors,
        downtime_status_ids,
        first_measured_at,
        timelines,
    })
}

pub(super) async fn load_slo_service_ids(
    pool: &PgPool,
    slo_id: Uuid,
) -> Result<Vec<String>, String> {
    let rows = sqlx::query(
        r#"SELECT "serviceId" FROM "ServiceLevelObjectiveService"
           WHERE "serviceLevelObjectiveId" = $1"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO services: {err}"))?;
    Ok(rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("serviceId").ok())
        .map(|u| u.to_string())
        .collect())
}

/// How long one count of a range may run (`SLO_REQUEST_COUNT_TIME_LIMIT_SECONDS`).
pub(super) const SLO_REQUEST_COUNT_TIME_LIMIT_SECONDS: u32 = 45;

/// How long older pieces are counted in one evaluation, at most
/// (`SLO_REQUEST_BACKFILL_TIME_BUDGET_MILLISECONDS`): the worker measures every SLO in turn,
/// so a busy project's history is filled in over several evaluations rather than in one.
pub(super) const SLO_REQUEST_BACKFILL_TIME_BUDGET: std::time::Duration =
    std::time::Duration::from_secs(5);

/// The good and total events of each 5-minute step of what was counted.
pub(super) type StepCounts = BTreeMap<DateTime<Utc>, (u64, u64)>;

/// What an evaluation's counting covers now (`SloRequestMeasurement`): from its first counted
/// step to the end of its last.
#[derive(Debug, Clone, Copy)]
pub(super) struct CountedSteps {
    pub(super) first: DateTime<Utc>,
    pub(super) last: DateTime<Utc>,
}

/// What counts an event SLO's events over a range of steps.
pub(super) enum EventCounter<'a> {
    /// A request SLO's entry spans of its services, those its filter keeps.
    Requests {
        service_ids: &'a [String],
        sli_type: SliType,
        latency_threshold_ms: Option<f64>,
        filter: &'a [SloRequestFilterTerm],
    },
    /// A Metric SLO's metric, of its services' points.
    Metric {
        service_ids: &'a [String],
        config: &'a SloMetricQueryConfig,
    },
}

/// What a request or metric SLO's counts are counted for (`SloRequestCounting.getFingerprint`):
/// its SLI type, its services, a Request Latency SLO's threshold, its request filter when it
/// has one, and a Metric SLO's metric; another starts the counting again. Written as Node's
/// `JSON.stringify` writes the same object, key by key, so a fingerprint Node kept matches.
pub fn event_accumulation_fingerprint(
    sli_type: &str,
    service_ids: &[String],
    latency_threshold_ms: Option<f64>,
    request_filter: Option<&str>,
    metric_query_config: Option<&Value>,
) -> String {
    let mut service_ids: Vec<&str> = service_ids.iter().map(String::as_str).collect();
    service_ids.sort_unstable();
    service_ids.dedup();
    let text = |value: &str| Value::String(value.to_string()).to_string();
    let threshold = latency_threshold_ms
        .filter(|threshold| {
            sli_type == "Request Latency" && threshold.is_finite() && *threshold != 0.0
        })
        .map_or_else(|| "null".to_string(), format_js_number);
    let mut json = format!(
        r#"{{"version":1,"sliType":{},"serviceIds":[{}],"latencyThresholdInMilliseconds":{threshold}"#,
        text(sli_type),
        service_ids
            .iter()
            .copied()
            .map(text)
            .collect::<Vec<_>>()
            .join(","),
    );
    if let Some(filter) = normalize_slo_request_filter(request_filter) {
        json.push_str(&format!(r#","requestFilter":{}"#, text(filter)));
    }
    if sli_type == "Metric" {
        if let Some(parts) = metric_query_config.and_then(metric_fingerprint_parts) {
            json.push_str(&format!(r#","metric":{parts}"#));
        }
    }
    json.push('}');
    hex::encode(Sha256::digest(json.as_bytes()))
}

/// A Metric SLO's metric as its fingerprint reads it (`getSloMetricQueryFingerprintParts` of
/// `normalizeSloMetricQueryConfig`), as JSON; `None` for a configuration that is no object.
pub(super) fn metric_fingerprint_parts(config: &Value) -> Option<String> {
    let config = config.as_object()?;
    let trimmed = |key: &str| {
        config
            .get(key)
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|value| !value.is_empty())
    };
    let text = |value: &str| Value::String(value.to_string()).to_string();
    let kind = config
        .get("kind")
        .and_then(Value::as_str)
        .filter(|kind| matches!(*kind, "Counter" | "Histogram"));
    // `positiveNumberOrUndefined`: any finite number, despite its name.
    let number = |key: &str| -> Option<f64> {
        let number = match config.get(key)? {
            Value::Number(number) => number.as_f64()?,
            Value::String(text) if !text.is_empty() => js::string_to_number(text),
            Value::Bool(flag) => f64::from(u8::from(*flag)),
            _ => return None,
        };
        number.is_finite().then_some(number)
    };
    let or_null = |value: Option<String>| value.unwrap_or_else(|| "null".to_string());
    let mut parts = format!(
        r#"{{"metricName":{}"#,
        text(trimmed("metricName").unwrap_or(""))
    );
    if let Some(kind) = kind {
        parts.push_str(&format!(r#","kind":{}"#, text(kind)));
    }
    let good_filter = (kind == Some("Counter"))
        .then(|| trimmed("goodFilter").map(text))
        .flatten();
    let good_at_or_under = (kind == Some("Histogram"))
        .then(|| number("goodAtOrUnder").map(format_js_number))
        .flatten();
    parts.push_str(&format!(
        r#","goodFilter":{},"goodAtOrUnder":{},"filter":{}}}"#,
        or_null(good_filter),
        or_null(good_at_or_under),
        or_null(trimmed("filter").map(text)),
    ));
    Some(parts)
}

/// The start of every step of `[from, to)` (`listRequestStepStarts`).
pub(super) fn step_starts((from, to): (DateTime<Utc>, DateTime<Utc>)) -> Vec<DateTime<Utc>> {
    let mut starts = Vec::new();
    let mut at = floor_to_request_step(from);
    while at < to {
        starts.push(at);
        at += Duration::minutes(SLO_REQUEST_STEP_MINUTES);
    }
    starts
}

/// A count ClickHouse answered, which may arrive as text; anything else is none (`toCount`).
pub(super) fn to_count(value: Option<&Value>) -> u64 {
    let count = value
        .and_then(|value| wire_value_to_f64(value, "count").ok())
        .unwrap_or(0.0);
    if count.is_finite() && count > 0.0 {
        count.round() as u64
    } else {
        0
    }
}

pub(super) struct RequestCountQuery<'a> {
    pub(super) project_id: Uuid,
    pub(super) service_ids: &'a [String],
    pub(super) sli_type: SliType,
    pub(super) latency_threshold_ms: Option<f64>,
    pub(super) filter: &'a [SloRequestFilterTerm],
    pub(super) range: (DateTime<Utc>, DateTime<Utc>),
}

/// The good and total requests of every step of `range` (`buildCountStatement`, `countRange`):
/// counted in ClickHouse from the entry spans of the SLO's services in the range, within their
/// retention, that its filter keeps; bad when their status is Error (Request Success) or when
/// they took longer than the threshold (Request Latency). A step without requests counts zero.
pub(super) async fn count_request_range(
    ch: &ClickHouseClient,
    query: &RequestCountQuery<'_>,
) -> Result<StepCounts, String> {
    let &RequestCountQuery {
        project_id,
        service_ids,
        sli_type,
        latency_threshold_ms,
        filter,
        range,
    } = query;
    let mut counts: StepCounts = step_starts(range)
        .into_iter()
        .map(|step| (step, (0, 0)))
        .collect();
    if counts.is_empty() {
        return Ok(counts);
    }
    let span_table = find_ch_table("SpanItemV3").ok_or("The SpanItemV3 table is not known.")?;
    let generator = StatementGenerator::new(span_table, ch.database());
    let step_seconds = SLO_REQUEST_STEP_MINUTES * 60;
    let mut stmt = Statement::from_sql(format!(
        "SELECT intDiv(toUnixTimestamp(startTime), {step_seconds}) * {step_seconds} AS stepStart, count() AS totalCount, "
    ));
    if sli_type == SliType::RequestLatency {
        let threshold_ns = js_round(latency_threshold_ms.unwrap_or(0.0) * 1_000_000.0);
        stmt.push_sql("countIf(durationUnixNano > ");
        stmt.push_param(ChParamType::Int64, format!("{}", threshold_ns as i64));
        stmt.push_sql(") AS badCount");
    } else {
        // `statusCode = 2` reads an Unset span as good, as OpenTelemetry means it.
        stmt.push_sql("countIf(statusCode = 2) AS badCount");
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SpanItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(range.0),
    );
    stmt.push_sql(" AND startTime < ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(range.1),
    );
    stmt.push_sql(" AND isEntrySpan = 1 AND primaryEntityId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(service_ids));
    stmt.push_sql(" AND retentionDate >= now()");
    stmt.append(
        &request_filter_statement(&generator, filter)
            .map_err(|err| format!("The request filter could not be compiled: {err}"))?,
    );
    stmt.push_sql(" GROUP BY stepStart");
    let settings = QuerySettings {
        max_execution_time_secs: Some(SLO_REQUEST_COUNT_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    };
    let rows = ch
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|err| format!("Failed to count the requests: {err}"))?;
    for row in rows {
        let step = row
            .get("stepStart")
            .and_then(|value| wire_value_to_f64(value, "stepStart").ok())
            .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds as i64, 0));
        // A span outside the range cannot be in it: a step is never invented.
        let Some(entry) = step.and_then(|step| counts.get_mut(&step)) else {
            continue;
        };
        let total = to_count(row.get("totalCount"));
        let bad = to_count(row.get("badCount")).min(total);
        *entry = (total - bad, total);
    }
    Ok(counts)
}

/// The good and total events of every step of `range`, by `counter`.
pub(super) async fn count_event_range(
    ch: &ClickHouseClient,
    project_id: Uuid,
    counter: &EventCounter<'_>,
    range: (DateTime<Utc>, DateTime<Utc>),
) -> Result<StepCounts, String> {
    match counter {
        EventCounter::Requests {
            service_ids,
            sli_type,
            latency_threshold_ms,
            filter,
        } => {
            count_request_range(
                ch,
                &RequestCountQuery {
                    project_id,
                    service_ids,
                    sli_type: *sli_type,
                    latency_threshold_ms: *latency_threshold_ms,
                    filter,
                    range,
                },
            )
            .await
        }
        EventCounter::Metric {
            service_ids,
            config,
        } => count_metric_range(ch, project_id, service_ids, config, range).await,
    }
}

pub(super) struct EventMeasurementInput<'a> {
    pub(super) project_id: Uuid,
    pub(super) slo_id: Uuid,
    pub(super) counter: &'a EventCounter<'a>,
    pub(super) needed_from: DateTime<Utc>,
    pub(super) stored_first: Option<DateTime<Utc>>,
    pub(super) stored_last: Option<DateTime<Utc>>,
    pub(super) is_same_counting: bool,
    pub(super) now: DateTime<Utc>,
}

/// One evaluation's counting, start to finish (`SloRequestCounting.measure`): the plan, the
/// newest steps counted - a failure is the evaluation's, measured again on its next cadence
/// with its cursors where they were - then older pieces while time allows, a failure of
/// which only stops them, and the counts kept in `SloHistory`, zeros included, so a step
/// counted again replaces what was there.
pub(super) async fn measure_events(
    ch: &ClickHouseClient,
    input: &EventMeasurementInput<'_>,
) -> Result<CountedSteps, String> {
    let &EventMeasurementInput {
        project_id,
        slo_id,
        counter,
        needed_from,
        stored_first,
        stored_last,
        is_same_counting,
        now,
    } = input;
    let plan = plan_request_counting(
        now,
        needed_from,
        stored_first,
        stored_last,
        is_same_counting,
    );
    let mut counted = StepCounts::new();
    if let Some(forward) = plan.forward {
        counted.extend(count_event_range(ch, project_id, counter, forward).await?);
    }
    let mut first = plan.first_accumulated_bucket_start_at;
    let backfill_started = std::time::Instant::now();
    for piece in plan.backfill {
        if backfill_started.elapsed() >= SLO_REQUEST_BACKFILL_TIME_BUDGET {
            break;
        }
        match count_event_range(ch, project_id, counter, piece).await {
            Ok(counts) => {
                counted.extend(counts);
                first = piece.0;
            }
            Err(err) => {
                tracing::error!(
                    slo_id = %slo_id,
                    project_id = %project_id,
                    "SloRequestCounting - Could not count the requests of SLO {slo_id} from {} to {}; the next evaluation counts them: {err}",
                    piece.0.to_rfc3339(),
                    piece.1.to_rfc3339()
                );
                break;
            }
        }
    }
    if !counted.is_empty() {
        let points: Vec<(&str, DateTime<Utc>, f64)> = counted
            .iter()
            .flat_map(|(step, (good, total))| {
                [
                    ("good.count", *step, *good as f64),
                    ("total.count", *step, *total as f64),
                ]
            })
            .collect();
        of_kept_rows(write_slo_history_points(
            ch, project_id, slo_id, &points, now,
        ))
        .await?;
    }
    Ok(CountedSteps {
        first,
        last: plan.last_accumulated_bucket_end_at,
    })
}

/// A Metric SLO's good and total events of every step of `range`, a step without events
/// counting zero (`SloMetricCounting.countRange`): each series' increases of its services'
/// points, counted in ClickHouse. A step's events are kept as whole events.
pub(super) async fn count_metric_range(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    config: &SloMetricQueryConfig,
    range: (DateTime<Utc>, DateTime<Utc>),
) -> Result<StepCounts, String> {
    let mut counts: StepCounts = step_starts(range)
        .into_iter()
        .map(|step| (step, (0, 0)))
        .collect();
    if counts.is_empty() || service_ids.is_empty() {
        return Ok(counts);
    }
    let steps = count_metric_steps(
        ch,
        &project_id.to_string(),
        service_ids,
        config,
        range,
        SLO_REQUEST_STEP_MINUTES * 60,
    )
    .await?;
    for (step, good, total) in steps {
        // A point outside the range cannot be in it: a step is never invented.
        let Some(entry) =
            DateTime::<Utc>::from_timestamp(step, 0).and_then(|step| counts.get_mut(&step))
        else {
            continue;
        };
        *entry = (good.round() as u64, total.round() as u64);
    }
    Ok(counts)
}

/// Why a Metric SLO that counted nothing counted nothing, when its metric's newest point
/// says so (`getSloMetricUncountedReasonOf`); `None` when that point is of the kind it counts,
/// there is none, or it cannot be read, which is logged.
pub(super) async fn metric_uncounted_reason(
    ch: &ClickHouseClient,
    project_id: Uuid,
    service_ids: &[String],
    config: &SloMetricQueryConfig,
    range: (DateTime<Utc>, DateTime<Utc>),
) -> Option<&'static str> {
    match newest_metric_point_type(
        ch,
        &project_id.to_string(),
        service_ids,
        &config.metric_name,
        range,
    )
    .await
    {
        Ok(point_type) => slo_metric_uncounted_reason(point_type.as_deref(), Some(config.kind)),
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                "Slo:EvaluateSlos - Error reading the kind of a Metric SLO's metric: {err}"
            );
            None
        }
    }
}

pub(super) async fn load_slo_event_buckets_from_ch(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Result<Vec<SloEventBucket>, String> {
    let mut stmt =
        Statement::from_sql("SELECT bucketStart, metricName, argMax(value, version) AS val FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".SloHistory WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND sloId = ");
    stmt.push_param(ChParamType::String, slo_id.to_string());
    stmt.push_sql(" AND metricName IN ('good.count', 'total.count') AND bucketStart >= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(window_start),
    );
    stmt.push_sql(" AND bucketStart <= ");
    stmt.push_param(
        ChParamType::DateTime,
        format_clickhouse_datetime(window_end),
    );
    stmt.push_sql(" GROUP BY bucketStart, metricName ORDER BY bucketStart ASC");

    let rows = ch
        .query_statement_json_values(&stmt, &QuerySettings::background())
        .await
        .map_err(|err| format!("Failed to read SloHistory buckets: {err}"))?;

    let mut by_bucket: BTreeMap<DateTime<Utc>, (Option<u64>, Option<u64>)> = BTreeMap::new();
    for r in rows {
        let Some(bucket) = r
            .get("bucketStart")
            .and_then(|v| parse_datetime_value(v).ok())
        else {
            continue;
        };
        let metric = r.get("metricName").and_then(Value::as_str).unwrap_or("");
        let val = r
            .get("val")
            .and_then(|v| wire_value_to_f64(v, "val").ok())
            .unwrap_or(0.0)
            .max(0.0)
            .round() as u64;
        let entry = by_bucket.entry(bucket).or_insert((None, None));
        match metric {
            "good.count" => entry.0 = Some(val),
            "total.count" => entry.1 = Some(val),
            _ => {}
        }
    }
    // A step missing one of its two rows is left out, rather than read as all good or all
    // bad (`appendCountedSteps`).
    Ok(by_bucket
        .into_iter()
        .filter_map(|(bucket_start, counts)| match counts {
            (Some(good_count), Some(total_count)) => Some(SloEventBucket {
                bucket_start,
                good_count,
                total_count,
                service_version: None,
            }),
            _ => None,
        })
        .collect())
}

/// The names of the SLO's labels (the `labels` relation `getDueSlos` reads).
pub(super) async fn load_slo_label_names(
    pool: &PgPool,
    slo_id: Uuid,
) -> Result<Vec<String>, String> {
    sqlx::query_scalar(
        r#"SELECT l."name"
           FROM "ServiceLevelObjectiveLabel" sl
           JOIN "Label" l ON l."_id" = sl."labelId" AND l."deletedAt" IS NULL
           WHERE sl."serviceLevelObjectiveId" = $1
           ORDER BY l."name" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load the labels of SLO {slo_id}: {err}"))
}

/// The evaluation's three history rows, each in the minute-floored bucket of
/// `now`, with the unrounded values the SLO now shows (`sli.percent`,
/// `error.budget.remaining.percent`, `burn.rate`). Non-fatal: a failure is
/// logged.
pub(super) async fn write_slo_history_snapshot(
    deps: &ExecutorDeps,
    project_id: Uuid,
    slo_id: Uuid,
    measurement: &MeasuredSli,
    now: DateTime<Utc>,
) {
    let Some(ch) = deps.clickhouse.as_ref() else {
        return;
    };
    let bucket_start = floor_to_minute(now);
    let points = [
        (
            SLO_HISTORY_SLI_PERCENT,
            bucket_start,
            measurement.sli_percentage,
        ),
        (
            SLO_HISTORY_ERROR_BUDGET_REMAINING_PERCENT,
            bucket_start,
            measurement.budget_remaining_pct,
        ),
        (SLO_HISTORY_BURN_RATE, bucket_start, measurement.burn_rate),
    ];
    if let Err(err) = write_slo_history_points(ch, project_id, slo_id, &points, now).await {
        tracing::error!(
            slo_id = %slo_id,
            project_id = %project_id,
            "Slo:EvaluateSlos - Error writing history rows for SLO {slo_id}: {err}"
        );
    }
}

/// `SloHistoryService.insertHistoryRows`: one batch sharing one `version`
/// (the write's milliseconds), so a bucket written twice keeps the later
/// write; a value that is not a finite number is skipped.
pub(super) async fn write_slo_history_points(
    ch: &ClickHouseClient,
    project_id: Uuid,
    slo_id: Uuid,
    points: &[(&str, DateTime<Utc>, f64)],
    now: DateTime<Utc>,
) -> Result<(), String> {
    if points.iter().all(|(_, _, value)| !value.is_finite()) {
        return Ok(());
    }
    let version = u64::try_from(now.timestamp_millis().max(1)).unwrap_or(1);
    let created_at = format_clickhouse_datetime(now);
    let mut ndjson = String::new();
    for (metric_name, bucket, value) in points {
        if !value.is_finite() {
            continue;
        }
        let row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "sloId": slo_id.to_string(),
            "metricName": metric_name,
            "bucketStart": format_clickhouse_datetime(*bucket),
            "value": value,
            "version": version,
            "createdAt": created_at,
        });
        ndjson.push_str(&row.to_string());
        ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("SloHistory", ndjson.as_bytes())
        .await
        .map_err(|err| format!("Failed to write SloHistory rows: {err}"))?;
    Ok(())
}

/// A source row's four lifecycle stamps.
pub(super) fn read_lifecycle(row: &sqlx::postgres::PgRow) -> Lifecycle {
    Lifecycle {
        last_alert_created_at: row.try_get("lastAlertCreatedAt").unwrap_or(None),
        last_alert_resolved_at: row.try_get("lastAlertResolvedAt").unwrap_or(None),
        last_incident_created_at: row.try_get("lastIncidentCreatedAt").unwrap_or(None),
        last_incident_resolved_at: row.try_get("lastIncidentResolvedAt").unwrap_or(None),
    }
}

/// The tiers of the SLO's error budget policy - all of them, disabled ones included, so a
/// tier change can say how severe the tier it left was; only enabled tiers apply.
pub(super) async fn load_policy_tiers(
    pool: &PgPool,
    slo_id: Uuid,
) -> Result<Vec<FullPolicyTier>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "serviceLevelObjectiveId", "name",
                  "thresholdPercentage"::float8 AS "thresholdPercentage",
                  "whatWeDo", COALESCE("freezesDeployments", false) AS "freezesDeployments",
                  COALESCE("isEnabled", true) AS "isEnabled",
                  COALESCE("shouldCreateAlert", false) AS "shouldCreateAlert",
                  COALESCE("shouldCreateIncident", false) AS "shouldCreateIncident",
                  "alertSeverityId", "incidentSeverityId",
                  "alertTitleTemplate", "alertDescriptionTemplate", "alertRemediationNotes",
                  "incidentTitleTemplate", "incidentDescriptionTemplate",
                  "incidentRemediationNotes",
                  "isAlertPrivate", "isIncidentPrivate", "addSloOwnersAsOwners",
                  COALESCE("autoResolveAlert", true) AS "autoResolveAlert",
                  COALESCE("autoResolveIncident", true) AS "autoResolveIncident",
                  "lastAlertCreatedAt", "lastAlertResolvedAt",
                  "lastIncidentCreatedAt", "lastIncidentResolvedAt"
           FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
           WHERE "serviceLevelObjectiveId" = $1
             AND "deletedAt" IS NULL
           ORDER BY "thresholdPercentage" ASC, "_id" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO policy tiers: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id_uuid: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        let proj_uuid: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        out.push(FullPolicyTier {
            id_uuid,
            record: SloErrorBudgetPolicyTierRecord {
                id: id_uuid.to_string(),
                slo_id: slo_id.to_string(),
                project_id: proj_uuid.to_string(),
                name: r.try_get("name").unwrap_or_default(),
                threshold_percentage: r.try_get("thresholdPercentage").unwrap_or(0.0),
                what_we_do: r.try_get("whatWeDo").unwrap_or_default(),
                freezes_deployments: r.try_get("freezesDeployments").unwrap_or(false),
            },
            is_enabled: r.try_get("isEnabled").unwrap_or(true),
            lifecycle: read_lifecycle(&r),
            should_create_alert: r.try_get("shouldCreateAlert").unwrap_or(false),
            should_create_incident: r.try_get("shouldCreateIncident").unwrap_or(false),
            auto_resolve_alert: r.try_get("autoResolveAlert").unwrap_or(true),
            auto_resolve_incident: r.try_get("autoResolveIncident").unwrap_or(true),
            outputs: read_outputs(&r),
        });
    }
    Ok(out)
}

pub(super) async fn load_enabled_burn_rate_rules(
    pool: &PgPool,
    slo_id: Uuid,
) -> Result<Vec<FullBurnRateRule>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name",
                  "burnRateThreshold"::float8 AS "burnRateThreshold",
                  "longWindowInMinutes", "shortWindowInMinutes",
                  "minimumSampleCount", "refireSuppressionMinutes",
                  "lastAlertCreatedAt", "lastAlertResolvedAt",
                  "lastIncidentCreatedAt", "lastIncidentResolvedAt",
                  COALESCE("shouldCreateAlert", true) AS "shouldCreateAlert",
                  COALESCE("shouldCreateIncident", false) AS "shouldCreateIncident",
                  "alertSeverityId", "incidentSeverityId",
                  "alertTitleTemplate", "alertDescriptionTemplate", "alertRemediationNotes",
                  "incidentTitleTemplate", "incidentDescriptionTemplate",
                  "incidentRemediationNotes",
                  "isAlertPrivate", "isIncidentPrivate", "addSloOwnersAsOwners",
                  COALESCE("autoResolveAlert", true) AS "autoResolveAlert",
                  COALESCE("autoResolveIncident", true) AS "autoResolveIncident"
           FROM "ServiceLevelObjectiveBurnRateRule"
           WHERE "serviceLevelObjectiveId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", true) = true
           ORDER BY "burnRateThreshold" DESC, "_id" ASC"#,
    )
    .bind(slo_id)
    .fetch_all(pool)
    .await
    .map_err(|err| format!("Failed to load SLO burn rate rules: {err}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        out.push(FullBurnRateRule {
            id: r.try_get("_id").map_err(|e| e.to_string())?,
            name: r.try_get("name").unwrap_or_default(),
            burn_rate_threshold: r.try_get("burnRateThreshold").unwrap_or(14.4),
            long_window_minutes: u32::try_from(
                r.try_get::<i32, _>("longWindowInMinutes").unwrap_or(60),
            )
            .unwrap_or(60),
            short_window_minutes: u32::try_from(
                r.try_get::<i32, _>("shortWindowInMinutes").unwrap_or(5),
            )
            .unwrap_or(5),
            minimum_sample_count: r.try_get("minimumSampleCount").unwrap_or(None),
            refire_suppression_minutes: r.try_get("refireSuppressionMinutes").unwrap_or(None),
            lifecycle: read_lifecycle(&r),
            should_create_alert: r.try_get("shouldCreateAlert").unwrap_or(true),
            should_create_incident: r.try_get("shouldCreateIncident").unwrap_or(false),
            auto_resolve_alert: r.try_get("autoResolveAlert").unwrap_or(true),
            auto_resolve_incident: r.try_get("autoResolveIncident").unwrap_or(true),
            outputs: read_outputs(&r),
        });
    }
    Ok(out)
}

pub(super) fn floor_to_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    let secs = at.timestamp();
    let floored = secs - secs.rem_euclid(60);
    DateTime::<Utc>::from_timestamp(floored, 0).unwrap_or(at)
}
