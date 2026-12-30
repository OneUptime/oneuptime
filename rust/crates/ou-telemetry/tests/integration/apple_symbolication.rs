//! An iOS app's crash and hang stacks, each frame of the app named by the function its build's
//! dSYM says it is in, and grouped by those functions - so one crash is one exception in every
//! release of the app, though its code moves from build to build (#9922). Ported from Node's
//! `AppleSymbolicate.test.ts`, over its fixtures (`AppleCrashFixtures.ts`): the reports
//! opentelemetry-swift's KSCrash and MetricKit instrumentations send.

use ou_telemetry::apple_crash_report::{
    get_attributed_apple_thread, parse_apple_crash_report, AppleCrashFrame,
};
use ou_telemetry::apple_symbolication::{
    get_apple_report_debug_ids, get_tables, resolve_apple_frame, symbolicate_apple_report,
    symbolicate_stack_trace, AppleSymbolTableSource, AppleSymbolicationResult,
};
use ou_telemetry::apple_symbols::{AppleSymbolMatch, AppleSymbolTable};
use ou_telemetry::exception::{grouping_key_v2, ExceptionContent, ExceptionGroupingBasis};
use ou_telemetry::stack_trace_parser::{to_readable_metrickit_stack_trace, MobileAppFaultKind};
use ou_telemetry::swift_demangle::to_apple_symbol_display_name;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const APP_UUID: &str = "70B89F27-1634-3580-A695-57CDB41D7743";
const APP_UUID_COMPACT: &str = "70b89f2716343580a69557cdb41d7743";
const NEXT_BUILD_UUID: &str = "1E3C5A79-2B4D-4F6E-8A1C-3E5B7D9F0A2C";
const UIKIT_UUID: &str = "77A62F2E-8212-30F3-84C1-E8497440ACF8";
const FOUNDATION_UUID: &str = "A1B2C3D4-5678-40AB-8DEF-1234567890AB";
const COREFOUNDATION_UUID: &str = "2B3C4D5E-6F70-4182-93A4-B5C6D7E8F901";
const LIBSYSTEM_KERNEL_UUID: &str = "3C4D5E6F-7081-4293-A4B5-C6D7E8F90A12";
const LIBOBJC_UUID: &str = "4D5E6F70-8192-43A4-B5C6-D7E8F90A1B23";
const DYLD_UUID: &str = "5E6F7081-92A3-44B5-86D7-E8F90A1B2C34";
const GRAPHICS_SERVICES_UUID: &str = "6F708192-A3B4-45C6-97E8-F90A1B2C3D45";

const APP_LOAD: u64 = 0x1_0000_4000;
const UIKIT_LOAD: u64 = 0x1_a3a0_0000;
const COREFOUNDATION_LOAD: u64 = 0x1_a1b0_0000;
const GRAPHICS_SERVICES_LOAD: u64 = 0x1_e4a0_0000;
const DYLD_LOAD: u64 = 0x1_c5e4_0000;
const LIBSYSTEM_KERNEL_LOAD: u64 = 0x1_e9c0_c000;
const LIBOBJC_LOAD: u64 = 0x1_9a2c_0000;

/// Where the next build moved the app's code: every function 4 KB later.
const MOVED_BY: u64 = 4096;
const TEXT_END: u64 = 400_000;

#[derive(Debug, Clone)]
struct FixtureFrame {
    binary_name: &'static str,
    binary_uuid: &'static str,
    offset: u64,
    load: u64,
}

fn frame(
    binary_name: &'static str,
    binary_uuid: &'static str,
    load: u64,
    offset: u64,
) -> FixtureFrame {
    FixtureFrame {
        binary_name,
        binary_uuid,
        offset,
        load,
    }
}

/// The crash's main thread, the innermost first: two of the app's frames
/// (CartViewController.checkout(), then its button action), UIKit's event dispatch, the run
/// loop, and main.
fn crash_main_thread() -> Vec<FixtureFrame> {
    vec![
        frame("MyApp", APP_UUID, APP_LOAD, 229_796),
        frame("MyApp", APP_UUID, APP_LOAD, 188_420),
        frame("UIKitCore", UIKIT_UUID, UIKIT_LOAD, 1_361_368),
        frame("UIKitCore", UIKIT_UUID, UIKIT_LOAD, 1_053_236),
        frame(
            "CoreFoundation",
            COREFOUNDATION_UUID,
            COREFOUNDATION_LOAD,
            1_233_892,
        ),
        frame(
            "GraphicsServices",
            GRAPHICS_SERVICES_UUID,
            GRAPHICS_SERVICES_LOAD,
            6956,
        ),
        frame("UIKitCore", UIKIT_UUID, UIKIT_LOAD, 2_744_560),
        frame("MyApp", APP_UUID, APP_LOAD, 20320),
        frame("dyld", DYLD_UUID, DYLD_LOAD, 41300),
    ]
}

/// A thread that was only waiting.
fn idle_thread() -> Vec<FixtureFrame> {
    vec![
        frame(
            "libsystem_kernel.dylib",
            LIBSYSTEM_KERNEL_UUID,
            LIBSYSTEM_KERNEL_LOAD,
            8660,
        ),
        frame(
            "libsystem_kernel.dylib",
            LIBSYSTEM_KERNEL_UUID,
            LIBSYSTEM_KERNEL_LOAD,
            6312,
        ),
    ]
}

/// The uncaught NSRangeException's throw site and what called it.
fn throw_site() -> Vec<FixtureFrame> {
    vec![
        frame(
            "CoreFoundation",
            COREFOUNDATION_UUID,
            COREFOUNDATION_LOAD,
            1032,
        ),
        frame("MyApp", APP_UUID, APP_LOAD, 150_240),
        frame("MyApp", APP_UUID, APP_LOAD, 188_420),
        frame("UIKitCore", UIKIT_UUID, UIKIT_LOAD, 1_361_368),
        frame(
            "CoreFoundation",
            COREFOUNDATION_UUID,
            COREFOUNDATION_LOAD,
            1_233_892,
        ),
        frame(
            "GraphicsServices",
            GRAPHICS_SERVICES_UUID,
            GRAPHICS_SERVICES_LOAD,
            6956,
        ),
        frame("UIKitCore", UIKIT_UUID, UIKIT_LOAD, 2_744_560),
        frame("MyApp", APP_UUID, APP_LOAD, 20320),
        frame("dyld", DYLD_UUID, DYLD_LOAD, 41300),
    ]
}

/// KSCrash's crashed thread for it: the exception's own backtrace.
fn nsexception_kscrash_thread() -> Vec<FixtureFrame> {
    let mut frames = vec![
        frame(
            "CoreFoundation",
            COREFOUNDATION_UUID,
            COREFOUNDATION_LOAD,
            646_068,
        ),
        frame("libobjc.A.dylib", LIBOBJC_UUID, LIBOBJC_LOAD, 101_180),
    ];
    frames.extend(throw_site());
    frames
}

/// MetricKit's: the thread as it aborted, the throw site beneath the abort.
fn nsexception_metrickit_thread() -> Vec<FixtureFrame> {
    let mut frames = vec![
        frame(
            "libsystem_kernel.dylib",
            LIBSYSTEM_KERNEL_UUID,
            LIBSYSTEM_KERNEL_LOAD,
            31452,
        ),
        frame(
            "libsystem_kernel.dylib",
            LIBSYSTEM_KERNEL_UUID,
            LIBSYSTEM_KERNEL_LOAD,
            29080,
        ),
        frame("libobjc.A.dylib", LIBOBJC_UUID, LIBOBJC_LOAD, 102_564),
        frame("libobjc.A.dylib", LIBOBJC_UUID, LIBOBJC_LOAD, 101_300),
    ];
    frames.extend(throw_site());
    frames
}

/// The hang: the main thread waiting on a lock the app's sync code held.
fn hang_main_thread() -> Vec<FixtureFrame> {
    vec![
        frame(
            "libsystem_kernel.dylib",
            LIBSYSTEM_KERNEL_UUID,
            LIBSYSTEM_KERNEL_LOAD,
            4812,
        ),
        frame("Foundation", FOUNDATION_UUID, 0x1_a2f0_0000, 501_236),
        frame("MyApp", APP_UUID, APP_LOAD, 310_544),
        frame("MyApp", APP_UUID, APP_LOAD, 310_112),
        frame("UIKitCore", UIKIT_UUID, UIKIT_LOAD, 2_744_560),
        frame("MyApp", APP_UUID, APP_LOAD, 20320),
        frame("dyld", DYLD_UUID, DYLD_LOAD, 41300),
    ]
}

/// A thread of the next build: the app's frames moved, Apple's as they were.
fn in_next_build(frames: Vec<FixtureFrame>) -> Vec<FixtureFrame> {
    frames
        .into_iter()
        .map(|current| {
            if current.binary_uuid == APP_UUID {
                FixtureFrame {
                    binary_uuid: NEXT_BUILD_UUID,
                    offset: current.offset + MOVED_BY,
                    ..current
                }
            } else {
                current
            }
        })
        .collect()
}

/// One thread in Apple's own shape: the innermost frame at the root, its caller in its
/// subFrames, and so on.
fn apple_thread(frames: &[FixtureFrame], attributed: bool) -> Value {
    let mut root: Option<Value> = None;
    for current in frames.iter().rev() {
        let mut node = json!({
            "binaryUUID": current.binary_uuid,
            "offsetIntoBinaryTextSegment": current.offset,
            "sampleCount": 1,
            "binaryName": current.binary_name,
            "address": current.load + current.offset,
        });
        if let Some(child) = root.take() {
            node["subFrames"] = json!([child]);
        }
        root = Some(node);
    }
    json!({
        "threadAttributed": attributed,
        "callStackRootFrames": root.map(|r| vec![r]).unwrap_or_default(),
    })
}

/// MetricKit's call stack tree, as `MXCallStackTree.jsonRepresentation()` writes it.
fn metrickit_tree(threads: &[(Vec<FixtureFrame>, bool)]) -> String {
    json!({
        "callStackPerThread": true,
        "callStacks": threads
            .iter()
            .map(|(frames, attributed)| apple_thread(frames, *attributed))
            .collect::<Vec<_>>(),
    })
    .to_string()
}

/// One KSCrash frame line, exactly as KSCrashReportFilterAppleFmt writes it.
fn kscrash_frame_line(current: &FixtureFrame, index: usize) -> String {
    format!(
        "{:<4}{:<30}\t0x{:016x} 0x{:x} + {}",
        index,
        current.binary_name,
        current.load + current.offset,
        current.load,
        current.offset
    )
}

struct Image {
    name: &'static str,
    uuid: &'static str,
    load: u64,
    size: u64,
    arch: &'static str,
    path: &'static str,
}

const IMAGES: &[Image] = &[
    Image {
        name: "MyApp",
        uuid: APP_UUID,
        load: APP_LOAD,
        size: 0x164000,
        arch: "arm64",
        path: "/private/var/containers/Bundle/Application/1C2D3E4F-5A6B-4C7D-8E9F-0A1B2C3D4E5F/MyApp.app/MyApp",
    },
    Image {
        name: "libobjc.A.dylib",
        uuid: LIBOBJC_UUID,
        load: LIBOBJC_LOAD,
        size: 0x40000,
        arch: "arm64e",
        path: "/usr/lib/libobjc.A.dylib",
    },
    Image {
        name: "CoreFoundation",
        uuid: COREFOUNDATION_UUID,
        load: COREFOUNDATION_LOAD,
        size: 0x500000,
        arch: "arm64e",
        path: "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation",
    },
    Image {
        name: "UIKitCore",
        uuid: UIKIT_UUID,
        load: UIKIT_LOAD,
        size: 0x1600000,
        arch: "arm64e",
        path: "/System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore",
    },
    Image {
        name: "dyld",
        uuid: DYLD_UUID,
        load: DYLD_LOAD,
        size: 0x60000,
        arch: "arm64e",
        path: "/usr/lib/dyld",
    },
    Image {
        name: "GraphicsServices",
        uuid: GRAPHICS_SERVICES_UUID,
        load: GRAPHICS_SERVICES_LOAD,
        size: 0x10000,
        arch: "arm64e",
        path: "/System/Library/PrivateFrameworks/GraphicsServices.framework/GraphicsServices",
    },
    Image {
        name: "libsystem_kernel.dylib",
        uuid: LIBSYSTEM_KERNEL_UUID,
        load: LIBSYSTEM_KERNEL_LOAD,
        size: 0x40000,
        arch: "arm64e",
        path: "/usr/lib/system/libsystem_kernel.dylib",
    },
];

/// A KSCrash report in its default unsymbolicated Apple format. `with_images` false is a report
/// KSCrash cut at 25 KB, its binary images gone.
fn kscrash_report(
    exception_type: &str,
    exception_codes: &str,
    crashed: Vec<FixtureFrame>,
    others: Vec<Vec<FixtureFrame>>,
    last_exception_backtrace: Option<Vec<FixtureFrame>>,
    with_images: bool,
) -> String {
    let crashed_index = 0;
    let mut lines: Vec<String> = [
        "Incident Identifier: 9A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D",
        "CrashReporter Key:   5f1c0a62e7b0a4f1c3d2e1f0a9b8c7d6e5f4a3b2",
        "Hardware Model:      iPhone15,2",
        "Process:         MyApp [4521]",
        "Path:            /private/var/containers/Bundle/Application/1C2D3E4F-5A6B-4C7D-8E9F-0A1B2C3D4E5F/MyApp.app/MyApp",
        "Identifier:      com.example.myapp",
        "Version:         4.2 (812)",
        "Code Type:       ARM-64",
        "Parent Process:  ? [1]",
        "",
        "Date/Time:       2026-11-19 10:14:03.123 +0000",
        "OS Version:      iOS 18.1 (22B83)",
        "Report Version:  104",
        "",
    ]
    .iter()
    .map(|line| (*line).to_string())
    .collect();
    lines.push(format!("Exception Type:  {exception_type}"));
    lines.push(format!("Exception Codes: {exception_codes}"));
    lines.push(format!("Triggered by Thread:  {crashed_index}"));

    let mut threads = others;
    threads.insert(crashed_index, crashed);
    for (index, thread_frames) in threads.iter().enumerate() {
        lines.push(String::new());
        if index == 0 {
            lines.push("Thread 0 name:  Dispatch queue: com.apple.main-thread".to_string());
        }
        lines.push(if index == crashed_index {
            format!("Thread {index} Crashed:")
        } else {
            format!("Thread {index}:")
        });
        for (frame_index, current) in thread_frames.iter().enumerate() {
            lines.push(kscrash_frame_line(current, frame_index));
        }
    }

    if let Some(backtrace) = last_exception_backtrace {
        lines.push(String::new());
        lines.push("Last Exception Backtrace:".to_string());
        for (frame_index, current) in backtrace.iter().enumerate() {
            lines.push(kscrash_frame_line(current, frame_index));
        }
    }

    lines.push(String::new());
    lines.push(format!(
        "Thread {crashed_index} crashed with ARM Thread State (64-bit):"
    ));
    lines.push(
        "    x0: 0x0000000000000000   x1: 0x0000000000000010   x2: 0x0000000000000001".to_string(),
    );
    lines.push(
        "    fp: 0x000000016f9b2f30   lr: 0x0000000100032004   sp: 0x000000016f9b2ef0".to_string(),
    );

    if with_images {
        lines.push(String::new());
        lines.push("Binary Images:".to_string());
        for image in IMAGES {
            lines.push(format!(
                "0x{:x} - 0x{:x} {} {}  <{}> {}",
                image.load,
                image.load + image.size - 1,
                image.name,
                image.arch,
                image.uuid.replace('-', "").to_lowercase(),
                image.path
            ));
        }
        lines.push(String::new());
        lines.push("EOF".to_string());
        lines.push(String::new());
    }
    lines.join("\n")
}

fn crash_kscrash_report() -> String {
    kscrash_report(
        "EXC_BAD_ACCESS (SIGSEGV)",
        "KERN_INVALID_ADDRESS at 0x0000000000000010",
        crash_main_thread(),
        vec![idle_thread()],
        None,
        true,
    )
}

fn nsexception_kscrash_report() -> String {
    kscrash_report(
        "EXC_CRASH (SIGABRT)",
        "0x0000000000000000, 0x0000000000000000",
        nsexception_kscrash_thread(),
        Vec::new(),
        Some(nsexception_kscrash_thread()),
        true,
    )
}

/// KSCrash's report of the same crash in the next build.
fn next_build_kscrash_report() -> String {
    kscrash_report(
        "EXC_BAD_ACCESS (SIGSEGV)",
        "KERN_INVALID_ADDRESS at 0x0000000000000010",
        in_next_build(crash_main_thread()),
        vec![idle_thread()],
        None,
        true,
    )
    .replacen(
        APP_UUID_COMPACT,
        &NEXT_BUILD_UUID.replace('-', "").to_lowercase(),
        1,
    )
}

/// The app's functions in the build the fixtures crashed in (`APP_UUID`).
const APP_SYMBOLS: &[(u64, &str)] = &[
    (20000, "main"),
    (150_032, "$s5MyApp4CartV3addyyAA4ItemVF"),
    (188_368, "$s5MyApp18CartViewControllerC4loadyyKF"),
    (229_064, "$s5MyApp18CartViewControllerC8checkoutyyF"),
    (310_000, "$s5MyApp18CartViewControllerC5fetch2idS2i_tYaKF"),
    (310_500, "$s5MyApp8topLevelyS2i_SitF"),
];

fn table_of(moved_by: u64) -> AppleSymbolTable {
    AppleSymbolTable {
        offsets: APP_SYMBOLS
            .iter()
            .map(|(offset, _)| offset + moved_by)
            .collect(),
        names: APP_SYMBOLS
            .iter()
            .map(|(_, name)| (*name).to_string())
            .collect(),
        text_end_offset: TEXT_END + moved_by,
    }
}

fn tables() -> HashMap<String, AppleSymbolTable> {
    HashMap::from([
        (APP_UUID.to_string(), table_of(0)),
        (NEXT_BUILD_UUID.to_string(), table_of(MOVED_BY)),
    ])
}

fn symbolicated(text: &str) -> AppleSymbolicationResult {
    symbolicated_with(text, &tables())
}

fn symbolicated_with(
    text: &str,
    tables: &HashMap<String, AppleSymbolTable>,
) -> AppleSymbolicationResult {
    match parse_apple_crash_report(text) {
        Some(report) => symbolicate_apple_report(&report, tables, to_apple_symbol_display_name),
        None => AppleSymbolicationResult {
            text: String::new(),
            resolved_frames: usize::MAX,
        },
    }
}

fn drawn(tree: &str, kind: MobileAppFaultKind) -> String {
    to_readable_metrickit_stack_trace(tree, kind).unwrap_or_default()
}

/// The attributed thread's frames, as grouping reads them back.
fn attributed_frames(text: &str) -> Vec<String> {
    let Some(report) = parse_apple_crash_report(text) else {
        return Vec::new();
    };
    let Some(thread) = get_attributed_apple_thread(&report) else {
        return Vec::new();
    };
    thread
        .frames
        .iter()
        .map(|frame| match &frame.symbol {
            Some(symbol) => format!("{}: {symbol}", frame.binary_name),
            None => format!(
                "{} + {}",
                frame.binary_name,
                frame.offset.map_or("null".to_string(), |o| o.to_string())
            ),
        })
        .collect()
}

fn grouping(exception_type: &str, stack_trace: &str) -> (ExceptionGroupingBasis, Vec<String>) {
    let key = grouping_key_v2(&ExceptionContent {
        exception_type: exception_type.to_string(),
        message: "Could not access memory".to_string(),
        stack_trace: stack_trace.to_string(),
    });
    (key.basis, key.parts)
}

fn frame_at(index: u64, offset: Option<u64>) -> AppleCrashFrame {
    AppleCrashFrame {
        index,
        binary_name: "MyApp".to_string(),
        offset,
        address: None,
        load_address: None,
        symbol: None,
        symbol_offset: None,
        line_index: 0,
    }
}

#[test]
fn a_report_asks_for_the_apps_own_builds_once_each() {
    let ask = |text: &str| parse_apple_crash_report(text).map(|r| get_apple_report_debug_ids(&r));
    assert_eq!(
        ask(&crash_kscrash_report()),
        Some(vec![APP_UUID.to_string()])
    );
    let crash_tree = metrickit_tree(&[(idle_thread(), false), (crash_main_thread(), true)]);
    assert_eq!(
        ask(&drawn(&crash_tree, MobileAppFaultKind::Crash)),
        Some(vec![APP_UUID.to_string()])
    );
    // A report KSCrash cut before its binary images names no build to ask for.
    let cut = kscrash_report(
        "EXC_BAD_ACCESS (SIGSEGV)",
        "KERN_INVALID_ADDRESS at 0x0000000000000010",
        crash_main_thread(),
        Vec::new(),
        None,
        false,
    );
    assert_eq!(ask(&cut), Some(Vec::new()));
}

#[test]
fn a_frame_is_named_by_the_function_it_is_in_a_callers_one_byte_earlier() {
    let build_one = table_of(0);
    assert_eq!(
        resolve_apple_frame(&frame_at(0, Some(229_064)), &build_one),
        Some(AppleSymbolMatch {
            name: "$s5MyApp18CartViewControllerC8checkoutyyF".to_string(),
            symbol_offset: 0
        })
    );
    // checkout() starts at 229064: a call at load()'s very end returns there.
    assert_eq!(
        resolve_apple_frame(&frame_at(1, Some(229_064)), &build_one),
        Some(AppleSymbolMatch {
            name: "$s5MyApp18CartViewControllerC4loadyyKF".to_string(),
            symbol_offset: 229_064 - 188_368
        })
    );
    assert_eq!(
        resolve_apple_frame(&frame_at(1, Some(188_420)), &build_one),
        Some(AppleSymbolMatch {
            name: "$s5MyApp18CartViewControllerC4loadyyKF".to_string(),
            symbol_offset: 52
        })
    );
    assert_eq!(
        resolve_apple_frame(&frame_at(0, Some(100)), &build_one),
        None
    );
    assert_eq!(
        resolve_apple_frame(&frame_at(0, Some(TEXT_END)), &build_one),
        None
    );
    assert_eq!(resolve_apple_frame(&frame_at(0, None), &build_one), None);
}

#[test]
fn a_kscrash_crash_names_each_of_the_apps_frames_beside_where_it_was() {
    let report = crash_kscrash_report();
    let result = symbolicated(&report);
    assert_eq!(result.resolved_frames, 3);
    let lines: Vec<&str> = result.text.split('\n').collect();
    for expected in [
        "0   MyApp                          0x000000010003c1a4 0x100004000 + 229796 (CartViewController.checkout() + 732)",
        "1   MyApp                          0x0000000100032004 0x100004000 + 188420 (CartViewController.load() + 52)",
        "7   MyApp                          0x0000000100008f60 0x100004000 + 20320 (main + 320)",
    ] {
        assert!(lines.contains(&expected), "{expected}\n{}", result.text);
    }

    // Apple's frames and everything else of the report stay as they were.
    let before: Vec<&str> = report.split('\n').collect();
    assert_eq!(lines.len(), before.len());
    let changed: Vec<usize> = (0..before.len())
        .filter(|i| before[*i] != lines[*i])
        .collect();
    assert_eq!(changed.len(), 3);
    for index in changed {
        assert!(before[index].contains("MyApp"));
    }
    assert!(lines.contains(&"Exception Type:  EXC_BAD_ACCESS (SIGSEGV)"));
    assert!(lines
        .contains(&"2   UIKitCore                     \t0x00000001a3b4c5d8 0x1a3a00000 + 1361368"));

    // It reads back with each frame's function and its offset.
    assert_eq!(
        attributed_frames(&result.text),
        vec![
            "MyApp: CartViewController.checkout()",
            "MyApp: CartViewController.load()",
            "UIKitCore + 1361368",
            "UIKitCore + 1053236",
            "CoreFoundation + 1233892",
            "GraphicsServices + 6956",
            "UIKitCore + 2744560",
            "MyApp: main",
            "dyld + 41300",
        ]
    );
    let read_back = parse_apple_crash_report(&result.text);
    let first = read_back
        .as_ref()
        .and_then(get_attributed_apple_thread)
        .and_then(|thread| thread.frames.first().cloned());
    assert_eq!(first.as_ref().and_then(|f| f.offset), Some(229_796));
    assert_eq!(first.and_then(|f| f.symbol_offset), Some(732));
}

#[test]
fn an_uncaught_exceptions_backtrace_is_named_too() {
    let named = symbolicated(&nsexception_kscrash_report());
    assert_eq!(named.resolved_frames, 6);
    assert!(
        named.text.contains("(Cart.add(_:) + 208)"),
        "{}",
        named.text
    );
}

#[test]
fn with_no_table_for_its_build_nothing_is_named() {
    let report = crash_kscrash_report();
    let none = symbolicated_with(&report, &HashMap::new());
    assert_eq!(none.resolved_frames, 0);
    assert_eq!(none.text, report);
    let other = symbolicated_with(
        &report,
        &HashMap::from([(NEXT_BUILD_UUID.to_string(), table_of(MOVED_BY))]),
    );
    assert_eq!(other.resolved_frames, 0);
}

#[test]
fn a_name_with_nothing_to_show_leaves_its_frame_and_a_name_stays_on_its_line() {
    let report = crash_kscrash_report();
    let Some(parsed) = parse_apple_crash_report(&report) else {
        return;
    };
    let blank = symbolicate_apple_report(&parsed, &tables(), |_| "  ".to_string());
    assert_eq!(blank.resolved_frames, 0);
    assert_eq!(blank.text, report);
    let broken = symbolicate_apple_report(&parsed, &tables(), |symbol| {
        format!("{symbol}\nThread 9 Crashed:")
    });
    assert_eq!(broken.text.split('\n').count(), report.split('\n').count());
    assert!(!broken.text.contains("\nThread 9 Crashed:"));
}

#[test]
fn metrickits_crash_and_hang_are_named() {
    let crash_tree = metrickit_tree(&[(idle_thread(), false), (crash_main_thread(), true)]);
    let result = symbolicated(&drawn(&crash_tree, MobileAppFaultKind::Crash));
    assert_eq!(result.resolved_frames, 3);
    assert_eq!(
        attributed_frames(&result.text),
        vec![
            "MyApp: CartViewController.checkout()",
            "MyApp: CartViewController.load()",
            "UIKitCore + 1361368",
            "UIKitCore + 1053236",
            "CoreFoundation + 1233892",
            "GraphicsServices + 6956",
            "UIKitCore + 2744560",
            "MyApp: main",
            "dyld + 41300",
        ]
    );
    let hang_tree = metrickit_tree(&[(hang_main_thread(), true), (idle_thread(), false)]);
    let hang = symbolicated(&drawn(&hang_tree, MobileAppFaultKind::Hang));
    assert_eq!(
        attributed_frames(&hang.text)[..4].to_vec(),
        vec![
            "libsystem_kernel.dylib + 4812",
            "Foundation + 501236",
            "MyApp: topLevel(_:_:)",
            "MyApp: CartViewController.fetch(id:)",
        ]
    );
}

#[test]
fn without_dsyms_a_crash_groups_by_offsets_which_hold_within_one_build_only() {
    let one = grouping("EXC_BAD_ACCESS", &crash_kscrash_report());
    let two = grouping("EXC_BAD_ACCESS", &next_build_kscrash_report());
    assert_eq!(one.0, ExceptionGroupingBasis::InAppFrames);
    assert_eq!(
        one.1,
        vec!["MyApp|+229796", "MyApp|+188420", "MyApp|+20320"]
    );
    assert_ne!(two.1, one.1);
}

#[test]
fn with_each_builds_dsym_the_same_crash_in_two_builds_is_one_exception() {
    let one = grouping(
        "EXC_BAD_ACCESS",
        &symbolicated(&crash_kscrash_report()).text,
    );
    let two = grouping(
        "EXC_BAD_ACCESS",
        &symbolicated(&next_build_kscrash_report()).text,
    );
    assert_eq!(one.0, ExceptionGroupingBasis::InAppFrames);
    assert_eq!(
        one.1,
        vec![
            "MyApp|CartViewController.checkout()",
            "MyApp|CartViewController.load()",
            "MyApp|main",
        ]
    );
    assert_eq!(two, one);

    // And so is MetricKit's report of it, in either build.
    for tree in [
        metrickit_tree(&[(idle_thread(), false), (crash_main_thread(), true)]),
        metrickit_tree(&[
            (idle_thread(), false),
            (in_next_build(crash_main_thread()), true),
        ]),
    ] {
        assert_eq!(
            grouping(
                "EXC_BAD_ACCESS",
                &symbolicated(&drawn(&tree, MobileAppFaultKind::Crash)).text
            ),
            one
        );
    }

    // A hang in two builds is one exception too.
    let hang_one = metrickit_tree(&[(hang_main_thread(), true), (idle_thread(), false)]);
    let hang_two = metrickit_tree(&[
        (in_next_build(hang_main_thread()), true),
        (idle_thread(), false),
    ]);
    assert_eq!(
        grouping(
            "Hang",
            &symbolicated(&drawn(&hang_one, MobileAppFaultKind::Hang)).text
        ),
        grouping(
            "Hang",
            &symbolicated(&drawn(&hang_two, MobileAppFaultKind::Hang)).text
        )
    );
}

#[test]
fn a_frame_the_device_named_mangled_groups_with_the_one_a_dsym_named() {
    let device_named = crash_kscrash_report()
        .replacen(
            "0x000000010003c1a4 0x100004000 + 229796",
            "0x000000010003c1a4 $s5MyApp18CartViewControllerC8checkoutyyF + 732",
            1,
        )
        .replacen(
            "0x0000000100032004 0x100004000 + 188420",
            "0x0000000100032004 $s5MyApp18CartViewControllerC4loadyyKF + 52",
            1,
        )
        .replacen(
            "0x0000000100008f60 0x100004000 + 20320",
            "0x0000000100008f60 main + 320",
            1,
        );
    assert_eq!(
        grouping("EXC_BAD_ACCESS", &device_named),
        grouping(
            "EXC_BAD_ACCESS",
            &symbolicated(&crash_kscrash_report()).text
        )
    );
}

#[test]
fn a_different_crash_in_the_same_function_is_told_apart_by_what_called_it() {
    let mut crashed = crash_main_thread();
    crashed[1].offset = 150_100;
    let elsewhere = kscrash_report(
        "EXC_BAD_ACCESS (SIGSEGV)",
        "KERN_INVALID_ADDRESS at 0x0000000000000010",
        crashed,
        Vec::new(),
        None,
        true,
    );
    assert_eq!(
        grouping("EXC_BAD_ACCESS", &symbolicated(&elsewhere).text).1,
        vec![
            "MyApp|CartViewController.checkout()",
            "MyApp|Cart.add(_:)",
            "MyApp|main",
        ]
    );
}

#[test]
fn an_nsexception_kscrash_and_metrickit_both_reported_groups_by_the_same_app_functions() {
    let kscrash = grouping(
        "NSRangeException",
        &symbolicated(&nsexception_kscrash_report()).text,
    );
    let tree = metrickit_tree(&[(nsexception_metrickit_thread(), true)]);
    let metrickit = grouping(
        "NSRangeException",
        &symbolicated(&drawn(&tree, MobileAppFaultKind::Crash)).text,
    );
    assert_eq!(
        kscrash.1,
        vec![
            "MyApp|Cart.add(_:)",
            "MyApp|CartViewController.load()",
            "MyApp|main",
        ]
    );
    assert_eq!(metrickit, kscrash);
}

/// A table source that counts its reads and can fail.
struct CountingSource {
    reads: AtomicUsize,
    fail: bool,
}

#[async_trait::async_trait]
impl AppleSymbolTableSource for CountingSource {
    async fn symbol_tables(
        &self,
        _project_id: &str,
        debug_ids: &[String],
    ) -> Result<HashMap<String, AppleSymbolTable>, String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        if self.fail {
            return Err("the database is down".to_string());
        }
        Ok(tables()
            .into_iter()
            .filter(|(debug_id, _)| debug_ids.contains(debug_id))
            .collect())
    }
}

#[tokio::test]
async fn a_build_is_read_once_for_every_ingest_asking_at_once_and_kept() {
    let source = Arc::new(CountingSource {
        reads: AtomicUsize::new(0),
        fail: false,
    });
    let project = uuid::Uuid::new_v4().to_string();
    let report = crash_kscrash_report();
    let runs = (0..8).map(|_| {
        let source: Arc<dyn AppleSymbolTableSource> = source.clone();
        let project = project.clone();
        let report = report.clone();
        async move { symbolicate_stack_trace(source, &project, &report).await }
    });
    let named = futures::future::join_all(runs).await;
    assert!(named.iter().all(|text| text
        .as_deref()
        .is_some_and(|text| text.contains("(CartViewController.checkout() + 732)"))));
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);

    // Kept: the next crash of the build reads nothing.
    let source_dyn: Arc<dyn AppleSymbolTableSource> = source.clone();
    let again = get_tables(source_dyn, &project, &[APP_UUID.to_string()]).await;
    assert!(again.is_ok_and(|tables| tables.contains_key(APP_UUID)));
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_read_that_fails_leaves_the_stack_as_it_was_and_is_tried_again() {
    let failing = Arc::new(CountingSource {
        reads: AtomicUsize::new(0),
        fail: true,
    });
    let project = uuid::Uuid::new_v4().to_string();
    let report = crash_kscrash_report();
    let source: Arc<dyn AppleSymbolTableSource> = failing.clone();
    assert_eq!(
        symbolicate_stack_trace(source, &project, &report).await,
        None
    );
    let source: Arc<dyn AppleSymbolTableSource> = failing.clone();
    assert_eq!(
        symbolicate_stack_trace(source, &project, &report).await,
        None
    );
    assert_eq!(failing.reads.load(Ordering::SeqCst), 2);
    // Anything but an Apple report is never read for.
    let source: Arc<dyn AppleSymbolTableSource> = failing.clone();
    assert_eq!(
        symbolicate_stack_trace(source, &project, "TypeError: x\n    at f (a.js:1:1)").await,
        None
    );
    assert_eq!(failing.reads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_ingest_dropped_while_its_build_is_read_leaves_the_read_to_end_on_its_own() {
    // The ingest's request is cancelled while the build's table is being read.
    let source = Arc::new(CountingSource {
        reads: AtomicUsize::new(0),
        fail: false,
    });
    let project = uuid::Uuid::new_v4().to_string();
    let report = crash_kscrash_report();
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(5),
        symbolicate_stack_trace(source.clone(), &project, &report),
    )
    .await;
    assert!(dropped.is_err());
    // The read ends without it, and its build is kept: the next crash of it reads nothing.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);
    let named = symbolicate_stack_trace(source.clone(), &project, &report).await;
    assert!(named.is_some_and(|text| text.contains("(CartViewController.checkout() + 732)")));
    assert_eq!(source.reads.load(Ordering::SeqCst), 1);

    // A read that fails while its ingest is gone is taken out of the reads under way all the
    // same: each crash after it reads the build again, rather than the failure it left.
    let failing = Arc::new(CountingSource {
        reads: AtomicUsize::new(0),
        fail: true,
    });
    let project = uuid::Uuid::new_v4().to_string();
    let dropped = tokio::time::timeout(
        std::time::Duration::from_millis(5),
        symbolicate_stack_trace(failing.clone(), &project, &report),
    )
    .await;
    assert!(dropped.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    for _ in 0..2 {
        assert_eq!(
            symbolicate_stack_trace(failing.clone(), &project, &report).await,
            None
        );
    }
    assert_eq!(failing.reads.load(Ordering::SeqCst), 3);
}
