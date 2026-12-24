//! A workflow as a list of steps and what connects them (Node's `Types/Workflow/WorkflowDraft`
//! and `TemplateLayout`): what OneUptime AI writes when a person describes a workflow, rather
//! than a graph's node and edge ids, positions and what each card has drawn (#5945).
//!
//! What a draft has wrong in itself - a component that does not exist, a connection from an
//! output its step does not have - is refused with what to do instead
//! ([`check_workflow_draft`]): a graph with those in it cannot run. What it only leaves
//! unfinished, such as a webhook URL to fill in, is for the Builder's own checks to say
//! afterwards ([`super::lint`]). The graph is built in the shape the Builder saves, its steps
//! laid out as a template's are ([`build_graph_from_draft`]). Built over the graph it changes
//! ([`build_graph_over`]), a step that stays keeps its card, and every setting the draft does
//! not write.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Map, Value};

use super::catalog::{catalog, Component, ComponentType, Port};
use super::out_ports::component_out_ports;
use super::rules::is_json_document_input_type;

/// One step of a draft (`WorkflowDraftStep`).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowDraftStep {
    /// How later steps read it: `{{local.components.<id>.returnValues.<value>}}`.
    pub id: String,
    /// The component it is.
    pub component_id: String,
    /// Its settings, when the draft gives them.
    pub arguments: Option<Map<String, Value>>,
}

/// What leads to what (`WorkflowDraftConnection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowDraftConnection {
    /// The step it leaves.
    pub from: String,
    /// The step it leads to.
    pub to: String,
    /// The output it leaves by: success, error, yes, no, ...
    pub from_output: Option<String>,
}

/// A workflow as its steps and their connections (`WorkflowDraft`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkflowDraft {
    /// Every step, the trigger first.
    pub steps: Vec<WorkflowDraftStep>,
    /// What leads to what.
    pub connections: Vec<WorkflowDraftConnection>,
}

/// The most steps a draft can have (`MAX_DRAFT_STEPS`).
const MAX_DRAFT_STEPS: usize = 100;
/// What a saved secret reads as, which keeps it when written back (`HIDDEN_SECRET_VALUE`).
const HIDDEN_SECRET_VALUE: &str = "[hidden]";
/// What a value reads as once a secret was taken out of it for a model (`REDACTED_VALUE_MARK`).
const REDACTED_VALUE_MARK: &str = "[redacted";
/// The settings the Builder stores as the text of an editor (`JSON_TEXT_INPUT_TYPES`).
const JSON_TEXT_INPUT_TYPES: [&str; 6] = [
    "JSON",
    "Database Query",
    "Database Select",
    "List of JSON",
    "Database Record",
    "Database Records",
];

/// Text a draft holds, trimmed; "" for anything else (`readText`).
fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| super::js_trim(text).to_string())
        .unwrap_or_default()
}

/// A draft from what a tool was called with, which is not to be trusted to have any shape
/// (`readWorkflowDraft`): what is not an object is dropped, and what is missing from one is
/// for [`check_workflow_draft`] to say.
pub fn read_workflow_draft(args: &Map<String, Value>) -> WorkflowDraft {
    let objects = |key: &str| -> Vec<&Map<String, Value>> {
        args.get(key)
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_object).collect())
            .unwrap_or_default()
    };
    WorkflowDraft {
        steps: objects("steps")
            .into_iter()
            .map(|step| WorkflowDraftStep {
                id: read_text(step.get("id")),
                component_id: read_text(step.get("componentId")),
                arguments: step.get("arguments").and_then(Value::as_object).cloned(),
            })
            .collect(),
        connections: objects("connections")
            .into_iter()
            .map(|connection| {
                let from_output = read_text(connection.get("fromOutput"));
                WorkflowDraftConnection {
                    from: read_text(connection.get("from")),
                    to: read_text(connection.get("to")),
                    from_output: (!from_output.is_empty()).then_some(from_output),
                }
            })
            .collect(),
    }
}

/// The steps of the graph a draft changes, by their ids, without what only stands in for a
/// trigger (`readGraphNodes`), and its connections as they are saved.
#[derive(Debug)]
struct GraphChanged<'a> {
    nodes_by_step_id: HashMap<&'a str, &'a Value>,
    edges: &'a [Value],
}

impl<'a> GraphChanged<'a> {
    fn read(graph: Option<&'a Value>) -> Self {
        let list = |key: &str| {
            graph
                .and_then(|graph| graph.get(key))
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
        };
        let nodes_by_step_id = list("nodes")
            .iter()
            .filter(|node| {
                node.pointer("/data/nodeType").and_then(Value::as_str) != Some("PlaceholderNode")
            })
            .filter_map(|node| {
                let step_id = node.pointer("/data/id").and_then(Value::as_str)?;
                (!step_id.is_empty()).then_some((step_id, node))
            })
            .collect();
        Self {
            nodes_by_step_id,
            edges: list("edges"),
        }
    }

    /// The saved step a draft's step is: of the same id and the same component.
    fn node_of(&self, step: &WorkflowDraftStep) -> Option<&'a Value> {
        self.nodes_by_step_id
            .get(step.id.as_str())
            .copied()
            .filter(|node| {
                node.pointer("/data/metadataId").and_then(Value::as_str)
                    == Some(step.component_id.as_str())
            })
    }

    /// The settings that step is saved with.
    fn settings_of(&self, step: &WorkflowDraftStep) -> Option<&'a Map<String, Value>> {
        self.node_of(step)?
            .pointer("/data/arguments")
            .and_then(Value::as_object)
    }

    /// Where that step's card is.
    fn place_of(&self, step: &WorkflowDraftStep) -> Option<(f64, f64)> {
        let position = self.node_of(step)?.get("position")?;
        Some((position.get("x")?.as_f64()?, position.get("y")?.as_f64()?))
    }

    /// The id of the connection that leaves `source` by `output` for `target`.
    fn edge_id(&self, source: &str, output: &str, target: &str) -> Option<String> {
        let is = |edge: &Value, key: &str, value: &str| {
            edge.get(key).and_then(Value::as_str) == Some(value)
        };
        self.edges
            .iter()
            .find(|edge| {
                is(edge, "source", source)
                    && is(edge, "target", target)
                    && is(edge, "sourceHandle", output)
            })?
            .get("id")?
            .as_str()
            .map(str::to_string)
    }
}

/// A step's outputs by its settings (`getStepOutputs`): the ones the draft gives, or, left out
/// of a step that exists, the ones it is `saved` with, which it keeps.
fn step_outputs(
    component: &Component,
    step: &WorkflowDraftStep,
    saved: &GraphChanged<'_>,
) -> Vec<Port> {
    let none = Map::new();
    let settings = step
        .arguments
        .as_ref()
        .or_else(|| saved.settings_of(step))
        .unwrap_or(&none);
    component_out_ports(component, settings)
}

/// The output a connection leaves by (`getConnectionOutput`): the one it names, or - naming
/// none - the only one its step has, or Success; none for a step that branches, which has to
/// be told.
fn connection_output(connection: &WorkflowDraftConnection, outputs: &[Port]) -> Option<String> {
    if let Some(output) = &connection.from_output {
        return Some(output.clone());
    }
    if let [only] = outputs {
        return Some(only.id.clone());
    }
    outputs
        .iter()
        .find(|port| port.id == "success")
        .map(|port| port.id.clone())
}

/// The ids of `items`, joined (`namesOf`).
fn names_of<'a>(ids: impl IntoIterator<Item = &'a str>) -> String {
    ids.into_iter().collect::<Vec<_>>().join(", ")
}

/// A step's id: letters, numbers, `-` and `_` (`STEP_ID_PATTERN`).
fn is_step_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// What is wrong with a draft, in words that say what to do instead
/// (`checkWorkflowDraft`): its graph cannot be built until each is fixed. Empty when it can.
pub fn check_workflow_draft(draft: &WorkflowDraft) -> Vec<String> {
    check_workflow_draft_over(draft, None)
}

/// [`check_workflow_draft`] of a draft that changes `graph`: a step that leaves its settings out
/// has the outputs of the ones it is saved with, a Switch / Case's cases among them.
pub fn check_workflow_draft_over(draft: &WorkflowDraft, graph: Option<&Value>) -> Vec<String> {
    let saved = GraphChanged::read(graph);
    let steps = &draft.steps;
    if steps.is_empty() {
        return vec![
            "A workflow needs a trigger and at least one step: steps is empty.".to_string(),
        ];
    }
    if steps.len() > MAX_DRAFT_STEPS {
        return vec![format!(
            "This draft has {} steps. A workflow here can have {MAX_DRAFT_STEPS} at most.",
            steps.len()
        )];
    }
    let mut problems: Vec<String> = Vec::new();
    let mut steps_by_id: HashMap<&str, &WorkflowDraftStep> = HashMap::new();
    let mut components_by_step_id: HashMap<&str, &Component> = HashMap::new();
    let mut triggers = 0;
    for step in steps {
        if !is_step_id(&step.id) {
            problems.push(format!(
                "A step's id can only have letters, numbers, - and _, and \"{}\" does not. A later step's reference reads it, so a dot would break that.",
                step.id
            ));
            continue;
        }
        if steps_by_id.contains_key(step.id.as_str()) {
            problems.push(format!(
                "Two steps have the id \"{}\". Give each its own.",
                step.id
            ));
            continue;
        }
        steps_by_id.insert(step.id.as_str(), step);
        let Some(component) = catalog().component(&step.component_id) else {
            problems.push(format!(
                "Step \"{}\": there is no component \"{}\". Find one with find_workflow_components.",
                step.id, step.component_id
            ));
            continue;
        };
        components_by_step_id.insert(step.id.as_str(), component);
        if component.is_trigger() {
            triggers += 1;
        }
        for argument_id in step.arguments.iter().flat_map(Map::keys) {
            if component.argument(argument_id).is_none() {
                let known = names_of(
                    component
                        .arguments
                        .iter()
                        .map(|argument| argument.id.as_str()),
                );
                problems.push(format!(
                    "Step \"{}\": {} has no setting \"{argument_id}\". Its settings are: {}.",
                    step.id,
                    component.title,
                    if known.is_empty() { "none" } else { &known }
                ));
            }
        }
    }
    if triggers == 0 && components_by_step_id.len() == steps_by_id.len() {
        problems.push(
            "A workflow starts from a trigger, and no step here is one. Find one with find_workflow_components."
                .to_string(),
        );
    }
    if triggers > 1 {
        problems.push(format!(
            "A workflow has one trigger, and this one has {triggers}. Make a second workflow for the other trigger."
        ));
    }
    for connection in &draft.connections {
        let (Some(from), Some(to)) = (
            steps_by_id.get(connection.from.as_str()),
            steps_by_id.get(connection.to.as_str()),
        ) else {
            problems.push(format!(
                "A connection from \"{}\" to \"{}\" names a step this draft does not have.",
                connection.from, connection.to
            ));
            continue;
        };
        if components_by_step_id
            .get(to.id.as_str())
            .is_some_and(|component| component.is_trigger())
        {
            problems.push(format!(
                "A connection leads into \"{}\", which is the trigger. A run starts from a trigger, so nothing leads into one.",
                to.id
            ));
        }
        let Some(from_component) = components_by_step_id.get(from.id.as_str()) else {
            continue;
        };
        let outputs = step_outputs(from_component, from, &saved);
        let output_names = names_of(outputs.iter().map(|port| port.id.as_str()));
        match connection_output(connection, &outputs) {
            None => problems.push(format!(
                "A connection from \"{}\" has to say which output it leaves by: {output_names}.",
                from.id
            )),
            Some(output) if !outputs.iter().any(|port| port.id == output) => {
                problems.push(format!(
                    "\"{}\" has no output \"{output}\". It has: {}.",
                    from.id,
                    if output_names.is_empty() {
                        "none"
                    } else {
                        &output_names
                    }
                ));
            }
            Some(_) => {}
        }
    }
    problems
}

/// A card's width, unless its outputs need it wider (`TEMPLATE_CARD_WIDTH`).
const TEMPLATE_CARD_WIDTH: f64 = 256.0;
/// How far apart the rows of a column are (`TEMPLATE_ROW_HEIGHT`).
const TEMPLATE_ROW_HEIGHT: f64 = 220.0;
/// Where a template's first step, its trigger, sits (`TEMPLATE_START`).
const TEMPLATE_START: (f64, f64) = (100.0, 100.0);
/// The space kept between two cards of a row (`GAP_BETWEEN_CARDS`).
const GAP_BETWEEN_CARDS: f64 = 40.0;
/// The canvas's rules for a card's outputs' columns (`PortLayout`).
const MIN_OUTPUT_COLUMN_WIDTH: f64 = 72.0;
const MAX_OUTPUT_COLUMN_WIDTH: f64 = 160.0;
const CHARACTER_WIDTH: f64 = 6.5;
const COLUMN_PADDING: f64 = 20.0;

/// A card as the canvas draws it: how wide, and where its outputs' dots are
/// (`TemplateCardShape`).
#[derive(Debug, Clone, PartialEq)]
struct CardShape {
    width: f64,
    dot_x: HashMap<String, f64>,
}

/// A database trigger's id: On Create, On Update, On Delete, On Create or Update.
fn is_database_trigger_id(id: &str) -> bool {
    [
        "-on-create",
        "-on-update",
        "-on-delete",
        "-on-create-or-update",
    ]
    .iter()
    .any(|suffix| id.ends_with(suffix))
}

/// A step's outputs in the order its card draws them (`getTemplateCardOutputs`): a built-in
/// step's are its component's; a database step's a trigger's one, or a data step's two.
fn template_card_outputs(metadata_id: &str) -> Vec<(String, String)> {
    let built_in = catalog()
        .component(metadata_id)
        .filter(|component| component.table_name.is_none());
    if let Some(component) = built_in {
        return component
            .out_ports
            .iter()
            .map(|port| (port.id.clone(), port.title.clone()))
            .collect();
    }
    let port = |id: &str, title: &str| (id.to_string(), title.to_string());
    if is_database_trigger_id(metadata_id) {
        vec![port("success", "Success")]
    } else {
        vec![port("success", "Success"), port("error", "Error")]
    }
}

/// A card as the canvas draws it (`getTemplateCardShape`).
fn template_card_shape(metadata_id: &str) -> CardShape {
    let outputs = template_card_outputs(metadata_id);
    let longest = outputs
        .iter()
        .map(|(_, title)| title.chars().count())
        .max()
        .unwrap_or(0);
    // A card's title holds a few dozen characters: the count is exact as a float.
    let column_width = (((longest as f64) * CHARACTER_WIDTH).ceil() + COLUMN_PADDING)
        .clamp(MIN_OUTPUT_COLUMN_WIDTH, MAX_OUTPUT_COLUMN_WIDTH);
    let count = outputs.len() as f64;
    let width = TEMPLATE_CARD_WIDTH.max(column_width * count);
    let dot_x = outputs
        .iter()
        .enumerate()
        .map(|(index, (id, _))| (id.clone(), ((index as f64 + 0.5) / count) * width))
        .collect();
    CardShape { width, dot_x }
}

/// `Math.round`: halves rounded up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// Where the steps go, as a template's are (`layOutSteps`): from the trigger down, each under
/// the output that leads to it, moved along its row when another card is there; a step
/// nothing leads to under them all, where it can be seen and connected. The ones already
/// `placed` stay where they are. Kept in the order each was placed, which decides the card that
/// is in the way.
fn lay_out_steps(
    draft: &WorkflowDraft,
    outputs_by_connection: &HashMap<usize, String>,
    metadata_id_by_step_id: &HashMap<&str, &str>,
    trigger_step_id: Option<&str>,
    mut placed: Vec<(String, (f64, f64))>,
) -> Vec<(String, (f64, f64))> {
    let width_of = |step_id: &str| {
        template_card_shape(
            metadata_id_by_step_id
                .get(step_id)
                .copied()
                .unwrap_or_default(),
        )
        .width
    };
    let place_of = |placed: &[(String, (f64, f64))], step_id: &str| {
        placed
            .iter()
            .find(|(id, _)| id == step_id)
            .map(|(_, place)| *place)
    };
    // The card already on that row that a card at x would run into.
    let in_the_way = |placed: &[(String, (f64, f64))], step_id: &str, x: f64, y: f64| {
        let width = width_of(step_id);
        placed
            .iter()
            .find(|(other, (other_x, other_y))| {
                *other_y == y
                    && x < other_x + width_of(other) + GAP_BETWEEN_CARDS
                    && *other_x < x + width + GAP_BETWEEN_CARDS
            })
            .map(|(other, place)| (other.clone(), *place))
    };
    if let Some(trigger) = trigger_step_id.filter(|id| place_of(&placed, id).is_none()) {
        placed.push((trigger.to_string(), TEMPLATE_START));
    }
    let mut queue: std::collections::VecDeque<String> = draft
        .steps
        .iter()
        .filter(|step| place_of(&placed, &step.id).is_some())
        .map(|step| step.id.clone())
        .collect();
    let mut seen: HashSet<String> = queue.iter().cloned().collect();
    while let Some(step_id) = queue.pop_front() {
        let Some((x, y)) = place_of(&placed, &step_id) else {
            continue;
        };
        let shape = template_card_shape(
            metadata_id_by_step_id
                .get(step_id.as_str())
                .copied()
                .unwrap_or_default(),
        );
        for (index, connection) in draft.connections.iter().enumerate() {
            if connection.from != step_id {
                continue;
            }
            if place_of(&placed, &connection.to).is_none() {
                let output = outputs_by_connection.get(&index).map_or("", String::as_str);
                let dot = shape
                    .dot_x
                    .get(output)
                    .copied()
                    .unwrap_or(shape.width / 2.0);
                let row = y + TEMPLATE_ROW_HEIGHT;
                let mut free = js_round(x + dot - width_of(&connection.to) / 2.0);
                while let Some((other, (other_x, _))) =
                    in_the_way(&placed, &connection.to, free, row)
                {
                    free = other_x + width_of(&other) + GAP_BETWEEN_CARDS;
                }
                placed.push((connection.to.clone(), (free, row)));
            }
            if seen.insert(connection.to.clone()) {
                queue.push_back(connection.to.clone());
            }
        }
    }
    for step in &draft.steps {
        if place_of(&placed, &step.id).is_none() {
            let lowest = placed
                .iter()
                .map(|(_, (_, y))| *y)
                .fold(TEMPLATE_START.1 - TEMPLATE_ROW_HEIGHT, f64::max);
            placed.push((
                step.id.clone(),
                (TEMPLATE_START.0, lowest + TEMPLATE_ROW_HEIGHT),
            ));
        }
    }
    placed
}

/// Whether a setting's value still reads as it was hidden, rather than as a value
/// (`isReadBackHidden`): written back, it would replace what is saved with those words.
fn is_read_back_hidden(value: &Value) -> bool {
    let text = match value {
        Value::String(text) => text.clone(),
        other => crate::js::json_stringify(other),
    };
    value.as_str() == Some(HIDDEN_SECRET_VALUE) || text.contains(REDACTED_VALUE_MARK)
}

/// A step's settings as the Builder stores them (`getStoredArguments`): what is JSON as its
/// editor's text, and what only reads as it was hidden as it is `saved`, or left out where
/// nothing is. A step that leaves its settings out keeps the saved ones.
fn stored_arguments(
    step: &WorkflowDraftStep,
    component: &Component,
    saved: Option<&Map<String, Value>>,
) -> Map<String, Value> {
    let Some(arguments) = &step.arguments else {
        return saved.cloned().unwrap_or_default();
    };
    arguments
        .iter()
        .filter_map(|(argument_id, value)| {
            if is_read_back_hidden(value) {
                let kept = saved.and_then(|saved| saved.get(argument_id))?;
                return Some((argument_id.clone(), kept.clone()));
            }
            let is_json_text = component.argument(argument_id).is_some_and(|argument| {
                JSON_TEXT_INPUT_TYPES.contains(&argument.input_type.as_str())
            });
            let stored = match value {
                Value::Object(_) | Value::Array(_) if is_json_text => {
                    Value::String(crate::js::json_stringify(value))
                }
                other => other.clone(),
            };
            Some((argument_id.clone(), stored))
        })
        .collect()
}

/// A position as a graph keeps it: whole pixels as whole numbers.
fn position_json(x: f64, y: f64) -> Value {
    let number = |value: f64| {
        if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
            // A whole number within JavaScript's safe range: the cast is exact.
            json!(value as i64)
        } else {
            serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
        }
    };
    json!({ "x": number(x), "y": number(y) })
}

/// The graph of a draft that has passed [`check_workflow_draft`], in the shape the Builder
/// saves (`buildGraphFromDraft`), every node and edge id from `generate_id`.
pub fn build_graph_from_draft(
    draft: &WorkflowDraft,
    generate_id: &mut dyn FnMut() -> String,
) -> Value {
    build_graph_over(draft, None, generate_id)
}

/// The graph of a draft that has passed [`check_workflow_draft_over`], built over the `graph` it
/// changes (`buildGraphFromDraft` with an `existingGraph`). A step of it with the same id and
/// component keeps what the canvas knows it by, its place among it, and its settings where the
/// draft leaves them out or writes them back hidden; every other step is new, and goes where no
/// card is.
pub fn build_graph_over(
    draft: &WorkflowDraft,
    graph: Option<&Value>,
    generate_id: &mut dyn FnMut() -> String,
) -> Value {
    let saved = GraphChanged::read(graph);
    let mut metadata_id_by_step_id: HashMap<&str, &str> = HashMap::new();
    let mut trigger_step_id: Option<&str> = None;
    for step in &draft.steps {
        metadata_id_by_step_id.insert(step.id.as_str(), step.component_id.as_str());
        if catalog()
            .component(&step.component_id)
            .is_some_and(|component| component.component_type == ComponentType::Trigger)
        {
            trigger_step_id = Some(step.id.as_str());
        }
    }
    let mut outputs_by_connection: HashMap<usize, String> = HashMap::new();
    for (index, connection) in draft.connections.iter().enumerate() {
        let from = draft.steps.iter().find(|step| step.id == connection.from);
        let component = from.and_then(|from| catalog().component(&from.component_id));
        if let (Some(from), Some(component)) = (from, component) {
            outputs_by_connection.insert(
                index,
                connection_output(connection, &step_outputs(component, from, &saved))
                    .unwrap_or_default(),
            );
        }
    }
    let kept_places = draft
        .steps
        .iter()
        .filter_map(|step| Some((step.id.clone(), saved.place_of(step)?)))
        .collect();
    let placed = lay_out_steps(
        draft,
        &outputs_by_connection,
        &metadata_id_by_step_id,
        trigger_step_id,
        kept_places,
    );

    let mut node_id_by_step_id: HashMap<&str, String> = HashMap::new();
    let mut nodes: Vec<Value> = Vec::new();
    for step in &draft.steps {
        let Some(component) = catalog().component(&step.component_id) else {
            continue;
        };
        let kept = |path: &str| {
            saved
                .node_of(step)
                .and_then(|node| node.pointer(path))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
        };
        let node_id = kept("/id").unwrap_or_else(&mut *generate_id);
        let internal_id = kept("/data/internalId").unwrap_or_else(&mut *generate_id);
        node_id_by_step_id.insert(step.id.as_str(), node_id.clone());
        let (x, y) = placed
            .iter()
            .find(|(id, _)| *id == step.id)
            .map(|(_, place)| *place)
            .unwrap_or(TEMPLATE_START);
        nodes.push(json!({
            "id": node_id,
            "type": "node",
            "position": position_json(x, y),
            "data": {
                "id": step.id,
                "nodeType": "Node",
                "componentType": component.component_type.as_str(),
                "metadataId": step.component_id,
                "internalId": internal_id,
                "error": "",
                "arguments": Value::Object(stored_arguments(
                    step,
                    component,
                    saved.settings_of(step),
                )),
                "returnValues": {},
            },
        }));
    }

    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut edges: Vec<Value> = Vec::new();
    for (index, connection) in draft.connections.iter().enumerate() {
        let (Some(source), Some(target)) = (
            node_id_by_step_id.get(connection.from.as_str()),
            node_id_by_step_id.get(connection.to.as_str()),
        ) else {
            continue;
        };
        let source_handle = outputs_by_connection
            .get(&index)
            .cloned()
            .unwrap_or_default();
        if !seen.insert((source.clone(), source_handle.clone(), target.clone())) {
            continue;
        }
        let edge_id = saved
            .edge_id(source, &source_handle, target)
            .unwrap_or_else(&mut *generate_id);
        edges.push(json!({
            "id": edge_id,
            "source": source,
            "target": target,
            "sourceHandle": source_handle,
            "targetHandle": "in",
        }));
    }
    json!({ "nodes": nodes, "edges": edges })
}

/// Whether a setting of a component is stored as a JSON document's text.
pub fn is_json_text_setting(component: &Component, argument_id: &str) -> bool {
    component
        .argument(argument_id)
        .is_some_and(|argument| is_json_document_input_type(&argument.input_type))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(value: Value) -> WorkflowDraft {
        read_workflow_draft(value.as_object().unwrap_or(&Map::new()))
    }

    fn ids() -> impl FnMut() -> String {
        let mut next = 0;
        move || {
            next += 1;
            format!("id-{next}")
        }
    }

    #[test]
    fn a_draft_is_read_from_whatever_a_tool_was_called_with() {
        let read = draft(json!({
            "steps": [
                { "id": " a ", "componentId": "manual", "arguments": { "x": 1 } },
                "not a step",
                { "id": "b", "componentId": "log", "arguments": "not an object" }
            ],
            "connections": [{ "from": "a", "to": "b", "fromOutput": " " }, 5]
        }));
        assert_eq!(read.steps.len(), 2);
        assert_eq!(read.steps[0].id, "a");
        assert_eq!(read.steps[1].arguments, None);
        assert_eq!(read.connections.len(), 1);
        assert_eq!(read.connections[0].from_output, None);
        assert_eq!(draft(json!({})), WorkflowDraft::default());
    }

    #[test]
    fn what_is_wrong_with_a_draft_is_said_with_what_to_do() {
        assert_eq!(
            check_workflow_draft(&draft(json!({ "steps": [] }))),
            ["A workflow needs a trigger and at least one step: steps is empty."]
        );
        let problems = check_workflow_draft(&draft(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "start", "componentId": "log" },
                { "id": "a.b", "componentId": "log" },
                { "id": "check", "componentId": "if-else", "arguments": { "nope": 1 } },
                { "id": "ghost", "componentId": "no-such-step" },
                { "id": "hook", "componentId": "webhook" }
            ],
            "connections": [
                { "from": "start", "to": "check" },
                { "from": "check", "to": "start" },
                { "from": "check", "to": "hook", "fromOutput": "maybe" },
                { "from": "start", "to": "nowhere" }
            ]
        })));
        assert_eq!(
            problems,
            [
                "Two steps have the id \"start\". Give each its own.",
                "A step's id can only have letters, numbers, - and _, and \"a.b\" does not. A later step's reference reads it, so a dot would break that.",
                "Step \"check\": If / Else has no setting \"nope\". Its settings are: input-1, operator, input-2, input-1-type, input-2-type.",
                "Step \"ghost\": there is no component \"no-such-step\". Find one with find_workflow_components.",
                "A workflow has one trigger, and this one has 2. Make a second workflow for the other trigger.",
                "A connection leads into \"start\", which is the trigger. A run starts from a trigger, so nothing leads into one.",
                "A connection from \"check\" has to say which output it leaves by: yes, no.",
                "A connection leads into \"hook\", which is the trigger. A run starts from a trigger, so nothing leads into one.",
                "\"check\" has no output \"maybe\". It has: yes, no.",
                "A connection from \"start\" to \"nowhere\" names a step this draft does not have.",
            ]
        );
        let no_trigger = check_workflow_draft(&draft(json!({
            "steps": [{ "id": "a", "componentId": "log" }],
            "connections": []
        })));
        assert_eq!(
            no_trigger,
            ["A workflow starts from a trigger, and no step here is one. Find one with find_workflow_components."]
        );
    }

    #[test]
    fn a_draft_is_built_into_the_graph_the_builder_saves() {
        let read = draft(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "find", "componentId": "incident-find-one", "arguments": {
                    "query": { "_id": "{{local.components.start.returnValues.value.id}}" },
                    "select": "{\"title\": true}"
                } },
                { "id": "post", "componentId": "api-post", "arguments": {
                    "url": "https://example.com/hook",
                    "request-headers": { "Authorization": "[redacted-token]" }
                } },
                { "id": "loose", "componentId": "log", "arguments": { "value": "x" } }
            ],
            "connections": [
                { "from": "start", "to": "find" },
                { "from": "find", "to": "post" },
                { "from": "find", "to": "post" }
            ]
        }));
        assert!(check_workflow_draft(&read).is_empty());
        let mut generate = ids();
        let graph = build_graph_from_draft(&read, &mut generate);
        let nodes = graph["nodes"].as_array().cloned().unwrap_or_default();
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes[0]["id"], "id-1");
        assert_eq!(nodes[0]["data"]["internalId"], "id-2");
        assert_eq!(nodes[0]["data"]["componentType"], "Trigger");
        assert_eq!(nodes[0]["position"], json!({ "x": 100, "y": 100 }));
        // Under Execute, a data step's card is as wide as a trigger's.
        assert_eq!(nodes[1]["position"], json!({ "x": 100, "y": 320 }));
        // Under Success, the first of two outputs: a quarter across.
        assert_eq!(nodes[2]["position"], json!({ "x": 36, "y": 540 }));
        // Nothing leads to it: under them all.
        assert_eq!(nodes[3]["position"], json!({ "x": 100, "y": 760 }));
        assert_eq!(
            nodes[1]["data"]["arguments"]["query"],
            json!("{\"_id\":\"{{local.components.start.returnValues.value.id}}\"}")
        );
        assert_eq!(
            nodes[1]["data"]["arguments"]["select"],
            json!("{\"title\": true}")
        );
        // A value a secret was taken out of is never written over what is saved.
        assert_eq!(
            nodes[2]["data"]["arguments"],
            json!({ "url": "https://example.com/hook" })
        );
        let edges = graph["edges"].as_array().cloned().unwrap_or_default();
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0]["source"], "id-1");
        assert_eq!(edges[0]["sourceHandle"], "success");
        assert_eq!(edges[0]["targetHandle"], "in");
        assert_eq!(edges[1]["sourceHandle"], "success");
        assert_eq!(edges[1]["id"], "id-10");
    }

    /// A saved workflow: a trigger, a step with a secret, and the one it leads to, whose cards
    /// somebody moved.
    fn saved_graph() -> Value {
        let card = |node_id: &str, x: f64, y: i64, data: Value| {
            let mut data = data;
            data["nodeType"] = json!("Node");
            data["internalId"] = json!(format!("internal-{node_id}"));
            json!({ "id": node_id, "type": "node", "position": { "x": x, "y": y }, "data": data })
        };
        json!({
            "nodes": [
                card("n1", 40.5, 10, json!({ "id": "start", "metadataId": "manual", "arguments": {} })),
                card("n2", 40.0, 230, json!({
                    "id": "tell",
                    "metadataId": "slack-send-message-to-channel",
                    "arguments": { "webhook-url": "https://example.com/secret", "text": "Hello" }
                })),
                card("n3", 40.0, 450, json!({ "id": "note", "metadataId": "log", "arguments": { "value": "a" } }))
            ],
            "edges": [
                { "id": "e1", "source": "n1", "target": "n2", "sourceHandle": "success", "targetHandle": "in" },
                { "id": "e2", "source": "n2", "target": "n3", "sourceHandle": "success", "targetHandle": "in" }
            ]
        })
    }

    #[test]
    fn a_step_that_stays_keeps_its_card_and_what_the_draft_does_not_write() {
        let saved = saved_graph();
        let read = draft(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "tell", "componentId": "slack-send-message-to-channel", "arguments": {
                    "webhook-url": "[hidden]", "text": "Good morning"
                } },
                { "id": "note", "componentId": "log" },
                { "id": "more", "componentId": "log", "arguments": { "value": "b" } }
            ],
            "connections": [
                { "from": "start", "to": "tell" },
                { "from": "tell", "to": "note", "fromOutput": "success" },
                { "from": "tell", "to": "more", "fromOutput": "error" }
            ]
        }));
        assert!(check_workflow_draft_over(&read, Some(&saved)).is_empty());
        let graph = build_graph_over(&read, Some(&saved), &mut ids());
        for index in 0..3 {
            assert_eq!(graph["nodes"][index]["id"], saved["nodes"][index]["id"]);
            assert_eq!(
                graph["nodes"][index]["position"]["y"],
                saved["nodes"][index]["position"]["y"]
            );
            assert_eq!(
                graph["nodes"][index]["data"]["internalId"],
                saved["nodes"][index]["data"]["internalId"]
            );
        }
        assert_eq!(graph["nodes"][0]["position"], json!({ "x": 40.5, "y": 10 }));
        assert_eq!(
            graph["nodes"][1]["data"]["arguments"],
            json!({ "webhook-url": "https://example.com/secret", "text": "Good morning" })
        );
        assert_eq!(
            graph["nodes"][2]["data"]["arguments"],
            json!({ "value": "a" })
        );
        // The new step is the only one with an id of its own, and no card is under it.
        assert_eq!(graph["nodes"][3]["id"], "id-1");
        assert_eq!(graph["nodes"][3]["position"], json!({ "x": 336, "y": 450 }));
        assert_eq!(graph["edges"][0]["id"], "e1");
        assert_eq!(graph["edges"][1]["id"], "e2");
        assert_eq!(graph["edges"][2]["id"], "id-3");
        assert_eq!(graph["edges"][2]["source"], "n2");
        assert_eq!(graph["edges"][2]["target"], "id-1");
    }

    #[test]
    fn a_step_of_another_component_is_a_new_one() {
        let saved = saved_graph();
        let read = draft(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "tell", "componentId": "log", "arguments": { "value": "[hidden]" } }
            ],
            "connections": [{ "from": "start", "to": "tell" }]
        }));
        let graph = build_graph_over(&read, Some(&saved), &mut ids());
        assert_eq!(graph["nodes"][0]["id"], "n1");
        assert_eq!(graph["nodes"][1]["id"], "id-1");
        assert_eq!(graph["nodes"][1]["data"]["arguments"], json!({}));
        assert_eq!(graph["edges"][0]["id"], "id-3");
    }

    #[test]
    fn a_switch_whose_settings_are_left_out_keeps_the_outputs_of_its_cases() {
        let saved = json!({
            "nodes": [
                { "id": "n1", "data": { "id": "start", "nodeType": "Node", "metadataId": "manual" } },
                { "id": "n2", "data": {
                    "id": "route", "nodeType": "Node", "metadataId": "switch",
                    "arguments": { "value": "x", "cases": [
                        { "id": "low", "comparison": "<", "value": "5" }
                    ] }
                } }
            ],
            "edges": []
        });
        let read = draft(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "route", "componentId": "switch" },
                { "id": "note", "componentId": "log" }
            ],
            "connections": [
                { "from": "start", "to": "route" },
                { "from": "route", "to": "note", "fromOutput": "low" }
            ]
        }));
        assert_eq!(
            check_workflow_draft(&read),
            ["\"route\" has no output \"low\". It has: default."]
        );
        assert!(check_workflow_draft_over(&read, Some(&saved)).is_empty());
        let graph = build_graph_over(&read, Some(&saved), &mut ids());
        assert_eq!(graph["edges"][1]["sourceHandle"], "low");
        assert_eq!(
            graph["nodes"][1]["data"]["arguments"],
            saved["nodes"][1]["data"]["arguments"]
        );
    }

    #[test]
    fn a_card_in_the_way_moves_the_next_along_its_row() {
        let read = draft(json!({
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "check", "componentId": "if-else" },
                { "id": "yes", "componentId": "log" },
                { "id": "no", "componentId": "log" }
            ],
            "connections": [
                { "from": "start", "to": "check" },
                { "from": "check", "to": "yes", "fromOutput": "yes" },
                { "from": "check", "to": "no", "fromOutput": "no" }
            ]
        }));
        let graph = build_graph_from_draft(&read, &mut ids());
        let position = |index: usize| graph["nodes"][index]["position"].clone();
        assert_eq!(position(1), json!({ "x": 100, "y": 320 }));
        assert_eq!(position(2), json!({ "x": 36, "y": 540 }));
        // Under No it would start at 164, inside Yes's card: it goes past it.
        assert_eq!(position(3), json!({ "x": 332, "y": 540 }));
    }
}
