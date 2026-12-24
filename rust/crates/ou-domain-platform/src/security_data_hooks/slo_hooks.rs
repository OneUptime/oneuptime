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
//!   on-call escalation and is told to its owners (`SloRecordSourceSettings`).

use super::common::{id_of, select, text_of, SecurityDataHookDeps};
use crate::slo::{calendar_month_window, validate_metric_query_config};
use crate::slo_evaluator::{
    clear_open_output_state, resolve_open_records_of_slo_sources, resolve_open_source_records,
    SloOutput, SloRecordsDb, SourceKind, SLO_ARCHIVED_ROOT_CAUSE,
    SLO_DISABLED_OR_DELETED_ROOT_CAUSE,
};
use crate::slo_request_filter::{normalize_slo_request_filter, parse_slo_request_filter};
use crate::state::SloMetricQueryConfig;
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete,
    OnUpdate, PgRow, UpdateBy,
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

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

/// What the records of a rule or a tier say closed them once it was disabled.
const fn disabled_root_cause(kind: SourceKind, output: SloOutput) -> &'static str {
    match (kind, output) {
        (SourceKind::BurnRateRule, SloOutput::Alert) => {
            "Alert auto-resolved because the SLO burn rate rule that created it was disabled."
        }
        (SourceKind::BurnRateRule, SloOutput::Incident) => {
            "Incident auto-resolved because the SLO burn rate rule that declared it was disabled."
        }
        (SourceKind::PolicyTier, _) => {
            "Auto-resolved because the error budget policy tier that raised it was disabled."
        }
    }
}

/// What the records of a rule or a tier say closed them once it stopped raising their kind.
const fn switched_off_root_cause(kind: SourceKind, output: SloOutput) -> &'static str {
    match (kind, output) {
        (SourceKind::BurnRateRule, SloOutput::Alert) => {
            "Alert auto-resolved because the SLO burn rate rule that created it no longer raises alerts."
        }
        (SourceKind::BurnRateRule, SloOutput::Incident) => {
            "Incident auto-resolved because the SLO burn rate rule that declared it no longer declares incidents."
        }
        (SourceKind::PolicyTier, SloOutput::Alert) => {
            "Alert auto-resolved because the error budget policy tier that raised it no longer raises alerts."
        }
        (SourceKind::PolicyTier, SloOutput::Incident) => {
            "Incident auto-resolved because the error budget policy tier that declared it no longer declares incidents."
        }
    }
}

/// What the records of a rule or a tier say closed them once it was deleted.
const fn deleted_root_cause(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::BurnRateRule => {
            "Auto-resolved because the SLO burn rate rule that created it was deleted."
        }
        SourceKind::PolicyTier => {
            "Auto-resolved because the error budget policy tier that raised it was deleted."
        }
    }
}

/// The outputs a rule's or a tier's update stops it raising, each with what its records will
/// say closed them: both once it is disabled, else each whose switch it turns off.
fn outputs_an_update_closes(kind: SourceKind, data: &PgRow) -> Vec<(SloOutput, &'static str)> {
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

/// A rule's or a tier's project, SLO and own id.
fn source_ids(row: &PgRow) -> Option<(Uuid, Uuid, Uuid)> {
    Some((
        uuid_of(row, "projectId")?,
        uuid_of(row, "serviceLevelObjectiveId")?,
        uuid_of(row, "_id")?,
    ))
}

/// The rows of `ctx`'s table a delete may remove, with `columns`: read before it, as root, so
/// their records are found whatever the delete does to the rows.
async fn rows_a_delete_may_remove(
    ctx: HookContext<'_>,
    delete_by: &DeleteBy,
    columns: &[&str],
) -> Vec<PgRow> {
    ctx.service
        .find_by(
            ctx.table,
            delete_by.query.clone(),
            Some(&select(columns)),
            None,
            0,
            100,
            &ou_db_pg::InteractionProps::root(),
            false,
        )
        .await
        .map(|found| found.rows)
        .unwrap_or_default()
}

/// The rules or the tiers of `slo_ids`: each one's project, SLO and own id.
async fn sources_of_slos(
    pool: &PgPool,
    kind: SourceKind,
    slo_ids: &[Uuid],
) -> Vec<(Uuid, Uuid, Uuid)> {
    if slo_ids.is_empty() {
        return Vec::new();
    }
    let sql = format!(
        r#"SELECT "projectId", "serviceLevelObjectiveId", "_id" FROM "{}"
           WHERE "serviceLevelObjectiveId" = ANY($1) AND "projectId" IS NOT NULL
             AND "deletedAt" IS NULL"#,
        kind.table()
    );
    sqlx::query_as::<_, (Uuid, Uuid, Uuid)>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(slo_ids)
        .fetch_all(pool)
        .await
        .unwrap_or_else(|err| {
            tracing::error!(
                "Failed to read the {}s of the SLOs being deleted: {err}",
                kind.noun()
            );
            Vec::new()
        })
}

/// Resolves what each rule or tier an update wrote stops raising, and forgets the outputs
/// that closed: one that failed still has its record open, and forgetting it would have the
/// evaluation raise a second on top. Never fails the write, which has landed.
async fn close_what_sources_stop_raising(
    db: SloRecordsDb<'_>,
    kind: SourceKind,
    rows: &[PgRow],
    closing: &[(SloOutput, &str)],
    updated_ids: &[Uuid],
) {
    if closing.is_empty() {
        return;
    }
    for (project_id, slo_id, source_id) in rows.iter().filter_map(source_ids) {
        if !updated_ids.contains(&source_id) {
            continue;
        }
        let resolved =
            resolve_open_source_records(db, kind, project_id, slo_id, source_id, closing).await;
        if let Some(err) = &resolved.first_error {
            tracing::error!(
                project_id = %project_id,
                "Error resolving open alerts and incidents for SLO {} {source_id} after update: {err}",
                kind.noun()
            );
        }
        if let Err(err) = clear_open_output_state(db, kind, source_id, &resolved.closed).await {
            tracing::error!(project_id = %project_id, "{err}");
        }
    }
}

/// Resolves what each source in `sources` had open, both outputs, each saying `root_cause`.
/// Never fails the delete, which has landed, and one source's failure costs the next nothing.
async fn close_what_deleted_sources_raised(
    db: SloRecordsDb<'_>,
    kind: SourceKind,
    sources: Vec<(Uuid, Uuid, Uuid)>,
    root_cause: &str,
) {
    let both = [
        (SloOutput::Alert, root_cause),
        (SloOutput::Incident, root_cause),
    ];
    for (project_id, slo_id, source_id) in sources {
        let resolved =
            resolve_open_source_records(db, kind, project_id, slo_id, source_id, &both).await;
        if let Some(err) = resolved.first_error {
            tracing::error!(
                project_id = %project_id,
                "Error resolving open alerts and incidents for {} {source_id} of SLO {slo_id} after a delete: {err}",
                kind.noun()
            );
        }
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

fn validate_slo_extra_fields(data: &PgRow) -> Result<(), DbError> {
    if let Some(tz) = text_of(data, "timezone").filter(|s| !s.trim().is_empty()) {
        calendar_month_window(Some(tz), Utc::now()).map_err(|e| DbError::BadData(e.to_string()))?;
    }
    let is_metric = text_of(data, "sliType") == Some("Metric");
    if let Some(cfg_val) = data.get("metricQueryConfig").filter(|v| !v.is_null()) {
        let cfg: SloMetricQueryConfig = serde_json::from_value(cfg_val.clone()).map_err(|_| {
            DbError::BadData(
                "Invalid metricQueryConfig: provide metricName and kind (Counter or Histogram)."
                    .to_string(),
            )
        })?;
        validate_metric_query_config(&cfg).map_err(|e| DbError::BadData(e.to_string()))?;
    } else if is_metric && data.get("metricQueryConfig").is_none_or(Value::is_null) {
        return Err(DbError::BadData(
            "A Metric SLO requires metricQueryConfig specifying the metric name and good-event rule.".to_string(),
        ));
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

/// What an SLO's disable or archive carries to its success: the SLOs the write was held to,
/// and whether it archives them (whose words win when one write does both: the more
/// permanent of the two, and the one a responder needs to know).
#[derive(Debug)]
struct SloCloseCarry {
    rows: Vec<PgRow>,
    archiving: bool,
}

/// What an SLO's delete carries to its success: the rules and tiers of the SLOs it may remove,
/// each one's project, SLO and own id, read before the delete.
#[derive(Debug)]
struct SloDeleteCarry {
    sources: Vec<(SourceKind, (Uuid, Uuid, Uuid))>,
}

#[async_trait]
impl ModelHooks for SloValidationAndCleanupHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        validate_slo_extra_fields(&create_by.data)?;
        normalize_request_filter(&mut create_by.data)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_slo_extra_fields(&update_by.data)?;
        normalize_request_filter(&mut update_by.data)?;
        let disabling = writes_boolean(&update_by.data, "isEnabled", false);
        let archiving = writes_boolean(&update_by.data, "isArchived", true);
        if disabling || archiving {
            let sel = select(&["_id", "projectId"]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(SloCloseCarry { rows, archiving }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A disabled or archived SLO is evaluated no more, so nothing else would resolve what its
    /// tiers and rules have open, nor end those records' on-call escalations: they are resolved
    /// here, the tiers' first, each kind on its own so one failing keeps no other open, and the
    /// rules and tiers forget they had them open. The write has landed and is never failed.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        let Some(carry) = on_update.carry_forward.take::<SloCloseCarry>() else {
            if asks_for_a_measurement(&on_update.update_by) {
                for slo_id in updated_ids {
                    schedule_slo_immediate_evaluation(pool, *slo_id).await;
                }
            }
            return Ok(());
        };
        let db = SloRecordsDb {
            service: ctx.service,
            pool,
        };
        let (root_cause, change) = if carry.archiving {
            (SLO_ARCHIVED_ROOT_CAUSE, "archived")
        } else {
            (SLO_DISABLED_OR_DELETED_ROOT_CAUSE, "disabled")
        };
        for row in &carry.rows {
            let (Some(project_id), Some(slo_id)) = (uuid_of(row, "projectId"), uuid_of(row, "_id"))
            else {
                continue;
            };
            if !updated_ids.contains(&slo_id) {
                continue;
            }
            for (kind, what) in [
                (SourceKind::PolicyTier, "error budget policy"),
                (SourceKind::BurnRateRule, "burn rate"),
            ] {
                if let Err(err) =
                    resolve_open_records_of_slo_sources(db, kind, project_id, slo_id, root_cause)
                        .await
                {
                    tracing::error!(
                        project_id = %project_id,
                        "Error resolving open {what} alerts and incidents for {change} SLO {slo_id}: {err}"
                    );
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let slo_ids: Vec<Uuid> = rows_a_delete_may_remove(ctx, &delete_by, &["_id"])
            .await
            .iter()
            .filter_map(|row| uuid_of(row, "_id"))
            .collect();
        let mut sources = Vec::new();
        if let Some(pool) = self.deps.postgres.as_ref() {
            for kind in [SourceKind::BurnRateRule, SourceKind::PolicyTier] {
                for ids in sources_of_slos(pool, kind, &slo_ids).await {
                    sources.push((kind, ids));
                }
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(SloDeleteCarry { sources }),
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
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        let Some(carry) = on_delete.carry_forward.take::<SloDeleteCarry>() else {
            return Ok(());
        };
        let db = SloRecordsDb {
            service: ctx.service,
            pool,
        };
        for kind in [SourceKind::BurnRateRule, SourceKind::PolicyTier] {
            let sources: Vec<(Uuid, Uuid, Uuid)> = carry
                .sources
                .iter()
                .filter(|(of, (_, slo_id, _))| *of == kind && deleted_ids.contains(slo_id))
                .map(|(_, ids)| *ids)
                .collect();
            close_what_deleted_sources_raised(
                db,
                kind,
                sources,
                SLO_DISABLED_OR_DELETED_ROOT_CAUSE,
            )
            .await;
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

/// What a rule's or a tier's update carries to its success: the rows the write was held to,
/// and what it stops them raising.
#[derive(Debug)]
struct SourceUpdateCarry {
    rows: Vec<PgRow>,
    closing: Vec<(SloOutput, &'static str)>,
}

/// What a rule's or a tier's delete carries to its success: the rows it may remove.
#[derive(Debug)]
struct SourceDeleteCarry {
    rows: Vec<PgRow>,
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
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_burn_rate_rule_fields(&update_by.data)?;
        let closing = outputs_an_update_closes(SourceKind::BurnRateRule, &update_by.data);
        let sel = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(SourceUpdateCarry { rows, closing }),
        ))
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
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_update.carry_forward.take::<SourceUpdateCarry>() {
            let db = SloRecordsDb {
                service: ctx.service,
                pool,
            };
            close_what_sources_stop_raising(
                db,
                SourceKind::BurnRateRule,
                &carry.rows,
                &carry.closing,
                updated_ids,
            )
            .await;
            for (_, slo_id, _) in carry.rows.iter().filter_map(source_ids) {
                schedule_slo_immediate_evaluation(pool, slo_id).await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = rows_a_delete_may_remove(
            ctx,
            &delete_by,
            &["_id", "projectId", "serviceLevelObjectiveId"],
        )
        .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(SourceDeleteCarry { rows }),
        ))
    }

    /// What each rule the delete removed had open is resolved: the evaluation never reads a
    /// deleted rule again.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_delete.carry_forward.take::<SourceDeleteCarry>() {
            let db = SloRecordsDb {
                service: ctx.service,
                pool,
            };
            let deleted: Vec<(Uuid, Uuid, Uuid)> = carry
                .rows
                .iter()
                .filter_map(source_ids)
                .filter(|(_, _, rule_id)| deleted_ids.contains(rule_id))
                .collect();
            close_what_deleted_sources_raised(
                db,
                SourceKind::BurnRateRule,
                deleted,
                deleted_root_cause(SourceKind::BurnRateRule),
            )
            .await;
            for (_, slo_id, _) in carry.rows.iter().filter_map(source_ids) {
                schedule_slo_immediate_evaluation(pool, slo_id).await;
            }
        }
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
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_policy_tier_fields(&update_by.data)?;
        let closing = outputs_an_update_closes(SourceKind::PolicyTier, &update_by.data);
        let sel = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(SourceUpdateCarry { rows, closing }),
        ))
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
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_update.carry_forward.take::<SourceUpdateCarry>() {
            let db = SloRecordsDb {
                service: ctx.service,
                pool,
            };
            close_what_sources_stop_raising(
                db,
                SourceKind::PolicyTier,
                &carry.rows,
                &carry.closing,
                updated_ids,
            )
            .await;
            for (_, slo_id, _) in carry.rows.iter().filter_map(source_ids) {
                schedule_slo_immediate_evaluation(pool, slo_id).await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = rows_a_delete_may_remove(
            ctx,
            &delete_by,
            &["_id", "projectId", "serviceLevelObjectiveId"],
        )
        .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(SourceDeleteCarry { rows }),
        ))
    }

    /// What each tier the delete removed had open is resolved: the evaluation never reads a
    /// deleted tier again.
    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_delete.carry_forward.take::<SourceDeleteCarry>() {
            let db = SloRecordsDb {
                service: ctx.service,
                pool,
            };
            let deleted: Vec<(Uuid, Uuid, Uuid)> = carry
                .rows
                .iter()
                .filter_map(source_ids)
                .filter(|(_, _, tier_id)| deleted_ids.contains(tier_id))
                .collect();
            close_what_deleted_sources_raised(
                db,
                SourceKind::PolicyTier,
                deleted,
                deleted_root_cause(SourceKind::PolicyTier),
            )
            .await;
            for (_, slo_id, _) in carry.rows.iter().filter_map(source_ids) {
                schedule_slo_immediate_evaluation(pool, slo_id).await;
            }
        }
        Ok(())
    }
}
