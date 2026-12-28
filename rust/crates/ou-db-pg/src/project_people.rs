//! The people who hold a permission in a project, read from its teams' rows (Node's
//! `ProjectService.getUsersHolding` and `getOwners`, with
//! `TeamPermissionHolders.getHolderIds`): the people-side twin of the checks that ask
//! whether a caller holds one.
//!
//! A member's permissions in a project are the rows of the teams they accepted an
//! invitation to. So the people who hold a permission are the ones whose own rows pass the
//! rule every check follows ([`HeldPermissions`]): an allow row grants it, a team's block
//! row never does, and a block with no labels takes it away from everyone on that team,
//! whatever their other teams allow. A block with labels limits only the records carrying
//! them, so it takes nothing away here: this looks at no record.
//!
//! [`owners`] asks it who holds Project Owner - the people the owner emails and the owner
//! notifications go to - so a member blocked from being an owner is not told as one.

use crate::{
    extract_uuid, find_table, DbError, HeldPermissions, InteractionProps, PgRow, PgService,
    UserPermission,
};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::pagination::LIMIT_MAX;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// The permission a project's owners hold.
pub const PROJECT_OWNER: &str = "ProjectOwner";

/// A person of a project, as the owner emails and notifications read them: `_id, name,
/// email, timezone, clockFormat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPerson {
    /// Their user.
    pub id: Uuid,
    /// Their name, when they gave one.
    pub name: Option<String>,
    /// Their email address.
    pub email: Option<String>,
    /// Their time zone, when they chose one.
    pub timezone: Option<String>,
    /// The clock they read times by, when they chose one.
    pub clock_format: Option<String>,
}

impl ProjectPerson {
    /// The person of a user row read with [`person_select`]'s columns; none without an id.
    pub fn from_row(row: &Map<String, Value>) -> Option<Self> {
        let id = extract_uuid(row.get("_id")?).ok()?;
        let text = |column: &str| row.get(column).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            id,
            name: text("name"),
            email: text("email"),
            timezone: text("timezone"),
            clock_format: text("clockFormat"),
        })
    }
}

/// The columns a person is read with.
pub fn person_select() -> Map<String, Value> {
    object(json!({
        "_id": true,
        "name": true,
        "email": true,
        "timezone": true,
        "clockFormat": true,
    }))
}

/// The people among `user_ids` whom the project knows: its members, those it has invited, and those
/// who were members and have left. An answer that names a person names these, and nobody else on
/// the server. An invitation taken back before it was accepted leaves nobody known.
pub async fn known_among(
    pool: &PgPool,
    project_id: Uuid,
    user_ids: &[Uuid],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    if user_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let known: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "userId" FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = ANY($2)
             AND ("hasAcceptedInvitation" = TRUE OR "deletedAt" IS NULL)"#,
    )
    .bind(project_id)
    .bind(user_ids)
    .fetch_all(pool)
    .await?;
    Ok(known.into_iter().collect())
}

/// One team's row for a permission: an allow or a block (Node's `TeamPermissionRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamPermissionRow {
    /// The team.
    pub team_id: Uuid,
    /// The permission.
    pub permission: String,
    /// Whether it blocks the permission rather than allowing it.
    pub is_block_permission: bool,
    /// The labels the row is limited to.
    pub label_ids: Vec<Uuid>,
}

/// The project's owners (Node's `ProjectService.getOwners`): the people who hold Project
/// Owner in it.
pub async fn owners(service: &PgService, project_id: Uuid) -> Result<Vec<ProjectPerson>, DbError> {
    users_holding(service, project_id, PROJECT_OWNER).await
}

/// The people who hold `permission` in the project (Node's `getUsersHolding`): every team
/// row of the project for the permission (allows and blocks), the accepted members of those
/// teams, and each person once, in the order their first membership names them.
pub async fn users_holding(
    service: &PgService,
    project_id: Uuid,
    permission: &str,
) -> Result<Vec<ProjectPerson>, DbError> {
    let root = InteractionProps::root();
    let project = project_id.to_string();
    let rows_select = object(json!({
        "teamId": true,
        "permission": true,
        "isBlockPermission": true,
        "scope": true,
        "labels": { "_id": true },
    }));
    let team_permissions = service
        .find_by(
            table("TeamPermission")?,
            object(json!({ "projectId": project, "permission": permission })),
            Some(&rows_select),
            None,
            0,
            LIMIT_MAX,
            &root,
            false,
        )
        .await?
        .rows;

    // Nobody holds it without a team that allows it.
    if team_permissions.iter().all(is_block) {
        return Ok(Vec::new());
    }

    let rows: Vec<TeamPermissionRow> = team_permissions
        .iter()
        .filter_map(|row| {
            Some(TeamPermissionRow {
                team_id: uuid_of(row, "teamId")?,
                permission: text_of(row, "permission").unwrap_or(permission).to_string(),
                is_block_permission: is_block(row),
                label_ids: label_ids(row),
            })
        })
        .collect();
    let mut team_ids: Vec<String> = Vec::new();
    for row in &rows {
        let team_id = row.team_id.to_string();
        if !team_ids.contains(&team_id) {
            team_ids.push(team_id);
        }
    }

    // Accepted rows only, of every team with a row: the allowing teams name who may hold
    // it, the blocking ones who may not. A pending invitation grants nothing and takes
    // nothing away.
    let memberships_select = object(json!({
        "_id": true,
        "teamId": true,
        "userId": true,
        "user": person_select(),
    }));
    let memberships = service
        .find_by(
            table("TeamMember")?,
            object(json!({
                "projectId": project,
                "teamId": { "_type": "Includes", "value": team_ids },
                "hasAcceptedInvitation": true,
            })),
            Some(&memberships_select),
            None,
            0,
            LIMIT_MAX,
            &root,
            false,
        )
        .await?
        .rows;

    // The user of a membership: `userId` is never empty, the column being NOT NULL.
    let pairs: Vec<(Uuid, Uuid)> = memberships
        .iter()
        .filter_map(|membership| {
            Some((
                uuid_of(membership, "teamId")?,
                uuid_of(membership, "userId")?,
            ))
        })
        .collect();
    let holders = holder_ids(permission, &rows, &pairs);

    // Each holder once, as their first membership names them.
    Ok(holders
        .iter()
        .filter_map(|holder| {
            let membership = memberships
                .iter()
                .find(|membership| uuid_of(membership, "userId") == Some(*holder))?;
            membership
                .get("user")
                .and_then(Value::as_object)
                .and_then(ProjectPerson::from_row)
        })
        .collect())
}

/// The ids of the people who hold `permission`, given every team row of the project for it
/// (allows and blocks) and the accepted memberships (team, user) of those teams: each id
/// once, in the order the memberships name them (Node's `TeamPermissionHolders.getHolderIds`).
pub fn holder_ids(
    permission: &str,
    rows: &[TeamPermissionRow],
    memberships: &[(Uuid, Uuid)],
) -> Vec<Uuid> {
    let mut rows_by_team: HashMap<Uuid, Vec<UserPermission>> = HashMap::new();
    for row in rows.iter().filter(|row| row.permission == permission) {
        let mut held = if row.is_block_permission {
            UserPermission::block(row.permission.clone())
        } else {
            UserPermission::allow(row.permission.clone())
        };
        held.label_ids = row.label_ids.iter().map(Uuid::to_string).collect();
        rows_by_team.entry(row.team_id).or_default().push(held);
    }

    // Each person's teams, in the order their memberships come.
    let mut teams_by_user: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
    for (team_id, user_id) in memberships {
        let index = match teams_by_user.iter().position(|(user, _)| user == user_id) {
            Some(index) => index,
            None => {
                teams_by_user.push((*user_id, Vec::new()));
                teams_by_user.len() - 1
            }
        };
        let teams = &mut teams_by_user[index].1;
        if !teams.contains(team_id) {
            teams.push(*team_id);
        }
    }

    teams_by_user
        .into_iter()
        .filter(|(_, teams)| {
            let rows: Vec<UserPermission> = teams
                .iter()
                .filter_map(|team| rows_by_team.get(team))
                .flatten()
                .cloned()
                .collect();
            let held = HeldPermissions::from_rows(&rows, &[]);
            held.find_table_wide_block(&[permission]).is_none()
                && held.is_granted_any(&[permission], None)
        })
        .map(|(user, _)| user)
        .collect()
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("No table is named {name}.")))
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn is_block(row: &PgRow) -> bool {
    row.get("isBlockPermission") == Some(&Value::Bool(true))
}

fn text_of<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
    row.get(column).and_then(Value::as_str)
}

fn uuid_of(row: &Map<String, Value>, column: &str) -> Option<Uuid> {
    extract_uuid(row.get(column)?).ok()
}

fn label_ids(row: &PgRow) -> Vec<Uuid> {
    let labels = row.get("labels").and_then(Value::as_array);
    let ids = labels.into_iter().flatten().filter_map(Value::as_object);
    ids.filter_map(|label| uuid_of(label, "_id")).collect()
}
