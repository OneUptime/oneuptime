//! The ID of a runbook's step. A run finds the job it sent for a step by it, and a person completes
//! or skips a step by it, so in a run no two steps have the same.
//!
//! The steps of a runbook are one list that is saved as it is sent. A save gives a step without an
//! ID one ([`settle_step_ids`]) and refuses two steps with the same. A run of a runbook that was
//! saved before that goes by the IDs of [`step_ids_of_a_run`], and its runbook stays as it is.

use crate::js;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// How many characters of its step's ID a job keeps (`RunnerJob.stepId`): two IDs that differ only
/// after them are the same to it.
const STEP_ID_LENGTH_OF_A_JOB: usize = 100;

/// The ID a step was saved with, as text; empty for a step without one. Who writes the list by hand
/// may number the steps, so a number is an ID too.
pub fn saved_step_id(step: &Map<String, Value>) -> String {
    match step.get("id") {
        Some(Value::String(id)) => id.clone(),
        Some(number @ Value::Number(_)) => js::to_string(number),
        _ => String::new(),
    }
}

/// The ID each step of a run goes by, in the order they run: the one it was `saved` with, or, for a
/// step without one or with that of a step before it, one that no other step of the run has. The
/// same steps have the same IDs each time.
fn step_ids_of_a_run(saved: &[String]) -> Vec<String> {
    let mut taken = HashSet::new();
    let is_its_own: Vec<bool> = saved
        .iter()
        .map(|id| !is_missing(id) && taken.insert(shortened(id, "")))
        .collect();
    saved
        .iter()
        .zip(is_its_own)
        .enumerate()
        .map(|(index, (id, is_its_own))| match is_its_own {
            true => id.clone(),
            false => free_step_id(id, index + 1, &mut taken),
        })
        .collect()
}

/// Writes into the steps of a run, as its row holds them, the IDs they go by.
pub fn write_step_ids_of_a_run(step_executions: &mut [Value]) {
    let steps = step_executions
        .iter_mut()
        .filter_map(|state| state.get_mut("step")?.as_object_mut());
    give_step_ids(steps);
}

/// Gives the `steps` of a run, in the order they run, the IDs they go by.
pub(crate) fn give_step_ids<'a>(steps: impl IntoIterator<Item = &'a mut Map<String, Value>>) {
    let mut steps: Vec<&mut Map<String, Value>> = steps.into_iter().collect();
    let saved: Vec<String> = steps.iter().map(|step| saved_step_id(step)).collect();
    for (step, id) in steps.iter_mut().zip(step_ids_of_a_run(&saved)) {
        step.insert("id".to_string(), Value::String(id));
    }
}

/// Gives each of the `steps` of a runbook that is saved an ID if it has none, or says why they
/// cannot be saved: two of them have the same.
pub(crate) fn settle_step_ids(steps: &mut Value) -> Option<String> {
    let steps = steps.as_array_mut()?;
    let saved: Vec<String> = steps
        .iter()
        .map(|step| step.as_object().map(saved_step_id).unwrap_or_default())
        .collect();
    let mut places = HashMap::new();
    for (index, id) in saved.iter().enumerate().filter(|(_, id)| !is_missing(id)) {
        if let Some(first) = places.insert(id, index) {
            return Some(format!(
                "Steps {} and {} of this runbook have the same ID, \"{}\". Give each step an ID of its own, or leave the ID out: OneUptime then gives the step one.",
                place_and_title(steps, first),
                place_and_title(steps, index),
                js::slice(id, 80)
            ));
        }
    }
    for ((step, saved), id) in steps.iter_mut().zip(&saved).zip(step_ids_of_a_run(&saved)) {
        if let Some(step) = step.as_object_mut().filter(|_| is_missing(saved)) {
            step.insert("id".to_string(), Value::String(id));
        }
    }
    None
}

fn is_missing(id: &str) -> bool {
    js::trim(id).is_empty()
}

/// `id` with `ending`, no longer than a job keeps it.
fn shortened(id: &str, ending: &str) -> String {
    let room = STEP_ID_LENGTH_OF_A_JOB.saturating_sub(ending.len());
    id.chars().take(room).chain(ending.chars()).collect()
}

/// An ID that is not `taken` yet for the step at `place`, which was `saved` with none or with that
/// of another step.
fn free_step_id(saved: &str, place: usize, taken: &mut HashSet<String>) -> String {
    let start = if is_missing(saved) { "step" } else { saved };
    let mut id = shortened(start, &format!("-{place}"));
    let mut number = 2;
    while !taken.insert(id.clone()) {
        id = shortened(start, &format!("-{place}-{number}"));
        number += 1;
    }
    id
}

/// How a refusal names the step at `index`: `2 ("Restart")`, or `2` for a step without a title.
fn place_and_title(steps: &[Value], index: usize) -> String {
    let title = steps[index]
        .get("title")
        .and_then(Value::as_str)
        .map(js::trim)
        .unwrap_or_default();
    match title {
        "" => (index + 1).to_string(),
        title => format!("{} (\"{}\")", index + 1, js::slice(title, 80)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ids_of_a_run(saved: &[&str]) -> Vec<String> {
        let saved: Vec<String> = saved.iter().map(ToString::to_string).collect();
        step_ids_of_a_run(&saved)
    }

    #[test]
    fn in_a_run_each_step_has_an_id_that_no_other_has() {
        for (saved, ids) in [
            (vec![], vec![]),
            (vec!["a", "b"], vec!["a", "b"]),
            (vec!["", " ", ""], vec!["step-1", "step-2", "step-3"]),
            (vec!["a", "a", "a"], vec!["a", "a-2", "a-3"]),
            // A step that has an ID of its own keeps it, wherever it stands.
            (vec!["", "step-1"], vec!["step-1-2", "step-1"]),
            (vec!["a", "a", "a-2"], vec!["a", "a-2-2", "a-2"]),
        ] {
            assert_eq!(ids_of_a_run(&saved), ids, "{saved:?}");
            // Written into the run and read again, they are the same.
            assert_eq!(ids_of_a_run(&ids), ids);
        }
    }

    #[test]
    fn ids_that_a_job_keeps_alike_are_told_apart_in_a_run() {
        let alike = "ü".repeat(STEP_ID_LENGTH_OF_A_JOB);
        let saved = [
            format!("{alike} one"),
            format!("{alike} two"),
            alike.clone(),
        ];
        let ids = step_ids_of_a_run(&saved);
        assert_eq!(ids[0], saved[0]);
        assert_eq!(ids[1], format!("{}-2", "ü".repeat(98)));
        assert_eq!(ids[2], format!("{}-3", "ü".repeat(98)));
    }

    #[test]
    fn the_steps_of_a_run_are_shown_with_the_ids_they_go_by() {
        let mut states = [
            json!({ "status": "Completed", "step": { "id": 7, "title": "One" } }),
            json!({ "status": "Pending", "step": "not a step" }),
            json!({ "status": "Pending", "step": { "id": "7", "title": "Two" } }),
            json!({ "status": "Pending", "step": { "title": "Three" } }),
        ];
        write_step_ids_of_a_run(&mut states);
        let shown = [
            json!({ "status": "Completed", "step": { "id": "7", "title": "One" } }),
            json!({ "status": "Pending", "step": "not a step" }),
            json!({ "status": "Pending", "step": { "id": "7-2", "title": "Two" } }),
            json!({ "status": "Pending", "step": { "id": "step-3", "title": "Three" } }),
        ];
        assert_eq!(states, shown);
    }

    #[test]
    fn a_save_gives_a_step_an_id_and_refuses_two_with_the_same() {
        let mut steps = json!([
            { "title": "One" }, { "id": "step-1" }, { "id": null }, { "id": 4 }, "not a step",
        ]);
        assert_eq!(settle_step_ids(&mut steps), None);
        assert_eq!(
            steps,
            json!([
                { "id": "step-1-2", "title": "One" }, { "id": "step-1" }, { "id": "step-3" },
                { "id": 4 }, "not a step",
            ])
        );
        assert_eq!(settle_step_ids(&mut Value::Null), None);

        for (steps, named) in [
            (
                json!([{ "id": "a", "title": " Collect logs " }, {}, { "id": "a", "title": "Fail over" }]),
                "Steps 1 (\"Collect logs\") and 3 (\"Fail over\") of this runbook have the same ID, \"a\".",
            ),
            (
                json!([{ "id": 1 }, { "id": "1", "title": "Fail over" }]),
                "Steps 1 and 2 (\"Fail over\") of this runbook have the same ID, \"1\".",
            ),
        ] {
            let mut settled = steps.clone();
            let refusal = settle_step_ids(&mut settled).unwrap_or_default();
            assert!(refusal.starts_with(named), "{refusal}");
            assert_eq!(settled, steps);
        }
    }
}
