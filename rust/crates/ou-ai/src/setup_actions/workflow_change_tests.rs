use super::*;

type TestResult = Result<(), String>;

fn fingerprints() -> StepFingerprints {
    StepFingerprints::new("a signing key of the tests' own")
}

fn draft(value: Value) -> WorkflowDraft {
    read_workflow_draft(&value.as_object().cloned().unwrap_or_default())
}

/// A workflow with the graph the Builder saves for `steps`, saved `revision` times.
fn workflow(steps: Value, revision: i64) -> Workflow {
    Workflow {
        id: Uuid::from_u128(1),
        name: "Tell Slack".to_string(),
        graph: Some(build_over(&draft(steps), None)),
        revision,
        is_on: true,
        is_archived: false,
    }
}

/// The words a change is refused with that was proposed on `before` and approved on `since`.
fn refused(change: Value, before: Value, since: Value) -> Result<String, String> {
    let (change, before) = (draft(change), workflow(before, 1));
    let proposed_on = propose(
        &change,
        before.graph.as_ref(),
        before.revision,
        &fingerprints(),
    );
    match make_graph(&change, &proposed_on, &workflow(since, 2), &fingerprints()) {
        Err(ActionFailure::Conflict(words)) => Ok(words),
        Err(other) => Err(format!("refused for another reason: {other:?}")),
        Ok(made) => Err(format!("made: {}", made.graph)),
    }
}

#[test]
fn a_change_that_does_not_hold_together_with_a_later_save_is_refused() -> TestResult {
    let log = |id: &str| json!({ "id": id, "componentId": "log", "arguments": { "value": "Hi" } });
    let (note, other) = (log("note"), log("other"));
    // Each gives the workflow a trigger, for a step of its own, and a workflow starts from one.
    let two_triggers = refused(
        json!({
            "steps": [{ "id": "start", "componentId": "manual" }, note, other],
            "connections": [{ "from": "start", "to": "note" }]
        }),
        json!({ "steps": [note, other], "connections": [] }),
        json!({
            "steps": [{ "id": "hook", "componentId": "webhook" }, note, other],
            "connections": [{ "from": "hook", "to": "other" }]
        }),
    )?;
    assert!(
        two_triggers.starts_with("This workflow was saved again after this change was proposed, and this change cannot be made on top of what was saved: ")
            && two_triggers.contains(" Nothing was changed. Read the workflow again with query_workflows and includeSteps"),
        "{two_triggers}"
    );

    // The one takes out the step whose error the other writes to the log.
    let (start, mail) = (
        json!({ "id": "start", "componentId": "manual" }),
        json!({ "id": "mail", "componentId": "send-email", "arguments": { "to": "team@example.com" } }),
    );
    let first = log("first");
    let reads_a_step_gone = refused(
        json!({ "steps": [start, first], "connections": [{ "from": "start", "to": "first" }] }),
        json!({
            "steps": [start, first, mail],
            "connections": [{ "from": "start", "to": "first" }, { "from": "first", "to": "mail" }]
        }),
        json!({
            "steps": [start, first, mail, { "id": "note", "componentId": "log", "arguments": {
                "value": "{{local.components.mail.returnValues.error}}"
            } }],
            "connections": [
                { "from": "start", "to": "first" },
                { "from": "first", "to": "mail" },
                { "from": "start", "to": "note" }
            ]
        }),
    )?;
    assert!(
        reads_a_step_gone.starts_with("This workflow was saved again after this change was proposed. Made on top of what was saved, this change would leave something to fix that neither had on its own: note: ")
            && reads_a_step_gone.contains(" So it was not made, and nothing was changed. "),
        "{reads_a_step_gone}"
    );
    Ok(())
}

#[test]
fn a_sentence_names_the_first_steps_and_counts_the_others() {
    let ids: Vec<String> = (1..=7).map(|number| format!("log-{number}")).collect();
    let steps: Vec<Value> = ids
        .iter()
        .take(6)
        .map(|id| json!({ "id": id, "componentId": "log" }))
        .collect();
    let steps = draft(json!({ "steps": steps }));
    assert_eq!(
        name_steps(&ids[..2], None, &steps),
        "\"Log\" (log-1), \"Log\" (log-2)"
    );
    assert_eq!(
        name_steps(&ids, None, &steps),
        "\"Log\" (log-1), \"Log\" (log-2), \"Log\" (log-3), \"Log\" (log-4), \"Log\" (log-5) and 2 more"
    );
    // One that neither the workflow nor the draft has goes by its id.
    assert_eq!(name_steps(&ids[6..], None, &steps), "\"log-7\" (log-7)");
}

#[test]
fn what_was_kept_is_said_by_what_was_done_to_it() {
    let titles = |titles: &[&str]| titles.iter().map(ToString::to_string).collect::<Vec<_>>();
    let kept = StepChanges {
        added: titles(&["Log", "Send Email"]),
        removed: titles(&["Webhook"]),
        changed: Vec::new(),
    };
    assert!(describe_kept_since(&kept).starts_with(
        "It had been saved again after this change was proposed (it added Log, Send Email; it removed Webhook). That save changed other steps, so it was kept"
    ));
    // A connection or a card's place names no step.
    let none = StepChanges {
        added: Vec::new(),
        removed: Vec::new(),
        changed: Vec::new(),
    };
    assert!(describe_kept_since(&none)
        .starts_with("It had been saved again after this change was proposed. That save"));
}
