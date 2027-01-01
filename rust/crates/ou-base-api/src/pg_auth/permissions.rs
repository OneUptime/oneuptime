//! A person's permissions, built and kept as `AccessTokenService` and `UserPermissionUtil`
//! build and keep them: in this process for 30 seconds, and in Valkey, shared with Node's
//! servers, under Node's keys and in Node's JSON (`JSON.stringify(JSONFunctions.serialize(..))`);
//! and the teams they are on (`TeamMemberService.getTeamIdsForUser`).
//!
//! What Valkey keeps is served for up to an hour, so a write that changes what someone may do
//! builds or drops it again, as Node's writes do: `refresh_permissions_in_project`
//! (`TeamMemberService.refreshTokens`) and `forget_permissions_in_projects`
//! (`AccessTokenService.invalidateUserTenantAccessPermissions`). A set another request was
//! building from the rows of before the write does not count after it (`marks`), nor is one
//! read before it kept in this process (`ReadThrough`).
//!
//! Custom roles need nothing of their own here: a role given to a team is copied into the
//! team's `TeamPermission` rows (`customRoleId`, `teamCustomRoleId`, by `CustomRoleSync`), which
//! are what is read.

use super::{marks, AccessChange, PgAuthResolver};
use crate::session_token::{is_js_whitespace, js_truthy, object_id_text};
use crate::signing_key::database_error;
use async_trait::async_trait;
use ou_cache::{CacheBackend, CacheError};
use ou_db_pg::{
    DbError, InteractionProps, PermissionRefresher, PermissionScope, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};

/// `L1_PERMISSION_CACHE_TTL_MS`.
const L1_TTL_MS: i64 = 30_000;
/// `PERMISSION_ROWS_VERSION`: the last migration that changed permission rows
/// (`RemovePermissionsOfDeletedLabels`). A set Valkey keeps from before is read again from the
/// rows.
pub(crate) const PERMISSION_ROWS_VERSION: i64 = 1_809_359_210_000;
/// How long a person's teams in a project are kept.
const TEAM_IDS_TTL_MS: i64 = 60_000;
/// `AccessTokenService.INVALIDATION_CHUNK_SIZE`: how many sets are dropped from Valkey at once.
const INVALIDATION_CHUNK_SIZE: usize = 100;
/// `UserPermissionUtil.TEAMLESS_PERMISSIONS`: the rows a member holds without a team.
const TEAMLESS_PERMISSIONS: [&str; 3] = ["CurrentUser", "UnAuthorizedSsoUser", "ProjectUser"];
/// What every signed-in person holds everywhere.
const GLOBAL_PERMISSIONS: [&str; 3] = ["Public", "User", "CurrentUser"];

/// A team's row: its permission, whether it blocks, its scope, its team and the team's name,
/// and its labels.
type TeamPermissionRow = (
    String,
    bool,
    String,
    Option<String>,
    Option<String>,
    Vec<String>,
);

/// A team's row with the project it is granted in, first.
type GrantedTeamPermissionRow = (
    String,
    String,
    bool,
    String,
    Option<String>,
    Option<String>,
    Vec<String>,
);

/// A row held without a team or labels: `{permission, labelIds: [], isBlockPermission: false}`.
pub(crate) fn teamless(permission: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: Vec::new(),
        is_block_permission: false,
        scope: None,
        team_id: None,
        team_name: None,
    }
}

/// What a person's set in a project is kept as in this process, and their teams there: the same
/// for every spelling of the two ids.
fn member_key(user_id: &str, project_id: &str) -> String {
    format!("{}:{}", user_id.to_lowercase(), project_id.to_lowercase())
}

/// What Valkey keeps a person's set in a project under, in one place for every spelling too.
fn tenant_key(user_id: &str, project_id: &str) -> String {
    let (user_id, project_id) = (user_id.to_lowercase(), project_id.to_lowercase());
    format!("project-permissions-{user_id}:{project_id}")
}

/// What Valkey keeps a person's global set under.
fn global_key(user_id: &str) -> String {
    let user_id = user_id.to_lowercase();
    format!("user-{user_id}")
}

/// A failure of Valkey: answered as Node's `GlobalCache` answers one, as a 500.
pub(crate) fn cache_error(error: CacheError) -> DbError {
    DbError::Database(error.to_string())
}

/// What came of a change to a kept set. While Valkey is away, sets are read from the database,
/// and `ou_cache` deletes there what could not be changed before it reads anything again: the
/// change is as good as made.
fn changed(kept: Result<(), CacheError>) -> Result<(), DbError> {
    match kept {
        Err(error) if error.is_away() => Ok(()),
        kept => kept.map_err(cache_error),
    }
}

/// The set Valkey keeps under `key`, while it counts under `marks`; none while Valkey is away,
/// so that the set is read from the database.
async fn read_kept_set(
    cache: &dyn CacheBackend,
    key: &str,
    marks: &[String],
) -> Result<Option<Map<String, Value>>, DbError> {
    match marks::kept(cache, key, marks).await {
        Err(error) if error.is_away() => Ok(None),
        kept => kept.map_err(cache_error),
    }
}

/// An `ObjectID` as `JSONFunctions.serialize` writes one.
fn object_id_json(id: &str) -> String {
    format!(r#"{{"_type":"ObjectID","value":{}}}"#, Value::from(id))
}

/// A row as Node writes it: `permission`, `labelIds`, `isBlockPermission`, then the team's
/// `scope`, `teamId` and `teamName` when it has them.
fn permission_json(row: &UserPermission) -> String {
    let labels: Vec<String> = row.label_ids.iter().map(|id| object_id_json(id)).collect();
    let mut json = format!(
        r#"{{"permission":{},"labelIds":[{}],"isBlockPermission":{}"#,
        Value::from(row.permission.as_str()),
        labels.join(","),
        row.is_block_permission
    );
    if let Some(team_id) = &row.team_id {
        let scope = row.scope.map_or("All", scope_name);
        json.push_str(&format!(
            r#","scope":{},"teamId":{}"#,
            Value::from(scope),
            object_id_json(team_id)
        ));
    }
    if let Some(team_name) = &row.team_name {
        json.push_str(&format!(
            r#","teamName":{}"#,
            Value::from(team_name.as_str())
        ));
    }
    json.push_str(r#","_type":"UserPermission"}"#);
    json
}

fn scope_name(scope: PermissionScope) -> &'static str {
    match scope {
        PermissionScope::All => "All",
        PermissionScope::Owned => "Owned",
        PermissionScope::Labels => "Labels",
    }
}

fn parse_scope(value: &Value) -> Option<PermissionScope> {
    serde_json::from_value(value.clone()).ok()
}

/// A member's set as Valkey keeps it (`toCachedTenantAccessPermission`).
pub(crate) fn tenant_json(project_id: &str, permission: &UserTenantAccessPermission) -> String {
    let rows: Vec<String> = permission.permissions.iter().map(permission_json).collect();
    format!(
        r#"{{"projectId":{},"permissions":[{}],"isBlockPermission":false,"_type":"UserTenantAccessPermission","permissionRowsVersion":{}}}"#,
        object_id_json(project_id),
        rows.join(","),
        PERMISSION_ROWS_VERSION
    )
}

/// A member's project snapshot as `JSONFunctions.serialize` writes it for
/// `GET /api/permission-snapshot` and its `project-permissions-hash` header (#13705).
pub(crate) fn tenant_snapshot_json(
    project_id: &str,
    permission: &UserTenantAccessPermission,
) -> String {
    let rows: Vec<String> = permission.permissions.iter().map(permission_json).collect();
    format!(
        r#"{{"projectId":{},"permissions":[{}],"isBlockPermission":false,"_type":"UserTenantAccessPermission"}}"#,
        object_id_json(project_id),
        rows.join(",")
    )
}

/// A person's global set as Valkey keeps it.
pub(crate) fn global_json(permission: &UserGlobalAccessPermission) -> String {
    let projects: Vec<String> = permission
        .project_ids
        .iter()
        .map(|id| object_id_json(id))
        .collect();
    let globals: Vec<String> = permission
        .global_permissions
        .iter()
        .map(|name| Value::from(name.as_str()).to_string())
        .collect();
    format!(
        r#"{{"projectIds":[{}],"globalPermissions":[{}],"_type":"UserGlobalAccessPermission"}}"#,
        projects.join(","),
        globals.join(",")
    )
}

/// A row of a set Valkey keeps, as `JSONFunctions.deserialize` gives it back.
fn permission_from_json(row: &Value) -> Option<UserPermission> {
    let row = row.as_object()?;
    Some(UserPermission {
        permission: row
            .get("permission")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        label_ids: row
            .get("labelIds")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().map(|id| object_id_text(Some(id))).collect())
            .unwrap_or_default(),
        is_block_permission: row.get("isBlockPermission") == Some(&Value::Bool(true)),
        scope: row.get("scope").and_then(parse_scope),
        team_id: row
            .get("teamId")
            .filter(|id| js_truthy(id))
            .map(|id| object_id_text(Some(id))),
        team_name: row
            .get("teamName")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// `UserPermissionUtil.withProjectUserPermission`: every member holds `ProjectUser`.
fn with_project_user(mut permissions: Vec<UserPermission>) -> Vec<UserPermission> {
    if !permissions
        .iter()
        .any(|row| row.permission == "ProjectUser")
    {
        permissions.push(teamless("ProjectUser"));
    }
    permissions
}

/// A member's set in a project from the rows of their teams there, newest first
/// (`buildUserTenantAccessPermission`): the two every member holds, the rows, and `ProjectUser`.
fn tenant_set(rows: Vec<TeamPermissionRow>) -> UserTenantAccessPermission {
    let mut permissions = vec![teamless("CurrentUser"), teamless("UnAuthorizedSsoUser")];
    permissions.extend(rows.into_iter().map(
        |(permission, is_block_permission, scope, team_id, team_name, label_ids)| {
            UserPermission {
                permission,
                label_ids,
                is_block_permission,
                scope: parse_scope(&Value::from(scope)),
                team_id,
                team_name: team_name
                    .map(|name| name.trim_matches(is_js_whitespace).to_string())
                    .filter(|name| is_block_permission && !name.is_empty()),
            }
        },
    ));
    UserTenantAccessPermission {
        permissions: with_project_user(permissions),
        is_sso_sign_in_awaited: false,
    }
}

/// `isCachedFromCurrentPermissionRows`.
fn is_cached_from_current_rows(cached: &Map<String, Value>) -> bool {
    cached
        .get("permissionRowsVersion")
        .and_then(Value::as_f64)
        .is_some_and(|version| version >= PERMISSION_ROWS_VERSION as f64)
}

/// `readCachedTenantAccessPermission`: `None` for a set with a row no team gave
/// (`hasRowWithoutTeam`), which is built again from the memberships.
fn tenant_from_json(cached: &Map<String, Value>) -> Option<UserTenantAccessPermission> {
    let permissions: Vec<UserPermission> = cached
        .get("permissions")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(permission_from_json).collect())
        .unwrap_or_default();
    let has_row_without_team = permissions.iter().any(|row| {
        !row.is_block_permission
            && row.team_id.is_none()
            && !TEAMLESS_PERMISSIONS.contains(&row.permission.as_str())
    });
    (!has_row_without_team).then(|| UserTenantAccessPermission {
        permissions: with_project_user(permissions),
        is_sso_sign_in_awaited: false,
    })
}

/// A global set Valkey keeps.
fn global_from_json(cached: &Map<String, Value>) -> UserGlobalAccessPermission {
    let list = |name: &str| -> Vec<String> {
        cached
            .get(name)
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| object_id_text(Some(item)))
                    .collect()
            })
            .unwrap_or_default()
    };
    UserGlobalAccessPermission {
        project_ids: list("projectIds"),
        global_permissions: list("globalPermissions"),
    }
}

/// The teams a person is on in a project, each once: those of the memberships they accepted
/// there, all of them, as a team left out would leave out what it blocks. A membership that
/// names no team is no team of theirs, as `getTeamIdsForUser` reads it (Node's read failed on
/// one, #14066).
async fn read_team_ids(
    pool: &PgPool,
    user_id: &str,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let team_ids: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT tm."teamId"::text FROM "TeamMember" tm
        INNER JOIN "Team" t ON t."_id" = tm."teamId" AND t."deletedAt" IS NULL
        WHERE tm."userId" = $1::uuid AND tm."projectId" = $2::uuid AND tm."hasAcceptedInvitation" = true
            AND tm."deletedAt" IS NULL
        ORDER BY tm."createdAt" DESC, tm."_id" ASC"#,
    )
    .bind(user_id)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(database_error)?;
    let mut seen = HashSet::new();
    Ok(team_ids
        .into_iter()
        .flatten()
        .filter(|id| seen.insert(id.clone()))
        .collect())
}

/// What `team_ids`, the teams a person is on in a project, grant them there now
/// (`refreshUserTenantAccessPermission`, nothing kept): the rows of every one of them, after the
/// two every member holds, and `ProjectUser`; `None` for a person who is on none. A row whose
/// labels are all deleted is for nothing that is left, and is not among them: read without its
/// labels, it would be for the whole project. One for what its holder owns is, as its labels do not
/// limit it.
async fn read_tenant_permission(
    pool: &PgPool,
    project_id: &str,
    team_ids: &[String],
) -> Result<Option<UserTenantAccessPermission>, DbError> {
    if team_ids.is_empty() {
        return Ok(None);
    }
    let rows: Vec<TeamPermissionRow> = sqlx::query_as(
        r#"SELECT tp."permission", tp."isBlockPermission", tp."scope",
            tp."teamId"::text AS "teamId", t."name" AS "teamName",
            ARRAY(
                SELECT tpl."labelId"::text FROM "TeamPermissionLabel" tpl
                JOIN "Label" l ON l."_id" = tpl."labelId" AND l."deletedAt" IS NULL
                WHERE tpl."teamPermissionId" = tp."_id" ORDER BY tpl."labelId"
            ) AS "labelIds"
        FROM "TeamPermission" tp
        INNER JOIN "Team" t ON t."_id" = tp."teamId" AND t."deletedAt" IS NULL
        WHERE tp."teamId" = ANY($1::uuid[]) AND tp."projectId" = $2::uuid
            AND tp."deletedAt" IS NULL
            AND (
                tp."scope" = 'Owned'
                OR NOT EXISTS (SELECT 1 FROM "TeamPermissionLabel" tpl
                            WHERE tpl."teamPermissionId" = tp."_id")
                OR EXISTS (SELECT 1 FROM "TeamPermissionLabel" tpl
                           JOIN "Label" l ON l."_id" = tpl."labelId" AND l."deletedAt" IS NULL
                           WHERE tpl."teamPermissionId" = tp."_id")
            )
        ORDER BY tp."createdAt" DESC, tp."_id" ASC"#,
    )
    .bind(team_ids)
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(database_error)?;
    Ok(Some(tenant_set(rows)))
}

/// What a person may do in a project, as a job reads it for them
/// (`AccessTokenService.getDatabaseCommonInteractionPropsByUserAndProject`): their id, the
/// projects they are in and what everyone signed in holds, and their teams in the project with
/// what those grant them - none when they are on no team there, so they are no member of it. Read
/// from their memberships now, as a set nothing kept is built.
pub async fn props_of_person_in_project(
    pool: &PgPool,
    user_id: &str,
    project_id: &str,
) -> Result<InteractionProps, DbError> {
    let project_ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT "projectId"::text FROM "TeamMember"
        WHERE "userId" = $1::uuid AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL
        ORDER BY "createdAt" DESC, "_id" ASC"#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(database_error)?;
    let mut seen = HashSet::new();
    let mut props = InteractionProps::for_user(user_id, Some(project_id));
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: project_ids
            .into_iter()
            .filter(|id| seen.insert(id.to_lowercase()))
            .collect(),
        global_permissions: GLOBAL_PERMISSIONS.map(String::from).to_vec(),
    });
    props.user_team_ids = read_team_ids(pool, user_id, project_id).await?;
    let granted = read_tenant_permission(pool, project_id, &props.user_team_ids).await?;
    if let Some(permission) = granted {
        props
            .user_tenant_access_permission
            .insert(project_id.to_string(), permission);
    }
    Ok(props)
}

impl PgAuthResolver {
    /// The marks sets built from now on are kept under, asked for before their rows are read;
    /// `None` when no cache is shared, or it is away: the sets are built and not kept there.
    async fn marks_for_new_sets(&self, keys: &[String]) -> Result<Option<Vec<String>>, DbError> {
        let Some(cache) = &self.shared_cache else {
            return Ok(None);
        };
        match marks::for_new_sets(cache.as_ref(), keys).await {
            Err(error) if error.is_away() => Ok(None),
            marks => marks.map(Some).map_err(cache_error),
        }
    }

    /// Keeps `set`, built under `marks`, where every server reads it.
    async fn share_set(
        &self,
        key: &str,
        set: &str,
        marks: Option<Vec<String>>,
    ) -> Result<(), DbError> {
        let (Some(cache), Some(marks)) = (&self.shared_cache, marks) else {
            return Ok(());
        };
        let marks: Vec<&str> = marks.iter().map(String::as_str).collect();
        let kept = cache.set(key, marks::under(set, &marks), marks::LIFETIME);
        changed(kept.await)
    }

    /// Has no set count any more that was built under `mark`, whoever is writing one now.
    async fn take_mark_away(&self, mark: &str) -> Result<(), DbError> {
        match &self.shared_cache {
            Some(cache) => changed(cache.delete(mark).await),
            None => Ok(()),
        }
    }

    /// `AccessTokenService.getUserGlobalAccessPermission`: the set kept, or one built now.
    pub(super) async fn global_permission(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        match self.cached_global_permission(user_id).await? {
            Some(permission) => Ok(permission),
            None => self.refresh_global_permission(user_id).await,
        }
    }

    /// `getUserGlobalAccessPermissionFromCache`.
    async fn cached_global_permission(
        &self,
        user_id: &str,
    ) -> Result<Option<UserGlobalAccessPermission>, DbError> {
        let l1_key = user_id.to_lowercase();
        let now_ms = self.now_ms();
        let hit = self.global_permissions.get(&l1_key, now_ms);
        if hit.is_some() {
            return Ok(hit);
        }
        let Some(cache) = &self.shared_cache else {
            return Ok(None);
        };
        let begun = self.global_permissions.begin();
        let marks = [marks::person(user_id)];
        let Some(cached) = read_kept_set(cache.as_ref(), &global_key(user_id), &marks).await?
        else {
            return Ok(None);
        };
        let permission = global_from_json(&cached);
        self.global_permissions
            .keep(begun, &l1_key, permission.clone(), L1_TTL_MS, now_ms);
        Ok(Some(permission))
    }

    /// `refreshUserGlobalAccessPermission`: the projects of every membership they accepted,
    /// in the order Node reads them, each once.
    async fn refresh_global_permission(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        let begun = self.global_permissions.begin();
        let marks = self.marks_for_new_sets(&[marks::person(user_id)]).await?;
        let project_ids: Vec<String> = sqlx::query_scalar(
            r#"SELECT "projectId"::text FROM "TeamMember"
            WHERE "userId" = $1::uuid AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC, "_id" ASC"#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        let mut seen = HashSet::new();
        let permission = UserGlobalAccessPermission {
            project_ids: project_ids
                .into_iter()
                .filter(|id| seen.insert(id.to_lowercase()))
                .collect(),
            global_permissions: GLOBAL_PERMISSIONS.map(String::from).to_vec(),
        };
        self.share_set(&global_key(user_id), &global_json(&permission), marks)
            .await?;
        self.global_permissions.keep(
            begun,
            &user_id.to_lowercase(),
            permission.clone(),
            L1_TTL_MS,
            self.now_ms(),
        );
        Ok(permission)
    }

    /// `AccessTokenService.getUserTenantAccessPermission`: the set kept, while the person is
    /// still a member as their global set says; else the set built again from their teams.
    pub(super) async fn tenant_permission(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        let cached = self.cached_tenant_permission(user_id, project_id).await?;
        let global = self.global_permission(user_id).await?;
        let Some(cached) = cached else {
            return self
                .refresh_tenant_permission(user_id, project_id, false)
                .await;
        };
        let is_this_one = |id: &String| id.eq_ignore_ascii_case(project_id);
        if global.project_ids.iter().any(is_this_one) {
            return Ok(Some(cached));
        }
        let permission = self
            .refresh_tenant_permission(user_id, project_id, true)
            .await?;
        if permission.is_some() {
            self.refresh_global_permission(user_id).await?;
        }
        Ok(permission)
    }

    /// `getUserTenantAccessPermissionFromCache`: a set kept from rows older than this release
    /// reads is dropped, and one with a row no team gave is built again.
    async fn cached_tenant_permission(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        let l1_key = member_key(user_id, project_id);
        let now_ms = self.now_ms();
        let hit = self.tenant_permissions.get(&l1_key, now_ms);
        if hit.is_some() {
            return Ok(hit);
        }
        let Some(cache) = &self.shared_cache else {
            return Ok(None);
        };
        let begun = self.tenant_permissions.begin();
        let key = tenant_key(user_id, project_id);
        let marks = [marks::person(user_id), marks::project(project_id)];
        let Some(cached) = read_kept_set(cache.as_ref(), &key, &marks).await? else {
            return Ok(None);
        };
        if !is_cached_from_current_rows(&cached) {
            if let Err(error) = cache.delete(&key).await {
                tracing::warn!(%error, "A permission set cached before the permission rows changed could not be deleted; it is still never served.");
            }
            return Ok(None);
        }
        let permission = tenant_from_json(&cached);
        if let Some(permission) = &permission {
            self.tenant_permissions
                .keep(begun, &l1_key, permission.clone(), L1_TTL_MS, now_ms);
        }
        Ok(permission)
    }

    /// `refreshUserTenantAccessPermission`: the rows of every team the person is on in the
    /// project, after the two every member holds, and `ProjectUser`; `None` for one who is on
    /// none (whose kept set is dropped, when `clear_if_not_member`).
    async fn refresh_tenant_permission(
        &self,
        user_id: &str,
        project_id: &str,
        clear_if_not_member: bool,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        let key = tenant_key(user_id, project_id);
        let l1_key = member_key(user_id, project_id);
        let begun = self.tenant_permissions.begin();
        let marks = [marks::person(user_id), marks::project(project_id)];
        let marks = self.marks_for_new_sets(&marks).await?;
        let team_ids = read_team_ids(&self.pool, user_id, project_id).await?;
        let Some(permission) = read_tenant_permission(&self.pool, project_id, &team_ids).await?
        else {
            if clear_if_not_member {
                self.tenant_permissions.forget(&l1_key);
                if let Some(cache) = &self.shared_cache {
                    changed(cache.delete(&key).await)?;
                }
            }
            return Ok(None);
        };
        let set = tenant_json(&project_id.to_lowercase(), &permission);
        self.share_set(&key, &set, marks).await?;
        self.tenant_permissions
            .keep(begun, &l1_key, permission.clone(), L1_TTL_MS, self.now_ms());
        Ok(Some(permission))
    }

    /// `TeamMemberService.getTeamIdsForUser`: the teams of every membership they accepted in
    /// the project, each once.
    pub(super) async fn team_ids_of(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        let key = member_key(user_id, project_id);
        let now_ms = self.now_ms();
        if let Some(team_ids) = self.team_ids.get(&key, now_ms) {
            return Ok(team_ids);
        }
        let begun = self.team_ids.begin();
        let team_ids = read_team_ids(&self.pool, user_id, project_id).await?;
        self.team_ids
            .keep(begun, &key, team_ids.clone(), TEAM_IDS_TTL_MS, now_ms);
        Ok(team_ids)
    }

    /// Builds a person's permissions in a project again from their memberships, here and in
    /// Valkey, and has every server forget its own copies: what `TeamMemberService` does
    /// (`refreshTokens`) once a membership of theirs is made, accepted, changed or ended. Call
    /// it after any write that changes what someone may do in a project: their teams there,
    /// who owns it (the creator of a new project), an SSO sign-in that adds them to teams. Their
    /// next request, on any server, is answered from their memberships as they are now.
    ///
    /// The ids are the rows' (`TeamMember.userId` and `projectId`). When the permissions cannot
    /// be built again, what is kept of them is dropped instead, here and in Valkey, so that the
    /// next read builds them (`clearCachedPermissions`, Node's fallback), and the failure is
    /// answered.
    pub async fn refresh_permissions_in_project(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<(), DbError> {
        self.team_ids.forget(&member_key(user_id, project_id));
        let Err(error) = self.rebuild_permissions(user_id, project_id).await else {
            self.announce(AccessChange::PermissionsChanged {
                user_id: Some(user_id.to_string()),
                project_id: Some(project_id.to_string()),
            })
            .await;
            return Ok(());
        };
        tracing::error!(%error, user_id, project_id, "A person's permissions could not be built again; what is kept of them is dropped instead.");
        if let Err(clear_error) = self.clear_cached_permissions(user_id, project_id).await {
            tracing::error!(error = %clear_error, user_id, project_id, "A person's kept permissions could not be dropped either; they are served until they run out.");
        }
        Err(error)
    }

    /// Builds a person's permissions again in every project they are a member of, in Valkey,
    /// and has every server read them again, once: what Node does at every sign-in and for
    /// whoever makes a project (`AccessTokenService.refreshUserAllPermissions`). Their
    /// memberships are read once and every permission row of their teams once, however many
    /// projects they are in. Each project's set is the one `refresh_permissions_in_project`
    /// builds for it; a project they are in on no team keeps none, and the one kept is dropped.
    /// What is kept of a project they have left does not count any more. Their global set is
    /// written first, then each project's in the order it lists them, all at once, and one
    /// announcement follows. A read or a write that fails is answered, and nothing is announced.
    pub async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError> {
        let person = [marks::person(user_id)];
        self.take_mark_away(&person[0]).await?;
        let person = self.marks_for_new_sets(&person).await?;
        let memberships: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT tm."projectId"::text, t."_id"::text FROM "TeamMember" tm
            LEFT JOIN "Team" t ON t."_id" = tm."teamId" AND t."deletedAt" IS NULL
            WHERE tm."userId" = $1::uuid AND tm."hasAcceptedInvitation" = true AND tm."deletedAt" IS NULL
            ORDER BY tm."createdAt" DESC, tm."_id" ASC"#,
        )
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        // Each project once, in the order its memberships are read, with its teams.
        let mut projects: Vec<(String, Vec<String>)> = Vec::new();
        let mut positions: HashMap<String, usize> = HashMap::new();
        for (project_id, team_id) in memberships {
            let position = *positions.entry(project_id.clone()).or_insert_with(|| {
                projects.push((project_id, Vec::new()));
                projects.len() - 1
            });
            let teams = &mut projects[position].1;
            if let Some(team_id) = team_id.filter(|team_id| !teams.contains(team_id)) {
                teams.push(team_id);
            }
        }
        let in_projects: Vec<String> = projects.iter().map(|(id, _)| marks::project(id)).collect();
        let in_projects = self.marks_for_new_sets(&in_projects).await?;
        let mut rows_by_project = self.permission_rows_of(&projects).await?;
        if let (Some(cache), Some(person), Some(in_projects)) =
            (&self.shared_cache, person, in_projects)
        {
            let person = person.concat();
            let global = global_json(&UserGlobalAccessPermission {
                project_ids: projects.iter().map(|(id, _)| id.clone()).collect(),
                global_permissions: GLOBAL_PERMISSIONS.map(String::from).to_vec(),
            });
            let keys: Vec<String> = projects
                .iter()
                .map(|(project_id, _)| tenant_key(user_id, project_id))
                .collect();
            let global_key = global_key(user_id);
            let global = marks::under(&global, &[&person]);
            let mut writes = vec![cache.set(&global_key, global, marks::LIFETIME)];
            for (((project_id, teams), key), project) in
                projects.iter().zip(&keys).zip(&in_projects)
            {
                writes.push(if teams.is_empty() {
                    cache.delete(key)
                } else {
                    let rows = rows_by_project.remove(project_id).unwrap_or_default();
                    let set = tenant_json(project_id, &tenant_set(rows));
                    cache.set(
                        key,
                        marks::under(&set, &[&person, project]),
                        marks::LIFETIME,
                    )
                });
            }
            futures::future::join_all(writes)
                .await
                .into_iter()
                .try_for_each(changed)?;
        }
        self.announce(AccessChange::PermissionsChanged {
            user_id: Some(user_id.to_string()),
            project_id: None,
        })
        .await;
        Ok(())
    }

    /// Every permission row of the teams of `projects`, read at once as [`read_tenant_permission`]
    /// reads those of one, each under the project it is granted in when it is granted there on a
    /// team of theirs, newest first (`buildUserTenantAccessPermissions`); none read when they are
    /// on no team.
    async fn permission_rows_of(
        &self,
        projects: &[(String, Vec<String>)],
    ) -> Result<HashMap<String, Vec<TeamPermissionRow>>, DbError> {
        let mut rows_by_project: HashMap<String, Vec<TeamPermissionRow>> = HashMap::new();
        let on_teams: HashSet<(&str, &str)> = projects
            .iter()
            .flat_map(|(project_id, teams)| {
                teams
                    .iter()
                    .map(move |team_id| (project_id.as_str(), team_id.as_str()))
            })
            .collect();
        if on_teams.is_empty() {
            return Ok(rows_by_project);
        }
        let mut team_ids: Vec<&str> = on_teams.iter().map(|(_, team_id)| *team_id).collect();
        team_ids.sort_unstable();
        team_ids.dedup();
        let project_ids: Vec<&str> = projects
            .iter()
            .filter(|(_, teams)| !teams.is_empty())
            .map(|(project_id, _)| project_id.as_str())
            .collect();
        let rows: Vec<GrantedTeamPermissionRow> = sqlx::query_as(
            r#"SELECT tp."projectId"::text AS "projectId", tp."permission",
                tp."isBlockPermission", tp."scope", tp."teamId"::text AS "teamId",
                t."name" AS "teamName",
                ARRAY(
                    SELECT tpl."labelId"::text FROM "TeamPermissionLabel" tpl
                    JOIN "Label" l ON l."_id" = tpl."labelId" AND l."deletedAt" IS NULL
                    WHERE tpl."teamPermissionId" = tp."_id" ORDER BY tpl."labelId"
                ) AS "labelIds"
            FROM "TeamPermission" tp
            INNER JOIN "Team" t ON t."_id" = tp."teamId" AND t."deletedAt" IS NULL
            WHERE tp."teamId" = ANY($1::uuid[]) AND tp."projectId" = ANY($2::uuid[])
                AND tp."deletedAt" IS NULL
                AND (
                    tp."scope" = 'Owned'
                    OR NOT EXISTS (SELECT 1 FROM "TeamPermissionLabel" tpl
                                WHERE tpl."teamPermissionId" = tp."_id")
                    OR EXISTS (SELECT 1 FROM "TeamPermissionLabel" tpl
                               JOIN "Label" l ON l."_id" = tpl."labelId" AND l."deletedAt" IS NULL
                               WHERE tpl."teamPermissionId" = tp."_id")
                )
            ORDER BY tp."createdAt" DESC, tp."_id" ASC"#,
        )
        .bind(&team_ids)
        .bind(&project_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        for (project_id, permission, is_block_permission, scope, team_id, team_name, label_ids) in
            rows
        {
            let granted_on_their_team = team_id
                .as_deref()
                .is_some_and(|team_id| on_teams.contains(&(project_id.as_str(), team_id)));
            if granted_on_their_team {
                let row = (
                    permission,
                    is_block_permission,
                    scope,
                    team_id,
                    team_name,
                    label_ids,
                );
                rows_by_project.entry(project_id).or_default().push(row);
            }
        }
        Ok(rows_by_project)
    }

    /// `refreshUserGlobalAccessPermission`, then `refreshUserTenantAccessPermission`, which
    /// drops the set of someone who is no longer a member; no set of theirs from before counts.
    async fn rebuild_permissions(&self, user_id: &str, project_id: &str) -> Result<(), DbError> {
        self.take_mark_away(&marks::person(user_id)).await?;
        self.refresh_global_permission(user_id).await?;
        self.refresh_tenant_permission(user_id, project_id, true)
            .await?;
        Ok(())
    }

    /// `AccessTokenService.clearCachedPermissions`: a person's global set and their set in the
    /// project dropped, here and in Valkey, and every server told.
    async fn clear_cached_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<(), DbError> {
        self.global_permissions.forget(&user_id.to_lowercase());
        self.tenant_permissions
            .forget(&member_key(user_id, project_id));
        if let Some(cache) = &self.shared_cache {
            let (mark, global, tenant) = futures::future::join3(
                cache.delete(&marks::person(user_id)),
                cache.delete(&global_key(user_id)),
                cache.delete(&tenant_key(user_id, project_id)),
            )
            .await;
            changed(mark)?;
            changed(global)?;
            changed(tenant)?;
        }
        self.announce(AccessChange::PermissionsChanged {
            user_id: Some(user_id.to_string()),
            project_id: Some(project_id.to_string()),
        })
        .await;
        Ok(())
    }

    /// Drops the permission sets of these people in these projects, here and in Valkey, and has
    /// every server forget its own copies of the projects' sets: what Node does when a team's
    /// permissions or a custom role change (`AccessTokenService.
    /// invalidateUserTenantAccessPermissions`), for each of the team's members (or the role's
    /// holders) and their project. Each set is built again at its person's next request; their
    /// memberships did not change, so neither did the projects they are in. A set Valkey would
    /// not drop is logged, and the others are still dropped.
    pub async fn forget_permissions_in_projects(&self, members: &[(&str, &str)]) {
        let mut seen = HashSet::new();
        let members: Vec<(&str, &str)> = members
            .iter()
            .copied()
            .filter(|(user_id, project_id)| seen.insert(member_key(user_id, project_id)))
            .collect();
        let mut seen_projects = HashSet::new();
        let projects: Vec<&str> = members
            .iter()
            .map(|(_, project_id)| *project_id)
            .filter(|project_id| seen_projects.insert(project_id.to_lowercase()))
            .collect();
        for project_id in &projects {
            self.take_project_mark_away(project_id).await;
        }
        for chunk in members.chunks(INVALIDATION_CHUNK_SIZE) {
            futures::future::join_all(
                chunk
                    .iter()
                    .map(|(user_id, project_id)| self.drop_tenant_permission(user_id, project_id)),
            )
            .await;
        }
        for project_id in projects {
            self.announce_project_permissions(project_id).await;
        }
    }

    /// Has nobody's permission set in this project count any more, here and in Valkey, and has
    /// every server forget its own copies: for a change to a team's permissions or a custom
    /// role, whoever holds them. Each set is built again at its person's next request. A Valkey
    /// that would not take it is logged.
    pub async fn forget_permissions_of_everyone_in(&self, project_id: &str) {
        self.take_project_mark_away(project_id).await;
        self.announce_project_permissions(project_id).await;
    }

    async fn take_project_mark_away(&self, project_id: &str) {
        if let Err(error) = self.take_mark_away(&marks::project(project_id)).await {
            tracing::error!(%error, project_id, "The permission sets kept of a project's people could not be dropped from Valkey; they are served until they run out.");
        }
    }

    async fn announce_project_permissions(&self, project_id: &str) {
        self.announce(AccessChange::PermissionsChanged {
            user_id: None,
            project_id: Some(project_id.to_string()),
        })
        .await;
    }

    /// One person's set in a project, dropped here and in Valkey, where a server of an older
    /// release goes by it alone.
    async fn drop_tenant_permission(&self, user_id: &str, project_id: &str) {
        self.tenant_permissions
            .forget(&member_key(user_id, project_id));
        let Some(cache) = &self.shared_cache else {
            return;
        };
        let key = tenant_key(user_id, project_id);
        if let Err(error) = changed(cache.delete(&key).await) {
            tracing::error!(%error, user_id, project_id, "A person's permission set could not be dropped from Valkey; it is served until it runs out.");
        }
    }

    /// `PermissionsChanged`: a person's sets (in one project, or in all) and their teams; or
    /// every member's set in a project, and their teams there.
    pub(super) fn forget_permissions(&self, user_id: Option<&str>, project_id: Option<&str>) {
        if let Some(user_id) = user_id {
            let user_key = user_id.to_lowercase();
            self.global_permissions.forget(&user_key);
            match project_id {
                Some(project_id) => {
                    let key = member_key(user_id, project_id);
                    self.tenant_permissions.forget(&key);
                    self.team_ids.forget(&key);
                }
                None => {
                    let prefix = format!("{user_key}:");
                    self.tenant_permissions
                        .forget_keys(|key| key.starts_with(&prefix));
                    self.team_ids.forget_keys(|key| key.starts_with(&prefix));
                }
            }
        } else if let Some(project_id) = project_id {
            let suffix = format!(":{}", project_id.to_lowercase());
            self.tenant_permissions
                .forget_keys(|key| key.ends_with(&suffix));
            self.team_ids.forget_keys(|key| key.ends_with(&suffix));
        }
    }
}

#[async_trait]
impl PermissionRefresher for PgAuthResolver {
    async fn refresh_all_permissions(&self, user_id: &str) -> Result<(), DbError> {
        PgAuthResolver::refresh_all_permissions(self, user_id).await
    }

    async fn refresh_permissions_in_project(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<(), DbError> {
        PgAuthResolver::refresh_permissions_in_project(self, user_id, project_id).await
    }

    async fn forget_permissions_in_projects(&self, members: &[(&str, &str)]) {
        PgAuthResolver::forget_permissions_in_projects(self, members).await;
    }

    async fn forget_permissions_of_everyone_in(&self, project_id: &str) {
        PgAuthResolver::forget_permissions_of_everyone_in(self, project_id).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{unreachable, ScriptedCache};
    use super::super::PgAuthSettings;
    use super::*;
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const USER: &str = "a0000000-0000-4000-8000-000000000001";
    const OTHER_USER: &str = "a0000000-0000-4000-8000-000000000002";
    const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";
    const OTHER_PROJECT: &str = "b0000000-0000-4000-8000-000000000002";

    fn kept_set(rows_version: Option<i64>, row: &str) -> String {
        let version = rows_version.map_or(String::new(), |version| {
            format!(r#","permissionRowsVersion":{version}"#)
        });
        format!(
            r#"{{"projectId":{},"permissions":[{row}],"isBlockPermission":false,"_type":"UserTenantAccessPermission"{version}}}"#,
            object_id_json(PROJECT)
        )
    }

    async fn over(valkey: Arc<ScriptedCache>) -> Result<PgAuthResolver, sqlx::Error> {
        Ok(unreachable(PgAuthSettings::default())
            .await?
            .with_shared_cache(valkey))
    }

    /// Keeps `set` in `valkey`, as the person's in the project, under the marks there.
    async fn keep_set(valkey: &ScriptedCache, set: &str) -> Result<(), CacheError> {
        let marks = [marks::person(USER), marks::project(PROJECT)];
        let marks = marks::for_new_sets(valkey, &marks).await?;
        let set = marks::under(set, &[&marks[0], &marks[1]]);
        let key = format!("project-permissions-{USER}:{PROJECT}");
        valkey.set(&key, set, marks::LIFETIME).await
    }

    /// A Valkey that keeps `set` as the person's in the project.
    async fn keeping(set: &str) -> Result<Arc<ScriptedCache>, CacheError> {
        let valkey = Arc::new(ScriptedCache::default());
        keep_set(&valkey, set).await?;
        Ok(valkey)
    }

    #[tokio::test]
    async fn a_valkey_that_does_not_answer_is_answered_as_node_answers_it() -> TestResult {
        let valkey = Arc::new(ScriptedCache::default());
        valkey.fails_reads.store(true, Ordering::SeqCst);
        let resolver = over(valkey).await?;
        assert!(matches!(
            resolver.global_permission(USER).await,
            Err(DbError::Database(message)) if message.contains("refused")
        ));
        Ok(())
    }

    #[tokio::test]
    async fn a_set_kept_from_older_rows_is_dropped_even_when_valkey_will_not_drop_it() -> TestResult
    {
        ou_testkit::trace_everything();
        let key = format!("project-permissions-{USER}:{PROJECT}");
        let older = kept_set(None, "");
        let dropped = keeping(&older).await?;
        let resolver = over(dropped.clone()).await?;
        assert!(resolver
            .cached_tenant_permission(USER, PROJECT)
            .await?
            .is_none());
        assert!(!dropped.has(&key));
        let kept = keeping(&older).await?;
        kept.fails_deletes.store(true, Ordering::SeqCst);
        let resolver = over(kept.clone()).await?;
        assert!(resolver
            .cached_tenant_permission(USER, PROJECT)
            .await?
            .is_none());
        assert!(kept.has(&key), "never served, though still there");
        Ok(())
    }

    #[tokio::test]
    async fn a_kept_set_with_a_row_no_team_gave_is_built_again() -> TestResult {
        let teamless_grant = kept_set(
            Some(PERMISSION_ROWS_VERSION),
            r#"{"permission":"ReadIncident","labelIds":[],"isBlockPermission":false,"_type":"UserPermission"}"#,
        );
        let resolver = over(keeping(&teamless_grant).await?).await?;
        assert!(resolver
            .cached_tenant_permission(USER, PROJECT)
            .await?
            .is_none());
        Ok(())
    }

    #[tokio::test]
    async fn a_set_is_read_here_first_then_from_valkey() -> TestResult {
        let without_valkey = unreachable(PgAuthSettings::default()).await?;
        assert!(without_valkey
            .cached_tenant_permission(USER, PROJECT)
            .await?
            .is_none());
        let valkey = Arc::new(ScriptedCache::default());
        let resolver = over(valkey.clone()).await?;
        assert!(resolver
            .cached_tenant_permission(USER, PROJECT)
            .await?
            .is_none());
        keep_set(&valkey, &kept_set(Some(PERMISSION_ROWS_VERSION), "")).await?;
        let read = resolver.cached_tenant_permission(USER, PROJECT).await?;
        assert!(read.is_some());
        // Kept here thirty seconds: Valkey is not asked again.
        valkey.fails_reads.store(true, Ordering::SeqCst);
        assert_eq!(
            resolver.cached_tenant_permission(USER, PROJECT).await?,
            read
        );
        Ok(())
    }

    /// Who has a set kept here, and who has teams kept: `(global, tenant, teams)`.
    fn kept_here(resolver: &PgAuthResolver) -> (Vec<String>, Vec<String>, Vec<String>) {
        let names = [USER, OTHER_USER];
        let keys = [
            format!("{USER}:{PROJECT}"),
            format!("{USER}:{OTHER_PROJECT}"),
            format!("{OTHER_USER}:{PROJECT}"),
        ];
        let global = names
            .iter()
            .filter(|user| resolver.global_permissions.get(user, 0).is_some())
            .map(|user| user.to_string())
            .collect();
        let tenant = keys
            .iter()
            .filter(|key| resolver.tenant_permissions.get(key, 0).is_some())
            .cloned()
            .collect();
        let teams = keys
            .iter()
            .filter(|key| resolver.team_ids.get(key, 0).is_some())
            .cloned()
            .collect();
        (global, tenant, teams)
    }

    fn keep_everyones(resolver: &PgAuthResolver) {
        for user in [USER, OTHER_USER] {
            resolver.global_permissions.keep(
                resolver.global_permissions.begin(),
                user,
                UserGlobalAccessPermission::default(),
                L1_TTL_MS,
                0,
            );
        }
        for key in [
            format!("{USER}:{PROJECT}"),
            format!("{USER}:{OTHER_PROJECT}"),
            format!("{OTHER_USER}:{PROJECT}"),
        ] {
            resolver.tenant_permissions.keep(
                resolver.tenant_permissions.begin(),
                &key,
                UserTenantAccessPermission::default(),
                L1_TTL_MS,
                0,
            );
            let begun = resolver.team_ids.begin();
            resolver
                .team_ids
                .keep(begun, &key, Vec::new(), TEAM_IDS_TTL_MS, 0);
        }
    }

    #[tokio::test]
    async fn a_change_of_permissions_forgets_what_it_names() -> TestResult {
        let resolver = unreachable(PgAuthSettings::default()).await?;
        let everyone = || {
            (
                vec![USER.to_string(), OTHER_USER.to_string()],
                vec![
                    format!("{USER}:{PROJECT}"),
                    format!("{USER}:{OTHER_PROJECT}"),
                    format!("{OTHER_USER}:{PROJECT}"),
                ],
                vec![
                    format!("{USER}:{PROJECT}"),
                    format!("{USER}:{OTHER_PROJECT}"),
                    format!("{OTHER_USER}:{PROJECT}"),
                ],
            )
        };
        keep_everyones(&resolver);
        resolver.forget_permissions(None, None);
        assert_eq!(kept_here(&resolver), everyone());

        // A person in one project: their projects, their set there and their teams there.
        resolver.forget_permissions(Some(USER), Some(PROJECT));
        let (_, mut tenant, mut teams) = everyone();
        tenant.remove(0);
        teams.remove(0);
        assert_eq!(
            kept_here(&resolver),
            (vec![OTHER_USER.to_string()], tenant, teams)
        );

        // A person everywhere.
        keep_everyones(&resolver);
        resolver.forget_permissions(Some(USER), None);
        let other_users = vec![format!("{OTHER_USER}:{PROJECT}")];
        assert_eq!(
            kept_here(&resolver),
            (
                vec![OTHER_USER.to_string()],
                other_users.clone(),
                other_users
            )
        );

        // Everyone in a project: their sets and their teams there.
        keep_everyones(&resolver);
        resolver.forget_permissions(None, Some(PROJECT));
        let (global, _, _) = everyone();
        let elsewhere = vec![format!("{USER}:{OTHER_PROJECT}")];
        assert_eq!(kept_here(&resolver), (global, elsewhere.clone(), elsewhere));

        // Anything may have changed: nothing is left.
        keep_everyones(&resolver);
        assert!(resolver.apply_access_change(
            r#"{"origin":"another server","change":{"kind":"AllAccessChanged"}}"#
        ));
        assert_eq!(kept_here(&resolver), (Vec::new(), Vec::new(), Vec::new()));
        Ok(())
    }
}
