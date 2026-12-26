//! When a table was last collected, as it is read (`DataAsset.lastCollectedAt`).
//!
//! A collection reads all tables of a database and writes only those in which something changed,
//! so the time a table holds is that of its last change. When the others were read stands on
//! their database (`DataStore.tableHealthCollectedAt`): what is read, asked for and counted is the
//! later of the two. A table that the last collection did not read, as it is gone or was left out,
//! keeps the time it holds. One whose database is not watched holds none.

/// What `DataAsset.collectionState` holds, as true, of a table that the last collection left out.
pub const LEFT_OUT: &str = "leftOut";

/// When the table in the row `asset` was last collected, as SQL. `database_collected_at` is when
/// its database was.
pub fn last_collected_sql(asset: &str, database_collected_at: &str) -> String {
    format!(
        r#"CASE WHEN {asset}."lastCollectedAt" IS NULL OR {asset}."isDropped"
             OR {asset}."collectionState" @> '{{"{LEFT_OUT}": true}}'
           THEN {asset}."lastCollectedAt"
           ELSE GREATEST({asset}."lastCollectedAt", {database_collected_at}) END"#
    )
}

/// [`last_collected_sql`] in a statement that does not read the table's database besides.
pub fn last_collected_of_row_sql(asset: &str) -> String {
    let database_collected_at = format!(
        r#"(SELECT "tableHealthCollectedAt" FROM "DataStore" WHERE "_id" = {asset}."dataStoreId")"#
    );
    last_collected_sql(asset, &database_collected_at)
}

/// What `col_name` is read as, where that is not what is stored in it.
pub(crate) fn read_sql(table_name: &str, col_name: &str, alias: &str) -> Option<String> {
    ((table_name, col_name) == ("DataAsset", "lastCollectedAt"))
        .then(|| last_collected_of_row_sql(alias))
}

#[cfg(test)]
mod tests {
    use crate::query::{column_expr_sql, select_column_sql};

    #[test]
    fn only_a_tables_last_collection_is_worked_out() -> Result<(), crate::DbError> {
        let read = select_column_sql("DataAsset", "lastCollectedAt", "t0")?;
        let asked_for = column_expr_sql("DataAsset", "lastCollectedAt", "t0")?;
        assert_eq!(read, format!(r#"{asked_for} AS "lastCollectedAt""#));
        assert!(read.contains(r#""tableHealthCollectedAt""#), "{read}");
        for (table, column) in [
            ("DataAsset", "lastChangedAt"),
            ("DataAsset", "lateAt"),
            ("DataStore", "tableHealthCollectedAt"),
        ] {
            assert_eq!(
                select_column_sql(table, column, "t0")?,
                format!(r#"t0."{column}""#)
            );
        }
        Ok(())
    }
}
