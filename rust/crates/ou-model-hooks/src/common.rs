//! Shared helpers used across `ou-model-hooks` modules (`#16440` / `R2-T2-14`).

use serde_json::{Map, Value};

/// Builds a `PgService` column select map selecting every column in `columns`.
pub fn select_of<S: AsRef<str>>(columns: &[S]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| (column.as_ref().to_string(), Value::Bool(true)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
