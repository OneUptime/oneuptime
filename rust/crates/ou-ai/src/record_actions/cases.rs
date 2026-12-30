//! Working on a security case: a note on its timeline, and a playbook started on it.

use ou_db_pg::PgRow;
use ou_markdown::FeedMarkdown;
use ou_model_hooks::security_playbook::playbook_action;
use ou_model_hooks::security_playbook_steps::{
    parse_steps, PlaybookAction, PlaybookStep, StepOutcome, STOP_RUN,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{
    bad_data, columns, create_as_person, name_of, new_row, optional_id, read_one, required_id,
    signed_in, start_of,
};
use crate::setup_actions::cards::{ActionCard, CardFact, LinePart};
use crate::setup_actions::reads::row_flag;
use crate::setup_actions::words::{json_text, text, Sentence};
use crate::setup_actions::{arg_string, ActionFailure, ActionResult, SetupActionContext};

const KIND: &str = "Security case";

/// The case as the person reads it, by its number and title.
async fn case_label(ctx: &SetupActionContext, id: Uuid) -> Result<String, ActionFailure> {
    let select = columns(&["_id", "caseNumberWithPrefix", "title"]);
    let case = read_one(ctx, "SecurityCase", id, &select, &ctx.props)
        .await?
        .ok_or_else(|| bad_data("Security case not found (or you do not have access to it)."))?;
    let of = |column: &str| case.get(column).and_then(Value::as_str).unwrap_or_default();
    let number = match of("caseNumberWithPrefix") {
        "" => "Case",
        number => number,
    };
    Ok(format!("{number} {}", of("title")).trim().to_string())
}

fn view(id: Uuid) -> Value {
    json!({ "type": "SecurityCaseView", "params": { "securityCaseId": id.to_string() } })
}

fn id_in(row: &PgRow) -> &str {
    row.get("_id").and_then(Value::as_str).unwrap_or_default()
}

pub(super) async fn add_note(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let case_id = required_id(
        args,
        "securityCaseId",
        "securityCaseId is required. Use query_security_cases to find it first.",
    )?;
    let note =
        arg_string(args, "note").ok_or_else(|| bad_data("note is required (the note's text)."))?;
    let user_id = signed_in(ctx, "add a note")?;
    let case = case_label(ctx, case_id).await?;
    let mut row = new_row(ctx, user_id);
    row.insert("securityCaseId".to_string(), json!(case_id.to_string()));
    // The model wrote it from what it read, events included: nothing in it acts on its own
    // where the note is shown.
    row.insert(
        "note".to_string(),
        json!(FeedMarkdown::ai_written(note).into_string()),
    );
    let created = create_as_person(ctx, "SecurityCaseNote", row).await?;
    Ok(ActionResult {
        text_for_llm: format!(
            "Added a note to {case} (note {}). It is on the case's timeline for everyone who can read the case.",
            id_in(&created)
        ),
        row_count: 1,
        citation: Sentence::of("Note on {{case}}", vec![("case", text(case.as_str()))]),
        citation_target: Some(view(case_id)),
        card: Some(ActionCard {
            title: "Note added",
            heading: case,
            kind: KIND,
            line: vec![LinePart::Sentence(Sentence::plain("Note added"))],
            facts: Some(vec![CardFact::text("Note", start_of(note))]),
            link: Some(view(case_id)),
            test_page: None,
        }),
        record_seen: None,
    })
}

/// A result of a step in a few words: "succeeded", "found a known-bad entity".
fn outcome_in_words(action: &PlaybookAction, outcome: StepOutcome) -> &'static str {
    match (outcome, action.action) {
        (StepOutcome::Succeeded, _) => "succeeded",
        (StepOutcome::Failed, _) => "failed",
        (StepOutcome::Found, "Check Threat Intel") => "found a known-bad entity",
        (StepOutcome::Found, "Look Up Entity Activity") => "found activity",
        (StepOutcome::Found, _) => "found something",
        (StepOutcome::FoundNothing, "Check Threat Intel") => "found nothing known-bad",
        (StepOutcome::FoundNothing, "Look Up Entity Activity") => "found no activity",
        (StepOutcome::FoundNothing, _) => "found nothing",
    }
}

/// Whether a person has to approve a step before it runs: one that says so, and one that cuts
/// somebody or something off whose approval no Security Admin turned off.
fn needs_approval(step: &PlaybookStep) -> bool {
    step.requires_approval || (step.action.is_disruptive && step.approval_turned_off.is_none())
}

/// One step: what it does, and in brackets when it runs and what it waits for.
fn step_in_words(step: &PlaybookStep, steps: &[PlaybookStep]) -> String {
    let mut notes = Vec::new();
    if let Some(run_if) = &step.run_if {
        let clauses: Vec<String> = run_if
            .conditions
            .iter()
            .filter_map(|condition| {
                let waited_on = steps.iter().position(|step| step.id == condition.step_id)?;
                let action = steps.get(waited_on)?.action;
                Some(format!(
                    "step {} {}",
                    waited_on + 1,
                    outcome_in_words(action, condition.outcome)
                ))
            })
            .collect();
        if !clauses.is_empty() {
            let joined = clauses.join(if run_if.any { " or " } else { " and " });
            notes.push(format!("only if {joined}"));
        }
    }
    if step.action.action == STOP_RUN {
        let reason = step.config.get("reason").and_then(Value::as_str);
        if let Some(reason) = reason.map(str::trim).filter(|reason| !reason.is_empty()) {
            notes.push(format!("because: {reason}"));
        }
    }
    if step.only_if_threat_intel_matched {
        notes.push("only if threat intel matched".to_string());
    }
    if needs_approval(step) {
        notes.push("needs approval".to_string());
    }
    if notes.is_empty() {
        step.action.title.to_string()
    } else {
        format!("{} ({})", step.action.title, notes.join("; "))
    }
}

/// A playbook's steps in a line: "Check entities against threat intel, then Suspend the user
/// (only if step 1 found a known-bad entity; needs approval)".
fn steps_in_words(steps: &[PlaybookStep]) -> String {
    steps
        .iter()
        .map(|step| step_in_words(step, steps))
        .collect::<Vec<_>>()
        .join(", then ")
}

/// What is told of steps that cannot be read.
const UNREADABLE_STEPS: &str = "(its steps could not be read)";

/// The steps a playbook keeps, in a line, for whoever is told of the playbook (Node's
/// `describePlaybookSteps`). Steps that cannot be read say so, and the rest is told all the same.
pub fn playbook_steps_in_words(steps: Option<&Value>) -> String {
    parse_steps(steps, playbook_action).map_or_else(
        |_| UNREADABLE_STEPS.to_string(),
        |steps| steps_in_words(&steps),
    )
}

pub(super) async fn run_playbook(
    args: &Map<String, Value>,
    ctx: &SetupActionContext,
) -> Result<ActionResult, ActionFailure> {
    let named = (
        optional_id(args, "securityCaseId")?,
        optional_id(args, "securityPlaybookId")?,
    );
    let (Some(case_id), Some(playbook_id)) = named else {
        return Err(bad_data(
            "securityCaseId and securityPlaybookId are required. Find them with query_security_cases and query_security_playbooks.",
        ));
    };
    signed_in(ctx, "run a playbook")?;
    let case = case_label(ctx, case_id).await?;
    let select = columns(&["_id", "name", "steps", "isEnabled"]);
    let playbook = read_one(ctx, "SecurityPlaybook", playbook_id, &select, &ctx.props)
        .await?
        .filter(|playbook| row_flag(playbook, "isEnabled"))
        .ok_or_else(|| {
            bad_data("Playbook not found, turned off, or you do not have access to it.")
        })?;
    let mut run = PgRow::new();
    run.insert("projectId".to_string(), json!(ctx.project_id.to_string()));
    run.insert("securityCaseId".to_string(), json!(case_id.to_string()));
    run.insert(
        "securityPlaybookId".to_string(),
        json!(playbook_id.to_string()),
    );
    let created = create_as_person(ctx, "SecurityPlaybookRun", run).await?;

    let name = name_of(&playbook);
    let steps = parse_steps(playbook.get("steps"), playbook_action);
    let steps_told = match &steps {
        Ok(steps) if steps.is_empty() => "none".to_string(),
        Ok(steps) => steps_in_words(steps),
        Err(_) => UNREADABLE_STEPS.to_string(),
    };
    let mut line = vec![LinePart::Sentence(Sentence::of(
        "Started playbook {{playbook}}",
        vec![("playbook", json_text(name))],
    ))];
    if steps.unwrap_or_default().iter().any(needs_approval) {
        line.push(LinePart::Sentence(Sentence::plain(
            "Steps that need approval wait on the case",
        )));
    }
    Ok(ActionResult {
        text_for_llm: format!(
            "Started the playbook \"{name}\" on {case} (run {}). Its steps: {steps_told}. A step marked \"needs approval\" waits on the case for a person to approve it.",
            id_in(&created)
        ),
        row_count: 1,
        citation: Sentence::of(
            "Playbook {{playbook}} on {{case}}",
            vec![("playbook", text(name)), ("case", text(case.as_str()))],
        ),
        citation_target: Some(view(case_id)),
        card: Some(ActionCard {
            title: "Playbook started",
            heading: case,
            kind: KIND,
            line,
            facts: None,
            link: Some(view(case_id)),
            test_page: None,
        }),
        record_seen: None,
    })
}

#[cfg(test)]
#[path = "cases_tests.rs"]
mod tests;
