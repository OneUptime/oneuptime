//! The steps of a runbook as a run takes them. Whatever starts a run reads them here, so a runbook
//! runs the same for a person, a webhook, a rule, a schedule, a workflow, a security playbook and
//! OneUptime AI.
//!
//! An approval belongs to the step it guards: the run waits before that step, whatever came of the
//! one before. Runbooks once had it on the step before, as `requireApproval`, and the API and
//! Terraform may still write it there.

use crate::js;
use crate::runbook_step_ids::{give_step_ids, saved_step_id};
use serde_json::{json, Map, Value};

/// The steps a run of a runbook with the `saved` ones takes, in the order it takes them, each with
/// an ID of its own. An approval after a step is one before the next or, after the last, a Manual
/// step at the end. What is no object is no step, and what is no list has none.
pub fn steps_of_a_run(saved: Option<&Value>) -> Vec<Map<String, Value>> {
    let mut steps: Vec<Map<String, Value>> = saved
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .cloned()
        .collect();
    steps.sort_by(|a, b| order_of(a).total_cmp(&order_of(b)));

    let mut is_approval_due = false;
    for step in &mut steps {
        let can_ask = can_ask_for_approval(step);
        if is_approval_due && can_ask {
            step.insert(
                "requireApprovalBeforeRunning".to_string(),
                Value::Bool(true),
            );
        }
        let asks_after = step.remove("requireApproval") == Some(Value::Bool(true));
        is_approval_due = asks_after && can_ask;
    }
    if let Some(last) = steps.last().filter(|_| is_approval_due) {
        let approval = approval_of_the_result(last);
        steps.push(approval);
    }
    give_step_ids(&mut steps);
    steps
}

/// What a new run of a runbook with the `saved` steps keeps of them
/// (`RunbookExecution.stepExecutions`): each waits for its turn. Empty for a runbook without steps.
pub fn new_step_executions(saved: Option<&Value>) -> Vec<Value> {
    steps_of_a_run(saved)
        .into_iter()
        .map(|step| json!({ "step": step, "status": "Pending" }))
        .collect()
}

/// A step's place in the run: its `order`, or 0 for one without.
fn order_of(step: &Map<String, Value>) -> f64 {
    step.get("order")
        .map(js::to_number)
        .filter(|order| order.is_finite())
        .unwrap_or(0.0)
}

/// Whether a run can wait for an approval of the step: at a Manual one it waits anyway.
fn can_ask_for_approval(step: &Map<String, Value>) -> bool {
    let step_type = step
        .get("type")
        .filter(|name| !name.is_null())
        .or_else(|| step.get("stepType"));
    !js::is_falsy(step_type) && step_type.and_then(Value::as_str) != Some("Manual")
}

/// The Manual step at the end of a run whose `last` step asks for an approval after it.
fn approval_of_the_result(last: &Map<String, Value>) -> Map<String, Value> {
    let last_id = saved_step_id(last);
    let id = match js::trim(&last_id) {
        "" => "approval-after-last-step".to_string(),
        _ => format!("{last_id}-approval"),
    };
    let description =
        "Check what the steps above did, then mark this step complete to finish the run.";
    Map::from_iter([
        ("id".to_string(), json!(id)),
        ("order".to_string(), js::number_value(order_of(last) + 1.0)),
        ("type".to_string(), json!("Manual")),
        ("title".to_string(), json!("Approve the result")),
        ("description".to_string(), json!(description)),
        ("config".to_string(), json!({})),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids_of_a_run(saved: &Value) -> Vec<String> {
        let steps = steps_of_a_run(Some(saved));
        steps.iter().map(saved_step_id).collect()
    }

    #[test]
    fn a_run_takes_the_steps_in_their_order() {
        let saved = json!([
            { "id": "e", "order": 3.0 },
            { "id": "d", "order": 1.5 },
            { "id": "c", "order": "1" },
            "not a step",
            { "id": "a" },
            { "id": "b", "order": "soon" },
        ]);
        // A step without an order, or with one that is no number, is at 0, as the runbook's page
        // shows it.
        assert_eq!(ids_of_a_run(&saved), ["a", "b", "c", "d", "e"]);
        for saved in [
            Value::Null,
            json!([]),
            json!(["not a step"]),
            json!({ "0": { "id": "a" } }),
        ] {
            assert!(steps_of_a_run(Some(&saved)).is_empty(), "{saved}");
        }
        assert!(steps_of_a_run(None).is_empty());
    }

    #[test]
    fn an_approval_after_a_step_is_one_before_the_next() {
        for (saved, taken) in [
            (
                json!([
                    { "id": "check", "type": "Bash", "requireApproval": true },
                    { "id": "restart", "type": "Bash" },
                ]),
                json!([
                    { "id": "check", "type": "Bash" },
                    { "id": "restart", "type": "Bash", "requireApprovalBeforeRunning": true },
                ]),
            ),
            // The next is the one the run takes next, wherever it stands in the list.
            (
                json!([
                    { "id": "restart", "type": "SSH", "order": 2 },
                    { "id": "check", "type": "AI", "order": 1, "requireApproval": true },
                ]),
                json!([
                    { "id": "check", "type": "AI", "order": 1 },
                    { "id": "restart", "type": "SSH", "order": 2, "requireApprovalBeforeRunning": true },
                ]),
            ),
            // At a Manual step the run waits for a person anyway, and on one the switch is of no use.
            (
                json!([
                    { "id": "check", "type": "Bash", "requireApproval": true },
                    { "id": "tell", "type": "Manual", "requireApproval": true },
                    { "id": "restart", "type": "Bash" },
                ]),
                json!([
                    { "id": "check", "type": "Bash" },
                    { "id": "tell", "type": "Manual" },
                    { "id": "restart", "type": "Bash" },
                ]),
            ),
            // The switch is on only when it is `true`.
            (
                json!([
                    { "id": "check", "type": "Bash", "requireApproval": false },
                    { "id": "restart", "type": "Bash", "requireApproval": "true" },
                ]),
                json!([
                    { "id": "check", "type": "Bash" },
                    { "id": "restart", "type": "Bash" },
                ]),
            ),
            // After the last step it is a step of its own.
            (
                json!([{ "id": "restart", "type": "Bash", "order": 4, "requireApproval": true }]),
                json!([
                    { "id": "restart", "type": "Bash", "order": 4 },
                    {
                        "id": "restart-approval", "type": "Manual", "order": 5, "config": {},
                        "title": "Approve the result",
                        "description": "Check what the steps above did, then mark this step complete to finish the run.",
                    },
                ]),
            ),
        ] {
            assert_eq!(json!(steps_of_a_run(Some(&saved))), taken);
            // Steps that were read already stay as they are.
            assert_eq!(json!(steps_of_a_run(Some(&taken))), taken);
        }
    }

    #[test]
    fn each_step_of_a_run_has_an_id_of_its_own() {
        for (saved, ids) in [
            (
                json!([{ "id": "a" }, { "id": "a" }, {}]),
                vec!["a", "a-2", "step-3"],
            ),
            (
                json!([{ "type": "Bash", "requireApproval": true }]),
                vec!["step-1", "approval-after-last-step"],
            ),
            (
                json!([
                    { "id": "last-approval", "type": "Manual" },
                    { "id": "last", "type": "Bash", "requireApproval": true },
                ]),
                vec!["last-approval", "last", "last-approval-3"],
            ),
        ] {
            assert_eq!(ids_of_a_run(&saved), ids);
        }
    }

    #[test]
    fn each_step_of_a_new_run_waits_for_its_turn() {
        let saved = json!([{ "id": "b", "order": 2 }, { "id": "a", "order": 1 }]);
        assert_eq!(
            new_step_executions(Some(&saved)),
            [
                json!({ "step": { "id": "a", "order": 1 }, "status": "Pending" }),
                json!({ "step": { "id": "b", "order": 2 }, "status": "Pending" }),
            ]
        );
        assert!(new_step_executions(None).is_empty());
    }
}
