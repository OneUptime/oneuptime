//! Model hooks implementing server-side defaults, generated fields, and
//! invariants matching Node's `DatabaseService` subclasses for:
//!
//! - `Domain` (`DomainService`)
//! - `Monitor` (`MonitorService`: default operational status, secret keys, `monitorSteps` IDs)
//! - `ScheduledMaintenance` (`ScheduledMaintenanceService`: scheduled state, atomic counter/prefix)
//! - `Probe` (`ProbeService`: default `key` and `probeVersion`)
//! - `TelemetryIngestionKey` (`TelemetryIngestionKeyService`: default `secretKey`, `keyType`, `allowedOrigins`)
//! - `OnCallDutyPolicyScheduleLayer` (`OnCallDutyPolicyScheduleLayerService`: default `rotation`, `restrictionTimes`, append `order`)
//! - `OnCallDutyPolicyScheduleLayerUser`, `StatusPageGroup`, `StatusPageResource` (append `order` on create)
//! - `IncidentCustomField` (`IncidentCustomFieldService`: unique `variableKey` generation + immutability)
//! - `WorkspaceNotificationRule` (`WorkspaceNotificationRuleService`: default `updatesToPost` for On-Call rules)

use crate::js;
use crate::monitor_steps_identity::assign_monitor_steps_ids;
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, PgRow,
    UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

const LIMIT_PER_PROJECT: u32 = 10_000;
const CUSTOM_FIELD_KEY_MAX_LEN: usize = 64;

fn root_props() -> InteractionProps {
    InteractionProps::root()
}

fn project_id_of(data: &PgRow, props: &InteractionProps) -> Option<String> {
    data.get("projectId")
        .and_then(ou_db_pg::relation_id::read)
        .or_else(|| props.normalized_tenant_id())
}

fn is_missing_str(val: Option<&Value>) -> bool {
    match val {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.trim().is_empty(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .and_then(Value::as_str)
            .is_none_or(|s| s.trim().is_empty()),
        _ => false,
    }
}

fn extract_str(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        _ => None,
    }
}

// ============================================================================
// DomainHooks
// ============================================================================

/// Returns `true` for RFC 2606 / RFC 6761 reserved test domains (`Domain.isTestDomain`).
pub fn is_test_domain(domain: &str) -> bool {
    let d = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    if d.is_empty() {
        return false;
    }
    const RESERVED_TLDS: [&str; 4] = [".test", ".example", ".invalid", ".localhost"];
    if d == "localhost" || RESERVED_TLDS.iter().any(|tld| d.ends_with(tld)) {
        return true;
    }
    const RESERVED_SECOND_LEVEL: [&str; 3] = ["example.com", "example.net", "example.org"];
    RESERVED_SECOND_LEVEL
        .iter()
        .any(|reserved| d == *reserved || d.ends_with(&format!(".{reserved}")))
}

/// `Domain` hooks (`DomainService.onBeforeCreate`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DomainHooks;

#[async_trait]
impl ModelHooks for DomainHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(raw_domain) = extract_str(create_by.data.get("domain")) {
            let normalized = raw_domain.trim().trim_end_matches('.').to_ascii_lowercase();
            create_by
                .data
                .insert("domain".to_string(), Value::String(normalized.clone()));
            if !create_by.props.is_root
                && create_by.data.get("isVerified") == Some(&Value::Bool(true))
                && !is_test_domain(&normalized)
            {
                return Err(DbError::BadData(
                    "Domain cannot be verified during creation. Please verify the domain after creation. Please set isVerified to false.".to_string(),
                ));
            }
        } else if !create_by.props.is_root
            && create_by.data.get("isVerified") == Some(&Value::Bool(true))
        {
            return Err(DbError::BadData(
                "Domain cannot be verified during creation. Please verify the domain after creation. Please set isVerified to false.".to_string(),
            ));
        }

        let random_token = Uuid::new_v4().simple().to_string();
        let verification_text = format!("oneuptime-verification-{}", &random_token[..20]);
        create_by.data.insert(
            "domainVerificationText".to_string(),
            Value::String(verification_text),
        );

        Ok(OnCreate::new(create_by))
    }
}

// ============================================================================
// MonitorHooks
// ============================================================================

/// `Monitor` hooks (`MonitorService.onBeforeCreate` and `MonitorService.onBeforeUpdate`):
/// - Stamps the project's canonical operational `MonitorStatus` onto `currentMonitorStatusId`.
/// - Generates secret keys for `Server`, `Incoming Request`, and `Incoming Email` monitors.
/// - Assigns and preserves stable UUIDs and `defaultMonitorStatusId` inside `monitorSteps`.
#[derive(Debug, Clone, Copy, Default)]
pub struct MonitorHooks;

async fn find_default_operational_status_id(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<Option<String>, DbError> {
    let Some(status_table) = find_table("MonitorStatus") else {
        return Ok(None);
    };
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert("isOperationalState".to_string(), Value::Bool(true));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("priority".to_string(), Value::String("ASC".to_string()));
    sort.insert("createdAt".to_string(), Value::String("ASC".to_string()));
    let found = ctx
        .service
        .find_by(
            status_table,
            query,
            Some(&select),
            Some(&sort),
            0,
            1,
            &root_props(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .into_iter()
        .next()
        .and_then(|row| row.get("_id").and_then(ou_db_pg::relation_id::read)))
}

#[async_trait]
impl ModelHooks for MonitorHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(monitor_type) = extract_str(create_by.data.get("monitorType")) else {
            return Err(DbError::BadData(
                "Monitor type required to create monitor.".to_string(),
            ));
        };

        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "ProjectId required to create monitor.".to_string(),
            ));
        };

        if monitor_type == "Server" && is_missing_str(create_by.data.get("serverMonitorSecretKey"))
        {
            create_by.data.insert(
                "serverMonitorSecretKey".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }
        if monitor_type == "Incoming Request"
            && is_missing_str(create_by.data.get("incomingRequestSecretKey"))
        {
            create_by.data.insert(
                "incomingRequestSecretKey".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }
        if monitor_type == "Incoming Email"
            && is_missing_str(create_by.data.get("incomingEmailSecretKey"))
        {
            create_by.data.insert(
                "incomingEmailSecretKey".to_string(),
                Value::String(Uuid::new_v4().to_string()),
            );
        }

        let operational_status_id = find_default_operational_status_id(ctx, &project_id)
            .await?
            .ok_or_else(|| {
                DbError::BadData(
                    "This project has no monitor status marked as operational, so a new monitor has no status to start in. Add one under Monitors > Settings > Monitor Status, then create the monitor again.".to_string(),
                )
            })?;

        create_by.data.insert(
            "currentMonitorStatusId".to_string(),
            Value::String(operational_status_id.clone()),
        );
        create_by.data.remove("currentMonitorStatus");

        if let Some(steps) = create_by.data.get_mut("monitorSteps") {
            if !steps.is_null() {
                assign_monitor_steps_ids(steps, None, Some(&operational_status_id));
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let writes_steps = update_by
            .data
            .get("monitorSteps")
            .is_some_and(|v| !v.is_null());
        if writes_steps {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("projectId".to_string(), Value::Bool(true));
            select.insert("monitorSteps".to_string(), Value::Bool(true));
            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let stored_steps = if matched.len() == 1 {
                matched[0].get("monitorSteps").cloned()
            } else {
                None
            };
            let project_ids: HashSet<String> = matched
                .iter()
                .filter_map(|row| row.get("projectId").and_then(ou_db_pg::relation_id::read))
                .collect();
            let single_project_id = if project_ids.len() == 1 {
                project_ids.into_iter().next()
            } else if project_ids.is_empty() {
                update_by.props.normalized_tenant_id()
            } else {
                None
            };
            let fallback_status = match single_project_id.as_deref() {
                Some(pid) => find_default_operational_status_id(ctx, pid).await?,
                None => None,
            };
            if let Some(steps) = update_by.data.get_mut("monitorSteps") {
                assign_monitor_steps_ids(steps, stored_steps.as_ref(), fallback_status.as_deref());
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// ScheduledMaintenanceHooks
// ============================================================================

/// `ScheduledMaintenance` hooks (`ScheduledMaintenanceService.onBeforeCreate`):
/// - Stamps the project's scheduled state onto `currentScheduledMaintenanceStateId`.
/// - Atomically increments `Project.scheduledMaintenanceCounter` and populates
///   `scheduledMaintenanceNumber` and `scheduledMaintenanceNumberWithPrefix`.
/// - Sets `subscriberNotificationStatusOnEventScheduled = "Skipped"` when
///   `shouldStatusPageSubscribersBeNotifiedOnEventCreated` is explicitly `false`.
#[derive(Debug, Clone, Default)]
pub struct ScheduledMaintenanceHooks {
    postgres: Option<PgPool>,
}

impl ScheduledMaintenanceHooks {
    /// Builds `ScheduledMaintenanceHooks` backed by `postgres` for atomic counter increments.
    pub fn new(postgres: Option<PgPool>) -> Self {
        Self { postgres }
    }
}

fn format_number_with_prefix(prefix: Option<&str>, number: i64) -> String {
    match prefix.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => format!("{p}{number}"),
        None => format!("#{number}"),
    }
}

#[async_trait]
impl ModelHooks for ScheduledMaintenanceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "ProjectId required to create scheduled maintenance event.".to_string(),
            ));
        };

        let Some(state_table) = find_table("ScheduledMaintenanceState") else {
            return Err(DbError::Database(
                "No table is named ScheduledMaintenanceState.".to_string(),
            ));
        };

        let mut query = Map::new();
        query.insert("projectId".to_string(), Value::String(project_id.clone()));
        query.insert("isScheduledState".to_string(), Value::Bool(true));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let mut sort = Map::new();
        sort.insert("order".to_string(), Value::String("ASC".to_string()));
        sort.insert("createdAt".to_string(), Value::String("ASC".to_string()));
        let state_id = ctx
            .service
            .find_by(
                state_table,
                query,
                Some(&select),
                Some(&sort),
                0,
                1,
                &root_props(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
            .and_then(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
            .ok_or_else(|| {
                DbError::BadData(
                    "This project has no scheduled state, so a new maintenance event has no state to start in. See Scheduled Maintenance > Settings > Maintenance State.".to_string(),
                )
            })?;

        create_by.data.insert(
            "currentScheduledMaintenanceStateId".to_string(),
            Value::String(state_id),
        );
        create_by.data.remove("currentScheduledMaintenanceState");

        // Atomically take next scheduled maintenance number.
        let (counter, prefix) = if let (Some(pool), Ok(pid)) =
            (self.postgres.as_ref(), Uuid::parse_str(&project_id))
        {
            let row: Option<(i32, Option<String>)> = sqlx::query_as(
                r#"UPDATE "Project"
                   SET "scheduledMaintenanceCounter" = COALESCE("scheduledMaintenanceCounter", 0) + 1
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   RETURNING "scheduledMaintenanceCounter", "scheduledMaintenanceNumberPrefix""#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            match row {
                Some((c, p)) => (i64::from(c), p),
                None => (1, None),
            }
        } else {
            (1, None)
        };

        create_by
            .data
            .insert("scheduledMaintenanceNumber".to_string(), json!(counter));
        create_by.data.insert(
            "scheduledMaintenanceNumberWithPrefix".to_string(),
            Value::String(format_number_with_prefix(prefix.as_deref(), counter)),
        );

        if create_by
            .data
            .get("shouldStatusPageSubscribersBeNotifiedOnEventCreated")
            == Some(&Value::Bool(false))
        {
            create_by.data.insert(
                "subscriberNotificationStatusOnEventScheduled".to_string(),
                Value::String("Skipped".to_string()),
            );
        }

        Ok(OnCreate::new(create_by))
    }
}

// ============================================================================
// ProbeHooks
// ============================================================================

/// `Probe` hooks (`ProbeService.onBeforeCreate`): defaults `key` to a fresh UUID
/// and `probeVersion` to `"1.0.0"` when omitted.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProbeHooks;

#[async_trait]
impl ModelHooks for ProbeHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("key")) {
            create_by
                .data
                .insert("key".to_string(), Value::String(Uuid::new_v4().to_string()));
        }
        if is_missing_str(create_by.data.get("probeVersion")) {
            create_by.data.insert(
                "probeVersion".to_string(),
                Value::String("1.0.0".to_string()),
            );
        }
        Ok(OnCreate::new(create_by))
    }
}

// ============================================================================
// TelemetryIngestionKeyHooks
// ============================================================================

/// `TelemetryIngestionKey` hooks (`TelemetryIngestionKeyService.onBeforeCreate`):
/// defaults `secretKey`, `keyType`, and `allowedOrigins`, and requires at least
/// one allowed origin for `Browser` keys.
#[derive(Debug, Clone, Copy, Default)]
pub struct TelemetryIngestionKeyHooks;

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

        let key_type =
            extract_str(create_by.data.get("keyType")).unwrap_or_else(|| "Server".to_string());
        if key_type != "Server" && key_type != "Browser" {
            return Err(DbError::BadData(format!(
                "Invalid ingestion key type \"{key_type}\". Allowed values are Server and Browser."
            )));
        }
        create_by
            .data
            .insert("keyType".to_string(), Value::String(key_type.clone()));

        let allowed_origins = match create_by.data.get("allowedOrigins") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => arr.clone(),
            Some(_) => {
                return Err(DbError::BadData(
                    "allowedOrigins must be an array of origin strings.".to_string(),
                ));
            }
        };

        if key_type == "Browser" && allowed_origins.is_empty() {
            return Err(DbError::BadData(
                "A Browser ingestion key must list at least one allowed origin. A key that is published in a web page can be copied by anyone who views the source, so the origins it may be used from are the only thing that makes it safe to publish.".to_string(),
            ));
        }

        create_by
            .data
            .insert("allowedOrigins".to_string(), Value::Array(allowed_origins));

        Ok(OnCreate::new(create_by))
    }
}

// ============================================================================
// Numbered-list append order hooks + OnCallDutyPolicyScheduleLayer defaults
// ============================================================================

async fn next_append_order(
    ctx: HookContext<'_>,
    scope_query: Map<String, Value>,
) -> Result<i64, DbError> {
    let mut query = scope_query;
    query.insert("order".to_string(), json!({ "_type": "NotNull" }));
    let mut select = Map::new();
    select.insert("order".to_string(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("order".to_string(), Value::String("DESC".to_string()));
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            Some(&sort),
            0,
            1,
            &root_props(),
            false,
        )
        .await?;
    let max_order = found
        .rows
        .first()
        .and_then(|row| row.get("order"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0);
    Ok(max_order.saturating_add(1).max(1))
}

fn order_is_unset(data: &PgRow) -> bool {
    match data.get("order") {
        None | Some(Value::Null) => true,
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v <= 0),
        Some(v) => js::is_falsy(Some(v)),
    }
}

/// `OnCallDutyPolicyScheduleLayer` hooks: defaults `rotation` (weekly),
/// `restrictionTimes` (none), and append `order` when omitted.
#[derive(Debug, Clone, Copy, Default)]
pub struct OnCallDutyPolicyScheduleLayerHooks;

#[async_trait]
impl ModelHooks for OnCallDutyPolicyScheduleLayerHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(schedule_id) = create_by
            .data
            .get("onCallDutyPolicyScheduleId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                create_by
                    .data
                    .get("onCallDutyPolicySchedule")
                    .and_then(ou_db_pg::relation_id::read)
            })
        else {
            return Err(DbError::BadData(
                "onCallDutyPolicyScheduleId is required".to_string(),
            ));
        };
        create_by.data.insert(
            "onCallDutyPolicyScheduleId".to_string(),
            Value::String(schedule_id.clone()),
        );

        if create_by.data.get("rotation").is_none_or(Value::is_null) {
            create_by.data.insert(
                "rotation".to_string(),
                json!({
                    "_type": "Recurring",
                    "value": {
                        "intervalType": "Week",
                        "intervalCount": {
                            "_type": "PositiveNumber",
                            "value": 1
                        }
                    }
                }),
            );
        }

        if create_by
            .data
            .get("restrictionTimes")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "restrictionTimes".to_string(),
                json!({
                    "_type": "RestrictionTimes",
                    "value": {
                        "restrictionType": "None",
                        "dayRestrictionTimes": null,
                        "weeklyRestrictionTimes": []
                    }
                }),
            );
        }

        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            scope.insert(
                "onCallDutyPolicyScheduleId".to_string(),
                Value::String(schedule_id),
            );
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }
}

/// Generic append-order hook for numbered list tables whose `"order"` column is
/// NOT NULL in Postgres (`StatusPageGroup`, `StatusPageResource`,
/// `OnCallDutyPolicyScheduleLayerUser`).
#[derive(Debug, Clone, Copy)]
pub struct NumberedListAppendHooks {
    scope_columns: &'static [&'static str],
}

impl NumberedListAppendHooks {
    /// Creates an append-order hook scoped by `scope_columns`.
    pub const fn new(scope_columns: &'static [&'static str]) -> Self {
        Self { scope_columns }
    }
}

#[async_trait]
impl ModelHooks for NumberedListAppendHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            for &col in self.scope_columns {
                if let Some(id) = create_by
                    .data
                    .get(col)
                    .and_then(ou_db_pg::relation_id::read)
                {
                    scope.insert(col.to_string(), Value::String(id));
                }
            }
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }
        Ok(OnCreate::new(create_by))
    }
}

// ============================================================================
// IncidentCustomFieldHooks
// ============================================================================

/// Converts a custom field's display name into its base template `variableKey`
/// matching `CustomFieldVariableKey.makeKeyFromName` (`snake_case`, ASCII
/// lowercase alphanumeric runs joined by single `_`, max 64 chars, fallback `"field"`).
pub fn make_custom_field_variable_key(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_');
    let truncated = if trimmed.len() > CUSTOM_FIELD_KEY_MAX_LEN {
        trimmed[..CUSTOM_FIELD_KEY_MAX_LEN].trim_end_matches('_')
    } else {
        trimmed
    };
    if truncated.is_empty() {
        "field".to_string()
    } else {
        truncated.to_string()
    }
}

/// Deduplicates `base` against `existing` using `_2`, `_3`, ... suffixes within
/// `CUSTOM_FIELD_KEY_MAX_LEN` (`makeUniqueKey`).
pub fn make_unique_variable_key(base: &str, existing: &HashSet<String>) -> String {
    if !existing.contains(base) {
        return base.to_string();
    }
    let mut suffix: usize = 2;
    loop {
        let suffix_str = format!("_{suffix}");
        let max_base = CUSTOM_FIELD_KEY_MAX_LEN.saturating_sub(suffix_str.len());
        let stem = if base.len() > max_base {
            base[..max_base].trim_end_matches('_')
        } else {
            base
        };
        let stem = if stem.is_empty() { "field" } else { stem };
        let candidate = format!("{stem}{suffix_str}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// `IncidentCustomField` hooks (`IncidentCustomFieldService`): generates a unique
/// `variableKey` on create and keeps it immutable on update.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncidentCustomFieldHooks;

#[async_trait]
impl ModelHooks for IncidentCustomFieldHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = extract_str(create_by.data.get("name")).unwrap_or_default();
        let base = make_custom_field_variable_key(&name);

        let mut existing: HashSet<String> = HashSet::new();
        if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
            let mut q = Map::new();
            q.insert("projectId".to_string(), Value::String(pid));
            let mut select = Map::new();
            select.insert("variableKey".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_by(
                    ctx.table,
                    q,
                    Some(&select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_props(),
                    false,
                )
                .await?
                .rows;
            for row in rows {
                if let Some(k) = row.get("variableKey").and_then(Value::as_str) {
                    if !k.is_empty() {
                        existing.insert(k.to_string());
                    }
                }
            }
        }

        let key = make_unique_variable_key(&base, &existing);
        create_by
            .data
            .insert("variableKey".to_string(), Value::String(key));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Template variable keys never change after create; drop silently so
        // full-record saves do not fail (matching `IncidentCustomFieldService`).
        update_by.data.remove("variableKey");
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// WorkspaceNotificationRuleHooks
// ============================================================================

/// Default updates posted for new On-Call Duty Policy workspace notification rules
/// (`NotificationRuleUpdates.withNewRuleUpdates`, #7971).
const DEFAULT_ON_CALL_UPDATES_TO_POST: [&str; 2] = ["OnCallNow", "NobodyOnCall"];

/// `WorkspaceNotificationRule` hooks (`WorkspaceNotificationRuleService`):
/// - On create: defaults `notificationRule.updatesToPost` to
///   `["OnCallNow", "NobodyOnCall"]` for `"On-Call Duty Policy"` rules when the
///   key is absent (preserving explicit `null` and explicit lists).
/// - On update: preserves a single rule's stored `notificationRule.updatesToPost`
///   when the updated `notificationRule` omits that key.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceNotificationRuleHooks;

#[async_trait]
impl ModelHooks for WorkspaceNotificationRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_on_call_rule =
            extract_str(create_by.data.get("eventType")).as_deref() == Some("On-Call Duty Policy");
        if is_on_call_rule {
            if let Some(Value::Object(rule_obj)) = create_by.data.get_mut("notificationRule") {
                if !rule_obj.contains_key("updatesToPost") {
                    rule_obj.insert(
                        "updatesToPost".to_string(),
                        json!(DEFAULT_ON_CALL_UPDATES_TO_POST),
                    );
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let omits_updates_to_post = update_by
            .data
            .get("notificationRule")
            .and_then(Value::as_object)
            .is_some_and(|rule| !rule.contains_key("updatesToPost"));

        if omits_updates_to_post {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("eventType".to_string(), Value::Bool(true));
            select.insert("notificationRule".to_string(), Value::Bool(true));
            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if matched.len() == 1 {
                if let Some(stored_updates) = matched[0]
                    .get("notificationRule")
                    .and_then(Value::as_object)
                    .and_then(|obj| obj.get("updatesToPost"))
                    .cloned()
                {
                    if let Some(Value::Object(rule_obj)) =
                        update_by.data.get_mut("notificationRule")
                    {
                        rule_obj.insert("updatesToPost".to_string(), stored_updates);
                    }
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_domain_detection_matches_rfc_reserved_names() {
        assert!(is_test_domain("acme.test"));
        assert!(is_test_domain("sub.example.com"));
        assert!(is_test_domain("example.org."));
        assert!(is_test_domain("foo.localhost"));
        assert!(!is_test_domain("oneuptime.com"));
        assert!(!is_test_domain("notexample.com"));
    }

    #[test]
    fn custom_field_variable_key_generation_and_deduplication() {
        assert_eq!(
            make_custom_field_variable_key("Terraform E2E Incident Field"),
            "terraform_e2e_incident_field"
        );
        assert_eq!(
            make_custom_field_variable_key("  ---Expected / Resolution!  "),
            "expected_resolution"
        );
        assert_eq!(make_custom_field_variable_key("!!!"), "field");

        let mut existing = HashSet::new();
        existing.insert("severity_note".to_string());
        existing.insert("severity_note_2".to_string());
        assert_eq!(
            make_unique_variable_key("severity_note", &existing),
            "severity_note_3"
        );
    }

    #[test]
    fn format_number_with_prefix_handles_custom_and_default_prefixes() {
        assert_eq!(format_number_with_prefix(None, 7), "#7");
        assert_eq!(format_number_with_prefix(Some("  "), 7), "#7");
        assert_eq!(format_number_with_prefix(Some("MAINT-"), 7), "MAINT-7");
    }
}
