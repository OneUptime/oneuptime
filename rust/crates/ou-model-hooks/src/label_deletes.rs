//! What deleting a label does to the permissions limited to it (`LabelService`'s
//! `onBeforeDelete`, `PermissionRowsOfDeletedLabels`).
//!
//! A permission of a team, an API key or a custom role may be limited to labels, and one with
//! no labels is limited to none. So a permission every label of which is being deleted is
//! removed before they are: no record carries a deleted label, so what everyone may do stays as
//! it was. One that keeps a label keeps its limit, and is left as it is. A removal that fails
//! refuses the label's delete.

use crate::custom_role_sync::{bump_api_key_permissions_generation, refresh_team_members};
use crate::feed::columns;
use crate::{HookCache, ModelHookDeps};
use async_trait::async_trait;
use ou_db_pg::natural_order::natural_sort_key;
use ou_db_pg::{
    find_table, relation_id, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnDelete, PermissionRefreshRelay, UpdateBy,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use uuid::Uuid;

/// The permissions of one table, and how they name their labels.
struct LimitedPermissions {
    table: &'static str,
    /// Where each permission's labels are, and the column naming the permission there.
    labels: &'static str,
    permission_column: &'static str,
    /// The column naming whose permissions they are: a team's are read again by its members.
    team_column: &'static str,
    /// Which of them are the table's own, and not a custom role's copy: a copy goes with the
    /// role's.
    own: &'static str,
}

const CUSTOM_ROLES: LimitedPermissions = LimitedPermissions {
    table: "CustomRolePermission",
    labels: "CustomRolePermissionLabel",
    permission_column: "customRolePermissionId",
    team_column: "NULL::uuid",
    own: "TRUE",
};

const TEAMS: LimitedPermissions = LimitedPermissions {
    table: "TeamPermission",
    labels: "TeamPermissionLabel",
    permission_column: "teamPermissionId",
    team_column: r#"p."teamId""#,
    own: r#"p."teamCustomRoleId" IS NULL AND p."customRolePermissionId" IS NULL"#,
};

const API_KEYS: LimitedPermissions = LimitedPermissions {
    table: "ApiKeyPermission",
    labels: "ApiKeyPermissionLabel",
    permission_column: "apiKeyPermissionId",
    team_column: "NULL::uuid",
    own: r#"p."apiKeyCustomRoleId" IS NULL AND p."customRolePermissionId" IS NULL"#,
};

/// The permissions removed in one project, and the teams they were of.
#[derive(Debug, Default)]
struct Removed {
    permissions: Vec<Uuid>,
    teams: BTreeSet<Uuid>,
}

impl LimitedPermissions {
    /// The permissions whose every label is among `labels`, by project.
    async fn limited_only_to(
        &self,
        pool: &PgPool,
        labels: &[Uuid],
    ) -> Result<BTreeMap<Uuid, Removed>, DbError> {
        let Self {
            table,
            labels: join,
            permission_column,
            team_column,
            own,
        } = self;
        let sql = format!(
            r#"SELECT p."_id", p."projectId", {team_column}
               FROM "{table}" p
               WHERE p."deletedAt" IS NULL AND {own}
                 AND EXISTS (SELECT 1 FROM "{join}" l
                             WHERE l."{permission_column}" = p."_id" AND l."labelId" = ANY($1))
                 AND NOT EXISTS (SELECT 1 FROM "{join}" l
                                 JOIN "Label" kept ON kept."_id" = l."labelId" AND kept."deletedAt" IS NULL
                                 WHERE l."{permission_column}" = p."_id"
                                   AND NOT (l."labelId" = ANY($1)))"#
        );
        let rows: Vec<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(labels)
            .fetch_all(pool)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        let mut by_project: BTreeMap<Uuid, Removed> = BTreeMap::new();
        for (permission, project, team) in rows {
            let removed = by_project.entry(project).or_default();
            removed.permissions.push(permission);
            removed.teams.extend(team);
        }
        Ok(by_project)
    }

    /// Removes them as OneUptime - the label decides, not whoever deletes it - and answers the
    /// teams each project's were of.
    async fn remove_limited_only_to(
        &self,
        ctx: HookContext<'_>,
        pool: &PgPool,
        labels: &[Uuid],
        run_hooks: bool,
    ) -> Result<BTreeMap<Uuid, BTreeSet<Uuid>>, DbError> {
        let table = find_table(self.table)
            .ok_or_else(|| DbError::Database(format!("No table is named {}.", self.table)))?;
        let mut props = InteractionProps::root();
        props.ignore_hooks = !run_hooks;
        let mut teams = BTreeMap::new();
        for (project, removed) in self.limited_only_to(pool, labels).await? {
            let query = [
                (
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": removed.permissions }),
                ),
                ("projectId".to_string(), json!(project)),
            ];
            let delete_by = DeleteBy::new(query.into_iter().collect(), props.clone());
            ctx.service.delete_by(table, delete_by).await?;
            teams.insert(project, removed.teams);
        }
        Ok(teams)
    }
}

/// The hooks of `Label` that leave what everyone may do as it was when labels are deleted.
#[derive(Clone, Default)]
pub struct LabelDeleteHooks {
    postgres: Option<PgPool>,
    cache: Option<Arc<dyn HookCache>>,
    permissions: PermissionRefreshRelay,
}

impl std::fmt::Debug for LabelDeleteHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LabelDeleteHooks").finish_non_exhaustive()
    }
}

impl LabelDeleteHooks {
    /// The hooks, refreshing who held a removed permission through `deps`.
    pub fn new(deps: &ModelHookDeps) -> Self {
        Self {
            postgres: deps.postgres.clone(),
            cache: deps.cache.clone(),
            permissions: deps.permissions.clone(),
        }
    }

    /// Removes the permissions limited to `labels` alone, and has the people and keys that held
    /// them asked what they may do again.
    async fn remove_permissions_limited_only_to(
        &self,
        ctx: HookContext<'_>,
        labels: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        else {
            return Ok(());
        };
        // A role's permission with its hooks, which remove every team's and key's copy of it.
        CUSTOM_ROLES
            .remove_limited_only_to(ctx, pool, labels, true)
            .await?;
        let teams = TEAMS
            .remove_limited_only_to(ctx, pool, labels, false)
            .await?;
        for (project, teams) in teams {
            let teams: Vec<Uuid> = teams.into_iter().collect();
            refresh_team_members(pool, &self.permissions, project, &teams).await;
        }
        let projects = API_KEYS
            .remove_limited_only_to(ctx, pool, labels, false)
            .await?;
        for project in projects.into_keys() {
            bump_api_key_permissions_generation(self.cache.as_ref(), project).await;
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for LabelDeleteHooks {
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let name = on_create
            .create_by
            .data
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("");
        on_create.create_by.data.insert(
            "nameSortKey".to_string(),
            Value::String(natural_sort_key(name)),
        );
        Ok(())
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(name) = update_by.data.get("name").and_then(Value::as_str) {
            update_by.server_set_columns.insert(
                "nameSortKey".to_string(),
                Value::String(natural_sort_key(name)),
            );
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let labels: Vec<Uuid> = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &columns(&["_id"]))
            .await?
            .iter()
            .filter_map(|label| relation_id::read(label.get("_id")?))
            .filter_map(|id| Uuid::parse_str(&id).ok())
            .collect();
        if !labels.is_empty() {
            self.remove_permissions_limited_only_to(ctx, &labels)
                .await?;
        }
        Ok(OnDelete::new(delete_by))
    }
}
