//! Which results of the steps before it a step runs after
//! (`Types/SecurityPlaybook/SecurityPlaybookStepCondition.ts`).

use super::action::PlaybookAction;
use super::result::{StepResult, StepStatus};
use super::step::Step;
use ou_model_hooks::js;
use serde_json::{json, Value};

/// The most results one step waits on.
pub const MAX_CONDITIONS_PER_STEP: usize = 5;
const MAX_STEP_ID_LENGTH: usize = 100;

/// A result a step can have (`SecurityPlaybookStepOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepOutcome {
    /// It worked.
    Succeeded,
    /// It failed, and the run went on.
    Failed,
    /// It looked something up, and found it.
    Found,
    /// It looked something up, and found nothing.
    FoundNothing,
}

impl StepOutcome {
    const ALL: [Self; 4] = [Self::Succeeded, Self::Failed, Self::Found, Self::FoundNothing];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "Succeeded",
            Self::Failed => "Failed",
            Self::Found => "Found",
            Self::FoundNothing => "Found Nothing",
        }
    }

    /// Whether a step with `result` had it (`doesStepResultMeetOutcome`).
    fn is_met_by(self, result: &StepResult) -> bool {
        match self {
            Self::Failed => result.status == StepStatus::Failed,
            Self::Succeeded => result.status == StepStatus::Succeeded,
            Self::Found | Self::FoundNothing => {
                result.status == StepStatus::Succeeded
                    && result.found == Some(self == Self::Found)
            }
        }
    }

    /// What it says of a step of the kind `action` (`describeSecurityPlaybookStepOutcome`).
    fn describe(self, action: PlaybookAction) -> &'static str {
        let finds = finds(action);
        match self {
            Self::Found => finds.map_or("found something", |(found, _)| found),
            Self::FoundNothing => finds.map_or("found nothing", |(_, nothing)| nothing),
            Self::Failed => "failed",
            Self::Succeeded => "succeeded",
        }
    }
}

/// What a step that looks something up is said to have found, and not to have
/// (`FINDS_BY_ACTION`).
pub fn finds(action: PlaybookAction) -> Option<(&'static str, &'static str)> {
    match action {
        PlaybookAction::CheckThreatIntel => {
            Some(("found a known-bad entity", "found nothing known-bad"))
        }
        PlaybookAction::LookUpEntityActivity => Some(("found activity", "found no activity")),
        _ => None,
    }
}

/// The results a step can be waited on for (`getSecurityPlaybookStepOutcomes`).
pub fn outcomes_of(step: &Step) -> Vec<StepOutcome> {
    if step.action == PlaybookAction::StopRun {
        return Vec::new();
    }
    let mut outcomes = if finds(step.action).is_some() {
        vec![StepOutcome::Found, StepOutcome::FoundNothing]
    } else {
        vec![StepOutcome::Succeeded]
    };
    if step.continue_on_failure {
        outcomes.push(StepOutcome::Failed);
    }
    outcomes
}

/// One result of one earlier step (`SecurityPlaybookStepCondition`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCondition {
    /// The step.
    pub step_id: String,
    /// The result.
    pub outcome: StepOutcome,
}

impl StepCondition {
    fn to_json(&self) -> Value {
        json!({ "stepId": self.step_id, "outcome": self.outcome.as_str() })
    }
}

/// The results a step waits on: all of them, or any one (`SecurityPlaybookStepRunIf`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunIf {
    /// Whether any one of them is enough.
    pub any: bool,
    /// The results, at least one and each once.
    pub conditions: Vec<StepCondition>,
}

impl RunIf {
    /// As a step stores it: one result on its own, more as a group
    /// (`buildSecurityPlaybookStepRunIf`).
    pub fn to_json(&self) -> Value {
        match self.conditions.as_slice() {
            [only] => only.to_json(),
            conditions => json!({
                "match": if self.any { "Any" } else { "All" },
                "conditions": conditions.iter().map(StepCondition::to_json).collect::<Vec<_>>(),
            }),
        }
    }
}

fn unreadable(label: &str) -> String {
    format!("{label}: when it runs is not something a playbook can read. Choose again when it runs.")
}

fn read_one(value: &Value, label: &str) -> Result<Option<StepCondition>, String> {
    let record = match value {
        Value::Null => return Ok(None),
        Value::String(text) if text.is_empty() => return Ok(None),
        Value::Object(record) => record,
        _ => return Err(unreadable(label)),
    };
    let step_id = js::trim(record.get("stepId").and_then(Value::as_str).unwrap_or_default());
    let outcome = record.get("outcome");
    let names_none = outcome.is_none_or(|value| value.is_null() || value == "");
    if step_id.is_empty() && names_none {
        return Ok(None);
    }
    if step_id.is_empty() || js::length(step_id) > MAX_STEP_ID_LENGTH {
        return Err(format!("{label}: choose the earlier step it runs after."));
    }
    let outcome = StepOutcome::ALL
        .into_iter()
        .find(|known| outcome.and_then(Value::as_str) == Some(known.as_str()))
        .ok_or_else(|| {
            format!("{label}: choose which result of the earlier step it runs after.")
        })?;
    Ok(Some(StepCondition {
        step_id: step_id.to_string(),
        outcome,
    }))
}

/// When a step runs, as it was sent or stored; none for one that always runs
/// (`readSecurityPlaybookStepCondition`).
///
/// # Errors
///
/// What is wrong with it, in Node's words.
pub fn read_run_if(value: Option<&Value>, label: &str) -> Result<Option<RunIf>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(items) = value.get("conditions") else {
        let condition = read_one(value, label)?;
        return Ok(condition.map(|condition| RunIf {
            any: false,
            conditions: vec![condition],
        }));
    };
    let items = items.as_array().ok_or_else(|| unreadable(label))?;
    let any = match value.get("match") {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) if text == "All" => false,
        Some(Value::String(text)) if text == "Any" => true,
        _ => {
            return Err(format!("{label}: choose whether it runs after all of the results it waits on, or any one of them."));
        }
    };
    let mut conditions: Vec<StepCondition> = Vec::new();
    for item in items {
        if let Some(condition) = read_one(item, label)? {
            if !conditions.contains(&condition) {
                conditions.push(condition);
            }
        }
    }
    if conditions.len() > MAX_CONDITIONS_PER_STEP {
        return Err(format!(
            "{label}: a step waits on at most {MAX_CONDITIONS_PER_STEP} results of earlier steps."
        ));
    }
    Ok((!conditions.is_empty()).then_some(RunIf { any, conditions }))
}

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
    let mut clauses = Vec::new();
    let mut held = 0;
    for condition in &run_if.conditions {
        let waited_on = steps[..index]
            .iter()
            .position(|step| step.id == condition.step_id);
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
            .is_some_and(|result| condition.outcome.is_met_by(result))
        {
            held += 1;
        }
        let action = steps[waited_on].action;
        clauses.push(format!(
            "step {} ({}) {}",
            waited_on + 1,
            action.title(),
            condition.outcome.describe(action)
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
