//! A filter writes what was asked for a few times, and never a long key once for each of many
//! conditions: what it would hold then is far more than what was sent.

use ou_db_ch::{append_attribute_filters, Statement, StatementGenerator, QUERY_OR_GROUPS_KEY};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

fn filter_of(table: &str, query: &Value) -> Result<Statement, TestError> {
    let table = find_ch_table(table).ok_or("no such table")?;
    let query = query.as_object().cloned().unwrap_or_default();
    Ok(StatementGenerator::new(table, "db").to_where_statement(&query, None)?)
}

/// Whether a filter is refused, with what to change.
fn is_refused(filter: Result<Statement, TestError>) -> bool {
    let error = filter.err().map(|error| error.to_string());
    error.is_some_and(|said| said.contains("The filter is too large. Use fewer conditions"))
}

fn any_value(times: usize) -> Value {
    json!(vec![json!({ "_type": "NotNull" }); times])
}

#[test]
fn a_long_key_is_not_written_once_for_each_of_many_conditions() {
    let key = "k".repeat(20_000);
    let one = json!({ "attributes": { key.as_str(): any_value(1_000) } });
    assert!(is_refused(filter_of("LogItemV3", &one)));

    // Nor in many groups, each of which would do.
    let group = json!({ "attributes": { key.as_str(): any_value(40) } });
    assert!(filter_of("LogItemV3", &group).is_ok());
    let groups = json!({ QUERY_OR_GROUPS_KEY: vec![group; 20] });
    assert!(is_refused(filter_of("LogItemV3", &groups)));
}

#[test]
fn a_long_key_is_not_written_once_for_each_field_beneath_it() {
    let fields: Map<String, Value> = (0..4_000).map(|n| (n.to_string(), json!(0))).collect();
    let nested = json!({ "events": { "k".repeat(20_000): fields } });
    assert!(is_refused(filter_of("SpanItemV3", &nested)));
}

#[test]
fn the_conditions_on_an_attribute_of_a_page_of_telemetry_have_an_end() {
    let filters = json!({ "k".repeat(256): any_value(40_000) });
    let filters = filters.as_object().cloned().unwrap_or_default();
    let mut statement = Statement::new();
    let written = append_attribute_filters(&mut statement, &filters, |_| Ok(()));
    assert!(is_refused(
        written.map(|()| statement).map_err(TestError::from)
    ));
}

/// A long list is one condition, and a page may have hundreds of short ones.
#[test]
fn what_people_ask_for_is_not_too_large() -> TestResult {
    let ids: Vec<String> = (0..25_000)
        .map(|n| format!("00000000-0000-4000-8000-{n:012}"))
        .collect();
    let conditions: Map<String, Value> = (0..1_000)
        .map(|n| (format!("http.request.header.x-{n}"), any_value(3)))
        .collect();
    let query = json!({
        "projectId": "p1",
        "primaryEntityId": { "_type": "Includes", "value": ids },
        "attributes": conditions,
    });
    filter_of("LogItemV3", &query)?;
    let nested: Map<String, Value> = (0..1_000)
        .map(|n| (format!("field-{n}"), json!({ "is": { "set": "yes" } })))
        .collect();
    filter_of("SpanItemV3", &json!({ "events": nested }))?;
    Ok(())
}
