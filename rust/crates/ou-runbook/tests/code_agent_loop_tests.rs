//! The code agent's loop detector against Node's (`packages/Common/Types/AI/AgentLoopDetector.ts`).

use ou_runbook::{AgentLoopDetector, AgentLoopToolCall, AgentLoopVerdict};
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
