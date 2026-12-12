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
