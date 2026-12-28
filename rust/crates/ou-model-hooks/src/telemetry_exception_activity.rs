//! Hooks for `TelemetryExceptionActivity` (Node's `TelemetryExceptionActivityService`).
//!
//! An exception's activity is read as the exception is. A read - or a count - names the
//! exceptions whose activity it reads (`telemetryExceptionId`: an id, or a list of at most
//! [`MAX_EXCEPTIONS_READ_AT_ONCE`]), or one entry by its id, and is kept to the exceptions among
//! them the reader may read: asked of `TelemetryException` as the reader, so the scope every
//! read of exceptions follows (the table's permission, the project, the resources whose
//! exceptions they may read) decides it, and the timeline never shows more than the exception
//! itself. A reader who may not read exceptions is refused there. A read that names neither is
//! refused. OneUptime itself and master admins read as asked.

use async_trait::async_trait;
use ou_config::each_once;
use ou_db_pg::{
    find_table, CountBy, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnFind,
};
use serde_json::{json, Map, Value};

/// The most exceptions one read of activity may name (`MAX_EXCEPTIONS_READ_AT_ONCE`).
pub const MAX_EXCEPTIONS_READ_AT_ONCE: usize = 100;

/// No exception has this id: a read narrowed to it reads nothing (`NO_EXCEPTION_ID`).
pub const NO_EXCEPTION_ID: &str = "00000000-0000-0000-0000-000000000000";

/// What a read that names no exception is told.
pub const NAME_THE_EXCEPTION_MESSAGE: &str =
    "Name the exception whose activity to read: telemetryExceptionId, one id or a list of ids.";

/// The column naming the exception an entry is on.
const EXCEPTION_KEY: &str = "telemetryExceptionId";

/// What a read that names too many exceptions is told.
pub fn too_many_exceptions_message() -> String {
    format!("Read the activity of at most {MAX_EXCEPTIONS_READ_AT_ONCE} exceptions at once.")
}

/// Whether `id` is an id as Node takes one (`ObjectID.isValidUUID`).
fn is_valid_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// The ids a query names in a column - an id, an `ObjectID`, a list, an `Includes` - each once
/// and in lower case, or `None` when it names them some other way, or not at all
/// (`readNamedIds`).
pub fn read_named_ids(value: Option<&Value>) -> Option<Vec<String>> {
    let values: Vec<&Value> = match value? {
        Value::Null => return None,
        Value::Array(items) => items.iter().collect(),
        Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("Includes") => {
            map.get("value")?.as_array()?.iter().collect()
        }
        other => vec![other],
    };
    let mut ids: Vec<String> = Vec::new();
    for entry in values {
        let text = match entry {
            Value::String(text) => text.as_str(),
            Value::Object(map) if map.get("_type").and_then(Value::as_str) == Some("ObjectID") => {
                map.get("value").and_then(Value::as_str).unwrap_or_default()
            }
            _ => "",
        };
        if !is_valid_uuid(text) {
            return None;
        }
        ids.push(text.to_ascii_lowercase());
    }
    (!ids.is_empty()).then(|| each_once(ids))
}

/// `query`, kept to the activity of the exceptions it names that `props` may read
/// (`keepToReadableExceptions`).
async fn keep_to_readable_exceptions(
    ctx: HookContext<'_>,
    query: &mut Map<String, Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let mut exception_ids = read_named_ids(query.get(EXCEPTION_KEY));
    // One entry by its id: the exception it is on.
    if exception_ids.is_none() && !query.contains_key(EXCEPTION_KEY) {
        if let Some([entry_id]) = read_named_ids(query.get("_id")).as_deref() {
            exception_ids = Some(vec![exception_of_entry(ctx, entry_id).await?]);
        }
    }
    let Some(exception_ids) = exception_ids else {
        return Err(DbError::BadData(NAME_THE_EXCEPTION_MESSAGE.to_string()));
    };
    if exception_ids.len() > MAX_EXCEPTIONS_READ_AT_ONCE {
        return Err(DbError::BadData(too_many_exceptions_message()));
    }
    // Read as the reader: one who may not read exceptions is refused here.
    let exceptions = find_table("TelemetryException")
        .ok_or_else(|| DbError::Database("No table is named TelemetryException.".to_string()))?;
    let mut read = FindBy::new(
        Map::from_iter([(
            "_id".to_string(),
            json!({ "_type": "Includes", "value": exception_ids }),
        )]),
        props.clone(),
    );
    read.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
    read.limit = u32::try_from(exception_ids.len()).unwrap_or(u32::MAX);
    let readable: Vec<String> = ctx
        .service
        .find_with(exceptions, read)
        .await?
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .map(str::to_ascii_lowercase)
        .filter(|id| exception_ids.contains(id))
        .collect();
    let narrowed = match readable.as_slice() {
        [only] => Value::String(only.clone()),
        [] => json!({ "_type": "Includes", "value": [NO_EXCEPTION_ID] }),
        many => json!({ "_type": "Includes", "value": many }),
    };
    query.insert(EXCEPTION_KEY.to_string(), narrowed);
    Ok(())
}

/// The exception the entry `entry_id` is on, read as OneUptime; [`NO_EXCEPTION_ID`] for an entry
/// there is not.
async fn exception_of_entry(ctx: HookContext<'_>, entry_id: &str) -> Result<String, DbError> {
    let select = Map::from_iter([(EXCEPTION_KEY.to_string(), Value::Bool(true))]);
    let found = ctx
        .service
        .find_by(
            ctx.table,
            Map::from_iter([("_id".to_string(), Value::String(entry_id.to_string()))]),
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .and_then(|row| row.get(EXCEPTION_KEY))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| NO_EXCEPTION_ID.to_string()))
}

/// Model hooks for `TelemetryExceptionActivity`.
#[derive(Debug, Default, Clone, Copy)]
pub struct TelemetryExceptionActivityHooks;

#[async_trait]
impl ModelHooks for TelemetryExceptionActivityHooks {
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let props = find_by.props.clone();
        keep_to_readable_exceptions(ctx, &mut find_by.query, &props).await?;
        Ok(OnFind::new(find_by))
    }

    async fn on_before_count(
        &self,
        ctx: HookContext<'_>,
        mut count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        let props = count_by.props.clone();
        keep_to_readable_exceptions(ctx, &mut count_by.query, &props).await?;
        Ok(count_by)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0f6c1d2e-3a4b-4c5d-8e9f-0a1b2c3d4e5f";
    const B: &str = "1f6c1d2e-3a4b-4c5d-8e9f-0a1b2c3d4e5f";

    #[test]
    fn a_query_names_exceptions_by_an_id_an_object_id_a_list_or_an_includes() {
        assert_eq!(read_named_ids(Some(&json!(A))), Some(vec![A.to_string()]));
        assert_eq!(
            read_named_ids(Some(
                &json!({"_type": "ObjectID", "value": A.to_uppercase()})
            )),
            Some(vec![A.to_string()])
        );
        assert_eq!(
            read_named_ids(Some(&json!([A, B, A]))),
            Some(vec![A.to_string(), B.to_string()])
        );
        assert_eq!(
            read_named_ids(Some(
                &json!({"_type": "Includes", "value": [A, {"_type": "ObjectID", "value": B}]})
            )),
            Some(vec![A.to_string(), B.to_string()])
        );
    }

    #[test]
    fn a_query_naming_them_another_way_names_none() {
        assert_eq!(read_named_ids(None), None);
        assert_eq!(read_named_ids(Some(&Value::Null)), None);
        assert_eq!(read_named_ids(Some(&json!([]))), None);
        assert_eq!(read_named_ids(Some(&json!("not-an-id"))), None);
        assert_eq!(read_named_ids(Some(&json!([A, "not-an-id"]))), None);
        assert_eq!(
            read_named_ids(Some(&json!({"_type": "NotEqual", "value": A}))),
            None
        );
        assert_eq!(
            read_named_ids(Some(&json!({"_type": "Includes", "value": "x"}))),
            None
        );
        assert_eq!(read_named_ids(Some(&json!(7))), None);
    }

    #[test]
    fn many_ids_of_a_query_are_read_in_a_time_in_line_with_their_number() {
        let ids = ou_testkit::very_many_ids();
        let twice = json!([ids.as_slice(), &[ids[10].to_uppercase()]].concat());
        assert_eq!(read_named_ids(Some(&twice)), Some(ids));
    }
}
