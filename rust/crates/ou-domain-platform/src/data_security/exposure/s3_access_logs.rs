//! An S3 bucket's server access logs, read for an exposure's window (Node's
//! `Types/DataSecurity/AccessLogReads.ts` and
//! `Server/Utils/DataSecurity/Cloud/Aws/AwsS3AccessLogs.ts` at `9d77202ce4e`, #10951).
//!
//! Where a bucket logs its requests, S3 writes the logs into another bucket of the same account
//! and Region, under a prefix its logging configuration names. With the connection's `"content"`
//! access (`s3:ListBucket` and `s3:GetObject`), OneUptime reads:
//!
//! 1. the bucket's logging configuration (`GetBucketLogging`): where its logs go and whether
//!    their keys are straight under the prefix or partitioned by account, Region, bucket and day;
//! 2. the log objects written from an hour before the window to a day after it (S3 delivers
//!    records within hours of the request), in the order S3 names them;
//! 3. each object's lines, added up by who made each read ([`AccessLogTally`]): only the store's
//!    own lines, only in the window.
//!
//! Bounded in time, files, and bytes; each batch reads up to `concurrency` files at once. Nothing
//! read is kept beyond counts and outside principals: never a key, an address, or a log line.

use super::log_reads::{
    LogCounts, LogPrincipal, LogRead, LogReadStatus, LogStop, LogUnreadReason, MAX_LOG_PRINCIPALS,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration, SecondsFormat, TimeZone, Timelike, Utc};
use futures::future::try_join_all;
use ou_database_agent::js::js_trim;
use ou_domain_core::cloud_savings::aws::read_s3_rest;
use ou_domain_core::cloud_savings::cloud::{CloudError, ConnectionSettings};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::xml::{read_tag, read_tags};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;

/// The operations that send an object's content (`S3_READ_OPERATIONS`).
pub const S3_READ_OPERATIONS: [&str; 6] = [
    "REST.GET.OBJECT",
    "REST.GET.OBJECT_TORRENT",
    "REST.COPY.OBJECT_GET",
    "REST.POST.SELECT",
    "REST.SELECT.OBJECT",
    "WEBSITE.GET.OBJECT",
];

/// The operations that list objects without sending content (`S3_LISTING_OPERATIONS`).
pub const S3_LISTING_OPERATIONS: [&str; 2] = ["REST.GET.BUCKET", "REST.GET.BUCKETVERSIONS"];

/// How long after a request its log record may be delivered (`S3_LOG_DELIVERY_SLACK_IN_HOURS`).
pub const S3_LOG_DELIVERY_SLACK_IN_HOURS: i64 = 24;

/// The most distinct object keys, addresses, or unknown requesters a read tracks
/// (`MAX_DISTINCT_LOG_OBJECTS`).
pub const MAX_DISTINCT_LOG_OBJECTS: usize = 200_000;

/// ListObjectsV2 page size (`LIST_PAGE_SIZE`).
const LIST_PAGE_SIZE: &str = "1000";

/// Default maximum bytes read for XML control responses (GetBucketLogging / ListObjectsV2).
const MAX_XML_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// A person waits for the read: it stops within a request's time (`PERSON_LOG_READ_LIMITS`).
pub const PERSON_LOG_READ_LIMITS: S3LogReadLimitsInTime = S3LogReadLimitsInTime {
    time_in_ms: 25 * 1000,
    max_files: 2_000,
    max_bytes: 256 * 1024 * 1024,
    max_bytes_per_file: 16 * 1024 * 1024,
    concurrency: 8,
};

/// A worker reads it as the case opens: longer and further (`JOB_LOG_READ_LIMITS`).
pub const JOB_LOG_READ_LIMITS: S3LogReadLimitsInTime = S3LogReadLimitsInTime {
    time_in_ms: 150 * 1000,
    max_files: 20_000,
    max_bytes: 2 * 1024 * 1024 * 1024,
    max_bytes_per_file: 16 * 1024 * 1024,
    concurrency: 8,
};

/// How a read is bounded, with a concrete deadline (`S3LogReadLimits`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S3LogReadLimits {
    /// Epoch milliseconds when reading stops.
    pub deadline_at: i64,
    /// Maximum number of log files read.
    pub max_files: u64,
    /// Maximum total bytes read across all log files.
    pub max_bytes: usize,
    /// Maximum bytes read from a single log file.
    pub max_bytes_per_file: usize,
    /// Log files fetched concurrently per batch.
    pub concurrency: usize,
}

/// The same limits with a duration in milliseconds (`S3LogReadLimitsInTime`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct S3LogReadLimitsInTime {
    /// Duration before stopping, in milliseconds.
    pub time_in_ms: i64,
    /// Maximum number of log files read.
    pub max_files: u64,
    /// Maximum total bytes read across all log files.
    pub max_bytes: usize,
    /// Maximum bytes read from a single log file.
    pub max_bytes_per_file: usize,
    /// Log files fetched concurrently per batch.
    pub concurrency: usize,
}

#[cfg(any(test, feature = "testkit"))]
impl S3LogReadLimitsInTime {
    /// Converts these relative limits into concrete limits anchored at `now_ms`.
    pub const fn with_deadline_from(self, now_ms: i64) -> S3LogReadLimits {
        S3LogReadLimits {
            deadline_at: now_ms.saturating_add(self.time_in_ms),
            max_files: self.max_files,
            max_bytes: self.max_bytes,
            max_bytes_per_file: self.max_bytes_per_file,
            concurrency: self.concurrency,
        }
    }
}

/// Who made a request, as the log names them (`S3RequesterKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum S3RequesterKind {
    /// `"-"`: no credentials — anyone on the internet.
    Anonymous,
    /// A principal of one of the company's AWS accounts.
    Own,
    /// A principal of an AWS account outside the company.
    Outside,
    /// An AWS service acting for the account (`"svc:..."`).
    AwsService,
    /// A canonical user that is not the bucket's owner, or another unplaceable requester.
    Unknown,
}

/// One parsed line of an S3 server access log (`S3AccessLogRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3AccessLogRecord {
    /// Canonical user ID of the bucket owner.
    pub bucket_owner: String,
    /// Name of the bucket the request was processed against.
    pub bucket: String,
    /// Timestamp of the request.
    pub time: DateTime<Utc>,
    /// Client IP address (`"-"` if absent).
    pub remote_ip: String,
    /// Requester ARN, canonical ID, service name, or `"-"`.
    pub requester: String,
    /// S3 operation (e.g., `REST.GET.OBJECT`).
    pub operation: String,
    /// Object key (`"-"` if absent).
    pub key: String,
    /// HTTP response status code.
    pub http_status: u16,
    /// Response body bytes sent (`0` for `"-"`).
    pub bytes_sent: u64,
}

/// Where a bucket's server access logs are written (`S3LoggingTarget`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3LoggingTarget {
    /// Target log bucket name.
    pub bucket: String,
    /// Target key prefix (may be empty).
    pub prefix: String,
    /// Whether S3 writes logs under `[prefix][account]/[region]/[bucket]/[YYYY]/[MM]/[DD]/`.
    pub is_partitioned: bool,
}

/// One listing of log objects (`S3LogListing`): a prefix, and optionally where to start after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3LogListing {
    /// Prefix passed to `ListObjectsV2`.
    pub prefix: String,
    /// Optional `start-after` key for the first page.
    pub start_after: Option<String>,
}

/// One page returned by [`S3LogReader::list_log_objects`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct S3LogListPage {
    /// Object keys returned on this page.
    pub keys: Vec<String>,
    /// Continuation token when `IsTruncated` is true.
    pub next_token: Option<String>,
}

/// What a connection's `config.dataSecurity` granted Data Security
/// (`getConnectionDataSecurityLevel`).
pub fn connection_data_security_level(config: Option<&Value>) -> &'static str {
    match config
        .and_then(|value| value.get("dataSecurity"))
        .and_then(Value::as_str)
    {
        Some("content") => "content",
        Some("configuration") => "configuration",
        _ => "off",
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn month_number(abbrev: &str) -> Option<u32> {
    match abbrev {
        "Jan" => Some(1),
        "Feb" => Some(2),
        "Mar" => Some(3),
        "Apr" => Some(4),
        "May" => Some(5),
        "Jun" => Some(6),
        "Jul" => Some(7),
        "Aug" => Some(8),
        "Sep" => Some(9),
        "Oct" => Some(10),
        "Nov" => Some(11),
        "Dec" => Some(12),
        _ => None,
    }
}

/// Parses `"[06/Feb/2019:00:00:38 +0000]"` (with optional matching `[` and `]` brackets) into a
/// UTC timestamp (`parseS3LogTime`).
pub fn parse_s3_log_time(value: &str) -> Option<DateTime<Utc>> {
    let trimmed = if value.starts_with('[') || value.ends_with(']') {
        value.strip_prefix('[')?.strip_suffix(']')?
    } else {
        value
    };
    // Exact format: dd/Mon/yyyy:hh:mm:ss +zzzz (26 ASCII bytes).
    let bytes = trimmed.as_bytes();
    if bytes.len() != 26 {
        return None;
    }
    if bytes[2] != b'/'
        || bytes[6] != b'/'
        || bytes[11] != b':'
        || bytes[14] != b':'
        || bytes[17] != b':'
        || bytes[20] != b' '
        || !matches!(bytes[21], b'+' | b'-')
    {
        return None;
    }
    let day: u32 = trimmed.get(0..2)?.parse().ok()?;
    let month: u32 = month_number(trimmed.get(3..6)?)?;
    let year: i32 = trimmed.get(7..11)?.parse().ok()?;
    let hour: u32 = trimmed.get(12..14)?.parse().ok()?;
    let minute: u32 = trimmed.get(15..17)?.parse().ok()?;
    let second: u32 = trimmed.get(18..20)?.parse().ok()?;
    let off_hours: i64 = trimmed.get(22..24)?.parse().ok()?;
    let off_minutes: i64 = trimmed.get(24..26)?.parse().ok()?;
    if !(0..=23).contains(&off_hours) || !(0..=59).contains(&off_minutes) {
        return None;
    }
    let sign: i64 = if bytes[21] == b'-' { -1 } else { 1 };
    let offset_secs = sign * (off_hours * 60 + off_minutes) * 60;
    let base = Utc
        .with_ymd_and_hms(year, month, day, hour, minute, second)
        .single()?;
    Some(base - Duration::seconds(offset_secs))
}

/// Splits an S3 server access log line into its fields (`splitS3LogFields`): space-separated,
/// except bracketed timestamps `[...]` and quoted fields `"..."` (with `\"` unescaping).
pub fn split_s3_log_fields(line: &str) -> Vec<String> {
    let mut fields: Vec<String> = Vec::new();
    let text = js_trim(line);
    let bytes = text.as_bytes();
    let mut index = 0usize;

    while index < bytes.len() {
        while index < bytes.len() && bytes[index] == b' ' {
            index += 1;
        }
        if index >= bytes.len() {
            break;
        }
        if bytes[index] == b'[' {
            match text.get(index..).and_then(|rest| rest.find(']')) {
                Some(rel_end) => {
                    let end = index + rel_end;
                    if let Some(slice) = text.get(index..=end) {
                        fields.push(slice.to_string());
                    }
                    index = end + 1;
                }
                None => {
                    if let Some(slice) = text.get(index..) {
                        fields.push(slice.to_string());
                    }
                    break;
                }
            }
            continue;
        }
        if bytes[index] == b'"' {
            let mut value = String::new();
            let mut chars = text.get(index + 1..).unwrap_or_default().char_indices();
            let mut consumed_end = bytes.len();
            while let Some((offset, ch)) = chars.next() {
                if ch == '"' {
                    consumed_end = index + 1 + offset + 1;
                    break;
                }
                if ch == '\\' {
                    if let Some((_, escaped)) = chars.next() {
                        value.push(escaped);
                        continue;
                    }
                }
                value.push(ch);
            }
            fields.push(value);
            index = consumed_end;
            continue;
        }
        match text.get(index..).and_then(|rest| rest.find(' ')) {
            Some(rel_end) => {
                let end = index + rel_end;
                if let Some(slice) = text.get(index..end) {
                    fields.push(slice.to_string());
                }
                index = end;
            }
            None => {
                if let Some(slice) = text.get(index..) {
                    fields.push(slice.to_string());
                }
                break;
            }
        }
    }
    fields
}

fn read_bytes_count(value: Option<&str>) -> u64 {
    let Some(value) = value.filter(|v| !v.is_empty() && *v != "-") else {
        return 0;
    };
    match value.parse::<f64>() {
        Ok(number) if number.is_finite() && number >= 0.0 => number.floor() as u64,
        _ => 0,
    }
}

/// Parses one line of an S3 server access log (`parseS3AccessLogLine`).
pub fn parse_s3_access_log_line(line: &str) -> Option<S3AccessLogRecord> {
    let fields = split_s3_log_fields(line);
    if fields.len() < 12 {
        return None;
    }
    let time = parse_s3_log_time(fields.get(2)?)?;
    let status_text = fields.get(9)?;
    if status_text.is_empty() || !status_text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let http_status: u16 = status_text.parse().ok()?;
    Some(S3AccessLogRecord {
        bucket_owner: fields.first()?.clone(),
        bucket: fields.get(1)?.clone(),
        time,
        remote_ip: fields.get(3)?.clone(),
        requester: fields.get(4)?.clone(),
        operation: fields.get(6)?.clone(),
        key: fields.get(7)?.clone(),
        http_status,
        bytes_sent: read_bytes_count(fields.get(11).map(String::as_str)),
    })
}

/// Extracts the 12-digit AWS account ID of an IAM or STS principal ARN, or `""`
/// (`getAccountOfPrincipal`).
pub fn account_of_principal(requester: &str) -> &str {
    // Matches ^arn:aws[a-z-]*:(?:iam|sts)::(\d{12}):
    let Some(rest) = requester.strip_prefix("arn:aws") else {
        return "";
    };
    let Some(colon) = rest.find(':') else {
        return "";
    };
    let partition_tail = &rest[..colon];
    if !partition_tail
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b == b'-')
    {
        return "";
    }
    let after_partition = &rest[colon + 1..];
    let after_service = after_partition
        .strip_prefix("iam::")
        .or_else(|| after_partition.strip_prefix("sts::"));
    let Some(after_service) = after_service else {
        return "";
    };
    let Some(account) = after_service.get(..12) else {
        return "";
    };
    if after_service.as_bytes().get(12) == Some(&b':')
        && account.bytes().all(|b| b.is_ascii_digit())
    {
        account
    } else {
        ""
    }
}

fn is_canonical_user(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Classifies who made an S3 request (`classifyS3Requester`).
pub fn classify_s3_requester(
    requester: &str,
    bucket_owner: &str,
    own_account_ids: &HashSet<String>,
) -> S3RequesterKind {
    let requester = js_trim(requester);
    if requester.is_empty() || requester == "-" {
        return S3RequesterKind::Anonymous;
    }
    if requester.starts_with("svc:") {
        return S3RequesterKind::AwsService;
    }
    let account = account_of_principal(requester);
    if !account.is_empty() {
        return if own_account_ids.contains(account) {
            S3RequesterKind::Own
        } else {
            S3RequesterKind::Outside
        };
    }
    if is_canonical_user(requester) {
        return if requester.eq_ignore_ascii_case(js_trim(bucket_owner)) {
            S3RequesterKind::Own
        } else {
            S3RequesterKind::Unknown
        };
    }
    S3RequesterKind::Unknown
}

/// Whether a record read object content and succeeded (`isSuccessfulS3Read`).
pub fn is_successful_s3_read(record: &S3AccessLogRecord) -> bool {
    S3_READ_OPERATIONS.contains(&record.operation.as_str())
        && matches!(record.http_status, 200 | 206)
}

/// Whether a record listed bucket objects and succeeded (`isSuccessfulS3Listing`).
pub fn is_successful_s3_listing(record: &S3AccessLogRecord) -> bool {
    S3_LISTING_OPERATIONS.contains(&record.operation.as_str()) && record.http_status == 200
}

/// Formats `"YYYY-MM-DD-HH-MM-SS"` in UTC (`getS3LogStamp`).
pub fn s3_log_stamp(at: DateTime<Utc>) -> String {
    format!(
        "{:04}-{:02}-{:02}-{:02}-{:02}-{:02}",
        at.year(),
        at.month(),
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

/// Extracts the UTC timestamp from an S3 server access log object key (`getS3LogObjectTime`).
pub fn s3_log_object_time(key: &str) -> Option<DateTime<Utc>> {
    let name = key.rsplit('/').next().unwrap_or("");
    let bytes = name.as_bytes();
    // Must start with YYYY-MM-DD-HH-MM-SS- (20 ASCII bytes).
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'-'
        || bytes[13] != b'-'
        || bytes[16] != b'-'
        || bytes[19] != b'-'
    {
        return None;
    }
    let year: i32 = name.get(0..4)?.parse().ok()?;
    let month: u32 = name.get(5..7)?.parse().ok()?;
    let day: u32 = name.get(8..10)?.parse().ok()?;
    let hour: u32 = name.get(11..13)?.parse().ok()?;
    let minute: u32 = name.get(14..16)?.parse().ok()?;
    let second: u32 = name.get(17..19)?.parse().ok()?;
    Utc.with_ymd_and_hms(year, month, day, hour, minute, second)
        .single()
}

/// Builds the list of S3 prefix listings that cover `[window_start, window_end]` plus delivery
/// slack (`getS3LogListing`).
pub fn s3_log_listing(
    target: &S3LoggingTarget,
    source_account_id: &str,
    source_region: &str,
    source_bucket: &str,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> Vec<S3LogListing> {
    if !target.is_partitioned {
        let start_after = format!(
            "{}{}",
            target.prefix,
            s3_log_stamp(window_start - Duration::hours(1))
        );
        return vec![S3LogListing {
            prefix: target.prefix.clone(),
            start_after: Some(start_after),
        }];
    }

    let mut listings = Vec::new();
    let last = window_end + Duration::hours(S3_LOG_DELIVERY_SLACK_IN_HOURS);
    let Some(mut day_start) = Utc
        .with_ymd_and_hms(
            window_start.year(),
            window_start.month(),
            window_start.day(),
            0,
            0,
            0,
        )
        .single()
    else {
        return listings;
    };

    while day_start <= last && listings.len() < 366 {
        listings.push(S3LogListing {
            prefix: format!(
                "{}{source_account_id}/{source_region}/{source_bucket}/{:04}/{:02}/{:02}/",
                target.prefix,
                day_start.year(),
                day_start.month(),
                day_start.day()
            ),
            start_after: None,
        });
        day_start += Duration::days(1);
    }
    listings
}

/// Whether a log object's key timestamp is past `window_end` plus delivery slack
/// (`isS3LogObjectPastWindow`).
pub fn is_s3_log_object_past_window(key: &str, window_end: DateTime<Utc>) -> bool {
    s3_log_object_time(key).is_some_and(|written| {
        written > window_end + Duration::hours(S3_LOG_DELIVERY_SLACK_IN_HOURS)
    })
}

/// A read that could not be made, and why (`getUnreadLogs`).
pub fn unread_logs(
    reason: LogUnreadReason,
    now: DateTime<Utc>,
    log_location: Option<String>,
    window_start: Option<String>,
    window_end: Option<String>,
) -> LogRead {
    LogRead {
        status: LogReadStatus::NotReadable,
        reason: Some(reason),
        read_at: iso(now),
        window_start,
        window_end,
        log_location,
        log_files_read: 0,
        is_complete: false,
        stopped_because: None,
        read_through: None,
        anonymous: LogCounts::default(),
        anonymous_addresses: 0,
        outside: LogCounts::default(),
        outside_accounts: 0,
        unknown: LogCounts::default(),
        unknown_requesters: 0,
        services: LogCounts::default(),
        own: LogCounts::default(),
        listings_from_outside: 0,
        is_object_count_capped: false,
        outside_principals: Vec::new(),
    }
}

/// Tallies reads from S3 server access logs across an exposure window (`AccessLogTally`).
#[derive(Debug)]
pub struct AccessLogTally {
    bucket: String,
    start_ms: i64,
    end_ms: i64,
    own_account_ids: HashSet<String>,
    objects: HashMap<S3RequesterKind, HashSet<String>>,
    addresses: HashSet<String>,
    accounts: HashSet<String>,
    requesters: HashSet<String>,
    principals: HashMap<String, LogPrincipal>,
    counts: HashMap<S3RequesterKind, (u64, u64)>,
    listings: u64,
    distinct_objects: usize,
    is_capped: bool,
    /// Number of log files added so far.
    pub files_read: u64,
}

impl AccessLogTally {
    /// Creates an empty tally for `bucket` over `[window_start, window_end]`.
    pub fn new(
        bucket: String,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        own_account_ids: HashSet<String>,
    ) -> Self {
        Self {
            bucket,
            start_ms: window_start.timestamp_millis(),
            end_ms: window_end.timestamp_millis(),
            own_account_ids,
            objects: HashMap::new(),
            addresses: HashSet::new(),
            accounts: HashSet::new(),
            requesters: HashSet::new(),
            principals: HashMap::new(),
            counts: HashMap::new(),
            listings: 0,
            distinct_objects: 0,
            is_capped: false,
            files_read: 0,
        }
    }

    /// Parses and tallies every non-empty line in one log file (`addFile`).
    pub fn add_file(&mut self, text: &str) {
        self.files_read += 1;
        for line in text.split('\n') {
            if js_trim(line).is_empty() {
                continue;
            }
            if let Some(record) = parse_s3_access_log_line(line) {
                self.add_record(&record);
            }
        }
    }

    /// Tallies one parsed access log record (`addRecord`).
    pub fn add_record(&mut self, record: &S3AccessLogRecord) {
        if record.bucket != self.bucket {
            return;
        }
        let at_ms = record.time.timestamp_millis();
        if at_ms < self.start_ms || at_ms > self.end_ms {
            return;
        }
        let kind = classify_s3_requester(
            &record.requester,
            &record.bucket_owner,
            &self.own_account_ids,
        );
        if is_successful_s3_listing(record) {
            if matches!(
                kind,
                S3RequesterKind::Anonymous | S3RequesterKind::Outside | S3RequesterKind::Unknown
            ) {
                self.listings += 1;
            }
            return;
        }
        if !is_successful_s3_read(record) {
            return;
        }
        let entry = self.counts.entry(kind).or_insert((0, 0));
        entry.0 += 1;
        entry.1 = entry.1.saturating_add(record.bytes_sent);

        let objects = self.objects.entry(kind).or_default();
        if !objects.contains(&record.key) {
            if self.distinct_objects < MAX_DISTINCT_LOG_OBJECTS {
                objects.insert(record.key.clone());
                self.distinct_objects += 1;
            } else {
                self.is_capped = true;
            }
        }

        match kind {
            S3RequesterKind::Anonymous => {
                if self.addresses.len() < MAX_DISTINCT_LOG_OBJECTS {
                    self.addresses.insert(record.remote_ip.clone());
                }
            }
            S3RequesterKind::Outside => {
                self.accounts
                    .insert(account_of_principal(&record.requester).to_string());
                self.add_principal(record);
            }
            S3RequesterKind::Unknown => {
                if self.requesters.len() < MAX_DISTINCT_LOG_OBJECTS {
                    self.requesters.insert(record.requester.clone());
                }
            }
            S3RequesterKind::Own | S3RequesterKind::AwsService => {}
        }
    }

    fn add_principal(&mut self, record: &S3AccessLogRecord) {
        let at = iso(record.time);
        if let Some(known) = self.principals.get_mut(&record.requester) {
            known.reads += 1;
            known.bytes = known.bytes.saturating_add(record.bytes_sent);
            if at < known.first_at {
                known.first_at = at.clone();
            }
            if at > known.last_at {
                known.last_at = at;
            }
            return;
        }
        if self.principals.len() >= MAX_LOG_PRINCIPALS * 20 {
            return;
        }
        let account = account_of_principal(&record.requester);
        self.principals.insert(
            record.requester.clone(),
            LogPrincipal {
                principal: record.requester.clone(),
                account_id: (!account.is_empty()).then(|| account.to_string()),
                reads: 1,
                bytes: record.bytes_sent,
                first_at: at.clone(),
                last_at: at,
            },
        );
    }

    fn counts_of(&self, kind: S3RequesterKind) -> LogCounts {
        let (reads, bytes) = self.counts.get(&kind).copied().unwrap_or((0, 0));
        let objects = self
            .objects
            .get(&kind)
            .map_or(0, |set| u64::try_from(set.len()).unwrap_or(u64::MAX));
        LogCounts {
            reads,
            bytes,
            objects,
        }
    }

    /// Produces the final [`LogRead`] summary (`toRead`).
    #[allow(clippy::too_many_arguments)]
    pub fn to_read(
        &self,
        now: DateTime<Utc>,
        log_location: String,
        window_start: String,
        window_end: String,
        is_complete: bool,
        stopped_because: Option<LogStop>,
        read_through: Option<String>,
    ) -> LogRead {
        let mut outside_principals: Vec<LogPrincipal> = self.principals.values().cloned().collect();
        outside_principals.sort_by(|a, b| {
            b.reads
                .cmp(&a.reads)
                .then_with(|| a.principal.cmp(&b.principal))
        });
        outside_principals.truncate(MAX_LOG_PRINCIPALS);

        LogRead {
            status: LogReadStatus::Read,
            reason: None,
            read_at: iso(now),
            window_start: Some(window_start),
            window_end: Some(window_end),
            log_location: Some(log_location),
            log_files_read: self.files_read,
            is_complete,
            stopped_because: if is_complete { None } else { stopped_because },
            read_through: if is_complete { None } else { read_through },
            anonymous: self.counts_of(S3RequesterKind::Anonymous),
            anonymous_addresses: u64::try_from(self.addresses.len()).unwrap_or(u64::MAX),
            outside: self.counts_of(S3RequesterKind::Outside),
            outside_accounts: u64::try_from(self.accounts.len()).unwrap_or(u64::MAX),
            unknown: self.counts_of(S3RequesterKind::Unknown),
            unknown_requesters: u64::try_from(self.requesters.len()).unwrap_or(u64::MAX),
            services: self.counts_of(S3RequesterKind::AwsService),
            own: self.counts_of(S3RequesterKind::Own),
            listings_from_outside: self.listings,
            is_object_count_capped: self.is_capped,
            outside_principals,
        }
    }
}

/// Parses an S3 `GetBucketLogging` XML body (`readS3LoggingTarget`).
pub fn read_s3_logging_target(xml: &str) -> Option<S3LoggingTarget> {
    if !xml.contains("<LoggingEnabled") {
        return None;
    }
    let enabled = read_tags(xml, "LoggingEnabled")
        .into_iter()
        .next()
        .unwrap_or_default();
    let bucket = read_tag(&enabled, "TargetBucket");
    if bucket.is_empty() {
        return None;
    }
    Some(S3LoggingTarget {
        bucket,
        prefix: read_tag(&enabled, "TargetPrefix"),
        is_partitioned: enabled.contains("<PartitionedPrefix"),
    })
}

fn decode_s3_key(encoded: &str) -> String {
    let with_spaces = encoded.replace('+', " ");
    match percent_decode_str(&with_spaces).decode_utf8() {
        Ok(decoded) => decoded.into_owned(),
        Err(_) => encoded.to_string(),
    }
}

/// S3 operations needed to read a bucket's server access logs (`S3LogReader`).
#[async_trait]
pub trait S3LogReader: Send + Sync + fmt::Debug {
    /// Reads the source bucket's server access logging target (`GetBucketLogging`).
    async fn read_logging_target(&self) -> Result<Option<S3LoggingTarget>, String>;

    /// Lists log objects under `prefix` in `bucket` (`ListObjectsV2`).
    async fn list_log_objects(
        &self,
        bucket: &str,
        prefix: &str,
        start_after: Option<&str>,
        next_token: Option<&str>,
    ) -> Result<S3LogListPage, String>;

    /// Reads up to `max_bytes` of one log object (`GetObject`).
    async fn read_log_object(
        &self,
        bucket: &str,
        key: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, String>;
}

/// Live AWS S3 reader backed by `ou-domain-core`'s SigV4 + STS AssumeRole client
/// (`createAwsS3LogReader`).
#[derive(Debug)]
pub struct AwsS3LogReader {
    clouds: Clouds,
    settings: ConnectionSettings,
    source_bucket: String,
    region: String,
    account_number: String,
}

impl AwsS3LogReader {
    /// Creates an S3 reader for `source_bucket` in `region` / `account_number`.
    pub fn new(
        clouds: Clouds,
        settings: ConnectionSettings,
        source_bucket: String,
        region: String,
        account_number: String,
    ) -> Self {
        let region = if region.trim().is_empty() {
            "us-east-1".to_string()
        } else {
            region.trim().to_string()
        };
        Self {
            clouds,
            settings,
            source_bucket,
            region,
            account_number,
        }
    }

    async fn send(
        &self,
        path: &str,
        query: &[(&str, &str)],
        max_bytes: usize,
        step: &str,
    ) -> Result<Vec<u8>, CloudError> {
        read_s3_rest(
            &self.clouds,
            &self.settings,
            &self.region,
            &self.account_number,
            path,
            query,
            max_bytes,
            step,
        )
        .await
    }
}

#[async_trait]
impl S3LogReader for AwsS3LogReader {
    async fn read_logging_target(&self) -> Result<Option<S3LoggingTarget>, String> {
        let path = format!("/{}", self.source_bucket);
        let bytes = self
            .send(
                &path,
                &[("logging", "")],
                MAX_XML_RESPONSE_BYTES,
                "bucket logging request",
            )
            .await
            .map_err(|error| error.message)?;
        let xml = String::from_utf8_lossy(&bytes);
        Ok(read_s3_logging_target(&xml))
    }

    async fn list_log_objects(
        &self,
        bucket: &str,
        prefix: &str,
        start_after: Option<&str>,
        next_token: Option<&str>,
    ) -> Result<S3LogListPage, String> {
        let mut query: Vec<(&str, &str)> = vec![
            ("list-type", "2"),
            ("max-keys", LIST_PAGE_SIZE),
            ("encoding-type", "url"),
        ];
        if !prefix.is_empty() {
            query.push(("prefix", prefix));
        }
        if let Some(token) = next_token.filter(|t| !t.is_empty()) {
            query.push(("continuation-token", token));
        } else if let Some(after) = start_after.filter(|a| !a.is_empty()) {
            query.push(("start-after", after));
        }
        let path = format!("/{bucket}");
        let bytes = self
            .send(
                &path,
                &query,
                MAX_XML_RESPONSE_BYTES,
                "log object list request",
            )
            .await
            .map_err(|error| error.message)?;
        let xml = String::from_utf8_lossy(&bytes);
        let is_url_encoded = read_tag(&xml, "EncodingType") == "url";
        let keys: Vec<String> = read_tags(&xml, "Contents")
            .into_iter()
            .filter_map(|item| {
                let written = read_tag(&item, "Key");
                if written.is_empty() {
                    return None;
                }
                Some(if is_url_encoded {
                    decode_s3_key(&written)
                } else {
                    written
                })
            })
            .collect();
        let next = read_tag(&xml, "NextContinuationToken");
        let truncated = read_tag(&xml, "IsTruncated").eq_ignore_ascii_case("true");
        Ok(S3LogListPage {
            keys,
            next_token: (truncated && !next.is_empty()).then_some(next),
        })
    }

    async fn read_log_object(
        &self,
        bucket: &str,
        key: &str,
        max_bytes: usize,
    ) -> Result<Vec<u8>, String> {
        // A URL's "." and ".." parts are folded away before it is sent: such a key is not read.
        if key
            .split('/')
            .any(|segment| segment == "." || segment == "..")
        {
            return Ok(Vec::new());
        }
        let path = format!("/{bucket}/{key}");
        self.send(&path, &[], max_bytes, "log object read request")
            .await
            .map_err(|error| error.message)
    }
}

/// Parameters for [`read_s3_access_logs_for_window`].
#[derive(Debug)]
pub struct WindowLogReadParams<'a> {
    /// Reader talking to S3 (or a test double).
    pub reader: &'a dyn S3LogReader,
    /// Exposed bucket name.
    pub source_bucket: &'a str,
    /// Source bucket's AWS account ID.
    pub source_account_id: &'a str,
    /// Source bucket's AWS Region.
    pub source_region: &'a str,
    /// Start of the exposure window.
    pub window_start: DateTime<Utc>,
    /// End of the exposure window.
    pub window_end: DateTime<Utc>,
    /// AWS account IDs owned by this project (plus the store's own).
    pub own_account_ids: HashSet<String>,
    /// Time, file, byte, and concurrency limits.
    pub limits: S3LogReadLimits,
}

/// Reads an S3 bucket's server access logs for an exposure window (`readS3AccessLogsForWindow`).
///
/// Never fails for S3 errors: a logging lookup failure becomes `LoggingOff`, a first-page listing
/// failure becomes `LogsUnreadable`, and a later page/object failure sets `stopped_because =
/// ReadFailed`.
pub async fn read_s3_access_logs_for_window<C>(
    params: WindowLogReadParams<'_>,
    mut clock: C,
) -> LogRead
where
    C: FnMut() -> DateTime<Utc>,
{
    let window_start_iso = iso(params.window_start);
    let window_end_iso = iso(params.window_end);

    let target = match params.reader.read_logging_target().await {
        Ok(Some(target)) => target,
        Ok(None) | Err(_) => {
            return unread_logs(
                LogUnreadReason::LoggingOff,
                clock(),
                None,
                Some(window_start_iso),
                Some(window_end_iso),
            );
        }
    };

    let log_location = format!("s3://{}/{}", target.bucket, target.prefix);
    let mut tally = AccessLogTally::new(
        params.source_bucket.to_string(),
        params.window_start,
        params.window_end,
        params.own_account_ids,
    );
    let listings = s3_log_listing(
        &target,
        params.source_account_id,
        params.source_region,
        params.source_bucket,
        params.window_start,
        params.window_end,
    );

    let mut stopped: Option<LogStop> = None;
    let mut read_through: Option<String> = None;
    let mut bytes_read: usize = 0;
    let mut is_listed = false;

    let stop_for = |now: DateTime<Utc>, files_read: u64, bytes_read: usize| -> Option<LogStop> {
        if now.timestamp_millis() >= params.limits.deadline_at {
            return Some(LogStop::TimeLimit);
        }
        if files_read >= params.limits.max_files {
            return Some(LogStop::FileLimit);
        }
        if bytes_read >= params.limits.max_bytes {
            return Some(LogStop::ByteLimit);
        }
        None
    };

    'listing: for each in &listings {
        let mut next_token: Option<String> = None;
        let mut is_first_page = true;

        loop {
            stopped = stop_for(clock(), tally.files_read, bytes_read);
            if stopped.is_some() {
                break 'listing;
            }

            let start_after = if is_first_page {
                each.start_after.as_deref()
            } else {
                None
            };
            let page = match params
                .reader
                .list_log_objects(
                    &target.bucket,
                    &each.prefix,
                    start_after,
                    next_token.as_deref(),
                )
                .await
            {
                Ok(page) => page,
                Err(_) => {
                    if !is_listed {
                        return unread_logs(
                            LogUnreadReason::LogsUnreadable,
                            clock(),
                            Some(log_location),
                            Some(window_start_iso),
                            Some(window_end_iso),
                        );
                    }
                    stopped = Some(LogStop::ReadFailed);
                    break 'listing;
                }
            };

            is_listed = true;
            is_first_page = false;

            let mut due: Vec<String> = Vec::new();
            let mut is_past_window = false;
            for key in page.keys {
                if s3_log_object_time(&key).is_none() {
                    continue;
                }
                if is_s3_log_object_past_window(&key, params.window_end) {
                    is_past_window = true;
                    break;
                }
                due.push(key);
            }

            let mut index = 0usize;
            while index < due.len() {
                stopped = stop_for(clock(), tally.files_read, bytes_read);
                if stopped.is_some() {
                    break 'listing;
                }
                let files_remaining =
                    usize::try_from(params.limits.max_files.saturating_sub(tally.files_read))
                        .unwrap_or(usize::MAX);
                let batch_size = params.limits.concurrency.min(files_remaining).max(1);
                let end = (index + batch_size).min(due.len());
                let batch = &due[index..end];
                index = end;

                let fetches = batch.iter().map(|key| {
                    params.reader.read_log_object(
                        &target.bucket,
                        key,
                        params.limits.max_bytes_per_file,
                    )
                });
                let objects = match try_join_all(fetches).await {
                    Ok(objects) => objects,
                    Err(_) => {
                        stopped = Some(LogStop::ReadFailed);
                        break 'listing;
                    }
                };
                for bytes in objects {
                    bytes_read = bytes_read.saturating_add(bytes.len());
                    let text = String::from_utf8_lossy(&bytes);
                    tally.add_file(&text);
                }
                if let Some(last_key) = batch.last() {
                    if let Some(last_time) = s3_log_object_time(last_key) {
                        read_through = Some(iso(last_time));
                    }
                }
            }

            if is_past_window {
                break 'listing;
            }
            next_token = page.next_token;
            if next_token.is_none() {
                break;
            }
        }
    }

    tally.to_read(
        clock(),
        log_location,
        window_start_iso,
        window_end_iso,
        stopped.is_none(),
        stopped,
        read_through,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn dt(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now())
    }

    #[test]
    fn parses_s3_access_log_lines_and_classifies_requesters() -> Result<(), String> {
        let line = concat!(
            "79a59df900b949e55d96a1e698fbacedfd6e09d98eacf8f8d5218e7cd47ef2be ",
            "example-bucket [06/Feb/2026:12:30:45 +0000] 198.51.100.42 - ",
            "REQ123 REST.GET.OBJECT secrets/users.csv ",
            "\"GET /secrets/users.csv HTTP/1.1\" 200 - 4096 4096 15 10 \"-\" \"curl/8.0\" -"
        );
        let parsed = parse_s3_access_log_line(line).ok_or("parsed line")?;
        assert_eq!(parsed.bucket, "example-bucket");
        assert_eq!(parsed.time, dt("2026-02-06T12:30:45Z"));
        assert_eq!(parsed.remote_ip, "198.51.100.42");
        assert_eq!(parsed.requester, "-");
        assert_eq!(parsed.operation, "REST.GET.OBJECT");
        assert_eq!(parsed.key, "secrets/users.csv");
        assert_eq!(parsed.http_status, 200);
        assert_eq!(parsed.bytes_sent, 4096);

        let own: HashSet<String> = ["111122223333".to_string()].into_iter().collect();
        assert_eq!(
            classify_s3_requester("-", &parsed.bucket_owner, &own),
            S3RequesterKind::Anonymous
        );
        assert_eq!(
            classify_s3_requester("svc:cloudtrail.amazonaws.com", &parsed.bucket_owner, &own),
            S3RequesterKind::AwsService
        );
        assert_eq!(
            classify_s3_requester(
                "arn:aws:iam::111122223333:role/App",
                &parsed.bucket_owner,
                &own
            ),
            S3RequesterKind::Own
        );
        assert_eq!(
            classify_s3_requester(
                "arn:aws:sts::999988887777:assumed-role/External/s1",
                &parsed.bucket_owner,
                &own
            ),
            S3RequesterKind::Outside
        );
        assert_eq!(
            classify_s3_requester(&parsed.bucket_owner, &parsed.bucket_owner, &own),
            S3RequesterKind::Own
        );
        assert_eq!(
            classify_s3_requester(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                &parsed.bucket_owner,
                &own
            ),
            S3RequesterKind::Unknown
        );
        Ok(())
    }

    #[test]
    fn builds_flat_and_partitioned_s3_log_listings() {
        let start = dt("2026-02-06T01:00:00Z");
        let end = dt("2026-02-06T12:00:00Z");

        let flat = s3_log_listing(
            &S3LoggingTarget {
                bucket: "logs-bucket".to_string(),
                prefix: "access/".to_string(),
                is_partitioned: false,
            },
            "111122223333",
            "us-east-1",
            "example-bucket",
            start,
            end,
        );
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].prefix, "access/");
        assert_eq!(
            flat[0].start_after.as_deref(),
            Some("access/2026-02-06-00-00-00")
        );

        let partitioned = s3_log_listing(
            &S3LoggingTarget {
                bucket: "logs-bucket".to_string(),
                prefix: "logs/".to_string(),
                is_partitioned: true,
            },
            "111122223333",
            "us-east-1",
            "example-bucket",
            start,
            end,
        );
        assert_eq!(partitioned.len(), 2);
        assert_eq!(
            partitioned[0].prefix,
            "logs/111122223333/us-east-1/example-bucket/2026/02/06/"
        );
        assert_eq!(
            partitioned[1].prefix,
            "logs/111122223333/us-east-1/example-bucket/2026/02/07/"
        );
    }

    #[test]
    fn reads_s3_logging_target_xml() {
        let xml = r#"<BucketLoggingStatus><LoggingEnabled>
            <TargetBucket>log-target</TargetBucket>
            <TargetPrefix>s3-logs/</TargetPrefix>
            <TargetObjectKeyFormat><PartitionedPrefix><PartitionDateSource>DeliveryTime</PartitionDateSource></PartitionedPrefix></TargetObjectKeyFormat>
        </LoggingEnabled></BucketLoggingStatus>"#;
        let target = read_s3_logging_target(xml);
        assert_eq!(
            target,
            Some(S3LoggingTarget {
                bucket: "log-target".to_string(),
                prefix: "s3-logs/".to_string(),
                is_partitioned: true,
            })
        );
        assert_eq!(read_s3_logging_target("<BucketLoggingStatus/>"), None);
    }

    #[derive(Debug)]
    struct FakeS3Reader {
        target: Result<Option<S3LoggingTarget>, String>,
        pages: Vec<Result<S3LogListPage, String>>,
        objects: HashMap<String, Vec<u8>>,
        page_index: AtomicUsize,
    }

    #[async_trait]
    impl S3LogReader for FakeS3Reader {
        async fn read_logging_target(&self) -> Result<Option<S3LoggingTarget>, String> {
            self.target.clone()
        }

        async fn list_log_objects(
            &self,
            _bucket: &str,
            _prefix: &str,
            _start_after: Option<&str>,
            _next_token: Option<&str>,
        ) -> Result<S3LogListPage, String> {
            let idx = self.page_index.fetch_add(1, Ordering::SeqCst);
            self.pages
                .get(idx)
                .cloned()
                .unwrap_or_else(|| Ok(S3LogListPage::default()))
        }

        async fn read_log_object(
            &self,
            _bucket: &str,
            key: &str,
            _max_bytes: usize,
        ) -> Result<Vec<u8>, String> {
            self.objects
                .get(key)
                .cloned()
                .ok_or_else(|| format!("missing {key}"))
        }
    }

    #[tokio::test]
    async fn tallies_reads_from_window_and_respects_file_limits() {
        let now = dt("2026-02-07T00:00:00Z");
        let start = dt("2026-02-06T10:00:00Z");
        let end = dt("2026-02-06T14:00:00Z");
        let owner = "79a59df900b949e55d96a1e698fbacedfd6e09d98eacf8f8d5218e7cd47ef2be";
        let log_body = [
            // Anonymous read inside window
            format!("{owner} my-bucket [06/Feb/2026:11:00:00 +0000] 203.0.113.5 - R1 REST.GET.OBJECT a.csv \"GET /a.csv HTTP/1.1\" 200 - 1024 1024 5 2 \"-\" \"curl\" -"),
            // Outside account read inside window
            format!("{owner} my-bucket [06/Feb/2026:12:00:00 +0000] 198.51.100.9 arn:aws:iam::999988887777:user/bob R2 REST.GET.OBJECT b.csv \"GET /b.csv HTTP/1.1\" 206 - 512 1024 5 2 \"-\" \"aws-cli\" -"),
            // Outside listing inside window
            format!("{owner} my-bucket [06/Feb/2026:12:05:00 +0000] 203.0.113.5 - R3 REST.GET.BUCKET - \"GET / HTTP/1.1\" 200 - 200 - 5 2 \"-\" \"curl\" -"),
            // Own account read inside window
            format!("{owner} my-bucket [06/Feb/2026:12:10:00 +0000] 10.0.0.1 arn:aws:iam::111122223333:role/app R4 REST.GET.OBJECT c.csv \"GET /c.csv HTTP/1.1\" 200 - 999 999 5 2 \"-\" \"sdk\" -"),
            // Denied read (403) — ignored
            format!("{owner} my-bucket [06/Feb/2026:12:15:00 +0000] 203.0.113.9 - R5 REST.GET.OBJECT d.csv \"GET /d.csv HTTP/1.1\" 403 AccessDenied 243 - 5 2 \"-\" \"curl\" -"),
            // Outside window — ignored
            format!("{owner} my-bucket [06/Feb/2026:15:00:00 +0000] 203.0.113.5 - R6 REST.GET.OBJECT e.csv \"GET /e.csv HTTP/1.1\" 200 - 2048 2048 5 2 \"-\" \"curl\" -"),
        ]
        .join("\n");

        let key = "logs/2026-02-06-13-00-00-ABCD1234".to_string();
        let reader = FakeS3Reader {
            target: Ok(Some(S3LoggingTarget {
                bucket: "logs-bucket".to_string(),
                prefix: "logs/".to_string(),
                is_partitioned: false,
            })),
            pages: vec![Ok(S3LogListPage {
                keys: vec![
                    key.clone(),
                    "logs/2026-02-08-00-00-00-PASTWINDOW".to_string(),
                ],
                next_token: None,
            })],
            objects: HashMap::from([(key, log_body.into_bytes())]),
            page_index: AtomicUsize::new(0),
        };

        let read = read_s3_access_logs_for_window(
            WindowLogReadParams {
                reader: &reader,
                source_bucket: "my-bucket",
                source_account_id: "111122223333",
                source_region: "us-east-1",
                window_start: start,
                window_end: end,
                own_account_ids: ["111122223333".to_string()].into_iter().collect(),
                limits: PERSON_LOG_READ_LIMITS.with_deadline_from(now.timestamp_millis()),
            },
            || now,
        )
        .await;

        assert_eq!(read.status, LogReadStatus::Read);
        assert!(read.is_complete);
        assert_eq!(read.log_files_read, 1);
        assert_eq!(read.log_location.as_deref(), Some("s3://logs-bucket/logs/"));
        assert_eq!(
            read.anonymous,
            LogCounts {
                reads: 1,
                bytes: 1024,
                objects: 1
            }
        );
        assert_eq!(read.anonymous_addresses, 1);
        assert_eq!(
            read.outside,
            LogCounts {
                reads: 1,
                bytes: 512,
                objects: 1
            }
        );
        assert_eq!(read.outside_accounts, 1);
        assert_eq!(read.outside_principals.len(), 1);
        assert_eq!(
            read.outside_principals[0].principal,
            "arn:aws:iam::999988887777:user/bob"
        );
        assert_eq!(
            read.outside_principals[0].account_id.as_deref(),
            Some("999988887777")
        );
        assert_eq!(
            read.own,
            LogCounts {
                reads: 1,
                bytes: 999,
                objects: 1
            }
        );
        assert_eq!(read.listings_from_outside, 1);
    }

    #[test]
    fn parse_s3_log_time_enforces_matching_brackets_and_offset_bounds() {
        assert_eq!(
            parse_s3_log_time("[06/Feb/2019:00:00:38 +0000]"),
            Utc.with_ymd_and_hms(2019, 2, 6, 0, 0, 38).single()
        );
        assert_eq!(
            parse_s3_log_time("06/Feb/2019:00:00:38 +0000"),
            Utc.with_ymd_and_hms(2019, 2, 6, 0, 0, 38).single()
        );
        assert_eq!(
            parse_s3_log_time("[06/Feb/2019:00:00:38 -0530]"),
            Utc.with_ymd_and_hms(2019, 2, 6, 5, 30, 38).single()
        );
        assert_eq!(
            parse_s3_log_time("[06/Feb/2019:23:59:59 +2359]"),
            Utc.with_ymd_and_hms(2019, 2, 6, 0, 0, 59).single()
        );
        // Mismatched brackets must be rejected cleanly.
        assert_eq!(parse_s3_log_time("[06/Feb/2019:00:00:38 +0000"), None);
        assert_eq!(parse_s3_log_time("06/Feb/2019:00:00:38 +0000]"), None);
        // Out-of-range timezone offsets must be rejected cleanly.
        assert_eq!(parse_s3_log_time("[06/Feb/2019:00:00:38 +2400]"), None);
        assert_eq!(parse_s3_log_time("[06/Feb/2019:00:00:38 +2500]"), None);
        assert_eq!(parse_s3_log_time("[06/Feb/2019:00:00:38 +0060]"), None);
        assert_eq!(parse_s3_log_time("[06/Feb/2019:00:00:38 +0099]"), None);
        assert_eq!(parse_s3_log_time("[06/Feb/2019:00:00:38 -9999]"), None);
    }
}
