//! What a person may do to one step of a run, and when.
//!
//! A run stops for a person on a Manual step, before a step that asks for approval, and, where it
//! began before approvals moved, after one. The step it waits on can be completed or skipped, and
//! the run goes on. While it waits, a later step that stops for nobody can be skipped ahead of its
//! turn. A step that is there to stop the run cannot: its stop would be gone before the run gets
//! to it. Nothing can be changed while a worker takes the run forward, because the worker writes
//! all the steps back each time one of them ends.
//!
//! A run's page offers what `RunbookStepAction.ts` allows, so the two say the same.

use super::{
    has_approval_after_step, step_requires_approval_before_running, ManualStepAction,
    RunbookExecutionStatus, RunbookStepExecutionState, RunbookStepExecutionStatus, RunbookStepType,
};

/// Whether `action` at the step `steps[target]` has its run go on: `true` at the step the run
/// waits on, `false` at a later one that is skipped ahead of its turn. What is not allowed is an
/// error that says why, to the person who asked.
pub(super) fn decide_step_action(
    action: ManualStepAction,
    run_status: RunbookExecutionStatus,
    steps: &[RunbookStepExecutionState],
    target: usize,
) -> Result<bool, String> {
    if run_status.is_terminal() {
        return Err(format!(
            "Cannot update step on a {} execution",
            run_status.as_wire_str()
        ));
    }
    let awaited = awaited_step(run_status, steps);
    if awaited == Some(target) {
        return Ok(true);
    }
    let RunbookStepExecutionState { step, status, .. } = &steps[target];
    let title = format!("Step \"{}\"", step.name);
    if status.is_settled() {
        return Err(format!("{title} is already {}.", status.as_wire_str()));
    }

    let is_ahead = *status == RunbookStepExecutionStatus::Pending;
    let why_not = match action {
        ManualStepAction::Complete if is_ahead => format!(
            "{title} has not been reached yet. Only the step the execution is waiting on can be completed."
        ),
        ManualStepAction::Complete => {
            "Only the step the execution is waiting on can be completed.".to_string()
        }
        ManualStepAction::Skip if is_ahead && step.step_type == RunbookStepType::Manual => format!(
            "{title} is a manual step, so it can only be completed or skipped once the execution reaches it."
        ),
        ManualStepAction::Skip if is_ahead && step_requires_approval_before_running(step) => format!(
            "{title} needs approval before it runs, so it can only be approved or skipped once the execution reaches it."
        ),
        ManualStepAction::Skip if is_ahead && has_approval_after_step(step) => format!(
            "{title} requires approval, so it can only be approved or skipped once it has run and the execution is waiting on it."
        ),
        ManualStepAction::Skip if is_ahead && awaited.is_none() => format!(
            "{title} can only be skipped ahead of time while the execution is paused on a step that is waiting for you."
        ),
        ManualStepAction::Skip if is_ahead && awaited.is_some_and(|index| index < target) => {
            return Ok(false)
        }
        ManualStepAction::Skip => {
            "Only the step the execution is waiting on, or a later automated step that does not require approval, can be skipped.".to_string()
        }
    };
    let waiting_on = awaited.map_or_else(
        || "This execution is not waiting on a step right now.".to_string(),
        |index| {
            format!(
                "This execution is waiting on \"{}\".",
                steps[index].step.name
            )
        },
    );
    Err(format!("{why_not} {waiting_on}"))
}

/// The step a paused run waits on: the first one that is not done, if it waits for a person. A
/// step that failed is done where it may fail.
fn awaited_step(
    run_status: RunbookExecutionStatus,
    steps: &[RunbookStepExecutionState],
) -> Option<usize> {
    if run_status != RunbookExecutionStatus::WaitingForManualStep {
        return None;
    }
    let is_done = |state: &RunbookStepExecutionState| match state.status {
        RunbookStepExecutionStatus::Completed | RunbookStepExecutionStatus::Skipped => true,
        RunbookStepExecutionStatus::Failed => state.step.continue_on_error,
        _ => false,
    };
    steps
        .iter()
        .position(|state| !is_done(state))
        .filter(|&index| steps[index].status == RunbookStepExecutionStatus::WaitingForManualStep)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What `RunbookStepAction.ts` answers for the step after two others, of which the second
    /// waits for a person: by the state of the run, the kind of the step and the step's state.
    #[derive(Deserialize)]
    struct NodeAnswers {
        before: Vec<RunbookStepExecutionState>,
        steps: BTreeMap<String, Value>,
        answers: BTreeMap<String, BTreeMap<String, BTreeMap<String, Answers>>>,
    }

    /// Whether the run goes on, or why the step is left as it is.
    #[derive(Deserialize)]
    struct Answers {
        complete: Value,
        skip: Value,
    }

    fn state(step: &Value, status: &str) -> serde_json::Result<RunbookStepExecutionState> {
        serde_json::from_value(json!({ "step": step, "status": status }))
    }

    #[test]
    fn a_step_is_completed_and_skipped_as_the_runs_page_offers_it() -> TestResult {
        let node: NodeAnswers =
            serde_json::from_str(include_str!("../../tests/fixtures/node_step_actions.json"))?;
        let mut compared = 0;
        for (run_status, of_run) in &node.answers {
            let status =
                RunbookExecutionStatus::from_wire_str(run_status).ok_or("no state of a run")?;
            for (kind, of_step) in of_run {
                for (step_status, expected) in of_step {
                    let mut steps = node.before.clone();
                    steps.push(state(&node.steps[kind], step_status)?);
                    for (action, expected) in [
                        (ManualStepAction::Complete, &expected.complete),
                        (ManualStepAction::Skip, &expected.skip),
                    ] {
                        let answer = decide_step_action(action, status, &steps, 2)
                            .map_or_else(Value::String, Value::Bool);
                        assert_eq!(
                            &answer, expected,
                            "{action:?} a {step_status} {kind} of a {run_status} run"
                        );
                        compared += 1;
                    }
                }
            }
        }
        // Six states of a run, four kinds of steps, seven states of a step, two actions.
        assert_eq!(compared, 6 * 4 * 7 * 2);
        Ok(())
    }

    #[test]
    fn a_run_waits_on_the_first_step_that_is_not_done() -> TestResult {
        let manual = json!({ "id": "check", "type": "Manual", "title": "Check" });
        let script = json!({ "id": "copy", "type": "Bash", "title": "Copy" });
        let may_fail =
            json!({ "id": "warm", "type": "Bash", "title": "Warm", "continueOnFailure": true });
        let asks_first = json!({
            "id": "wipe", "type": "Bash", "title": "Wipe", "requireApprovalBeforeRunning": true
        });
        for (first, first_status, waits) in [
            (&manual, "Completed", true),
            (&script, "Skipped", true),
            (&may_fail, "Failed", true),
            // The run would have ended here, or not have got any further.
            (&script, "Failed", false),
            (&script, "Cancelled", false),
            (&script, "Running", false),
            (&script, "Pending", false),
        ] {
            for awaited in [&manual, &asks_first] {
                let steps = [
                    state(first, first_status)?,
                    state(awaited, "WaitingForUser")?,
                ];
                for action in [ManualStepAction::Complete, ManualStepAction::Skip] {
                    let paused = RunbookExecutionStatus::WaitingForManualStep;
                    let answer = decide_step_action(action, paused, &steps, 1);
                    assert_eq!(answer.is_ok_and(|goes_on| goes_on), waits, "{first_status}");
                }
            }
        }
        // A step before the one the run waits on, which nothing of a run leaves behind.
        let steps = [
            state(&script, "Running")?,
            state(&manual, "WaitingForUser")?,
        ];
        assert_eq!(
            decide_step_action(ManualStepAction::Skip, RunbookExecutionStatus::Running, &steps, 0),
            Err("Only the step the execution is waiting on, or a later automated step that does not require approval, can be skipped. This execution is not waiting on a step right now.".to_string())
        );
        Ok(())
    }
}
