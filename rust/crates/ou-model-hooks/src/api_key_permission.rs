//! Hooks for `ApiKeyPermission` (Node's `ApiKeyPermissionService`): what a project's API key
//! may be given, by whom, and every server serving the key's new permissions at once.
//!
//! - Only what the API key's permission picker offers, allow or block, by everyone but
//!   OneUptime's own writes (`assertApiKeyMayBeGiven`, [`tenant_permission_problem`]).
//! - The key and the project are read together: an id from another project names no key
//!   (`normalizeReferencesForCreate`, `assertApiKeyBelongsToProject`), and the scalar ids a
//!   create validated are the ones written.
//! - The grant ceiling ([`assert_can_grant_api_key_permission`]): the giver holds the permission
//!   themselves over every label they give it for, or Project Owner over the whole project, and
//!   no block of theirs takes a part of it;
//!   lifting a block - changing it or deleting it - is giving what it blocks.
//! - A copy of a custom role's permission is the role's: never changed or deleted on its own
//!   (`assertNoRoleCopies`).
//! - A permission once per key and kind, and labels on one kind only (allow or block).
//! - Once written, the generation of the project's cached key permissions is bumped
//!   (`forgetPermissionsOfProjects`), so every server stops serving what it read of the key's
//!   permissions before.

use crate::cache_generations::{bump_cache_generations, DEFAULT_GENERATION_TTL};
use crate::custom_role_sync::API_KEY_PERMISSIONS_GENERATION_NAMESPACE;
use crate::deps::HookCache;
use crate::service_references::distinct_projects;
use async_trait::async_trait;
use ou_db_pg::grant_ceiling::{
    api_key_role_copy_change_refused_message, assert_can_grant_api_key_permission,
    tenant_permission_problem, PermissionHolder,
};
use ou_db_pg::{
    find_table, relation_id, weighed_permissions, CarryForward, CreateBy, DbError, DeleteBy,
    HookContext, InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A second row of the same permission and kind on one key (Node's `ValueTakenException`).
pub const PERMISSION_ALREADY_ASSIGNED_MESSAGE: &str =
    "This permission is already assigned to this API Key";

/// A permission row for a key of another project, or one that names no key.
pub const INVALID_API_KEY_FOR_PROJECT_MESSAGE: &str = "Invalid API Key ID for this project";

const API_KEY_REFERENCE_KEYS: &[&str] = &["apiKeyId", "apiKey"];
const PROJECT_REFERENCE_KEYS: &[&str] = &["projectId", "project"];

/// Advisory-locked transactional uniqueness check for `(apiKeyId, permission)` on
/// `ApiKeyPermission` (#21704).
#[derive(Debug)]
struct UniqueApiKeyPermissionLimit {
    api_key_id: Uuid,
    project_id: Uuid,
    permission: String,
    is_block: bool,
    has_labels: bool,
    lock_key: String,
}

impl UniqueApiKeyPermissionLimit {
    fn new(
        api_key_id: Uuid,
        project_id: Uuid,
        permission: String,
        is_block: bool,
        has_labels: bool,
    ) -> Self {
        let lock_key = format!("api-key-permission:{api_key_id}:{permission}");
        Self {
            api_key_id,
            project_id,
            permission,
            is_block,
            has_labels,
            lock_key,
        }
    }
}

#[async_trait]
impl ou_db_pg::hooks::create_limit::CreateLimit for UniqueApiKeyPermissionLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut sqlx::PgConnection) -> Result<(), DbError> {
        let same: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1 FROM "ApiKeyPermission"
               WHERE "apiKeyId" = $1
                 AND "projectId" = $2
                 AND "permission" = $3
                 AND COALESCE("isBlockPermission", false) = $4
                 AND "apiKeyCustomRoleId" IS NULL
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(self.api_key_id)
        .bind(self.project_id)
        .bind(&self.permission)
        .bind(self.is_block)
        .fetch_optional(&mut *connection)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        if same.is_some() {
            return Err(already_assigned());
        }
        if self.has_labels {
            let other_has_labels: Option<i32> = sqlx::query_scalar(
                r#"SELECT 1 FROM "ApiKeyPermission" akp
                   WHERE akp."apiKeyId" = $1
                     AND akp."projectId" = $2
                     AND akp."permission" = $3
                     AND COALESCE(akp."isBlockPermission", false) = $4
                     AND akp."apiKeyCustomRoleId" IS NULL
                     AND akp."deletedAt" IS NULL
                     AND EXISTS (
                         SELECT 1 FROM "ApiKeyPermissionLabel" akpl
                         WHERE akpl."apiKeyPermissionId" = akp."_id"
                     )
                   LIMIT 1"#,
            )
            .bind(self.api_key_id)
            .bind(self.project_id)
            .bind(&self.permission)
            .bind(!self.is_block)
            .fetch_optional(connection)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            if other_has_labels.is_some() {
                let kind = if !self.is_block { "block" } else { "allow" };
                return Err(DbError::BadData(format!(
                    "Restriction labels are already assigned to this permission in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} permission"
                )));
            }
        }
        Ok(())
    }
}

/// Model hooks for `ApiKeyPermission`.
#[derive(Clone, Default)]
pub struct ApiKeyPermissionHooks {
    cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for ApiKeyPermissionHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKeyPermissionHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

/// The projects whose keys' cached permissions go once a change is written.
struct ProjectsToForget(Vec<String>);

impl ApiKeyPermissionHooks {
    /// The hooks, bumping the generations of cached key permissions in `cache` (Valkey, read
    /// by every server's `PgAuthResolver`).
    pub fn new(cache: Option<Arc<dyn HookCache>>) -> Self {
        Self { cache }
    }

    /// Node's `forgetPermissionsOfProjects`: a new generation of these projects' cached key
    /// permissions, here and on every other server. Never fails a write that is in.
    async fn forget_permissions_of_projects(&self, project_ids: &[String]) {
        let Some(cache) = self.cache.as_deref() else {
            return;
        };
        bump_cache_generations(
            cache,
            API_KEY_PERMISSIONS_GENERATION_NAMESPACE,
            project_ids.iter().map(|id| id.trim().to_ascii_lowercase()),
            DEFAULT_GENERATION_TTL,
        )
        .await;
    }
}

fn object(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    row.get(column)
        .and_then(relation_id::read)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn same_id(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

/// The ids of the labels a write sends (Node's `getLabelIds`): every label names one.
fn label_ids_of(labels: &Value) -> Result<Vec<String>, DbError> {
    labels
        .as_array()
        .into_iter()
        .flatten()
        .map(|label| {
            relation_id::read(label)
                .map(|id| id.trim().to_ascii_lowercase())
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    DbError::BadData("Every API key permission label must have an ID".to_string())
                })
        })
        .collect()
}

/// The labels of a stored row, as a relation read returns them.
fn stored_label_ids(row: &PgRow) -> Vec<String> {
    row.get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .map(|id| id.trim().to_ascii_lowercase())
        .collect()
}

fn is_block(row: &PgRow) -> bool {
    row.get("isBlockPermission").and_then(Value::as_bool) == Some(true)
}

/// A key is given only what the permission picker offers (Node's `assertApiKeyMayBeGiven`),
/// allow or block, by everyone but OneUptime's own writes.
fn assert_api_key_may_be_given(
    permission: &Value,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    match tenant_permission_problem(permission, PermissionHolder::ApiKey) {
        Some(problem) => Err(DbError::BadData(problem)),
        None => Ok(()),
    }
}

/// A key's copy of a custom role's permission is the role's (Node's `assertNoRoleCopies`):
/// changed and removed through the role, or by taking the role from the key, never on its
/// own. Only OneUptime's own writes touch one.
fn assert_no_role_copies(rows: &[PgRow], props: &InteractionProps) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    let copy = rows.iter().find(|row| {
        text(row, "apiKeyCustomRoleId").is_some() || text(row, "customRoleId").is_some()
    });
    match copy {
        Some(copy) => {
            let role_name = copy
                .get("customRole")
                .and_then(|role| role.get("name"))
                .and_then(Value::as_str);
            let permission = copy
                .get("permission")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Err(DbError::BadData(api_key_role_copy_change_refused_message(
                role_name, permission,
            )))
        }
        None => Ok(()),
    }
}

fn already_assigned() -> DbError {
    DbError::ValueTaken {
        message: PERMISSION_ALREADY_ASSIGNED_MESSAGE.to_string(),
        key_columns: vec!["permission".to_string()],
        constraint: None,
        field: Some("permission".to_string()),
        taken_by: None,
    }
}

fn permission_table() -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table("ApiKeyPermission").ok_or_else(|| {
        DbError::Database("The ApiKeyPermission table is not in the schema.".to_string())
    })
}

/// The rows of the key's own permissions - not its custom roles' copies - that `query` names,
/// read as OneUptime.
async fn own_rows(
    ctx: &HookContext<'_>,
    mut query: Map<String, Value>,
    select: Value,
    limit: u32,
) -> Result<Vec<PgRow>, DbError> {
    query.insert(
        "apiKeyCustomRoleId".to_string(),
        json!({ "_type": "IsNull" }),
    );
    Ok(ctx
        .service
        .find_by(
            permission_table()?,
            query,
            Some(&object(select)),
            None,
            0,
            limit,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows)
}

/// The key and the project, read together (Node's `assertApiKeyBelongsToProject`): the
/// database's foreign key proves the key exists, not that it is this project's.
async fn assert_api_key_belongs_to_project(
    ctx: &HookContext<'_>,
    api_key_id: &str,
    project_id: &str,
) -> Result<(), DbError> {
    let (Ok(api_key_id), Ok(project_id)) =
        (Uuid::parse_str(api_key_id), Uuid::parse_str(project_id))
    else {
        return Err(DbError::BadData(
            INVALID_API_KEY_FOR_PROJECT_MESSAGE.to_string(),
        ));
    };
    let keys = find_table("ApiKey")
        .ok_or_else(|| DbError::Database("The ApiKey table is not in the schema.".to_string()))?;
    let found = ctx
        .service
        .find_by(
            keys,
            object(json!({ "_id": api_key_id.to_string(), "projectId": project_id.to_string() })),
            Some(&object(json!({ "_id": true }))),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    if found.rows.is_empty() {
        return Err(DbError::BadData(
            INVALID_API_KEY_FOR_PROJECT_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// The block-or-allow word of a refusal of labels on both kinds.
fn kind_word(row: &PgRow) -> &'static str {
    if is_block(row) {
        "block"
    } else {
        "allow"
    }
}

#[async_trait]
impl ModelHooks for ApiKeyPermissionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let permission_value = create_by
            .data
            .get("permission")
            .cloned()
            .unwrap_or(Value::Null);
        // None at all, as JavaScript reads "none": refused to everyone.
        let is_none = match &permission_value {
            Value::Null | Value::Bool(false) => true,
            Value::String(permission) => permission.is_empty(),
            Value::Number(number) => number.as_f64() == Some(0.0),
            Value::Bool(true) | Value::Array(_) | Value::Object(_) => false,
        };
        if is_none {
            return Err(DbError::BadData(
                "Permission is required to create permission".to_string(),
            ));
        }
        // Refused before anything is read: whatever the key, it may not hold it.
        assert_api_key_may_be_given(&permission_value, &create_by.props)?;
        let permission = permission_value.as_str().unwrap_or_default().to_string();

        // The request's project is authoritative; both spellings of each reference are read,
        // and only the validated scalar ids are written.
        let request_project = create_by.props.normalized_tenant_id();
        let data_project =
            relation_id::read_consistent(&create_by.data, PROJECT_REFERENCE_KEYS, "Project")?;
        let api_key_id =
            relation_id::read_consistent(&create_by.data, API_KEY_REFERENCE_KEYS, "API Key")?
                .ok_or_else(|| {
                    DbError::BadData("API Key ID is required to create permission".to_string())
                })?;
        let project_id = request_project
            .clone()
            .or_else(|| data_project.clone())
            .ok_or_else(|| {
                DbError::BadData("Project Id is required to create permission".to_string())
            })?;
        if let (Some(request), Some(data)) = (&request_project, &data_project) {
            if !same_id(request, data) {
                return Err(DbError::BadData(
                    INVALID_API_KEY_FOR_PROJECT_MESSAGE.to_string(),
                ));
            }
        }
        relation_id::stamp(
            &mut create_by.data,
            API_KEY_REFERENCE_KEYS,
            Some(&api_key_id),
        );
        relation_id::stamp(
            &mut create_by.data,
            PROJECT_REFERENCE_KEYS,
            Some(&project_id),
        );

        assert_api_key_belongs_to_project(&ctx, &api_key_id, &project_id).await?;
        let labels = match create_by.data.get("labels") {
            Some(labels) => label_ids_of(labels)?,
            None => Vec::new(),
        };
        assert_can_grant_api_key_permission(&create_by.props, &project_id, &permission, &labels)?;

        let is_block_permission = create_by
            .data
            .get("isBlockPermission")
            .and_then(Value::as_bool)
            == Some(true);
        // Only the key's own rows count: a copy of a custom role's permission is the role's,
        // and the key may hold the same permission of its own beside it.
        let same = own_rows(
            &ctx,
            object(json!({
                "apiKeyId": api_key_id, "projectId": project_id,
                "permission": permission, "isBlockPermission": is_block_permission,
            })),
            json!({ "_id": true }),
            1,
        )
        .await?;
        if !same.is_empty() {
            return Err(already_assigned());
        }
        if !labels.is_empty() {
            let other_kind = own_rows(
                &ctx,
                object(json!({
                    "apiKeyId": api_key_id, "projectId": project_id,
                    "permission": permission, "isBlockPermission": !is_block_permission,
                })),
                json!({ "_id": true, "isBlockPermission": true, "labels": { "_id": true } }),
                1,
            )
            .await?;
            if let Some(other) = other_kind.first() {
                if !stored_label_ids(other).is_empty() {
                    let kind = kind_word(other);
                    return Err(DbError::BadData(format!(
                        "Restriction labels are already assigned to this permission in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} permission"
                    )));
                }
            }
        }
        if let (Ok(api_key_uuid), Ok(project_uuid)) = (
            Uuid::parse_str(api_key_id.trim()),
            Uuid::parse_str(project_id.trim()),
        ) {
            create_by
                .limits
                .push(Arc::new(UniqueApiKeyPermissionLimit::new(
                    api_key_uuid,
                    project_uuid,
                    permission,
                    is_block_permission,
                    !labels.is_empty(),
                )));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) = text(&created, "projectId") {
            self.forget_permissions_of_projects(&[project_id]).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // The rows the update writes, the update held to them - their labels read whole, so a
        // label filter cannot hide part of a saved block's scope.
        let select = object(json!({
            "_id": true, "labels": { "_id": true }, "isBlockPermission": true,
            "projectId": true, "apiKeyId": true, "permission": true,
            "apiKeyCustomRoleId": true, "customRoleId": true, "customRole": { "name": true },
        }));
        let existing = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let props = update_by.props.clone();
        assert_no_role_copies(&existing, &props)?;

        let updated_permission: Option<String> = match update_by.data.get("permission") {
            None => None,
            Some(Value::String(permission)) => Some(permission.clone()),
            Some(_) => {
                return Err(DbError::BadData("Invalid API Key permission".to_string()));
            }
        };
        let updated_labels: Option<Vec<String>> = match update_by.data.get("labels") {
            None => None,
            Some(Value::Null) => Some(Vec::new()),
            Some(labels @ Value::Array(_)) => Some(label_ids_of(labels)?),
            Some(_) => {
                return Err(DbError::BadData(
                    "Invalid API Key permission labels".to_string(),
                ));
            }
        };
        let updated_is_block: Option<bool> = match update_by.data.get("isBlockPermission") {
            None => None,
            Some(Value::Bool(is_block)) => Some(*is_block),
            Some(_) => {
                return Err(DbError::BadData(
                    "Invalid API Key block permission value".to_string(),
                ));
            }
        };

        for row in &existing {
            let project_id = text(row, "projectId");
            let api_key_id = text(row, "apiKeyId");
            // What the row holds once the change is written, whatever it changes.
            let permission = updated_permission.clone().or_else(|| {
                row.get("permission")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            });
            assert_api_key_may_be_given(
                &permission.clone().map_or(Value::Null, Value::String),
                &props,
            )?;
            let (Some(project_id), Some(api_key_id), Some(permission)) = (
                project_id,
                api_key_id,
                permission.filter(|permission| !permission.is_empty()),
            ) else {
                return Err(DbError::BadData("Invalid API Key permission".to_string()));
            };
            if let Some(tenant) = props.normalized_tenant_id() {
                if !same_id(&tenant, &project_id) {
                    return Err(DbError::BadData(
                        INVALID_API_KEY_FOR_PROJECT_MESSAGE.to_string(),
                    ));
                }
            }
            assert_api_key_belongs_to_project(&ctx, &api_key_id, &project_id).await?;
            // Changing a block's permission or labels can restore its old scope.
            let stored_labels = stored_label_ids(row);
            if is_block(row) {
                let stored_permission = row
                    .get("permission")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                assert_can_grant_api_key_permission(
                    &props,
                    &project_id,
                    stored_permission,
                    &stored_labels,
                )?;
            }
            let labels = updated_labels.clone().unwrap_or(stored_labels);
            assert_can_grant_api_key_permission(&props, &project_id, &permission, &labels)?;

            if updated_permission.is_some() || updated_is_block.is_some() {
                let mut query = object(json!({
                    "apiKeyId": api_key_id, "projectId": project_id, "permission": permission,
                    "isBlockPermission": updated_is_block.unwrap_or_else(|| is_block(row)),
                }));
                if let Some(id) = text(row, "_id") {
                    query.insert(
                        "_id".to_string(),
                        json!({ "_type": "NotEqual", "value": id }),
                    );
                }
                if !own_rows(&ctx, query, json!({ "_id": true }), 1)
                    .await?
                    .is_empty()
                {
                    return Err(already_assigned());
                }
            }
        }

        if updated_labels
            .as_ref()
            .is_some_and(|labels| !labels.is_empty())
        {
            for row in &existing {
                let (Some(api_key_id), Some(project_id)) =
                    (text(row, "apiKeyId"), text(row, "projectId"))
                else {
                    continue;
                };
                let stored_permission = row
                    .get("permission")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let other_kind = own_rows(
                    &ctx,
                    object(json!({
                        "apiKeyId": api_key_id, "projectId": project_id,
                        "permission": stored_permission, "isBlockPermission": !is_block(row),
                    })),
                    json!({
                        "_id": true, "isBlockPermission": true, "labels": { "_id": true },
                        "permission": true,
                    }),
                    1,
                )
                .await?;
                if let Some(other) = other_kind.first() {
                    if !stored_label_ids(other).is_empty() {
                        let kind = kind_word(other);
                        let named = other
                            .get("permission")
                            .and_then(Value::as_str)
                            .unwrap_or(stored_permission);
                        return Err(DbError::BadData(format!(
                            "Restriction labels are already assigned to {named} in the {kind} permission list. To assign restriction labels to this permission, remove the restriction labels from the {kind} list."
                        )));
                    }
                }
            }
        }

        weighed_permissions::hold_update(ctx.table, &existing, &mut update_by);
        let projects = distinct_projects(&existing);
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(ProjectsToForget(projects)),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(ProjectsToForget(projects)) = on_update.carry_forward.take::<ProjectsToForget>()
        {
            self.forget_permissions_of_projects(&projects).await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let props = delete_by.props.clone();
        let select = object(json!({
            "_id": true, "projectId": true, "permission": true, "labels": { "_id": true },
            "isBlockPermission": true, "apiKeyCustomRoleId": true, "customRoleId": true,
            "customRole": { "name": true },
        }));
        let projects = if props.is_root || props.is_master_admin {
            // OneUptime's own deletes and a master admin's are not held to the rows: the rows
            // are read only to know whose cached permissions go.
            let found = ctx
                .service
                .find_by(
                    ctx.table,
                    delete_by.query.clone(),
                    Some(&object(json!({ "_id": true, "projectId": true }))),
                    None,
                    0,
                    ou_wire::LIMIT_MAX,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            distinct_projects(&found.rows)
        } else {
            // The rows the delete removes - the ones the caller may delete - and the delete
            // held to them. A relation filter may select a row, but does not trim its saved
            // labels: those are read by the rows' ids alone.
            let rows = ctx
                .service
                .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
                .await?;
            assert_no_role_copies(&rows, &props)?;
            for row in rows.iter().filter(|row| is_block(row)) {
                // Revoking an allow cannot widen access. Removing a block can expose an allow,
                // so it takes authority over the whole block.
                let (Some(project_id), Some(permission)) = (
                    text(row, "projectId"),
                    row.get("permission")
                        .and_then(Value::as_str)
                        .filter(|permission| !permission.is_empty()),
                ) else {
                    return Err(DbError::BadData("Invalid API Key permission".to_string()));
                };
                if !props
                    .normalized_tenant_id()
                    .is_some_and(|tenant| same_id(&tenant, &project_id))
                {
                    return Err(DbError::BadData(
                        INVALID_API_KEY_FOR_PROJECT_MESSAGE.to_string(),
                    ));
                }
                assert_can_grant_api_key_permission(
                    &props,
                    &project_id,
                    permission,
                    &stored_label_ids(row),
                )?;
            }
            weighed_permissions::hold_delete(ctx.table, &rows, &mut delete_by);
            distinct_projects(&rows)
        };
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(ProjectsToForget(projects)),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        // The rows' projects, and the request's own when it names one.
        let mut projects = on_delete
            .carry_forward
            .take::<ProjectsToForget>()
            .map(|ProjectsToForget(projects)| projects)
            .unwrap_or_default();
        projects.extend(on_delete.delete_by.props.normalized_tenant_id());
        self.forget_permissions_of_projects(&projects).await;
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
