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

/// What a row holds but for the id made for it.
fn without_id(mut row: Value) -> Value {
    if let Some(row) = row.as_object_mut() {
        row.remove("_id");
    }
    row
}

/// The rows a request is stored as, in the order of their bodies.
fn stored_logs(request: &OtlpLogsRequest) -> Vec<Value> {
    let mut rows = materialize_otlp_logs_to_json("project", request, None, None, now());
    rows.sort_by_key(|row| (row["body"].to_string(), row["timeUnixNano"].to_string()));
    rows.into_iter().map(without_id).collect()
}

/// That `ours` is stored as the logs Node wrote for a case are.
pub(crate) fn assert_same_logs(case: &Value, ours: &OtlpLogsRequest) -> TestResult {
    let node = decode_logs_json(case["node"].to_string().as_bytes())?;
    let (ours, node) = (stored_logs(ours), stored_logs(&node));
    assert_eq!(ours.len(), node.len(), "{}: how many logs", case["name"]);
    for (ours, node) in ours.iter().zip(&node) {
        assert_eq!(ours, node, "{}: {}", case["name"], node["body"]);
    }
    Ok(())
}
