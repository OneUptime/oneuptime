//! Model hooks implementing server-side defaults, generated fields, and
//! invariants matching Node's `DatabaseService` subclasses for:
//!
//! - `Domain` (`DomainService`)
//! - `Monitor` (`MonitorService`: default operational status, secret keys, `monitorSteps` IDs, probe attachment, its channels' follow-up job, "Monitor Created" and "Monitor Updated")
//! - `ScheduledMaintenance` (`ScheduledMaintenanceService`: scheduled state, atomic counter/prefix, initial timeline row)
//! - `ServiceLevelObjective` (`ServiceLevelObjectiveService`: downtime statuses, numeric coercion, `nextEvaluationAt`, 3 recommended burn-rate rules)
//! - `MonitorSecret` (`MonitorSecretService`: `monitorAccess` validation and unused list clearing)
//! - `Probe` (`ProbeService`: default `key` and `probeVersion`)
//! - `TelemetryIngestionKey` (`TelemetryIngestionKeyService`: default `secretKey`, `keyType`, `allowedOrigins`, update guards)
//! - `OnCallDutyPolicyScheduleLayer` (`OnCallDutyPolicyScheduleLayerService`: default `rotation`, `restrictionTimes`, append `order`)
//! - `OnCallDutyPolicyScheduleLayerUser`, `StatusPageGroup`, `StatusPageResource` (append `order` on create)
//! - `IncidentCustomField` (`IncidentCustomFieldService`: unique `variableKey` generation + immutability)
//! - `WorkspaceNotificationRule` (`WorkspaceNotificationRuleService`: default `updatesToPost` for On-Call rules)

use crate::archivable_value_guard::same_text;
use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::cloud_cost_report::holds_any_of;
use crate::deps::HookCache;
use crate::edit_entries::select_to_tell;
use crate::js;
use crate::monitor_probe::is_probable_monitor;
use crate::monitor_steps_identity::assign_monitor_steps_ids;
use crate::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use crate::private_user_invitations::{
    InvitationCarry, InvitationDecision, PrivateUserInvitation, PrivateUserInvitationsRelay,
    PrivateUserResource,
};
use crate::record_entries::RecordFeeds;
use crate::record_follow_up;
use crate::resource_rules::{apply_rules_to_new_resource, ruled_resource};
use crate::service_references::check_create_for_table;
use crate::subscriber_messages::StatusPageSubscriberMessagesRelay;
use async_trait::async_trait;
use chrono::{
    DateTime, Datelike, Days, Duration as ChronoDuration, NaiveDate, NaiveDateTime, SecondsFormat,
    TimeZone, Utc,
};
use ou_crypto::{generate_password_salt, legacy_hash_bare};
use ou_db_pg::metadata::find_table;
use ou_db_pg::relation_id;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{
    resolve_reference_ids, validate_references_belong_to_project, CarryForward, CreateBy, DbError,
    DeleteBy, FailedStatement, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, PlanType, ProjectScopedReference,
    UpdateBy,
};
use ou_http_kit::ssrf::{classify_ip, is_forbidden_hostname, is_private_hostname, AddressTier};
use ou_security::subscriber_messages::{phone_line, webhook_address};
use ou_tz::Tz;
use serde_json::{json, Map, Number, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;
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

/// What a create or a rename is told when its domain holds no name
/// (`DOMAIN_NAME_REFUSAL_MESSAGE`).
pub const DOMAIN_NAME_REFUSAL_MESSAGE: &str = "Domain must be a domain name such as example.com, sent as text or as {\"_type\": \"Domain\", \"value\": \"example.com\"}.";

/// What an update that marks a domain verified by hand is told: the mark says that its TXT
/// record was found, which Verify looks up.
pub const DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE: &str = "A domain is verified by its TXT record. Add the record, then choose Verify in Project Settings > Advanced > Domains.";

/// A domain's name as it is saved and compared (`DomainService.normalizeName`).
fn domain_name(value: Option<&Value>) -> Option<String> {
    extract_str(value).map(|name| name.trim_end_matches('.').to_ascii_lowercase())
}

/// Whether `name` reads as a domain name (`Domain.isValidDomain`): at most 253 characters,
/// labels of letters, digits and inner hyphens, and a last one of 2 to 63 letters.
fn is_domain_name(name: &str) -> bool {
    name.len() <= 253
        && name.rsplit_once('.').is_some_and(|(labels, top)| {
            is_valid_dns_subdomain(labels)
                && (2..=63).contains(&top.len())
                && top.bytes().all(|b| b.is_ascii_alphabetic())
        })
}

/// The name a create or a rename stores (`DomainService.toStoredDomain`): a value that holds
/// no name is refused, and so is a name no domain has.
fn stored_domain(value: &Value) -> Result<String, DbError> {
    let name = domain_name(Some(value))
        .ok_or_else(|| DbError::BadData(DOMAIN_NAME_REFUSAL_MESSAGE.to_string()))?;
    if !is_domain_name(&name) {
        return Err(DbError::BadData(format!(
            "Domain {} is not in valid format.",
            js::refused_value(&name)
        )));
    }
    Ok(name)
}

/// `Domain` hooks (`DomainService.onBeforeCreate`, `onBeforeUpdate`).
///
/// A domain is verified by its name. A verified one offers its project's single sign-on to
/// every address on it, and lets the project serve status pages, dashboards and forms under it:
/// renamed, it is a domain nobody has proved, so the rename takes its verification away and
/// its TXT record is looked up again, under the new name. Saving the same name back changes
/// nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct DomainHooks;

#[async_trait]
impl ModelHooks for DomainHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = match create_by.data.get("domain") {
            None | Some(Value::Null) => None,
            Some(sent) => Some(stored_domain(sent)?),
        };
        if !create_by.props.is_root
            && create_by.data.get("isVerified") == Some(&Value::Bool(true))
            && !name.as_deref().is_some_and(is_test_domain)
        {
            return Err(DbError::BadData(
                "Domain cannot be verified during creation. Please verify the domain after creation. Please set isVerified to false.".to_string(),
            ));
        }
        if let Some(name) = name {
            create_by
                .data
                .insert("domain".to_string(), Value::String(name));
        }

        let random_token = Uuid::new_v4().simple().to_string();
        let verification_text = format!("oneuptime-verification-{}", &random_token[..20]);
        create_by.data.insert(
            "domainVerificationText".to_string(),
            Value::String(verification_text),
        );

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root {
            return Ok(OnUpdate::new(update_by));
        }
        if let Some(sent) = update_by.data.get("domain") {
            let name = stored_domain(sent)?;
            update_by
                .data
                .insert("domain".to_string(), Value::String(name));
        }
        // Whoever may update the domain may write the mark, as Node's API took it, but only
        // its TXT record verifies it: Verify looks the record up (`/domain/check-txt/:id`), so
        // a write that sets the mark is refused, pointing there. A name reserved for tests has
        // no record to find, and is verified as written, as Node's `onBeforeUpdate` did.
        if update_by.data.get("isVerified") == Some(&Value::Bool(true)) {
            let select = Map::from_iter([("domain".to_string(), Value::Bool(true))]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let is_proved_by_hand = rows.iter().any(|row| {
                !domain_name(row.get("domain")).is_some_and(|name| is_test_domain(&name))
            });
            if is_proved_by_hand {
                return Err(DbError::BadData(
                    DOMAIN_VERIFIED_BY_ITS_TXT_RECORD_MESSAGE.to_string(),
                ));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// The verified mark is OneUptime's to write, so it is taken off once the caller's own
    /// columns have passed their check.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.props.is_root {
            return Ok(());
        }
        let Some(name) = domain_name(update_by.data.get("domain")) else {
            return Ok(());
        };
        let select = Map::from_iter([("domain".to_string(), Value::Bool(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        if rows
            .iter()
            .any(|row| domain_name(row.get("domain")).as_deref() != Some(name.as_str()))
        {
            update_by
                .data
                .insert("isVerified".to_string(), Value::Bool(false));
        }
        Ok(())
    }
}

// ============================================================================
// MonitorHooks
// ============================================================================

/// `Monitor` hooks (`MonitorService.onBeforeCreate` and `MonitorService.onBeforeUpdate`):
/// - Stamps the project's canonical operational `MonitorStatus` onto `currentMonitorStatusId`.
/// - Generates secret keys for `Server`, `Incoming Request`, and `Incoming Email` monitors.
/// - Assigns and preserves stable UUIDs and `defaultMonitorStatusId` inside `monitorSteps`.
/// - Writes a new monitor's "Monitor Created" entry, and holds its follow-up job while its create
///   runs (`WorkspaceCreatedMessageFirst`): the job opens its Slack, Microsoft Teams, Mattermost
///   and Matrix channels, posts "Monitor Created" there, and then what the create said meanwhile
///   (`MonitorService.handleWorkspaceOperationsAsync`).
/// - Writes what an edit changed of a monitor's name, description and labels in its feed, posted
///   in its channels (`MonitorService.onUpdateSuccess`'s "Monitor Updated").
/// - Archives a deleted monitor's channels where its rules say so, telling them first
///   (`MonitorService.onBeforeDelete`).
#[derive(Debug, Clone, Default)]
pub struct MonitorHooks {
    postgres: Option<PgPool>,
    /// What the monitor's feed is written, and its channels told, with.
    feeds: RecordFeeds,
}

impl MonitorHooks {
    /// The hooks, queueing a new monitor's follow-up job on `postgres` and writing its feed with
    /// `feeds`.
    pub fn new(postgres: Option<PgPool>, feeds: RecordFeeds) -> Self {
        Self { postgres, feeds }
    }

    /// Its project's enabled label rules, then its owner rules, applied to the monitor just
    /// created (`MonitorLabelRuleEngineService.applyRulesToMonitor` and its owner twin, run by
    /// `MonitorService.onCreateSuccess`). Never fails the create: what goes wrong is logged.
    async fn apply_label_and_owner_rules(
        &self,
        ctx: HookContext<'_>,
        project_id: &str,
        monitor_id: &str,
    ) {
        let (Some(kind), Ok(project), Ok(monitor)) = (
            ruled_resource("Monitor"),
            Uuid::try_parse(project_id),
            Uuid::try_parse(monitor_id),
        ) else {
            return;
        };
        match self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        {
            Some(pool) => {
                apply_rules_to_new_resource(
                    pool,
                    ctx.service,
                    &self.feeds.dashboard_url,
                    kind,
                    project,
                    monitor,
                )
                .await;
            }
            None => tracing::error!(
                project_id,
                monitor_id,
                "Error applying monitor rules: the database is not reachable from this process"
            ),
        }
    }

    /// What a new monitor's create does once the monitor is written, but for its feed and its
    /// follow-up job: its probes, its first status, and the owners picked on its create form.
    async fn after_create(
        &self,
        ctx: HookContext<'_>,
        on_create: &OnCreate,
        created: &PgRow,
        (project_id, monitor_id): (&str, &str),
    ) {
        let (project_id, monitor_id) = (project_id.to_string(), monitor_id.to_string());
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
                // Written by OneUptime, for the person who created the monitor, through the
                // status timeline's hooks, as Node's `changeMonitorStatus` wrote it: its follow-up
                // job files "Changed Monitor … State to …" right under "Monitor Created" in its
                // feed, and posts it right after it in its channels.
                let mut as_oneuptime = root_props();
                as_oneuptime
                    .user_id
                    .clone_from(&on_create.create_by.props.user_id);
                if let Err(err) = ctx
                    .service
                    .create_with(timeline_table, CreateBy::new(tl_data, as_oneuptime))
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
    }
}

/// The monitors an update writes the name, the description or the labels of, as they were
/// before it: what their "Monitor Updated" entries compare them with.
#[derive(Debug, Clone)]
struct EditedMonitors {
    before: Vec<PgRow>,
}

/// What a deleted monitor's channels hear before those its rules archive are archived
/// (`MonitorService.onBeforeDelete`).
pub const MONITOR_DELETED_IN_ITS_CHANNELS: &str =
    "🗑️ This monitor is deleted. The channel is being archived.";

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

        // What the create says of the monitor - its owners - waits for its "Monitor Created"
        // message in its channels, which its follow-up job opens once the create is done
        // (`WorkspaceCreatedMessageFirst.hold`, `handleWorkspaceOperationsAsync`).
        let record = WorkspaceRecord::new(&project_id, WorkspaceEventType::Monitor, &monitor_id);
        record_follow_up::hold(self.postgres.as_ref(), &record).await;
        self.after_create(ctx, on_create, &created, (&project_id, &monitor_id))
            .await;
        // Its project's label rules, then its owner rules, once the owners its form picked are
        // in and before it is announced: "Monitor Created" names the labels they add, its
        // notification rules match on them, and the owners they add wait for it.
        self.apply_label_and_owner_rules(ctx, &project_id, &monitor_id)
            .await;
        // Its "Monitor Created" entry, filed when it was created, in Node's words: its name,
        // description, status, type and labels. Its channels hear it from the follow-up job.
        self.feeds
            .write_created(ctx.service, &record, &on_create.create_by.props)
            .await;
        record_follow_up::let_go(self.postgres.as_ref(), &record, false).await;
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
        // A monitor's "Monitor Updated" entry is written for an update a project's member or key
        // makes: OneUptime's own updates write none (`MonitorService.onUpdateSuccess`).
        let told = update_by
            .props
            .tenant_id
            .as_ref()
            .and_then(|_| select_to_tell(WorkspaceEventType::Monitor, &update_by.data));
        let tells = told.is_some();
        if !writes_steps && !tells {
            return Ok(OnUpdate::new(update_by));
        }
        let mut select = told.unwrap_or_default();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        if writes_steps {
            select.insert("monitorSteps".to_string(), Value::Bool(true));
        }
        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if writes_steps {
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
        if tells {
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(EditedMonitors { before: matched }),
            ));
        }
        Ok(OnUpdate::new(update_by))
    }

    /// The channels of the monitors a delete removes are told so, and archived where their rules
    /// say: a monitor that posts to no channel is not read again for them.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        for column in ["_id", "projectId", "postUpdatesToWorkspaceChannels"] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        let monitors = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        for monitor in &monitors {
            let posts_to_channels = monitor
                .get("postUpdatesToWorkspaceChannels")
                .and_then(Value::as_array)
                .is_some_and(|channels| !channels.is_empty());
            let (Some(id), Some(project_id)) = (
                monitor.get("_id").and_then(ou_db_pg::relation_id::read),
                monitor
                    .get("projectId")
                    .and_then(ou_db_pg::relation_id::read),
            ) else {
                continue;
            };
            if posts_to_channels {
                let record = WorkspaceRecord::new(&project_id, WorkspaceEventType::Monitor, &id);
                self.feeds
                    .workspace_messaging
                    .archive_record_channels(&record, MONITOR_DELETED_IN_ITS_CHANNELS)
                    .await;
            }
        }
        Ok(OnDelete::new(delete_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(edited) = on_update.carry_forward.take::<EditedMonitors>() else {
            return Ok(());
        };
        let (data, props) = (&on_update.update_by.data, &on_update.update_by.props);
        for row in &edited.before {
            let (Some(id), Some(project_id)) = (
                row.get("_id").and_then(ou_db_pg::relation_id::read),
                row.get("projectId").and_then(ou_db_pg::relation_id::read),
            ) else {
                continue;
            };
            if !updated_ids
                .iter()
                .any(|updated| updated.to_string().eq_ignore_ascii_case(&id))
            {
                continue;
            }
            let record = WorkspaceRecord::new(&project_id, WorkspaceEventType::Monitor, &id);
            self.feeds
                .tell_edited(ctx.service, &record, data, row, props)
                .await;
        }
        Ok(())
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
        let (counter, prefix) =
            if let (Some(pool), Ok(pid)) = (self.postgres.as_ref(), Uuid::parse_str(&project_id)) {
                let row: Option<(i32, Option<String>)> = sqlx::query_as(
                    r#"UPDATE "Project"
                   SET "scheduledMaintenanceCounter" = GREATEST(
                       COALESCE("scheduledMaintenanceCounter", 0) + 1,
                       COALESCE("scheduledMaintenanceNumbersStartAt", 0)
                   )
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
    cache: Option<Arc<dyn HookCache>>,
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
    async fn forget_keys(&self, ids: &[Uuid]) {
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

/// Why several custom fields cannot be renamed by one update (`IncidentCustomFieldService`).
pub const CUSTOM_FIELDS_RENAMED_TOGETHER_REFUSAL: &str = "Incident custom fields can only be renamed one at a time. Update a single field to change its name.";
/// Why a custom field cannot take the name another one has.
pub const CUSTOM_FIELD_NAME_TAKEN_REFUSAL: &str =
    "Another incident custom field already has this name. Choose a different name.";

/// `IncidentCustomFieldService.prepareRename`'s refusals: an update that renames a field - to
/// any name but its own - touches that field alone, and never gives it the name another field
/// of its project has, whatever the case. Only the fields the caller may write are read, and the
/// update is held to them.
async fn refuse_custom_field_rename(
    ctx: &HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(new_name) = update_by
        .data
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(());
    };
    let select = Map::from_iter(
        ["_id", "name", "projectId"].map(|column| (column.to_string(), Value::Bool(true))),
    );
    let fields = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let renamed: Vec<&PgRow> = fields
        .iter()
        .filter(|field| {
            field.get("_id").and_then(relation_id::read).is_some()
                && field.get("projectId").and_then(relation_id::read).is_some()
                && field.get("name").and_then(Value::as_str) != Some(new_name.as_str())
        })
        .collect();
    let Some(field) = renamed.first() else {
        return Ok(());
    };
    if fields.len() > 1 {
        return Err(DbError::BadData(
            CUSTOM_FIELDS_RENAMED_TOGETHER_REFUSAL.to_string(),
        ));
    }
    let (Some(field_id), Some(project_id)) = (
        field.get("_id").and_then(relation_id::read),
        field.get("projectId").and_then(relation_id::read),
    ) else {
        return Ok(());
    };
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("name".to_string(), same_text(&new_name)),
        (
            "_id".to_string(),
            json!({ "_type": "NotEqual", "value": field_id }),
        ),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let clashes = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let Some(clash) = clashes.rows.first() else {
        return Ok(());
    };
    // The field that has the name, where the caller may read it (`NameTakenBy.find`).
    let holder = clash.get("_id").and_then(relation_id::read);
    let taken_by = ctx
        .service
        .taken_by(ctx.table, holder.as_deref(), false, &update_by.props)
        .await;
    Err(DbError::NameTaken {
        message: CUSTOM_FIELD_NAME_TAKEN_REFUSAL.to_string(),
        key_columns: vec!["projectId".to_string(), "name".to_string()],
        constraint: None,
        taken_by: Some(Box::new(taken_by)),
    })
}

/// `IncidentCustomField` hooks (`IncidentCustomFieldService`): generates a unique
/// `variableKey` on create and keeps it immutable on update; a rename touches one field, onto a
/// name no other field of the project has.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncidentCustomFieldHooks;

#[async_trait]
impl ModelHooks for IncidentCustomFieldHooks {
    /// A field's name is held unique here, in its own words (`getUniqueColumnsCheckedOnUpdate`):
    /// a field saved with the name it has is never refused.
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        vec!["name"]
    }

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
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Template variable keys never change after create; drop silently so
        // full-record saves do not fail (matching `IncidentCustomFieldService`).
        update_by.data.remove("variableKey");
        refuse_custom_field_rename(&ctx, &mut update_by).await?;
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
/// - A rule whose `notificationRule` is written again forgets what its channel
///   refused (`onUpdateSuccess`, #12939): `brokenSince` and `brokenReason` are
///   cleared, so the next post says how the channels it names now do.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceNotificationRuleHooks;

/// Why setting up a rule that posts security data takes a Security role
/// (`SECURITY_RULE_PERMISSION_MESSAGES`): a Security Case rule posts security cases, a Security
/// Hunt rule what hunts find, to the channels it names. `None` for every other kind of rule.
fn security_rule_refusal(event_type: &str) -> Option<&'static str> {
    match event_type {
        "Security Case" => Some(
            "A Security Case rule posts security cases to Slack and Microsoft Teams, so it takes a role that may set up security playbooks, such as Project Owner, Project Admin or Security Admin.",
        ),
        "Security Hunt" => Some(
            "A Security Hunt rule posts what hunts find to Slack and Microsoft Teams, so it takes a role that may set up security playbooks, such as Project Owner, Project Admin or Security Admin.",
        ),
        _ => None,
    }
}

/// The first rule of `rows` that posts security data, by its kind (`findSecurityRuleEventType`).
fn first_security_rule_type(rows: &[PgRow]) -> Option<String> {
    rows.iter()
        .filter_map(|row| extract_str(row.get("eventType")))
        .find(|event_type| security_rule_refusal(event_type).is_some())
}

/// `WorkspaceNotificationRuleService.assertMaySetUpSecurityRules`: a rule that posts security
/// data is set up only by a role that may create a security playbook in the project, refused
/// with why; OneUptime itself and a server admin may.
fn assert_may_set_up_security_rules(
    props: &InteractionProps,
    event_type: &str,
) -> Result<(), DbError> {
    let Some(refusal) = security_rule_refusal(event_type) else {
        return Ok(());
    };
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let playbook_creators =
        find_table("SecurityPlaybook").map_or(&[][..], |table| table.create_permissions());
    let may_set_up = props
        .normalized_tenant_id()
        .is_some_and(|project| holds_any_of(props, &project, playbook_creators));
    if may_set_up {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(refusal.to_string()))
    }
}

#[async_trait]
impl ModelHooks for WorkspaceNotificationRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(event_type) = extract_str(create_by.data.get("eventType")) {
            assert_may_set_up_security_rules(&create_by.props, &event_type)?;
        }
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
        // A rule that posts security data, as sent or as stored, is changed only by those who
        // may set one up (`assertMaySetUpSecurityRules`).
        let sent_security_type = extract_str(update_by.data.get("eventType"))
            .filter(|event_type| security_rule_refusal(event_type).is_some());
        let reads_stored_type = !update_by.props.is_root && sent_security_type.is_none();

        if omits_updates_to_post || reads_stored_type {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("eventType".to_string(), Value::Bool(true));
            select.insert("notificationRule".to_string(), Value::Bool(true));
            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if reads_stored_type {
                if let Some(event_type) = first_security_rule_type(&matched) {
                    assert_may_set_up_security_rules(&update_by.props, &event_type)?;
                }
            }
            if omits_updates_to_post && matched.len() == 1 {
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
        if let Some(event_type) = sent_security_type.filter(|_| !update_by.props.is_root) {
            assert_may_set_up_security_rules(&update_by.props, &event_type)?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("eventType".to_string(), Value::Bool(true));
            let matched = ctx
                .service
                .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
                .await?;
            if let Some(event_type) = first_security_rule_type(&matched) {
                assert_may_set_up_security_rules(&delete_by.props, &event_type)?;
            }
        }
        Ok(OnDelete::new(delete_by))
    }

    /// Node clears the two columns in `onUpdateSuccess`, with a write of its own after the
    /// update has passed every check. They are OneUptime's to write (no caller may update
    /// them), so they are added here, once the caller's update is permitted, and never
    /// checked as the caller's: a rule its owner edits is not refused for them. An edit that
    /// leaves `notificationRule` out, or writes it null, keeps them.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by
            .data
            .get("notificationRule")
            .is_some_and(|rule| !rule.is_null())
        {
            update_by
                .data
                .insert("brokenSince".to_string(), Value::Null);
            update_by
                .data
                .insert("brokenReason".to_string(), Value::Null);
        }
        Ok(())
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

/// Maximum private-user session ceiling in hours (1 year, `MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS`).
pub const MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS: i64 = 24 * 365;
pub const PRIVATE_USER_SESSION_LENGTH_PROBLEM: &str = "Sign readers out after must be a whole number of hours from 1 to 8760, or left empty for no limit.";
pub const STATUS_PAGE_THEMES: &[&str] = &["Light", "Dark", "System"];
pub const STATUS_PAGE_THEME_PROBLEM: &str = "Theme must be Light, Dark or System.";
pub const STATUS_PAGE_VISUAL_THEMES: &[&str] = &["Modern", "Bold", "Minimal", "Compact"];
pub const STATUS_PAGE_VISUAL_THEME_PROBLEM: &str =
    "Visual theme must be Modern, Bold, Minimal or Compact.";
pub const FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE: &str =
    "You have reached the maximum allowed status page limit for the free plan. Please upgrade your plan to add more status pages.";
pub const UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE: &str =
    "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more status pages.";
/// The status pages a project on the Free plan may have when
/// `ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN` does not say.
pub const ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN: u64 = 1;

fn is_valid_email_domain_entry(domain: &str) -> bool {
    if domain.is_empty()
        || domain.len() > 253
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
    {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Validates and normalizes `StatusPage` write columns (`privateUserSessionLengthInHours`,
/// `theme`, `visualTheme`, and `allowedSubscriberEmailDomains`) on create and update.
pub fn validate_status_page_write(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(session_len) = data.get("privateUserSessionLengthInHours") {
        if !session_len.is_null() {
            let valid_int = session_len
                .as_i64()
                .filter(|&v| (1..=MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS).contains(&v));
            if valid_int.is_none() {
                return Err(DbError::BadData(
                    PRIVATE_USER_SESSION_LENGTH_PROBLEM.to_string(),
                ));
            }
        }
    }

    if let Some(theme_val) = data.get("theme") {
        if !theme_val.is_null() {
            let Some(theme_str) = theme_val.as_str() else {
                return Err(DbError::BadData(STATUS_PAGE_THEME_PROBLEM.to_string()));
            };
            if !STATUS_PAGE_THEMES.contains(&theme_str) {
                return Err(DbError::BadData(STATUS_PAGE_THEME_PROBLEM.to_string()));
            }
        }
    }

    if let Some(visual_val) = data.get("visualTheme") {
        if !visual_val.is_null() {
            let Some(visual_str) = visual_val.as_str() else {
                return Err(DbError::BadData(
                    STATUS_PAGE_VISUAL_THEME_PROBLEM.to_string(),
                ));
            };
            if !STATUS_PAGE_VISUAL_THEMES.contains(&visual_str) {
                return Err(DbError::BadData(
                    STATUS_PAGE_VISUAL_THEME_PROBLEM.to_string(),
                ));
            }
        }
    }

    if let Some(domains_val) = data.get("allowedSubscriberEmailDomains") {
        if !domains_val.is_null() {
            let Some(raw) = domains_val.as_str() else {
                return Err(DbError::BadData(
                    "Allowed subscriber email domains must be a string.".to_string(),
                ));
            };
            let mut normalized: Vec<String> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for part in raw.split(['\n', ',', ';']) {
                let cleaned = part.trim().trim_start_matches('@').to_ascii_lowercase();
                if cleaned.is_empty() {
                    continue;
                }
                if !is_valid_email_domain_entry(&cleaned) {
                    return Err(DbError::BadData(format!(
                        "Invalid email domain \"{cleaned}\" in allowedSubscriberEmailDomains."
                    )));
                }
                if seen.insert(cleaned.clone()) {
                    normalized.push(cleaned);
                }
            }
            if normalized.is_empty() {
                data.insert("allowedSubscriberEmailDomains".to_string(), Value::Null);
            } else {
                data.insert(
                    "allowedSubscriberEmailDomains".to_string(),
                    Value::String(normalized.join("\n")),
                );
            }
        }
    }

    Ok(())
}

/// Internal `misc_data_props` key carrying server-computed `sendNextReportBy` from
/// `StatusPageHooks::on_before_create` / `on_before_update` into `on_create_permitted` /
/// `on_update_permitted` so plan/column update gates on `sendNextReportBy` are respected.
const STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY: &str = "__ou_status_page_send_next_report_by";

fn add_calendar_days_tz(dt: DateTime<Tz>, days: i64) -> DateTime<Tz> {
    let target_date = if days >= 0 {
        dt.date_naive()
            .checked_add_days(Days::new(days as u64))
            .unwrap_or_else(|| dt.date_naive())
    } else {
        dt.date_naive()
            .checked_sub_days(Days::new(days.unsigned_abs()))
            .unwrap_or_else(|| dt.date_naive())
    };
    let naive = target_date.and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(days)))
}

fn days_in_month_for_report(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let cur = NaiveDate::from_ymd_opt(year, month, 1);
    match (cur, next) {
        (Some(c), Some(n)) => u32::try_from((n - c).num_days()).unwrap_or(28),
        _ => 28,
    }
}

fn add_months_tz_for_report(dt: DateTime<Tz>, months: i32) -> DateTime<Tz> {
    let total_months = (dt.year() * 12 + (dt.month0() as i32)).saturating_add(months);
    let new_year = total_months.div_euclid(12);
    let new_month0 = total_months.rem_euclid(12) as u32;
    let max_day = days_in_month_for_report(new_year, new_month0 + 1);
    let new_day = dt.day().min(max_day);
    let naive = NaiveDate::from_ymd_opt(new_year, new_month0 + 1, new_day)
        .unwrap_or_else(|| dt.date_naive())
        .and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(i64::from(months) * 30)))
}

fn parse_report_recurring_spec(interval_json: Option<&Value>) -> (&str, i64) {
    let val_obj = interval_json.and_then(|v| v.get("value").or(Some(v)));
    let interval_type = val_obj
        .and_then(|v| v.get("intervalType"))
        .and_then(Value::as_str)
        .unwrap_or("Week");
    let count = val_obj
        .and_then(|v| v.get("intervalCount"))
        .and_then(|c| c.get("value").or(Some(c)))
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .max(1);
    (interval_type, count)
}

/// Computes the next calendar-aware, DST-preserving `StatusPage.sendNextReportBy`
/// strictly after `now` in `tz_name` (matching `StatusPageService.ts` and
/// `ou-workers::executors::status_page_subscribers::compute_initial_next_report_date`,
/// `#14446`).
pub fn compute_status_page_send_next_report_by(
    report_start_date_time: Option<DateTime<Utc>>,
    interval_json: Option<&Value>,
    tz_name: Option<&str>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let tz: Tz = tz_name
        .and_then(|s| s.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let (interval_type, count) = parse_report_recurring_spec(interval_json);

    let anchor = report_start_date_time.unwrap_or(now).with_timezone(&tz);
    let now_tz = now.with_timezone(&tz);
    if anchor > now_tz {
        return anchor.with_timezone(&Utc);
    }

    for step in 1..=2000i64 {
        let candidate = match interval_type {
            "Hour" | "Hours" => ou_tz::later(
                anchor,
                ChronoDuration::try_hours(count.saturating_mul(step)),
            ),
            "Day" | "Days" => add_calendar_days_tz(anchor, count.saturating_mul(step)),
            "Week" | "Weeks" => {
                add_calendar_days_tz(anchor, count.saturating_mul(step).saturating_mul(7))
            }
            "Month" | "Months" => add_months_tz_for_report(
                anchor,
                i32::try_from(count.saturating_mul(step)).unwrap_or(1),
            ),
            "Year" | "Years" => add_months_tz_for_report(
                anchor,
                i32::try_from(count.saturating_mul(step).saturating_mul(12)).unwrap_or(12),
            ),
            _ => add_calendar_days_tz(anchor, step.saturating_mul(7)),
        };
        if candidate > now_tz {
            return candidate.with_timezone(&Utc);
        }
    }
    add_calendar_days_tz(now_tz, 7).with_timezone(&Utc)
}

fn read_report_interval_field(data: &PgRow) -> Option<Value> {
    data.get("reportRecurringInterval")
        .or_else(|| data.get("reportRecurringTime"))
        .filter(|v| !v.is_null())
        .cloned()
}

fn stored_bool_value(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_i64().map(|v| v != 0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "t" | "yes" | "y" | "on" | "1" => Some(true),
            "false" | "f" | "no" | "n" | "off" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// `StatusPage` hooks (`StatusPageService`):
/// - On create: validates write settings (`privateUserSessionLengthInHours`, `theme`,
///   `visualTheme`, `allowedSubscriberEmailDomains`), enforces billing unpaid & Free-plan
///   limits, defaults `downtimeMonitorStatuses` to every non-operational `MonitorStatus` of
///   the project so new status pages count outages accurately (`#14443`), fills default bar color,
///   theme (`System`), visual theme (`Modern`), and subscriber footer text, computes
///   `sendNextReportBy` when reporting is enabled, and checks picked
///   `miscDataProps.ownerUsers` / `ownerTeams`.
/// - On update: validates write settings (`privateUserSessionLengthInHours`, `theme`,
///   `visualTheme`, `allowedSubscriberEmailDomains`) and recomputes or clears `sendNextReportBy`
///   when reporting settings change.
/// - On create success: seeds recommended `StatusPageHistoryChartBarColorRule` rows when
///   `miscDataProps.addRecommendedBarColorRules == true` (all-or-none) and attaches picked owners.
#[derive(Debug, Clone, Copy)]
pub struct StatusPageHooks {
    billing_enabled: bool,
    /// The status pages a project on the Free plan may have
    /// (`ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN`).
    free_plan_limit: u64,
}

impl Default for StatusPageHooks {
    fn default() -> Self {
        Self::new(false)
    }
}

impl StatusPageHooks {
    /// Creates `StatusPageHooks` configured with whether billing limits are enabled.
    pub const fn new(billing_enabled: bool) -> Self {
        Self {
            billing_enabled,
            free_plan_limit: ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN,
        }
    }

    /// The same, letting a project on the Free plan have `limit` status pages.
    pub const fn with_free_plan_limit(mut self, limit: u64) -> Self {
        self.free_plan_limit = limit;
        self
    }
}

#[async_trait]
impl ModelHooks for StatusPageHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Only this hook says when the next report is due, a stage later: never the request.
        create_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY);
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "The status page has no project.".to_string(),
            ));
        };

        validate_status_page_write(&mut create_by.data)?;

        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;
        if billing_enabled && !create_by.props.is_root && !create_by.props.is_master_admin {
            let mut is_free_plan = create_by.props.current_plan == Some(PlanType::Free);
            if let Some(project_table) = find_table("Project") {
                let mut pq = Map::new();
                pq.insert("_id".to_string(), Value::String(project_id.clone()));
                let mut psel = Map::new();
                psel.insert("planName".to_string(), Value::Bool(true));
                psel.insert(
                    "paymentProviderSubscriptionStatus".to_string(),
                    Value::Bool(true),
                );
                if let Some(project) = ctx
                    .service
                    .find_by(
                        project_table,
                        pq,
                        Some(&psel),
                        None,
                        0,
                        1,
                        &root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows
                    .into_iter()
                    .next()
                {
                    let sub_status = project
                        .get("paymentProviderSubscriptionStatus")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase);
                    if matches!(sub_status.as_deref(), Some("unpaid" | "past_due")) {
                        return Err(DbError::BadData(
                            UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE.to_string(),
                        ));
                    }
                    if project
                        .get("planName")
                        .and_then(Value::as_str)
                        .is_some_and(|p| p.eq_ignore_ascii_case("Free"))
                    {
                        is_free_plan = true;
                    }
                }
            }
            if is_free_plan {
                let mut count_q = Map::new();
                count_q.insert("projectId".to_string(), Value::String(project_id.clone()));
                let count = ctx
                    .service
                    .count_by(ctx.table, count_q, None, &root_no_hooks(), false)
                    .await?
                    .count;
                if count >= self.free_plan_limit {
                    return Err(DbError::BadData(
                        FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE.to_string(),
                    ));
                }
            }
        }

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

        // Normalize `reportRecurringTime` alias onto the real `reportRecurringInterval` column.
        if let Some(alias_interval) = create_by.data.remove("reportRecurringTime") {
            if !create_by.data.contains_key("reportRecurringInterval") {
                create_by
                    .data
                    .insert("reportRecurringInterval".to_string(), alias_interval);
            }
        }

        if stored_bool_value(create_by.data.get("isReportEnabled")) == Some(true)
            && create_by
                .data
                .get("sendNextReportBy")
                .is_none_or(Value::is_null)
        {
            let start = parse_timestamp(create_by.data.get("reportStartDateTime"));
            let interval = read_report_interval_field(&create_by.data);
            let tz = extract_str(create_by.data.get("reportTimezone"));
            let next_report = compute_status_page_send_next_report_by(
                start,
                interval.as_ref(),
                tz.as_deref(),
                Utc::now(),
            );
            create_by.misc_data_props.insert(
                STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY.to_string(),
                Value::String(next_report.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if let Some(next_val) = on_create
            .create_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY)
        {
            on_create
                .create_by
                .data
                .insert("sendNextReportBy".to_string(), next_val);
        }
        Ok(())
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

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook says when the next report is due, a stage later: never the request.
        update_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY);
        validate_status_page_write(&mut update_by.data)?;

        // Normalize `reportRecurringTime` alias onto `reportRecurringInterval`.
        if let Some(alias_interval) = update_by.data.remove("reportRecurringTime") {
            if !update_by.data.contains_key("reportRecurringInterval") {
                update_by
                    .data
                    .insert("reportRecurringInterval".to_string(), alias_interval);
            }
        }

        let report_schedule_touched = update_by.data.contains_key("isReportEnabled")
            || update_by.data.contains_key("reportStartDateTime")
            || update_by.data.contains_key("reportRecurringInterval")
            || update_by.data.contains_key("reportTimezone");
        let caller_wrote_send_next = update_by.data.contains_key("sendNextReportBy");

        if report_schedule_touched && !caller_wrote_send_next {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("isReportEnabled".to_string(), Value::Bool(true));
            select.insert("reportStartDateTime".to_string(), Value::Bool(true));
            select.insert("reportRecurringInterval".to_string(), Value::Bool(true));
            select.insert("reportTimezone".to_string(), Value::Bool(true));

            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let stored = matched.first();

            let effective_enabled = if update_by.data.contains_key("isReportEnabled") {
                stored_bool_value(update_by.data.get("isReportEnabled")).unwrap_or(false)
            } else {
                stored
                    .and_then(|row| stored_bool_value(row.get("isReportEnabled")))
                    .unwrap_or(false)
            };

            if !effective_enabled {
                if update_by.data.contains_key("isReportEnabled") {
                    update_by
                        .misc_data_props
                        .insert(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY.to_string(), Value::Null);
                }
            } else {
                let effective_start = if update_by.data.contains_key("reportStartDateTime") {
                    parse_timestamp(update_by.data.get("reportStartDateTime"))
                } else {
                    stored.and_then(|row| parse_timestamp(row.get("reportStartDateTime")))
                };
                let effective_interval = if update_by.data.contains_key("reportRecurringInterval") {
                    read_report_interval_field(&update_by.data)
                } else {
                    stored.and_then(read_report_interval_field)
                };
                let effective_tz = if update_by.data.contains_key("reportTimezone") {
                    extract_str(update_by.data.get("reportTimezone"))
                } else {
                    stored.and_then(|row| extract_str(row.get("reportTimezone")))
                };
                let next_report = compute_status_page_send_next_report_by(
                    effective_start,
                    effective_interval.as_ref(),
                    effective_tz.as_deref(),
                    Utc::now(),
                );
                update_by.misc_data_props.insert(
                    STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY.to_string(),
                    Value::String(next_report.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(next_val) = update_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY)
        {
            update_by
                .data
                .insert("sendNextReportBy".to_string(), next_val);
        }
        Ok(())
    }
}

// ============================================================================
// Shared relation-key helper & StatusPageResourceHooks (#14443 Finding 9)
// ============================================================================

/// Reads an ID from either the ID column (`id_key`) or relation key (`rel_key`),
/// rejecting disagreement when both are present and non-null, and normalizing
/// into `id_key`.
fn read_consistent_relation_into(
    data: &mut PgRow,
    id_key: &str,
    rel_key: &str,
    label: &str,
) -> Result<(bool, Option<String>), DbError> {
    let touched = data.contains_key(id_key) || data.contains_key(rel_key);
    let from_id = data.get(id_key).and_then(ou_db_pg::relation_id::read);
    let from_rel = data.get(rel_key).and_then(ou_db_pg::relation_id::read);
    if let (Some(a), Some(b)) = (&from_id, &from_rel) {
        if !a.eq_ignore_ascii_case(b) {
            return Err(DbError::BadData(format!(
                "{label} ID mismatch between {id_key} and {rel_key}."
            )));
        }
    }
    let resolved = from_id.or(from_rel);
    if let Some(ref id) = resolved {
        data.insert(id_key.to_string(), Value::String(id.clone()));
    }
    Ok((touched, resolved))
}

pub const STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE: &str =
    "A status page resource shows a monitor or a monitor group, not both. Send one of them.";
pub const STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE: &str =
    "A status page resource needs a monitor or a monitor group to show, and this one has neither. Send the monitor or the monitor group it shows.";
pub const STATUS_PAGE_RESOURCE_TARGET_CLEARED_MESSAGE: &str =
    "A status page resource needs a monitor or a monitor group to show, and this change leaves it with neither. Send the monitor or the monitor group it shows in the same change.";

fn duplicate_status_page_resource_error(is_monitor: bool) -> DbError {
    let thing = if is_monitor {
        "monitor"
    } else {
        "monitor group"
    };
    DbError::BadData(format!(
        "This {thing} is already added to this status page. A {thing} can only be added once so it is not shown twice to your customers."
    ))
}

/// Validates target exclusivity & presence for a `StatusPageResource` create write.
pub fn validate_status_page_resource_targets_on_create(
    data: &mut PgRow,
) -> Result<(Option<String>, Option<String>), DbError> {
    let (_, monitor_id) = read_consistent_relation_into(data, "monitorId", "monitor", "Monitor")?;
    let (_, monitor_group_id) =
        read_consistent_relation_into(data, "monitorGroupId", "monitorGroup", "Monitor Group")?;
    if monitor_id.is_some() && monitor_group_id.is_some() {
        return Err(DbError::BadData(
            STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE.to_string(),
        ));
    }
    if monitor_id.is_none() && monitor_group_id.is_none() {
        return Err(DbError::BadData(
            STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE.to_string(),
        ));
    }
    Ok((monitor_id, monitor_group_id))
}

/// `StatusPageResource` hooks (`StatusPageResourceService`):
/// - Enforces single target (monitor XOR monitor group), rejects duplicates per status page,
///   appends `order` on create, prevents clearing targets on update, and requires `_id` on
///   non-root delete.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageResourceHooks;

#[async_trait]
impl ModelHooks for StatusPageResourceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (_, status_page_id) = read_consistent_relation_into(
            &mut create_by.data,
            "statusPageId",
            "statusPage",
            "Status Page",
        )?;
        let Some(status_page_id) = status_page_id else {
            return Err(DbError::BadData(
                "Status Page Resource statusPageId is required".to_string(),
            ));
        };

        let (monitor_id, monitor_group_id) =
            validate_status_page_resource_targets_on_create(&mut create_by.data)?;

        let mut dup_q = Map::new();
        dup_q.insert(
            "statusPageId".to_string(),
            Value::String(status_page_id.clone()),
        );
        let is_monitor = if let Some(ref mid) = monitor_id {
            dup_q.insert("monitorId".to_string(), Value::String(mid.clone()));
            true
        } else if let Some(ref mgid) = monitor_group_id {
            dup_q.insert("monitorGroupId".to_string(), Value::String(mgid.clone()));
            false
        } else {
            true
        };
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        let existing = ctx
            .service
            .find_by(
                ctx.table,
                dup_q,
                Some(&sel),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows;
        if !existing.is_empty() {
            return Err(duplicate_status_page_resource_error(is_monitor));
        }

        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            scope.insert("statusPageId".to_string(), Value::String(status_page_id));
            // Node's getOrderList: a resource in no group goes after the page's other
            // resources in no group, not after every resource of the page.
            let group = create_by
                .data
                .get("statusPageGroupId")
                .or_else(|| create_by.data.get("statusPageGroup"))
                .and_then(ou_db_pg::relation_id::read)
                .map_or_else(|| json!({ "_type": "IsNull" }), Value::String);
            scope.insert("statusPageGroupId".to_string(), group);
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let (touched_monitor, new_monitor_id) =
            read_consistent_relation_into(&mut update_by.data, "monitorId", "monitor", "Monitor")?;
        let (touched_group, new_group_id) = read_consistent_relation_into(
            &mut update_by.data,
            "monitorGroupId",
            "monitorGroup",
            "Monitor Group",
        )?;
        if new_monitor_id.is_some() && new_group_id.is_some() {
            return Err(DbError::BadData(
                STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE.to_string(),
            ));
        }
        // Switching target kind clears the opposite target column automatically.
        if new_monitor_id.is_some() {
            update_by
                .data
                .insert("monitorGroupId".to_string(), Value::Null);
            update_by.data.remove("monitorGroup");
        } else if new_group_id.is_some() {
            update_by.data.insert("monitorId".to_string(), Value::Null);
            update_by.data.remove("monitor");
        }

        if touched_monitor || touched_group {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("statusPageId".to_string(), Value::Bool(true));
            sel.insert("monitorId".to_string(), Value::Bool(true));
            sel.insert("monitorGroupId".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&sel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            for row in rows {
                let row_id = row
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                let page_id = row
                    .get("statusPageId")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                let effective_monitor = if new_monitor_id.is_some() {
                    new_monitor_id.clone()
                } else if new_group_id.is_some() || touched_monitor {
                    None
                } else {
                    row.get("monitorId").and_then(ou_db_pg::relation_id::read)
                };
                let effective_group = if new_group_id.is_some() {
                    new_group_id.clone()
                } else if new_monitor_id.is_some() || touched_group {
                    None
                } else {
                    row.get("monitorGroupId")
                        .and_then(ou_db_pg::relation_id::read)
                };
                if effective_monitor.is_none() && effective_group.is_none() {
                    return Err(DbError::BadData(
                        STATUS_PAGE_RESOURCE_TARGET_CLEARED_MESSAGE.to_string(),
                    ));
                }
                if !page_id.is_empty() {
                    let mut dup_q = Map::new();
                    dup_q.insert("statusPageId".to_string(), Value::String(page_id));
                    let is_monitor = if let Some(ref mid) = effective_monitor {
                        dup_q.insert("monitorId".to_string(), Value::String(mid.clone()));
                        true
                    } else if let Some(ref mgid) = effective_group {
                        dup_q.insert("monitorGroupId".to_string(), Value::String(mgid.clone()));
                        false
                    } else {
                        continue;
                    };
                    let mut dup_sel = Map::new();
                    dup_sel.insert("_id".to_string(), Value::Bool(true));
                    let dups = ctx
                        .service
                        .find_by(
                            ctx.table,
                            dup_q,
                            Some(&dup_sel),
                            None,
                            0,
                            10,
                            &root_no_hooks(),
                            false,
                        )
                        .await?
                        .rows;
                    if dups.iter().any(|d| {
                        d.get("_id")
                            .and_then(ou_db_pg::relation_id::read)
                            .is_some_and(|id| !id.eq_ignore_ascii_case(&row_id))
                    }) {
                        return Err(duplicate_status_page_resource_error(is_monitor));
                    }
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && !delete_by.query.contains_key("_id") {
            return Err(DbError::BadData(
                "_id should be present when deleting status page resource. Please try the delete with objectId"
                    .to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ============================================================================
// StatusPageGroupHooks (#14443 Finding 9)
// ============================================================================

pub const STATUS_PAGE_GROUP_MAX_NESTING_DEPTH: usize = 10;
pub const STATUS_PAGE_GROUP_AGGREGATIONS: &[&str] =
    &["Worst Status", "Partial Outage", "Threshold", "Best Status"];

/// Validates `statusAggregation` and `offlineThresholdPercent` on `StatusPageGroup` writes.
pub fn validate_status_page_group_aggregation(data: &PgRow) -> Result<(), DbError> {
    if let Some(agg) = data.get("statusAggregation") {
        if !agg.is_null() {
            let valid = agg
                .as_str()
                .is_some_and(|s| STATUS_PAGE_GROUP_AGGREGATIONS.contains(&s));
            if !valid {
                return Err(DbError::BadData(format!(
                    "Status Aggregation must be one of: {}.",
                    STATUS_PAGE_GROUP_AGGREGATIONS.join(", ")
                )));
            }
        }
    }
    if let Some(thresh) = data.get("offlineThresholdPercent") {
        if !thresh.is_null() {
            let valid_num = match thresh {
                Value::Number(n) => n.as_i64().filter(|&v| (1..=100).contains(&v)),
                Value::String(s) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        trimmed
                            .parse::<i64>()
                            .ok()
                            .filter(|&v| (1..=100).contains(&v))
                    }
                }
                _ => None,
            };
            if valid_num.is_none() {
                return Err(DbError::BadData(
                    "Offline Threshold (%) must be a whole number between 1 and 100.".to_string(),
                ));
            }
        }
    }
    Ok(())
}

/// Pure parent-chain cycle and nesting-depth check matching `StatusPageGroupService.assertParentIsValid`.
pub fn validate_group_parent_chain(
    group_id: Option<&str>,
    parent_id: &str,
    groups_on_page: &[(String, Option<String>)],
) -> Result<(), DbError> {
    if group_id.is_some_and(|gid| gid.eq_ignore_ascii_case(parent_id)) {
        return Err(DbError::BadData(
            "A group cannot be its own parent group.".to_string(),
        ));
    }
    let parent_by_id: HashMap<String, Option<String>> = groups_on_page
        .iter()
        .map(|(id, p)| {
            (
                id.to_ascii_lowercase(),
                p.as_ref().map(|s| s.to_ascii_lowercase()),
            )
        })
        .collect();
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for (id, parent) in &parent_by_id {
        if let Some(p) = parent {
            children_by_parent
                .entry(p.clone())
                .or_default()
                .push(id.clone());
        }
    }

    // Walk ancestors of `parent_id` (stopping on cycle to prevent infinite loop).
    let parent_lower = parent_id.to_ascii_lowercase();
    let group_lower = group_id.map(str::to_ascii_lowercase);
    let mut ancestors: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(parent_lower.clone());
    let mut cursor = parent_by_id.get(&parent_lower).and_then(Clone::clone);
    while let Some(anc) = cursor {
        if !visited.insert(anc.clone()) {
            break;
        }
        ancestors.push(anc.clone());
        cursor = parent_by_id.get(&anc).and_then(Clone::clone);
    }

    if let Some(ref gl) = group_lower {
        if ancestors.iter().any(|a| a == gl) {
            return Err(DbError::BadData(
                "This group cannot be nested under one of its own sub groups.".to_string(),
            ));
        }
    }

    // Compute deepest descendant offset of `group_id` if moving an existing group.
    let mut deepest_descendant_offset: usize = 0;
    if let Some(ref gl) = group_lower {
        let mut stack: Vec<(String, usize)> = vec![(gl.clone(), 0)];
        let mut seen_desc: HashSet<String> = HashSet::new();
        seen_desc.insert(gl.clone());
        while let Some((node, offset)) = stack.pop() {
            deepest_descendant_offset = deepest_descendant_offset.max(offset);
            if let Some(kids) = children_by_parent.get(&node) {
                for kid in kids {
                    if seen_desc.insert(kid.clone()) {
                        stack.push((kid.clone(), offset + 1));
                    }
                }
            }
        }
    }

    let depth_of_new_parent = ancestors.len() + 1;
    if depth_of_new_parent + deepest_descendant_offset >= STATUS_PAGE_GROUP_MAX_NESTING_DEPTH {
        return Err(DbError::BadData(format!(
            "Status page groups can only be nested {STATUS_PAGE_GROUP_MAX_NESTING_DEPTH} levels deep."
        )));
    }
    Ok(())
}

/// `StatusPageGroup` hooks (`StatusPageGroupService`):
/// - Validates `statusAggregation` and `offlineThresholdPercent`.
/// - Validates `parentStatusPageGroupId` (not self, exists on same status page, no cycle,
///   depth < 10 levels including moved subtree).
/// - Appends `order` on create and requires `_id` on non-root delete.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageGroupHooks;

impl StatusPageGroupHooks {
    async fn assert_parent_valid(
        ctx: HookContext<'_>,
        group_id: Option<&str>,
        parent_id: &str,
        status_page_id: &str,
    ) -> Result<(), DbError> {
        if group_id.is_some_and(|gid| gid.eq_ignore_ascii_case(parent_id)) {
            return Err(DbError::BadData(
                "A group cannot be its own parent group.".to_string(),
            ));
        }
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(parent_id.to_string()));
        let mut psel = Map::new();
        psel.insert("_id".to_string(), Value::Bool(true));
        psel.insert("statusPageId".to_string(), Value::Bool(true));
        let parent = ctx
            .service
            .find_by(
                ctx.table,
                pq,
                Some(&psel),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| DbError::BadData("Parent group not found.".to_string()))?;

        let parent_page_id = parent
            .get("statusPageId")
            .and_then(ou_db_pg::relation_id::read)
            .unwrap_or_default();
        if !parent_page_id.eq_ignore_ascii_case(status_page_id) {
            return Err(DbError::BadData(
                "Parent group must belong to the same status page.".to_string(),
            ));
        }

        let mut gq = Map::new();
        gq.insert(
            "statusPageId".to_string(),
            Value::String(status_page_id.to_string()),
        );
        let mut gsel = Map::new();
        gsel.insert("_id".to_string(), Value::Bool(true));
        gsel.insert("parentStatusPageGroupId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                gq,
                Some(&gsel),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows;
        let pairs: Vec<(String, Option<String>)> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
                let pid = row
                    .get("parentStatusPageGroupId")
                    .and_then(ou_db_pg::relation_id::read);
                Some((id, pid))
            })
            .collect();
        validate_group_parent_chain(group_id, parent_id, &pairs)
    }
}

#[async_trait]
impl ModelHooks for StatusPageGroupHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (_, status_page_id) = read_consistent_relation_into(
            &mut create_by.data,
            "statusPageId",
            "statusPage",
            "Status Page",
        )?;
        let Some(status_page_id) = status_page_id else {
            return Err(DbError::BadData(
                "Status Page Group statusPageId is required".to_string(),
            ));
        };

        validate_status_page_group_aggregation(&create_by.data)?;

        let (_, parent_id) = read_consistent_relation_into(
            &mut create_by.data,
            "parentStatusPageGroupId",
            "parentStatusPageGroup",
            "Parent Group",
        )?;
        if let Some(ref pid) = parent_id {
            Self::assert_parent_valid(ctx, None, pid, &status_page_id).await?;
        }

        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            scope.insert("statusPageId".to_string(), Value::String(status_page_id));
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_status_page_group_aggregation(&update_by.data)?;
        let (_, new_parent_id) = read_consistent_relation_into(
            &mut update_by.data,
            "parentStatusPageGroupId",
            "parentStatusPageGroup",
            "Parent Group",
        )?;
        if let Some(ref parent_id) = new_parent_id {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("statusPageId".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&sel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            for row in rows {
                let row_id = row.get("_id").and_then(ou_db_pg::relation_id::read);
                let page_id = row
                    .get("statusPageId")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                if !page_id.is_empty() {
                    Self::assert_parent_valid(ctx, row_id.as_deref(), parent_id, &page_id).await?;
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && !delete_by.query.contains_key("_id") {
            return Err(DbError::BadData(
                "_id should be present when deleting status page group. Please try the delete with objectId"
                    .to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ============================================================================
// PrivateUserHooks for StatusPagePrivateUser, DashboardPrivateUser, FormPrivateUser
// (#14443 Finding 10)
// ============================================================================

pub const MINIMUM_PASSWORD_LENGTH: usize = 15;
pub const MAXIMUM_PASSWORD_LENGTH: usize = 100;
const PRIVATE_USER_RESET_LINK_LIFETIME_DAYS: i64 = 1;

fn is_valid_email_str(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

/// Normalizes `data["email"]` (plain string or `{ "_type": "Email", "value": ... }`) to
/// trimmed lowercase, rejecting malformed non-empty email strings.
pub fn normalize_private_user_email(data: &mut PgRow) -> Result<Option<String>, DbError> {
    let Some(val) = data.get("email") else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = extract_str(Some(val)) else {
        return Err(DbError::BadData("Invalid email address.".to_string()));
    };
    let normalized = raw.trim().to_ascii_lowercase();
    if !is_valid_email_str(&normalized) {
        return Err(DbError::BadData("Invalid email address.".to_string()));
    }
    data.insert("email".to_string(), Value::String(normalized.clone()));
    Ok(Some(normalized))
}

fn is_already_hashed_password(val: &Value) -> bool {
    match val {
        Value::String(s) => {
            s.starts_with("scrypt$") || (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        }
        Value::Object(obj) => {
            obj.get("isHashed").and_then(Value::as_bool) == Some(true)
                || obj
                    .get("value")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.starts_with("scrypt$"))
        }
        _ => false,
    }
}

fn is_predictable_password(password: &str) -> bool {
    if password.trim().is_empty() {
        return true;
    }
    let lower = password.to_lowercase();
    let stripped: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
    let comparable = if stripped.is_empty() {
        lower
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    } else {
        stripped
    };
    if comparable.is_empty() {
        return true;
    }
    // Check simple repeated unit pattern (`^(.{1,14})\1+$`).
    let chars: Vec<char> = comparable.chars().collect();
    for unit_len in 1..=14usize.min(chars.len() / 2) {
        if chars.len().is_multiple_of(unit_len)
            && chars
                .chunks(unit_len)
                .all(|chunk| chunk == &chars[..unit_len])
        {
            return true;
        }
    }
    let without_trailing_digits = comparable.trim_end_matches(|c: char| c.is_ascii_digit());
    const COMMON: &[&str] = &[
        "password",
        "oneuptime",
        "letmein",
        "iloveyou",
        "welcome",
        "admin",
        "changeme",
    ];
    if COMMON.contains(&without_trailing_digits) {
        return true;
    }
    const SEQUENCES: &[&str] = &[
        "0123456789",
        "abcdefghijklmnopqrstuvwxyz",
        "qwertyuiopasdfghjklzxcvbnm",
    ];
    for seq in SEQUENCES {
        let fwd = seq.repeat(10);
        let rev: String = seq.chars().rev().collect::<String>().repeat(10);
        if fwd.contains(&comparable) || rev.contains(&comparable) {
            return true;
        }
    }
    false
}

/// Validates a new plaintext password against Node's `NewPasswordRule` (`Types/Password.ts`).
/// Already-hashed values and absent/null passwords pass unchanged.
pub fn validate_new_password(value: Option<&Value>) -> Result<(), DbError> {
    let Some(val) = value else {
        return Ok(());
    };
    if val.is_null() || is_already_hashed_password(val) {
        return Ok(());
    }
    let raw = match val {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => match obj.get("value").and_then(Value::as_str) {
            Some(s) => s,
            None => return Err(DbError::BadData("Password must be a string.".to_string())),
        },
        _ => return Err(DbError::BadData("Password must be a string.".to_string())),
    };
    if raw.is_empty() {
        return Ok(());
    }
    if raw.trim().is_empty() {
        return Err(DbError::BadData("Password cannot be blank.".to_string()));
    }
    let len = raw.chars().count();
    if len < MINIMUM_PASSWORD_LENGTH {
        return Err(DbError::BadData(format!(
            "Password must be at least {MINIMUM_PASSWORD_LENGTH} characters."
        )));
    }
    if len > MAXIMUM_PASSWORD_LENGTH {
        return Err(DbError::BadData(format!(
            "Password cannot be more than {MAXIMUM_PASSWORD_LENGTH} characters."
        )));
    }
    if is_predictable_password(raw) {
        return Err(DbError::BadData(
            "Choose a less predictable password. Try a few unrelated words.".to_string(),
        ));
    }
    Ok(())
}

/// Which private-user table [`PrivateUserHooks`] is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateUserTableKind {
    StatusPage,
    Dashboard,
    Form,
}

impl PrivateUserTableKind {
    const fn parent_keys(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::StatusPage => ("statusPageId", "statusPage", "Status Page"),
            Self::Dashboard => ("dashboardId", "dashboard", "Dashboard"),
            Self::Form => ("formId", "form", "Form"),
        }
    }

    const fn parent_table(self) -> &'static str {
        match self {
            Self::StatusPage => "StatusPage",
            Self::Dashboard => "Dashboard",
            Self::Form => "Form",
        }
    }

    const fn session_table(self) -> &'static str {
        match self {
            Self::StatusPage => "StatusPagePrivateUserSession",
            Self::Dashboard => "DashboardPrivateUserSession",
            Self::Form => "FormPrivateUserSession",
        }
    }

    const fn session_user_fk(self) -> &'static str {
        match self {
            Self::StatusPage => "statusPagePrivateUserId",
            Self::Dashboard => "dashboardPrivateUserId",
            Self::Form => "formPrivateUserId",
        }
    }

    const fn has_password_column(self) -> bool {
        matches!(self, Self::Dashboard | Self::Form)
    }

    const fn has_magic_link_columns(self) -> bool {
        matches!(self, Self::StatusPage)
    }

    /// The resource as the invitations name it.
    const fn invited_to(self) -> PrivateUserResource {
        match self {
            Self::StatusPage => PrivateUserResource::StatusPage,
            Self::Dashboard => PrivateUserResource::Dashboard,
            Self::Form => PrivateUserResource::Form,
        }
    }

    const fn already_invited_message(self) -> &'static str {
        match self {
            Self::StatusPage => "This user is already invited to this status page.",
            Self::Dashboard => "This person is already a private user of this dashboard.",
            Self::Form => "This person is already a private user of this form.",
        }
    }
}

#[derive(Debug, Clone)]
struct PrivateUserUpdateCarry {
    password_changed: bool,
}

/// Shared lifecycle hooks for `StatusPagePrivateUser`, `DashboardPrivateUser`, and
/// `FormPrivateUser` (`#14443 Finding 10`):
/// - Normalizes `email` to lowercase and rejects duplicate emails per parent resource.
/// - Enforces `NewPasswordRule` when a plaintext password is provided.
/// - Stamps `hasPassword` on `DashboardPrivateUser` / `FormPrivateUser`.
/// - On create success (when `!isSsoUser` and parent does not require SSO), generates a
///   CSPRNG invite/set-password token, hashes it with `legacy_hash_bare` (matching
///   `ou-auth::account_links::hash_link_token`), and persists `resetPasswordToken` &
///   `resetPasswordExpires` (+1 day).
/// - Clears reset/magic tokens when email or password changes, and revokes active
///   private sessions on password change or user deletion.
#[derive(Debug, Clone)]
pub struct PrivateUserHooks {
    kind: PrivateUserTableKind,
    invitations: PrivateUserInvitationsRelay,
}

impl PrivateUserHooks {
    pub fn new(kind: PrivateUserTableKind) -> Self {
        Self {
            kind,
            invitations: PrivateUserInvitationsRelay::default(),
        }
    }

    /// The same, the invitation a new private user is emailed counted and sent through
    /// `invitations` once the app fills it (`PrivateUserServiceBase`).
    pub fn with_invitations(mut self, invitations: PrivateUserInvitationsRelay) -> Self {
        self.invitations = invitations;
        self
    }

    /// The project and the single-sign-on rule of the resource `parent_id`, as the invitation
    /// reads them; `None` for a resource that is gone.
    async fn invitation_resource(
        &self,
        ctx: HookContext<'_>,
        parent_id: &str,
    ) -> Result<Option<(String, bool)>, DbError> {
        let Some(parent_table) = find_table(self.kind.parent_table()) else {
            return Ok(None);
        };
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(parent_id.to_string()));
        let mut select = Map::new();
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("requireSsoForLogin".to_string(), Value::Bool(true));
        let row = ctx
            .service
            .find_by(
                parent_table,
                query,
                Some(&select),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next();
        Ok(row.and_then(|row| {
            let project_id = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
            let require_sso = row
                .get("requireSsoForLogin")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some((project_id, require_sso))
        }))
    }

    async fn revoke_sessions_for_users(
        &self,
        ctx: HookContext<'_>,
        user_ids: &[Uuid],
        reason: &str,
    ) -> Result<(), DbError> {
        if user_ids.is_empty() {
            return Ok(());
        }
        let Some(session_table) = find_table(self.kind.session_table()) else {
            return Ok(());
        };
        let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        for user_id in user_ids {
            let mut q = Map::new();
            q.insert(
                self.kind.session_user_fk().to_string(),
                Value::String(user_id.to_string()),
            );
            q.insert("isRevoked".to_string(), Value::Bool(false));
            let mut upd = PgRow::new();
            upd.insert("isRevoked".to_string(), Value::Bool(true));
            upd.insert("revokedAt".to_string(), Value::String(now_iso.clone()));
            upd.insert(
                "revokedReason".to_string(),
                Value::String(reason.to_string()),
            );
            // With the session table's own hooks: the audit log says how each ended.
            ctx.service
                .update_by(
                    session_table,
                    UpdateBy::new(q, upd, InteractionProps::root()),
                )
                .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for PrivateUserHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let email = normalize_private_user_email(&mut create_by.data)?;
        validate_new_password(create_by.data.get("password"))?;

        let (id_key, rel_key, label) = self.kind.parent_keys();
        let (_, parent_id) =
            read_consistent_relation_into(&mut create_by.data, id_key, rel_key, label)?;

        if let (Some(email_norm), Some(pid)) = (email, parent_id) {
            let mut q = Map::new();
            q.insert(id_key.to_string(), Value::String(pid));
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("email".to_string(), Value::Bool(true));
            let existing = ctx
                .service
                .find_by(
                    ctx.table,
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
            if existing.iter().any(|row| {
                extract_str(row.get("email"))
                    .is_some_and(|e| e.trim().eq_ignore_ascii_case(&email_norm))
            }) {
                return Err(DbError::BadData(
                    self.kind.already_invited_message().to_string(),
                ));
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if self.kind.has_password_column() {
            let has_pw = !is_missing_str(on_create.create_by.data.get("password"));
            on_create
                .create_by
                .data
                .insert("hasPassword".to_string(), Value::Bool(has_pw));
        }

        // The invitation the create emails, counted in the resource's project before anything
        // is written (`assertTeamMaySend`, #10179): none for a user single sign-on adds, or of a
        // resource that takes only single sign-on.
        let Some(invitations) = self.invitations.get() else {
            return Ok(());
        };
        let data = &on_create.create_by.data;
        let is_sso = data
            .get("isSsoUser")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let email = extract_str(data.get("email")).map(|email| email.trim().to_string());
        let (id_key, _, _) = self.kind.parent_keys();
        let parent_id = data.get(id_key).and_then(ou_db_pg::relation_id::read);
        let (Some(email), Some(parent_id), false) = (email, parent_id, is_sso) else {
            return Ok(());
        };
        if email.is_empty() {
            return Ok(());
        }
        let Some((project_id, false)) = self.invitation_resource(ctx, &parent_id).await? else {
            return Ok(());
        };
        let decision = invitations
            .decide(self.kind.invited_to(), &project_id, &parent_id, &email)
            .await?;
        on_create.carry_forward = CarryForward::new(InvitationCarry {
            decision: Some(decision),
            resource_id: parent_id,
            is_sending: false,
        });
        Ok(())
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        // A create that failed before its invitation went out gives its count back.
        let Some(on_create) = on_create else {
            return;
        };
        let Some(carry) = on_create.carry_forward.take::<InvitationCarry>() else {
            return;
        };
        if carry.is_sending {
            return;
        }
        if let (Some(InvitationDecision::Send(count)), Some(invitations)) =
            (carry.decision, self.invitations.get())
        {
            invitations
                .give_back(self.kind.invited_to(), &carry.resource_id, count)
                .await;
        }
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        // From here on the invitation may have gone out (`onCreateError`).
        let mut sends_invitation = false;
        if let Some(carry) = on_create.carry_forward.get_mut::<InvitationCarry>() {
            carry.is_sending = true;
            match carry.decision {
                // Emailed for this status page within the window (#10259): the user is kept,
                // with no link minted and no invitation sent.
                Some(InvitationDecision::AlreadySent) => return Ok(created),
                Some(InvitationDecision::Send(_)) => sends_invitation = true,
                None => {}
            }
        }
        let is_sso = created
            .get("isSsoUser")
            .and_then(Value::as_bool)
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get("isSsoUser")
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        if is_sso {
            return Ok(created);
        }
        let Some(user_id) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };
        let (id_key, _, _) = self.kind.parent_keys();
        let Some(parent_id) = created
            .get(id_key)
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get(id_key)
                    .and_then(ou_db_pg::relation_id::read)
            })
        else {
            return Ok(created);
        };

        // Only mint an invite/set-password token when the parent resource allows password login.
        let mut require_sso = false;
        if let Some(parent_table) = find_table(self.kind.parent_table()) {
            let mut pq = Map::new();
            pq.insert("_id".to_string(), Value::String(parent_id.clone()));
            let mut psel = Map::new();
            psel.insert("requireSsoForLogin".to_string(), Value::Bool(true));
            if let Some(parent_row) = ctx
                .service
                .find_by(
                    parent_table,
                    pq,
                    Some(&psel),
                    None,
                    0,
                    1,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows
                .into_iter()
                .next()
            {
                require_sso = parent_row
                    .get("requireSsoForLogin")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
        }
        if require_sso {
            return Ok(created);
        }

        // Only mint a fresh invite token if the create did not already supply one.
        if is_missing_str(created.get("resetPasswordToken"))
            && is_missing_str(on_create.create_by.data.get("resetPasswordToken"))
        {
            let raw_token = Uuid::new_v4().to_string();
            let token_hash = legacy_hash_bare(&raw_token, ctx.service.encryption_secret());
            let expires_iso = (Utc::now()
                + ChronoDuration::days(PRIVATE_USER_RESET_LINK_LIFETIME_DAYS))
            .to_rfc3339_opts(SecondsFormat::Millis, true);

            let mut uq = Map::new();
            uq.insert("_id".to_string(), Value::String(user_id));
            let mut upd = PgRow::new();
            upd.insert(
                "resetPasswordToken".to_string(),
                Value::String(token_hash.clone()),
            );
            upd.insert(
                "resetPasswordExpires".to_string(),
                Value::String(expires_iso.clone()),
            );
            if ctx
                .service
                .update_by(ctx.table, UpdateBy::new(uq, upd, root_no_hooks()))
                .await
                .is_ok()
            {
                created.insert("resetPasswordToken".to_string(), Value::String(token_hash));
                created.insert(
                    "resetPasswordExpires".to_string(),
                    Value::String(expires_iso),
                );
                // The invitation, with the link's token, which only the email ever holds.
                let email = extract_str(created.get("email"))
                    .or_else(|| extract_str(on_create.create_by.data.get("email")))
                    .map(|email| email.trim().to_string());
                if let (true, Some(invitations), Some(email)) =
                    (sends_invitation, self.invitations.get(), email)
                {
                    let invitations = Arc::clone(invitations);
                    let invitation = PrivateUserInvitation {
                        kind: self.kind.invited_to(),
                        resource_id: parent_id.clone(),
                        email,
                        token: raw_token,
                    };
                    tokio::spawn(async move { invitations.send(invitation).await });
                }
            }
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let new_email = normalize_private_user_email(&mut update_by.data)?;
        validate_new_password(update_by.data.get("password"))?;
        let password_changed = !is_missing_str(update_by.data.get("password"));

        let (id_key, _, _) = self.kind.parent_keys();
        if let Some(ref email_norm) = new_email {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert(id_key.to_string(), Value::Bool(true));
            sel.insert("email".to_string(), Value::Bool(true));
            let targets = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&sel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            let mut email_actually_changed = false;
            for target in targets {
                let target_id = target
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                let prev_email = extract_str(target.get("email"));
                if prev_email
                    .as_deref()
                    .is_none_or(|e| !e.trim().eq_ignore_ascii_case(email_norm))
                {
                    email_actually_changed = true;
                }
                if let Some(parent_id) = target.get(id_key).and_then(ou_db_pg::relation_id::read) {
                    let mut dup_q = Map::new();
                    dup_q.insert(id_key.to_string(), Value::String(parent_id));
                    let mut dup_sel = Map::new();
                    dup_sel.insert("_id".to_string(), Value::Bool(true));
                    dup_sel.insert("email".to_string(), Value::Bool(true));
                    let peers = ctx
                        .service
                        .find_by(
                            ctx.table,
                            dup_q,
                            Some(&dup_sel),
                            None,
                            0,
                            LIMIT_PER_PROJECT,
                            &root_no_hooks(),
                            false,
                        )
                        .await?
                        .rows;
                    if peers.iter().any(|p| {
                        p.get("_id")
                            .and_then(ou_db_pg::relation_id::read)
                            .is_some_and(|pid| !pid.eq_ignore_ascii_case(&target_id))
                            && extract_str(p.get("email"))
                                .is_some_and(|e| e.trim().eq_ignore_ascii_case(email_norm))
                    }) {
                        return Err(DbError::BadData(
                            self.kind.already_invited_message().to_string(),
                        ));
                    }
                }
            }
            if email_actually_changed {
                update_by
                    .data
                    .insert("resetPasswordToken".to_string(), Value::Null);
                update_by
                    .data
                    .insert("resetPasswordExpires".to_string(), Value::Null);
                if self.kind.has_magic_link_columns() {
                    update_by
                        .data
                        .insert("magicLinkToken".to_string(), Value::Null);
                    update_by
                        .data
                        .insert("magicLinkExpires".to_string(), Value::Null);
                }
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PrivateUserUpdateCarry { password_changed }),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !is_missing_str(update_by.data.get("password")) {
            update_by
                .data
                .insert("resetPasswordToken".to_string(), Value::Null);
            update_by
                .data
                .insert("resetPasswordExpires".to_string(), Value::Null);
            if self.kind.has_magic_link_columns() {
                update_by
                    .data
                    .insert("magicLinkToken".to_string(), Value::Null);
                update_by
                    .data
                    .insert("magicLinkExpires".to_string(), Value::Null);
            }
            if self.kind.has_password_column() {
                update_by
                    .data
                    .insert("hasPassword".to_string(), Value::Bool(true));
            }
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let password_changed = on_update
            .carry_forward
            .take::<PrivateUserUpdateCarry>()
            .is_some_and(|c| c.password_changed);
        if password_changed {
            self.revoke_sessions_for_users(ctx, updated_ids, "Password changed")
                .await?;
        }
        Ok(())
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.revoke_sessions_for_users(ctx, deleted_ids, "User deleted")
            .await?;
        Ok(())
    }
}

// ============================================================================
// StatusPageSubscriberHooks (#14445 Finding 3)
// ============================================================================

pub const SUBSCRIBER_SUPPORTED_LANGUAGES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa", "ar",
];
pub const SUBSCRIBER_FREE_PLAN_LIMIT: u64 = 100;
const SUBSCRIBER_CONFIRMATION_TTL_HOURS: i64 = 24;

/// Normalizes a `StatusPageSubscriber.language` value against Node's exact 18
/// `READER_LANGUAGE_CODES`, rejecting unknown codes.
pub fn normalize_subscriber_hook_language(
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
            "Unsupported subscriber language.".to_string(),
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let normalized = trimmed.replace('_', "-").to_ascii_lowercase();
    if normalized == "zh-tw"
        || normalized == "zh-hk"
        || normalized == "zh-mo"
        || normalized.starts_with("zh-hant")
    {
        return Ok(Some("zh-TW".to_string()));
    }
    if normalized == "zh" || normalized.starts_with("zh-") {
        return Ok(Some("zh-CN".to_string()));
    }
    let primary = normalized.split('-').next().unwrap_or_default();
    let canonical = match primary {
        "nb" | "nn" | "no" => "no",
        other => other,
    };
    if SUBSCRIBER_SUPPORTED_LANGUAGES.contains(&canonical) {
        Ok(Some(canonical.to_string()))
    } else {
        Err(DbError::BadData(
            "Unsupported subscriber language.".to_string(),
        ))
    }
}

fn is_valid_subscriber_phone(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.len() < 7 || trimmed.len() > 30 {
        return false;
    }
    let digits = trimmed.chars().filter(|c| c.is_ascii_digit()).count();
    digits >= 7
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | ' ' | '(' | ')'))
}

fn is_valid_subscriber_slack_webhook(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("hooks.slack.com"))
        && url.path().starts_with("/services/")
        && url.path().len() > "/services/".len()
}

fn is_valid_subscriber_teams_webhook(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host.ends_with(".webhook.office.com")
        || host.ends_with(".logic.azure.com")
        || host.ends_with(".environment.api.powerplatform.com")
        || host.ends_with(".office365.com")
}

fn validate_subscriber_generic_webhook(raw: &str) -> Result<(), DbError> {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return Err(DbError::BadData(
            "Invalid subscriber webhook URL.".to_string(),
        ));
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(DbError::BadData(
            "Invalid subscriber webhook URL.".to_string(),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err(DbError::BadData(
            "Invalid subscriber webhook URL.".to_string(),
        ));
    };
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    if is_forbidden_hostname(host_unbracketed) || is_private_hostname(host_unbracketed) {
        return Err(DbError::BadData("Webhook URL is not allowed.".to_string()));
    }
    if let Ok(ip) = host_unbracketed.parse::<IpAddr>() {
        if classify_ip(ip) != AddressTier::Public {
            return Err(DbError::BadData("Webhook URL is not allowed.".to_string()));
        }
    }
    Ok(())
}

fn subscriber_holds_contact(row: &PgRow, now: DateTime<Utc>) -> bool {
    if row.get("isUnsubscribed").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    if row.get("isSubscriptionConfirmed").and_then(Value::as_bool) == Some(true) {
        return true;
    }
    match parse_timestamp(row.get("createdAt")) {
        Some(created_at) => {
            created_at + ChronoDuration::hours(SUBSCRIBER_CONFIRMATION_TTL_HOURS) > now
        }
        None => true,
    }
}

#[derive(Debug, Clone)]
struct SubscriberCreateCarry {
    replaced_ids: Vec<String>,
}

/// `StatusPageSubscriber` CRUD model hooks (`StatusPageSubscriberService`, `#14445 Finding 3`):
/// - Validates status page existence, archived/blocked status, channel formats,
///   `limitSubscribersToPrivateUsers`, `allowedSubscriberEmailDomains`, resource ownership,
///   language normalization, billing limits, and active/pending duplicate contacts.
/// - Mints 64-hex `unsubscribeToken` and `subscriptionConfirmationToken` on create, applies
///   auto-confirm defaults for team-added / non-email subscribers, defaults
///   `sendYouHaveSubscribedMessage = true`, and soft-deletes replaced stale rows on create success.
#[derive(Debug, Clone, Default)]
pub struct StatusPageSubscriberHooks {
    billing_enabled: bool,
    /// The app's PostgreSQL, where the hooks write when a subscription was cancelled.
    postgres: Option<PgPool>,
    /// What sends a new subscriber its confirmation or its welcome (`onCreateSuccess`).
    messages: StatusPageSubscriberMessagesRelay,
}

/// What an update that turns a cancelled subscription back on is told when another subscription
/// of its page has its contact (`CONTACT_ALREADY_SUBSCRIBED_MESSAGE`).
pub const CONTACT_ALREADY_SUBSCRIBED_MESSAGE: &str = "This status page already has a subscriber with this contact. A phone number, email address or webhook can be subscribed to a status page once, however it is written.";

/// The columns a subscriber is reached at (`SUBSCRIBER_CONTACT_COLUMNS`).
const SUBSCRIBER_CONTACT_COLUMNS: [&str; 5] = [
    "subscriberEmail",
    "subscriberPhone",
    "slackIncomingWebhookUrl",
    "microsoftTeamsIncomingWebhookUrl",
    "subscriberWebhook",
];

/// What an update hands from before its write to after (`UnsubscribedAtCarryForward`): the
/// value it writes to `isUnsubscribed`, and the subscriptions it cancels - those that were on.
#[derive(Debug, Clone)]
struct SubscriberUpdateCarry {
    is_unsubscribed: bool,
    being_unsubscribed: Vec<String>,
}

/// Whether `row` is a subscription of one of `contacts` (a column and its value), however either
/// is written (`findSubscriptionsOfContacts`, `SubscriberContactKey`): an email address whatever
/// its case, a phone number by its line (`+1 415 555 0100` and `0014155550100` ring one phone),
/// and a webhook - a subscriber's own, a Slack or a Microsoft Teams channel's - by the address it
/// is sent to.
fn has_one_of_contacts(row: &PgRow, contacts: &[(&str, String)]) -> bool {
    contacts.iter().any(|(column, contact)| {
        extract_str(row.get(*column)).is_some_and(|held| match *column {
            "subscriberEmail" => held.eq_ignore_ascii_case(contact),
            "subscriberPhone" => {
                let line = phone_line(contact);
                !line.is_empty() && phone_line(&held) == line
            }
            _ => webhook_address(&held) == webhook_address(contact),
        })
    })
}

impl StatusPageSubscriberHooks {
    pub fn new(billing_enabled: bool, postgres: Option<PgPool>) -> Self {
        Self {
            billing_enabled,
            postgres,
            messages: StatusPageSubscriberMessagesRelay::default(),
        }
    }

    /// The same, a new subscriber's confirmation or welcome sent through `messages`.
    pub fn with_messages(mut self, messages: StatusPageSubscriberMessagesRelay) -> Self {
        self.messages = messages;
        self
    }

    /// Node's `checkContactsNotTakenWhenSubscribedAgain`: an update that turns cancelled
    /// subscriptions back on may not leave their page with two subscriptions of one contact
    /// that are on. A cancelled subscription whose contact another subscription of its page
    /// has taken since, or one the same update turns on, stays cancelled, and the update is
    /// refused. One that is on already is left alone. The subscribers are the rows the update
    /// writes, and the update is held to them.
    async fn check_contacts_not_taken_when_subscribed_again(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let mut select: Map<String, Value> = ["_id", "statusPageId", "projectId", "isUnsubscribed"]
            .iter()
            .chain(SUBSCRIBER_CONTACT_COLUMNS.iter())
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let subscribers = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        // Every one the update writes is on once it is written.
        let turned_on: HashSet<String> = subscribers
            .iter()
            .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
            .map(|id| id.to_ascii_lowercase())
            .collect();
        select.remove("statusPageId");
        select.remove("projectId");
        for subscriber in &subscribers {
            let read = |column: &str| subscriber.get(column).and_then(ou_db_pg::relation_id::read);
            let was_cancelled = subscriber.get("isUnsubscribed") == Some(&Value::Bool(true));
            let (Some(id), Some(page), Some(project), true) = (
                read("_id"),
                read("statusPageId"),
                read("projectId"),
                was_cancelled,
            ) else {
                continue;
            };
            // Its contacts as the update leaves them.
            let contacts: Vec<(&str, String)> = SUBSCRIBER_CONTACT_COLUMNS
                .iter()
                .filter_map(|column| {
                    extract_str(update_by.data.get(*column))
                        .or_else(|| extract_str(subscriber.get(*column)))
                        .map(|contact| (*column, contact))
                })
                .collect();
            if contacts.is_empty() {
                continue;
            }
            let page_query = Map::from_iter([
                ("statusPageId".to_string(), Value::String(page)),
                ("projectId".to_string(), Value::String(project)),
            ]);
            let others = ctx
                .service
                .find_by(
                    ctx.table,
                    page_query,
                    Some(&select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            let is_taken = others.iter().any(|other| {
                let other_id = other
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let is_on = other.get("isUnsubscribed") != Some(&Value::Bool(true))
                    || turned_on.contains(&other_id);
                other_id != id.to_ascii_lowercase()
                    && is_on
                    && has_one_of_contacts(other, &contacts)
            });
            if is_taken {
                return Err(DbError::BadData(
                    CONTACT_ALREADY_SUBSCRIBED_MESSAGE.to_string(),
                ));
            }
        }
        Ok(())
    }

    async fn validate_resources_belong_to_page(
        ctx: HookContext<'_>,
        status_page_id: &str,
        data: &PgRow,
    ) -> Result<(), DbError> {
        let Some(raw_resources) = data.get("statusPageResources") else {
            return Ok(());
        };
        if raw_resources.is_null() {
            return Ok(());
        }
        let ids: Vec<String> = raw_resources
            .as_array()
            .map(|arr| arr.iter().filter_map(ou_db_pg::relation_id::read).collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Ok(());
        }
        let Some(res_table) = find_table("StatusPageResource") else {
            return Ok(());
        };
        let mut rq = Map::new();
        rq.insert(
            "statusPageId".to_string(),
            Value::String(status_page_id.to_string()),
        );
        let mut rsel = Map::new();
        rsel.insert("_id".to_string(), Value::Bool(true));
        let page_resources = ctx
            .service
            .find_by(
                res_table,
                rq,
                Some(&rsel),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows;
        let valid_ids: HashSet<String> = page_resources
            .into_iter()
            .filter_map(|r| r.get("_id").and_then(ou_db_pg::relation_id::read))
            .map(|s| s.to_ascii_lowercase())
            .collect();
        if ids
            .iter()
            .any(|id| !valid_ids.contains(&id.to_ascii_lowercase()))
        {
            return Err(DbError::BadData(
                "One or more selected resources do not belong to this status page.".to_string(),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for StatusPageSubscriberHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (_, status_page_id) = read_consistent_relation_into(
            &mut create_by.data,
            "statusPageId",
            "statusPage",
            "Status Page",
        )?;
        let Some(status_page_id) = status_page_id else {
            return Err(DbError::BadData("Status Page ID is required.".to_string()));
        };

        // Validate language if present.
        if create_by.data.contains_key("language") {
            let lang = normalize_subscriber_hook_language(create_by.data.get("language"))?;
            match lang {
                Some(code) => {
                    create_by
                        .data
                        .insert("language".to_string(), Value::String(code));
                }
                None => {
                    create_by.data.insert("language".to_string(), Value::Null);
                }
            }
        }

        // Load status page & owning project policy.
        let Some(sp_table) = find_table("StatusPage") else {
            return Err(DbError::BadData("Status Page not found".to_string()));
        };
        let mut spq = Map::new();
        spq.insert("_id".to_string(), Value::String(status_page_id.clone()));
        let mut spsel = Map::new();
        for col in [
            "_id",
            "projectId",
            "isArchived",
            "limitSubscribersToPrivateUsers",
            "allowedSubscriberEmailDomains",
        ] {
            spsel.insert(col.to_string(), Value::Bool(true));
        }
        let status_page = ctx
            .service
            .find_by(
                sp_table,
                spq,
                Some(&spsel),
                None,
                0,
                1,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| DbError::BadData("Status Page not found".to_string()))?;

        if status_page.get("isArchived").and_then(Value::as_bool) == Some(true) {
            return Err(DbError::BadData(
                "This status page is archived and cannot accept new subscribers.".to_string(),
            ));
        }

        let project_id = status_page
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| project_id_of(&create_by.data, &create_by.props))
            .ok_or_else(|| DbError::BadData("Status Page has no project.".to_string()))?;
        create_by
            .data
            .insert("projectId".to_string(), Value::String(project_id.clone()));

        let mut is_free_plan = create_by.props.current_plan == Some(PlanType::Free);
        let mut is_unpaid = false;
        if let Some(proj_table) = find_table("Project") {
            let mut pq = Map::new();
            pq.insert("_id".to_string(), Value::String(project_id.clone()));
            let mut psel = Map::new();
            psel.insert("isBlocked".to_string(), Value::Bool(true));
            psel.insert("planName".to_string(), Value::Bool(true));
            psel.insert(
                "paymentProviderSubscriptionStatus".to_string(),
                Value::Bool(true),
            );
            if let Some(proj) = ctx
                .service
                .find_by(
                    proj_table,
                    pq,
                    Some(&psel),
                    None,
                    0,
                    1,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows
                .into_iter()
                .next()
            {
                if proj.get("isBlocked").and_then(Value::as_bool) == Some(true) {
                    return Err(DbError::BadData(
                        "This project cannot accept new status page subscribers.".to_string(),
                    ));
                }
                if proj
                    .get("planName")
                    .and_then(Value::as_str)
                    .is_some_and(|p| p.eq_ignore_ascii_case("Free"))
                {
                    is_free_plan = true;
                }
                if proj
                    .get("paymentProviderSubscriptionStatus")
                    .and_then(Value::as_str)
                    .is_some_and(|s| {
                        matches!(s.to_ascii_lowercase().as_str(), "unpaid" | "past_due")
                    })
                {
                    is_unpaid = true;
                }
            }
        }

        let email = extract_str(create_by.data.get("subscriberEmail"))
            .map(|e| e.trim().to_ascii_lowercase());
        if let Some(ref e) = email {
            if !is_valid_email_str(e) {
                return Err(DbError::BadData("Invalid email address.".to_string()));
            }
            create_by
                .data
                .insert("subscriberEmail".to_string(), Value::String(e.clone()));
        }
        let phone = extract_str(create_by.data.get("subscriberPhone"));
        if let Some(ref p) = phone {
            if !is_valid_subscriber_phone(p) {
                return Err(DbError::BadData("Invalid phone number.".to_string()));
            }
        }
        let slack = extract_str(create_by.data.get("slackIncomingWebhookUrl"));
        if let Some(ref s) = slack {
            if !is_valid_subscriber_slack_webhook(s) {
                return Err(DbError::BadData(
                    "Invalid Slack Incoming Webhook URL.".to_string(),
                ));
            }
        }
        let teams = extract_str(create_by.data.get("microsoftTeamsIncomingWebhookUrl"));
        if let Some(ref t) = teams {
            if !is_valid_subscriber_teams_webhook(t) {
                return Err(DbError::BadData(
                    "Invalid Microsoft Teams Incoming Webhook URL.".to_string(),
                ));
            }
        }
        let webhook = extract_str(create_by.data.get("subscriberWebhook"));
        if let Some(ref w) = webhook {
            validate_subscriber_generic_webhook(w)?;
        }

        if email.is_none()
            && phone.is_none()
            && slack.is_none()
            && teams.is_none()
            && webhook.is_none()
        {
            return Err(DbError::BadData(
                "Please provide an email address, phone number, Slack webhook, Microsoft Teams webhook, or webhook URL."
                    .to_string(),
            ));
        }

        // Private-user restriction & allowed email domains.
        let limit_to_private = status_page
            .get("limitSubscribersToPrivateUsers")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if limit_to_private {
            if phone.is_some()
                || slack.is_some()
                || teams.is_some()
                || webhook.is_some()
                || email.is_none()
            {
                return Err(DbError::BadData(
                    "Only private users with an email address can subscribe to this status page."
                        .to_string(),
                ));
            }
            if let (Some(ref addr), Some(pu_table)) = (&email, find_table("StatusPagePrivateUser"))
            {
                let mut puq = Map::new();
                puq.insert(
                    "statusPageId".to_string(),
                    Value::String(status_page_id.clone()),
                );
                let mut pusel = Map::new();
                pusel.insert("email".to_string(), Value::Bool(true));
                let private_users = ctx
                    .service
                    .find_by(
                        pu_table,
                        puq,
                        Some(&pusel),
                        None,
                        0,
                        LIMIT_PER_PROJECT,
                        &root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows;
                let found = private_users.iter().any(|u| {
                    extract_str(u.get("email")).is_some_and(|e| e.trim().eq_ignore_ascii_case(addr))
                });
                if !found {
                    return Err(DbError::BadData(
                        "Only private users of this status page can subscribe.".to_string(),
                    ));
                }
            }
        }

        if let Some(ref addr) = email {
            if let Some(allowed_raw) = status_page
                .get("allowedSubscriberEmailDomains")
                .and_then(Value::as_str)
            {
                let allowed: Vec<String> = allowed_raw
                    .split(['\n', ',', ';'])
                    .map(|s| s.trim().trim_start_matches('@').to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                if !allowed.is_empty() {
                    let domain = addr
                        .rsplit_once('@')
                        .map(|(_, d)| d.to_ascii_lowercase())
                        .unwrap_or_default();
                    if !allowed.iter().any(|a| a == &domain) {
                        return Err(DbError::BadData(format!(
                            "Only email addresses from allowed domains ({}) can subscribe to this status page.",
                            allowed.join(", ")
                        )));
                    }
                }
            }
        }

        Self::validate_resources_belong_to_page(ctx, &status_page_id, &create_by.data).await?;

        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;
        if billing_enabled && !create_by.props.is_root && !create_by.props.is_master_admin {
            if is_unpaid {
                return Err(DbError::BadData(
                    "Your subscription is unpaid. Please update your payment method and to add subscribers."
                        .to_string(),
                ));
            }
            if is_free_plan {
                let mut cq = Map::new();
                cq.insert("projectId".to_string(), Value::String(project_id.clone()));
                let count = ctx
                    .service
                    .count_by(ctx.table, cq, None, &root_no_hooks(), false)
                    .await?
                    .count;
                if count >= SUBSCRIBER_FREE_PLAN_LIMIT {
                    return Err(DbError::BadData(
                        "You have reached the maximum allowed subscriber limit for the free plan. Please upgrade your plan to add more subscribers."
                            .to_string(),
                    ));
                }
            }
        }

        // Duplicate contact check (`holdsItsContact`) + stale replacement collection.
        let mut exq = Map::new();
        exq.insert(
            "statusPageId".to_string(),
            Value::String(status_page_id.clone()),
        );
        let mut exsel = Map::new();
        for col in [
            "_id",
            "subscriberEmail",
            "subscriberPhone",
            "slackIncomingWebhookUrl",
            "microsoftTeamsIncomingWebhookUrl",
            "subscriberWebhook",
            "isUnsubscribed",
            "isSubscriptionConfirmed",
            "createdAt",
        ] {
            exsel.insert(col.to_string(), Value::Bool(true));
        }
        let existing_rows = ctx
            .service
            .find_by(
                ctx.table,
                exq,
                Some(&exsel),
                None,
                0,
                LIMIT_PER_PROJECT,
                &root_no_hooks(),
                false,
            )
            .await?
            .rows;
        let now = Utc::now();
        let mut replaced_ids: Vec<String> = Vec::new();
        let contacts: Vec<(&str, String)> = SUBSCRIBER_CONTACT_COLUMNS
            .into_iter()
            .zip([&email, &phone, &slack, &teams, &webhook])
            .filter_map(|(column, contact)| Some((column, contact.as_deref()?.trim().to_string())))
            .collect();
        for row in &existing_rows {
            if has_one_of_contacts(row, &contacts) {
                if subscriber_holds_contact(row, now) {
                    return Err(DbError::BadData(
                        "You are already subscribed to this status page.".to_string(),
                    ));
                }
                if let Some(old_id) = row.get("_id").and_then(ou_db_pg::relation_id::read) {
                    replaced_ids.push(old_id);
                }
            }
        }

        // Confirmation default (matches StatusPageSubscriberService.ts):
        // Email subscribers start unconfirmed unless explicitly confirmed already;
        // team-added SMS, Slack, Teams, and Webhook subscribers start confirmed.
        let explicit_confirmed = create_by
            .data
            .get("isSubscriptionConfirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let final_confirmed = email.is_none() || explicit_confirmed;
        create_by.data.insert(
            "isSubscriptionConfirmed".to_string(),
            Value::Bool(final_confirmed),
        );

        if create_by
            .data
            .get("sendYouHaveSubscribedMessage")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "sendYouHaveSubscribedMessage".to_string(),
                Value::Bool(true),
            );
        }

        if is_missing_str(create_by.data.get("unsubscribeToken")) {
            create_by.data.insert(
                "unsubscribeToken".to_string(),
                Value::String(generate_password_salt()),
            );
        }
        if is_missing_str(create_by.data.get("subscriptionConfirmationToken")) {
            create_by.data.insert(
                "subscriptionConfirmationToken".to_string(),
                Value::String(generate_password_salt()),
            );
        }

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(SubscriberCreateCarry { replaced_ids }),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(carry) = on_create.carry_forward.take::<SubscriberCreateCarry>() {
            for old_id in &carry.replaced_ids {
                let mut dq = Map::new();
                dq.insert("_id".to_string(), Value::String(old_id.clone()));
                let _ = ctx
                    .service
                    .delete_by(ctx.table, DeleteBy::new(dq, root_no_hooks()))
                    .await;
            }
        }
        // `onCreateSuccess`: the new subscriber is sent its confirmation, or its welcome - not
        // waited for, as Node's create did not wait for the mail and the posts to go out.
        if let (Some(messages), Some(subscriber_id)) = (
            self.messages.get(),
            created.get("_id").and_then(ou_db_pg::relation_id::read),
        ) {
            let messages = Arc::clone(messages);
            tokio::spawn(async move {
                messages.subscriber_created(&subscriber_id).await;
            });
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("language") {
            let lang = normalize_subscriber_hook_language(update_by.data.get("language"))?;
            match lang {
                Some(code) => {
                    update_by
                        .data
                        .insert("language".to_string(), Value::String(code));
                }
                None => {
                    update_by.data.insert("language".to_string(), Value::Null);
                }
            }
        }
        if let Some(e) = extract_str(update_by.data.get("subscriberEmail")) {
            let norm = e.trim().to_ascii_lowercase();
            if !is_valid_email_str(&norm) {
                return Err(DbError::BadData("Invalid email address.".to_string()));
            }
            update_by
                .data
                .insert("subscriberEmail".to_string(), Value::String(norm));
        }
        if let Some(p) = extract_str(update_by.data.get("subscriberPhone")) {
            if !is_valid_subscriber_phone(&p) {
                return Err(DbError::BadData("Invalid phone number.".to_string()));
            }
        }
        if let Some(s) = extract_str(update_by.data.get("slackIncomingWebhookUrl")) {
            if !is_valid_subscriber_slack_webhook(&s) {
                return Err(DbError::BadData(
                    "Invalid Slack Incoming Webhook URL.".to_string(),
                ));
            }
        }
        if let Some(t) = extract_str(update_by.data.get("microsoftTeamsIncomingWebhookUrl")) {
            if !is_valid_subscriber_teams_webhook(&t) {
                return Err(DbError::BadData(
                    "Invalid Microsoft Teams Incoming Webhook URL.".to_string(),
                ));
            }
        }
        if let Some(w) = extract_str(update_by.data.get("subscriberWebhook")) {
            validate_subscriber_generic_webhook(&w)?;
        }

        if update_by.data.contains_key("statusPageResources") {
            let mut sel = Map::new();
            sel.insert("statusPageId".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&sel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            for row in rows {
                if let Some(page_id) = row
                    .get("statusPageId")
                    .and_then(ou_db_pg::relation_id::read)
                {
                    Self::validate_resources_belong_to_page(ctx, &page_id, &update_by.data).await?;
                }
            }
        }

        // A cancelled subscription turned back on, where its contact is taken.
        if update_by.data.get("isUnsubscribed") == Some(&Value::Bool(false)) {
            Self::check_contacts_not_taken_when_subscribed_again(ctx, &mut update_by).await?;
        }

        // Which subscriptions the update cancels is known only before it runs: afterwards
        // every row it wrote reads cancelled, one cancelled long ago among them.
        let Some(is_unsubscribed) = update_by
            .data
            .get("isUnsubscribed")
            .and_then(Value::as_bool)
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let mut being_unsubscribed = Vec::new();
        if is_unsubscribed {
            let select = Map::from_iter(
                ["_id", "isUnsubscribed"].map(|column| (column.to_string(), Value::Bool(true))),
            );
            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            being_unsubscribed = matched
                .iter()
                .filter(|row| row.get("isUnsubscribed") != Some(&Value::Bool(true)))
                .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
                .collect();
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(SubscriberUpdateCarry {
                is_unsubscribed,
                being_unsubscribed,
            }),
        ))
    }

    /// Node's `onUpdateSuccess`: Unsubscribed At follows Is Unsubscribed on every write that
    /// sets it - the team's Status or Unsubscribe in the dashboard, the API, a workflow. The
    /// subscriptions the update cancelled are stamped now; those it turned back on lose the
    /// old date, which no longer describes them. Written with a statement of its own, as Node
    /// wrote it, so the row is not updated a second time.
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<SubscriberUpdateCarry>() else {
            return Ok(());
        };
        let (Some(pool), false) = (&self.postgres, updated_ids.is_empty()) else {
            return Ok(());
        };
        let written = if carry.is_unsubscribed {
            let cancelled: Vec<Uuid> = carry
                .being_unsubscribed
                .iter()
                .filter_map(|id| Uuid::parse_str(id).ok())
                .filter(|id| updated_ids.contains(id))
                .collect();
            if cancelled.is_empty() {
                return Ok(());
            }
            sqlx::query(
                r#"UPDATE "StatusPageSubscriber" SET "unsubscribedAt" = $1
                   WHERE "_id" = ANY($2) AND "isUnsubscribed" = true AND "unsubscribedAt" IS NULL"#,
            )
            .bind(Utc::now())
            .bind(&cancelled)
            .execute(pool)
            .await
        } else {
            sqlx::query(
                r#"UPDATE "StatusPageSubscriber" SET "unsubscribedAt" = NULL
                   WHERE "_id" = ANY($1) AND "isUnsubscribed" = false AND "unsubscribedAt" IS NOT NULL"#,
            )
            .bind(updated_ids)
            .execute(pool)
            .await
        };
        written
            .map(|_| ())
            .map_err(|error| DbError::Database(error.to_string()))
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

/// Tables registered by [`register_subscriber_notification_hooks`].
pub const SUBSCRIBER_NOTIFICATION_HOOK_TABLES: [&str; 5] = [
    "Incident",
    "StatusPageAnnouncement",
    "IncidentPublicNote",
    "IncidentEpisodePublicNote",
    "ScheduledMaintenancePublicNote",
];

/// Registers status-page subscriber notification transition hooks via `register_additional`
/// so they compose cleanly alongside table owners in `ou-domain-incidents` (`#14446`).
pub fn register_subscriber_notification_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional("Incident", Arc::new(IncidentSubscriberNotificationHooks))?;
    for spec in SUBSCRIBER_UPDATE_NOTIFICATION_SPECS {
        registry.register_additional(
            spec.table,
            Arc::new(SubscriberUpdateNotificationHooks { spec }),
        )?;
    }
    Ok(())
}

/// Misc data key asking an `Incident` update that publishes a hidden incident to queue its
/// creation notification (`IncidentCreatedRenotify.miscDataKey`).
pub const INCIDENT_RENOTIFY_ON_PUBLISH_KEY: &str = "notifySubscribersOfIncidentCreatedOnPublish";

/// Misc data key asking an `Incident` update to resend its creation notification to every
/// status page, clearing `statusPagesNotifiedOnCreation` (`IncidentCreatedResend.miscDataKey`).
pub const INCIDENT_RESEND_TO_ALL_PAGES_KEY: &str = "resendIncidentCreatedToAllStatusPages";

/// Misc data key asking an announcement or public-note update to notify status page
/// subscribers (`SubscriberUpdateNotification.miscDataKey`).
pub const SUBSCRIBER_UPDATE_NOTIFY_KEY: &str = "notifySubscribersOfUpdate";

/// Alternative flag name accepted on announcement / public-note updates for notifying
/// subscribers about an edit (`shouldSendSubscriberNotification`).
pub const SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY: &str = "shouldSendSubscriberNotification";

/// Postmortem queued status message (`IncidentPostmortemPublication.queuedMessage`).
pub const POSTMORTEM_QUEUED_MESSAGE: &str =
    "Postmortem published. Subscribers will be notified shortly.";

/// Postmortem queued message when a hidden incident is shown (`IncidentPostmortemPublication.shownQueuedMessage`).
pub const POSTMORTEM_SHOWN_QUEUED_MESSAGE: &str =
    "Incident made visible on status pages. Subscribers will be sent its postmortem shortly.";

/// Worker skip reason for a postmortem published while its incident was hidden
/// (`IncidentPostmortemPublication.hiddenIncidentMessage`).
pub const POSTMORTEM_HIDDEN_INCIDENT_MESSAGE: &str =
    "Incident is hidden from status pages. Subscribers will be sent the postmortem when the incident is made visible on status pages.";

/// Queued message for hidden->shown creation renotify (`IncidentCreatedRenotify.queuedMessage`).
pub const INCIDENT_RENOTIFY_QUEUED_MESSAGE: &str =
    "Incident published on status pages. Subscribers will be notified that this incident was created.";

/// Queued message for "Resend to all pages" (`IncidentCreatedResend.queuedMessage`).
pub const INCIDENT_RESEND_ALL_QUEUED_MESSAGE: &str =
    "Queued to be sent again to every status page this incident reaches, including the pages that were already sent it.";

/// Refusal when requesting resend/renotify while notification is queued or being sent
/// (`IncidentCreatedResend.inFlightRefusalMessage`).
pub const INCIDENT_CREATED_IN_FLIGHT_MESSAGE: &str =
    "The notification that this incident was created is queued or being sent right now. Wait until it has finished, then send it again.";

/// Refusal when requesting "Resend to all pages" for a skipped incident-created notification
/// (`IncidentCreatedResend.skippedRefusalMessage`).
pub const INCIDENT_CREATED_SKIPPED_REFUSAL_MESSAGE: &str =
    "Subscribers were never sent the notification that this incident was created (it was skipped), so there is nothing to send again.";

/// Refusal when "Resend to all pages" also sets `subscriberNotificationStatusOnIncidentCreated`
/// (`IncidentCreatedResend.conflictingStatusMessage`).
pub const INCIDENT_CREATED_CONFLICTING_STATUS_MESSAGE: &str =
    "A request to send the incident-created notification to every status page again cannot also set its status. Leave the status out.";

/// Refusal when resending a notification currently being sent (`SubscriberNotificationResend.beingSentMessage`).
pub const SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE: &str =
    "This notification is being sent right now. Wait until it has finished, then send it again.";

/// Refusal when saving an edit with "Notify subscribers about this update" while an update
/// notification is already in progress (`SubscriberNotificationResend.updateBeingSentMessage`).
pub const PUBLIC_NOTE_UPDATE_BEING_SENT_MESSAGE: &str =
    "This note's update notification is being sent right now. Wait until it has finished, then save your edit with Notify subscribers about this update ticked again - or save it without notifying subscribers.";

/// Refusal when saving an announcement edit with "Notify subscribers about this update" while
/// its update notification is already in progress.
pub const ANNOUNCEMENT_UPDATE_BEING_SENT_MESSAGE: &str =
    "This announcement's update notification is being sent right now. Wait until it has finished, then save your edit with Notify subscribers about this update ticked again - or save it without notifying subscribers.";

/// Refusal when resending a public note that was posted with notifications disabled
/// (`SubscriberNotificationResend.notePostedWithoutNotifyingMessage`).
pub const PUBLIC_NOTE_POSTED_WITHOUT_NOTIFYING_MESSAGE: &str =
    "This note was posted without notifying subscribers, so there is nothing to resend. Post a new note with Notify Status Page Subscribers ticked to tell them.";

/// Refusal when resending an unpublished public note (`SubscriberNotificationResend.notPublishedMessage`).
pub const PUBLIC_NOTE_NOT_PUBLISHED_MESSAGE: &str =
    "Subscribers are told about this public note once it is published. It is waiting for approval.";

/// Queued message for announcement / public note edit notifications
/// (`SubscriberUpdateNotification.queuedMessage`).
pub const SUBSCRIBER_UPDATE_QUEUED_MESSAGE: &str =
    "Subscribers will be notified about this update shortly.";

const INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY: &str = "__ou_incident_subscriber_notification_update";
const SUBSCRIBER_UPDATE_CARRY_KEY: &str = "__ou_subscriber_update_notification_cols";

fn is_strict_yes(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
        || matches!(value, Some(Value::String(s)) if s == "true")
}

fn is_notification_in_progress(status: Option<&str>) -> bool {
    matches!(status, Some("InProgress" | "In Progress"))
}

fn is_notification_on_its_way(status: Option<&str>) -> bool {
    matches!(status, Some("Pending" | "InProgress" | "In Progress"))
}

fn normalize_postmortem_note(val: Option<&Value>) -> String {
    let Some(Value::String(raw)) = val else {
        return String::new();
    };
    raw.replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string()
}

fn is_postmortem_published(show: bool, note: Option<&Value>) -> bool {
    show && !normalize_postmortem_note(note).is_empty()
}

fn is_incident_shown(is_visible: bool, is_private: bool) -> bool {
    is_visible && !is_private
}

fn read_recorded_status_page_ids(val: Option<&Value>) -> Option<Vec<String>> {
    let Value::Array(items) = val? else {
        return None;
    };
    Some(
        items
            .iter()
            .filter_map(|item| item.as_str().map(|s| s.trim().to_ascii_lowercase()))
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

#[derive(Debug)]
struct PostmortemRecheckCarry {
    recheck_if_skipped_meanwhile: Vec<String>,
    recheck_if_skipped_as_hidden: Vec<String>,
}

/// `Incident` subscriber notification hooks (`#14446`):
/// - Detects postmortem publication transition (`showPostmortemOnStatusPage` + non-empty
///   `postmortemNote`) and hidden->shown incident visibility transitions for waiting postmortems,
///   setting `subscriberNotificationStatusOnPostmortemPublished = 'Pending'`.
/// - Handles `miscDataProps.notifySubscribersOfIncidentCreatedOnPublish` on hidden->shown publish.
/// - Handles `miscDataProps.resendIncidentCreatedToAllStatusPages` ("Resend to all pages") and
///   direct API resend (`subscriberNotificationStatusOnIncidentCreated = 'Pending'`), clearing
///   `statusPagesNotifiedOnCreation = []` where required and refusing while `'InProgress'`.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncidentSubscriberNotificationHooks;

#[async_trait]
impl ModelHooks for IncidentSubscriberNotificationHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook names the columns it writes a stage later: never the request.
        update_by
            .misc_data_props
            .remove(INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY);
        let wants_renotify_on_publish = is_strict_yes(
            update_by
                .misc_data_props
                .get(INCIDENT_RENOTIFY_ON_PUBLISH_KEY),
        );
        let wants_resend_all = is_strict_yes(
            update_by
                .misc_data_props
                .get(INCIDENT_RESEND_TO_ALL_PAGES_KEY),
        );
        let writes_postmortem = update_by.data.contains_key("showPostmortemOnStatusPage")
            || update_by.data.contains_key("postmortemNote");
        let may_show_incident = if let Some(vis) = update_by.data.get("isVisibleOnStatusPage") {
            stored_bool_value(Some(vis)) == Some(true)
        } else if let Some(priv_val) = update_by.data.get("isPrivate") {
            stored_bool_value(Some(priv_val)) != Some(true)
        } else {
            false
        };
        let direct_created_resend = !update_by.props.is_root
            && update_by
                .data
                .get("subscriberNotificationStatusOnIncidentCreated")
                .and_then(Value::as_str)
                == Some("Pending");

        if wants_resend_all
            && update_by
                .data
                .contains_key("subscriberNotificationStatusOnIncidentCreated")
        {
            return Err(DbError::BadData(
                INCIDENT_CREATED_CONFLICTING_STATUS_MESSAGE.to_string(),
            ));
        }

        if !writes_postmortem
            && !may_show_incident
            && !wants_renotify_on_publish
            && !wants_resend_all
            && !direct_created_resend
        {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = Map::new();
        for col in [
            "_id",
            "showPostmortemOnStatusPage",
            "postmortemNote",
            "isVisibleOnStatusPage",
            "isPrivate",
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
            "subscriberNotificationStatusOnIncidentCreated",
            "subscriberNotificationStatusOnPostmortemPublished",
            "subscriberNotificationStatusMessageOnPostmortemPublished",
            "statusPagesNotifiedOnCreation",
        ] {
            select.insert(col.to_string(), Value::Bool(true));
        }

        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if matched.is_empty() {
            return Ok(OnUpdate::new(update_by));
        }

        let mut server_cols = Map::new();
        let mut recheck_meanwhile: Vec<String> = Vec::new();
        let mut recheck_hidden: Vec<String> = Vec::new();

        // 1. "Resend to all pages" (`IncidentCreatedResend`)
        if wants_resend_all {
            for row in &matched {
                let stored_status = row
                    .get("subscriberNotificationStatusOnIncidentCreated")
                    .and_then(Value::as_str);
                match stored_status {
                    Some("Success" | "Failed") => {}
                    Some("Pending" | "InProgress" | "In Progress") => {
                        return Err(DbError::BadData(
                            INCIDENT_CREATED_IN_FLIGHT_MESSAGE.to_string(),
                        ));
                    }
                    _ => {
                        return Err(DbError::BadData(
                            INCIDENT_CREATED_SKIPPED_REFUSAL_MESSAGE.to_string(),
                        ));
                    }
                }
            }
            server_cols.insert(
                "subscriberNotificationStatusOnIncidentCreated".to_string(),
                Value::String("Pending".to_string()),
            );
            server_cols.insert(
                "subscriberNotificationStatusMessageOnIncidentCreated".to_string(),
                Value::String(INCIDENT_RESEND_ALL_QUEUED_MESSAGE.to_string()),
            );
            server_cols.insert("statusPagesNotifiedOnCreation".to_string(), json!([]));
        } else if direct_created_resend {
            // Direct API resend/retry (`SubscriberNotificationResend`):
            // Refuse while InProgress; clear `statusPagesNotifiedOnCreation` after Success
            // (preserving it on Retry after Failed so already-notified pages are not double-sent).
            let mut should_clear_pages = false;
            for row in &matched {
                let stored_status = row
                    .get("subscriberNotificationStatusOnIncidentCreated")
                    .and_then(Value::as_str);
                if is_notification_in_progress(stored_status) {
                    return Err(DbError::BadData(
                        SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE.to_string(),
                    ));
                }
                if stored_status == Some("Success") {
                    should_clear_pages = true;
                }
            }
            if should_clear_pages {
                server_cols.insert("statusPagesNotifiedOnCreation".to_string(), json!([]));
            }
        }

        // 2. Hidden -> shown renotify (`IncidentCreatedRenotify`)
        if wants_renotify_on_publish && !wants_resend_all {
            let mut should_queue_renotify = false;
            for row in &matched {
                let stored_created_status = row
                    .get("subscriberNotificationStatusOnIncidentCreated")
                    .and_then(Value::as_str);
                if is_notification_in_progress(stored_created_status) {
                    return Err(DbError::BadData(
                        INCIDENT_CREATED_IN_FLIGHT_MESSAGE.to_string(),
                    ));
                }

                let stored_visible =
                    stored_bool_value(row.get("isVisibleOnStatusPage")).unwrap_or(false);
                let stored_private = stored_bool_value(row.get("isPrivate")).unwrap_or(false);
                let notify_on_create = stored_bool_value(
                    row.get("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated"),
                )
                .unwrap_or(false);
                let after_visible = if update_by.data.contains_key("isVisibleOnStatusPage") {
                    stored_bool_value(update_by.data.get("isVisibleOnStatusPage")).unwrap_or(false)
                } else {
                    stored_visible
                };
                let after_private = if update_by.data.contains_key("isPrivate") {
                    stored_bool_value(update_by.data.get("isPrivate")).unwrap_or(false)
                } else {
                    stored_private
                };

                if !stored_visible && after_visible && !after_private && notify_on_create {
                    let can_renotify = stored_created_status == Some("Skipped")
                        || (matches!(stored_created_status, Some("Success" | "Failed"))
                            && read_recorded_status_page_ids(
                                row.get("statusPagesNotifiedOnCreation"),
                            )
                            .is_some());
                    if can_renotify {
                        should_queue_renotify = true;
                    }
                }
            }
            if should_queue_renotify {
                server_cols.insert(
                    "subscriberNotificationStatusOnIncidentCreated".to_string(),
                    Value::String("Pending".to_string()),
                );
                server_cols.insert(
                    "subscriberNotificationStatusMessageOnIncidentCreated".to_string(),
                    Value::String(INCIDENT_RENOTIFY_QUEUED_MESSAGE.to_string()),
                );
            }
        }

        // 3. Postmortem publication transition (`IncidentPostmortemPublication`)
        if writes_postmortem || may_show_incident {
            let written_pm_status = update_by
                .data
                .get("subscriberNotificationStatusOnPostmortemPublished")
                .and_then(Value::as_str);
            let mut queue_postmortem = false;
            let mut queue_postmortem_shown = false;

            for row in &matched {
                let stored_pm_status = row
                    .get("subscriberNotificationStatusOnPostmortemPublished")
                    .and_then(Value::as_str);
                let stored_pm_msg = row
                    .get("subscriberNotificationStatusMessageOnPostmortemPublished")
                    .and_then(Value::as_str);
                let status_explicitly_changed =
                    written_pm_status.is_some() && written_pm_status != stored_pm_status;
                if status_explicitly_changed {
                    continue;
                }

                let stored_show =
                    stored_bool_value(row.get("showPostmortemOnStatusPage")).unwrap_or(false);
                let stored_note = row.get("postmortemNote");
                let after_show = if update_by.data.contains_key("showPostmortemOnStatusPage") {
                    stored_bool_value(update_by.data.get("showPostmortemOnStatusPage"))
                        .unwrap_or(false)
                } else {
                    stored_show
                };
                let after_note = if update_by.data.contains_key("postmortemNote") {
                    update_by.data.get("postmortemNote")
                } else {
                    stored_note
                };

                let was_pub = is_postmortem_published(stored_show, stored_note);
                let now_pub = is_postmortem_published(after_show, after_note);
                let row_id = row.get("_id").and_then(ou_db_pg::relation_id::read);

                if !was_pub && now_pub {
                    if is_notification_on_its_way(stored_pm_status) {
                        if let Some(id) = row_id {
                            recheck_meanwhile.push(id);
                        }
                    } else {
                        queue_postmortem = true;
                    }
                    continue;
                }

                let stored_visible =
                    stored_bool_value(row.get("isVisibleOnStatusPage")).unwrap_or(false);
                let stored_private = stored_bool_value(row.get("isPrivate")).unwrap_or(false);
                let after_visible = if update_by.data.contains_key("isVisibleOnStatusPage") {
                    stored_bool_value(update_by.data.get("isVisibleOnStatusPage")).unwrap_or(false)
                } else {
                    stored_visible
                };
                let after_private = if update_by.data.contains_key("isPrivate") {
                    stored_bool_value(update_by.data.get("isPrivate")).unwrap_or(false)
                } else {
                    stored_private
                };
                let was_shown = is_incident_shown(stored_visible, stored_private);
                let now_shown = is_incident_shown(after_visible, after_private);

                if !was_shown && now_shown && now_pub {
                    if stored_pm_status == Some("Skipped")
                        && stored_pm_msg == Some(POSTMORTEM_HIDDEN_INCIDENT_MESSAGE)
                    {
                        queue_postmortem_shown = true;
                    } else if is_notification_on_its_way(stored_pm_status) {
                        if let Some(id) = row_id {
                            recheck_hidden.push(id);
                        }
                    }
                }
            }

            if queue_postmortem {
                server_cols.insert(
                    "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                    Value::String("Pending".to_string()),
                );
                server_cols.insert(
                    "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                    Value::String(POSTMORTEM_QUEUED_MESSAGE.to_string()),
                );
            } else if queue_postmortem_shown {
                server_cols.insert(
                    "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                    Value::String("Pending".to_string()),
                );
                server_cols.insert(
                    "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                    Value::String(POSTMORTEM_SHOWN_QUEUED_MESSAGE.to_string()),
                );
            }
        }

        if !server_cols.is_empty() {
            update_by.misc_data_props.insert(
                INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY.to_string(),
                Value::Object(server_cols),
            );
        }

        if !recheck_meanwhile.is_empty() || !recheck_hidden.is_empty() {
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(PostmortemRecheckCarry {
                    recheck_if_skipped_meanwhile: recheck_meanwhile,
                    recheck_if_skipped_as_hidden: recheck_hidden,
                }),
            ));
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(cols)) = update_by
            .misc_data_props
            .remove(INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY)
        {
            for (k, v) in cols {
                update_by.data.insert(k, v);
            }
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<PostmortemRecheckCarry>() else {
            return Ok(());
        };
        let no_hooks = root_no_hooks();

        for id in carry.recheck_if_skipped_meanwhile {
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(id));
            q.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Skipped".to_string()),
            );
            let mut d = Map::new();
            d.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Pending".to_string()),
            );
            d.insert(
                "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                Value::String(POSTMORTEM_QUEUED_MESSAGE.to_string()),
            );
            let _ = ctx
                .service
                .update_by(ctx.table, UpdateBy::new(q, d, no_hooks.clone()))
                .await;
        }

        for id in carry.recheck_if_skipped_as_hidden {
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(id));
            q.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Skipped".to_string()),
            );
            q.insert(
                "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                Value::String(POSTMORTEM_HIDDEN_INCIDENT_MESSAGE.to_string()),
            );
            let mut d = Map::new();
            d.insert(
                "subscriberNotificationStatusOnPostmortemPublished".to_string(),
                Value::String("Pending".to_string()),
            );
            d.insert(
                "subscriberNotificationStatusMessageOnPostmortemPublished".to_string(),
                Value::String(POSTMORTEM_SHOWN_QUEUED_MESSAGE.to_string()),
            );
            let _ = ctx
                .service
                .update_by(ctx.table, UpdateBy::new(q, d, no_hooks.clone()))
                .await;
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
struct SubscriberUpdateNotificationSpec {
    table: &'static str,
    update_status_col: &'static str,
    update_message_col: &'static str,
    is_public_note: bool,
}

const SUBSCRIBER_UPDATE_NOTIFICATION_SPECS: [SubscriberUpdateNotificationSpec; 4] = [
    SubscriberUpdateNotificationSpec {
        table: "StatusPageAnnouncement",
        update_status_col: "subscriberNotificationStatusOnAnnouncementUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnAnnouncementUpdated",
        is_public_note: false,
    },
    SubscriberUpdateNotificationSpec {
        table: "IncidentPublicNote",
        update_status_col: "subscriberNotificationStatusOnNoteUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        is_public_note: true,
    },
    SubscriberUpdateNotificationSpec {
        table: "IncidentEpisodePublicNote",
        update_status_col: "subscriberNotificationStatusOnNoteUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        is_public_note: true,
    },
    SubscriberUpdateNotificationSpec {
        table: "ScheduledMaintenancePublicNote",
        update_status_col: "subscriberNotificationStatusOnNoteUpdated",
        update_message_col: "subscriberNotificationStatusMessageOnNoteUpdated",
        is_public_note: true,
    },
];

/// Update hooks for `StatusPageAnnouncement`, `IncidentPublicNote`,
/// `IncidentEpisodePublicNote`, and `ScheduledMaintenancePublicNote` (`#14446`):
/// - Reads `"tell subscribers about this update"` (`miscDataProps.notifySubscribersOfUpdate`
///   or `shouldSendSubscriberNotification`) and queues `subscriberNotificationStatusOnAnnouncementUpdated`
///   / `subscriberNotificationStatusOnNoteUpdated = 'Pending'` (refusing while `'InProgress'`).
/// - Refuses invalid public-note creation notification resends (`SubscriberNotificationResend`).
#[derive(Debug, Clone, Copy)]
pub struct SubscriberUpdateNotificationHooks {
    spec: SubscriberUpdateNotificationSpec,
}

#[async_trait]
impl ModelHooks for SubscriberUpdateNotificationHooks {
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook names the columns it writes a stage later: never the request.
        update_by
            .misc_data_props
            .remove(SUBSCRIBER_UPDATE_CARRY_KEY);
        let data_flag = update_by
            .data
            .remove(SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY);
        let notify_update_requested =
            is_strict_yes(update_by.misc_data_props.get(SUBSCRIBER_UPDATE_NOTIFY_KEY))
                || is_strict_yes(
                    update_by
                        .misc_data_props
                        .get(SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY),
                )
                || is_strict_yes(data_flag.as_ref());

        let direct_note_resend = self.spec.is_public_note
            && !update_by.props.is_root
            && update_by
                .data
                .get("subscriberNotificationStatusOnNoteCreated")
                .and_then(Value::as_str)
                == Some("Pending");

        if !notify_update_requested && !direct_note_resend {
            return Ok(OnUpdate::new(update_by));
        }

        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert(self.spec.update_status_col.to_string(), Value::Bool(true));
        if self.spec.is_public_note {
            select.insert(
                "subscriberNotificationStatusOnNoteCreated".to_string(),
                Value::Bool(true),
            );
            select.insert(
                "shouldStatusPageSubscribersBeNotifiedOnNoteCreated".to_string(),
                Value::Bool(true),
            );
            select.insert("isPublished".to_string(), Value::Bool(true));
        }

        let matched = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if direct_note_resend {
            for row in &matched {
                if stored_bool_value(row.get("isPublished")) == Some(false) {
                    return Err(DbError::BadData(
                        PUBLIC_NOTE_NOT_PUBLISHED_MESSAGE.to_string(),
                    ));
                }
                if stored_bool_value(row.get("shouldStatusPageSubscribersBeNotifiedOnNoteCreated"))
                    == Some(false)
                {
                    return Err(DbError::BadData(
                        PUBLIC_NOTE_POSTED_WITHOUT_NOTIFYING_MESSAGE.to_string(),
                    ));
                }
                let created_status = row
                    .get("subscriberNotificationStatusOnNoteCreated")
                    .and_then(Value::as_str);
                if is_notification_in_progress(created_status) {
                    return Err(DbError::BadData(
                        SUBSCRIBER_NOTIFICATION_BEING_SENT_MESSAGE.to_string(),
                    ));
                }
            }
        }

        if notify_update_requested {
            for row in &matched {
                let current_update_status =
                    row.get(self.spec.update_status_col).and_then(Value::as_str);
                if is_notification_in_progress(current_update_status) {
                    let msg = if self.spec.is_public_note {
                        PUBLIC_NOTE_UPDATE_BEING_SENT_MESSAGE
                    } else {
                        ANNOUNCEMENT_UPDATE_BEING_SENT_MESSAGE
                    };
                    return Err(DbError::BadData(msg.to_string()));
                }
            }
            let mut cols = Map::new();
            cols.insert(
                self.spec.update_status_col.to_string(),
                Value::String("Pending".to_string()),
            );
            cols.insert(
                self.spec.update_message_col.to_string(),
                Value::String(SUBSCRIBER_UPDATE_QUEUED_MESSAGE.to_string()),
            );
            update_by
                .misc_data_props
                .insert(SUBSCRIBER_UPDATE_CARRY_KEY.to_string(), Value::Object(cols));
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(Value::Object(cols)) = update_by
            .misc_data_props
            .remove(SUBSCRIBER_UPDATE_CARRY_KEY)
        {
            for (k, v) in cols {
                update_by.data.insert(k, v);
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

    #[test]
    fn status_page_write_validation_checks_session_theme_visual_and_domains() {
        let mut ok_row = PgRow::new();
        ok_row.insert("privateUserSessionLengthInHours".to_string(), json!(24));
        ok_row.insert("theme".to_string(), json!("Dark"));
        ok_row.insert("visualTheme".to_string(), json!("Compact"));
        ok_row.insert(
            "allowedSubscriberEmailDomains".to_string(),
            json!("@Acme.COM\n sub.example.org , acme.com \n"),
        );
        assert!(validate_status_page_write(&mut ok_row).is_ok());
        assert_eq!(
            ok_row["allowedSubscriberEmailDomains"],
            json!("acme.com\nsub.example.org")
        );

        let mut blank_domains = PgRow::new();
        blank_domains.insert("allowedSubscriberEmailDomains".to_string(), json!("  \n "));
        assert!(validate_status_page_write(&mut blank_domains).is_ok());
        assert_eq!(blank_domains["allowedSubscriberEmailDomains"], Value::Null);

        for bad_session in [json!(0), json!(8761), json!("24"), json!(12.5), json!(true)] {
            let mut row = PgRow::new();
            row.insert("privateUserSessionLengthInHours".to_string(), bad_session);
            assert!(validate_status_page_write(&mut row).is_err());
        }

        let mut bad_theme = PgRow::new();
        bad_theme.insert("theme".to_string(), json!("Sepia"));
        assert!(validate_status_page_write(&mut bad_theme).is_err());

        let mut bad_visual = PgRow::new();
        bad_visual.insert("visualTheme".to_string(), json!("Classic"));
        assert!(validate_status_page_write(&mut bad_visual).is_err());

        let mut bad_domain = PgRow::new();
        bad_domain.insert(
            "allowedSubscriberEmailDomains".to_string(),
            json!("not-a-domain"),
        );
        assert!(validate_status_page_write(&mut bad_domain).is_err());
    }

    #[test]
    fn status_page_resource_target_validation_enforces_exclusive_target() {
        let mut neither = PgRow::new();
        assert_eq!(
            validate_status_page_resource_targets_on_create(&mut neither),
            Err(DbError::BadData(
                STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE.to_string()
            ))
        );

        let mut both = PgRow::new();
        both.insert("monitorId".to_string(), json!("m-1"));
        both.insert("monitorGroupId".to_string(), json!("mg-1"));
        assert_eq!(
            validate_status_page_resource_targets_on_create(&mut both),
            Err(DbError::BadData(
                STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE.to_string()
            ))
        );

        let mut rel_only = PgRow::new();
        rel_only.insert("monitor".to_string(), json!({ "_id": "m-2" }));
        assert_eq!(
            validate_status_page_resource_targets_on_create(&mut rel_only),
            Ok((Some("m-2".to_string()), None))
        );
        assert_eq!(rel_only["monitorId"], json!("m-2"));

        let mut mismatch = PgRow::new();
        mismatch.insert("monitorId".to_string(), json!("m-1"));
        mismatch.insert("monitor".to_string(), json!({ "_id": "m-2" }));
        assert!(validate_status_page_resource_targets_on_create(&mut mismatch).is_err());
    }

    #[test]
    fn status_page_group_aggregation_cycle_and_depth_validation() {
        let mut valid = PgRow::new();
        valid.insert("statusAggregation".to_string(), json!("Threshold"));
        valid.insert("offlineThresholdPercent".to_string(), json!(50));
        assert!(validate_status_page_group_aggregation(&valid).is_ok());

        let mut bad_agg = PgRow::new();
        bad_agg.insert("statusAggregation".to_string(), json!("Median"));
        assert!(validate_status_page_group_aggregation(&bad_agg).is_err());

        for bad_thresh in [json!(0), json!(101), json!(50.5), json!(true), json!("")] {
            let mut row = PgRow::new();
            row.insert("offlineThresholdPercent".to_string(), bad_thresh);
            assert!(validate_status_page_group_aggregation(&row).is_err());
        }

        // Self-parent refused.
        let pairs = vec![
            ("g1".to_string(), None),
            ("g2".to_string(), Some("g1".to_string())),
            ("g3".to_string(), Some("g2".to_string())),
        ];
        assert!(validate_group_parent_chain(Some("g1"), "g1", &pairs).is_err());
        // Moving g1 under its own descendant g3 creates a cycle and is refused.
        assert!(validate_group_parent_chain(Some("g1"), "g3", &pairs).is_err());
        // Valid nesting under g3 for a new group is allowed.
        assert!(validate_group_parent_chain(None, "g3", &pairs).is_ok());

        // Depth limit: chain of 9 levels (g0..g8) + placing new child under g8 = depth 9 < 10 ok,
        // chain of 10 levels (g0..g9) + placing new child under g9 = depth 10 >= 10 refused.
        let deep_chain: Vec<(String, Option<String>)> = (0..10)
            .map(|i| {
                (
                    format!("g{i}"),
                    if i == 0 {
                        None
                    } else {
                        Some(format!("g{}", i - 1))
                    },
                )
            })
            .collect();
        assert!(validate_group_parent_chain(None, "g8", &deep_chain).is_ok());
        assert!(validate_group_parent_chain(None, "g9", &deep_chain).is_err());
        // Moving a 2-node subtree (x -> y) under g8 exceeds max depth (9 + 1 >= 10).
        let mut with_subtree = deep_chain;
        with_subtree.push(("x".to_string(), None));
        with_subtree.push(("y".to_string(), Some("x".to_string())));
        assert!(validate_group_parent_chain(Some("x"), "g8", &with_subtree).is_err());
    }

    #[test]
    fn private_user_email_normalization_and_password_rule() {
        let mut row = PgRow::new();
        row.insert(
            "email".to_string(),
            json!({ "_type": "Email", "value": "  Alice.Admin@Example.COM  " }),
        );
        assert_eq!(
            normalize_private_user_email(&mut row),
            Ok(Some("alice.admin@example.com".to_string()))
        );
        assert_eq!(row["email"], json!("alice.admin@example.com"));

        let mut bad_email = PgRow::new();
        bad_email.insert("email".to_string(), json!("not-an-email"));
        assert!(normalize_private_user_email(&mut bad_email).is_err());

        // NewPasswordRule checks:
        assert!(validate_new_password(Some(&json!("short"))).is_err());
        assert!(validate_new_password(Some(&json!("               "))).is_err());
        assert!(validate_new_password(Some(&json!("aaaaaaaaaaaaaaaa"))).is_err());
        assert!(validate_new_password(Some(&json!("abcdefghijklmnop"))).is_err());
        assert!(validate_new_password(Some(&json!("correct-horse-battery-staple"))).is_ok());
        // Already-hashed passwords pass untouched.
        assert!(validate_new_password(Some(&json!("scrypt$N=16384,r=8,p=1$abcd"))).is_ok());
        assert!(validate_new_password(Some(&json!({ "isHashed": true, "value": "abc" }))).is_ok());
    }

    #[test]
    fn subscriber_hook_language_matches_node_18_reader_languages() {
        for (input, expected) in [
            ("en-US", Some("en")),
            ("de-AT", Some("de")),
            ("da", Some("da")),
            ("nb-NO", Some("no")),
            ("nn", Some("no")),
            ("fa-IR", Some("fa")),
            ("zh", Some("zh-CN")),
            ("zh-Hans-CN", Some("zh-CN")),
            ("zh-TW", Some("zh-TW")),
            ("zh-Hant-HK", Some("zh-TW")),
            ("   ", None),
        ] {
            assert_eq!(
                normalize_subscriber_hook_language(Some(&json!(input))).ok(),
                Some(expected.map(str::to_string)),
                "input={input}"
            );
        }
        for bad in ["pl", "tr", "vi", "xx"] {
            assert!(
                normalize_subscriber_hook_language(Some(&json!(bad))).is_err(),
                "expected refusal for {bad}"
            );
        }
    }

    #[test]
    fn status_page_send_next_report_by_computes_future_schedule() {
        let now = DateTime::parse_from_rfc3339("2026-06-15T10:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        // Future start time is kept directly.
        let future_start = DateTime::parse_from_rfc3339("2026-06-20T08:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .ok();
        let next_future = compute_status_page_send_next_report_by(
            future_start,
            Some(&json!({ "intervalType": "Week", "intervalCount": 1 })),
            Some("UTC"),
            now,
        );
        assert_eq!(Some(next_future), future_start);

        // Past start time advances by calendar interval strictly past `now`.
        let past_start = DateTime::parse_from_rfc3339("2026-06-01T08:00:00Z")
            .map(|d| d.with_timezone(&Utc))
            .ok();
        let next_weekly = compute_status_page_send_next_report_by(
            past_start,
            Some(&json!({ "intervalType": "Week", "intervalCount": 1 })),
            Some("UTC"),
            now,
        );
        assert_eq!(
            next_weekly.to_rfc3339_opts(SecondsFormat::Secs, true),
            "2026-06-22T08:00:00Z"
        );
    }

    #[tokio::test]
    async fn live_pg_subscriber_notification_and_status_page_report_hooks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

        let mut registry = PgHookRegistry::new();
        registry.register("StatusPage", Arc::new(StatusPageHooks::new(false)))?;
        register_subscriber_notification_hooks(&mut registry)?;

        let cfg = ou_db_pg::PgServiceConfig {
            hooks: registry,
            ..ou_db_pg::PgServiceConfig::default()
        };
        let svc = ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            cfg,
        );

        let project_id = Uuid::new_v4();
        let state_id = Uuid::new_v4();
        let severity_id = Uuid::new_v4();
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ($1, NOW(), NOW(), 1, 'ModelHooks SubNotif', $2)"#,
        )
        .bind(project_id)
        .bind(format!("mh-sub-{}", project_id.simple()))
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version")
               VALUES ($1, $2, 'Investigating', 'investigating', '#ef4444', 1, true, 1)"#,
        )
        .bind(state_id)
        .bind(project_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, 'Major', 'major', '#ef4444', 1, 1)"#,
        )
        .bind(severity_id)
        .bind(project_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("RESET session_replication_role")
            .execute(&mut *conn)
            .await?;
        drop(conn);

        // 1. Incident postmortem publication transition + renotify + resend-to-all-pages
        let incident_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId",
                   "isVisibleOnStatusPage", "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
                   "subscriberNotificationStatusOnIncidentCreated", "statusPagesNotifiedOnCreation",
                   "showPostmortemOnStatusPage", "subscriberNotificationStatusOnPostmortemPublished",
                   "version"
               ) VALUES (
                   $1, $2, 'DB Outage', $3, $4, $5,
                   false, true,
                   'Skipped', '["sp-1"]'::jsonb,
                   false, 'Skipped',
                   1
               )"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .bind(format!("inc-{}", incident_id.simple()))
        .bind(state_id)
        .bind(severity_id)
        .execute(&pool)
        .await?;

        let inc_table = find_table("Incident").ok_or("Incident table")?;
        let mut inc_q = Map::new();
        inc_q.insert("_id".to_string(), json!(incident_id.to_string()));

        // Publish postmortem (showPostmortemOnStatusPage: true + postmortemNote) -> Pending
        let mut pm_data = Map::new();
        pm_data.insert("showPostmortemOnStatusPage".to_string(), json!(true));
        pm_data.insert(
            "postmortemNote".to_string(),
            json!("Root cause: expired cert."),
        );
        svc.update_by(
            inc_table,
            UpdateBy::new(inc_q.clone(), pm_data, root_props()),
        )
        .await?;
        let pm_status: String = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatusOnPostmortemPublished" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(pm_status, "Pending");

        // Hidden -> shown with miscDataProps.notifySubscribersOfIncidentCreatedOnPublish -> Pending
        let mut show_data = Map::new();
        show_data.insert("isVisibleOnStatusPage".to_string(), json!(true));
        let mut show_upd = UpdateBy::new(inc_q.clone(), show_data, root_props());
        show_upd
            .misc_data_props
            .insert(INCIDENT_RENOTIFY_ON_PUBLISH_KEY.to_string(), json!(true));
        svc.update_by(inc_table, show_upd).await?;
        let created_status: String = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatusOnIncidentCreated" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(created_status, "Pending");

        // Resend to all pages while InProgress -> refused!
        sqlx::query(
            r#"UPDATE "Incident" SET "subscriberNotificationStatusOnIncidentCreated" = 'InProgress' WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .execute(&pool)
        .await?;
        let mut resend_blocked = UpdateBy::new(inc_q.clone(), Map::new(), root_props());
        resend_blocked
            .misc_data_props
            .insert(INCIDENT_RESEND_TO_ALL_PAGES_KEY.to_string(), json!(true));
        let err = svc.update_by(inc_table, resend_blocked).await;
        assert!(err.is_err(), "resend while InProgress must be refused");

        // Resend to all pages after Success -> Pending + clears statusPagesNotifiedOnCreation to []
        sqlx::query(
            r#"UPDATE "Incident" SET "subscriberNotificationStatusOnIncidentCreated" = 'Success', "statusPagesNotifiedOnCreation" = '["sp-1"]'::jsonb WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .execute(&pool)
        .await?;
        let mut resend_ok = UpdateBy::new(inc_q, Map::new(), root_props());
        resend_ok
            .misc_data_props
            .insert(INCIDENT_RESEND_TO_ALL_PAGES_KEY.to_string(), json!(true));
        svc.update_by(inc_table, resend_ok).await?;
        let (st_after, pages_after): (String, Option<Value>) = sqlx::query_as(
            r#"SELECT "subscriberNotificationStatusOnIncidentCreated", "statusPagesNotifiedOnCreation" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(st_after, "Pending");
        assert_eq!(pages_after, Some(json!([])));

        // 2. StatusPageAnnouncement & IncidentPublicNote update -> sets subscriberNotificationStatusOn*Updated = Pending
        let ann_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageAnnouncement" ("_id", "projectId", "title", "description", "showAnnouncementAt", "version")
               VALUES ($1, $2, 'Maintenance', 'Initial', NOW(), 1)"#,
        )
        .bind(ann_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let ann_table =
            find_table("StatusPageAnnouncement").ok_or("StatusPageAnnouncement table")?;
        let mut ann_q = Map::new();
        ann_q.insert("_id".to_string(), json!(ann_id.to_string()));
        let mut ann_d = Map::new();
        ann_d.insert("description".to_string(), json!("Updated description"));
        let mut ann_upd = UpdateBy::new(ann_q, ann_d, root_props());
        ann_upd
            .misc_data_props
            .insert(SUBSCRIBER_UPDATE_NOTIFY_KEY.to_string(), json!(true));
        svc.update_by(ann_table, ann_upd).await?;
        let ann_upd_st: Option<String> = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatusOnAnnouncementUpdated" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
        )
        .bind(ann_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(ann_upd_st.as_deref(), Some("Pending"));

        let note_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentPublicNote" ("_id", "projectId", "incidentId", "note", "version")
               VALUES ($1, $2, $3, 'Initial note', 1)"#,
        )
        .bind(note_id)
        .bind(project_id)
        .bind(incident_id)
        .execute(&pool)
        .await?;
        let note_table = find_table("IncidentPublicNote").ok_or("IncidentPublicNote table")?;
        let mut note_q = Map::new();
        note_q.insert("_id".to_string(), json!(note_id.to_string()));
        let mut note_d = Map::new();
        note_d.insert("note".to_string(), json!("Corrected ETA"));
        note_d.insert(
            SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY.to_string(),
            json!(true),
        );
        svc.update_by(note_table, UpdateBy::new(note_q, note_d, root_props()))
            .await?;
        let note_upd_st: Option<String> = sqlx::query_scalar(
            r#"SELECT "subscriberNotificationStatusOnNoteUpdated" FROM "IncidentPublicNote" WHERE "_id" = $1"#,
        )
        .bind(note_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(note_upd_st.as_deref(), Some("Pending"));

        // 3. StatusPage create & update compute sendNextReportBy and clear when disabled
        let sp_table = find_table("StatusPage").ok_or("StatusPage table")?;
        let mut sp_data = Map::new();
        sp_data.insert("projectId".to_string(), json!(project_id.to_string()));
        sp_data.insert("name".to_string(), json!("Public Status"));
        sp_data.insert("isReportEnabled".to_string(), json!(true));
        sp_data.insert(
            "reportStartDateTime".to_string(),
            json!("2030-01-15T09:00:00.000Z"),
        );
        sp_data.insert(
            "reportRecurringInterval".to_string(),
            json!({ "intervalType": "Week", "intervalCount": 1 }),
        );
        let created_sp = svc
            .create_with(sp_table, CreateBy::new(sp_data, root_props()))
            .await?
            .record;
        let sp_id = created_sp
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("created status page _id")?;
        let sp_next: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1::uuid"#,
        )
        .bind(&sp_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            sp_next.map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true)),
            Some("2030-01-15T09:00:00Z".to_string())
        );

        // Disable reports -> clears sendNextReportBy to NULL
        let mut sp_q = Map::new();
        sp_q.insert("_id".to_string(), json!(sp_id));
        let mut sp_off = Map::new();
        sp_off.insert("isReportEnabled".to_string(), json!(false));
        svc.update_by(sp_table, UpdateBy::new(sp_q, sp_off, root_props()))
            .await?;
        let sp_next_off: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1::uuid"#,
        )
        .bind(&sp_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(sp_next_off, None);

        Ok(())
    }
    /// What the subscriber and report hooks keep between their stages is theirs alone: a write
    /// whose own misc data carries their keys changes what its data names, and nothing else.
    #[tokio::test]
    async fn live_pg_hook_state_keys_are_written_by_the_hooks_never_the_request(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let mut registry = PgHookRegistry::new();
        registry.register("StatusPage", Arc::new(StatusPageHooks::new(false)))?;
        register_subscriber_notification_hooks(&mut registry)?;
        let svc = ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig {
                hooks: registry,
                ..ou_db_pg::PgServiceConfig::default()
            },
        );
        let (project_id, state_id, severity_id, incident_id, ann_id) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let mut conn = pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ($1, NOW(), NOW(), 1, 'ModelHooks State Keys', $2)"#,
        )
        .bind(project_id)
        .bind(format!("mh-keys-{}", project_id.simple()))
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version")
               VALUES ($1, $2, 'Investigating', 'investigating', '#ef4444', 1, true, 1)"#,
        )
        .bind(state_id)
        .bind(project_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
               VALUES ($1, $2, 'Major', 'major', '#ef4444', 1, 1)"#,
        )
        .bind(severity_id)
        .bind(project_id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("RESET session_replication_role")
            .execute(&mut *conn)
            .await?;
        drop(conn);
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId",
                   "subscriberNotificationStatusOnIncidentCreated", "version"
               ) VALUES ($1, $2, 'DB Outage', $3, $4, $5, 'Skipped', 1)"#,
        )
        .bind(incident_id)
        .bind(project_id)
        .bind(format!("inc-{}", incident_id.simple()))
        .bind(state_id)
        .bind(severity_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageAnnouncement" ("_id", "projectId", "title", "description", "showAnnouncementAt", "version")
               VALUES ($1, $2, 'Maintenance', 'Initial', NOW(), 1)"#,
        )
        .bind(ann_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let by_id = |id: String| {
            let mut query = Map::new();
            query.insert("_id".to_string(), json!(id));
            query
        };
        let only = |key: &str, value: Value| {
            let mut map = Map::new();
            map.insert(key.to_string(), value);
            map
        };

        // An incident's title changed, with the subscriber hook's key in the write's misc data.
        let inc_table = find_table("Incident").ok_or("Incident table")?;
        let mut renamed = UpdateBy::new(
            by_id(incident_id.to_string()),
            only("title", json!("DB Outage (EU)")),
            root_props(),
        );
        renamed.misc_data_props = only(
            INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY,
            json!({"description": "Planted", "subscriberNotificationStatusOnIncidentCreated": "Pending"}),
        );
        assert_eq!(svc.update_by(inc_table, renamed).await?, 1);
        let (title, description, status): (String, Option<String>, Option<String>) =
            sqlx::query_as(
                r#"SELECT "title", "description", "subscriberNotificationStatusOnIncidentCreated" FROM "Incident" WHERE "_id" = $1"#,
            )
            .bind(incident_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(
            (title.as_str(), description, status.as_deref()),
            ("DB Outage (EU)", None, Some("Skipped"))
        );

        // An announcement's description changed, with the update notification's key.
        let ann_table =
            find_table("StatusPageAnnouncement").ok_or("StatusPageAnnouncement table")?;
        let mut described = UpdateBy::new(
            by_id(ann_id.to_string()),
            only("description", json!("Updated")),
            root_props(),
        );
        described.misc_data_props = only(
            SUBSCRIBER_UPDATE_CARRY_KEY,
            json!({"title": "Planted", "subscriberNotificationStatusOnAnnouncementUpdated": "Pending"}),
        );
        assert_eq!(svc.update_by(ann_table, described).await?, 1);
        let (ann_title, ann_description, ann_status): (String, String, Option<String>) =
            sqlx::query_as(
                r#"SELECT "title", "description", "subscriberNotificationStatusOnAnnouncementUpdated" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
            )
            .bind(ann_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(
            (ann_title.as_str(), ann_description.as_str(), ann_status),
            ("Maintenance", "Updated", None)
        );

        // A status page without reports, made and renamed with the report hook's key.
        let sp_table = find_table("StatusPage").ok_or("StatusPage table")?;
        let planted_report = only(
            STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY,
            json!("2001-01-01T00:00:00.000Z"),
        );
        let mut sp_data = only("projectId", json!(project_id.to_string()));
        sp_data.insert("name".to_string(), json!("Public Status"));
        let mut made = CreateBy::new(sp_data, root_props());
        made.misc_data_props = planted_report.clone();
        let sp_id = svc
            .create_with(sp_table, made)
            .await?
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read)
            .ok_or("created status page _id")?;
        let mut sp_renamed = UpdateBy::new(
            by_id(sp_id.clone()),
            only("name", json!("Status")),
            root_props(),
        );
        sp_renamed.misc_data_props = planted_report;
        assert_eq!(svc.update_by(sp_table, sp_renamed).await?, 1);
        let (sp_name, sp_next): (String, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "name", "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1::uuid"#,
        )
        .bind(&sp_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!((sp_name.as_str(), sp_next), ("Status", None));
        Ok(())
    }
}
