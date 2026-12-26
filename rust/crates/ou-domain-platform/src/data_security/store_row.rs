//! What OneUptime finds out about a store, written on its row: by a scan, a check, a read of the
//! cloud or a collection of its tables.
//!
//! The workflows that wait for a change of the store start for what this changed, once, and the
//! pages open on it read it again. A pass that finds nothing new writes no more than when it was
//! made, and only a workflow that watches that hears of it. None of the table's hooks run, and the
//! audit log has what people change.

use super::row_changes::changed_columns;
use ou_db_pg::{find_column, find_table, make_update, OwnUpdate, PgService};
use serde_json::{Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// The table of the stores.
const DATA_STORE: &str = "DataStore";

/// What moves with each pass, whether or not it found anything new: when the store was last seen,
/// read and used, when it is due again, how much it holds, and what the collection of its tables
/// had to say. Only a workflow that watches one of them starts for it.
const MOVES_WITH_EACH_PASS: [&str; 13] = [
    "configurationReadAt",
    "contentScannedAt",
    "estimatedRecords",
    "lastActivityAt",
    "lastSeenAt",
    "nextContentScanAt",
    "objectCount",
    "sizeInBytes",
    "tableHealthAssetCount",
    "tableHealthAttemptedAt",
    "tableHealthCollectedAt",
    "tableHealthMessage",
    "tableHealthSkippedTables",
];

/// The row of a store, for what OneUptime writes there itself.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StoreRow<'a> {
    /// What tells of the write: none where the writer holds only a pool, and the server's own does.
    pub(crate) service: Option<&'a PgService>,
    /// Where the row is.
    pub(crate) pool: &'a PgPool,
    /// The store.
    pub(crate) id: Uuid,
    /// Its project, where the writer knows it.
    pub(crate) project_id: Option<Uuid>,
}

impl StoreRow<'_> {
    /// Writes `columns`, each read from the JSON by the column's own type, unless the row holds
    /// all of them already.
    ///
    /// # Errors
    ///
    /// When the row could not be read or written.
    pub(crate) async fn write(&self, columns: Value) -> Result<(), sqlx::Error> {
        let Some(wanted) = columns.as_object() else {
            return Ok(());
        };
        let names: Vec<String> = (wanted.keys())
            .map(|column| format!("\"{column}\""))
            .collect();
        let Some(row) = self.read(&names).await? else {
            return Ok(());
        };
        let changed = changed_columns(wanted, &row);
        if changed.is_empty() {
            return Ok(());
        }
        let told = told_columns(&changed, &row);
        let update = OwnUpdate {
            table_name: DATA_STORE,
            id: self.id,
            project_id: self.project_id,
            columns: &told,
            is_bookkeeping: (told.iter()).all(|column| MOVES_WITH_EACH_PASS.contains(column)),
        };
        let from: Vec<String> = names.iter().map(|name| format!("wanted.{name}")).collect();
        // The columns are the writers' own names; their values are bound.
        let sql = format!(
            r#"UPDATE "DataStore" AS store SET ({}) = ROW({})
               FROM jsonb_populate_record(NULL::"DataStore", $2) AS wanted
               WHERE store."_id" = $1 AND store."deletedAt" IS NULL"#,
            names.join(", "),
            from.join(", ")
        );
        let id = self.id;
        make_update(self.service, self.pool, update, move |conn| {
            Box::pin(async move {
                let written = sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .bind(columns)
                    .execute(conn)
                    .await?;
                Ok(written.rows_affected() > 0)
            })
        })
        .await
        .map(|_| ())
    }

    /// What the row holds in the columns `names`, as JSON. None when there is no such store.
    async fn read(&self, names: &[String]) -> Result<Option<Map<String, Value>>, sqlx::Error> {
        let sql = format!(
            r#"SELECT to_jsonb(store) FROM (
                 SELECT {} FROM "DataStore" WHERE "_id" = $1 AND "deletedAt" IS NULL) AS store"#,
            names.join(", ")
        );
        let row: Option<Value> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.id)
            .fetch_optional(self.pool)
            .await?;
        Ok(row.and_then(|row| match row {
            Value::Object(row) => Some(row),
            _ => None,
        }))
    }
}

/// The columns of `changed` that are news of a store whose row held `row`: those that somebody may
/// read, and that held something before or do now.
fn told_columns<'a>(changed: &'a Map<String, Value>, row: &Map<String, Value>) -> Vec<&'a str> {
    let table = find_table(DATA_STORE);
    let is_readable = |column: &str| {
        table
            .and_then(|table| find_column(table, column))
            .is_some_and(|column| !column.read_permissions().is_empty())
    };
    (changed.iter())
        .filter(|(column, value)| {
            let before = row.get(*column).unwrap_or(&Value::Null);
            is_readable(column) && !(is_nothing(before) && is_nothing(value))
        })
        .map(|(column, _)| column.as_str())
        .collect()
}

/// Whether a column that holds `value` says nothing: a store that was never looked at has no list
/// of data types, and one that holds none has an empty one.
fn is_nothing(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.is_empty(),
        Value::Array(list) => list.is_empty(),
        Value::Object(map) => map.is_empty(),
        Value::Bool(_) | Value::Number(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn told(row: Value, wanted: Value) -> Result<Vec<String>, &'static str> {
        let row = row.as_object().ok_or("a row")?;
        let changed = changed_columns(wanted.as_object().ok_or("columns")?, row);
        let told = told_columns(&changed, row);
        Ok(told.into_iter().map(str::to_string).collect())
    }

    #[test]
    fn what_nobody_can_read_and_what_says_nothing_is_no_news() -> Result<(), &'static str> {
        let never_looked_at = json!({
            "dataTypeIds": null, "cloudTags": null, "region": null, "sensitivity": null,
            "nameAtSource": null, "contentScanState": null,
        });
        let looked_at = json!({
            "dataTypeIds": [], "cloudTags": {}, "region": "", "sensitivity": "Public",
            "nameAtSource": "orders", "contentScanState": { "after": "orders/1" },
        });
        assert_eq!(told(never_looked_at, looked_at)?, ["sensitivity"]);
        Ok(())
    }

    #[test]
    fn a_column_that_ends_or_begins_to_say_something_is_news() -> Result<(), &'static str> {
        let row = json!({
            "highestIssueSeverity": "Critical", "openIssueCount": 0, "isArchived": false,
            "posture": { "readAt": "2026-12-17T07:00:00.000Z", "publicRead": false },
            "lastSeenAt": "2026-12-17T07:00:00+00:00",
        });
        let wanted = json!({
            "highestIssueSeverity": null, "openIssueCount": 0, "isArchived": true,
            "posture": { "readAt": "2026-12-17T08:00:00.000Z", "publicRead": false },
            "lastSeenAt": "2026-12-17T08:00:00.000Z",
        });
        assert_eq!(
            told(row, wanted)?,
            ["highestIssueSeverity", "isArchived", "lastSeenAt"]
        );
        Ok(())
    }

    /// Its tables are collected every few minutes: that is no news as long as it goes as before.
    #[test]
    fn a_collection_of_its_tables_that_goes_as_the_last_one_did_is_no_news(
    ) -> Result<(), &'static str> {
        let collected = |at: &str, tables: i32| {
            json!({
                "nextTableHealthCollectionAt": at, "tableHealthAssetCount": tables,
                "tableHealthAttemptedAt": at, "tableHealthCollectedAt": at,
                "tableHealthMessage": null, "tableHealthStatus": "Collected", "updatedAt": at,
            })
        };
        let told = told(
            collected("2026-12-17T07:00:00.000Z", 12),
            collected("2026-12-17T07:05:00.000Z", 13),
        )?;
        let moved = [
            "tableHealthAssetCount",
            "tableHealthAttemptedAt",
            "tableHealthCollectedAt",
        ];
        assert_eq!(told, moved);
        assert!(moved
            .iter()
            .all(|column| MOVES_WITH_EACH_PASS.contains(column)));
        Ok(())
    }

    /// A name that is no column of a store any more would make every pass news.
    #[test]
    fn what_moves_with_each_pass_is_what_somebody_may_watch() -> Result<(), &'static str> {
        let table = find_table(DATA_STORE).ok_or("no such table")?;
        for column in MOVES_WITH_EACH_PASS {
            let readers = find_column(table, column).map(|column| column.read_permissions());
            assert!(
                readers.is_some_and(|readers| !readers.is_empty()),
                "{column}"
            );
        }
        Ok(())
    }
}
