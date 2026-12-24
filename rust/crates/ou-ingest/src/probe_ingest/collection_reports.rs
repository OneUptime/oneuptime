//! What a probe collected from a host, a vCenter, a storage array or a cloud, on its way into the
//! queue. Its readings stay the text that was sent, and the job that stores them decodes that a
//! part at a time: read into values, they would take many times their length, here and there.

use super::*;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use std::fmt;

/// The fields of a report that hold its readings.
const READINGS: [&str; 2] = ["resourceMetrics", "resourceLogs"];

/// What a report takes until it is queued, for each byte of it: as it was sent, as the job holds
/// it, and as the job is written for the database.
const MEMORY_PER_BYTE: usize = 4;

/// The report of a collection, unpacked.
pub(super) struct CollectionReport {
    /// The lists of its readings, each as the text that was sent.
    readings: Map<String, Value>,
    /// The report without them, as JSON.
    rest: Vec<u8>,
}

impl CollectionReport {
    /// Unpacks what was `sent`, and says about how much memory it takes until it is queued. Its
    /// values are counted before they are read.
    pub(super) fn unpack(headers: &HeaderMap, sent: Vec<u8>) -> Result<(Self, usize), Response> {
        let unpacked = decode_http_body(headers, &sent, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)
            .map_err(|error| match error {
                WireCodecError::TooLarge { max_bytes } => collection_too_large(max_bytes),
                error => json_error(StatusCode::BAD_REQUEST, error.to_string()),
            })?;
        drop(sent);
        count_json_values(&unpacked, RequestBodyLimit::report())
            .map_err(IntoResponse::into_response)?;
        let report: Self = js_json::from_slice(&unpacked).map_err(|_| not_json())?;
        let values = count_json_values(&report.rest, RequestBodyLimit::large())
            .map_err(IntoResponse::into_response)?;
        let memory = unpacked.len().saturating_mul(MEMORY_PER_BYTE);
        let memory = memory.saturating_add(values.memory(report.rest.len()));
        Ok((report, memory))
    }

    /// The fields of the report, each list of its readings as one text.
    pub(super) fn into_fields(self) -> Result<Map<String, Value>, Response> {
        let mut fields: Map<String, Value> =
            js_json::from_slice(&self.rest).map_err(|_| not_json())?;
        fields.extend(self.readings);
        Ok(fields)
    }
}

fn not_json() -> Response {
    json_error(
        StatusCode::BAD_REQUEST,
        "Collection body must be valid JSON.",
    )
}

impl<'de> Deserialize<'de> for CollectionReport {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(ReportVisitor)
    }
}

struct ReportVisitor;

impl<'de> Visitor<'de> for ReportVisitor {
    type Value = CollectionReport;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the report of a collection")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Self::Value, A::Error> {
        let (mut readings, mut rest) = (Map::new(), vec![b'{']);
        while let Some(name) = fields.next_key::<String>()? {
            let value: Box<RawValue> = fields.next_value()?;
            if READINGS.contains(&name.as_str()) {
                // What is no list holds no readings.
                let is_list = value.get().starts_with('[');
                let list = is_list.then(|| Value::String(Box::<str>::from(value).into()));
                readings.insert(name, list.unwrap_or_default());
                continue;
            }
            if rest.len() > 1 {
                rest.push(b',');
            }
            rest.extend_from_slice(Value::String(name).to_string().as_bytes());
            rest.push(b':');
            rest.extend_from_slice(value.get().as_bytes());
        }
        rest.push(b'}');
        Ok(CollectionReport { readings, rest })
    }
}
