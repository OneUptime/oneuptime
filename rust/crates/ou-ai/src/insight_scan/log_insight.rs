//! Problems in a service's logs worth telling someone about (Node's `Utils/Logs/LogInsight`):
//! the gates the Logs product's detector files its insights by ([`super::logs`]), what each
//! finding is called, how severe it is and the evidence a person reads on it. Three kinds:
//!
//! - Error log (`LogErrorPattern`): one message a service logged 20 or more times over the last
//!   hour at Error or Fatal severity, with words of its own (a bare "error" says nothing to
//!   fix). A message is its pattern ([`super::log_pattern`]). An error that carries an exception
//!   is left out: the Exceptions product groups it, and fixes it, as an exception.
//! - Missing logging (`LogMissingLogging`): what a service's logs do not say - `SilentFailures`,
//!   an operation 20 or more of whose spans failed over the hour, 5% or more of them, when none
//!   of its 20 most recent failed requests wrote a single log line while the service's other
//!   logs do carry trace ids; `NoTraceContext`, a service that sent 500 or more logs and 100 or
//!   more spans in the hour, fewer than 1% of whose logs carried a trace id.
//! - Noisy log (`LogNoisyPattern`): one message below Error severity that made up 25% or more of
//!   a busy service's logs (10,000 or more lines in the hour), read off a sample of up to
//!   100,000 of its lines.
//!
//! A log line holds whatever the code put in it, so no line is ever kept as it was logged: only
//! a message's pattern, sanitized, and a run of its own words found in a line. Pure.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_markdown::MarkdownText;
use serde_json::{json, Map, Value};

use super::exception_text::{format_count, join_lines, line, plain, slice_utf16};
use super::log_pattern::truncate_pattern;
use super::trace_insight::{
    describe_trace_error, failed_percent, format_trace_percent, TraceInsightErrorEvidence,
    TRACE_INSIGHT_MIN_FAILED_SPANS,
};
use super::{SEVERITY_HIGH, SEVERITY_LOW, SEVERITY_MEDIUM};
use crate::code_fix::span_tree::normalize_span_name;

/// The window each look reads: the last hour, as the Logs viewer opens on.
pub const LOG_INSIGHT_WINDOW_MINUTES: i64 = 60;
/// The services the first read lists, busiest first.
pub const LOG_INSIGHT_MAX_SERVICES_READ: usize = 200;
/// The severities an error log is logged at.
pub const LOG_INSIGHT_ERROR_SEVERITIES: [&str; 2] = ["Error", "Fatal"];
/// Error log: a service's fewest Error and Fatal lines in the hour for its messages to be read,
/// and a message's for it to be filed.
pub const LOG_INSIGHT_MIN_ERROR_LOGS: f64 = 20.0;
pub const LOG_INSIGHT_MIN_ERROR_PATTERN_COUNT: f64 = 20.0;
/// The services read for error logs on each look, the most errors first.
pub const LOG_INSIGHT_MAX_ERROR_SERVICES: usize = 3;
/// A service's messages read on each look, and the error logs it keeps.
pub const LOG_INSIGHT_ERROR_PATTERN_ROWS: u32 = 10;
pub const LOG_INSIGHT_ERROR_PATTERNS_PER_SERVICE: usize = 2;
/// An error logged this often in an hour is High; and one at Fatal.
pub const LOG_INSIGHT_HIGH_ERROR_PATTERN_COUNT: f64 = 1000.0;
/// The traces an error log keeps a few of, to open its requests from.
pub const LOG_INSIGHT_SAMPLE_TRACE_IDS: usize = 3;
/// Silent failures: the fewest of a service's logs that carried a trace id in the hour for its
/// failed requests' silence to mean something.
pub const LOG_INSIGHT_MIN_TRACED_LOGS: f64 = 100.0;
/// The most recent failed requests of an operation read for a log line, and the fewest of them
/// - distinct requests - for their silence to be told.
pub const LOG_INSIGHT_FAILED_SAMPLE_SIZE: usize = 20;
pub const LOG_INSIGHT_MIN_FAILED_SAMPLE_SIZE: usize = 5;
/// The newest minutes of the hour a failed request is not read from: a line it logged a moment
/// ago may not be read in yet.
pub const LOG_INSIGHT_INGEST_GRACE_MINUTES: i64 = 5;
/// The services read for silent failures, the most failures first.
pub const LOG_INSIGHT_MAX_SILENT_FAILURE_SERVICES: usize = 3;
/// The failing operations of a service read for silent failures.
pub const LOG_INSIGHT_SILENT_OPERATIONS_PER_SERVICE: usize = 2;
/// No trace context: a service's logs and spans in the hour, and the largest share of its logs
/// that may carry a trace id.
pub const LOG_INSIGHT_MIN_TRACE_CONTEXT_LOGS: f64 = 500.0;
pub const LOG_INSIGHT_MIN_TRACE_CONTEXT_SPANS: f64 = 100.0;
pub const LOG_INSIGHT_MAX_TRACE_CONTEXT_PERCENT: f64 = 1.0;
pub const LOG_INSIGHT_MAX_TRACE_CONTEXT_SERVICES: usize = 3;
/// Noisy log: a service's lines in the hour, one message's estimated lines and its least share
/// of them; read off at most this many of its lines.
pub const LOG_INSIGHT_MIN_NOISY_SERVICE_LOGS: f64 = 10_000.0;
pub const LOG_INSIGHT_MIN_NOISY_PATTERN_LOGS: f64 = 10_000.0;
pub const LOG_INSIGHT_MIN_NOISY_PERCENT: f64 = 25.0;
pub const LOG_INSIGHT_NOISY_SAMPLE_SIZE: u32 = 100_000;
pub const LOG_INSIGHT_NOISY_PATTERN_ROWS: u32 = 5;
pub const LOG_INSIGHT_MAX_NOISY_SERVICES: usize = 3;
/// A noisy log this large is Medium; the rest Low.
pub const LOG_INSIGHT_HIGH_NOISY_PERCENT: f64 = 50.0;
pub const LOG_INSIGHT_HIGH_NOISY_PATTERN_LOGS: f64 = 100_000.0;
/// How much of a message a title names, in characters.
pub const LOG_INSIGHT_TITLE_PATTERN_LENGTH: usize = 80;
/// The fewest words of its own a message needs - two or more letters outside the masked values
/// - for it to be filed.
pub const LOG_INSIGHT_MIN_PATTERN_WORDS: usize = 2;
/// How much of a stack trace a silent failure's error keeps, in lines.
pub const LOG_INSIGHT_STACK_TRACE_LINES: usize = 20;
/// The least length of a token-like run a message keeps no part of.
pub const LOG_INSIGHT_TOKEN_RUN_LENGTH: usize = 24;
/// What such a run becomes.
pub const LOG_INSIGHT_MASKED_TOKEN: &str = "<token>";
/// What an error log's fingerprint starts with, a missing-logging finding's and a noisy log's.
pub const LOG_INSIGHT_ERROR_FINGERPRINT_PREFIX: &str = "log-error";
pub const LOG_INSIGHT_MISSING_LOGGING_FINGERPRINT_PREFIX: &str = "log-missing-logging";
pub const LOG_INSIGHT_NOISY_FINGERPRINT_PREFIX: &str = "log-noisy";

/// What a finding is (`LogInsightKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogInsightKind {
    /// An error logged again and again.
    Error,
    /// Logging the service lacks.
    MissingLogging,
    /// A line that floods its logs.
    Noisy,
}

impl LogInsightKind {
    /// As the evidence keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::MissingLogging => "MissingLogging",
            Self::Noisy => "Noisy",
        }
    }

    /// The kind the evidence names (`isLogInsightKind`).
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "Error" => Some(Self::Error),
            "MissingLogging" => Some(Self::MissingLogging),
            "Noisy" => Some(Self::Noisy),
            _ => None,
        }
    }

    /// The insight type it is filed as (`LOG_INSIGHT_TYPE_BY_KIND`).
    pub const fn insight_type(self) -> &'static str {
        match self {
            Self::Error => super::LOG_ERROR_PATTERN,
            Self::MissingLogging => super::LOG_MISSING_LOGGING,
            Self::Noisy => super::LOG_NOISY_PATTERN,
        }
    }
}

/// What a service's logs lack, for a missing-logging finding (`LogLoggingGap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogLoggingGap {
    /// Failed requests that wrote no log line.
    SilentFailures,
    /// Logs that carry no trace id.
    NoTraceContext,
}

impl LogLoggingGap {
    /// As the evidence keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SilentFailures => "SilentFailures",
            Self::NoTraceContext => "NoTraceContext",
        }
    }

    /// The gap the evidence names (`isLogLoggingGap`).
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "SilentFailures" => Some(Self::SilentFailures),
            "NoTraceContext" => Some(Self::NoTraceContext),
            _ => None,
        }
    }
}

fn read_id(id: &str) -> String {
    id.trim().to_lowercase()
}

fn has_text(value: Option<&str>) -> Option<&str> {
    value.filter(|text| !text.trim().is_empty())
}

/// The hour a look reads (`LogInsightWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogInsightWindow {
    /// An hour before the scan.
    pub start: DateTime<Utc>,
    /// The scan.
    pub end: DateTime<Utc>,
}

impl LogInsightWindow {
    /// The start, as the evidence keeps it (`toISOString`).
    pub fn start_iso(&self) -> String {
        self.start.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    /// The end, as the evidence keeps it.
    pub fn end_iso(&self) -> String {
        self.end.to_rfc3339_opts(SecondsFormat::Millis, true)
    }
}

/// `getLogInsightWindow`: the hour before `now`.
pub fn log_insight_window(now: DateTime<Utc>) -> LogInsightWindow {
    LogInsightWindow {
        start: now - ChronoDuration::minutes(LOG_INSIGHT_WINDOW_MINUTES),
        end: now,
    }
}

/// Stage one: a service's logs over the hour (every one, the Error and Fatal ones, the ones that
/// carried a trace id) and, from its traces, its spans and failed spans (`LogServiceReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct LogServiceReading {
    /// The service.
    pub service_id: String,
    /// Its logs.
    pub log_count: f64,
    /// Of them, at Error or Fatal severity.
    pub error_log_count: f64,
    /// Of them, with a trace id.
    pub traced_log_count: f64,
    /// Its spans; 0 when it sent none in the hour.
    pub span_count: f64,
    /// Of them, failed.
    pub failed_span_count: f64,
}

/// `getTracedLogPercent`: the share of a service's logs that carried a trace id, in percent.
pub fn traced_log_percent(log_count: f64, traced_log_count: f64) -> f64 {
    if !log_count.is_finite() || log_count <= 0.0 {
        return 0.0;
    }
    let traced = if traced_log_count.is_finite() {
        traced_log_count.max(0.0)
    } else {
        0.0
    };
    log_count.min(traced) / log_count * 100.0
}

/// The readings past `gate`, heaviest by `weight` first, then the busiest, then by id, cut to
/// `limit`: their ids (`byWeightThenId`, `withoutExcluded`, `toIds`).
fn pick_services(
    readings: &[LogServiceReading],
    excluded_service_ids: &HashSet<String>,
    gate: impl Fn(&LogServiceReading) -> bool,
    weight: impl Fn(&LogServiceReading) -> f64,
    limit: usize,
) -> Vec<String> {
    let mut kept: Vec<&LogServiceReading> = readings
        .iter()
        .filter(|reading| {
            let id = read_id(&reading.service_id);
            !id.is_empty() && !excluded_service_ids.contains(&id)
        })
        .filter(|reading| gate(reading))
        .collect();
    kept.sort_by(|a, b| {
        weight(b)
            .total_cmp(&weight(a))
            .then_with(|| b.log_count.total_cmp(&a.log_count))
            .then_with(|| read_id(&a.service_id).cmp(&read_id(&b.service_id)))
    });
    kept.into_iter()
        .take(limit)
        .map(|reading| read_id(&reading.service_id))
        .collect()
}

/// `pickErrorLogServices`: the services with the most Error and Fatal lines, enough to hold a
/// finding.
pub fn pick_error_log_services(
    readings: &[LogServiceReading],
    excluded_service_ids: &HashSet<String>,
) -> Vec<String> {
    pick_services(
        readings,
        excluded_service_ids,
        |reading| reading.error_log_count >= LOG_INSIGHT_MIN_ERROR_LOGS,
        |reading| reading.error_log_count,
        LOG_INSIGHT_MAX_ERROR_SERVICES,
    )
}

/// `isMissingTraceContext`: a traced service busy enough to tell, fewer than 1% of whose logs
/// carry a trace id.
pub fn is_missing_trace_context(reading: &LogServiceReading) -> bool {
    reading.log_count >= LOG_INSIGHT_MIN_TRACE_CONTEXT_LOGS
        && reading.span_count >= LOG_INSIGHT_MIN_TRACE_CONTEXT_SPANS
        && traced_log_percent(reading.log_count, reading.traced_log_count)
            < LOG_INSIGHT_MAX_TRACE_CONTEXT_PERCENT
}

/// `pickNoTraceContextServices`: the traced services whose logs carry no trace context,
/// busiest first.
pub fn pick_no_trace_context_services(
    readings: &[LogServiceReading],
    excluded_service_ids: &HashSet<String>,
) -> Vec<String> {
    pick_services(
        readings,
        excluded_service_ids,
        is_missing_trace_context,
        |reading| reading.log_count,
        LOG_INSIGHT_MAX_TRACE_CONTEXT_SERVICES,
    )
}

/// `pickSilentFailureServices`: the services whose requests fail - enough to hold a failing
/// operation - and whose logs carry trace ids, so a failed request's missing line can be told
/// from an unlinked one. The most failures first.
pub fn pick_silent_failure_services(
    readings: &[LogServiceReading],
    excluded_service_ids: &HashSet<String>,
) -> Vec<String> {
    pick_services(
        readings,
        excluded_service_ids,
        |reading| {
            reading.failed_span_count >= TRACE_INSIGHT_MIN_FAILED_SPANS
                && reading.traced_log_count >= LOG_INSIGHT_MIN_TRACED_LOGS
                && !is_missing_trace_context(reading)
        },
        |reading| reading.failed_span_count,
        LOG_INSIGHT_MAX_SILENT_FAILURE_SERVICES,
    )
}

/// `pickNoisyLogServices`: the busiest services, busy enough for one message to flood them.
pub fn pick_noisy_log_services(
    readings: &[LogServiceReading],
    excluded_service_ids: &HashSet<String>,
) -> Vec<String> {
    pick_services(
        readings,
        excluded_service_ids,
        |reading| reading.log_count >= LOG_INSIGHT_MIN_NOISY_SERVICE_LOGS,
        |reading| reading.log_count,
        LOG_INSIGHT_MAX_NOISY_SERVICES,
    )
}

/// A masked value of a pattern, `<[A-Za-z_]{1,32}>`: its byte length when one starts at `start`.
fn masked_value_at(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let mut index = start + 1;
    while index < bytes.len() && index - start <= 33 {
        let byte = bytes[index];
        if byte == b'>' {
            return (index - start > 1).then_some(index + 1 - start);
        }
        if !(byte.is_ascii_alphabetic() || byte == b'_') {
            return None;
        }
        index += 1;
    }
    None
}

/// `text` with every masked value replaced by `with`.
pub(crate) fn replace_masked_values(text: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        if let Some(length) = masked_value_at(text, index) {
            out.push_str(with);
            index += length;
            continue;
        }
        let character = text[index..].chars().next().unwrap_or(' ');
        out.push(character);
        index += character.len_utf8();
    }
    out
}

/// `text` split at every masked value (`split(MASKED_VALUE)`).
pub(crate) fn split_masked_values(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut start, mut index) = (0, 0);
    while index < text.len() {
        if let Some(length) = masked_value_at(text, index) {
            parts.push(&text[start..index]);
            index += length;
            start = index;
            continue;
        }
        index += text[index..].chars().next().map_or(1, char::len_utf8);
    }
    parts.push(&text[start..]);
    parts
}

/// Chinese and Japanese characters, written without spaces between words.
fn is_unspaced(character: char) -> bool {
    matches!(character,
        '\u{2E80}'..='\u{2FDF}'
        | '\u{3005}'..='\u{3007}'
        | '\u{3021}'..='\u{3029}'
        | '\u{3038}'..='\u{303B}'
        | '\u{3041}'..='\u{309F}'
        | '\u{30A1}'..='\u{30FF}'
        | '\u{31F0}'..='\u{31FF}'
        | '\u{3400}'..='\u{4DBF}'
        | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}'
        | '\u{FF66}'..='\u{FF9D}'
        | '\u{20000}'..='\u{3134F}')
}

/// `getPatternWords`: the words of a message's pattern that are its own - runs of two or more
/// letters outside the masked values. Chinese and Japanese runs count a word in every two
/// characters.
pub fn pattern_words(pattern: &str) -> usize {
    if pattern.is_empty() {
        return 0;
    }
    let unmasked = replace_masked_values(pattern, " ");
    // `UNSPACED_PAIR`: a space after every two unspaced characters in a row.
    let mut spaced = String::with_capacity(unmasked.len() * 2);
    let mut pair = 0;
    for character in unmasked.chars() {
        spaced.push(character);
        if is_unspaced(character) {
            pair += 1;
            if pair == 2 {
                spaced.push(' ');
                pair = 0;
            }
        } else {
            pair = 0;
        }
    }
    // `\p{L}{2,}`.
    let mut words = 0;
    let mut run = 0;
    for character in spaced.chars().chain(std::iter::once(' ')) {
        if character.is_alphabetic() && !character.is_numeric() {
            run += 1;
        } else {
            if run >= 2 {
                words += 1;
            }
            run = 0;
        }
    }
    words
}

/// `hasPatternWords`: whether a message says enough of its own to be filed.
pub fn has_pattern_words(pattern: &str) -> bool {
    pattern_words(pattern) >= LOG_INSIGHT_MIN_PATTERN_WORDS
}

fn is_token_character(character: char) -> bool {
    character.is_ascii_alphanumeric()
        || matches!(character, '_' | '-' | '+' | '/' | '=' | '.' | '<' | '>')
}

/// `maskLogPatternTokens`: a message with what is left of tokens masked - every run of 24 or
/// more token characters that holds a digit or a masked value becomes `<token>`.
pub fn mask_log_pattern_tokens(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        let is_token = run.chars().count() >= LOG_INSIGHT_TOKEN_RUN_LENGTH
            && run
                .chars()
                .any(|character| character.is_ascii_digit() || character == '<');
        if is_token {
            out.push_str(LOG_INSIGHT_MASKED_TOKEN);
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for character in pattern.chars() {
        if is_token_character(character) {
            run.push(character);
        } else {
            flush(&mut run, &mut out);
            out.push(character);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Stage two: one service's message over the hour, for the services stage one picked
/// (`LogPatternReading`). Every text already sanitized.
#[derive(Debug, Clone, PartialEq)]
pub struct LogPatternReading {
    /// Its pattern: values masked, then sanitized.
    pub pattern: String,
    /// Its lines in the window (in the sample, for a noisy log).
    pub count: f64,
    /// The severities they were logged at.
    pub severities: Vec<String>,
    /// A run of its own words found as written in a line; "" when none.
    pub search_text: String,
    /// The traces its lines were logged in, and a few of them.
    pub trace_count: f64,
    pub sample_trace_ids: Vec<String>,
    /// Its newest line holds an exception: the Exceptions product groups and fixes it.
    pub has_exception: bool,
}

fn is_error_severity(severity: &str) -> bool {
    LOG_INSIGHT_ERROR_SEVERITIES.contains(&severity)
}

/// The most lines first; ties fall to the pattern (`byCountThenPattern`).
fn by_count_then_pattern(a: &LogPatternReading, b: &LogPatternReading) -> std::cmp::Ordering {
    b.count
        .total_cmp(&a.count)
        .then_with(|| a.pattern.cmp(&b.pattern))
}

/// `pickErrorPatterns`: a service's error logs worth filing, the most lines first - often
/// enough, with words of their own, and no exception.
pub fn pick_error_patterns(readings: &[LogPatternReading]) -> Vec<LogPatternReading> {
    let mut kept: Vec<LogPatternReading> = readings
        .iter()
        .filter(|reading| {
            has_text(Some(&reading.pattern)).is_some()
                && !reading.has_exception
                && reading.count.is_finite()
                && reading.count >= LOG_INSIGHT_MIN_ERROR_PATTERN_COUNT
                && has_pattern_words(&reading.pattern)
        })
        .cloned()
        .collect();
    kept.sort_by(by_count_then_pattern);
    kept.truncate(LOG_INSIGHT_ERROR_PATTERNS_PER_SERVICE);
    kept
}

/// A busy service's noisy log (`LogNoisyPatternFinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct LogNoisyPatternFinding {
    /// The message.
    pub reading: LogPatternReading,
    /// Its share of the lines read, in percent.
    pub percent: f64,
    /// Its lines in the hour, estimated from that share of the service's.
    pub estimated_count: f64,
}

/// `pickNoisyPattern`: a busy service's noisy log, if it has one - the message with the most of
/// the lines read, below Error severity, with words of its own, that is 25% or more of them and
/// some 10,000 lines of the hour or more.
pub fn pick_noisy_pattern(
    readings: &[LogPatternReading],
    sampled_log_count: f64,
    log_count: f64,
) -> Option<LogNoisyPatternFinding> {
    if !sampled_log_count.is_finite()
        || sampled_log_count <= 0.0
        || !log_count.is_finite()
        || log_count < LOG_INSIGHT_MIN_NOISY_SERVICE_LOGS
    {
        return None;
    }
    let mut candidates: Vec<&LogPatternReading> = readings
        .iter()
        .filter(|reading| {
            has_text(Some(&reading.pattern)).is_some()
                && reading.count.is_finite()
                && reading.count > 0.0
                && !reading.severities.is_empty()
                && !reading
                    .severities
                    .iter()
                    .any(|severity| is_error_severity(severity))
                && has_pattern_words(&reading.pattern)
        })
        .collect();
    candidates.sort_by(|a, b| by_count_then_pattern(a, b));
    let top = candidates.first()?;
    let percent = top.count.min(sampled_log_count) / sampled_log_count * 100.0;
    let estimated_count = js_round(percent / 100.0 * log_count);
    if percent < LOG_INSIGHT_MIN_NOISY_PERCENT
        || estimated_count < LOG_INSIGHT_MIN_NOISY_PATTERN_LOGS
    {
        return None;
    }
    Some(LogNoisyPatternFinding {
        reading: (*top).clone(),
        percent,
        estimated_count,
    })
}

/// JavaScript's `Math.round`: halves up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// Whether an operation's most recent failed requests wrote a log line (`LogSilenceVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSilenceVerdict {
    /// Too few failed requests could be read: nothing is known, so nothing is filed.
    Unread,
    /// At least one of them wrote a log line.
    Logged,
    /// None of them did.
    Silent,
}

/// What the failed requests' logs say (`FailedRequestLogsReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRequestLogsReading {
    /// The verdict.
    pub verdict: LogSilenceVerdict,
    /// The failed requests read: their distinct traces.
    pub sample_size: usize,
    /// Silent: a failed request to start from.
    pub sample_trace_id: Option<String>,
}

/// `readFailedRequestLogs`: whether an operation's most recent failed requests wrote a log line
/// - the service's lines in each of their traces, read once for all of them.
pub fn read_failed_request_logs(
    failed_trace_ids: &[String],
    log_counts_by_trace_id: &HashMap<String, f64>,
) -> FailedRequestLogsReading {
    let mut trace_ids: Vec<String> = Vec::new();
    for trace_id in failed_trace_ids {
        let id = read_id(trace_id);
        if !id.is_empty() && !trace_ids.contains(&id) {
            trace_ids.push(id);
        }
    }
    trace_ids.truncate(LOG_INSIGHT_FAILED_SAMPLE_SIZE);
    if trace_ids.len() < LOG_INSIGHT_MIN_FAILED_SAMPLE_SIZE {
        return FailedRequestLogsReading {
            verdict: LogSilenceVerdict::Unread,
            sample_size: trace_ids.len(),
            sample_trace_id: None,
        };
    }
    let mut counts: HashMap<String, f64> = HashMap::new();
    for (trace_id, count) in log_counts_by_trace_id {
        *counts.entry(read_id(trace_id)).or_insert(0.0) += count;
    }
    let logged = trace_ids
        .iter()
        .any(|trace_id| counts.get(trace_id).copied().unwrap_or(0.0) > 0.0);
    FailedRequestLogsReading {
        verdict: if logged {
            LogSilenceVerdict::Logged
        } else {
            LogSilenceVerdict::Silent
        },
        sample_size: trace_ids.len(),
        sample_trace_id: if logged {
            None
        } else {
            trace_ids.first().cloned()
        },
    }
}

/// `getLogInsightFingerprint`: the finding's identity - its kind, its service and its message,
/// or, for missing logging, what is missing and the operation.
pub fn log_insight_fingerprint(
    kind: LogInsightKind,
    service_id: &str,
    pattern: Option<&str>,
    gap: Option<LogLoggingGap>,
    operation_name: Option<&str>,
) -> String {
    let service_id = read_id(service_id);
    match kind {
        LogInsightKind::Error => [
            LOG_INSIGHT_ERROR_FINGERPRINT_PREFIX,
            &service_id,
            pattern.unwrap_or_default(),
        ]
        .join(":"),
        LogInsightKind::Noisy => [
            LOG_INSIGHT_NOISY_FINGERPRINT_PREFIX,
            &service_id,
            pattern.unwrap_or_default(),
        ]
        .join(":"),
        LogInsightKind::MissingLogging => [
            LOG_INSIGHT_MISSING_LOGGING_FINGERPRINT_PREFIX,
            &service_id,
            gap.unwrap_or(LogLoggingGap::NoTraceContext).as_str(),
            &normalize_span_name(operation_name.unwrap_or_default()),
        ]
        .join(":"),
    }
}

fn count(value: f64) -> String {
    format_count(value)
}

/// `plural`: "1 time", "20 times".
fn plural(value: f64, one: &str, other: &str) -> String {
    let rounded = if value.is_finite() {
        js_round(value)
    } else {
        0.0
    };
    format!(
        "{} {}",
        count(value),
        if rounded == 1.0 { one } else { other }
    )
}

/// `shortenLogPattern`: a message as a title names it, on one line, cut with "...".
pub fn shorten_log_pattern(pattern: Option<&str>) -> String {
    truncate_pattern(
        pattern.unwrap_or_default(),
        LOG_INSIGHT_TITLE_PATTERN_LENGTH,
    )
}

/// A log severity's number, lowest first (`LogSeverityNumber`); none for a text that is no
/// severity.
fn severity_number(severity: &str) -> Option<u8> {
    Some(match severity {
        "Unspecified" => 0,
        "Trace" => 1,
        "Debug" => 5,
        "Information" => 9,
        "Warning" => 13,
        "Error" => 17,
        "Fatal" => 21,
        _ => return None,
    })
}

/// `describeLogSeverities`: the severities a message was logged at, as prose names them, lowest
/// first: "Error", "Error and Fatal", "Debug, Information and Warning".
pub fn describe_log_severities(severities: &[String]) -> String {
    let mut known: Vec<&str> = Vec::new();
    for severity in severities {
        if severity_number(severity).is_some() && !known.contains(&severity.as_str()) {
            known.push(severity);
        }
    }
    known.sort_by_key(|severity| severity_number(severity));
    match known.as_slice() {
        [] => String::new(),
        [only] => (*only).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn with_service(operation: &str, service_name: &str) -> String {
    if service_name.is_empty() {
        operation.to_string()
    } else {
        format!("{operation} in {service_name}")
    }
}

/// A code location the evidence keeps (`PerformanceCodeLocation`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogCodeLocation {
    /// The file.
    pub file_path: String,
    /// The function, when the line says.
    pub function_name: Option<String>,
    /// The line, when the line says.
    pub line_number: Option<i64>,
}

impl LogCodeLocation {
    fn to_json(&self) -> Value {
        let mut location = Map::from_iter([("filePath".to_string(), json!(self.file_path))]);
        if let Some(function) = &self.function_name {
            location.insert("functionName".to_string(), json!(function));
        }
        if let Some(line) = self.line_number {
            location.insert("lineNumber".to_string(), json!(line));
        }
        Value::Object(location)
    }

    fn from_json(value: &Value) -> Option<Self> {
        let file_path = value.get("filePath")?.as_str()?.to_string();
        Some(Self {
            file_path,
            function_name: value
                .get("functionName")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_string),
            line_number: value
                .get("lineNumber")
                .and_then(Value::as_f64)
                .map(|line| line as i64),
        })
    }

    /// `path:line`, the line only when there is one.
    fn path_and_line(&self) -> String {
        match self.line_number.filter(|line| *line != 0) {
            Some(line) => format!("{}:{line}", self.file_path),
            None => self.file_path.clone(),
        }
    }
}

/// A finding's evidence, kept under `log` (`LogInsightEvidence`).
#[derive(Debug, Clone, PartialEq)]
pub struct LogInsightEvidence {
    /// The service.
    pub service_id: String,
    /// What it is.
    pub kind: LogInsightKind,
    /// Missing logging only: what the logs lack.
    pub gap: Option<LogLoggingGap>,
    /// The hour it was read in.
    pub window_start_time: String,
    pub window_end_time: String,
    /// The service's logs in the window, at every severity.
    pub log_count: f64,
    /// Of them, at Error or Fatal severity.
    pub error_log_count: Option<f64>,
    /// Error and Noisy: the message's pattern, and its lines in the window.
    pub pattern: Option<String>,
    pub pattern_count: Option<f64>,
    /// The severities its lines were logged at.
    pub severities: Option<Vec<String>>,
    /// A run of the message's own words, found as written in a line.
    pub search_text: Option<String>,
    /// Noisy: its share of the lines read, and how many were read.
    pub pattern_percent: Option<f64>,
    pub sampled_log_count: Option<f64>,
    /// Error: the traces its lines were logged in, and a few of them.
    pub trace_count: Option<f64>,
    pub sample_trace_ids: Option<Vec<String>>,
    /// No trace context: the logs that carried a trace id, and the service's spans.
    pub traced_log_count: Option<f64>,
    pub service_span_count: Option<f64>,
    /// Silent failures: the operation, its spans and failed spans in the window.
    pub operation_name: Option<String>,
    pub operation_span_count: Option<f64>,
    pub failed_span_count: Option<f64>,
    /// Silent failures: the most recent failed requests read, none of which logged.
    pub failed_sample_size: Option<f64>,
    pub sample_trace_id: Option<String>,
    /// Silent failures: what the failed spans recorded.
    pub error: Option<TraceInsightErrorEvidence>,
    /// `code.*` attribute locations, to find the repository that holds the code.
    pub code_locations: Option<Vec<LogCodeLocation>>,
}

impl LogInsightEvidence {
    /// The evidence of a finding of `kind` in `service_id` over `window`, with nothing else read
    /// yet.
    pub fn new(
        service_id: &str,
        kind: LogInsightKind,
        window: LogInsightWindow,
        log_count: f64,
    ) -> Self {
        Self {
            service_id: service_id.to_string(),
            kind,
            gap: None,
            window_start_time: window.start_iso(),
            window_end_time: window.end_iso(),
            log_count,
            error_log_count: None,
            pattern: None,
            pattern_count: None,
            severities: None,
            search_text: None,
            pattern_percent: None,
            sampled_log_count: None,
            trace_count: None,
            sample_trace_ids: None,
            traced_log_count: None,
            service_span_count: None,
            operation_name: None,
            operation_span_count: None,
            failed_span_count: None,
            failed_sample_size: None,
            sample_trace_id: None,
            error: None,
            code_locations: None,
        }
    }

    /// As the insight keeps it, under `log`.
    pub fn to_json(&self) -> Value {
        let mut log = Map::new();
        log.insert("serviceId".to_string(), json!(self.service_id));
        log.insert("kind".to_string(), json!(self.kind.as_str()));
        if let Some(gap) = self.gap {
            log.insert("gap".to_string(), json!(gap.as_str()));
        }
        log.insert("windowStartTime".to_string(), json!(self.window_start_time));
        log.insert("windowEndTime".to_string(), json!(self.window_end_time));
        log.insert("logCount".to_string(), number(self.log_count));
        let numbers = [
            ("errorLogCount", self.error_log_count),
            ("patternCount", self.pattern_count),
            ("patternPercent", self.pattern_percent),
            ("sampledLogCount", self.sampled_log_count),
            ("traceCount", self.trace_count),
            ("tracedLogCount", self.traced_log_count),
            ("serviceSpanCount", self.service_span_count),
            ("operationSpanCount", self.operation_span_count),
            ("failedSpanCount", self.failed_span_count),
            ("failedSampleSize", self.failed_sample_size),
        ];
        for (key, value) in numbers {
            if let Some(value) = value {
                log.insert(key.to_string(), number(value));
            }
        }
        for (key, value) in [
            ("pattern", &self.pattern),
            ("searchText", &self.search_text),
            ("operationName", &self.operation_name),
            ("sampleTraceId", &self.sample_trace_id),
        ] {
            if let Some(value) = value {
                log.insert(key.to_string(), json!(value));
            }
        }
        if let Some(severities) = &self.severities {
            log.insert("severities".to_string(), json!(severities));
        }
        if let Some(trace_ids) = &self.sample_trace_ids {
            log.insert("sampleTraceIds".to_string(), json!(trace_ids));
        }
        if let Some(error) = &self.error {
            log.insert("error".to_string(), error.to_json());
        }
        if let Some(locations) = &self.code_locations {
            log.insert(
                "codeLocations".to_string(),
                Value::Array(locations.iter().map(LogCodeLocation::to_json).collect()),
            );
        }
        Value::Object(log)
    }

    /// The evidence an insight keeps under `log`, as its fix reads it back: none when it names no
    /// kind of finding or no service.
    pub fn from_json(value: &Value) -> Option<Self> {
        let log = value.as_object()?;
        let kind = LogInsightKind::parse(log.get("kind")?.as_str()?)?;
        let text = |key: &str| log.get(key).and_then(Value::as_str).map(str::to_string);
        let service_id = text("serviceId").filter(|id| !id.is_empty())?;
        let figure = |key: &str| log.get(key).and_then(Value::as_f64);
        let texts = |key: &str| {
            log.get(key).and_then(Value::as_array).map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
        };
        Some(Self {
            service_id,
            kind,
            gap: log
                .get("gap")
                .and_then(Value::as_str)
                .and_then(LogLoggingGap::parse),
            window_start_time: text("windowStartTime").unwrap_or_default(),
            window_end_time: text("windowEndTime").unwrap_or_default(),
            log_count: figure("logCount").unwrap_or(0.0),
            error_log_count: figure("errorLogCount"),
            pattern: text("pattern"),
            pattern_count: figure("patternCount"),
            severities: texts("severities"),
            search_text: text("searchText"),
            pattern_percent: figure("patternPercent"),
            sampled_log_count: figure("sampledLogCount"),
            trace_count: figure("traceCount"),
            sample_trace_ids: texts("sampleTraceIds"),
            traced_log_count: figure("tracedLogCount"),
            service_span_count: figure("serviceSpanCount"),
            operation_name: text("operationName"),
            operation_span_count: figure("operationSpanCount"),
            failed_span_count: figure("failedSpanCount"),
            failed_sample_size: figure("failedSampleSize"),
            sample_trace_id: text("sampleTraceId"),
            error: log
                .get("error")
                .and_then(TraceInsightErrorEvidence::from_json),
            code_locations: log
                .get("codeLocations")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(LogCodeLocation::from_json)
                        .collect()
                }),
        })
    }

    fn noisy_percent(&self) -> f64 {
        self.pattern_percent
            .filter(|percent| percent.is_finite())
            .unwrap_or(0.0)
    }

    fn failed_share(&self) -> String {
        format_trace_percent(failed_percent(
            self.operation_span_count.unwrap_or(0.0),
            self.failed_span_count.unwrap_or(0.0),
        ))
    }

    fn severities(&self) -> &[String] {
        self.severities.as_deref().unwrap_or_default()
    }

    fn pattern(&self) -> &str {
        self.pattern.as_deref().unwrap_or_default()
    }

    /// The trace a person opens it from: a failed request's, else one that logged it.
    pub fn trace_id(&self) -> Option<&str> {
        self.sample_trace_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .or_else(|| {
                self.sample_trace_ids
                    .as_ref()
                    .and_then(|ids| ids.first())
                    .map(String::as_str)
                    .filter(|id| !id.is_empty())
            })
    }
}

/// A JavaScript number as JSON writes it: a whole number without a fraction.
fn number(value: f64) -> Value {
    ou_telemetry::inventory::js::js_number_value(value)
}

/// `getLogInsightTitle`: what was found, in a sentence.
pub fn log_insight_title(evidence: &LogInsightEvidence, service_name: &str) -> String {
    let service = if service_name.is_empty() {
        "A service"
    } else {
        service_name
    };
    let message = shorten_log_pattern(evidence.pattern.as_deref());
    match evidence.kind {
        LogInsightKind::Error => format!(
            "{service} logged \"{message}\" {} in an hour",
            plural(evidence.pattern_count.unwrap_or(0.0), "time", "times")
        ),
        LogInsightKind::Noisy => format!(
            "\"{message}\" is {} of {}'s logs",
            format_trace_percent(evidence.noisy_percent()),
            if service_name.is_empty() {
                "a service"
            } else {
                service_name
            }
        ),
        LogInsightKind::MissingLogging => match evidence.gap {
            Some(LogLoggingGap::SilentFailures) => format!(
                "{} fails without logging",
                with_service(
                    has_text(evidence.operation_name.as_deref()).unwrap_or("An operation"),
                    service_name
                )
            ),
            _ => format!("{service}'s logs carry no trace context"),
        },
    }
}

/// `getLogInsightSeverity`.
pub fn log_insight_severity(evidence: &LogInsightEvidence) -> &'static str {
    let pattern_count = evidence.pattern_count.unwrap_or(0.0);
    match evidence.kind {
        LogInsightKind::Error => {
            if pattern_count >= LOG_INSIGHT_HIGH_ERROR_PATTERN_COUNT
                || evidence
                    .severities()
                    .iter()
                    .any(|severity| severity == "Fatal")
            {
                SEVERITY_HIGH
            } else {
                SEVERITY_MEDIUM
            }
        }
        LogInsightKind::Noisy => {
            if evidence.noisy_percent() >= LOG_INSIGHT_HIGH_NOISY_PERCENT
                && pattern_count >= LOG_INSIGHT_HIGH_NOISY_PATTERN_LOGS
            {
                SEVERITY_MEDIUM
            } else {
                SEVERITY_LOW
            }
        }
        // A failure nobody can read about costs users; the rest, visibility.
        LogInsightKind::MissingLogging => {
            if evidence.gap == Some(LogLoggingGap::SilentFailures) {
                SEVERITY_MEDIUM
            } else {
                SEVERITY_LOW
            }
        }
    }
}

/// " at Error and Fatal", or nothing.
fn describe_at(severities: &[String]) -> String {
    let words = describe_log_severities(severities);
    if words.is_empty() {
        String::new()
    } else {
        format!(" at {words}")
    }
}

/// `describeLogProblem`: what the problem is, in sentences - the opening of the request
/// OneUptime writes, and of the person's.
pub fn describe_log_problem(evidence: &LogInsightEvidence) -> String {
    match evidence.kind {
        LogInsightKind::Error => {
            let traces = match evidence
                .trace_count
                .filter(|traces| *traces != 0.0 && !traces.is_nan())
            {
                Some(traces) => format!(" It was logged in {}.", plural(traces, "trace", "traces")),
                None => String::new(),
            };
            format!(
                "Over the last hour it logged this error {}{}: \"{}\".{traces}",
                plural(evidence.pattern_count.unwrap_or(0.0), "time", "times"),
                describe_at(evidence.severities()),
                evidence.pattern()
            )
        }
        LogInsightKind::Noisy => format!(
            "Over the last hour it logged {}, and \"{}\" was {} of them (about {}){}.",
            plural(evidence.log_count, "line", "lines"),
            evidence.pattern(),
            format_trace_percent(evidence.noisy_percent()),
            plural(evidence.pattern_count.unwrap_or(0.0), "line", "lines"),
            describe_at(evidence.severities())
        ),
        LogInsightKind::MissingLogging => {
            if evidence.gap == Some(LogLoggingGap::SilentFailures) {
                let recorded = match &evidence.error {
                    Some(error) => format!(
                        " The failed spans recorded: {}.",
                        describe_trace_error(error)
                    ),
                    None => String::new(),
                };
                return format!(
                    "Over the last hour {} of its {} to {} failed ({}), and none of the {} wrote a log line, so nobody reading the logs can see them fail.{recorded}",
                    count(evidence.failed_span_count.unwrap_or(0.0)),
                    plural(evidence.operation_span_count.unwrap_or(0.0), "request", "requests"),
                    has_text(evidence.operation_name.as_deref()).unwrap_or("the operation"),
                    evidence.failed_share(),
                    plural(
                        evidence.failed_sample_size.unwrap_or(0.0),
                        "most recent failed request",
                        "most recent failed requests"
                    )
                );
            }
            let traced = evidence.traced_log_count.unwrap_or(0.0);
            let carried = if traced > 0.0 {
                format!(
                    "only {} of its logs ({}) carried a trace id",
                    count(traced),
                    format_trace_percent(traced_log_percent(evidence.log_count, traced))
                )
            } else {
                "none of its logs carried a trace id".to_string()
            };
            format!(
                "Over the last hour it wrote {} and {}, but {carried}, so a request's logs cannot be read beside its trace.",
                plural(evidence.log_count, "log", "logs"),
                plural(evidence.service_span_count.unwrap_or(0.0), "span", "spans")
            )
        }
    }
}

/// `buildLogInsightDetail`: the evidence as a person reads it on the insight (its
/// `detailMarkdown`) - real numbers only, the facts first. Every name is written into Markdown
/// escaped: a message, an operation or an error is the service's, not ours.
pub fn build_log_insight_detail(service_name: &str, evidence: &LogInsightEvidence) -> String {
    let service = if service_name.is_empty() {
        "this service"
    } else {
        service_name
    };
    let mut lines: Vec<MarkdownText> = vec![match evidence.kind {
        LogInsightKind::Error => line(&["**Error log in ", "**"], &[service]),
        LogInsightKind::Noisy => line(&["**Noisy log in ", "**"], &[service]),
        LogInsightKind::MissingLogging => line(&["**Missing logging in ", "**"], &[service]),
    }];
    lines.push(plain(""));

    if evidence.kind == LogInsightKind::Error {
        lines.push(line(&["- Message: `", "`"], &[evidence.pattern()]));
        let at = describe_log_severities(evidence.severities());
        let times = plural(evidence.pattern_count.unwrap_or(0.0), "time", "times");
        lines.push(if at.is_empty() {
            line(&["- In the last hour: ", ""], &[&times])
        } else {
            line(&["- In the last hour: ", ", at ", ""], &[&times, &at])
        });
        if let Some(errors) = evidence.error_log_count.filter(|errors| errors.is_finite()) {
            let errors = count(errors);
            lines.push(line(
                &["- The service's Error and Fatal logs in that hour: ", ""],
                &[&errors],
            ));
        }
        if let Some(traces) = evidence
            .trace_count
            .filter(|traces| *traces != 0.0 && !traces.is_nan())
        {
            let traces = plural(traces, "trace", "traces");
            lines.push(line(&["- Logged in ", ""], &[&traces]));
        }
        if let Some(trace_id) = evidence
            .sample_trace_ids
            .as_ref()
            .and_then(|ids| ids.first())
            .filter(|id| !id.is_empty())
        {
            lines.push(line(
                &["- A request that logged it: trace `", "`"],
                &[trace_id],
            ));
        }
    }

    if evidence.kind == LogInsightKind::Noisy {
        lines.push(line(&["- Message: `", "`"], &[evidence.pattern()]));
        let share = format_trace_percent(evidence.noisy_percent());
        let read = plural(evidence.sampled_log_count.unwrap_or(0.0), "line", "lines");
        lines.push(line(
            &["- Share: ", " of the ", " read from the last hour"],
            &[&share, &read],
        ));
        let about = plural(evidence.pattern_count.unwrap_or(0.0), "line", "lines");
        let of = count(evidence.log_count);
        lines.push(line(
            &["- In the last hour: about ", " of the service's ", ""],
            &[&about, &of],
        ));
        let at = describe_log_severities(evidence.severities());
        if !at.is_empty() {
            lines.push(line(&["- Logged at ", ""], &[&at]));
        }
    }

    if evidence.kind == LogInsightKind::MissingLogging {
        if evidence.gap == Some(LogLoggingGap::SilentFailures) {
            if let Some(operation) = has_text(evidence.operation_name.as_deref()) {
                lines.push(line(&["- Operation: `", "`"], &[operation]));
            }
            let requests = plural(
                evidence.operation_span_count.unwrap_or(0.0),
                "request",
                "requests",
            );
            let failed = count(evidence.failed_span_count.unwrap_or(0.0));
            let share = evidence.failed_share();
            lines.push(line(
                &["- In the last hour: ", ", ", " failed (", ")"],
                &[&requests, &failed, &share],
            ));
            let read = plural(
                evidence.failed_sample_size.unwrap_or(0.0),
                "most recent failed request",
                "most recent failed requests",
            );
            lines.push(line(&["- None of the ", " wrote a log line"], &[&read]));
            if let Some(error) = &evidence.error {
                let recorded = describe_trace_error(error);
                lines.push(line(&["- The failed spans recorded: ", ""], &[&recorded]));
            }
            if let Some(trace_id) = has_text(evidence.sample_trace_id.as_deref()) {
                lines.push(line(&["- A failed request: trace `", "`"], &[trace_id]));
            }
        } else {
            let logs = plural(evidence.log_count, "log", "logs");
            let spans = plural(evidence.service_span_count.unwrap_or(0.0), "span", "spans");
            lines.push(line(
                &["- In the last hour: ", " and ", ""],
                &[&logs, &spans],
            ));
            let traced = evidence.traced_log_count.unwrap_or(0.0);
            let traced_count = count(traced);
            let share = format_trace_percent(traced_log_percent(evidence.log_count, traced));
            lines.push(line(
                &["- Logs with a trace id: ", " (", ")"],
                &[&traced_count, &share],
            ));
            lines.push(plain(
                "- Without one, a request's logs cannot be read beside its trace",
            ));
        }
    }

    for location in evidence.code_locations.iter().flatten() {
        let text = location.path_and_line();
        lines.push(line(&["- Code: `", "`"], &[&text]));
    }
    join_lines(&lines)
}

/// `getLogFixRequestTitle`: the request's first line - what to do, and where, the task's title
/// in Code.
pub fn log_fix_request_title(evidence: &LogInsightEvidence, service_name: &str) -> String {
    let service = if service_name.is_empty() {
        "this service"
    } else {
        service_name
    };
    let message = shorten_log_pattern(evidence.pattern.as_deref());
    match evidence.kind {
        LogInsightKind::Error => format!("Fix why {service} logs \"{message}\""),
        LogInsightKind::Noisy => format!("Log \"{message}\" less in {service}"),
        LogInsightKind::MissingLogging => match evidence.gap {
            Some(LogLoggingGap::SilentFailures) => format!(
                "Log why {} fails",
                with_service(
                    has_text(evidence.operation_name.as_deref()).unwrap_or("this operation"),
                    service_name
                )
            ),
            _ => format!("Add trace context to {service}'s logs"),
        },
    }
}

/// What the AI is never to do with what a log line says (`LOG_FIX_PRIVACY_RULE`).
pub const LOG_FIX_PRIVACY_RULE: &str =
    "Never log secrets or personal data, and never copy log lines into the pull request.";

/// `getLogFixAsk`: what the AI is asked to do, by kind - and what it must not.
fn log_fix_ask(evidence: &LogInsightEvidence) -> String {
    let operation = has_text(evidence.operation_name.as_deref()).unwrap_or("the operation");
    match evidence.kind {
        LogInsightKind::Error => format!("Find the code that writes this log line: search the repository for the message's own words (the parts between the <...> placeholders). Find why it logs this error, change the code so it no longer fails this way, and add a test that reproduces it. If it logs at Error something that is not an error - an expected condition, input it refuses correctly - log it at the level it deserves instead, and keep what the line says. {LOG_FIX_PRIVACY_RULE}"),
        LogInsightKind::Noisy => format!("Find the code that writes this log line: search the repository for the message's own words (the parts between the <...> placeholders). Make it log less without losing what someone reading the logs needs: log it at Debug, once for a batch or at an interval with a count, or not at all when it says nothing useful. Do not change what the code does otherwise. {LOG_FIX_PRIVACY_RULE}"),
        LogInsightKind::MissingLogging => match evidence.gap {
            Some(LogLoggingGap::SilentFailures) => format!("Where {operation} fails, log the failure: one record at Error severity that says what failed and why, with the ids that identify the request, written through the service's logger so it carries the request's trace context. Do not change what the code does. {LOG_FIX_PRIVACY_RULE}"),
            _ => format!("Make every log the service writes inside a request carry that request's trace and span ids, so its logs can be read beside its traces: route its logger through OpenTelemetry - its logging library's OpenTelemetry appender, handler or bridge, or the language's logging instrumentation - the way its traces are already sent. Do not change what it logs or what the code does. {LOG_FIX_PRIVACY_RULE}"),
        },
    }
}

/// `getLogFixLeave`: the leave OneUptime gives the AI on a task nobody waits on.
fn log_fix_leave(evidence: &LogInsightEvidence) -> &'static str {
    match evidence.kind {
        LogInsightKind::Error => "If the cause is not in this repository's code - a dependency that is down, the environment, its configuration - say why and change nothing.",
        LogInsightKind::Noisy => "If the line is written by a library, a framework or the platform rather than this repository's code, say how to turn it down there and change nothing.",
        LogInsightKind::MissingLogging => match evidence.gap {
            Some(LogLoggingGap::SilentFailures) => "If these failures are logged somewhere other than this service - a gateway, a proxy, a worker - say where and change nothing.",
            _ => "If the logs reach OneUptime through a collector or an agent that drops their trace context, say where and change nothing.",
        },
    }
}

/// `buildLogFixRequestMessage`: what OneUptime asks the AI, for a finding - the title, what was
/// found, and what to do; said as OneUptime's own, with leave to change nothing, when OneUptime
/// starts the task itself.
pub fn build_log_fix_request_message(
    evidence: &LogInsightEvidence,
    service_name: &str,
    is_started_by_oneuptime: bool,
) -> String {
    let problem = describe_log_problem(evidence);
    let ask = log_fix_ask(evidence);
    [
        log_fix_request_title(evidence, service_name),
        String::new(),
        if is_started_by_oneuptime {
            format!("OneUptime found this in the service's logs on its own. {problem}")
        } else {
            problem
        },
        String::new(),
        if is_started_by_oneuptime {
            format!("{ask} {}", log_fix_leave(evidence))
        } else {
            ask
        },
    ]
    .join("\n")
}

/// `buildLogFixEvidenceNote`: what the task is told OneUptime found, in plain text - the
/// message's pattern, never a line as it was logged.
pub fn build_log_fix_evidence_note(evidence: &LogInsightEvidence) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(pattern) = has_text(evidence.pattern.as_deref()) {
        lines.push(format!("Message pattern: {pattern}"));
    }
    if let Some(search) = evidence
        .search_text
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        lines.push(format!("Words to search the code for: {search}"));
    }
    if let Some(operation) = evidence
        .operation_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(format!("Operation: {operation}"));
    }
    lines.push(format!(
        "Window: {} to {}",
        evidence.window_start_time, evidence.window_end_time
    ));
    lines.push(format!(
        "Logs of the service in the window: {}",
        count(evidence.log_count)
    ));
    let finite = |value: Option<f64>| value.filter(|value| value.is_finite());
    if let Some(errors) = finite(evidence.error_log_count) {
        lines.push(format!(
            "Error and Fatal logs of the service: {}",
            count(errors)
        ));
    }
    if let Some(lines_of) = finite(evidence.pattern_count) {
        lines.push(if evidence.kind == LogInsightKind::Noisy {
            format!("Lines of this message (estimated): {}", count(lines_of))
        } else {
            format!("Lines of this message: {}", count(lines_of))
        });
    }
    if let Some(percent) = finite(evidence.pattern_percent) {
        lines.push(format!(
            "Share of the lines read: {} of {}",
            format_trace_percent(percent),
            count(evidence.sampled_log_count.unwrap_or(0.0))
        ));
    }
    let at = describe_log_severities(evidence.severities());
    if !at.is_empty() {
        lines.push(format!("Severities: {at}"));
    }
    if let Some(traced) = finite(evidence.traced_log_count) {
        lines.push(format!("Logs with a trace id: {}", count(traced)));
    }
    if let Some(spans) = finite(evidence.service_span_count) {
        lines.push(format!("Spans of the service: {}", count(spans)));
    }
    if let Some(requests) = finite(evidence.operation_span_count) {
        lines.push(format!(
            "Requests to the operation: {}, failed: {}",
            count(requests),
            count(evidence.failed_span_count.unwrap_or(0.0))
        ));
    }
    if let Some(read) = finite(evidence.failed_sample_size) {
        lines.push(format!(
            "Most recent failed requests read, none of which logged: {}",
            count(read)
        ));
    }
    if let Some(trace_id) = evidence.trace_id() {
        lines.push(format!("Sample trace: {trace_id}"));
    }
    if let Some(error) = &evidence.error {
        lines.push(String::new());
        lines.push(format!(
            "What the failed spans recorded: {}",
            describe_trace_error(error)
        ));
        if let Some(stack_trace) = error
            .stack_trace
            .as_deref()
            .filter(|trace| !trace.is_empty())
        {
            lines.push("Stack trace:".to_string());
            lines.push(stack_trace.to_string());
        }
    }
    for location in evidence.code_locations.iter().flatten() {
        let function = location
            .function_name
            .as_deref()
            .map_or_else(String::new, |function| format!(" ({function})"));
        lines.push(format!("Code: {}{function}", location.path_and_line()));
    }
    lines.join("\n")
}

/// `getLogInsightStackTrace`: the code locations the evidence names, as a stack trace the
/// repository resolver reads ("    at fn (path:line)"), with a silent failure's own stack trace
/// after them. None when it names none.
pub fn log_insight_stack_trace(evidence: &LogInsightEvidence) -> Option<String> {
    let mut lines: Vec<String> = evidence
        .code_locations
        .iter()
        .flatten()
        .map(|location| {
            let function = location
                .function_name
                .as_deref()
                .map_or_else(String::new, |function| format!("{function} "));
            format!(
                "    at {function}({}:{})",
                location.file_path,
                location.line_number.unwrap_or(1)
            )
        })
        .collect();
    if let Some(stack_trace) = evidence
        .error
        .as_ref()
        .and_then(|error| error.stack_trace.as_deref())
        .filter(|trace| !trace.is_empty())
    {
        lines.push(stack_trace.to_string());
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// `toSilentFailureError`: what the failed spans of a silent failure recorded, as its evidence
/// keeps it - the error the Traces reading found, its stack trace cut.
pub fn to_silent_failure_error(
    error: Option<&TraceInsightErrorEvidence>,
) -> Option<TraceInsightErrorEvidence> {
    let mut kept = error?.clone();
    if let Some(stack_trace) = &kept.stack_trace {
        kept.stack_trace = Some(
            stack_trace
                .split('\n')
                .take(LOG_INSIGHT_STACK_TRACE_LINES)
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    Some(kept)
}

/// A text cut to `length` UTF-16 units, as JavaScript's `substring(0, length)` cuts it.
pub(crate) fn cut(text: &str, length: usize) -> String {
    slice_utf16(text, length).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE_A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const SERVICE_B: &str = "bbbbbbbb-0000-4000-8000-000000000002";

    fn reading(service_id: &str) -> LogServiceReading {
        LogServiceReading {
            service_id: service_id.to_string(),
            log_count: 1000.0,
            error_log_count: 0.0,
            traced_log_count: 1000.0,
            span_count: 0.0,
            failed_span_count: 0.0,
        }
    }

    fn pattern(text: &str, count: f64, severities: &[&str]) -> LogPatternReading {
        LogPatternReading {
            pattern: text.to_string(),
            count,
            severities: severities
                .iter()
                .map(|severity| (*severity).to_string())
                .collect(),
            search_text: String::new(),
            trace_count: 0.0,
            sample_trace_ids: Vec::new(),
            has_exception: false,
        }
    }

    fn window() -> LogInsightWindow {
        let end = DateTime::parse_from_rfc3339("2026-10-24T09:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        log_insight_window(end)
    }

    #[test]
    fn the_gates_are_nodes() {
        assert_eq!(LOG_INSIGHT_WINDOW_MINUTES, 60);
        assert_eq!(LOG_INSIGHT_MIN_ERROR_LOGS, 20.0);
        assert_eq!(LOG_INSIGHT_MIN_ERROR_PATTERN_COUNT, 20.0);
        assert_eq!(LOG_INSIGHT_MIN_TRACED_LOGS, 100.0);
        assert_eq!(LOG_INSIGHT_FAILED_SAMPLE_SIZE, 20);
        assert_eq!(LOG_INSIGHT_MIN_FAILED_SAMPLE_SIZE, 5);
        assert_eq!(LOG_INSIGHT_MIN_TRACE_CONTEXT_LOGS, 500.0);
        assert_eq!(LOG_INSIGHT_MIN_NOISY_PERCENT, 25.0);
        assert_eq!(LOG_INSIGHT_NOISY_SAMPLE_SIZE, 100_000);
        assert_eq!(LogInsightKind::Error.insight_type(), "LogErrorPattern");
        assert_eq!(
            LogInsightKind::MissingLogging.insight_type(),
            "LogMissingLogging"
        );
        assert_eq!(LogInsightKind::Noisy.insight_type(), "LogNoisyPattern");
        assert_eq!(LogInsightKind::parse("error"), None);
        assert_eq!(LogLoggingGap::parse("NoChildSpans"), None);
        assert_eq!(window().start_iso(), "2026-10-24T08:00:00.000Z");
    }

    #[test]
    fn the_share_of_logs_with_a_trace_id_is_never_above_all_of_them() {
        assert_eq!(traced_log_percent(0.0, 0.0), 0.0);
        assert_eq!(traced_log_percent(200.0, 50.0), 25.0);
        assert_eq!(traced_log_percent(100.0, 500.0), 100.0);
        assert_eq!(traced_log_percent(100.0, -4.0), 0.0);
        assert_eq!(traced_log_percent(f64::NAN, 4.0), 0.0);
    }

    #[test]
    fn the_services_read_closely_are_the_heaviest_past_each_gate() {
        let excluded = HashSet::new();
        let mut errors = vec![
            LogServiceReading {
                error_log_count: 19.0,
                ..reading(SERVICE_A)
            },
            LogServiceReading {
                error_log_count: 40.0,
                ..reading(&SERVICE_B.to_uppercase())
            },
        ];
        assert_eq!(pick_error_log_services(&errors, &excluded), [SERVICE_B]);
        // A company AI tool's private service is never read.
        let private: HashSet<String> = [SERVICE_B.to_string()].into();
        assert!(pick_error_log_services(&errors, &private).is_empty());
        errors[0].service_id = String::new();
        errors[0].error_log_count = 900.0;
        assert_eq!(pick_error_log_services(&errors, &excluded), [SERVICE_B]);

        let untraced = LogServiceReading {
            log_count: 600.0,
            traced_log_count: 5.0,
            span_count: 100.0,
            ..reading(SERVICE_A)
        };
        assert!(is_missing_trace_context(&untraced));
        assert!(!is_missing_trace_context(&LogServiceReading {
            log_count: 499.0,
            ..untraced.clone()
        }));
        assert!(!is_missing_trace_context(&LogServiceReading {
            span_count: 99.0,
            ..untraced.clone()
        }));
        assert!(!is_missing_trace_context(&LogServiceReading {
            traced_log_count: 6.0,
            ..untraced.clone()
        }));
        assert_eq!(
            pick_no_trace_context_services(std::slice::from_ref(&untraced), &excluded),
            [SERVICE_A]
        );

        // Failing with linked logs; never one whose logs carry no trace context.
        let failing = LogServiceReading {
            failed_span_count: 20.0,
            traced_log_count: 100.0,
            ..reading(SERVICE_B)
        };
        assert_eq!(
            pick_silent_failure_services(std::slice::from_ref(&failing), &excluded),
            [SERVICE_B]
        );
        assert!(pick_silent_failure_services(
            &[LogServiceReading {
                traced_log_count: 99.0,
                ..failing.clone()
            }],
            &excluded
        )
        .is_empty());
        assert!(pick_silent_failure_services(
            &[LogServiceReading {
                failed_span_count: 20.0,
                ..untraced
            }],
            &excluded
        )
        .is_empty());

        let busy = LogServiceReading {
            log_count: 10_000.0,
            ..reading(SERVICE_A)
        };
        assert_eq!(pick_noisy_log_services(&[busy], &excluded), [SERVICE_A]);
    }

    #[test]
    fn a_messages_own_words_are_two_or_more_letters_outside_the_masked_values() {
        assert_eq!(pattern_words("Payment provider returned <num>"), 3);
        assert_eq!(pattern_words("<num> <uuid> <url>"), 0);
        assert_eq!(pattern_words("error"), 1);
        assert_eq!(pattern_words("Error <num>"), 1);
        assert_eq!(pattern_words("a b c"), 0);
        assert_eq!(pattern_words(""), 0);
        assert_eq!(pattern_words("<SERVICE_ID> <UUID> <token>"), 0);
        assert_eq!(pattern_words("token <token> expired"), 2);
        assert_eq!(pattern_words("Zahlung fehlgeschlagen"), 2);
        assert_eq!(pattern_words("Ошибка подключения"), 2);
        assert_eq!(pattern_words("失敗"), 1);
        assert!(has_pattern_words("Connection refused"));
        assert!(has_pattern_words("決済に失敗しました"));
        assert!(!has_pattern_words("error"));
        assert!(!has_pattern_words("失敗"));
    }

    #[test]
    fn what_is_left_of_a_token_is_masked() {
        assert_eq!(
            mask_log_pattern_tokens(
                "auth failed for eyJhbGciOiJIUzI<num>NiIsInR<num>cCI<num>IkpXVCJ<num> at login"
            ),
            "auth failed for <token> at login"
        );
        assert_eq!(
            mask_log_pattern_tokens("key AKIAIOSFODNN7EXAMPLEAKIAIOSFODNN7 rejected"),
            "key <token> rejected"
        );
        let identifier = "OrderProcessingServiceImplementation.process failed for <uuid>";
        assert_eq!(mask_log_pattern_tokens(identifier), identifier);
        let run = format!("{}1", "a".repeat(LOG_INSIGHT_TOKEN_RUN_LENGTH - 2));
        assert_eq!(
            mask_log_pattern_tokens(&format!("x {run} y")),
            format!("x {run} y")
        );
        assert_eq!(
            mask_log_pattern_tokens(&format!("x {run}23 y")),
            "x <token> y"
        );
        assert_eq!(mask_log_pattern_tokens(""), "");
    }

    #[test]
    fn a_services_error_logs_and_noisy_log_are_picked_as_node_picks_them() {
        let picked = pick_error_patterns(&[
            pattern("Payment provider returned <num>", 19.0, &["Error"]),
            pattern("Order sync failed for <uuid>", 20.0, &["Error"]),
            pattern("Database connection reset by peer", 900.0, &["Error"]),
            pattern("Cache write rejected by redis", 300.0, &["Error"]),
        ]);
        let names: Vec<&str> = picked.iter().map(|row| row.pattern.as_str()).collect();
        assert_eq!(
            names,
            [
                "Database connection reset by peer",
                "Cache write rejected by redis"
            ]
        );
        let with_exception = LogPatternReading {
            has_exception: true,
            ..pattern("TypeError: x is undefined at y", 50.0, &["Error"])
        };
        assert!(pick_error_patterns(&[with_exception]).is_empty());
        let tie = pick_error_patterns(&[
            pattern("zeta write failed", 50.0, &["Error"]),
            pattern("alpha write failed", 50.0, &["Error"]),
        ]);
        assert_eq!(tie[0].pattern, "alpha write failed");

        let noisy = pick_noisy_pattern(
            &[
                pattern("cache hit for key <uuid>", 30_000.0, &["Debug"]),
                pattern("request served in <num> ms", 20_000.0, &["Debug"]),
            ],
            100_000.0,
            400_000.0,
        );
        assert_eq!(
            noisy.map(|found| (found.reading.pattern, found.percent, found.estimated_count)),
            Some(("cache hit for key <uuid>".to_string(), 30.0, 120_000.0))
        );
        assert!(pick_noisy_pattern(
            &[pattern("cache hit for key", 24_999.0, &["Debug"])],
            100_000.0,
            1_000_000.0
        )
        .is_none());
        assert!(pick_noisy_pattern(
            &[pattern("cache hit for key", 9000.0, &["Debug"])],
            10_000.0,
            10_000.0
        )
        .is_none());
        // An error is an error log, never a noisy one; the next message down is read instead.
        let fallback = pick_noisy_pattern(
            &[
                pattern("shutting down now", 60_000.0, &["Fatal"]),
                pattern("heartbeat sent to peer", 30_000.0, &["Information"]),
            ],
            100_000.0,
            100_000.0,
        );
        assert_eq!(
            fallback.map(|found| found.reading.pattern),
            Some("heartbeat sent to peer".to_string())
        );
    }

    #[test]
    fn failed_requests_that_wrote_no_line_are_silent_and_too_few_tell_nothing() {
        let ids: Vec<String> = (0..6).map(|index| format!("T{index}")).collect();
        let none = HashMap::new();
        let silent = read_failed_request_logs(&ids, &none);
        assert_eq!(silent.verdict, LogSilenceVerdict::Silent);
        assert_eq!(silent.sample_size, 6);
        assert_eq!(silent.sample_trace_id.as_deref(), Some("t0"));
        let logged = read_failed_request_logs(&ids, &HashMap::from([("t3".to_string(), 2.0)]));
        assert_eq!(logged.verdict, LogSilenceVerdict::Logged);
        assert_eq!(logged.sample_trace_id, None);
        let few = read_failed_request_logs(&ids[..4], &none);
        assert_eq!(few.verdict, LogSilenceVerdict::Unread);
    }

    fn error_evidence() -> LogInsightEvidence {
        LogInsightEvidence {
            error_log_count: Some(900.0),
            pattern: Some("Payment provider returned <num>".to_string()),
            pattern_count: Some(340.0),
            severities: Some(vec!["Fatal".to_string(), "Error".to_string()]),
            search_text: Some("Payment provider returned".to_string()),
            trace_count: Some(12.0),
            sample_trace_ids: Some(vec!["4bf92f3577b34da6a3ce929d0e0e4736".to_string()]),
            code_locations: Some(vec![LogCodeLocation {
                file_path: "src/pay.ts".to_string(),
                function_name: Some("charge".to_string()),
                line_number: Some(42),
            }]),
            ..LogInsightEvidence::new(SERVICE_A, LogInsightKind::Error, window(), 12_000.0)
        }
    }

    #[test]
    fn a_finding_is_named_fingerprinted_and_weighed_as_node_does() {
        let error = error_evidence();
        assert_eq!(
            log_insight_title(&error, "payments"),
            "payments logged \"Payment provider returned <num>\" 340 times in an hour"
        );
        assert_eq!(log_insight_severity(&error), "High");
        assert_eq!(
            log_insight_fingerprint(
                LogInsightKind::Error,
                &SERVICE_A.to_uppercase(),
                error.pattern.as_deref(),
                None,
                None
            ),
            format!("log-error:{SERVICE_A}:Payment provider returned <num>")
        );
        assert_eq!(
            log_insight_fingerprint(
                LogInsightKind::MissingLogging,
                SERVICE_A,
                None,
                Some(LogLoggingGap::SilentFailures),
                Some("GET /orders/123")
            ),
            format!(
                "log-missing-logging:{SERVICE_A}:SilentFailures:{}",
                normalize_span_name("GET /orders/123")
            )
        );
        assert_eq!(
            describe_log_severities(&error.severities.clone().unwrap_or_default()),
            "Error and Fatal"
        );
        assert_eq!(
            describe_log_severities(&[
                "Warning".to_string(),
                "Debug".to_string(),
                "Information".to_string(),
                "Verbose".to_string()
            ]),
            "Debug, Information and Warning"
        );
        let untraced = LogInsightEvidence {
            gap: Some(LogLoggingGap::NoTraceContext),
            traced_log_count: Some(0.0),
            service_span_count: Some(800.0),
            ..LogInsightEvidence::new(SERVICE_A, LogInsightKind::MissingLogging, window(), 2400.0)
        };
        assert_eq!(
            log_insight_title(&untraced, ""),
            "A service's logs carry no trace context"
        );
        assert_eq!(log_insight_severity(&untraced), "Low");
        assert_eq!(
            describe_log_problem(&untraced),
            "Over the last hour it wrote 2,400 logs and 800 spans, but none of its logs carried a trace id, so a request's logs cannot be read beside its trace."
        );
    }

    #[test]
    fn the_detail_and_the_request_say_what_was_found_in_nodes_words() {
        let error = error_evidence();
        let detail = build_log_insight_detail("payments", &error);
        assert_eq!(
            detail.split('\n').collect::<Vec<_>>(),
            [
                "**Error log in payments**",
                "",
                // A tag's opening is kept from reading as HTML, as Node's FeedMarkdown keeps it.
                "- Message: `Payment provider returned <\u{2060}num>`",
                "- In the last hour: 340 times, at Error and Fatal",
                "- The service's Error and Fatal logs in that hour: 900",
                "- Logged in 12 traces",
                "- A request that logged it: trace `4bf92f3577b34da6a3ce929d0e0e4736`",
                "- Code: `src/pay.ts:42`",
            ]
        );
        let message = build_log_fix_request_message(&error, "payments", true);
        let lines: Vec<&str> = message.split('\n').collect();
        assert_eq!(
            lines[0],
            "Fix why payments logs \"Payment provider returned <num>\""
        );
        assert!(lines[2].starts_with("OneUptime found this in the service's logs on its own. Over the last hour it logged this error 340 times at Error and Fatal: \"Payment provider returned <num>\". It was logged in 12 traces."));
        assert!(lines[4].ends_with("say why and change nothing."));
        assert!(lines[4].contains(LOG_FIX_PRIVACY_RULE));
        let note = build_log_fix_evidence_note(&error);
        assert!(note.starts_with("Message pattern: Payment provider returned <num>\nWords to search the code for: Payment provider returned\nWindow: 2026-10-24T08:00:00.000Z to 2026-10-24T09:00:00.000Z"), "{note}");
        assert!(
            note.ends_with(
                "Sample trace: 4bf92f3577b34da6a3ce929d0e0e4736\nCode: src/pay.ts:42 (charge)"
            ),
            "{note}"
        );
        assert_eq!(
            log_insight_stack_trace(&error).as_deref(),
            Some("    at charge (src/pay.ts:42)")
        );
    }

    #[test]
    fn the_evidence_an_insight_keeps_reads_back_as_it_was_written() {
        let error = error_evidence();
        assert_eq!(LogInsightEvidence::from_json(&error.to_json()), Some(error));
        let silent = LogInsightEvidence {
            gap: Some(LogLoggingGap::SilentFailures),
            operation_name: Some("POST /charge".to_string()),
            operation_span_count: Some(100.0),
            failed_span_count: Some(30.0),
            failed_sample_size: Some(20.0),
            sample_trace_id: Some("t0".to_string()),
            error: Some(TraceInsightErrorEvidence {
                exception_type: Some("TimeoutError".to_string()),
                sample_matches: 5,
                sample_size: 5,
                ..TraceInsightErrorEvidence::default()
            }),
            ..LogInsightEvidence::new(SERVICE_B, LogInsightKind::MissingLogging, window(), 150.0)
        };
        assert_eq!(
            LogInsightEvidence::from_json(&silent.to_json()),
            Some(silent)
        );
        assert_eq!(
            LogInsightEvidence::from_json(&json!({ "kind": "Error" })),
            None
        );
    }

    #[test]
    fn a_silent_failures_stack_trace_keeps_its_first_twenty_lines() {
        let error = TraceInsightErrorEvidence {
            stack_trace: Some(
                (0..30)
                    .map(|line| format!("at f{line}"))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            ..TraceInsightErrorEvidence::default()
        };
        let kept = to_silent_failure_error(Some(&error));
        assert_eq!(
            kept.and_then(|kept| kept.stack_trace)
                .map(|trace| trace.split('\n').count()),
            Some(20)
        );
        assert_eq!(to_silent_failure_error(None), None);
    }
}

#[cfg(test)]
#[path = "log_insight_tests.rs"]
mod coverage_tests;
