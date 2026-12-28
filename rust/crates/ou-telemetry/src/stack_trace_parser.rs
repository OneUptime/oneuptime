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
use crate::js_pattern::JsPattern;
use crate::swift_demangle::js_trim;
use ou_config::js::{is_whitespace, utf16_len, utf16_prefix};
use ou_config::js_json::{parse_levels, JsValue};
use regex_automata::meta::Regex;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

/// Maximum browser stack-trace line length parsed, in UTF-16 code units as Node counts.
const MAX_BROWSER_LINE_LEN: usize = 4096;
/// The longest function name of a browser's frame, counted the same.
const MAX_BROWSER_FUNCTION_LEN: usize = 256;
/// Maximum `@` split attempts per browser stack-trace line.
const MAX_BROWSER_AT_SPLITS: usize = 8;
/// How much of a raw log body is searched for a stack trace, in UTF-16 code units (16 Ki).
pub const MAX_LOG_BODY_PARSE_LEN: usize = 16 * 1024;
/// Maximum stored stack trace length, in UTF-16 code units (64 Ki).
pub const MAX_STORED_STACK_TRACE_LEN: usize = 64 * 1024;
/// Maximum stored exception message length, in UTF-16 code units.
pub const MAX_EXTRACTED_MESSAGE_LEN: usize = 1024;
/// Maximum MetricKit JSON payload size parsed (2 MiB).
const MAX_METRICKIT_JSON_BYTES: usize = 2 * 1024 * 1024;
/// Maximum MetricKit call stacks converted.
const MAX_METRICKIT_STACKS: usize = 256;
/// Maximum MetricKit frames per stack.
const MAX_METRICKIT_FRAMES_PER_STACK: usize = 512;
/// Maximum MetricKit frame recursion depth.
const MAX_METRICKIT_DEPTH: usize = 512;
/// How deep the JSON of such a tree nests at most: in Apple's shape a frame is two levels further in
/// than the one that it called, and the first one six levels in.
const MAX_METRICKIT_LEVELS: usize = 2 * MAX_METRICKIT_DEPTH + 6;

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

/// A crash of a mobile app, as OpenTelemetry's Android SDK names it.
pub const APP_CRASH_EVENT_NAME: &str = "app.crash";

/// What Android ends an app for that does not answer.
pub const DEVICE_ANR_EVENT_NAME: &str = "device.anr";

/// The event names each fault is reported under, in every SDK OneUptime reads
/// (`MOBILE_APP_FAULT_EVENT_NAMES`), in Node's order of the kinds.
const MOBILE_APP_FAULT_EVENT_NAMES: &[(MobileAppFaultKind, &[&str])] = &[
    (
        MobileAppFaultKind::Crash,
        &[
            APP_CRASH_EVENT_NAME,
            "device.crash",
            METRICKIT_CRASH_EVENT_NAME,
        ],
    ),
    (MobileAppFaultKind::Anr, &[DEVICE_ANR_EVENT_NAME]),
    (MobileAppFaultKind::Hang, &[METRICKIT_HANG_EVENT_NAME]),
];

/// Every name a mobile app's crash, ANR or hang is reported under, whatever it is. An occurrence
/// of one keeps it in its [`LOG_EVENT_NAME_ATTRIBUTE`].
pub fn mobile_app_fault_event_names() -> impl Iterator<Item = &'static str> {
    let of_kinds = MOBILE_APP_FAULT_EVENT_NAMES.iter();
    of_kinds.flat_map(|(_, names)| names.iter().copied())
}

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
    r"/lib/python[0-9]+\.[0-9]+/",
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
    r"/ruby/[0-9]+\.[0-9]+\.[0-9]+/",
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
fn parse_apple(lines: &[&str]) -> Vec<StackFrame> {
    let Some(report) = parse_apple_crash_report(&lines.join("\n")) else {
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
fn metrickit_text(value: Option<&JsValue>) -> String {
    value
        .and_then(JsValue::as_str)
        .map(|text| js_trim(text).to_string())
        .unwrap_or_default()
}

/// A value as Node's `readNonNegativeInteger` reads it: a number, or a string `Number` reads as
/// one, finite and not negative, floored.
fn metrickit_non_negative_integer(value: Option<&JsValue>) -> Option<u64> {
    let parsed = match value? {
        JsValue::Number(number) => *number,
        JsValue::String(text) => {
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
fn read_metrickit_frame(raw: &JsValue, offset_key: &str) -> Option<MetricKitStackFrame> {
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
fn flatten_apple_frames(raw_frames: &[JsValue], into: &mut Vec<MetricKitStackFrame>, depth: usize) {
    for raw_frame in raw_frames {
        if into.len() >= MAX_METRICKIT_FRAMES_PER_STACK || depth > MAX_METRICKIT_DEPTH {
            return;
        }
        if let Some(frame) = read_metrickit_frame(raw_frame, "offsetIntoBinaryTextSegment") {
            into.push(frame);
        }
        if let Some(sub_frames) = raw_frame.get("subFrames").and_then(JsValue::as_array) {
            flatten_apple_frames(sub_frames, into, depth + 1);
        }
    }
}

/// One call stack, in either shape: opentelemetry-swift's own (2.5.2 and later,
/// `callStackFrames` with `offsetAddress`, flat) or Apple's (`callStackRootFrames` with
/// `offsetIntoBinaryTextSegment`, each frame's callers nested). Node's `readCallStack`.
fn read_metrickit_call_stack(raw: &JsValue) -> Option<MetricKitCallStack> {
    let raw = raw.as_object()?;
    let mut frames = Vec::new();
    if let Some(raw_frames) = raw.get("callStackFrames").and_then(JsValue::as_array) {
        for raw_frame in raw_frames {
            if frames.len() >= MAX_METRICKIT_FRAMES_PER_STACK {
                break;
            }
            if let Some(frame) = read_metrickit_frame(raw_frame, "offsetAddress") {
                frames.push(frame);
            }
        }
    } else {
        let raw_frames = raw.get("callStackRootFrames").and_then(JsValue::as_array)?;
        flatten_apple_frames(raw_frames, &mut frames, 0);
    }
    Some(MetricKitCallStack {
        thread_attributed: raw.get("threadAttributed") == Some(&JsValue::Bool(true)),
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
    let parsed = parse_levels(trimmed, MAX_METRICKIT_LEVELS)?;
    let wrapped = parsed.get("callStackTree");
    let tree = wrapped
        .filter(|tree| tree.as_object().is_some())
        .unwrap_or(&parsed);
    let call_stacks: Vec<MetricKitCallStack> = tree
        .get("callStacks")
        .and_then(JsValue::as_array)?
        .iter()
        .take(MAX_METRICKIT_STACKS)
        .filter_map(read_metrickit_call_stack)
        .collect();
    if call_stacks.iter().all(|stack| stack.frames.is_empty()) {
        return None;
    }
    let per_thread = tree.get("callStackPerThread") != Some(&JsValue::Bool(false));

    let mut ordered: Vec<(usize, &MetricKitCallStack)> = call_stacks.iter().enumerate().collect();
    ordered.sort_by_key(|(index, stack)| (!stack.thread_attributed, *index));

    let mut blocks: Vec<String> = Vec::new();
    let mut images: Vec<(&str, &str)> = Vec::new();
    let mut with_image: HashSet<&str> = HashSet::new();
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
            if with_image.insert(&frame.binary_name) {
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
// The lines of JS/V8, Python, Java, Go, Ruby, C#, PHP and browsers
// ============================================================================

/// What every frame of the JDK's own code starts with that Node took for the application's
/// (`jdk.internal.reflect.GeneratedMethodAccessor112.invoke`).
const JDK_FRAME_PREFIX: &str = "jdk.";
/// Where Java says a frame is that the JVM itself runs.
const JAVA_NATIVE_METHOD: &str = "Native Method";

/// The patterns Node reads a line of a stack trace with (`StackTraceParser.ts`, and for those its
/// `StackFrameLines.ts` reads by hand, the pattern each reader there stands for).
struct FramePatterns {
    v8_eval: JsPattern,
    v8: JsPattern,
    v8_without_column: JsPattern,
    v8_without_function: JsPattern,
    python: JsPattern,
    java: JsPattern,
    go: JsPattern,
    ruby_with_message: JsPattern,
    ruby: JsPattern,
    csharp: JsPattern,
    csharp_without_file: JsPattern,
    php: JsPattern,
    php_main: JsPattern,
}

fn frame_patterns() -> &'static FramePatterns {
    static PATTERNS: OnceLock<FramePatterns> = OnceLock::new();
    let pattern = |source| JsPattern::new(source, "");
    PATTERNS.get_or_init(|| FramePatterns {
        v8_eval: pattern(r"^at\s+eval\s+\(eval\s+at\s+(.+?)\s+\((.+?):(\d+):(\d+)\)"),
        v8: pattern(r"^at\s+(.+?)\s+\((.+?):(\d+):(\d+)\)$"),
        v8_without_column: pattern(r"^at\s+(.+?)\s+\((.+?):(\d+)\)$"),
        v8_without_function: pattern(r"^at\s+(.+?):(\d+):(\d+)$"),
        python: pattern(r#"^File\s+"(.+?)",\s+line\s+(\d+)(?:,\s+in\s+(.+))?$"#),
        java: pattern(r"^at\s+([\w.$<>]+)\((?:([\w.]+):(\d+)|(Native Method|Unknown Source))\)$"),
        go: pattern(r"^(.+\.go):(\d+)\s*(?:\+0x[0-9a-f]+)?$"),
        ruby_with_message: pattern(r"^(.+?):(\d+):in\s+[`'](.+?)': "),
        ruby: pattern(r"^(.+?):(\d+):in\s+[`'](.+?)'$"),
        csharp: pattern(r"^at\s+(.+?)\s+in\s+(.+?):line\s+(\d+)$"),
        csharp_without_file: pattern(r"^at\s+([\w.<>+]+\(.*?\))$"),
        php: pattern(r"^#\d+\s+(.+?)\((\d+)\):\s+(.+)$"),
        php_main: pattern(r"^#\d+\s+\{main\}$"),
    })
}

/// A frame at `line` of `file`, `column` the digits of its column or none. A number too large to
/// be one is not known.
fn frame(function: &str, file: &str, line: &str, column: &str, in_app: bool) -> StackFrame {
    StackFrame {
        function_name: function.to_string(),
        file_name: file.to_string(),
        line_number: line.parse().ok(),
        column_number: column.parse().ok(),
        in_app,
    }
}

/// A line of Node.js or Chrome: `at fn (file:line:col)`, also without the column or the function.
fn read_v8_frame(line: &str) -> Option<StackFrame> {
    let patterns = frame_patterns();
    if let Some([_, function, file, at, column]) = patterns.v8_eval.groups(line) {
        let function = format!("eval at {function}");
        return Some(frame(&function, file, at, column, is_app_code(file)));
    }
    if let Some([_, function, file, at, column]) = patterns.v8.groups(line) {
        return Some(frame(function, file, at, column, is_app_code(file)));
    }
    if let Some([_, function, file, at]) = patterns.v8_without_column.groups(line) {
        return Some(frame(function, file, at, "", is_app_code(file)));
    }
    let [_, file, at, column] = patterns.v8_without_function.groups(line)?;
    Some(frame("<anonymous>", file, at, column, is_app_code(file)))
}

/// A line of Python: `File "file", line 12, in fn`.
fn read_python_frame(line: &str) -> Option<StackFrame> {
    let [_, file, at, function] = frame_patterns().python.groups(line)?;
    let function = if function.is_empty() {
        "<module>"
    } else {
        function
    };
    Some(frame(function, file, at, "", is_app_code(file)))
}

/// A line of Java or Kotlin: `at com.acme.Cart.checkout(Cart.java:42)`. A frame of the JDK is
/// never the application's, nor one the JVM runs itself. One that names its module or its class
/// loader (`java.base/...`, `app//...`) is not read, as in Node, so that a known exception is
/// found again.
fn read_java_frame(line: &str) -> Option<StackFrame> {
    let [_, method, file, at, nowhere] = frame_patterns().java.groups(line)?;
    if !nowhere.is_empty() {
        let in_app = nowhere != JAVA_NATIVE_METHOD && is_app_java_method(method);
        return Some(frame(method, nowhere, "0", "", in_app));
    }
    Some(frame(method, file, at, "", is_app_java_method(method)))
}

fn is_app_java_method(method: &str) -> bool {
    !method.starts_with(JDK_FRAME_PREFIX) && is_app_code(method)
}

/// Whether Node took a frame for the application's: those of the JDK's own too that
/// [`read_java_frame`] tells apart.
pub(crate) fn is_in_app_to_node(frame: &StackFrame) -> bool {
    let method = &frame.function_name;
    // Java names a frame's file alone, without its folder.
    let is_the_jdk_s =
        method.starts_with(JDK_FRAME_PREFIX) && !frame.file_name.contains(['/', '\\']);
    frame.in_app || is_the_jdk_s && frame.file_name != JAVA_NATIVE_METHOD && is_app_code(method)
}

/// Go's frames: the function on one line, `file.go:12 +0x1a4` on the next.
fn parse_go(lines: &[&str]) -> Vec<StackFrame> {
    let mut frames = Vec::new();
    let mut before = "";
    for &line in lines {
        let function = std::mem::replace(&mut before, line);
        if line.starts_with("goroutine ") {
            continue;
        }
        if let Some([_, file, at]) = frame_patterns().go.groups(line) {
            let function = match without_go_arguments(function) {
                "" => "<unknown>",
                function => function,
            };
            frames.push(frame(function, file, at, "", is_app_code(file)));
        }
    }
    frames
}

/// A Go function without the arguments at its end: the receiver of a method
/// (`main.(*Server).handle(0xc0001)`) is in parentheses too.
fn without_go_arguments(line: &str) -> &str {
    let arguments = line.strip_suffix(')').and_then(|line| {
        let start = line.rfind('(').filter(|start| *start > 0)?;
        (!line[start..].contains(')')).then_some(start)
    });
    arguments.map_or(line, |start| &line[..start])
}

/// A line of Ruby: ``file:12:in `fn'``, after `from ` in all but the first, whose message follows.
fn read_ruby_frame(line: &str) -> Option<StackFrame> {
    let patterns = frame_patterns();
    let line = line
        .strip_prefix("from")
        .filter(|rest| rest.starts_with(is_whitespace))
        .map_or(line, js_trim);
    let [_, file, at, function] = patterns
        .ruby_with_message
        .groups(line)
        .or_else(|| patterns.ruby.groups(line))?;
    Some(frame(function, file, at, "", is_app_code(file)))
}

/// A line of .NET: `at Acme.Cart.Checkout(Int32 id) in file:line 12`, also without the file.
fn read_csharp_frame(line: &str) -> Option<StackFrame> {
    let patterns = frame_patterns();
    if let Some([_, method, file, at]) = patterns.csharp.groups(line) {
        return Some(frame(method, file, at, "", is_app_code(method)));
    }
    let [_, method] = patterns.csharp_without_file.groups(line)?;
    Some(frame(method, "", "0", "", is_app_code(method)))
}

/// A line of PHP: `#0 file.php(42): Class->method()`, the last one `#7 {main}`.
fn read_php_frame(line: &str) -> Option<StackFrame> {
    let patterns = frame_patterns();
    if patterns.php_main.is_in(line) {
        return Some(frame("{main}", "", "0", "", true));
    }
    let [_, file, at, call] = patterns.php.groups(line)?;
    let function = call.strip_suffix("()").unwrap_or(call);
    Some(frame(function, file, at, "", is_app_code(file)))
}

/// The grammar of Firefox's and Safari's frames (`fn@https://app.example/main.js:12:34`).
struct BrowserPatterns {
    function: JsPattern,
    pseudo_source: JsPattern,
    with_column: JsPattern,
    without_column: JsPattern,
    eval_introducer: JsPattern,
    source_scheme: JsPattern,
    bare_authority: JsPattern,
    script_extension: JsPattern,
}

fn browser_patterns() -> &'static BrowserPatterns {
    static PATTERNS: OnceLock<BrowserPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| BrowserPatterns {
        function: JsPattern::new(
            r"^(?:[A-Za-z][A-Za-z0-9 ]{0,31}\*)?(?:(?:global|module|eval|function) code|(?:get|set|bound) [^\s:]{1,200}|[^\s:]{1,256})?$",
            "",
        ),
        pseudo_source: JsPattern::new(r"^\[(?:native|wasm) code\]$", ""),
        with_column: JsPattern::new(r"^(.*):(\d{1,9}):(\d{1,9})$", ""),
        without_column: JsPattern::new(r"^(.*):(\d{1,9})$", ""),
        eval_introducer: JsPattern::new(r"^(.*?) line (\d{1,9}) > ", ""),
        source_scheme: JsPattern::new(
            r"^(?:https?|file|blob|data|webpack(?:-internal)?|moz-extension|chrome-extension|safari-web-extension|safari-extension|ms-browser-extension|resource|chrome|about|jar|view-source|capacitor|ionic|wasm):",
            "i",
        ),
        bare_authority: JsPattern::new(r"^[A-Za-z][A-Za-z0-9+.-]{0,31}:\/\/[^/]*$", ""),
        script_extension: JsPattern::new(
            r"\.(?:m?js|cjs|jsx|m?ts|tsx|html?|vue|svelte|astro)(?:[?#]|$)",
            "i",
        ),
    })
}

/// A line of Firefox or Safari, and whether it could be nothing else: it names a URL and a line.
/// Either side of the `@` may have one of its own, so the first that a source follows counts.
fn read_browser_frame(line: &str) -> Option<(StackFrame, bool)> {
    if utf16_len(line) > MAX_BROWSER_LINE_LEN {
        return None;
    }
    let ats = line.match_indices('@').take(MAX_BROWSER_AT_SPLITS);
    ats.map(|(at, _)| (&line[..at], &line[at + 1..]))
        .filter(|(function, _)| {
            utf16_len(function) <= MAX_BROWSER_FUNCTION_LEN
                && browser_patterns().function.is_in(function)
        })
        .find_map(|(function, source)| read_browser_source(function, source))
}

/// What stands after the `@` of such a line; `None` when a browser would not name it.
fn read_browser_source(function: &str, source: &str) -> Option<(StackFrame, bool)> {
    let patterns = browser_patterns();
    let function = if function.is_empty() {
        "<anonymous>"
    } else {
        function
    };
    if patterns.pseudo_source.is_in(source) {
        return Some((frame(function, source, "0", "", false), false));
    }
    let [_, mut file, mut at, mut column] = patterns.with_column.groups(source).or_else(|| {
        let [all, file, at] = patterns.without_column.groups(source)?;
        Some([all, file, at, ""])
    })?;
    // The place of evaluated code (`app.js line 12 > eval:1:5`) is where it was evaluated.
    let introducer = patterns.eval_introducer.groups(file);
    if let Some([_, evaluated_in, line]) = introducer {
        (file, at, column) = (evaluated_in, line, "");
    }
    if at.bytes().all(|digit| digit == b'0') {
        return None;
    }
    if file == "self-hosted" {
        return Some((frame(function, file, at, column, false), false));
    }
    if !patterns.source_scheme.is_in(file) || patterns.bare_authority.is_in(file) {
        return None;
    }
    // Without a column it may be a URL that ends in a number: only a script's is a frame.
    let is_script = introducer.is_some() || patterns.script_extension.is_in(file);
    if column.is_empty() && !is_script {
        return None;
    }
    Some((frame(function, file, at, column, is_app_code(file)), true))
}

/// The frames of Firefox or Safari, none when no line is one beyond doubt.
fn parse_browser(lines: &[&str]) -> Vec<StackFrame> {
    let read = |line: &&str| read_browser_frame(line);
    let is_v8_s = |line: &str| {
        line.strip_prefix("at")
            .is_some_and(|rest| rest.starts_with(is_whitespace))
    };
    let of_a_browser = lines.iter().filter(|line| !is_v8_s(line));
    let (frames, sure): (Vec<StackFrame>, Vec<bool>) = of_a_browser.filter_map(read).unzip();
    if sure.contains(&true) {
        frames
    } else {
        Vec::new()
    }
}

/// Parses a stack trace across all 9 supported languages (Apple, JS/V8, Python, Java,
/// Go, Ruby, C#, PHP, Firefox/Safari), keeping the parser with the strictly largest
/// number of frames (ties keep the earlier parser, matching Node's `StackTraceParser`).
pub fn parse_stack_trace_all_languages(stack_trace: &str) -> Vec<StackFrame> {
    read_frames(stack_trace).0
}

/// The same frames, the one that threw first: Python alone writes that one last.
pub fn parse_stack_trace_innermost_first(stack_trace: &str) -> Vec<StackFrame> {
    let (mut frames, are_pythons) = read_frames(stack_trace);
    if are_pythons {
        frames.reverse();
    }
    frames
}

/// What Python writes above its frames, and what each of them starts with.
const PYTHON_TRACEBACK_HEADER: &str = "Traceback (most recent call last)";
const PYTHON_FRAME_START: &str = "  File \"";

/// As much of a stack trace as so many UTF-16 units hold of where it was thrown: its start, or
/// of a Python traceback the lines down to its last frame and what follows that one.
pub fn innermost_part(stack_trace: &str, units: usize) -> &str {
    if !stack_trace.starts_with(PYTHON_TRACEBACK_HEADER) || utf16_len(stack_trace) <= units {
        return utf16_prefix(stack_trace, units);
    }
    // The message after the last frame can be longer than all of it.
    let last_frame = stack_trace.rfind(PYTHON_FRAME_START).unwrap_or(0);
    let end = last_frame + utf16_prefix(&stack_trace[last_frame..], units / 2).len();
    let mut taken = 0;
    let cut = stack_trace[..end]
        .char_indices()
        .rev()
        .find(|(_, character)| {
            taken += character.len_utf16();
            taken > units
        });
    let whole_line = cut.map_or(0, |(cut, _)| {
        let line_end = stack_trace[cut..end].find('\n');
        line_end.map_or(cut, |line_end| cut + line_end + 1)
    });
    &stack_trace[whole_line..end]
}

/// The frames of a stack trace in its own order, and whether they are Python's.
fn read_frames(stack_trace: &str) -> (Vec<StackFrame>, bool) {
    let lines: Vec<&str> = stack_trace.split('\n').map(js_trim).collect();
    let each_line = |read: fn(&str) -> Option<StackFrame>| -> Vec<StackFrame> {
        lines.iter().filter_map(|line| read(line)).collect()
    };
    let mut best = (parse_apple(&lines), false);
    for (frames, are_pythons) in [
        (each_line(read_v8_frame), false),
        (each_line(read_python_frame), true),
        (each_line(read_java_frame), false),
        (parse_go(&lines), false),
        (each_line(read_ruby_frame), false),
        (each_line(read_csharp_frame), false),
        (each_line(read_php_frame), false),
        (parse_browser(&lines), false),
    ] {
        if frames.len() > best.0.len() {
            best = (frames, are_pythons);
        }
    }
    best
}

// ============================================================================
// Raw Log Body Pre-Check & Header Parsing (`LogExceptionText.ts`, `LogExceptionExtractor.ts`)
// ============================================================================

/// What a log body that holds a stack trace has in it (`looksLikeStackTrace`).
struct SignsOfATrace {
    signs: [JsPattern; 5],
    /// A browser's frame. Its repeats are longer than [`JsPattern`] runs fast; the first class is
    /// all but JavaScript's white space.
    browser_frame: Option<Regex>,
}

fn signs_of_a_trace() -> &'static SignsOfATrace {
    static SIGNS: OnceLock<SignsOfATrace> = OnceLock::new();
    SIGNS.get_or_init(|| SignsOfATrace {
        signs: [
            JsPattern::new(r"\bpanic:\s", ""),
            JsPattern::new(r"goroutine\s+\d+\s+\[", ""),
            JsPattern::new(r"\n\s+at\s+.+:\d+", ""),
            JsPattern::new(r#"\n\s*File\s+"[^"]+",\s+line\s+\d+"#, ""),
            JsPattern::new(r"\b[A-Za-z_][\w.$]*(?:Exception|Error)\b", ""),
        ],
        browser_frame: Regex::new(
            r"(?:^|\n)[^@:\n]{0,256}@[A-Za-z][A-Za-z0-9+.-]{0,31}:[^\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]{1,2048}:[0-9]{1,9}",
        )
        .ok(),
    })
}

/// Fast linear-time pre-check (`looksLikeStackTrace` in `LogExceptionText.ts`).
pub fn looks_like_stack_trace(body: &str) -> bool {
    const TEXTS: [&str; 3] = [
        "Traceback (most recent call last)",
        "Thread 0 Crashed:",
        "Last Exception Backtrace:",
    ];
    let of_a_trace = signs_of_a_trace();
    let browser_frame = of_a_trace.browser_frame.as_ref();
    TEXTS.iter().any(|text| body.contains(text))
        || of_a_trace.signs.iter().any(|sign| sign.is_in(body))
        || browser_frame.is_some_and(|frame| frame.is_match(body))
}

/// The patterns of a trace's first line, or of the last of a Python one
/// (`LogExceptionExtractor.parseHeader`): a type and the message after it.
struct HeaderPatterns {
    typed_error: JsPattern,
    java_thread: JsPattern,
    go_panic: JsPattern,
    qualified_type: JsPattern,
}

fn header_patterns() -> &'static HeaderPatterns {
    static PATTERNS: OnceLock<HeaderPatterns> = OnceLock::new();
    PATTERNS.get_or_init(|| HeaderPatterns {
        typed_error: JsPattern::new(
            r"^((?:[A-Za-z_][\w.$]*)?(?:Error|Exception|Warning|Fault))(?::\s*([\s\S]*))?$",
            "",
        ),
        java_thread: JsPattern::new(r#"^Exception in thread\s+"[^"]*"\s+(.*)$"#, ""),
        go_panic: JsPattern::new(r"^(panic):\s*(.*)$", ""),
        qualified_type: JsPattern::new(r"^([A-Za-z_][\w.$]*\.[A-Za-z_][\w.$]*):\s*(.*)$", ""),
    })
}

/// Extracts `(exception_type, message)` from a raw stack-trace log body (`parseHeader`).
pub fn parse_log_error_header(body: &str) -> (String, String) {
    let patterns = header_patterns();
    let typed = |pattern: &JsPattern, line: &str| -> Option<(String, String)> {
        let [_, error, message] = pattern.groups(line)?;
        Some((error.to_string(), js_trim(message).to_string()))
    };
    let lines = body.split('\n').map(js_trim);
    let lines: Vec<&str> = lines.filter(|line| !line.is_empty()).collect();
    let (Some(&first), Some(&last)) = (lines.first(), lines.last()) else {
        return (String::new(), String::new());
    };

    // Python's type and message are at the bottom.
    if first.starts_with("Traceback (most recent call last):") {
        let mut from_below = lines.iter().rev();
        return from_below
            .find_map(|line| typed(&patterns.typed_error, line))
            .unwrap_or_else(|| (String::new(), last.to_string()));
    }

    let after_thread = patterns.java_thread.groups(first);
    let first = after_thread.map_or(first, |[_, rest]| js_trim(rest));
    [
        &patterns.go_panic,
        &patterns.typed_error,
        &patterns.qualified_type,
    ]
    .into_iter()
    .find_map(|pattern| typed(pattern, first))
    .unwrap_or_else(|| (String::new(), first.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_languages_and_edge_cases() {
        assert!(parse_stack_trace_all_languages("   \n  ").is_empty());

        // JavaScript / V8: eval, line-only, anonymous, blank at. One without a function and a
        // column is none.
        let js = "\
Error: boom
    at
    at eval (eval at runExpr (/app/eval.js:12:4), <anonymous>:1:1)
    at namedNoCol (/app/src/a.js:42)
    at /app/src/anon.js:99
    at /app/src/anon2.js:10:5";
        let js_frames = parse_stack_trace_all_languages(js);
        assert_eq!(js_frames.len(), 3);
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

        // Java: Native Method, Unknown Source, bad line. One that names its module is not read.
        let java = "\
Exception in thread \"main\" java.lang.RuntimeException: fail
    at java.base/java.lang.Thread.run(Thread.java:833)
    at java.lang.Thread.sleep(Native Method)
    at com.acme.App.run(Unknown Source)
    at com.acme.App.main(App.java:42)
    at no_parens_here)";
        let java_frames = parse_stack_trace_all_languages(java);
        assert_eq!(java_frames.len(), 3);
        assert_eq!(java_frames[0].file_name, "Native Method");
        assert!(!java_frames[0].in_app);
        assert_eq!(java_frames[1].file_name, "Unknown Source");

        // Go: the line before is the function, whatever it is; bad hex tail.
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
        assert_eq!(go_frames[1].function_name, "goroutine 1 [running]:");
        assert_eq!(go_frames[2].function_name, "main.(*Server).handle");
        assert_eq!(go_frames[3].function_name, "()");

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
    fn a_python_traceback_is_read_from_its_end() {
        let functions = |trace: &str| -> Vec<String> {
            let frames = parse_stack_trace_innermost_first(trace).into_iter();
            frames.map(|frame| frame.function_name).collect()
        };
        let calls =
            "  File \"/app/middleware.py\", line 5, in call\n    return next()\n".repeat(50);
        let threw =
            "  File \"/app/pay.py\", line 42, in charge\n    raise Declined(why)\nDeclined: ";
        let traceback = |message: &str| {
            format!("Traceback (most recent call last):\n  File \"/app/main.py\", line 7, in <module>\n{calls}{threw}{message}")
        };
        let short = traceback("é");
        assert_eq!(functions(&short)[..2], ["charge", "call"]);
        assert_eq!(
            functions(&short).last().map(String::as_str),
            Some("<module>")
        );
        assert_eq!(innermost_part(&short, 10_000), short);

        // Whole lines, whatever length the message has.
        for message in ["é".to_string(), "é".repeat(5_000)] {
            let traceback = traceback(&message);
            let part = innermost_part(&traceback, 1_000);
            assert!((900..=1_000).contains(&utf16_len(part)), "{part}");
            assert!(
                part.starts_with("  File") || part.starts_with("    return"),
                "{part}"
            );
            assert!(part.contains(threw), "{part}");
            assert_eq!(functions(part)[..2], ["charge", "call"]);
        }

        // The others write the frame that threw first.
        let javascript =
            "Error: é\n    at charge (/app/pay.js:42:7)\n    at main (/app/main.js:7:1)";
        assert_eq!(functions(javascript), ["charge", "main"]);
        assert_eq!(innermost_part(javascript, 8), "Error: é");
    }

    #[test]
    fn a_body_with_a_trace_is_known_and_its_header_read() {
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
    }
}
