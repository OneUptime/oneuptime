//! The shape every security event takes before it is a row (`NormalizedSecurityEvent.ts`).
//!
//! A 1:1 port of Node's `NormalizedSecurityEvent` interface: what the log parsers
//! (`crate::log_parsers`) make of a line, and the normalizers (`crate::event_normalizer`,
//! `crate::connector_normalizers`) of an event sent to OneUptime or read from a product. Its
//! ClickHouse row is `ou-telemetry`'s (`security_event_rows`).

use chrono::{DateTime, Utc};
use ou_wire::{storable_json, storable_text};
use serde_json::{Map, Value};
use std::borrow::Cow;

/// Where a copy of the same record stored before can have its time (`storedTimeRange`).
///
/// Node's field is `StartAndEndTime | null | undefined`: absent when `time` is the record's
/// own, `null` when a copy can have any time, a range when `time` is when OneUptime stored it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StoredTimeRange {
    /// `undefined`: `time` is the record's own, the same each time it is read.
    #[default]
    Undefined,
    /// `null`: anywhere (the source gave no time, or one it moves).
    Anywhere,
    /// `{ startTime, endTime }`: from the record's own time to when it was read.
    Between {
        /// The record's own time.
        start_time: DateTime<Utc>,
        /// When it was read.
        end_time: DateTime<Utc>,
    },
}

/// One security event, as Node's `NormalizedSecurityEvent` has it.
///
/// Text fields Node types `string` are `String` (empty when the source does not say); its
/// optional ones (`traceId?: string`) are `Option<String>`. A log parser's event always names
/// its trace, span and session (`Some`, empty when the line carried none), as Node's does.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NormalizedEvent {
    /// The event's time: the record's own, else the log line's.
    pub time: DateTime<Utc>,
    /// The source's id for the record, else one derived from the log record.
    pub event_uid: String,
    /// Other ids the same record may already be stored under; empty when none.
    pub event_uid_aliases: Vec<String>,
    /// Where a copy stored before can have its time.
    pub stored_time_range: StoredTimeRange,
    /// OCSF category id.
    pub category_uid: i32,
    /// OCSF category name.
    pub category_name: String,
    /// OCSF class id.
    pub class_uid: i32,
    /// OCSF class name (the source's own for class 0).
    pub class_name: String,
    /// OCSF activity name.
    pub activity_name: String,
    /// OCSF severity id.
    pub severity_id: i32,
    /// OCSF severity name.
    pub severity_name: String,
    /// Outcome: Success, Failure, ...; empty when the source does not say.
    pub status_name: String,
    /// One-line summary.
    pub message: String,
    /// Who made the record.
    pub vendor_name: String,
    /// The product that made it.
    pub product_name: String,
    /// The rule that found it, for a finding.
    pub rule_id: String,
    /// That rule's name.
    pub rule_name: String,
    /// MITRE ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// MITRE ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// Who acted.
    pub principal_user: String,
    /// The host that acted.
    pub principal_host: String,
    /// The address the activity came from.
    pub principal_ip: String,
    /// The acting process.
    pub principal_process: String,
    /// The process the event is about: its file name.
    pub process_name: String,
    /// Its executable's full path.
    pub process_path: String,
    /// Its command line.
    pub process_command_line: String,
    /// Its parent's file name.
    pub parent_process_name: String,
    /// Its parent's executable's full path.
    pub parent_process_path: String,
    /// Its parent's command line.
    pub parent_process_command_line: String,
    /// Who was acted on.
    pub target_user: String,
    /// The host acted on.
    pub target_host: String,
    /// The address it went to.
    pub target_ip: String,
    /// The port it went to (`0` when none).
    pub target_port: i32,
    /// The resource acted on.
    pub target_resource: String,
    /// Every entity value the event names, each once.
    pub observables: Vec<String>,
    /// The record's fields, flat, with text values.
    pub attributes: Map<String, Value>,
    /// The trace the record was written in.
    pub trace_id: Option<String>,
    /// The span the record was written in.
    pub span_id: Option<String>,
    /// The session the record was written in.
    pub session_id: Option<String>,
    /// How far the request got, when somebody followed it.
    pub request_outcome: Option<String>,
}

fn sanitize_string(text: &mut String) {
    if let Cow::Owned(cleaned) = storable_text(text) {
        *text = cleaned;
    }
}

fn sanitize_strings(items: &mut [String]) {
    for item in items {
        sanitize_string(item);
    }
}

fn sanitize_json_map(map: &mut Map<String, Value>) {
    let taken = Value::Object(std::mem::take(map));
    *map = match storable_json(&taken) {
        Cow::Borrowed(_) => match taken {
            Value::Object(original) => original,
            _ => Map::new(),
        },
        Cow::Owned(Value::Object(cleaned)) => cleaned,
        Cow::Owned(_) => Map::new(),
    };
}

impl NormalizedEvent {
    /// Replaces U+0000 with U+FFFD in every text field, list item, and attribute key/value so
    /// downstream PostgreSQL text and JSONB writes never reject an event due to embedded null
    /// bytes.
    pub fn sanitize_null_bytes(&mut self) {
        sanitize_string(&mut self.event_uid);
        sanitize_strings(&mut self.event_uid_aliases);
        sanitize_string(&mut self.category_name);
        sanitize_string(&mut self.class_name);
        sanitize_string(&mut self.activity_name);
        sanitize_string(&mut self.severity_name);
        sanitize_string(&mut self.status_name);
        sanitize_string(&mut self.message);
        sanitize_string(&mut self.vendor_name);
        sanitize_string(&mut self.product_name);
        sanitize_string(&mut self.rule_id);
        sanitize_string(&mut self.rule_name);
        sanitize_strings(&mut self.mitre_tactics);
        sanitize_strings(&mut self.mitre_techniques);
        sanitize_string(&mut self.principal_user);
        sanitize_string(&mut self.principal_host);
        sanitize_string(&mut self.principal_ip);
        sanitize_string(&mut self.principal_process);
        sanitize_string(&mut self.process_name);
        sanitize_string(&mut self.process_path);
        sanitize_string(&mut self.process_command_line);
        sanitize_string(&mut self.parent_process_name);
        sanitize_string(&mut self.parent_process_path);
        sanitize_string(&mut self.parent_process_command_line);
        sanitize_string(&mut self.target_user);
        sanitize_string(&mut self.target_host);
        sanitize_string(&mut self.target_ip);
        sanitize_string(&mut self.target_resource);
        sanitize_strings(&mut self.observables);
        sanitize_json_map(&mut self.attributes);
        if let Some(trace_id) = &mut self.trace_id {
            sanitize_string(trace_id);
        }
        if let Some(span_id) = &mut self.span_id {
            sanitize_string(span_id);
        }
        if let Some(session_id) = &mut self.session_id {
            sanitize_string(session_id);
        }
        if let Some(request_outcome) = &mut self.request_outcome {
            sanitize_string(request_outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sanitize_null_bytes_replaces_nul_across_fields_and_attributes() {
        let mut attrs = Map::new();
        attrs.insert("key\0one".to_string(), json!("val\0ue"));
        attrs.insert("keep\u{FFFD}".to_string(), json!("original"));
        attrs.insert("keep\0".to_string(), json!("colliding"));
        let mut event = NormalizedEvent {
            principal_user: "ro\0ot".to_string(),
            message: "failed\0sign-in".to_string(),
            observables: vec!["ro\0ot".to_string(), "198.51.100.201".to_string()],
            trace_id: Some("tr\0ace".to_string()),
            attributes: attrs,
            ..NormalizedEvent::default()
        };
        event.sanitize_null_bytes();
        assert_eq!(event.principal_user, "ro\u{FFFD}ot");
        assert_eq!(event.message, "failed\u{FFFD}sign-in");
        assert_eq!(
            event.observables,
            vec!["ro\u{FFFD}ot".to_string(), "198.51.100.201".to_string()]
        );
        assert_eq!(event.trace_id.as_deref(), Some("tr\u{FFFD}ace"));
        assert_eq!(
            event.attributes.get("key\u{FFFD}one"),
            Some(&json!("val\u{FFFD}ue"))
        );
        assert_eq!(
            event.attributes.get("keep\u{FFFD}"),
            Some(&json!("original"))
        );
        assert!(!event.attributes.contains_key("keep\0"));
    }
}
