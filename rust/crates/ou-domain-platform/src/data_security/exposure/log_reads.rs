//! What OneUptime read of a store's own access logs for an exposure's window, as a case keeps it
//! (the record half of Node's `Types/DataSecurity/AccessLogReads.ts` at `9d77202ce4e`): the
//! reads counted by who made them - anyone on the internet, accounts outside the company,
//! requesters it cannot place, the cloud's services, the company's own - and the outside
//! principals, shown only to a reader who may see who can reach the store. Pure.

use serde_json::{json, Map, Value};

/// Where the logs came from (`ExposureLogSource`).
pub const S3_SERVER_ACCESS_LOGS: &str = "S3ServerAccessLogs";

/// Whether the logs were read (`ExposureLogReadStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogReadStatus {
    /// OneUptime read the logs of the window: all of them, or as far as its limits let it.
    Read,
    /// It could not.
    NotReadable,
}

impl LogReadStatus {
    /// As Node stores it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::NotReadable => "NotReadable",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        [Self::Read, Self::NotReadable]
            .into_iter()
            .find(|status| status.as_str() == value)
    }
}

/// Why the logs could not be read (`ExposureLogUnreadReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogUnreadReason {
    /// A store whose access logs OneUptime does not read (only S3 buckets').
    NotSupported,
    /// The store's connection may not read objects.
    NoContentAccess,
    /// The store logs no reads now, or its logging target could not be read.
    LoggingOff,
    /// The bucket the logs are written to refused, or could not be read.
    LogsUnreadable,
    /// No time the store was exposed to read the logs for.
    NoWindow,
}

impl LogUnreadReason {
    /// Every one, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::NotSupported,
        Self::NoContentAccess,
        Self::LoggingOff,
        Self::LogsUnreadable,
        Self::NoWindow,
    ];

    /// As Node stores it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotSupported => "NotSupported",
            Self::NoContentAccess => "NoContentAccess",
            Self::LoggingOff => "LoggingOff",
            Self::LogsUnreadable => "LogsUnreadable",
            Self::NoWindow => "NoWindow",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|reason| reason.as_str() == value)
    }
}

/// Why a read stopped before the window's end (`ExposureLogStop`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogStop {
    /// Its time ran out.
    TimeLimit,
    /// It read as many files as it may.
    FileLimit,
    /// And as many bytes.
    ByteLimit,
    /// A log file could not be read: the files after it were not.
    ReadFailed,
}

impl LogStop {
    /// Every one, in Node's order.
    pub const ALL: [Self; 4] = [
        Self::TimeLimit,
        Self::FileLimit,
        Self::ByteLimit,
        Self::ReadFailed,
    ];

    /// As Node stores it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TimeLimit => "TimeLimit",
            Self::FileLimit => "FileLimit",
            Self::ByteLimit => "ByteLimit",
            Self::ReadFailed => "ReadFailed",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|stop| stop.as_str() == value)
    }
}

/// Reads, added up (`AccessLogCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LogCounts {
    /// How many.
    pub reads: u64,
    /// Of how many bytes.
    pub bytes: u64,
    /// Of how many distinct objects; never their names.
    pub objects: u64,
}

impl LogCounts {
    fn to_json(self, extra: Option<(&str, u64)>) -> Value {
        let mut out = Map::from_iter([
            ("reads".to_string(), json!(self.reads)),
            ("bytes".to_string(), json!(self.bytes)),
            ("objects".to_string(), json!(self.objects)),
        ]);
        if let Some((key, value)) = extra {
            out.insert(key.to_string(), json!(value));
        }
        Value::Object(out)
    }
}

/// An outside principal that read the store (`ExposureLogPrincipal`): shown only to a reader who
/// may see who can reach it, never to OneUptime AI.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogPrincipal {
    /// Who, as the log names them.
    pub principal: String,
    /// Their account.
    pub account_id: Option<String>,
    /// How many reads.
    pub reads: u64,
    /// Of how many bytes.
    pub bytes: u64,
    /// The first, as an ISO text.
    pub first_at: String,
    /// The last.
    pub last_at: String,
}

/// The most outside principals a read keeps by name (`MAX_LOG_PRINCIPALS`).
pub const MAX_LOG_PRINCIPALS: usize = 50;

/// What a read of the store's access logs found (`ExposureLogRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRead {
    /// Whether they were read.
    pub status: LogReadStatus,
    /// Why not.
    pub reason: Option<LogUnreadReason>,
    /// When.
    pub read_at: String,
    /// The window it read for.
    pub window_start: Option<String>,
    /// And its end.
    pub window_end: Option<String>,
    /// Where the logs are: "s3://bucket/prefix".
    pub log_location: Option<String>,
    /// How many log files it read.
    pub log_files_read: u64,
    /// Every log file of the window was read.
    pub is_complete: bool,
    /// Why it stopped before the window's end.
    pub stopped_because: Option<LogStop>,
    /// The last moment the log files read reach, when it stopped early.
    pub read_through: Option<String>,
    /// Anyone on the internet.
    pub anonymous: LogCounts,
    /// From how many addresses.
    pub anonymous_addresses: u64,
    /// Accounts outside the company.
    pub outside: LogCounts,
    /// How many accounts.
    pub outside_accounts: u64,
    /// Requesters it cannot place.
    pub unknown: LogCounts,
    /// How many.
    pub unknown_requesters: u64,
    /// The cloud's services.
    pub services: LogCounts,
    /// The company's own.
    pub own: LogCounts,
    /// Listings of the bucket's objects from outside the company: names, not content.
    pub listings_from_outside: u64,
    /// More distinct objects were read than a read tells apart.
    pub is_object_count_capped: bool,
    /// The outside principals, the most reads first.
    pub outside_principals: Vec<LogPrincipal>,
}

/// `count`: a whole number of zero or more, else zero.
fn count(value: Option<&Value>) -> u64 {
    match value.and_then(Value::as_f64) {
        Some(number) if number.is_finite() && number >= 0.0 => number.floor() as u64,
        _ => 0,
    }
}

/// `text`: a non-empty text held to `max_length` UTF-16 units, else none.
fn text(value: Option<&Value>, max_length: usize) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(|text| ou_database_agent::js::utf16_prefix(text, max_length).to_string())
}

fn counts_of(value: Option<&Value>) -> LogCounts {
    let value = value.filter(|value| value.is_object());
    LogCounts {
        reads: count(value.and_then(|value| value.get("reads"))),
        bytes: count(value.and_then(|value| value.get("bytes"))),
        objects: count(value.and_then(|value| value.get("objects"))),
    }
}

/// `readExposureLogRead`: a read as a case keeps it, or none - none kept, or one this build
/// cannot read.
pub fn read_log_read(value: Option<&Value>) -> Option<LogRead> {
    let value = value.filter(|value| value.is_object())?;
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .and_then(LogReadStatus::parse)?;
    let read_at = text(value.get("readAt"), 40)?;
    let part = |key: &str| value.get(key).filter(|part| part.is_object());
    let principals = value
        .get("outsidePrincipals")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| item.is_object())
                .take(MAX_LOG_PRINCIPALS)
                .map(|item| LogPrincipal {
                    principal: text(item.get("principal"), 2048).unwrap_or_default(),
                    account_id: text(item.get("accountId"), 12),
                    reads: count(item.get("reads")),
                    bytes: count(item.get("bytes")),
                    first_at: text(item.get("firstAt"), 40).unwrap_or_default(),
                    last_at: text(item.get("lastAt"), 40).unwrap_or_default(),
                })
                .filter(|principal| !principal.principal.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Some(LogRead {
        status,
        reason: value
            .get("reason")
            .and_then(Value::as_str)
            .and_then(LogUnreadReason::parse),
        read_at,
        window_start: text(value.get("windowStart"), 40),
        window_end: text(value.get("windowEnd"), 40),
        log_location: text(value.get("logLocation"), 1100),
        log_files_read: count(value.get("logFilesRead")),
        is_complete: value.get("isComplete") == Some(&Value::Bool(true)),
        stopped_because: value
            .get("stoppedBecause")
            .and_then(Value::as_str)
            .and_then(LogStop::parse),
        read_through: text(value.get("readThrough"), 40),
        anonymous: counts_of(part("anonymous")),
        anonymous_addresses: count(part("anonymous").and_then(|part| part.get("addresses"))),
        outside: counts_of(part("outside")),
        outside_accounts: count(part("outside").and_then(|part| part.get("accounts"))),
        unknown: counts_of(part("unknown")),
        unknown_requesters: count(part("unknown").and_then(|part| part.get("requesters"))),
        services: counts_of(value.get("services")),
        own: counts_of(value.get("own")),
        listings_from_outside: count(value.get("listingsFromOutside")),
        is_object_count_capped: value.get("isObjectCountCapped") == Some(&Value::Bool(true)),
        outside_principals: principals,
    })
}

impl LogRead {
    /// `getReadsFromOutside`: the reads from outside the company - anyone on the internet,
    /// outside accounts and requesters it cannot place.
    pub fn reads_from_outside(&self) -> LogCounts {
        LogCounts {
            reads: self.anonymous.reads + self.outside.reads + self.unknown.reads,
            bytes: self.anonymous.bytes + self.outside.bytes + self.unknown.bytes,
            objects: self.anonymous.objects + self.outside.objects + self.unknown.objects,
        }
    }

    /// `withoutLogPrincipals`: the same read with nobody named - for a reader who may not read
    /// who can reach the store.
    pub fn without_principals(&self) -> Self {
        Self {
            outside_principals: Vec::new(),
            ..self.clone()
        }
    }

    /// `isLogReadForWindow`: whether it was made for the window as it is now - the window can
    /// change after it (a reopened exposure, a change found in the cloud's log).
    pub fn is_for_window(&self, window_start: Option<&str>, window_end: Option<&str>) -> bool {
        self.window_start.as_deref() == window_start
            && (self.window_end.as_deref() == window_end
                // A window still open when it was read reaches the moment it was read.
                || (window_end.is_none()
                    && self
                        .window_end
                        .as_deref()
                        .is_some_and(|end| end <= self.read_at.as_str())))
    }

    /// The read as a case keeps it, and the server answers it: what it does not say left out.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                out.insert(key.to_string(), value);
            }
        };
        put("source", Some(json!(S3_SERVER_ACCESS_LOGS)));
        put("status", Some(json!(self.status.as_str())));
        put("reason", self.reason.map(|reason| json!(reason.as_str())));
        put("readAt", Some(json!(self.read_at)));
        put(
            "windowStart",
            self.window_start.as_ref().map(|at| json!(at)),
        );
        put("windowEnd", self.window_end.as_ref().map(|at| json!(at)));
        put(
            "logLocation",
            self.log_location.as_ref().map(|at| json!(at)),
        );
        put("logFilesRead", Some(json!(self.log_files_read)));
        put("isComplete", Some(json!(self.is_complete)));
        put(
            "stoppedBecause",
            self.stopped_because.map(|stop| json!(stop.as_str())),
        );
        put(
            "readThrough",
            self.read_through.as_ref().map(|at| json!(at)),
        );
        put(
            "anonymous",
            Some(
                self.anonymous
                    .to_json(Some(("addresses", self.anonymous_addresses))),
            ),
        );
        put(
            "outside",
            Some(
                self.outside
                    .to_json(Some(("accounts", self.outside_accounts))),
            ),
        );
        put(
            "unknown",
            Some(
                self.unknown
                    .to_json(Some(("requesters", self.unknown_requesters))),
            ),
        );
        put("services", Some(self.services.to_json(None)));
        put("own", Some(self.own.to_json(None)));
        put(
            "listingsFromOutside",
            Some(json!(self.listings_from_outside)),
        );
        put(
            "isObjectCountCapped",
            Some(json!(self.is_object_count_capped)),
        );
        put(
            "outsidePrincipals",
            Some(Value::Array(
                self.outside_principals
                    .iter()
                    .map(|principal| {
                        let mut item = Map::from_iter([
                            ("principal".to_string(), json!(principal.principal)),
                            ("reads".to_string(), json!(principal.reads)),
                            ("bytes".to_string(), json!(principal.bytes)),
                            ("firstAt".to_string(), json!(principal.first_at)),
                            ("lastAt".to_string(), json!(principal.last_at)),
                        ]);
                        if let Some(account) = &principal.account_id {
                            item.insert("accountId".to_string(), json!(account));
                        }
                        Value::Object(item)
                    })
                    .collect(),
            )),
        );
        Value::Object(out)
    }
}

/// `getLogReadFromOutside`: whether the logs read for a window show reads from outside - yes
/// when they show any, no only when every log file of the window was read and none did. Logs
/// read in part prove nothing of what they did not reach.
pub fn log_read_from_outside(read: Option<&LogRead>) -> Option<bool> {
    let read = read.filter(|read| read.status == LogReadStatus::Read)?;
    if read.reads_from_outside().reads > 0 {
        return Some(true);
    }
    read.is_complete.then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept() -> Value {
        json!({
            "source": "S3ServerAccessLogs", "status": "Read", "readAt": "2026-12-02T00:00:00.000Z",
            "windowStart": "2026-12-01T00:00:00.000Z", "windowEnd": "2026-12-01T12:00:00.000Z",
            "logLocation": "s3://example-store-logs/access/", "logFilesRead": 12.7, "isComplete": true,
            "anonymous": { "reads": 3, "bytes": 2048, "objects": 2, "addresses": 1 },
            "outside": { "reads": 1, "bytes": 10, "objects": 1, "accounts": 1 },
            "unknown": { "reads": -4 },
            "services": { "reads": 9 }, "own": "not counts",
            "listingsFromOutside": 2, "isObjectCountCapped": false,
            "outsidePrincipals": [
                { "principal": "arn:aws:iam::000000000000:user/example", "accountId": "000000000000",
                  "reads": 1, "bytes": 10, "firstAt": "2026-12-01T01:00:00.000Z", "lastAt": "2026-12-01T01:00:00.000Z" },
                { "principal": "" }, "not a principal"
            ]
        })
    }

    #[test]
    fn a_kept_read_reads_back_whole_and_writes_the_same() -> Result<(), String> {
        let read = read_log_read(Some(&kept())).ok_or("a read")?;
        assert_eq!(read.status, LogReadStatus::Read);
        assert_eq!(read.log_files_read, 12);
        assert_eq!(read.unknown, LogCounts::default());
        assert_eq!(read.services.reads, 9);
        assert_eq!(read.own, LogCounts::default());
        assert_eq!(read.outside_principals.len(), 1);
        assert_eq!(
            read.reads_from_outside(),
            LogCounts {
                reads: 4,
                bytes: 2058,
                objects: 3
            }
        );
        assert_eq!(log_read_from_outside(Some(&read)), Some(true));
        assert!(read.without_principals().outside_principals.is_empty());
        assert_eq!(read_log_read(Some(&read.to_json())), Some(read.clone()));
        // No status, or no time: none this build can read.
        assert_eq!(read_log_read(Some(&json!({ "status": "Read" }))), None);
        assert_eq!(
            read_log_read(Some(&json!({ "status": "Lost", "readAt": "x" }))),
            None
        );
        assert_eq!(read_log_read(None), None);
        Ok(())
    }

    #[test]
    fn logs_read_in_part_with_nothing_found_prove_nothing() -> Result<(), String> {
        let mut read = read_log_read(Some(&kept())).ok_or("a read")?;
        read.anonymous = LogCounts::default();
        read.outside = LogCounts::default();
        assert_eq!(log_read_from_outside(Some(&read)), Some(false));
        read.is_complete = false;
        assert_eq!(log_read_from_outside(Some(&read)), None);
        read.status = LogReadStatus::NotReadable;
        assert_eq!(log_read_from_outside(Some(&read)), None);
        Ok(())
    }

    #[test]
    fn a_read_is_for_the_window_it_was_made_for_or_one_still_open_it_reached() -> Result<(), String>
    {
        let read = read_log_read(Some(&kept())).ok_or("a read")?;
        let start = Some("2026-12-01T00:00:00.000Z");
        assert!(read.is_for_window(start, Some("2026-12-01T12:00:00.000Z")));
        // The window is still open now, and the read reached the moment it was made.
        assert!(read.is_for_window(start, None));
        assert!(!read.is_for_window(start, Some("2026-12-03T00:00:00.000Z")));
        assert!(!read.is_for_window(Some("2026-11-30T00:00:00.000Z"), None));
        Ok(())
    }
}
