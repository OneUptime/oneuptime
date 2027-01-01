//! What a request comes to once its records are unpacked, counted before they are.
//!
//! A record takes its place in memory, and each of its values takes one, however little they say.
//! And each row is written with the texts of its resource, its scope and its own attributes: the
//! attributes of a resource, the functions of a profile, a table its spans name by number. So a
//! request comes to more than it was sent as. That is counted first, and a request that comes to
//! more than the limit is refused with a clear reason.

use crate::decode_budget::TelemetryDecodeBudgetTimeoutError;
use crate::decode_share::take_of_share;
use crate::decompress::MAX_DECOMPRESSED_OTLP_BODY_BYTES;
use crate::kept_names::kept_name;
use crate::otlp_codec::{
    AnyValue, InstrumentationScope, KeyValue, OtlpLogRecord, OtlpLogsRequest, OtlpMetric,
    OtlpMetricData, OtlpMetricsRequest, OtlpProfile, OtlpProfilesRequest, OtlpResource, OtlpSpan,
    OtlpSpanEvent, OtlpTracesRequest, ProfilesDictionary, MAX_DECODED_BYTES,
};
use ou_security::{JsonElementLimit, JsonElementTally, RequestBodyLimit};
use parking_lot::Mutex;
use serde_json::{Value, RAW_VALUE_KEY};
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use thiserror::Error;

/// The most a request, or a profile in it, may come to in memory.
pub const MAX_UNPACKED_BYTES: usize = 256 * 1024 * 1024;
/// The most the row of a log, of a span or of a point may come to. It is as much as a body may, so
/// there is room for all that a record says. The largest that are sent are objects of Kubernetes,
/// of 1.5 MB at most.
const MAX_RECORD_BYTES: usize = MAX_DECOMPRESSED_OTLP_BODY_BYTES;

/// What a record takes beside its texts: its ids, its times and its other columns.
pub(crate) const RECORD_BYTES: usize = 1024;
/// What an event or a link of a span takes beside its texts.
const EVENT_BYTES: usize = 256;
/// What an attribute, a frame of a stack or a text takes beside its letters.
pub(crate) const PART_BYTES: usize = 48;
const NUMBER_BYTES: usize = 8;
/// What an object, a list or a text of a JSON body takes once it is read, with the room that is
/// kept for more fields or entries, and what any other value takes.
const JSON_PART_BYTES: usize = 256;
const JSON_VALUE_BYTES: usize = 64;

/// How much is counted at a time towards the share of a request.
const COUNTED_AT_ONCE: usize = 64 * 1024;

/// A request that comes to more than is accepted at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum UnpackedTooLarge {
    /// More than any request may.
    #[error("This request comes to more than {megabytes} MB once its records are unpacked, more than is accepted at once. Send fewer records in a request: lower the client's batch size.")]
    Always { megabytes: usize },
    /// JSON whose values cannot all be counted: [`RAW_VALUE_KEY`] hides some.
    #[error("This request has the JSON key \"{RAW_VALUE_KEY}\", which is not accepted. Leave that key out, or give it another name.")]
    Uncounted,
    /// One record comes to more than any may.
    #[error("A record of this request comes to more than {megabytes} MB once it is unpacked, more than is accepted at once. Send less in one record: fewer or shorter attributes, or a shorter profile.")]
    Record { megabytes: usize },
    /// Its records are of more days than those of any may.
    #[error("The records of this request are of too many different days long past. Send those of fewer days in one request.")]
    PastDays,
    /// More than there is room for beside the requests that are being read.
    #[error(transparent)]
    Now(#[from] TelemetryDecodeBudgetTimeoutError),
}

/// How long nothing more is logged about a project whose request was refused.
const QUIET_FOR: Duration = Duration::from_secs(600);

/// Logs that a request of the project was refused for its size. A client that keeps sending too
/// much is one line in ten minutes, not one a request.
pub fn note_request_refused(project_id: &str, refusal: &dyn Display) {
    static LOGGED: LazyLock<Mutex<HashMap<String, Instant>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    if is_news(&mut LOGGED.lock(), project_id, Instant::now()) {
        tracing::warn!(project_id, %refusal, "A telemetry request was refused for its size");
    }
}

/// Logs that the rules of a project would have added more to a record than they may, or read it
/// for longer. A project whose rules keep doing so is one line in ten minutes, not one a record.
pub(crate) fn note_rules_held_back(project_id: &str) {
    static LOGGED: LazyLock<Mutex<HashMap<String, Instant>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    if is_news(&mut LOGGED.lock(), project_id, Instant::now()) {
        tracing::warn!(
            project_id,
            "The drop filters, scrub rules, pipelines or metric rules of a project would have added more to a record than they may, or read it for longer than there is time for: the rest was left out, and what scrub rules had not read yet was hidden"
        );
    }
}

/// Whether nothing was logged about the project lately. If so, it is logged now.
fn is_news(logged: &mut HashMap<String, Instant>, project_id: &str, now: Instant) -> bool {
    logged.retain(|_, at| now.duration_since(*at) < QUIET_FOR);
    if logged.contains_key(project_id) {
        return false;
    }
    logged.insert(project_id.to_string(), now);
    true
}

/// What the rows of a request, or some of them, come to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RowsBytes {
    pub(crate) all: usize,
    /// What those come to that are made at once, where they come to most.
    pub(crate) largest: usize,
}

impl RowsBytes {
    /// What each of the rows of a record comes to, one made after the other.
    fn of_each(rows: impl IntoIterator<Item = usize>) -> Self {
        rows.into_iter().fold(Self::default(), |before, row| Self {
            all: before.all.saturating_add(row),
            largest: before.largest.max(row),
        })
    }
}

/// Counts what a request comes to.
#[derive(Debug)]
pub struct Unpacked {
    bytes: usize,
    limit: usize,
    /// The most that one of its records comes to, as [`RowsBytes::largest`].
    largest: usize,
    /// How much of it was counted towards the request's share, `None` where that is not done.
    of_share: Option<usize>,
}

impl Default for Unpacked {
    fn default() -> Self {
        Self {
            bytes: 0,
            limit: MAX_UNPACKED_BYTES,
            largest: 0,
            of_share: Some(0),
        }
    }
}

impl Unpacked {
    /// The records of a request as they are decoded.
    pub fn decoded() -> Self {
        Self {
            limit: MAX_DECODED_BYTES,
            ..Self::default()
        }
    }

    /// The rows of a request, which go to the write-ahead log in parts: as many as it holds.
    fn rows(max_log_bytes: usize) -> Self {
        Self {
            limit: max_log_bytes.max(MAX_UNPACKED_BYTES),
            of_share: None,
            ..Self::default()
        }
    }

    /// Counts the `rows` of a record, of which those that are made at once may come to `most`.
    fn record(&mut self, rows: RowsBytes, most: usize) -> Result<(), UnpackedTooLarge> {
        if rows.largest > most {
            return Err(UnpackedTooLarge::Record {
                megabytes: most / (1024 * 1024),
            });
        }
        self.largest = self.largest.max(rows.largest);
        self.add(rows.all)
    }

    /// What the rows that were counted come to.
    fn rows_bytes(&self) -> RowsBytes {
        RowsBytes {
            all: self.bytes,
            largest: self.largest,
        }
    }

    /// Whether the request may come to `bytes` more: what it then comes to.
    fn with(&self, bytes: usize) -> Result<usize, UnpackedTooLarge> {
        let bytes = self.bytes.saturating_add(bytes);
        if bytes > self.limit {
            return Err(UnpackedTooLarge::Always {
                megabytes: self.limit / (1024 * 1024),
            });
        }
        Ok(bytes)
    }

    /// Counts `bytes`.
    pub fn add(&mut self, bytes: usize) -> Result<(), UnpackedTooLarge> {
        self.bytes = self.with(bytes)?;
        let of_share = self.of_share.unwrap_or(self.bytes);
        let more = self.bytes - of_share;
        if more >= COUNTED_AT_ONCE {
            self.of_share = Some(self.bytes);
            if !take_of_share(more) {
                return Err(TelemetryDecodeBudgetTimeoutError.into());
            }
        }
        Ok(())
    }

    /// Counts what `part` has counted, which is not counted towards the request's share again.
    pub fn add_part(&mut self, part: &Self) -> Result<(), UnpackedTooLarge> {
        let of_share = part.of_share.unwrap_or(0);
        self.bytes = self.with(of_share)?;
        self.of_share = self.of_share.map(|before| before + of_share);
        self.add(part.bytes - of_share)
    }

    /// What has been counted.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Counts `records`, each of which has a copy of `shared` bytes.
    pub fn records(&mut self, records: usize, shared: usize) -> Result<(), UnpackedTooLarge> {
        self.add(records.saturating_mul(RECORD_BYTES.saturating_add(shared)))
    }

    /// Counts the lines of `text` that are not blank, each a record.
    pub fn lines(&mut self, text: &str) -> Result<(), UnpackedTooLarge> {
        let lines = text.lines().filter(|line| !line.trim().is_empty());
        self.records(lines.count(), 0)
    }

    /// Counts what `json` takes once it is read: a place for each of its values, however little
    /// they say, and the room that is kept for more.
    pub fn json(&mut self, json: &[u8]) -> Result<(), UnpackedTooLarge> {
        let mut values = JsonElementTally::new(RequestBodyLimit {
            values: self.limit / JSON_VALUE_BYTES,
            objects_arrays_and_strings: self.limit / JSON_PART_BYTES,
            ..RequestBodyLimit::large()
        });
        // Past either limit it stops, with more counted than is taken.
        values.add(json);
        let count = values.count();
        if count.passed == Some(JsonElementLimit::UncountedValues) {
            return Err(UnpackedTooLarge::Uncounted);
        }
        let parts = count.objects_arrays_and_strings;
        self.add(parts * JSON_PART_BYTES + (count.values - parts) * JSON_VALUE_BYTES)
    }

    /// A copy of `text`, counted.
    pub fn copy(&mut self, text: &str) -> Result<String, UnpackedTooLarge> {
        self.add(texts_bytes([text]))?;
        Ok(text.to_string())
    }
}

/// The most the JSON that a record holds as text may take once it is read: several times what the
/// largest Kubernetes object does. Many requests are read at the same time, each a text at a time.
const MAX_JSON_IN_A_RECORD_BYTES: usize = 64 * 1024 * 1024;

/// Whether `text`, which a record holds, takes no more than it may once it is read as JSON.
pub(crate) fn may_be_read_as_json(text: &str) -> bool {
    let mut read = Unpacked {
        limit: MAX_JSON_IN_A_RECORD_BYTES,
        // It is let go before the next text is read.
        of_share: None,
        ..Unpacked::default()
    };
    read.json(text.as_bytes()).is_ok()
}

/// The JSON that a record holds as text. `None` for a text that is something else, or that takes
/// too much once it is read.
pub(crate) fn json_in_a_record(text: &str) -> Option<Value> {
    if !may_be_read_as_json(text) {
        return None;
    }
    serde_json::from_str(text).ok()
}

/// What a copy of each of `texts` takes.
pub fn texts_bytes<'a>(texts: impl IntoIterator<Item = &'a str>) -> usize {
    total(texts.into_iter().map(|text| PART_BYTES + text.len()))
}

/// What `attributes` take in a record: each key twice, as a row lists its keys too, and each
/// field of a map with the whole path to it.
pub fn attributes_bytes(attributes: &[KeyValue]) -> usize {
    fields_bytes(0, attributes)
}

fn fields_bytes(path: usize, fields: &[KeyValue]) -> usize {
    total(fields.iter().map(|field| {
        let path = path + field.key.len();
        match &field.value {
            AnyValue::KvList(fields) if !fields.is_empty() => fields_bytes(path + 1, fields),
            value => total([PART_BYTES, 2 * path, text_bytes(value)]),
        }
    }))
}

/// About how long `value` is as text.
fn text_bytes(value: &AnyValue) -> usize {
    match value {
        AnyValue::Empty => 0,
        AnyValue::String(text) => text.len(),
        AnyValue::Bytes(bytes) => bytes.len(),
        AnyValue::Bool(_) | AnyValue::Int(_) | AnyValue::Double(_) => NUMBER_BYTES,
        AnyValue::Array(values) => total(values.iter().map(text_bytes)),
        AnyValue::KvList(fields) => total(
            fields
                .iter()
                .map(|field| field.key.len() + text_bytes(&field.value)),
        ),
    }
}

fn total(parts: impl IntoIterator<Item = usize>) -> usize {
    parts.into_iter().fold(0, usize::saturating_add)
}

/// What each record has of its resource and its scope.
pub(crate) fn shared_bytes(
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
) -> usize {
    total([
        resource.map_or(0, |resource| {
            fields_bytes("resource.".len(), &resource.attributes)
        }),
        scope.map_or(0, |scope| {
            total([
                scope.name.len(),
                scope.version.len(),
                fields_bytes("scope.".len(), &scope.attributes),
            ])
        }),
    ])
}

/// What the rows of `request` come to, for a log that holds `max_log_bytes`.
pub(crate) fn logs_bytes(
    request: &OtlpLogsRequest,
    max_log_bytes: usize,
) -> Result<RowsBytes, UnpackedTooLarge> {
    let mut unpacked = Unpacked::rows(max_log_bytes);
    for sent in &request.resource_logs {
        for logs in &sent.scope_logs {
            let shared = shared_bytes(sent.resource.as_ref(), logs.scope.as_ref());
            for record in &logs.log_records {
                let row = RowsBytes::of_each([log_bytes(shared, record)]);
                unpacked.record(row, MAX_RECORD_BYTES)?;
            }
        }
    }
    Ok(unpacked.rows_bytes())
}

/// [`logs_bytes`] of spans.
pub(crate) fn traces_bytes(
    request: &OtlpTracesRequest,
    max_log_bytes: usize,
) -> Result<RowsBytes, UnpackedTooLarge> {
    let mut unpacked = Unpacked::rows(max_log_bytes);
    for sent in &request.resource_spans {
        for spans in &sent.scope_spans {
            let shared = shared_bytes(sent.resource.as_ref(), spans.scope.as_ref());
            for span in &spans.spans {
                unpacked.record(span_bytes(shared, span), MAX_RECORD_BYTES)?;
            }
        }
    }
    Ok(unpacked.rows_bytes())
}

/// [`logs_bytes`] of metrics, whose rows are made point by point.
pub(crate) fn metrics_bytes(
    request: &OtlpMetricsRequest,
    max_log_bytes: usize,
) -> Result<RowsBytes, UnpackedTooLarge> {
    let mut unpacked = Unpacked::rows(max_log_bytes);
    for sent in &request.resource_metrics {
        for metrics in &sent.scope_metrics {
            let shared = shared_bytes(sent.resource.as_ref(), metrics.scope.as_ref());
            for metric in &metrics.metrics {
                unpacked.record(metric_bytes(shared, metric), MAX_RECORD_BYTES)?;
            }
        }
    }
    Ok(unpacked.rows_bytes())
}

/// [`logs_bytes`] of profiles.
pub(crate) fn profiles_bytes(
    request: &OtlpProfilesRequest,
    max_log_bytes: usize,
) -> Result<RowsBytes, UnpackedTooLarge> {
    let tables = ProfileTables::of(&request.dictionary);
    let mut unpacked = Unpacked::rows(max_log_bytes);
    for sent in &request.resource_profiles {
        for profiles in &sent.scope_profiles {
            let shared = shared_bytes(sent.resource.as_ref(), profiles.scope.as_ref());
            for profile in &profiles.profiles {
                let rows = RowsBytes::of_each([tables.profile_bytes(shared, profile)]);
                unpacked.record(rows, MAX_UNPACKED_BYTES)?;
            }
        }
    }
    Ok(unpacked.rows_bytes())
}

/// What the row of `record` comes to, `shared` of it its resource's and its scope's.
pub(crate) fn log_bytes(shared: usize, record: &OtlpLogRecord) -> usize {
    total([
        RECORD_BYTES,
        shared,
        attributes_bytes(&record.attributes),
        record.body.as_ref().map_or(0, text_bytes),
        record.event_name.len(),
    ])
}

/// What the rows of `span` come to: its own, which is the largest, and one for each exception it
/// reports. That has the span's name and its ids too, what the span's attributes say of the
/// release and the user, and what its event says.
pub(crate) fn span_bytes(shared: usize, span: &OtlpSpan) -> RowsBytes {
    let copied = total([
        RECORD_BYTES,
        shared,
        attributes_bytes(&span.attributes),
        span.name.len(),
        kept_name(&span.trace_id).len(),
        kept_name(&span.span_id).len(),
    ]);
    let of_event = |event: &OtlpSpanEvent| {
        total([
            EVENT_BYTES,
            event.name.len(),
            attributes_bytes(&event.attributes),
        ])
    };
    let row = total([
        copied,
        span.status_message.len(),
        total(span.events.iter().map(of_event)),
        total(
            span.links
                .iter()
                .map(|link| total([EVENT_BYTES, attributes_bytes(&link.attributes)])),
        ),
    ]);
    let exceptions = span.events.iter().filter(|event| event.name == "exception");
    let exceptions = exceptions.map(|event| copied.saturating_add(of_event(event)));
    RowsBytes::of_each(std::iter::once(row).chain(exceptions))
}

/// What the rows of `metric` come to, one for each of its points.
pub(crate) fn metric_bytes(shared: usize, metric: &OtlpMetric) -> RowsBytes {
    let point = |attributes: &[KeyValue], numbers: usize| {
        total([
            RECORD_BYTES,
            shared,
            kept_name(&metric.name).len(),
            // Copied for each point too, though only the metric's catalog keeps them.
            metric.description.len(),
            metric.unit.len(),
            attributes_bytes(attributes),
            NUMBER_BYTES * numbers,
        ])
    };
    match &metric.data {
        OtlpMetricData::Empty => RowsBytes::default(),
        OtlpMetricData::Gauge(points)
        | OtlpMetricData::Sum {
            data_points: points,
            ..
        } => RowsBytes::of_each(points.iter().map(|sent| point(&sent.attributes, 0))),
        OtlpMetricData::Histogram { data_points, .. } => {
            RowsBytes::of_each(data_points.iter().map(|sent| {
                point(
                    &sent.attributes,
                    sent.bucket_counts.len() + sent.explicit_bounds.len(),
                )
            }))
        }
        OtlpMetricData::ExponentialHistogram { data_points, .. } => {
            RowsBytes::of_each(data_points.iter().map(|sent| {
                point(
                    &sent.attributes,
                    sent.positive.bucket_counts.len() + sent.negative.bucket_counts.len(),
                )
            }))
        }
        OtlpMetricData::Summary(points) => RowsBytes::of_each(
            points
                .iter()
                .map(|sent| point(&sent.attributes, 2 * sent.quantile_values.len())),
        ),
    }
}

/// What each entry of the tables a request's profiles share comes to.
pub(crate) struct ProfileTables {
    texts: Vec<usize>,
    attributes: Vec<usize>,
    links: Vec<usize>,
    stacks: Vec<usize>,
}

/// The entry `index` names, 0 for none.
fn entry(table: &[usize], index: i32) -> usize {
    usize::try_from(index)
        .ok()
        .and_then(|index| table.get(index))
        .copied()
        .unwrap_or(0)
}

fn entries(table: &[usize], indices: &[i32]) -> usize {
    total(indices.iter().map(|index| entry(table, *index)))
}

impl ProfileTables {
    pub(crate) fn of(tables: &ProfilesDictionary) -> Self {
        let texts: Vec<usize> = tables.string_table.iter().map(String::len).collect();
        let attributes: Vec<usize> = tables
            .attribute_table
            .iter()
            .map(|attribute| {
                total([
                    PART_BYTES,
                    entry(&texts, attribute.key_strindex),
                    attribute.value.as_ref().map_or(0, text_bytes),
                ])
            })
            .collect();
        let functions: Vec<usize> = tables
            .function_table
            .iter()
            .map(|function| {
                entries(
                    &texts,
                    &[function.name_strindex, function.filename_strindex],
                )
            })
            .collect();
        // Each line of a location is a frame, which has the location's kind.
        let locations: Vec<usize> = tables
            .location_table
            .iter()
            .map(|location| {
                let frame = total([
                    PART_BYTES,
                    entries(&attributes, &location.attribute_indices),
                ]);
                let names = location
                    .lines
                    .iter()
                    .map(|line| entry(&functions, line.function_index));
                total([
                    frame.saturating_mul(location.lines.len().max(1)),
                    total(names),
                ])
            })
            .collect();
        let stacks = tables
            .stack_table
            .iter()
            .map(|stack| {
                total(
                    stack
                        .location_indices
                        .iter()
                        .map(|index| entry(&locations, *index).max(PART_BYTES)),
                )
            })
            .collect();
        Self {
            links: tables
                .link_table
                .iter()
                .map(|link| link.trace_id.len() + link.span_id.len())
                .collect(),
            texts,
            attributes,
            stacks,
        }
    }

    /// What the rows of `profile` come to: its own, one for each sample with the names of all
    /// frames of its stack, and one for each stack.
    pub(crate) fn profile_bytes(&self, shared: usize, profile: &OtlpProfile) -> usize {
        let of_each_sample = total([
            RECORD_BYTES,
            profile.profile_id.len(),
            profile
                .sample_type
                .as_ref()
                .map_or(0, |kind| entry(&self.texts, kind.type_strindex)),
        ]);
        let mut stacks = HashSet::new();
        let samples = profile.samples.iter().map(|sample| {
            let copies = 1 + usize::from(stacks.insert(sample.stack_index));
            total([
                of_each_sample,
                entry(&self.stacks, sample.stack_index).saturating_mul(copies),
                entries(&self.attributes, &sample.attribute_indices),
                entry(&self.links, sample.link_index),
            ])
        });
        total([
            RECORD_BYTES,
            shared,
            entries(&self.attributes, &profile.attribute_indices),
            total(samples),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::extract_exceptions_from_span;
    use crate::otlp_codec::{
        log_record_to_row, metric_to_rows, profile_to_rows, span_to_row, NumberDataPoint,
        OtlpProfileSample, ProfileFunction, ProfileLine, ProfileLocation, ProfileStack,
        RowMaterializeContext, ScalarEntityKeys,
    };
    use chrono::Utc;
    use serde::Serialize;
    use serde_json::json;
    use std::collections::BTreeMap;

    const MB: usize = 1024 * 1024;

    fn texts(pairs: &[(&str, &str)]) -> Vec<KeyValue> {
        pairs
            .iter()
            .map(|(key, value)| KeyValue {
                key: (*key).to_string(),
                value: AnyValue::String((*value).to_string()),
            })
            .collect()
    }

    fn in_the_log(rows: &[impl Serialize]) -> serde_json::Result<usize> {
        rows.iter()
            .map(|row| serde_json::to_vec(row).map(|row| row.len() + 1))
            .sum()
    }

    /// Not so much that a request the log takes is refused, and not so little that the copies are
    /// made for nothing.
    #[test]
    fn a_row_is_counted_as_about_what_it_takes_in_the_log() -> serde_json::Result<()> {
        let id = "0b0f7a52-0000-4000-8000-000000000001";
        let context = RowMaterializeContext {
            project_id: id.to_string(),
            primary_entity_id: id.to_string(),
            primary_entity_type: "OpenTelemetry".to_string(),
            entity_keys: vec!["0123456789abcdef".to_string()],
            scalar_entity_keys: ScalarEntityKeys::default(),
            resource_stamps: BTreeMap::new(),
            retention_days: 15,
            now: Utc::now(),
        };
        let of_a_pod = texts(&[
            ("service.name", "checkout"),
            ("k8s.cluster.name", "production-eu"),
            ("k8s.namespace.name", "payments"),
            ("k8s.pod.name", "checkout-7f9c6d5b8-x2x4z"),
            ("k8s.pod.uid", id),
            ("telemetry.sdk.language", "java"),
        ]);
        let of_a_request = texts(&[
            ("http.request.method", "POST"),
            ("url.path", "/v1/orders"),
            ("user_agent.original", "Mozilla/5.0 (X11; Linux x86_64)"),
        ]);
        let frame = |name_strindex| ProfileFunction {
            name_strindex,
            filename_strindex: 3,
            ..ProfileFunction::default()
        };
        let location = |function_index| ProfileLocation {
            lines: vec![ProfileLine {
                function_index,
                line: 120,
                ..ProfileLine::default()
            }],
            ..ProfileLocation::default()
        };
        let profiled = ProfilesDictionary {
            string_table: [
                "",
                "com.example.checkout.OrderService.place",
                "com.example.checkout.Main.main",
                "OrderService.java",
            ]
            .map(String::from)
            .to_vec(),
            function_table: vec![frame(1), frame(2)],
            location_table: vec![location(0), location(1)],
            stack_table: vec![ProfileStack {
                location_indices: vec![0, 1],
            }],
            ..ProfilesDictionary::default()
        };

        for (of_resource, of_record, tables) in [
            (Vec::new(), Vec::new(), ProfilesDictionary::default()),
            (of_a_pod, of_a_request, profiled),
        ] {
            let resource = OtlpResource {
                attributes: of_resource,
                ..OtlpResource::default()
            };
            let resource = Some(&resource);
            let shared = shared_bytes(resource, None);
            let log = OtlpLogRecord {
                attributes: of_record.clone(),
                ..OtlpLogRecord::default()
            };
            let span = OtlpSpan {
                attributes: of_record.clone(),
                events: vec![OtlpSpanEvent {
                    name: "retry".to_string(),
                    attributes: of_record.clone(),
                    ..OtlpSpanEvent::default()
                }],
                ..OtlpSpan::default()
            };
            // The row of each exception has the name and the ids of its span, and what its event
            // says.
            let failed = OtlpSpan {
                trace_id: "ab".repeat(16),
                span_id: "cd".repeat(8),
                name: "SELECT * FROM orders WHERE customer = ? ".repeat(200),
                events: vec![
                    OtlpSpanEvent {
                        name: "exception".to_string(),
                        attributes: texts(&[
                            ("exception.type", "java.net.SocketTimeoutException"),
                            ("exception.message", "Read timed out after 5000 ms"),
                            (
                                "exception.stacktrace",
                                &"\tat com.example.OrderService.place(OrderService.java:120)\n"
                                    .repeat(20),
                            ),
                        ]),
                        ..OtlpSpanEvent::default()
                    };
                    3
                ],
                ..span.clone()
            };
            let failed_row = span_to_row(&failed, resource, None, &context);
            let exceptions =
                extract_exceptions_from_span(&failed_row, None, "key", context.now, 15);
            assert_eq!(exceptions.len(), 3);
            let point = NumberDataPoint {
                attributes: of_record,
                ..NumberDataPoint::default()
            };
            let metric = OtlpMetric {
                name: "orders".to_string(),
                data: OtlpMetricData::Gauge(vec![point; 2]),
                ..OtlpMetric::default()
            };
            let profile = OtlpProfile {
                samples: vec![OtlpProfileSample::default(); 2],
                ..OtlpProfile::default()
            };
            let (row, samples, stacks) =
                profile_to_rows(&profile, &tables, resource, None, &context);
            for (what, counted, stored) in [
                (
                    "log",
                    log_bytes(shared, &log),
                    in_the_log(&[log_record_to_row(&log, resource, None, &context)])?,
                ),
                (
                    "span",
                    span_bytes(shared, &span).all,
                    in_the_log(&[span_to_row(&span, resource, None, &context)])?,
                ),
                (
                    "span with exceptions",
                    span_bytes(shared, &failed).all,
                    in_the_log(&[failed_row])? + in_the_log(&exceptions)?,
                ),
                (
                    "metric",
                    metric_bytes(shared, &metric).all,
                    in_the_log(&metric_to_rows(&metric, resource, None, &context))?,
                ),
                (
                    "profile",
                    ProfileTables::of(&tables).profile_bytes(shared, &profile),
                    in_the_log(&[row])? + in_the_log(&samples)? + in_the_log(&stacks)?,
                ),
            ] {
                assert!(
                    counted <= 2 * stored && stored <= 2 * counted,
                    "{what}: {counted} counted, {stored} in the log"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_projects_refusals_are_one_line_in_ten_minutes() {
        let mut logged = HashMap::new();
        let first = Instant::now();
        assert!(is_news(&mut logged, "one", first));
        assert!(!is_news(&mut logged, "one", first + QUIET_FOR / 2));
        assert!(is_news(&mut logged, "two", first + QUIET_FOR / 2));
        assert!(is_news(&mut logged, "one", first + QUIET_FOR));
        assert!(!is_news(&mut logged, "two", first + QUIET_FOR));
    }

    #[test]
    fn a_log_that_is_set_to_take_more_is_given_more() -> Result<(), UnpackedTooLarge> {
        for (log, megabytes) in [(0, 256), (512, 512), (1024, 1024)] {
            let mut rows = Unpacked::rows(log * MB);
            rows.add(megabytes * MB)?;
            assert_eq!(rows.add(1), Err(UnpackedTooLarge::Always { megabytes }));
            // The rows of one record are made at once, whatever the log takes.
            for most in [64, 256] {
                let record = |bytes| {
                    let rows = RowsBytes::of_each([bytes]);
                    Unpacked::rows(log * MB).record(rows, most * MB)
                };
                record(most * MB)?;
                let refused = Err(UnpackedTooLarge::Record { megabytes: most });
                assert_eq!(record(most * MB + 1), refused);
            }
        }
        Ok(())
    }

    /// A body of a million values is taken.
    #[test]
    fn json_takes_what_its_values_do() -> Result<(), UnpackedTooLarge> {
        for (value, taken) in [
            ("{}", 256),
            ("\"a, b\"", 256),
            ("-1.5", 64),
            ("[1,{\"a\":null}]", 896),
        ] {
            let mut unpacked = Unpacked::default();
            unpacked.json(value.as_bytes())?;
            assert_eq!(unpacked.bytes, taken, "{value}");
        }
        let many = |value: &str, count: usize| {
            format!("[{value}{}]", format!(",{value}").repeat(count - 1))
        };
        Unpacked::default().json(many("{}", 1_000_000).as_bytes())?;
        for (value, count) in [("{}", 1_100_000), ("0", 4_300_000)] {
            let refused = Unpacked::default().json(many(value, count).as_bytes());
            assert_eq!(
                refused,
                Err(UnpackedTooLarge::Always { megabytes: 256 }),
                "{value}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_text_of_a_record_is_read_as_json_unless_it_takes_too_much() {
        let read = json_in_a_record("{\"kind\":\"Pod\"}");
        assert_eq!(read, Some(json!({ "kind": "Pod" })));
        assert_eq!(json_in_a_record("{\"kind\""), None);
        // serde_json reads the text under this key as JSON of its own, whose values nobody counts.
        let uncounted = json!({ "$serde_json::private::RawValue": "[1,2]" }).to_string();
        assert_eq!(json_in_a_record(&uncounted), None);
        let objects = |count| format!("[{}0]", "{\"a\":0},".repeat(count));
        assert!(json_in_a_record(&objects(100_000)).is_some());
        assert_eq!(json_in_a_record(&objects(120_000)), None);
    }

    #[test]
    fn a_line_is_a_record() -> Result<(), UnpackedTooLarge> {
        let mut unpacked = Unpacked::default();
        unpacked.lines("a\n\r\n  \nb")?;
        assert_eq!(unpacked.bytes, 2 * RECORD_BYTES);
        let refused = Unpacked::default().lines(&"a\n".repeat(300_000));
        assert_eq!(refused, Err(UnpackedTooLarge::Always { megabytes: 256 }));
        Ok(())
    }

    #[test]
    fn metric_bytes_accounts_for_every_otlp_metric_data_variant() {
        use crate::otlp_codec::{
            ExponentialBuckets, ExponentialHistogramDataPoint, HistogramDataPoint, NumberDataPoint,
            QuantileValue, SummaryDataPoint,
        };
        let make = |data: OtlpMetricData| OtlpMetric {
            name: "http.duration".to_string(),
            description: "latency".to_string(),
            unit: "ms".to_string(),
            data,
        };
        let metric_bytes = |shared, metric: &OtlpMetric| metric_bytes(shared, metric).all;
        assert_eq!(metric_bytes(16, &make(OtlpMetricData::Empty)), 0);
        assert!(
            metric_bytes(
                16,
                &make(OtlpMetricData::Gauge(vec![NumberDataPoint::default()]))
            ) > RECORD_BYTES
        );
        assert!(
            metric_bytes(
                16,
                &make(OtlpMetricData::Histogram {
                    data_points: vec![HistogramDataPoint {
                        bucket_counts: vec![1, 2, 3],
                        explicit_bounds: vec![10.0, 50.0],
                        ..HistogramDataPoint::default()
                    }],
                    aggregation_temporality: 2,
                })
            ) > RECORD_BYTES
        );
        assert!(
            metric_bytes(
                16,
                &make(OtlpMetricData::ExponentialHistogram {
                    data_points: vec![ExponentialHistogramDataPoint {
                        positive: ExponentialBuckets {
                            offset: 0,
                            bucket_counts: vec![1, 2],
                        },
                        negative: ExponentialBuckets {
                            offset: 0,
                            bucket_counts: vec![1],
                        },
                        ..ExponentialHistogramDataPoint::default()
                    }],
                    aggregation_temporality: 2,
                })
            ) > RECORD_BYTES
        );
        assert!(
            metric_bytes(
                16,
                &make(OtlpMetricData::Summary(vec![SummaryDataPoint {
                    quantile_values: vec![QuantileValue {
                        quantile: 0.99,
                        value: 120.0,
                    }],
                    ..SummaryDataPoint::default()
                }]))
            ) > RECORD_BYTES
        );
    }
}
