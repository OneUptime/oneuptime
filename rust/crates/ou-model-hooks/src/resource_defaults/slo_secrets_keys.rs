//! ServiceLevelObjectiveHooks, MonitorSecretHooks, ProbeHooks, and TelemetryIngestionKeyHooks.

use super::*;
use crate::global_config::settle_ingestion_budgets;

// ============================================================================
// ServiceLevelObjectiveHooks
// ============================================================================

pub(super) const SLO_MAX_LATENCY_THRESHOLD_IN_MILLISECONDS: i64 = 3_600_000;
pub(super) const SLO_LATENCY_THRESHOLD_ERROR_MESSAGE: &str =
    "The latency threshold must be a whole number of milliseconds from 1 to 3600000 (one hour).";
pub(super) const SLO_LATENCY_THRESHOLD_REQUIRED_ERROR_MESSAGE: &str = "A Request Latency SLO needs a latency threshold: the milliseconds within which a request counts as good. Set latencyThresholdInMilliseconds, such as 300.";

/// What the create of a burn rate rule carries when it is one of those every SLO is made with.
const DEFAULT_RULE_OF_A_NEW_SLO: &str = "isDefaultRuleOfNewSlo";

/// What the create of an SLO carries in its `miscDataProps` when it is to be made without them: a
/// copy of an SLO is given the original's own rules.
const WITHOUT_DEFAULT_RULES: &str = "withoutDefaultBurnRateRules";

/// Whether `create_by` makes one of the burn rate rules a new SLO is made with (Node's
/// `SloFeedUtil.isSeedingDefaultBurnRateRules`): the SLO's feed names those in the line that says
/// the SLO was created. Only OneUptime itself can say so.
pub fn is_default_rule_of_a_new_slo(create_by: &CreateBy) -> bool {
    let is_marked = create_by.misc_data_props.get(DEFAULT_RULE_OF_A_NEW_SLO);
    create_by.props.is_root && is_marked == Some(&Value::Bool(true))
}

#[derive(Debug, Clone, Default)]
pub(super) struct SloCreateCarry {
    pub(super) on_call_duty_policy_ids: Vec<String>,
}

/// A recommended multi-window SLO burn-rate rule (`SloRecommendedBurnRateRules.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct SloRecommendedBurnRateRule {
    pub name: &'static str,
    pub burn_rate_threshold: f64,
    pub long_window_in_minutes: i64,
    pub short_window_in_minutes: i64,
    pub refire_suppression_minutes: Option<i64>,
    pub is_least_severe: bool,
}

pub(super) fn normalize_slo_numeric_input(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}

pub(super) fn normalize_slo_integer(value: &Value) -> Option<i64> {
    let n = normalize_slo_numeric_input(value)?;
    (n.fract() == 0.0 && n.abs() < 9e15).then_some(n as i64)
}

pub(super) fn validate_slo_target_percentage(value: Option<&Value>) -> Result<Value, DbError> {
    let target = value.and_then(normalize_slo_numeric_input);
    let Some(target) = target else {
        return Err(DbError::BadData(
            "SLO target must be greater than 0 and at most 99.999. A 100% target leaves no error budget.".to_string(),
        ));
    };
    if target <= 0.0 || target > 99.999 {
        return Err(DbError::BadData(
            "SLO target must be greater than 0 and at most 99.999. A 100% target leaves no error budget.".to_string(),
        ));
    }
    let num = Number::from_f64(target).ok_or_else(|| {
        DbError::BadData(
            "SLO target must be greater than 0 and at most 99.999. A 100% target leaves no error budget.".to_string(),
        )
    })?;
    Ok(Value::Number(num))
}

pub(super) fn validate_slo_window_days(value: &Value) -> Result<i64, DbError> {
    let Some(days) = normalize_slo_integer(value) else {
        return Err(DbError::BadData(
            "SLO window must be a whole number of days between 1 and 366.".to_string(),
        ));
    };
    if !(1..=366).contains(&days) {
        return Err(DbError::BadData(
            "SLO window must be a whole number of days between 1 and 366.".to_string(),
        ));
    }
    Ok(days)
}

pub(super) fn validate_slo_at_risk_threshold(value: &Value) -> Result<i64, DbError> {
    let Some(pct) = normalize_slo_integer(value) else {
        return Err(DbError::BadData(
            "SLO at-risk threshold must be a whole percentage between 0 and 100.".to_string(),
        ));
    };
    if !(0..=100).contains(&pct) {
        return Err(DbError::BadData(
            "SLO at-risk threshold must be a whole percentage between 0 and 100.".to_string(),
        ));
    }
    Ok(pct)
}

pub(super) fn validate_slo_latency_threshold(value: &Value) -> Result<i64, DbError> {
    let Some(ms) = normalize_slo_integer(value) else {
        return Err(DbError::BadData(
            SLO_LATENCY_THRESHOLD_ERROR_MESSAGE.to_string(),
        ));
    };
    if !(1..=SLO_MAX_LATENCY_THRESHOLD_IN_MILLISECONDS).contains(&ms) {
        return Err(DbError::BadData(
            SLO_LATENCY_THRESHOLD_ERROR_MESSAGE.to_string(),
        ));
    }
    Ok(ms)
}

/// Refuses an update that would leave a Request Latency SLO without a threshold: one that makes an
/// SLO a Request Latency SLO and names no threshold, or that clears it
/// (`assertRequestLatencySloKeepsThreshold`). Only such an update reads the SLOs.
async fn keep_latency_threshold(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    const TYPE: &str = "sliType";
    const THRESHOLD: &str = "latencyThresholdInMilliseconds";
    let measures_latency =
        |row: &PgRow| extract_str(row.get(TYPE)).as_deref() == Some("Request Latency");
    let named = update_by.data.get(THRESHOLD);
    let is_cleared = named.is_some_and(Value::is_null);
    if !is_cleared && (named.is_some() || !measures_latency(&update_by.data)) {
        return Ok(());
    }
    let mut select = Map::new();
    for column in ["_id", TYPE, THRESHOLD] {
        select.insert(column.to_string(), Value::Bool(true));
    }
    let slos = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let names_type = update_by.data.contains_key(TYPE);
    let is_left_without = slos.iter().any(|slo| {
        let typed = if names_type { &update_by.data } else { slo };
        let has_none = is_cleared || slo.get(THRESHOLD).is_none_or(Value::is_null);
        measures_latency(typed) && has_none
    });
    if is_left_without {
        return Err(DbError::BadData(
            SLO_LATENCY_THRESHOLD_REQUIRED_ERROR_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Computes the 3 recommended multi-window burn-rate rules for an SLO
/// (`SloRecommendedBurnRateRules.getSloRecommendedBurnRateRules`).
pub fn compute_slo_recommended_burn_rate_rules(
    window_type: Option<&str>,
    window_days: Option<f64>,
) -> [SloRecommendedBurnRateRule; 3] {
    let window_hours = if matches!(window_type, Some("Calendar Month" | "CalendarMonth")) {
        720.0
    } else {
        window_days
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(30.0)
            * 24.0
    };
    let threshold = |pct: f64, long_min: i64| -> f64 {
        ((pct / 100.0) * window_hours / (long_min as f64 / 60.0) * 100.0).round() / 100.0
    };
    let slow_leak_long = (window_hours * 60.0 * 0.1).round().clamp(1.0, 4320.0) as i64;
    let slow_leak_short = ((slow_leak_long as f64) / 12.0).round().max(1.0) as i64;

    [
        SloRecommendedBurnRateRule {
            name: "Fast burn",
            burn_rate_threshold: threshold(2.0, 60),
            long_window_in_minutes: 60,
            short_window_in_minutes: 5,
            refire_suppression_minutes: None,
            is_least_severe: false,
        },
        SloRecommendedBurnRateRule {
            name: "Slow burn",
            burn_rate_threshold: threshold(5.0, 360),
            long_window_in_minutes: 360,
            short_window_in_minutes: 30,
            refire_suppression_minutes: None,
            is_least_severe: false,
        },
        SloRecommendedBurnRateRule {
            name: "Slow leak",
            burn_rate_threshold: threshold(10.0, slow_leak_long),
            long_window_in_minutes: slow_leak_long,
            short_window_in_minutes: slow_leak_short,
            refire_suppression_minutes: Some(slow_leak_long.min(1440)),
            is_least_severe: true,
        },
    ]
}

/// Picks `(most_severe, least_severe)` alert severity IDs from non-archived
/// `AlertSeverity` rows (`pickSloRecommendedAlertSeverities`).
pub fn pick_recommended_alert_severities(rows: &[PgRow]) -> (Option<String>, Option<String>) {
    let mut candidates: Vec<(String, Option<f64>)> = rows
        .iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
            let order = row
                .get("order")
                .and_then(Value::as_f64)
                .filter(|n| n.is_finite());
            Some((id, order))
        })
        .collect();
    candidates.sort_by(|(_, a), (_, b)| match (a, b) {
        (Some(oa), Some(ob)) => oa.total_cmp(ob),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    let most_severe = candidates.first().map(|(id, _)| id.clone());
    let least_severe = candidates
        .iter()
        .rev()
        .find(|(_, order)| order.is_some())
        .map(|(id, _)| id.clone())
        .or_else(|| most_severe.clone());
    (most_severe, least_severe)
}

pub(super) fn dedupe_reference_ids(raw: Option<&Value>) -> Vec<String> {
    let Some(value) = raw else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in resolve_reference_ids(value) {
        let trimmed = id.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// `ServiceLevelObjective` hooks (`ServiceLevelObjectiveService`):
/// - On create: defaults `downtimeMonitorStatuses` to non-operational `MonitorStatus` rows,
///   coerces & validates numeric fields, validates optional `miscDataProps.onCallDutyPolicies`,
///   and carries them forward.
/// - On create success: stamps `nextEvaluationAt = now` and seeds the 3 recommended
///   `ServiceLevelObjectiveBurnRateRule` rows (`Fast burn`, `Slow burn`, `Slow leak`), unless the
///   create says it goes [`WITHOUT_DEFAULT_RULES`].
/// - On update: coerces & validates numeric fields when present.
#[derive(Debug, Clone, Copy, Default)]
pub struct ServiceLevelObjectiveHooks;

#[async_trait]
impl ModelHooks for ServiceLevelObjectiveHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData("projectId is required".to_string()));
        };

        let target = validate_slo_target_percentage(create_by.data.get("targetPercentage"))?;
        create_by
            .data
            .insert("targetPercentage".to_string(), target);

        if let Some(val) = create_by
            .data
            .get("windowDays")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let days = validate_slo_window_days(&val)?;
            create_by.data.insert("windowDays".to_string(), json!(days));
        }

        if let Some(val) = create_by
            .data
            .get("atRiskThresholdPercentage")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let pct = validate_slo_at_risk_threshold(&val)?;
            create_by
                .data
                .insert("atRiskThresholdPercentage".to_string(), json!(pct));
        }

        if let Some(val) = create_by
            .data
            .get("latencyThresholdInMilliseconds")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let ms = validate_slo_latency_threshold(&val)?;
            create_by
                .data
                .insert("latencyThresholdInMilliseconds".to_string(), json!(ms));
        }

        if extract_str(create_by.data.get("sliType")).as_deref() == Some("Request Latency")
            && create_by
                .data
                .get("latencyThresholdInMilliseconds")
                .is_none_or(Value::is_null)
        {
            return Err(DbError::BadData(
                SLO_LATENCY_THRESHOLD_REQUIRED_ERROR_MESSAGE.to_string(),
            ));
        }

        if create_by
            .data
            .get("downtimeMonitorStatuses")
            .is_none_or(Value::is_null)
        {
            if let Some(status_table) = find_table("MonitorStatus") {
                let mut q = Map::new();
                q.insert("projectId".to_string(), Value::String(project_id.clone()));
                let mut sel = Map::new();
                sel.insert("_id".to_string(), Value::Bool(true));
                sel.insert("isOperationalState".to_string(), Value::Bool(true));

                let rows = ctx
                    .service
                    .find_by(
                        status_table,
                        q,
                        Some(&sel),
                        None,
                        0,
                        LIMIT_PER_PROJECT,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows;
                let non_operational: Vec<Value> = rows
                    .into_iter()
                    .filter(|row| {
                        row.get("isOperationalState").and_then(Value::as_bool) != Some(true)
                    })
                    .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
                    .map(Value::String)
                    .collect();
                create_by.data.insert(
                    "downtimeMonitorStatuses".to_string(),
                    Value::Array(non_operational),
                );
            }
        }

        let on_call_duty_policy_ids =
            dedupe_reference_ids(create_by.misc_data_props.get("onCallDutyPolicies"));
        if !on_call_duty_policy_ids.is_empty() {
            let refs: Vec<ProjectScopedReference> = on_call_duty_policy_ids
                .iter()
                .map(|id| {
                    ProjectScopedReference::new("On-Call Policy", id.clone(), "OnCallDutyPolicy")
                })
                .collect();
            validate_references_belong_to_project(
                ctx.service,
                Some(&project_id),
                &refs,
                Some("service level objective"),
            )
            .await?;
        }

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(SloCreateCarry {
                on_call_duty_policy_ids,
            }),
        ))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(val) = update_by
            .data
            .get("targetPercentage")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let target = validate_slo_target_percentage(Some(&val))?;
            update_by
                .data
                .insert("targetPercentage".to_string(), target);
        }

        if let Some(val) = update_by
            .data
            .get("windowDays")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let days = validate_slo_window_days(&val)?;
            update_by.data.insert("windowDays".to_string(), json!(days));
        }

        if let Some(val) = update_by
            .data
            .get("atRiskThresholdPercentage")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let pct = validate_slo_at_risk_threshold(&val)?;
            update_by
                .data
                .insert("atRiskThresholdPercentage".to_string(), json!(pct));
        }

        if let Some(val) = update_by
            .data
            .get("latencyThresholdInMilliseconds")
            .filter(|v| !v.is_null())
            .cloned()
        {
            let ms = validate_slo_latency_threshold(&val)?;
            update_by
                .data
                .insert("latencyThresholdInMilliseconds".to_string(), json!(ms));
        }
        keep_latency_threshold(ctx, &mut update_by).await?;

        Ok(OnUpdate::new(update_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(slo_id_str) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };
        let Some(project_id) = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id())
        else {
            return Ok(created);
        };

        if let Ok(slo_uuid) = Uuid::parse_str(&slo_id_str) {
            let mut patch = PgRow::new();
            patch.insert(
                "nextEvaluationAt".to_string(),
                Value::String(Utc::now().to_rfc3339()),
            );
            if let Err(err) = ctx
                .service
                .update_one_by_id(
                    ctx.table,
                    slo_uuid,
                    patch,
                    None,
                    &InteractionProps::root_no_hooks(),
                )
                .await
            {
                tracing::error!(
                    project_id = %project_id,
                    slo_id = %slo_id_str,
                    error = %err,
                    "Error setting nextEvaluationAt for SLO"
                );
            }
        }

        let props = &on_create.create_by.misc_data_props;
        if props.get(WITHOUT_DEFAULT_RULES) == Some(&Value::Bool(true)) {
            return Ok(created);
        }

        let Some(rule_table) = find_table("ServiceLevelObjectiveBurnRateRule") else {
            return Ok(created);
        };

        let (most_severe, least_severe) = if let Some(sev_table) = find_table("AlertSeverity") {
            let mut sq = Map::new();
            sq.insert("projectId".to_string(), Value::String(project_id.clone()));
            sq.insert("isArchived".to_string(), Value::Bool(false));
            let mut ssel = Map::new();
            ssel.insert("_id".to_string(), Value::Bool(true));
            ssel.insert("order".to_string(), Value::Bool(true));
            let mut ssort = Map::new();
            ssort.insert("order".to_string(), Value::String("ASC".to_string()));
            match ctx
                .service
                .find_by(
                    sev_table,
                    sq,
                    Some(&ssel),
                    Some(&ssort),
                    0,
                    LIMIT_PER_PROJECT,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await
            {
                Ok(found) => pick_recommended_alert_severities(&found.rows),
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        slo_id = %slo_id_str,
                        error = %err,
                        "Could not look up default alert severities for SLO; seeding burn rate rules without them"
                    );
                    (None, None)
                }
            }
        } else {
            (None, None)
        };

        let on_call_duty_policy_ids = on_create
            .carry_forward
            .take::<SloCreateCarry>()
            .map(|carry| carry.on_call_duty_policy_ids)
            .unwrap_or_else(|| {
                dedupe_reference_ids(
                    on_create
                        .create_by
                        .misc_data_props
                        .get("onCallDutyPolicies"),
                )
            });

        let window_type = extract_str(created.get("windowType"));
        let window_days = created
            .get("windowDays")
            .and_then(normalize_slo_numeric_input);
        let rules = compute_slo_recommended_burn_rate_rules(window_type.as_deref(), window_days);

        for rule in rules {
            let mut rule_data = PgRow::new();
            rule_data.insert("projectId".to_string(), Value::String(project_id.clone()));
            rule_data.insert(
                "serviceLevelObjectiveId".to_string(),
                Value::String(slo_id_str.clone()),
            );
            rule_data.insert("name".to_string(), Value::String(rule.name.to_string()));
            rule_data.insert("isEnabled".to_string(), Value::Bool(true));
            rule_data.insert(
                "burnRateThreshold".to_string(),
                json!(rule.burn_rate_threshold),
            );
            rule_data.insert(
                "longWindowInMinutes".to_string(),
                json!(rule.long_window_in_minutes),
            );
            rule_data.insert(
                "shortWindowInMinutes".to_string(),
                json!(rule.short_window_in_minutes),
            );
            if let Some(refire) = rule.refire_suppression_minutes {
                rule_data.insert("refireSuppressionMinutes".to_string(), json!(refire));
            }
            let severity_id = if rule.is_least_severe {
                least_severe.as_ref()
            } else {
                most_severe.as_ref()
            };
            if let Some(sev_id) = severity_id {
                rule_data.insert("alertSeverityId".to_string(), Value::String(sev_id.clone()));
            }
            if !rule.is_least_severe && !on_call_duty_policy_ids.is_empty() {
                rule_data.insert(
                    "onCallDutyPolicies".to_string(),
                    Value::Array(
                        on_call_duty_policy_ids
                            .iter()
                            .cloned()
                            .map(Value::String)
                            .collect(),
                    ),
                );
            }

            let mut create_by = CreateBy::new(rule_data, root_props());
            create_by
                .misc_data_props
                .insert(DEFAULT_RULE_OF_A_NEW_SLO.to_string(), Value::Bool(true));
            if let Err(err) = ctx.service.create_with(rule_table, create_by).await {
                tracing::error!(
                    project_id = %project_id,
                    slo_id = %slo_id_str,
                    rule_name = rule.name,
                    error = %err,
                    "Error seeding default burn rate rule for SLO"
                );
            }
        }

        Ok(created)
    }
}

// ============================================================================
// MonitorSecretHooks
// ============================================================================

pub(super) const DEFAULT_MONITOR_SECRET_ACCESS: &str = "Specific Monitors";
pub(super) const INVALID_MONITOR_ACCESS_MESSAGE: &str =
    "Monitor access must be one of: All Monitors, Specific Monitors, Monitors With Labels.";

pub(super) fn read_monitor_access(value: &Value) -> Result<&'static str, DbError> {
    match value.as_str() {
        Some("All Monitors") => Ok("All Monitors"),
        Some("Specific Monitors") => Ok("Specific Monitors"),
        Some("Monitors With Labels") => Ok("Monitors With Labels"),
        _ => Err(DbError::BadData(INVALID_MONITOR_ACCESS_MESSAGE.to_string())),
    }
}

pub(super) fn unused_lists_for_monitor_access(access: &str) -> &'static [&'static str] {
    match access {
        "All Monitors" => &["monitors", "labels"],
        "Specific Monitors" => &["labels"],
        "Monitors With Labels" => &["monitors"],
        _ => &[],
    }
}

pub(super) fn apply_monitor_access_create(data: &mut PgRow) -> Result<(), DbError> {
    let access = match data.get("monitorAccess") {
        None | Some(Value::Null) => DEFAULT_MONITOR_SECRET_ACCESS,
        Some(val) => read_monitor_access(val)?,
    };
    data.insert(
        "monitorAccess".to_string(),
        Value::String(access.to_string()),
    );
    for &unused in unused_lists_for_monitor_access(access) {
        data.remove(unused);
    }
    Ok(())
}

pub(super) fn apply_monitor_access_update(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(val) = data.get("monitorAccess").cloned() {
        let access = read_monitor_access(&val)?;
        data.insert(
            "monitorAccess".to_string(),
            Value::String(access.to_string()),
        );
        for &unused in unused_lists_for_monitor_access(access) {
            data.insert(unused.to_string(), Value::Array(Vec::new()));
        }
    }
    Ok(())
}

/// `MonitorSecret` hooks (`MonitorSecretService`): validates `monitorAccess`
/// (`All Monitors`, `Specific Monitors`, `Monitors With Labels`), defaults it
/// to `Specific Monitors` on create, removes unused M2M lists on create, and
/// empties unused M2M lists on update so `PgService` clears join rows.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonitorSecretHooks;

#[async_trait]
impl ModelHooks for MonitorSecretHooks {
    fn takes_over_base_on_before_create(&self) -> bool {
        true
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        apply_monitor_access_create(&mut create_by.data)?;
        check_create_for_table(ctx, &create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        apply_monitor_access_update(&mut update_by.data)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        apply_monitor_access_update(&mut update_by.data)?;
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// TelemetryIngestionKeyHooks
// ============================================================================

pub(super) const TELEMETRY_KEY_MAX_REQUESTS_PER_MINUTE_LIMIT: i64 = 2_147_483_647;
pub(super) const TELEMETRY_KEY_MAX_PINNED_SERVICE_NAME_LEN: usize = 100;
pub(super) const MOBILE_APP_IDENTIFIER_MAX_LEN: usize = 255;

pub(super) fn resolve_ingestion_key_type_for_create(
    value: Option<&Value>,
) -> Result<&'static str, DbError> {
    match value {
        None | Some(Value::Null) => Ok("Server"),
        Some(Value::String(s)) if s.is_empty() => Ok("Server"),
        Some(Value::String(s)) if s == "Server" => Ok("Server"),
        Some(Value::String(s)) if s == "Browser" => Ok("Browser"),
        Some(Value::String(s)) if s == "Mobile" => Ok("Mobile"),
        Some(other) => {
            let repr = js::to_string(other);
            Err(DbError::BadData(format!(
                "\"{repr}\" is not a valid ingestion key type. Use \"Server\", \"Browser\" or \"Mobile\"."
            )))
        }
    }
}

pub(super) fn validate_mobile_app_identifier(identifier: &str) -> Result<(), String> {
    let trimmed = identifier.trim();
    if trimmed.is_empty() {
        return Err("Mobile app identifier cannot be empty.".to_string());
    }
    if trimmed.chars().count() > MOBILE_APP_IDENTIFIER_MAX_LEN {
        return Err(format!(
            "Mobile app identifier cannot exceed {MOBILE_APP_IDENTIFIER_MAX_LEN} characters."
        ));
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Mobile app identifier cannot contain spaces.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    let labels: Vec<&str> = lower.split('.').collect();
    if labels.len() < 2 {
        return Err(
            "Mobile app identifier must use at least two reverse-DNS labels, for example com.example.app.".to_string(),
        );
    }
    for label in labels {
        if label.is_empty() {
            return Err("Mobile app identifier cannot contain an empty label.".to_string());
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(
                "Mobile app identifier may contain only letters, digits, hyphens, underscores and dots.".to_string(),
            );
        }
        if label.starts_with('-')
            || label.ends_with('-')
            || label.starts_with('_')
            || label.ends_with('_')
        {
            return Err(
                "Each mobile app identifier label must start and end with a letter or digit."
                    .to_string(),
            );
        }
    }
    Ok(())
}

/// Validates a single origin allowlist pattern (`OriginAllowList.validateOriginPattern`).
pub fn validate_origin_pattern(pattern: &str) -> Result<(), String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err("Origin cannot be empty.".to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err(format!(
            "\"{trimmed}\" cannot contain spaces. Enter one origin per entry."
        ));
    }
    let value = trimmed.to_ascii_lowercase();
    let Some((scheme, rest)) = value.split_once("://") else {
        return Err(format!(
            "\"{trimmed}\" must start with http://, https:// or app://."
        ));
    };

    if scheme == "app" {
        let identifier = rest.strip_suffix('/').unwrap_or(rest);
        if identifier.contains('*') {
            return Err(format!(
                "\"{trimmed}\" cannot wildcard a mobile app identifier. List each app:// identifier exactly."
            ));
        }
        if identifier.contains('/') {
            return Err(format!(
                "\"{trimmed}\" must not contain a path. Use only app:// followed by the bundle or package identifier."
            ));
        }
        if identifier.contains('?') {
            return Err(format!("\"{trimmed}\" must not contain a query string."));
        }
        if identifier.contains('#') {
            return Err(format!("\"{trimmed}\" must not contain a fragment."));
        }
        if identifier.contains('@') {
            return Err(format!(
                "\"{trimmed}\" must not contain a username or password."
            ));
        }
        if identifier.contains(':') {
            return Err(format!(
                "\"{trimmed}\" must not contain a port. Mobile app identifiers are exact."
            ));
        }
        if let Err(err) = validate_mobile_app_identifier(identifier) {
            return Err(format!(
                "\"{trimmed}\" is not a valid mobile app origin. {err}"
            ));
        }
        return Ok(());
    }

    if scheme != "http" && scheme != "https" {
        return Err(format!(
            "\"{trimmed}\" must use the http://, https:// or app:// scheme."
        ));
    }

    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() {
        return Err(format!("\"{trimmed}\" is missing a host."));
    }
    if authority.contains('/') {
        return Err(format!(
            "\"{trimmed}\" must not contain a path. Use just the origin, for example https://app.example.com."
        ));
    }
    if authority.contains('?') {
        return Err(format!("\"{trimmed}\" must not contain a query string."));
    }
    if authority.contains('#') {
        return Err(format!("\"{trimmed}\" must not contain a fragment."));
    }
    if authority.contains('@') {
        return Err(format!(
            "\"{trimmed}\" must not contain a username or password."
        ));
    }

    let host = if let Some((h, port_text)) = authority.rsplit_once(':') {
        if port_text.is_empty() || !port_text.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "\"{trimmed}\" has an invalid port. The port must be a number between 1 and 65535."
            ));
        }
        let port = port_text.parse::<u32>().ok().unwrap_or(0);
        if !(1..=65535).contains(&port) {
            return Err(format!(
                "\"{trimmed}\" has a port outside the valid range 1-65535."
            ));
        }
        h
    } else {
        authority
    };

    if host.is_empty() {
        return Err(format!("\"{trimmed}\" is missing a host."));
    }

    let host_without_wildcard = if let Some(after_wc) = host.strip_prefix("*.") {
        if after_wc.is_empty() {
            return Err(format!(
                "\"{trimmed}\" needs a domain after the wildcard, for example https://*.example.com."
            ));
        }
        after_wc
    } else {
        host
    };

    if host_without_wildcard.contains('*') {
        return Err(format!(
            "\"{trimmed}\" may only use a wildcard as the first label, written as \"*.\" - for example https://*.example.com."
        ));
    }

    for label in host_without_wildcard.split('.') {
        if label.is_empty() {
            return Err(format!("\"{trimmed}\" has an empty part in its host name."));
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!(
                "\"{trimmed}\" contains a character that is not valid in a host name."
            ));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(format!(
                "\"{trimmed}\" has a host name part that starts or ends with \"-\"."
            ));
        }
    }

    Ok(())
}

/// Canonicalizes a valid origin (`OriginAllowList.normalizeOrigin`).
pub fn normalize_origin(origin: &str) -> String {
    origin
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches('/')
        .to_string()
}

pub(super) fn validate_allowed_origins(value: Option<&Value>) -> Result<Vec<String>, DbError> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let Some(entries) = val.as_array() else {
        return Err(DbError::BadData(
            "Allowed origins must be a list of origins, for example [\"https://app.example.com\"]."
                .to_string(),
        ));
    };
    let mut normalized = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        let Some(raw) = entry.as_str() else {
            return Err(DbError::BadData(
                "Every allowed origin must be text, with one origin per entry.".to_string(),
            ));
        };
        if raw.trim().is_empty() {
            continue;
        }
        validate_origin_pattern(raw).map_err(DbError::BadData)?;
        let canonical = normalize_origin(raw);
        if seen.insert(canonical.clone()) {
            normalized.push(canonical);
        }
    }
    Ok(normalized)
}

pub(super) fn validate_pinned_service_name(
    value: Option<&Value>,
) -> Result<Option<String>, DbError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = val.as_str() else {
        return Err(DbError::BadData(
            "The pinned service name must be text.".to_string(),
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > TELEMETRY_KEY_MAX_PINNED_SERVICE_NAME_LEN {
        return Err(DbError::BadData(format!(
            "The pinned service name cannot be longer than {TELEMETRY_KEY_MAX_PINNED_SERVICE_NAME_LEN} characters."
        )));
    }
    Ok(Some(trimmed.to_string()))
}

pub(super) fn validate_requests_per_minute_limit(
    value: Option<&Value>,
) -> Result<Option<i64>, DbError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if val.as_str() == Some("") {
        return Ok(None);
    }
    let parsed = match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Some(0.0)
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        _ => None,
    };
    let Some(limit_f) = parsed.filter(|n| n.is_finite() && n.fract() == 0.0 && *n > 0.0) else {
        return Err(DbError::BadData(
            "The requests per minute limit must be a whole number greater than 0. Leave it empty to use the default for the key type.".to_string(),
        ));
    };
    if limit_f > TELEMETRY_KEY_MAX_REQUESTS_PER_MINUTE_LIMIT as f64 {
        return Err(DbError::BadData(format!(
            "The requests per minute limit cannot be greater than {TELEMETRY_KEY_MAX_REQUESTS_PER_MINUTE_LIMIT}."
        )));
    }
    Ok(Some(limit_f as i64))
}

pub(super) fn validate_expires_at(value: Option<&Value>) -> Result<Option<String>, DbError> {
    let Some(val) = value else {
        return Ok(None);
    };
    if val.is_null() || val.as_str() == Some("") {
        return Ok(None);
    }
    let Some(expires_at) = parse_timestamp(Some(val)) else {
        return Err(DbError::BadData(
            "The expiry date is not a valid date.".to_string(),
        ));
    };
    if expires_at <= Utc::now() {
        return Err(DbError::BadData(
            "The expiry date must be in the future. A key that expires in the past would stop accepting telemetry as soon as it is saved.".to_string(),
        ));
    }
    Ok(Some(
        expires_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    ))
}

/// The Valkey namespace of the ingestion keys' generations, which the ingest
/// processes read each key under (`TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE`).
pub const TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE: &str = "telemetry-ingestion-key-generation";

/// `TelemetryIngestionKey` hooks (`TelemetryIngestionKeyService`):
/// - On create: defaults `secretKey`, `keyType` (`Server`, `Browser`, `Mobile`), validates
///   `allowedOrigins`, `pinnedServiceName`, `requestsPerMinuteLimit`, and `expiresAt`, and
///   enforces Browser origin and Mobile pin invariants.
/// - On update: forbids `keyType` changes, validates `allowedOrigins` (forbidding emptying a
///   `Browser` key's list), trims/nulls `pinnedServiceName` (forbidding unpinning `Mobile` keys),
///   and coerces/validates `requestsPerMinuteLimit` and `expiresAt`.
/// - After an update or a delete: starts a new generation of each key (`forgetKeys`), so every
///   process that keeps what it read of a key reads it again within a second, instead of serving
///   a key turned off or deleted for as long as it keeps it.
#[derive(Clone, Default)]
pub struct TelemetryIngestionKeyHooks {
    pub(super) cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for TelemetryIngestionKeyHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryIngestionKeyHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl TelemetryIngestionKeyHooks {
    /// Hooks that start the keys' new generations in `cache` (none without one).
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    /// `forgetKeys`: a new generation of each key, under its lower-cased id.
    pub(super) async fn forget_keys(&self, ids: &[Uuid]) {
        if let Some(cache) = &self.cache {
            bump_cache_generations(
                cache.as_ref(),
                TELEMETRY_INGESTION_KEY_GENERATION_NAMESPACE,
                ids.iter().map(|id| id.to_string().to_ascii_lowercase()),
                DEFAULT_GENERATION_TTL,
            )
            .await;
        }
    }
}

#[async_trait]
impl ModelHooks for TelemetryIngestionKeyHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("secretKey")) {
            create_by.data.insert(
                "secretKey".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }

        let key_type = resolve_ingestion_key_type_for_create(create_by.data.get("keyType"))?;
        create_by
            .data
            .insert("keyType".to_string(), Value::String(key_type.to_string()));

        let allowed_origins = validate_allowed_origins(create_by.data.get("allowedOrigins"))?;

        if key_type == "Browser" && allowed_origins.is_empty() {
            return Err(DbError::BadData(
                "A Browser ingestion key must list at least one allowed origin. A key that is published in a web page can be copied by anyone who views the source, so the origins it may be used from are the only thing that makes it safe to publish.".to_string(),
            ));
        }

        if key_type == "Mobile" {
            if !allowed_origins.is_empty() {
                return Err(DbError::BadData(
                    "A Mobile ingestion key has no allowed origins, because a mobile app sends no Origin header. Leave Allowed Origins empty, or create a Browser key for a web page.".to_string(),
                ));
            }
            if validate_pinned_service_name(create_by.data.get("pinnedServiceName"))?.is_none() {
                return Err(DbError::BadData(
                    "A Mobile ingestion key must be pinned to its app's service name. Set Pinned Service Name to the service.name your app sends, so a key copied out of the app can only write that app's telemetry.".to_string(),
                ));
            }
        }

        create_by.data.insert(
            "allowedOrigins".to_string(),
            Value::Array(allowed_origins.into_iter().map(Value::String).collect()),
        );

        if create_by.data.contains_key("pinnedServiceName") {
            let pinned = validate_pinned_service_name(create_by.data.get("pinnedServiceName"))?;
            create_by.data.insert(
                "pinnedServiceName".to_string(),
                pinned.map_or(Value::Null, Value::String),
            );
        }

        if create_by.data.contains_key("requestsPerMinuteLimit") {
            let rpm =
                validate_requests_per_minute_limit(create_by.data.get("requestsPerMinuteLimit"))?;
            create_by.data.insert(
                "requestsPerMinuteLimit".to_string(),
                rpm.map_or(Value::Null, |v| json!(v)),
            );
        }

        if create_by.data.contains_key("expiresAt") {
            let exp = validate_expires_at(create_by.data.get("expiresAt"))?;
            create_by.data.insert(
                "expiresAt".to_string(),
                exp.map_or(Value::Null, Value::String),
            );
        }
        settle_ingestion_budgets(&mut create_by.data)?;

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("keyType") {
            return Err(DbError::BadData(
                "The key type cannot be changed after the key is created. Create a new ingestion key instead.".to_string(),
            ));
        }

        if update_by.data.contains_key("allowedOrigins") {
            let allowed_origins = validate_allowed_origins(update_by.data.get("allowedOrigins"))?;
            if allowed_origins.is_empty() {
                let mut select = Map::new();
                select.insert("_id".to_string(), Value::Bool(true));
                select.insert("keyType".to_string(), Value::Bool(true));
                let affected = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;
                for row in &affected {
                    if row.get("keyType").and_then(Value::as_str) == Some("Browser") {
                        let key_id = row.get("_id").and_then(Value::as_str).unwrap_or("");
                        return Err(DbError::BadData(format!(
                            "A Browser ingestion key must keep at least one allowed origin. Clearing the list would stop the key accepting any telemetry - turn the key off or delete it instead. The key's ID is {key_id}."
                        )));
                    }
                }
            }
            update_by.data.insert(
                "allowedOrigins".to_string(),
                Value::Array(allowed_origins.into_iter().map(Value::String).collect()),
            );
        }

        if update_by.data.contains_key("pinnedServiceName") {
            let pinned = validate_pinned_service_name(update_by.data.get("pinnedServiceName"))?;
            if pinned.is_none() {
                let mut select = Map::new();
                select.insert("_id".to_string(), Value::Bool(true));
                select.insert("keyType".to_string(), Value::Bool(true));
                let affected = ctx
                    .service
                    .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                    .await?;
                for row in &affected {
                    if row.get("keyType").and_then(Value::as_str) == Some("Mobile") {
                        return Err(DbError::BadData(
                            "A Mobile ingestion key must stay pinned to its app's service name, so a key copied out of the app can only write that app's telemetry. To retire the key, turn it off or delete it.".to_string(),
                        ));
                    }
                }
            }
            update_by.data.insert(
                "pinnedServiceName".to_string(),
                pinned.map_or(Value::Null, Value::String),
            );
        }

        if update_by.data.contains_key("requestsPerMinuteLimit") {
            let rpm =
                validate_requests_per_minute_limit(update_by.data.get("requestsPerMinuteLimit"))?;
            update_by.data.insert(
                "requestsPerMinuteLimit".to_string(),
                rpm.map_or(Value::Null, |v| json!(v)),
            );
        }

        if update_by.data.contains_key("expiresAt") {
            let exp = validate_expires_at(update_by.data.get("expiresAt"))?;
            update_by.data.insert(
                "expiresAt".to_string(),
                exp.map_or(Value::Null, Value::String),
            );
        }
        settle_ingestion_budgets(&mut update_by.data)?;

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.forget_keys(updated_ids).await;
        Ok(())
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.forget_keys(deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.forget_keys(deleted_ids).await;
        Ok(())
    }
}
