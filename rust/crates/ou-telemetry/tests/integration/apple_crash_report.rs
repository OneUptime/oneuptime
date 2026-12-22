//! An Apple crash report's threads, read back as Node's `AppleCrashReport.ts` reads them
//! (#9922): KSCrash's Apple-format report in its styles, and the threads OneUptime draws from
//! MetricKit. Ported from Node's `AppleCrashReport.test.ts`.

use ou_telemetry::apple_crash_report::{
    find_apple_image, get_attributed_apple_thread, is_apple_app_frame, is_apple_system_binary,
    parse_apple_crash_report, read_apple_frame_line, read_apple_image_line, AppleCrashFrame,
};

const APP_LOAD: u64 = 0x1_0000_4000;
const APP_UUID: &str = "70B89F27-1634-3580-A695-57CDB41D7743";

fn report_text() -> String {
    [
        "Exception Type:  EXC_BAD_ACCESS (SIGSEGV)",
        "Exception Codes: KERN_INVALID_ADDRESS at 0x0000000000000010",
        "Triggered by Thread:  1",
        "",
        "Thread 0 name:  Dispatch queue: com.apple.main-thread",
        "Thread 0:",
        "0   libsystem_kernel.dylib        \t0x00000001e9c0e1d4 0x1e9c0c000 + 8660",
        "",
        "Thread 1:",
        "0   MyApp                         \t0x000000010003c1a4 0x100004000 + 229796",
        "1   MyApp                         \t0x0000000100032004 0x100004000 + 188420",
        "2   UIKitCore                     \t0x00000001a3b4c5d8 0x1a3a00000 + 1361368",
        "",
        "Last Exception Backtrace:",
        "0   CoreFoundation                \t0x00000001a1b00408 0x1a1b00000 + 1032",
        "1   MyApp                         \t0x0000000100028ae0 0x100004000 + 150240",
        "",
        "Thread 1 crashed with ARM Thread State (64-bit):",
        "    x0: 0x0000000000000000   x1: 0x0000000000000010",
        "",
        "Binary Images:",
        "0x100004000 - 0x100167fff MyApp arm64  <70b89f2716343580a69557cdb41d7743> /private/var/containers/Bundle/Application/1C2D/MyApp.app/MyApp",
        "0x1a3a00000 - 0x1a4ffffff UIKitCore arm64e  <77a62f2e821230f384c1e8497440acf8> /System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore",
        "",
        "EOF",
    ]
    .join("\n")
}

#[test]
fn a_kscrash_report_reads_its_threads_exception_images_and_backtrace() {
    let Some(report) = parse_apple_crash_report(&report_text()) else {
        panic_free_fail("the report reads");
        return;
    };
    assert_eq!(report.threads.len(), 2);
    assert_eq!(report.mach_exception.as_deref(), Some("EXC_BAD_ACCESS"));
    assert_eq!(report.signal.as_deref(), Some("SIGSEGV"));
    // "Triggered by Thread: 1" marks the crashed thread, though it is not the first.
    let thread = get_attributed_apple_thread(&report);
    assert_eq!(thread.map(|t| t.index), Some(1));
    let frames = thread.map(|t| t.frames.clone()).unwrap_or_default();
    assert_eq!(frames.len(), 3);
    assert_eq!(
        frames[0],
        AppleCrashFrame {
            index: 0,
            binary_name: "MyApp".to_string(),
            offset: Some(229_796),
            address: Some(0x1_0003_c1a4),
            load_address: Some(APP_LOAD),
            symbol: None,
            symbol_offset: None,
            line_index: 9,
        }
    );
    // The NSException's throw site is kept apart from the threads.
    assert_eq!(
        report
            .last_exception_backtrace
            .as_ref()
            .map(|frames| frames.iter().map(|f| f.offset).collect::<Vec<_>>()),
        Some(vec![Some(1032), Some(150_240)])
    );
    assert_eq!(report.images.len(), 2);
    assert_eq!(report.images[0].debug_id.as_deref(), Some(APP_UUID));
    assert_eq!(report.images[0].architecture.as_deref(), Some("arm64"));
    assert_eq!(
        find_apple_image(&report, &frames[0]).and_then(|i| i.debug_id.clone()),
        Some(APP_UUID.to_string())
    );
    // The app's frames are told from Apple's by their paths.
    assert_eq!(
        frames
            .iter()
            .map(|f| is_apple_app_frame(&report, f))
            .collect::<Vec<_>>(),
        vec![true, true, false]
    );
    assert_eq!(report.lines.len(), report_text().split('\n').count());
}

/// Records why an expectation failed without panicking in a test helper's place.
fn panic_free_fail(what: &str) {
    assert!(what.is_empty(), "{what}");
}

#[test]
fn a_frame_named_by_the_devices_symbol_takes_its_offset_from_the_load_address() {
    let text = report_text().replacen(
        "2   UIKitCore                     \t0x00000001a3b4c5d8 0x1a3a00000 + 1361368",
        "2   UIKitCore                     \t0x00000001a3b4c5d8 -[UIApplication sendAction:to:from:forEvent:] + 96",
        1,
    );
    let frame = parse_apple_crash_report(&text).and_then(|report| {
        get_attributed_apple_thread(&report).and_then(|t| t.frames.get(2).cloned())
    });
    let Some(frame) = frame else {
        panic_free_fail("the frame reads");
        return;
    };
    assert_eq!(frame.binary_name, "UIKitCore");
    assert_eq!(
        frame.symbol.as_deref(),
        Some("-[UIApplication sendAction:to:from:forEvent:]")
    );
    assert_eq!(frame.symbol_offset, Some(96));
    assert_eq!(frame.load_address, Some(0x1_a3a0_0000));
    assert_eq!(frame.offset, Some(1_361_368));
}

#[test]
fn a_frame_reads_side_by_side_its_position_and_its_symbol() {
    assert_eq!(
        read_apple_frame_line(
            "7   MyApp                         \t0x0000000100008f60 0x100004000 + 20320 (main + 52)",
            3,
        ),
        Some(AppleCrashFrame {
            index: 7,
            binary_name: "MyApp".to_string(),
            offset: Some(20320),
            address: Some(0x1_0000_8f60),
            load_address: Some(APP_LOAD),
            symbol: Some("main".to_string()),
            symbol_offset: Some(52),
            line_index: 3,
        })
    );
}

#[test]
fn a_symbol_kscrash_could_not_name_is_no_symbol() {
    for line in [
        "1   MyApp                         \t0x0000000100032004 0x100004000 + 188420 ((null) + 0)",
        "1   MyApp                         \t0x0000000100032004 <redacted> + 12",
    ] {
        let frame = read_apple_frame_line(line, 0);
        assert!(frame.is_some(), "{line}");
        assert_eq!(frame.and_then(|f| f.symbol), None, "{line}");
    }
}

#[test]
fn a_binary_whose_name_has_spaces_in_it_is_read_whole() {
    assert_eq!(
        read_apple_frame_line(
            "0   My Shop App                   \t0x000000010003c1a4 0x100004000 + 229796",
            0,
        )
        .map(|f| f.binary_name),
        Some("My Shop App".to_string())
    );
    let drawn = read_apple_frame_line("0   My Shop App                    My Shop App + 229796", 0);
    assert_eq!(
        drawn.map(|f| (f.binary_name, f.offset)),
        Some(("My Shop App".to_string(), Some(229_796)))
    );
    let image = read_apple_image_line(
        "0x100004000 - 0x100167fff My Shop App arm64  <70b89f2716343580a69557cdb41d7743> /var/My Shop App.app/My Shop App",
    );
    assert_eq!(
        image.map(|i| (i.name, i.debug_id, i.path)),
        Some((
            "My Shop App".to_string(),
            Some(APP_UUID.to_string()),
            Some("/var/My Shop App.app/My Shop App".to_string())
        ))
    );
    assert_eq!(
        read_apple_image_line("MyApp <70B89F27-1634-3580-A695-57CDB41D7743>")
            .map(|i| (i.name, i.debug_id)),
        Some(("MyApp".to_string(), Some(APP_UUID.to_string())))
    );
}

#[test]
fn which_binaries_are_apples_by_path_then_by_name() {
    assert!(!is_apple_system_binary(
        "Kingfisher",
        Some("/private/var/containers/Bundle/Application/X/MyApp.app/Frameworks/Kingfisher.framework/Kingfisher")
    ));
    assert!(!is_apple_system_binary(
        "MyWidget",
        Some("/private/var/containers/Bundle/Application/X/MyApp.app/PlugIns/MyWidget.appex/MyWidget")
    ));
    assert!(is_apple_system_binary(
        "UIKitCore",
        Some("/System/Library/PrivateFrameworks/UIKitCore.framework/UIKitCore")
    ));
    assert!(is_apple_system_binary(
        "libswiftCore.dylib",
        Some("/usr/lib/swift/libswiftCore.dylib")
    ));
    assert!(is_apple_system_binary(
        "WebKit",
        Some("/private/preboot/Cryptexes/OS/System/Library/Frameworks/WebKit.framework/WebKit")
    ));
    for name in [
        "dyld",
        "libsystem_kernel.dylib",
        "libobjc.A.dylib",
        "UIKitCore",
        "Foundation",
        "CoreFoundation",
        "SwiftUI",
        "GraphicsServices",
    ] {
        assert!(is_apple_system_binary(name, None), "{name}");
    }
    for name in ["MyApp", "Kingfisher", "MyAppCore", "Alamofire"] {
        assert!(!is_apple_system_binary(name, None), "{name}");
    }
}

#[test]
fn anything_else_is_no_report() {
    let java_trace = [
        "java.lang.IllegalStateException: checkout failed",
        "\tat com.example.Cart.checkout(Cart.java:42)",
        "\tat com.example.CartActivity.onClick(CartActivity.java:17)",
    ]
    .join("\n");
    let huge = "x".repeat(5 * 1024 * 1024);
    for text in [
        "",
        "not a report",
        java_trace.as_str(),
        "Thread 0 Crashed:\n",
        "Thread 0:\nnot a frame\n",
        // A frame with no thread heading is no thread.
        "0   MyApp                         \t0x000000010003c1a4 0x100004000 + 229796",
        huge.as_str(),
    ] {
        assert!(parse_apple_crash_report(text).is_none(), "{:.60}", text);
    }
    // An address too large to hold exactly is no frame.
    assert_eq!(
        read_apple_frame_line(
            "0   MyApp                         \t0xffffffffffffffff 0x100004000 + 229796",
            0,
        ),
        None
    );
}

#[test]
fn a_very_long_line_is_read_in_linear_time() {
    // Node's readers read each character a fixed number of times: a line as long as a report
    // may be ends in moments, a frame or not.
    let long_name = "A ".repeat(400_000);
    let started = std::time::Instant::now();
    let _ = read_apple_frame_line(&format!("0   {long_name}0x1 + 1"), 0);
    let _ = read_apple_image_line(&format!("0x1 - 0x2 {long_name}"));
    let _ = read_apple_frame_line(&format!("0   MyApp 0x1 0x1 + 1 ({long_name} + 1"), 0);
    // A frame drawn with no address, its name read twice over.
    let _ = read_apple_frame_line(&format!("0   {long_name}X + 1"), 0);
    assert_eq!(
        read_apple_frame_line(&format!("0   {long_name}A {long_name}A + 7"), 0)
            .map(|frame| (frame.binary_name.len(), frame.offset)),
        Some((long_name.len() + 1, Some(7)))
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}
