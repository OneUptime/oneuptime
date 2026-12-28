//! A MetricKit call stack tree, drawn as the text an Apple crash report draws an unsymbolicated
//! thread with, exactly as Node's `MetricKitCallStack` drew it (`MetricKitCallStack.test.ts` at
//! `9d77202ce4e`): the text an iOS crash or hang is stored, grouped, named by its dSYMs and paired
//! by (#9712, #9922, #9923).

use ou_telemetry::stack_trace_parser::{to_readable_metrickit_stack_trace, MobileAppFaultKind};
use serde_json::json;

/// The example opentelemetry-swift documents (StackTraceFormat.md): what 2.5.2 and later send.
fn simplified_tree() -> String {
    json!({
        "callStackPerThread": true,
        "callStacks": [
            {
                "threadAttributed": false,
                "callStackFrames": [
                    {"binaryUUID": "70B89F27-1634-3580-A695-57CDB41D7743", "offsetAddress": 165_304, "binaryName": "MetricKitTestApp"},
                    {"binaryUUID": "77A62F2E-8212-30F3-84C1-E8497440ACF8", "offsetAddress": 6948, "binaryName": "libdyld.dylib"},
                ],
            },
            {
                "threadAttributed": true,
                "callStackFrames": [
                    {"binaryUUID": "A1B2C3D4-5678-90AB-CDEF-1234567890AB", "offsetAddress": 42000, "binaryName": "Foundation"},
                ],
            },
        ],
    })
    .to_string()
}

/// Apple's own shape, as `MXCallStackTree.jsonRepresentation()` pretty-prints it.
const APPLE_TREE: &str = r#"{
  "callStacks" : [
    {
      "threadAttributed" : true,
      "callStackRootFrames" : [
        {
          "binaryUUID" : "70B89F27-1634-3580-A695-57CDB41D7743",
          "offsetIntoBinaryTextSegment" : 165304,
          "sampleCount" : 1,
          "subFrames" : [
            {
              "binaryUUID" : "77A62F2E-8212-30F3-84C1-E8497440ACF8",
              "offsetIntoBinaryTextSegment" : 6948,
              "sampleCount" : 1,
              "binaryName" : "libdyld.dylib",
              "address" : 7449245604
            }
          ],
          "binaryName" : "MetricKitTestApp",
          "address" : 4295123128
        }
      ]
    }
  ],
  "callStackPerThread" : true
}"#;

#[test]
fn the_crashed_thread_is_drawn_first_as_apple_s_crash_reports_draw_it() {
    assert_eq!(
        to_readable_metrickit_stack_trace(&simplified_tree(), MobileAppFaultKind::Crash).as_deref(),
        Some(
            [
                "Thread 1 Crashed:",
                "0   Foundation                     Foundation + 42000",
                "",
                "Thread 0:",
                "0   MetricKitTestApp               MetricKitTestApp + 165304",
                "1   libdyld.dylib                  libdyld.dylib + 6948",
                "",
                "Binary Images:",
                "Foundation <A1B2C3D4-5678-90AB-CDEF-1234567890AB>",
                "MetricKitTestApp <70B89F27-1634-3580-A695-57CDB41D7743>",
                "libdyld.dylib <77A62F2E-8212-30F3-84C1-E8497440ACF8>",
            ]
            .join("\n")
            .as_str()
        )
    );
}

#[test]
fn a_hang_s_thread_is_the_one_that_hung() {
    let text = to_readable_metrickit_stack_trace(&simplified_tree(), MobileAppFaultKind::Hang)
        .unwrap_or_default();
    assert_eq!(text.split('\n').next(), Some("Thread 1 Hung:"));
    assert!(!text.contains("Crashed"));
}

#[test]
fn with_apple_s_addresses_a_frame_reads_its_address_and_its_binary_s_load_address() {
    let text = to_readable_metrickit_stack_trace(APPLE_TREE, MobileAppFaultKind::Crash)
        .unwrap_or_default();
    // 4295123128 is 0x1000260b8, 165304 bytes into a binary loaded at 0xffffdb00; its caller,
    // nested in its subFrames, comes after it.
    assert!(
        text.contains("0   MetricKitTestApp               0x00000001000260b8 0xffffdb00 + 165304"),
        "{text}"
    );
    assert!(
        text.contains("1   libdyld.dylib                  0x00000001bc0277a4 0x1bc025c80 + 6948"),
        "{text}"
    );
    assert_eq!(text.split('\n').next(), Some("Thread 0 Crashed:"));
    // In Apple's `callStackTree` wrapper too.
    let wrapped = format!(r#"{{"callStackTree": {APPLE_TREE}}}"#);
    assert_eq!(
        to_readable_metrickit_stack_trace(&wrapped, MobileAppFaultKind::Crash).as_deref(),
        Some(text.as_str())
    );
}

/// Each frame of Apple's shape is inside the one that it called.
#[test]
fn a_thread_of_many_frames_in_apple_s_shape_is_read_to_its_last_frame() {
    let frames = 512;
    let tree = format!(
        r#"{{"callStackTree":{{"callStacks":[{{"threadAttributed":true,"callStackRootFrames":[{}{}]}}]}}}}"#,
        r#"{"offsetIntoBinaryTextSegment":7,"binaryName":"MyApp","subFrames":["#.repeat(frames),
        "]}".repeat(frames),
    );
    let text =
        to_readable_metrickit_stack_trace(&tree, MobileAppFaultKind::Crash).unwrap_or_default();
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines.len(), frames + 4);
    assert_eq!(lines[0], "Thread 0 Crashed:");
    assert_eq!(
        lines[1..=frames].last().copied(),
        Some("511 MyApp                          MyApp + 7")
    );
}

#[test]
fn a_sampled_tree_s_stacks_are_call_stacks_and_an_empty_stack_is_left_out() {
    let sampled = json!({
        "callStackPerThread": false,
        "callStacks": [{"threadAttributed": false, "callStackFrames": [{"binaryName": "App", "offsetAddress": 9}]}],
    })
    .to_string();
    assert_eq!(
        to_readable_metrickit_stack_trace(&sampled, MobileAppFaultKind::Hang).as_deref(),
        Some(
            [
                "Call stack 0:",
                "0   App                            App + 9",
                "",
                "Binary Images:",
                "App",
            ]
            .join("\n")
            .as_str()
        )
    );
    let with_empty = json!({
        "callStackPerThread": true,
        "callStacks": [
            {"threadAttributed": false, "callStackFrames": []},
            {"threadAttributed": false, "callStackFrames": [{"binaryName": "App", "binaryUUID": "U", "offsetAddress": 1}]},
        ],
    })
    .to_string();
    let text = to_readable_metrickit_stack_trace(&with_empty, MobileAppFaultKind::Crash)
        .unwrap_or_default();
    assert!(text.starts_with("Thread 1:\n"), "{text}");
    assert!(!text.contains("Thread 0:"));
}

#[test]
fn a_frame_it_cannot_read_is_skipped_and_anything_but_a_tree_is_none() {
    let partly = json!({
        "callStacks": [{"threadAttributed": true, "callStackFrames": [
            {"offsetAddress": 5},
            {"binaryName": "App"},
            {"binaryName": "  ", "offsetAddress": 3},
            {"binaryName": " App ", "offsetAddress": "12"},
            {"binaryName": "App", "offsetAddress": -1},
        ]}],
    })
    .to_string();
    assert_eq!(
        to_readable_metrickit_stack_trace(&partly, MobileAppFaultKind::Crash).as_deref(),
        Some(
            "Thread 0 Crashed:\n0   App                            App + 12\n\nBinary Images:\nApp"
        )
    );
    for text in [
        "",
        "Thread 0 Crashed:\n0 App",
        "{\"callStacks\": []}",
        "{\"callStacks\": [{\"threadAttributed\": true, \"callStackFrames\": []}]}",
        "{\"callStacks\": {}}",
        "{\"callStacks\": [] ",
    ] {
        assert_eq!(
            to_readable_metrickit_stack_trace(text, MobileAppFaultKind::Crash),
            None,
            "{text}"
        );
    }
}
