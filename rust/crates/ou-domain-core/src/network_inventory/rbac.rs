//! Shared per-record RBAC helpers for `network_inventory` routes (`#16545`, `#16547`).
//!
//! Every single-record read/write check and project-wide summary/list filter goes through
//! `PgService` with `enrich_props_for_project`, enforcing label allow/block grants, `Owned`
//! scopes, table-level blocks, tenant scoping, and billing/unpaid gates identically to CRUD.

use crate::shown_image_access::{build_pg_service, enrich_props_for_project, extract_row_uuid};
use crate::state::CoreDomainState;
use crate::DomainError;
use ou_db_pg::metadata::find_table;
use ou_db_pg::table_permission::{
    check_model_permissions, check_table_level_permissions, ModelPermissions,
};
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

const VISIBILITY_PAGE_SIZE: u32 = 1_000;
const VISIBILITY_ID_CHUNK_SIZE: usize = 200;

/// Returns the hook-aware `PgService` attached to `state`, or constructs a `PgService` backed by
/// `pool` with the server's encryption and billing configuration.
pub(crate) fn pg_service_for(state: &CoreDomainState, pool: &PgPool) -> Arc<PgService> {
    state.records.clone().unwrap_or_else(|| {
        Arc::new(build_pg_service(
            pool,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
            state.config.billing_enabled,
        ))
    })
}

/// Enriches `props` with team memberships and pins tenant scoping to `project_id`.
pub(crate) async fn enriched_props(
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
) -> Result<InteractionProps, DomainError> {
    let mut enriched = enrich_props_for_project(pool, props, project_id).await?;
    enriched.tenant_id = Some(project_id.to_string());
    enriched.is_multi_tenant_request = false;
    Ok(enriched)
}

/// Whether `props` holds at least one of `allowed` in `project_id` with NO block row matching
/// any of `allowed` (even a labelled block — Node's `CallerPermission.holdsAnyOf(..., { labelledBlocksRefuse: true })`).
pub(super) fn holds_unblocked_admin_permission(
    props: &InteractionProps,
    project_id: &str,
    allowed: &[&str],
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let Some(tenant) = props.user_tenant_access_permission.get(project_id) else {
        return false;
    };
    let matches_any = |perm: &str| {
        allowed
            .iter()
            .any(|wanted| perm.eq_ignore_ascii_case(wanted))
    };
    if tenant
        .permissions
        .iter()
        .any(|p| p.is_block_permission && matches_any(&p.permission))
    {
        return false;
    }
    tenant
        .permissions
        .iter()
        .any(|p| !p.is_block_permission && matches_any(&p.permission))
}

/// Whether the caller may read record `id` of `table_name` in `project_id` under full
/// per-record RBAC (table permissions, labels, label blocks, `Owned`, tenant, billing).
pub(super) async fn caller_can_read_row(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DomainError> {
    let table = find_table(table_name)
        .ok_or_else(|| DomainError::Internal(format!("No table {table_name} is known.")))?;
    let perms = ModelPermissions::for_table(table);
    check_table_level_permissions(&perms, props, DatabaseRequestType::Read)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(true);
    };
    let enriched = enriched_props(pool, props, project_id).await?;
    let service = pg_service_for(state, pool);
    let mut query = Map::new();
    query.insert("_id".to_string(), json!(id));
    query.insert("projectId".to_string(), json!(project_id));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
        .await?;
    Ok(!found.rows.is_empty())
}

/// Whether the caller may update record `id` of `table_name` in `project_id` under full
/// per-record `Update` RBAC (`PgService::find_one_updatable_by_id`).
///
/// Returns `Ok(true)` if an update by `props` would reach the row, `Ok(false)` if the row is
/// absent or excluded by label/`Owned`/block/tenant scope, and propagates table-level
/// `NotAuthorized` when the caller holds no update permission on the table at all.
pub(super) async fn caller_can_update_row(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DomainError> {
    let table = find_table(table_name)
        .ok_or_else(|| DomainError::Internal(format!("No table {table_name} is known.")))?;
    let perms = ModelPermissions::for_table(table);
    check_model_permissions(&perms, props, DatabaseRequestType::Update)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(true);
    };
    let Ok(row_uuid) = Uuid::parse_str(id.trim()) else {
        return Ok(false);
    };
    let enriched = enriched_props(pool, props, project_id).await?;
    let service = pg_service_for(state, pool);
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));
    match service
        .find_one_updatable_by_id(table, row_uuid, &select, &enriched)
        .await
    {
        Ok(Some(row)) => {
            let row_pid = row
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            Ok(row_pid.is_empty() || row_pid.eq_ignore_ascii_case(project_id))
        }
        Ok(None) => Ok(false),
        Err(DbError::NotAuthorized(msg)) => Err(DomainError::NotAuthorized(msg)),
        Err(other) => Err(DomainError::from(other)),
    }
}

/// Whether the caller may delete record `id` of `table_name` in `project_id` under full
/// per-record `Delete` RBAC (`PgService::find_one_deletable_by_id`).
pub(super) async fn caller_can_delete_row(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DomainError> {
    let table = find_table(table_name)
        .ok_or_else(|| DomainError::Internal(format!("No table {table_name} is known.")))?;
    let perms = ModelPermissions::for_table(table);
    check_model_permissions(&perms, props, DatabaseRequestType::Delete)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(true);
    };
    let Ok(row_uuid) = Uuid::parse_str(id.trim()) else {
        return Ok(false);
    };
    let enriched = enriched_props(pool, props, project_id).await?;
    let service = pg_service_for(state, pool);
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));
    match service
        .find_one_deletable_by_id(table, row_uuid, &select, &enriched)
        .await
    {
        Ok(Some(row)) => {
            let row_pid = row
                .get("projectId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            Ok(row_pid.is_empty() || row_pid.eq_ignore_ascii_case(project_id))
        }
        Ok(None) => Ok(false),
        Err(DbError::NotAuthorized(msg)) => Err(DomainError::NotAuthorized(msg)),
        Err(other) => Err(DomainError::from(other)),
    }
}

/// Refuses a caller who may not read record `id` of `table_name` in `project_id`, returning
/// `NotFound(not_found)` when the row does not exist or is hidden by label/`Owned`/tenant scope.
pub(crate) async fn assert_caller_may_read_row(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
    not_found: &str,
) -> Result<(), DomainError> {
    if caller_can_read_row(state, table_name, id, project_id, props).await? {
        Ok(())
    } else {
        Err(DomainError::NotFound(not_found.to_string()))
    }
}

/// Refuses a caller who may not update record `id` of `table_name` in `project_id`:
/// - Returns `NotFound(not_found)` if the row does not exist or the caller cannot even read it
///   (preventing cross-tenant and cross-label existence oracles).
/// - Returns `NotAuthorized(not_authorized)` if the caller can read the row but cannot update
///   this specific row (label-scoped update grant on another label, label block on update, or
///   `Owned`-scoped update not owning this row).
pub(super) async fn assert_caller_may_update_row(
    state: &CoreDomainState,
    table_name: &str,
    id: &str,
    project_id: &str,
    props: &InteractionProps,
    not_found: &str,
    not_authorized: &str,
) -> Result<(), DomainError> {
    if !caller_can_read_row(state, table_name, id, project_id, props).await? {
        return Err(DomainError::NotFound(not_found.to_string()));
    }
    match caller_can_update_row(state, table_name, id, project_id, props).await {
        Ok(true) => Ok(()),
        Ok(false) | Err(DomainError::NotAuthorized(_)) => {
            Err(DomainError::NotAuthorized(not_authorized.to_string()))
        }
        Err(other) => Err(other),
    }
}

/// Returns the set of record UUIDs in `project_id` of `table_name` that `props` is allowed to
/// read via `PgService::find_by` (enforcing label allow/block grants, `Owned` scopes, and
/// billing gates). Returns `Ok(None)` when no PostgreSQL pool is attached (in-memory tests).
pub(super) async fn visible_ids_for_caller(
    state: &CoreDomainState,
    table_name: &str,
    project_id: &str,
    props: &InteractionProps,
    extra_query: Option<Map<String, Value>>,
    max_rows: usize,
) -> Result<Option<HashSet<Uuid>>, DomainError> {
    let table = find_table(table_name)
        .ok_or_else(|| DomainError::Internal(format!("No table {table_name} is known.")))?;
    let perms = ModelPermissions::for_table(table);
    check_table_level_permissions(&perms, props, DatabaseRequestType::Read)?;
    let Some(pool) = state.store.pg_pool() else {
        return Ok(None);
    };
    let enriched = enriched_props(pool, props, project_id).await?;
    let service = pg_service_for(state, pool);
    let mut base_query = extra_query.unwrap_or_default();
    base_query.insert("projectId".to_string(), json!(project_id));
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));

    let mut visible = HashSet::new();
    let mut skip: u64 = 0;
    while visible.len() < max_rows {
        let remaining = u32::try_from(max_rows - visible.len()).unwrap_or(VISIBILITY_PAGE_SIZE);
        let page_limit = remaining.min(VISIBILITY_PAGE_SIZE);
        let found = service
            .find_by(
                table,
                base_query.clone(),
                Some(&select),
                None,
                skip,
                page_limit,
                &enriched,
                false,
            )
            .await?;
        let fetched = found.rows.len();
        for row in &found.rows {
            if let Some(id) =
                extract_row_uuid(row.get("_id")).and_then(|s| Uuid::parse_str(&s).ok())
            {
                visible.insert(id);
            }
        }
        if u32::try_from(fetched).unwrap_or(0) < page_limit {
            break;
        }
        skip += u64::try_from(fetched).unwrap_or(u64::from(page_limit));
    }
    Ok(Some(visible))
}

/// Like [`visible_ids_for_caller`], but returns an empty set (`Ok(Some(HashSet::new()))`) when
/// the caller is not authorized to read the auxiliary table (matching Node's `readIfPermitted`).
pub(super) async fn visible_ids_if_permitted(
    state: &CoreDomainState,
    table_name: &str,
    project_id: &str,
    props: &InteractionProps,
    extra_query: Option<Map<String, Value>>,
    max_rows: usize,
) -> Result<Option<HashSet<Uuid>>, DomainError> {
    match visible_ids_for_caller(state, table_name, project_id, props, extra_query, max_rows).await
    {
        Ok(ids) => Ok(ids),
        Err(DomainError::NotAuthorized(_)) => Ok(Some(HashSet::new())),
        Err(other) => Err(other),
    }
}

/// Filters `candidate_ids` of `table_name` in `project_id` to only those readable by `props`
/// via `PgService::find_by`. Returns an empty set if the caller is not authorized to read
/// `table_name`.
pub(super) async fn filter_visible_ids_if_permitted(
    state: &CoreDomainState,
    table_name: &str,
    project_id: &str,
    props: &InteractionProps,
    candidate_ids: &[Uuid],
) -> Result<HashSet<Uuid>, DomainError> {
    if candidate_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let Some(table) = find_table(table_name) else {
        return Ok(HashSet::new());
    };
    let perms = ModelPermissions::for_table(table);
    if check_table_level_permissions(&perms, props, DatabaseRequestType::Read).is_err() {
        return Ok(HashSet::new());
    }
    let Some(pool) = state.store.pg_pool() else {
        return Ok(candidate_ids.iter().copied().collect());
    };
    let enriched = enriched_props(pool, props, project_id).await?;
    let service = pg_service_for(state, pool);
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));

    let mut visible = HashSet::new();
    for chunk in candidate_ids.chunks(VISIBILITY_ID_CHUNK_SIZE) {
        let id_strs: Vec<String> = chunk.iter().map(Uuid::to_string).collect();
        let mut query = Map::new();
        query.insert("projectId".to_string(), json!(project_id));
        query.insert(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": id_strs }),
        );
        match service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                u32::try_from(chunk.len()).unwrap_or(200),
                &enriched,
                false,
            )
            .await
        {
            Ok(found) => {
                for row in &found.rows {
                    if let Some(id) =
                        extract_row_uuid(row.get("_id")).and_then(|s| Uuid::parse_str(&s).ok())
                    {
                        visible.insert(id);
                    }
                }
            }
            Err(DbError::NotAuthorized(_)) => return Ok(HashSet::new()),
            Err(other) => return Err(DomainError::from(other)),
        }
    }
    Ok(visible)
}

/// Resolves an `OpenStackCloud` for `props` under per-record `Read` or `Update` RBAC via
/// `PgService`, returning the cloud's name or `NotFound`/`NotAuthorized`.
pub(super) async fn verify_openstack_cloud_for_caller(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    pid: Uuid,
    cid: Uuid,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Result<String, DomainError> {
    let cid_str = cid.to_string();
    match op {
        DatabaseRequestType::Update => {
            assert_caller_may_update_row(
                state,
                "OpenStackCloud",
                &cid_str,
                project_id,
                props,
                "OpenStack Cloud not found.",
                "You do not have permission to edit this OpenStack Cloud.",
            )
            .await?;
        }
        _ => {
            assert_caller_may_read_row(
                state,
                "OpenStackCloud",
                &cid_str,
                project_id,
                props,
                "OpenStack Cloud not found.",
            )
            .await?;
        }
    }
    let name: Option<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackCloud"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::ServiceUnavailable(format!("Could not read OpenStack cloud: {e}")))?;
    name.ok_or_else(|| DomainError::NotFound("OpenStack Cloud not found.".to_string()))
}
