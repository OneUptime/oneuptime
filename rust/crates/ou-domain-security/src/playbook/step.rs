//! A run's steps (`Types/SecurityPlaybook/SecurityPlaybookStep.ts`): the playbook's steps as the
//! run copied them, read by the rules a playbook is saved by
//! ([`ou_model_hooks::security_playbook_steps`]), so a run reads its steps as its playbook was
//! checked.

use super::action::PlaybookAction;
use ou_model_hooks::security_playbook::playbook_action;
use ou_model_hooks::security_playbook_steps::{self as stored, PlaybookStep, RunIf};
use serde_json::{Map, Value};

/// A step of a run (`SecurityPlaybookStep`).
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Its id, once in the playbook.
    pub id: String,
    /// What it does.
    pub action: PlaybookAction,
    /// With which settings.
    pub config: Map<String, Value>,
    /// Whether the run goes on when it fails.
    pub continue_on_failure: bool,
    /// Whether it runs only once threat intel matched an entity earlier in the run.
    pub only_if_threat_intel_matched: bool,
    /// Which results of the steps before it it runs after.
    pub run_if: Option<RunIf>,
    /// The step as a run stores it.
    stored: PlaybookStep,
}

impl Step {
    fn of(step: PlaybookStep) -> Result<Self, String> {
        let action = PlaybookAction::parse(step.action.action).ok_or_else(|| {
            format!(
                "\"{}\" is not an action a playbook can run.",
                step.action.action
            )
        })?;
        Ok(Self {
            id: step.id.clone(),
            action,
            config: step.config.clone(),
            continue_on_failure: step.continue_on_failure,
            only_if_threat_intel_matched: step.only_if_threat_intel_matched,
            run_if: step.run_if.clone(),
            stored: step,
        })
    }

    /// A setting's text, or `""`.
    pub fn text(&self, key: &str) -> &str {
        self.config.get(key).and_then(Value::as_str).unwrap_or("")
    }

    /// The ids of a setting that names several records, each once (`readIdList`).
    pub fn ids(&self, key: &str) -> Vec<String> {
        stored::read_ids(self.config.get(key))
    }

    /// Whether somebody has to approve it before it runs (`doesStepNeedApproval`): one that says
    /// so, and any containment whose approval no Security Admin turned off.
    pub fn needs_approval(&self) -> bool {
        self.stored.requires_approval
            || (self.stored.action.is_disruptive && self.stored.approval_turned_off.is_none())
    }

    /// As a run stores it.
    pub fn to_json(&self) -> Value {
        self.stored.to_value()
    }
}

/// A run's or a playbook's steps, read from what was stored (`parseSecurityPlaybookSteps`).
///
/// # Errors
///
/// What makes them steps no run can carry out, naming the step.
pub fn parse_steps(value: Option<&Value>) -> Result<Vec<Step>, String> {
    stored::parse_steps(value, playbook_action)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(Step::of)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one(step: Value) -> Result<Step, String> {
        parse_steps(Some(&json!([step])))?
            .into_iter()
            .next()
            .ok_or_else(|| "no step".to_string())
    }

    #[test]
    fn a_containment_waits_for_approval_until_a_security_admin_turned_that_off() {
        let block = |extra: Value| {
            let mut step = json!({ "action": "Block Address" });
            for (key, value) in extra.as_object().into_iter().flatten() {
                step[key] = value.clone();
            }
            one(step).map(|step| step.needs_approval())
        };
        assert_eq!(block(json!({})), Ok(true));
        // Off without a record of who turned it off: it still waits.
        assert_eq!(block(json!({ "requiresApproval": false })), Ok(true));
        assert_eq!(
            block(json!({
                "requiresApproval": false,
                "approvalTurnedOff": { "byUserId": "0b1c7c1e-93a1-4ad9-9d52-0f2f0d1e4a11", "at": "2026-10-10T00:00:00.000Z" },
            })),
            Ok(false)
        );
        let note = json!({ "action": "Add Case Note", "config": { "note": "x" } });
        assert_eq!(
            one(note.clone()).map(|step| step.needs_approval()),
            Ok(false)
        );
        let mut asked = note;
        asked["requiresApproval"] = json!(true);
        assert_eq!(one(asked).map(|step| step.needs_approval()), Ok(true));
    }

    #[test]
    fn a_run_stores_its_steps_as_its_playbook_saved_them() -> Result<(), String> {
        let steps = parse_steps(Some(&json!([
            { "id": "a", "action": "Add Case Note", "config": { "note": " Look ", "extra": 1 }, "continueOnFailure": true },
            { "id": "b", "action": "Stop Run", "runIf": { "stepId": "a", "outcome": "Failed" } },
        ])))?;
        assert_eq!(steps[0].text("note"), "Look");
        assert!(steps[0].config.get("extra").is_none());
        let stored: Vec<Value> = steps.iter().map(Step::to_json).collect();
        assert_eq!(parse_steps(Some(&json!(stored)))?, steps);
        assert_eq!(
            parse_steps(Some(&json!([{ "action": "Dance" }])))
                .err()
                .as_deref(),
            Some("Step 1: \"Dance\" is not an action a playbook can run.")
        );
        Ok(())
    }
}
