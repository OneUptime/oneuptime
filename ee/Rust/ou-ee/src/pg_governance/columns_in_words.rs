//! The fields an entry of the audit log tells in words and never copies (Node's
//! `AuditLogColumnSummaries`): each holds a whole document that is changed piece by piece, and
//! whose copies would bury what changed and carry every secret in it out of OneUptime.
//!
//! - A workflow's graph: its steps with all their settings, and where each card sits.
//! - The steps of a runbook's run (Node's `RunbookStepExecutionChanges`): the script of each, what
//!   it printed, its error, and the note somebody left with it. Of a step, only its title, its
//!   type, its status and whether it was approved are read.

use ou_workflow::builder::graph_changes::{
    graph_changes, graph_size, graph_steps, limit_lines, MOST_LINES,
};
use serde_json::{json, Map, Value};
use std::borrow::Cow;

/// The most characters of a step's title, or of a status nobody knows, that a line quotes.
const TITLE_LIMIT: usize = 120;

/// What a line calls each status of a step, in the order they are counted.
const STATUS_WORDS: &[(&str, &str)] = &[
    ("Completed", "done"),
    ("Skipped", "skipped"),
    ("Failed", "failed"),
    ("Cancelled", "cancelled"),
    ("Running", "running"),
    ("WaitingForUser", "waiting for a person"),
    ("Pending", "pending"),
];

/// A field an entry tells in words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InWords {
    WorkflowGraph,
    RunbookSteps,
}

impl InWords {
    pub(super) fn of(table_name: &str, field: &str) -> Option<Self> {
        match (table_name, field) {
            ("Workflow", "graph") => Some(Self::WorkflowGraph),
            ("RunbookExecution", "stepExecutions") => Some(Self::RunbookSteps),
            _ => None,
        }
    }

    /// What it holds, in a few words: `3 steps and 2 connections`.
    pub(super) fn size(self, value: &Value) -> String {
        match self {
            Self::WorkflowGraph => graph_size(value),
            Self::RunbookSteps => steps_counted(value),
        }
    }

    /// What it holds, a line for each step.
    pub(super) fn steps(self, value: &Value) -> Vec<String> {
        match self {
            Self::WorkflowGraph => graph_steps(value),
            Self::RunbookSteps => steps_listed(value),
        }
    }

    /// What was done to it, a line for each change; none where nothing was: a card was moved, or a
    /// step printed something.
    pub(super) fn changes(self, before: &Value, after: &Value) -> Vec<String> {
        match self {
            Self::WorkflowGraph => graph_changes(before, after),
            Self::RunbookSteps => steps_changed(before, after),
        }
    }

    /// The field after something was done to it, as an entry holds it.
    pub(super) fn told_change(self, field: &str, before: &Value, after: &Value) -> Option<Value> {
        let lines = self.changes(before, after);
        (!lines.is_empty()).then(|| {
            json!({
                "field": field,
                "oldValue": self.size(before),
                "newValue": self.size(after),
                "summary": lines,
            })
        })
    }
}

/// A step of a run, as the lines read it.
struct RunStep<'a> {
    /// Its place in the run, from 1.
    number: usize,
    id: Option<&'a str>,
    title: Option<&'a str>,
    step_type: Option<&'a str>,
    status: Option<&'a str>,
    is_approved: bool,
}

impl RunStep<'_> {
    /// `"Restart the API" (step 3)`, or `step 3` for one without a title.
    fn label(&self) -> String {
        match self.title {
            Some(title) => format!("\"{}\" (step {})", bounded(title), self.number),
            None => format!("step {}", self.number),
        }
    }

    /// Its label, to begin a line with.
    fn heading(&self) -> String {
        match self.title {
            Some(_) => self.label(),
            None => format!("Step {}", self.number),
        }
    }

    fn standing(&self) -> Cow<'_, str> {
        let Some(status) = self.status else {
            return Cow::Borrowed("not started");
        };
        let word = STATUS_WORDS.iter().find(|(known, _)| *known == status);
        word.map_or_else(|| bounded(status), |(_, word)| Cow::Borrowed(*word))
    }

    /// What happened to it since it was `before`; nothing where neither its status nor its
    /// approval changed.
    fn change_since(&self, before: &RunStep<'_>) -> Option<String> {
        let label = self.label();
        if self.is_approved && !before.is_approved {
            return Some(format!("Approved {label}"));
        }
        if before.status == self.status {
            return None;
        }
        Some(match (before.status, self.status) {
            // A Manual step is ticked off. Any other that waited had run, in a run that began
            // before approvals came before their steps, and was approved so that the run goes on.
            (Some("WaitingForUser"), Some("Completed")) => match self.step_type {
                None | Some("Manual") => format!("Completed {label}"),
                Some(_) => format!("Approved {label}"),
            },
            (_, Some("Skipped")) => format!("Skipped {label}"),
            (_, Some("Cancelled")) => format!("Cancelled {label}"),
            _ => {
                let (was, is) = (before.standing(), self.standing());
                format!("{} went from {was} to {is}", self.heading())
            }
        })
    }
}

/// A text cut to [`TITLE_LIMIT`] characters, ending in "…" where it was longer.
fn bounded(text: &str) -> Cow<'_, str> {
    if text.chars().count() <= TITLE_LIMIT {
        return Cow::Borrowed(text);
    }
    let start: String = text.chars().take(TITLE_LIMIT - 1).collect();
    Cow::Owned(format!("{start}…"))
}

/// The steps of a run's list; none of anything that is no list. An entry that is no step keeps
/// its place in the numbers, as it does on the run's page.
fn run_steps(steps: &Value) -> Vec<RunStep<'_>> {
    fn text<'a>(object: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
        let text = object?.get(key)?.as_str()?.trim();
        (!text.is_empty()).then_some(text)
    }
    let entries = steps.as_array().into_iter().flatten().enumerate();
    let steps = entries.filter_map(|(index, entry)| {
        let entry = entry.as_object();
        let step = entry?.get("step").and_then(Value::as_object);
        Some(RunStep {
            number: index + 1,
            id: text(step, "id"),
            title: text(step, "title"),
            step_type: text(step, "type"),
            status: text(entry, "status"),
            is_approved: text(entry, "approvedAt").is_some(),
        })
    });
    steps.collect()
}

/// What happened to the steps of a run, a line for each: `Approved "Restart the API" (step 3)`.
fn steps_changed(before: &Value, after: &Value) -> Vec<String> {
    let before = run_steps(before);
    // The step with the same id, or in the same place where it has none of its own.
    let earlier = |step: &RunStep<'_>| {
        let mut same_id = before
            .iter()
            .filter(|it| step.id.is_some() && it.id == step.id);
        match (same_id.next(), same_id.next()) {
            (Some(only), None) => Some(only),
            _ => before.iter().find(|it| it.number == step.number),
        }
    };
    let after = run_steps(after);
    let lines = after.iter().filter_map(|step| match earlier(step) {
        Some(before) => step.change_since(before),
        None => Some(format!("{} is {}", step.heading(), step.standing())),
    });
    limit_lines(lines.collect(), MOST_LINES, "step change")
}

/// Where the steps of a run stand, a line for each: `"Restart the API" (step 3): done`.
fn steps_listed(steps: &Value) -> Vec<String> {
    let steps = run_steps(steps);
    let lines = steps
        .iter()
        .map(|step| format!("{}: {}", step.heading(), step.standing()));
    limit_lines(lines.collect(), MOST_LINES, "step")
}

/// Where the steps of a run stand, in a few words: `5 steps: 2 done, 1 waiting for a person, 2
/// pending`.
fn steps_counted(steps: &Value) -> String {
    let steps = run_steps(steps);
    let counted = match steps.len() {
        0 => return "No steps".to_string(),
        1 => "1 step".to_string(),
        count => format!("{count} steps"),
    };
    // The known ones in their order, then any other in the order they are met.
    let mut standings: Vec<(Cow<'_, str>, usize)> = STATUS_WORDS
        .iter()
        .map(|(_, word)| (Cow::Borrowed(*word), 0))
        .collect();
    for step in &steps {
        let standing = step.standing();
        match standings.iter_mut().find(|(word, _)| *word == standing) {
            Some((_, count)) => *count += 1,
            None => standings.push((standing, 1)),
        }
    }
    let standings = standings.iter().filter(|(_, count)| *count > 0);
    let standings = standings.map(|(word, count)| format!("{count} {word}"));
    format!("{counted}: {}", standings.collect::<Vec<_>>().join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, title: &str, step_type: &str, status: &str) -> Value {
        json!({ "step": { "id": id, "title": title, "type": step_type }, "status": status })
    }

    /// A run that waits at its second step, which is `waiting`: one step done before it, two to
    /// come.
    fn waiting_run(waiting: Value) -> Value {
        let mut first = entry("check", "Check the dashboards", "Bash", "Completed");
        first["output"] = json!("all green");
        json!([
            first,
            waiting,
            entry("verify", "Verify the API", "Bash", "Pending"),
            entry("notify", "Notify customers", "Bash", "Pending"),
        ])
    }

    /// What somebody did to a step reads as they would say it, whatever came with it: a note, or
    /// what the step printed, is in no line.
    #[test]
    fn what_a_person_did_to_a_step_is_a_line() {
        let done = |run: &Value, index: usize, changes: Value| {
            let mut after = run.clone();
            for (key, value) in changes.as_object().into_iter().flatten() {
                after[index][key] = value.clone();
            }
            after[index]["notes"] = json!("rotated the key sk_live_9f8e7d6c5b4a");
            after[index]["output"] = json!("sk_live_9f8e7d6c5b4a");
            steps_changed(run, &after)
        };
        let restart = waiting_run(entry(
            "restart",
            "Restart the API",
            "Bash",
            "WaitingForUser",
        ));
        let call = waiting_run(entry("call", "Call the lead", "Manual", "WaitingForUser"));
        let at = "2026-11-08T10:00:00.000Z";
        for (run, index, changes, line) in [
            // It waited for an approval before it runs: it is approved, and to be run.
            (
                &restart,
                1,
                json!({ "status": "Pending", "approvedAt": at }),
                "Approved \"Restart the API\" (step 2)",
            ),
            // It ran in an older run that waits after its steps.
            (
                &restart,
                1,
                json!({ "status": "Completed" }),
                "Approved \"Restart the API\" (step 2)",
            ),
            (
                &call,
                1,
                json!({ "status": "Completed", "completedAt": at }),
                "Completed \"Call the lead\" (step 2)",
            ),
            (
                &call,
                1,
                json!({ "status": "Skipped" }),
                "Skipped \"Call the lead\" (step 2)",
            ),
            (
                &call,
                3,
                json!({ "status": "Skipped" }),
                "Skipped \"Notify customers\" (step 4)",
            ),
        ] {
            assert_eq!(done(run, index, changes), [line]);
        }

        let mut cancelled = call.clone();
        for index in 1..4 {
            cancelled[index]["status"] = json!("Cancelled");
        }
        assert_eq!(
            steps_changed(&call, &cancelled),
            [
                "Cancelled \"Call the lead\" (step 2)",
                "Cancelled \"Verify the API\" (step 3)",
                "Cancelled \"Notify customers\" (step 4)",
            ]
        );
    }

    /// What OneUptime did while it ran the run reads as where the step went, and what a step
    /// printed alone is no change.
    #[test]
    fn what_oneuptime_did_with_a_step_is_where_it_went() {
        let one = |title: &str, status: &str| json!([entry("a", title, "Bash", status)]);
        for (before, after, line) in [
            (
                one("Restart", "Pending"),
                one("Restart", "Running"),
                "\"Restart\" (step 1) went from pending to running",
            ),
            (
                one("Restart", "Running"),
                one("Restart", "WaitingForUser"),
                "\"Restart\" (step 1) went from running to waiting for a person",
            ),
            (
                one(" ", "Running"),
                one(" ", "Completed"),
                "Step 1 went from running to done",
            ),
            (
                json!([{ "step": { "id": "a" } }]),
                one("", "Paused"),
                "Step 1 went from not started to Paused",
            ),
            (
                json!([]),
                one("Restart", "Pending"),
                "\"Restart\" (step 1) is pending",
            ),
        ] {
            assert_eq!(steps_changed(&before, &after), [line]);
        }
        let mut printed = one("Restart", "Running");
        printed[0]["output"] = json!("deploying...");
        printed[0]["errorMessage"] = json!("warning: retrying");
        let nothing = InWords::RunbookSteps.told_change(
            "stepExecutions",
            &one("Restart", "Running"),
            &printed,
        );
        assert_eq!(nothing, None);
    }

    /// A step is found again by its id, and by its place where it has none or shares it.
    #[test]
    fn a_step_is_found_again_by_its_id_or_its_place() {
        let run = |statuses: [&str; 4]| {
            let [a, b, c, d] = statuses;
            json!([
                entry("a", "A", "", a),
                entry("twice", "B", "", b),
                entry("twice", "C", "", c),
                entry("", "D", "", d),
            ])
        };
        assert_eq!(
            steps_changed(
                &run(["Pending", "Pending", "Pending", "Pending"]),
                &run(["Running", "Pending", "Skipped", "Skipped"]),
            ),
            [
                "\"A\" (step 1) went from pending to running",
                "Skipped \"C\" (step 3)",
                "Skipped \"D\" (step 4)",
            ]
        );
        let moved = json!([
            entry("b", "B", "", "Pending"),
            entry("a", "A", "", "Failed")
        ]);
        let before = json!([
            entry("a", "A", "", "Running"),
            entry("b", "B", "", "Pending")
        ]);
        assert_eq!(
            steps_changed(&before, &moved),
            ["\"A\" (step 2) went from running to failed"]
        );
    }

    /// A run that is created or deleted is told by where its steps stand, and nothing of what is
    /// no step.
    #[test]
    fn the_steps_of_a_run_are_counted_and_listed() {
        let run = json!([
            entry("a", "Check", "Bash", "Completed"),
            "no step",
            entry("b", "Call", "Manual", "WaitingForUser"),
            entry("c", "", "Bash", "Paused"),
            entry("d", &"x".repeat(200), "Bash", "Completed"),
            { "status": 5 },
        ]);
        let title = format!("{}…", "x".repeat(119));
        assert_eq!(
            steps_counted(&run),
            "5 steps: 2 done, 1 waiting for a person, 1 Paused, 1 not started"
        );
        assert_eq!(
            steps_listed(&run),
            [
                "\"Check\" (step 1): done".to_string(),
                "\"Call\" (step 3): waiting for a person".to_string(),
                "Step 4: Paused".to_string(),
                format!("\"{title}\" (step 5): done"),
                "Step 6: not started".to_string(),
            ]
        );
        assert_eq!(
            steps_counted(&json!([entry("a", "", "", "Failed")])),
            "1 step: 1 failed"
        );
        for nothing in [Value::Null, json!("steps"), json!({ "0": {} }), json!([])] {
            assert_eq!(steps_counted(&nothing), "No steps");
            assert_eq!(steps_listed(&nothing), Vec::<String>::new());
        }

        let long = |status: &str| json!(vec![entry("", "", "", status); 40]);
        let lines = steps_changed(&long("Pending"), &long("Cancelled"));
        assert_eq!(lines.len(), 25);
        assert_eq!(lines[24], "and 16 more step changes");
    }

    /// The two fields told in words, and no other of the same name.
    #[test]
    fn a_workflows_graph_and_a_runs_steps_are_told_in_words() {
        assert_eq!(
            InWords::of("Workflow", "graph"),
            Some(InWords::WorkflowGraph)
        );
        assert_eq!(InWords::of("Workflow", "name"), None);
        assert_eq!(InWords::of("ServiceMap", "graph"), None);
        let runs = InWords::of("RunbookExecution", "stepExecutions");
        assert_eq!(runs, Some(InWords::RunbookSteps));

        let graph = json!({ "nodes": [{ "id": "n-log", "data": {
            "id": "log-1",
            "metadataId": "log",
            "arguments": { "value": "typed" },
        } }] });
        let words = InWords::WorkflowGraph;
        assert_eq!(words.size(&graph), "1 step and no connections");
        assert_eq!(words.steps(&graph), ["\"Log\" (log-1)"]);
        assert_eq!(
            words.told_change("graph", &Value::Null, &graph),
            Some(json!({
                "field": "graph",
                "oldValue": "No steps and no connections",
                "newValue": "1 step and no connections",
                "summary": ["Added \"Log\" (log-1)"],
            }))
        );
    }
}
