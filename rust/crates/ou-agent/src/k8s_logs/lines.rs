//! Log lines: cut out of what the Kubernetes API sends, and put into the batch OneUptime gets.

use crate::severity::{DerivedSeverity, LogStreamKind, SEVERITY_INFERRED_ATTR};
use chrono::DateTime;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Minimum hard cap on a single unterminated log line (256 KiB).
pub(super) const MIN_MAX_LINE_BYTES: usize = 256 * 1024;

/// OTLP instrumentation scope name of the tailer's records.
pub(super) const K8S_LOG_TAILER_SCOPE: &str = "oneuptime.kubernetes-log-tailer";

/// Reads the `<RFC3339Nano> ` that the kubelet puts before each line with `timestamps=true` as
/// Unix nanoseconds (clamped at the epoch); `None` when there is no representable timestamp.
pub(super) fn parse_timestamped_line(line: &str) -> Option<(i64, &str)> {
    let (time, body) = line.split_once(' ')?;
    let nanos = DateTime::parse_from_rfc3339(time)
        .ok()?
        .timestamp_nanos_opt()?;
    Some((nanos.max(0), body))
}

/// Cuts a stream of bytes into lines.
///
/// A line longer than the cap is given up to there, cut before a whole character, and the
/// rest of it is left out.
#[derive(Debug)]
pub(super) struct BoundedLineSplitter {
    max_line_bytes: usize,
    carry: Vec<u8>,
    dropping_until_newline: bool,
}

impl BoundedLineSplitter {
    /// Creates a splitter with the cap `max(max_line_bytes, 256 KiB)`.
    pub(super) fn new(max_line_bytes: usize) -> Self {
        Self::with_exact_cap(max_line_bytes.max(MIN_MAX_LINE_BYTES))
    }

    /// Creates a splitter with exactly that cap.
    pub(super) fn with_exact_cap(max_line_bytes: usize) -> Self {
        Self {
            max_line_bytes: max_line_bytes.max(1),
            carry: Vec::new(),
            dropping_until_newline: false,
        }
    }

    /// Takes the next bytes and gives the lines that end in them.
    pub(super) fn push_chunk(&mut self, chunk: impl AsRef<[u8]>) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = chunk.as_ref();
        while let Some(end) = rest.iter().position(|byte| *byte == b'\n') {
            self.carry_on(&rest[..end], &mut out);
            self.dropping_until_newline = false;
            out.extend(self.finish());
            rest = &rest[end + 1..];
        }
        self.carry_on(rest, &mut out);
        out
    }

    /// Adds a piece of a line; what is longer than the cap is given at once.
    fn carry_on(&mut self, piece: &[u8], out: &mut Vec<String>) {
        if self.dropping_until_newline {
            return;
        }
        let room = (self.max_line_bytes + 1).saturating_sub(self.carry.len());
        self.carry
            .extend_from_slice(&piece[..piece.len().min(room)]);
        // One byte more than the cap may still be the `\r` of the line's end.
        let is_too_long = match self.carry.get(self.max_line_bytes) {
            Some(b'\r') => piece.len() > room,
            Some(_) => true,
            None => false,
        };
        if is_too_long {
            let mut end = self.max_line_bytes;
            while end + 3 > self.max_line_bytes && end > 0 && self.carry[end] & 0xC0 == 0x80 {
                end -= 1;
            }
            self.carry.truncate(end);
            out.push(into_text(std::mem::take(&mut self.carry)));
            self.dropping_until_newline = true;
        }
    }

    /// Gives what came after the last line's end.
    pub(super) fn finish(&mut self) -> Option<String> {
        self.dropping_until_newline = false;
        let mut line = std::mem::take(&mut self.carry);
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        (!line.is_empty()).then(|| into_text(line))
    }
}

fn into_text(line: Vec<u8>) -> String {
    String::from_utf8(line)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// Where a container's log lines come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LogSource {
    /// Pod namespace.
    pub(super) namespace: String,
    /// Pod name.
    pub(super) pod_name: String,
    /// Pod UID.
    pub(super) pod_uid: String,
    /// Container name.
    pub(super) container_name: String,
    /// Node name (left out of the record when empty).
    pub(super) node_name: String,
    /// Derived `service.name`.
    pub(super) service_name: String,
    /// Pod labels (`k8s.pod.label.*`).
    pub(super) labels: BTreeMap<String, String>,
}

/// One log record on its way to OneUptime.
#[derive(Debug, Clone)]
pub(super) struct K8sLogEntry {
    /// Where it comes from.
    pub(super) source: Arc<LogSource>,
    /// Its time in Unix nanoseconds.
    pub(super) timestamp_nanos: i64,
    /// Its text, all lines of a multi-line record.
    pub(super) body: String,
    /// The severity its text says.
    pub(super) severity: DerivedSeverity,
}

/// Puts the records into an OTLP-HTTP JSON payload, those of one container under one resource.
pub(super) fn build_k8s_otlp_logs_payload(
    cluster_name: &str,
    oneuptime_labels: &BTreeMap<String, String>,
    entries: Vec<K8sLogEntry>,
) -> Value {
    let mut groups: Vec<(Arc<LogSource>, Vec<Value>)> = Vec::new();
    let mut group_of: HashMap<usize, usize> = HashMap::new();
    for entry in entries {
        let index = *group_of
            .entry(Arc::as_ptr(&entry.source) as usize)
            .or_insert_with(|| {
                groups.push((entry.source.clone(), Vec::new()));
                groups.len() - 1
            });
        let (time, severity) = (entry.timestamp_nanos.to_string(), entry.severity);
        // The API gives what a container writes to stdout and to stderr as one stream.
        let mut attributes = vec![text_attribute(
            "log.iostream",
            LogStreamKind::Stdout.as_str(),
        )];
        if !severity.parsed {
            attributes.push(json!({
                "key": SEVERITY_INFERRED_ATTR,
                "value": { "boolValue": true },
            }));
        }
        let mut record = json!({
            "timeUnixNano": time,
            "observedTimeUnixNano": time,
            "severityNumber": severity.number,
            "severityText": severity.text,
            "attributes": attributes,
        });
        record["body"] = Value::Object(
            [("stringValue".to_string(), entry.body.into())]
                .into_iter()
                .collect(),
        );
        groups[index].1.push(record);
    }
    let resource_logs: Vec<Value> = groups
        .into_iter()
        .map(|(source, records)| {
            json!({
                "resource": {
                    "attributes": resource_attributes(cluster_name, oneuptime_labels, &source),
                },
                "scopeLogs": [{
                    "scope": { "name": K8S_LOG_TAILER_SCOPE },
                    "logRecords": Value::Array(records),
                }]
            })
        })
        .collect();
    json!({ "resourceLogs": resource_logs })
}

fn resource_attributes(
    cluster_name: &str,
    oneuptime_labels: &BTreeMap<String, String>,
    source: &LogSource,
) -> Vec<Value> {
    let mut attributes = vec![
        text_attribute("k8s.cluster.name", cluster_name),
        text_attribute("k8s.namespace.name", &source.namespace),
        text_attribute("k8s.pod.name", &source.pod_name),
        text_attribute("k8s.pod.uid", &source.pod_uid),
        text_attribute("k8s.container.name", &source.container_name),
        text_attribute("service.name", &source.service_name),
    ];
    if !source.node_name.is_empty() {
        attributes.push(text_attribute("k8s.node.name", &source.node_name));
    }
    for (key, value) in &source.labels {
        attributes.push(text_attribute(&format!("k8s.pod.label.{key}"), value));
    }
    for (key, value) in oneuptime_labels {
        attributes.push(text_attribute(&format!("oneuptime.label.{key}"), value));
    }
    attributes
}

fn text_attribute(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": { "stringValue": value } })
}
