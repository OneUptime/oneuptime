//! The spans of OBI (OpenTelemetry eBPF Instrumentation), the tracer of the Kubernetes agent. It
//! sees the bytes that a program sends and not what the program meant, so ingest puts right what
//! it says of queues and databases (Node's `Obi*.ts`): which side of a connection saw a message,
//! the queue of a BullMQ call and the statement of a ClickHouse call over HTTP. Its own calls to a
//! program's inspector are left out.
//!
//! OBI names itself in the resource of everything it sends. A span that anybody else sent is left
//! as it came, whatever it looks like, at the cost of one look at that name.

mod bullmq;
mod clickhouse_http;
mod inspector;
mod receiving_side;

use crate::otlp_codec::SpanItemV3;
use std::collections::BTreeMap;

pub(super) use inspector::leave_out_inspector_spans;

const DISTRO_NAME: &str = "opentelemetry-ebpf-instrumentation";

const CLIENT: &str = "SPAN_KIND_CLIENT";
const CONSUMER: &str = "SPAN_KIND_CONSUMER";

/// OBI's note to a pipeline further on not to count a span again. It says nothing of the request.
const METRICS_SKIP_ATTRIBUTES: [&str; 2] = ["span.metrics.skip", "resource.span.metrics.skip"];

/// Whether a span's resource is OBI's.
pub(super) fn is_obi_span(attributes: &BTreeMap<String, String>) -> bool {
    attributes
        .get("resource.telemetry.distro.name")
        .is_some_and(|name| name == DISTRO_NAME)
}

/// Puts right a span of OBI's.
pub(super) fn read_span(row: &mut SpanItemV3) {
    if let Some(kind) = receiving_side::stored_kind(row.kind.as_deref(), &row.attributes) {
        row.kind = Some(kind.to_string());
    }
    for note in METRICS_SKIP_ATTRIBUTES {
        row.attributes.remove(note);
    }
    if row.kind.as_deref() == Some(CLIENT) && !clickhouse_http::read_span(row) {
        bullmq::read_span(row);
    }
}

/// An attribute with something in it: OBI writes none that is empty.
fn said<'a>(attributes: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    attributes
        .get(key)
        .map(String::as_str)
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{decode_traces_json, span_to_row, OtlpSpan, RowMaterializeContext};
    use crate::span_repair::{apply_span_repairs, repair_request};
    use serde_json::{json, Value};
    use std::borrow::Cow;
    use std::time::{Duration, Instant};

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// What Node's own code (`9d77202ce4e`) made of every span that its tests give it, of what OBI
    /// 0.13 and 0.14 really sent, and of generated ones.
    const NODE: &[u8] = include_bytes!("../../tests/fixtures/node_obi_spans.json.gz");
    const HASH: &str = "d898c9a1b24ab7ed9510995fa28eb5874d0cf10e";

    fn node() -> TestResult<Value> {
        let unpacked = flate2::read::GzDecoder::new(NODE);
        Ok(serde_json::from_reader(unpacked)?)
    }

    fn list(value: &Value) -> TestResult<&Vec<Value>> {
        Ok(value.as_array().ok_or("a list")?)
    }

    fn text(value: &Value) -> &str {
        value.as_str().unwrap_or_default()
    }

    fn context() -> RowMaterializeContext {
        RowMaterializeContext {
            project_id: "project".to_string(),
            primary_entity_id: "service".to_string(),
            primary_entity_type: "OpenTelemetry".to_string(),
            entity_keys: Vec::new(),
            scalar_entity_keys: Default::default(),
            resource_stamps: BTreeMap::new(),
            retention_days: 15,
            now: chrono::Utc::now(),
        }
    }

    fn row(name: &str, kind: &str, attributes: BTreeMap<String, String>) -> SpanItemV3 {
        let mut row = span_to_row(&OtlpSpan::default(), None, None, &context());
        row.name = Some(name.to_string());
        row.kind = Some(kind.to_string());
        row.attributes = attributes;
        row
    }

    /// A row of a client's span of OBI's.
    fn call(attributes: &[(&str, &str)]) -> SpanItemV3 {
        let attributes = attributes
            .iter()
            .chain(&[("resource.telemetry.distro.name", DISTRO_NAME)])
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        row("came", CLIENT, attributes)
    }

    fn said_of(row: &SpanItemV3, key: &str) -> Value {
        json!(row.attributes.get(key))
    }

    /// A text as a form writes it into an address.
    fn encoded(text: &str) -> String {
        text.bytes().map(|byte| format!("%{byte:02X}")).collect()
    }

    #[test]
    fn spans_are_stored_as_node_stored_them() -> TestResult {
        let node = node()?;
        let spans = list(&node["spans"])?;
        assert!(spans.len() > 2_500, "{}", spans.len());
        for case in spans {
            let given: BTreeMap<String, String> = serde_json::from_value(case[2].clone())?;
            let mut expected = given.clone();
            for (key, value) in case[3][2].as_object().ok_or("changes")? {
                match value.as_str() {
                    Some(value) => expected.insert(key.clone(), value.to_string()),
                    None => expected.remove(key),
                };
            }
            let mut row = row(text(&case[0]), text(&case[1]), given);
            assert!(apply_span_repairs(&mut row));
            assert_eq!(
                json!([row.name, row.kind]),
                json!([case[3][0], case[3][1]]),
                "{case}"
            );
            assert_eq!(row.attributes, expected, "{case}");
            if row
                .attributes
                .get("resource.telemetry.distro.name")
                .map(String::as_str)
                == Some(DISTRO_NAME)
            {
                assert!(
                    row.attribute_keys.iter().eq(row.attributes.keys()),
                    "{case}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_command_of_bullmq_is_read_wherever_it_was_cut() -> TestResult {
        let node = node()?;
        let mut read = 0;
        for case in list(&node["bullmq"])? {
            let (command, answers) = (text(&case[0]), list(&case[1])?);
            let ends = command.char_indices().map(|(at, _)| at);
            for (length, end) in ends.chain([command.len()]).enumerate() {
                // Each answer stands for the texts of its length and longer.
                let answer = answers
                    .iter()
                    .rfind(|answer| answer[0].as_u64() <= Some(length as u64))
                    .map(|answer| &answer[1])
                    .ok_or("an answer")?;
                let mut row = call(&[
                    ("db.system.name", "redis"),
                    ("db.query.text", &command[..end]),
                ]);
                read_span(&mut row);
                let said = match row.name.as_deref().and_then(|name| name.split_once(' ')) {
                    Some((operation, queue)) => json!([operation, queue]),
                    None => Value::Null,
                };
                assert_eq!(said, *answer, "{}", &command[..end]);
                read += usize::from(!answer.is_null());
            }
        }
        assert!(read > 5_000, "{read}");
        Ok(())
    }

    #[test]
    fn a_statement_of_clickhouse_is_read_as_node_read_it() -> TestResult {
        let node = node()?;
        for case in list(&node["statements"])? {
            let query = format!("query_id=1&query={}", encoded(text(&case[0])));
            let mut row = call(&[("http.request.method", "POST"), ("url.query", &query)]);
            read_span(&mut row);
            let said = json!([
                case[0],
                said_of(&row, "db.operation.name"),
                said_of(&row, "db.collection.name")
            ]);
            assert_eq!(said, *case);
        }
        for case in list(&node["components"])? {
            // One of these is where a parameter ends.
            let component = text(&case[0]);
            if component.contains('&') {
                continue;
            }
            let query = format!("query=SELECT+{component}&database=x{component}");
            let mut row = call(&[("http.request.method", "GET"), ("url.query", &query)]);
            read_span(&mut row);
            let decoded = text(&case[1]);
            assert_eq!(
                said_of(&row, "db.query.text"),
                json!(format!("SELECT {decoded}"))
            );
            assert_eq!(said_of(&row, "db.namespace"), json!(format!("x{decoded}")));
        }
        Ok(())
    }

    #[test]
    fn a_message_is_on_the_side_that_node_said() -> TestResult {
        let node = node()?;
        let mut attributes = vec![Vec::new()];
        for axis in list(&node["axes"])? {
            let key = text(&axis[0]);
            let values = list(&axis[1])?;
            attributes = attributes
                .into_iter()
                .flat_map(|before: Vec<(&str, &str)>| {
                    values.iter().map(move |value| {
                        let mut with = before.clone();
                        if !text(value).is_empty() {
                            with.push((key, text(value)));
                        }
                        with
                    })
                })
                .collect();
        }
        let sides = text(&node["sides"]);
        assert_eq!(attributes.len(), sides.len());
        for (mut attributes, side) in attributes.into_iter().zip(sides.chars()) {
            attributes.push(("resource.service.name", "itself"));
            attributes.push(("resource.k8s.node.name", "its-node"));
            let mut row = call(&attributes);
            read_span(&mut row);
            let is_receiving = row.kind.as_deref() == Some("SPAN_KIND_SERVER");
            assert_eq!(is_receiving, side == '1', "{attributes:?}");
        }
        Ok(())
    }

    /// What two releases of OBI sent of programs around NATS and MQTT brokers, with the side that
    /// each span was really on.
    #[test]
    fn a_message_of_a_real_cluster_is_on_the_side_that_saw_it() -> TestResult {
        let node = node()?;
        for export in list(&node["exports"])? {
            let request = decode_traces_json(export[1].to_string().as_bytes())?;
            let sides = export[2].as_object().ok_or("the sides")?;
            let mut read = 0;
            for block in &repair_request(Cow::Owned(request)).resource_spans {
                for spans in &block.scope_spans {
                    for span in &spans.spans {
                        let resource = block.resource.as_ref();
                        let mut row = span_to_row(span, resource, None, &context());
                        assert!(apply_span_repairs(&mut row));
                        let (release, id) = (&export[0], &span.span_id);
                        assert_eq!(json!(row.kind), sides[id], "{release}: {} {id}", span.name);
                        assert!(!row.attributes.contains_key("span.metrics.skip"));
                        read += 1;
                    }
                }
            }
            assert_eq!(read, sides.len());
        }
        Ok(())
    }

    #[test]
    fn calls_to_an_inspector_are_left_out_with_their_parts() -> TestResult {
        let node = node()?;
        let mut all_left_out = 0;
        for case in list(&node["requests"])? {
            let came = decode_traces_json(case[0].to_string().as_bytes())?;
            let ids = |request: &crate::otlp_codec::OtlpTracesRequest| -> Vec<String> {
                let blocks = request.resource_spans.iter();
                blocks
                    .flat_map(|block| &block.scope_spans)
                    .flat_map(|spans| &spans.spans)
                    .map(|span| format!("{}/{}", span.trace_id, span.span_id))
                    .collect()
            };
            let left_out: Vec<&str> = list(&case[1])?.iter().map(text).collect();
            let stored = repair_request(Cow::Borrowed(&came));
            assert_eq!(matches!(stored, Cow::Borrowed(_)), left_out.is_empty());
            let expected: Vec<String> = ids(&came)
                .into_iter()
                .filter(|id| !left_out.contains(&id.as_str()))
                .collect();
            assert_eq!(ids(&stored), expected, "{}", case[0]);
            all_left_out += left_out.len();
        }
        assert!(all_left_out > 100, "{all_left_out}");
        Ok(())
    }

    #[test]
    fn a_long_text_is_read_once() {
        let started = Instant::now();
        let long = "x".repeat(1024 * 1024);
        let words = "a ".repeat(1024 * 1024);
        for command in [
            format!("evalsha {HASH} 9 bull:q:wait {long}"),
            format!("evalsha {HASH} 9 {}", "bull:q:wait ".repeat(100_000)),
            format!("evalsha{}", " ".repeat(1024 * 1024)),
            format!("bzpopmin {}", "bull:q:marker ".repeat(100_000)),
            words.clone(),
        ] {
            let mut row = call(&[("db.system.name", "redis"), ("db.query.text", &command)]);
            read_span(&mut row);
            assert_eq!(row.name.as_deref(), Some("came"));
        }
        for (query, is_read) in [
            ("&".repeat(1024 * 1024), false),
            ("x&".repeat(1024 * 1024), false),
            (
                format!("{}database=d&query=SELECT+1", "x&".repeat(500_000)),
                true,
            ),
            (
                format!("database=d&query=SELECT+{}", "%E2%82".repeat(200_000)),
                true,
            ),
            (
                format!("database=d&query=SELECT+{}", "a+%27".repeat(200_000)),
                true,
            ),
            (format!("database=d&query=SELECT+%27{long}"), true),
            (format!("database=d&query=SELECT+/*{long}"), true),
            (format!("database=d&query={}", "%28".repeat(400_000)), false),
        ] {
            let mut row = call(&[("http.request.method", "POST"), ("url.query", &query)]);
            read_span(&mut row);
            assert_eq!(row.name.as_deref() == Some("SELECT"), is_read);
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );
    }
}
