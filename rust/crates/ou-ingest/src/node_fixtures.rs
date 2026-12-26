//! What the last Node server made of the requests in `tests/fixtures/node_*.json`, for the tests
//! that hold this crate to it. A case has a request's body and the OTLP that server's own
//! translators wrote for it with the clock at [`now`]; the rows both are stored as are compared.

use crate::otlp_bridge::{
    materialize_otlp_logs_to_json, materialize_otlp_metrics_to_json,
    materialize_otlp_traces_to_json,
};
use axum::response::Response;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_config::js_json;
use ou_telemetry::otlp_codec::{
    decode_logs_json, decode_metrics_json, decode_traces_json, OtlpLogsRequest, OtlpMetricsRequest,
    OtlpTracesRequest,
};
use serde_json::Value;

pub(crate) type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The moment the requests were translated at.
pub(crate) fn now() -> DateTime<Utc> {
    DateTime::from_timestamp_nanos(1_766_500_000_123_000_000)
}

/// The cases of a fixture, in which half of an emoji is a text, as it is to Node.
pub(crate) fn cases(fixture: &str) -> Result<Vec<Value>, serde_json::Error> {
    js_json::from_str(fixture)
}

/// The body of a case's request.
pub(crate) fn body_of(case: &Value) -> Result<Vec<u8>, base64::DecodeError> {
    match case["base64"].as_str() {
        Some(encoded) => BASE64_STD.decode(encoded),
        None => Ok(case["text"].as_str().unwrap_or("").as_bytes().to_vec()),
    }
}

/// The query string of a case's request.
pub(crate) fn query_of(case: &Value) -> Vec<(String, String)> {
    let query = case["query"].as_object().into_iter().flatten();
    query
        .map(|(name, value)| (name.clone(), value.as_str().unwrap_or("").to_string()))
        .collect()
}

/// The status and the JSON a request is refused with.
pub(crate) async fn refusal(answer: Response) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let status = answer.status().as_u16();
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await?;
    Ok((status, serde_json::from_slice(&body)?))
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

/// The service that the header of a case's request names, which everything in it is of.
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
    let rows = |request| materialize_otlp_logs_to_json("project", request, service, None, now());
    let by = ["body", "timeUnixNano", "attributes"];
    assert_same_rows(case, &by, rows(ours), rows(&node));
    Ok(())
}

/// [`assert_same_logs`] of metrics.
pub(crate) fn assert_same_metrics(
    case: &Value,
    node: &Value,
    ours: &OtlpMetricsRequest,
) -> TestResult {
    let node = match node {
        Value::Null => OtlpMetricsRequest::default(),
        node => decode_metrics_json(node.to_string().as_bytes())?,
    };
    let service = named_service(case);
    let rows = |request| materialize_otlp_metrics_to_json("project", request, service, None, now());
    let by = ["name", "timeUnixNano", "attributes", "value"];
    assert_same_rows(case, &by, rows(ours), rows(&node));
    Ok(())
}

/// [`assert_same_logs`] of traces, whose spans are compared and the exceptions found in them.
pub(crate) fn assert_same_traces(
    case: &Value,
    node: &Value,
    ours: &OtlpTracesRequest,
) -> TestResult {
    let node = match node {
        Value::Null => OtlpTracesRequest::default(),
        node => decode_traces_json(node.to_string().as_bytes())?,
    };
    let service = named_service(case);
    let rows = |request| materialize_otlp_traces_to_json("project", request, service, None, now());
    let ((our_spans, our_exceptions), (spans, exceptions)) = (rows(ours), rows(&node));
    assert_same_rows(case, &["traceId", "spanId"], our_spans, spans);
    assert_same_rows(case, &["traceId", "spanId"], our_exceptions, exceptions);
    Ok(())
}
