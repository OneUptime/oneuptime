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

use crate::otlp_codec::{
    format_ch_datetime, format_ch_datetime64, format_retention_date, ExceptionItemV3, LogItemV3,
    SpanItemV3,
};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use regex_automata::meta::Regex;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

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

fn is_library_frame(file_name: &str, function_name: &str) -> bool {
    let lower_file = file_name.to_ascii_lowercase();
    let lower_fn = function_name.to_ascii_lowercase();
    lower_file.contains("node_modules/")
        || lower_file.contains("node:internal")
        || lower_file.contains("site-packages/")
        || lower_file.contains("/usr/lib/")
        || lower_file.starts_with("java.")
        || lower_file.starts_with("javax.")
        || lower_fn.starts_with("java.")
        || lower_fn.starts_with("javax.")
        || lower_fn.starts_with("sun.")
        || lower_fn.starts_with("jdk.")
        || lower_fn.starts_with("std::")
        || lower_fn.starts_with("core::")
        || lower_fn.starts_with("tokio::")
}

/// Parses common multi-language stack traces (JS/TS, Python, Java, Go/Rust)
/// into structured `StackFrame`s with in-app classification.
pub fn parse_stack_trace(stack_trace: &str) -> Vec<StackFrame> {
    let bounded = truncate_utf16(stack_trace, MAX_GROUPING_STACK_TRACE_LEN);
    let mut frames = Vec::new();
    let lines: Vec<&str> = bounded.lines().collect();

    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i].trim();
        // Python: File "/app/src/cart.py", line 42, in checkout
        if let Some(rest) = line.strip_prefix("File \"") {
            if let Some(end_quote) = rest.find('"') {
                let file_name = rest[..end_quote].to_string();
                let after = &rest[end_quote + 1..];
                let line_number = after
                    .split("line ")
                    .nth(1)
                    .and_then(|s| s.split([',', ' ']).next())
                    .and_then(|n| n.parse::<u32>().ok());
                let function_name = after
                    .split(", in ")
                    .nth(1)
                    .map(str::trim)
                    .unwrap_or("<module>")
                    .to_string();
                let in_app = !is_library_frame(&file_name, &function_name);
                frames.push(StackFrame {
                    file_name,
                    function_name,
                    line_number,
                    in_app,
                });
                i += 1;
                continue;
            }
        }

        // JS / Java: "at fnName (/path/file.ts:10:5)" or "at /path/file.ts:10:5" or "at pkg.Cls.m(Cls.java:42)"
        if let Some(rest) = line.strip_prefix("at ") {
            let rest = rest.trim();
            if let Some(lparen) = rest.rfind('(') {
                if let Some(rparen) = rest.rfind(')') {
                    if rparen > lparen {
                        let fn_part = rest[..lparen].trim();
                        let loc_part = rest[lparen + 1..rparen].trim();
                        let (file_name, line_number) = split_file_line(loc_part);
                        let function_name = fn_part.to_string();
                        let in_app = !is_library_frame(&file_name, &function_name);
                        frames.push(StackFrame {
                            file_name,
                            function_name,
                            line_number,
                            in_app,
                        });
                        i += 1;
                        continue;
                    }
                }
            }
            if rest.contains(':')
                && (rest.contains('/')
                    || rest.contains('\\')
                    || rest.contains(".js")
                    || rest.contains(".ts"))
            {
                let (file_name, line_number) = split_file_line(rest);
                let in_app = !is_library_frame(&file_name, "");
                frames.push(StackFrame {
                    file_name,
                    function_name: "<anonymous>".to_string(),
                    line_number,
                    in_app,
                });
                i += 1;
                continue;
            }
        }

        // Go / Rust style: function line followed by indented `/path/file.go:42`
        if i + 1 < lines.len() {
            let next_line = lines[i + 1].trim();
            if (next_line.contains(".go:") || next_line.contains(".rs:")) && !line.is_empty() {
                let loc = next_line.split_whitespace().next().unwrap_or(next_line);
                let (file_name, line_number) = split_file_line(loc);
                let function_name = line.split('(').next().unwrap_or(line).trim().to_string();
                let in_app = !is_library_frame(&file_name, &function_name);
                frames.push(StackFrame {
                    file_name,
                    function_name,
                    line_number,
                    in_app,
                });
                i += 2;
                continue;
            }
        }

        i += 1;
    }

    frames
}

fn split_file_line(loc: &str) -> (String, Option<u32>) {
    // Strip optional :line:col or :line suffixes
    let parts: Vec<&str> = loc.rsplitn(3, ':').collect();
    if parts.len() == 3
        && parts[0].bytes().all(|b| b.is_ascii_digit())
        && parts[1].bytes().all(|b| b.is_ascii_digit())
    {
        return (parts[2].to_string(), parts[1].parse::<u32>().ok());
    }
    if parts.len() >= 2 && parts[0].bytes().all(|b| b.is_ascii_digit()) {
        let rest_end = loc.len() - parts[0].len() - 1;
        return (loc[..rest_end].to_string(), parts[0].parse::<u32>().ok());
    }
    (loc.to_string(), None)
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

/// Builds grouping v2 key (in-app frames -> all frames -> normalized message).
pub fn grouping_key_v2(content: &ExceptionContent) -> ExceptionGroupingKey {
    let exception_type = content.exception_type.trim().to_string();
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
    let mut out = Vec::new();
    for (idx, ev) in span.events.iter().enumerate() {
        let Some(obj) = ev.as_object() else { continue };
        let name = obj.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name != "exception" {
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

        out.push(ExceptionItemV3 {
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
            user_id: span
                .attributes
                .get("user.id")
                .or_else(|| span.attributes.get("enduser.id"))
                .cloned()
                .unwrap_or_default(),
            duplicate_of: String::new(),
            fingerprint: fps.primary_fingerprint,
            span_name: span.name.clone(),
            release: span
                .attributes
                .get("resource.service.version")
                .or_else(|| span.attributes.get("service.version"))
                .cloned(),
            environment: span
                .attributes
                .get("resource.deployment.environment.name")
                .or_else(|| span.attributes.get("deployment.environment.name"))
                .or_else(|| span.attributes.get("resource.deployment.environment"))
                .or_else(|| span.attributes.get("deployment.environment"))
                .cloned(),
            parsed_frames: None,
            attributes: span.attributes.clone(),
            attribute_keys: span.attribute_keys.clone(),
            entity_keys: span.entity_keys.clone(),
            scalar_entity_keys: span.scalar_entity_keys.clone(),
            retention_date: format_retention_date(now, retention_days),
        });
    }
    out
}

/// Extracts an `ExceptionItemV3` from a log record carrying `exception.*` attributes:
/// **fingerprinted PRE-scrub, stored POST-scrub**.
pub fn extract_exception_from_log(
    pre_scrub_log: &LogItemV3,
    post_scrub_log: &LogItemV3,
    encryption_secret: &str,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Option<(ExceptionItemV3, OccurrenceFingerprints)> {
    let has_exc = has_exception_attrs(&pre_scrub_log.attributes)
        || has_exception_attrs(&post_scrub_log.attributes);
    if !has_exc {
        return None;
    }

    let arrived = ExceptionContent {
        exception_type: attr_str(&pre_scrub_log.attributes, "exception.type"),
        message: attr_str_or(
            &pre_scrub_log.attributes,
            "exception.message",
            pre_scrub_log.body.as_deref().unwrap_or(""),
        ),
        stack_trace: attr_str(&pre_scrub_log.attributes, "exception.stacktrace"),
    };
    let stored = ExceptionContent {
        exception_type: attr_str(&post_scrub_log.attributes, "exception.type"),
        message: attr_str_or(
            &post_scrub_log.attributes,
            "exception.message",
            post_scrub_log.body.as_deref().unwrap_or(""),
        ),
        stack_trace: attr_str(&post_scrub_log.attributes, "exception.stacktrace"),
    };

    let fps = compute_occurrence_fingerprints(
        &post_scrub_log.project_id,
        &post_scrub_log.primary_entity_id,
        &arrived,
        Some(&stored),
        encryption_secret,
    );

    let row = ExceptionItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: format_ch_datetime(now),
        project_id: post_scrub_log.project_id.clone(),
        primary_entity_id: post_scrub_log.primary_entity_id.clone(),
        primary_entity_type: post_scrub_log.primary_entity_type.clone(),
        time: post_scrub_log.time.clone(),
        time_unix_nano: post_scrub_log.time_unix_nano,
        exception_type: non_empty_opt(&stored.exception_type),
        stack_trace: non_empty_opt(&stored.stack_trace),
        message: non_empty_opt(&stored.message),
        span_status_code: None,
        escaped: post_scrub_log
            .attributes
            .get("exception.escaped")
            .map(|v| v.eq_ignore_ascii_case("true")),
        trace_id: post_scrub_log.trace_id.clone(),
        span_id: post_scrub_log.span_id.clone(),
        session_id: post_scrub_log.session_id.clone(),
        user_id: post_scrub_log
            .attributes
            .get("user.id")
            .or_else(|| post_scrub_log.attributes.get("enduser.id"))
            .cloned()
            .unwrap_or_default(),
        duplicate_of: String::new(),
        fingerprint: fps.primary_fingerprint.clone(),
        span_name: None,
        release: post_scrub_log
            .attributes
            .get("resource.service.version")
            .cloned(),
        environment: post_scrub_log
            .attributes
            .get("resource.deployment.environment.name")
            .or_else(|| {
                post_scrub_log
                    .attributes
                    .get("resource.deployment.environment")
            })
            .cloned(),
        parsed_frames: None,
        attributes: post_scrub_log.attributes.clone(),
        attribute_keys: post_scrub_log.attribute_keys.clone(),
        entity_keys: post_scrub_log.entity_keys.clone(),
        scalar_entity_keys: post_scrub_log.scalar_entity_keys.clone(),
        retention_date: format_retention_date(now, retention_days),
    };

    Some((row, fps))
}

fn has_exception_attrs(attrs: &BTreeMap<String, String>) -> bool {
    attrs.contains_key("exception.type")
        || attrs.contains_key("exception.message")
        || attrs.contains_key("exception.stacktrace")
}

fn attr_str(attrs: &BTreeMap<String, String>, key: &str) -> String {
    attrs.get(key).cloned().unwrap_or_default()
}

fn attr_str_or(attrs: &BTreeMap<String, String>, key: &str, fallback: &str) -> String {
    attrs
        .get(key)
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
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
