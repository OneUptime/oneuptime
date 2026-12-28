//! Whether a step runs after what the steps before it did
//! (`Types/SecurityPlaybook/SecurityPlaybookStepCondition.ts`,
//! `evaluateSecurityPlaybookStepCondition`). A playbook is refused on save when a step waits on
//! anything a run can never have ([`ou_model_hooks::security_playbook_steps`]); a run only reads
//! the results so far.

use super::action::PlaybookAction;
use super::result::{StepResult, StepStatus};
use super::step::Step;
use ou_model_hooks::security_playbook_steps::StepOutcome;

/// What a step that looks something up is said to have found, and not to have
/// (`FINDS_BY_ACTION`).
fn finds(action: PlaybookAction) -> Option<(&'static str, &'static str)> {
    match action {
        PlaybookAction::CheckThreatIntel => {
            Some(("found a known-bad entity", "found nothing known-bad"))
        }
        PlaybookAction::LookUpEntityActivity => Some(("found activity", "found no activity")),
        _ => None,
    }
}

/// Whether a step that ended with `result` had `outcome` (`doesStepResultMeetOutcome`): a step
/// that never ran to an end - skipped, rejected, still pending - has none.
fn is_met_by(outcome: StepOutcome, result: &StepResult) -> bool {
    match outcome {
        StepOutcome::Failed => result.status == StepStatus::Failed,
        StepOutcome::Succeeded => result.status == StepStatus::Succeeded,
        StepOutcome::Found => result.status == StepStatus::Succeeded && result.found == Some(true),
        StepOutcome::FoundNothing => {
            result.status == StepStatus::Succeeded && result.found == Some(false)
        }
    }
}

/// `outcome` of a step that does `action`, in a few words (`describeSecurityPlaybookStepOutcome`).
fn describe(outcome: StepOutcome, action: PlaybookAction) -> &'static str {
    let finds = finds(action);
    match outcome {
        StepOutcome::Found => finds.map_or("found something", |(found, _)| found),
        StepOutcome::FoundNothing => finds.map_or("found nothing", |(_, nothing)| nothing),
        StepOutcome::Failed => "failed",
        StepOutcome::Succeeded => "succeeded",
    }
}

/// Clauses as a sentence lists them: "a", "a and b", "a, b and c" (`joinClauses`).
fn join(clauses: &[String], word: &str) -> String {
    match clauses {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} {word} {last}", first.join(", ")),
    }
}

/// Why the step at `index` does not run after what the steps before it did; none when it runs
/// (`evaluateSecurityPlaybookStepCondition`).
pub fn why_skipped(index: usize, steps: &[Step], results: &[StepResult]) -> Option<String> {
    let run_if = steps.get(index)?.run_if.as_ref()?;
    if run_if.conditions.is_empty() {
        return None;
    }
    let mut clauses = Vec::new();
    let mut held = 0;
    for condition in &run_if.conditions {
        let waited_on = steps
            .iter()
            .position(|step| step.id == condition.step_id)
            .filter(|waited_on| *waited_on < index);
        let Some(waited_on) = waited_on else {
            return Some(
                if run_if.conditions.len() == 1 {
                    "Skipped: the step it runs after is not before it in this run."
                } else {
                    "Skipped: a step it runs after is not before it in this run."
                }
                .to_string(),
            );
        };
        if results
            .get(waited_on)
            .is_some_and(|result| is_met_by(condition.outcome, result))
        {
            held += 1;
        }
        let action = steps[waited_on].action;
        clauses.push(format!(
            "step {} ({}) {}",
            waited_on + 1,
            action.title(),
            describe(condition.outcome, action)
        ));
    }
    let holds = if run_if.any {
        held > 0
    } else {
        held == run_if.conditions.len()
    };
    (!holds).then(|| {
        format!(
            "Skipped: it runs only if {}.",
            join(&clauses, if run_if.any { "or" } else { "and" })
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::playbook::result::pending_results;
    use crate::playbook::step::parse_steps;
    use serde_json::json;

    #[test]
    fn a_step_runs_after_the_results_it_waits_on_and_says_which_when_it_does_not(
    ) -> Result<(), String> {
        let steps = parse_steps(Some(&json!([
            { "id": "intel", "action": "Check Threat Intel" },
            { "id": "note", "action": "Add Case Note", "config": { "note": "x" }, "continueOnFailure": true },
            { "id": "tasks", "action": "Add Case Tasks", "config": { "tasks": ["Call"] },
              "runIf": { "match": "Any", "conditions": [
                  { "stepId": "intel", "outcome": "Found" },
                  { "stepId": "note", "outcome": "Failed" },
              ] } },
            { "id": "both", "action": "Add Case Tasks", "config": { "tasks": ["Write"] },
              "runIf": { "conditions": [
                  { "stepId": "intel", "outcome": "Found Nothing" },
                  { "stepId": "note", "outcome": "Succeeded" },
              ] } },
            { "id": "stop", "action": "Stop Run", "runIf": { "stepId": "intel", "outcome": "Found Nothing" } },
        ])))?;
        let mut results = pending_results(&steps);
        // Nothing ran: nothing that waits on a result runs.
        assert_eq!(
            why_skipped(4, &steps, &results).as_deref(),
            Some("Skipped: it runs only if step 1 (Check entities against threat intel) found nothing known-bad.")
        );
        results[0].status = StepStatus::Succeeded;
        results[0].found = Some(false);
        results[1].status = StepStatus::Succeeded;
        assert_eq!(
            why_skipped(2, &steps, &results).as_deref(),
            Some("Skipped: it runs only if step 1 (Check entities against threat intel) found a known-bad entity or step 2 (Add a note) failed.")
        );
        assert_eq!(why_skipped(3, &steps, &results), None);
        assert_eq!(why_skipped(4, &steps, &results), None);
        results[1].status = StepStatus::Failed;
        assert_eq!(why_skipped(2, &steps, &results), None);
        assert_eq!(
            why_skipped(3, &steps, &results).as_deref(),
            Some("Skipped: it runs only if step 1 (Check entities against threat intel) found nothing known-bad and step 2 (Add a note) succeeded.")
        );
        // A step that waits on nothing always runs.
        assert_eq!(why_skipped(0, &steps, &results), None);
        // A step a run's copy no longer has before it is never waited on.
        assert_eq!(
            why_skipped(1, &steps[2..], &results[2..]).as_deref(),
            Some("Skipped: a step it runs after is not before it in this run.")
        );
        assert_eq!(
            describe(StepOutcome::Found, PlaybookAction::LookUpEntityActivity),
            "found activity"
        );
        assert_eq!(
            describe(StepOutcome::FoundNothing, PlaybookAction::AddCaseNote),
            "found nothing"
        );
        assert_eq!(join(&[], "and"), "");
        assert_eq!(join(&["a".to_string()], "and"), "a");
        Ok(())
    }
}
