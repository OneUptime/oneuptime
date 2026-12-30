//! Sentry's spans, those of a transaction and those sent on their own.

use super::envelope::{is_part_of, Origin, Translation};
use super::values::{hex_id, string_of, tag_attributes, typed_attributes, typed_text};
use super::*;
use crate::otlp_fields::{
    drop_repeated, first_text, push_fields, stated_unix_nano, text_attributes, MAX_FIELD_LEVELS,
};
use ou_telemetry::otlp_codec::OtlpSpan;

const CLIENT_OPERATIONS: [&str; 5] = ["http.client", "db", "cache", "grpc.client", "rpc"];
const PRODUCER_OPERATIONS: [&str; 2] = ["queue.publish", "queue.submit"];
const CONSUMER_OPERATIONS: [&str; 2] = ["queue.process", "queue.receive"];
const SERVER_OPERATIONS: [&str; 2] = ["http.server", "grpc.server"];

impl Translation {
    /// Spans on their own: one as a transaction's are written, or a list whose attributes have
    /// their types.
    pub(super) fn span_item(&mut self, item: &Value) -> Result<(), UnpackedTooLarge> {
        let Value::Array(spans) = &item["items"] else {
            return match child_span(item, "", "") {
                Some(span) => self.add_span(self.attribute_origin(&item["data"]), span),
                None => Ok(()),
            };
        };
        for span in spans {
            let attributes = &span["attributes"];
            let operation = typed_text(attributes, "sentry.op").to_lowercase();
            let name = first_text([string_of(&span["name"]), &operation, "span"]);
            let otlp_span = SpanParts {
                name,
                operation,
                end: &span["end_timestamp"],
                attributes: typed_attributes(attributes),
            }
            .span(span, "", "");
            if let Some(otlp_span) = otlp_span {
                self.add_span(self.attribute_origin(attributes), otlp_span)?;
            }
        }
        Ok(())
    }

    /// Where a log or a span comes from, by its attributes.
    pub(super) fn attribute_origin(&self, attributes: &Value) -> Origin {
        let said = [
            "service.name",
            "sentry.release",
            "sentry.environment",
            "server.address",
            "sentry.sdk.name",
            "sentry.sdk.version",
        ]
        .map(|name| typed_text(attributes, name));
        self.origin(said.each_ref().map(String::as_str), "")
    }
}

/// What a transaction's spans and those of a list write in different ways.
struct SpanParts<'a> {
    name: String,
    operation: String,
    end: &'a Value,
    attributes: Vec<KeyValue>,
}

impl SpanParts<'_> {
    /// The span, in the trace and under the parent it names, else in these. `None` for one
    /// without an id, a trace, a start or an end.
    fn span(mut self, span: &Value, trace_id: &str, parent_id: &str) -> Option<OtlpSpan> {
        let span_id = hex_id(&span["span_id"], 16)?;
        let trace_id = hex_id(&span["trace_id"], 32).unwrap_or_else(|| trace_id.to_string());
        let parent_id =
            hex_id(&span["parent_span_id"], 16).unwrap_or_else(|| parent_id.to_string());
        let start = stated_unix_nano(&span["start_timestamp"])?;
        let end = stated_unix_nano(self.end)?;
        let (status_code, status_message) = status_of(&span["status"]);
        drop_repeated(&mut self.attributes);
        (!trace_id.is_empty()).then(|| OtlpSpan {
            trace_id,
            parent_span_id: if parent_id == span_id {
                String::new()
            } else {
                parent_id
            },
            span_id,
            name: self.name,
            kind: kind_of(&self.operation, span["is_segment"] == true),
            start_time_unix_nano: start,
            end_time_unix_nano: end.max(start),
            attributes: self.attributes,
            status_code,
            status_message,
            ..OtlpSpan::default()
        })
    }
}

/// A span of a transaction, in the transaction's trace and under its root unless it names others.
pub(super) fn child_span(span: &Value, trace_id: &str, root_id: &str) -> Option<OtlpSpan> {
    let operation = operation_of(&span["op"]);
    let mut attributes = operation_attributes(&operation, &span["data"]);
    attributes.extend(tag_attributes(&span["tags"]));
    SpanParts {
        name: first_text([
            string_of(&span["description"]),
            &operation,
            string_of(&span["name"]),
            "span",
        ]),
        operation,
        end: &span["timestamp"],
        attributes,
    }
    .span(span, trace_id, root_id)
}

/// What a span does, such as `db.query`, "" when it does not say.
pub(super) fn operation_of(operation: &Value) -> String {
    string_of(operation).to_lowercase()
}

/// A span's operation and its data as attributes.
pub(super) fn operation_attributes(operation: &str, data: &Value) -> Vec<KeyValue> {
    let mut attributes: Vec<KeyValue> = text_attributes([("sentry.op", operation)]).collect();
    if let Some(data) = data.as_object() {
        push_fields(&mut attributes, data, "", &[], MAX_FIELD_LEVELS);
    }
    attributes
}

/// OpenTelemetry's number of the kind of a span, by its operation. What a queue's transaction
/// does is to handle a message.
pub(super) fn kind_of(operation: &str, is_root: bool) -> i32 {
    let is_one_of = |operations: &[&str]| operations.iter().any(|one| is_part_of(operation, one));
    let produces = is_one_of(&PRODUCER_OPERATIONS);
    if is_root {
        return match operation {
            _ if is_one_of(&SERVER_OPERATIONS) => 2,
            _ if operation.starts_with("queue.") && !produces => 5,
            _ => 1,
        };
    }
    match operation {
        _ if is_one_of(&CLIENT_OPERATIONS) => 3,
        _ if produces => 4,
        _ if is_one_of(&CONSUMER_OPERATIONS) => 5,
        _ => 1,
    }
}

/// OpenTelemetry's code and message of a span's status: an error for any but `ok`.
pub(super) fn status_of(status: &Value) -> (i32, String) {
    match string_of(status).to_lowercase() {
        status if status.is_empty() => (0, status),
        status if status == "ok" => (1, String::new()),
        status => (2, status),
    }
}
