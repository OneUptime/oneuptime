//! Full 9-language stack trace parser, library/in-app frame classifier, Apple crash
//! report & MetricKit call-stack tree parser, and raw log-body exception extractor
//! (`StackTraceParser.ts`, `AppleCrashReport.ts`, `LogExceptionText.ts`,
//! `MobileAppFaults.ts`, `LogExceptionExtractor.ts`).
//!
//! All regexes compile through linear-time `regex-automata` (ReDoS-proof) and all
//! line parsers operate in bounded linear time.

use crate::apple_crash_report::{
    get_attributed_apple_thread, is_apple_app_frame, parse_apple_crash_report,
};
use crate::exception::StackFrame;
use crate::swift_demangle::js_trim;
use regex_automata::meta::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Maximum browser stack-trace line length parsed.
const MAX_BROWSER_LINE_LEN: usize = 4096;
/// Maximum `@` split attempts per browser stack-trace line.
const MAX_BROWSER_AT_SPLITS: usize = 8;
/// Maximum raw log body bytes inspected when scanning for embedded stack traces (16 KiB).
pub const MAX_LOG_BODY_PARSE_LEN: usize = 16 * 1024;
/// Maximum stored stack trace length (64 KiB).
pub const MAX_STORED_STACK_TRACE_LEN: usize = 64 * 1024;
/// Maximum stored exception message length (1024 chars).
pub const MAX_EXTRACTED_MESSAGE_LEN: usize = 1024;
/// Maximum MetricKit JSON payload size parsed (2 MiB).
const MAX_METRICKIT_JSON_BYTES: usize = 2 * 1024 * 1024;
/// Maximum MetricKit call stacks converted.
const MAX_METRICKIT_STACKS: usize = 256;
/// Maximum MetricKit frames per stack.
const MAX_METRICKIT_FRAMES_PER_STACK: usize = 512;
/// Maximum MetricKit frame recursion depth.
const MAX_METRICKIT_DEPTH: usize = 512;

/// Default message for Android ANR mobile faults.
pub const DEFAULT_ANR_MESSAGE: &str =
    "Application Not Responding: the app's main thread was blocked, so it stopped responding to input.";
/// Default message for Apple MetricKit Hang mobile faults.
pub const DEFAULT_HANG_MESSAGE: &str =
    "Hang: the app's main thread was blocked, so it stopped responding to input.";

/// Kind of mobile fault signaled on an OTLP log record (`MobileAppFaults.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MobileAppFaultKind {
    /// App/device/MetricKit crash (`app.crash`, `device.crash`, `metrickit.diagnostic.crash`).
    Crash,
    /// Android Application Not Responding (`device.anr`).
    Anr,
    /// Apple MetricKit Hang (`metrickit.diagnostic.hang`).
    Hang,
}

/// Detected mobile fault metadata from log attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DetectedMobileFault {
    /// Fault kind.
    pub kind: MobileAppFaultKind,
    /// Whether the fault came from an Apple MetricKit diagnostic event.
    pub is_metrickit: bool,
    /// The event it was reported as (`app.crash`, `device.anr`, `metrickit.diagnostic.hang`):
    /// Node's `getMobileAppFaultEventName`.
    pub event_name: &'static str,
}

/// The attribute log ingest keeps a record's event name in (`LogEventNameAttributeKey`).
pub const LOG_EVENT_NAME_ATTRIBUTE: &str = "event.name";

/// opentelemetry-swift's MetricKit diagnostics, one per Apple diagnostic
/// (`METRICKIT_DIAGNOSTIC_PREFIX`).
pub const METRICKIT_DIAGNOSTIC_PREFIX: &str = "metrickit.diagnostic.";

/// MetricKit's crash (`METRICKIT_CRASH_EVENT_NAME`).
pub const METRICKIT_CRASH_EVENT_NAME: &str = "metrickit.diagnostic.crash";

/// MetricKit's hang (`METRICKIT_HANG_EVENT_NAME`).
pub const METRICKIT_HANG_EVENT_NAME: &str = "metrickit.diagnostic.hang";

/// The attribute opentelemetry-swift names each MetricKit diagnostic in, the only place 2.3.0
/// named it (`METRICKIT_DIAGNOSTIC_NAME_ATTRIBUTE`).
pub const METRICKIT_DIAGNOSTIC_NAME_ATTRIBUTE: &str = "name";

/// How long a MetricKit hang lasted, in seconds (`METRICKIT_HANG_DURATION_ATTRIBUTE`).
pub const METRICKIT_HANG_DURATION_ATTRIBUTE: &str = "metrickit.diagnostic.hang.hang_duration";

/// The event names each fault is reported under, in every SDK OneUptime reads
/// (`MOBILE_APP_FAULT_EVENT_NAMES`), in Node's order of the kinds.
const MOBILE_APP_FAULT_EVENT_NAMES: &[(MobileAppFaultKind, &[&str])] = &[
    (
        MobileAppFaultKind::Crash,
        &["app.crash", "device.crash", METRICKIT_CRASH_EVENT_NAME],
    ),
    (MobileAppFaultKind::Anr, &["device.anr"]),
    (MobileAppFaultKind::Hang, &[METRICKIT_HANG_EVENT_NAME]),
];

/// The MetricKit diagnostic a record's `name` attribute names: a name in the
/// `metrickit.diagnostic.` namespace, the only `name` values read as an event's, since a `name`
/// attribute can mean anything elsewhere (Node's `readMetricKitDiagnosticName`).
pub fn read_metrickit_diagnostic_name(attrs: &BTreeMap<String, String>) -> Option<&str> {
    let trimmed = js_trim(attrs.get(METRICKIT_DIAGNOSTIC_NAME_ATTRIBUTE)?);
    (trimmed.starts_with(METRICKIT_DIAGNOSTIC_PREFIX)
        && trimmed.len() > METRICKIT_DIAGNOSTIC_PREFIX.len())
    .then_some(trimmed)
}

/// The fault a name is the event of, as it is reported.
fn mobile_app_fault_of_event_name(name: &str) -> Option<(MobileAppFaultKind, &'static str)> {
    MOBILE_APP_FAULT_EVENT_NAMES
        .iter()
        .find_map(|(kind, names)| names.iter().find(|n| **n == name).map(|n| (*kind, *n)))
}

/// The fault event name a log record reports - from its `event.name`, or from a MetricKit
/// diagnostic's `name` attribute, the first that names a fault - or none when it is not a mobile
/// app's crash, ANR or hang (Node's `getMobileAppFaultEventName`).
pub fn mobile_app_fault_event_name(attrs: &BTreeMap<String, String>) -> Option<&'static str> {
    let event_name = attrs
        .get(LOG_EVENT_NAME_ATTRIBUTE)
        .map(|name| js_trim(name));
    event_name
        .into_iter()
        .chain(read_metrickit_diagnostic_name(attrs))
        .find_map(|name| mobile_app_fault_of_event_name(name).map(|(_, name)| name))
}

impl MobileAppFaultKind {
    /// Default exception type when the SDK did not specify `exception.type`.
    pub fn default_exception_type(self) -> Option<&'static str> {
        match self {
            Self::Anr => Some("ANR"),
            Self::Hang => Some("Hang"),
            Self::Crash => None,
        }
    }

    /// Default exception message when the SDK did not specify `exception.message`.
    pub fn default_message(self) -> Option<&'static str> {
        match self {
            Self::Anr => Some(DEFAULT_ANR_MESSAGE),
            Self::Hang => Some(DEFAULT_HANG_MESSAGE),
            Self::Crash => None,
        }
    }
}

/// Detects mobile fault events (`app.crash`, `device.crash`, `device.anr`,
/// `metrickit.diagnostic.crash`, `metrickit.diagnostic.hang`) from log attributes: the event
/// [`mobile_app_fault_event_name`] reads, and its kind (Node's `getMobileAppFaultKind`).
pub fn detect_mobile_app_fault(attrs: &BTreeMap<String, String>) -> Option<DetectedMobileFault> {
    let event_name = mobile_app_fault_event_name(attrs)?;
    let (kind, _) = mobile_app_fault_of_event_name(event_name)?;
    Some(DetectedMobileFault {
        kind,
        is_metrickit: event_name.starts_with(METRICKIT_DIAGNOSTIC_PREFIX),
        event_name,
    })
}

// ============================================================================
// Wire serialization for `ExceptionItemV3.parsedFrames`
// ============================================================================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WireStackFrame<'a> {
    function_name: &'a str,
    file_name: &'a str,
    line_number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    column_number: Option<u32>,
    in_app: bool,
}

/// Serializes parsed frames into Node's exact `ExceptionItemV3.parsedFrames` JSON format:
/// `[{"functionName":"...","fileName":"...","lineNumber":42,"columnNumber":12,"inApp":true}]`
/// (`columnNumber` omitted when absent; `lineNumber` is `0` when unknown/native).
pub fn serialize_parsed_frames(frames: &[StackFrame]) -> String {
    let wire: Vec<WireStackFrame<'_>> = frames
        .iter()
        .map(|f| WireStackFrame {
            function_name: &f.function_name,
            file_name: &f.file_name,
            line_number: f.line_number.unwrap_or(0),
            column_number: f.column_number,
            in_app: f.in_app,
        })
        .collect();
    serde_json::to_string(&wire).unwrap_or_else(|_| "[]".to_string())
}

// ============================================================================
// Library / Vendor Patterns (`LIBRARY_PATTERNS`, 53 patterns matching Node)
// ============================================================================

const LIBRARY_PATTERN_STRS: &[&str] = &[
    // Node.js
    r"^node:",
    r"^internal/",
    r"node_modules/",
    r"^events\.js$",
    r"^timers\.js$",
    r"^util\.js$",
    r"^net\.js$",
    r"^stream\.js$",
    r"^buffer\.js$",
    // Python
    r"/site-packages/",
    r"/dist-packages/",
    r"/lib/python\d+\.\d+/",
    r"/usr/lib/",
    r"/usr/local/lib/",
    r"/venv/",
    r"/\.venv/",
    r"/virtualenv/",
    // Java
    r"^java\.",
    r"^javax\.",
    r"^sun\.",
    r"^com\.sun\.",
    r"^org\.springframework\.",
    r"^org\.apache\.",
    r"^org\.hibernate\.",
    r"^org\.eclipse\.",
    r"^io\.netty\.",
    r"^com\.google\.",
    r"^org\.junit\.",
    // Go
    r"^runtime/",
    r"^net/http/",
    r"^testing/",
    r"/vendor/",
    r"/pkg/mod/",
    // Ruby
    r"/gems/",
    r"/rubygems/",
    r"/ruby/\d+\.\d+\.\d+/",
    r"^<internal:",
    // C# / .NET
    r"^System\.",
    r"^Microsoft\.",
    r"^Newtonsoft\.",
    // PHP
    r"/vendor/",
    r"^phar://",
    // Browser / WASM
    r"^moz-extension:",
    r"^chrome-extension:",
    r"^safari-web-extension:",
    r"^safari-extension:",
    r"^ms-browser-extension:",
    r"^resource:",
    r"^chrome:",
    r"^about:",
    r"^jar:",
    r"^wasm:",
    r"^self-hosted$",
    r"^\[native code\]$",
    r"^\[wasm code\]$",
];

fn library_regexes() -> &'static Vec<Regex> {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    RES.get_or_init(|| {
        LIBRARY_PATTERN_STRS
            .iter()
            .filter_map(|p| Regex::new(p).ok())
            .collect()
    })
}

/// Returns `true` when `file_or_symbol` belongs to application code (matches none of
/// Node's 53 `LIBRARY_PATTERNS`). Empty strings return `true` as in Node's `isAppCode`.
pub fn is_app_code(file_or_symbol: &str) -> bool {
    if file_or_symbol.is_empty() {
        return true;
    }
    !library_regexes()
        .iter()
        .any(|re| re.is_match(file_or_symbol))
}

// ============================================================================
// Apple / iOS crash reports (`AppleCrashReport.ts`, `crate::apple_crash_report`)
// ============================================================================

/// An Apple crash report's frames (Node's `StackTraceParser.parseApple`): the thread that
/// crashed or hung, the innermost first: each named by its function where a dSYM or the device
/// named it, else by its binary and offset (`MyApp + 229796`), with the binary as its file. A
/// frame is the app's own unless its binary is Apple's. Node reads the report from its lines
/// trimmed and joined again.
fn parse_apple(raw: &str) -> Vec<StackFrame> {
    let joined = raw.split('\n').map(js_trim).collect::<Vec<_>>().join("\n");
    let Some(report) = parse_apple_crash_report(&joined) else {
        return Vec::new();
    };
    let Some(thread) = get_attributed_apple_thread(&report) else {
        return Vec::new();
    };
    thread
        .frames
        .iter()
        .map(|frame| StackFrame {
            // An empty name is none, as JavaScript's `frame.symbol || ...` reads it.
            function_name: frame
                .symbol
                .clone()
                .filter(|symbol| !symbol.is_empty())
                .unwrap_or_else(|| match frame.offset {
                    Some(offset) => format!("{} + {offset}", frame.binary_name),
                    None => frame.binary_name.clone(),
                }),
            file_name: frame.binary_name.clone(),
            line_number: Some(0),
            column_number: None,
            in_app: is_apple_app_frame(&report, frame),
        })
        .collect()
}

// ============================================================================
// MetricKit JSON Call Stack Tree -> Readable Apple Crash Report
// ============================================================================

/// One frame of a MetricKit call stack (Node's `MetricKitStackFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct MetricKitStackFrame {
    binary_name: String,
    binary_uuid: String,
    /// Bytes into the binary's text segment.
    offset: u64,
    /// Where the frame's code was in memory, when Apple's shape says.
    address: Option<u64>,
}

/// One call stack of a tree (Node's `MetricKitCallStack`), the innermost frame first.
#[derive(Debug, Clone, PartialEq, Eq)]
struct MetricKitCallStack {
    thread_attributed: bool,
    frames: Vec<MetricKitStackFrame>,
}

/// A value as Node's `readText` reads it: a string, trimmed; `""` for anything else.
fn metrickit_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| js_trim(text).to_string())
        .unwrap_or_default()
}

/// A value as Node's `readNonNegativeInteger` reads it: a number, or a string `Number` reads as
/// one, finite and not negative, floored.
fn metrickit_non_negative_integer(value: Option<&Value>) -> Option<u64> {
    let parsed = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => {
            let trimmed = js_trim(text);
            if trimmed.is_empty() {
                return None;
            }
            match trimmed
                .strip_prefix("0x")
                .or_else(|| trimmed.strip_prefix("0X"))
            {
                Some(hex) => u64::from_str_radix(hex, 16).ok()? as f64,
                None => trimmed.parse::<f64>().ok()?,
            }
        }
        _ => return None,
    };
    (parsed.is_finite() && parsed >= 0.0).then(|| parsed.floor() as u64)
}

/// One frame, its offset under `offset_key`; none without a binary or an offset (Node's
/// `readFrame`).
fn read_metrickit_frame(raw: &Value, offset_key: &str) -> Option<MetricKitStackFrame> {
    let raw = raw.as_object()?;
    let binary_name = metrickit_text(raw.get("binaryName"));
    let offset = metrickit_non_negative_integer(raw.get(offset_key))?;
    if binary_name.is_empty() {
        return None;
    }
    Some(MetricKitStackFrame {
        binary_name,
        binary_uuid: metrickit_text(raw.get("binaryUUID")),
        offset,
        address: metrickit_non_negative_integer(raw.get("address")),
    })
}

/// Apple's frames, each with its callers in `subFrames`: flattened depth first, a frame before
/// its subframes, so the innermost frame stays first (Node's `flattenAppleFrames`).
fn flatten_apple_frames(raw_frames: &[Value], into: &mut Vec<MetricKitStackFrame>, depth: usize) {
    for raw_frame in raw_frames {
        if into.len() >= MAX_METRICKIT_FRAMES_PER_STACK || depth > MAX_METRICKIT_DEPTH {
            return;
        }
        if let Some(frame) = read_metrickit_frame(raw_frame, "offsetIntoBinaryTextSegment") {
            into.push(frame);
        }
        if let Some(sub_frames) = raw_frame.get("subFrames").and_then(Value::as_array) {
            flatten_apple_frames(sub_frames, into, depth + 1);
        }
    }
}

/// One call stack, in either shape: opentelemetry-swift's own (2.5.2 and later,
/// `callStackFrames` with `offsetAddress`, flat) or Apple's (`callStackRootFrames` with
/// `offsetIntoBinaryTextSegment`, each frame's callers nested). Node's `readCallStack`.
fn read_metrickit_call_stack(raw: &Value) -> Option<MetricKitCallStack> {
    let raw = raw.as_object()?;
    let mut frames = Vec::new();
    if let Some(raw_frames) = raw.get("callStackFrames").and_then(Value::as_array) {
        for raw_frame in raw_frames {
            if frames.len() >= MAX_METRICKIT_FRAMES_PER_STACK {
                break;
            }
            if let Some(frame) = read_metrickit_frame(raw_frame, "offsetAddress") {
                frames.push(frame);
            }
        }
    } else {
        let raw_frames = raw.get("callStackRootFrames").and_then(Value::as_array)?;
        flatten_apple_frames(raw_frames, &mut frames, 0);
    }
    Some(MetricKitCallStack {
        thread_attributed: raw.get("threadAttributed") == Some(&Value::Bool(true)),
        frames,
    })
}

/// One frame as an unsymbolicated line of an Apple crash report (Node's `formatFrame`): the
/// runtime address and its binary's load address when Apple's shape gives the address, else the
/// binary and the offset.
fn format_metrickit_frame(frame: &MetricKitStackFrame, index: usize) -> String {
    let position = match frame.address {
        Some(address) if address >= frame.offset => format!(
            "0x{address:016x} 0x{:x} + {}",
            address - frame.offset,
            frame.offset
        ),
        _ => format!("{} + {}", frame.binary_name, frame.offset),
    };
    format!("{index:<4}{:<30} {position}", frame.binary_name)
}

/// Transforms a MetricKit JSON call stack tree into the text an Apple crash report draws an
/// unsymbolicated thread with (Node's `toReadableMetricKitStackTrace`,
/// `parseMetricKitCallStackTree` and `formatMetricKitCallStackTree`): the thread the diagnostic
/// is about first, then the others in their order, each keeping its own number, then the binary
/// images in the order they were first named. In either shape, with or without Apple's
/// `callStackTree` wrapper; `None` for anything else, a tree with no frame at all included, and
/// the caller keeps the text it had.
pub fn to_readable_metrickit_stack_trace(raw: &str, fault: MobileAppFaultKind) -> Option<String> {
    let trimmed = js_trim(raw);
    if !trimmed.starts_with('{')
        || !trimmed.ends_with('}')
        || trimmed.len() > MAX_METRICKIT_JSON_BYTES
    {
        return None;
    }
    let mut parsed: Value = serde_json::from_str(trimmed).ok()?;
    if parsed.get("callStackTree").is_some_and(Value::is_object) {
        parsed = parsed.get("callStackTree")?.clone();
    }
    let call_stacks: Vec<MetricKitCallStack> = parsed
        .get("callStacks")
        .and_then(Value::as_array)?
        .iter()
        .take(MAX_METRICKIT_STACKS)
        .filter_map(read_metrickit_call_stack)
        .collect();
    if call_stacks.iter().all(|stack| stack.frames.is_empty()) {
        return None;
    }
    let per_thread = parsed.get("callStackPerThread") != Some(&Value::Bool(false));

    let mut ordered: Vec<(usize, &MetricKitCallStack)> = call_stacks.iter().enumerate().collect();
    ordered.sort_by_key(|(index, stack)| (!stack.thread_attributed, *index));

    let mut blocks: Vec<String> = Vec::new();
    let mut images: Vec<(&str, &str)> = Vec::new();
    for (index, stack) in ordered {
        if stack.frames.is_empty() {
            continue;
        }
        let heading = if !per_thread {
            format!("Call stack {index}:")
        } else if !stack.thread_attributed {
            format!("Thread {index}:")
        } else if fault == MobileAppFaultKind::Hang {
            format!("Thread {index} Hung:")
        } else {
            format!("Thread {index} Crashed:")
        };
        let mut lines = vec![heading];
        for (frame_index, frame) in stack.frames.iter().enumerate() {
            lines.push(format_metrickit_frame(frame, frame_index));
            if !images.iter().any(|(name, _)| *name == frame.binary_name) {
                images.push((&frame.binary_name, &frame.binary_uuid));
            }
        }
        blocks.push(lines.join("\n"));
    }
    if !images.is_empty() {
        let mut image_lines = vec!["Binary Images:".to_string()];
        image_lines.extend(images.iter().map(|(name, uuid)| {
            if uuid.is_empty() {
                (*name).to_string()
            } else {
                format!("{name} <{uuid}>")
            }
        }));
        blocks.push(image_lines.join("\n"));
    }
    Some(blocks.join("\n\n"))
}

// ============================================================================
// Linear-Time Parsers for JS/V8, Python, Java, Go, Ruby, C#, PHP, Browser
// ============================================================================

fn parse_pos_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok()
}

/// Splits trailing `:line:col` -> `(file, line, col)`.
fn split_trailing_line_col(s: &str) -> Option<(&str, u32, u32)> {
    let (before_col, col_s) = s.rsplit_once(':')?;
    let col = parse_pos_u32(col_s)?;
    let (file, line_s) = before_col.rsplit_once(':')?;
    let line = parse_pos_u32(line_s)?;
    if file.is_empty() {
        return None;
    }
    Some((file, line, col))
}

/// Splits trailing `:line` -> `(file, line)`.
fn split_trailing_line(s: &str) -> Option<(&str, u32)> {
    let (file, line_s) = s.rsplit_once(':')?;
    let line = parse_pos_u32(line_s)?;
    if file.is_empty() {
        return None;
    }
    Some((file, line))
}

/// 2. JavaScript / V8 parser.
fn parse_javascript(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    for &line in lines {
        let Some(rest) = line.strip_prefix("at ") else {
            continue;
        };
        let rest = rest.trim_start();
        if rest.is_empty() {
            continue;
        }

        // Case A: `at eval (eval at <fn> (<file>:<line>:<col>), ...)`
        if let Some(eval_rest) = rest.strip_prefix("eval (eval at ") {
            if let Some(lparen) = eval_rest.find(" (") {
                let eval_fn = eval_rest[..lparen].trim();
                let after_lp = &eval_rest[lparen + 2..];
                if let Some(rparen) = after_lp.find(')') {
                    let loc = &after_lp[..rparen];
                    if !eval_fn.is_empty() {
                        if let Some((file, line_num, col_num)) = split_trailing_line_col(loc) {
                            frames.push(StackFrame {
                                function_name: format!("eval at {eval_fn}"),
                                file_name: file.to_string(),
                                line_number: Some(line_num),
                                column_number: Some(col_num),
                                in_app: is_app_code(file),
                            });
                            continue;
                        }
                    }
                }
            }
        }

        // Case B & C: `at <fn> (<file>:<line>:<col>)` or `at <fn> (<file>:<line>)`
        if let Some(stripped_end) = rest.strip_suffix(')') {
            if let Some(lparen) = stripped_end.rfind(" (") {
                let fn_name = stripped_end[..lparen].trim();
                let loc = stripped_end[lparen + 2..].trim();
                if !fn_name.is_empty() && !loc.is_empty() {
                    if let Some((file, line_num, col_num)) = split_trailing_line_col(loc) {
                        frames.push(StackFrame {
                            function_name: fn_name.to_string(),
                            file_name: file.to_string(),
                            line_number: Some(line_num),
                            column_number: Some(col_num),
                            in_app: is_app_code(file),
                        });
                        continue;
                    }
                    if let Some((file, line_num)) = split_trailing_line(loc) {
                        frames.push(StackFrame {
                            function_name: fn_name.to_string(),
                            file_name: file.to_string(),
                            line_number: Some(line_num),
                            column_number: None,
                            in_app: is_app_code(file),
                        });
                        continue;
                    }
                }
            }
        }

        // Case D: `at <file>:<line>:<col>` or `at <file>:<line>`
        if let Some((file, line_num, col_num)) = split_trailing_line_col(rest) {
            frames.push(StackFrame {
                function_name: "<anonymous>".to_string(),
                file_name: file.to_string(),
                line_number: Some(line_num),
                column_number: Some(col_num),
                in_app: is_app_code(file),
            });
            continue;
        }
        if !rest.contains(" (") {
            if let Some((file, line_num)) = split_trailing_line(rest) {
                frames.push(StackFrame {
                    function_name: "<anonymous>".to_string(),
                    file_name: file.to_string(),
                    line_number: Some(line_num),
                    column_number: None,
                    in_app: is_app_code(file),
                });
            }
        }
    }
    frames
}

/// 3. Python parser (`File "<file>", line <N>[, in <fn>]`).
fn parse_python(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    for &line in lines {
        let Some(rest) = line.strip_prefix("File ") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(after_q) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end_q) = after_q.find('"') else {
            continue;
        };
        let file = &after_q[..end_q];
        if file.is_empty() {
            continue;
        }
        let after_file = &after_q[end_q + 1..];
        let Some(after_comma) = after_file.strip_prefix(',') else {
            continue;
        };
        let after_comma = after_comma.trim_start();
        let Some(after_line_kw) = after_comma.strip_prefix("line ") else {
            continue;
        };
        let after_line_kw = after_line_kw.trim_start();
        let digits_end = after_line_kw
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_line_kw.len());
        let Some(line_num) = parse_pos_u32(&after_line_kw[..digits_end]) else {
            continue;
        };
        let tail = &after_line_kw[digits_end..];
        let function_name = if tail.is_empty() {
            "<module>".to_string()
        } else if let Some(in_part) = tail.strip_prefix(',') {
            let in_part = in_part.trim_start();
            let Some(fn_raw) = in_part.strip_prefix("in ") else {
                continue;
            };
            let fn_name = fn_raw.trim();
            if fn_name.is_empty() {
                "<module>".to_string()
            } else {
                fn_name.to_string()
            }
        } else {
            continue;
        };
        frames.push(StackFrame {
            function_name,
            file_name: file.to_string(),
            line_number: Some(line_num),
            column_number: None,
            in_app: is_app_code(file),
        });
    }
    frames
}

fn is_java_method_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'$' | b'<' | b'>' | b'/' | b'@' | b'-')
}

fn is_java_file_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.')
}

/// 4. Java parser.
fn parse_java(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    for &line in lines {
        let Some(rest) = line.strip_prefix("at ") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(stripped) = rest.strip_suffix(')') else {
            continue;
        };
        let Some(lparen) = stripped.find('(') else {
            continue;
        };
        let method = &stripped[..lparen];
        let loc = &stripped[lparen + 1..];
        if method.is_empty() || !method.bytes().all(is_java_method_char) {
            continue;
        }
        // Java 9+ module-qualified frames look like `java.base/java.lang.Thread.run`.
        let method_for_app_check = method.rsplit_once('/').map_or(method, |(_, m)| m);
        if loc == "Native Method" {
            frames.push(StackFrame {
                function_name: method.to_string(),
                file_name: "Native Method".to_string(),
                line_number: Some(0),
                column_number: None,
                in_app: false,
            });
            continue;
        }
        if loc == "Unknown Source" {
            frames.push(StackFrame {
                function_name: method.to_string(),
                file_name: "Unknown Source".to_string(),
                line_number: Some(0),
                column_number: None,
                in_app: is_app_code(method_for_app_check),
            });
            continue;
        }
        if let Some((file, line_num)) = split_trailing_line(loc) {
            if file.bytes().all(is_java_file_char) {
                frames.push(StackFrame {
                    function_name: method.to_string(),
                    file_name: file.to_string(),
                    line_number: Some(line_num),
                    column_number: None,
                    in_app: is_app_code(method_for_app_check),
                });
            }
        }
    }
    frames
}

/// Strips trailing Go call arguments `(...)` while preserving receiver syntax `main.(*Server).handle`.
fn without_go_arguments(line: &str) -> &str {
    if !line.ends_with(')') {
        return line;
    }
    if let Some(lparen) = line.rfind('(') {
        let inner = &line[lparen + 1..line.len() - 1];
        if !inner.contains(')') {
            return &line[..lparen];
        }
    }
    line
}

/// 5. Go parser.
fn parse_go(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    for (i, &line) in lines.iter().enumerate() {
        if line.starts_with("goroutine ") {
            continue;
        }
        let Some(go_idx) = line.find(".go:") else {
            continue;
        };
        let file = &line[..go_idx + 3];
        if file.is_empty() {
            continue;
        }
        let after_colon = &line[go_idx + 4..];
        let digits_end = after_colon
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_colon.len());
        let Some(line_num) = parse_pos_u32(&after_colon[..digits_end]) else {
            continue;
        };
        let tail = after_colon[digits_end..].trim();
        let tail_ok = tail.is_empty()
            || tail
                .strip_prefix("+0x")
                .is_some_and(|hex| !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()));
        if !tail_ok {
            continue;
        }
        let func = if i > 0 {
            let prev = lines[i - 1];
            if prev.is_empty() || prev.starts_with("goroutine ") {
                "<unknown>"
            } else {
                let stripped = without_go_arguments(prev).trim();
                if stripped.is_empty() {
                    "<unknown>"
                } else {
                    stripped
                }
            }
        } else {
            "<unknown>"
        };
        frames.push(StackFrame {
            function_name: func.to_string(),
            file_name: file.to_string(),
            line_number: Some(line_num),
            column_number: None,
            in_app: is_app_code(file),
        });
    }
    frames
}

/// 6. Ruby parser (`[from ]<file>:<line>:in `<fn>'[: msg]`).
fn parse_ruby(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    for &raw_line in lines {
        let line = raw_line
            .strip_prefix("from ")
            .map(str::trim_start)
            .unwrap_or(raw_line);
        let Some(in_idx) = line.find(":in ") else {
            continue;
        };
        let left = &line[..in_idx];
        let Some((file, line_num)) = split_trailing_line(left) else {
            continue;
        };
        let after_in = line[in_idx + 4..].trim_start();
        let Some(after_open_q) = after_in
            .strip_prefix('`')
            .or_else(|| after_in.strip_prefix('\''))
        else {
            continue;
        };
        // First try with trailing `: <message>` (`readRubyFrameWithMessage`)
        let fn_name = if let Some(msg_sep) = after_open_q.find("': ") {
            &after_open_q[..msg_sep]
        } else if let Some(stripped) = after_open_q.strip_suffix('\'') {
            stripped
        } else {
            continue;
        };
        if fn_name.is_empty() {
            continue;
        }
        frames.push(StackFrame {
            function_name: fn_name.to_string(),
            file_name: file.to_string(),
            line_number: Some(line_num),
            column_number: None,
            in_app: is_app_code(file),
        });
    }
    frames
}

fn is_csharp_method_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'<' | b'>' | b'+')
}

/// 7. C# / .NET parser.
fn parse_csharp(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    for &line in lines {
        let Some(rest) = line.strip_prefix("at ") else {
            continue;
        };
        let rest = rest.trim_start();
        // Case A: `at <method> in <file>:line <N>`
        if let Some(line_kw_idx) = rest.rfind(":line ") {
            let line_num_str = rest[line_kw_idx + 6..].trim();
            if let Some(line_num) = parse_pos_u32(line_num_str) {
                let before_line = &rest[..line_kw_idx];
                if let Some(in_idx) = before_line.rfind(" in ") {
                    let method = before_line[..in_idx].trim();
                    let file = before_line[in_idx + 4..].trim();
                    if !method.is_empty() && !file.is_empty() {
                        frames.push(StackFrame {
                            function_name: method.to_string(),
                            file_name: file.to_string(),
                            line_number: Some(line_num),
                            column_number: None,
                            in_app: is_app_code(method),
                        });
                        continue;
                    }
                }
            }
        }
        // Case B: `at <Method>(<args>)`
        if let Some(lparen) = rest.find('(') {
            if rest.ends_with(')') {
                let before = &rest[..lparen];
                if !before.is_empty() && before.bytes().all(is_csharp_method_char) {
                    frames.push(StackFrame {
                        function_name: rest.to_string(),
                        file_name: String::new(),
                        line_number: Some(0),
                        column_number: None,
                        in_app: is_app_code(rest),
                    });
                }
            }
        }
    }
    frames
}

/// 8. PHP parser (`#0 /path/file.php(42): Class->method()` and `#N {main}`).
fn parse_php(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    for &line in lines {
        let Some(after_hash) = line.strip_prefix('#') else {
            continue;
        };
        let digits_end = after_hash
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_hash.len());
        if digits_end == 0 {
            continue;
        }
        let rest = after_hash[digits_end..].trim_start();
        if rest == "{main}" {
            frames.push(StackFrame {
                function_name: "{main}".to_string(),
                file_name: String::new(),
                line_number: Some(0),
                column_number: None,
                in_app: true,
            });
            continue;
        }
        let Some(colon_idx) = rest.find("): ") else {
            continue;
        };
        let left = &rest[..colon_idx];
        let call = rest[colon_idx + 3..].trim();
        let Some(lparen) = left.rfind('(') else {
            continue;
        };
        let file = &left[..lparen];
        let Some(line_num) = parse_pos_u32(&left[lparen + 1..]) else {
            continue;
        };
        if file.is_empty() || call.is_empty() {
            continue;
        }
        let fn_name = call.strip_suffix("()").unwrap_or(call);
        frames.push(StackFrame {
            function_name: fn_name.to_string(),
            file_name: file.to_string(),
            line_number: Some(line_num),
            column_number: None,
            in_app: is_app_code(file),
        });
    }
    frames
}

struct BrowserRegexes {
    func_name: Option<Regex>,
    eval_introducer: Option<Regex>,
    source_scheme: Option<Regex>,
    bare_authority: Option<Regex>,
    script_ext: Option<Regex>,
}

fn browser_regexes() -> &'static BrowserRegexes {
    static RE: OnceLock<BrowserRegexes> = OnceLock::new();
    RE.get_or_init(|| BrowserRegexes {
        func_name: Regex::new(
            r"^(?:[A-Za-z][A-Za-z0-9 ]{0,31}\*)?(?:(?:global|module|eval|function) code|(?:get|set|bound) [^\s:]{1,200}|[^\s:]{1,256})?$",
        )
        .ok(),
        eval_introducer: Regex::new(r" line (\d{1,9}) > ").ok(),
        source_scheme: Regex::new(
            r"(?i)^(?:https?|file|blob|data|webpack(?:-internal)?|moz-extension|chrome-extension|safari-web-extension|safari-extension|ms-browser-extension|resource|chrome|about|jar|view-source|capacitor|ionic|wasm):",
        )
        .ok(),
        bare_authority: Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]{0,31}://[^/]*$").ok(),
        script_ext: Regex::new(
            r"(?i)\.(?:m?js|cjs|jsx|m?ts|tsx|html?|vue|svelte|astro)(?:[?#]|$)",
        )
        .ok(),
    })
}

fn matches_opt(re: &Option<Regex>, s: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(s))
}

/// 9. Firefox / Safari parser (`fn@https://app.example/main.js:12:34`), always evaluated LAST.
fn parse_javascript_browser(lines: &[&str]) -> Vec<StackFrame> {
    let re = browser_regexes();
    let mut frames = Vec::new();
    let mut anchor_count = 0usize;

    for &line in lines {
        if line.is_empty() || line.len() > MAX_BROWSER_LINE_LEN || line.starts_with("at ") {
            continue;
        }
        let mut search_from = 0usize;
        let mut splits = 0usize;
        while splits < MAX_BROWSER_AT_SPLITS {
            let Some(rel_at) = line[search_from..].find('@') else {
                break;
            };
            let at_idx = search_from + rel_at;
            search_from = at_idx + 1;
            splits += 1;

            let fn_raw = &line[..at_idx];
            let source = &line[at_idx + 1..];
            if fn_raw.len() > 256 || !matches_opt(&re.func_name, fn_raw) {
                continue;
            }
            let display_fn = if fn_raw.is_empty() {
                "<anonymous>".to_string()
            } else {
                fn_raw.to_string()
            };

            if source == "[native code]" || source == "[wasm code]" {
                frames.push(StackFrame {
                    function_name: display_fn,
                    file_name: source.to_string(),
                    line_number: Some(0),
                    column_number: None,
                    in_app: false,
                });
                break;
            }

            let (mut file_part, mut line_num, mut col_num) =
                if let Some((f, l, c)) = split_trailing_line_col(source) {
                    (f, l, Some(c))
                } else if let Some((f, l)) = split_trailing_line(source) {
                    (f, l, None)
                } else {
                    continue;
                };

            let mut from_eval_introducer = false;
            if let Some(ref eval_re) = re.eval_introducer {
                let mut caps = eval_re.create_captures();
                eval_re.captures(file_part, &mut caps);
                if let (Some(full), Some(num_span)) = (caps.get_match(), caps.get_group(1)) {
                    if let Ok(intro_line) = file_part[num_span.start..num_span.end].parse::<u32>() {
                        line_num = intro_line;
                        col_num = None;
                        file_part = &file_part[..full.start()];
                        from_eval_introducer = true;
                    }
                }
            }

            if line_num < 1 {
                continue;
            }
            if file_part == "self-hosted" {
                frames.push(StackFrame {
                    function_name: display_fn,
                    file_name: "self-hosted".to_string(),
                    line_number: Some(line_num),
                    column_number: col_num,
                    in_app: false,
                });
                break;
            }

            if !matches_opt(&re.source_scheme, file_part)
                || matches_opt(&re.bare_authority, file_part)
            {
                continue;
            }
            if col_num.is_none() && !from_eval_introducer && !matches_opt(&re.script_ext, file_part)
            {
                continue;
            }

            anchor_count += 1;
            frames.push(StackFrame {
                function_name: display_fn,
                file_name: file_part.to_string(),
                line_number: Some(line_num),
                column_number: col_num,
                in_app: is_app_code(file_part),
            });
            break;
        }
    }

    if anchor_count == 0 {
        return Vec::new();
    }
    frames
}

/// Parses a stack trace across all 9 supported languages (Apple, JS/V8, Python, Java,
/// Go, Ruby, C#, PHP, Firefox/Safari), keeping the parser with the strictly largest
/// number of frames (ties keep the earlier parser, matching Node's `StackTraceParser`).
pub fn parse_stack_trace_all_languages(stack_trace: &str) -> Vec<StackFrame> {
    if stack_trace.trim().is_empty() {
        return Vec::new();
    }
    let lines: Vec<&str> = stack_trace.lines().map(str::trim).collect();

    let mut best = parse_apple(stack_trace);

    let candidates = [
        parse_javascript(&lines),
        parse_python(&lines),
        parse_java(&lines),
        parse_go(&lines),
        parse_ruby(&lines),
        parse_csharp(&lines),
        parse_php(&lines),
        parse_javascript_browser(&lines),
    ];
    for candidate in candidates {
        if candidate.len() > best.len() {
            best = candidate;
        }
    }

    best
}

// ============================================================================
// Raw Log Body Pre-Check & Header Parsing (`LogExceptionText.ts`, `LogExceptionExtractor.ts`)
// ============================================================================

struct LogBodyRegexes {
    panic: Option<Regex>,
    goroutine: Option<Regex>,
    browser_frame: Option<Regex>,
    at_frame: Option<Regex>,
    python_frame: Option<Regex>,
    typed_error_anywhere: Option<Regex>,
    typed_error_line: Option<Regex>,
    java_thread_prefix: Option<Regex>,
    qualified_type: Option<Regex>,
}

fn log_body_regexes() -> &'static LogBodyRegexes {
    static RE: OnceLock<LogBodyRegexes> = OnceLock::new();
    RE.get_or_init(|| LogBodyRegexes {
        panic: Regex::new(r"\bpanic:\s").ok(),
        goroutine: Regex::new(r"goroutine\s+\d+\s+\[").ok(),
        browser_frame: Regex::new(
            r"(?:^|\n)[^@:\n]{0,256}@[A-Za-z][A-Za-z0-9+.-]{0,31}:[^\s]{1,2048}:\d{1,9}",
        )
        .ok(),
        at_frame: Regex::new(r"\n[ \t]+at[ \t]+[^\n]+:\d+").ok(),
        python_frame: Regex::new(r#"\n[ \t]*File[ \t]+"[^"]+",[ \t]+line[ \t]+\d+"#).ok(),
        typed_error_anywhere: Regex::new(r"\b[A-Za-z_][\w.$]*(?:Exception|Error)\b").ok(),
        typed_error_line: Regex::new(
            r"^((?:[A-Za-z_][\w.$]*)?(?:Error|Exception|Warning|Fault))(?::\s*([\s\S]*))?$",
        )
        .ok(),
        java_thread_prefix: Regex::new(r#"^Exception in thread\s+"[^"]*"\s+(.*)$"#).ok(),
        qualified_type: Regex::new(r"^([A-Za-z_][\w.$]*\.[A-Za-z_][\w.$]*):\s*(.*)$").ok(),
    })
}

/// Fast linear-time pre-check (`looksLikeStackTrace` in `LogExceptionText.ts`).
pub fn looks_like_stack_trace(body: &str) -> bool {
    if body.is_empty() {
        return false;
    }
    if body.contains("Traceback (most recent call last)") {
        return true;
    }
    let re = log_body_regexes();
    matches_opt(&re.panic, body)
        || matches_opt(&re.goroutine, body)
        || matches_opt(&re.browser_frame, body)
        || matches_opt(&re.at_frame, body)
        || matches_opt(&re.python_frame, body)
        || matches_opt(&re.typed_error_anywhere, body)
        || body.contains("Thread 0 Crashed:")
        || body.contains("Last Exception Backtrace:")
}

fn match_typed_error_line(line: &str) -> Option<(String, String)> {
    let re = log_body_regexes().typed_error_line.as_ref()?;
    let mut caps = re.create_captures();
    re.captures(line, &mut caps);
    let ty = caps.get_group(1)?;
    let exception_type = line[ty.start..ty.end].to_string();
    let message = caps
        .get_group(2)
        .map(|m| line[m.start..m.end].trim().to_string())
        .unwrap_or_default();
    Some((exception_type, message))
}

/// Extracts `(exception_type, message)` from a raw stack-trace log body (`parseHeader`).
pub fn parse_log_error_header(body: &str) -> (String, String) {
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let Some(&first) = lines.first() else {
        return (String::new(), String::new());
    };

    // 1. Python traceback: scan upward from bottom for typed error line.
    if first.starts_with("Traceback (most recent call last):") {
        for &line in lines.iter().rev() {
            if let Some(pair) = match_typed_error_line(line) {
                return pair;
            }
        }
        return (
            String::new(),
            lines.last().copied().unwrap_or(first).to_string(),
        );
    }

    // 2. Strip Java `Exception in thread "..." ` prefix.
    let effective_first = log_body_regexes()
        .java_thread_prefix
        .as_ref()
        .and_then(|re| {
            let mut caps = re.create_captures();
            re.captures(first, &mut caps);
            caps.get_group(1).map(|m| first[m.start..m.end].trim())
        })
        .unwrap_or(first);

    // 3. Go `panic: ...`
    if let Some(rest) = effective_first.strip_prefix("panic:") {
        return ("panic".to_string(), rest.trim().to_string());
    }

    // 4. Typed Error/Exception/Warning/Fault
    if let Some(pair) = match_typed_error_line(effective_first) {
        return pair;
    }

    // 5. Qualified dotted type `pkg.Type: message`
    if let Some(re) = log_body_regexes().qualified_type.as_ref() {
        let mut caps = re.create_captures();
        re.captures(effective_first, &mut caps);
        if let Some(ty) = caps.get_group(1) {
            let msg = caps
                .get_group(2)
                .map(|m| effective_first[m.start..m.end].trim().to_string())
                .unwrap_or_default();
            return (effective_first[ty.start..ty.end].to_string(), msg);
        }
    }

    // 6. Fallback: first non-empty line as message.
    (String::new(), effective_first.to_string())
}

/// Truncates `s` to at most `max_chars` Unicode scalar values on a valid UTF-8 boundary.
pub fn clamp_str(s: &str, max_chars: usize) -> String {
    if s.len() <= max_chars {
        return s.to_string();
    }
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => s[..byte_idx].to_string(),
        None => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_languages_and_edge_cases() {
        assert!(parse_stack_trace_all_languages("   \n  ").is_empty());

        // JavaScript / V8: eval, line-only, anonymous line-only, blank at.
        let js = "\
Error: boom
    at
    at eval (eval at runExpr (/app/eval.js:12:4), <anonymous>:1:1)
    at namedNoCol (/app/src/a.js:42)
    at /app/src/anon.js:99
    at /app/src/anon2.js:10:5";
        let js_frames = parse_stack_trace_all_languages(js);
        assert_eq!(js_frames.len(), 4);
        assert_eq!(js_frames[0].function_name, "eval at runExpr");
        assert_eq!(js_frames[1].column_number, None);
        assert_eq!(js_frames[2].function_name, "<anonymous>");

        // Python: missing quotes, empty file, missing comma/line/digits, no `in`, empty `in`, bad tail.
        let py = "\
Traceback (most recent call last):
  File noquote
  File \"\", line 1
  File \"/app/a.py\" line 1
  File \"/app/a.py\", ln 1
  File \"/app/a.py\", line abc
  File \"/app/a.py\", line 10
  File \"/app/b.py\", line 11, bad
  File \"/app/c.py\", line 12, in
  File \"/app/d.py\", line 13, in handler
  File \"/app/e.py\", line 14 garbage";
        let py_frames = parse_stack_trace_all_languages(py);
        assert_eq!(py_frames.len(), 2);
        assert_eq!(py_frames[0].function_name, "<module>");
        assert_eq!(py_frames[1].function_name, "handler");

        // Java: Native Method, Unknown Source, module-qualified, bad line.
        let java = "\
Exception in thread \"main\" java.lang.RuntimeException: fail
    at java.base/java.lang.Thread.run(Native Method)
    at com.acme.App.run(Unknown Source)
    at com.acme.App.main(App.java:42)
    at no_parens_here)";
        let java_frames = parse_stack_trace_all_languages(java);
        assert_eq!(java_frames.len(), 3);
        assert_eq!(java_frames[0].file_name, "Native Method");
        assert!(!java_frames[0].in_app);
        assert_eq!(java_frames[1].file_name, "Unknown Source");

        // Go: goroutine, missing prev, receiver without trailing args, bad hex tail.
        let go_trace = "\
/app/first.go:10
goroutine 1 [running]:
/app/after_goroutine.go:20
main.(*Server).handle(0xc0001)
\t/app/server.go:30 +0x1a4
main.badTail()
\t/app/bad.go:40 +0xZZZ
()
\t/app/emptyfn.go:50";
        let go_frames = parse_stack_trace_all_languages(go_trace);
        assert_eq!(go_frames.len(), 4);
        assert_eq!(go_frames[0].function_name, "<unknown>");
        assert_eq!(go_frames[1].function_name, "<unknown>");
        assert_eq!(go_frames[2].function_name, "main.(*Server).handle");
        assert_eq!(go_frames[3].function_name, "<unknown>");

        // Ruby: `from `, single quote, trailing `: msg`, malformed lines.
        let ruby = "\
/app/a.rb:10:in `foo': something broke
from /app/b.rb:20:in 'bar'
/app/c.rb:bad:in `x'
/app/d.rb:30:in noquote
/app/e.rb:40:in `unterminated
/app/f.rb:50:in `' ";
        let ruby_frames = parse_stack_trace_all_languages(ruby);
        assert_eq!(ruby_frames.len(), 2);
        assert_eq!(ruby_frames[0].function_name, "foo");
        assert_eq!(ruby_frames[1].function_name, "bar");

        // C#: file+line and method-only.
        let csharp = "\
   at MyApp.Orders.Create(String id) in /src/Orders.cs:line 88
   at MyApp.Orders.Save()";
        let cs_frames = parse_stack_trace_all_languages(csharp);
        assert_eq!(cs_frames.len(), 2);
        assert_eq!(cs_frames[0].line_number, Some(88));
        assert_eq!(cs_frames[1].file_name, "");

        // PHP: normal, `{main}`, malformed.
        let php = "\
#0 /var/www/app.php(42): App\\Ctrl->index()
#1 {main}
#x bad
#2 missing_colon
#3 /var/www/no_paren): foo()
#4 /var/www/bad_line(abc): foo()
#5 (10): ";
        let php_frames = parse_stack_trace_all_languages(php);
        assert_eq!(php_frames.len(), 2);
        assert_eq!(php_frames[0].function_name, "App\\Ctrl->index");
        assert_eq!(php_frames[1].function_name, "{main}");

        // Browser (Firefox/Safari): native/wasm, self-hosted, eval introducer, line-only script ext,
        // bare authority rejected, anchor_count == 0 rejected.
        let browser = "\
foo@[native code]
bar@self-hosted:10:2
evalFn@https://app.example/main.js line 5 > eval:1:1
click@https://app.example/app.js:99
@https://app.example/chunk.js:12:34
bad@https://example.com:80
bad2@https://app.example/noext:10";
        let b_frames = parse_stack_trace_all_languages(browser);
        assert!(b_frames.len() >= 4);
        assert_eq!(b_frames[0].file_name, "[native code]");
        assert_eq!(b_frames[1].file_name, "self-hosted");
        assert_eq!(b_frames[2].line_number, Some(5));
        assert!(parse_stack_trace_all_languages("only@[native code]").is_empty());
    }

    #[test]
    fn looks_like_stack_trace_header_parsing_and_clamp_str_cover_all_branches() {
        assert!(!looks_like_stack_trace(""));
        assert!(looks_like_stack_trace(
            "Traceback (most recent call last):\n  x"
        ));
        assert!(looks_like_stack_trace("panic: runtime error"));
        assert!(looks_like_stack_trace("goroutine 1 [running]:"));
        assert!(looks_like_stack_trace("Thread 0 Crashed:"));
        assert!(looks_like_stack_trace("Last Exception Backtrace:"));
        assert!(looks_like_stack_trace("TypeError: undefined"));

        assert_eq!(
            parse_log_error_header("   \n  "),
            ("".to_string(), "".to_string())
        );
        assert_eq!(
            parse_log_error_header("Traceback (most recent call last):\n  plain line"),
            ("".to_string(), "plain line".to_string())
        );
        assert_eq!(
            parse_log_error_header("Traceback (most recent call last):\n  ValueError: bad"),
            ("ValueError".to_string(), "bad".to_string())
        );
        assert_eq!(
            parse_log_error_header(
                "Exception in thread \"main\" java.lang.NullPointerException: nope"
            ),
            (
                "java.lang.NullPointerException".to_string(),
                "nope".to_string()
            )
        );
        assert_eq!(
            parse_log_error_header("panic: nil pointer dereference"),
            ("panic".to_string(), "nil pointer dereference".to_string())
        );
        assert_eq!(
            parse_log_error_header("pkg.CustomType: failed"),
            ("pkg.CustomType".to_string(), "failed".to_string())
        );
        assert_eq!(
            parse_log_error_header("plain error line without type"),
            ("".to_string(), "plain error line without type".to_string())
        );

        assert_eq!(clamp_str("hello", 10), "hello");
        assert_eq!(clamp_str("héllo", 2), "hé");
        assert_eq!(clamp_str("éé", 3), "éé");
    }
}
