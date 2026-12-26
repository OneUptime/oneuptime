//! PostgreSQL-backed `WhoIsToldAPI` card and monitor-group resolution (`#16606`).
//!
//! Connects `/who-is-told/monitor/{id}`, `/who-is-told/draft`, `/who-is-told/monitor-group/{id}`,
//! and `monitor_who_is_told` (OneUptime AI `who_is_told` tool) to [`crate::who_is_told::resolve`]
//! and loads the card-level Postgres relations: real owners (`Named` / `OwnerRules` /
//! `ProjectOwners` / `MonitorOwners`), `ownerRules`, `rules`, `workspaceRules` /
//! `statusWorkspaceRules`, `statusPages[].name` & groups, `workflows`, `dependencies`,
//! `maintenanceWindows`, real `channels`, per-record `PgService` RBAC redaction, and
//! `MonitorGroup` existence/name/counts.

use super::who_is_told_serialize::{
    collect_readable_ids, find_readable_ids_via_pg, serialize_breaks, serialize_channels,
    serialize_criteria, CardSerializationAcc, ReadableIdInputs, ReadableIdSets, SerializeCtx,
};
use super::*;
use crate::maintenance_phase::EventPhase;
use crate::rules::load_maintenance_states;
use crate::who_is_told::context::ServerSettings;
use crate::who_is_told::criteria::MonitorOfChain;
use crate::who_is_told::model::RecordKind;
use crate::who_is_told::owners::OwnersReached;
use crate::who_is_told::reader::{read_hidden_from_caller, CardReader, HiddenFromCaller};
use crate::who_is_told::record_rules::InheritSource;
use crate::who_is_told::resolve::{
    resolve_monitor_card, ResolvedCardCriteria, ResolvedCardEvent, ResolvedCardGroupingMeta,
    ResolvedMonitorCard,
};
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::WorkspaceEventType;
use ou_model_hooks::service_references::monitor_depends_on_sql;
use ou_notifications::ComingRecord;
use sqlx::{PgPool, Row};

const MAX_CARD_ROWS: i64 = 10_000;
const MAX_MAINTENANCE_WINDOWS: i64 = 20;

/// What the card says starts a workflow that hears of the monitor's status.
const STATUS_CHANGES: &str = "MonitorStatusUpdated";

/// The triggers of the workflows that the card lists, each with what it says starts them
/// (`WhoIsToldWorkflowTrigger`).
const WORKFLOW_TRIGGERS: &[(&str, &str)] = &[
    ("monitor-status-timeline-on-create", STATUS_CHANGES),
    ("monitor-on-update", STATUS_CHANGES),
    ("monitor-on-create-or-update", STATUS_CHANGES),
    ("incident-on-create", "IncidentCreated"),
    ("incident-on-create-or-update", "IncidentCreated"),
    ("alert-on-create", "AlertCreated"),
    ("alert-on-create-or-update", "AlertCreated"),
    ("incident-episode-on-create", "IncidentEpisodeCreated"),
    (
        "incident-episode-on-create-or-update",
        "IncidentEpisodeCreated",
    ),
    ("alert-episode-on-create", "AlertEpisodeCreated"),
    ("alert-episode-on-create-or-update", "AlertEpisodeCreated"),
];

/// Input parameters for PostgreSQL-backed monitor `WhoIsTold` card resolution.
pub(super) struct WhoIsToldMonitorRequest<'a> {
    pub(super) project_id: &'a str,
    pub(super) monitor: &'a MonitorSummary,
    /// What its draft says of a monitor not saved yet; none for a saved one.
    pub(super) new_monitor: Option<&'a NewMonitor>,
    pub(super) refreshed: bool,
}

/// Aggregate counts returned alongside the `WhoIsToldResult` JSON for monitor-group summaries.
pub(super) struct WhoIsToldCardSummary {
    pub(super) payload: Value,
    pub(super) breaks: Vec<Value>,
    pub(super) visible_policy_names: Vec<String>,
    pub(super) has_hidden_policy: bool,
    pub(super) reachable_people_count: usize,
    pub(super) workspace_rule_count: usize,
    pub(super) workflow_count: usize,
    pub(super) is_suppressed_by_dependency: bool,
    pub(super) has_ongoing_maintenance: bool,
}

#[derive(Debug, Clone)]
pub(super) struct LoadedWorkspaceRule {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) event_type: String,
    pub(super) workspace_type: String,
    pub(super) notification_rule: Value,
}

/// The states a new incident and a new alert of the project open in, by id.
#[derive(Debug, Clone, Default)]
pub(super) struct FirstStates {
    incident: Option<String>,
    alert: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct LoadedWorkflow {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) trigger_id: String,
    pub(super) trigger_arguments: Value,
}

/// A status page with the monitor on it.
#[derive(Debug, Clone)]
pub(super) struct LoadedStatusPage {
    pub(super) id: String,
    pub(super) name: String,
    /// The monitor groups it shows the monitor through, by id and name.
    pub(super) groups: Vec<(String, String)>,
    /// Whether it shows incidents.
    pub(super) shows_incidents: bool,
    /// Whether it shows incident episodes.
    pub(super) shows_episodes: bool,
}

#[derive(Debug, Clone)]
pub(super) struct LoadedDependency {
    pub(super) monitor_id: String,
    pub(super) monitor_name: String,
    pub(super) current_status_name: Option<String>,
    pub(super) is_currently_suppressing: bool,
}

#[derive(Debug, Clone)]
pub(super) struct LoadedMaintenanceWindow {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) starts_at: Option<String>,
    pub(super) ends_at: Option<String>,
    pub(super) is_ongoing: bool,
    pub(super) suppresses_alerts: bool,
}

/// Resolves the full PostgreSQL-backed `WhoIsToldResult` JSON for a saved or draft monitor.
pub(super) async fn resolve_monitor_who_is_told_pg(
    pool: &PgPool,
    state: &IncidentsDomainState,
    props: &InteractionProps,
    req: WhoIsToldMonitorRequest<'_>,
) -> Result<WhoIsToldCardSummary, DomainError> {
    let WhoIsToldMonitorRequest {
        project_id,
        monitor,
        new_monitor,
        refreshed,
    } = req;
    let project_uuid = Uuid::parse_str(project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let monitor_uuid = Uuid::parse_str(&monitor.id).ok();
    let now = state.clock.now();

    let creator = new_monitor.and_then(|new| new.creator_user_id.as_deref());

    let chain_monitor = load_chain_monitor(pool, project_uuid, monitor, new_monitor).await?;
    let server = ServerSettings {
        is_billing_enabled: state.is_billing_enabled(),
        env: EnvSource::from_process_env().unwrap_or_default(),
        custom_channels_are_active: state.oncall_store.custom_channels_are_active(),
    };
    let service = pg_service_for_request(state).ok_or_else(|| {
        DomainError::ServiceUnavailable(crate::pg::STORE_UNAVAILABLE_MESSAGE.to_string())
    })?;
    let card = resolve_monitor_card(
        pool,
        state,
        &server,
        project_uuid,
        &chain_monitor,
        creator,
        CardReader::new(service, props, project_id),
    )
    .await?;
    let hidden = read_hidden_from_caller(pool, props, std::slice::from_ref(&card.chain)).await?;

    let status_colors = read_status_colors(pool, project_uuid).await?;
    let project_owners = read_project_owners(state, project_uuid).await?;
    let monitor_owners = match (creator, monitor_uuid) {
        (Some(creator), _) => read_user_name(pool, creator).await?.into_iter().collect(),
        (None, Some(mid)) => read_monitor_owners(pool, project_uuid, mid).await?,
        (None, None) => Vec::new(),
    };
    let monitor_owner_ids = match (creator, monitor_uuid) {
        (Some(creator), _) => vec![creator.to_string()],
        (None, Some(mid)) => read_monitor_owner_ids(pool, mid).await?,
        (None, None) => Vec::new(),
    };
    let (user_names_by_id, team_names_by_id) =
        resolve_card_owner_names(pool, project_uuid, &card).await?;

    let status_pages = match monitor_uuid {
        Some(mid) => read_status_pages_for_monitor(pool, project_uuid, mid).await?,
        None => Vec::new(),
    };
    let workspace_rules = read_workspace_rules(pool, project_uuid).await?;
    let first_states = read_first_states(pool, project_uuid).await?;
    let workflows = read_enabled_workflows(pool, project_uuid).await?;
    let dependencies = match monitor_uuid {
        Some(mid) => read_monitor_dependencies(pool, project_uuid, mid).await?,
        None => Vec::new(),
    };
    let maintenance_windows = match monitor_uuid {
        Some(mid) => read_maintenance_windows(pool, project_uuid, mid).await?,
        None => Vec::new(),
    };

    let readable = collect_readable_ids(ReadableIdInputs {
        state,
        props,
        project_id,
        card: &card,
        status_pages: &status_pages,
        workspace_rules: &workspace_rules,
        workflows: &workflows,
        dependencies: &dependencies,
        maintenance_windows: &maintenance_windows,
    })
    .await?;

    let mut acc = CardSerializationAcc::default();
    let mut criteria_json = Vec::with_capacity(card.criteria.len());
    for crit in &card.criteria {
        criteria_json.push(serialize_criteria(
            crit,
            &SerializeCtx {
                monitor: &chain_monitor,
                hidden: &hidden,
                readable: &readable,
                status_colors: &status_colors,
                channels: &card.chain.channels,
                project_owners: &project_owners,
                monitor_owners: &monitor_owners,
                monitor_owner_ids: &monitor_owner_ids,
                first_states: &first_states,
                user_names: &user_names_by_id,
                team_names: &team_names_by_id,
                status_pages: &status_pages,
                workspace_rules: &workspace_rules,
            },
            &mut acc,
        ));
    }

    let matched_workflows =
        match_triggered_workflows(&workflows, &card.criteria, &hidden, &readable);
    let workflow_count = matched_workflows.len();

    let deps_json: Vec<Value> = dependencies
        .iter()
        .map(|dep| {
            let may_read = readable.can_read("Monitor", &dep.monitor_id);
            let name = if may_read {
                dep.monitor_name.as_str()
            } else {
                ""
            };
            let mut obj = Map::new();
            obj.insert("monitorId".to_string(), json!(dep.monitor_id));
            obj.insert("monitorName".to_string(), json!(name));
            if let Some(status) = dep.current_status_name.as_deref().filter(|_| may_read) {
                obj.insert("currentStatusName".to_string(), json!(status));
            }
            obj.insert(
                "isCurrentlySuppressing".to_string(),
                json!(dep.is_currently_suppressing),
            );
            Value::Object(obj)
        })
        .collect();
    let is_suppressed_by_dependency = dependencies.iter().any(|d| d.is_currently_suppressing);

    let maint_json: Vec<Value> = maintenance_windows
        .iter()
        .map(|mw| {
            let title = if readable.can_read("ScheduledMaintenance", &mw.id) {
                mw.title.as_str()
            } else {
                ""
            };
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(mw.id));
            obj.insert("title".to_string(), json!(title));
            if let Some(ref s) = mw.starts_at {
                obj.insert("startsAt".to_string(), json!(s));
            }
            if let Some(ref e) = mw.ends_at {
                obj.insert("endsAt".to_string(), json!(e));
            }
            obj.insert("isOngoing".to_string(), json!(mw.is_ongoing));
            obj.insert("suppressesAlerts".to_string(), json!(mw.suppresses_alerts));
            Value::Object(obj)
        })
        .collect();
    let has_ongoing_maintenance = maintenance_windows.iter().any(|m| m.is_ongoing);

    let breaks_json = serialize_breaks(&card, &hidden, &readable);

    let mut status_page_ids: Vec<String> = status_pages
        .iter()
        .filter(|page| page.shows_incidents)
        .map(|page| page.id.clone())
        .collect();
    if status_page_ids.is_empty() {
        status_page_ids = monitor.status_page_ids.clone();
    }

    let mut payload = Map::new();
    payload.insert("monitorId".to_string(), json!(card.chain.monitor_id));
    payload.insert("monitorName".to_string(), json!(card.chain.monitor_name));
    payload.insert("checkedAt".to_string(), json!(now.to_rfc3339()));
    payload.insert("criteria".to_string(), Value::Array(criteria_json));
    payload.insert(
        "channels".to_string(),
        serialize_channels(&card.chain.channels),
    );
    payload.insert("breaks".to_string(), Value::Array(breaks_json.clone()));
    payload.insert("workflows".to_string(), Value::Array(matched_workflows));
    payload.insert("dependencies".to_string(), Value::Array(deps_json));
    payload.insert("maintenanceWindows".to_string(), Value::Array(maint_json));
    // Compat fields alongside the full WhoIsToldResult contract.
    payload.insert("refreshed".to_string(), json!(refreshed));
    payload.insert("policies".to_string(), Value::Array(acc.compat_policies));
    payload.insert("statusPageIds".to_string(), json!(status_page_ids));

    Ok(WhoIsToldCardSummary {
        payload: Value::Object(payload),
        breaks: breaks_json,
        visible_policy_names: acc.visible_policy_names,
        has_hidden_policy: acc.has_hidden_policy,
        reachable_people_count: acc.reachable_user_ids.len(),
        workspace_rule_count: acc.workspace_rule_ids.len(),
        workflow_count,
        is_suppressed_by_dependency,
        has_ongoing_maintenance,
    })
}

/// Resolves PostgreSQL-backed `GET /who-is-told/monitor-group/:monitorGroupId` (`#16606`).
pub(super) async fn resolve_monitor_group_who_is_told_pg(
    pool: &PgPool,
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    group_id: &str,
) -> Result<Value, DomainError> {
    let project_uuid = Uuid::parse_str(project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
    let group_uuid = Uuid::parse_str(group_id)
        .map_err(|_| DomainError::BadData("Name the monitor group by its ID.".to_string()))?;

    assert_record_readable_via_pg(state, props, project_id, "MonitorGroup", group_id, || {
        DomainError::BadData("Monitor group not found.".to_string())
    })
    .await?;

    let group_name: Option<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("name", '') FROM "MonitorGroup"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(group_uuid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read monitor group: {e}")))?;
    let Some(group_name) = group_name else {
        return Err(DomainError::BadData("Monitor group not found.".to_string()));
    };

    let all_monitor_ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "monitorId"::text FROM "MonitorGroupResource"
           WHERE "monitorGroupId" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           ORDER BY "monitorId"::text ASC
           LIMIT $3"#,
    )
    .bind(group_uuid)
    .bind(project_uuid)
    .bind(MAX_CARD_ROWS)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read monitor group resources: {e}")))?;

    let readable_monitor_ids = if MONITOR_READ.is_held(props, project_id) {
        find_readable_ids_via_pg(state, props, project_id, "Monitor", &all_monitor_ids).await?
    } else {
        HashSet::new()
    };

    let checked_at = state.clock.now().to_rfc3339();
    let monitor_count = all_monitor_ids.len();
    let mut monitors_with_breaks_count = 0usize;
    let mut monitor_results = Vec::new();
    for monitor_id in &all_monitor_ids {
        if !readable_monitor_ids.contains(&monitor_id.to_lowercase()) {
            continue;
        }
        let Some(m) = state
            .incidents_store
            .get_monitor(monitor_id)
            .await?
            .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
        else {
            continue;
        };
        let summary = resolve_monitor_who_is_told_pg(
            pool,
            state,
            props,
            WhoIsToldMonitorRequest {
                project_id,
                monitor: &m,
                new_monitor: None,
                refreshed: false,
            },
        )
        .await?;
        if !summary.breaks.is_empty() {
            monitors_with_breaks_count = monitors_with_breaks_count.saturating_add(1);
        }
        monitor_results.push(json!({
            "monitorId": m.id,
            "monitorName": m.name,
            "breakCount": summary.breaks.len(),
            "breaks": summary.breaks,
            "policyNames": summary.visible_policy_names,
            "hasHiddenPolicy": summary.has_hidden_policy,
            "reachablePeopleCount": summary.reachable_people_count,
            "workspaceRuleCount": summary.workspace_rule_count,
            "workflowCount": summary.workflow_count,
            "isSuppressedByDependency": summary.is_suppressed_by_dependency,
            "hasOngoingMaintenance": summary.has_ongoing_maintenance,
            "onCallPolicyIds": m.on_call_policy_ids,
            "statusPageIds": m.status_page_ids,
        }));
    }

    Ok(json!({
        "monitorGroupId": group_id,
        "monitorGroupName": group_name,
        "checkedAt": checked_at,
        "monitorCount": monitor_count,
        "readableMonitorCount": monitor_results.len(),
        "monitorsWithBreaksCount": monitors_with_breaks_count,
        "monitors": monitor_results,
    }))
}

/// Builds a [`MonitorOfChain`] from `monitor` plus its description, slug and labels - a new
/// monitor's as its draft says them, a saved one's as PostgreSQL holds them -
/// synthesizing criteria from legacy `on_call_policy_ids` when `monitorSteps` has no criteria.
async fn load_chain_monitor(
    pool: &PgPool,
    project_uuid: Uuid,
    monitor: &MonitorSummary,
    new_monitor: Option<&NewMonitor>,
) -> Result<MonitorOfChain, DomainError> {
    let mut description = String::new();
    let mut slug = String::new();
    let mut label_ids: Vec<String> = Vec::new();
    let mut steps = monitor.monitor_steps.clone();

    if let Some(new_monitor) = new_monitor {
        description.clone_from(&new_monitor.description);
        label_ids.clone_from(&new_monitor.label_ids);
    } else if let Ok(mid) = Uuid::parse_str(&monitor.id) {
        let unread =
            |e: sqlx::Error| DomainError::Internal(format!("Could not read monitor metadata: {e}"));
        let row = sqlx::query(
            r#"SELECT COALESCE(m."description", '') AS "description",
                      COALESCE(m."slug", '') AS "slug",
                      m."monitorSteps",
                      COALESCE((SELECT array_agg(l."labelId"::text ORDER BY l."labelId")
                                FROM "MonitorLabel" l WHERE l."monitorId" = m."_id"),
                               ARRAY[]::text[]) AS "labelIds"
               FROM "Monitor" m
               WHERE m."_id" = $1 AND m."projectId" = $2 AND m."deletedAt" IS NULL"#,
        )
        .bind(mid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await
        .map_err(unread)?;
        if let Some(row) = row {
            description = row.try_get("description").map_err(unread)?;
            slug = row.try_get("slug").map_err(unread)?;
            label_ids = row.try_get("labelIds").map_err(unread)?;
            if steps.is_none() {
                steps = row.try_get("monitorSteps").map_err(unread)?;
            }
        }
    }

    let has_criteria = !crate::who_is_told::criteria::monitor_criteria(steps.as_ref()).is_empty();
    if !has_criteria && !monitor.on_call_policy_ids.is_empty() {
        let mut inc = Map::new();
        inc.insert("id".to_string(), json!("default-incident"));
        inc.insert(
            "title".to_string(),
            json!(format!("{} is down", monitor.name)),
        );
        inc.insert(
            "onCallPolicyIds".to_string(),
            json!(monitor.on_call_policy_ids),
        );
        if let Some(ref sev) = monitor.default_severity_id {
            inc.insert("incidentSeverityId".to_string(), json!(sev));
        }
        steps = Some(json!({
            "monitorStepsInstanceArray": [{
                "id": "step-default",
                "monitorCriteria": {
                    "monitorCriteriaInstanceArray": [{
                        "id": "default",
                        "name": "Default Criteria",
                        "isEnabled": true,
                        "createIncidents": true,
                        "incidents": [Value::Object(inc)]
                    }]
                }
            }]
        }));
    }

    Ok(MonitorOfChain {
        id: monitor.id.clone(),
        name: monitor.name.clone(),
        description,
        slug,
        monitor_type: monitor.monitor_type.clone(),
        monitor_steps: steps,
        label_ids,
    })
}

async fn read_status_colors(
    pool: &PgPool,
    project_uuid: Uuid,
) -> Result<HashMap<String, String>, DomainError> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id"::text, "color" FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           LIMIT $2"#,
    )
    .bind(project_uuid)
    .bind(MAX_CARD_ROWS)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read monitor status colors: {e}")))?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, color)| color.map(|c| (id.to_lowercase(), c)))
        .collect())
}

/// A person as a card names them (`namesOf`): by their name, or else their email address.
fn name_of(name: Option<&str>, email: Option<&str>) -> Option<String> {
    let said = |text: Option<&str>| {
        let text = text.map(str::trim).filter(|text| !text.is_empty());
        text.map(str::to_string)
    };
    said(name).or_else(|| said(email))
}

/// The project's owners (`ProjectService.getOwners`), by id and name: whom the emails to owners go
/// to while a record has none.
async fn read_project_owners(
    state: &IncidentsDomainState,
    project_uuid: Uuid,
) -> Result<Vec<(String, String)>, DomainError> {
    let Some(service) = pg_service_for_request(state) else {
        return Ok(Vec::new());
    };
    let owners = ou_db_pg::project_people::owners(&service, project_uuid).await?;
    let owners = owners.iter().map(|owner| {
        let name = name_of(owner.name.as_deref(), owner.email.as_deref());
        (owner.id.to_string(), name.unwrap_or_default())
    });
    Ok(owners.collect())
}

/// The people told when the monitor's status changes, by name (`MonitorService.findOwners`): its
/// owners, the newest first, then the people of the teams that own it - none who left the project.
async fn read_monitor_owners(
    pool: &PgPool,
    project_uuid: Uuid,
    monitor_uuid: Uuid,
) -> Result<Vec<String>, DomainError> {
    let rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT u."name", u."email"
           FROM (
             SELECT o."userId", 0 AS "place", o."createdAt", o."_id"
             FROM "MonitorOwnerUser" o
             WHERE o."monitorId" = $2 AND o."projectId" = $1 AND o."deletedAt" IS NULL
             UNION ALL
             SELECT tm."userId", 1 AS "place", tm."createdAt", tm."_id"
             FROM "MonitorOwnerTeam" o
             INNER JOIN "TeamMember" tm
               ON tm."teamId" = o."teamId" AND tm."projectId" = $1 AND tm."deletedAt" IS NULL
             WHERE o."monitorId" = $2 AND o."projectId" = $1 AND o."deletedAt" IS NULL
           ) owner
           INNER JOIN "User" u ON u."_id" = owner."userId" AND u."deletedAt" IS NULL
           WHERE EXISTS (
             SELECT 1 FROM "TeamMember" member
             WHERE member."userId" = owner."userId" AND member."projectId" = $1
               AND member."hasAcceptedInvitation" = TRUE AND member."deletedAt" IS NULL
           )
           ORDER BY owner."place", owner."createdAt" DESC, owner."_id"
           LIMIT $3"#,
    )
    .bind(project_uuid)
    .bind(monitor_uuid)
    .bind(MAX_CARD_ROWS)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read the monitor's owners: {e}")))?;
    let rows = rows.iter();
    let names = rows.filter_map(|(name, email)| name_of(name.as_deref(), email.as_deref()));
    Ok(names.collect())
}

/// Whom the monitor's own lists of owners name, by id: the people, then the teams. The chat rules
/// go by these, whoever of them is told.
async fn read_monitor_owner_ids(
    pool: &PgPool,
    monitor_uuid: Uuid,
) -> Result<Vec<String>, DomainError> {
    let mut owners = OwnersReached::default()
        .owners_of(pool, InheritSource::Monitors, &[monitor_uuid.to_string()])
        .await?;
    owners.user_ids.append(&mut owners.team_ids);
    Ok(owners.user_ids)
}

/// The states new records of the project open in: what their create gives them.
async fn read_first_states(pool: &PgPool, project_uuid: Uuid) -> Result<FirstStates, DomainError> {
    let (incident, alert): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT (SELECT "_id"::text FROM "IncidentState"
                   WHERE "projectId" = $1 AND "isCreatedState" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT 1),
                  (SELECT "_id"::text FROM "AlertState"
                   WHERE "projectId" = $1 AND "isCreatedState" = TRUE AND "deletedAt" IS NULL
                   ORDER BY "_id" ASC LIMIT 1)"#,
    )
    .bind(project_uuid)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        DomainError::Internal(format!(
            "Could not read the states new records open in: {e}"
        ))
    })?;
    Ok(FirstStates { incident, alert })
}

/// One person's name.
async fn read_user_name(pool: &PgPool, user_id: &str) -> Result<Option<String>, DomainError> {
    let Ok(user) = Uuid::parse_str(user_id) else {
        return Ok(None);
    };
    let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(user)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read who makes the monitor: {e}")))?;
    Ok(row.and_then(|(name, email)| name_of(name.as_deref(), email.as_deref())))
}

/// Everybody a record's owners are named by: whom its Created email and its episode's name or are
/// addressed to, and the owners that make an on-call rule match, each a team or a person.
fn collect_event_owner_ids(
    ev: &ResolvedCardEvent,
    user_ids: &mut HashSet<Uuid>,
    team_ids: &mut HashSet<Uuid>,
) {
    let uuid = |id: &String| Uuid::parse_str(id).ok();
    let of_episode = ev.grouping_rule_meta.iter();
    for emailed in of_episode
        .map(|meta| &meta.owners.emailed)
        .chain([&ev.emailed])
    {
        let recipients = emailed.recipients.iter().map(|owner| &owner.user_id);
        user_ids.extend(emailed.user_ids.iter().chain(recipients).filter_map(uuid));
        team_ids.extend(emailed.team_ids.iter().filter_map(uuid));
    }
    for id in ev.owner_matches.iter().flat_map(|found| &found.owner_ids) {
        user_ids.extend(uuid(id));
        team_ids.extend(uuid(id));
    }
    if let Some(ref decl) = ev.declares {
        collect_event_owner_ids(&decl.incident, user_ids, team_ids);
    }
}

async fn resolve_card_owner_names(
    pool: &PgPool,
    project_uuid: Uuid,
    card: &ResolvedMonitorCard,
) -> Result<(HashMap<String, String>, HashMap<String, String>), DomainError> {
    let mut user_ids = HashSet::new();
    let mut team_ids = HashSet::new();
    for crit in &card.criteria {
        for ev in &crit.events {
            collect_event_owner_ids(ev, &mut user_ids, &mut team_ids);
        }
    }
    let mut users_map = HashMap::new();
    if !user_ids.is_empty() {
        let uids: Vec<Uuid> = user_ids.into_iter().collect();
        let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT DISTINCT u."_id"::text, u."name", u."email"
               FROM "User" u
               INNER JOIN "TeamMember" tm ON tm."userId" = u."_id"
               WHERE tm."projectId" = $1
                 AND tm."hasAcceptedInvitation" = TRUE
                 AND tm."deletedAt" IS NULL
                 AND u."_id" = ANY($2)
                 AND u."deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .bind(&uids)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Could not read owner user names: {e}")))?;
        for (id, name, email) in rows {
            if let Some(name) = name_of(name.as_deref(), email.as_deref()) {
                users_map.insert(id.to_lowercase(), name);
            }
        }
    }
    let mut teams_map = HashMap::new();
    if !team_ids.is_empty() {
        let tids: Vec<Uuid> = team_ids.into_iter().collect();
        let rows: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id"::text, "name" FROM "Team"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .bind(&tids)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Could not read owner team names: {e}")))?;
        for (id, name) in rows {
            if let Some(n) = name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                teams_map.insert(id.to_lowercase(), n.to_string());
            }
        }
    }
    Ok((users_map, teams_map))
}

/// The pages that show an incident of the monitor as it opens, or the episode it is grouped into:
/// not those that show only the incidents limited to them, as one a monitor opens is limited to
/// none.
async fn read_status_pages_for_monitor(
    pool: &PgPool,
    project_uuid: Uuid,
    monitor_uuid: Uuid,
) -> Result<Vec<LoadedStatusPage>, DomainError> {
    type PageRow = (String, String, bool, bool, Option<String>, Option<String>);
    let rows: Vec<PageRow> = sqlx::query_as(
        r#"SELECT sp."_id"::text AS "spId",
                  COALESCE(sp."name", '') AS "spName",
                  COALESCE(sp."showIncidentsOnStatusPage", TRUE) AS "showsIncidents",
                  COALESCE(sp."showEpisodesOnStatusPage", TRUE) AS "showsEpisodes",
                  mg."_id"::text AS "mgId",
                  mg."name" AS "mgName"
           FROM "StatusPageResource" spr
           INNER JOIN "StatusPage" sp ON sp."_id" = spr."statusPageId"
           LEFT JOIN "MonitorGroup" mg ON mg."_id" = spr."monitorGroupId" AND mg."deletedAt" IS NULL
           WHERE spr."projectId" = $1
             AND spr."deletedAt" IS NULL
             AND sp."projectId" = $1
             AND sp."deletedAt" IS NULL
             AND COALESCE(sp."isArchived", FALSE) = FALSE
             AND (COALESCE(sp."showIncidentsOnStatusPage", TRUE)
                  OR COALESCE(sp."showEpisodesOnStatusPage", TRUE))
             AND sp."onlyShowScopedIncidents" = FALSE
             AND (
               spr."monitorId" = $2
               OR spr."monitorGroupId" IN (
                 SELECT mgr."monitorGroupId"
                 FROM "MonitorGroupResource" mgr
                 WHERE mgr."projectId" = $1
                   AND mgr."monitorId" = $2
                   AND mgr."deletedAt" IS NULL
               )
             )
           ORDER BY sp."createdAt" ASC, sp."_id" ASC
           LIMIT $3"#,
    )
    .bind(project_uuid)
    .bind(monitor_uuid)
    .bind(MAX_CARD_ROWS)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read status pages: {e}")))?;

    // A page's rows follow each other. One that lists the monitor itself names no group.
    let mut pages: Vec<LoadedStatusPage> = Vec::new();
    let mut lists_it_itself: HashSet<String> = HashSet::new();
    for (id, name, shows_incidents, shows_episodes, group_id, group_name) in rows {
        if group_id.is_none() {
            lists_it_itself.insert(id.clone());
        }
        if pages.last().is_none_or(|page| page.id != id) {
            pages.push(LoadedStatusPage {
                id,
                name,
                groups: Vec::new(),
                shows_incidents,
                shows_episodes,
            });
        }
        if let (Some(page), Some(group_id)) = (pages.last_mut(), group_id) {
            if !page.groups.iter().any(|(known, _)| *known == group_id) {
                page.groups.push((group_id, group_name.unwrap_or_default()));
            }
        }
    }
    for page in &mut pages {
        if lists_it_itself.contains(&page.id) {
            page.groups.clear();
        }
    }
    Ok(pages)
}

async fn read_workspace_rules(
    pool: &PgPool,
    project_uuid: Uuid,
) -> Result<Vec<LoadedWorkspaceRule>, DomainError> {
    type WorkspaceRuleRow = (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Value,
    );
    let rows: Vec<WorkspaceRuleRow> = sqlx::query_as(
        r#"SELECT "_id"::text, "name", "eventType", "workspaceType", "notificationRule"
           FROM "WorkspaceNotificationRule"
           WHERE "projectId" = $1
             AND "eventType" IN
                 ('Monitor', 'Incident', 'Alert', 'Incident Episode', 'Alert Episode')
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_uuid)
    .bind(MAX_CARD_ROWS)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read workspace rules: {e}")))?;
    Ok(rows
        .into_iter()
        .map(
            |(id, name, event_type, workspace_type, notification_rule)| LoadedWorkspaceRule {
                id,
                name: name.unwrap_or_default(),
                event_type: event_type.unwrap_or_default(),
                workspace_type: workspace_type.unwrap_or_default(),
                notification_rule,
            },
        )
        .collect())
}

fn split_existing_channel_names(raw: Option<&Value>) -> Vec<String> {
    raw.and_then(Value::as_str)
        .map(|s| {
            s.split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn workspace_rule_channel_names(config: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let should_post = config
        .get("shouldPostToExistingChannel")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if should_post {
        for ch in split_existing_channel_names(config.get("existingChannelNames")) {
            if seen.insert(ch.to_lowercase()) {
                out.push(ch);
            }
        }
        if let Some(extra) = config
            .get("additionalExistingTeamChannels")
            .and_then(Value::as_array)
        {
            for entry in extra {
                for ch in split_existing_channel_names(entry.get("channelNames")) {
                    if seen.insert(ch.to_lowercase()) {
                        out.push(ch);
                    }
                }
            }
        }
    }
    out
}

fn project_workspace_rule(
    rule: &LoadedWorkspaceRule,
    event_kind: &'static str,
    readable: &ReadableIdSets,
) -> Option<Value> {
    let channel_names = workspace_rule_channel_names(&rule.notification_rule);
    let creates_new = rule
        .notification_rule
        .get("shouldCreateNewChannel")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let posts_to_chat = rule
        .notification_rule
        .get("shouldPostToExistingChat")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && rule
            .notification_rule
            .get("existingChatIds")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
    if channel_names.is_empty() && !creates_new && !posts_to_chat {
        return None;
    }
    let can_read = readable.can_read("WorkspaceNotificationRule", &rule.id);
    Some(json!({
        "id": rule.id,
        "name": if can_read { rule.name.as_str() } else { "" },
        "workspaceType": rule.workspace_type,
        "channelNames": if can_read { channel_names } else { Vec::new() },
        "createsNewChannel": creates_new,
        "eventKind": event_kind,
    }))
}

/// The rules for `event_type` that will post about `coming`, as the card lists them. Their
/// conditions are judged by what judges them when they post.
fn rules_that_post(
    rules: &[LoadedWorkspaceRule],
    (event_type, event_kind): (WorkspaceEventType, &'static str),
    coming: ComingRecord,
    readable: &ReadableIdSets,
) -> Vec<Value> {
    let is_matched_by = coming.rule_matcher(event_type);
    rules
        .iter()
        .filter(|rule| {
            rule.event_type == event_type.as_str() && is_matched_by(&rule.notification_rule)
        })
        .filter_map(|rule| project_workspace_rule(rule, event_kind, readable))
        .collect()
}

/// The rules that post the monitor's change to the status `status_id`.
pub(super) fn match_monitor_workspace_rules(
    rules: &[LoadedWorkspaceRule],
    monitor: &MonitorOfChain,
    owner_ids: &[String],
    status_id: &str,
    readable: &ReadableIdSets,
) -> Vec<Value> {
    let coming = ComingRecord {
        title: monitor.name.clone(),
        label_ids: monitor.label_ids.clone(),
        monitor_id: monitor.id.clone(),
        monitor_type: Some(monitor.monitor_type.clone()),
        monitor_status_id: Some(status_id.to_string()),
        owner_ids: owner_ids.to_vec(),
        ..ComingRecord::default()
    };
    let of_monitors = (WorkspaceEventType::Monitor, "MonitorStatus");
    rules_that_post(rules, of_monitors, coming, readable)
}

/// The rules that post the incident or alert `ev` as it opens.
pub(super) fn match_event_workspace_rules(
    rules: &[LoadedWorkspaceRule],
    monitor: &MonitorOfChain,
    first_states: &FirstStates,
    ev: &ResolvedCardEvent,
    readable: &ReadableIdSets,
) -> Vec<Value> {
    let (of_its_kind, first_state) = match ev.event.kind {
        RecordKind::Incident => (
            (WorkspaceEventType::Incident, "Incident"),
            &first_states.incident,
        ),
        RecordKind::Alert => ((WorkspaceEventType::Alert, "Alert"), &first_states.alert),
    };
    let owners = &ev.event.owner_ids;
    let coming = ComingRecord {
        title: ev.title.clone(),
        description: ev.description.clone(),
        state_id: first_state.clone(),
        severity_id: Some(ev.severity_id.clone()),
        label_ids: ev.label_ids.clone(),
        monitor_id: monitor.id.clone(),
        monitor_label_ids: monitor.label_ids.clone(),
        owner_ids: owners
            .user_ids
            .iter()
            .chain(&owners.team_ids)
            .cloned()
            .collect(),
        ..ComingRecord::default()
    };
    rules_that_post(rules, of_its_kind, coming, readable)
}

/// The rules that post the episode a grouping rule opens for an incident or alert, as it opens.
pub(super) fn match_episode_workspace_rules(
    rules: &[LoadedWorkspaceRule],
    first_states: &FirstStates,
    kind: RecordKind,
    meta: &ResolvedCardGroupingMeta,
    readable: &ReadableIdSets,
) -> Vec<Value> {
    let (of_its_kind, first_state) = match kind {
        RecordKind::Incident => (
            (WorkspaceEventType::IncidentEpisode, "IncidentEpisode"),
            &first_states.incident,
        ),
        RecordKind::Alert => (
            (WorkspaceEventType::AlertEpisode, "AlertEpisode"),
            &first_states.alert,
        ),
    };
    let (episode, owners) = (&meta.episode, &meta.owners.owner_ids);
    let coming = ComingRecord {
        title: episode.title.clone(),
        description: episode.description.clone(),
        state_id: first_state.clone(),
        severity_id: Some(episode.severity_id.clone()),
        label_ids: episode.label_ids.clone(),
        owner_ids: owners
            .user_ids
            .iter()
            .chain(&owners.team_ids)
            .cloned()
            .collect(),
        ..ComingRecord::default()
    };
    rules_that_post(rules, of_its_kind, coming, readable)
}

async fn read_enabled_workflows(
    pool: &PgPool,
    project_uuid: Uuid,
) -> Result<Vec<LoadedWorkflow>, DomainError> {
    type WorkflowRow = (String, Option<String>, Option<String>, Option<Value>);
    let trigger_ids: Vec<&str> = WORKFLOW_TRIGGERS.iter().map(|(id, _)| *id).collect();
    let rows: Vec<WorkflowRow> = sqlx::query_as(
        r#"SELECT "_id"::text, "name", "triggerId", "triggerArguments"
           FROM "Workflow"
           WHERE "projectId" = $1
             AND COALESCE("isEnabled", FALSE) = TRUE
             AND COALESCE("isArchived", FALSE) = FALSE
             AND "triggerId" = ANY($2)
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_uuid)
    .bind(trigger_ids)
    .bind(MAX_CARD_ROWS)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read workflows: {e}")))?;
    Ok(rows
        .into_iter()
        .map(|(id, name, trigger_id, trigger_arguments)| LoadedWorkflow {
            id,
            name: name.unwrap_or_default(),
            trigger_id: trigger_id.unwrap_or_default(),
            trigger_arguments: trigger_arguments.unwrap_or(Value::Null),
        })
        .collect())
}

fn workflow_watches_monitor_status(args: &Value) -> bool {
    let Some(listen_on) = args.get("listen-on").and_then(Value::as_object) else {
        return true;
    };
    let watched: Vec<&str> = listen_on
        .iter()
        .filter(|(_, v)| v.as_bool() == Some(true))
        .map(|(k, _)| k.as_str())
        .collect();
    watched.is_empty()
        || watched
            .iter()
            .any(|k| *k == "currentMonitorStatusId" || *k == "currentMonitorStatus")
}

/// What the opening of `event` starts workflows by: itself, and the episode it is grouped into,
/// each unless it is private.
fn workflow_triggers_of(event: &ResolvedCardEvent) -> impl Iterator<Item = &'static str> {
    let (record, episode) = match event.event.kind {
        RecordKind::Incident => ("IncidentCreated", "IncidentEpisodeCreated"),
        RecordKind::Alert => ("AlertCreated", "AlertEpisodeCreated"),
    };
    let grouped = event.grouping_rule_meta.as_ref();
    let opens_episode = grouped.is_some_and(|rule| !rule.is_private);
    let itself = (!event.event.is_private).then_some(record);
    itself.into_iter().chain(opens_episode.then_some(episode))
}

/// The workflows that start when the monitor goes down, each with what starts it. Of a private
/// record that is hidden from the reader nothing is said, its episode neither.
fn match_triggered_workflows(
    workflows: &[LoadedWorkflow],
    criteria: &[ResolvedCardCriteria],
    hidden: &HiddenFromCaller,
    readable: &ReadableIdSets,
) -> Vec<Value> {
    let mut starting: HashSet<&str> = HashSet::new();
    for item in criteria {
        starting.extend(item.status_name.is_some().then_some(STATUS_CHANGES));
        for event in &item.events {
            let declared = event.declares.iter().map(|rule| &rule.incident);
            let shown = std::iter::once(event)
                .chain(declared)
                .take_while(|opened| !hidden.is_hidden(&opened.event));
            starting.extend(shown.flat_map(workflow_triggers_of));
        }
    }
    workflows
        .iter()
        .filter_map(|workflow| {
            let trigger_id = workflow.trigger_id.as_str();
            let (_, trigger) = WORKFLOW_TRIGGERS.iter().find(|(id, _)| *id == trigger_id)?;
            let hears_of_it = !trigger_id.starts_with("monitor-on-")
                || workflow_watches_monitor_status(&workflow.trigger_arguments);
            if !hears_of_it || !starting.contains(trigger) {
                return None;
            }
            let is_readable = readable.can_read("Workflow", &workflow.id);
            let name = if is_readable {
                workflow.name.as_str()
            } else {
                ""
            };
            Some(json!({ "id": workflow.id, "name": name, "trigger": trigger }))
        })
        .collect()
}

/// The monitors that `monitor_uuid` depends on, but for those in a circle with it, which hold
/// nothing of it back.
async fn read_monitor_dependencies(
    pool: &PgPool,
    project_uuid: Uuid,
    monitor_uuid: Uuid,
) -> Result<Vec<LoadedDependency>, DomainError> {
    type DependencyRow = (
        Uuid,
        Option<String>,
        Option<Uuid>,
        Option<String>,
        Option<bool>,
    );
    let depends_on_it = monitor_depends_on_sql(r#"p."_id""#, "$1");
    let parents = format!(
        r#"SELECT p."_id",
                      p."name",
                      ms."_id",
                      ms."name",
                      ms."isOfflineState"
               FROM "MonitorDependency" md
               INNER JOIN "Monitor" p ON p."_id" = md."dependsOnMonitorId"
               LEFT JOIN "MonitorStatus" ms
                 ON ms."_id" = p."currentMonitorStatusId" AND ms."deletedAt" IS NULL
               WHERE md."monitorId" = $1
                 AND md."dependsOnMonitorId" <> $1
                 AND p."projectId" = $2
                 AND p."deletedAt" IS NULL
                 AND NOT {depends_on_it}
               ORDER BY p."createdAt" ASC, p."_id" ASC
               LIMIT $3"#
    );
    let rows: Vec<DependencyRow> = sqlx::query_as(sqlx::AssertSqlSafe(parents))
        .bind(monitor_uuid)
        .bind(project_uuid)
        .bind(MAX_CARD_ROWS)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(format!("Could not read monitor dependencies: {e}")))?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let configured_statuses: HashSet<Uuid> = sqlx::query_scalar(
        r#"SELECT "monitorStatusId" FROM "MonitorDependencySuppressionStatus"
           WHERE "monitorId" = $1"#,
    )
    .bind(monitor_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| {
        DomainError::Internal(format!(
            "Could not read monitor dependency suppression statuses: {e}"
        ))
    })?
    .into_iter()
    .collect();

    Ok(rows
        .into_iter()
        .map(|(pid, pname, st_id, st_name, is_offline)| {
            let is_currently_suppressing = if !configured_statuses.is_empty() {
                st_id.is_some_and(|id| configured_statuses.contains(&id))
            } else {
                is_offline.unwrap_or(false)
            };
            LoadedDependency {
                monitor_id: pid.to_string(),
                monitor_name: pname.unwrap_or_default(),
                current_status_name: st_name,
                is_currently_suppressing,
            }
        })
        .collect())
}

/// The maintenance events that cover the monitor and are not over: those in progress first, then
/// by when they start. Which are which, the project's own list of states says.
async fn read_maintenance_windows(
    pool: &PgPool,
    project_uuid: Uuid,
    monitor_uuid: Uuid,
) -> Result<Vec<LoadedMaintenanceWindow>, DomainError> {
    type MaintenanceRow = (
        String,
        Option<String>,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        bool,
    );
    let states = load_maintenance_states(pool, project_uuid).await?;
    let states_in = |phase: EventPhase| -> Vec<Uuid> {
        states
            .iter()
            .filter(|state| EventPhase::of(&states, state) == phase)
            .map(|state| state.id)
            .collect()
    };
    let rows: Vec<MaintenanceRow> = sqlx::query_as(
        r#"SELECT sm."_id"::text,
                  sm."title",
                  sm."startsAt",
                  sm."endsAt",
                  COALESCE(sm."currentScheduledMaintenanceStateId" = ANY($3), FALSE) AS "isOngoing"
           FROM "ScheduledMaintenance" sm
           INNER JOIN "ScheduledMaintenanceMonitor" smm
             ON smm."scheduledMaintenanceId" = sm."_id"
           WHERE sm."projectId" = $1
             AND smm."monitorId" = $2
             AND sm."deletedAt" IS NULL
             AND NOT COALESCE(sm."currentScheduledMaintenanceStateId" = ANY($4), FALSE)
           ORDER BY "isOngoing" DESC, sm."startsAt" ASC NULLS LAST, sm."_id" ASC
           LIMIT $5"#,
    )
    .bind(project_uuid)
    .bind(monitor_uuid)
    .bind(states_in(EventPhase::InProgress))
    .bind(states_in(EventPhase::Over))
    .bind(MAX_MAINTENANCE_WINDOWS)
    .fetch_all(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("Could not read maintenance windows: {e}")))?;

    Ok(rows
        .into_iter()
        .map(
            |(id, title, starts_at, ends_at, is_ongoing)| LoadedMaintenanceWindow {
                id,
                title: title.unwrap_or_default(),
                starts_at: starts_at.map(|t| t.to_rfc3339()),
                ends_at: ends_at.map(|t| t.to_rfc3339()),
                is_ongoing,
                suppresses_alerts: is_ongoing,
            },
        )
        .collect())
}
