//! Shared helpers used across `ou-model-hooks` modules (`#16440` / `R2-T2-14`).

use ou_db_pg::{is_selected, PgRow};
use serde_json::{Map, Value};

/// A stored row as a write leaves its `columns`. None where the write leaves them as they are:
/// what was saved before is not judged again for a change of something else.
pub fn row_after(stored: &PgRow, written: &PgRow, columns: &[&str]) -> Option<PgRow> {
    let mut after = stored.clone();
    let mut changes = false;
    for column in columns {
        if let Some(value) = written.get(*column) {
            let before = after.insert((*column).to_string(), value.clone());
            changes |= before.unwrap_or_default() != *value;
        }
    }
    changes.then_some(after)
}

/// Builds a `PgService` column select map selecting every column in `columns`.
pub fn select_of<S: AsRef<str>>(columns: &[S]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| (column.as_ref().to_string(), Value::Bool(true)))
        .collect()
}

/// Whether `select` reads `column`: one it names with `false` or `null` is left out.
pub(crate) fn reads(select: &Map<String, Value>, column: &str) -> bool {
    select.get(column).is_some_and(is_selected)
}

/// Has `select` read `column` too, for a hook that judges the rows by it. Says whether the caller
/// left it out, by not naming it or by saying so: it is theirs to see only if they asked for it.
pub(crate) fn read_too(select: &mut Map<String, Value>, column: &str) -> bool {
    let is_added = !reads(select, column);
    if is_added {
        select.insert(column.to_string(), Value::Bool(true));
    }
    is_added
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_row_is_judged_again_only_where_a_write_changes_it() {
        let row = |value: Value| value.as_object().cloned().unwrap_or_default();
        let stored = row(json!({ "_id": "1", "name": "Ops", "filters": [1], "how": null }));
        let columns = ["filters", "how", "kind"];
        for same in [
            json!({ "name": "Night" }),
            json!({ "filters": [1], "how": null }),
            // A column that the row does not hold is as good as null.
            json!({ "kind": null }),
        ] {
            assert_eq!(row_after(&stored, &row(same), &columns), None);
        }
        assert_eq!(
            row_after(
                &stored,
                &row(json!({ "name": "Night", "how": "Any" })),
                &columns
            ),
            Some(row(
                json!({ "_id": "1", "name": "Ops", "filters": [1], "how": "Any" })
            ))
        );
    }

    #[test]
    fn select_of_supports_str_and_string_slices() {
        let from_strs = select_of(&["_id", "projectId"]);
        assert_eq!(
            Value::Object(from_strs),
            json!({ "_id": true, "projectId": true })
        );
        let owned = vec!["name".to_string(), "slug".to_string()];
        let from_strings = select_of(&owned);
        assert_eq!(
            Value::Object(from_strings),
            json!({ "name": true, "slug": true })
        );
        assert!(select_of::<&str>(&[]).is_empty());
    }
}
