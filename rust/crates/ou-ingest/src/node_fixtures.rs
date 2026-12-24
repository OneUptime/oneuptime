//! What the last Node server made of the requests in `tests/fixtures/node_*.json`, for the tests
//! that hold this crate to it. A case has a request's body and the OTLP that server's own
//! translators wrote for it with the clock at [`now`]; the rows both are stored as are compared.

use crate::otlp_bridge::materialize_otlp_logs_to_json;
use chrono::{DateTime, Utc};
use ou_telemetry::otlp_codec::{decode_logs_json, OtlpLogsRequest};
use serde_json::Value;

pub(crate) type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The moment the requests were translated at.
pub(crate) fn now() -> DateTime<Utc> {
    DateTime::from_timestamp_nanos(1_766_500_000_123_000_000)
}

/// The cases of a fixture.
pub(crate) fn cases(fixture: &str) -> Result<Vec<Value>, serde_json::Error> {
    serde_json::from_str(fixture)
}

/// That both sets of rows are the same but for the ids made for them, each in the order of the
/// columns `by`.
fn assert_same_rows(case: &Value, by: &[&str], ours: Vec<Value>, node: Vec<Value>) {
    let in_order = |rows: Vec<Value>| {
        let mut rows = rows;
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            row.remove("_id");
        }
        rows.sort_by_cached_key(|row| {
            let columns = by.iter().map(|column| row[*column].to_string());
            columns.collect::<Vec<_>>()
        });
        rows
    };
    let (ours, node) = (in_order(ours), in_order(node));
    assert_eq!(ours.len(), node.len(), "{}: how many rows", case["name"]);
    for (ours, node) in ours.iter().zip(&node) {
        assert_eq!(ours, node, "{}", case["name"]);
    }
}

/// The service that the header of a case's request names.
fn named_service(case: &Value) -> Option<&str> {
    case["serviceName"].as_str()
}

/// That `ours` is stored as the logs `node`, which Node wrote for a case, are.
pub(crate) fn assert_same_logs(case: &Value, node: &Value, ours: &OtlpLogsRequest) -> TestResult {
    let node = match node {
        Value::Null => OtlpLogsRequest::default(),
        node => decode_logs_json(node.to_string().as_bytes())?,
    };
    let service = named_service(case);
    let rows = |request| materialize_otlp_logs_to_json("project", request, None, service, now());
    assert_same_rows(case, &["body", "timeUnixNano"], rows(ours), rows(&node));
    Ok(())
}
