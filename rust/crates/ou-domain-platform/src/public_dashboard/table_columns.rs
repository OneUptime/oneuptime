//! Which columns of a Data Source table a public dashboard shows (#22006): the part of the
//! Dashboard's own rules (`Common/Utils/Dashboard/DataSourceTableColumns.ts`) that is about what
//! leaves the server. A hidden column is no part of the page, so its name, its values and an
//! order that would tell of them stay here; the widget's own sort still goes by it.

use super::*;
use ou_config::js_json::{JsObject, JsValue};

/// The columns a Data Source table's settings name, each with whether it is hidden.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DataSourceTableColumns {
    /// `None` for a widget saved before columns had settings: it shows every one.
    is_hidden_by_key: Option<HashMap<String, bool>>,
}

impl DataSourceTableColumns {
    /// Of a widget's stored settings. A column that is named twice counts once, by its first.
    pub fn of(arguments: &Map<String, Value>) -> Self {
        let columns = arguments.get("columns").and_then(Value::as_array);
        let is_hidden_by_key = columns.map(|columns| {
            let mut is_hidden_by_key = HashMap::new();
            for column in columns {
                if let Some(key) = key_of(column) {
                    is_hidden_by_key
                        .entry(key.to_string())
                        .or_insert(column.get("isHidden") == Some(&Value::Bool(true)));
                }
            }
            is_hidden_by_key
        });
        Self { is_hidden_by_key }
    }

    /// Whether the settings hide the column.
    pub fn hides(&self, key: &str) -> bool {
        let settings = self.is_hidden_by_key.as_ref();
        settings.and_then(|columns| columns.get(key)) == Some(&true)
    }

    /// Whether the table draws a column of its query's answer: also one that no setting names,
    /// but for the time the query was read at, which a table with settings says nothing of.
    pub fn shows(&self, column: &JsValue) -> bool {
        let key = column["key"].as_str().unwrap_or_default();
        match &self.is_hidden_by_key {
            None => true,
            Some(columns) => match columns.get(key) {
                Some(is_hidden) => !is_hidden,
                None => column["isQueryTime"] != JsValue::Bool(true),
            },
        }
    }

    /// Takes the hidden columns out of the settings that the page is served.
    pub fn keep_shown(&self, served: &mut Map<String, Value>) {
        if let Some(columns) = served.get_mut("columns").and_then(Value::as_array_mut) {
            columns.retain(|column| key_of(column).is_some_and(|key| !self.hides(key)));
        }
        let sort = parse_data_source_sort_choice(served.get("sort"));
        if sort.is_some_and(|(column, _)| self.hides(&column)) {
            served.remove("sort");
        }
    }

    /// Takes the columns the table does not draw out of its query's answer, whose rows are in
    /// their order by now.
    pub fn keep_shown_in_answer(&self, answer: &mut JsObject) {
        let Some(JsValue::Array(columns)) = answer.take("columns") else {
            return;
        };
        let (shown, left_out): (Vec<JsValue>, Vec<JsValue>) =
            columns.into_iter().partition(|column| self.shows(column));
        answer.insert("columns".to_string(), JsValue::Array(shown));
        let left_out: HashSet<&str> = left_out
            .iter()
            .filter_map(|column| column["key"].as_str())
            .collect();
        if left_out.is_empty() {
            return;
        }
        if let Some(JsValue::Array(rows)) = answer.take("rows") {
            let rows = rows.into_iter().map(|row| match row {
                JsValue::Object(cells) => cells
                    .into_iter()
                    .filter(|(key, _)| !left_out.contains(key.as_str()))
                    .collect::<JsObject>()
                    .into(),
                other => other,
            });
            answer.insert("rows".to_string(), JsValue::Array(rows.collect()));
        }
    }
}

fn key_of(column: &Value) -> Option<&str> {
    let key = column.get("key").and_then(Value::as_str);
    key.filter(|key| !key.is_empty())
}

/// A sort of a Data Source table (`"<column>:asc"`, `"<column>:desc"`): the column, and whether
/// it goes from its last value to its first.
pub fn parse_data_source_sort_choice(value: Option<&Value>) -> Option<(String, bool)> {
    let raw = value?.as_str()?;
    if raw.is_empty() || raw.len() > 256 {
        return None;
    }
    let sep = raw.rfind(':')?;
    if sep == 0 {
        return None;
    }
    let column = &raw[..sep];
    if column.trim().is_empty() {
        return None;
    }
    let direction = raw[sep + 1..].trim().to_ascii_lowercase();
    match direction.as_str() {
        "asc" => Some((column.to_string(), false)),
        "desc" => Some((column.to_string(), true)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(arguments: &Value) -> DataSourceTableColumns {
        DataSourceTableColumns::of(arguments.as_object().unwrap_or(&Map::new()))
    }

    fn column(key: &str, is_query_time: bool) -> JsValue {
        let mut column = json!({ "key": key, "title": key });
        if is_query_time {
            column["isQueryTime"] = json!(true);
        }
        column.into()
    }

    #[test]
    fn a_sort_is_a_column_and_a_direction() {
        for (asked, sort) in [
            (json!(""), None),
            (json!("a".repeat(260)), None),
            (json!("nocolon"), None),
            (json!(":asc"), None),
            (json!("   :asc"), None),
            (json!("col:sideways"), None),
            (json!({ "column": "col" }), None),
            (json!("col:asc"), Some(("col".to_string(), false))),
            (json!("col:DESC"), Some(("col".to_string(), true))),
            // A label's name may hold a colon of its own.
            (json!("a:b:desc"), Some(("a:b".to_string(), true))),
        ] {
            assert_eq!(parse_data_source_sort_choice(Some(&asked)), sort, "{asked}");
        }
        assert_eq!(parse_data_source_sort_choice(None), None);
    }

    /// #22006: the columns a table shows, as the Dashboard's `arrangeDataSourceTableColumns` says.
    #[test]
    fn a_table_shows_the_columns_its_settings_do_not_hide() {
        let host = column("host", false);
        let timestamp = column("timestamp", true);
        for (arguments, shows_host, shows_timestamp) in [
            // A widget saved before columns had settings shows all that its query answers.
            (json!({}), true, true),
            (json!({ "columns": null }), true, true),
            (json!({ "columns": "[]" }), true, true),
            // One that has them leaves out the time it was read at, until it is asked for.
            (json!({ "columns": [] }), true, false),
            (json!({ "columns": [{ "key": "timestamp" }] }), true, true),
            (
                json!({ "columns": [{ "key": "host", "isHidden": true }] }),
                false,
                false,
            ),
            (
                json!({ "columns": [{ "key": "host", "isHidden": false }] }),
                true,
                false,
            ),
            // Only true hides; the first of two that name one column counts.
            (
                json!({ "columns": [{ "key": "host", "isHidden": "true" }] }),
                true,
                false,
            ),
            (
                json!({ "columns": [{ "key": "host", "isHidden": true }, { "key": "host" }] }),
                false,
                false,
            ),
            (
                json!({ "columns": [null, 4, { "key": 4, "isHidden": true }, { "key": "" }] }),
                true,
                false,
            ),
        ] {
            let settings = settings(&arguments);
            assert_eq!(settings.shows(&host), shows_host, "{arguments}");
            assert_eq!(settings.shows(&timestamp), shows_timestamp, "{arguments}");
        }
    }

    #[test]
    fn the_page_is_served_nothing_of_a_hidden_column() -> Result<(), String> {
        let arguments = json!({
            "tableTitle": "Interfaces",
            "columns": [
                { "key": "host", "header": "Host" },
                { "key": "customer", "isHidden": true, "header": "Customer" },
                { "key": "customer", "header": "Customer, again" },
                { "header": "Names no column" },
                { "key": "value", "isHidden": false },
            ],
            "sort": "customer:asc",
        });
        let settings = settings(&arguments);
        let mut served = arguments.as_object().cloned().unwrap_or_default();
        settings.keep_shown(&mut served);
        assert_eq!(
            Value::Object(served),
            json!({
                "tableTitle": "Interfaces",
                "columns": [{ "key": "host", "header": "Host" }, { "key": "value", "isHidden": false }],
            })
        );
        // A sort by what the page shows is the page's.
        let mut by_host = json!({ "sort": "host:asc" });
        settings.keep_shown(by_host.as_object_mut().ok_or("an object")?);
        assert_eq!(by_host, json!({ "sort": "host:asc" }));
        Ok(())
    }

    #[test]
    fn an_answer_keeps_the_columns_that_the_table_shows() -> Result<(), String> {
        let answer = |columns: Vec<JsValue>, rows: Value| {
            JsObject::from([
                ("columns", JsValue::Array(columns)),
                ("rows", rows.into()),
                ("truncated", JsValue::Bool(false)),
            ])
        };
        let all = || {
            vec![
                column("host", false),
                column("value", false),
                column("timestamp", true),
            ]
        };
        let rows = json!([{ "host": "a", "value": 1, "timestamp": "now" }, null]);

        let mut old = answer(all(), rows.clone());
        settings(&json!({})).keep_shown_in_answer(&mut old);
        assert_eq!(old, answer(all(), rows.clone()));

        let mut one_hidden = answer(all(), rows);
        settings(&json!({ "columns": [{ "key": "value", "isHidden": true }] }))
            .keep_shown_in_answer(&mut one_hidden);
        assert_eq!(
            one_hidden,
            answer(vec![column("host", false)], json!([{ "host": "a" }, null]))
        );

        let mut nothing = JsObject::new();
        settings(&json!({ "columns": [] })).keep_shown_in_answer(&mut nothing);
        assert!(nothing.is_empty());
        Ok(())
    }
}
