//! A telemetry filter's query as a ClickHouse condition, so the records it matches are counted as
//! ingest matches them (Node's `TelemetryFilterQuerySql`). The query itself is read by
//! [`ou_telemetry::pipelines::compile_filter`], the reader ingest uses: whoever counts what a
//! filter takes goes through [`filter_condition`], so a count never says something else than
//! the filter does.

use ou_db_ch::statement::ParamOptions;
use ou_db_ch::Statement;
use ou_schema_ir::{ChColumnDescriptor, ChTableDescriptor};
use ou_telemetry::pipelines::{CompiledFilter, FilterComparison, FilterOp};
use std::collections::BTreeMap;

/// The attributes map's column type (`TableColumnType.MapStringString`).
const MAP_STRING_STRING: &str = "Map(String, String)";

/// The fields ingest stamps only on a record the filter let through: the filter never reads them.
const STAMPED_AFTER_THE_FILTER: [&str; 3] = ["_id", "createdAt", "retentionDate"];

/// The columns a record of the signal carries when a drop filter reads it, by name: the
/// fields a query names that are no attribute (`getFilterRowColumns`).
pub fn filter_row_columns(
    table: &'static ChTableDescriptor,
) -> BTreeMap<&'static str, &'static ChColumnDescriptor> {
    table
        .columns()
        .iter()
        .filter(|column| {
            !STAMPED_AFTER_THE_FILTER.contains(&column.key) && is_identifier(column.key)
        })
        .map(|column| (column.key, column))
        .collect()
}

/// `/^[A-Za-z_][A-Za-z0-9_]*$/`.
fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// An attribute as the engine reads it: its own key, else `resource.<key>`, else `""`.
fn push_attribute(statement: &mut Statement, key: &str) {
    statement.push_sql("if(mapContains(attributes, ");
    statement.push_text_param(key, ParamOptions::plain());
    statement.push_sql("), attributes[");
    statement.push_text_param(key, ParamOptions::plain());
    statement.push_sql("], attributes[");
    statement.push_text_param(&format!("resource.{key}"), ParamOptions::plain());
    statement.push_sql("])");
}

/// A column's value as the text the engine compares (`String(value)`): a list joins its items
/// with commas, the attributes map is an object. The column's name is the table's own.
fn push_column_text(statement: &mut Statement, column: &ChColumnDescriptor) {
    match column.column_type {
        MAP_STRING_STRING => {
            statement.push_sql("'[object Object]'");
        }
        "Array of Text" => {
            statement.push_sql("arrayStringConcat(");
            statement.push_identifier(column.key);
            statement.push_sql(", ',')");
        }
        "Array of Numbers" | "Array of Big Numbers" | "Array of Decimals" => {
            statement.push_sql("arrayStringConcat(arrayMap(x -> toString(x), ");
            statement.push_identifier(column.key);
            statement.push_sql("), ',')");
        }
        _ => {
            statement.push_sql("toString(");
            statement.push_identifier(column.key);
            statement.push_sql(")");
        }
    }
}

/// What the engine compares a condition's field as (`getRowFieldValue`): `attributes.<key>`
/// and a field the row lacks are attributes, a column with no value is read as the attribute.
fn push_field_text(
    statement: &mut Statement,
    field: &str,
    columns: &BTreeMap<&'static str, &'static ChColumnDescriptor>,
) {
    if let Some(key) = field.strip_prefix("attributes.") {
        push_attribute(statement, key);
        return;
    }
    let Some(column) = columns.get(field) else {
        push_attribute(statement, field);
        return;
    };
    if column.required || column.column_type == MAP_STRING_STRING {
        push_column_text(statement, column);
        return;
    }
    statement.push_sql("ifNull(");
    push_column_text(statement, column);
    statement.push_sql(", ");
    push_attribute(statement, field);
    statement.push_sql(")");
}

fn push_comparison(
    statement: &mut Statement,
    comparison: &FilterComparison,
    columns: &BTreeMap<&'static str, &'static ChColumnDescriptor>,
) {
    let field = comparison.field.as_str();
    match &comparison.op {
        FilterOp::Eq(value) | FilterOp::Ne(value) => {
            statement.push_sql("(");
            push_field_text(statement, field, columns);
            statement.push_sql(if matches!(comparison.op, FilterOp::Eq(_)) {
                " = "
            } else {
                " != "
            });
            statement.push_text_param(value, ParamOptions::plain());
            statement.push_sql(")");
        }
        // A pattern without `%`: the text anywhere, whatever the case.
        FilterOp::LikeSubstring(lowered) => {
            statement.push_sql("(positionCaseInsensitiveUTF8(");
            push_field_text(statement, field, columns);
            statement.push_sql(", ");
            statement.push_text_param(lowered, ParamOptions::plain());
            statement.push_sql(") > 0)");
        }
        // With `%`: the whole value against the very pattern the engine compiled, which RE2
        // reads the same way.
        FilterOp::LikeRegex(_, pattern) => {
            statement.push_sql("match(");
            push_field_text(statement, field, columns);
            statement.push_sql(", ");
            statement.push_text_param(pattern, ParamOptions::plain());
            statement.push_sql(")");
        }
        FilterOp::In(values) => {
            if values.is_empty() {
                statement.push_sql("0");
                return;
            }
            let mut values: Vec<String> = values.iter().cloned().collect();
            values.sort();
            statement.push_sql("has(");
            statement.push_text_array_param(&values, ParamOptions::plain());
            statement.push_sql(", ");
            push_field_text(statement, field, columns);
            statement.push_sql(")");
        }
    }
}

fn push_filter(
    statement: &mut Statement,
    filter: &CompiledFilter,
    columns: &BTreeMap<&'static str, &'static ChColumnDescriptor>,
) {
    match filter {
        CompiledFilter::AlwaysTrue => {
            statement.push_sql("1");
        }
        CompiledFilter::AlwaysFalse => {
            statement.push_sql("0");
        }
        CompiledFilter::Comparison(comparison) => push_comparison(statement, comparison, columns),
        CompiledFilter::And(left, right) | CompiledFilter::Or(left, right) => {
            statement.push_sql("(");
            push_filter(statement, left, columns);
            statement.push_sql(if matches!(filter, CompiledFilter::And(..)) {
                " AND "
            } else {
                " OR "
            });
            push_filter(statement, right, columns);
            statement.push_sql(")");
        }
        CompiledFilter::Not(inner) => {
            statement.push_sql("(NOT ");
            push_filter(statement, inner, columns);
            statement.push_sql(")");
        }
    }
}

/// The condition a record of `table` meets when the filter's query matches it, for a `WHERE` or
/// a `countIf` (`buildTelemetryFilterCondition`).
pub fn filter_condition(table: &'static ChTableDescriptor, filter: &CompiledFilter) -> Statement {
    let mut statement = Statement::from_sql("");
    push_filter(&mut statement, filter, &filter_row_columns(table));
    statement
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_schema_ir::find_ch_table;
    use ou_telemetry::pipelines::compile_filter;

    #[test]
    fn a_query_is_read_as_ingest_reads_it() -> Result<(), String> {
        let logs = find_ch_table("LogItemV3").ok_or("no LogItemV3")?;
        let columns = filter_row_columns(logs);
        for stamped in STAMPED_AFTER_THE_FILTER {
            assert!(!columns.contains_key(stamped), "{stamped}");
        }
        assert!(columns.contains_key("body"));
        assert!(columns.contains_key("severityText"));
        let sql = |query: &str| filter_condition(logs, &compile_filter(query, false)).sql;
        let attribute = sql("attributes.user = 'a'");
        assert!(
            attribute.starts_with("(if(mapContains(attributes, "),
            "{attribute}"
        );
        assert!(attribute.contains(" = "), "{attribute}");
        let column = filter_condition(logs, &compile_filter("severityText != 'DEBUG'", false));
        assert!(column.sql.starts_with("(toString({p"), "{}", column.sql);
        assert!(column.sql.contains(" != "), "{}", column.sql);
        assert!(column.params.values().any(|value| value == "severityText"));
        // A column that may hold no value is read as the attribute in its place.
        let nullable = sql("body = 'x'");
        assert!(nullable.starts_with("(ifNull(toString({p"), "{nullable}");
        let like = sql("body LIKE 'timeout'");
        assert!(like.contains("positionCaseInsensitiveUTF8("), "{like}");
        let pattern = sql("body LIKE 'GET %/health'");
        assert!(pattern.starts_with("match("), "{pattern}");
        let list = sql("severityText IN ('DEBUG', 'TRACE') AND NOT body LIKE 'x'");
        assert!(list.starts_with("(has("), "{list}");
        assert!(list.contains(" AND (NOT "), "{list}");
        assert!(matches!(
            compile_filter("body ! 'x'", false),
            CompiledFilter::AlwaysFalse
        ));
        Ok(())
    }

    #[test]
    fn the_longest_and_deepest_filter_is_written_on_a_servers_stack() -> std::io::Result<()> {
        let filter = format!(
            "{}{}{}",
            "NOT (".repeat(64),
            vec!["body = 'a'"; 1_000].join(" AND "),
            ")".repeat(64)
        );
        let written = ou_testkit::on_a_server_thread(move || {
            let filter = compile_filter(&filter, false);
            find_ch_table("LogItemV3").map(|logs| filter_condition(logs, &filter).sql)
        })?;
        let written = written.unwrap_or_default();
        assert_eq!(written.matches(" AND ").count(), 999, "{written}");
        assert_eq!(written.matches("(NOT ").count(), 64, "{written}");
        Ok(())
    }
}
