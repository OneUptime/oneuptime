//! Whether a person may change one data store's paperwork (Node's
//! `Server/Utils/DataSecurity/StoreChangeAccess.ts`, #10375, at `9d77202ce4e`).
//!
//! A store's record of processing, its OneUptime AI drafts and its impact assessment are columns
//! of the store, written as OneUptime once a route has decided the caller may. That decision is
//! about this store: whether the caller may update it, by its own row - its labels, its owners,
//! the blocks on them - as an update of it through the API would decide
//! (`findOneUpdatableById`). Holding a store-editing permission somewhere in the project is not
//! enough: a grant limited to the "staging" label does not reach a store labelled "production".

use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService, UpdateBy};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// `STORE_RECORD_CHANGE_REFUSED_MESSAGE`.
pub const STORE_RECORD_CHANGE_REFUSED_MESSAGE: &str = "You may read this store's record of processing, but not change it. Ask a Project Owner or Project Admin for a role that may edit this data store.";

/// What an update of a store would be refused with (`isRefusal`): the table, the labels, a
/// read-only key, the plan.
fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_) | DbError::PaymentRequired(_)
    )
}

fn data_store_table() -> Result<&'static ou_schema_ir::PgTableDescriptor, DbError> {
    find_table("DataStore")
        .ok_or_else(|| DbError::Database("DataStore is not in the schema.".to_string()))
}

fn id_only() -> Map<String, Value> {
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    select
}

/// `mayChange`: whether the caller may update the store, by its own row.
pub async fn may_change(
    service: &PgService,
    data_store_id: Uuid,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    if props.is_root {
        return Ok(true);
    }
    match service
        .find_one_updatable_by_id(data_store_table()?, data_store_id, &id_only(), props)
        .await
    {
        Ok(row) => Ok(row.is_some()),
        // A caller who may not update data stores at all, or this one by its labels.
        Err(error) if is_refusal(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// `assertMayChange`: [`may_change`], refused with `message` when the caller may not.
pub async fn assert_may_change(
    service: &PgService,
    data_store_id: Uuid,
    props: &InteractionProps,
    message: &str,
) -> Result<(), DbError> {
    if may_change(service, data_store_id, props).await? {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(message.to_string()))
    }
}

/// `mayChangeAny`: whether the caller may change any of the project's stores - whether a list of
/// them offers changes at all (Review Drafts). Decided by rows, as an update through the API
/// narrows them (`getUpdatableQuery`: the project, the caller's labels and Owned scope); each
/// change is still decided by its own store when it is made.
pub async fn may_change_any(
    service: &PgService,
    project_id: Uuid,
    props: &InteractionProps,
) -> Result<bool, DbError> {
    if props.is_root {
        return Ok(true);
    }
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id.to_string()));
    let mut update_by = UpdateBy::new(query, PgRow::new(), props.clone());
    update_by.limit = 1;
    match service
        .find_rows_and_hold_update_to_them(data_store_table()?, &mut update_by, &id_only())
        .await
    {
        Ok(rows) => Ok(!rows.is_empty()),
        Err(error) if is_refusal(&error) => Ok(false),
        Err(error) => Err(error),
    }
}
