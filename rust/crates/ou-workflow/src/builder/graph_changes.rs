//! What changed in a workflow, as a person would say it (Node's `WorkflowGraphChanges`): its
//! steps added, removed, renamed and set up anew, and the connections between them made and
//! removed. Where a card sits, which one is selected and how a connection is drawn are the
//! canvas's, and no change of the workflow. Only its version history says that a card was moved:
//! a version puts each card back where it sat.
//!
//! A setting is named and never quoted: its value may be a password, a token or an address
//! somebody typed into the step.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::{Map, Value};

use super::catalog::{component, Component};
use super::locale_compare;
use super::out_ports::component_out_ports;

/// The most lines that say what changed, the last of them counting the rest.
pub const MOST_LINES: usize = 25;

/// How many settings a line names before it counts the rest.
const SETTINGS_NAMED_PER_LINE: usize = 4;

/// How many cards that were moved are named; more are counted.
const MOVED_CARDS_NAMED: usize = 2;

/// What a step's data holds of the canvas, and what is read of it by itself.
const DATA_NOT_COMPARED: &[&str] = &[
    "error",
    "metadata",
    "onClick",
    "isPreview",
    "returnValues",
    "id",
    "metadataId",
    "internalId",
    "nodeType",
    "componentType",
    "arguments",
];

/// A step of a saved graph, as a run reads it.
struct Step<'a> {
    /// The canvas's id of its card: what a connection names.
    key: &'a str,
    data: Option<&'a Map<String, Value>>,
    /// Where its card sits.
    position: Option<(f64, f64)>,
}

impl<'a> Step<'a> {
    fn text(&self, key: &str) -> &'a str {
        text(self.data, key)
    }

    /// The id references name it by.
    fn id(&self) -> &'a str {
        self.text("id")
    }

    fn component_id(&self) -> &'a str {
        self.text("metadataId")
    }

    fn component(&self) -> Option<&'static Component> {
        component(self.component_id())
    }

    fn settings(&self) -> Option<&'a Map<String, Value>> {
        self.data?.get("arguments")?.as_object()
    }

    /// A setting's value; an empty one is one that is not set.
    fn setting(&self, id: &str) -> Option<&'a Value> {
        self.settings()?
            .get(id)
            .filter(|value| !value.is_null() && value.as_str() != Some(""))
    }

    /// The rest of what it does, by key.
    fn set_up(&self) -> BTreeMap<&'a str, &'a Value> {
        let data = self.data.into_iter().flatten();
        data.map(|(key, value)| (key.as_str(), value))
            .filter(|(key, _)| !DATA_NOT_COMPARED.contains(key))
            .collect()
    }

    /// `"Send Email" (send-email-1)`: its card's title, and the id it goes by.
    fn label(&self) -> String {
        let title = self.component().map(|component| component.title.as_str());
        let named = [title.unwrap_or_default(), self.component_id(), "Step"];
        let title = named.into_iter().find(|name| !name.is_empty());
        let title = title.unwrap_or_default();
        match self.id() {
            "" => format!("\"{title}\""),
            id => format!("\"{title}\" ({id})"),
        }
    }

    /// What its card calls a setting.
    fn setting_name(&self, id: &str) -> String {
        let setting = self
            .component()
            .and_then(|component| component.argument(id));
        let name = setting.map_or("", |setting| setting.name.as_str());
        format!("\"{}\"", if name.is_empty() { id } else { name })
    }

    /// The output a connection leaves by, where the step has more than one: `"Yes"`.
    fn output_name(&self, port: &str) -> Option<String> {
        let Some(component) = self.component() else {
            return (!port.is_empty()).then(|| format!("\"{port}\""));
        };
        let none = Map::new();
        let outputs = component_out_ports(component, self.settings().unwrap_or(&none));
        if outputs.len() <= 1 {
            return None;
        }
        let output = outputs.iter().find(|output| output.id == port);
        let title = output.map_or("", |output| output.title.as_str());
        Some(format!(
            "\"{}\"",
            if title.is_empty() { port } else { title }
        ))
    }
}

/// A connection, by its two ends.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct Connection<'a> {
    from: &'a str,
    from_port: &'a str,
    to: &'a str,
    to_port: &'a str,
}

/// A saved graph, as a run reads it.
struct Graph<'a> {
    steps: Vec<Step<'a>>,
    /// Where a step is among them, by its key.
    by_key: HashMap<&'a str, usize>,
    connections: Vec<Connection<'a>>,
}

impl<'a> Graph<'a> {
    /// The steps and connections of `graph`: none of anything that is no graph.
    fn read(graph: &'a Value) -> Self {
        let list = |key: &str| {
            let entries = graph.get(key).and_then(Value::as_array);
            entries.into_iter().flatten().filter_map(Value::as_object)
        };
        let mut steps = Vec::new();
        let mut by_key = HashMap::new();
        for card in list("nodes") {
            let data = card.get("data").and_then(Value::as_object);
            // The empty place where a trigger goes is no step.
            if text(data, "nodeType") == "PlaceholderNode" {
                continue;
            }
            let ids = [
                text(Some(card), "id"),
                text(data, "internalId"),
                text(data, "id"),
            ];
            let Some(key) = ids.into_iter().find(|id| !id.is_empty()) else {
                continue;
            };
            if !by_key.contains_key(key) {
                by_key.insert(key, steps.len());
                steps.push(Step {
                    key,
                    data,
                    position: position(card),
                });
            }
        }
        let connections = list("edges").map(|edge| Connection {
            from: text(Some(edge), "source"),
            from_port: text(Some(edge), "sourceHandle"),
            to: text(Some(edge), "target"),
            to_port: text(Some(edge), "targetHandle"),
        });
        let connections = connections.filter(|it| !it.from.is_empty() && !it.to.is_empty());
        Self {
            steps,
            by_key,
            connections: connections.collect(),
        }
    }

    fn step(&self, key: &str) -> Option<&Step<'a>> {
        self.steps.get(*self.by_key.get(key)?)
    }

    /// `the "Yes" output of "If / Else" (if-else-1) to "Log" (log-1)`; nothing for a connection
    /// to a step that is not there, which runs nothing.
    fn described(&self, connection: &Connection<'_>) -> Option<String> {
        let from = self.step(connection.from)?;
        let to = self.step(connection.to)?.label();
        let output = from.output_name(connection.from_port);
        let from = from.label();
        Some(match output {
            Some(output) => format!("the {output} output of {from} to {to}"),
            None => format!("{from} to {to}"),
        })
    }
}

fn text<'a>(object: Option<&'a Map<String, Value>>, key: &str) -> &'a str {
    let value = object.and_then(|object| object.get(key));
    value.and_then(Value::as_str).unwrap_or_default()
}

/// Where a card sits on the canvas, if it says so.
fn position(card: &Map<String, Value>) -> Option<(f64, f64)> {
    let at = card.get("position")?;
    Some((at.get("x")?.as_f64()?, at.get("y")?.as_f64()?))
}

/// A graph as it was saved: the object, or the text of one.
fn saved(graph: &Value) -> Cow<'_, Value> {
    match graph {
        Value::String(text) => Cow::Owned(serde_json::from_str(text).unwrap_or_default()),
        other => Cow::Borrowed(other),
    }
}

/// `A`, `A and B`, `A, B and C`.
fn joined(names: &[String]) -> String {
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((only, _)) => only.clone(),
        None => String::new(),
    }
}

/// How a step's settings changed, as one line names it: `"Subject" and "To Email"`.
fn changed_settings(before: &Step<'_>, after: &Step<'_>) -> Option<String> {
    let settings = [before.settings(), after.settings()];
    let ids: BTreeSet<&String> = settings.into_iter().flatten().flat_map(Map::keys).collect();
    let changed = ids
        .into_iter()
        .filter(|id| before.setting(id) != after.setting(id));
    let mut names: Vec<String> = changed.map(|id| after.setting_name(id)).collect();
    if names.is_empty() {
        return None;
    }
    names.sort_by(|a, b| locale_compare(a, b));
    if names.len() > SETTINGS_NAMED_PER_LINE {
        let more = names.len() - (SETTINGS_NAMED_PER_LINE - 1);
        names.truncate(SETTINGS_NAMED_PER_LINE - 1);
        names.push(format!("{more} more settings"));
    }
    Some(joined(&names))
}

/// What changed from one saved graph of a workflow to the next, a line for each change:
///
/// ```text
/// Added "Send Email" (send-email-1)
/// Changed "Subject" and "To Email" in "Send Email" (send-email-1)
/// Connected the "Yes" output of "If / Else" (if-else-1) to "Send Email" (send-email-1)
/// ```
///
/// None where the two do the same: a card was moved, or the graph saved again.
pub fn graph_changes(before: &Value, after: &Value) -> Vec<String> {
    limit_lines(every_change(before, after, false), MOST_LINES, "change")
}

/// What a version of a workflow changed from the one before it: the lines of [`graph_changes`],
/// and last, `with_moves`, the cards that were moved; and how many changes there were before the
/// lines were cut (Node's `WorkflowVersionService.describeChanges`).
pub fn version_changes(before: &Value, after: &Value, with_moves: bool) -> (Vec<String>, usize) {
    let changes = every_change(before, after, with_moves);
    let count = changes.len();
    (limit_lines(changes, MOST_LINES, "change"), count)
}

/// A line for each change from `before` to `after`, and `with_moves` one for the cards moved.
fn every_change(before: &Value, after: &Value, with_moves: bool) -> Vec<String> {
    let (before, after) = (saved(before), saved(after));
    let (before, after) = (Graph::read(&before), Graph::read(&after));
    let (mut added, mut renamed, mut set_up) = (Vec::new(), Vec::new(), Vec::new());
    let mut moved = Vec::new();
    for step in &after.steps {
        let label = step.label();
        let Some(previous) = before.step(step.key) else {
            added.push(format!("Added {label}"));
            continue;
        };
        if previous.component_id() != step.component_id() {
            set_up.push(format!("Replaced {} with {label}", previous.label()));
            continue;
        }
        let places = previous.position.zip(step.position);
        if with_moves && places.is_some_and(|(was, is)| was != is) {
            moved.push(label.clone());
        }
        if previous.id() != step.id() {
            let id = Some(step.id()).filter(|id| !id.is_empty());
            let id = id.unwrap_or("no id");
            renamed.push(format!("Renamed {} to \"{id}\"", previous.label()));
        }
        if let Some(settings) = changed_settings(previous, step) {
            set_up.push(format!("Changed {settings} in {label}"));
        }
        if previous.set_up() != step.set_up() {
            set_up.push(format!("Changed how {label} is set up"));
        }
    }
    let gone = |step: &&Step<'_>| after.step(step.key).is_none();
    let removed = before.steps.iter().filter(gone);
    let removed = removed.map(|step| format!("Removed {}", step.label()));

    let was: HashSet<&Connection<'_>> = before.connections.iter().collect();
    let is: HashSet<&Connection<'_>> = after.connections.iter().collect();
    let new = after.connections.iter().filter(|it| !was.contains(it));
    let connected = new.filter_map(|it| Some(format!("Connected {}", after.described(it)?)));
    // The line of a step that was removed says that its connections went with it.
    let is_there =
        |it: &&Connection<'_>| [it.from, it.to].iter().all(|key| after.step(key).is_some());
    let old = before.connections.iter().filter(|it| !is.contains(it));
    let disconnected = old.filter(is_there).filter_map(|it| {
        let connection = before.described(it)?;
        Some(format!("Removed the connection from {connection}"))
    });

    let mut lines = Vec::new();
    for mut kind in [
        added,
        removed.collect(),
        renamed,
        set_up,
        connected.collect(),
        disconnected.collect(),
    ] {
        kind.sort_by(|a, b| locale_compare(a, b));
        lines.append(&mut kind);
    }
    moved.sort_by(|a, b| locale_compare(a, b));
    match moved.len() {
        0 => {}
        1..=MOVED_CARDS_NAMED => lines.push(format!("Moved {}", joined(&moved))),
        count => lines.push(format!("Moved {count} steps")),
    }
    lines
}

/// What a workflow holds, in a few words: `3 steps and 2 connections`.
pub fn graph_size(graph: &Value) -> String {
    let graph = saved(graph);
    let graph = Graph::read(&graph);
    let connections = graph.connections.iter();
    let drawn =
        connections.filter(|it| graph.step(it.from).is_some() && graph.step(it.to).is_some());
    let counted = |count: usize, none: &str, word: &str| match count {
        0 => format!("{none} {word}s"),
        1 => format!("1 {word}"),
        _ => format!("{count} {word}s"),
    };
    let steps = counted(graph.steps.len(), "No", "step");
    format!("{steps} and {}", counted(drawn.count(), "no", "connection"))
}

/// The steps a workflow holds, a line for each: `"Log" (log-1)`.
pub fn graph_steps(graph: &Value) -> Vec<String> {
    let graph = saved(graph);
    let graph = Graph::read(&graph);
    let mut steps: Vec<String> = graph.steps.iter().map(Step::label).collect();
    steps.sort_by(|a, b| locale_compare(a, b));
    limit_lines(steps, MOST_LINES, "step")
}

/// At most `most` lines, the last of them saying how many more `noun`s there were: `and 36 more
/// changes`.
pub fn limit_lines(mut lines: Vec<String>, most: usize, noun: &str) -> Vec<String> {
    if lines.len() > most {
        let kept = most.saturating_sub(1);
        let more = lines.len() - kept;
        lines.truncate(kept);
        lines.push(format!("and {more} more {noun}s"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A card as the canvas saves one: measured, selected or not, somewhere.
    fn card(key: &str, step: &str, component: &str, settings: Value) -> Value {
        json!({
            "id": key,
            "type": "node",
            "position": { "x": 100, "y": 100 },
            "width": 256,
            "selected": false,
            "data": {
                "id": step,
                "nodeType": "Node",
                "componentType": "Component",
                "metadataId": component,
                "internalId": format!("internal-{key}"),
                "error": "",
                "arguments": settings,
                "returnValues": {},
            },
        })
    }

    fn edge(from: &str, output: &str, to: &str) -> Value {
        json!({
            "id": format!("{from}-{to}"),
            "source": from,
            "sourceHandle": output,
            "target": to,
            "targetHandle": "in",
        })
    }

    fn graph(nodes: &[Value], edges: &[Value]) -> Value {
        json!({ "nodes": nodes, "edges": edges })
    }

    fn manual() -> Value {
        card("n-manual", "manual-1", "manual", json!({}))
    }

    fn log() -> Value {
        let value = "{{local.components.manual-1.returnValues.value}}";
        card("n-log", "log-1", "log", json!({ "value": value }))
    }

    fn if_else() -> Value {
        card("n-if", "if-else-1", "if-else", json!({}))
    }

    fn email(settings: Value) -> Value {
        card("n-email", "send-email-1", "send-email", settings)
    }

    fn disk_full() -> Value {
        email(json!({
            "to": "oncall@example.com",
            "subject": "Disk full",
            "smtp-password": "hunter2-very-secret",
        }))
    }

    /// What the canvas alone changes is no change of the workflow: a card moved, selected or
    /// measured again, a connection drawn anew, the order things are listed in, what the checks
    /// say of a step, an empty setting where there was none.
    #[test]
    fn a_save_that_changes_nothing_a_workflow_does_says_nothing() -> Result<(), &'static str> {
        let base = graph(
            &[manual(), disk_full(), if_else(), log()],
            &[
                edge("n-manual", "out", "n-if"),
                edge("n-if", "yes", "n-email"),
                edge("n-if", "no", "n-log"),
            ],
        );
        assert_eq!(graph_changes(&base, &base), Vec::<String>::new());
        assert_eq!(
            graph_changes(&Value::String(base.to_string()), &base),
            Vec::<String>::new()
        );

        let mut drawn = base.clone();
        drawn["nodes"][1]["position"] = json!({ "x": 900, "y": 40 });
        drawn["nodes"][0]["selected"] = json!(true);
        drawn["nodes"][0]["width"] = json!(300);
        drawn["nodes"][1]["data"]["error"] = json!("To Email is required");
        drawn["nodes"][1]["data"]["returnValues"] = json!({ "error": "x" });
        drawn["nodes"][1]["data"]["metadata"] = json!({ "title": "anything" });
        drawn["nodes"][1]["data"]["arguments"]["from"] = json!("");
        drawn["nodes"][3]["data"]["arguments"]["severity"] = Value::Null;
        drawn["edges"][0]["id"] = json!("another");
        drawn["edges"][0]["style"] = json!({ "stroke": "#000" });
        for list in ["nodes", "edges"] {
            let list = drawn[list].as_array_mut().ok_or("a list")?;
            list.reverse();
        }
        assert_eq!(graph_changes(&base, &drawn), Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn a_step_added_removed_renamed_or_replaced_is_a_line() {
        let just_log = graph(&[log()], &[]);
        for (before, after, line) in [
            (
                graph(&[manual()], &[]),
                graph(&[manual(), disk_full()], &[]),
                "Added \"Send Email\" (send-email-1)",
            ),
            (
                graph(&[manual(), log()], &[edge("n-manual", "out", "n-log")]),
                graph(&[manual()], &[]),
                "Removed \"Log\" (log-1)",
            ),
            (
                just_log.clone(),
                graph(
                    &[card(
                        "n-log",
                        "log-final",
                        "log",
                        log()["data"]["arguments"].clone(),
                    )],
                    &[],
                ),
                "Renamed \"Log\" (log-1) to \"log-final\"",
            ),
            (
                just_log.clone(),
                graph(
                    &[card("n-log", "", "log", log()["data"]["arguments"].clone())],
                    &[],
                ),
                "Renamed \"Log\" (log-1) to \"no id\"",
            ),
            (
                just_log.clone(),
                graph(&[card("n-log", "log-1", "send-email", json!({}))], &[]),
                "Replaced \"Log\" (log-1) with \"Send Email\" (log-1)",
            ),
            // A step of a component nobody knows any more goes by its id, and one without any by
            // what it is.
            (
                graph(&[], &[]),
                graph(&[card("n-x", "gone-1", "a-step-of-old", json!({}))], &[]),
                "Added \"a-step-of-old\" (gone-1)",
            ),
            (
                graph(&[], &[]),
                graph(&[card("n-x", "", "", json!({}))], &[]),
                "Added \"Step\"",
            ),
        ] {
            assert_eq!(graph_changes(&before, &after), [line]);
        }
    }

    /// The settings that changed are named, and nothing of what they were or are is said.
    #[test]
    fn changed_settings_are_named_and_never_quoted() -> Result<(), &'static str> {
        let after = email(json!({
            "to": "everyone@example.com",
            "subject": "Disk is full",
            "smtp-password": "a-new-password-nobody-should-see",
        }));
        let before = graph(&[manual(), disk_full()], &[]);
        assert_eq!(
            graph_changes(&before, &graph(&[manual(), after], &[])),
            ["Changed \"SMTP Password\", \"Subject\" and \"To Email\" in \"Send Email\" (send-email-1)"]
        );

        let every = |value: &str| {
            let settings = ["from", "to", "subject", "email-body", "smtp-host"];
            let settings = settings.map(|id| (id.to_string(), json!(value)));
            graph(&[email(Value::Object(settings.into_iter().collect()))], &[])
        };
        assert_eq!(
            graph_changes(&every("before"), &every("after")),
            ["Changed \"Email Body\", \"From Email\", \"SMTP HOST\" and 2 more settings in \"Send Email\" (send-email-1)"]
        );

        // A setting its component does not know, and a part of a step this does not know.
        let mut unknown = graph(&[log()], &[]);
        unknown["nodes"][0]["data"]["arguments"]["old-setting"] = json!("typed");
        unknown["nodes"][0]["data"]["isDisabled"] = json!(true);
        assert_eq!(
            graph_changes(&graph(&[log()], &[]), &unknown),
            [
                "Changed \"old-setting\" in \"Log\" (log-1)",
                "Changed how \"Log\" (log-1) is set up",
            ]
        );
        Ok(())
    }

    /// A version puts each card back where it sat, so it says which cards were moved: after
    /// everything else, two of them by name. A card that does not say where it sits, or that
    /// another step took, was not moved.
    #[test]
    fn a_version_says_which_cards_were_moved() -> Result<(), &'static str> {
        let base = graph(&[manual(), disk_full(), if_else(), log()], &[]);
        let with = |cards: &[usize]| {
            let mut moved = base.clone();
            for card in cards {
                moved["nodes"][*card]["position"] = json!({ "x": 900, "y": 40 });
            }
            moved
        };
        for (moved, line) in [
            (with(&[3]), "Moved \"Log\" (log-1)"),
            (
                with(&[3, 0]),
                "Moved \"Log\" (log-1) and \"Manual\" (manual-1)",
            ),
            (with(&[0, 1, 2]), "Moved 3 steps"),
        ] {
            let said = version_changes(&base, &moved, true);
            assert_eq!(said, (vec![line.to_string()], 1));
            assert_eq!(version_changes(&base, &moved, false), (Vec::new(), 0));
            assert!(graph_changes(&base, &moved).is_empty());
        }

        let mut changed = with(&[0, 1, 2]);
        changed["nodes"][0]["position"] = json!({ "x": 900 });
        changed["nodes"][1]["data"]["arguments"]["subject"] = json!("Disk is full");
        changed["nodes"][2]["data"]["metadataId"] = json!("log");
        let (said, count) = version_changes(&base, &changed, true);
        assert_eq!(
            said,
            [
                "Changed \"Subject\" in \"Send Email\" (send-email-1)",
                "Replaced \"If / Else\" (if-else-1) with \"Log\" (if-else-1)",
                "Moved \"Send Email\" (send-email-1)",
            ]
        );
        assert_eq!(count, 3);
        Ok(())
    }

    /// A connection names the output it leaves by where there is more than one, and one to a
    /// step that is not there is none.
    #[test]
    fn a_connection_made_or_removed_is_a_line() {
        let steps = [if_else(), log(), manual()];
        let with = |edges: &[Value]| graph(&steps, edges);
        let yes = with(&[edge("n-if", "yes", "n-log")]);
        assert_eq!(
            graph_changes(&yes, &with(&[edge("n-if", "no", "n-log")])),
            [
                "Connected the \"No\" output of \"If / Else\" (if-else-1) to \"Log\" (log-1)",
                "Removed the connection from the \"Yes\" output of \"If / Else\" (if-else-1) to \"Log\" (log-1)",
            ]
        );
        assert_eq!(
            graph_changes(&with(&[]), &with(&[edge("n-manual", "out", "n-log")])),
            ["Connected \"Manual\" (manual-1) to \"Log\" (log-1)"]
        );
        assert_eq!(
            graph_changes(&with(&[]), &with(&[edge("n-if", "maybe", "n-log")])),
            ["Connected the \"maybe\" output of \"If / Else\" (if-else-1) to \"Log\" (log-1)"]
        );
        let nowhere = [edge("n-manual", "out", "gone"), edge("", "out", "n-log")];
        assert_eq!(
            graph_changes(&with(&[]), &with(&nowhere)),
            Vec::<String>::new()
        );

        // Of a component nobody knows, the output goes by its id.
        let of_old = card("n-old", "old-1", "a-step-of-old", json!({}));
        let old = |edges: &[Value]| graph(&[of_old.clone(), log()], edges);
        assert_eq!(
            graph_changes(
                &old(&[]),
                &old(&[edge("n-old", "failed", "n-log"), edge("n-old", "", "n-log")])
            ),
            [
                "Connected \"a-step-of-old\" (old-1) to \"Log\" (log-1)",
                "Connected the \"failed\" output of \"a-step-of-old\" (old-1) to \"Log\" (log-1)",
            ]
        );
    }

    #[test]
    fn a_graph_is_counted_and_its_steps_are_listed() {
        let whole = graph(
            &[manual(), log(), disk_full()],
            &[
                edge("n-manual", "out", "n-log"),
                edge("n-log", "out", "n-email"),
                edge("n-log", "out", "gone"),
            ],
        );
        assert_eq!(graph_size(&whole), "3 steps and 2 connections");
        assert_eq!(
            graph_size(&graph(&[log()], &[])),
            "1 step and no connections"
        );
        assert_eq!(
            graph_size(&graph(
                &[manual(), log()],
                &[edge("n-manual", "out", "n-log")]
            )),
            "2 steps and 1 connection"
        );
        assert_eq!(
            graph_steps(&whole),
            [
                "\"Log\" (log-1)",
                "\"Manual\" (manual-1)",
                "\"Send Email\" (send-email-1)"
            ]
        );
    }

    /// What is no graph holds nothing, and a graph's card with no id, a card listed twice and the
    /// empty place of a trigger are no steps of it.
    #[test]
    fn what_cannot_be_read_is_an_empty_graph() {
        let mut place = card("n-place", "", "", json!({}));
        place["data"]["nodeType"] = json!("PlaceholderNode");
        for nothing in [
            Value::Null,
            json!(42),
            json!([]),
            json!("{nodes:"),
            json!({ "nodes": "x", "edges": 3 }),
            json!({ "nodes": [1, "two", null, {}], "edges": [null] }),
            graph(&[place], &[]),
        ] {
            assert_eq!(
                graph_size(&nothing),
                "No steps and no connections",
                "{nothing}"
            );
            assert_eq!(graph_steps(&nothing), Vec::<String>::new(), "{nothing}");
            assert_eq!(
                graph_changes(&nothing, &nothing),
                Vec::<String>::new(),
                "{nothing}"
            );
        }
        assert_eq!(
            graph_steps(&graph(&[log(), log()], &[])),
            ["\"Log\" (log-1)"]
        );
    }

    #[test]
    fn a_workflow_built_anew_has_its_changes_counted() {
        let steps: Vec<Value> = (0..60)
            .map(|index| {
                card(
                    &format!("n-{index}"),
                    &format!("log-{index}"),
                    "log",
                    json!({}),
                )
            })
            .collect();
        let lines = graph_changes(&Value::Null, &graph(&steps, &[]));
        assert_eq!(lines.len(), 25);
        assert_eq!(
            lines.last().map(String::as_str),
            Some("and 36 more changes")
        );
        let version = version_changes(&Value::Null, &graph(&steps, &[]), true);
        assert_eq!(version, (lines, 60));
        let steps = graph_steps(&graph(&steps, &[]));
        assert_eq!(steps.last().map(String::as_str), Some("and 36 more steps"));
        let few = vec!["a".to_string(), "b".to_string()];
        assert_eq!(limit_lines(few.clone(), MOST_LINES, "change"), few);
        assert_eq!(limit_lines(few, 1, "line"), ["and 2 more lines"]);
    }
}
