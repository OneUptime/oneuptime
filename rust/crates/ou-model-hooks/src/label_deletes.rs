//! What deleting a label does to the permissions limited to it (`LabelService`'s
//! `onBeforeDelete`, `PermissionRowsOfDeletedLabels`).
//!
//! A permission of a team, an API key or a custom role may be limited to labels, and one with
//! no labels is limited to none. So a permission every label of which is being deleted is
//! removed before they are: no record carries a deleted label, so what everyone may do stays as
//! it was. One that keeps a label keeps its limit, and is left as it is, as is one for what its
//! holder owns, which labels do not limit. A removal that fails refuses the label's delete. One
//! that is limited to the label alone only since then, as it was saved with it or lost its other
//! labels, goes in the delete's own transaction ([`LimitedMeanwhile`]).

use crate::custom_role_sync::{
    bump_api_key_permissions_generation, refresh_team_members, sync_and_refresh,
};
use crate::feed::columns;
use crate::{HookCache, ModelHookDeps};
use async_trait::async_trait;
use ou_db_pg::natural_order::natural_sort_key;
use ou_db_pg::reads_with_delete::ReadsWithDelete;
use ou_db_pg::{
    announce_delete, find_table, relation_id, CarryForward, DbError, DeleteBy, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnDelete, PermissionRefreshRelay, UpdateBy,
};
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgConnection, PgExecutor, PgPool};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use uuid::Uuid;

/// The permissions of one table, and how they name their labels.
struct LimitedPermissions {
    table: &'static str,
    /// Where each permission's labels are, and the column naming the permission there.
    labels: &'static str,
    permission_column: &'static str,
    /// The column naming whose permissions they are: a team, an API key or a custom role.
    holder_column: &'static str,
    /// Which of them their labels limit: not one for what its holder owns, whatever it names.
    limited: &'static str,
    /// Which of them are the table's own, and not a custom role's copy: a copy goes with the
    /// role's.
    own: &'static str,
}

const CUSTOM_ROLES: LimitedPermissions = LimitedPermissions {
    table: "CustomRolePermission",
    labels: "CustomRolePermissionLabel",
    permission_column: "customRolePermissionId",
    holder_column: "customRoleId",
    limited: r#"p."scope" IS DISTINCT FROM 'Owned'"#,
    own: "TRUE",
};

const TEAMS: LimitedPermissions = LimitedPermissions {
    table: "TeamPermission",
    labels: "TeamPermissionLabel",
    permission_column: "teamPermissionId",
    holder_column: "teamId",
    limited: r#"p."scope" IS DISTINCT FROM 'Owned'"#,
    own: r#"p."teamCustomRoleId" IS NULL AND p."customRolePermissionId" IS NULL"#,
};

const API_KEYS: LimitedPermissions = LimitedPermissions {
    table: "ApiKeyPermission",
    labels: "ApiKeyPermissionLabel",
    permission_column: "apiKeyPermissionId",
    holder_column: "apiKeyId",
    limited: "TRUE",
    own: r#"p."apiKeyCustomRoleId" IS NULL AND p."customRolePermissionId" IS NULL"#,
};

/// The permissions removed in one project, and whose they were.
#[derive(Debug, Default)]
struct Removed {
    permissions: Vec<Uuid>,
    holders: BTreeSet<Uuid>,
}

/// An error of the database's, with its words.
fn database_error(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

impl LimitedPermissions {
    /// The permissions whose every label is among `labels`, by project: those `which` says.
    async fn limited_only_to(
        &self,
        database: impl PgExecutor<'_>,
        labels: &[Uuid],
        which: &str,
    ) -> Result<BTreeMap<Uuid, Removed>, DbError> {
        let Self {
            table,
            labels: join,
            permission_column,
            holder_column,
            limited,
            ..
        } = self;
        let sql = format!(
            r#"SELECT p."_id", p."projectId", p."{holder_column}"
               FROM "{table}" p
               WHERE p."deletedAt" IS NULL AND {limited} AND {which}
                 AND EXISTS (SELECT 1 FROM "{join}" l
                             WHERE l."{permission_column}" = p."_id" AND l."labelId" = ANY($1))
                 AND NOT EXISTS (SELECT 1 FROM "{join}" l
                                 JOIN "Label" kept ON kept."_id" = l."labelId" AND kept."deletedAt" IS NULL
                                 WHERE l."{permission_column}" = p."_id"
                                   AND NOT (l."labelId" = ANY($1)))"#
        );
        let rows: Vec<(Uuid, Uuid, Option<Uuid>)> = sqlx::query_as(AssertSqlSafe(sql))
            .bind(labels)
            .fetch_all(database)
            .await
            .map_err(database_error)?;
        let mut by_project: BTreeMap<Uuid, Removed> = BTreeMap::new();
        for (permission, project, holder) in rows {
            let removed = by_project.entry(project).or_default();
            removed.permissions.push(permission);
            removed.holders.extend(holder);
        }
        Ok(by_project)
    }

    /// Keeps the permissions that name one of `labels`, and the labels of each, from every other
    /// change until the transaction of `connection` ends. Always in one order, so that no two
    /// deletes wait for each other in a circle.
    async fn hold(&self, connection: &mut PgConnection, labels: &[Uuid]) -> Result<(), DbError> {
        let Self {
            table,
            labels: join,
            permission_column,
            ..
        } = self;
        let sql = format!(
            r#"SELECT 1 FROM "{table}" p
               WHERE EXISTS (SELECT 1 FROM "{join}" l
                             WHERE l."{permission_column}" = p."_id" AND l."labelId" = ANY($1))
               ORDER BY p."_id" FOR UPDATE OF p"#
        );
        sqlx::query(AssertSqlSafe(sql))
            .bind(labels)
            .execute(connection)
            .await
            .map_err(database_error)?;
        Ok(())
    }

    /// Deletes the permissions limited to `labels` alone on `connection`, in the transaction that
    /// deletes the labels: a custom role's copies among them.
    async fn delete_limited_only_to(
        &self,
        connection: &mut PgConnection,
        labels: &[Uuid],
    ) -> Result<BTreeMap<Uuid, Removed>, DbError> {
        let found = self
            .limited_only_to(&mut *connection, labels, "TRUE")
            .await?;
        let permissions: Vec<Uuid> = found
            .values()
            .flat_map(|removed| removed.permissions.iter().copied())
            .collect();
        if !permissions.is_empty() {
            let sql = format!(r#"DELETE FROM "{}" WHERE "_id" = ANY($1)"#, self.table);
            sqlx::query(AssertSqlSafe(sql))
                .bind(permissions)
                .execute(connection)
                .await
                .map_err(database_error)?;
        }
        Ok(found)
    }

    /// Removes them as OneUptime - the label decides, not whoever deletes it - and answers whose
    /// each project's were.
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
        let mut holders = BTreeMap::new();
        for (project, removed) in self.limited_only_to(pool, labels, self.own).await? {
            let query = [
                (
                    "_id".to_string(),
                    json!({ "_type": "Includes", "value": removed.permissions }),
                ),
                ("projectId".to_string(), json!(project)),
            ];
            let delete_by = DeleteBy::new(query.into_iter().collect(), props.clone());
            ctx.service.delete_by(table, delete_by).await?;
            holders.insert(project, removed.holders);
        }
        Ok(holders)
    }
}

/// The permissions that go in the transaction that deletes the labels, as they are limited to
/// those alone since the hook looked: somebody saved one with them, or took its other labels off
/// it, or those were deleted at the same moment. A label goes from the permissions that name it,
/// and one left without any would be for the whole project.
#[derive(Debug)]
struct LimitedMeanwhile {
    labels: Vec<Uuid>,
    gone: Mutex<Gone>,
}

/// What [`LimitedMeanwhile`] deleted, by project.
#[derive(Debug, Default)]
struct Gone {
    of_teams: BTreeMap<Uuid, Removed>,
    of_api_keys: BTreeMap<Uuid, Removed>,
    of_custom_roles: BTreeMap<Uuid, Removed>,
}

impl LimitedMeanwhile {
    /// [`LimitedPermissions::hold`], of every kind. A role's permissions come before their copies,
    /// as whoever changes or copies them has them in that order.
    async fn hold_permissions(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        for permissions in [CUSTOM_ROLES, TEAMS, API_KEYS] {
            permissions.hold(connection, &self.labels).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl ReadsWithDelete for LimitedMeanwhile {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        // Whoever changes a permission has the permission first and its labels next, and so has
        // this: it waits for them before it has a label that they still need.
        self.hold_permissions(connection).await?;
        // Whoever is saving a new one with one of the labels holds that label: this waits for
        // them, and nobody saves another one after it. In one order, as the permissions are.
        sqlx::query(r#"SELECT 1 FROM "Label" WHERE "_id" = ANY($1) ORDER BY "_id" FOR UPDATE"#)
            .bind(&self.labels)
            .execute(&mut *connection)
            .await
            .map_err(database_error)?;
        // Those that were saved with one until then. No label of any of them goes from here on:
        // the delete of another one waits until this one is through, and then finds what it left.
        self.hold_permissions(connection).await?;
        // Looked for only now, by statements of their own: they see what everybody waited for has
        // left. A role's copies before its own, which would take them along unseen.
        let labels = &self.labels;
        let gone = Gone {
            of_teams: TEAMS.delete_limited_only_to(connection, labels).await?,
            of_api_keys: API_KEYS.delete_limited_only_to(connection, labels).await?,
            of_custom_roles: CUSTOM_ROLES
                .delete_limited_only_to(connection, labels)
                .await?,
        };
        *self.gone.lock().unwrap_or_else(PoisonError::into_inner) = gone;
        Ok(())
    }

    async fn after(&self, _connection: &mut PgConnection) -> Result<(), DbError> {
        Ok(())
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

    /// Where the permissions are.
    fn pool<'a>(&'a self, ctx: &'a HookContext<'_>) -> Option<&'a PgPool> {
        self.postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
    }

    /// Removes the permissions limited to `labels` alone, and has the people and keys that held
    /// them asked what they may do again.
    async fn remove_permissions_limited_only_to(
        &self,
        ctx: HookContext<'_>,
        labels: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(pool) = self.pool(&ctx) else {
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

    /// Tells of the permissions that went with the labels, and has the people and keys that held
    /// them asked what they may do again.
    async fn tell_of_those_limited_meanwhile(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
    ) -> Result<(), DbError> {
        let limited = on_delete.carry_forward.take::<Arc<LimitedMeanwhile>>();
        let (Some(limited), Some(pool)) = (limited, self.pool(&ctx)) else {
            return Ok(());
        };
        let gone =
            std::mem::take(&mut *limited.gone.lock().unwrap_or_else(PoisonError::into_inner));
        for (project, removed) in gone.of_teams {
            announce_delete(TEAMS.table, &removed.permissions, project).await;
            let teams: Vec<Uuid> = removed.holders.into_iter().collect();
            refresh_team_members(pool, &self.permissions, project, &teams).await;
        }
        for (project, removed) in gone.of_api_keys {
            announce_delete(API_KEYS.table, &removed.permissions, project).await;
            bump_api_key_permissions_generation(self.cache.as_ref(), project).await;
        }
        for (project, removed) in gone.of_custom_roles {
            announce_delete(CUSTOM_ROLES.table, &removed.permissions, project).await;
            for role in removed.holders {
                let cache = self.cache.as_ref();
                sync_and_refresh(pool, cache, &self.permissions, project, role).await?;
            }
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
        if labels.is_empty() {
            return Ok(OnDelete::new(delete_by));
        }
        self.remove_permissions_limited_only_to(ctx, &labels)
            .await?;
        let limited = Arc::new(LimitedMeanwhile {
            labels,
            gone: Mutex::default(),
        });
        delete_by.reads.push(limited.clone());
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(limited),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.tell_of_those_limited_meanwhile(ctx, on_delete).await
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.tell_of_those_limited_meanwhile(ctx, on_delete).await
    }
}
