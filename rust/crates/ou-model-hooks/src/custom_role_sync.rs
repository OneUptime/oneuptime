//! Transactional Custom Role permission synchronization & lifecycle hooks (`#14487`).
//!
//! Ports Node's `packages/Common/Server/Utils/CustomRole/CustomRoleSync.ts`,
//! `packages/Common/Types/Team/CustomRoleCopyPlan.ts`, and the four custom role services
//! (`CustomRole`, `CustomRolePermission`, `TeamCustomRole`, `ApiKeyCustomRole`):
//!
//! - Every `TeamCustomRole` holds one copied `TeamPermission` row (with `customRoleId`,
//!   `teamCustomRoleId`, `customRolePermissionId`, `permission`, `scope`, and copied
//!   `TeamPermissionLabel` rows) for every permission of the custom role.
//! - Every `ApiKeyCustomRole` holds one copied `ApiKeyPermission` row (with `customRoleId`,
//!   `apiKeyCustomRoleId`, `customRolePermissionId`, `permission`, and copied
//!   `ApiKeyPermissionLabel` rows) for every non-`Owned` permission of the custom role
//!   (an API key owns nothing, matching Node's `getApiKeyCopyLabels`).
//! - All copies of a role are reconciled atomically in ONE PostgreSQL transaction (under a
//!   project-scoped `pg_advisory_xact_lock`), deleting stale copies BEFORE inserting new ones
//!   so no team or API key ever passes through a moment holding more permissions than granted.
//! - After syncing or deleting, affected team members' cached permissions are refreshed via
//!   `PermissionRefreshRelay` and affected projects' `api-key-permissions-generation` Valkey
//!   generation token is bumped.

use crate::cache_generations::{bump_cache_generation, DEFAULT_GENERATION_TTL};
use crate::deps::{HookCache, ModelHookDeps};
use crate::unique_name::{find_namesake, holder_of, name_key, normalize_name};
use async_trait::async_trait;
use ou_db_pg::{
    grant_ceiling, relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate,
    PermissionRefreshRelay, PermissionRefresher, PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

/// Valkey cache generation namespace checked by `ou-base-api`'s `PgAuthResolver`
/// (`API_KEY_PERMISSIONS_GENERATION_NAMESPACE`).
pub const API_KEY_PERMISSIONS_GENERATION_NAMESPACE: &str = "api-key-permissions-generation";

/// Outcome of syncing one custom role's copied `TeamPermission` and `ApiKeyPermission` rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomRoleSyncOutcome {
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Custom role UUID synced.
    pub custom_role_id: Uuid,
    /// Teams whose `TeamPermission` rows changed.
    pub changed_team_ids: Vec<Uuid>,
    /// API keys whose `ApiKeyPermission` rows changed.
    pub changed_api_key_ids: Vec<Uuid>,
}

/// Whether a team or an API key may hold `permission` at all (Node's
/// `PermissionHelper.isAssignableToTenant`): a role's permission that no picker offers - one
/// written before the role's checks, or straight into the database - is copied to no team and
/// no key.
fn is_assignable_to_tenant(permission: &str) -> bool {
    grant_ceiling::is_assignable_to_tenant(permission)
}

fn project_advisory_lock_key(project_id: Uuid) -> i64 {
    let bytes = project_id.as_bytes();
    let hi = i64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    let lo = i64::from_be_bytes([
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ]);
    hi ^ lo ^ 0x4352_5359_4E43_0001_i64
}

/// A role's scope as its copies hold it (Node's `getCopyScope`): the role's, All when it has
/// none or one that is no scope.
fn normalize_scope(scope: Option<&str>) -> String {
    match scope.map(str::trim) {
        Some("Owned") => "Owned".to_string(),
        Some("Labels") => "Labels".to_string(),
        _ => "All".to_string(),
    }
}

/// Reconciles every `TeamPermission` and `ApiKeyPermission` copy of `custom_role_id` inside
/// `project_id` in one serialized PostgreSQL transaction (deletes before inserts), and updates
/// `CustomRole.permissionCount`.
pub async fn sync_custom_role(
    pool: &PgPool,
    project_id: Uuid,
    custom_role_id: Uuid,
) -> Result<CustomRoleSyncOutcome, DbError> {
    let db_err = |err: sqlx::Error| DbError::Database(err.to_string());
    let mut tx = pool.begin().await.map_err(db_err)?;

    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(project_advisory_lock_key(project_id))
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

    // 1. Load role permissions + their label sets.
    let role_perm_rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        r#"SELECT _id, permission, scope
           FROM "CustomRolePermission"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let perm_count = i32::try_from(role_perm_rows.len()).unwrap_or(i32::MAX);
    sqlx::query(
        r#"UPDATE "CustomRole"
           SET "permissionCount" = $1, "updatedAt" = NOW()
           WHERE _id = $2 AND "projectId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(perm_count)
    .bind(custom_role_id)
    .bind(project_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;

    let role_perm_label_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT l."customRolePermissionId", l."labelId"
           FROM "CustomRolePermissionLabel" l
           JOIN "CustomRolePermission" p ON p._id = l."customRolePermissionId"
           WHERE p."projectId" = $1 AND p."customRoleId" = $2 AND p."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let mut role_perm_labels: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
    for (perm_id, label_id) in role_perm_label_rows {
        role_perm_labels
            .entry(perm_id)
            .or_default()
            .insert(label_id);
    }

    struct RolePerm {
        id: Uuid,
        permission: String,
        scope: String,
        labels: BTreeSet<Uuid>,
    }

    let role_perms: Vec<RolePerm> = role_perm_rows
        .into_iter()
        .filter(|(_, perm, _)| is_assignable_to_tenant(perm))
        .map(|(id, permission, scope)| {
            let scope = normalize_scope(scope.as_deref());
            let labels = role_perm_labels.remove(&id).unwrap_or_default();
            RolePerm {
                // The labels go only with the scope Labels (Node's `getCopyScope`): a row of
                // another scope that has some reaches what that scope reaches.
                labels: if scope == "Labels" {
                    labels
                } else {
                    BTreeSet::new()
                },
                id,
                permission,
                scope,
            }
        })
        .collect();

    // 2. Reconcile TeamPermission copies for all TeamCustomRole rows of this role.
    let team_assignments: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT _id, "teamId"
           FROM "TeamCustomRole"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    type ExistingTeamCopyRow = (
        Uuid,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        String,
        Option<String>,
        bool,
    );
    let existing_team_copies: Vec<ExistingTeamCopyRow> = sqlx::query_as(
        r#"SELECT _id, "teamId", "teamCustomRoleId", "customRolePermissionId",
                  permission, scope, "isBlockPermission"
           FROM "TeamPermission"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let existing_team_copy_labels_raw: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT l."teamPermissionId", l."labelId"
           FROM "TeamPermissionLabel" l
           JOIN "TeamPermission" tp ON tp._id = l."teamPermissionId"
           WHERE tp."projectId" = $1 AND tp."customRoleId" = $2 AND tp."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let mut existing_team_copy_labels: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
    for (tp_id, lid) in existing_team_copy_labels_raw {
        existing_team_copy_labels
            .entry(tp_id)
            .or_default()
            .insert(lid);
    }

    struct WantedTeamCopy<'a> {
        team_id: Uuid,
        team_custom_role_id: Uuid,
        perm: &'a RolePerm,
    }
    let mut wanted_team: HashMap<(Uuid, Uuid), WantedTeamCopy<'_>> = HashMap::new();
    for &(tcr_id, team_id) in &team_assignments {
        for rp in &role_perms {
            wanted_team.insert(
                (tcr_id, rp.id),
                WantedTeamCopy {
                    team_id,
                    team_custom_role_id: tcr_id,
                    perm: rp,
                },
            );
        }
    }

    let mut team_ids_to_delete = Vec::new();
    let mut kept_team_keys = HashSet::new();
    let mut changed_teams = BTreeSet::new();
    for (copy_id, team_id, tcr_id, crp_id, perm, scope, is_block) in existing_team_copies {
        let labels = existing_team_copy_labels
            .remove(&copy_id)
            .unwrap_or_default();
        let matches_wanted = match (team_id, tcr_id, crp_id) {
            (Some(tid), Some(tcr), Some(crp)) => {
                let key = (tcr, crp);
                wanted_team.get(&key).is_some_and(|w| {
                    !kept_team_keys.contains(&key)
                        && !is_block
                        && w.team_id == tid
                        && w.perm.permission == perm
                        && w.perm.scope == normalize_scope(scope.as_deref())
                        && w.perm.labels == labels
                }) && kept_team_keys.insert(key)
            }
            _ => false,
        };
        if !matches_wanted {
            team_ids_to_delete.push(copy_id);
            if let Some(tid) = team_id {
                changed_teams.insert(tid);
            }
        }
    }

    // Delete stale TeamPermission copies BEFORE creating missing ones!
    if !team_ids_to_delete.is_empty() {
        sqlx::query(
            r#"DELETE FROM "TeamPermissionLabel" WHERE "teamPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&team_ids_to_delete)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        sqlx::query(r#"DELETE FROM "TeamPermission" WHERE _id = ANY($1::uuid[])"#)
            .bind(&team_ids_to_delete)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }

    for (key, wanted) in &wanted_team {
        if kept_team_keys.contains(key) {
            continue;
        }
        let new_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TeamPermission"
               (_id, "createdAt", "updatedAt", version, "projectId", "teamId",
                permission, "isBlockPermission", scope,
                "customRoleId", "teamCustomRoleId", "customRolePermissionId")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, false, $5, $6, $7, $8)"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(wanted.team_id)
        .bind(&wanted.perm.permission)
        .bind(&wanted.perm.scope)
        .bind(custom_role_id)
        .bind(wanted.team_custom_role_id)
        .bind(wanted.perm.id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        for &label_id in &wanted.perm.labels {
            sqlx::query(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                   VALUES ($1, $2)"#,
            )
            .bind(new_id)
            .bind(label_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        changed_teams.insert(wanted.team_id);
    }

    // 3. Reconcile ApiKeyPermission copies for all ApiKeyCustomRole rows of this role.
    //    Permissions with scope == "Owned" give an API key nothing and are skipped.
    let key_assignments: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT _id, "apiKeyId"
           FROM "ApiKeyCustomRole"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    type ExistingKeyCopyRow = (Uuid, Uuid, Option<Uuid>, Option<Uuid>, String, bool);
    let existing_key_copies: Vec<ExistingKeyCopyRow> = sqlx::query_as(
        r#"SELECT _id, "apiKeyId", "apiKeyCustomRoleId", "customRolePermissionId",
                  permission, "isBlockPermission"
           FROM "ApiKeyPermission"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;

    let existing_key_copy_labels_raw: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT l."apiKeyPermissionId", l."labelId"
           FROM "ApiKeyPermissionLabel" l
           JOIN "ApiKeyPermission" ap ON ap._id = l."apiKeyPermissionId"
           WHERE ap."projectId" = $1 AND ap."customRoleId" = $2 AND ap."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(db_err)?;
    let mut existing_key_copy_labels: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
    for (ap_id, lid) in existing_key_copy_labels_raw {
        existing_key_copy_labels
            .entry(ap_id)
            .or_default()
            .insert(lid);
    }

    struct WantedKeyCopy<'a> {
        api_key_id: Uuid,
        api_key_custom_role_id: Uuid,
        perm: &'a RolePerm,
    }
    let mut wanted_keys: HashMap<(Uuid, Uuid), WantedKeyCopy<'_>> = HashMap::new();
    for &(acr_id, api_key_id) in &key_assignments {
        for rp in &role_perms {
            // An API key owns nothing: skip Owned-scoped permissions.
            if rp.scope == "Owned" {
                continue;
            }
            wanted_keys.insert(
                (acr_id, rp.id),
                WantedKeyCopy {
                    api_key_id,
                    api_key_custom_role_id: acr_id,
                    perm: rp,
                },
            );
        }
    }

    let mut key_ids_to_delete = Vec::new();
    let mut kept_key_keys = HashSet::new();
    let mut changed_api_keys = BTreeSet::new();
    for (copy_id, api_key_id, acr_id, crp_id, perm, is_block) in existing_key_copies {
        let labels = existing_key_copy_labels
            .remove(&copy_id)
            .unwrap_or_default();
        let matches_wanted = match (acr_id, crp_id) {
            (Some(acr), Some(crp)) => {
                let key = (acr, crp);
                wanted_keys.get(&key).is_some_and(|w| {
                    !kept_key_keys.contains(&key)
                        && !is_block
                        && w.api_key_id == api_key_id
                        && w.perm.permission == perm
                        && w.perm.labels == labels
                }) && kept_key_keys.insert(key)
            }
            _ => false,
        };
        if !matches_wanted {
            key_ids_to_delete.push(copy_id);
            changed_api_keys.insert(api_key_id);
        }
    }

    if !key_ids_to_delete.is_empty() {
        sqlx::query(
            r#"DELETE FROM "ApiKeyPermissionLabel" WHERE "apiKeyPermissionId" = ANY($1::uuid[])"#,
        )
        .bind(&key_ids_to_delete)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;
        sqlx::query(r#"DELETE FROM "ApiKeyPermission" WHERE _id = ANY($1::uuid[])"#)
            .bind(&key_ids_to_delete)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
    }

    for (key, wanted) in &wanted_keys {
        if kept_key_keys.contains(key) {
            continue;
        }
        let new_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ApiKeyPermission"
               (_id, "createdAt", "updatedAt", version, "projectId", "apiKeyId",
                permission, "isBlockPermission",
                "customRoleId", "apiKeyCustomRoleId", "customRolePermissionId")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, false, $5, $6, $7)"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(wanted.api_key_id)
        .bind(&wanted.perm.permission)
        .bind(custom_role_id)
        .bind(wanted.api_key_custom_role_id)
        .bind(wanted.perm.id)
        .execute(&mut *tx)
        .await
        .map_err(db_err)?;

        for &label_id in &wanted.perm.labels {
            sqlx::query(
                r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                   VALUES ($1, $2)"#,
            )
            .bind(new_id)
            .bind(label_id)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        changed_api_keys.insert(wanted.api_key_id);
    }

    tx.commit().await.map_err(db_err)?;

    Ok(CustomRoleSyncOutcome {
        project_id,
        custom_role_id,
        changed_team_ids: changed_teams.into_iter().collect(),
        changed_api_key_ids: changed_api_keys.into_iter().collect(),
    })
}

/// Reconciles every custom role across the entire database (and removes any orphaned copies of
/// deleted roles). Intended to be called once at startup after upgrading (`#14487`).
pub async fn sync_all_custom_roles(pool: &PgPool) -> Result<Vec<CustomRoleSyncOutcome>, DbError> {
    let db_err = |err: sqlx::Error| DbError::Database(err.to_string());

    // 1. Remove orphaned copied rows whose custom role was soft-deleted or removed.
    sqlx::query(
        r#"DELETE FROM "TeamPermission"
           WHERE "customRoleId" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "CustomRole" r
                 WHERE r._id = "TeamPermission"."customRoleId" AND r."deletedAt" IS NULL
             )"#,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;

    sqlx::query(
        r#"DELETE FROM "ApiKeyPermission"
           WHERE "customRoleId" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "CustomRole" r
                 WHERE r._id = "ApiKeyPermission"."customRoleId" AND r."deletedAt" IS NULL
             )"#,
    )
    .execute(pool)
    .await
    .map_err(db_err)?;

    // 2. Sync every active CustomRole.
    let roles: Vec<(Uuid, Uuid)> =
        sqlx::query_as(r#"SELECT "projectId", _id FROM "CustomRole" WHERE "deletedAt" IS NULL"#)
            .fetch_all(pool)
            .await
            .map_err(db_err)?;

    let mut outcomes = Vec::with_capacity(roles.len());
    for (project_id, role_id) in roles {
        outcomes.push(sync_custom_role(pool, project_id, role_id).await?);
    }
    Ok(outcomes)
}

/// Has the members of `team_ids` asked what they may do in the project again.
pub(crate) async fn refresh_team_members(
    pool: &PgPool,
    permissions: &PermissionRefreshRelay,
    project_id: Uuid,
    team_ids: &[Uuid],
) {
    if team_ids.is_empty() {
        return;
    }
    let user_ids: Vec<Uuid> = match sqlx::query_scalar(
        r#"SELECT DISTINCT "userId"
           FROM "TeamMember"
           WHERE "projectId" = $1 AND "teamId" = ANY($2::uuid[])
             AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(team_ids)
    .fetch_all(pool)
    .await
    {
        Ok(ids) => ids,
        Err(err) => {
            warn!(project_id = %project_id, error = %err, "failed to load team members for custom role refresh");
            return;
        }
    };
    let pid = project_id.to_string();
    for uid in user_ids {
        if let Err(err) = permissions
            .refresh_permissions_in_project(&uid.to_string(), &pid)
            .await
        {
            warn!(project_id = %project_id, user_id = %uid, error = %err, "failed to refresh permissions after custom role change");
        }
    }
}

/// Has every server read what the project's API keys may do again.
pub(crate) async fn bump_api_key_permissions_generation(
    cache: Option<&Arc<dyn HookCache>>,
    project_id: Uuid,
) {
    let Some(cache) = cache else {
        return;
    };
    bump_cache_generation(
        cache.as_ref(),
        API_KEY_PERMISSIONS_GENERATION_NAMESPACE,
        &project_id.to_string().to_ascii_lowercase(),
        DEFAULT_GENERATION_TTL,
    )
    .await;
}

/// The teams and keys of a project holding copies a delete is about to take away, read before
/// it: the copies go with the role, its permission or its assignment by the database's own
/// cascade, so once they are gone nothing is left to tell whose permissions to build again.
#[derive(Debug, Default)]
struct CopyHolders {
    /// Teams of each project holding one of the copies.
    teams: HashMap<Uuid, BTreeSet<Uuid>>,
    /// Projects one of whose API keys holds one of the copies.
    keyed_projects: BTreeSet<Uuid>,
}

impl CopyHolders {
    /// Adds who holds a copy `column` (`customRolePermissionId` or `customRoleId`) names one of
    /// `ids` by, in `project_id`.
    async fn add(
        &mut self,
        pool: &PgPool,
        project_id: Uuid,
        column: &str,
        ids: &[Uuid],
    ) -> Result<(), DbError> {
        let db_err = |e: sqlx::Error| DbError::Database(e.to_string());
        let column = match column {
            "customRolePermissionId" => "\"customRolePermissionId\"",
            _ => "\"customRoleId\"",
        };
        let teams_sql = format!(
            r#"SELECT DISTINCT "teamId" FROM "TeamPermission"
               WHERE "projectId" = $1 AND {column} = ANY($2) AND "teamId" IS NOT NULL"#
        );
        let teams: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(teams_sql.as_str()))
            .bind(project_id)
            .bind(ids)
            .fetch_all(pool)
            .await
            .map_err(db_err)?;
        if !teams.is_empty() {
            self.teams.entry(project_id).or_default().extend(teams);
        }
        let keys_sql = format!(
            r#"SELECT EXISTS (SELECT 1 FROM "ApiKeyPermission"
                              WHERE "projectId" = $1 AND {column} = ANY($2))"#
        );
        let keyed: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(keys_sql.as_str()))
            .bind(project_id)
            .bind(ids)
            .fetch_one(pool)
            .await
            .map_err(db_err)?;
        if keyed {
            self.keyed_projects.insert(project_id);
        }
        Ok(())
    }

    /// Builds again the permissions of every member of the teams, and of every key, that held
    /// a copy: what the copies gave is gone at their next request, on every server.
    async fn refresh(
        self,
        pool: &PgPool,
        cache: Option<&Arc<dyn HookCache>>,
        permissions: &PermissionRefreshRelay,
    ) {
        for (project_id, teams) in self.teams {
            let teams: Vec<Uuid> = teams.into_iter().collect();
            refresh_team_members(pool, permissions, project_id, &teams).await;
        }
        for project_id in self.keyed_projects {
            bump_api_key_permissions_generation(cache, project_id).await;
        }
    }
}

async fn sync_and_refresh(
    pool: &PgPool,
    cache: Option<&Arc<dyn HookCache>>,
    permissions: &PermissionRefreshRelay,
    project_id: Uuid,
    custom_role_id: Uuid,
) -> Result<(), DbError> {
    let outcome = sync_custom_role(pool, project_id, custom_role_id).await?;
    if !outcome.changed_team_ids.is_empty() {
        refresh_team_members(pool, permissions, project_id, &outcome.changed_team_ids).await;
    }
    if !outcome.changed_api_key_ids.is_empty() {
        bump_api_key_permissions_generation(cache, project_id).await;
    }
    Ok(())
}

fn read_uuid_field(row: &PgRow, col: &str) -> Option<Uuid> {
    row.get(col)
        .and_then(relation_id::read)
        .and_then(|s| Uuid::parse_str(s.trim()).ok())
}

fn resolve_pool<'a>(preferred: &'a Option<PgPool>, ctx: &'a HookContext<'_>) -> Option<&'a PgPool> {
    preferred.as_ref().or_else(|| ctx.service.primary_pool())
}

/// Shared runtime dependencies for the four custom-role sync hooks.
#[derive(Clone, Default)]
struct CustomRoleSyncDeps {
    pool: Option<PgPool>,
    cache: Option<Arc<dyn HookCache>>,
    permissions: PermissionRefreshRelay,
}

impl std::fmt::Debug for CustomRoleSyncDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CustomRoleSyncDeps")
            .field("has_pool", &self.pool.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

/// Why someone whose grant to change custom roles is scoped to the teams they own may not
/// change a role (Node's `CUSTOM_ROLE_OWNED_ONLY_MESSAGE`): a role is given to teams of every
/// owner.
pub const CUSTOM_ROLE_OWNED_ONLY_MESSAGE: &str = "A custom role can be given to any team, so changing one needs Edit Team Permissions for the whole project, not only for the teams you own. You can still give the project's custom roles to the teams you own, and take them away.";

/// Node's `CustomRoleService.assertNotLimitedToOwnedTeams`: a custom role and its permissions
/// are changed only with a grant over the whole project, never one scoped to the teams the
/// caller owns.
fn assert_not_limited_to_owned_teams(
    ctx: &HookContext<'_>,
    props: &ou_db_pg::InteractionProps,
    op: ou_db_pg::DatabaseRequestType,
) -> Result<(), DbError> {
    if ou_db_pg::owned_scope::is_granted_only_as_owned(ctx.table, props, op) {
        return Err(DbError::NotAuthorized(
            CUSTOM_ROLE_OWNED_ONLY_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// The ids of the labels a write sends, lower-cased.
fn written_label_ids(labels: Option<&Value>) -> Vec<String> {
    labels
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| !id.is_empty())
        .collect()
}

/// The role `role_id` of `project_id`, read as OneUptime (Node's `getRole`): its name, or
/// "Invalid Custom Role ID".
async fn role_name_of(
    ctx: &HookContext<'_>,
    role_id: &str,
    project_id: &str,
) -> Result<String, DbError> {
    let roles = ou_db_pg::find_table("CustomRole").ok_or_else(|| {
        DbError::Database("The CustomRole table is not in the schema.".to_string())
    })?;
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(role_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("name".to_string(), Value::Bool(true));
    let role = ctx
        .service
        .find_by(
            roles,
            query,
            Some(&select),
            None,
            0,
            1,
            &ou_db_pg::InteractionProps::root(),
            false,
        )
        .await?
        .rows
        .into_iter()
        .next()
        .ok_or_else(|| DbError::BadData("Invalid Custom Role ID".to_string()))?;
    Ok(role
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string())
}

/// Refuses a second row of `permission` in a role, `except_id` aside (Node's
/// `assertNotInRoleAlready`), in Node's words.
async fn assert_not_in_role_already(
    ctx: &HookContext<'_>,
    role_id: &str,
    role_name: &str,
    project_id: &str,
    permission: &str,
    except_id: Option<&str>,
) -> Result<(), DbError> {
    let mut query = Map::new();
    query.insert(
        "customRoleId".to_string(),
        Value::String(role_id.to_string()),
    );
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert(
        "permission".to_string(),
        Value::String(permission.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let same = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            2,
            &ou_db_pg::InteractionProps::root(),
            false,
        )
        .await?
        .rows;
    let clash = same.iter().any(|row| {
        except_id.is_none_or(|except| {
            row.get("_id")
                .and_then(relation_id::read)
                .is_none_or(|id| !id.eq_ignore_ascii_case(except))
        })
    });
    if clash {
        let role = if role_name.is_empty() {
            "This role"
        } else {
            role_name
        };
        return Err(DbError::BadData(
            grant_ceiling::custom_role_duplicate_permission_message(role, permission),
        ));
    }
    Ok(())
}

/// The permission as a role would hold it, or the refusal of it (Node's
/// `assertPermissionCanBeInRole`).
fn assert_permission_can_be_in_role(
    permission: &Value,
    scope: &Value,
    label_count: usize,
) -> Result<(), DbError> {
    match grant_ceiling::custom_role_permission_problem(permission, scope, label_count) {
        Some(problem) => Err(DbError::BadData(problem)),
        None => Ok(()),
    }
}

/// Hook for `CustomRolePermission` (`CustomRolePermissionService`): syncs copies on create,
/// update, and delete.
#[derive(Debug, Clone, Default)]
pub struct CustomRolePermissionHooks {
    deps: CustomRoleSyncDeps,
}

struct RolePairsCarry(Vec<(Uuid, Uuid)>);

/// What a delete of a role's permissions, or of roles, carries to after it: the roles to sync
/// again, and who held the copies the delete takes with it.
struct RoleDeleteCarry {
    pairs: Vec<(Uuid, Uuid)>,
    holders: CopyHolders,
}

#[async_trait]
impl ModelHooks for CustomRolePermissionHooks {
    /// Node's `CustomRolePermissionService.onBeforeCreate`: the role is the request's project's,
    /// changed with a grant over the whole project; the permission is one a role may hold, at a
    /// scope it takes; once per role; and only someone who could give it to a team directly
    /// may put it into a role - a role is given to teams and API keys, so this is giving it.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let props = create_by.props.clone();
        assert_not_limited_to_owned_teams(&ctx, &props, ou_db_pg::DatabaseRequestType::Create)?;
        let is_oneuptime = props.is_root || props.is_master_admin;
        let tenant = props.normalized_tenant_id();
        let data_project =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?;
        let project_id = if is_oneuptime {
            data_project.or(tenant)
        } else {
            tenant.or(data_project)
        }
        .ok_or_else(|| {
            DbError::BadData(
                "Project ID is required to add a permission to a custom role.".to_string(),
            )
        })?;
        grant_ceiling::assert_project_is_tenant(
            &project_id,
            &props,
            "Custom roles can only be changed inside the current project.",
        )?;
        let role_id = relation_id::read_consistent(
            &create_by.data,
            &["customRoleId", "customRole"],
            "Custom Role",
        )?
        .ok_or_else(|| {
            DbError::BadData(
                "Custom Role ID is required to add a permission to a custom role.".to_string(),
            )
        })?;
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );
        relation_id::stamp(
            &mut create_by.data,
            &["customRoleId", "customRole"],
            Some(&role_id),
        );
        let labels = written_label_ids(create_by.data.get("labels"));
        let permission = create_by
            .data
            .get("permission")
            .cloned()
            .unwrap_or(Value::Null);
        let scope = create_by.data.get("scope").cloned().unwrap_or(Value::Null);
        assert_permission_can_be_in_role(&permission, &scope, labels.len())?;
        let permission = permission.as_str().unwrap_or_default().to_string();
        let role_name = role_name_of(&ctx, &role_id, &project_id).await?;
        assert_not_in_role_already(&ctx, &role_id, &role_name, &project_id, &permission, None)
            .await?;
        // Putting a permission into a role gives it to every team with the role, now and
        // later: only someone who could give it to a team directly may.
        grant_ceiling::assert_can_grant_team_permission(
            &props,
            &permission,
            grant_ceiling::scope_of(Some(&scope)),
            &labels,
            None,
        )?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(rid)) = (
            resolve_pool(&self.deps.pool, &ctx),
            read_uuid_field(&created, "projectId"),
            read_uuid_field(&created, "customRoleId"),
        ) {
            sync_and_refresh(
                pool,
                self.deps.cache.as_ref(),
                &self.deps.permissions,
                pid,
                rid,
            )
            .await?;
        }
        Ok(created)
    }

    /// Node's `CustomRolePermissionService.onBeforeUpdate`: what each row will give every team
    /// with the role is checked as giving it to a team directly is, whatever the change is;
    /// a role holds each permission once.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let props = update_by.props.clone();
        assert_not_limited_to_owned_teams(&ctx, &props, ou_db_pg::DatabaseRequestType::Update)?;
        let mut select = Map::new();
        for column in ["_id", "projectId", "customRoleId", "permission", "scope"] {
            select.insert(column.to_string(), Value::Bool(true));
        }
        select.insert("labels".to_string(), serde_json::json!({ "_id": true }));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let data = update_by.data.clone();
        if data.get("scope") == Some(&Value::Null) {
            return Err(DbError::BadData(
                grant_ceiling::UNKNOWN_SCOPE_MESSAGE.to_string(),
            ));
        }
        for row in &rows {
            let project_id = row
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            grant_ceiling::assert_project_is_tenant(
                &project_id,
                &props,
                "Custom roles can only be changed inside the current project.",
            )?;
            let stored_permission = row.get("permission").cloned().unwrap_or(Value::Null);
            let requested_permission = match data.get("permission") {
                None => stored_permission.clone(),
                Some(Value::String(text)) => Value::String(text.clone()),
                Some(_) => Value::Null,
            };
            let requested_labels = match data.get("labels") {
                Some(Value::Null) => Vec::new(),
                Some(labels @ Value::Array(_)) => written_label_ids(Some(labels)),
                _ => written_label_ids(row.get("labels")),
            };
            // A scope that is not text is none, as Node reads it: All.
            let requested_scope = match data.get("scope") {
                None => row.get("scope").cloned().unwrap_or(Value::Null),
                Some(Value::String(text)) => Value::String(text.clone()),
                Some(_) => Value::Null,
            };
            assert_permission_can_be_in_role(
                &requested_permission,
                &requested_scope,
                requested_labels.len(),
            )?;
            let permission = requested_permission.as_str().unwrap_or_default();
            if requested_permission != stored_permission {
                let role_id = row
                    .get("customRoleId")
                    .and_then(relation_id::read)
                    .unwrap_or_default();
                let role_name = role_name_of(&ctx, &role_id, &project_id).await?;
                let except = row.get("_id").and_then(relation_id::read);
                assert_not_in_role_already(
                    &ctx,
                    &role_id,
                    &role_name,
                    &project_id,
                    permission,
                    except.as_deref(),
                )
                .await?;
            }
            grant_ceiling::assert_can_grant_team_permission(
                &props,
                permission,
                grant_ceiling::scope_of(Some(&requested_scope)),
                &requested_labels,
                None,
            )?;
        }
        if data.get("permission").is_some_and(Value::is_string) && rows.len() > 1 {
            let roles: BTreeSet<String> = rows
                .iter()
                .filter_map(|row| row.get("customRoleId").and_then(relation_id::read))
                .map(|id| id.to_ascii_lowercase())
                .collect();
            if roles.len() < rows.len() {
                // Two rows of one role made the same permission would be one permission twice.
                return Err(DbError::BadData(
                    "Change the permission of one row of a role at a time: a role holds each permission once.".to_string(),
                ));
            }
        }
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(RolePairsCarry(pairs)),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RolePairsCarry(pairs)) = on_update.carry_forward.take::<RolePairsCarry>() {
            let unique: BTreeSet<(Uuid, Uuid)> = pairs.into_iter().collect();
            for (pid, rid) in unique {
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &delete_by.props,
            ou_db_pg::DatabaseRequestType::Delete,
        )?;
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("customRoleId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        // The copies of these permissions go with them (`customRolePermissionId` cascades):
        // whose they were is read now.
        let mut by_project: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for row in &rows {
            if let (Some(pid), Some(id)) = (
                read_uuid_field(row, "projectId"),
                read_uuid_field(row, "_id"),
            ) {
                by_project.entry(pid).or_default().push(id);
            }
        }
        let mut holders = CopyHolders::default();
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            for (pid, ids) in by_project {
                holders
                    .add(pool, pid, "customRolePermissionId", &ids)
                    .await?;
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RoleDeleteCarry { pairs, holders }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RoleDeleteCarry { pairs, holders }) =
            on_delete.carry_forward.take::<RoleDeleteCarry>()
        {
            let unique: BTreeSet<(Uuid, Uuid)> = pairs.into_iter().collect();
            for (pid, rid) in unique {
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
            holders
                .refresh(pool, self.deps.cache.as_ref(), &self.deps.permissions)
                .await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Hook for `TeamCustomRole` (`TeamCustomRoleService`): validates assignment and syncs copies on
/// create & delete, refreshing affected team members immediately.
#[derive(Debug, Clone, Default)]
pub struct TeamCustomRoleHooks {
    deps: CustomRoleSyncDeps,
}

struct TeamRoleDeleteCarry(Vec<(Uuid, Uuid, Uuid)>);

#[async_trait]
impl ModelHooks for TeamCustomRoleHooks {
    /// Node's `TeamCustomRoleService.onBeforeCreate`: the team and the role are the request's
    /// project's, read with it; the team's permissions can be changed; and the giver could give
    /// the team each permission of the role directly (`assertCanGiveRole`); then the same role
    /// is given to a team once.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_oneuptime = create_by.props.is_root || create_by.props.is_master_admin;
        let tenant = create_by.props.normalized_tenant_id();
        let data_project =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?;
        let project_id = if is_oneuptime {
            data_project.or(tenant)
        } else {
            tenant.or(data_project)
        }
        .ok_or_else(|| {
            DbError::BadData("Project ID is required to give a custom role to a team.".to_string())
        })?;
        grant_ceiling::assert_project_is_tenant(
            &project_id,
            &create_by.props,
            "Custom roles can only be given to teams inside the current project.",
        )?;
        let team_id = relation_id::read_consistent(&create_by.data, &["teamId", "team"], "Team")?
            .ok_or_else(|| {
            DbError::BadData("Team ID is required to give a custom role to a team.".to_string())
        })?;
        let role_id = relation_id::read_consistent(
            &create_by.data,
            &["customRoleId", "customRole"],
            "Custom Role",
        )?
        .ok_or_else(|| {
            DbError::BadData(
                "Custom Role ID is required to give a custom role to a team.".to_string(),
            )
        })?;
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );
        relation_id::stamp(&mut create_by.data, &["teamId", "team"], Some(&team_id));
        relation_id::stamp(
            &mut create_by.data,
            &["customRoleId", "customRole"],
            Some(&role_id),
        );
        let (Ok(project_uuid), Ok(team_uuid), Ok(role_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(team_id.trim()),
            Uuid::parse_str(role_id.trim()),
        ) else {
            return Err(DbError::BadData("Invalid Team ID".to_string()));
        };

        // The team is read together with the project: an id from another project is never
        // enough to give anything.
        let teams = ou_db_pg::find_table("Team")
            .ok_or_else(|| DbError::Database("The Team table is not in the schema.".to_string()))?;
        let mut in_project = Map::new();
        in_project.insert("_id".to_string(), Value::String(team_uuid.to_string()));
        in_project.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("isPermissionsEditable".to_string(), Value::Bool(true));
        let team = ctx
            .service
            .find_by(
                teams,
                in_project,
                Some(&select),
                None,
                0,
                1,
                &ou_db_pg::InteractionProps::root(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next()
            .ok_or_else(|| DbError::BadData("Invalid Team ID".to_string()))?;
        if team.get("isPermissionsEditable").and_then(Value::as_bool) != Some(true) {
            return Err(DbError::BadData(
                grant_ceiling::TEAM_NOT_EDITABLE_FOR_ROLES_MESSAGE.to_string(),
            ));
        }
        grant_ceiling::assert_can_give_role_to_team(
            ctx.service,
            &role_uuid.to_string(),
            &project_uuid.to_string(),
            &create_by.props,
        )
        .await?;

        // The same role is given to a team once (`@UniqueColumnsTogether`), in its words.
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            let exists: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "TeamCustomRole"
                   WHERE "projectId" = $1 AND "teamId" = $2 AND "customRoleId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_uuid)
            .bind(team_uuid)
            .bind(role_uuid)
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if exists > 0 {
                return Err(DbError::ValueTaken {
                    message: grant_ceiling::TEAM_ALREADY_HAS_ROLE_MESSAGE.to_string(),
                    key_columns: vec![
                        "teamId".to_string(),
                        "customRoleId".to_string(),
                        "projectId".to_string(),
                    ],
                    constraint: None,
                    field: None,
                    taken_by: None,
                });
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// Node's `TeamCustomRoleService.onCreateSuccess`: the team's copies of the role's
    /// permissions are made, and its members' cached permissions rebuilt; when the copies
    /// cannot be made, the role is taken from the team again and the give refused.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(rid)) = (
            resolve_pool(&self.deps.pool, &ctx),
            read_uuid_field(&created, "projectId"),
            read_uuid_field(&created, "customRoleId"),
        ) {
            if let Err(err) = sync_and_refresh(
                pool,
                self.deps.cache.as_ref(),
                &self.deps.permissions,
                pid,
                rid,
            )
            .await
            {
                warn!(error = %err, project_id = %pid, "the team could not be given the custom role's permissions; the role is taken from it again");
                if let Some(given) = read_uuid_field(&created, "_id") {
                    sqlx::query(
                        r#"DELETE FROM "TeamCustomRole" WHERE _id = $1 AND "projectId" = $2"#,
                    )
                    .bind(given)
                    .bind(pid)
                    .execute(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                }
                if let Some(team) = read_uuid_field(&created, "teamId") {
                    refresh_team_members(pool, &self.deps.permissions, pid, &[team]).await;
                }
                return Err(err);
            }
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("teamId".to_string(), Value::Bool(true));
        select.insert("customRoleId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let tuples: Vec<(Uuid, Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "teamId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(TeamRoleDeleteCarry(tuples)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(TeamRoleDeleteCarry(tuples)) =
            on_delete.carry_forward.take::<TeamRoleDeleteCarry>()
        {
            let mut roles = BTreeSet::new();
            let mut teams_by_project: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
            for (pid, tid, rid) in tuples {
                roles.insert((pid, rid));
                teams_by_project.entry(pid).or_default().insert(tid);
            }
            for (pid, rid) in roles {
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
            for (pid, tids) in teams_by_project {
                let ids: Vec<Uuid> = tids.into_iter().collect();
                refresh_team_members(pool, &self.deps.permissions, pid, &ids).await;
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Hook for `ApiKeyCustomRole` (`ApiKeyCustomRoleService`): validates assignment and syncs copies
/// on create & delete, bumping the project's API key permission generation.
#[derive(Debug, Clone, Default)]
pub struct ApiKeyCustomRoleHooks {
    deps: CustomRoleSyncDeps,
}

#[async_trait]
impl ModelHooks for ApiKeyCustomRoleHooks {
    /// Node's `ApiKeyCustomRoleService.onBeforeCreate`: the key and the role are the request's
    /// project's, read with the project, and the giver could give the key each permission of
    /// the role it would hold (`assertCanGiveRole`); then the same role is given to a key once.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_oneuptime = create_by.props.is_root || create_by.props.is_master_admin;
        let tenant = create_by.props.normalized_tenant_id();
        let data_project =
            relation_id::read_consistent(&create_by.data, &["projectId", "project"], "Project")?;
        let project_id = if is_oneuptime {
            data_project.or(tenant.clone())
        } else {
            tenant.clone().or(data_project)
        }
        .ok_or_else(|| {
            DbError::BadData(
                "Project ID is required to give a custom role to an API key.".to_string(),
            )
        })?;
        if !is_oneuptime
            && !tenant
                .as_deref()
                .is_some_and(|tenant| tenant.eq_ignore_ascii_case(project_id.trim()))
        {
            return Err(DbError::NotAuthorized(
                "Custom roles can only be given to API keys inside the current project."
                    .to_string(),
            ));
        }
        let api_key_id =
            relation_id::read_consistent(&create_by.data, &["apiKeyId", "apiKey"], "API Key")?
                .ok_or_else(|| {
                    DbError::BadData(
                        "API Key ID is required to give a custom role to an API key.".to_string(),
                    )
                })?;
        let role_id = relation_id::read_consistent(
            &create_by.data,
            &["customRoleId", "customRole"],
            "Custom Role",
        )?
        .ok_or_else(|| {
            DbError::BadData(
                "Custom Role ID is required to give a custom role to an API key.".to_string(),
            )
        })?;
        // The validated ids are the ones written.
        relation_id::stamp(
            &mut create_by.data,
            &["projectId", "project"],
            Some(&project_id),
        );
        relation_id::stamp(
            &mut create_by.data,
            &["apiKeyId", "apiKey"],
            Some(&api_key_id),
        );
        relation_id::stamp(
            &mut create_by.data,
            &["customRoleId", "customRole"],
            Some(&role_id),
        );

        // The key is read together with the project: an id from another project is never
        // enough to give anything.
        let (Ok(project_uuid), Ok(key_uuid), Ok(role_uuid)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(api_key_id.trim()),
            Uuid::parse_str(role_id.trim()),
        ) else {
            return Err(DbError::BadData(
                "Invalid API Key ID for this project".to_string(),
            ));
        };
        let keys = ou_db_pg::find_table("ApiKey").ok_or_else(|| {
            DbError::Database("The ApiKey table is not in the schema.".to_string())
        })?;
        let mut in_project = Map::new();
        in_project.insert("_id".to_string(), Value::String(key_uuid.to_string()));
        in_project.insert(
            "projectId".to_string(),
            Value::String(project_uuid.to_string()),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let key = ctx
            .service
            .find_by(
                keys,
                in_project,
                Some(&select),
                None,
                0,
                1,
                &ou_db_pg::InteractionProps::root(),
                false,
            )
            .await?;
        if key.rows.is_empty() {
            return Err(DbError::BadData(
                "Invalid API Key ID for this project".to_string(),
            ));
        }
        grant_ceiling::assert_can_give_role_to_api_key(
            ctx.service,
            &role_uuid.to_string(),
            &project_uuid.to_string(),
            &create_by.props,
        )
        .await?;

        // The same role is given to a key once (`@UniqueColumnsTogether`), in its words.
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            let exists: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "ApiKeyCustomRole"
                   WHERE "projectId" = $1 AND "apiKeyId" = $2 AND "customRoleId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_uuid)
            .bind(key_uuid)
            .bind(role_uuid)
            .fetch_one(pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if exists > 0 {
                return Err(DbError::ValueTaken {
                    message: grant_ceiling::API_KEY_ALREADY_HAS_ROLE_MESSAGE.to_string(),
                    key_columns: vec![
                        "apiKeyId".to_string(),
                        "customRoleId".to_string(),
                        "projectId".to_string(),
                    ],
                    constraint: None,
                    field: None,
                    taken_by: None,
                });
            }
        }
        Ok(OnCreate::new(create_by))
    }

    /// Node's `ApiKeyCustomRoleService.onCreateSuccess`: the key's copies of the role's
    /// permissions are made; when they cannot be, the role is taken from the key again, every
    /// server forgets the key's permissions, and the give is refused - so a role the key was
    /// refused never reaches it through a later sync.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let (Some(pool), Some(pid), Some(rid)) = (
            resolve_pool(&self.deps.pool, &ctx),
            read_uuid_field(&created, "projectId"),
            read_uuid_field(&created, "customRoleId"),
        ) {
            if let Err(err) = sync_and_refresh(
                pool,
                self.deps.cache.as_ref(),
                &self.deps.permissions,
                pid,
                rid,
            )
            .await
            {
                warn!(error = %err, project_id = %pid, "the API key could not be given the custom role's permissions; the role is taken from it again");
                if let Some(given) = read_uuid_field(&created, "_id") {
                    sqlx::query(
                        r#"DELETE FROM "ApiKeyCustomRole" WHERE _id = $1 AND "projectId" = $2"#,
                    )
                    .bind(given)
                    .bind(pid)
                    .execute(pool)
                    .await
                    .map_err(|e| DbError::Database(e.to_string()))?;
                }
                bump_api_key_permissions_generation(self.deps.cache.as_ref(), pid).await;
                return Err(err);
            }
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("customRoleId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    read_uuid_field(r, "projectId")?,
                    read_uuid_field(r, "customRoleId")?,
                ))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RolePairsCarry(pairs)),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RolePairsCarry(pairs)) = on_delete.carry_forward.take::<RolePairsCarry>() {
            let unique: BTreeSet<(Uuid, Uuid)> = pairs.into_iter().collect();
            let mut projects = BTreeSet::new();
            for (pid, rid) in unique {
                projects.insert(pid);
                sync_and_refresh(
                    pool,
                    self.deps.cache.as_ref(),
                    &self.deps.permissions,
                    pid,
                    rid,
                )
                .await?;
            }
            for pid in projects {
                bump_api_key_permissions_generation(self.deps.cache.as_ref(), pid).await;
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Longest name a custom role may have (`CUSTOM_ROLE_NAME_MAX_LENGTH`): what the column holds.
const CUSTOM_ROLE_NAME_MAX_LENGTH: usize = 100;

/// Built-in role permissions (`PermissionHelper.getRolePermissionProps()`): no custom role may
/// take the title of a built-in role, whatever its case or spacing (`getBuiltInRoleNamed`).
const BUILT_IN_ROLE_PERMISSIONS: [&str; 40] = [
    "ProjectOwner",
    "ProjectMember",
    "ProjectAdmin",
    "IncidentAdmin",
    "IncidentMember",
    "IncidentViewer",
    "AlertAdmin",
    "AlertMember",
    "AlertViewer",
    "MonitorAdmin",
    "MonitorMember",
    "MonitorViewer",
    "StatusPageAdmin",
    "StatusPageMember",
    "StatusPageViewer",
    "OnCallAdmin",
    "OnCallMember",
    "OnCallViewer",
    "ScheduledMaintenanceAdmin",
    "ScheduledMaintenanceMember",
    "ScheduledMaintenanceViewer",
    "TelemetryAdmin",
    "TelemetryMember",
    "TelemetryViewer",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
    "Viewer",
    "WorkflowAdmin",
    "WorkflowMember",
    "WorkflowViewer",
    "RunbookAdmin",
    "RunbookMember",
    "RunbookViewer",
];

/// Why `name` may not be a custom role's name, other roles of the project aside - or `None` when
/// it may (Node's `getCustomRoleNameProblem`).
fn custom_role_name_problem(name: Option<&str>) -> Option<String> {
    let normalized = normalize_name(name.unwrap_or_default());
    if normalized.is_empty() {
        return Some("Give the role a name.".to_string());
    }
    if normalized.encode_utf16().count() > CUSTOM_ROLE_NAME_MAX_LENGTH {
        return Some(format!(
            "A role's name can be at most {CUSTOM_ROLE_NAME_MAX_LENGTH} characters long."
        ));
    }
    let key = name_key(&normalized);
    for permission in BUILT_IN_ROLE_PERMISSIONS {
        if let Some(title) = ou_schema_ir::permission_title(permission) {
            if name_key(title) == key {
                return Some(format!(
                    "{title} is a built-in role. Pick another name for your role."
                ));
            }
        }
    }
    None
}

/// Refuses a name that may not be a custom role's: none at all, a built-in role's, or another
/// role's in `project_id` (`except_role_id` aside), naming the role that has it where the caller
/// may read it (Node's `CustomRoleService.assertNameCanBeUsed`, `#15810`).
async fn assert_custom_role_name_can_be_used(
    ctx: &HookContext<'_>,
    project_id: &str,
    name: Option<&str>,
    except_role_id: Option<&str>,
    props: &InteractionProps,
) -> Result<String, DbError> {
    if let Some(problem) = custom_role_name_problem(name) {
        return Err(DbError::BadData(problem));
    }
    let normalized = normalize_name(name.unwrap_or_default());
    if let Some(clash) = find_namesake(ctx, project_id, &normalized, except_role_id, false).await? {
        let taken_by = holder_of(ctx, &clash, props).await;
        return Err(DbError::NameTaken {
            message: format!(
                "There is already a role called {normalized} in this project. Pick another name."
            ),
            key_columns: vec!["projectId".to_string(), "name".to_string()],
            constraint: None,
            taken_by: Some(Box::new(taken_by)),
        });
    }
    Ok(normalized)
}

/// A role is renamed only inside the request's project (Node's
/// `CustomRoleService.assertRoleInRequestProject`).
fn assert_custom_role_in_request_project(
    role_project_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let matches_tenant = props
        .normalized_tenant_id()
        .is_some_and(|tenant| tenant.eq_ignore_ascii_case(role_project_id));
    if !matches_tenant {
        return Err(DbError::NotAuthorized(
            "Custom roles can only be changed inside the current project.".to_string(),
        ));
    }
    Ok(())
}

/// Additional `CustomRole` lifecycle hook enforcing `CustomRoleService` ownership, name
/// uniqueness (with holder), and permission-copy cleanup on soft/hard deletion.
#[derive(Debug, Clone, Default)]
pub struct CustomRoleSyncCleanupHooks {
    deps: CustomRoleSyncDeps,
}

#[async_trait]
impl ModelHooks for CustomRoleSyncCleanupHooks {
    /// Node's `CustomRoleService.onBeforeCreate`: requires project-wide Edit Team Permissions,
    /// validates & normalizes the role's name, and refuses a clash in the project with its holder.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &create_by.props,
            ou_db_pg::DatabaseRequestType::Create,
        )?;
        let project_id = if create_by.props.is_root || create_by.props.is_master_admin {
            create_by
                .data
                .get("projectId")
                .and_then(relation_id::read)
                .or_else(|| create_by.props.normalized_tenant_id())
        } else {
            create_by
                .props
                .normalized_tenant_id()
                .or_else(|| create_by.data.get("projectId").and_then(relation_id::read))
        };
        let Some(project_id) = project_id else {
            return Err(DbError::BadData(
                "Project ID is required to create a custom role.".to_string(),
            ));
        };
        let raw_name = create_by.data.get("name").and_then(Value::as_str);
        let normalized = assert_custom_role_name_can_be_used(
            &ctx,
            &project_id,
            raw_name,
            None,
            &create_by.props,
        )
        .await?;
        create_by
            .data
            .insert("name".to_string(), Value::String(normalized));
        Ok(OnCreate::new(create_by))
    }

    /// A new role holds no permissions yet: its count is OneUptime's to keep
    /// (`CustomRoleService.onCreatePermitted`), whatever a create sends.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        on_create
            .create_by
            .data
            .insert("permissionCount".to_string(), Value::Number(0.into()));
        Ok(())
    }

    /// Node's `CustomRoleService.onBeforeUpdate`: requires project-wide Edit Team Permissions,
    /// refuses renaming multiple roles to one name, validates & normalizes the new name, and
    /// refuses a clash in the project with its holder.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &update_by.props,
            ou_db_pg::DatabaseRequestType::Update,
        )?;
        let Some(raw_name_value) = update_by.data.get("name").cloned() else {
            return Ok(OnUpdate::new(update_by));
        };
        let raw_name: Option<&str> = match &raw_name_value {
            Value::Null => None,
            Value::String(text) => Some(text.as_str()),
            _ => {
                return Err(DbError::BadData("A role's name is text.".to_string()));
            }
        };
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let roles = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        if roles.len() > 1 {
            return Err(DbError::BadData(
                "Rename one role at a time: two roles can't have the same name.".to_string(),
            ));
        }
        for role in &roles {
            let role_project_id = role
                .get("projectId")
                .and_then(relation_id::read)
                .unwrap_or_default();
            assert_custom_role_in_request_project(&role_project_id, &update_by.props)?;
            let role_id = role.get("_id").and_then(Value::as_str);
            assert_custom_role_name_can_be_used(
                &ctx,
                &role_project_id,
                raw_name,
                role_id,
                &update_by.props,
            )
            .await?;
        }
        update_by.data.insert(
            "name".to_string(),
            Value::String(normalize_name(raw_name.unwrap_or_default())),
        );
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        assert_not_limited_to_owned_teams(
            &ctx,
            &delete_by.props,
            ou_db_pg::DatabaseRequestType::Delete,
        )?;
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let pairs: Vec<(Uuid, Uuid)> = rows
            .iter()
            .filter_map(|r| Some((read_uuid_field(r, "projectId")?, read_uuid_field(r, "_id")?)))
            .collect();
        // The copies of these roles go with them (`customRoleId` cascades): whose they were is
        // read now.
        let mut holders = CopyHolders::default();
        if let Some(pool) = resolve_pool(&self.deps.pool, &ctx) {
            for (pid, rid) in &pairs {
                holders.add(pool, *pid, "customRoleId", &[*rid]).await?;
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RoleDeleteCarry { pairs, holders }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = resolve_pool(&self.deps.pool, &ctx) else {
            return Ok(());
        };
        if let Some(RoleDeleteCarry { pairs, holders }) =
            on_delete.carry_forward.take::<RoleDeleteCarry>()
        {
            holders
                .refresh(pool, self.deps.cache.as_ref(), &self.deps.permissions)
                .await;
            let db_err = |e: sqlx::Error| DbError::Database(e.to_string());
            for (pid, rid) in pairs {
                let team_ids: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT DISTINCT "teamId" FROM "TeamPermission"
                       WHERE "projectId" = $1 AND "customRoleId" = $2 AND "teamId" IS NOT NULL"#,
                )
                .bind(pid)
                .bind(rid)
                .fetch_all(pool)
                .await
                .map_err(db_err)?;

                sqlx::query(
                    r#"DELETE FROM "TeamPermission"
                       WHERE "projectId" = $1 AND "customRoleId" = $2"#,
                )
                .bind(pid)
                .bind(rid)
                .execute(pool)
                .await
                .map_err(db_err)?;

                let key_del = sqlx::query(
                    r#"DELETE FROM "ApiKeyPermission"
                       WHERE "projectId" = $1 AND "customRoleId" = $2"#,
                )
                .bind(pid)
                .bind(rid)
                .execute(pool)
                .await
                .map_err(db_err)?;

                if !team_ids.is_empty() {
                    refresh_team_members(pool, &self.deps.permissions, pid, &team_ids).await;
                }
                if key_del.rows_affected() > 0 {
                    bump_api_key_permissions_generation(self.deps.cache.as_ref(), pid).await;
                }
            }
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// Registers hooks for `CustomRole`, `CustomRolePermission`, `TeamCustomRole`, and
/// `ApiKeyCustomRole` into `registry` using `register_additional`.
pub fn register_custom_role_sync_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    let sync_deps = CustomRoleSyncDeps {
        pool: deps.postgres.clone(),
        cache: deps.cache.clone(),
        permissions: deps.permissions.clone(),
    };
    registry.register_additional(
        "CustomRole",
        Arc::new(CustomRoleSyncCleanupHooks {
            deps: sync_deps.clone(),
        }),
    )?;
    registry.register_additional(
        "CustomRolePermission",
        Arc::new(CustomRolePermissionHooks {
            deps: sync_deps.clone(),
        }),
    )?;
    registry.register_additional(
        "TeamCustomRole",
        Arc::new(TeamCustomRoleHooks {
            deps: sync_deps.clone(),
        }),
    )?;
    registry.register_additional(
        "ApiKeyCustomRole",
        Arc::new(ApiKeyCustomRoleHooks { deps: sync_deps }),
    )?;
    Ok(())
}
