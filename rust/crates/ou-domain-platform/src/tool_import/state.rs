//! What the project has and what the person may create
//! (`ToolImportProjectStateReader`): read again for every preview and every
//! import, so a plan is never made from stale facts.

use super::catalog::definition;
use super::planner::{Access, ExistingRecord, PreviousRecord, ProjectState};
use super::types::{
    note, note_with, NoteCode, NoteValue, ToolImportInviteTeam, ToolImportNote,
    ToolImportResourceKind as Kind, ToolImportSource,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PlanType, RbacEngine};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The table each kind's records are kept in.
pub fn record_table(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Team => Some("Team"),
        Kind::Service => Some("Service"),
        Kind::OnCallSchedule => Some("OnCallDutyPolicySchedule"),
        Kind::OnCallPolicy => Some("OnCallDutyPolicy"),
        _ => None,
    }
}

/// The tables an import creates records in for a kind (`createModels`).
pub fn create_tables(kind: Kind) -> &'static [&'static str] {
    match kind {
        Kind::Person => &["TeamMember"],
        Kind::Team => &["Team"],
        Kind::Service => &["Service"],
        Kind::OnCallSchedule => &[
            "OnCallDutyPolicySchedule",
            "OnCallDutyPolicyScheduleLayer",
            "OnCallDutyPolicyScheduleLayerUser",
        ],
        Kind::OnCallPolicy => &["OnCallDutyPolicy", "OnCallDutyPolicyEscalationRule"],
        _ => &[],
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
        let Some(table) = record_table(*kind) else {
            continue;
        };
        let sql = format!(
            r#"SELECT "_id"::text AS id, "name" FROM "{table}"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "_id""#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project)
            .fetch_all(pool)
            .await
            .map_err(|error| database_error(&error))?;
        let records = rows
            .iter()
            .filter_map(|row| {
                let id: String = row.try_get("id").ok()?;
                let name: Option<String> = row.try_get("name").ok();
                Some(ExistingRecord {
                    id,
                    name: name.unwrap_or_default(),
                })
            })
            .collect();
        state.existing_by_kind.insert(*kind, records);
    }
    let member_ids: HashSet<&String> = state.member_user_ids_by_email.values().collect();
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
        let kind: String = row
            .try_get("kind")
            .map_err(|error| database_error(&error))?;
        let Some(kind) = Kind::parse(&kind) else {
            continue;
        };
        let source_id: String = row
            .try_get("sourceId")
            .map_err(|error| database_error(&error))?;
        let record_id: String = row
            .try_get("record_id")
            .map_err(|error| database_error(&error))?;
        let is_complete: Option<bool> = row.try_get("isComplete").ok();
        let still_exists = if kind == Kind::Person {
            member_ids.contains(&record_id)
        } else {
            state
                .existing_by_kind
                .get(&kind)
                .is_some_and(|records| records.iter().any(|record| record.id == record_id))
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

fn tenant_permissions<'a>(
    props: &'a InteractionProps,
    project_id: &str,
) -> &'a [ou_db_pg::UserPermission] {
    props
        .user_tenant_access_permission
        .get(&project_id.trim().to_ascii_lowercase())
        .map_or(&[], |tenant| tenant.permissions.as_slice())
}

/// Whether `props` may hand on any permission (root, a master admin, or an
/// unblocked Project Owner): `canGrantEveryPermission`.
pub fn can_grant_every_permission(props: &InteractionProps, project_id: &str) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let permissions = tenant_permissions(props, project_id);
    let blocked = permissions.iter().any(|row| {
        row.is_block_permission && row.permission == "ProjectOwner" && row.label_ids.is_empty()
    });
    !blocked
        && permissions.iter().any(|row| {
            !row.is_block_permission && row.permission == "ProjectOwner" && row.label_ids.is_empty()
        })
}

/// Whether `props` holds `permission` for the whole project, unblocked.
fn holds_whole(props: &InteractionProps, project_id: &str, permission: &str) -> bool {
    let permissions = tenant_permissions(props, project_id);
    let blocked = permissions
        .iter()
        .any(|row| row.is_block_permission && row.permission == permission);
    !blocked
        && permissions.iter().any(|row| {
            !row.is_block_permission
                && row.permission == permission
                && row.label_ids.is_empty()
                && row
                    .scope
                    .as_ref()
                    .is_none_or(|scope| *scope == ou_db_pg::PermissionScope::All)
        })
}

struct TeamRow {
    id: String,
    name: String,
    created_at: Option<String>,
}

struct PermissionRow {
    team_id: String,
    permission: String,
    is_block: bool,
    scope: Option<String>,
    has_labels: bool,
}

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
        r#"SELECT tp."teamId"::text AS team_id, tp."permission", COALESCE(tp."isBlockPermission", false) AS is_block,
                  tp."scope",
                  EXISTS (SELECT 1 FROM "TeamPermissionLabel" l WHERE l."teamPermissionId" = tp."_id") AS has_labels
             FROM "TeamPermission" tp
            WHERE tp."projectId" = $1 AND tp."deletedAt" IS NULL AND tp."teamId" IS NOT NULL"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?
    .iter()
    .filter_map(|row| {
        Some(PermissionRow {
            team_id: row.try_get("team_id").ok()?,
            permission: row.try_get("permission").ok()?,
            is_block: row.try_get("is_block").unwrap_or(false),
            scope: row.try_get("scope").ok().flatten(),
            has_labels: row.try_get("has_labels").unwrap_or(false),
        })
    })
    .collect();
    // A team is handed on with every row it has: someone who may not hand on
    // every permission is offered only teams whose rows they hold themselves
    // for the whole project.
    let grant_all = can_grant_every_permission(props, project_id);
    let grantable: Vec<&TeamRow> = teams
        .iter()
        .filter(|team| {
            grant_all
                || rows
                    .iter()
                    .filter(|row| row.team_id == team.id)
                    .all(|row| !row.has_labels && holds_whole(props, project_id, &row.permission))
        })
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

/// `readAccess`: what `props` may create of what `source` brings over, the
/// teams people may be invited to, and the Free plan's limits.
pub async fn read_access(
    pool: &PgPool,
    rbac: &RbacEngine,
    billing_enabled: bool,
    project_id: &str,
    source: ToolImportSource,
    props: &InteractionProps,
) -> Result<Access, DbError> {
    let mut access = Access::default();
    for kind in definition(source).kinds {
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
    let is_on_free_plan = billing_enabled
        && !props.is_root
        && !props.is_master_admin
        && props.current_plan == Some(PlanType::Free);
    access.invite_refusal = create_refusal(rbac, "TeamMember", project_id, props).or_else(|| {
        is_on_free_plan
            .then(|| note_with(NoteCode::NeedsPlan, [("plan", NoteValue::from("Growth"))]))
    });
    let (teams, default_id) = read_invite_teams(pool, project_id, props).await?;
    access.invite_teams = teams;
    access.default_invite_team_id = default_id;
    access.is_limited_to_one_level_per_policy = is_on_free_plan;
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
