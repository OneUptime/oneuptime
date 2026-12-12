//! The code agent's loop detector against Node's (`packages/Common/Types/AI/AgentLoopDetector.ts`).

use ou_runbook::{
    compact_messages, AgentLoopDetector, AgentLoopToolCall, AgentLoopVerdict, LlmMessage,
};
use serde_json::{json, Value};

fn call(name: &str, arguments: Value, output: &str, is_error: bool) -> AgentLoopToolCall {
    AgentLoopToolCall {
        name: name.to_string(),
        arguments,
        output: output.to_string(),
        is_error,
    }
}

#[test]
fn a_run_stopped_for_failing_the_same_way_stays_stopped() {
    let failing = call(
        "read_file",
        json!({ "path": "missing.txt" }),
        "Error: no such file",
        true,
    );
    let mut detector = AgentLoopDetector::new();
    assert_eq!(
        detector.record_round(std::slice::from_ref(&failing)),
        AgentLoopVerdict::Continue
    );
    assert_eq!(
        detector.record_round(std::slice::from_ref(&failing)),
        AgentLoopVerdict::Continue
    );
    assert_eq!(
        detector.record_round(std::slice::from_ref(&failing)),
        AgentLoopVerdict::Stop
    );
    // Node: a call that keeps failing the same way is stuck, whatever else the run
    // learns after it.
    let learning = call("list_directory", json!({ "path": "." }), "src", false);
    assert_eq!(detector.record_round(&[learning]), AgentLoopVerdict::Stop);
    assert_eq!(detector.record_round(&[]), AgentLoopVerdict::Continue);
}

#[test]
fn the_detector_says_why_in_nodes_words() {
    let failing = call("read_file", json!({ "path": "x" }), "Error: no", true);
    let mut detector = AgentLoopDetector::new();
    assert_eq!(detector.stop_reason(), None);
    for _ in 0..3 {
        detector.record_round(std::slice::from_ref(&failing));
    }
    assert_eq!(
        detector.stop_reason(),
        Some("read_file failed the same way 3 times with the same arguments")
    );

    let same = call("list_directory", json!({}), "src", false);
    let mut detector = AgentLoopDetector::new();
    let verdicts: Vec<AgentLoopVerdict> = (0..6)
        .map(|_| detector.record_round(std::slice::from_ref(&same)))
        .collect();
    assert_eq!(
        verdicts,
        [
            AgentLoopVerdict::Continue,
            AgentLoopVerdict::Continue,
            AgentLoopVerdict::Continue,
            AgentLoopVerdict::Nudge,
            AgentLoopVerdict::Continue,
            AgentLoopVerdict::Stop,
        ]
    );
    assert_eq!(
        detector.nudge_instruction(),
        "Your last 5 rounds of tool calls returned only results you had already seen. Do not \
         repeat them: try a different approach, or answer with what you have."
    );
    assert_eq!(
        detector.stop_reason(),
        Some("5 rounds of tool calls in a row returned nothing new")
    );
}

#[test]
fn arguments_written_differently_are_one_call() {
    // Node's canonicalArguments: arguments sent as JSON text are read as JSON, however
    // their keys are ordered or spaced, and any other text is compared trimmed.
    let mut detector = AgentLoopDetector::new();
    let verdicts: Vec<AgentLoopVerdict> = [
        json!({ "path": "a.txt", "range": [1, null, true] }),
        json!("{\"range\":[1,null,true],\"path\":\"a.txt\"}"),
        json!("  { \"path\": \"a.txt\", \"range\": [ 1, null, true ] }\n"),
    ]
    .into_iter()
    .map(|arguments| detector.record_round(&[call("read_file", arguments, "Error: no", true)]))
    .collect();
    assert_eq!(
        verdicts,
        [
            AgentLoopVerdict::Continue,
            AgentLoopVerdict::Continue,
            AgentLoopVerdict::Stop
        ]
    );

    let mut detector = AgentLoopDetector::new();
    let verdicts: Vec<AgentLoopVerdict> =
        [json!("not json"), json!(" not json\t"), json!("not json")]
            .into_iter()
            .map(|arguments| detector.record_round(&[call("search", arguments, "Error: no", true)]))
            .collect();
    assert_eq!(verdicts.last(), Some(&AgentLoopVerdict::Stop));

    // A JSON string in the text is that string, and other values are themselves.
    let mut detector = AgentLoopDetector::new();
    let verdicts: Vec<AgentLoopVerdict> = [json!("\"x\""), json!("x"), json!(7), json!(false)]
        .into_iter()
        .map(|arguments| detector.record_round(&[call("search", arguments, "Error: no", true)]))
        .collect();
    assert_eq!(verdicts, [AgentLoopVerdict::Continue; 4]);
}

#[test]
fn compaction_shortens_only_long_tool_answers_before_the_last_three_messages() {
    let message = |role: &str, content: String| LlmMessage {
        role: role.to_string(),
        content,
        tool_calls: Vec::new(),
        tool_call_id: None,
    };
    let long = "x".repeat(300);
    let mut messages = vec![
        message("system", long.clone()),
        message("user", long.clone()),
        message("tool", long.clone()),
        message("tool", "short".to_string()),
        message("assistant", long.clone()),
        message("tool", long.clone()),
        message("user", long.clone()),
        message("tool", long.clone()),
    ];
    assert!(compact_messages(&mut messages, 1_000));
    // Only the long tool answer among the third to the fourth-last message.
    let compacted: Vec<bool> = messages
        .iter()
        .map(|m| {
            m.content
                .starts_with("[compacted tool output (300 chars): xxx")
        })
        .collect();
    assert_eq!(
        compacted,
        [false, false, true, false, false, false, false, false]
    );
}
