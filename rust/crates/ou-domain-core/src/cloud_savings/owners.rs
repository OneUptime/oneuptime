//! Who may ask for a saving's change, and who may approve it (Node's
//! `CloudSavingsOwners.ts`).
//!
//! An owner of the resource approves: a person named as one of its owners, or an accepted
//! member of a team that is. A resource nobody owns is the project's: its owners and admins
//! approve. Who may ask is anyone who may edit the project's cloud resources; the change
//! still waits for an approver. And an approver must be allowed to edit the resource
//! itself - its edit permissions, label-scoped as a CRUD update of it is - since the change
//! is made as OneUptime.

use crate::{holds_any_of, DomainError};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, RbacEngine, SqlxPgExecutor,
    UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Why a person who may not edit the resource cannot approve or undo its change.
pub const MAY_NOT_EDIT_RESOURCE: &str = "You may not edit this cloud resource, so you cannot approve or undo a change to it. Ask someone who may edit it.";

/// At most this many owners are named on a dialog or a card.
pub const MAX_OWNERS_NAMED: i64 = 50;

/// Those who may ask OneUptime to act on a saving: who may edit cloud resources.
pub const REQUEST_PERMISSIONS: [&str; 6] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "SettingsAdmin",
    "SettingsMember",
    "EditCloudResource",
];

/// Who approves a change to a resource nobody owns.
pub const UNOWNED_APPROVER_PERMISSIONS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// The owners of a resource.
#[derive(Debug, Clone, Default)]
pub struct Owners {
    /// Everyone who owns it, directly or through a team.
    pub user_ids: BTreeSet<Uuid>,
    /// The people named as owners: `(user, name)`.
    pub users: Vec<(Uuid, String)>,
    /// The teams named as owners: `(team, name)`.
    pub teams: Vec<(Uuid, String)>,
}

impl Owners {
    /// Whether the resource has owners: its owners approve, else the project's admins.
    pub fn has_owners(&self) -> bool {
        !self.user_ids.is_empty() || !self.teams.is_empty()
    }

    /// The people, as the dialog names them.
    pub fn users_json(&self) -> Value {
        Value::Array(
            self.users
                .iter()
                .map(|(id, name)| json!({ "userId": id.to_string(), "name": name }))
                .collect(),
        )
    }

    /// The teams, as the dialog names them.
    pub fn teams_json(&self) -> Value {
        Value::Array(
            self.teams
                .iter()
                .map(|(id, name)| json!({ "teamId": id.to_string(), "name": name }))
                .collect(),
        )
    }

    /// Who may not approve, told why.
    pub fn refusal(&self) -> DomainError {
        DomainError::NotAuthorized(if self.has_owners() {
            "Only an owner of the resource can approve or undo this change.".to_string()
        } else {
            "Nobody owns this resource, so only a Project Owner or Project Admin can approve or undo this change.".to_string()
        })
    }
}

/// The owners of a resource: none for a saving about a resource OneUptime does not hold.
pub async fn owners_of(
    pool: &PgPool,
    project_id: Uuid,
    cloud_resource_id: Option<Uuid>,
) -> Result<Owners, sqlx::Error> {
    let mut owners = Owners::default();
    let Some(resource_id) = cloud_resource_id else {
        return Ok(owners);
    };
    let users = sqlx::query(
        r#"SELECT o."userId", u."name", u."email"
           FROM "CloudResourceOwnerUser" o
           LEFT JOIN "User" u ON u."_id" = o."userId" AND u."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."cloudResourceId" = $2 AND o."deletedAt" IS NULL
           ORDER BY o."createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(resource_id)
    .bind(MAX_OWNERS_NAMED)
    .fetch_all(pool)
    .await?;
    for row in users {
        let Some(user_id) = row.try_get::<Option<Uuid>, _>("userId")? else {
            continue;
        };
        let name = row
            .try_get::<Option<String>, _>("name")?
            .filter(|name| !name.is_empty())
            .or(row.try_get::<Option<String>, _>("email")?)
            .unwrap_or_default();
        owners.user_ids.insert(user_id);
        owners.users.push((user_id, name));
    }
    let teams = sqlx::query(
        r#"SELECT o."teamId", t."name"
           FROM "CloudResourceOwnerTeam" o
           LEFT JOIN "Team" t ON t."_id" = o."teamId" AND t."deletedAt" IS NULL
           WHERE o."projectId" = $1 AND o."cloudResourceId" = $2 AND o."deletedAt" IS NULL
           ORDER BY o."createdAt" DESC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(resource_id)
    .bind(MAX_OWNERS_NAMED)
    .fetch_all(pool)
    .await?;
    let mut team_ids: Vec<Uuid> = Vec::new();
    for row in teams {
        let Some(team_id) = row.try_get::<Option<Uuid>, _>("teamId")? else {
            continue;
        };
        team_ids.push(team_id);
        owners.teams.push((
            team_id,
            row.try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
        ));
    }
    if !team_ids.is_empty() {
        let members: Vec<Option<Uuid>> = sqlx::query_scalar(
            r#"SELECT "userId" FROM "TeamMember"
               WHERE "projectId" = $1 AND "teamId" = ANY($2)
                 AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&team_ids)
        .bind(MAX_OWNERS_NAMED * 20)
        .fetch_all(pool)
        .await?;
        owners.user_ids.extend(members.into_iter().flatten());
    }
    Ok(owners)
}

/// The person asking, as a user id.
pub fn user_of(props: &InteractionProps) -> Option<Uuid> {
    props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

/// Whether the person may approve a change to the resource: one of its owners, or - for a
/// resource nobody owns - a project owner or admin.
pub fn can_approve(props: &InteractionProps, owners: &Owners, project_id: &str) -> bool {
    let Some(user_id) = user_of(props) else {
        return false;
    };
    if owners.has_owners() {
        return owners.user_ids.contains(&user_id);
    }
    holds_any_of(props, project_id, &UNOWNED_APPROVER_PERMISSIONS)
}

/// Whether the person may ask for a change at all.
pub fn can_request(props: &InteractionProps, project_id: &str) -> bool {
    user_of(props).is_some() && holds_any_of(props, project_id, &REQUEST_PERMISSIONS)
}

/// What checks a person's edit of a resource, as a CRUD update of it would.
#[derive(Debug, Clone, Copy)]
pub struct EditCheck<'a> {
    /// The project's database.
    pub pool: &'a PgPool,
    /// Whether plans limit what a project may do.
    pub billing_enabled: bool,
}

/// Refuses unless the person may edit the resource, as a CRUD update of it would check: its
/// edit permissions, label-scoped, and their Owned scope (`assertMayChangeResource`). A
/// saving about a resource OneUptime does not hold takes the edit permissions alone.
pub async fn assert_may_change_resource(
    check: EditCheck<'_>,
    props: &InteractionProps,
    project_id: &str,
    cloud_resource_id: Option<Uuid>,
) -> Result<(), DomainError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let refused = || DomainError::NotAuthorized(MAY_NOT_EDIT_RESOURCE.to_string());
    if !can_request(props, project_id) {
        return Err(refused());
    }
    let Some(resource_id) = cloud_resource_id else {
        return Ok(());
    };
    let table = find_table("CloudResource")
        .ok_or_else(|| DomainError::Internal("CloudResource is not a known table.".into()))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(check.pool.clone(), None)),
        PgServiceConfig {
            rbac: RbacEngine::new().with_billing_enabled(check.billing_enabled),
            ..PgServiceConfig::default()
        },
    );
    let as_the_project =
        crate::shown_image_access::enrich_props_for_project(check.pool, props, project_id).await?;
    let mut as_the_project = as_the_project;
    as_the_project.is_multi_tenant_request = false;
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(resource_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut update_by = UpdateBy::new(query, Map::new(), as_the_project);
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    match service
        .find_one_row_and_hold_update_to_it(table, &mut update_by, &select)
        .await
    {
        Ok(found) if found.row.is_some() => Ok(()),
        Ok(_) => Err(refused()),
        Err(DbError::NotAuthorized(_) | DbError::NotAuthenticated(_) | DbError::NotFound(_)) => {
            Err(refused())
        }
        Err(other) => Err(other.into()),
    }
}

/// Whether the person may edit the resource (`mayChangeResource`).
pub async fn may_change_resource(
    check: EditCheck<'_>,
    props: &InteractionProps,
    project_id: &str,
    cloud_resource_id: Option<Uuid>,
) -> Result<bool, DomainError> {
    match assert_may_change_resource(check, props, project_id, cloud_resource_id).await {
        Ok(()) => Ok(true),
        Err(DomainError::NotAuthorized(_)) => Ok(false),
        Err(other) => Err(other),
    }
}

/// Whether the person approves a change to the resource: one who may approve it and may
/// edit it (`isApprover`).
pub async fn is_approver(
    check: EditCheck<'_>,
    props: &InteractionProps,
    owners: &Owners,
    project_id: &str,
    cloud_resource_id: Option<Uuid>,
) -> Result<bool, DomainError> {
    Ok(can_approve(props, owners, project_id)
        && may_change_resource(check, props, project_id, cloud_resource_id).await?)
}
