//! Exception Fingerprinting (`v1`–`v4` + HMAC-Keyed), 8-Candidate Group Lookup
//! & Rekeying, and Log/Span Exception Extraction (`exception.rs`).
//!
//! Mirrors `ExceptionGrouping.ts`, `ExceptionSanitizer.ts`,
//! `KeyedExceptionFingerprint.ts`, and `Telemetry/Utils/Exception.ts`:
//! - Node's own patterns, matched as JavaScript matches them, in time linear in the text.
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
    detect_mobile_app_fault, looks_like_stack_trace, parse_log_error_header,
    parse_stack_trace_all_languages, serialize_parsed_frames, to_readable_metrickit_stack_trace,
    MobileAppFaultKind, JAVA_NATIVE_METHOD, JDK_FRAME_PREFIX, LOG_EVENT_NAME_ATTRIBUTE,
    MAX_EXTRACTED_MESSAGE_LEN, MAX_LOG_BODY_PARSE_LEN, MAX_STORED_STACK_TRACE_LEN,
    METRICKIT_HANG_DURATION_ATTRIBUTE,
};
pub(super) use crate::swift_demangle::{js_trim, to_apple_symbol_display_name};
pub(super) use chrono::{DateTime, Utc};
use ou_config::js::is_whitespace;
pub(super) use std::borrow::Cow;
pub(super) use std::collections::{BTreeMap, HashMap};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

mod extract;
mod sanitizer;

pub use extract::*;
pub use sanitizer::{
    fold_separated_numbers_v3, fold_separated_numbers_v4, normalize_exception_text,
};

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
    /// Where an exception found under a candidate moves to, for the candidates it does not stay
    /// under ([`compute_occurrence_fingerprints`]).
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
// 1. Stack Trace Parser & Frame Normalization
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
    let mut path = js_trim(&bounded);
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
        let seg = js_trim(raw);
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
    let mut name = js_trim(&bounded);
    while let Some(rest) = name.strip_prefix("async ") {
        name = js_trim(rest);
    }
    let words = name.split(is_whitespace).filter(|word| !word.is_empty());
    let collapsed = words.collect::<Vec<_>>().join(" ");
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

fn build_frame_parts<'a>(frames: impl Iterator<Item = &'a StackFrame>) -> Vec<String> {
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

/// What frames are grouped by: the application's own when there are any, every one otherwise.
/// `None` when no frame says anything.
fn frames_basis_and_parts(
    frames: &[StackFrame],
    is_the_application_s: impl Fn(&StackFrame) -> bool,
) -> Option<(ExceptionGroupingBasis, Vec<String>)> {
    let in_app = build_frame_parts(frames.iter().filter(|frame| is_the_application_s(frame)));
    if !in_app.is_empty() {
        return Some((ExceptionGroupingBasis::InAppFrames, in_app));
    }
    let all = build_frame_parts(frames.iter());
    (!all.is_empty()).then_some((ExceptionGroupingBasis::AllFrames, all))
}

/// Whether Node took a frame for the application's: the JDK's own too, unless it is native.
fn is_in_app_to_node(frame: &StackFrame) -> bool {
    let is_the_jdk_s = frame.function_name.starts_with(JDK_FRAME_PREFIX);
    frame.in_app || is_the_jdk_s && frame.file_name != JAVA_NATIVE_METHOD
}

/// What a JVM calls the classes it makes while a program runs, up to the number or, after a `$`,
/// the random text at the end of each name.
const CLASSES_MADE_WHILE_RUNNING: [&str; 6] = [
    "GeneratedMethodAccessor",
    "GeneratedConstructorAccessor",
    "GeneratedSerializationConstructorAccessor",
    "$Proxy",
    "$HibernateProxy$",
    "$ByteBuddy$",
];

/// The method of such a class with `<n>` for what its name ends in; `None` for any other method.
fn without_run_number(method: &str) -> Option<String> {
    CLASSES_MADE_WHILE_RUNNING.iter().find_map(|made| {
        let from = method.find(made)? + made.len();
        let to = method[from..]
            .find('.')
            .map_or(method.len(), |dot| from + dot);
        let is_number = method[from..to].bytes().all(|byte| byte.is_ascii_digit());
        (from < to && (is_number || made.ends_with('$')))
            .then(|| format!("{}<n>{}", &method[..from], &method[to..]))
    })
}

/// What the frames start with that the JVM itself puts into a call by reflection or through a
/// proxy: which they are depends on how often the program made such calls before.
const FRAMES_OF_JVM_CALLS: [&str; 3] = ["jdk.internal.reflect.", "sun.reflect.", "jdk.proxy"];

/// The frames of a Java program as they are on every run of it and on every replica; `None` when
/// they are so already, as in any other trace.
///
/// The frames of the JVM's own calls are left out where the trace has others. The number of a
/// class it made while the program runs (`GeneratedMethodAccessor112`, `$Proxy45`) says how many
/// were made before, so it is taken out.
fn frames_of_every_run(frames: &[StackFrame]) -> Option<Vec<StackFrame>> {
    let is_the_jvm_s = |frame: &StackFrame| {
        let mut starts = FRAMES_OF_JVM_CALLS.iter();
        starts.any(|start| frame.function_name.starts_with(start))
    };
    let mut differ = false;
    let mut every_run = Vec::with_capacity(frames.len());
    let only_the_jvm_s = frames.iter().all(is_the_jvm_s);
    for frame in frames {
        if is_the_jvm_s(frame) && !only_the_jvm_s {
            differ = true;
            continue;
        }
        let mut frame = frame.clone();
        if let Some(method) = without_run_number(&frame.function_name) {
            differ = true;
            frame.function_name = method;
        }
        every_run.push(frame);
    }
    differ.then_some(every_run)
}

// ============================================================================
// 2. Grouping Keys (v1..v4) & HMAC-Keyed Fingerprints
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

/// What an exception is grouped by: its grouping keys of versions 2, 3 and 4. It is found under
/// each of them, and a new one is made under the last.
///
/// They are Node's (`getExceptionGroupingKey`, `...V3`, `...V4`), but for one: of a Java trace whose
/// frames differ from run to run ([`frames_of_every_run`]) version 4 is the same on every run, where
/// Node had version 2's.
pub fn grouping_keys(content: &ExceptionContent) -> [ExceptionGroupingKey; 3] {
    let exception_type = js_trim(&content.exception_type);
    let key = |version, basis, parts| ExceptionGroupingKey {
        version,
        basis,
        exception_type: exception_type.to_string(),
        parts,
    };
    let trace = truncate_utf16(&content.stack_trace, MAX_GROUPING_STACK_TRACE_LEN);
    let report = parse_apple_crash_report(&trace);
    if let Some((basis, parts)) = report.and_then(|report| apple_grouping_parts(&report)) {
        let v2 = key(2, basis, parts);
        return [v2.clone(), v2.clone(), v2];
    }

    let frames = parse_stack_trace_all_languages(&trace);
    if let Some(of_one_run) = frames_basis_and_parts(&frames, is_in_app_to_node) {
        let of_every_run = frames_of_every_run(&frames)
            .and_then(|frames| frames_basis_and_parts(&frames, |frame| frame.in_app))
            .filter(|of_every_run| *of_every_run != of_one_run);
        let v2 = key(2, of_one_run.0, of_one_run.1);
        let v4 = of_every_run.map(|(basis, parts)| key(4, basis, parts));
        return [v2.clone(), v2.clone(), v4.unwrap_or(v2)];
    }

    let message = truncate_utf16(&content.message, MAX_GROUPING_MESSAGE_LEN);
    let v2 = js_trim(&normalize_exception_text(&message)).to_string();
    let v3 = fold_separated_numbers_v3(&v2);
    let v4 = fold_separated_numbers_v4(&v3);
    let key = |version, message| key(version, ExceptionGroupingBasis::Message, vec![message]);
    [key(2, v2), key(3, v3), key(4, v4)]
}

/// The first of [`grouping_keys`].
pub fn grouping_key_v2(content: &ExceptionContent) -> ExceptionGroupingKey {
    let [v2, _, _] = grouping_keys(content);
    v2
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

/// The texts that the fingerprints of an exception hash, of versions 1 to 4.
fn grouping_texts(
    project_id: &str,
    primary_entity_id: &str,
    content: &ExceptionContent,
    keys: &[ExceptionGroupingKey; 3],
) -> [String; 4] {
    let [v2, v3, v4] = keys
        .each_ref()
        .map(|key| grouping_text(project_id, primary_entity_id, key));
    let v1 = grouping_text_v1(project_id, primary_entity_id, content);
    [v1, v2, v3, v4]
}

/// Computes all 8 candidate fingerprints (`[v1, kv1, v2, kv2, v3, kv3, v4, kv4]`),
/// selects the safe primary fingerprint (keyed whenever scrubbing hid preimage),
/// and constructs the `rekeys` map: an exception found under a fingerprint that hashes what a
/// rule hid moves to the private one of the same text, and one found by the frames of a single
/// run of a Java program to the fingerprint of every run, so that its next run finds it too.
pub fn compute_occurrence_fingerprints(
    project_id: &str,
    primary_entity_id: &str,
    arrived: &ExceptionContent,
    stored: Option<&ExceptionContent>,
    encryption_secret: &str,
) -> OccurrenceFingerprints {
    let keys = grouping_keys(arrived);
    let texts = grouping_texts(project_id, primary_entity_id, arrived, &keys);
    let stored = stored.filter(|stored| *stored != arrived).map(|stored| {
        let keys = grouping_keys(stored);
        grouping_texts(project_id, primary_entity_id, stored, &keys)
    });
    let hides: [bool; 4] = std::array::from_fn(|version| {
        stored
            .as_ref()
            .is_some_and(|stored| !is_changed_only_where_folded(&texts[version], &stored[version]))
    });

    let [t1, t2, t3, t4] = &texts;
    let keyed = |text| keyed_fingerprint_of_text(encryption_secret, project_id, text);
    let hashes = AllVersionFingerprints {
        v1: sha256_hex(t1),
        kv1: keyed_fingerprint_v1(encryption_secret, project_id, t1),
        v2: sha256_hex(t2),
        kv2: keyed(t2),
        v3: sha256_hex(t3),
        kv3: keyed(t3),
        v4: sha256_hex(t4),
        kv4: keyed(t4),
    };
    let pairs = [
        (&hashes.v1, &hashes.kv1),
        (&hashes.v2, &hashes.kv2),
        (&hashes.v3, &hashes.kv3),
        (&hashes.v4, &hashes.kv4),
    ];

    let mut candidates = Vec::with_capacity(8);
    let mut rekeys = HashMap::new();
    for ((unkeyed, keyed), hides) in pairs.into_iter().zip(hides) {
        for candidate in [unkeyed, keyed] {
            if !candidates.contains(candidate) {
                candidates.push(candidate.clone());
            }
        }
        if hides {
            rekeys.insert(unkeyed.clone(), keyed.clone());
        }
    }
    let primary = if hides[3] { &hashes.kv4 } else { &hashes.v4 };
    let [k2, _, k4] = &keys;
    if k4.basis != ExceptionGroupingBasis::Message && k4 != k2 {
        for of_one_run in [&hashes.v1, &hashes.kv1, &hashes.v2, &hashes.kv2] {
            rekeys.insert(of_one_run.clone(), primary.clone());
        }
    }
    let fingerprint_v1 = if hides[0] { primary } else { &hashes.v1 };

    OccurrenceFingerprints {
        primary_fingerprint: primary.clone(),
        fingerprint_v1: fingerprint_v1.clone(),
        candidates,
        rekeys,
        hashes,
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
