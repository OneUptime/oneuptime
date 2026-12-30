//! What saving a connection to something outside has in common, whether it is to a cloud, an AI
//! service, a device management service or a firewall that reads a blocklist feed: which connection
//! an update is about, and what one nobody named is called.

use crate::js;
use ou_db_pg::unique_constraints::NUMBERS_TAKEN_NAME_KEY;
use ou_db_pg::{CreateBy, DbError, HookContext, InteractionProps, PgRow, UpdateBy};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The one record a query names, `what` being the kind of connection.
fn named_by(query: &Map<String, Value>, what: &str) -> Result<Uuid, DbError> {
    let id = match query.get("_id") {
        Some(Value::Object(id)) => id.get("value").and_then(Value::as_str),
        Some(id) => id.as_str(),
        None => None,
    };
    let id = id.ok_or_else(|| one_at_a_time(what))?;
    Uuid::parse_str(id.trim()).map_err(|_| DbError::BadData("Invalid _id.".to_string()))
}

fn one_at_a_time(what: &str) -> DbError {
    DbError::BadData(format!(
        "Settings and credentials can only be updated one {what} at a time."
    ))
}

/// Loads the single connection row that the caller is permitted to update, holding the
/// update to that verified `_id` so no cross-tenant or cross-label metadata oracle can
/// fire before authorization, then loads the full row (including encrypted write-only
/// `secrets`) with root props ONLY for that caller-verified `_id`.
///
/// # Errors
///
/// When the update names no one connection, or it cannot be read.
pub async fn find_caller_owned_connection_for_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    what: &str,
) -> Result<Option<(Uuid, PgRow)>, DbError> {
    named_by(&update_by.query, what)?;
    let select = Map::from_iter([("_id".to_string(), json!(true))]);
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let id = match rows.as_slice() {
        [] => return Ok(None),
        [row] => ou_db_pg::extract_uuid(row.get("_id").unwrap_or(&Value::Null))?,
        _ => return Err(one_at_a_time(what)),
    };
    let stored = ctx
        .service
        .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
        .await?;
    Ok(stored.map(|row| (id, row)))
}

/// Calls a connection that is saved without a name `name`. Nobody typed that one, so where it
/// is taken and names have to be unique it is numbered, and not refused.
pub fn name_connection(create_by: &mut CreateBy, name: String) {
    let given = create_by.data.get("name").and_then(Value::as_str);
    if given.is_some_and(|given| !js::trim(given).is_empty()) {
        return;
    }
    create_by.data.insert("name".to_string(), json!(name));
    create_by
        .misc_data_props
        .insert(NUMBERS_TAKEN_NAME_KEY.to_string(), json!(true));
}

#[cfg(test)]
mod tests {
    use super::named_by;
    use serde_json::{json, Map, Value};
    use uuid::Uuid;

    #[test]
    fn an_update_of_settings_names_one_connection() {
        let id = Uuid::new_v4();
        let query = |id: Value| Map::from_iter([("_id".to_string(), id)]);
        for named in [json!(id), json!({ "_type": "ObjectID", "value": id })] {
            assert_eq!(named_by(&query(named), "connection").ok(), Some(id));
        }
        let refusal = |query| {
            let refused = named_by(&query, "connection").err();
            refused.map(|error| error.to_string()).unwrap_or_default()
        };
        let one = "Settings and credentials can only be updated one connection at a time.";
        for query in [Map::new(), query(json!([id])), query(Value::Null)] {
            assert!(refusal(query).contains(one));
        }
        assert!(refusal(query(json!("bad"))).contains("Invalid _id."));
    }
}
