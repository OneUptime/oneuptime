//! Statements the generator builds, run on a real ClickHouse
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`) over a few rows written to its tables. Every
//! expected answer is the one Node's `StatementGenerator`,
//! `AttributeFilterStatement` and `AnalyticsDatabaseService` give for the
//! same request on the same rows: the ids of the rows they read, or the words
//! they refuse the request with.

use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    append_attribute_filters, pattern_for_clickhouse, ChParamType, ClickHouseClient,
    ClickHouseError, CountRequest, FindRequest, QuerySettings, Statement, StatementGenerator,
    BOUND_WATCHLIST_OP_TYPE, QUERY_OR_GROUPS_KEY,
};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Six logs of two projects, with blank, null and missing values where a
/// filter could trip on them.
const LOGS: &str = r#"{"_id":"l1","projectId":"p1","primaryEntityId":"svc-a","primaryEntityType":"Service","time":"2026-05-14 10:00:00.000000000","timeUnixNano":1778752800000000000,"severityText":"ERROR","severityNumber":17,"attributes":{"k8s.pod":"api-1","http.status":"500","Env":"prod"},"entityKeys":["ek-a"],"traceId":"t1","spanId":"s1","body":"disk full on host-a","flags":1,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:00:00"}
{"_id":"l2","projectId":"p1","primaryEntityId":"svc-a","primaryEntityType":"Service","time":"2026-05-14 10:05:00.000000000","timeUnixNano":1778753100000000000,"severityText":"WARN","severityNumber":13,"attributes":{"k8s.pod":"api-2","http.status":"404"},"entityKeys":["ek-b","ek-a"],"traceId":"t2","spanId":"s2","body":"slow request 50% of the time","flags":null,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:05:00"}
{"_id":"l3","projectId":"p1","primaryEntityId":"svc-b","primaryEntityType":null,"time":"2026-05-14 10:10:00.000000000","timeUnixNano":1778753400000000000,"severityText":"INFO","severityNumber":9,"attributes":{},"entityKeys":[],"traceId":null,"spanId":null,"body":null,"flags":0,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:10:00"}
{"_id":"l4","projectId":"p1","primaryEntityId":"svc-b","primaryEntityType":"Host","time":"2026-05-14 10:15:00.000000000","timeUnixNano":1778753700000000000,"severityText":"","severityNumber":0,"attributes":{"env":"dev","http.status":"abc","k8s.pod":""},"entityKeys":["[HASHED:0123456789abcdef]"],"traceId":"","spanId":"","body":"","flags":null,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:15:00"}
{"_id":"l5","projectId":"p1","primaryEntityId":"svc-a","primaryEntityType":"Service","time":"2026-05-14 10:20:00.000000000","timeUnixNano":1778754000000000000,"severityText":"DEBUG","severityNumber":5,"attributes":{"user":"[HASHED:0123456789abcdef]","http.status":"200","path":"/a_b%c"},"entityKeys":["ek-c"],"traceId":"t5","spanId":"s5","body":"user [HASHED:0123456789abcdef] signed in via ../../login","flags":2,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:20:00"}
{"_id":"l6","projectId":"p2","primaryEntityId":"svc-z","primaryEntityType":"Service","time":"2026-05-14 10:25:00.000000000","timeUnixNano":1778754300000000000,"severityText":"ERROR","severityNumber":17,"attributes":{"k8s.pod":"api-1"},"entityKeys":["ek-a"],"traceId":"t6","spanId":"s6","body":"other project","flags":3,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:25:00"}
"#;

/// Three occurrences of two exceptions, raised by the spans of l1, l5 and l2.
const EXCEPTIONS: &str = r#"{"_id":"e1","projectId":"p1","fingerprint":"fp1","traceId":"t1","spanId":"s1","time":"2026-05-14 10:00:00.000000000","timeUnixNano":1778752800000000000,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:00:00","primaryEntityId":"svc-a"}
{"_id":"e2","projectId":"p1","fingerprint":"fp1","traceId":"t5","spanId":"s5","time":"2026-05-14 10:20:00.000000000","timeUnixNano":1778754000000000000,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:20:00","primaryEntityId":"svc-a"}
{"_id":"e3","projectId":"p1","fingerprint":"fp2","traceId":"t2","spanId":"s2","time":"2026-05-14 10:05:00.000000000","timeUnixNano":1778753100000000000,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:05:00","primaryEntityId":"svc-a"}
"#;

/// Monitor logs whose bodies are JSON objects, and one that is not.
const MONITOR_LOGS: &str = r#"{"_id":"m1","projectId":"p1","monitorId":"mon1","time":"2026-05-14 10:00:00.000000000","logBody":"{\"a\":\"x\",\"n\":0,\"m\":5,\"t\":true}","retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:00:00"}
{"_id":"m2","projectId":"p1","monitorId":"mon1","time":"2026-05-14 10:01:00.000000000","logBody":"{\"a\":\"y\",\"n\":1}","retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:01:00"}
{"_id":"m3","projectId":"p1","monitorId":"mon1","time":"2026-05-14 10:02:00.000000000","logBody":"{\"a\":\"x\",\"n\":2,\"t\":false}","retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:02:00"}
{"_id":"m4","projectId":"p1","monitorId":"mon1","time":"2026-05-14 10:03:00.000000000","logBody":"text","retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:03:00"}
"#;

/// Cloud costs tagged by team, one without tags: a map with no key column.
const COSTS: &str = r#"{"_id":"c1","projectId":"p1","day":"2026-05-14 00:00:00","tags":{"team":"core"},"cost":1.5,"createdAt":"2026-05-14 00:00:00","readAt":"2026-05-14 00:00:00"}
{"_id":"c2","projectId":"p1","day":"2026-05-14 00:00:00","tags":{"team":"edge"},"cost":2.5,"createdAt":"2026-05-14 00:00:00","readAt":"2026-05-14 00:00:00"}
{"_id":"c3","projectId":"p1","day":"2026-05-14 00:00:00","tags":{},"cost":3.5,"createdAt":"2026-05-14 00:00:00","readAt":"2026-05-14 00:00:00"}
"#;

/// What a filter answers: the ids of the rows it reads, in order, or the
/// words it is refused with (a `BadQuery` here, a `BadDataException` in Node).
#[derive(Debug, PartialEq)]
enum Answer {
    Reads(Vec<String>),
    Refuses(String),
}

fn reads(ids: &[&str]) -> Answer {
    Answer::Reads(ids.iter().map(ToString::to_string).collect())
}

fn refuses(words: &str) -> Answer {
    Answer::Refuses(words.to_string())
}

fn as_map(value: Value) -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "expected a JSON object".into())
}

/// The ids of `table`'s rows that `filter` keeps, or the words it was refused
/// with. Any other failure fails the test.
async fn read_ids(
    client: &ClickHouseClient,
    database: &str,
    table: &str,
    filter: Result<Statement, ClickHouseError>,
) -> Result<Answer, ClickHouseError> {
    let filter = match filter {
        Ok(filter) => filter,
        Err(ClickHouseError::BadQuery(words)) => return Ok(Answer::Refuses(words)),
        Err(other) => return Err(other),
    };
    let mut statement = Statement::from_sql("SELECT _id FROM ");
    statement.push_identifier(database);
    statement.push_sql(".");
    statement.push_identifier(table);
    statement.push_sql(" WHERE TRUE");
    statement.append(&filter);
    statement.push_sql(" ORDER BY _id");
    let rows = client
        .query_statement_json_values(&statement, &QuerySettings::for_find())
        .await?;
    Ok(Answer::Reads(
        rows.iter()
            .filter_map(|row| row["_id"].as_str().map(ToString::to_string))
            .collect(),
    ))
}

/// Filters on a table's columns (`to_where_statement`): the table, the
/// query, and what Node reads with it.
fn column_filters() -> Vec<(&'static str, &'static str, Value, Answer)> {
    vec![
        (
            "a tagged ObjectID",
            "LogItemV3",
            json!({"projectId": {"_type": "ObjectID", "value": "p1"}}),
            reads(&["l1", "l2", "l3", "l4", "l5"]),
        ),
        (
            "IsNull on a text column",
            "LogItemV3",
            json!({"body": {"_type": "IsNull"}}),
            reads(&["l3", "l4"]),
        ),
        (
            "NotNull on a nullable number",
            "LogItemV3",
            json!({"flags": {"_type": "NotNull"}}),
            reads(&["l1", "l3", "l5", "l6"]),
        ),
        (
            "a hashed glob on an array of text",
            "LogItemV3",
            json!({"entityKeys": {"_type": "Wildcard", "value": ["[HASHED:0123456789abcdef]*"]}}),
            reads(&["l4"]),
        ),
        (
            "two globs",
            "LogItemV3",
            json!({"body": {"_type": "Wildcard", "value": ["disk*", "*project"]}}),
            reads(&["l1", "l6"]),
        ),
        (
            "IncludesNone of no list",
            "LogItemV3",
            json!({"severityText": {"_type": "IncludesNone", "value": "ERROR"}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "IncludesNone of an empty list",
            "LogItemV3",
            json!({"severityText": {"_type": "IncludesNone", "value": []}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "IncludesNoneOrNull of no list",
            "LogItemV3",
            json!({"body": {"_type": "IncludesNoneOrNull", "value": "x"}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "IncludesNone of no list on a map key",
            "LogItemV3",
            json!({"attributes": {"k8s.pod": {"_type": "IncludesNone", "value": "api-1"}}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "a map Wildcard of no glob",
            "LogItemV3",
            json!({"attributes": {"k8s.pod": {"_type": "Wildcard", "value": []}}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "two globs on a map key",
            "LogItemV3",
            json!({"attributes": {"k8s.pod": {"_type": "Wildcard", "value": ["api-1", "*-2"]}}}),
            reads(&["l1", "l2", "l6"]),
        ),
        (
            "EqualTo on a map key",
            "LogItemV3",
            json!({"attributes": {"k8s.pod": {"_type": "EqualTo", "value": "api-1"}}}),
            reads(&["l1", "l6"]),
        ),
        (
            "GreaterThan a number on a map key",
            "LogItemV3",
            json!({"attributes": {"http.status": {"_type": "GreaterThan", "value": 404}}}),
            reads(&["l1"]),
        ),
        (
            "LessThanOrEqual a text number on a map key",
            "LogItemV3",
            json!({"attributes": {"http.status": {"_type": "LessThanOrEqual", "value": "404"}}}),
            reads(&["l2", "l5"]),
        ),
        (
            "a tagged ObjectID on a map key",
            "LogItemV3",
            json!({"attributes": {"k8s.pod": {"_type": "ObjectID", "value": "api-1"}}}),
            reads(&["l1", "l6"]),
        ),
        (
            "a map with no key column",
            "CloudCostV1",
            json!({"tags": {"team": "core"}}),
            reads(&["c1"]),
        ),
        (
            "NotEqual on a map with no key column",
            "CloudCostV1",
            json!({"tags": {"team": {"_type": "NotEqual", "value": "core"}}}),
            reads(&["c2", "c3"]),
        ),
        (
            "an entity scope that is no map",
            "LogItemV3",
            json!({"entityScope": "x"}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "an entity scope of no keys",
            "LogItemV3",
            json!({"entityScope": {"entityKeys": []}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "resource scopes that are no list",
            "LogItemV3",
            json!({"resourceEntityScopes": "x"}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "resource scopes with an entry that is no map",
            "LogItemV3",
            json!({"resourceEntityScopes": ["x", {"entityIds": ["svc-b"]}]}),
            reads(&["l3", "l4"]),
        ),
        (
            "an exception scope at a tagged time",
            "LogItemV3",
            json!({"projectId": "p1", "exceptionScope": {"fingerprint": "fp1"}, "time": {"_type": "DateTime", "value": "2026-05-14T10:00:00.000Z"}}),
            reads(&["l1"]),
        ),
        (
            "an exception scope at a bare time",
            "LogItemV3",
            json!({"projectId": "p1", "exceptionScope": {"fingerprint": "fp1"}, "time": "2026-05-14 10:00:00"}),
            reads(&["l1"]),
        ),
        (
            "an exception scope after a time written as text",
            "LogItemV3",
            json!({"projectId": "p1", "exceptionScope": {"fingerprint": "fp1"}, "time": {"_type": "GreaterThan", "value": "2026-05-14T10:10:00.000Z"}}),
            reads(&["l5"]),
        ),
        (
            "an exception scope before a time written as text",
            "LogItemV3",
            json!({"projectId": "p1", "exceptionScope": {"fingerprint": "fp1"}, "time": {"_type": "LessThan", "value": "2026-05-14T10:10:00.000Z"}}),
            reads(&["l1"]),
        ),
        (
            "a JSON body holding a zero",
            "MonitorLogV4",
            json!({"logBody": {"a": "x", "n": 0}}),
            reads(&["m1", "m3"]),
        ),
        (
            "a JSON body holding true",
            "MonitorLogV4",
            json!({"logBody": {"a": "x", "t": true}}),
            reads(&["m1"]),
        ),
        (
            "a JSON body holding a number",
            "MonitorLogV4",
            json!({"logBody": {"n": 2}}),
            reads(&["m3"]),
        ),
        (
            "IncludesNone on a map key keeps the rows without the key",
            "LogItemV3",
            json!({"attributes": {"k8s.pod": {"_type": "IncludesNone", "value": ["api-1"]}}}),
            reads(&["l2", "l3", "l4", "l5"]),
        ),
        (
            "a MultiSearch in a list of operators",
            "LogItemV3",
            json!({"severityText": [{"_type": "MultiSearch", "value": "full", "fields": ["body"]}]}),
            reads(&["l1"]),
        ),
        (
            "a MultiSearch in a list of operators on a map",
            "LogItemV3",
            json!({"attributes": [{"_type": "MultiSearch", "value": "slow", "fields": ["body"]}]}),
            reads(&["l2"]),
        ),
        (
            "a MultiSearch beside a NotEqual",
            "LogItemV3",
            json!({"severityText": [{"_type": "MultiSearch", "value": "o", "fields": ["body"]}, {"_type": "NotEqual", "value": "WARN"}]}),
            reads(&["l1", "l5", "l6"]),
        ),
        (
            "an empty list of globs is no filter",
            "LogItemV3",
            json!({"body": {"_type": "Wildcard", "value": []}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "a blank glob beside another",
            "LogItemV3",
            json!({"body": {"_type": "Wildcard", "value": ["", "disk*"]}}),
            reads(&["l1", "l4"]),
        ),
        (
            "a blank glob",
            "LogItemV3",
            json!({"body": {"_type": "Wildcard", "value": ""}}),
            reads(&["l4"]),
        ),
        (
            "a null glob",
            "LogItemV3",
            json!({"body": {"_type": "Wildcard", "value": null}}),
            reads(&["l4"]),
        ),
        (
            "a false glob",
            "LogItemV3",
            json!({"body": {"_type": "Wildcard", "value": false}}),
            reads(&["l4"]),
        ),
        (
            "a zero glob",
            "LogItemV3",
            json!({"body": {"_type": "Wildcard", "value": 0}}),
            reads(&["l4"]),
        ),
        (
            "a blank glob on a map key",
            "LogItemV3",
            json!({"attributes": {"k8s.pod": {"_type": "Wildcard", "value": [""]}}}),
            reads(&["l4"]),
        ),
        (
            "a null entry among NotWildcard globs",
            "LogItemV3",
            json!({"body": {"_type": "NotWildcard", "value": [null, "disk*"]}}),
            reads(&["l2", "l3", "l5", "l6"]),
        ),
        (
            "a blank glob on an array of text",
            "LogItemV3",
            json!({"entityKeys": {"_type": "Wildcard", "value": [""]}}),
            reads(&[]),
        ),
        (
            "a list on an array of text is the array equal to it",
            "LogItemV3",
            json!({"entityKeys": ["ek-b", "ek-a"]}),
            reads(&["l2"]),
        ),
        (
            "an $or group mixing a whole project with a narrowed project",
            "LogItemV3",
            json!({
                "projectId": {"_type": "Includes", "value": ["p1", "p2"]},
                QUERY_OR_GROUPS_KEY: [
                    {"projectId": "p1", "primaryEntityId": {"_type": "Includes", "value": ["svc-b"]}},
                    {"projectId": "p2"}
                ]
            }),
            reads(&["l3", "l4", "l6"]),
        ),
        (
            "an $or group with a whole project and a blocked entity in the other",
            "LogItemV3",
            json!({
                "projectId": {"_type": "Includes", "value": ["p1", "p2"]},
                QUERY_OR_GROUPS_KEY: [
                    {"projectId": "p1", "primaryEntityId": {"_type": "IncludesNone", "value": ["svc-b"]}},
                    {"projectId": "p2", "primaryEntityId": {"_type": "Includes", "value": ["svc-z"]}}
                ]
            }),
            reads(&["l1", "l2", "l5", "l6"]),
        ),
        (
            "an empty $or group matches nothing",
            "LogItemV3",
            json!({QUERY_OR_GROUPS_KEY: []}),
            reads(&[]),
        ),
    ]
}

/// Filters on a map of attributes (`append_attribute_filters`), and what
/// Node's `AttributeFilterStatement` reads with them. Node had no answer for
/// several conditions on one attribute, the first ones here (#18819).
fn attribute_filters() -> Vec<(&'static str, Value, Answer)> {
    vec![
        (
            "a range",
            json!({"http.status": [
                {"_type": "GreaterThan", "value": 200},
                {"_type": "LessThanOrEqual", "value": 499},
            ]}),
            reads(&["l2"]),
        ),
        (
            "a pattern with two sides",
            json!({"k8s.pod": [
                {"_type": "Wildcard", "value": ["api-*"]},
                {"_type": "Wildcard", "value": ["*-1"]},
            ]}),
            reads(&["l1", "l6"]),
        ),
        (
            "a value left out of a range",
            json!({"http.status": [
                {"_type": "GreaterThanOrEqual", "value": 200},
                {"_type": "NotEqual", "value": "404"},
            ]}),
            reads(&["l1", "l5"]),
        ),
        (
            "a value and a range that ends before it",
            json!({"http.status": [
                {"_type": "EqualTo", "value": "500"},
                {"_type": "LessThan", "value": 500},
            ]}),
            reads(&[]),
        ),
        (
            "a list of values, any of which a row may have",
            json!({"http.status": ["404", 200]}),
            reads(&["l2", "l5"]),
        ),
        (
            "a value among operators",
            json!({"http.status": [{"_type": "GreaterThan", "value": 200}, "404"]}),
            refuses("Invalid value in the attribute filter for \"http.status\""),
        ),
        (
            "NotEqual a blank",
            json!({"k8s.pod": {"_type": "NotEqual", "value": ""}}),
            reads(&["l1", "l2", "l6"]),
        ),
        (
            "a Wildcard of no glob",
            json!({"k8s.pod": {"_type": "Wildcard", "value": []}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        (
            "a hashed glob",
            json!({"user": {"_type": "Wildcard", "value": ["[HASHED:0123456789abcdef]*"]}}),
            reads(&["l5"]),
        ),
        (
            "a blank glob beside another",
            json!({"k8s.pod": {"_type": "Wildcard", "value": ["", "api-*"]}}),
            reads(&["l1", "l2", "l6"]),
        ),
        (
            "one glob that is no list",
            json!({"k8s.pod": {"_type": "Wildcard", "value": "api-*"}}),
            reads(&["l1", "l2", "l6"]),
        ),
        (
            "Includes of no list",
            json!({"k8s.pod": {"_type": "Includes", "value": "api-1"}}),
            reads(&["l1", "l2", "l3", "l4", "l5", "l6"]),
        ),
        ("a bare number", json!({"http.status": 404}), reads(&["l2"])),
        (
            "51 globs",
            json!({"k8s.pod": {"_type": "Wildcard", "value": (0..51).map(|i| format!("a{i}")).collect::<Vec<_>>()}}),
            refuses("The attribute filter for \"k8s.pod\" has more than 50 patterns"),
        ),
        (
            "GreaterThan white space, which Number() reads as 0",
            json!({"http.status": {"_type": "GreaterThan", "value": "  "}}),
            reads(&["l1", "l2", "l5"]),
        ),
        (
            "GreaterThan true, which Number() reads as 1",
            json!({"http.status": {"_type": "GreaterThan", "value": true}}),
            reads(&["l1", "l2", "l5"]),
        ),
        (
            "GreaterThan false, which Number() reads as 0",
            json!({"http.status": {"_type": "GreaterThan", "value": false}}),
            reads(&["l1", "l2", "l5"]),
        ),
        (
            "GreaterThan a hex number",
            json!({"http.status": {"_type": "GreaterThan", "value": "0x1F"}}),
            reads(&["l1", "l2", "l5"]),
        ),
        (
            "LessThan an exponent in white space",
            json!({"http.status": {"_type": "LessThan", "value": " 4.5e2 "}}),
            reads(&["l2", "l5"]),
        ),
        (
            "GreaterThanOrEqual a binary number",
            json!({"http.status": {"_type": "GreaterThanOrEqual", "value": "0b11001000"}}),
            reads(&["l1", "l2", "l5"]),
        ),
        (
            "LessThanOrEqual an octal number",
            json!({"http.status": {"_type": "LessThanOrEqual", "value": "0o620"}}),
            reads(&["l5"]),
        ),
        (
            "LessThan a signed number",
            json!({"http.status": {"_type": "LessThan", "value": "+250"}}),
            reads(&["l5"]),
        ),
        (
            "GreaterThan text",
            json!({"http.status": {"_type": "GreaterThan", "value": "abc"}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "GreaterThan a hex prefix alone",
            json!({"http.status": {"_type": "GreaterThan", "value": "0x"}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "GreaterThan a bad hex digit",
            json!({"http.status": {"_type": "GreaterThan", "value": "0x1G"}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "GreaterThan Infinity",
            json!({"http.status": {"_type": "GreaterThan", "value": "Infinity"}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "LessThan -Infinity",
            json!({"http.status": {"_type": "LessThan", "value": "-Infinity"}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "GreaterThan nothing",
            json!({"http.status": {"_type": "GreaterThan"}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "GreaterThan a blank",
            json!({"http.status": {"_type": "GreaterThan", "value": ""}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "GreaterThan inf",
            json!({"http.status": {"_type": "GreaterThan", "value": "inf"}}),
            refuses("The attribute filter for \"http.status\" needs a numeric value"),
        ),
        (
            "GreaterThan a list",
            json!({"http.status": {"_type": "GreaterThan", "value": []}}),
            refuses("Invalid value in the attribute filter for \"http.status\""),
        ),
        (
            "GreaterThan a map",
            json!({"http.status": {"_type": "GreaterThan", "value": {"a": 1}}}),
            refuses("Invalid value in the attribute filter for \"http.status\""),
        ),
        (
            "EqualTo a list",
            json!({"k8s.pod": {"_type": "EqualTo", "value": ["api-1"]}}),
            refuses("Invalid value in the attribute filter for \"k8s.pod\""),
        ),
        (
            "Includes a map",
            json!({"k8s.pod": {"_type": "Includes", "value": ["api-1", {"x": 1}]}}),
            refuses("Invalid value in the attribute filter for \"k8s.pod\""),
        ),
        (
            "a Wildcard of a nested list",
            json!({"k8s.pod": {"_type": "Wildcard", "value": [["a"]]}}),
            refuses("Invalid value in the attribute filter for \"k8s.pod\""),
        ),
        (
            "an operator Node has not",
            json!({"k8s.pod": {"_type": "Bogus"}}),
            refuses("Unsupported attribute filter for \"k8s.pod\""),
        ),
        (
            "EqualTo a tagged value",
            json!({"k8s.pod": {"_type": "EqualTo", "value": {"_type": "ObjectID", "value": "api-1"}}}),
            refuses("Invalid value in the attribute filter for \"k8s.pod\""),
        ),
    ]
}

#[tokio::test]
async fn filters_and_buckets_answer_as_node_does() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let database = db.database();
    for (table, rows) in [
        ("LogItemV3Local", LOGS),
        ("ExceptionItemV3Local", EXCEPTIONS),
        ("MonitorLogV4Local", MONITOR_LOGS),
        ("CloudCostV1Local", COSTS),
    ] {
        client
            .insert_json_each_row_bytes(table, rows.as_bytes())
            .await?;
    }

    let mut wrong = Vec::new();
    for (name, table, query, node) in column_filters() {
        let descriptor = find_ch_table(table).ok_or("no such table")?;
        let filter =
            StatementGenerator::new(descriptor, database).to_where_statement(&as_map(query)?, None);
        let rust = read_ids(&client, database, table, filter).await?;
        if rust != node {
            wrong.push(format!("{name}: Node {node:?}, Rust {rust:?}"));
        }
    }
    for (name, attributes, node) in attribute_filters() {
        let mut filter = Statement::new();
        let built = append_attribute_filters(&mut filter, &as_map(attributes)?, |_| Ok(()))
            .map(|()| filter);
        let rust = read_ids(&client, database, "LogItemV3", built).await?;
        if rust != node {
            wrong.push(format!("attributes, {name}: Node {node:?}, Rust {rust:?}"));
        }
    }

    // Logs counted by calendar bucket: in a zone, UTC too, a bucket is the
    // DateTime of its midnight, as Node's buildBucketTimestampStatement
    // answers; with no zone, a week, a month or a year is a Date.
    use chrono::{TimeZone, Utc};
    use ou_db_ch::{AggregateRequest, AggregationInterval, AggregationType, SortOrder};

    /// A count as ClickHouse writes it, quoted or not.
    fn whole(value: &Value) -> Option<u64> {
        value
            .as_u64()
            .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
    }

    let logs = StatementGenerator::new(find_ch_table("LogItemV3").ok_or("no logs")?, database);
    let start = Utc
        .with_ymd_and_hms(2026, 5, 1, 0, 0, 0)
        .single()
        .ok_or("start")?;
    let end = Utc
        .with_ymd_and_hms(2026, 6, 1, 0, 0, 0)
        .single()
        .ok_or("end")?;
    for (interval, timezone, node_bucket) in [
        (
            AggregationInterval::Week,
            Some("UTC"),
            "2026-05-11 00:00:00",
        ),
        (
            AggregationInterval::Month,
            Some("Etc/UTC"),
            "2026-05-01 00:00:00",
        ),
        (AggregationInterval::Day, None, "2026-05-14 00:00:00"),
        (AggregationInterval::Week, None, "2026-05-11"),
        (AggregationInterval::Month, None, "2026-05-01"),
        (AggregationInterval::Year, None, "2026-01-01"),
    ] {
        let compiled = logs.to_aggregate_statement(&AggregateRequest {
            query: as_map(json!({
                "projectId": "p1",
                "time": {
                    "_type": "InBetween",
                    "startValue": {"_type": "DateTime", "value": "2026-05-01T00:00:00.000Z"},
                    "endValue": {"_type": "DateTime", "value": "2026-06-01T00:00:00.000Z"},
                },
            }))?,
            start_timestamp: start,
            end_timestamp: end,
            aggregation_type: AggregationType::Count,
            aggregate_column_name: "severityNumber".to_string(),
            aggregation_timestamp_column_name: "time".to_string(),
            aggregation_interval: Some(interval),
            timezone: timezone.map(ToString::to_string),
            group_by: Vec::new(),
            group_by_attribute_keys: Vec::new(),
            include_sample_attributes: false,
            top_k: None,
            sort: vec![("time".to_string(), SortOrder::Asc)],
            limit: 100,
            skip: 0,
        })?;
        let rows = client
            .query_statement_json_values(&compiled.statement, &compiled.settings)
            .await?;
        let rust: Vec<(Option<&str>, Option<u64>)> = rows
            .iter()
            .map(|row| (row["time"].as_str(), whole(&row["severityNumber"])))
            .collect();
        if rust != [(Some(node_bucket), Some(5))] {
            wrong.push(format!(
                "a {interval:?} in {timezone:?}: Node [({node_bucket:?}, 5)], Rust {rust:?}"
            ));
        }
    }

    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A JSON field and a list of numbers can be asked whether they hold anything, and a number is
/// found by all of its digits: a time in nanoseconds has more of them than an `f64` holds.
#[tokio::test]
async fn fields_without_a_value_and_long_numbers_are_found() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let database = db.database();
    let first = 1_778_752_800_000_000_001_u64;
    let is_null = json!({ "_type": "IsNull" });
    let not_null = json!({ "_type": "NotNull" });
    for (table, field, values, filters) in [
        (
            "MonitorLogV4",
            "logBody",
            [json!("{}"), json!(""), json!("{\"a\":1}")],
            [
                (is_null.clone(), reads(&["r1", "r2"])),
                (not_null.clone(), reads(&["r3"])),
            ],
        ),
        (
            "MetricItemV3",
            "bucketCounts",
            [json!([]), json!([]), json!([1, 2])],
            [(is_null, reads(&["r1", "r2"])), (not_null, reads(&["r3"]))],
        ),
        (
            "LogItemV3",
            "timeUnixNano",
            [json!(first), json!(first + 1), json!(first + 2)],
            [
                (json!(first), reads(&["r1"])),
                (
                    json!({ "_type": "GreaterThan", "value": first.to_string() }),
                    reads(&["r2", "r3"]),
                ),
            ],
        ),
    ] {
        let rows: String = ["r1", "r2", "r3"]
            .into_iter()
            .zip(values)
            .map(|(id, value)| {
                let mut row = json!({
                    "_id": id,
                    "projectId": "p1",
                    "time": "2026-05-14 10:00:00.000000000",
                    "createdAt": "2026-05-14 10:00:00",
                    "retentionDate": "2099-01-01 00:00:00",
                });
                row[field] = value;
                format!("{row}\n")
            })
            .collect();
        client
            .insert_json_each_row_bytes(&format!("{table}Local"), rows.as_bytes())
            .await?;
        let generator = StatementGenerator::new(find_ch_table(table).ok_or("no table")?, database);
        for (asked, found) in filters {
            let filter = generator.to_where_statement(&as_map(json!({ field: asked }))?, None);
            let answer = read_ids(&client, database, table, filter).await?;
            assert_eq!(answer, found, "{table}.{field}: {asked}");
        }
    }
    Ok(())
}

/// A key that a row does not have is read as its resource's, however it is asked for, and a list
/// of the rows takes the same ones as a chart of them. Node read the row's own key alone.
#[tokio::test]
async fn a_filter_reads_the_attributes_of_the_resource() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let database = db.database();
    let log = |id: &str, attributes: Value| {
        json!({
            "_id": id,
            "projectId": "p1",
            "primaryEntityId": "svc-a",
            "time": "2026-05-14 10:00:00.000000000",
            "attributeKeys": attributes.as_object().map(|map| map.keys().collect::<Vec<_>>()),
            "attributes": attributes,
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": "2026-05-14 10:00:00",
        })
        .to_string()
    };
    let logs = [
        log("none", json!({ "http.method": "GET" })),
        log(
            "own",
            json!({
                "service.name": "payments", "resource.service.name": "checkout",
                "host.cpus": "2", "resource.host.cpus": "8",
            }),
        ),
        log(
            "resource",
            json!({ "resource.service.name": "checkout", "resource.host.cpus": "8" }),
        ),
    ];
    client
        .insert_json_each_row_bytes("LogItemV3Local", logs.join("\n").as_bytes())
        .await?;

    let generator = StatementGenerator::new(find_ch_table("LogItemV3").ok_or("no logs")?, database);
    let asked = |operator: &str, value: Value| json!({ "_type": operator, "value": value });
    for (key, filter, found) in [
        ("service.name", json!("checkout"), &["resource"][..]),
        (
            "service.name",
            asked("Includes", json!(["checkout", "payments"])),
            &["own", "resource"],
        ),
        (
            "service.name",
            asked("NotEqual", json!("checkout")),
            &["none", "own"],
        ),
        (
            "service.name",
            asked("IncludesNone", json!(["checkout"])),
            &["none", "own"],
        ),
        (
            "service.name",
            asked("Search", json!("HECK")),
            &["resource"],
        ),
        (
            "service.name",
            asked("NotContains", json!("heck")),
            &["none", "own"],
        ),
        (
            "service.name",
            asked("Wildcard", json!(["check*"])),
            &["resource"],
        ),
        ("service.name", asked("IsNull", json!(null)), &["none"]),
        (
            "service.name",
            asked("NotNull", json!(null)),
            &["own", "resource"],
        ),
        ("host.cpus", asked("GreaterThan", json!(4)), &["resource"]),
        // Who names the resource asks what it says, whatever the row says itself.
        (
            "resource.service.name",
            json!("checkout"),
            &["own", "resource"],
        ),
    ] {
        let attributes = as_map(json!({ key: filter }))?;
        let listed =
            generator.to_where_statement(&as_map(json!({ "attributes": attributes }))?, None);
        let mut charted = Statement::new();
        append_attribute_filters(&mut charted, &attributes, |_| Ok(()))?;
        for (way, statement) in [("listed", listed), ("charted", Ok(charted))] {
            let answer = read_ids(&client, database, "LogItemV3", statement).await?;
            assert_eq!(answer, reads(found), "{way}: {attributes:?}");
        }
    }

    // What only a list is asked.
    for (key, filter, found) in [
        (
            "service.name",
            asked("EqualToOrNull", json!("checkout")),
            &["none", "resource"][..],
        ),
        (
            "service.name",
            asked("NotEqualOrNull", json!("checkout")),
            &["none", "own"],
        ),
        (
            "service.name",
            asked("IncludesNoneOrNull", json!(["checkout"])),
            &["none", "own"],
        ),
        (
            "host.cpus",
            json!({ "_type": "InBetween", "startValue": 4, "endValue": 8 }),
            &["resource"],
        ),
    ] {
        let query = as_map(json!({ "attributes": { key: filter } }))?;
        let statement = generator.to_where_statement(&query, None);
        let answer = read_ids(&client, database, "LogItemV3", statement).await?;
        assert_eq!(answer, reads(found), "{query:?}");
    }
    Ok(())
}

/// Live ClickHouse verification of `__BoundWatchlist` predicates on
/// `SecurityEventItemV1` (exact case-insensitive values, wildcards, IPv4/IPv6
/// CIDR ranges, array columns, map attributes, negation, and
/// `ThreatIntelIndicatorItemV1` live subqueries).
#[tokio::test]
async fn bound_watchlist_predicates_match_live_clickhouse() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let database = db.database();

    let sec_rows = concat!(
        r#"{"_id":"s1","projectId":"p1","primaryEntityId":"svc-a","time":"2026-05-14 10:00:00.000000000","principalIp":"203.0.113.10","principalHost":"API.Evil.Example","observables":["alpha","bad-ioc"],"attributes":{"client.ip":"198.51.100.77"},"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:00:00"}"#,
        "\n",
        r#"{"_id":"s2","projectId":"p1","primaryEntityId":"svc-a","time":"2026-05-14 10:01:00.000000000","principalIp":"198.51.100.42","principalHost":"web.safe.example","observables":["beta"],"attributes":{"client.ip":"192.0.2.9"},"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:01:00"}"#,
        "\n",
        r#"{"_id":"s3","projectId":"p1","primaryEntityId":"svc-a","time":"2026-05-14 10:02:00.000000000","principalIp":"192.0.2.50","principalHost":"feed.match.example","observables":["gamma"],"attributes":{"client.ip":"203.0.113.10"},"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:02:00"}"#,
        "\n"
    );
    client
        .insert_json_each_row_bytes("SecurityEventItemV1Local", sec_rows.as_bytes())
        .await?;

    let ti_rows = concat!(
        r#"{"_id":"t1","projectId":"p1","feedId":"feed-1","indicatorType":"domain-name","indicatorValue":"FEED.MATCH.EXAMPLE","validFrom":"2026-01-01 00:00:00.000000000","validUntil":"2099-01-01 00:00:00.000000000","revoked":false,"version":1,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:00:00"}"#,
        "\n",
        r#"{"_id":"t2","projectId":"p1","feedId":"feed-1","indicatorType":"domain-name","indicatorValue":"web.safe.example","validFrom":"2026-01-01 00:00:00.000000000","validUntil":"2099-01-01 00:00:00.000000000","revoked":true,"version":2,"retentionDate":"2099-01-01 00:00:00","createdAt":"2026-05-14 10:00:00"}"#,
        "\n"
    );
    client
        .insert_json_each_row_bytes("ThreatIntelIndicatorItemV1Local", ti_rows.as_bytes())
        .await?;

    let gen = StatementGenerator::new(
        find_ch_table("SecurityEventItemV1").ok_or("no SecurityEventItemV1")?,
        database,
    );

    // Exact + CIDR on principalIp -> matches s1 (exact) and s2 (CIDR)
    let exact_cidr = gen.to_where_statement(
        &as_map(json!({
            "projectId": "p1",
            "principalIp": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": ["203.0.113.10"],
                "patterns": [],
                "ranges": ["198.51.100.0/24"]
            }
        }))?,
        None,
    );
    assert_eq!(
        read_ids(&client, database, "SecurityEventItemV1", exact_cidr).await?,
        reads(&["s1", "s2"])
    );

    // Negated exact + CIDR -> matches only s3
    let negated = gen.to_where_statement(
        &as_map(json!({
            "projectId": "p1",
            "principalIp": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": true,
                "exactValues": ["203.0.113.10"],
                "patterns": [],
                "ranges": ["198.51.100.0/24"]
            }
        }))?,
        None,
    );
    assert_eq!(
        read_ids(&client, database, "SecurityEventItemV1", negated).await?,
        reads(&["s3"])
    );

    // Case-insensitive wildcard on principalHost -> matches s1
    let wildcard = gen.to_where_statement(
        &as_map(json!({
            "projectId": "p1",
            "principalHost": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": [],
                "patterns": ["*.evil.example"],
                "ranges": []
            }
        }))?,
        None,
    );
    assert_eq!(
        read_ids(&client, database, "SecurityEventItemV1", wildcard).await?,
        reads(&["s1"])
    );

    // Array column (`observables`) -> matches s1
    let array_col = gen.to_where_statement(
        &as_map(json!({
            "projectId": "p1",
            "observables": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": ["BAD-IOC"],
                "patterns": [],
                "ranges": []
            }
        }))?,
        None,
    );
    assert_eq!(
        read_ids(&client, database, "SecurityEventItemV1", array_col).await?,
        reads(&["s1"])
    );

    // Map attribute (`attributes["client.ip"]`) -> matches s1 (CIDR) and s3 (exact)
    let map_col = gen.to_where_statement(
        &as_map(json!({
            "projectId": "p1",
            "attributes": {
                "client.ip": {
                    "_type": BOUND_WATCHLIST_OP_TYPE,
                    "negated": false,
                    "exactValues": ["203.0.113.10"],
                    "patterns": [],
                    "ranges": ["198.51.100.0/24"]
                }
            }
        }))?,
        None,
    );
    assert_eq!(
        read_ids(&client, database, "SecurityEventItemV1", map_col).await?,
        reads(&["s1", "s3"])
    );

    // ThreatIntelIndicatorItemV1 feed -> matches s3 (case-insensitive) and skips revoked t2!
    let feed = gen.to_where_statement(
        &as_map(json!({
            "projectId": "p1",
            "principalHost": {
                "_type": BOUND_WATCHLIST_OP_TYPE,
                "negated": false,
                "exactValues": [],
                "patterns": [],
                "ranges": [],
                "threatIntelFeed": {
                    "projectId": "p1",
                    "feedId": "feed-1",
                    "indicatorTypes": ["domain-name"]
                }
            }
        }))?,
        None,
    );
    assert_eq!(
        read_ids(&client, database, "SecurityEventItemV1", feed).await?,
        reads(&["s3"])
    );

    Ok(())
}

/// Statements whose bound parameters exceed `http::Uri`'s 65,534-byte ceiling
/// (for instance, four enumerated `/24` address sets checked across log client
/// address attributes) automatically switch to `multipart/form-data` and run
/// cleanly against ClickHouse with `readonly=2`.
#[tokio::test]
async fn live_large_hex_set_parameters_exceeding_uri_limit_use_multipart() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[]).await?);

    let mut addresses = Vec::with_capacity(512);
    for octet in 0..256u16 {
        addresses.push(format!("198.51.100.{octet}"));
        addresses.push(format!("::ffff:198.51.100.{octet}"));
    }

    let mut stmt = Statement::from_sql("SELECT ");
    stmt.push_param(ChParamType::String, "a+b%20'quote\\line1\nline2");
    stmt.push_sql(" AS special, ");
    for (idx, probe) in [
        "198.51.100.10",
        "::ffff:198.51.100.255",
        "203.0.113.1",
        "198.51.100.0",
    ]
    .iter()
    .enumerate()
    {
        if idx > 0 {
            stmt.push_sql(", ");
        }
        stmt.push_param(ChParamType::String, *probe);
        stmt.push_sql(" IN ");
        stmt.push_hex_set_param(&addresses);
        stmt.push_sql(&format!(" AS m{idx}"));
    }

    let rows = client
        .query_readonly_statement_json_values(&stmt, &QuerySettings::default())
        .await?;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["special"], "a+b%20'quote\\line1\nline2");
    assert_eq!(row["m0"], 1);
    assert_eq!(row["m1"], 1);
    assert_eq!(row["m2"], 0);
    assert_eq!(row["m3"], 1);

    Ok(())
}

/// `#19947`: a pattern finds every text it matches and no other, whatever its letters and brackets,
/// and one with a mistake in it is refused.
#[tokio::test]
async fn a_pattern_finds_every_text_it_matches() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&[]).await?);
    let asks = |pattern: &str, text: &str| {
        let mut statement = Statement::from_sql("SELECT match(materialize(");
        statement.push_param(ChParamType::String, text);
        statement.push_sql("), ");
        statement.push_param(
            ChParamType::String,
            pattern_for_clickhouse(pattern).into_owned(),
        );
        statement.push_sql(") AS isFound");
        statement
    };
    let settings = QuerySettings::default();
    for (pattern, found, not_found) in [
        ("^caf\u{e9}?$", ["caf", "caf\u{e9}"], "cafe"),
        ("caf\u{e9}*s|teas", ["2 cafs", "2 teas"], "caf\u{e9}"),
        (
            "(?i)\u{e9}cole{0,2}\u{e8}{0,1}s",
            ["\u{c9}COLS", "\u{e9}cole\u{e8}s"],
            "ecoles",
        ),
        (
            "^\u{65e5}\u{672c}?$",
            ["\u{65e5}", "\u{65e5}\u{672c}"],
            "\u{672c}",
        ),
        ("^[]n]ame$", ["name", "]ame"], "same"),
        (r"^\Qa.b\E?$", ["a.", "a.b"], "axb"),
        (r"\Qa.b", ["a.b", "a.bc"], "axb"),
    ] {
        for (text, is_found) in found
            .map(|text| (text, 1))
            .into_iter()
            .chain([(not_found, 0)])
        {
            let rows = client
                .query_readonly_statement_json_values(&asks(pattern, text), &settings)
                .await?;
            assert_eq!(rows[0]["isFound"], is_found, "{pattern} in {text}");
        }
    }
    for wrong in ["[\u{e9}", "\u{e9})(", "(\u{e9}", "*\u{e9}"] {
        let answer = client
            .query_readonly_statement_json_values(&asks(wrong, "caf\u{e9}"), &settings)
            .await;
        assert!(answer.is_err(), "{wrong}: {answer:?}");
    }
    Ok(())
}

/// `#21754`: `Includes []` on a scalar column matches zero rows (emits `AND 0`), while
/// text-array and map-key `Includes []` remain no-ops and a non-array `Includes` value
/// on a scalar column is rejected with `BadQuery`.
#[tokio::test]
async fn includes_empty_list_on_scalar_column_returns_no_rows_and_rejects_non_array() -> TestResult
{
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let rows = concat!(
        r#"{"_id":"inc-1","projectId":"p-inc","primaryEntityId":"svc-1","primaryEntityType":"OpenTelemetry","time":"2026-12-28 10:00:00.000000000","timeUnixNano":1798452000000000000,"severityText":"Error","severityNumber":17,"body":"boom","traceId":"t1","spanId":"s1","attributes":{"env":"prod"},"attributeKeys":["env"],"retentionDate":"2027-01-28 10:00:00"}"#,
        "\n",
        r#"{"_id":"inc-2","projectId":"p-inc","primaryEntityId":"svc-2","primaryEntityType":"OpenTelemetry","time":"2026-12-28 10:00:01.000000000","timeUnixNano":1798452001000000000,"severityText":"Information","severityNumber":9,"body":"ok","traceId":"t2","spanId":"s2","attributes":{"env":"staging"},"attributeKeys":["env"],"retentionDate":"2027-01-28 10:00:00"}"#,
        "\n"
    );
    client
        .insert_json_each_row_bytes("LogItemV3", rows.as_bytes())
        .await?;

    let table = find_ch_table("LogItemV3").ok_or("LogItemV3 descriptor missing")?;
    let gen = StatementGenerator::new(table, client.database());
    let settings = QuerySettings::default();

    let empty_scalar = gen.to_find_statement(&FindRequest {
        query: serde_json::json!({
            "projectId": "p-inc",
            "traceId": {"_type": "Includes", "value": []}
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        select: vec!["_id".to_string()],
        limit: 10,
        skip: 0,
        ..FindRequest::default()
    })?;
    assert!(
        empty_scalar.statement.sql.contains(" AND 0"),
        "expected AND 0 in SQL: {}",
        empty_scalar.statement.sql
    );
    let found = client
        .query_readonly_statement_json_values(&empty_scalar.statement, &settings)
        .await?;
    assert!(
        found.is_empty(),
        "empty Includes on scalar column must return 0 rows, got {found:?}"
    );

    let empty_count = gen.to_count_statement(&CountRequest {
        query: serde_json::json!({
            "projectId": "p-inc",
            "severityText": {"_type": "Includes", "value": []}
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        exact: true,
        ..CountRequest::default()
    })?;
    let count_rows = client
        .query_readonly_statement_json_values(&empty_count.statement, &settings)
        .await?;
    assert_eq!(ou_db_ch::count_in_answer(&count_rows), Some(0));

    // Text-array column keeps dropping empty Includes.
    let empty_arr = gen.to_find_statement(&FindRequest {
        query: serde_json::json!({
            "projectId": "p-inc",
            "attributeKeys": {"_type": "Includes", "value": []}
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        select: vec!["_id".to_string()],
        limit: 10,
        skip: 0,
        ..FindRequest::default()
    })?;
    let arr_found = client
        .query_readonly_statement_json_values(&empty_arr.statement, &settings)
        .await?;
    assert_eq!(arr_found.len(), 2);

    Ok(())
}
