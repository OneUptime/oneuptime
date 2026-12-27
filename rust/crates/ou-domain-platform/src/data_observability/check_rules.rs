//! What a data check is, and whether it can run before it is saved.
//!
//! Node's `DataCheckType` and `DataCheckFormats` (`Common/Types/DataObservability`),
//! `validateDataCheck` (`DataCheckValidation.ts`), `checkCustomSql` (`DataCheckSql.ts`) and
//! `checkMongoPipeline` (`MongoDbChecks.ts`) at `9d77202ce4e`. Every name a check reads must be
//! one the table's catalog holds: a column of the table, a table of the same store and a column
//! of it. A check is read as its JSON record, with JavaScript's reading of each value, as Node's
//! service reads the record a caller sends.

use crate::data_observability::js::{is_falsy, js_string, js_trim};
use ou_database_agent::statements::{
    beyond_one_select, has_balanced_parens, holds_write_word,
    strip_sql_comments_and_literals_for_dialect, SqlReadOnlyDialect,
};
use ou_db_pg::data_check_health::DBT_TEST_CHECK_TYPE;
use ou_sandbox::js::regexp::JsRegExp;
use ou_sandbox::js::value::string_to_number;
use serde_json::{Map, Value};

/// `Object.values(DataCheckType)`, in their order.
pub const ALL_DATA_CHECK_TYPES: [&str; 14] = [
    "Null Percent",
    "Duplicate Percent",
    "Distinct Count",
    "Minimum",
    "Maximum",
    "Average",
    "Sum",
    "Invalid Percent",
    "Format Mismatch Percent",
    "Orphan Count",
    "Row Count",
    "Custom SQL",
    "Failing Rows",
    DBT_TEST_CHECK_TYPE,
];

/// `COLUMN_CHECK_TYPES`: the checks that read one column, and so need one named.
pub const COLUMN_CHECK_TYPES: [&str; 10] = [
    "Null Percent",
    "Duplicate Percent",
    "Distinct Count",
    "Minimum",
    "Maximum",
    "Average",
    "Sum",
    "Invalid Percent",
    "Format Mismatch Percent",
    "Orphan Count",
];

/// `SAMPLEABLE_CHECK_TYPES`: the checks that read a rate, which a share of the rows can give.
pub const SAMPLEABLE_CHECK_TYPES: [&str; 4] = [
    "Null Percent",
    "Average",
    "Invalid Percent",
    "Format Mismatch Percent",
];

const INVALID_PERCENT: &str = "Invalid Percent";
const FORMAT_MISMATCH_PERCENT: &str = "Format Mismatch Percent";
const ORPHAN_COUNT: &str = "Orphan Count";
const CUSTOM_SQL: &str = "Custom SQL";
const FAILING_ROWS: &str = "Failing Rows";

/// The most accepted values one check compares against.
pub const MAX_ACCEPTED_VALUES: usize = 200;

/// How often a check may run, in minutes.
pub const DATA_CHECK_INTERVALS_IN_MINUTES: [i64; 4] = [15, 60, 360, 1440];

/// How often a check runs when nothing says.
pub const DEFAULT_DATA_CHECK_INTERVAL_IN_MINUTES: i64 = 60;

/// `DATA_CHECK_ALERT_CONDITIONS`: when a check's value alerts.
pub const DATA_CHECK_ALERT_CONDITIONS: [&str; 4] =
    ["Unusually High", "Unusually Low", "Above", "Below"];

/// `DATA_CHECK_FORMATS`, in their order.
pub const DATA_CHECK_FORMATS: [&str; 8] = [
    "Email",
    "UUID",
    "Country Code",
    "URL",
    "IP Address",
    "ISO Date",
    "Phone Number",
    "Custom",
];

/// The longest custom query or pipeline a check keeps, in UTF-16 units.
pub const MAX_CUSTOM_SQL_LENGTH: usize = 10_000;
const MAX_CUSTOM_PIPELINE_LENGTH: usize = 10_000;
const MAX_PIPELINE_STAGES: usize = 30;

/// `CustomSqlRefusal`.
pub const CUSTOM_SQL_NO_QUERY: &str = "Custom SQL needs a query.";
pub const CUSTOM_SQL_TOO_LONG: &str = "Custom SQL is too long.";
pub const CUSTOM_SQL_NOT_SINGLE_QUERY: &str = "Custom SQL must be a single query.";
pub const CUSTOM_SQL_NOT_A_READ: &str = "Custom SQL must start with SELECT or WITH.";
pub const CUSTOM_SQL_UNBALANCED_PARENS: &str = "Custom SQL has unbalanced parentheses.";
pub const CUSTOM_SQL_WRITES: &str = "Custom SQL may only read.";
pub const DATAVERSE_NO_WITH_MESSAGE: &str = "Dataverse's SQL has no WITH: write the query as one SELECT, with a subquery where it needs one.";
pub const DATAVERSE_NO_REGEX_MESSAGE: &str = "Dataverse's SQL has no regular expressions: use an Invalid Percent check, or Custom SQL with LIKE.";

/// `MongoPipelineRefusal`.
pub const MONGO_NO_PIPELINE: &str = "A custom check needs an aggregation pipeline.";
pub const MONGO_TOO_LONG: &str = "The aggregation pipeline is too long.";
pub const MONGO_NOT_JSON: &str = "A MongoDB custom check is an aggregation pipeline as JSON: [{ \"$match\": ... }, { \"$count\": \"value\" }].";
pub const MONGO_WRITES: &str =
    "The aggregation pipeline may only read: no $out, $merge, $function, $accumulator or $where.";

/// Maximum nesting depth allowed when validating a MongoDB aggregation pipeline. Any structure
/// nested deeper than this fails closed so deeply nested forbidden operators cannot slip past.
pub const MAX_MONGO_PIPELINE_DEPTH: usize = 50;

/// Stages and operators a pipeline never needs: each writes, or runs code.
const FORBIDDEN_PIPELINE_KEYS: [&str; 5] =
    ["$out", "$merge", "$function", "$accumulator", "$where"];

/// `isColumnCheckType`.
pub fn is_column_check_type(check_type: &str) -> bool {
    COLUMN_CHECK_TYPES.contains(&check_type)
}

/// `isQueryCheckType`: the checks a person writes the query of.
pub fn is_query_check_type(check_type: &str) -> bool {
    check_type == CUSTOM_SQL || check_type == FAILING_ROWS
}

/// `isSampleableCheckType`.
pub fn is_sampleable_check_type(check_type: &str) -> bool {
    SAMPLEABLE_CHECK_TYPES.contains(&check_type)
}

/// `doesAlertConditionNeedThreshold`.
pub fn does_alert_condition_need_threshold(condition: &str) -> bool {
    condition == "Above" || condition == "Below"
}

/// `getFormatPattern`: the pattern a format stands for; a custom format has the one the person
/// writes.
pub fn format_pattern(format: Option<&str>) -> Option<&'static str> {
    Some(match format? {
        "Email" => "^[^@ ]+@[^@ ]+[.][^@ ]+$",
        "UUID" => "^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$",
        "Country Code" => "^[A-Z]{2}$",
        "URL" => "^https?://[^ ]+$",
        "IP Address" => "^[0-9]{1,3}([.][0-9]{1,3}){3}$",
        "ISO Date" => "^[0-9]{4}-[0-9]{2}-[0-9]{2}",
        "Phone Number" => "^[+]?[0-9 ()-]{7,20}$",
        _ => return None,
    })
}

/// `applyFormatPreset`: a record that names a format has its pattern.
pub fn apply_format_preset(data: &mut Map<String, Value>) {
    if let Some(pattern) = format_pattern(data.get("formatPreset").and_then(Value::as_str)) {
        data.insert("pattern".to_string(), Value::String(pattern.to_string()));
    }
}

/// JavaScript's `Number(value)` of a JSON value.
pub fn js_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => string_to_number(text),
        Value::Array(_) => string_to_number(&js_string(value)),
        Value::Object(_) => f64::NAN,
    }
}

/// What a check is judged against: its table, as the catalog has it (`DataCheckTableFacts`).
pub struct DataCheckTableFacts<'a> {
    /// The collector's engine of the table's store (`getCollectorEngineOfKind`), or "".
    pub engine: &'a str,
    /// The table's column names (`readDataAssetColumns`).
    pub columns: &'a [String],
    /// The column names of another table of the store, by `schema.table`; `None` for a table
    /// the store does not have.
    pub reference_columns: &'a dyn Fn(&str) -> Option<Vec<String>>,
}

impl std::fmt::Debug for DataCheckTableFacts<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataCheckTableFacts")
            .field("engine", &self.engine)
            .field("columns", &self.columns)
            .finish_non_exhaustive()
    }
}

/// `readDataAssetColumns`, of the names: each column's name once, as long as an engine allows,
/// of the first 1,600.
pub fn read_data_asset_column_names(value: Option<&Value>) -> Vec<String> {
    const MAX_COLUMNS_PER_DATA_ASSET: usize = 1600;
    const MAX_COLUMN_NAME_LENGTH: usize = 256;
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    for item in items {
        let Some(Value::String(name)) = item.get("name") else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let cut =
            crate::data_observability::js::clamp_utf16(name, MAX_COLUMN_NAME_LENGTH).into_owned();
        if names.contains(&cut) {
            continue;
        }
        names.push(cut);
        if names.len() >= MAX_COLUMNS_PER_DATA_ASSET {
            break;
        }
    }
    names
}

fn has_column(columns: &[String], name: &Value) -> bool {
    match name {
        Value::String(name) => columns.iter().any(|column| column == name),
        _ => false,
    }
}

fn truthy<'a>(draft: &'a Map<String, Value>, field: &str) -> Option<&'a Value> {
    draft.get(field).filter(|value| !is_falsy(value))
}

fn is_given(draft: &Map<String, Value>, field: &str) -> bool {
    draft.get(field).is_some_and(|value| !value.is_null())
}

/// `validateDataCheck`: why the check cannot run as `draft` says, or nothing.
pub fn validate_data_check(
    draft: &Map<String, Value>,
    table: &DataCheckTableFacts<'_>,
) -> Result<(), String> {
    let check_type = match draft.get("checkType") {
        Some(Value::String(check_type)) if ALL_DATA_CHECK_TYPES.contains(&check_type.as_str()) => {
            check_type.as_str()
        }
        _ => return Err("Choose what the check measures.".to_string()),
    };

    if is_column_check_type(check_type) {
        let Some(column) = truthy(draft, "columnName") else {
            return Err(format!("A {check_type} check needs a column."));
        };
        if !has_column(table.columns, column) {
            return Err(format!(
                "The table has no column \"{}\".",
                js_string(column)
            ));
        }
    }

    if let Some(segment) = truthy(draft, "segmentColumn") {
        if !has_column(table.columns, segment) {
            return Err(format!(
                "The table has no column \"{}\" to segment by.",
                js_string(segment)
            ));
        }
    }

    if check_type == INVALID_PERCENT {
        let values = match truthy(draft, "acceptedValues") {
            Some(Value::Array(values)) => values.iter().filter(|v| v.is_string()).count(),
            _ => 0,
        };
        if values == 0 || values > MAX_ACCEPTED_VALUES {
            return Err(format!(
                "An Invalid Percent check needs between 1 and {MAX_ACCEPTED_VALUES} accepted values."
            ));
        }
    }

    if check_type == FORMAT_MISMATCH_PERCENT {
        let Some(pattern) = truthy(draft, "pattern") else {
            return Err("A Format Mismatch Percent check needs a pattern.".to_string());
        };
        if table.engine == "sqlserver" {
            return Err("SQL Server has no regular expressions: use an Invalid Percent check, or Custom SQL with LIKE.".to_string());
        }
        if table.engine == "dataverse" {
            return Err(DATAVERSE_NO_REGEX_MESSAGE.to_string());
        }
        if JsRegExp::compile(&js_string(pattern), "").is_err() {
            return Err("The pattern is not a regular expression.".to_string());
        }
    }

    if check_type == ORPHAN_COUNT {
        let (Some(table_key), Some(column)) = (
            truthy(draft, "referenceTableKey"),
            truthy(draft, "referenceColumnName"),
        ) else {
            return Err(
                "An Orphan Count check needs the table and column it refers to.".to_string(),
            );
        };
        let table_key = js_string(table_key);
        let Some(referenced) = (table.reference_columns)(&table_key) else {
            return Err(format!("The database has no table \"{table_key}\"."));
        };
        if !has_column(&referenced, column) {
            return Err(format!(
                "\"{table_key}\" has no column \"{}\".",
                js_string(column)
            ));
        }
    }

    if check_type == FAILING_ROWS && truthy(draft, "segmentColumn").is_some() {
        return Err("A Failing Rows check counts one query's rows, and has no segments. Add the column to the query, or use Custom SQL.".to_string());
    }

    if let Some(percent) = draft.get("samplePercent").filter(|v| !v.is_null()) {
        let percent = js_number(percent);
        if !is_sampleable_check_type(check_type) {
            return Err(format!(
                "A {check_type} check needs every row: only a check that reads a rate can read a share of them."
            ));
        }
        if table.engine == "dataverse" {
            return Err("Dataverse's SQL endpoint reads every row: it takes no sample. Leave Sample Percent empty.".to_string());
        }
        if !percent.is_finite() || percent <= 0.0 || percent >= 100.0 {
            return Err("Sample Percent must be more than 0 and less than 100.".to_string());
        }
    }

    if is_query_check_type(check_type) {
        let text = truthy(draft, "customSql")
            .map(js_string)
            .unwrap_or_default();
        if table.engine == "mongodb" {
            check_mongo_pipeline(&text)?;
        } else {
            let dialect = SqlReadOnlyDialect::from_engine(table.engine);
            let sql = check_custom_sql_for_dialect(&text, dialect)?;
            if table.engine == "dataverse" && starts_with_word(sql, "with") {
                return Err(DATAVERSE_NO_WITH_MESSAGE.to_string());
            }
        }
    }

    if is_given(draft, "intervalInMinutes") {
        let is_allowed = match draft.get("intervalInMinutes") {
            Some(Value::Number(minutes)) => minutes.as_f64().is_some_and(|m| {
                DATA_CHECK_INTERVALS_IN_MINUTES
                    .iter()
                    .any(|i| *i as f64 == m)
            }),
            _ => false,
        };
        if !is_allowed {
            let intervals: Vec<String> = DATA_CHECK_INTERVALS_IN_MINUTES
                .iter()
                .map(i64::to_string)
                .collect();
            return Err(format!(
                "A check runs every {} minutes.",
                intervals.join(", ")
            ));
        }
    }

    if let Some(condition) = truthy(draft, "alertCondition") {
        let condition = js_string(condition);
        let threshold = draft.get("alertThreshold").filter(|v| !v.is_null());
        if does_alert_condition_need_threshold(&condition)
            && !threshold.is_some_and(|t| js_number(t).is_finite())
        {
            return Err(format!(
                "\"{condition}\" needs a threshold to compare with."
            ));
        }
    }

    Ok(())
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `text`, past its leading white space, starts with `word` as a whole word, in any
/// case (`/^\s*word\b/i`).
fn starts_with_word(text: &str, word: &str) -> bool {
    let rest = text.trim_start_matches(crate::data_observability::js::is_js_white_space);
    let first: String = rest.chars().take_while(|c| is_word_char(*c)).collect();
    first.eq_ignore_ascii_case(word)
}

/// Takes one `;` and the white space after it off the end of `text` (`/;\s*$/`).
fn without_final_semicolon(text: &str) -> &str {
    let trimmed = text.trim_end_matches(crate::data_observability::js::is_js_white_space);
    trimmed.strip_suffix(';').unwrap_or(text)
}

/// Validates a custom read-only SQL query under `dialect`: one `SELECT` (or `WITH`) statement,
/// no second statement, balanced parentheses, and none of the words that change data or run side
/// effects. Returns the query as it runs: trimmed, without a final `;`.
pub fn check_custom_sql_for_dialect(
    value: &str,
    dialect: SqlReadOnlyDialect,
) -> Result<&str, String> {
    let sql = without_final_semicolon(js_trim(value));
    if sql.is_empty() {
        return Err(CUSTOM_SQL_NO_QUERY.to_string());
    }
    if sql.encode_utf16().count() > MAX_CUSTOM_SQL_LENGTH {
        return Err(CUSTOM_SQL_TOO_LONG.to_string());
    }
    let stripped = strip_sql_comments_and_literals_for_dialect(sql, dialect)?;
    let without_strings = without_final_semicolon(js_trim(&stripped));
    if without_strings.contains(';') {
        return Err(CUSTOM_SQL_NOT_SINGLE_QUERY.to_string());
    }
    if !(starts_with_word(without_strings, "select") || starts_with_word(without_strings, "with")) {
        return Err(CUSTOM_SQL_NOT_A_READ.to_string());
    }
    if !has_balanced_parens(without_strings) {
        return Err(CUSTOM_SQL_UNBALANCED_PARENS.to_string());
    }
    if holds_write_word(without_strings) {
        return Err(CUSTOM_SQL_WRITES.to_string());
    }
    if beyond_one_select(without_strings, dialect).is_some() {
        return Err(CUSTOM_SQL_NOT_SINGLE_QUERY.to_string());
    }
    Ok(sql)
}

/// Whether `value` (at nesting `depth`) holds a forbidden MongoDB pipeline stage or operator
/// (`$out`, `$merge`, `$function`, `$accumulator`, `$where`), or exceeds
/// [`MAX_MONGO_PIPELINE_DEPTH`] (failing closed so deeply nested stages cannot slip past).
pub fn contains_forbidden_mongo_key(value: &Value, depth: usize) -> bool {
    if depth > MAX_MONGO_PIPELINE_DEPTH {
        return true;
    }
    match value {
        Value::Array(items) => items
            .iter()
            .any(|item| contains_forbidden_mongo_key(item, depth + 1)),
        Value::Object(map) => map.iter().any(|(key, item)| {
            let trimmed = key.trim();
            FORBIDDEN_PIPELINE_KEYS
                .iter()
                .any(|forbidden| trimmed.eq_ignore_ascii_case(forbidden))
                || contains_forbidden_mongo_key(item, depth + 1)
        }),
        _ => false,
    }
}

/// `checkMongoPipeline`: a custom check's pipeline is a JSON array of stages, none that writes or
/// runs code.
pub fn check_mongo_pipeline(text: &str) -> Result<Vec<Value>, String> {
    let value = js_trim(text);
    if value.is_empty() {
        return Err(MONGO_NO_PIPELINE.to_string());
    }
    if value.encode_utf16().count() > MAX_CUSTOM_PIPELINE_LENGTH {
        return Err(MONGO_TOO_LONG.to_string());
    }
    let Ok(pipeline) = serde_json::from_str::<Value>(value) else {
        return Err(MONGO_NOT_JSON.to_string());
    };
    let stages = match pipeline {
        Value::Array(stages)
            if !stages.is_empty()
                && stages.len() <= MAX_PIPELINE_STAGES
                && stages.iter().all(Value::is_object) =>
        {
            stages
        }
        _ => {
            return Err(format!(
                "The aggregation pipeline must be an array of 1 to {MAX_PIPELINE_STAGES} stages."
            ))
        }
    };
    if stages
        .iter()
        .any(|stage| contains_forbidden_mongo_key(stage, 1))
    {
        return Err(MONGO_WRITES.to_string());
    }
    Ok(stages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `checkCustomSql`: a custom query is one SELECT (or WITH), with no second statement, balanced
    /// parentheses, and none of the words that change data. Returns the query as it runs: trimmed,
    /// without a final `;`.
    fn check_custom_sql(value: &str) -> Result<&str, String> {
        check_custom_sql_for_dialect(value, SqlReadOnlyDialect::Generic)
    }

    fn draft(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    fn judge(value: Value, engine: &str) -> Result<(), String> {
        let columns = vec!["id".to_string(), "status".to_string(), "region".to_string()];
        let references = |key: &str| (key == "public.customers").then(|| vec!["id".to_string()]);
        validate_data_check(
            &draft(value),
            &DataCheckTableFacts {
                engine,
                columns: &columns,
                reference_columns: &references,
            },
        )
    }

    #[test]
    fn a_check_names_what_it_measures_and_a_column_the_table_has() {
        assert_eq!(
            judge(json!({}), "postgresql"),
            Err("Choose what the check measures.".to_string())
        );
        assert_eq!(
            judge(json!({"checkType": "Null Percent"}), "postgresql"),
            Err("A Null Percent check needs a column.".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Null Percent", "columnName": "total"}),
                "postgresql"
            ),
            Err("The table has no column \"total\".".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Row Count", "segmentColumn": "country"}),
                "postgresql"
            ),
            Err("The table has no column \"country\" to segment by.".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Row Count", "segmentColumn": "region", "intervalInMinutes": 60}),
                "postgresql"
            ),
            Ok(())
        );
        assert_eq!(
            judge(json!({"checkType": "dbt Test"}), "postgresql"),
            Ok(())
        );
    }

    #[test]
    fn each_type_asks_what_it_needs() {
        assert_eq!(
            judge(
                json!({"checkType": "Invalid Percent", "columnName": "status", "acceptedValues": [1]}),
                "postgresql"
            ),
            Err("An Invalid Percent check needs between 1 and 200 accepted values.".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Invalid Percent", "columnName": "status", "acceptedValues": ["open"]}),
                "postgresql"
            ),
            Ok(())
        );
        let format = |pattern: Value, engine: &str| {
            judge(
                json!({"checkType": "Format Mismatch Percent", "columnName": "status", "pattern": pattern}),
                engine,
            )
        };
        assert_eq!(
            format(Value::Null, "postgresql"),
            Err("A Format Mismatch Percent check needs a pattern.".to_string())
        );
        assert_eq!(
            format(json!("^a"), "sqlserver"),
            Err("SQL Server has no regular expressions: use an Invalid Percent check, or Custom SQL with LIKE.".to_string())
        );
        assert_eq!(
            format(json!("^a"), "dataverse"),
            Err(DATAVERSE_NO_REGEX_MESSAGE.to_string())
        );
        assert_eq!(
            format(json!("(a"), "postgresql"),
            Err("The pattern is not a regular expression.".to_string())
        );
        assert_eq!(format(json!("^[a-z]+$"), "postgresql"), Ok(()));
        let orphan = |table: &str, column: &str| {
            judge(
                json!({"checkType": "Orphan Count", "columnName": "id", "referenceTableKey": table, "referenceColumnName": column}),
                "postgresql",
            )
        };
        assert_eq!(
            orphan("", "id"),
            Err("An Orphan Count check needs the table and column it refers to.".to_string())
        );
        assert_eq!(
            orphan("public.users", "id"),
            Err("The database has no table \"public.users\".".to_string())
        );
        assert_eq!(
            orphan("public.customers", "email"),
            Err("\"public.customers\" has no column \"email\".".to_string())
        );
        assert_eq!(orphan("public.customers", "id"), Ok(()));
        assert_eq!(
            judge(json!({"checkType": "Failing Rows", "customSql": "select 1", "segmentColumn": "region"}), "postgresql"),
            Err("A Failing Rows check counts one query's rows, and has no segments. Add the column to the query, or use Custom SQL.".to_string())
        );
    }

    #[test]
    fn a_sample_an_interval_and_an_alert_are_held_to_what_runs() {
        assert_eq!(
            judge(json!({"checkType": "Row Count", "samplePercent": 10}), "postgresql"),
            Err("A Row Count check needs every row: only a check that reads a rate can read a share of them.".to_string())
        );
        assert_eq!(
            judge(json!({"checkType": "Null Percent", "columnName": "id", "samplePercent": 10}), "dataverse"),
            Err("Dataverse's SQL endpoint reads every row: it takes no sample. Leave Sample Percent empty.".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Null Percent", "columnName": "id", "samplePercent": "100"}),
                "postgresql"
            ),
            Err("Sample Percent must be more than 0 and less than 100.".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Null Percent", "columnName": "id", "samplePercent": "12.5"}),
                "postgresql"
            ),
            Ok(())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Row Count", "intervalInMinutes": "60"}),
                "postgresql"
            ),
            Err("A check runs every 15, 60, 360, 1440 minutes.".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Row Count", "alertCondition": "Above"}),
                "postgresql"
            ),
            Err("\"Above\" needs a threshold to compare with.".to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Row Count", "alertCondition": "Below", "alertThreshold": "2.5"}),
                "postgresql"
            ),
            Ok(())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Row Count", "alertCondition": "Unusually High"}),
                "postgresql"
            ),
            Ok(())
        );
    }

    #[test]
    fn a_custom_query_only_reads() {
        assert_eq!(check_custom_sql("  select 1;  "), Ok("select 1"));
        // A lone semicolon is no query: it goes with the end of the text.
        assert_eq!(
            check_custom_sql(" ; "),
            Err(CUSTOM_SQL_NO_QUERY.to_string())
        );
        assert_eq!(check_custom_sql(""), Err(CUSTOM_SQL_NO_QUERY.to_string()));
        assert_eq!(
            check_custom_sql(&format!("select {}", "1".repeat(MAX_CUSTOM_SQL_LENGTH))),
            Err(CUSTOM_SQL_TOO_LONG.to_string())
        );
        assert_eq!(
            check_custom_sql("select 1; select 2"),
            Err(CUSTOM_SQL_NOT_SINGLE_QUERY.to_string())
        );
        assert_eq!(
            check_custom_sql("explain select 1"),
            Err(CUSTOM_SQL_NOT_A_READ.to_string())
        );
        assert_eq!(
            check_custom_sql("select * into t from orders"),
            Err(CUSTOM_SQL_WRITES.to_string())
        );
        assert_eq!(
            check_custom_sql("select xp_cmdshell('x')"),
            Err(CUSTOM_SQL_WRITES.to_string())
        );
        assert_eq!(
            check_custom_sql("select 'drop table; x' as \"update\" from t -- delete\n"),
            Ok("select 'drop table; x' as \"update\" from t -- delete")
        );
        assert_eq!(
            check_custom_sql("select 'it''s' /* a; */ from `t`"),
            Ok("select 'it''s' /* a; */ from `t`")
        );
        // What cannot be read in one way alone is refused in words of its own.
        for (refused, why) in [
            ("select 'a\\'b'", "a backslash"),
            ("select /*! 1 */", "/*!"),
            ("select /* a /* b */", "comment inside a comment"),
            ("select /* open", "does not end"),
            ("select 'open", "does not end"),
            ("select \"open", "does not end"),
            ("select `open", "does not end"),
        ] {
            let said = check_custom_sql(refused).err();
            assert!(
                said.as_ref().is_some_and(|said| said.contains(why)),
                "{refused}: {said:?}"
            );
        }
        assert_eq!(
            judge(
                json!({"checkType": "Custom SQL", "customSql": "WITH a AS (select 1) select * from a"}),
                "dataverse"
            ),
            Err(DATAVERSE_NO_WITH_MESSAGE.to_string())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Custom SQL", "customSql": "select 1"}),
                "dataverse"
            ),
            Ok(())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Custom SQL", "customSql": "select 1) as x union all select 2 -- "}),
                "postgresql"
            ),
            Err(CUSTOM_SQL_UNBALANCED_PARENS.to_string())
        );
        for (query, engine, judged) in [
            (
                "select 1 as a select 2 as b",
                "mssql",
                Err(CUSTOM_SQL_NOT_SINGLE_QUERY),
            ),
            (
                "select 1 as a print 'a'",
                "mssql",
                Err(CUSTOM_SQL_NOT_SINGLE_QUERY),
            ),
            (
                "select [update] from (select 5as [update]) as t",
                "mssql",
                Ok(()),
            ),
            (
                "select $$drop; it's$$ from t -- set\r",
                "postgresql",
                Ok(()),
            ),
        ] {
            assert_eq!(
                judge(
                    json!({"checkType": "Custom SQL", "customSql": query}),
                    engine
                ),
                judged.map_err(str::to_string),
                "{query}"
            );
        }
        // Dialect-specific smuggling payloads are caught by validate_data_check too.
        assert!(judge(
            json!({"checkType": "Custom SQL", "customSql": "SELECT 1 # '\n; DROP TABLE users; # '"}),
            "mysql"
        )
        .is_err());
        assert!(judge(
            json!({"checkType": "Custom SQL", "customSql": "SELECT 1--1; DROP TABLE users"}),
            "mysql"
        )
        .is_err());
        assert!(judge(
            json!({"checkType": "Custom SQL", "customSql": "SELECT $$ ' $$; DROP TABLE users; SELECT 'x'"}),
            "postgresql"
        )
        .is_err());
        assert!(judge(
            json!({"checkType": "Custom SQL", "customSql": "SELECT [a'b] FROM t; DROP TABLE users; SELECT 'x'"}),
            "sqlserver"
        )
        .is_err());
        assert_eq!(
            judge(
                json!({"checkType": "Custom SQL", "customSql": "SELECT data #>> '{a}' FROM orders"}),
                "postgresql"
            ),
            Ok(())
        );
        assert_eq!(
            judge(
                json!({"checkType": "Custom SQL", "customSql": "SELECT COUNT(*) AS [value] FROM [dbo].[orders]"}),
                "sqlserver"
            ),
            Ok(())
        );
        assert_eq!(
            judge(json!({"checkType": "Custom SQL"}), "postgresql"),
            Err(CUSTOM_SQL_NO_QUERY.to_string())
        );
    }

    #[test]
    fn a_mongo_pipeline_is_json_stages_that_only_read() {
        assert_eq!(
            check_mongo_pipeline(" "),
            Err(MONGO_NO_PIPELINE.to_string())
        );
        assert_eq!(
            check_mongo_pipeline(&"x".repeat(10_001)),
            Err(MONGO_TOO_LONG.to_string())
        );
        assert_eq!(check_mongo_pipeline("[{"), Err(MONGO_NOT_JSON.to_string()));
        let stages = "The aggregation pipeline must be an array of 1 to 30 stages.".to_string();
        assert_eq!(check_mongo_pipeline("[]"), Err(stages.clone()));
        assert_eq!(check_mongo_pipeline("[1]"), Err(stages.clone()));
        assert_eq!(check_mongo_pipeline("{}"), Err(stages));
        assert_eq!(
            check_mongo_pipeline(r#"[{"$match": {"$where": "1"}}]"#),
            Err(MONGO_WRITES.to_string())
        );
        assert_eq!(
            check_mongo_pipeline(r#"[{"$count": "value"}]"#).map(|s| s.len()),
            Ok(1)
        );
        assert_eq!(
            judge(
                json!({"checkType": "Failing Rows", "customSql": "[{\"$out\": \"x\"}]"}),
                "mongodb"
            ),
            Err(MONGO_WRITES.to_string())
        );

        // Fail closed past MAX_MONGO_PIPELINE_DEPTH (50): a 52-level nested forbidden operator
        // (and any over-deep benign payload) is refused instead of slipping past.
        for op in ["$out", "$merge", "$function", "$accumulator", "$where"] {
            let mut nested = json!({ op: "evil" });
            for _ in 0..52 {
                nested = json!({ "a": nested });
            }
            let payload = Value::Array(vec![json!({ "$match": nested })]).to_string();
            assert_eq!(
                check_mongo_pipeline(&payload),
                Err(MONGO_WRITES.to_string()),
                "52-level nested {op} must be refused"
            );
        }
        // Case and whitespace variants of forbidden keys are also refused.
        assert_eq!(
            check_mongo_pipeline(r#"[{"$OUT": "x"}]"#),
            Err(MONGO_WRITES.to_string())
        );
        assert_eq!(
            check_mongo_pipeline(r#"[{" $merge ": "x"}]"#),
            Err(MONGO_WRITES.to_string())
        );
    }

    #[test]
    fn formats_and_columns_read_as_node_reads_them() {
        let mut data = draft(json!({"formatPreset": "Email", "pattern": "x"}));
        apply_format_preset(&mut data);
        assert_eq!(
            data.get("pattern"),
            Some(&json!("^[^@ ]+@[^@ ]+[.][^@ ]+$"))
        );
        let mut custom = draft(json!({"formatPreset": "Custom", "pattern": "x"}));
        apply_format_preset(&mut custom);
        assert_eq!(custom.get("pattern"), Some(&json!("x")));
        assert_eq!(format_pattern(None), None);
        assert_eq!(
            read_data_asset_column_names(Some(&json!([
                {"name": "id"}, {"name": ""}, {"name": 5}, "x", {"name": "id"}, {"name": "total"}
            ]))),
            vec!["id".to_string(), "total".to_string()]
        );
        assert!(read_data_asset_column_names(Some(&json!({}))).is_empty());
        assert!(read_data_asset_column_names(None).is_empty());
        assert_eq!(js_number(&json!(null)), 0.0);
        assert_eq!(js_number(&json!(true)), 1.0);
        assert_eq!(js_number(&json!([5])), 5.0);
        assert!(js_number(&json!({})).is_nan());
        assert!(js_number(&json!("x")).is_nan());
    }
}
