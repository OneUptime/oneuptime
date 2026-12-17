//! Model hooks for `ServiceLevelObjective`, `ServiceLevelObjectiveBurnRateRule`,
//! and `ServiceLevelObjectiveErrorBudgetPolicyTier` (`#14461`):
//! - Validates `metricQueryConfig`, `timezone`, `requestFilter`, burn-rate windows
//!   & thresholds, and error-budget policy tier thresholds.
//! - Requests immediate re-evaluation (`nextEvaluationAt = NOW()`) when rules,
//!   tiers, or SLO settings change.
//! - Resolves open burn-rate and policy-tier alerts/incidents (identified by their
//!   canonical `seriesFingerprint`: `slo:<sloId>:burn-rule:<ruleId>` and
//!   `slo:<sloId>:policy-tier:<tierId>`) whenever an SLO, rule, or tier is disabled,
//!   archived, or deleted.

use super::common::{id_of, select, text_of, SecurityDataHookDeps};
use crate::slo::{calendar_month_window, validate_metric_query_config};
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

/// Canonical `seriesFingerprint` for an SLO burn-rate rule's alerts & incidents.
pub fn burn_rate_rule_fingerprint(slo_id: &str, rule_id: &str) -> String {
    format!("slo:{slo_id}:burn-rule:{rule_id}")
}

/// Canonical `seriesFingerprint` for an SLO error-budget policy tier's alerts & incidents.
pub fn policy_tier_fingerprint(slo_id: &str, tier_id: &str) -> String {
    format!("slo:{slo_id}:policy-tier:{tier_id}")
}

/// Resolves all open alerts and incidents whose `seriesFingerprint` matches `pattern`
/// (exact or `LIKE` when `is_prefix == true`) in `project_id`.
pub async fn resolve_open_slo_alerts_and_incidents(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint_or_prefix: &str,
    is_prefix: bool,
    reason: &str,
) -> (u64, u64) {
    let mut alerts_resolved = 0u64;
    let mut incidents_resolved = 0u64;

    // 1. Resolve open Alerts (`AlertState.isResolvedState = TRUE`).
    let resolved_alert_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some(resolved_state_id) = resolved_alert_state {
        let open_alert_ids: Vec<Uuid> = if is_prefix {
            sqlx::query_scalar(
                r#"SELECT a."_id"
                   FROM "Alert" a
                   JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
                   WHERE a."projectId" = $1
                     AND a."deletedAt" IS NULL
                     AND s."isResolvedState" = FALSE
                     AND a."seriesFingerprint" LIKE $2"#,
            )
            .bind(project_id)
            .bind(format!("{fingerprint_or_prefix}%"))
            .fetch_all(pool)
            .await
            .unwrap_or_default()
        } else {
            sqlx::query_scalar(
                r#"SELECT a."_id"
                   FROM "Alert" a
                   JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
                   WHERE a."projectId" = $1
                     AND a."deletedAt" IS NULL
                     AND s."isResolvedState" = FALSE
                     AND a."seriesFingerprint" = $2"#,
            )
            .bind(project_id)
            .bind(fingerprint_or_prefix)
            .fetch_all(pool)
            .await
            .unwrap_or_default()
        };

        for alert_id in open_alert_ids {
            if let Ok(res) = sqlx::query(
                r#"UPDATE "Alert"
                   SET "currentAlertStateId" = $2,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .bind(resolved_state_id)
            .execute(pool)
            .await
            {
                if res.rows_affected() > 0 {
                    alerts_resolved = alerts_resolved.saturating_add(1);
                    let _ = sqlx::query(
                        r#"INSERT INTO "AlertStateTimeline"
                           ("_id", "createdAt", "updatedAt", "version", "projectId",
                            "alertId", "alertStateId", "startsAt", "rootCause", "isOwnerNotified")
                           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, NOW(), $5, TRUE)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(alert_id)
                    .bind(resolved_state_id)
                    .bind(reason)
                    .execute(pool)
                    .await;
                }
            }
        }
    }

    // 2. Resolve open Incidents (`IncidentState.isResolvedState = TRUE`).
    let resolved_incident_state: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
           ORDER BY "order" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    if let Some(resolved_state_id) = resolved_incident_state {
        let open_incident_ids: Vec<Uuid> = if is_prefix {
            sqlx::query_scalar(
                r#"SELECT i."_id"
                   FROM "Incident" i
                   JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                   WHERE i."projectId" = $1
                     AND i."deletedAt" IS NULL
                     AND s."isResolvedState" = FALSE
                     AND i."seriesFingerprint" LIKE $2"#,
            )
            .bind(project_id)
            .bind(format!("{fingerprint_or_prefix}%"))
            .fetch_all(pool)
            .await
            .unwrap_or_default()
        } else {
            sqlx::query_scalar(
                r#"SELECT i."_id"
                   FROM "Incident" i
                   JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                   WHERE i."projectId" = $1
                     AND i."deletedAt" IS NULL
                     AND s."isResolvedState" = FALSE
                     AND i."seriesFingerprint" = $2"#,
            )
            .bind(project_id)
            .bind(fingerprint_or_prefix)
            .fetch_all(pool)
            .await
            .unwrap_or_default()
        };

        for inc_id in open_incident_ids {
            if let Ok(res) = sqlx::query(
                r#"UPDATE "Incident"
                   SET "currentIncidentStateId" = $2,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(inc_id)
            .bind(resolved_state_id)
            .execute(pool)
            .await
            {
                if res.rows_affected() > 0 {
                    incidents_resolved = incidents_resolved.saturating_add(1);
                    let _ = sqlx::query(
                        r#"INSERT INTO "IncidentStateTimeline"
                           ("_id", "createdAt", "updatedAt", "version", "projectId",
                            "incidentId", "incidentStateId", "startsAt", "rootCause", "isOwnerNotified")
                           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, NOW(), $5, TRUE)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(inc_id)
                    .bind(resolved_state_id)
                    .bind(reason)
                    .execute(pool)
                    .await;
                }
            }
        }
    }

    (alerts_resolved, incidents_resolved)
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

#[derive(Debug)]
struct SloCleanupCarry {
    rows: Vec<PgRow>,
    closing: bool,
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
        let disabling = update_by.data.get("isEnabled") == Some(&Value::Bool(false))
            || update_by.data.get("isArchived") == Some(&Value::Bool(true));
        if disabling {
            let sel = select(&["_id", "projectId"]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(SloCleanupCarry {
                    rows,
                    closing: true,
                }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_update.carry_forward.take::<SloCleanupCarry>() {
            if carry.closing {
                for row in &carry.rows {
                    if let (Some(pid), Some(sid)) = (
                        id_of(row, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                        id_of(row, "_id"),
                    ) {
                        resolve_open_slo_alerts_and_incidents(
                            pool,
                            pid,
                            &format!("slo:{sid}:"),
                            true,
                            "Resolved automatically because the SLO was disabled or archived.",
                        )
                        .await;
                    }
                }
            }
        } else {
            for slo_id in updated_ids {
                schedule_slo_immediate_evaluation(pool, *slo_id).await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let sel = select(&["_id", "projectId"]);
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&sel),
                None,
                0,
                100,
                &ou_db_pg::InteractionProps::root(),
                false,
            )
            .await
            .map(|r| r.rows)
            .unwrap_or_default();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(SloCleanupCarry {
                rows,
                closing: true,
            }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_delete.carry_forward.take::<SloCleanupCarry>() {
            for row in &carry.rows {
                if let (Some(pid), Some(sid)) = (
                    id_of(row, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                    id_of(row, "_id"),
                ) {
                    resolve_open_slo_alerts_and_incidents(
                        pool,
                        pid,
                        &format!("slo:{sid}:"),
                        true,
                        "Resolved automatically because the SLO was deleted.",
                    )
                    .await;
                }
            }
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

#[derive(Debug)]
struct RuleCleanupCarry {
    rows: Vec<PgRow>,
    closing: bool,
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
        let disabling = update_by.data.get("isEnabled") == Some(&Value::Bool(false));
        let sel = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(RuleCleanupCarry {
                rows,
                closing: disabling,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_update.carry_forward.take::<RuleCleanupCarry>() {
            for row in &carry.rows {
                if let (Some(pid), Some(slo_id_str), Some(rule_id_str)) = (
                    id_of(row, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                    id_of(row, "serviceLevelObjectiveId"),
                    id_of(row, "_id"),
                ) {
                    if carry.closing {
                        let fp = burn_rate_rule_fingerprint(&slo_id_str, &rule_id_str);
                        resolve_open_slo_alerts_and_incidents(
                            pool,
                            pid,
                            &fp,
                            false,
                            "Resolved automatically because the SLO burn rate rule was disabled.",
                        )
                        .await;
                    }
                    if let Ok(slo_uuid) = Uuid::parse_str(&slo_id_str) {
                        schedule_slo_immediate_evaluation(pool, slo_uuid).await;
                    }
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
        let sel = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&sel),
                None,
                0,
                100,
                &ou_db_pg::InteractionProps::root(),
                false,
            )
            .await
            .map(|r| r.rows)
            .unwrap_or_default();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RuleCleanupCarry {
                rows,
                closing: true,
            }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_delete.carry_forward.take::<RuleCleanupCarry>() {
            for row in &carry.rows {
                if let (Some(pid), Some(slo_id_str), Some(rule_id_str)) = (
                    id_of(row, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                    id_of(row, "serviceLevelObjectiveId"),
                    id_of(row, "_id"),
                ) {
                    let fp = burn_rate_rule_fingerprint(&slo_id_str, &rule_id_str);
                    resolve_open_slo_alerts_and_incidents(
                        pool,
                        pid,
                        &fp,
                        false,
                        "Resolved automatically because the SLO burn rate rule was deleted.",
                    )
                    .await;
                    if let Ok(slo_uuid) = Uuid::parse_str(&slo_id_str) {
                        schedule_slo_immediate_evaluation(pool, slo_uuid).await;
                    }
                }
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
        let disabling = update_by.data.get("isEnabled") == Some(&Value::Bool(false));
        let sel = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(RuleCleanupCarry {
                rows,
                closing: disabling,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_update.carry_forward.take::<RuleCleanupCarry>() {
            for row in &carry.rows {
                if let (Some(pid), Some(slo_id_str), Some(tier_id_str)) = (
                    id_of(row, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                    id_of(row, "serviceLevelObjectiveId"),
                    id_of(row, "_id"),
                ) {
                    if carry.closing {
                        let fp = policy_tier_fingerprint(&slo_id_str, &tier_id_str);
                        resolve_open_slo_alerts_and_incidents(
                            pool,
                            pid,
                            &fp,
                            false,
                            "Resolved automatically because the SLO error budget policy tier was disabled.",
                        )
                        .await;
                    }
                    if let Ok(slo_uuid) = Uuid::parse_str(&slo_id_str) {
                        schedule_slo_immediate_evaluation(pool, slo_uuid).await;
                    }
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
        let sel = select(&["_id", "projectId", "serviceLevelObjectiveId"]);
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&sel),
                None,
                0,
                100,
                &ou_db_pg::InteractionProps::root(),
                false,
            )
            .await
            .map(|r| r.rows)
            .unwrap_or_default();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RuleCleanupCarry {
                rows,
                closing: true,
            }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Ok(());
        };
        if let Some(carry) = on_delete.carry_forward.take::<RuleCleanupCarry>() {
            for row in &carry.rows {
                if let (Some(pid), Some(slo_id_str), Some(tier_id_str)) = (
                    id_of(row, "projectId").and_then(|s| Uuid::parse_str(&s).ok()),
                    id_of(row, "serviceLevelObjectiveId"),
                    id_of(row, "_id"),
                ) {
                    let fp = policy_tier_fingerprint(&slo_id_str, &tier_id_str);
                    resolve_open_slo_alerts_and_incidents(
                        pool,
                        pid,
                        &fp,
                        false,
                        "Resolved automatically because the SLO error budget policy tier was deleted.",
                    )
                    .await;
                    if let Ok(slo_uuid) = Uuid::parse_str(&slo_id_str) {
                        schedule_slo_immediate_evaluation(pool, slo_uuid).await;
                    }
                }
            }
        }
        Ok(())
    }
}
