//! Exception Fingerprinting (`v1`–`v4` + HMAC-Keyed), 8-Candidate Group Lookup
//! & Rekeying, and Log/Span Exception Extraction (`exception.rs`).
//!
//! Mirrors `ExceptionGrouping.ts`, `ExceptionSanitizer.ts`,
//! `KeyedExceptionFingerprint.ts`, and `Telemetry/Utils/Exception.ts`:
//! - Uses linear-time `regex-automata` for all sanitization passes.
//! - Frame normalization: last 3 path segments, `>=6`-char hex build content
//!   hashes stripped, `4+`-digit runs collapsed to `<n>`, recursion dedup, max
//!   50 frames.
//! - `v3` message folding: credit cards, SSNs, North American phone numbers.
//! - `v4` message folding: 15-digit Amex cards, 19-digit cards, E.164
//!   international phone numbers.
//! - HMAC-keyed fingerprints when scrubbing hides preimage outside folded
//!   placeholders (`HMAC-SHA256(secret, "oneuptime-exception-fingerprint:<project_id>")`).
//! - Full 8-candidate lookup `[v1, kv1, v2, kv2, v3, kv3, v4, kv4]` + rekey map.
//! - Log exception extraction: fingerprinted PRE-scrub, stored POST-scrub!

pub(super) use crate::apple_crash_match::{
    AppleCrashSignature, APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE, APPLE_CRASH_REPORTER_ATTRIBUTE,
};
pub(super) use crate::apple_crash_register::{build_signature, RegisteredAppleCrash};
pub(super) use crate::apple_crash_report::{
    get_attributed_apple_thread, is_apple_app_frame, parse_apple_crash_report, AppleCrashFrame,
    AppleCrashReport,
};
pub(super) use crate::apple_symbolication::{symbolicate_stack_trace, AppleSymbolTableSource};
pub(super) use crate::billable::{
    EXCEPTION_SOURCE_ATTRIBUTE, EXCEPTION_SOURCE_LOG, EXCEPTION_SOURCE_SPAN,
};
pub(super) use crate::mobile_app_telemetry::with_app_installation_id;
pub(super) use crate::otlp_codec::{
    format_ch_datetime, format_ch_datetime64, format_retention_date, ExceptionItemV3, LogItemV3,
    SpanItemV3,
};
pub(super) use crate::pipelines::{
    CompiledScrubRule, LogPipeline, LogPipelineService, LogScrubRuleService, ScrubSidecars,
};
pub(super) use crate::sent_values;
pub(super) use crate::stack_trace_parser::{
    clamp_str, detect_mobile_app_fault, looks_like_stack_trace, parse_log_error_header,
    parse_stack_trace_all_languages, serialize_parsed_frames, to_readable_metrickit_stack_trace,
    MobileAppFaultKind, LOG_EVENT_NAME_ATTRIBUTE, MAX_EXTRACTED_MESSAGE_LEN,
    MAX_LOG_BODY_PARSE_LEN, MAX_STORED_STACK_TRACE_LEN, METRICKIT_HANG_DURATION_ATTRIBUTE,
};
pub(super) use crate::swift_demangle::{js_trim, to_apple_symbol_display_name};
pub(super) use chrono::{DateTime, Utc};
pub(super) use regex_automata::meta::Regex;
pub(super) use std::borrow::Cow;
pub(super) use std::collections::{BTreeMap, HashMap};
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use uuid::Uuid;

mod extract;

pub use extract::*;

/// Log attribute set to `"true"` when no explicit severity keyword was parsed
/// from the log body and the severity came only from a stream fallback.
/// Downstream raw-body exception extraction and AI error-log detectors ignore
/// stream-inferred error records so benign `stderr` chatter is never amplified
/// into false exceptions or error-log spikes.
pub const LOG_SEVERITY_INFERRED_ATTRIBUTE: &str = "oneuptime.severity.inferred";

/// Returns `true` when the log record's severity was marked stream-inferred
/// (`oneuptime.severity.inferred == "true"`).
pub fn is_inferred_log_severity(attrs: &BTreeMap<String, String>) -> bool {
    attrs
        .get(LOG_SEVERITY_INFERRED_ATTRIBUTE)
        .is_some_and(|inferred| sent_values::flag(inferred) == Some(true))
}

/// Maximum stack trace length inspected for grouping, in UTF-16 code units as Node counts.
pub const MAX_GROUPING_STACK_TRACE_LEN: usize = 64 * 1024;
/// Maximum message length inspected for grouping, in UTF-16 code units as Node counts.
pub const MAX_GROUPING_MESSAGE_LEN: usize = 64 * 1024;
/// Maximum frames retained in a grouping key.
pub const MAX_GROUPING_FRAMES: usize = 50;
/// Maximum trailing path segments retained in a normalized module path.
pub const GROUPING_MODULE_SEGMENTS: usize = 3;
/// Maximum frame file/function text length, in UTF-16 code units as Node counts.
const MAX_FRAME_TEXT_LEN: usize = 1024;
/// Project key derivation label for HMAC-keyed exception fingerprints.
pub const KEYED_FINGERPRINT_DERIVATION_LABEL: &str = "oneuptime-exception-fingerprint";
/// Version prefix prepended to v1 grouping text when HMAC-keyed.
pub const KEYED_V1_TEXT_PREFIX: &str = "grouping-v1\n";

/// Grouping basis chosen for an exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExceptionGroupingBasis {
    /// Grouped by in-app stack frames.
    InAppFrames,
    /// Grouped by all frames when no in-app frames exist.
    AllFrames,
    /// Grouped by normalized exception message when no parseable frames exist.
    Message,
}

impl ExceptionGroupingBasis {
    /// Wire string written into grouping preimages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InAppFrames => "in-app-frames",
            Self::AllFrames => "all-frames",
            Self::Message => "message",
        }
    }
}

/// Parsed stack frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    /// Source file path / module.
    pub file_name: String,
    /// Function / method name.
    pub function_name: String,
    /// Line number if present.
    pub line_number: Option<u32>,
    /// Column number if present.
    pub column_number: Option<u32>,
    /// Whether this frame belongs to user application code (not third-party/stdlib).
    pub in_app: bool,
}

/// Structured grouping key prior to hashing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExceptionGroupingKey {
    /// Grouping version (`2`, `3`, or `4`).
    pub version: u8,
    /// Grouping basis.
    pub basis: ExceptionGroupingBasis,
    /// Trimmed exception class/type.
    pub exception_type: String,
    /// Frame keys (`"module|fn"`) or single normalized message element.
    pub parts: Vec<String>,
}

/// Input describing an exception's content.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExceptionContent {
    /// Exception class / type name.
    pub exception_type: String,
    /// Exception message.
    pub message: String,
    /// Raw stack trace.
    pub stack_trace: String,
}

/// Full occurrence fingerprint computation result (unkeyed & HMAC-keyed candidates + rekeys).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrenceFingerprints {
    /// Primary fingerprint for newly created groups (keyed v4 if scrub hid preimage, else v4).
    pub primary_fingerprint: String,
    /// Legacy v1 fingerprint (or primary if v1 would leak scrubbed preimage).
    pub fingerprint_v1: String,
    /// Ordered candidate lookup list covering up to all 8 candidates `[v1, kv1, v2, kv2, v3, kv3, v4, kv4]`.
    pub candidates: Vec<String>,
    /// Mapping of unkeyed candidate -> keyed replacement when scrubbing hid preimage.
    pub rekeys: HashMap<String, String>,
    /// Individual computed hashes for diagnostics and testing.
    pub hashes: AllVersionFingerprints,
}

/// All 8 fingerprint hashes (`v1`–`v4` unkeyed + keyed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllVersionFingerprints {
    /// Unkeyed v1 SHA-256.
    pub v1: String,
    /// HMAC-keyed v1.
    pub kv1: String,
    /// Unkeyed v2 SHA-256.
    pub v2: String,
    /// HMAC-keyed v2.
    pub kv2: String,
    /// Unkeyed v3 SHA-256.
    pub v3: String,
    /// HMAC-keyed v3.
    pub kv3: String,
    /// Unkeyed v4 SHA-256.
    pub v4: String,
    /// HMAC-keyed v4.
    pub kv4: String,
}

// ============================================================================
// 1. Linear-Time Sanitizer & Folding (v1/v2, v3, v4)
// ============================================================================

struct SanitizerRegexes {
    uuid: Option<Regex>,
    object_id: Option<Regex>,
    stripe_id: Option<Regex>,
    service_id: Option<Regex>,
    jwt: Option<Regex>,
    base64: Option<Regex>,
    ipv4: Option<Regex>,
    ipv6_full: Option<Regex>,
    ipv6_local: Option<Regex>,
    email: Option<Regex>,
    url_hex_id: Option<Regex>,
    iso_ts: Option<Regex>,
    unix_ts: Option<Regex>,
    date_ymd: Option<Regex>,
    date_mdy: Option<Regex>,
    time_hms: Option<Regex>,
    mem_addr: Option<Regex>,
    session_id: Option<Regex>,
    request_id: Option<Regex>,
    correlation_id: Option<Regex>,
    transaction_id: Option<Regex>,
    hex_id: Option<Regex>,
    single_quoted_id: Option<Regex>,
    double_quoted_id: Option<Regex>,
    port_num: Option<Regex>,
    line_col: Option<Regex>,
    pid: Option<Regex>,
    tid: Option<Regex>,
    numeric_id: Option<Regex>,
    large_num: Option<Regex>,
    // v3
    grouped_card: Option<Regex>,
    ssn: Option<Regex>,
    phone_v3: Option<Regex>,
    // v4
    amex_card: Option<Regex>,
    card_19: Option<Regex>,
    intl_phone: Option<Regex>,
}

fn compile_re(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

fn sanitizer_regexes() -> &'static SanitizerRegexes {
    static RE: OnceLock<SanitizerRegexes> = OnceLock::new();
    RE.get_or_init(|| SanitizerRegexes {
        uuid: compile_re(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}"),
        object_id: compile_re(r"(?i)\b[0-9a-f]{24}\b"),
        stripe_id: compile_re(r"\b(?:sub|cus|pi|ch|pm|card|price|prod|inv|txn|evt|req|acct|payout|ba|btok|src|tok|seti|si|cs|link|file|dp|icr|ii|il|is|isci|mbur|or|po|qt|rcpt|re|refund|sku|tax|txi|tr|us|wh)_[A-Za-z0-9]{10,32}\b"),
        service_id: compile_re(r"\b[a-z]{2,10}_[A-Za-z0-9]{8,}\b"),
        jwt: compile_re(r"\beyJ[A-Za-z0-9_-]*\.eyJ[A-Za-z0-9_-]*\.[A-Za-z0-9_-]+\b"),
        base64: compile_re(r"\b[A-Za-z0-9+/]{40,}={0,2}\b"),
        ipv4: compile_re(r"\b\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3}\b"),
        ipv6_full: compile_re(r"\b(?:[0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}\b"),
        ipv6_local: compile_re(r"::1\b"),
        email: compile_re(r"\b[A-Za-z0-9._%+-]{1,64}@[A-Za-z0-9.-]{1,253}\.[A-Za-z]{2,63}\b"),
        url_hex_id: compile_re(r"(?i)/[0-9a-f]{8,}"),
        iso_ts: compile_re(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?"),
        unix_ts: compile_re(r"\b1[0-9]{9,12}\b"),
        date_ymd: compile_re(r"\b\d{4}[-/]\d{2}[-/]\d{2}\b"),
        date_mdy: compile_re(r"\b\d{2}[-/]\d{2}[-/]\d{4}\b"),
        time_hms: compile_re(r"\b\d{2}:\d{2}(?::\d{2})?\b"),
        mem_addr: compile_re(r"\b0x[0-9a-fA-F]+\b"),
        session_id: compile_re(r#"(?i)\bsession[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#),
        request_id: compile_re(r#"(?i)\brequest[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#),
        correlation_id: compile_re(r#"(?i)\bcorrelation[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#),
        transaction_id: compile_re(r#"(?i)\btransaction[_-]?id[=:\s]*['"]?[A-Za-z0-9_-]+['"]?"#),
        hex_id: compile_re(r"(?i)\b[0-9a-f]{8,}\b"),
        single_quoted_id: compile_re(r"'[A-Za-z0-9_-]{16,}'"),
        double_quoted_id: compile_re(r#""[A-Za-z0-9_-]{16,}""#),
        port_num: compile_re(r":\d{4,5}"),
        line_col: compile_re(r"(?m):\d+:\d+\)?$"),
        pid: compile_re(r"(?i)\bPID[:\s]*\d+\b"),
        tid: compile_re(r"(?i)\bTID[:\s]*\d+\b"),
        numeric_id: compile_re(r#"(?i)\bid[=:\s]*['"]?\d+['"]?"#),
        large_num: compile_re(r"\b\d{7,}\b"),
        grouped_card: compile_re(r"\b(?:\d{4}[-\s]?){3}\d{4}\b"),
        ssn: compile_re(r"\b\d{3}-\d{2}-\d{4}\b"),
        phone_v3: compile_re(r"(?:\+?1[-.\s]?)?(?:\(\d{3}\)[-.\s]?|\d{3}[-.\s]?)\d{3}[-.\s]?\d{4}"),
        amex_card: compile_re(r"\b\d{4}[-\s]?\d{6}[-\s]?\d{5}\b"),
        card_19: compile_re(r"<CARD>[-\s]\d{3}\b"),
        intl_phone: compile_re(
            r"(?:\(\+[1-9]\d{0,2}\)|\+[1-9]\d{0,2})(?:[ \u{00A0}-]?\(\d{1,4}\)\d{0,6}|[ \u{00A0}-](?:\d{1,6}|<PHONE>|<NUMBER>|<HEX_ID>))+",
        ),
    })
}

/// Replaces every match of `re` with `replacement`. A pattern that did not
/// compile (`None`) matches nothing.
fn replace_all(re: &Option<Regex>, input: &str, replacement: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    for m in re.iter().flat_map(|re| re.find_iter(input)) {
        out.push_str(&input[last..m.start()]);
        out.push_str(replacement);
        last = m.end();
    }
    if last == 0 {
        return input.to_string();
    }
    out.push_str(&input[last..]);
    out
}

/// Replaces each match of `re` that `f` gives a replacement for. A pattern
/// that did not compile (`None`) matches nothing.
fn replace_all_with(
    re: &Option<Regex>,
    input: &str,
    f: &dyn Fn(&str, usize, usize) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last = 0usize;
    let mut changed = false;
    for m in re.iter().flat_map(|re| re.find_iter(input)) {
        if let Some(rep) = f(input, m.start(), m.end()) {
            out.push_str(&input[last..m.start()]);
            out.push_str(&rep);
            last = m.end();
            changed = true;
        }
    }
    if !changed {
        return input.to_string();
    }
    out.push_str(&input[last..]);
    out
}

/// Normalizes dynamic values (UUIDs, IDs, JWTs, IPs, emails, timestamps, etc.)
/// into canonical placeholders in linear time (`ExceptionSanitizer.ts`).
pub fn normalize_exception_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let re = sanitizer_regexes();
    let mut s = replace_all(&re.uuid, text, "<UUID>");
    s = replace_all(&re.object_id, &s, "<OBJECT_ID>");
    s = replace_all(&re.stripe_id, &s, "<STRIPE_ID>");
    s = replace_all(&re.service_id, &s, "<SERVICE_ID>");
    s = replace_all(&re.jwt, &s, "<JWT>");
    s = replace_all(&re.base64, &s, "<BASE64>");
    s = replace_all(&re.ipv4, &s, "<IP>");
    s = replace_all(&re.ipv6_full, &s, "<IPV6>");
    s = replace_all(&re.ipv6_local, &s, "<IPV6>");
    s = replace_all(&re.email, &s, "<EMAIL>");
    s = replace_all_with(&re.url_hex_id, &s, &|src, _start, end| {
        let next = src.as_bytes().get(end).copied();
        if matches!(
            next,
            None | Some(b'/' | b'?' | b'#' | b' ' | b'\t' | b'\n' | b'\r' | b'\'' | b'"')
        ) {
            Some("/<ID>".to_string())
        } else {
            None
        }
    });
    s = replace_all(&re.iso_ts, &s, "<TIMESTAMP>");
    s = replace_all(&re.unix_ts, &s, "<TIMESTAMP>");
    s = replace_all(&re.date_ymd, &s, "<DATE>");
    s = replace_all(&re.date_mdy, &s, "<DATE>");
    s = replace_all(&re.time_hms, &s, "<TIME>");
    s = replace_all(&re.mem_addr, &s, "<MEMORY_ADDR>");
    s = replace_all(&re.session_id, &s, "session_id=<SESSION>");
    s = replace_all(&re.request_id, &s, "request_id=<REQUEST>");
    s = replace_all(&re.correlation_id, &s, "correlation_id=<CORRELATION>");
    s = replace_all(&re.transaction_id, &s, "transaction_id=<TRANSACTION>");
    s = replace_all(&re.hex_id, &s, "<HEX_ID>");
    s = replace_all(&re.single_quoted_id, &s, "'<ID>'");
    s = replace_all(&re.double_quoted_id, &s, "\"<ID>\"");
    s = replace_all_with(&re.port_num, &s, &|src, _start, end| {
        let next = src.as_bytes().get(end).copied();
        if matches!(next, None | Some(b'/' | b' ' | b'\t' | b'\n' | b'\r')) {
            Some(":<PORT>".to_string())
        } else {
            None
        }
    });
    s = replace_all(&re.line_col, &s, ":<LINE>:<COL>)");
    s = replace_all(&re.pid, &s, "PID:<PID>");
    s = replace_all(&re.tid, &s, "TID:<TID>");
    s = replace_all(&re.numeric_id, &s, "id=<ID>");
    s = replace_all(&re.large_num, &s, "<NUMBER>");
    s
}

fn is_word_or_plus_or_lparen(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'(')
}

/// Grouping v3 folds: grouped credit cards (`<CARD>`), US SSNs (`<SSN>`),
/// and North American phone numbers (`<PHONE>`).
pub fn fold_separated_numbers_v3(normalized: &str) -> String {
    if normalized.is_empty() {
        return String::new();
    }
    let re = sanitizer_regexes();
    let s = replace_all(&re.grouped_card, normalized, "<CARD>");
    let s = replace_all(&re.ssn, &s, "<SSN>");
    replace_all_with(&re.phone_v3, &s, &|src, start, end| {
        if start > 0 && is_word_or_plus_or_lparen(src.as_bytes()[start - 1]) {
            return None;
        }
        if let Some(&after) = src.as_bytes().get(end) {
            if after.is_ascii_alphanumeric() || after == b'_' {
                return None;
            }
        }
        Some("<PHONE>".to_string())
    })
}

fn count_intl_phone_digits(candidate: &str) -> usize {
    let mut digits = candidate.bytes().filter(u8::is_ascii_digit).count();
    digits += candidate.matches("<PHONE>").count() * 10;
    digits += candidate.matches("<NUMBER>").count() * 7;
    digits += candidate.matches("<HEX_ID>").count() * 8;
    digits
}

/// Grouping v4 folds on top of v3: 15-digit Amex cards (`<CARD>`), 19-digit
/// cards (`<CARD>`), and E.164 international phone numbers (`<PHONE>`).
pub fn fold_separated_numbers_v4(v3_text: &str) -> String {
    if v3_text.is_empty() {
        return String::new();
    }
    let re = sanitizer_regexes();
    let s = replace_all(&re.amex_card, v3_text, "<CARD>");
    let s = replace_all(&re.card_19, &s, "<CARD>");
    replace_all_with(&re.intl_phone, &s, &|src, start, end| {
        if start > 0 {
            let prev = src.as_bytes()[start - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'+' {
                return None;
            }
        }
        if let Some(&after) = src.as_bytes().get(end) {
            if after.is_ascii_alphanumeric() || after == b'_' || after == b'<' {
                return None;
            }
        }
        let cand = &src[start..end];
        let digits = count_intl_phone_digits(cand);
        if (8..=15).contains(&digits) {
            Some("<PHONE>".to_string())
        } else {
            None
        }
    })
}

// ============================================================================
// 2. Stack Trace Parser & Frame Normalization
// ============================================================================

/// Collapses runs of 4 or more ASCII digits into `<n>`.
pub fn collapse_long_digit_runs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = String::new();
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            run.push(ch);
            continue;
        }
        if run.len() >= 4 {
            out.push_str("<n>");
        } else {
            out.push_str(&run);
        }
        run.clear();
        out.push(ch);
    }
    if run.len() >= 4 {
        out.push_str("<n>");
    } else {
        out.push_str(&run);
    }
    out
}

fn is_content_hash(piece: &str) -> bool {
    piece.len() >= 6
        && piece.bytes().all(|b| b.is_ascii_hexdigit())
        && piece.bytes().any(|b| b.is_ascii_digit())
}

/// Normalizes a stack frame's file/module path: strips query/fragment, strips
/// scheme/host, drops `>=6`-char hex build hashes between name and extension,
/// collapses `4+`-digit runs to `<n>`, and keeps at most the last 3 segments.
pub fn normalize_frame_module(file_name: &str) -> String {
    let bounded = truncate_utf16(file_name, MAX_FRAME_TEXT_LEN);
    let mut path = bounded.trim();
    for sep in ['?', '#'] {
        if let Some(idx) = path.find(sep) {
            path = &path[..idx];
        }
    }
    if let Some(scheme_idx) = path.find("://") {
        let after = &path[scheme_idx + 3..];
        path = match after.find('/') {
            Some(slash) => &after[slash..],
            None => after,
        };
    }

    let mut segments: Vec<String> = Vec::new();
    for raw in path.split(['/', '\\']) {
        let seg = raw.trim();
        if seg.is_empty() || seg == "." || seg == ".." {
            continue;
        }
        let pieces: Vec<&str> = seg.split('.').collect();
        let filtered: Vec<&str> = pieces
            .iter()
            .enumerate()
            .filter(|&(i, p)| i == 0 || i + 1 == pieces.len() || !is_content_hash(p))
            .map(|(_, &p)| p)
            .collect();
        segments.push(collapse_long_digit_runs(&filtered.join(".")));
    }

    let start = segments.len().saturating_sub(GROUPING_MODULE_SEGMENTS);
    segments[start..].join("/")
}

/// Normalizes a stack frame's function name.
pub fn normalize_frame_function(function_name: &str) -> String {
    let bounded = truncate_utf16(function_name, MAX_FRAME_TEXT_LEN);
    let mut name = bounded.trim();
    while let Some(rest) = name.strip_prefix("async ") {
        name = rest.trim();
    }
    let collapsed: String = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty()
        || matches!(
            collapsed.as_str(),
            "anonymous" | "<anonymous>" | "Object.<anonymous>"
        )
    {
        return "<anonymous>".to_string();
    }
    collapse_long_digit_runs(&collapsed)
}

/// The first `max_units` UTF-16 code units of `s`, as Node's `slice(0, max_units)`
/// cuts a string. Where the cut halves an astral character, Node keeps its first
/// surrogate alone, which UTF-8 - and so every fingerprint hash - writes as
/// U+FFFD; here that half is U+FFFD. (Node's unkeyed SHA-256 refuses such a
/// text outright, `FingerprintHash.ts`; that refusal is not copied.)
fn truncate_utf16(s: &str, max_units: usize) -> Cow<'_, str> {
    // A string never has more UTF-16 units than UTF-8 bytes.
    if s.len() <= max_units {
        return Cow::Borrowed(s);
    }
    let mut units = 0usize;
    for (idx, ch) in s.char_indices() {
        let next = units + ch.len_utf16();
        if next > max_units {
            return if units < max_units {
                Cow::Owned(format!("{}\u{FFFD}", &s[..idx]))
            } else {
                Cow::Borrowed(&s[..idx])
            };
        }
        units = next;
    }
    Cow::Borrowed(s)
}

/// Parses multi-language stack traces (Apple/iOS, JS/TS/V8, Python, Java, Go, Ruby,
/// C#/.NET, PHP, Firefox/Safari) into structured `StackFrame`s with Node's full
/// 53-pattern library/vendor in-app classification (`StackTraceParser.ts`).
pub fn parse_stack_trace(stack_trace: &str) -> Vec<StackFrame> {
    let bounded = truncate_utf16(stack_trace, MAX_GROUPING_STACK_TRACE_LEN);
    parse_stack_trace_all_languages(&bounded)
}

fn build_frame_parts(frames: &[StackFrame]) -> Vec<String> {
    let mut parts = Vec::new();
    for f in frames {
        let module = normalize_frame_module(&f.file_name);
        let func = normalize_frame_function(&f.function_name);
        if module.is_empty() && func == "<anonymous>" {
            continue;
        }
        let key = format!("{module}|{func}");
        // Deduplicate consecutive identical frames (recursion)
        if parts.last().is_some_and(|prev| prev == &key) {
            continue;
        }
        parts.push(key);
        if parts.len() >= MAX_GROUPING_FRAMES {
            break;
        }
    }
    parts
}

// ============================================================================
// 3. Grouping Keys (v1..v4) & HMAC-Keyed Fingerprints
// ============================================================================

/// An iOS crash or hang, by its crashed thread (Node's `getAppleGroupingParts`, #9922): each
/// frame by its binary and its function - the name a dSYM gave it, the same in every release, or
/// the one the device gave, read the same way, demangled - or, where nothing named it, by its
/// offset into the binary, which holds within one build. The frames of the app's own binaries
/// when it has any, every frame otherwise; a function repeated by recursion counts once. `None`
/// when no frame of the thread says anything.
pub fn apple_grouping_parts(
    report: &AppleCrashReport,
) -> Option<(ExceptionGroupingBasis, Vec<String>)> {
    let thread = get_attributed_apple_thread(report)?;
    let key_of = |frame: &AppleCrashFrame| -> String {
        let binary = truncate_utf16(&frame.binary_name, MAX_FRAME_TEXT_LEN);
        // An empty name is none, as JavaScript's `if (frame.symbol)` reads it.
        if let Some(symbol) = frame.symbol.as_deref().filter(|symbol| !symbol.is_empty()) {
            let shown = to_apple_symbol_display_name(symbol);
            return format!("{binary}|{}", truncate_utf16(&shown, MAX_FRAME_TEXT_LEN));
        }
        match frame.offset {
            Some(offset) => format!("{binary}|+{offset}"),
            None => String::new(),
        }
    };
    let collect = |frames: &mut dyn Iterator<Item = &AppleCrashFrame>| -> Vec<String> {
        let mut parts: Vec<String> = Vec::new();
        for frame in frames {
            let key = key_of(frame);
            if key.is_empty() || parts.last() == Some(&key) {
                continue;
            }
            parts.push(key);
            if parts.len() >= MAX_GROUPING_FRAMES {
                break;
            }
        }
        parts
    };
    let in_app = collect(
        &mut thread
            .frames
            .iter()
            .filter(|frame| is_apple_app_frame(report, frame)),
    );
    if !in_app.is_empty() {
        return Some((ExceptionGroupingBasis::InAppFrames, in_app));
    }
    let all = collect(&mut thread.frames.iter());
    (!all.is_empty()).then_some((ExceptionGroupingBasis::AllFrames, all))
}

/// Builds grouping v2 key (Apple crash report frames or parsed frames -> in-app -> all -> normalized message).
pub fn grouping_key_v2(content: &ExceptionContent) -> ExceptionGroupingKey {
    let exception_type = content.exception_type.trim().to_string();
    if !content.stack_trace.is_empty() {
        let bounded = truncate_utf16(&content.stack_trace, MAX_GROUPING_STACK_TRACE_LEN);
        if let Some((basis, parts)) =
            parse_apple_crash_report(&bounded).and_then(|report| apple_grouping_parts(&report))
        {
            return ExceptionGroupingKey {
                version: 2,
                basis,
                exception_type,
                parts,
            };
        }
    }

    let frames = if content.stack_trace.is_empty() {
        Vec::new()
    } else {
        parse_stack_trace(&content.stack_trace)
    };

    let in_app_frames: Vec<StackFrame> = frames.iter().filter(|f| f.in_app).cloned().collect();
    let in_app_parts = build_frame_parts(&in_app_frames);
    if !in_app_parts.is_empty() {
        return ExceptionGroupingKey {
            version: 2,
            basis: ExceptionGroupingBasis::InAppFrames,
            exception_type,
            parts: in_app_parts,
        };
    }

    let all_parts = build_frame_parts(&frames);
    if !all_parts.is_empty() {
        return ExceptionGroupingKey {
            version: 2,
            basis: ExceptionGroupingBasis::AllFrames,
            exception_type,
            parts: all_parts,
        };
    }

    let msg = normalize_exception_text(&truncate_utf16(&content.message, MAX_GROUPING_MESSAGE_LEN))
        .trim()
        .to_string();
    ExceptionGroupingKey {
        version: 2,
        basis: ExceptionGroupingBasis::Message,
        exception_type,
        parts: vec![msg],
    }
}

/// Derives grouping v3 key from v2 key (folds cards/SSN/phone on Message basis).
pub fn grouping_key_v3(v2: &ExceptionGroupingKey) -> ExceptionGroupingKey {
    if v2.basis != ExceptionGroupingBasis::Message {
        return v2.clone();
    }
    let folded = fold_separated_numbers_v3(v2.parts.first().map(String::as_str).unwrap_or(""));
    ExceptionGroupingKey {
        version: 3,
        basis: v2.basis,
        exception_type: v2.exception_type.clone(),
        parts: vec![folded],
    }
}

/// Derives grouping v4 key from v3 key (folds Amex, 19-digit cards, international phone).
pub fn grouping_key_v4(v3: &ExceptionGroupingKey) -> ExceptionGroupingKey {
    if v3.basis != ExceptionGroupingBasis::Message {
        return v3.clone();
    }
    let folded = fold_separated_numbers_v4(v3.parts.first().map(String::as_str).unwrap_or(""));
    ExceptionGroupingKey {
        version: 4,
        basis: v3.basis,
        exception_type: v3.exception_type.clone(),
        parts: vec![folded],
    }
}

/// Formats grouping preimage text for v2/v3/v4.
pub fn grouping_text(
    project_id: &str,
    primary_entity_id: &str,
    key: &ExceptionGroupingKey,
) -> String {
    let mut lines = Vec::with_capacity(5 + key.parts.len());
    lines.push(format!("grouping-v{}", key.version));
    lines.push(project_id.to_string());
    lines.push(primary_entity_id.to_string());
    lines.push(key.exception_type.clone());
    lines.push(key.basis.as_str().to_string());
    lines.extend(key.parts.iter().cloned());
    lines.join("\n")
}

/// Formats grouping v1 preimage text as Node's `ExceptionUtil.getGroupingTextV1`
/// writes it: the project id, the primary entity id, the normalized message,
/// the normalized stack trace and the type, run together with nothing between
/// them, neither trimmed nor cut - so a group Node made under v1 is found again.
pub fn grouping_text_v1(
    project_id: &str,
    primary_entity_id: &str,
    content: &ExceptionContent,
) -> String {
    format!(
        "{project_id}{primary_entity_id}{}{}{}",
        normalize_exception_text(&content.message),
        normalize_exception_text(&content.stack_trace),
        content.exception_type
    )
}

/// Plain SHA-256 lowercase hex digest (64 chars).
pub fn sha256_hex(text: &str) -> String {
    ou_crypto::sha256_hex(text.as_bytes())
}

/// Derives project-scoped HMAC key:
/// `HMAC-SHA256(secret, "oneuptime-exception-fingerprint:<project_id_lowercase>")`.
pub fn derive_project_fingerprint_key(secret: &str, project_id: &str) -> [u8; 32] {
    let id = project_id.trim().to_lowercase();
    let label = format!("{KEYED_FINGERPRINT_DERIVATION_LABEL}:{id}");
    ou_crypto::hmac_sha256_bytes(secret.as_bytes(), label.as_bytes())
}

/// Computes HMAC-keyed fingerprint for v2/v3/v4 grouping text.
pub fn keyed_fingerprint_of_text(secret: &str, project_id: &str, text: &str) -> String {
    let project_key = derive_project_fingerprint_key(secret, project_id);
    ou_crypto::hmac_sha256_hex(&project_key, text.as_bytes())
}

/// Computes HMAC-keyed fingerprint for v1 grouping text (with `"grouping-v1\n"` prefix).
pub fn keyed_fingerprint_v1(secret: &str, project_id: &str, v1_text: &str) -> String {
    let prefixed = format!("{KEYED_V1_TEXT_PREFIX}{v1_text}");
    keyed_fingerprint_of_text(secret, project_id, &prefixed)
}

const FOLDED_PLACEHOLDERS: &[&str] = &[
    "<UUID>",
    "<OBJECT_ID>",
    "<STRIPE_ID>",
    "<SERVICE_ID>",
    "<JWT>",
    "<BASE64>",
    "<IP>",
    "<IPV6>",
    "<EMAIL>",
    "<ID>",
    "<TIMESTAMP>",
    "<DATE>",
    "<TIME>",
    "<MEMORY_ADDR>",
    "<SESSION>",
    "<REQUEST>",
    "<CORRELATION>",
    "<TRANSACTION>",
    "<HEX_ID>",
    "<PORT>",
    "<LINE>",
    "<COL>",
    "<PID>",
    "<TID>",
    "<NUMBER>",
    "<n>",
    "<CARD>",
    "<SSN>",
    "<PHONE>",
];

/// Returns `true` iff `stored` equals `arrived` everywhere except inside folded
/// placeholders (meaning scrubbing hid NOTHING that the unkeyed hash would expose).
pub fn is_changed_only_where_folded(arrived: &str, stored: &str) -> bool {
    if arrived == stored {
        return true;
    }

    // Split `arrived` into literal pieces separated by folded placeholders.
    let mut literals: Vec<&str> = Vec::new();
    let mut pos = 0usize;
    let mut placeholders = 0usize;
    let mut search_from = 0usize;
    while search_from < arrived.len() {
        let rest = &arrived[search_from..];
        let mut best: Option<(usize, usize)> = None;
        for &ph in FOLDED_PLACEHOLDERS {
            if let Some(rel) = rest.find(ph) {
                let abs = search_from + rel;
                if best.is_none_or(|(b_start, _)| abs < b_start) {
                    best = Some((abs, ph.len()));
                }
            }
        }
        if let Some((start, len)) = best {
            literals.push(&arrived[pos..start]);
            placeholders += 1;
            if placeholders > 256 {
                return false;
            }
            pos = start + len;
            search_from = pos;
        } else {
            break;
        }
    }
    literals.push(&arrived[pos..]);

    if placeholders == 0 {
        return false;
    }

    let first = literals[0];
    let last = literals[literals.len() - 1];
    if !stored.starts_with(first)
        || !stored.ends_with(last)
        || first.len() + last.len() > stored.len()
    {
        return false;
    }

    let mut at = first.len();
    let end = stored.len() - last.len();
    for &piece in &literals[1..literals.len() - 1] {
        if piece.is_empty() {
            continue;
        }
        let Some(rel) = stored[at..end].find(piece) else {
            return false;
        };
        at += rel + piece.len();
    }

    true
}

/// Computes all 8 candidate fingerprints (`[v1, kv1, v2, kv2, v3, kv3, v4, kv4]`),
/// selects the safe primary fingerprint (keyed whenever scrubbing hid preimage),
/// and constructs the `rekeys` map (`unkeyed -> keyed`) for migrating existing
/// groups onto private keyed fingerprints.
pub fn compute_occurrence_fingerprints(
    project_id: &str,
    primary_entity_id: &str,
    arrived: &ExceptionContent,
    stored: Option<&ExceptionContent>,
    encryption_secret: &str,
) -> OccurrenceFingerprints {
    let stored_ref = stored.unwrap_or(arrived);

    let t1_arr = grouping_text_v1(project_id, primary_entity_id, arrived);
    let t1_sto = grouping_text_v1(project_id, primary_entity_id, stored_ref);
    let k2_arr = grouping_key_v2(arrived);
    let k2_sto = grouping_key_v2(stored_ref);
    let k3_arr = grouping_key_v3(&k2_arr);
    let k3_sto = grouping_key_v3(&k2_sto);
    let k4_arr = grouping_key_v4(&k3_arr);
    let k4_sto = grouping_key_v4(&k3_sto);

    let t2_arr = grouping_text(project_id, primary_entity_id, &k2_arr);
    let t2_sto = grouping_text(project_id, primary_entity_id, &k2_sto);
    let t3_arr = grouping_text(project_id, primary_entity_id, &k3_arr);
    let t3_sto = grouping_text(project_id, primary_entity_id, &k3_sto);
    let t4_arr = grouping_text(project_id, primary_entity_id, &k4_arr);
    let t4_sto = grouping_text(project_id, primary_entity_id, &k4_sto);

    let v1 = sha256_hex(&t1_arr);
    let kv1 = keyed_fingerprint_v1(encryption_secret, project_id, &t1_arr);
    let v2 = sha256_hex(&t2_arr);
    let kv2 = keyed_fingerprint_of_text(encryption_secret, project_id, &t2_arr);
    let v3 = sha256_hex(&t3_arr);
    let kv3 = keyed_fingerprint_of_text(encryption_secret, project_id, &t3_arr);
    let v4 = sha256_hex(&t4_arr);
    let kv4 = keyed_fingerprint_of_text(encryption_secret, project_id, &t4_arr);

    let v1_hides = !is_changed_only_where_folded(&t1_arr, &t1_sto);
    let v2_hides = !is_changed_only_where_folded(&t2_arr, &t2_sto);
    let v3_hides = !is_changed_only_where_folded(&t3_arr, &t3_sto);
    let v4_hides = !is_changed_only_where_folded(&t4_arr, &t4_sto);

    let mut rekeys = HashMap::new();
    if v1_hides {
        rekeys.insert(v1.clone(), kv1.clone());
    }
    if v2_hides {
        rekeys.insert(v2.clone(), kv2.clone());
    }
    if v3_hides {
        rekeys.insert(v3.clone(), kv3.clone());
    }
    if v4_hides {
        rekeys.insert(v4.clone(), kv4.clone());
    }

    let mut candidates = Vec::with_capacity(8);
    for c in [&v1, &kv1, &v2, &kv2, &v3, &kv3, &v4, &kv4] {
        if !candidates.contains(c) {
            candidates.push(c.clone());
        }
    }

    let primary_fingerprint = if v4_hides { kv4.clone() } else { v4.clone() };
    let fingerprint_v1 = if v1_hides {
        primary_fingerprint.clone()
    } else {
        v1.clone()
    };

    OccurrenceFingerprints {
        primary_fingerprint,
        fingerprint_v1,
        candidates,
        rekeys,
        hashes: AllVersionFingerprints {
            v1,
            kv1,
            v2,
            kv2,
            v3,
            kv3,
            v4,
            kv4,
        },
    }
}

/// What an exception found in a log is grouped by (Node's `getOccurrenceFingerprints` with
/// `findsGroupsOfStoredText`): what it arrived as, as a span's is - and, since an exception found
/// in a log was grouped by what the scrub rules left of it before #10434, by what they leave now
/// and what they left before #11030 (`earlier`, Node's `storedByEarlierRules`), so an exception
/// made under either is still found. Its candidates are tried in Node's order, the stored text's
/// first, then what it arrived as; returned beside them, those of the stored text alone (Node's
/// `fingerprintsOfStoredText`), whose exception a rule split from the arrived one's (#10618).
pub fn compute_log_occurrence_fingerprints(
    project_id: &str,
    primary_entity_id: &str,
    arrived: &ExceptionContent,
    stored: &ExceptionContent,
    earlier: Option<&ExceptionContent>,
    encryption_secret: &str,
) -> (OccurrenceFingerprints, Vec<String>) {
    let mut fps = compute_occurrence_fingerprints(
        project_id,
        primary_entity_id,
        arrived,
        Some(stored),
        encryption_secret,
    );
    if arrived == stored {
        return (fps, Vec::new());
    }
    let of_arrived = fps.candidates.clone();
    let stored_v1_text = grouping_text_v1(project_id, primary_entity_id, stored);
    let stored_v2_text = grouping_text(project_id, primary_entity_id, &grouping_key_v2(stored));
    let earlier_fingerprints = fingerprints_of_earlier_stored_text(
        project_id,
        primary_entity_id,
        earlier,
        &stored_v1_text,
        &stored_v2_text,
        &mut fps.rekeys,
        encryption_secret,
    );
    // What a log was grouped by before #10434: the text the rules left. One of what it arrived
    // as is tried in its own place.
    let mut of_stored = vec![sha256_hex(&stored_v1_text), sha256_hex(&stored_v2_text)];
    of_stored.extend(
        earlier_fingerprints
            .into_iter()
            .filter(|fingerprint| !of_arrived.contains(fingerprint)),
    );
    let mut stored_only: Vec<String> = Vec::new();
    for fingerprint in &of_stored {
        if !of_arrived.contains(fingerprint) && !stored_only.contains(fingerprint) {
            stored_only.push(fingerprint.clone());
        }
    }
    let mut candidates: Vec<String> = Vec::with_capacity(of_stored.len() + of_arrived.len());
    for fingerprint in of_stored.iter().chain(&of_arrived) {
        if !candidates.contains(fingerprint) {
            candidates.push(fingerprint.clone());
        }
    }
    fps.candidates = candidates;
    (fps, stored_only)
}

/// What a log's exception was found by before #11030 (Node's `fingerprintsOfEarlierStoredText`).
/// #11030 widened what a Phone Number or SSN rule hides, so what the rules leave now need not be
/// what they left then: an occurrence also tries the fingerprints of the text the rules left
/// before (`earlier`), after those of what they leave now. Each hashes what the rules hide now -
/// the number they hide since - unless the two texts differ only where the normalizer folds: an
/// exception found under it is moved to the keyed fingerprint of the same text, as #10619 moves
/// one (`rekeys`, filled here), and that keyed one is tried right after it. None when there is no
/// earlier text, or it is what the rules leave now.
fn fingerprints_of_earlier_stored_text(
    project_id: &str,
    primary_entity_id: &str,
    earlier: Option<&ExceptionContent>,
    stored_v1_text: &str,
    stored_v2_text: &str,
    rekeys: &mut HashMap<String, String>,
    encryption_secret: &str,
) -> Vec<String> {
    let Some(earlier) = earlier else {
        return Vec::new();
    };
    let v1_text = grouping_text_v1(project_id, primary_entity_id, earlier);
    let v2_text = grouping_text(project_id, primary_entity_id, &grouping_key_v2(earlier));
    let mut fingerprints: Vec<String> = Vec::new();
    for (text, stored_text, first_grouping) in [
        (v1_text, stored_v1_text, true),
        (v2_text, stored_v2_text, false),
    ] {
        if text == stored_text {
            continue;
        }
        let fingerprint = sha256_hex(&text);
        if !fingerprints.contains(&fingerprint) {
            fingerprints.push(fingerprint.clone());
        }
        if is_changed_only_where_folded(&text, stored_text) {
            continue;
        }
        let keyed = if first_grouping {
            keyed_fingerprint_v1(encryption_secret, project_id, &text)
        } else {
            keyed_fingerprint_of_text(encryption_secret, project_id, &text)
        };
        if !fingerprints.contains(&keyed) {
            fingerprints.push(keyed.clone());
        }
        rekeys.entry(fingerprint).or_insert(keyed);
    }
    fingerprints
}

/// Resolution result when looking up an occurrence against known exception groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExceptionGroup {
    /// Final fingerprint under which this occurrence should be stored.
    pub fingerprint: String,
    /// If an existing unkeyed group was matched and should be migrated to a private keyed fingerprint,
    /// holds `(old_unkeyed_fingerprint, new_keyed_fingerprint)`.
    pub rekey_migration: Option<(String, String)>,
}

/// Resolves an occurrence against an existing group lookup table (`fingerprint -> exists`),
/// walking the 8 candidates in priority order and signalling rekey migration if an unkeyed
/// pre-scrub group matched.
pub fn resolve_group_fingerprint<F>(
    fps: &OccurrenceFingerprints,
    mut group_exists: F,
) -> ResolvedExceptionGroup
where
    F: FnMut(&str) -> bool,
{
    resolve_group_fingerprint_with(fps, &mut group_exists)
}

fn resolve_group_fingerprint_with(
    fps: &OccurrenceFingerprints,
    group_exists: &mut dyn FnMut(&str) -> bool,
) -> ResolvedExceptionGroup {
    for candidate in &fps.candidates {
        if group_exists(candidate) {
            if let Some(keyed) = fps.rekeys.get(candidate) {
                return ResolvedExceptionGroup {
                    fingerprint: keyed.clone(),
                    rekey_migration: Some((candidate.clone(), keyed.clone())),
                };
            }
            return ResolvedExceptionGroup {
                fingerprint: candidate.clone(),
                rekey_migration: None,
            };
        }
    }
    ResolvedExceptionGroup {
        fingerprint: fps.primary_fingerprint.clone(),
        rekey_migration: None,
    }
}
