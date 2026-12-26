//! Model hooks for `ServiceLevelObjective`, `ServiceLevelObjectiveBurnRateRule`,
//! and `ServiceLevelObjectiveErrorBudgetPolicyTier` (`#14461`):
//! - Validates `metricQueryConfig`, `timezone`, `requestFilter`, burn-rate windows
//!   & thresholds, and error-budget policy tier thresholds.
//! - Requests immediate re-evaluation (`nextEvaluationAt = NOW()`) when a rule or a tier
//!   changes, or what an SLO's result depends on.
//! - Resolves the alerts and incidents a burn rate rule or a policy tier has open (found by
//!   their `seriesFingerprint`: `slo:<sloId>:burn-rule:<ruleId>` and
//!   `slo:<sloId>:policy-tier:<tierId>`) when the SLO is disabled, archived or deleted, when
//!   the rule or tier is disabled or deleted, and when it stops raising one of the two: through
//!   the state timelines' service, as the evaluation does, so each resolve is posted, ends its
//!   on-call escalation and is told to its owners (`SloRecordSourceSettings`). What cannot be
//!   resolved right after the write is left to a job ([`super::slo_left_open`]).

use super::common::{id_of, select, text_of, SecurityDataHookDeps};
use super::slo_left_open::{
    both, deleted_root_cause, disabled_root_cause, switched_off_root_cause, Closing, LeftByWrite,
    Source,
};
use crate::slo::{calendar_month_window, validate_metric_query_config};
use crate::slo_evaluator::{
    SloOutput, SourceKind, SLO_ARCHIVED_ROOT_CAUSE, SLO_DISABLED_OR_DELETED_ROOT_CAUSE,
};
use crate::slo_request_filter::{normalize_slo_request_filter, parse_slo_request_filter};
use crate::state::SloMetricQueryConfig;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete,
    OnUpdate, PgRow, UpdateBy,
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// The column of the metric that a Metric SLO counts.
const METRIC: &str = "metricQueryConfig";

/// Whether a write sets the Boolean `column` to `value`: as JSON's, or as the text a form or a
/// raw API call may send for one (Node turned every Boolean column of a write into the boolean
/// the database stores before any hook ran).
fn writes_boolean(data: &PgRow, column: &str, value: bool) -> bool {
    let as_text = if value { "true" } else { "false" };
    match data.get(column) {
        Some(Value::Bool(written)) => *written == value,
        Some(Value::String(text)) => text.trim() == as_text,
        _ => false,
    }
}

/// The outputs a rule's or a tier's update stops it raising, each with what its records will
/// say closed them: both once it is disabled, else each whose switch it turns off.
fn outputs_an_update_closes(kind: SourceKind, data: &PgRow) -> Closing {
    let disabled = writes_boolean(data, "isEnabled", false);
    [
        (SloOutput::Alert, "shouldCreateAlert"),
        (SloOutput::Incident, "shouldCreateIncident"),
    ]
    .into_iter()
    .filter_map(|(output, switch)| {
        if disabled {
            Some((output, disabled_root_cause(kind, output)))
        } else if writes_boolean(data, switch, false) {
            Some((output, switched_off_root_cause(kind, output)))
        } else {
            None
        }
    })
    .collect()
}

/// The id `row` holds under `column`.
fn uuid_of(row: &PgRow, column: &str) -> Option<Uuid> {
    id_of(row, column).and_then(|id| Uuid::parse_str(&id).ok())
}

/// A rule's or a tier's project, and itself.
fn source_of(kind: SourceKind, row: &PgRow) -> Option<(Uuid, Source)> {
    let source = Source {
        slo_id: uuid_of(row, "serviceLevelObjectiveId")?,
        kind,
        id: uuid_of(row, "_id")?,
    };
    Some((uuid_of(row, "projectId")?, source))
}

/// The SLOs in `rows`, each with its project and its rules and tiers, those of the first of
/// `kinds` first.
async fn sources_of_slos(
    pool: Option<&PgPool>,
    rows: &[PgRow],
    kinds: [SourceKind; 2],
) -> Result<Vec<(Uuid, Uuid, Vec<Source>)>, DbError> {
    let mut slos: Vec<(Uuid, Uuid, Vec<Source>)> = rows
        .iter()
        .filter_map(|row| Some((uuid_of(row, "_id")?, uuid_of(row, "projectId")?, Vec::new())))
        .collect();
    let Some(pool) = pool.filter(|_| !slos.is_empty()) else {
        return Ok(slos);
    };
    let ids: Vec<Uuid> = slos.iter().map(|(slo_id, _, _)| *slo_id).collect();
    for kind in kinds {
        let sql = format!(
            r#"SELECT "serviceLevelObjectiveId", "_id" FROM "{}"
               WHERE "serviceLevelObjectiveId" = ANY($1) AND "deletedAt" IS NULL"#,
            kind.table()
        );
        let found: Vec<(Uuid, Uuid)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(&ids)
            .fetch_all(pool)
            .await
            .map_err(|error| {
                DbError::Database(format!("The {}s of the SLO: {error}", kind.noun()))
            })?;
        for (slo_id, _, sources) in &mut slos {
            let own = found.iter().filter(|(of, _)| of == slo_id);
            sources.extend(own.map(|(_, id)| Source {
                slo_id: *slo_id,
                kind,
                id: *id,
            }));
        }
    }
    Ok(slos)
}

/// What a rule's or a tier's write carries to its success: what it leaves open, and the SLOs it is
/// evaluated with.
#[derive(Debug)]
struct SourceWriteCarry {
    left: LeftByWrite,
    slo_ids: Vec<Uuid>,
}

/// The rows a write of rules or tiers takes, with what it closes of each, and the job of each to
/// queue with it.
fn carry_of_sources(
    kind: SourceKind,
    rows: &[PgRow],
    closing: Closing,
) -> (SourceWriteCarry, Vec<(Uuid, JobWithRecord)>) {
    let mut carry = SourceWriteCarry {
        left: LeftByWrite::new(closing),
        slo_ids: Vec::new(),
    };
    let mut jobs = Vec::new();
    for (project_id, source) in rows.iter().filter_map(|row| source_of(kind, row)) {
        carry.slo_ids.push(source.slo_id);
        let job = carry.left.add(source.id, project_id, vec![source]);
        jobs.extend(job.map(|job| (source.id, job)));
    }
    (carry, jobs)
}

/// Before an update of rules or tiers: holds it to the rows it writes, and has a job go with each
/// that stops raising something.
async fn before_sources_update(
    ctx: HookContext<'_>,
    kind: SourceKind,
    mut update_by: UpdateBy,
) -> Result<OnUpdate, DbError> {
    let closing = outputs_an_update_closes(kind, &update_by.data);
    let columns = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &columns)
        .await?;
    let (carry, jobs) = carry_of_sources(kind, &rows, closing);
    update_by.jobs.extend(jobs);
    Ok(OnUpdate::with_carry_forward(
        update_by,
        CarryForward::new(carry),
    ))
}

/// Before a delete of rules or tiers: holds it to the rows it removes, and has a job go with each,
/// since the evaluation never reads one again.
async fn before_sources_delete(
    ctx: HookContext<'_>,
    kind: SourceKind,
    mut delete_by: DeleteBy,
) -> Result<OnDelete, DbError> {
    let columns = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
    let rows = ctx
        .service
        .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns)
        .await?;
    let (carry, jobs) = carry_of_sources(kind, &rows, both(deleted_root_cause(kind)));
    delete_by.jobs.extend(jobs.into_iter().map(|(_, job)| job));
    Ok(OnDelete::with_carry_forward(
        delete_by,
        CarryForward::new(carry),
    ))
}

/// After a write of rules or tiers: closes what those it wrote leave open, and has their SLOs
/// evaluated.
async fn after_sources_write(
    ctx: HookContext<'_>,
    pool: Option<&PgPool>,
    carried: &mut CarryForward,
    written: &[Uuid],
) {
    let (Some(pool), Some(carry)) = (pool, carried.take::<SourceWriteCarry>()) else {
        return;
    };
    carry.left.close(ctx.service, pool, written).await;
    for slo_id in carry.slo_ids {
        schedule_slo_immediate_evaluation(pool, slo_id).await;
    }
}

/// What an SLO's numbers and status are worked out from (`isEvaluationConfigUpdated`).
const COLUMNS_A_RESULT_DEPENDS_ON: [&str; 13] = [
    "atRiskThresholdPercentage",
    "downtimeMonitorStatuses",
    "latencyThresholdInMilliseconds",
    "metricQueryConfig",
    "monitors",
    "multiMonitorMode",
    "requestFilter",
    "services",
    "sliType",
    "targetPercentage",
    "timezone",
    "windowDays",
    "windowType",
];

/// Whether an SLO's result may be another one after `update_by`, or is measured again after it:
/// the numbers of an archived or disabled SLO stood still.
fn asks_for_a_measurement(update_by: &UpdateBy) -> bool {
    let (data, lists) = (&update_by.data, update_by.list_changes.as_ref());
    COLUMNS_A_RESULT_DEPENDS_ON.iter().any(|column| {
        data.contains_key(*column) || lists.is_some_and(|lists| lists.contains_key(*column))
    }) || writes_boolean(data, "isArchived", false)
        || writes_boolean(data, "isEnabled", true)
}

async fn schedule_slo_immediate_evaluation(pool: &PgPool, slo_id: Uuid) {
    let _ = sqlx::query(
        r#"UPDATE "ServiceLevelObjective"
           SET "nextEvaluationAt" = NOW(), "updatedAt" = NOW()
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(slo_id)
    .execute(pool)
    .await;
}

/// Whether the SLO that `row` is, or that a write makes of it, counts a metric.
fn is_metric_slo(row: &PgRow) -> bool {
    text_of(row, "sliType") == Some("Metric")
}

/// Checks that the metric of an SLO can be counted; one that is missing cannot.
fn check_metric(metric: Option<&Value>) -> Result<(), DbError> {
    let Some(metric) = metric.filter(|metric| !metric.is_null()) else {
        return Err(DbError::BadData(
            "A Metric SLO requires metricQueryConfig specifying the metric name and good-event rule.".to_string(),
        ));
    };
    let metric: SloMetricQueryConfig = serde_json::from_value(metric.clone()).map_err(|_| {
        DbError::BadData(
            "Invalid metricQueryConfig: provide metricName and kind (Counter or Histogram)."
                .to_string(),
        )
    })?;
    validate_metric_query_config(&metric).map_err(|e| DbError::BadData(e.to_string()))
}

/// Checks the time zone and the metric that a write names, and with `needs_metric` that it names
/// one.
fn validate_slo_extra_fields(data: &PgRow, needs_metric: bool) -> Result<(), DbError> {
    if let Some(tz) = text_of(data, "timezone").filter(|s| !s.trim().is_empty()) {
        calendar_month_window(Some(tz), Utc::now()).map_err(|e| DbError::BadData(e.to_string()))?;
    }
    let metric = data.get(METRIC).filter(|metric| !metric.is_null());
    if metric.is_some() || needs_metric {
        check_metric(metric)?;
    }
    Ok(())
}

/// Refuses an update that would leave a Metric SLO without a metric that can be counted: one that
/// makes an SLO a Metric SLO and names no metric, or that clears it (`assertMetricSloKeepsMetric`).
/// Only such an update reads the SLOs.
async fn keep_metric(ctx: HookContext<'_>, update_by: &mut UpdateBy) -> Result<(), DbError> {
    let named = update_by.data.get(METRIC);
    let is_cleared = named.is_some_and(Value::is_null);
    if !is_cleared && (named.is_some() || !is_metric_slo(&update_by.data)) {
        return Ok(());
    }
    let columns = select(&["_id", "sliType", METRIC]);
    let slos = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &columns)
        .await?;
    let names_type = update_by.data.contains_key("sliType");
    for slo in &slos {
        let typed = if names_type { &update_by.data } else { slo };
        if is_metric_slo(typed) {
            check_metric(slo.get(METRIC).filter(|_| !is_cleared))?;
        }
    }
    Ok(())
}

/// A request filter as it is kept (`validateRequestFilter`): a traces search of span
/// attributes and the span's name, trimmed, and none when blank. One the counting cannot read
/// is refused, with what to write instead, rather than counted as every request.
fn normalize_request_filter(data: &mut PgRow) -> Result<(), DbError> {
    let normalized =
        match data.get("requestFilter") {
            None => return Ok(()),
            Some(Value::Null) => Value::Null,
            Some(Value::String(filter)) => {
                if let Err(error) = parse_slo_request_filter(Some(filter)) {
                    return Err(DbError::BadData(error.message()));
                }
                normalize_slo_request_filter(Some(filter))
                    .map_or(Value::Null, |filter| Value::String(filter.to_string()))
            }
            Some(_) => return Err(DbError::BadData(
                "The request filter must be text: a traces search such as @http.route:/checkout*."
                    .to_string(),
            )),
        };
    data.insert("requestFilter".to_string(), normalized);
    Ok(())
}

/// Additional hooks for `ServiceLevelObjective` (composed with `ou-model-hooks`
/// via `register_additional`).
#[derive(Debug, Clone)]
pub struct SloValidationAndCleanupHooks {
    deps: SecurityDataHookDeps,
}

impl SloValidationAndCleanupHooks {
    /// Builds `SloValidationAndCleanupHooks`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for SloValidationAndCleanupHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_slo_extra_fields(&create_by.data, is_metric_slo(&create_by.data))?;
        normalize_request_filter(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_slo_extra_fields(&update_by.data, false)?;
        normalize_request_filter(&mut update_by.data)?;
        keep_metric(ctx, &mut update_by).await?;
        let disabling = writes_boolean(&update_by.data, "isEnabled", false);
        let archiving = writes_boolean(&update_by.data, "isArchived", true);
        if disabling || archiving {
            let sel = select(&["_id", "projectId"]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
            // The words of the more permanent of the two, when one write does both: that is the
            // one a responder needs to know.
            let mut left = LeftByWrite::new(both(if archiving {
                SLO_ARCHIVED_ROOT_CAUSE
            } else {
                SLO_DISABLED_OR_DELETED_ROOT_CAUSE
            }));
            let kinds = [SourceKind::PolicyTier, SourceKind::BurnRateRule];
            let slos = sources_of_slos(self.deps.postgres.as_ref(), &rows, kinds).await?;
            for (slo_id, project_id, sources) in slos {
                let job = left.add(slo_id, project_id, sources);
                update_by.jobs.extend(job.map(|job| (slo_id, job)));
            }
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(left),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A disabled or archived SLO is evaluated no more, so nothing else would resolve what its
    /// tiers and rules have open, nor end those records' on-call escalations: they are resolved
    /// here, the tiers' first, each on its own so one failing keeps no other open, and the
    /// rules and tiers forget they had them open. The write has landed and is never failed: what
    /// could not be resolved is left to the job that went with it.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(left) = on_update.carry_forward.take::<LeftByWrite>() {
            left.close(ctx.service, pool, updated_ids).await;
        } else if asks_for_a_measurement(&on_update.update_by) {
            for slo_id in updated_ids {
                schedule_slo_immediate_evaluation(pool, *slo_id).await;
            }
        }
        Ok(())
    }

    /// The rules and tiers go with their SLO, so they are read before it, and a delete is refused
    /// when they cannot be.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let columns = select(&["_id", "projectId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns)
            .await?;
        let mut left = LeftByWrite::new(both(SLO_DISABLED_OR_DELETED_ROOT_CAUSE));
        let kinds = [SourceKind::BurnRateRule, SourceKind::PolicyTier];
        for (slo_id, project_id, sources) in
            sources_of_slos(self.deps.postgres.as_ref(), &rows, kinds).await?
        {
            delete_by.jobs.extend(left.add(slo_id, project_id, sources));
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(left),
        ))
    }

    /// A deleted SLO is evaluated no more: what each rule and tier of the SLOs the delete
    /// removed had open is resolved, rule by rule and tier by tier as they were read before
    /// the delete.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let left = on_delete.carry_forward.take::<LeftByWrite>();
        if let (Some(pool), Some(left)) = (self.deps.postgres.as_ref(), left) {
            left.close(ctx.service, pool, deleted_ids).await;
        }
        Ok(())
    }
}

// ============================================================================
// ServiceLevelObjectiveBurnRateRule Hooks
// ============================================================================

fn validate_burn_rate_rule_fields(data: &PgRow) -> Result<(), DbError> {
    if let Some(v) = data.get("burnRateThreshold").filter(|v| !v.is_null()) {
        let n = v
            .as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            .ok_or_else(|| {
                DbError::BadData("burnRateThreshold must be a number greater than 0.".to_string())
            })?;
        if !n.is_finite() || n <= 0.0 {
            return Err(DbError::BadData(
                "burnRateThreshold must be greater than 0.".to_string(),
            ));
        }
    }
    let long_w = data.get("longWindowInMinutes").and_then(Value::as_i64);
    let short_w = data.get("shortWindowInMinutes").and_then(Value::as_i64);
    if let Some(lw) = long_w {
        if lw <= 0 {
            return Err(DbError::BadData(
                "longWindowInMinutes must be a positive whole number.".to_string(),
            ));
        }
    }
    if let Some(sw) = short_w {
        if sw <= 0 {
            return Err(DbError::BadData(
                "shortWindowInMinutes must be a positive whole number.".to_string(),
            ));
        }
    }
    if let (Some(lw), Some(sw)) = (long_w, short_w) {
        if sw > lw {
            return Err(DbError::BadData(
                "shortWindowInMinutes cannot be greater than longWindowInMinutes.".to_string(),
            ));
        }
    }
    Ok(())
}

/// Hooks for `ServiceLevelObjectiveBurnRateRule` (`#14461`).
#[derive(Debug, Clone)]
pub struct SloBurnRateRuleHooks {
    deps: SecurityDataHookDeps,
}

impl SloBurnRateRuleHooks {
    /// Builds `SloBurnRateRuleHooks`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for SloBurnRateRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_burn_rate_rule_fields(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(pool) = self.deps.postgres.as_ref() {
            if let Some(slo_id) = id_of(&created, "serviceLevelObjectiveId")
                .or_else(|| id_of(&on_create.create_by.data, "serviceLevelObjectiveId"))
                .and_then(|s| Uuid::parse_str(&s).ok())
            {
                schedule_slo_immediate_evaluation(pool, slo_id).await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_burn_rate_rule_fields(&update_by.data)?;
        before_sources_update(ctx, SourceKind::BurnRateRule, update_by).await
    }

    /// A rule that stops raising something - disabled, or one of its outputs switched off -
    /// leaves what it has open an orphan: the evaluation raises only what an enabled rule
    /// still raises. That is resolved here, whatever the rule's auto-resolve switches say, and
    /// the rule forgets it had it open, so switching the output back on raises it again.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let pool = self.deps.postgres.as_ref();
        after_sources_write(ctx, pool, &mut on_update.carry_forward, updated_ids).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        before_sources_delete(ctx, SourceKind::BurnRateRule, delete_by).await
    }

    /// What each rule the delete removed had open is resolved: the evaluation never reads a
    /// deleted rule again.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let pool = self.deps.postgres.as_ref();
        after_sources_write(ctx, pool, &mut on_delete.carry_forward, deleted_ids).await;
        Ok(())
    }
}

// ============================================================================
// ServiceLevelObjectiveErrorBudgetPolicyTier Hooks
// ============================================================================

fn validate_policy_tier_fields(data: &PgRow) -> Result<(), DbError> {
    if let Some(v) = data.get("thresholdPercentage").filter(|v| !v.is_null()) {
        let n = v
            .as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            .ok_or_else(|| {
                DbError::BadData(
                    "thresholdPercentage must be a number between 0 and 100.".to_string(),
                )
            })?;
        if !n.is_finite() || !(0.0..=100.0).contains(&n) {
            return Err(DbError::BadData(
                "thresholdPercentage must be between 0 and 100.".to_string(),
            ));
        }
    }
    Ok(())
}

/// Hooks for `ServiceLevelObjectiveErrorBudgetPolicyTier` (`#14461`).
#[derive(Debug, Clone)]
pub struct SloErrorBudgetPolicyTierHooks {
    deps: SecurityDataHookDeps,
}

impl SloErrorBudgetPolicyTierHooks {
    /// Builds `SloErrorBudgetPolicyTierHooks`.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for SloErrorBudgetPolicyTierHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_policy_tier_fields(&create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(pool) = self.deps.postgres.as_ref() {
            if let Some(slo_id) = id_of(&created, "serviceLevelObjectiveId")
                .or_else(|| id_of(&on_create.create_by.data, "serviceLevelObjectiveId"))
                .and_then(|s| Uuid::parse_str(&s).ok())
            {
                schedule_slo_immediate_evaluation(pool, slo_id).await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_policy_tier_fields(&update_by.data)?;
        before_sources_update(ctx, SourceKind::PolicyTier, update_by).await
    }

    /// A tier that stops raising something - disabled, or one of its outputs switched off -
    /// leaves what it has open an orphan: the evaluation reads only enabled tiers and raises
    /// only what a tier still raises. That is resolved here, whatever the tier's auto-resolve
    /// switches say, and the tier forgets it had it open, so switching the output back on
    /// raises it again while the SLO is still in the tier.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let pool = self.deps.postgres.as_ref();
        after_sources_write(ctx, pool, &mut on_update.carry_forward, updated_ids).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        before_sources_delete(ctx, SourceKind::PolicyTier, delete_by).await
    }

    /// What each tier the delete removed had open is resolved: the evaluation never reads a
    /// deleted tier again.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let pool = self.deps.postgres.as_ref();
        after_sources_write(ctx, pool, &mut on_delete.carry_forward, deleted_ids).await;
        Ok(())
    }
}
