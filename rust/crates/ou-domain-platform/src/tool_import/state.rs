//! What the project has and what the person may create
//! (`ToolImportProjectStateReader`): read again for every preview and every
//! import, so a plan is never made from stale facts.

use super::catalog::definition;
use super::monitors::{address_key_of, TOOL_IMPORT_MONITOR_TYPES};
use super::planner::{
    normalize_import_name, Access, ExistingMonitor, ExistingRecord, PageParts, PlanRoom,
    PreviousRecord, ProjectState,
};
use super::runs::RunSettings;
use super::types::{
    note, note_with, NoteCode, NoteValue, ToolImportInviteTeam, ToolImportNote,
    ToolImportResourceKind as Kind, ToolImportSource,
};
use ou_db_pg::grant_ceiling;
use ou_db_pg::list_order::in_list_order;
use ou_db_pg::metadata::{find_column, find_table};
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PlanType, RbacEngine};
use ou_model_hooks::resource_defaults::{
    ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN, SUBSCRIBER_FREE_PLAN_LIMIT,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The table each kind's records are kept in (`TOOL_IMPORT_KIND_TARGETS`).
pub fn record_table(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Person => None,
        Kind::Team => Some("Team"),
        Kind::Service => Some("Service"),
        Kind::IncidentSeverity => Some("IncidentSeverity"),
        Kind::IncidentState => Some("IncidentState"),
        Kind::IncidentRole => Some("IncidentRole"),
        Kind::IncidentCustomField => Some("IncidentCustomField"),
        Kind::OnCallSchedule => Some("OnCallDutyPolicySchedule"),
        Kind::OnCallPolicy => Some("OnCallDutyPolicy"),
        Kind::Monitor => Some("Monitor"),
        Kind::StatusPage => Some("StatusPage"),
        Kind::StatusPageSubscriber => Some("StatusPageSubscriber"),
    }
}

/// The tables an import creates records in for a kind (`createModels`).
pub fn create_tables(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Person => &["TeamMember"],
        Kind::Team => &["Team"],
        Kind::Service => &["Service"],
        Kind::IncidentSeverity => &["IncidentSeverity"],
        Kind::IncidentState => &["IncidentState"],
        Kind::IncidentRole => &["IncidentRole"],
        Kind::IncidentCustomField => &["IncidentCustomField"],
        Kind::OnCallSchedule => &[
            "OnCallDutyPolicySchedule",
            "OnCallDutyPolicyScheduleLayer",
            "OnCallDutyPolicyScheduleLayerUser",
        ],
        Kind::OnCallPolicy => &["OnCallDutyPolicy", "OnCallDutyPolicyEscalationRule"],
        Kind::Monitor => &["Monitor"],
        // A page and what it shows. Its groups are asked apart
        // (`Access::status_page_group_refusal`): a page whose groups the person
        // or the plan may not make comes over without them.
        Kind::StatusPage => &["StatusPage", "StatusPageResource"],
        Kind::StatusPageSubscriber => &["StatusPageSubscriber"],
    }
}

fn database_error(error: &sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

fn uuid_of(id: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(id.trim())
        .map_err(|_| DbError::BadData("This import was not found.".to_string()))
}

/// `readMembersByEmail`: every member of the project and everyone invited
/// to it, by their email in lowercase.
pub async fn read_members_by_email(
    pool: &PgPool,
    project_id: &str,
) -> Result<HashMap<String, String>, DbError> {
    let rows = sqlx::query(
        r#"SELECT DISTINCT LOWER(u."email") AS email, tm."userId"::text AS user_id
             FROM "TeamMember" tm
             JOIN "User" u ON u."_id" = tm."userId"
            WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL AND u."deletedAt" IS NULL
              AND u."email" IS NOT NULL"#,
    )
    .bind(uuid_of(project_id)?)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let mut members = HashMap::new();
    for row in rows {
        let email: Option<String> = row.try_get("email").ok();
        let user_id: Option<String> = row.try_get("user_id").ok();
        if let (Some(email), Some(user_id)) = (email, user_id) {
            members.entry(email).or_insert(user_id);
        }
    }
    Ok(members)
}

/// `readNamedRecords`: the project's records of a table, by id and name -
/// every one: what an import's items are matched to by name, and what tells
/// whether a record an earlier import made is still there. A record with no
/// name is no match for anything.
async fn read_named_records(
    pool: &PgPool,
    project: Uuid,
    table: &str,
) -> Result<Vec<ExistingRecord>, DbError> {
    let sql = format!(
        r#"SELECT "_id"::text AS id, "name" FROM "{table}"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "_id""#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project)
        .fetch_all(pool)
        .await
        .map_err(|error| database_error(&error))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id: String = row.try_get("id").ok()?;
            let name: Option<String> = row.try_get("name").ok().flatten();
            Some(ExistingRecord {
                id,
                name: name.unwrap_or_default(),
            })
        })
        .filter(|record| !record.id.is_empty() && !normalize_import_name(&record.name).is_empty())
        .collect())
}

/// `readExistingMonitors`: the project's monitors of the types an import
/// creates, with what each checks - for matching an imported check to the
/// same monitor - every one.
async fn read_existing_monitors(
    pool: &PgPool,
    project: Uuid,
) -> Result<Vec<ExistingMonitor>, DbError> {
    let types: Vec<String> = TOOL_IMPORT_MONITOR_TYPES
        .iter()
        .map(ToString::to_string)
        .collect();
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "name", "monitorType", "monitorSteps"
             FROM "Monitor"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "monitorType" = ANY($2)
            ORDER BY "_id""#,
    )
    .bind(project)
    .bind(&types)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id: String = row.try_get("id").ok()?;
            let monitor_type: String = row.try_get::<Option<String>, _>("monitorType").ok()??;
            let steps: Option<Value> = row
                .try_get::<Option<Value>, _>("monitorSteps")
                .ok()
                .flatten();
            Some(ExistingMonitor {
                address_key: address_key_of(&monitor_type, steps.as_ref()),
                id,
                name: row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                monitor_type,
            })
        })
        .filter(|monitor| !monitor.id.is_empty() && !monitor.monitor_type.is_empty())
        .collect())
}

/// The project's status page subscribers (`readExistingSubscribers`), every
/// one: as records an earlier import may have made (by their email), and
/// each page's emails, for matching someone who already follows the page.
async fn read_existing_subscribers(
    pool: &PgPool,
    project: Uuid,
) -> Result<(Vec<ExistingRecord>, HashMap<String, HashSet<String>>), DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "statusPageId"::text AS status_page_id,
                  "subscriberEmail"::text AS email
             FROM "StatusPageSubscriber"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
            ORDER BY "_id""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let mut records = Vec::new();
    let mut emails_by_page: HashMap<String, HashSet<String>> = HashMap::new();
    for row in rows {
        let Some(id) = row.try_get::<Option<String>, _>("id").ok().flatten() else {
            continue;
        };
        let email = row
            .try_get::<Option<String>, _>("email")
            .ok()
            .flatten()
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let page_id: Option<String> = row.try_get("status_page_id").ok().flatten();
        records.push(ExistingRecord {
            id,
            name: email.clone(),
        });
        if let Some(page_id) = page_id.filter(|_| !email.is_empty()) {
            emails_by_page
                .entry(page_id.to_lowercase())
                .or_default()
                .insert(email);
        }
    }
    Ok((records, emails_by_page))
}

fn existing_of(row: &sqlx::postgres::PgRow) -> Option<ExistingRecord> {
    let id: String = row.try_get::<Option<String>, _>("id").ok()??;
    Some(ExistingRecord {
        id,
        name: row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default(),
    })
}

/// `readImportedSubscriberIds`: the tool's ids of the status page subscribers
/// earlier imports from `source` brought over that the project still has.
pub async fn read_imported_subscriber_ids(
    pool: &PgPool,
    project_id: &str,
    source: ToolImportSource,
) -> Result<HashSet<String>, DbError> {
    let ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT r."sourceId" FROM "ToolImportRecord" r
             JOIN "StatusPageSubscriber" s
               ON s."_id" = r."recordId" AND s."projectId" = r."projectId" AND s."deletedAt" IS NULL
            WHERE r."projectId" = $1 AND r."source" = $2 AND r."kind" = 'StatusPageSubscriber'
              AND r."deletedAt" IS NULL AND r."sourceId" <> ''"#,
    )
    .bind(uuid_of(project_id)?)
    .bind(source.as_str())
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    Ok(ids.into_iter().collect())
}

/// The names of the layers of each on-call schedule the project has, by the
/// schedule's id.
pub async fn read_layer_names(
    pool: &PgPool,
    project_id: &str,
) -> Result<HashMap<String, Vec<String>>, DbError> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "onCallDutyPolicyScheduleId"::text, "name" FROM "OnCallDutyPolicyScheduleLayer"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND "onCallDutyPolicyScheduleId" IS NOT NULL
            ORDER BY "order", "_id""#,
    )
    .bind(uuid_of(project_id)?)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let mut names: HashMap<String, Vec<String>> = HashMap::new();
    for (schedule_id, name) in rows {
        names
            .entry(schedule_id)
            .or_default()
            .push(name.unwrap_or_default());
    }
    Ok(names)
}

/// The ids of the on-call schedules that each on-call policy of the project
/// pages, by the policy's id.
async fn read_paged_schedules(
    pool: &PgPool,
    project: Uuid,
) -> Result<HashMap<String, HashSet<String>>, DbError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT DISTINCT "onCallDutyPolicyId"::text, "onCallDutyPolicyScheduleId"::text
             FROM "OnCallDutyPolicyEscalationRuleSchedule"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND "onCallDutyPolicyId" IS NOT NULL AND "onCallDutyPolicyScheduleId" IS NOT NULL"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let mut paged: HashMap<String, HashSet<String>> = HashMap::new();
    for (policy_id, schedule_id) in rows {
        paged.entry(policy_id).or_default().insert(schedule_id);
    }
    Ok(paged)
}

/// What the project's status pages show, by the page's id.
async fn read_page_parts(
    pool: &PgPool,
    project: Uuid,
    source: ToolImportSource,
) -> Result<HashMap<String, PageParts>, DbError> {
    let shown: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "statusPageId"::text, "monitorId"::text FROM "StatusPageResource"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND "statusPageId" IS NOT NULL AND "monitorId" IS NOT NULL"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let mut parts: HashMap<String, PageParts> = HashMap::new();
    for (page_id, monitor_id) in shown {
        let page = parts.entry(page_id).or_default();
        page.monitor_ids.insert(monitor_id);
    }
    for (page_id, source_id) in read_monitors_after_pages(pool, project, source, None).await? {
        let page = parts.entry(page_id).or_default();
        page.newer_source_ids.insert(source_id);
    }
    Ok(parts)
}

/// The monitors that imports of `source` brought over after a status page was
/// finished: the page's id and the tool's id of the monitor, for all pages or
/// for the one with the id `only`.
pub(super) async fn read_monitors_after_pages(
    pool: &PgPool,
    project: Uuid,
    source: ToolImportSource,
    only: Option<Uuid>,
) -> Result<Vec<(String, String)>, DbError> {
    sqlx::query_as(
        r#"SELECT p."recordId"::text, m."sourceId"
             FROM "ToolImportRecord" p
             JOIN "ToolImportRecord" m
               ON m."projectId" = p."projectId" AND m."source" = p."source"
              AND m."kind" = 'Monitor' AND m."deletedAt" IS NULL
              AND m."sourceId" IS NOT NULL AND m."createdAt" > p."updatedAt"
            WHERE p."projectId" = $1 AND p."source" = $2 AND p."kind" = 'StatusPage'
              AND p."deletedAt" IS NULL AND p."recordId" IS NOT NULL
              AND ($3::uuid IS NULL OR p."recordId" = $3)"#,
    )
    .bind(project)
    .bind(source.as_str())
    .bind(only)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))
}

/// The incident states OneUptime starts and ends incidents in, and the role
/// that leads every incident: the first state from the top that carries
/// each flag (`ResolvedStateUtil.getResolvedState`), and the primary role.
async fn read_incident_defaults(
    pool: &PgPool,
    project: Uuid,
) -> Result<
    (
        Option<ExistingRecord>,
        Option<ExistingRecord>,
        Option<ExistingRecord>,
    ),
    DbError,
> {
    let states = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "_id"::text AS id, "name",
                  COALESCE("isCreatedState", false) AS is_created,
                  COALESCE("isResolvedState", false) AS is_resolved
             FROM "IncidentState"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
            ORDER BY {}"#,
        in_list_order("IncidentState")
    )))
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let flagged = |flag: &str| {
        states
            .iter()
            .find(|row| row.try_get::<bool, _>(flag).unwrap_or(false))
            .and_then(existing_of)
    };
    let created = flagged("is_created");
    let resolved = flagged("is_resolved");
    let primary = sqlx::query(
        r#"SELECT "_id"::text AS id, "name" FROM "IncidentRole"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isPrimaryRole" = true
            ORDER BY "createdAt" ASC, "_id" ASC LIMIT 1"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error(&error))?
    .as_ref()
    .and_then(existing_of);
    Ok((created, resolved, primary))
}

/// `readState`: what the project has of the kinds `source` brings over.
pub async fn read_state(
    pool: &PgPool,
    project_id: &str,
    source: ToolImportSource,
) -> Result<ProjectState, DbError> {
    let project = uuid_of(project_id)?;
    let kinds = definition(source).kinds;
    let mut state = ProjectState {
        member_user_ids_by_email: read_members_by_email(pool, project_id).await?,
        ..ProjectState::default()
    };
    for kind in kinds {
        // Subscribers have no name to match by: they are read their own way.
        if *kind == Kind::StatusPageSubscriber {
            continue;
        }
        let Some(table) = record_table(*kind) else {
            continue;
        };
        let records = read_named_records(pool, project, table).await?;
        state.existing_by_kind.insert(*kind, records);
    }
    if kinds.contains(&Kind::OnCallSchedule) {
        state.layer_names_by_schedule_id = read_layer_names(pool, project_id).await?;
        state.schedule_ids_by_policy_id = read_paged_schedules(pool, project).await?;
    }
    if kinds.contains(&Kind::Monitor) {
        state.existing_monitors = read_existing_monitors(pool, project).await?;
    }
    if kinds.contains(&Kind::StatusPage) {
        state.parts_by_status_page_id = read_page_parts(pool, project, source).await?;
    }
    if kinds.contains(&Kind::StatusPageSubscriber) {
        let (records, emails_by_page) = read_existing_subscribers(pool, project).await?;
        state
            .existing_by_kind
            .insert(Kind::StatusPageSubscriber, records);
        state.subscriber_emails_by_status_page_id = emails_by_page;
    }
    let (created, resolved, primary) = read_incident_defaults(pool, project).await?;
    state.created_incident_state = created;
    state.resolved_incident_state = resolved;
    state.primary_incident_role = primary;
    let member_ids: HashSet<String> = state
        .member_user_ids_by_email
        .values()
        .map(|id| id.to_lowercase())
        .collect();
    let existing_ids: HashMap<Kind, HashSet<String>> = state
        .existing_by_kind
        .iter()
        .map(|(kind, records)| {
            (
                *kind,
                records
                    .iter()
                    .map(|record| record.id.to_lowercase())
                    .collect(),
            )
        })
        .collect();
    let rows = sqlx::query(
        r#"SELECT "kind", "sourceId", "recordId"::text AS record_id, "isComplete"
             FROM "ToolImportRecord"
            WHERE "projectId" = $1 AND "source" = $2 AND "deletedAt" IS NULL
            ORDER BY "createdAt", "_id""#,
    )
    .bind(project)
    .bind(source.as_str())
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let mut previous = Vec::new();
    for row in rows {
        let kind: Option<String> = row.try_get("kind").ok().flatten();
        let Some(kind) = kind.as_deref().and_then(Kind::parse) else {
            continue;
        };
        let source_id: Option<String> = row.try_get("sourceId").ok().flatten();
        let record_id: Option<String> = row.try_get("record_id").ok().flatten();
        let (Some(source_id), Some(record_id)) = (
            source_id.filter(|id| !id.is_empty()),
            record_id.filter(|id| !id.is_empty()),
        ) else {
            continue;
        };
        let is_complete: Option<bool> = row.try_get("isComplete").ok().flatten();
        let still_exists = if kind == Kind::Person {
            member_ids.contains(&record_id.to_lowercase())
        } else {
            existing_ids
                .get(&kind)
                .is_some_and(|ids| ids.contains(&record_id.to_lowercase()))
        };
        previous.push(PreviousRecord {
            kind,
            source_id,
            record_id,
            is_complete: is_complete != Some(false),
            still_exists,
        });
    }
    state.previous_records = previous;
    Ok(state)
}

/// The plan a refusal names (from `plan_required_message`), or none.
fn plan_named_in(message: &str) -> Option<&'static str> {
    [
        PlanType::Growth,
        PlanType::Scale,
        PlanType::Enterprise,
        PlanType::Free,
    ]
    .into_iter()
    .find(|plan| message.contains(&format!("needs the {} plan", plan.as_str())))
    .map(PlanType::as_str)
}

/// Why `props` may not create a record in `table`, as a note, or none.
fn create_refusal(
    rbac: &RbacEngine,
    table: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Option<ToolImportNote> {
    let Some(descriptor) = find_table(table) else {
        return Some(note(NoteCode::NoPermission));
    };
    let mut data = Map::new();
    data.insert("projectId".into(), json!(project_id));
    match rbac.check_create_permission(descriptor, &data, props, Vec::new()) {
        Ok(_) => None,
        Err(DbError::PaymentRequired(message)) => Some(match plan_named_in(&message) {
            Some(plan) => note_with(NoteCode::NeedsPlan, [("plan", NoteValue::from(plan))]),
            None => note(NoteCode::NoPermission),
        }),
        Err(_) => Some(note(NoteCode::NoPermission)),
    }
}

/// Why `props` may not create a record whose `column` holds `value` on the
/// project's plan (`getColumnCreateRefusal`): `NeedsPlan`, naming the plan
/// the column needs, or none. A plan-gated column left at its default - the
/// feature off - needs no plan, and neither OneUptime itself nor a server
/// admin is held to one.
fn column_create_refusal(
    rbac: &RbacEngine,
    billing_enabled: bool,
    table: &str,
    column: &str,
    value: &Value,
    props: &InteractionProps,
) -> Option<ToolImportNote> {
    if !billing_enabled || props.is_root || props.is_master_admin {
        return None;
    }
    let descriptor = find_table(table)?;
    let column = find_column(descriptor, column)?;
    // A caller whose plan is not known is on no plan that meets a gate.
    let mut asked = props.clone();
    if asked.current_plan.is_none() {
        asked.current_plan = Some(PlanType::Free);
    }
    match rbac.check_column_billing_permission(
        descriptor,
        column,
        value,
        &asked,
        DatabaseRequestType::Create,
    ) {
        Err(DbError::PaymentRequired(message)) => plan_named_in(&message)
            .map(|plan| note_with(NoteCode::NeedsPlan, [("plan", NoteValue::from(plan))])),
        _ => None,
    }
}

// ---- The grant ceiling (`TeamPermissionService`): someone may add a person
// ---- only to a team whose every row they could hand on themselves. The
// ---- ceiling is `ou_db_pg::grant_ceiling`'s, the one every team write is held to.

struct TeamRow {
    id: String,
    name: String,
    created_at: Option<String>,
}

/// A row of a team's permissions, as it is handed on with the team.
struct PermissionRow {
    team_id: String,
    permission: String,
    is_block: bool,
    scope: Option<String>,
    label_ids: Vec<String>,
}

/// `findTeamsCallerCannotGrant`: the teams (by id, lowercase) someone could
/// not add a person to - every row of a team, allow or block, is handed on
/// with it, and each is held to the ceiling every grant is held to.
fn teams_caller_cannot_grant(
    props: &InteractionProps,
    project_id: &str,
    rows: &[PermissionRow],
) -> HashSet<String> {
    let mut refused = HashSet::new();
    if grant_ceiling::can_grant_every_permission_in(props, project_id) {
        return refused;
    }
    for row in rows {
        let team_id = row.team_id.to_lowercase();
        if refused.contains(&team_id) {
            continue;
        }
        if !grant_ceiling::may_give_team_permission_in(
            props,
            project_id,
            &row.permission,
            grant_ceiling::scope_named(row.scope.as_deref()),
            &row.label_ids,
            None,
        ) {
            refused.insert(team_id);
        }
    }
    refused
}

/// `readInviteTeams`: the teams the person could add someone to - only the
/// teams whose rows they could grant - and the one picked to start with: the
/// project's members team, by the rule every invitation follows
/// (`DefaultInviteTeamRule`), first.
async fn read_invite_teams(
    pool: &PgPool,
    project_id: &str,
    props: &InteractionProps,
) -> Result<(Vec<ToolImportInviteTeam>, Option<String>), DbError> {
    let project = uuid_of(project_id)?;
    let teams: Vec<TeamRow> = sqlx::query(
        r#"SELECT "_id"::text AS id, "name",
                  to_char("createdAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at
             FROM "Team" WHERE "projectId" = $1 AND "deletedAt" IS NULL
            ORDER BY "createdAt", "_id""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?
    .iter()
    .filter_map(|row| {
        Some(TeamRow {
            id: row.try_get("id").ok()?,
            name: row.try_get::<Option<String>, _>("name").ok().flatten().unwrap_or_default(),
            created_at: row.try_get("created_at").ok(),
        })
    })
    .collect();
    let rows: Vec<PermissionRow> = sqlx::query(
        r#"SELECT tp."teamId"::text AS team_id, tp."permission",
                  COALESCE(tp."isBlockPermission", false) AS is_block, tp."scope",
                  ARRAY(SELECT LOWER(tpl."labelId"::text)
                          FROM "TeamPermissionLabel" tpl
                          JOIN "Label" l ON l."_id" = tpl."labelId" AND l."deletedAt" IS NULL
                         WHERE tpl."teamPermissionId" = tp."_id"
                         ORDER BY 1) AS label_ids
             FROM "TeamPermission" tp
            WHERE tp."projectId" = $1 AND tp."deletedAt" IS NULL AND tp."teamId" IS NOT NULL
            ORDER BY tp."_id""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?
    .iter()
    .filter_map(|row| {
        Some(PermissionRow {
            team_id: row.try_get("team_id").ok()?,
            permission: row.try_get::<Option<String>, _>("permission").ok()??,
            is_block: row.try_get("is_block").unwrap_or(false),
            scope: row.try_get("scope").ok().flatten(),
            label_ids: row
                .try_get::<Option<Vec<String>>, _>("label_ids")
                .ok()
                .flatten()
                .unwrap_or_default(),
        })
    })
    .collect();
    let refused = teams_caller_cannot_grant(props, project_id, &rows);
    let grantable: Vec<&TeamRow> = teams
        .iter()
        .filter(|team| !refused.contains(&team.id.to_lowercase()))
        .collect();
    let is_members_name = |name: &str| name.trim().eq_ignore_ascii_case("Members");
    let is_members_team = |team: &TeamRow| {
        let own: Vec<&PermissionRow> = rows.iter().filter(|row| row.team_id == team.id).collect();
        own.iter().any(|row| {
            !row.is_block
                && row.permission == "ProjectMember"
                && row.scope.as_deref() == Some("All")
        }) && !own
            .iter()
            .any(|row| row.is_block && row.permission == "ProjectMember")
    };
    let members_teams: Vec<&&TeamRow> = grantable
        .iter()
        .filter(|team| is_members_team(team))
        .collect();
    let mut candidates: Vec<&TeamRow> = members_teams
        .iter()
        .filter(|team| is_members_name(&team.name))
        .chain(
            members_teams
                .iter()
                .filter(|team| !is_members_name(&team.name)),
        )
        .map(|team| **team)
        .collect();
    if candidates.is_empty() {
        candidates = grantable
            .iter()
            .copied()
            .filter(|team| is_members_name(&team.name))
            .collect();
    }
    let default_id = candidates.first().map(|team| team.id.clone());
    let mut ordered: Vec<ToolImportInviteTeam> = Vec::new();
    if let Some(default_id) = &default_id {
        if let Some(team) = grantable.iter().find(|team| &team.id == default_id) {
            ordered.push(ToolImportInviteTeam {
                id: team.id.clone(),
                name: team.name.clone(),
                created_at: team.created_at.clone(),
            });
        }
    }
    for team in &grantable {
        if Some(&team.id) != default_id.as_ref() {
            ordered.push(ToolImportInviteTeam {
                id: team.id.clone(),
                name: team.name.clone(),
                created_at: team.created_at.clone(),
            });
        }
    }
    Ok((ordered, default_id))
}

async fn count_in_project(pool: &PgPool, project: Uuid, table: &str) -> Result<i64, DbError> {
    let sql = format!(
        r#"SELECT COUNT(*)::bigint FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project)
        .fetch_one(pool)
        .await
        .map_err(|error| database_error(&error))
}

/// `readFreePlanRoom`: how many more status pages and subscribers the Free
/// plan has room for in the project, counted as their own creates count them.
async fn read_free_plan_room(
    pool: &PgPool,
    project: Uuid,
    kinds: &[Kind],
) -> Result<HashMap<Kind, PlanRoom>, DbError> {
    let mut room = HashMap::new();
    let room_of = |limit: u64, used: i64| {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        PlanRoom {
            room: (limit - used).max(0),
            limit,
            note_code: None,
        }
    };
    if kinds.contains(&Kind::StatusPage) {
        let used = count_in_project(pool, project, "StatusPage").await?;
        room.insert(
            Kind::StatusPage,
            room_of(ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN, used),
        );
    }
    if kinds.contains(&Kind::StatusPageSubscriber) {
        let used = count_in_project(pool, project, "StatusPageSubscriber").await?;
        room.insert(
            Kind::StatusPageSubscriber,
            room_of(SUBSCRIBER_FREE_PLAN_LIMIT, used),
        );
    }
    Ok(room)
}

/// `readMonitorRoom` (`ActiveMonitorLimit.getStatus`): how many more checked
/// monitors the project's plan has room for, and which limit says so - the
/// lower of what its own plan includes (`activeMonitorsLimit`, from 1) and,
/// on the Free plan, what the server gives it, its own on a tie. None while
/// billing is off, and when the plan cannot be read (a project with no plan
/// yet): every monitor the import makes is still held to its own create.
async fn read_monitor_room(
    pool: &PgPool,
    settings: &RunSettings,
    project: Uuid,
    props: &InteractionProps,
) -> Result<Option<PlanRoom>, DbError> {
    if !settings.billing_enabled {
        return Ok(None);
    }
    let row = sqlx::query(
        r#"SELECT "paymentProviderPlanId", "activeMonitorsLimit"::bigint AS active_monitors_limit
             FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(|error| database_error(&error))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let plan_id: Option<String> = row.try_get("paymentProviderPlanId").ok().flatten();
    if plan_id.as_deref().unwrap_or_default().is_empty() {
        return Ok(None);
    }
    let Some(plan) = props.current_plan else {
        return Ok(None);
    };
    let of_plan = row
        .try_get::<Option<i64>, _>("active_monitors_limit")
        .ok()
        .flatten()
        .filter(|limit| *limit >= 1)
        .map(|limit| (limit, NoteCode::MonitorLimitReached));
    let of_free_plan = (plan == PlanType::Free).then(|| {
        (
            i64::try_from(settings.free_plan_active_monitor_limit).unwrap_or(i64::MAX),
            NoteCode::MonitorPlanLimit,
        )
    });
    let limit = match (of_plan, of_free_plan) {
        (Some(own), Some(free)) if free.0 < own.0 => Some(free),
        (Some(own), _) => Some(own),
        (None, free) => free,
    };
    let Some((limit, note_code)) = limit else {
        return Ok(None);
    };
    let active: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "Monitor"
            WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await
    .map_err(|error| database_error(&error))?;
    Ok(Some(PlanRoom {
        room: (limit - active).max(0),
        limit,
        note_code: Some(note_code),
    }))
}

/// Why the project may make no monitor that is checked: such a monitor is
/// charged for as it is used, and the project has no way to pay. Asked as the
/// monitor's own create asks, so a payment method added a moment ago counts.
/// When it cannot be read nothing is refused here: every monitor the import
/// makes is still held to its own create.
async fn read_checked_monitor_refusal(
    settings: &RunSettings,
    project: Uuid,
) -> Option<ToolImportNote> {
    if !settings.billing_enabled {
        return None;
    }
    let pays = settings.pays_as_it_goes.as_ref()?;
    match pays.can_use_pay_as_you_go_now(project).await {
        Ok(true) => None,
        Ok(false) => Some(note(NoteCode::MonitorNeedsPaymentMethod)),
        Err(error) => {
            tracing::error!(
                "Import: could not read whether project {project} has a way to pay: {error}"
            );
            None
        }
    }
}

/// `readAccess`: what `props` may create of what `source` brings over, the
/// teams people may be invited to, and the plan's limits.
pub async fn read_access(
    pool: &PgPool,
    rbac: &RbacEngine,
    settings: &RunSettings,
    project_id: &str,
    source: ToolImportSource,
    props: &InteractionProps,
) -> Result<Access, DbError> {
    let project = uuid_of(project_id)?;
    let kinds = definition(source).kinds;
    let mut access = Access::default();
    for kind in kinds {
        if *kind == Kind::Person {
            continue;
        }
        if let Some(refusal) = create_tables(*kind)
            .iter()
            .find_map(|table| create_refusal(rbac, table, project_id, props))
        {
            access.create_refusals.insert(*kind, refusal);
        }
    }
    let is_on_free_plan = settings.billing_enabled
        && !props.is_root
        && !props.is_master_admin
        && props.current_plan == Some(PlanType::Free);
    if is_on_free_plan {
        let counted: Vec<Kind> = [Kind::StatusPage, Kind::StatusPageSubscriber]
            .into_iter()
            .filter(|kind| kinds.contains(kind))
            .collect();
        access.plan_room_by_kind = read_free_plan_room(pool, project, &counted).await?;
    }
    // Monitors that are checked, against the plan's limit on active monitors,
    // counted as every monitor create counts them, whoever imports.
    if kinds.contains(&Kind::Monitor) {
        if let Some(room) = read_monitor_room(pool, settings, project, props).await? {
            access.plan_room_by_kind.insert(Kind::Monitor, room);
        }
        if !props.is_root {
            access.checked_monitor_refusal = read_checked_monitor_refusal(settings, project).await;
        }
    }
    access.invite_refusal = create_refusal(rbac, "TeamMember", project_id, props).or_else(|| {
        // A project on the Free plan has room for one member, its owner.
        is_on_free_plan
            .then(|| note_with(NoteCode::NeedsPlan, [("plan", NoteValue::from("Growth"))]))
    });
    if access.invite_refusal.is_none() {
        let (teams, default_id) = read_invite_teams(pool, project_id, props).await?;
        access.invite_teams = teams;
        access.default_invite_team_id = default_id;
    }
    access.is_limited_to_one_level_per_policy = is_on_free_plan;
    access.status_page_group_refusal = create_refusal(rbac, "StatusPageGroup", project_id, props);
    // What a status page can be on the project's plan: private, and one whose
    // visitors choose the parts they follow - each a plan-gated column.
    access.private_status_page_refusal = column_create_refusal(
        rbac,
        settings.billing_enabled,
        "StatusPage",
        "isPublicStatusPage",
        &json!(false),
        props,
    );
    access.subscriber_choice_refusal = column_create_refusal(
        rbac,
        settings.billing_enabled,
        "StatusPage",
        "allowSubscribersToChooseResources",
        &json!(true),
        props,
    );
    Ok(access)
}

/// `assertCanImportAnything`: whether `props` may create anything `source`
/// brings over.
pub fn can_import_anything(
    rbac: &RbacEngine,
    project_id: &str,
    source: ToolImportSource,
    props: &InteractionProps,
) -> bool {
    definition(source).kinds.iter().any(|kind| {
        let tables = create_tables(*kind);
        !tables.is_empty()
            && tables
                .iter()
                .all(|table| create_refusal(rbac, table, project_id, props).is_none())
    })
}

/// The JSON a note value is read from, for the tests.
pub fn note_value(note: &ToolImportNote, key: &str) -> Option<Value> {
    note.values
        .as_ref()
        .and_then(|values| values.get(key).cloned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::grant_ceiling::can_grant_every_permission_in as can_grant_every_permission;
    use ou_db_pg::{PermissionScope, UserPermission, UserTenantAccessPermission};

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const PERSON: &str = "22222222-2222-4222-8222-222222222222";
    const LABEL_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const LABEL_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

    /// A member of the project holding `rows` there.
    fn member(rows: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user(PERSON, Some(PROJECT));
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    /// A row of `team`, as the teams' permissions are read.
    fn row(
        team: &str,
        permission: &str,
        is_block: bool,
        scope: Option<&str>,
        labels: &[&str],
    ) -> PermissionRow {
        PermissionRow {
            team_id: team.to_string(),
            permission: permission.to_string(),
            is_block,
            scope: scope.map(ToString::to_string),
            label_ids: labels.iter().map(ToString::to_string).collect(),
        }
    }

    fn refused(props: &InteractionProps, rows: &[PermissionRow]) -> Vec<String> {
        let mut teams: Vec<String> = teams_caller_cannot_grant(props, PROJECT, rows)
            .into_iter()
            .collect();
        teams.sort();
        teams
    }

    /// Root, a master admin and an unblocked Project Owner hand on every team.
    #[test]
    fn whoever_may_grant_every_permission_may_invite_to_every_team() {
        let rows = [row("admins", "ProjectAdmin", false, Some("All"), &[])];
        assert!(refused(&InteractionProps::root(), &rows).is_empty());
        let mut admin = member(Vec::new());
        admin.is_master_admin = true;
        assert!(refused(&admin, &rows).is_empty());
        let owner = member(vec![UserPermission::allow("ProjectOwner")]);
        assert!(can_grant_every_permission(&owner, PROJECT));
        assert!(refused(&owner, &rows).is_empty());
        // A Project Owner whose ownership a block takes away is weighed row by row.
        let blocked = member(vec![
            UserPermission::allow("ProjectOwner"),
            UserPermission::block("ProjectOwner"),
        ]);
        assert!(!can_grant_every_permission(&blocked, PROJECT));
        assert_eq!(refused(&blocked, &rows), vec!["admins"]);
        // Ownership limited to labels is not ownership of the whole project.
        let mut labelled = UserPermission::allow("ProjectOwner").with_labels([LABEL_A]);
        labelled.scope = Some(PermissionScope::Labels);
        assert!(!can_grant_every_permission(
            &member(vec![labelled]),
            PROJECT
        ));
    }

    /// Everyone else may invite only to a team whose every row, allow or block,
    /// they hold at the same or a broader scope themselves.
    #[test]
    fn a_team_is_offered_only_when_the_inviter_could_grant_each_of_its_rows() {
        let props = member(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::allow("EditMonitor").with_labels([LABEL_A]),
            UserPermission::allow("ReadIncident"),
            UserPermission::block("ReadIncident").with_labels([LABEL_B]),
        ]);
        let rows = [
            // Held for the whole project: theirs to hand on.
            row("members", "ProjectMember", false, Some("All"), &[]),
            // A permission they do not hold.
            row("admins", "ProjectMember", false, Some("All"), &[]),
            row("admins", "ProjectAdmin", false, Some("All"), &[]),
            // A block is handed on too, so it needs the permission it blocks.
            row("no-deletes", "DeleteMonitor", true, None, &[]),
            // Labels the inviter holds the permission for: covered.
            row("label-a", "EditMonitor", false, Some("Labels"), &[LABEL_A]),
            // A label they do not hold it for, or the whole project: not.
            row(
                "label-ab",
                "EditMonitor",
                false,
                Some("Labels"),
                &[LABEL_A, LABEL_B],
            ),
            row("all-monitors", "EditMonitor", false, Some("All"), &[]),
            // Their own block reaches what the row grants.
            row("incidents", "ReadIncident", false, Some("All"), &[]),
            row(
                "incidents-b",
                "ReadIncident",
                false,
                Some("Labels"),
                &[LABEL_B],
            ),
            // A label their block does not name is theirs to hand on.
            row(
                "incidents-a",
                "ReadIncident",
                false,
                Some("Labels"),
                &[LABEL_A],
            ),
        ];
        assert_eq!(
            refused(&props, &rows),
            vec![
                "admins",
                "all-monitors",
                "incidents",
                "incidents-b",
                "label-ab",
                "no-deletes"
            ]
        );
    }

    /// What its holder owns differs from one person to the next, so a grant
    /// scoped to Owned covers handing on none - whatever scope the row has.
    #[test]
    fn a_grant_scoped_to_what_its_holder_owns_hands_on_nothing() {
        let mut owned = UserPermission::allow("EditMonitor");
        owned.scope = Some(PermissionScope::Owned);
        let props = member(vec![owned]);
        let rows = [
            row("owned", "EditMonitor", false, Some("Owned"), &[]),
            row("labelled", "EditMonitor", false, Some("Labels"), &[LABEL_A]),
        ];
        assert_eq!(refused(&props, &rows), vec!["labelled", "owned"]);
    }

    /// The global permissions every signed-in person holds are theirs to hand
    /// on; while the project waits for an SSO sign-in, only the project's own
    /// rows count.
    #[test]
    fn the_global_permissions_count_unless_the_project_waits_for_sso() {
        let rows = [row("public", "Public", false, None, &[])];
        let props = member(Vec::new());
        assert!(refused(&props, &rows).is_empty());
        let mut awaiting = member(Vec::new());
        if let Some(tenant) = awaiting.user_tenant_access_permission.get_mut(PROJECT) {
            tenant.is_sso_sign_in_awaited = true;
        }
        assert_eq!(refused(&awaiting, &rows), vec!["public"]);
    }

    #[tokio::test]
    async fn live_pg_read_state_read_access_and_imported_subscribers_cover_plans_and_limits(
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let owner_id = Uuid::new_v4();
        let members_team_id = Uuid::new_v4();
        let admins_team_id = Uuid::new_v4();
        let label_id = Uuid::new_v4();
        let mon_id = Uuid::new_v4();
        let sp_id = Uuid::new_v4();
        let sub_id = Uuid::new_v4();
        let state_created_id = Uuid::new_v4();
        let state_resolved_id = Uuid::new_v4();
        let role_primary_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let now = chrono::Utc::now();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId", "activeMonitorsLimit")
               VALUES ($1, 1, 'State Co', $2, 'plan_free_123', 10)"#,
        )
        .bind(project_id)
        .bind(format!("st-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'Owner', 'Owner@State.Test', $2)"#,
        )
        .bind(owner_id)
        .bind(format!("u-{}", owner_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, 'Prod', 'prod', '#112233')"#,
        )
        .bind(label_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        for (tid, name, slug) in [
            (members_team_id, "Members", "members"),
            (admins_team_id, "Admins", "admins"),
        ] {
            sqlx::query(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(tid)
            .bind(project_id)
            .bind(name)
            .bind(slug)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(members_team_id)
        .bind(owner_id)
        .execute(&pool)
        .await?;
        let tp_members = Uuid::new_v4();
        let tp_admins = Uuid::new_v4();
        for (tp_id, tid, perm, scope) in [
            (tp_members, members_team_id, "ProjectMember", "All"),
            (tp_admins, admins_team_id, "ProjectAdmin", "All"),
        ] {
            sqlx::query(
                r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
                   VALUES ($1, 1, $2, $3, $4, FALSE, $5)"#,
            )
            .bind(tp_id)
            .bind(project_id)
            .bind(tid)
            .bind(perm)
            .bind(scope)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(tp_admins)
        .bind(label_id)
        .execute(&pool)
        .await?;

        for (sid, name, slug, created, resolved, ord) in [
            (state_created_id, "Created", "created", true, false, 1_i32),
            (
                state_resolved_id,
                "Resolved",
                "resolved",
                false,
                true,
                2_i32,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "isCreatedState", "isResolvedState", "order")
                   VALUES ($1, 1, $2, $3, $4, '#222222', $5, $6, $7)"#,
            )
            .bind(sid)
            .bind(project_id)
            .bind(name)
            .bind(slug)
            .bind(created)
            .bind(resolved)
            .bind(ord)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color", "isPrimaryRole", "canAssignMultipleUsers")
               VALUES ($1, 1, $2, 'Commander', 'commander', '#123456', TRUE, FALSE)"#,
        )
        .bind(role_primary_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        let ms_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority")
               VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', TRUE, 1)"#,
        )
        .bind(ms_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
               VALUES ($1, 1, $2, 'Site', 'site', 'Website', $3, $4)"#,
        )
        .bind(mon_id)
        .bind(project_id)
        .bind(ms_id)
        .bind(json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": { "monitorDestination": { "_type": "URL", "value": "https://state.example.com" } }
                }]
            }
        }))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Main Page', 'main-page')"#,
        )
        .bind(sp_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" ("_id", "version", "projectId", "statusPageId", "subscriberEmail")
               VALUES ($1, 1, $2, $3, 'Sub@State.Test')"#,
        )
        .bind(sub_id)
        .bind(project_id)
        .bind(sp_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ToolImportRun"
                   ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "status", "createdByUserId", "createdByActorType")
               VALUES ($1, $2, $2, 1, $3, 'AtlassianStatuspage', 'Completed', $4, 'System')"#,
        )
        .bind(run_id)
        .bind(now)
        .bind(project_id)
        .bind(owner_id)
        .execute(&pool)
        .await?;
        for (k, src_id, rec_id) in [
            ("StatusPageSubscriber", "src-sub-1", sub_id),
            ("Person", "src-person-1", owner_id),
            ("StatusPage", "src-sp-1", sp_id),
        ] {
            sqlx::query(
                r#"INSERT INTO "ToolImportRecord"
                       ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "kind",
                        "sourceId", "recordId", "name", "isComplete", "toolImportRunId", "createdByActorType")
                   VALUES ($1, $2, $2, 1, $3, 'AtlassianStatuspage', $4, $5, $6, 'Rec', TRUE, $7, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(now)
            .bind(project_id)
            .bind(k)
            .bind(src_id)
            .bind(rec_id)
            .bind(run_id)
            .execute(&pool)
            .await?;
        }

        let proj_str = project_id.to_string();
        let imported_subs =
            read_imported_subscriber_ids(&pool, &proj_str, ToolImportSource::AtlassianStatuspage)
                .await?;
        assert!(imported_subs.contains("src-sub-1"));

        let st_sp = read_state(&pool, &proj_str, ToolImportSource::AtlassianStatuspage).await?;
        assert_eq!(
            st_sp
                .member_user_ids_by_email
                .get("owner@state.test")
                .map(String::as_str),
            Some(owner_id.to_string().as_str())
        );
        assert_eq!(st_sp.existing_monitors.len(), 1);
        assert_eq!(
            st_sp
                .created_incident_state
                .as_ref()
                .map(|r| r.name.as_str()),
            Some("Created")
        );
        assert_eq!(
            st_sp
                .resolved_incident_state
                .as_ref()
                .map(|r| r.name.as_str()),
            Some("Resolved")
        );
        assert_eq!(
            st_sp
                .primary_incident_role
                .as_ref()
                .map(|r| r.name.as_str()),
            Some("Commander")
        );
        assert!(st_sp
            .subscriber_emails_by_status_page_id
            .get(&sp_id.to_string().to_lowercase())
            .is_some_and(|s| s.contains("sub@state.test")));
        assert_eq!(st_sp.previous_records.len(), 3);
        assert!(st_sp.previous_records.iter().all(|r| r.still_exists));

        // Also test read_state with IncidentIo (covers Team, IncidentSeverity/State/Role/CustomField)
        let st_inc = read_state(&pool, &proj_str, ToolImportSource::IncidentIo).await?;
        assert!(!st_inc.existing_by_kind.is_empty());

        // read_access on Free plan with billing enabled (hits free plan rooms, monitor room, column billing refusals, invite refusal)
        let rbac_billing = RbacEngine::new().with_billing_enabled(true);
        let settings_free = RunSettings {
            billing_enabled: true,
            free_plan_active_monitor_limit: 5,
            ..RunSettings::default()
        };
        let mut free_owner =
            InteractionProps::for_user(owner_id.to_string(), Some(proj_str.clone()));
        free_owner.current_plan = Some(PlanType::Free);
        free_owner.user_tenant_access_permission.insert(
            proj_str.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let access_free = read_access(
            &pool,
            &rbac_billing,
            &settings_free,
            &proj_str,
            ToolImportSource::AtlassianStatuspage,
            &free_owner,
        )
        .await?;
        assert!(access_free.is_limited_to_one_level_per_policy);
        assert!(access_free.invite_refusal.is_some());
        assert!(access_free
            .plan_room_by_kind
            .contains_key(&Kind::StatusPage));
        assert!(access_free
            .plan_room_by_kind
            .contains_key(&Kind::StatusPageSubscriber));
        assert!(access_free.plan_room_by_kind.contains_key(&Kind::Monitor));
        assert_eq!(
            access_free
                .plan_room_by_kind
                .get(&Kind::Monitor)
                .map(|r| r.limit),
            Some(5)
        );
        assert!(access_free.private_status_page_refusal.is_some());
        assert!(access_free.subscriber_choice_refusal.is_some());
        assert_eq!(
            access_free
                .invite_refusal
                .as_ref()
                .and_then(|n| note_value(n, "plan")),
            Some(json!("Growth"))
        );

        // read_access on Enterprise plan (hits read_invite_teams -> default Members team first!)
        let mut ent_owner = free_owner.clone();
        ent_owner.current_plan = Some(PlanType::Enterprise);
        let access_ent = read_access(
            &pool,
            &rbac_billing,
            &settings_free,
            &proj_str,
            ToolImportSource::IncidentIo,
            &ent_owner,
        )
        .await?;
        assert!(access_ent.invite_refusal.is_none());
        assert_eq!(
            access_ent.default_invite_team_id.as_deref(),
            Some(members_team_id.to_string().as_str())
        );
        assert_eq!(access_ent.invite_teams.len(), 2);
        assert!(can_import_anything(
            &rbac_billing,
            &proj_str,
            ToolImportSource::IncidentIo,
            &ent_owner
        ));

        // Viewer cannot import anything
        let mut viewer = InteractionProps::for_user(owner_id.to_string(), Some(proj_str.clone()));
        viewer.current_plan = Some(PlanType::Enterprise);
        viewer.user_tenant_access_permission.insert(
            proj_str.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("Viewer")],
                is_sso_sign_in_awaited: false,
            },
        );
        assert!(!can_import_anything(
            &rbac_billing,
            &proj_str,
            ToolImportSource::IncidentIo,
            &viewer
        ));
        Ok(())
    }
}
