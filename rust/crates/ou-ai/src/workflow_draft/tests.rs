//! The pure part of a change to a workflow, against what the Node.js server's own code answered
//! for the same graphs and drafts (`node_answers.json`).

use std::collections::HashMap;
use std::sync::LazyLock;

use ou_workflow::builder::{check_workflow_draft_over, read_workflow_draft, WorkflowDraft};
use serde_json::{json, Value};

use super::rebase::{build_over, propose, rebase, ProposedOn, Rebase};
use super::seen::{see_workflow_parts, see_workflow_parts_saved, steps_undone_unseen};
use super::stored::{draft_from_graph, step_changes, StepChanges};
use super::StepFingerprints;
use crate::ask_ai::records_seen::RecordPartSeen;

static NODE: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("node_answers.json")).unwrap_or_default());

fn fingerprints() -> StepFingerprints {
    StepFingerprints::new(NODE["signingKey"].as_str().unwrap_or_default())
}

fn draft(value: &Value) -> WorkflowDraft {
    read_workflow_draft(&value.as_object().cloned().unwrap_or_default())
}

/// A draft as Node writes one.
fn draft_json(draft: &WorkflowDraft) -> Value {
    json!({
        "steps": draft
            .steps
            .iter()
            .map(|step| json!({
                "id": step.id,
                "componentId": step.component_id,
                "arguments": step.arguments,
            }))
            .collect::<Vec<_>>(),
        "connections": draft
            .connections
            .iter()
            .map(|connection| json!({
                "from": connection.from,
                "to": connection.to,
                "fromOutput": connection.from_output,
            }))
            .collect::<Vec<_>>(),
    })
}

fn parts_json(parts: &[RecordPartSeen]) -> Value {
    parts
        .iter()
        .map(|part| json!({ "id": part.id, "fingerprint": part.fingerprint }))
        .collect()
}

fn titles(titles: &[&str]) -> Vec<String> {
    titles.iter().map(ToString::to_string).collect()
}

#[test]
fn a_change_is_proposed_on_what_node_proposed_it_on() {
    let proposed_on = propose(
        &draft(&NODE["draft"]),
        Some(&NODE["before"]),
        4,
        &fingerprints(),
    );
    assert_eq!(proposed_on.to_json(), NODE["proposedOn"]);
    assert_eq!(
        ProposedOn::read(Some(&NODE["proposedOn"])),
        Some(proposed_on)
    );
    let first = propose(
        &draft(&NODE["firstDraft"]),
        Some(&NODE["empty"]),
        4,
        &fingerprints(),
    );
    assert_eq!(first.to_json(), NODE["firstProposedOn"]);
}

#[test]
fn what_is_shown_of_a_workflow_hides_its_passwords() {
    assert_eq!(
        draft_json(&draft_from_graph(Some(&NODE["before"]))),
        NODE["shownBefore"]
    );
    let shown = draft_from_graph(Some(&json!({ "nodes": [
        { "id": "n1", "data": { "id": "mail", "metadataId": "send-email", "arguments": {
            "smtp-host": "smtp.example.com", "smtp-password": "hunter2"
        } } },
        { "id": "n2", "data": { "id": "again", "metadataId": "send-email", "arguments": {
            "smtp-password": ""
        } } }
    ] })));
    assert_eq!(
        draft_json(&shown)["steps"],
        json!([
            { "id": "mail", "componentId": "send-email", "arguments": {
                "smtp-host": "smtp.example.com", "smtp-password": "[hidden]"
            } },
            { "id": "again", "componentId": "send-email", "arguments": { "smtp-password": "" } }
        ])
    );
}

#[test]
fn a_change_is_made_on_top_of_a_save_of_other_steps() -> Result<(), String> {
    let on_top = rebase(
        &draft(&NODE["draft"]),
        &ProposedOn::read(Some(&NODE["proposedOn"])).ok_or("well formed")?,
        Some(&NODE["savedElsewhere"]),
        &fingerprints(),
    );
    let Rebase::Made(graph) = on_top else {
        return Err(format!("{on_top:?}"));
    };
    let answer = &NODE["onSavedElsewhere"];
    assert_eq!(draft_json(&draft_from_graph(Some(&graph))), answer["draft"]);
    for (index, place) in answer["positions"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        assert_eq!(graph["nodes"][index]["position"], *place);
        let id = &answer["nodeIds"][index];
        if id != "new" {
            assert_eq!(graph["nodes"][index]["id"], *id);
        }
    }
    Ok(())
}

#[test]
fn a_change_is_not_made_on_a_step_somebody_else_changed() -> Result<(), String> {
    let on_top = |change: &str, proposed_on: &str, graph: &str| {
        Ok::<_, String>(rebase(
            &draft(&NODE[change]),
            &ProposedOn::read(Some(&NODE[proposed_on])).ok_or("well formed")?,
            Some(&NODE[graph]),
            &fingerprints(),
        ))
    };
    assert_eq!(
        on_top("draft", "proposedOn", "savedThere")?,
        Rebase::StepsChanged(titles(&["tell"]))
    );
    let Rebase::NotTogether(problems) = on_top("firstDraft", "firstProposedOn", "secondTrigger")?
    else {
        return Err("two triggers cannot be one workflow".to_string());
    };
    assert_eq!(json!(problems), NODE["onSecondTrigger"]["problems"]);
    Ok(())
}

#[test]
fn what_a_change_undoes_unseen_is_what_node_names() {
    let (before, now) = (&NODE["before"], &NODE["savedElsewhere"]);
    let changed = build_over(&draft(&NODE["draft"]), Some(now));
    let parts = see_workflow_parts(Some(before), &fingerprints());
    assert_eq!(parts_json(&parts), NODE["partsSeen"]);
    let seen: HashMap<String, String> = parts
        .into_iter()
        .filter_map(|part| Some((part.id, part.fingerprint?)))
        .collect();
    let undone = |seen| steps_undone_unseen(seen, Some(now), Some(&changed), &fingerprints());
    assert_eq!(
        json!(undone(Some(&seen))),
        NODE["undoneUnseen"]["namedStepIds"]
    );
    assert_eq!(json!(undone(None)), NODE["undoneNeverRead"]["namedStepIds"]);
    // Nobody saved it since: the same change undoes nothing.
    let changed = build_over(&draft(&NODE["draft"]), Some(before));
    assert!(
        steps_undone_unseen(Some(&seen), Some(before), Some(&changed), &fingerprints()).is_empty()
    );
}

#[test]
fn the_model_saw_what_it_saved_itself() -> Result<(), String> {
    let before = &NODE["before"];
    let changed = build_over(&draft(&NODE["draft"]), Some(before));
    let proposed_on = ProposedOn::read(Some(&NODE["proposedOn"])).ok_or("well formed")?;
    let ids: Vec<&str> = proposed_on
        .steps
        .iter()
        .map(|step| step.id.as_str())
        .collect();
    assert_eq!(
        parts_json(&see_workflow_parts_saved(
            &ids,
            Some(before),
            Some(&changed),
            &fingerprints()
        )),
        NODE["partsSaved"]
    );
    Ok(())
}

#[test]
fn only_a_well_formed_record_says_what_a_change_was_proposed_on() {
    let step = |id: &str, fingerprint: Value| json!({ "id": id, "fingerprint": fingerprint });
    let read = |revision: Value, steps: Value| {
        ProposedOn::read(Some(&json!({ "graphRevision": revision, "steps": steps })))
    };
    assert!(read(json!(0), json!([step("a", Value::Null)])).is_some());
    assert!(read(json!(3), json!([])).is_some());
    for (revision, steps) in [
        (json!(-1), json!([])),
        (json!(1.5), json!([])),
        (json!("1"), json!([])),
        (json!(1), json!({})),
        (json!(1), json!([step("", Value::Null)])),
        (json!(1), json!([step("a", json!(""))])),
        (json!(1), json!([step("a", json!("f".repeat(129)))])),
        (json!(1), json!([step("a", json!(7))])),
        (json!(1), json!([{ "id": "a" }])),
        (
            json!(1),
            json!([step("a", Value::Null), step("a", Value::Null)]),
        ),
        (json!(1), json!(vec![step("a", Value::Null); 1_001])),
    ] {
        assert_eq!(read(revision.clone(), steps.clone()), None, "{revision}");
    }
    assert_eq!(ProposedOn::read(None), None);
    assert_eq!(ProposedOn::read(Some(&json!(1))), None);
}

/// Three steps in a row, each a card, and what connects them.
fn workflow(steps: &[(&str, &str, Value)], connections: &[(&str, &str, &str)]) -> Value {
    json!({
        "nodes": steps
            .iter()
            .map(|(id, component, arguments)| json!({
                "id": format!("node-{id}"),
                "data": { "id": id, "metadataId": component, "arguments": arguments }
            }))
            .collect::<Vec<_>>(),
        "edges": connections
            .iter()
            .map(|(from, output, to)| json!({
                "id": format!("{from}-{to}"),
                "source": format!("node-{from}"),
                "sourceHandle": output,
                "target": format!("node-{to}"),
            }))
            .collect::<Vec<_>>(),
    })
}

#[test]
fn the_steps_a_change_adds_takes_out_and_changes_are_named() {
    let changes = |before: &Value, after: &Value| step_changes(Some(before), Some(after));
    let node_changes = |key: &str| {
        NODE["changes"][key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        changes(
            &NODE["before"],
            &build_over(&draft(&NODE["draft"]), Some(&NODE["before"]))
        ),
        StepChanges {
            added: node_changes("added"),
            removed: node_changes("removed"),
            changed: node_changes("changed"),
        }
    );
    let none = json!({});
    let before = workflow(
        &[
            ("start", "manual", none.clone()),
            (
                "mail",
                "send-email",
                json!({ "smtp-password": "old", "smtp-port": "587", "subject": "" }),
            ),
            ("note", "log", none.clone()),
        ],
        &[("start", "success", "mail"), ("mail", "success", "note")],
    );
    // The same settings, written another way.
    let same = workflow(
        &[
            ("start", "manual", none.clone()),
            (
                "mail",
                "send-email",
                json!({ "smtp-port": 587, "smtp-password": "old" }),
            ),
            ("note", "log", json!({ "value": null })),
        ],
        &[("start", "success", "mail"), ("mail", "success", "note")],
    );
    assert_eq!(changes(&before, &same), StepChanges::default());
    // Another password, though neither is shown; and another component for a step.
    let after = workflow(
        &[
            ("start", "manual", none.clone()),
            (
                "mail",
                "send-email",
                json!({ "smtp-password": "new", "smtp-port": "587" }),
            ),
            ("note", "if-else", none),
        ],
        &[("start", "success", "mail"), ("mail", "success", "note")],
    );
    assert_eq!(
        changes(&before, &after),
        StepChanges {
            added: titles(&["If / Else"]),
            removed: titles(&["Log"]),
            changed: titles(&["Send Email"]),
        }
    );
}

#[test]
fn a_step_that_leads_elsewhere_is_a_changed_one() {
    let steps = |ids: &[&'static str]| -> Vec<(&'static str, &'static str, Value)> {
        ids.iter()
            .map(|id| {
                let component = if *id == "start" { "manual" } else { "log" };
                (*id, component, json!({}))
            })
            .collect()
    };
    let three = steps(&["start", "a", "b"]);
    let row = workflow(&three, &[("start", "success", "a"), ("a", "out", "b")]);
    let changed_steps = |after: &Value| step_changes(Some(&row), Some(after));
    // Nothing but a connection changed: the steps it left and leaves now are named.
    assert_eq!(
        changed_steps(&workflow(
            &three,
            &[("start", "success", "b"), ("b", "out", "a")]
        )),
        StepChanges {
            changed: titles(&["Manual", "Log", "Log"]),
            ..StepChanges::default()
        }
    );
    // A step put in between two, or taken out from between them, says so itself.
    let four = steps(&["start", "a", "b", "between"]);
    let longer = workflow(
        &four,
        &[
            ("start", "success", "a"),
            ("a", "out", "between"),
            ("between", "out", "b"),
        ],
    );
    assert_eq!(
        changed_steps(&longer),
        StepChanges {
            added: titles(&["Log"]),
            ..StepChanges::default()
        }
    );
    assert_eq!(
        step_changes(Some(&longer), Some(&row)),
        StepChanges {
            removed: titles(&["Log"]),
            ..StepChanges::default()
        }
    );
}

#[test]
fn a_change_reads_the_cases_of_a_switch_nobody_touched() -> Result<(), String> {
    let cases =
        json!({ "value": "x", "cases": [{ "id": "low", "comparison": "<", "value": "5" }] });
    let before = workflow(
        &[
            ("start", "manual", json!({})),
            ("route", "switch", cases.clone()),
            ("note", "log", json!({ "value": "low" })),
        ],
        &[("start", "success", "route"), ("route", "low", "note")],
    );
    let change = draft(&json!({
        "steps": [
            { "id": "start", "componentId": "manual" },
            { "id": "route", "componentId": "switch" },
            { "id": "note", "componentId": "log", "arguments": { "value": "changed" } }
        ],
        "connections": [
            { "from": "start", "to": "route" },
            { "from": "route", "to": "note", "fromOutput": "low" }
        ]
    }));
    assert!(check_workflow_draft_over(&change, Some(&before)).is_empty());
    let proposed_on = propose(&change, Some(&before), 1, &fingerprints());
    assert_eq!(
        proposed_on
            .steps
            .iter()
            .map(|step| step.id.as_str())
            .collect::<Vec<_>>(),
        ["note"]
    );
    // Somebody added a step elsewhere, since.
    let now = workflow(
        &[
            ("start", "manual", json!({})),
            ("route", "switch", cases.clone()),
            ("note", "log", json!({ "value": "low" })),
            ("else", "log", json!({ "value": "other" })),
        ],
        &[
            ("start", "success", "route"),
            ("route", "low", "note"),
            ("route", "default", "else"),
        ],
    );
    let Rebase::Made(graph) = rebase(&change, &proposed_on, Some(&now), &fingerprints()) else {
        return Err("another step was saved".to_string());
    };
    assert_eq!(graph["nodes"][1]["data"]["arguments"], cases);
    assert_eq!(graph["nodes"][2]["data"]["arguments"]["value"], "changed");
    assert_eq!(graph["nodes"][3]["data"]["arguments"]["value"], "other");
    assert_eq!(graph["edges"].as_array().map(Vec::len), Some(3));
    Ok(())
}
