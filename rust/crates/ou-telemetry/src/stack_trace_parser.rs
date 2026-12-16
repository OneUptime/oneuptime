//! Full 9-language stack trace parser, library/in-app frame classifier, Apple crash
//! report & MetricKit call-stack tree parser, and raw log-body exception extractor
//! (`StackTraceParser.ts`, `AppleCrashReport.ts`, `LogExceptionText.ts`,
//! `MobileAppFaults.ts`, `LogExceptionExtractor.ts`).
//!
//! All regexes compile through linear-time `regex-automata` (ReDoS-proof) and all
//! line parsers operate in bounded linear time.

use crate::exception::StackFrame;
use regex_automata::meta::Regex;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Maximum Apple crash report length accepted for parsing (4 MiB).
const MAX_APPLE_REPORT_LEN: usize = 4 * 1024 * 1024;
/// Maximum Apple threads parsed per report.
const MAX_APPLE_THREADS: usize = 512;
/// Maximum Apple frames parsed per thread.
const MAX_APPLE_FRAMES_PER_THREAD: usize = 1024;
/// Maximum Apple binary images parsed per report.
const MAX_APPLE_IMAGES: usize = 4096;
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
/// `metrickit.diagnostic.crash`, `metrickit.diagnostic.hang`) from log attributes.
pub fn detect_mobile_app_fault(attrs: &BTreeMap<String, String>) -> Option<DetectedMobileFault> {
    let candidate = attrs
        .get("event.name")
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            attrs
                .get("name")
                .map(String::as_str)
                .map(str::trim)
                .filter(|s| s.starts_with("metrickit.diagnostic."))
        })?;

    let is_metrickit = candidate.starts_with("metrickit.diagnostic.");
    let kind = match candidate {
        "app.crash" | "device.crash" | "metrickit.diagnostic.crash" => MobileAppFaultKind::Crash,
        "device.anr" => MobileAppFaultKind::Anr,
        "metrickit.diagnostic.hang" => MobileAppFaultKind::Hang,
        _ => return None,
    };
    Some(DetectedMobileFault { kind, is_metrickit })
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
// Apple / iOS Crash Report Parser (`AppleCrashReport.ts`)
// ============================================================================

const APPLE_SYSTEM_FRAMEWORKS: &[&str] = &[
    "ARKit",
    "AVFAudio",
    "AVFoundation",
    "AVKit",
    "Accelerate",
    "Accessibility",
    "AccessibilityUtilities",
    "ActivityKit",
    "AppIntents",
    "AppSupport",
    "AppleJPEG",
    "AssertionServices",
    "AudioToolbox",
    "AuthenticationServices",
    "BackBoardServices",
    "BaseBoard",
    "BoardServices",
    "CFNetwork",
    "CallKit",
    "CloudKit",
    "Combine",
    "Contacts",
    "ContactsUI",
    "CoreAnimation",
    "CoreAudio",
    "CoreAutoLayout",
    "CoreBluetooth",
    "CoreData",
    "CoreFoundation",
    "CoreGraphics",
    "CoreHaptics",
    "CoreImage",
    "CoreLocation",
    "CoreML",
    "CoreMedia",
    "CoreMotion",
    "CoreNFC",
    "CoreServices",
    "CoreSpotlight",
    "CoreTelephony",
    "CoreText",
    "CoreUI",
    "CoreVideo",
    "CryptoKit",
    "DataDetectorsCore",
    "EventKit",
    "ExternalAccessory",
    "FileProvider",
    "FontServices",
    "Foundation",
    "FrontBoardServices",
    "GLKit",
    "GameController",
    "GameKit",
    "GraphicsServices",
    "HealthKit",
    "HomeKit",
    "IOKit",
    "IOSurface",
    "ImageIO",
    "JavaScriptCore",
    "LocalAuthentication",
    "MapKit",
    "MediaPlayer",
    "MediaToolbox",
    "MessageUI",
    "Metal",
    "MetalKit",
    "MetalPerformanceShaders",
    "MobileCoreServices",
    "MultipeerConnectivity",
    "NaturalLanguage",
    "Network",
    "NetworkExtension",
    "OpenGLES",
    "PDFKit",
    "PassKit",
    "PencilKit",
    "Photos",
    "PhotosUI",
    "QuartzCore",
    "QuickLook",
    "RealityKit",
    "RunningBoardServices",
    "SafariServices",
    "SceneKit",
    "Security",
    "Speech",
    "SpringBoardServices",
    "SpriteKit",
    "StoreKit",
    "SwiftUI",
    "SwiftUICore",
    "SystemConfiguration",
    "TextInput",
    "UIFoundation",
    "UIKit",
    "UIKitCore",
    "UIKitServices",
    "UserNotifications",
    "Vision",
    "VisionKit",
    "WatchConnectivity",
    "WebCore",
    "WebKit",
    "WidgetKit",
    "dyld",
    "dyld_sim",
];

/// Parsed binary image entry from an Apple crash report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleBinaryImage {
    /// Binary / framework name.
    pub name: String,
    /// Load address if present (`0x...`).
    pub load_address: Option<u64>,
    /// Binary path if present.
    pub path: Option<String>,
}

/// Parsed Apple crash frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleFrame {
    /// Binary name.
    pub binary_name: String,
    /// Symbol name when symbolicated and neither `(null)` nor `<redacted>`.
    pub symbol: Option<String>,
    /// Offset from binary load address if known.
    pub offset: Option<u64>,
    /// Raw frame address if present.
    pub address: Option<u64>,
}

/// Parsed Apple crash thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleThread {
    /// Thread index (0 for `Last Exception Backtrace`).
    pub index: u32,
    /// Whether this thread crashed/hung/triggered the crash.
    pub is_attributed: bool,
    /// Frames in call order.
    pub frames: Vec<AppleFrame>,
}

/// Parsed Apple crash report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppleCrashReport {
    /// Parsed threads.
    pub threads: Vec<AppleThread>,
    /// Binary images indexed by binary name.
    pub images_by_name: HashMap<String, AppleBinaryImage>,
}

/// Returns `true` when `frame` is application code in `report` (`isAppleAppFrame`).
pub fn is_apple_app_frame(report: &AppleCrashReport, frame: &AppleFrame) -> bool {
    if let Some(image) = report.images_by_name.get(&frame.binary_name) {
        if let Some(ref path) = image.path {
            if path.contains(".app/") || path.contains(".appex/") {
                return true;
            }
            if path.starts_with("/System/")
                || path.starts_with("/usr/lib/")
                || path.starts_with("/private/preboot/")
                || path.starts_with("/Developer/")
                || path.starts_with("/Library/Developer/")
            {
                return false;
            }
        }
    }
    if frame.binary_name.ends_with(".dylib") {
        return false;
    }
    !APPLE_SYSTEM_FRAMEWORKS.contains(&frame.binary_name.as_str())
}

fn parse_hex_u64(s: &str) -> Option<u64> {
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if hex.is_empty() || hex.len() > 16 {
        return None;
    }
    u64::from_str_radix(hex, 16).ok()
}

fn parse_apple_frame_line(line: &str) -> Option<AppleFrame> {
    // Format: `<index: 1..5 digits> <rest>`
    let first_ws = line.find(|c: char| c.is_ascii_whitespace())?;
    let idx_part = &line[..first_ws];
    if idx_part.is_empty() || idx_part.len() > 5 || !idx_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rest = line[first_ws..].trim_start();
    if rest.is_empty() {
        return None;
    }

    // Extract binary name (first whitespace-separated token; Apple crash reports occasionally
    // have spaces in binary names before `0x...`, so check for ` 0x` first).
    if let Some(hex_pos) = rest.find(" 0x") {
        let binary_name = rest[..hex_pos].trim();
        if binary_name.is_empty() {
            return None;
        }
        let after_bin = rest[hex_pos + 1..].trim_start();
        let addr_end = after_bin
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(after_bin.len());
        let addr_str = &after_bin[..addr_end];
        let address = parse_hex_u64(addr_str)?;
        let tail = after_bin[addr_end..].trim();
        if tail.is_empty() {
            return Some(AppleFrame {
                binary_name: binary_name.to_string(),
                symbol: None,
                offset: None,
                address: Some(address),
            });
        }
        // Case 1: `0xLOAD + OFFSET` with optional `(symbol + off)`
        if tail.starts_with("0x") || tail.starts_with("0X") {
            let load_end = tail
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(tail.len());
            if let Some(_load_addr) = parse_hex_u64(&tail[..load_end]) {
                let after_load = tail[load_end..].trim_start();
                if let Some(after_plus) = after_load.strip_prefix('+') {
                    let after_plus = after_plus.trim_start();
                    let off_end = after_plus
                        .find(|c: char| !c.is_ascii_digit())
                        .unwrap_or(after_plus.len());
                    let offset = after_plus[..off_end].parse::<u64>().ok();
                    let rem = after_plus[off_end..].trim();
                    let symbol = if let Some(inner) =
                        rem.strip_prefix('(').and_then(|s| s.strip_suffix(')'))
                    {
                        let sym = inner.rsplit_once(" + ").map_or(inner, |(s, _)| s).trim();
                        if sym.is_empty() || sym == "(null)" || sym == "null" || sym == "<redacted>"
                        {
                            None
                        } else {
                            Some(sym.to_string())
                        }
                    } else {
                        None
                    };
                    return Some(AppleFrame {
                        binary_name: binary_name.to_string(),
                        symbol,
                        offset,
                        address: Some(address),
                    });
                }
            }
        }
        // Case 2: `symbol + OFFSET` (with optional trailing `(File.swift:42)`)
        if let Some((sym_raw, off_raw)) = tail.rsplit_once(" + ") {
            let off_trimmed = off_raw.trim();
            let digits_end = off_trimmed
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(off_trimmed.len());
            let rest_after_off = &off_trimmed[digits_end..];
            let valid_off_tail =
                rest_after_off.is_empty() || rest_after_off.starts_with(char::is_whitespace);
            if valid_off_tail {
                if let Ok(sym_off) = off_trimmed[..digits_end].parse::<u64>() {
                    let sym = sym_raw.trim();
                    let is_doubled_binary = sym == binary_name;
                    let symbol = if is_doubled_binary
                        || sym.is_empty()
                        || sym == "(null)"
                        || sym == "<redacted>"
                    {
                        None
                    } else {
                        Some(sym.to_string())
                    };
                    return Some(AppleFrame {
                        binary_name: binary_name.to_string(),
                        symbol,
                        offset: if is_doubled_binary {
                            Some(sym_off)
                        } else {
                            None
                        },
                        address: Some(address),
                    });
                }
            }
        }
        let symbol = if tail == "(null)" || tail == "<redacted>" {
            None
        } else {
            Some(tail.to_string())
        };
        return Some(AppleFrame {
            binary_name: binary_name.to_string(),
            symbol,
            offset: None,
            address: Some(address),
        });
    }

    // Case 3: No hex address, e.g. `1 UIKitCore UIKitCore + 6948`
    if let Some((left, off_raw)) = rest.rsplit_once(" + ") {
        if let Ok(offset) = off_raw.trim().parse::<u64>() {
            let tokens: Vec<&str> = left.split_whitespace().collect();
            if tokens.len() >= 2 && tokens[0] == tokens[1] {
                return Some(AppleFrame {
                    binary_name: tokens[0].to_string(),
                    symbol: None,
                    offset: Some(offset),
                    address: None,
                });
            }
            if tokens.len() >= 2 {
                let binary_name = tokens[0].to_string();
                let sym = tokens[1..].join(" ");
                let symbol = if sym == "(null)" || sym == "<redacted>" {
                    None
                } else {
                    Some(sym)
                };
                return Some(AppleFrame {
                    binary_name,
                    symbol,
                    offset: Some(offset),
                    address: None,
                });
            }
        }
    }
    None
}

fn parse_apple_binary_image_line(line: &str) -> Option<AppleBinaryImage> {
    // KSCrash format: `0xLOAD - 0xEND Name arch <UUID> path`
    if line.starts_with("0x") || line.starts_with("0X") {
        let dash_pos = line.find(" - ")?;
        let load_address = parse_hex_u64(line[..dash_pos].trim())?;
        let after_dash = line[dash_pos + 3..].trim_start();
        let end_ws = after_dash.find(|c: char| c.is_ascii_whitespace())?;
        let _end_addr = parse_hex_u64(&after_dash[..end_ws])?;
        let after_end = after_dash[end_ws..].trim_start();
        let uuid_open = after_end.find('<')?;
        let uuid_close = after_end[uuid_open..].find('>')? + uuid_open;
        let before_uuid = after_end[..uuid_open].trim();
        let name = before_uuid
            .split_whitespace()
            .next()
            .map(|s| s.trim_start_matches('+'))
            .filter(|s| !s.is_empty())?
            .to_string();
        let path_part = after_end[uuid_close + 1..].trim();
        let path = (!path_part.is_empty()).then(|| path_part.to_string());
        return Some(AppleBinaryImage {
            name,
            load_address: Some(load_address),
            path,
        });
    }
    // MetricKit format: `Name <UUID>`
    if let (Some(open), Some(close)) = (line.find('<'), line.rfind('>')) {
        if close > open {
            let name = line[..open].trim();
            if !name.is_empty() {
                return Some(AppleBinaryImage {
                    name: name.to_string(),
                    load_address: None,
                    path: None,
                });
            }
        }
    }
    None
}

/// Parses an Apple / iOS crash report (`AppleCrashReport.ts`).
pub fn parse_apple_crash_report(raw: &str) -> Option<AppleCrashReport> {
    if raw.is_empty() || raw.len() > MAX_APPLE_REPORT_LEN {
        return None;
    }

    #[derive(Clone, Copy)]
    enum Section {
        None,
        Thread(usize),
        BinaryImages,
    }

    let mut threads: Vec<AppleThread> = Vec::new();
    let mut images_by_name: HashMap<String, AppleBinaryImage> = HashMap::new();
    let mut triggered_thread: Option<u32> = None;
    let mut section = Section::None;

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            section = Section::None;
            continue;
        }

        if let Some(rest) = line.strip_prefix("Triggered by Thread:") {
            if let Ok(idx) = rest.trim().parse::<u32>() {
                triggered_thread = Some(idx);
            }
            continue;
        }
        if line == "Binary Images:" {
            section = Section::BinaryImages;
            continue;
        }
        if line == "Last Exception Backtrace:" {
            if threads.len() < MAX_APPLE_THREADS {
                let idx = threads.len();
                threads.push(AppleThread {
                    index: 0,
                    is_attributed: true,
                    frames: Vec::new(),
                });
                section = Section::Thread(idx);
            } else {
                section = Section::None;
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Thread ")
            .and_then(|s| s.strip_suffix(':'))
        {
            let (num_str, is_attributed) = if let Some(n) = rest.strip_suffix(" Crashed") {
                (n, true)
            } else if let Some(n) = rest.strip_suffix(" Hung") {
                (n, true)
            } else {
                (rest, false)
            };
            if !num_str.is_empty()
                && num_str.len() <= 5
                && num_str.bytes().all(|b| b.is_ascii_digit())
            {
                if let Ok(t_idx) = num_str.parse::<u32>() {
                    if threads.len() < MAX_APPLE_THREADS {
                        let idx = threads.len();
                        threads.push(AppleThread {
                            index: t_idx,
                            is_attributed,
                            frames: Vec::new(),
                        });
                        section = Section::Thread(idx);
                    } else {
                        section = Section::None;
                    }
                    continue;
                }
            }
        }
        if let Some(rest) = line
            .strip_prefix("Call stack ")
            .and_then(|s| s.strip_suffix(':'))
        {
            if !rest.is_empty() && rest.len() <= 5 && rest.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(t_idx) = rest.parse::<u32>() {
                    if threads.len() < MAX_APPLE_THREADS {
                        let idx = threads.len();
                        threads.push(AppleThread {
                            index: t_idx,
                            is_attributed: false,
                            frames: Vec::new(),
                        });
                        section = Section::Thread(idx);
                    } else {
                        section = Section::None;
                    }
                    continue;
                }
            }
        }

        match section {
            Section::Thread(t_pos) => {
                if let Some(thread) = threads.get_mut(t_pos) {
                    if thread.frames.len() < MAX_APPLE_FRAMES_PER_THREAD {
                        if let Some(frame) = parse_apple_frame_line(line) {
                            thread.frames.push(frame);
                        }
                    }
                }
            }
            Section::BinaryImages => {
                if images_by_name.len() < MAX_APPLE_IMAGES {
                    if let Some(img) = parse_apple_binary_image_line(line) {
                        images_by_name.entry(img.name.clone()).or_insert(img);
                    }
                }
            }
            Section::None => {
                if threads.len() < MAX_APPLE_THREADS {
                    if let Some(frame) = parse_apple_frame_line(line) {
                        let idx = threads.len();
                        threads.push(AppleThread {
                            index: 0,
                            is_attributed: true,
                            frames: vec![frame],
                        });
                        section = Section::Thread(idx);
                    }
                }
            }
        }
    }

    threads.retain(|t| !t.frames.is_empty());
    if threads.is_empty() {
        return None;
    }

    if !threads.iter().any(|t| t.is_attributed) {
        if let Some(trig) = triggered_thread {
            if let Some(t) = threads.iter_mut().find(|t| t.index == trig) {
                t.is_attributed = true;
            }
        }
    }

    // Backfill offsets from binary image load addresses where address is known and offset wasn't.
    for thread in &mut threads {
        for frame in &mut thread.frames {
            if frame.offset.is_none() {
                if let (Some(addr), Some(img)) =
                    (frame.address, images_by_name.get(&frame.binary_name))
                {
                    if let Some(load) = img.load_address {
                        if addr >= load {
                            frame.offset = Some(addr - load);
                        }
                    }
                }
            }
        }
    }

    Some(AppleCrashReport {
        threads,
        images_by_name,
    })
}

/// Returns the attributed thread (crashed/hung/triggered), or the first thread.
pub fn attributed_apple_thread(report: &AppleCrashReport) -> Option<&AppleThread> {
    report
        .threads
        .iter()
        .find(|t| t.is_attributed)
        .or_else(|| report.threads.first())
}

/// Returns `(in_app_parts, all_parts)` for Apple crash report grouping keys (`ExceptionGrouping.ts`),
/// formatted as `binary|symbol` or `binary|+offset` with consecutive duplicates removed.
pub fn apple_grouping_parts(
    report: &AppleCrashReport,
    max_frames: usize,
) -> (Vec<String>, Vec<String>) {
    let Some(thread) = attributed_apple_thread(report) else {
        return (Vec::new(), Vec::new());
    };
    let build = |in_app_only: bool| -> Vec<String> {
        let mut parts = Vec::new();
        for frame in &thread.frames {
            if in_app_only && !is_apple_app_frame(report, frame) {
                continue;
            }
            let key = if let Some(ref sym) = frame.symbol {
                format!("{}|{sym}", frame.binary_name)
            } else if let Some(off) = frame.offset {
                format!("{}|+{off}", frame.binary_name)
            } else {
                format!("{}|{}", frame.binary_name, frame.binary_name)
            };
            if parts.last().is_some_and(|prev| prev == &key) {
                continue;
            }
            parts.push(key);
            if parts.len() >= max_frames {
                break;
            }
        }
        parts
    };
    (build(true), build(false))
}

fn parse_apple(raw: &str) -> Vec<StackFrame> {
    let Some(report) = parse_apple_crash_report(raw) else {
        return Vec::new();
    };
    let Some(thread) = attributed_apple_thread(&report) else {
        return Vec::new();
    };
    thread
        .frames
        .iter()
        .map(|frame| {
            let function_name = if let Some(ref sym) = frame.symbol {
                sym.clone()
            } else if let Some(off) = frame.offset {
                format!("{} + {off}", frame.binary_name)
            } else {
                frame.binary_name.clone()
            };
            StackFrame {
                file_name: frame.binary_name.clone(),
                function_name,
                line_number: Some(0),
                column_number: None,
                in_app: is_apple_app_frame(&report, frame),
            }
        })
        .collect()
}

// ============================================================================
// MetricKit JSON Call Stack Tree -> Readable Apple Crash Report
// ============================================================================

/// Transforms a MetricKit JSON call stack tree (`callStackFrames` / `callStackRootFrames` /
/// optional `callStackTree` wrapper) into readable Apple crash report text, matching Node's
/// `toReadableMetricKitStackTrace`. Returns `None` if `raw` is not a valid MetricKit tree.
pub fn to_readable_metrickit_stack_trace(raw: &str, fault: MobileAppFaultKind) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_METRICKIT_JSON_BYTES || !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    let root = parsed.as_object()?;
    let tree = root
        .get("callStackTree")
        .and_then(Value::as_object)
        .unwrap_or(root);
    let call_stacks = tree.get("callStacks").and_then(Value::as_array)?;
    if call_stacks.is_empty() {
        return None;
    }

    let heading_suffix = match fault {
        MobileAppFaultKind::Hang => " Hung",
        _ => " Crashed",
    };

    #[derive(Clone)]
    struct MkFrame {
        binary_name: String,
        binary_uuid: Option<String>,
        offset: Option<u64>,
        address: Option<u64>,
        symbol: Option<String>,
    }

    fn collect_frames(nodes: &[Value], depth: usize, out: &mut Vec<MkFrame>) {
        if depth >= MAX_METRICKIT_DEPTH || out.len() >= MAX_METRICKIT_FRAMES_PER_STACK {
            return;
        }
        for node in nodes {
            if out.len() >= MAX_METRICKIT_FRAMES_PER_STACK {
                break;
            }
            let Some(obj) = node.as_object() else {
                continue;
            };
            let binary_name = obj
                .get("binaryName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("unknown")
                .to_string();
            let binary_uuid = obj
                .get("binaryUUID")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let offset = obj
                .get("offsetIntoBinaryTextSegment")
                .and_then(Value::as_u64);
            let address = obj.get("address").and_then(Value::as_u64);
            let symbol = obj
                .get("symbol")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "(null)" && *s != "<redacted>")
                .map(ToString::to_string);
            out.push(MkFrame {
                binary_name,
                binary_uuid,
                offset,
                address,
                symbol,
            });
            if let Some(sub) = obj.get("subFrames").and_then(Value::as_array) {
                collect_frames(sub, depth + 1, out);
            }
        }
    }

    let mut parsed_stacks: Vec<(usize, bool, Vec<MkFrame>)> = Vec::new();
    let mut binary_uuids: BTreeMap<String, String> = BTreeMap::new();

    for (idx, cs) in call_stacks.iter().take(MAX_METRICKIT_STACKS).enumerate() {
        let Some(obj) = cs.as_object() else {
            continue;
        };
        let attributed = obj
            .get("threadAttributed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut frames = Vec::new();
        if let Some(arr) = obj.get("callStackRootFrames").and_then(Value::as_array) {
            collect_frames(arr, 0, &mut frames);
        } else if let Some(arr) = obj.get("callStackFrames").and_then(Value::as_array) {
            collect_frames(arr, 0, &mut frames);
        }
        if frames.is_empty() {
            continue;
        }
        for f in &frames {
            if let Some(ref uuid) = f.binary_uuid {
                binary_uuids
                    .entry(f.binary_name.clone())
                    .or_insert_with(|| uuid.clone());
            }
        }
        parsed_stacks.push((idx, attributed, frames));
    }

    if parsed_stacks.is_empty() {
        return None;
    }

    // Attributed thread first, preserving relative order among ties.
    parsed_stacks.sort_by_key(|(idx, attributed, _)| (!*attributed, *idx));

    let mut out = String::new();
    for (pos, (idx, attributed, frames)) in parsed_stacks.iter().enumerate() {
        if pos > 0 {
            out.push('\n');
        }
        if *attributed {
            out.push_str(&format!("Thread {idx}{heading_suffix}:\n"));
        } else {
            out.push_str(&format!("Call stack {idx}:\n"));
        }
        for (f_idx, f) in frames.iter().enumerate() {
            if let Some(addr) = f.address {
                if let Some(off) = f.offset {
                    let load = addr.saturating_sub(off);
                    if let Some(ref sym) = f.symbol {
                        out.push_str(&format!(
                            "{f_idx} {} 0x{addr:x} 0x{load:x} + {off} ({sym})\n",
                            f.binary_name
                        ));
                    } else {
                        out.push_str(&format!(
                            "{f_idx} {} 0x{addr:x} 0x{load:x} + {off}\n",
                            f.binary_name
                        ));
                    }
                } else if let Some(ref sym) = f.symbol {
                    out.push_str(&format!("{f_idx} {} 0x{addr:x} {sym}\n", f.binary_name));
                } else {
                    out.push_str(&format!("{f_idx} {} 0x{addr:x}\n", f.binary_name));
                }
            } else if let Some(off) = f.offset {
                out.push_str(&format!(
                    "{f_idx} {} {} + {off}\n",
                    f.binary_name, f.binary_name
                ));
            } else if let Some(ref sym) = f.symbol {
                out.push_str(&format!("{f_idx} {} {sym}\n", f.binary_name));
            } else {
                out.push_str(&format!(
                    "{f_idx} {} {} + 0\n",
                    f.binary_name, f.binary_name
                ));
            }
        }
    }

    if !binary_uuids.is_empty() {
        out.push_str("\nBinary Images:\n");
        for (name, uuid) in binary_uuids {
            out.push_str(&format!("{name} <{uuid}>\n"));
        }
    }

    Some(out)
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
