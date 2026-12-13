//! Who owns the records a page shows, by the server's own Owned scope
//! (`RecordOwnershipReader`, answered as `RecordOwnership.toJSON`).
//!
//! Nothing here decides who may do what: the page works its locks out from the reader's
//! permissions, and this answers the one thing those cannot tell it - who owns each record -
//! by the lookups the Owned scope narrows every read, change and delete by:
//!
//! - only the records the reader may read are answered: they are read as the reader first, so a
//!   record they may not see is not even said to exist;
//! - of each, whether the reader owns it themselves, and which of the teams their grants scoped
//!   to Owned are given on own it - the teams whose records those grants reach, never their
//!   other teams, nor anyone else who owns it;
//! - the tables that take their owners from the kind's records, and the operations on each the
//!   Owned scope narrows.

use ou_db_pg::{
    tables_owned_through, team_ids_of_owned_rows, DbError, InteractionProps, PgService,
    RecordOwners, TableOwnedThrough,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The answer to a page asking who owns `ids` of `table`'s kind: `{ tableName, tables, records }`,
/// `records` keyed by the id in lower case, of only the records `props` may read.
pub async fn read_record_ownership(
    service: &PgService,
    table: &'static PgTableDescriptor,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<Value, DbError> {
    let tables: Vec<Value> = tables_owned_through(table)
        .iter()
        .map(TableOwnedThrough::to_json)
        .collect();

    let readable_ids: Vec<String> = if ids.is_empty() {
        Vec::new()
    } else {
        let mut query = Map::new();
        query.insert(
            "_id".to_string(),
            json!({
                "_type": "Includes",
                "value": ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
            }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        service
            .find_by(table, query, Some(&select), None, 0, limit, props, false)
            .await?
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .map(str::to_lowercase)
            .collect()
    };

    let owners = service
        .owners_of(table, props, &team_ids_of_owned_rows(props), &readable_ids)
        .await?;

    let mut records = Map::new();
    for id in readable_ids {
        let of_record = owners.get(&id).cloned().unwrap_or_default();
        records.insert(id, owners_json(&of_record));
    }

    Ok(json!({
        "tableName": table.table_name,
        "tables": tables,
        "records": records,
    }))
}

/// One record's owners as the answer gives them: its team ids in lower case.
fn owners_json(owners: &RecordOwners) -> Value {
    json!({
        "isOwnedByCaller": owners.is_owned_by_caller,
        "teamIds": owners
            .team_ids
            .iter()
            .map(|team_id| team_id.to_lowercase())
            .collect::<Vec<_>>(),
    })
}
