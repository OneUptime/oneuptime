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

pub(super) use crate::cache_generations::{bump_cache_generation, DEFAULT_GENERATION_TTL};
pub(super) use crate::deps::{HookCache, ModelHookDeps};
pub(super) use crate::unique_name::{find_namesake, holder_of, name_key, normalize_name};
pub(super) use async_trait::async_trait;
pub(super) use ou_db_pg::{
    grant_ceiling, relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate,
    PermissionRefreshRelay, PermissionRefresher, PgHookRegistry, PgRow, UpdateBy,
};
pub(super) use serde_json::{Map, Value};
pub(super) use sqlx::PgPool;
pub(super) use std::collections::{BTreeSet, HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use tracing::warn;
pub(super) use uuid::Uuid;

mod hooks;

pub use hooks::*;

use ou_db_pg::{announce_delete, announce_insert, announce_update};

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

struct RolePerm {
    id: Uuid,
    permission: String,
    scope: String,
    labels: BTreeSet<Uuid>,
}

/// The copies of a role a sync made and took away in one table.
#[derive(Default)]
struct CopyChanges {
    made: Vec<Uuid>,
    removed: Vec<Uuid>,
    /// The teams, or API keys, whose copies those are.
    holders: BTreeSet<Uuid>,
}

impl CopyChanges {
    /// Tells of them, once they are committed: `table` is the one the copies are rows of.
    async fn tell(&self, table: &str, project_id: Uuid) {
        announce_delete(table, &self.removed, project_id).await;
        announce_insert(table, &self.made).await;
    }
}

/// The permissions of the role its copies hold, and whether the number of its permissions, which
/// the role keeps, was brought up to date. They stay until the copies are written: the delete of a
/// label holds them before their copies as well, so neither waits for the other in a circle.
async fn load_role_permissions_and_update_count(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    custom_role_id: Uuid,
) -> Result<(Vec<RolePerm>, bool), DbError> {
    let db_err = |err: sqlx::Error| DbError::Database(err.to_string());
    let role_perm_rows: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        r#"SELECT _id, permission, scope
           FROM "CustomRolePermission"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL
           ORDER BY _id FOR KEY SHARE"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let perm_count = i32::try_from(role_perm_rows.len()).unwrap_or(i32::MAX);
    let counted = sqlx::query(
        r#"UPDATE "CustomRole"
           SET "permissionCount" = $1, "updatedAt" = NOW()
           WHERE _id = $2 AND "projectId" = $3 AND "deletedAt" IS NULL
             AND "permissionCount" IS DISTINCT FROM $1"#,
    )
    .bind(perm_count)
    .bind(custom_role_id)
    .bind(project_id)
    .execute(&mut **tx)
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
    .fetch_all(&mut **tx)
    .await
    .map_err(db_err)?;

    let mut role_perm_labels: HashMap<Uuid, BTreeSet<Uuid>> = HashMap::new();
    for (perm_id, label_id) in role_perm_label_rows {
        role_perm_labels
            .entry(perm_id)
            .or_default()
            .insert(label_id);
    }

    let role_perms = role_perm_rows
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
        // Limited to labels that are all deleted, one gives nothing: a copy without them would be
        // for the whole project.
        .filter(|perm| perm.scope != "Labels" || !perm.labels.is_empty())
        .collect();
    Ok((role_perms, counted.rows_affected() > 0))
}

async fn reconcile_team_permission_copies(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    custom_role_id: Uuid,
    role_perms: &[RolePerm],
) -> Result<CopyChanges, DbError> {
    let db_err = |err: sqlx::Error| DbError::Database(err.to_string());
    let team_assignments: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT _id, "teamId"
           FROM "TeamCustomRole"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut **tx)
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
    .fetch_all(&mut **tx)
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
    .fetch_all(&mut **tx)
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
        for rp in role_perms {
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

    let mut changes = CopyChanges::default();
    let mut kept_team_keys = HashSet::new();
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
            changes.removed.push(copy_id);
            changes.holders.extend(team_id);
        }
    }

    // Delete stale TeamPermission copies BEFORE creating missing ones! Their labels go with them,
    // not before: whoever deletes a label has the permissions first, in this order.
    if !changes.removed.is_empty() {
        sqlx::query(
            r#"SELECT 1 FROM "TeamPermission" WHERE _id = ANY($1::uuid[]) ORDER BY _id FOR UPDATE"#,
        )
        .bind(&changes.removed)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        sqlx::query(r#"DELETE FROM "TeamPermission" WHERE _id = ANY($1::uuid[])"#)
            .bind(&changes.removed)
            .execute(&mut **tx)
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
                "customRoleId", "teamCustomRoleId", "customRolePermissionId", "createdByActorType")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, false, $5, $6, $7, $8, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(wanted.team_id)
        .bind(&wanted.perm.permission)
        .bind(&wanted.perm.scope)
        .bind(custom_role_id)
        .bind(wanted.team_custom_role_id)
        .bind(wanted.perm.id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        for &label_id in &wanted.perm.labels {
            sqlx::query(
                r#"INSERT INTO "TeamPermissionLabel" ("teamPermissionId", "labelId")
                   VALUES ($1, $2)"#,
            )
            .bind(new_id)
            .bind(label_id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        }
        changes.made.push(new_id);
        changes.holders.insert(wanted.team_id);
    }

    Ok(changes)
}

async fn reconcile_api_key_permission_copies(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: Uuid,
    custom_role_id: Uuid,
    role_perms: &[RolePerm],
) -> Result<CopyChanges, DbError> {
    let db_err = |err: sqlx::Error| DbError::Database(err.to_string());
    // Permissions with scope == "Owned" give an API key nothing and are skipped.
    let key_assignments: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT _id, "apiKeyId"
           FROM "ApiKeyCustomRole"
           WHERE "projectId" = $1 AND "customRoleId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(custom_role_id)
    .fetch_all(&mut **tx)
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
    .fetch_all(&mut **tx)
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
    .fetch_all(&mut **tx)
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
        for rp in role_perms {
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

    let mut changes = CopyChanges::default();
    let mut kept_key_keys = HashSet::new();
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
            changes.removed.push(copy_id);
            changes.holders.insert(api_key_id);
        }
    }

    if !changes.removed.is_empty() {
        sqlx::query(
            r#"SELECT 1 FROM "ApiKeyPermission" WHERE _id = ANY($1::uuid[]) ORDER BY _id FOR UPDATE"#,
        )
        .bind(&changes.removed)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;
        sqlx::query(r#"DELETE FROM "ApiKeyPermission" WHERE _id = ANY($1::uuid[])"#)
            .bind(&changes.removed)
            .execute(&mut **tx)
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
                "customRoleId", "apiKeyCustomRoleId", "customRolePermissionId",
                "createdByActorType")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, false, $5, $6, $7, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(wanted.api_key_id)
        .bind(&wanted.perm.permission)
        .bind(custom_role_id)
        .bind(wanted.api_key_custom_role_id)
        .bind(wanted.perm.id)
        .execute(&mut **tx)
        .await
        .map_err(db_err)?;

        for &label_id in &wanted.perm.labels {
            sqlx::query(
                r#"INSERT INTO "ApiKeyPermissionLabel" ("apiKeyPermissionId", "labelId")
                   VALUES ($1, $2)"#,
            )
            .bind(new_id)
            .bind(label_id)
            .execute(&mut **tx)
            .await
            .map_err(db_err)?;
        }
        changes.made.push(new_id);
        changes.holders.insert(wanted.api_key_id);
    }

    Ok(changes)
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

    let (role_perms, is_count_new) =
        load_role_permissions_and_update_count(&mut tx, project_id, custom_role_id).await?;
    let of_teams =
        reconcile_team_permission_copies(&mut tx, project_id, custom_role_id, &role_perms).await?;
    let of_api_keys =
        reconcile_api_key_permission_copies(&mut tx, project_id, custom_role_id, &role_perms)
            .await?;

    tx.commit().await.map_err(db_err)?;

    if is_count_new {
        announce_update("CustomRole", &[custom_role_id], &["permissionCount"]).await;
    }
    of_teams.tell("TeamPermission", project_id).await;
    of_api_keys.tell("ApiKeyPermission", project_id).await;

    Ok(CustomRoleSyncOutcome {
        project_id,
        custom_role_id,
        changed_team_ids: of_teams.holders.into_iter().collect(),
        changed_api_key_ids: of_api_keys.holders.into_iter().collect(),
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

/// Has the members of `team_ids` asked what they may do in the project again: at once, whoever
/// they are, then each of them, for servers of an older release.
pub(crate) async fn refresh_team_members(
    pool: &PgPool,
    permissions: &PermissionRefreshRelay,
    project_id: Uuid,
    team_ids: &[Uuid],
) {
    if team_ids.is_empty() {
        return;
    }
    let pid = project_id.to_string();
    permissions.forget_permissions_of_everyone_in(&pid).await;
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

/// Reconciles the copies of a custom role ([`sync_custom_role`]), and has whoever held one that
/// changed asked what they may do again.
pub(crate) async fn sync_and_refresh(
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

/// Refuses `props` putting `given` into the role `role_id` of `project_id` when an API key has the
/// role and they could not give the key the same: it gets what the role has. Whoever may give a
/// permission to a team may give it to a key as well, except a Project Owner with a block that
/// takes a part of it: for nobody else, the keys of the role are read.
async fn assert_can_give_keys_with_role(
    ctx: &HookContext<'_>,
    role_id: &str,
    project_id: &str,
    props: &InteractionProps,
    given: &grant_ceiling::RolePermissionRow,
) -> Result<(), DbError> {
    let Some(labels) = grant_ceiling::api_key_copy_labels(given) else {
        return Ok(());
    };
    let Err(refusal) = grant_ceiling::assert_can_grant_api_key_permission(
        props,
        project_id,
        &given.permission,
        &labels,
    ) else {
        return Ok(());
    };
    let keys = ou_db_pg::find_table("ApiKeyCustomRole").ok_or_else(|| {
        DbError::Database("The ApiKeyCustomRole table is not in the schema.".to_string())
    })?;
    let mut query = Map::new();
    for (column, id) in [("customRoleId", role_id), ("projectId", project_id)] {
        query.insert(column.to_string(), Value::String(id.to_string()));
    }
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let root = InteractionProps::root();
    let found = ctx
        .service
        .find_by(keys, query, Some(&select), None, 0, 1, &root, false)
        .await?;
    if found.rows.is_empty() {
        return Ok(());
    }
    Err(match refusal {
        DbError::NotAuthorized(why) => DbError::NotAuthorized(format!(
            "An API key has this role, and would get {} with it. {why}",
            grant_ceiling::permission_title_for_sentence(&given.permission)
        )),
        other => other,
    })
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
