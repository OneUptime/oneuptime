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

use crate::apple_crash_match::{
    AppleCrashSignature, APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE, APPLE_CRASH_REPORTER_ATTRIBUTE,
};
use crate::apple_crash_register::{build_signature, RegisteredAppleCrash};
use crate::apple_crash_report::{
    get_attributed_apple_thread, is_apple_app_frame, parse_apple_crash_report, AppleCrashFrame,
    AppleCrashReport,
};
use crate::apple_symbolication::{symbolicate_stack_trace, AppleSymbolTableSource};
use crate::billable::{EXCEPTION_SOURCE_ATTRIBUTE, EXCEPTION_SOURCE_LOG, EXCEPTION_SOURCE_SPAN};
use crate::mobile_app_telemetry::with_app_installation_id;
use crate::otlp_codec::{
    format_ch_datetime, format_ch_datetime64, format_retention_date, ExceptionItemV3, LogItemV3,
    SpanItemV3,
};
use crate::pipelines::{
    CompiledScrubRule, LogPipeline, LogPipelineService, LogScrubRuleService, ScrubSidecars,
};
use crate::stack_trace_parser::{
    clamp_str, detect_mobile_app_fault, looks_like_stack_trace, parse_log_error_header,
    parse_stack_trace_all_languages, serialize_parsed_frames, to_readable_metrickit_stack_trace,
    MobileAppFaultKind, LOG_EVENT_NAME_ATTRIBUTE, MAX_EXTRACTED_MESSAGE_LEN,
    MAX_LOG_BODY_PARSE_LEN, MAX_STORED_STACK_TRACE_LEN, METRICKIT_HANG_DURATION_ATTRIBUTE,
};
use crate::swift_demangle::{js_trim, to_apple_symbol_display_name};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use regex_automata::meta::Regex;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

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
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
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
    hex::encode(Sha256::digest(text.as_bytes()))
}

/// Derives project-scoped HMAC key:
/// `HMAC-SHA256(secret, "oneuptime-exception-fingerprint:<project_id_lowercase>")`.
pub fn derive_project_fingerprint_key(secret: &str, project_id: &str) -> [u8; 32] {
    let id = project_id.trim().to_lowercase();
    let label = format!("{KEYED_FINGERPRINT_DERIVATION_LABEL}:{id}");
    hmac_sha256(secret.as_bytes(), label.as_bytes()).unwrap_or([0u8; 32])
}

/// Computes HMAC-keyed fingerprint for v2/v3/v4 grouping text.
pub fn keyed_fingerprint_of_text(secret: &str, project_id: &str, text: &str) -> String {
    let project_key = derive_project_fingerprint_key(secret, project_id);
    hmac_sha256(&project_key, text.as_bytes())
        .map(hex::encode)
        .unwrap_or_default()
}

/// HMAC-SHA256 of `data` under `key`. HMAC takes a key of any length, so
/// `new_from_slice`'s error - and this `None` - cannot happen.
fn hmac_sha256(key: &[u8], data: &[u8]) -> Option<[u8; 32]> {
    let mut mac = HmacSha256::new_from_slice(key).ok()?;
    mac.update(data);
    Some(mac.finalize().into_bytes().into())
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

// ============================================================================
// 4. Span & Log Exception Extraction (Pre-Scrub Fingerprint, Post-Scrub Storage)
// ============================================================================

/// The attribute an `exception` event declares whose problem it is in (Node's `error.class`,
/// `Types/Telemetry/ErrorClass.ts`).
pub const ERROR_CLASS_ATTRIBUTE: &str = "error.class";

/// The classes of failure that file no Issue (Node's `NON_ACTIONABLE_ERROR_CLASSES`): the
/// expected consequence of invalid input, and an intentional check doing its job, such as a
/// credential correctly refused. Every other value - `code-fault`, `infrastructure`, `unknown`,
/// one this does not know - and none at all stays an Issue, so an emitter cannot silence itself
/// by accident.
pub const NON_ACTIONABLE_ERROR_CLASSES: [&str; 2] = ["user-error", "expected-denial"];

/// Whether a declared `error.class` says the exception is no defect (Node's
/// `isNonActionableErrorClass`): only a string naming one of [`NON_ACTIONABLE_ERROR_CLASSES`].
pub fn is_non_actionable_error_class(value: Option<&str>) -> bool {
    value.is_some_and(|class| NON_ACTIONABLE_ERROR_CLASSES.contains(&class))
}

/// Whether a span event, as a span row keeps it (`name`, `attributes`), is an `exception` its
/// span files an Issue for: one whose emitter declared it no defect is not (Node's
/// `getSpanEvents`). The span's `hasException` reads the same.
pub fn is_reported_exception_event(event: &serde_json::Value) -> bool {
    event.get("name").and_then(serde_json::Value::as_str) == Some("exception")
        && !is_non_actionable_error_class(
            event
                .get("attributes")
                .and_then(|attributes| attributes.get(ERROR_CLASS_ATTRIBUTE))
                .and_then(serde_json::Value::as_str),
        )
}

/// The keys of an `exception` event that become its occurrence's own columns, the only ones its
/// attributes leave out (Node's `PROMOTED_EXCEPTION_ATTRIBUTE_KEYS`): anything else the emitter
/// attached - notably `exception.code`, an HTTP status or a SQLSTATE - is kept.
pub const PROMOTED_EXCEPTION_ATTRIBUTE_KEYS: [&str; 4] = [
    "exception.message",
    "exception.stacktrace",
    "exception.type",
    "exception.escaped",
];

/// How deep a map in an event's attribute is flattened under its key, as a span's own attributes
/// are; one nested deeper is kept as its JSON text.
const MAX_EVENT_ATTRIBUTE_DEPTH: usize = 8;

/// An event's attributes with each map flattened under its key (`db` holding `system` is
/// `db.system`), as Node's `TelemetryUtil.getAttributes` read an event's attributes: a key the
/// record leaves empty is no key.
fn flatten_event_attributes(
    attributes: Option<&serde_json::Map<String, serde_json::Value>>,
) -> BTreeMap<String, &serde_json::Value> {
    fn insert<'a>(
        flat: &mut BTreeMap<String, &'a serde_json::Value>,
        key: String,
        value: &'a serde_json::Value,
        depth: usize,
    ) {
        match value {
            serde_json::Value::Object(entries) if depth < MAX_EVENT_ATTRIBUTE_DEPTH => {
                for (child, child_value) in entries {
                    if !child.is_empty() {
                        insert(flat, format!("{key}.{child}"), child_value, depth + 1);
                    }
                }
            }
            _ => {
                flat.insert(key, value);
            }
        }
    }
    let mut flat = BTreeMap::new();
    for (key, value) in attributes.into_iter().flatten() {
        if !key.is_empty() {
            insert(&mut flat, key.clone(), value, 0);
        }
    }
    flat
}

/// A number as a stored attribute writes it: an integer's digits, a double as its shortest text.
fn json_number_text(number: &serde_json::Number) -> String {
    if let Some(int) = number.as_i64() {
        int.to_string()
    } else if let Some(uint) = number.as_u64() {
        uint.to_string()
    } else {
        number
            .as_f64()
            .map_or_else(|| number.to_string(), |double| double.to_string())
    }
}

/// An event attribute's value as a `Map(String, String)` keeps it, as a span's own attributes
/// are written (`AnyValue::to_attr_string`): a list as its JSON text, nothing as `""`.
fn event_attribute_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Bool(flag) => flag.to_string(),
        serde_json::Value::Number(number) => json_number_text(number),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => value.to_string(),
    }
}

/// The attributes an exception found in a span keeps (Node's `exceptionAttributes` and
/// `collectSpanExceptions`): its `exception` event's own, as the rules left them, less the keys
/// promoted to their own columns ([`PROMOTED_EXCEPTION_ATTRIBUTE_KEYS`]); the install the span's
/// resource names (#9716), which an event never holds, so a mobile app's crash-free installs
/// count the installs of its crashes as they count their sessions; and where it was found, a
/// span, billed with Traces (#6590), written over whatever the event put under the key, so only
/// the logs ingest can mark an occurrence as found in a log. None of the span's own: the span
/// keeps them.
fn span_exception_attributes(
    event: &BTreeMap<String, &serde_json::Value>,
    span: &SpanItemV3,
) -> BTreeMap<String, String> {
    let mut attributes: BTreeMap<String, String> = event
        .iter()
        .filter(|(key, _)| !PROMOTED_EXCEPTION_ATTRIBUTE_KEYS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), event_attribute_text(value)))
        .collect();
    with_app_installation_id(&mut attributes, &span.attributes);
    attributes.insert(
        EXCEPTION_SOURCE_ATTRIBUTE.to_string(),
        EXCEPTION_SOURCE_SPAN.to_string(),
    );
    attributes
}

/// The user an exception found in a span happened to (Node's `readExceptionUserId([event,
/// span])`): named on its event first, then on its span, then on their resources. An event's
/// value names a user as Node's `toExceptionUserId` reads one - a string, or a number as its
/// digits; a flag, a list or a map names nobody.
fn span_exception_user_id(
    event: &BTreeMap<String, &serde_json::Value>,
    span: &SpanItemV3,
) -> String {
    let mut named = BTreeMap::new();
    for prefix in ["", "resource."] {
        for key in EXCEPTION_USER_ID_ATTRIBUTE_KEYS {
            let key = format!("{prefix}{key}");
            let text = match event.get(&key) {
                Some(serde_json::Value::String(text)) => text.clone(),
                Some(serde_json::Value::Number(number)) => json_number_text(number),
                _ => continue,
            };
            named.insert(key, text);
        }
    }
    read_exception_user_id(&[&named, &span.attributes])
}

/// Extracts `ExceptionItemV3` rows together with their [`OccurrenceFingerprints`]
/// from span `"exception"` events (ignoring `"fault"` events, and an `exception` its emitter
/// declared no defect, [`is_reported_exception_event`]).
/// `pre_scrub_events` provides the pre-scrub exception text for fingerprinting while
/// `span.events` provides the post-scrub text for storage, and populates `parsedFrames`
/// using the full 9-language [`parse_stack_trace`] parser.
pub fn extract_exceptions_with_fingerprints_from_span(
    span: &SpanItemV3,
    pre_scrub_events: Option<&[serde_json::Value]>,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Vec<(ExceptionItemV3, OccurrenceFingerprints)> {
    let mut out = Vec::new();
    for (idx, ev) in span.events.iter().enumerate() {
        let Some(obj) = ev.as_object() else { continue };
        let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name != "exception" {
            continue;
        }
        // An emitter can declare that this exception is no defect - invalid input it rejected,
        // a credential it correctly refused - and it files no Issue. Read as the event arrived,
        // before any rule, as the span's `hasException` is.
        let arrived_event = pre_scrub_events.and_then(|evs| evs.get(idx)).unwrap_or(ev);
        if !is_reported_exception_event(arrived_event) {
            continue;
        }
        let stored_attrs = obj.get("attributes").and_then(|v| v.as_object());
        let stored_content = ExceptionContent {
            exception_type: json_obj_str(stored_attrs, "exception.type"),
            message: json_obj_str(stored_attrs, "exception.message"),
            stack_trace: json_obj_str(stored_attrs, "exception.stacktrace"),
        };

        let arrived_content = pre_scrub_events
            .and_then(|evs| evs.get(idx))
            .and_then(|v| v.as_object())
            .and_then(|o| o.get("attributes"))
            .and_then(|v| v.as_object())
            .map(|a| ExceptionContent {
                exception_type: json_obj_str(Some(a), "exception.type"),
                message: json_obj_str(Some(a), "exception.message"),
                stack_trace: json_obj_str(Some(a), "exception.stacktrace"),
            })
            .unwrap_or_else(|| stored_content.clone());

        let fps = compute_occurrence_fingerprints(
            &span.project_id,
            &span.primary_entity_id,
            &arrived_content,
            Some(&stored_content),
            encryption_secret,
        );

        let parsed = if stored_content.stack_trace.is_empty() {
            Vec::new()
        } else {
            parse_stack_trace(&stored_content.stack_trace)
        };
        let parsed_frames = Some(serialize_parsed_frames(&parsed));

        let ev_nano = obj
            .get("timeUnixNano")
            .and_then(|v| v.as_u64())
            .unwrap_or(span.start_time_unix_nano);
        let escaped = stored_attrs
            .and_then(|a| a.get("exception.escaped"))
            .and_then(|v| {
                v.as_bool()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<bool>().ok()))
            });

        let event_attributes = flatten_event_attributes(stored_attrs);
        let attributes = span_exception_attributes(&event_attributes, span);
        let attribute_keys: Vec<String> = attributes.keys().cloned().collect();

        let row = ExceptionItemV3 {
            id: Uuid::now_v7().to_string(),
            created_at: format_ch_datetime(now),
            project_id: span.project_id.clone(),
            primary_entity_id: span.primary_entity_id.clone(),
            primary_entity_type: span.primary_entity_type.clone(),
            time: format_ch_datetime64(ev_nano, now),
            time_unix_nano: ev_nano,
            exception_type: non_empty_opt(&stored_content.exception_type),
            stack_trace: non_empty_opt(&stored_content.stack_trace),
            message: non_empty_opt(&stored_content.message),
            span_status_code: span.status_code,
            escaped,
            trace_id: Some(span.trace_id.clone()),
            span_id: Some(span.span_id.clone()),
            session_id: span.session_id.clone(),
            user_id: span_exception_user_id(&event_attributes, span),
            duplicate_of: String::new(),
            fingerprint: fps.primary_fingerprint.clone(),
            span_name: span.name.clone(),
            // The span's resource's, as Node read them: never a version or an environment the
            // span sets on itself.
            release: read_resource_release(&span.attributes),
            environment: read_deployment_environment(&span.attributes, "resource."),
            parsed_frames,
            attributes,
            attribute_keys,
            entity_keys: span.entity_keys.clone(),
            scalar_entity_keys: span.scalar_entity_keys.clone(),
            retention_date: format_retention_date(now, retention_days),
        };
        out.push((row, fps));
    }
    out
}

/// Extracts `ExceptionItemV3` rows from span `"exception"` events (ignoring `"fault"` events).
/// `pre_scrub_events` provides the pre-scrub exception text for fingerprinting while
/// `span.events` provides the post-scrub text for storage.
pub fn extract_exceptions_from_span(
    span: &SpanItemV3,
    pre_scrub_events: Option<&[serde_json::Value]>,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Vec<ExceptionItemV3> {
    extract_exceptions_with_fingerprints_from_span(
        span,
        pre_scrub_events,
        encryption_secret,
        now,
        retention_days,
    )
    .into_iter()
    .map(|(row, _)| row)
    .collect()
}

#[derive(Debug, Clone)]
struct ExtractedLogContent {
    content: ExceptionContent,
    parsed_frames: String,
    escaped: Option<bool>,
}

fn parse_nullable_bool(val: Option<&String>) -> Option<bool> {
    let s = val?.trim();
    if s.eq_ignore_ascii_case("true") {
        Some(true)
    } else if s.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn extract_from_raw_body(body: &str) -> Option<(ExceptionContent, String)> {
    let sliced = clamp_str(body, MAX_LOG_BODY_PARSE_LEN);
    if !looks_like_stack_trace(&sliced) {
        return None;
    }
    let frames = parse_stack_trace_all_languages(&sliced);
    if frames.is_empty() {
        return None;
    }
    let (exception_type, message) = parse_log_error_header(&sliced);
    let content = ExceptionContent {
        exception_type,
        message: clamp_str(&message, MAX_EXTRACTED_MESSAGE_LEN),
        stack_trace: clamp_str(&sliced, MAX_STORED_STACK_TRACE_LEN),
    };
    let parsed_frames = serialize_parsed_frames(&frames);
    Some((content, parsed_frames))
}

/// The exception a log record holds, read with the severity the record arrived with (Node passes
/// `data.severityNumber`, before the pipelines, for every reading of a record).
fn extract_log_content(log: &LogItemV3, severity_number: i32) -> Option<ExtractedLogContent> {
    let fault = detect_mobile_app_fault(&log.attributes);

    // Path A: Explicit `exception.*` attributes (always runs regardless of severity or trace/span).
    let raw_type = attr_str(&log.attributes, "exception.type");
    let raw_msg = attr_str(&log.attributes, "exception.message");
    let raw_stack = attr_str(&log.attributes, "exception.stacktrace");
    if !raw_type.is_empty() || !raw_msg.is_empty() || !raw_stack.is_empty() {
        let exception_type = if raw_type.is_empty() {
            fault
                .and_then(|f| f.kind.default_exception_type())
                .unwrap_or("")
                .to_string()
        } else {
            raw_type
        };
        let message = if raw_msg.is_empty() {
            if let Some(default_msg) = fault.and_then(|f| f.kind.default_message()) {
                default_msg.to_string()
            } else {
                log.body.clone().unwrap_or_default()
            }
        } else {
            raw_msg
        };
        let stack_trace = if let Some(f) = fault {
            if f.is_metrickit && !raw_stack.is_empty() {
                to_readable_metrickit_stack_trace(&raw_stack, f.kind).unwrap_or(raw_stack)
            } else {
                raw_stack
            }
        } else {
            raw_stack
        };
        let clamped_stack = clamp_str(&stack_trace, MAX_STORED_STACK_TRACE_LEN);
        let frames = if clamped_stack.is_empty() {
            Vec::new()
        } else {
            parse_stack_trace(&clamped_stack)
        };
        let escaped = parse_nullable_bool(log.attributes.get("exception.escaped"))
            .or_else(|| fault.map(|_| true));
        return Some(ExtractedLogContent {
            content: ExceptionContent {
                exception_type,
                message: clamp_str(&message, MAX_EXTRACTED_MESSAGE_LEN),
                stack_trace: clamped_stack,
            },
            parsed_frames: serialize_parsed_frames(&frames),
            escaped,
        });
    }

    let body = log.body.as_deref().unwrap_or("");

    // Mobile Fault Body Fallback (runs at any severity and even when inside a span).
    if let Some(f) = fault {
        let from_body = extract_from_raw_body(body);
        match f.kind {
            MobileAppFaultKind::Anr | MobileAppFaultKind::Hang => {
                let (stack_trace, parsed_frames) = match from_body {
                    Some((c, pf)) => (c.stack_trace, pf),
                    None => (String::new(), "[]".to_string()),
                };
                return Some(ExtractedLogContent {
                    content: ExceptionContent {
                        exception_type: f.kind.default_exception_type().unwrap_or("").to_string(),
                        message: f.kind.default_message().unwrap_or("").to_string(),
                        stack_trace,
                    },
                    parsed_frames,
                    escaped: Some(true),
                });
            }
            MobileAppFaultKind::Crash => {
                if let Some((content, parsed_frames)) = from_body {
                    return Some(ExtractedLogContent {
                        content,
                        parsed_frames,
                        escaped: Some(true),
                    });
                }
                return None;
            }
        }
    }

    // Path B: Raw ERROR/FATAL log body stack-trace extraction (outside spans only).
    // Stream-inferred error severity (`oneuptime.severity.inferred = true`) is skipped
    // so unclassified stderr fallback chatter never creates false exception groups.
    let is_error_or_fatal = (17..=24).contains(&severity_number);
    if !is_error_or_fatal || is_inferred_log_severity(&log.attributes) {
        return None;
    }
    let has_trace_and_span = log.trace_id.as_deref().is_some_and(|s| !s.is_empty())
        && log.span_id.as_deref().is_some_and(|s| !s.is_empty());
    if has_trace_and_span {
        return None;
    }
    let (content, parsed_frames) = extract_from_raw_body(body)?;
    Some(ExtractedLogContent {
        content,
        parsed_frames,
        escaped: None,
    })
}

/// What a log record's exception said: as it arrived, before the scrub rules (what it is
/// grouped by), and as the rules left it (what is stored), with whether the record is a mobile
/// app's crash, ANR or hang. [`extract_log_exception_contents`] reads it, an iOS app's stacks
/// may then be named by their dSYMs ([`symbolicate_log_exception`]), and
/// [`finish_log_exception`] makes the occurrence.
#[derive(Debug, Clone)]
pub struct LogExceptionContents {
    arrived: ExtractedLogContent,
    stored: ExtractedLogContent,
    /// Whether the record is a mobile app's fault (Node's `getMobileAppFaultKind` of the
    /// record's attributes as the rules and pipelines left them).
    pub is_mobile_app_fault: bool,
    /// The record's severity before the pipelines, as its occurrence keeps it (Node's
    /// `severityText` handed to `collectExceptionFromLog`).
    severity_text: String,
    /// What the scrub rules left of its exception before #11030, when that differs from what
    /// they leave now (Node's `storedByEarlierRules`).
    stored_by_earlier_rules: Option<ExceptionContent>,
}

/// A log record as the ingest read it for the exception it may hold (Node's
/// `collectExceptionFromLog`): as it arrived, before the scrub rules; as the rules left it,
/// before the pipelines; and as stored, after both.
#[derive(Debug, Clone, Copy)]
pub struct LogRecordReadings<'a> {
    /// The record as it arrived, before the scrub rules.
    pub arrived: &'a LogItemV3,
    /// Whether the scrub rules changed it: its body, or any of its attributes ([`scrub_changed_record`]).
    pub scrub_changed: bool,
    /// The record as stored, after the rules and the pipelines.
    pub stored: &'a LogItemV3,
    /// The project's log pipelines, which can name an exception's parts from other attributes.
    pub pipelines: &'a [LogPipeline],
    /// The project's scrub rules as they read before #11030, when they hold a Phone Number or SSN
    /// rule ([`crate::pipelines::with_own_phone_and_ssn_patterns`]).
    pub earlier_rules: Option<&'a [CompiledScrubRule]>,
    /// The installation's secret, which a Hash rule's tokens are keyed with.
    pub encryption_secret: &'a str,
    /// When the record is read.
    pub now: DateTime<Utc>,
}

/// Whether the scrub rules changed a record: its body, or any of its attributes (Node's
/// `scrubChangedRecord`), `scrubbed` read before the pipelines.
pub fn scrub_changed_record(arrived: &LogItemV3, scrubbed: &LogItemV3) -> bool {
    arrived.body != scrubbed.body || arrived.attributes != scrubbed.attributes
}

/// The exception as the rules left it before #11030 (Node's `storedByEarlierRules`): since
/// #11030 a Phone Number or SSN rule hides what Data Security finds - an international number, a
/// Social Security number set apart by dots, one in another script's digits - beside its own
/// pattern's matches. Before #10434 an exception found in a log was grouped by what the rules
/// left of it, and it is still found by that: read here as the rules left it then, from the
/// record as it arrived, through the same pipelines and the same way. Counted nowhere: only
/// read. `None` when the project has no Phone Number or SSN rule, or the rules leave the
/// exception as they do now (`stored`).
fn stored_by_earlier_rules(
    readings: &LogRecordReadings<'_>,
    severity_number: i32,
    stored: &ExceptionContent,
) -> Option<ExceptionContent> {
    let earlier_rules = readings.earlier_rules?;
    // Its own copy, and no counts of what the rules hid.
    let mut row = readings.arrived.clone();
    let mut uncounted = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(
        &mut row,
        earlier_rules,
        readings.encryption_secret,
        readings.now,
        &mut uncounted,
    );
    if !readings.pipelines.is_empty() {
        LogPipelineService::process_log(&mut row, readings.pipelines);
    }
    let earlier = extract_log_content(&row, severity_number)?.content;
    (earlier != *stored).then_some(earlier)
}

/// Reads the exception a log record holds, as Node's `collectExceptionFromLog` reads it: what is
/// stored, from the record as stored (none found, none is made); and, for a record the scrub
/// rules changed, what it arrived as - the record before the rules, through the same pipelines,
/// read the same way, so it is what would be stored had no rule hidden anything (what it is
/// grouped by, #10434) - and what the rules left of it before #11030 (not for a mobile app's
/// fault, whose frames are named by its dSYMs). Every reading takes the severity the record
/// arrived with. Across all three Node paths:
/// 1. Explicit `exception.*` attributes (with ANR/Hang defaults and MetricKit JSON tree formatting)
/// 2. Mobile crash / ANR / Hang body fallback
/// 3. ERROR/FATAL raw log body stack trace (first 16 KiB, outside spans only)
pub fn read_log_exception_contents(
    readings: &LogRecordReadings<'_>,
) -> Option<LogExceptionContents> {
    let severity_number = readings.arrived.severity_number;
    let stored = extract_log_content(readings.stored, severity_number)?;
    let is_mobile_app_fault = detect_mobile_app_fault(&readings.stored.attributes).is_some();
    let mut arrived = stored.clone();
    let mut earlier = None;
    if readings.scrub_changed {
        if !is_mobile_app_fault {
            earlier = stored_by_earlier_rules(readings, severity_number, &stored.content);
        }
        let mut arrived_row = readings.arrived.clone();
        if !readings.pipelines.is_empty() {
            LogPipelineService::process_log(&mut arrived_row, readings.pipelines);
        }
        if let Some(found) = extract_log_content(&arrived_row, severity_number) {
            arrived = found;
        }
    }
    Some(LogExceptionContents {
        arrived,
        stored,
        is_mobile_app_fault,
        severity_text: readings.arrived.severity_text.clone(),
        stored_by_earlier_rules: earlier,
    })
}

/// Reads the exception a log record holds ([`read_log_exception_contents`]) from the record as
/// it arrived and as it is stored, for a reader with no pipelines between the two.
pub fn extract_log_exception_contents(
    pre_scrub_log: &LogItemV3,
    post_scrub_log: &LogItemV3,
) -> Option<LogExceptionContents> {
    read_log_exception_contents(&LogRecordReadings {
        arrived: pre_scrub_log,
        scrub_changed: scrub_changed_record(pre_scrub_log, post_scrub_log),
        stored: post_scrub_log,
        pipelines: &[],
        earlier_rules: None,
        encryption_secret: "",
        now: Utc::now(),
    })
}

/// An extracted exception with another stack trace - an iOS crash's, symbolicated from its
/// dSYMs - clamped as every stored stack trace is, and its frames parsed again from it (Node's
/// `LogExceptionExtractor.withStackTrace`).
fn with_stack_trace(extracted: &ExtractedLogContent, stack_trace: &str) -> ExtractedLogContent {
    let clamped = clamp_str(stack_trace, MAX_STORED_STACK_TRACE_LEN);
    let frames = parse_stack_trace(&clamped);
    ExtractedLogContent {
        content: ExceptionContent {
            stack_trace: clamped,
            ..extracted.content.clone()
        },
        parsed_frames: serialize_parsed_frames(&frames),
        escaped: extracted.escaped,
    }
}

/// An iOS app's crash or hang with its stack trace named by its dSYMs; as it was when none
/// resolves it (Node's `OtelLogsIngestService.symbolicated`).
async fn symbolicated(
    source: &Arc<dyn AppleSymbolTableSource>,
    project_id: &str,
    exception: ExtractedLogContent,
) -> ExtractedLogContent {
    if exception.content.stack_trace.is_empty() {
        return exception;
    }
    match symbolicate_stack_trace(
        Arc::clone(source),
        project_id,
        &exception.content.stack_trace,
    )
    .await
    {
        Some(symbolicated) => with_stack_trace(&exception, &symbolicated),
        None => exception,
    }
}

/// An iOS app's crash or hang (#9922): each frame whose binary has an uploaded dSYM named by its
/// function before it is grouped, so it reads "CartViewController.checkout()" and groups by
/// function across releases. A stack no dSYM resolves is kept as it was sent. The stack it
/// arrived with is named too, once more only when a rule changed it. Anything but a mobile app's
/// fault is left as it is.
pub async fn symbolicate_log_exception(
    contents: LogExceptionContents,
    source: Arc<dyn AppleSymbolTableSource>,
    project_id: &str,
) -> LogExceptionContents {
    if !contents.is_mobile_app_fault {
        return contents;
    }
    let LogExceptionContents {
        arrived,
        stored: found,
        is_mobile_app_fault,
        severity_text,
        stored_by_earlier_rules,
    } = contents;
    let stored = symbolicated(&source, project_id, found.clone()).await;
    let arrived = if arrived.content.stack_trace == found.content.stack_trace {
        ExtractedLogContent {
            content: ExceptionContent {
                stack_trace: stored.content.stack_trace.clone(),
                ..arrived.content
            },
            parsed_frames: stored.parsed_frames.clone(),
            escaped: arrived.escaped,
        }
    } else {
        symbolicated(&source, project_id, arrived).await
    };
    LogExceptionContents {
        arrived,
        stored,
        is_mobile_app_fault,
        severity_text,
        stored_by_earlier_rules,
    }
}

/// Extracts an `ExceptionItemV3`, its [`OccurrenceFingerprints`], and any stored-only
/// fingerprints (used for `splitFromTelemetryExceptionId` detection when scrubbing
/// changed log content) from a log record across all three Node paths:
/// 1. Explicit `exception.*` attributes (with ANR/Hang defaults and MetricKit JSON tree formatting)
/// 2. Mobile crash / ANR / Hang body fallback
/// 3. ERROR/FATAL raw log body stack trace (first 16 KiB, outside spans only)
///
/// **Fingerprinted PRE-scrub, stored POST-scrub.** An iOS app's stacks are left as they were
/// sent: [`extract_log_exception_contents`], [`symbolicate_log_exception`] and
/// [`finish_log_exception`] name them by their dSYMs first.
pub fn extract_exception_from_log_with_stored(
    pre_scrub_log: &LogItemV3,
    post_scrub_log: &LogItemV3,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Option<(ExceptionItemV3, OccurrenceFingerprints, Vec<String>)> {
    let contents = extract_log_exception_contents(pre_scrub_log, post_scrub_log)?;
    Some(finish_log_exception(
        contents,
        post_scrub_log,
        encryption_secret,
        now,
        retention_days,
    ))
}

/// The occurrence a log record's exception makes: grouped by what it said as it arrived, stored
/// as the rules left it, with its [`OccurrenceFingerprints`] and the fingerprints of its stored
/// text alone.
pub fn finish_log_exception(
    contents: LogExceptionContents,
    post_scrub_log: &LogItemV3,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> (ExceptionItemV3, OccurrenceFingerprints, Vec<String>) {
    let LogExceptionContents {
        arrived,
        stored,
        severity_text,
        stored_by_earlier_rules,
        ..
    } = contents;
    let arrived = arrived.content;
    let stored_content = stored.content;
    let parsed_frames = stored.parsed_frames;
    let escaped = stored.escaped;

    // Grouped by the exception as it arrived, stored as the rules left it; found by what the
    // rules left of it now and before #11030 too, as an exception found in a log was grouped
    // before #10434 (Node's `getOccurrenceFingerprints`, `findsGroupsOfStoredText`).
    let (fps, stored_only) = compute_log_occurrence_fingerprints(
        &post_scrub_log.project_id,
        &post_scrub_log.primary_entity_id,
        &arrived,
        &stored_content,
        stored_by_earlier_rules.as_ref(),
        encryption_secret,
    );

    let attributes = log_exception_attributes(post_scrub_log, &severity_text, &stored_content);
    let attribute_keys: Vec<String> = attributes.keys().cloned().collect();

    let row = ExceptionItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: format_ch_datetime(now),
        project_id: post_scrub_log.project_id.clone(),
        primary_entity_id: post_scrub_log.primary_entity_id.clone(),
        primary_entity_type: post_scrub_log.primary_entity_type.clone(),
        time: post_scrub_log.time.clone(),
        time_unix_nano: post_scrub_log.time_unix_nano,
        exception_type: non_empty_opt(&stored_content.exception_type),
        stack_trace: non_empty_opt(&stored_content.stack_trace),
        message: non_empty_opt(&stored_content.message),
        span_status_code: None,
        escaped,
        trace_id: post_scrub_log.trace_id.clone(),
        span_id: post_scrub_log.span_id.clone(),
        session_id: post_scrub_log.session_id.clone(),
        // The user the record names, read here because the row's attributes keep none of the
        // record's.
        user_id: read_exception_user_id(&[&post_scrub_log.attributes]),
        duplicate_of: String::new(),
        fingerprint: fps.primary_fingerprint.clone(),
        span_name: None,
        release: read_resource_release(&post_scrub_log.attributes),
        environment: read_deployment_environment(&post_scrub_log.attributes, "resource."),
        parsed_frames: Some(parsed_frames),
        attributes,
        attribute_keys,
        entity_keys: post_scrub_log.entity_keys.clone(),
        scalar_entity_keys: post_scrub_log.scalar_entity_keys.clone(),
        retention_date: format_retention_date(now, retention_days),
    };

    (row, fps, stored_only)
}

/// The attribute an exception found in a log keeps its record's severity in.
pub const LOG_SEVERITY_TEXT_ATTRIBUTE: &str = "log.severityText";

/// The attributes an exception found in a log record keeps (Node's `exceptionAttributes` and
/// `rowAttributes`, `OtelLogsIngestService.collectExceptionFromLog`). None of the record's own -
/// the record keeps them - but:
/// - where it was found: a log, billed with Logs beside the record (#6590);
/// - the record's severity;
/// - for a mobile app's crash, ANR or hang, the event it was reported as (`app.crash`,
///   `device.anr`, `metrickit.diagnostic.hang`), so an occurrence says which it was - a crash's
///   own exception type does not - and for an iOS hang how long it lasted, which its message,
///   the same for every hang so that they group, leaves out;
/// - for an iOS crash, which of KSCrash and MetricKit reported it (#9923);
/// - and the install it happened on, from the record's resource (#9716), so a mobile app's
///   crash-free installs count the installs of its crashes as they count their sessions.
///
/// `log` is the record as the rules and pipelines left it, `severity_text` its severity before
/// the pipelines, and `stored` its exception as stored.
fn log_exception_attributes(
    log: &LogItemV3,
    severity_text: &str,
    stored: &ExceptionContent,
) -> BTreeMap<String, String> {
    let mut attributes = BTreeMap::from([
        (
            EXCEPTION_SOURCE_ATTRIBUTE.to_string(),
            EXCEPTION_SOURCE_LOG.to_string(),
        ),
        (
            LOG_SEVERITY_TEXT_ATTRIBUTE.to_string(),
            severity_text.to_string(),
        ),
    ]);
    if let Some(fault) = detect_mobile_app_fault(&log.attributes) {
        attributes.insert(
            LOG_EVENT_NAME_ATTRIBUTE.to_string(),
            fault.event_name.to_string(),
        );
        if fault.kind == MobileAppFaultKind::Hang {
            if let Some(duration) = log.attributes.get(METRICKIT_HANG_DURATION_ATTRIBUTE) {
                attributes.insert(
                    METRICKIT_HANG_DURATION_ATTRIBUTE.to_string(),
                    duration.clone(),
                );
            }
        }
        if let Some(signature) = log_crash_signature(log, stored) {
            attributes.insert(
                APPLE_CRASH_REPORTER_ATTRIBUTE.to_string(),
                signature.reporter.as_str().to_string(),
            );
        }
    }
    with_app_installation_id(&mut attributes, &log.attributes);
    attributes
}

/// An iOS crash's signature (#9923), from its log record as stored and its exception as stored,
/// at the time the record says it happened (Node's `AppleCrashRegister.buildSignature` of a
/// crash): none for any other record, and for a crash that cannot be paired.
pub fn log_crash_signature(
    log: &LogItemV3,
    stored: &ExceptionContent,
) -> Option<AppleCrashSignature> {
    let fault = detect_mobile_app_fault(&log.attributes)?;
    if fault.kind != MobileAppFaultKind::Crash {
        return None;
    }
    let time_ms = i64::try_from(log.time_unix_nano / 1_000_000).unwrap_or(i64::MAX);
    build_signature(
        &log.attributes,
        &stored.stack_trace,
        &stored.exception_type,
        time_ms,
    )
}

/// The second report of one iOS crash (#9923): kept under the first one's exception as evidence,
/// named as a repeat of it (`duplicateOf`, [`APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE`]), and counted
/// nowhere. Its fingerprints become the first report's, so the occurrence is filed where that
/// one is (Node's `collectExceptionFromLog` with `repeats`).
pub fn mark_crash_repeat(
    row: &mut ExceptionItemV3,
    fingerprints: &mut OccurrenceFingerprints,
    stored_only: &mut Vec<String>,
    first: &RegisteredAppleCrash,
) {
    row.duplicate_of = first.occurrence_id.clone();
    row.attributes.insert(
        APPLE_CRASH_DUPLICATE_OF_ATTRIBUTE.to_string(),
        first.occurrence_id.clone(),
    );
    row.attribute_keys = row.attributes.keys().cloned().collect();
    *fingerprints = first.fingerprints_of_repeat(fingerprints);
    row.fingerprint = fingerprints.primary_fingerprint.clone();
    stored_only.clear();
}

/// The keys a resource names its deployment environment under, the current convention's first:
/// OpenTelemetry renamed `deployment.environment` to `deployment.environment.name` (semantic
/// conventions 1.27), and an SDK sends one or the other (Node's
/// `DEPLOYMENT_ENVIRONMENT_ATTRIBUTE_KEYS`, `Utils/Telemetry/DeploymentEnvironment.ts`).
pub const DEPLOYMENT_ENVIRONMENT_ATTRIBUTE_KEYS: [&str; 2] =
    ["deployment.environment.name", "deployment.environment"];

/// The deployment environment a resource reports, from attributes whose keys carry `prefix`
/// (`resource.` on a stored row): the first key holding a non-blank value, trimmed, or `None`
/// (Node's `readDeploymentEnvironment`). A blank new key falls through to the old one.
pub fn read_deployment_environment(
    attributes: &BTreeMap<String, String>,
    prefix: &str,
) -> Option<String> {
    DEPLOYMENT_ENVIRONMENT_ATTRIBUTE_KEYS
        .iter()
        .find_map(|key| {
            let value = js_trim(attributes.get(&format!("{prefix}{key}"))?);
            (!value.is_empty()).then(|| value.to_string())
        })
}

/// The release an exception happened in: its resource's `service.version`, as a stored row keeps
/// it, or `None` when it names none (Node's `resourceAttributes["resource.service.version"] ||
/// ""`). A version the span or the record sets on itself is no release.
pub fn read_resource_release(attributes: &BTreeMap<String, String>) -> Option<String> {
    attributes
        .get("resource.service.version")
        .filter(|version| !version.is_empty())
        .cloned()
}

/// The attributes an occurrence names its user in, the first one it carries winning
/// (`EXCEPTION_USER_ID_ATTRIBUTE_KEYS`): the person, its older spelling, and the random id an
/// application sends when it may not name the person.
pub const EXCEPTION_USER_ID_ATTRIBUTE_KEYS: [&str; 3] =
    ["user.id", "enduser.id", "enduser.pseudo.id"];

/// The longest user id kept, in UTF-16 code units (`MAX_EXCEPTION_USER_ID_LENGTH`).
pub const MAX_EXCEPTION_USER_ID_LENGTH: usize = 256;

/// One attribute value as a user id: trimmed and cut, cut before trimming so a megabyte of text
/// is never copied whole (Node's `toExceptionUserId`).
fn to_exception_user_id(value: &str) -> String {
    let cut = truncate_utf16(value, MAX_EXCEPTION_USER_ID_LENGTH * 2);
    truncate_utf16(js_trim(&cut), MAX_EXCEPTION_USER_ID_LENGTH).into_owned()
}

/// The user an occurrence happened to, from its attribute bags in the order given (an exception
/// event's, then its span's or log record's), as they are stored: each bag's own keys before any
/// resource attribute, so a record that names its request's user wins over the user a whole
/// process was started for. `""` when none of them names one (Node's `readExceptionUserId`).
pub fn read_exception_user_id(bags: &[&BTreeMap<String, String>]) -> String {
    for prefix in ["", "resource."] {
        for bag in bags {
            for key in EXCEPTION_USER_ID_ATTRIBUTE_KEYS {
                let Some(value) = bag.get(&format!("{prefix}{key}")) else {
                    continue;
                };
                let user_id = to_exception_user_id(value);
                if !user_id.is_empty() {
                    return user_id;
                }
            }
        }
    }
    String::new()
}

/// Extracts an `ExceptionItemV3` from a log record carrying `exception.*` attributes,
/// mobile faults (crash/ANR/hang/MetricKit), or an ERROR/FATAL log body stack trace:
/// **fingerprinted PRE-scrub, stored POST-scrub**.
pub fn extract_exception_from_log(
    pre_scrub_log: &LogItemV3,
    post_scrub_log: &LogItemV3,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Option<(ExceptionItemV3, OccurrenceFingerprints)> {
    extract_exception_from_log_with_stored(
        pre_scrub_log,
        post_scrub_log,
        encryption_secret,
        now,
        retention_days,
    )
    .map(|(row, fps, _)| (row, fps))
}

fn attr_str(attrs: &BTreeMap<String, String>, key: &str) -> String {
    attrs.get(key).cloned().unwrap_or_default()
}

fn json_obj_str(obj: Option<&serde_json::Map<String, serde_json::Value>>, key: &str) -> String {
    obj.and_then(|o| o.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn non_empty_opt(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}
