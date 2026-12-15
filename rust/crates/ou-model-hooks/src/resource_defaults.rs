//! Model hooks implementing server-side defaults, generated fields, and
//! invariants matching Node's `DatabaseService` subclasses for:
//!
//! - `Domain` (`DomainService`)
//! - `Monitor` (`MonitorService`: default operational status, secret keys, `monitorSteps` IDs, probe attachment)
//! - `ScheduledMaintenance` (`ScheduledMaintenanceService`: scheduled state, atomic counter/prefix, initial timeline row)
//! - `ServiceLevelObjective` (`ServiceLevelObjectiveService`: downtime statuses, numeric coercion, `nextEvaluationAt`, 3 recommended burn-rate rules)
//! - `MonitorSecret` (`MonitorSecretService`: `monitorAccess` validation and unused list clearing)
//! - `Probe` (`ProbeService`: default `key` and `probeVersion`)
//! - `TelemetryIngestionKey` (`TelemetryIngestionKeyService`: default `secretKey`, `keyType`, `allowedOrigins`, update guards)
//! - `OnCallDutyPolicyScheduleLayer` (`OnCallDutyPolicyScheduleLayerService`: default `rotation`, `restrictionTimes`, append `order`)
//! - `OnCallDutyPolicyScheduleLayerUser`, `StatusPageGroup`, `StatusPageResource` (append `order` on create)
//! - `IncidentCustomField` (`IncidentCustomFieldService`: unique `variableKey` generation + immutability)
//! - `WorkspaceNotificationRule` (`WorkspaceNotificationRuleService`: default `updatesToPost` for On-Call rules)

use crate::js;
use crate::monitor_probe::is_probable_monitor;
use crate::monitor_steps_identity::assign_monitor_steps_ids;
use crate::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use crate::service_references::check_create_for_table;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    resolve_reference_ids, validate_references_belong_to_project, CarryForward, CreateBy, DbError,
    DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow,
    ProjectScopedReference, UpdateBy,
};
use serde_json::{json, Map, Number, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

const LIMIT_PER_PROJECT: u32 = 10_000;
const CUSTOM_FIELD_KEY_MAX_LEN: usize = 64;

fn root_props() -> InteractionProps {
    InteractionProps::root()
}

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn parse_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = match value? {
        Value::String(s) => s.as_str(),
        Value::Object(obj)
            if matches!(
                obj.get("_type").and_then(Value::as_str),
                Some("Date" | "DateTime")
            ) =>
        {
            obj.get("value")?.as_str()?
        }
        _ => return None,
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|fmt| NaiveDateTime::parse_from_str(trimmed, fmt).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(trimmed, "%Y-%m-%d")
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
    })
    .map(|dt| dt.and_utc())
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

/// Extracts explicit probe IDs from `create_by.misc_data_props["probes"]`
/// (`MonitorService.getSelectedProbeIdsFromMiscDataProps`).
///
/// Returns `None` when `"probes"` is absent or not a JSON array (fall back to
/// project/global defaults), and `Some(vec)` (including `Some(vec![])`) when an
/// explicit selection array was passed.
pub fn selected_probe_ids_from_misc_data(
    misc_data_props: &Map<String, Value>,
) -> Option<Vec<String>> {
    let Value::Array(raw_ids) = misc_data_props.get("probes")? else {
        return None;
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw_ids {
        let extracted = ou_db_pg::relation_id::read(item).or_else(|| {
            item.as_object()
                .and_then(|obj| obj.get("value"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
        });
        let Some(id) = extracted else {
            continue;
        };
        let trimmed = id.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_ascii_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    Some(out)
}

/// Returns `true` for a global probe that is disconnected (`"disconnected"` in
/// Postgres, matching `ProbeConnectionStatus.Disconnected`) and whose `lastAlive`
/// is older than 24 hours (`MonitorProbeSelectionUtil.isGoneGlobalProbe`).
pub fn is_gone_global_probe(row: &PgRow, now: DateTime<Utc>) -> bool {
    if !row
        .get("connectionStatus")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("disconnected"))
    {
        return false;
    }
    let Some(last_alive) = parse_timestamp(row.get("lastAlive")) else {
        return false;
    };
    now.signed_duration_since(last_alive) > ChronoDuration::hours(24)
}

async fn resolve_probe_ids_for_new_monitor(
    ctx: HookContext<'_>,
    project_id: &str,
    selected_probe_ids: Option<Vec<String>>,
) -> Result<Vec<String>, DbError> {
    let Some(probe_table) = find_table("Probe") else {
        return Ok(Vec::new());
    };
    let no_hooks = root_no_hooks();

    if let Some(selected) = selected_probe_ids {
        if selected.is_empty() {
            return Ok(Vec::new());
        }
        let valid_uuids: Vec<String> = selected
            .iter()
            .filter(|id| Uuid::parse_str(id).is_ok())
            .cloned()
            .collect();
        if valid_uuids.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": valid_uuids }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("isGlobalProbe".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));

        let rows = ctx
            .service
            .find_by(
                probe_table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &no_hooks,
                false,
            )
            .await?
            .rows;

        let mut allowed = HashSet::new();
        for row in rows {
            let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) else {
                continue;
            };
            let is_global = row
                .get("isGlobalProbe")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let same_project = row
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
                .is_some_and(|pid| pid.eq_ignore_ascii_case(project_id));
            if is_global || same_project {
                allowed.insert(id.to_ascii_lowercase());
            }
        }

        return Ok(selected
            .into_iter()
            .filter(|id| allowed.contains(&id.to_ascii_lowercase()))
            .collect());
    }

    let skip_global = if let Some(project_table) = find_table("Project") {
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(project_id.to_string()));
        let mut psel = Map::new();
        psel.insert("_id".to_string(), Value::Bool(true));
        psel.insert(
            "doNotAddGlobalProbesByDefaultOnNewMonitors".to_string(),
            Value::Bool(true),
        );
        ctx.service
            .find_by(project_table, pq, Some(&psel), None, 0, 1, &no_hooks, false)
            .await?
            .rows
            .first()
            .and_then(|row| row.get("doNotAddGlobalProbesByDefaultOnNewMonitors"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    } else {
        false
    };

    let mut probe_ids = Vec::new();
    let mut seen = HashSet::new();

    if !skip_global {
        let mut gq = Map::new();
        gq.insert("isGlobalProbe".to_string(), Value::Bool(true));
        gq.insert(
            "shouldAutoEnableProbeOnNewMonitors".to_string(),
            Value::Bool(true),
        );
        let mut gsel = Map::new();
        gsel.insert("_id".to_string(), Value::Bool(true));
        gsel.insert("connectionStatus".to_string(), Value::Bool(true));
        gsel.insert("lastAlive".to_string(), Value::Bool(true));

        let global_rows = ctx
            .service
            .find_by(
                probe_table,
                gq,
                Some(&gsel),
                None,
                0,
                LIMIT_PER_PROJECT,
                &no_hooks,
                false,
            )
            .await?
            .rows;
        let now = Utc::now();
        for row in global_rows {
            if is_gone_global_probe(&row, now) {
                continue;
            }
            if let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
                if seen.insert(id.to_ascii_lowercase()) {
                    probe_ids.push(id);
                }
            }
        }
    }

    let mut pq = Map::new();
    pq.insert("isGlobalProbe".to_string(), Value::Bool(false));
    pq.insert(
        "shouldAutoEnableProbeOnNewMonitors".to_string(),
        Value::Bool(true),
    );
    pq.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut psel = Map::new();
    psel.insert("_id".to_string(), Value::Bool(true));

    let project_rows = ctx
        .service
        .find_by(
            probe_table,
            pq,
            Some(&psel),
            None,
            0,
            LIMIT_PER_PROJECT,
            &no_hooks,
            false,
        )
        .await?
        .rows;
    for row in project_rows {
        if let Some(id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
            if seen.insert(id.to_ascii_lowercase()) {
                probe_ids.push(id);
            }
        }
    }

    Ok(probe_ids)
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

        // Manual monitors are measured immediately upon creation (`MonitorFirstMeasured`).
        if monitor_type == "Manual"
            && create_by
                .data
                .get("firstMeasuredAt")
                .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "firstMeasuredAt".to_string(),
                Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }

        check_owners_picked_on_create(
            ctx,
            MONITOR_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(project_id) = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id())
        else {
            return Ok(created);
        };
        let Some(monitor_id) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };

        // 1. Attach picked or default auto-enabled probes for probable monitors.
        if let Some(monitor_type) = extract_str(created.get("monitorType")) {
            if is_probable_monitor(&monitor_type) {
                if let Some(monitor_probe_table) = find_table("MonitorProbe") {
                    let selected =
                        selected_probe_ids_from_misc_data(&on_create.create_by.misc_data_props);
                    match resolve_probe_ids_for_new_monitor(ctx, &project_id, selected).await {
                        Ok(probe_ids) => {
                            for probe_id in probe_ids {
                                let mut mp_data = PgRow::new();
                                mp_data.insert(
                                    "projectId".to_string(),
                                    Value::String(project_id.clone()),
                                );
                                mp_data.insert(
                                    "monitorId".to_string(),
                                    Value::String(monitor_id.clone()),
                                );
                                mp_data
                                    .insert("probeId".to_string(), Value::String(probe_id.clone()));
                                mp_data.insert("isEnabled".to_string(), Value::Bool(true));

                                let mut mp_create = CreateBy::new(mp_data, root_props());
                                mp_create
                                    .misc_data_props
                                    .insert("createdWithItsMonitor".to_string(), Value::Bool(true));

                                if let Err(err) = ctx
                                    .service
                                    .create_with(monitor_probe_table, mp_create)
                                    .await
                                {
                                    tracing::error!(
                                        project_id = %project_id,
                                        monitor_id = %monitor_id,
                                        probe_id = %probe_id,
                                        error = %err,
                                        "Failed to attach probe in MonitorHooks::on_create_success"
                                    );
                                }
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                monitor_id = %monitor_id,
                                error = %err,
                                "Add probes failed in MonitorHooks::on_create_success"
                            );
                        }
                    }
                }
            }
        }

        // 2. Write the initial MonitorStatusTimeline row matching Node's MonitorService.onCreateSuccess.
        if let Some(status_id) = created
            .get("currentMonitorStatusId")
            .and_then(ou_db_pg::relation_id::read)
        {
            if let Some(timeline_table) = find_table("MonitorStatusTimeline") {
                let starts_at = parse_timestamp(created.get("createdAt"))
                    .unwrap_or_else(Utc::now)
                    .to_rfc3339_opts(SecondsFormat::Millis, true);
                let mut tl_data = PgRow::new();
                tl_data.insert("projectId".to_string(), Value::String(project_id.clone()));
                tl_data.insert("monitorId".to_string(), Value::String(monitor_id.clone()));
                tl_data.insert("monitorStatusId".to_string(), Value::String(status_id));
                tl_data.insert("startsAt".to_string(), Value::String(starts_at));
                tl_data.insert("isOwnerNotified".to_string(), Value::Bool(true));
                tl_data.insert(
                    "rootCause".to_string(),
                    Value::String(
                        "This status was created when the monitor was created.".to_string(),
                    ),
                );
                if let Some(user_id) = on_create.create_by.props.user_id.clone().or_else(|| {
                    created
                        .get("createdByUserId")
                        .and_then(ou_db_pg::relation_id::read)
                }) {
                    tl_data.insert("createdByUserId".to_string(), Value::String(user_id));
                }
                if let Err(err) = ctx
                    .service
                    .create_with(timeline_table, CreateBy::new(tl_data, root_no_hooks()))
                    .await
                {
                    tracing::error!(
                        project_id = %project_id,
                        monitor_id = %monitor_id,
                        error = %err,
                        "Initial MonitorStatusTimeline insert failed in MonitorHooks::on_create_success"
                    );
                }
            }
        }

        // 3. Attach owners picked on the create form (`miscDataProps.ownerUsers` / `ownerTeams`).
        attach_picked_owners(
            ctx,
            &project_id,
            &monitor_id,
            MONITOR_OWNER_PICKS,
            &on_create.create_by.misc_data_props,
        )
        .await;

        Ok(created)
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

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(timeline_table) = find_table("ScheduledMaintenanceStateTimeline") else {
            return Ok(created);
        };
        let Some(project_id) = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id())
        else {
            return Ok(created);
        };
        let Some(sm_id) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };
        let Some(state_id) = created
            .get("currentScheduledMaintenanceStateId")
            .and_then(ou_db_pg::relation_id::read)
        else {
            return Ok(created);
        };

        let notify =
            !js::is_falsy(created.get("shouldStatusPageSubscribersBeNotifiedOnEventCreated"));
        let status = if notify { "Success" } else { "Pending" };

        let mut timeline_data = PgRow::new();
        timeline_data.insert("projectId".to_string(), Value::String(project_id.clone()));
        timeline_data.insert(
            "scheduledMaintenanceId".to_string(),
            Value::String(sm_id.clone()),
        );
        timeline_data.insert(
            "scheduledMaintenanceStateId".to_string(),
            Value::String(state_id),
        );
        timeline_data.insert("isOwnerNotified".to_string(), Value::Bool(true));
        timeline_data.insert(
            "shouldStatusPageSubscribersBeNotified".to_string(),
            Value::Bool(notify),
        );
        timeline_data.insert(
            "subscriberNotificationStatus".to_string(),
            Value::String(status.to_string()),
        );
        timeline_data.insert(
            "startsAt".to_string(),
            Value::String(Utc::now().to_rfc3339()),
        );

        if let Err(err) = ctx
            .service
            .create(timeline_table, timeline_data, &root_props(), Vec::new())
            .await
        {
            tracing::error!(
                project_id = %project_id,
                scheduled_maintenance_id = %sm_id,
                error = %err,
                "Create scheduled maintenance state timeline failed in ScheduledMaintenanceHooks::on_create_success"
            );
        }

        Ok(created)
    }
}

// ============================================================================
// ServiceLevelObjectiveHooks
// ============================================================================

const SLO_MAX_LATENCY_THRESHOLD_IN_MILLISECONDS: i64 = 3_600_000;
const SLO_LATENCY_THRESHOLD_ERROR_MESSAGE: &str =
    "The latency threshold must be a whole number of milliseconds from 1 to 3600000 (one hour).";
const SLO_LATENCY_THRESHOLD_REQUIRED_ERROR_MESSAGE: &str = "A Request Latency SLO needs a latency threshold: the milliseconds within which a request counts as good. Set latencyThresholdInMilliseconds, such as 300.";

#[derive(Debug, Clone, Default)]
struct SloCreateCarry {
    on_call_duty_policy_ids: Vec<String>,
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

fn normalize_slo_numeric_input(value: &Value) -> Option<f64> {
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

fn normalize_slo_integer(value: &Value) -> Option<i64> {
    let n = normalize_slo_numeric_input(value)?;
    (n.fract() == 0.0 && n.abs() < 9e15).then_some(n as i64)
}

fn validate_slo_target_percentage(value: Option<&Value>) -> Result<Value, DbError> {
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

fn validate_slo_window_days(value: &Value) -> Result<i64, DbError> {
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

fn validate_slo_at_risk_threshold(value: &Value) -> Result<i64, DbError> {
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

fn validate_slo_latency_threshold(value: &Value) -> Result<i64, DbError> {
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

fn dedupe_reference_ids(raw: Option<&Value>) -> Vec<String> {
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
///   `ServiceLevelObjectiveBurnRateRule` rows (`Fast burn`, `Slow burn`, `Slow leak`).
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
                        &root_no_hooks(),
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
        _ctx: HookContext<'_>,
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
                .update_one_by_id(ctx.table, slo_uuid, patch, None, &root_no_hooks())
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
                    &root_no_hooks(),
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

            if let Err(err) = ctx
                .service
                .create(rule_table, rule_data, &root_props(), Vec::new())
                .await
            {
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

const DEFAULT_MONITOR_SECRET_ACCESS: &str = "Specific Monitors";
const INVALID_MONITOR_ACCESS_MESSAGE: &str =
    "Monitor access must be one of: All Monitors, Specific Monitors, Monitors With Labels.";

fn read_monitor_access(value: &Value) -> Result<&'static str, DbError> {
    match value.as_str() {
        Some("All Monitors") => Ok("All Monitors"),
        Some("Specific Monitors") => Ok("Specific Monitors"),
        Some("Monitors With Labels") => Ok("Monitors With Labels"),
        _ => Err(DbError::BadData(INVALID_MONITOR_ACCESS_MESSAGE.to_string())),
    }
}

fn unused_lists_for_monitor_access(access: &str) -> &'static [&'static str] {
    match access {
        "All Monitors" => &["monitors", "labels"],
        "Specific Monitors" => &["labels"],
        "Monitors With Labels" => &["monitors"],
        _ => &[],
    }
}

fn apply_monitor_access_create(data: &mut PgRow) -> Result<(), DbError> {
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

fn apply_monitor_access_update(data: &mut PgRow) -> Result<(), DbError> {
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

const TELEMETRY_KEY_MAX_REQUESTS_PER_MINUTE_LIMIT: i64 = 2_147_483_647;
const TELEMETRY_KEY_MAX_PINNED_SERVICE_NAME_LEN: usize = 100;
const MOBILE_APP_IDENTIFIER_MAX_LEN: usize = 255;

fn resolve_ingestion_key_type_for_create(value: Option<&Value>) -> Result<&'static str, DbError> {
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

fn validate_mobile_app_identifier(identifier: &str) -> Result<(), String> {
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

fn validate_allowed_origins(value: Option<&Value>) -> Result<Vec<String>, DbError> {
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

fn validate_pinned_service_name(value: Option<&Value>) -> Result<Option<String>, DbError> {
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

fn validate_requests_per_minute_limit(value: Option<&Value>) -> Result<Option<i64>, DbError> {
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

fn validate_expires_at(value: Option<&Value>) -> Result<Option<String>, DbError> {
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

/// `TelemetryIngestionKey` hooks (`TelemetryIngestionKeyService`):
/// - On create: defaults `secretKey`, `keyType` (`Server`, `Browser`, `Mobile`), validates
///   `allowedOrigins`, `pinnedServiceName`, `requestsPerMinuteLimit`, and `expiresAt`, and
///   enforces Browser origin and Mobile pin invariants.
/// - On update: forbids `keyType` changes, validates `allowedOrigins` (forbidding emptying a
///   `Browser` key's list), trims/nulls `pinnedServiceName` (forbidding unpinning `Mobile` keys),
///   and coerces/validates `requestsPerMinuteLimit` and `expiresAt`.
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

        Ok(OnUpdate::new(update_by))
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

// ============================================================================
// CustomDomainHooks (StatusPageDomain, DashboardDomain, FormDomain)
// ============================================================================

/// Kind of custom domain table backed by [`CustomDomainHooks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomDomainTableKind {
    StatusPage,
    Dashboard,
    Form,
}

impl CustomDomainTableKind {
    fn example_subdomain(self) -> &'static str {
        match self {
            Self::StatusPage => "status",
            Self::Dashboard => "dashboard",
            Self::Form => "report",
        }
    }

    fn conflict_tables(self) -> &'static [&'static str] {
        match self {
            Self::StatusPage => &["DashboardDomain", "FormDomain"],
            Self::Dashboard => &["StatusPageDomain", "FormDomain"],
            Self::Form => &["StatusPageDomain", "DashboardDomain", "FormDomain"],
        }
    }
}

/// Validates a plain DNS subdomain label chain (labels 1..=63 ASCII `[a-z0-9-]`,
/// no leading/trailing `-`, total length <= 253).
pub fn is_valid_dns_subdomain(subdomain: &str) -> bool {
    if subdomain.is_empty() || subdomain.len() > 253 {
        return false;
    }
    subdomain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Normalizes and validates a submitted subdomain matching Node's
/// `StatusPageDomainService.normalizeAndValidateSubdomain` /
/// `DashboardDomainService` / `FormDomainService`.
pub fn normalize_and_validate_subdomain(
    raw: Option<&str>,
    kind: CustomDomainTableKind,
) -> Result<String, DbError> {
    let normalized = raw.unwrap_or("").trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized == "@" {
        return Ok(String::new());
    }
    if !is_valid_dns_subdomain(&normalized) {
        return Err(DbError::BadData(format!(
            "Subdomain {normalized} is not valid. Use a plain subdomain such as \"{}\" — schemes, ports, paths and \"/\" are not allowed.",
            kind.example_subdomain()
        )));
    }
    Ok(normalized)
}

/// Shared custom-domain hooks for `StatusPageDomain`, `DashboardDomain`, and
/// `FormDomain`: verifies the parent `Domain` is verified, normalizes/validates
/// `subdomain`, computes `fullDomain`, enforces cross-kind uniqueness
/// (`CustomDomainConflicts`), generates `cnameVerificationToken`, and resets
/// SSL ordering flags on create.
#[derive(Debug, Clone, Copy)]
pub struct CustomDomainHooks {
    kind: CustomDomainTableKind,
}

impl CustomDomainHooks {
    pub const fn new(kind: CustomDomainTableKind) -> Self {
        Self { kind }
    }
}

#[async_trait]
impl ModelHooks for CustomDomainHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let domain_id = create_by
            .data
            .get("domainId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                create_by
                    .data
                    .get("domain")
                    .and_then(ou_db_pg::relation_id::read)
            })
            .ok_or_else(|| DbError::BadData("Please select a valid domain.".to_string()))?;

        let domain_table = find_table("Domain")
            .ok_or_else(|| DbError::Database("Domain table metadata missing.".to_string()))?;
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(domain_id.clone()));
        let mut select = Map::new();
        select.insert("domain".to_string(), Value::Bool(true));
        select.insert("isVerified".to_string(), Value::Bool(true));

        let domain_row = ctx
            .service
            .find_by(
                domain_table,
                q,
                Some(&select),
                None,
                0,
                1,
                &root_props(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next();

        let Some(domain_row) = domain_row else {
            return Err(DbError::BadData(
                "This domain is not verified. Please verify it in Project Settings > Advanced > Domains."
                    .to_string(),
            ));
        };
        let is_verified = domain_row
            .get("isVerified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_verified {
            return Err(DbError::BadData(
                "This domain is not verified. Please verify it in Project Settings > Advanced > Domains."
                    .to_string(),
            ));
        }

        let base_domain = extract_str(domain_row.get("domain"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if base_domain.is_empty() {
            return Err(DbError::BadData(
                "Please select a valid domain.".to_string(),
            ));
        }

        let raw_subdomain = extract_str(create_by.data.get("subdomain"));
        let normalized_subdomain =
            normalize_and_validate_subdomain(raw_subdomain.as_deref(), self.kind)?;
        let full_domain = if normalized_subdomain.is_empty() {
            base_domain
        } else {
            format!("{normalized_subdomain}.{base_domain}")
        };

        // Cross-kind uniqueness (`CustomDomainConflicts.assertNameIsFree`).
        for &other_name in self.kind.conflict_tables() {
            if let Some(other_table) = find_table(other_name) {
                let mut cq = Map::new();
                cq.insert("fullDomain".to_string(), Value::String(full_domain.clone()));
                let mut csel = Map::new();
                csel.insert("_id".to_string(), Value::Bool(true));
                if !ctx
                    .service
                    .find_by(
                        other_table,
                        cq,
                        Some(&csel),
                        None,
                        0,
                        1,
                        &root_props(),
                        false,
                    )
                    .await?
                    .rows
                    .is_empty()
                {
                    return Err(DbError::BadData(format!(
                        "{full_domain} is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove {full_domain} where it is used first."
                    )));
                }
            }
        }

        create_by
            .data
            .insert("domainId".to_string(), Value::String(domain_id));
        create_by
            .data
            .insert("subdomain".to_string(), Value::String(normalized_subdomain));
        create_by
            .data
            .insert("fullDomain".to_string(), Value::String(full_domain));
        create_by.data.insert(
            "cnameVerificationToken".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
        create_by
            .data
            .insert("isSslOrdered".to_string(), Value::Bool(false));
        create_by
            .data
            .insert("isSslProvisioned".to_string(), Value::Bool(false));
        create_by.data.remove("certificateReissueRequestedAt");

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("subdomain") {
            if self.kind == CustomDomainTableKind::Form {
                return Err(DbError::BadData(
                    "A form domain's subdomain cannot be changed. Add the domain you want, then delete this one."
                        .to_string(),
                ));
            }
            let raw_subdomain = extract_str(update_by.data.get("subdomain"));
            let normalized = normalize_and_validate_subdomain(raw_subdomain.as_deref(), self.kind)?;
            update_by
                .data
                .insert("subdomain".to_string(), Value::String(normalized));
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// CustomRoleHooks (WorkflowsOfDeletedRoles on delete)
// ============================================================================

const WORKFLOWS_RUN_AS_INSTEAD_KEY: &str = "workflowsRunAs";
const WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY: &str = "workflowsRunAsCustomRoleId";

const MONITOR_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "MonitorOwnerUser",
    owner_team_table: "MonitorOwnerTeam",
    record_column: "monitorId",
};

const STATUS_PAGE_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "StatusPageOwnerUser",
    owner_team_table: "StatusPageOwnerTeam",
    record_column: "statusPageId",
};

const ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY: &str = "addRecommendedBarColorRules";
const RECOMMENDED_STATUS_PAGE_BAR_COLOR_RULES: &[(f64, &str)] = &[
    (100.0, "#22c55e"),
    (99.0, "#fde047"),
    (95.0, "#c2410c"),
    (0.0, "#7f1d1d"),
];

async fn attach_picked_owners(
    ctx: HookContext<'_>,
    project_id: &str,
    record_id: &str,
    picks: OwnerPicks<'_>,
    misc_data_props: &Map<String, Value>,
) {
    let user_ids = dedupe_reference_ids(misc_data_props.get("ownerUsers"));
    if !user_ids.is_empty() {
        if let Some(owner_user_table) = find_table(picks.owner_user_table) {
            for user_id in user_ids {
                let mut row = PgRow::new();
                row.insert(
                    "projectId".to_string(),
                    Value::String(project_id.to_string()),
                );
                row.insert(
                    picks.record_column.to_string(),
                    Value::String(record_id.to_string()),
                );
                row.insert("userId".to_string(), Value::String(user_id.clone()));
                row.insert("isOwnerNotified".to_string(), Value::Bool(false));
                if let Err(err) = ctx
                    .service
                    .create_with(owner_user_table, CreateBy::new(row, root_props()))
                    .await
                {
                    tracing::warn!(
                        table = picks.owner_user_table,
                        project_id,
                        record_id,
                        user_id,
                        error = %err,
                        "Failed to attach picked owner user"
                    );
                }
            }
        }
    }

    let team_ids = dedupe_reference_ids(misc_data_props.get("ownerTeams"));
    if !team_ids.is_empty() {
        if let Some(owner_team_table) = find_table(picks.owner_team_table) {
            for team_id in team_ids {
                let mut row = PgRow::new();
                row.insert(
                    "projectId".to_string(),
                    Value::String(project_id.to_string()),
                );
                row.insert(
                    picks.record_column.to_string(),
                    Value::String(record_id.to_string()),
                );
                row.insert("teamId".to_string(), Value::String(team_id.clone()));
                row.insert("isOwnerNotified".to_string(), Value::Bool(false));
                if let Err(err) = ctx
                    .service
                    .create_with(owner_team_table, CreateBy::new(row, root_props()))
                    .await
                {
                    tracing::warn!(
                        table = picks.owner_team_table,
                        project_id,
                        record_id,
                        team_id,
                        error = %err,
                        "Failed to attach picked owner team"
                    );
                }
            }
        }
    }
}

/// `StatusPage` hooks (`StatusPageService`):
/// - On create: defaults `downtimeMonitorStatuses` to every non-operational `MonitorStatus` of
///   the project so new status pages count outages accurately (`#14443`), fills default bar color,
///   theme (`System`), visual theme (`Modern`), and subscriber footer text, and checks picked
///   `miscDataProps.ownerUsers` / `ownerTeams`.
/// - On create success: seeds recommended `StatusPageHistoryChartBarColorRule` rows when
///   `miscDataProps.addRecommendedBarColorRules == true` (all-or-none) and attaches picked owners.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageHooks;

#[async_trait]
impl ModelHooks for StatusPageHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "The status page has no project.".to_string(),
            ));
        };

        check_owners_picked_on_create(
            ctx,
            STATUS_PAGE_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        if create_by
            .data
            .get("downtimeMonitorStatuses")
            .is_none_or(Value::is_null)
        {
            if let Some(status_table) = find_table("MonitorStatus") {
                let mut q = Map::new();
                q.insert("projectId".to_string(), Value::String(project_id));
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
                        &root_no_hooks(),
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

        if create_by
            .data
            .get("defaultBarColor")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "defaultBarColor".to_string(),
                Value::String("#2ab57d".to_string()),
            );
        }

        if create_by.data.get("theme").is_none_or(Value::is_null) {
            create_by
                .data
                .insert("theme".to_string(), Value::String("System".to_string()));
        }

        if create_by.data.get("visualTheme").is_none_or(Value::is_null) {
            create_by.data.insert(
                "visualTheme".to_string(),
                Value::String("Modern".to_string()),
            );
        }

        if !create_by
            .data
            .contains_key("enableCustomSubscriberEmailNotificationFooterText")
        {
            create_by.data.insert(
                "enableCustomSubscriberEmailNotificationFooterText".to_string(),
                Value::Bool(false),
            );
        }

        if is_missing_str(create_by.data.get("subscriberEmailNotificationFooterText")) {
            let page_label = extract_str(create_by.data.get("pageTitle"))
                .or_else(|| extract_str(create_by.data.get("name")))
                .unwrap_or_else(|| "Status Page".to_string());
            create_by.data.insert(
                "subscriberEmailNotificationFooterText".to_string(),
                Value::String(format!(
                    "This is an automated email sent to you because you are subscribed to {page_label}"
                )),
            );
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(project_id) = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id())
        else {
            return Ok(created);
        };
        let Some(status_page_id) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };

        if on_create
            .create_by
            .misc_data_props
            .get(ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY)
            .and_then(Value::as_bool)
            == Some(true)
        {
            if let Some(rule_table) = find_table("StatusPageHistoryChartBarColorRule") {
                let mut created_rule_ids: Vec<String> = Vec::new();
                let mut failed = false;
                for (idx, (pct, color)) in
                    RECOMMENDED_STATUS_PAGE_BAR_COLOR_RULES.iter().enumerate()
                {
                    let mut rule = PgRow::new();
                    rule.insert("projectId".to_string(), Value::String(project_id.clone()));
                    rule.insert(
                        "statusPageId".to_string(),
                        Value::String(status_page_id.clone()),
                    );
                    rule.insert("uptimePercentGreaterThanOrEqualTo".to_string(), json!(pct));
                    rule.insert("barColor".to_string(), Value::String((*color).to_string()));
                    rule.insert("order".to_string(), json!((idx + 1) as i64));

                    match ctx
                        .service
                        .create_with(rule_table, CreateBy::new(rule, root_props()))
                        .await
                    {
                        Ok(res) => {
                            if let Some(id) =
                                res.record.get("_id").and_then(ou_db_pg::relation_id::read)
                            {
                                created_rule_ids.push(id);
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                status_page_id = %status_page_id,
                                error = %err,
                                "Error adding recommended bar color rules in StatusPageHooks::on_create_success"
                            );
                            failed = true;
                            break;
                        }
                    }
                }
                if failed {
                    for rule_id in created_rule_ids {
                        let mut dq = Map::new();
                        dq.insert("_id".to_string(), Value::String(rule_id));
                        let _ = ctx
                            .service
                            .delete_by(rule_table, DeleteBy::new(dq, root_props()))
                            .await;
                    }
                }
            }
        }

        attach_picked_owners(
            ctx,
            &project_id,
            &status_page_id,
            STATUS_PAGE_OWNER_PICKS,
            &on_create.create_by.misc_data_props,
        )
        .await;

        Ok(created)
    }
}

fn name_workflows(workflow_names: &[String], workflow_count: usize) -> String {
    let shown: Vec<String> = workflow_names
        .iter()
        .map(|name| name.trim())
        .filter(|name| !name.is_empty())
        .take(5)
        .map(|name| format!("\"{name}\""))
        .collect();
    let more = workflow_count.saturating_sub(shown.len());

    if shown.is_empty() {
        return if workflow_count == 1 {
            "A workflow".to_string()
        } else {
            format!("{workflow_count} workflows")
        };
    }

    let mut listed = shown;
    if more > 0 {
        listed.push(format!("{more} more"));
    }
    let list = match listed.as_slice() {
        [only] => only.clone(),
        [head @ .., last] => format!("{} and {last}", head.join(", ")),
        [] => String::new(),
    };

    if workflow_count == 1 {
        format!("The workflow {list}")
    } else {
        format!("The workflows {list}")
    }
}

fn custom_role_delete_workflows_message(
    role_names: &[String],
    workflow_names: &[String],
    workflow_count: usize,
) -> String {
    let is_one = workflow_count == 1;
    let role_name = if role_names.len() == 1 {
        role_names[0].trim()
    } else {
        ""
    };
    let role = if role_names.len() > 1 {
        "the custom roles being deleted".to_string()
    } else if !role_name.is_empty() {
        format!("the custom role \"{role_name}\"")
    } else {
        "this custom role".to_string()
    };
    let deleting = if role_names.len() > 1 {
        "Deleting them"
    } else {
        "Deleting the role"
    };
    let runs = if is_one { "runs" } else { "run" };
    let pronoun = if is_one { "it" } else { "them" };
    let it_runs = if is_one { "it runs" } else { "they run" };

    format!(
        "{} {runs} as {role}. {deleting} would stop {pronoun} until someone changes what {it_runs} as, so say what {it_runs} as instead: choose it as you delete the role in the Dashboard, or send miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_KEY} as \"Default\", or as \"CustomRole\" with miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY} naming another custom role you could give a team.",
        name_workflows(workflow_names, workflow_count),
    )
}

#[derive(Debug, Clone)]
struct DeletedRoleWorkflowsPlan {
    workflow_ids: Vec<Uuid>,
    run_as: String,
    custom_role_id: Option<Uuid>,
}

/// `CustomRole` hooks (`CustomRoleService` / `WorkflowsOfDeletedRoles`):
/// before deleting a custom role that workflows run as, validates the delete's
/// `miscDataProps.workflowsRunAs` (`"Default"` or `"CustomRole"` +
/// `workflowsRunAsCustomRoleId`) and switches those workflows once the role is
/// deleted.
#[derive(Debug, Clone, Default)]
pub struct CustomRoleHooks {
    pool: Option<PgPool>,
}

impl CustomRoleHooks {
    pub fn new(pool: Option<PgPool>) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ModelHooks for CustomRoleHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }

        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));

        let roles = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                Some(&select),
                None,
                0,
                LIMIT_PER_PROJECT,
                &delete_by.props,
                false,
            )
            .await?
            .rows;

        let mut role_ids: Vec<Uuid> = Vec::new();
        let mut role_names: Vec<String> = Vec::new();
        for row in &roles {
            if let Some(id_str) = row.get("_id").and_then(Value::as_str) {
                if let Ok(uuid) = Uuid::parse_str(id_str) {
                    role_ids.push(uuid);
                }
            }
            if let Some(name) = row.get("name").and_then(Value::as_str) {
                if !name.trim().is_empty() {
                    role_names.push(name.trim().to_string());
                }
            }
        }
        if role_ids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        let workflow_table = find_table("Workflow")
            .ok_or_else(|| DbError::Database("Workflow table metadata missing.".to_string()))?;

        // Find all workflows running as any of the roles being deleted.
        let mut wf_rows: Vec<PgRow> = Vec::new();
        let mut wf_select = Map::new();
        wf_select.insert("_id".to_string(), Value::Bool(true));
        wf_select.insert("projectId".to_string(), Value::Bool(true));
        wf_select.insert("name".to_string(), Value::Bool(true));
        for role_id in &role_ids {
            let mut wq = Map::new();
            wq.insert(
                "runAsCustomRoleId".to_string(),
                Value::String(role_id.to_string()),
            );
            let matched = ctx
                .service
                .find_by(
                    workflow_table,
                    wq,
                    Some(&wf_select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_props(),
                    false,
                )
                .await?
                .rows;
            wf_rows.extend(matched);
        }

        let mut workflow_ids: Vec<Uuid> = Vec::new();
        let mut workflow_names: Vec<String> = Vec::new();
        let mut workflow_projects: HashSet<String> = HashSet::new();
        let mut seen_wf: HashSet<Uuid> = HashSet::new();
        for row in &wf_rows {
            if let Some(id_str) = row.get("_id").and_then(Value::as_str) {
                if let Ok(uuid) = Uuid::parse_str(id_str) {
                    if seen_wf.insert(uuid) {
                        workflow_ids.push(uuid);
                        if let Some(name) = row
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            workflow_names.push(name.to_string());
                        }
                    }
                }
            }
            if let Some(pid) = row.get("projectId").and_then(ou_db_pg::relation_id::read) {
                workflow_projects.insert(pid.to_ascii_lowercase());
            }
        }

        if workflow_ids.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }

        let raw_instead = delete_by
            .misc_data_props
            .get(WORKFLOWS_RUN_AS_INSTEAD_KEY)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let Some(instead) = raw_instead else {
            return Err(DbError::BadData(custom_role_delete_workflows_message(
                &role_names,
                &workflow_names,
                workflow_ids.len(),
            )));
        };

        let plan = match instead {
            "Default" => DeletedRoleWorkflowsPlan {
                workflow_ids,
                run_as: "Default".to_string(),
                custom_role_id: None,
            },
            "CustomRole" => {
                let raw_target = delete_by
                    .misc_data_props
                    .get(WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let target_uuid = Uuid::parse_str(raw_target).map_err(|_| {
                    DbError::BadData(format!(
                        "Name the custom role the workflows run as instead in miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY}."
                    ))
                })?;
                if role_ids.contains(&target_uuid) {
                    return Err(DbError::BadData(
                        "The workflows can't run as a custom role that is being deleted. Choose Default or another custom role."
                            .to_string(),
                    ));
                }
                // Verify the replacement custom role exists in each affected workflow's project.
                for pid in &workflow_projects {
                    let mut rq = Map::new();
                    rq.insert("_id".to_string(), Value::String(target_uuid.to_string()));
                    rq.insert("projectId".to_string(), Value::String(pid.clone()));
                    let mut rsel = Map::new();
                    rsel.insert("_id".to_string(), Value::Bool(true));
                    if ctx
                        .service
                        .find_by(ctx.table, rq, Some(&rsel), None, 0, 1, &root_props(), false)
                        .await?
                        .rows
                        .is_empty()
                    {
                        return Err(DbError::BadData(
                            "The replacement custom role was not found in this project."
                                .to_string(),
                        ));
                    }
                }
                DeletedRoleWorkflowsPlan {
                    workflow_ids,
                    run_as: "CustomRole".to_string(),
                    custom_role_id: Some(target_uuid),
                }
            }
            _ => {
                return Err(DbError::BadData(format!(
                    "miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_KEY} says what the workflows that run as a deleted custom role run as instead: \"Default\", or \"CustomRole\" with miscDataProps.{WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY}."
                )));
            }
        };

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(plan),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(plan) = on_delete.carry_forward.take::<DeletedRoleWorkflowsPlan>() else {
            return Ok(());
        };
        if let Some(pool) = &self.pool {
            for wf_id in &plan.workflow_ids {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "Workflow"
                       SET "runAs" = $1,
                           "runAsCustomRoleId" = $2,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $3
                         AND "deletedAt" IS NULL"#,
                )
                .bind(&plan.run_as)
                .bind(plan.custom_role_id)
                .bind(*wf_id)
                .execute(pool)
                .await
                {
                    tracing::error!(
                        workflow_id = %wf_id,
                        error = %err,
                        "Could not switch workflow to what it runs as once its custom role was deleted"
                    );
                }
            }
            return Ok(());
        }
        if let Some(workflow_table) = find_table("Workflow") {
            for wf_id in &plan.workflow_ids {
                let mut data = Map::new();
                data.insert("runAs".to_string(), Value::String(plan.run_as.clone()));
                data.insert(
                    "runAsCustomRoleId".to_string(),
                    plan.custom_role_id
                        .map(|id| Value::String(id.to_string()))
                        .unwrap_or(Value::Null),
                );
                if let Err(err) = ctx
                    .service
                    .update_one_by_id(workflow_table, *wf_id, data, None, &root_props())
                    .await
                {
                    tracing::error!(
                        workflow_id = %wf_id,
                        error = %err,
                        "Could not switch workflow to what it runs as once its custom role was deleted"
                    );
                }
            }
        }
        Ok(())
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

    #[test]
    fn custom_domain_subdomain_normalization_and_validation() {
        assert_eq!(
            normalize_and_validate_subdomain(Some("  Status "), CustomDomainTableKind::StatusPage)
                .ok()
                .as_deref(),
            Some("status")
        );
        assert_eq!(
            normalize_and_validate_subdomain(Some("@"), CustomDomainTableKind::StatusPage)
                .ok()
                .as_deref(),
            Some("")
        );
        assert_eq!(
            normalize_and_validate_subdomain(None, CustomDomainTableKind::Dashboard)
                .ok()
                .as_deref(),
            Some("")
        );
        assert_eq!(
            normalize_and_validate_subdomain(
                Some("sub.status-1"),
                CustomDomainTableKind::StatusPage
            )
            .ok()
            .as_deref(),
            Some("sub.status-1")
        );
        assert!(normalize_and_validate_subdomain(
            Some("169.254.169.254/latest/meta-data/#"),
            CustomDomainTableKind::StatusPage
        )
        .is_err());
        assert!(
            normalize_and_validate_subdomain(Some("-bad"), CustomDomainTableKind::StatusPage)
                .is_err()
        );
    }

    #[test]
    fn selected_probe_ids_from_misc_data_handles_shapes_and_empty_array() {
        let empty_map = Map::new();
        assert_eq!(selected_probe_ids_from_misc_data(&empty_map), None);

        let mut non_array = Map::new();
        non_array.insert("probes".to_string(), json!("p1"));
        assert_eq!(selected_probe_ids_from_misc_data(&non_array), None);

        let mut explicit_empty = Map::new();
        explicit_empty.insert("probes".to_string(), json!([]));
        assert_eq!(
            selected_probe_ids_from_misc_data(&explicit_empty),
            Some(Vec::new())
        );

        let mut mixed = Map::new();
        mixed.insert(
            "probes".to_string(),
            json!([
                "  p1  ",
                { "value": "p2" },
                { "_type": "ObjectID", "value": "P1" },
                { "_id": "p3" },
                "",
                null,
                "p2"
            ]),
        );
        assert_eq!(
            selected_probe_ids_from_misc_data(&mixed),
            Some(vec!["p1".to_string(), "p2".to_string(), "p3".to_string()])
        );
    }

    #[test]
    fn gone_global_probe_requires_disconnected_and_over_24h_stale() {
        let now = Utc::now();
        let stale = (now - ChronoDuration::hours(25)).to_rfc3339();
        let recent = (now - ChronoDuration::hours(23)).to_rfc3339();

        let make = |status: &str, last_alive: Option<String>| {
            let mut row = PgRow::new();
            row.insert("connectionStatus".to_string(), json!(status));
            if let Some(ts) = last_alive {
                row.insert("lastAlive".to_string(), json!(ts));
            }
            row
        };

        assert!(is_gone_global_probe(
            &make("disconnected", Some(stale.clone())),
            now
        ));
        assert!(is_gone_global_probe(
            &make("Disconnected", Some(stale.clone())),
            now
        ));
        assert!(!is_gone_global_probe(
            &make("disconnected", Some(recent)),
            now
        ));
        assert!(!is_gone_global_probe(&make("disconnected", None), now));
        assert!(!is_gone_global_probe(&make("connected", Some(stale)), now));
    }

    #[test]
    fn slo_recommended_burn_rate_rules_match_sre_workbook_for_windows() {
        let thirty_day = compute_slo_recommended_burn_rate_rules(Some("Rolling"), Some(30.0));
        assert_eq!(thirty_day[0].name, "Fast burn");
        assert_eq!(thirty_day[0].burn_rate_threshold, 14.4);
        assert_eq!(thirty_day[0].long_window_in_minutes, 60);
        assert_eq!(thirty_day[0].short_window_in_minutes, 5);
        assert_eq!(thirty_day[0].refire_suppression_minutes, None);
        assert!(!thirty_day[0].is_least_severe);

        assert_eq!(thirty_day[1].name, "Slow burn");
        assert_eq!(thirty_day[1].burn_rate_threshold, 6.0);
        assert_eq!(thirty_day[1].long_window_in_minutes, 360);
        assert_eq!(thirty_day[1].short_window_in_minutes, 30);
        assert_eq!(thirty_day[1].refire_suppression_minutes, None);
        assert!(!thirty_day[1].is_least_severe);

        assert_eq!(thirty_day[2].name, "Slow leak");
        assert_eq!(thirty_day[2].burn_rate_threshold, 1.0);
        assert_eq!(thirty_day[2].long_window_in_minutes, 4320);
        assert_eq!(thirty_day[2].short_window_in_minutes, 360);
        assert_eq!(thirty_day[2].refire_suppression_minutes, Some(1440));
        assert!(thirty_day[2].is_least_severe);

        let seven_day = compute_slo_recommended_burn_rate_rules(Some("Rolling"), Some(7.0));
        assert_eq!(seven_day[2].burn_rate_threshold, 1.0);
        assert_eq!(seven_day[2].long_window_in_minutes, 1008);
        assert_eq!(seven_day[2].short_window_in_minutes, 84);
        assert_eq!(seven_day[2].refire_suppression_minutes, Some(1008));

        let ninety_day = compute_slo_recommended_burn_rate_rules(Some("Rolling"), Some(90.0));
        assert_eq!(ninety_day[2].burn_rate_threshold, 3.0);
        assert_eq!(ninety_day[2].long_window_in_minutes, 4320);
        assert_eq!(ninety_day[2].short_window_in_minutes, 360);
        assert_eq!(ninety_day[2].refire_suppression_minutes, Some(1440));

        let cal = compute_slo_recommended_burn_rate_rules(Some("Calendar Month"), Some(7.0));
        assert_eq!(cal, thirty_day);
        let cal_compact = compute_slo_recommended_burn_rate_rules(Some("CalendarMonth"), Some(7.0));
        assert_eq!(cal_compact, thirty_day);
    }

    #[test]
    fn pick_recommended_alert_severities_selects_most_and_least_severe() {
        let make = |id: &str, order: Option<i64>| {
            let mut row = PgRow::new();
            row.insert("_id".to_string(), json!(id));
            if let Some(o) = order {
                row.insert("order".to_string(), json!(o));
            }
            row
        };

        assert_eq!(pick_recommended_alert_severities(&[]), (None, None));
        assert_eq!(
            pick_recommended_alert_severities(&[
                make("s3", Some(3)),
                make("s1", Some(1)),
                make("s2", Some(2)),
            ]),
            (Some("s1".to_string()), Some("s3".to_string()))
        );
        assert_eq!(
            pick_recommended_alert_severities(&[make("s-unord", None), make("s1", Some(1))]),
            (Some("s1".to_string()), Some("s1".to_string()))
        );
        assert_eq!(
            pick_recommended_alert_severities(&[make("u1", None), make("u2", None)]),
            (Some("u1".to_string()), Some("u1".to_string()))
        );
    }

    #[test]
    fn slo_numeric_coercion_and_bounds() {
        assert_eq!(
            validate_slo_target_percentage(Some(&json!(" 99.95 "))).ok(),
            Some(json!(99.95))
        );
        assert!(validate_slo_target_percentage(Some(&json!(100))).is_err());
        assert!(validate_slo_target_percentage(Some(&json!(0))).is_err());
        assert!(validate_slo_target_percentage(None).is_err());

        assert_eq!(validate_slo_window_days(&json!("30")).ok(), Some(30));
        assert!(validate_slo_window_days(&json!(30.5)).is_err());
        assert!(validate_slo_window_days(&json!(367)).is_err());

        assert_eq!(validate_slo_at_risk_threshold(&json!("25")).ok(), Some(25));
        assert!(validate_slo_at_risk_threshold(&json!(-1)).is_err());
        assert!(validate_slo_at_risk_threshold(&json!(101)).is_err());

        assert_eq!(
            validate_slo_latency_threshold(&json!("250")).ok(),
            Some(250)
        );
        assert!(validate_slo_latency_threshold(&json!(0)).is_err());
        assert!(validate_slo_latency_threshold(&json!(3_600_001)).is_err());
    }

    #[test]
    fn monitor_secret_access_create_and_update_clear_unused_lists() {
        let mut create_default = PgRow::new();
        create_default.insert("monitors".to_string(), json!(["m1"]));
        create_default.insert("labels".to_string(), json!(["l1"]));
        assert!(apply_monitor_access_create(&mut create_default).is_ok());
        assert_eq!(create_default["monitorAccess"], json!("Specific Monitors"));
        assert!(create_default.contains_key("monitors"));
        assert!(!create_default.contains_key("labels"));

        let mut create_all = PgRow::new();
        create_all.insert("monitorAccess".to_string(), json!("All Monitors"));
        create_all.insert("monitors".to_string(), json!(["m1"]));
        create_all.insert("labels".to_string(), json!(["l1"]));
        assert!(apply_monitor_access_create(&mut create_all).is_ok());
        assert!(!create_all.contains_key("monitors"));
        assert!(!create_all.contains_key("labels"));

        let mut bad = PgRow::new();
        bad.insert("monitorAccess".to_string(), json!("Invalid"));
        assert_eq!(
            apply_monitor_access_create(&mut bad),
            Err(DbError::BadData(INVALID_MONITOR_ACCESS_MESSAGE.to_string()))
        );

        let mut upd_labels = PgRow::new();
        upd_labels.insert("monitorAccess".to_string(), json!("Monitors With Labels"));
        assert!(apply_monitor_access_update(&mut upd_labels).is_ok());
        assert_eq!(upd_labels.get("monitors"), Some(&json!([])));
        assert!(!upd_labels.contains_key("labels"));

        let mut upd_without_access = PgRow::new();
        upd_without_access.insert("name".to_string(), json!("Renamed"));
        assert!(apply_monitor_access_update(&mut upd_without_access).is_ok());
        assert!(!upd_without_access.contains_key("monitors"));
        assert!(!upd_without_access.contains_key("labels"));
    }

    #[test]
    fn telemetry_ingestion_key_validators_match_node_rules() {
        assert_eq!(
            resolve_ingestion_key_type_for_create(None).ok(),
            Some("Server")
        );
        assert_eq!(
            resolve_ingestion_key_type_for_create(Some(&json!("Mobile"))).ok(),
            Some("Mobile")
        );
        assert!(resolve_ingestion_key_type_for_create(Some(&json!("Desktop"))).is_err());

        assert_eq!(
            validate_allowed_origins(Some(&json!([
                " HTTPS://App.Example.COM/ ",
                "https://app.example.com",
                "https://*.example.com:8443",
                "app://com.example.checkout",
                "   "
            ])))
            .ok(),
            Some(vec![
                "https://app.example.com".to_string(),
                "https://*.example.com:8443".to_string(),
                "app://com.example.checkout".to_string(),
            ])
        );
        for bad_origin in [
            "app.example.com",
            "ftp://example.com",
            "https://example.com/path",
            "https://*",
            "https://a.*.example.com",
            "https://example.com:0",
            "https://example.com:70000",
            "app://*.example.com",
            "app://singlelabel",
        ] {
            assert!(
                validate_origin_pattern(bad_origin).is_err(),
                "expected error for {bad_origin}"
            );
        }

        assert_eq!(
            validate_pinned_service_name(Some(&json!("  checkout-ios  "))).ok(),
            Some(Some("checkout-ios".to_string()))
        );
        assert_eq!(
            validate_pinned_service_name(Some(&json!("   "))).ok(),
            Some(None)
        );
        assert!(validate_pinned_service_name(Some(&json!("a".repeat(101)))).is_err());

        assert_eq!(
            validate_requests_per_minute_limit(Some(&json!(""))).ok(),
            Some(None)
        );
        assert_eq!(
            validate_requests_per_minute_limit(Some(&json!("500"))).ok(),
            Some(Some(500))
        );
        assert!(validate_requests_per_minute_limit(Some(&json!(0))).is_err());
        assert!(validate_requests_per_minute_limit(Some(&json!(12.5))).is_err());

        assert_eq!(validate_expires_at(Some(&json!(""))).ok(), Some(None));
        assert!(validate_expires_at(Some(&json!("not-a-date"))).is_err());
        assert!(validate_expires_at(Some(&json!("2020-01-01T00:00:00Z"))).is_err());
        let future = (Utc::now() + ChronoDuration::hours(24)).to_rfc3339();
        assert!(validate_expires_at(Some(&json!(future))).is_ok());
    }

    #[test]
    fn custom_role_delete_workflows_message_matches_node_grammar() {
        let single = custom_role_delete_workflows_message(
            &["Deployer".to_string()],
            &["Nightly Release".to_string()],
            1,
        );
        assert!(
            single.starts_with(
                "The workflow \"Nightly Release\" runs as the custom role \"Deployer\". Deleting the role would stop it until someone changes what it runs as,"
            ),
            "unexpected single message: {single}"
        );

        let pair = custom_role_delete_workflows_message(
            &["Deployer".to_string()],
            &["First".to_string(), "Second".to_string()],
            2,
        );
        assert!(
            pair.starts_with(
                "The workflows \"First\" and \"Second\" run as the custom role \"Deployer\". Deleting the role would stop them"
            ),
            "unexpected pair message: {pair}"
        );

        let truncated = custom_role_delete_workflows_message(
            &["Role A".to_string(), "Role B".to_string()],
            &[
                "W1".to_string(),
                "W2".to_string(),
                "W3".to_string(),
                "W4".to_string(),
                "W5".to_string(),
                "W6".to_string(),
            ],
            6,
        );
        assert!(
            truncated.starts_with(
                "The workflows \"W1\", \"W2\", \"W3\", \"W4\", \"W5\" and 1 more run as the custom roles being deleted. Deleting them would stop them"
            ),
            "unexpected truncated message: {truncated}"
        );

        let unnamed_one = custom_role_delete_workflows_message(&[], &[], 1);
        assert!(unnamed_one.starts_with("A workflow runs as this custom role."));

        let unnamed_many = custom_role_delete_workflows_message(&[], &[], 3);
        assert!(unnamed_many.starts_with("3 workflows run as this custom role."));
    }
}
