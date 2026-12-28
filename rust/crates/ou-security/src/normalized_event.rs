//! The shape every security event takes before it is a row (`NormalizedSecurityEvent.ts`).
//!
//! A 1:1 port of Node's `NormalizedSecurityEvent` interface: what the log parsers
//! (`crate::log_parsers`) make of a line, and the normalizers (`crate::event_normalizer`,
//! `crate::connector_normalizers`) of an event sent to OneUptime or read from a product. Its
//! ClickHouse row is `ou-telemetry`'s (`security_event_rows`).

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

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
