//! The Builder's own checks of a workflow graph (Node's `UI/Components/Workflow/GraphLint`):
//! each a way a run would fail, or carry on with the wrong value - a setting still to fill in,
//! JSON that does not parse, a reference to a step or a value that does not exist, a step
//! nothing leads to - found from the graph alone. What Ask AI is told of a draft and what a
//! person finds when they open the workflow are the same list.
//!
//! The messages are the Builder's, in English, as Node's server wrote them.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{Map, Value};

use super::catalog::{component, Component, ComponentType};
use super::out_ports::component_out_ports;
use super::passed_on_fields::{
    field_path_in_record, reads_field_not_passed_on, SELECT_FIELDS_NAME,
};
use super::rules::{
    argument_choice, is_argument_required, is_argument_shown, is_json5_tolerated_input_type,
    is_json_document_input_type,
};
use super::switch_cases::{
    find_shadowed_switch_cases, is_switch_case_set_up, read_switch_cases, switch_case_comparison,
    switch_case_label, SWITCH_CASES_ARGUMENT_ID, SWITCH_COMPONENT_ID,
};
use super::template_syntax::{
    check_json_syntax, looks_like_reference_path, parse_reference_path, parse_template_expressions,
    path_past_return_value, ReferenceRootType, TemplateExpressionKind,
};

/// How bad an issue is (`WorkflowLintSeverity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowLintSeverity {
    /// The workflow fails, or quietly does the wrong thing, as written.
    Error,
    /// Suspicious but survivable: a step that can never be reached.
    Warning,
}

/// What an issue is (`WorkflowLintRule`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowLintRule {
    /// A setting that has to be filled in is empty.
    MissingRequiredArgument,
    /// A JSON setting is not JSON.
    InvalidJson,
    /// A reference has spaces inside its braces.
    ReferenceHasWhitespace,
    /// A reference starts from nothing a run has.
    UnknownReferenceRoot,
    /// A reference names a step the workflow does not have.
    UnknownReferencedComponent,
    /// A reference names a value its step does not give.
    UnknownReferencedReturnValue,
    /// A step reads its own results.
    SelfReference,
    /// A step reads the results of one that runs after it.
    ForwardReference,
    /// A step reads results of one that never runs.
    ReferenceToUnreachableComponent,
    /// A step reads a field the step it reads does not pass on.
    ReferenceToFieldNotPassedOn,
    /// Two steps have the same id.
    DuplicateComponentId,
    /// A step's id has a dot in it.
    ComponentIdContainsDot,
    /// Nothing connects to a step from the trigger.
    UnreachableComponent,
    /// The workflow has no trigger.
    NoTrigger,
    /// A connection leaves from an output its step does not have.
    ConnectionFromMissingOutput,
    /// A Switch / Case's cases cannot be read.
    SwitchCasesUnreadable,
    /// A case's comparison is not one the step knows.
    SwitchCaseUnknownComparison,
    /// A case repeats an earlier one.
    SwitchCaseNeverTaken,
    /// Nothing is connected to a case.
    SwitchCaseNotConnected,
    /// A Choice setting holds none of its choices.
    UnknownChoice,
}

/// One thing the Builder says of a graph (`WorkflowLintIssue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowLintIssue {
    /// What it is.
    pub rule: WorkflowLintRule,
    /// How bad it is.
    pub severity: WorkflowLintSeverity,
    /// The canvas's id of the step's node, when it is about a step.
    pub node_id: Option<String>,
    /// The step's own id ("api-get-1"), when it is about a step.
    pub component_id: Option<String>,
    /// The setting it is about, when it is about one.
    pub argument_id: Option<String>,
    /// What the Builder says, as it says it.
    pub message: String,
}

/// A template's `{{key}}` filled with its value, each once and literally (`fillTemplate`).
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut filled = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find("{{") {
        filled.push_str(rest.get(..open).unwrap_or_default());
        let after = rest.get(open + 2..).unwrap_or_default();
        let replaced = after.find("}}").and_then(|close| {
            let key = after.get(..close).unwrap_or_default().trim();
            values
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (close, *value))
        });
        match replaced {
            Some((close, value)) => {
                filled.push_str(value);
                rest = after.get(close + 2..).unwrap_or_default();
            }
            None => {
                filled.push_str("{{");
                rest = after;
            }
        }
    }
    filled.push_str(rest);
    filled
}

/// A step of the graph, with what it is.
#[derive(Debug)]
struct LintNode<'a> {
    /// The canvas's id of its node.
    id: String,
    /// The step's own id (`data.id`).
    step_id: String,
    /// Its component's id (`data.metadataId`).
    metadata_id: String,
    /// A trigger or a step, as its node says.
    component_type: Option<ComponentType>,
    /// Its component.
    component: &'a Component,
    /// Its settings.
    arguments: Map<String, Value>,
}

/// A connection of the graph.
#[derive(Debug)]
struct LintEdge {
    source: String,
    target: String,
    source_handle: Option<String>,
}

/// The steps of a saved graph a check reads: each node with a component this server knows
/// and not one that only stands in for a trigger (`isRealNode`).
fn read_nodes(graph: &Value) -> Vec<LintNode<'static>> {
    graph
        .get("nodes")
        .and_then(Value::as_array)
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|node| {
                    let data = node.get("data")?.as_object()?;
                    if data.get("nodeType").and_then(Value::as_str) == Some("PlaceholderNode") {
                        return None;
                    }
                    let metadata_id = data.get("metadataId").and_then(Value::as_str)?;
                    Some(LintNode {
                        id: node
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        step_id: data
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        metadata_id: metadata_id.to_string(),
                        component_type: match data.get("componentType").and_then(Value::as_str) {
                            Some("Trigger") => Some(ComponentType::Trigger),
                            Some("Component") => Some(ComponentType::Component),
                            _ => None,
                        },
                        component: component(metadata_id)?,
                        arguments: data
                            .get("arguments")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn read_edges(graph: &Value) -> Vec<LintEdge> {
    graph
        .get("edges")
        .and_then(Value::as_array)
        .map(|edges| {
            edges
                .iter()
                .map(|edge| {
                    let text = |key: &str| {
                        edge.get(key)
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string()
                    };
                    LintEdge {
                        source: text("source"),
                        target: text("target"),
                        source_handle: edge
                            .get("sourceHandle")
                            .and_then(Value::as_str)
                            .filter(|handle| !handle.is_empty())
                            .map(str::to_string),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a setting holds nothing (`isEmptyArgumentValue`): no value, empty text, an empty
/// list or object - and for a JSON setting, the text of an empty one. `false` and `0` were
/// set on purpose.
pub fn is_empty_argument_value(value: Option<&Value>, input_type: Option<&str>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => {
            let trimmed = super::js_trim(text);
            if trimmed.is_empty() {
                return true;
            }
            if input_type.is_some_and(is_json_document_input_type) {
                return match serde_json::from_str::<Value>(trimmed) {
                    Ok(Value::Array(items)) => items.is_empty(),
                    Ok(Value::Object(fields)) => fields.is_empty(),
                    _ => false,
                };
            }
            false
        }
        Some(Value::Array(items)) => items.is_empty(),
        Some(Value::Object(fields)) => fields.is_empty(),
        Some(_) => false,
    }
}

/// Every text a value holds, wherever in it (`collectArgumentStrings`).
fn collect_argument_strings(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text.as_str()],
        Value::Array(items) => items.iter().flat_map(collect_argument_strings).collect(),
        Value::Object(fields) => fields.values().flat_map(collect_argument_strings).collect(),
        _ => Vec::new(),
    }
}

/// Every node reachable by following connections forward from `start` (`buildReachableSet`).
fn reachable_from<'a>(
    start: impl IntoIterator<Item = &'a str>,
    adjacency: &HashMap<&'a str, Vec<&'a str>>,
) -> HashSet<&'a str> {
    let mut reachable = HashSet::new();
    let mut queue: VecDeque<&str> = start.into_iter().collect();
    while let Some(current) = queue.pop_front() {
        if !reachable.insert(current) {
            continue;
        }
        for next in adjacency.get(current).into_iter().flatten() {
            if !reachable.contains(next) {
                queue.push_back(next);
            }
        }
    }
    reachable
}

/// What the Builder says of a saved graph (`getLintIssues`, `lintWorkflowGraph`): its steps
/// read with this server's copy of their components, a step whose component it does not know
/// left out, as the Builder leaves out a node without one.
pub fn lint_graph(graph: &Value) -> Vec<WorkflowLintIssue> {
    lint(&read_nodes(graph), &read_edges(graph))
}

fn lint(nodes: &[LintNode<'_>], edges: &[LintEdge]) -> Vec<WorkflowLintIssue> {
    let mut issues: Vec<WorkflowLintIssue> = Vec::new();

    // The runner keys its results on a step's own id, not the canvas's.
    let mut nodes_by_step_id: HashMap<&str, &LintNode<'_>> = HashMap::new();
    let mut step_id_counts: HashMap<&str, usize> = HashMap::new();
    for node in nodes {
        if node.step_id.is_empty() {
            continue;
        }
        *step_id_counts.entry(node.step_id.as_str()).or_insert(0) += 1;
        nodes_by_step_id
            .entry(node.step_id.as_str())
            .or_insert(node);
    }

    // Each step's outputs as it is set up now: a Switch / Case's change with its cases.
    let output_ids: HashMap<&str, HashSet<String>> = nodes
        .iter()
        .map(|node| {
            (
                node.id.as_str(),
                component_out_ports(node.component, &node.arguments)
                    .into_iter()
                    .map(|port| port.id)
                    .collect(),
            )
        })
        .collect();
    // A connection from an output its step does not have: the runner never follows it.
    let is_from_missing_output = |edge: &LintEdge| {
        output_ids.get(edge.source.as_str()).is_some_and(|outputs| {
            edge.source_handle
                .as_ref()
                .is_some_and(|handle| !outputs.contains(handle))
        })
    };

    let mut adjacency: HashMap<&str, Vec<&str>> = HashMap::new();
    for edge in edges {
        if is_from_missing_output(edge) {
            continue;
        }
        adjacency
            .entry(edge.source.as_str())
            .or_default()
            .push(edge.target.as_str());
    }
    let mut connected_outputs: HashMap<&str, HashSet<&str>> = HashMap::new();
    for edge in edges {
        if let Some(handle) = &edge.source_handle {
            connected_outputs
                .entry(edge.source.as_str())
                .or_default()
                .insert(handle.as_str());
        }
    }

    let triggers: Vec<&LintNode<'_>> = nodes
        .iter()
        .filter(|node| node.component_type == Some(ComponentType::Trigger))
        .collect();
    let reachable_from_trigger =
        reachable_from(triggers.iter().map(|node| node.id.as_str()), &adjacency);
    let mut descendants: HashMap<&str, HashSet<&str>> = HashMap::new();

    if !nodes.is_empty() && triggers.is_empty() {
        issues.push(WorkflowLintIssue {
            rule: WorkflowLintRule::NoTrigger,
            severity: WorkflowLintSeverity::Error,
            node_id: None,
            component_id: None,
            argument_id: None,
            message: "This workflow has no trigger, so it can never start. Add a trigger and connect it to the first step.".to_string(),
        });
    }

    for node in nodes {
        let step_id = node.step_id.as_str();
        let values = &node.arguments;
        let mut add = |rule: WorkflowLintRule,
                       severity: WorkflowLintSeverity,
                       argument_id: Option<&str>,
                       message: String| {
            issues.push(WorkflowLintIssue {
                rule,
                severity,
                node_id: Some(node.id.clone()),
                component_id: (!step_id.is_empty()).then(|| step_id.to_string()),
                argument_id: argument_id.map(str::to_string),
                message,
            });
        };

        // -- identity
        if !step_id.is_empty() && step_id_counts.get(step_id).copied().unwrap_or(0) > 1 {
            add(
                WorkflowLintRule::DuplicateComponentId,
                WorkflowLintSeverity::Error,
                None,
                fill(
                    "More than one step has the id \"{{id}}\". Ids must be unique — otherwise the steps overwrite each other's results and any reference to \"{{id}}\" is ambiguous.",
                    &[("id", step_id)],
                ),
            );
        }
        if step_id.contains('.') {
            add(
                WorkflowLintRule::ComponentIdContainsDot,
                WorkflowLintSeverity::Error,
                None,
                fill(
                    "The id \"{{id}}\" contains a dot. References are split on dots, so no other step can read this one's results. Use dashes instead.",
                    &[("id", step_id)],
                ),
            );
        }

        // -- reachability
        if node.component_type != Some(ComponentType::Trigger)
            && !triggers.is_empty()
            && !reachable_from_trigger.contains(node.id.as_str())
        {
            add(
                WorkflowLintRule::UnreachableComponent,
                WorkflowLintSeverity::Warning,
                None,
                "Nothing connects to this step from the trigger, so it will never run.".to_string(),
            );
        }

        // -- outputs
        for edge in edges {
            if edge.source != node.id || !is_from_missing_output(edge) {
                continue;
            }
            let target = nodes.iter().find(|candidate| candidate.id == edge.target);
            let step = target
                .map(|target| {
                    if target.step_id.is_empty() {
                        target.component.title.as_str()
                    } else {
                        target.step_id.as_str()
                    }
                })
                .unwrap_or(edge.target.as_str());
            add(
                WorkflowLintRule::ConnectionFromMissingOutput,
                WorkflowLintSeverity::Warning,
                None,
                fill(
                    "A connection to \"{{step}}\" leaves this step from an output it no longer has, so it never runs from here. Connect \"{{step}}\" to one of the outputs this step has.",
                    &[("step", step)],
                ),
            );
        }

        // -- arguments
        for argument in &node.component.arguments {
            let value = values.get(&argument.id);
            let name = argument.name.as_str();
            let input_type = argument.input_type.as_str();
            // A setting that is not part of the step as it is set up now is not read.
            if !is_argument_shown(argument, values) {
                continue;
            }
            if is_argument_required(argument, values)
                && is_empty_argument_value(value, Some(input_type))
            {
                add(
                    WorkflowLintRule::MissingRequiredArgument,
                    WorkflowLintSeverity::Error,
                    Some(&argument.id),
                    fill(
                        "\"{{argument}}\" is required but empty.",
                        &[("argument", name)],
                    ),
                );
                continue;
            }
            let Some(value) =
                value.filter(|value| !is_empty_argument_value(Some(value), Some(input_type)))
            else {
                continue;
            };
            let holds_reference = value
                .as_str()
                .is_some_and(|text| !parse_template_expressions(text).is_empty());
            if input_type == "Choice"
                && argument
                    .choices
                    .as_ref()
                    .is_some_and(|choices| !choices.is_empty())
                && !holds_reference
                && argument_choice(argument, Some(value)).is_none()
            {
                let stored = match value {
                    Value::String(text) => text.clone(),
                    other => crate::js::json_stringify(other),
                };
                let shown = if crate::js::utf16_len(&stored) > 60 {
                    format!("{}…", crate::js::utf16_prefix(&stored, 60))
                } else {
                    stored
                };
                add(
                    WorkflowLintRule::UnknownChoice,
                    WorkflowLintSeverity::Error,
                    Some(&argument.id),
                    fill(
                        "\"{{argument}}\" is set to \"{{value}}\", which is not one of its choices. Open the step and pick one.",
                        &[("argument", name), ("value", &shown)],
                    ),
                );
                continue;
            }
            if is_json_document_input_type(input_type) {
                if let Err(parser_message) =
                    check_json_syntax(value, is_json5_tolerated_input_type(input_type))
                {
                    add(
                        WorkflowLintRule::InvalidJson,
                        WorkflowLintSeverity::Error,
                        Some(&argument.id),
                        fill(
                            "\"{{argument}}\" is not valid JSON. {{parserMessage}}",
                            &[("argument", name), ("parserMessage", &parser_message)],
                        ),
                    );
                }
            }

            // -- references
            let graph = LintReferenceGraph {
                nodes_by_step_id: &nodes_by_step_id,
                adjacency: &adjacency,
                triggers: &triggers,
                reachable_from_trigger: &reachable_from_trigger,
            };
            lint_argument_references(
                node,
                (&argument.id, name, value),
                &graph,
                &mut descendants,
                &mut add,
            );
        }

        // -- Switch / Case, after the settings' own checks
        if node.component.id == SWITCH_COMPONENT_ID {
            lint_switch_cases(node, values, &connected_outputs, &mut add);
        }
    }
    issues
}

struct LintReferenceGraph<'a, 'b> {
    nodes_by_step_id: &'b HashMap<&'a str, &'a LintNode<'a>>,
    adjacency: &'b HashMap<&'a str, Vec<&'a str>>,
    triggers: &'b [&'a LintNode<'a>],
    reachable_from_trigger: &'b HashSet<&'a str>,
}

fn lint_argument_references<'a>(
    node: &'a LintNode<'a>,
    argument: (&str, &str, &Value),
    graph: &LintReferenceGraph<'a, '_>,
    descendants: &mut HashMap<&'a str, HashSet<&'a str>>,
    add: &mut impl FnMut(WorkflowLintRule, WorkflowLintSeverity, Option<&str>, String),
) {
    let (argument_id, name, value) = argument;
    let LintReferenceGraph {
        nodes_by_step_id,
        adjacency,
        triggers,
        reachable_from_trigger,
    } = *graph;
    for text in collect_argument_strings(value) {
        for expression in parse_template_expressions(text) {
            if expression.kind != TemplateExpressionKind::Reference
                || expression.is_inside_each_block
                || !looks_like_reference_path(&expression.inner_raw)
            {
                continue;
            }
            if expression.inner_raw != expression.inner {
                let fixed = format!("{{{{{}}}}}", expression.inner);
                add(
                    WorkflowLintRule::ReferenceHasWhitespace,
                    WorkflowLintSeverity::Warning,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" contains {{expression}}, which has extra spaces inside the braces. Write it as {{fixed}} for consistency.",
                        &[
                            ("argument", name),
                            ("expression", &expression.raw),
                            ("fixed", &fixed),
                        ],
                    ),
                );
            }
            let parsed = parse_reference_path(&expression.inner);
            if parsed.root_type == ReferenceRootType::Unknown {
                add(
                    WorkflowLintRule::UnknownReferenceRoot,
                    WorkflowLintSeverity::Error,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" refers to {{expression}}, but {{reason}}. Nothing will be substituted and the text will be sent as-is.",
                        &[
                            ("argument", name),
                            ("expression", &expression.raw),
                            ("reason", parsed.reason.as_deref().unwrap_or_default()),
                        ],
                    ),
                );
                continue;
            }
            if parsed.root_type != ReferenceRootType::ComponentReturnValue {
                continue;
            }
            let referenced_id = parsed.component_id.as_deref().unwrap_or_default();
            let Some(referenced) = nodes_by_step_id.get(referenced_id) else {
                add(
                    WorkflowLintRule::UnknownReferencedComponent,
                    WorkflowLintSeverity::Error,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" refers to a step called \"{{step}}\", but no step in this workflow has that id.",
                        &[("argument", name), ("step", referenced_id)],
                    ),
                );
                continue;
            };
            let return_value_id = parsed.return_value_id.as_deref().unwrap_or_default();
            let Some(return_value) = referenced
                .component
                .return_values
                .iter()
                .find(|value| value.id == return_value_id)
            else {
                add(
                    WorkflowLintRule::UnknownReferencedReturnValue,
                    WorkflowLintSeverity::Error,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" reads \"{{value}}\" from step \"{{step}}\", but that step does not return anything by that name.",
                        &[
                            ("argument", name),
                            ("value", return_value_id),
                            ("step", referenced_id),
                        ],
                    ),
                );
                continue;
            };
            if referenced.id == node.id {
                add(
                    WorkflowLintRule::SelfReference,
                    WorkflowLintSeverity::Error,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" refers to this step's own results, which do not exist yet while its settings are being read.",
                        &[("argument", name)],
                    ),
                );
                continue;
            }
            let after_this = descendants.entry(node.id.as_str()).or_insert_with(|| {
                reachable_from(
                    adjacency
                        .get(node.id.as_str())
                        .into_iter()
                        .flatten()
                        .copied(),
                    adjacency,
                )
            });
            if after_this.contains(referenced.id.as_str()) {
                add(
                    WorkflowLintRule::ForwardReference,
                    WorkflowLintSeverity::Error,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" reads results from \"{{step}}\", but that step runs after this one, so it has no results yet.",
                        &[("argument", name), ("step", referenced_id)],
                    ),
                );
                continue;
            }
            let path_past_value = path_past_return_value(&expression.inner);
            if reads_field_not_passed_on(
                &referenced.metadata_id,
                referenced.component,
                &referenced.arguments,
                Some(return_value),
                &path_past_value,
            ) {
                let field =
                    field_path_in_record(Some(return_value), &path_past_value).unwrap_or_default();
                add(
                    WorkflowLintRule::ReferenceToFieldNotPassedOn,
                    WorkflowLintSeverity::Warning,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" reads {{field}} from \"{{step}}\", but that step does not pass it on, so it is empty here. Add it to the {{setting}} of that step.",
                        &[
                            ("argument", name),
                            ("field", &field),
                            ("step", referenced_id),
                            ("setting", SELECT_FIELDS_NAME),
                        ],
                    ),
                );
            }
            if !triggers.is_empty() && !reachable_from_trigger.contains(referenced.id.as_str()) {
                add(
                    WorkflowLintRule::ReferenceToUnreachableComponent,
                    WorkflowLintSeverity::Warning,
                    Some(argument_id),
                    fill(
                        "\"{{argument}}\" reads results from \"{{step}}\", which is not connected to the trigger and so never runs.",
                        &[("argument", name), ("step", referenced_id)],
                    ),
                );
            }
        }
    }
}

fn lint_switch_cases(
    node: &LintNode<'_>,
    values: &Map<String, Value>,
    connected_outputs: &HashMap<&str, HashSet<&str>>,
    add: &mut impl FnMut(WorkflowLintRule, WorkflowLintSeverity, Option<&str>, String),
) {
    let cases = read_switch_cases(values);
    if cases.is_none() {
        add(
            WorkflowLintRule::SwitchCasesUnreadable,
            WorkflowLintSeverity::Error,
            Some(SWITCH_CASES_ARGUMENT_ID),
            "This step's cases could not be read, so every run stops here. Open the step and add its cases again.".to_string(),
        );
    }
    let cases = cases.unwrap_or_default();
    let connected = connected_outputs.get(node.id.as_str());
    let repeated: HashMap<usize, usize> = find_shadowed_switch_cases(&cases).into_iter().collect();
    for (index, switch_case) in cases.iter().enumerate() {
        let number = (index + 1).to_string();
        if switch_case_comparison(switch_case).is_none() {
            add(
                WorkflowLintRule::SwitchCaseUnknownComparison,
                WorkflowLintSeverity::Error,
                Some(SWITCH_CASES_ARGUMENT_ID),
                fill(
                    "Case {{number}} has a comparison this step does not know, so every run stops here. Choose one, such as is equal to.",
                    &[("number", &number)],
                ),
            );
            continue;
        }
        if !is_switch_case_set_up(switch_case) {
            add(
                WorkflowLintRule::MissingRequiredArgument,
                WorkflowLintSeverity::Error,
                Some(SWITCH_CASES_ARGUMENT_ID),
                fill(
                    "Case {{number}} needs a value to compare with.",
                    &[("number", &number)],
                ),
            );
            continue;
        }
        if let Some(same_as) = repeated.get(&index) {
            let earlier = (same_as + 1).to_string();
            add(
                WorkflowLintRule::SwitchCaseNeverTaken,
                WorkflowLintSeverity::Warning,
                Some(SWITCH_CASES_ARGUMENT_ID),
                fill(
                    "Case {{number}} asks the same as case {{earlier}}, which is checked first, so case {{number}} is never taken. Change it or remove it.",
                    &[("number", &number), ("earlier", &earlier)],
                ),
            );
            continue;
        }
        if !connected.is_some_and(|connected| connected.contains(switch_case.id.as_str())) {
            let label = switch_case_label(switch_case, index);
            add(
                WorkflowLintRule::SwitchCaseNotConnected,
                WorkflowLintSeverity::Warning,
                Some(SWITCH_CASES_ARGUMENT_ID),
                fill(
                    "Nothing is connected to case {{number}}, \"{{case}}\", so a run that matches it stops at this step.",
                    &[("number", &number), ("case", &label)],
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node(id: &str, step: &str, metadata_id: &str, kind: &str, arguments: Value) -> Value {
        json!({
            "id": id,
            "type": "node",
            "position": { "x": 0, "y": 0 },
            "data": {
                "id": step,
                "nodeType": "Node",
                "componentType": kind,
                "metadataId": metadata_id,
                "internalId": format!("internal-{id}"),
                "error": "",
                "arguments": arguments,
                "returnValues": {},
            }
        })
    }

    fn edge(source: &str, target: &str, handle: &str) -> Value {
        json!({ "id": format!("{source}-{target}"), "source": source, "target": target, "sourceHandle": handle, "targetHandle": "in" })
    }

    fn rules(issues: &[WorkflowLintIssue]) -> Vec<(WorkflowLintRule, Option<&str>)> {
        issues
            .iter()
            .map(|issue| (issue.rule, issue.component_id.as_deref()))
            .collect()
    }

    #[test]
    fn a_template_is_filled_once_and_literally() {
        assert_eq!(
            fill("\"{{a}}\" and {{ b }} {{c}}", &[("a", "{{b}}"), ("b", "2")]),
            "\"{{b}}\" and 2 {{c}}"
        );
    }

    #[test]
    fn a_graph_without_a_trigger_and_an_empty_setting_are_said() {
        let graph = json!({
            "nodes": [node("n1", "log-1", "log", "Component", json!({}))],
            "edges": []
        });
        let issues = lint_graph(&graph);
        assert_eq!(issues[0].rule, WorkflowLintRule::NoTrigger);
        assert!(issues.iter().any(
            |issue| issue.rule == WorkflowLintRule::MissingRequiredArgument
                && issue.message.ends_with("is required but empty.")
        ));
    }

    #[test]
    fn references_are_checked_against_the_graph() {
        let graph = json!({
            "nodes": [
                node("n1", "manual", "manual", "Trigger", json!({})),
                node("n2", "find", "incident-find-one", "Component", json!({
                    "query": "{\"_id\": \"x\"}",
                    "select": "{\"title\": true}"
                })),
                node("n3", "log-1", "log", "Component", json!({
                    "value": "{{local.components.find.returnValues.model.description}} {{local.components.nope.returnValues.x}} {{ local.components.find.returnValues.model.title }} {{local.components.find.returnValues.nothing}} {{local.components.log-2.returnValues.x}}"
                })),
                node("n4", "log-2", "log", "Component", json!({ "value": "{{local.components.log-2.returnValues.x}} {{locals.x}}" })),
            ],
            "edges": [edge("n1", "n2", "success"), edge("n2", "n3", "success"), edge("n2", "n2", "nope")]
        });
        let issues = lint_graph(&graph);
        let found = rules(&issues);
        assert!(
            found.contains(&(WorkflowLintRule::ReferenceToFieldNotPassedOn, Some("log-1"))),
            "{found:?}"
        );
        assert!(found.contains(&(WorkflowLintRule::UnknownReferencedComponent, Some("log-1"))));
        assert!(found.contains(&(WorkflowLintRule::ReferenceHasWhitespace, Some("log-1"))));
        assert!(found.contains(&(
            WorkflowLintRule::UnknownReferencedReturnValue,
            Some("log-1")
        )));
        assert!(found.contains(&(WorkflowLintRule::UnreachableComponent, Some("log-2"))));
        assert!(found.contains(&(WorkflowLintRule::UnknownReferenceRoot, Some("log-2"))));
        assert!(found.contains(&(WorkflowLintRule::ConnectionFromMissingOutput, Some("find"))));
        let not_passed_on = issues
            .iter()
            .find(|issue| issue.rule == WorkflowLintRule::ReferenceToFieldNotPassedOn)
            .map(|issue| issue.message.as_str());
        assert_eq!(
            not_passed_on,
            Some("\"Value\" reads description from \"find\", but that step does not pass it on, so it is empty here. Add it to the Fields to pass on of that step.")
        );
    }

    #[test]
    fn a_switch_says_what_is_wrong_with_its_cases() {
        let graph = json!({
            "nodes": [
                node("n1", "manual", "manual", "Trigger", json!({})),
                node("n2", "switch-1", "switch", "Component", json!({
                    "value": "{{local.variables.kind}}",
                    "cases": [
                        { "id": "case-1", "comparison": "==", "value": "A" },
                        { "id": "case-2", "comparison": "==", "value": "A" },
                        { "id": "case-3", "comparison": "~", "value": "B" },
                        { "id": "case-4", "comparison": "==", "value": "" },
                        { "id": "case-5", "comparison": "==", "value": "C" }
                    ]
                })),
                node("n3", "log-1", "log", "Component", json!({ "value": "x" })),
            ],
            "edges": [edge("n1", "n2", "success"), edge("n2", "n3", "case-1")]
        });
        let issues = lint_graph(&graph);
        let found = rules(&issues);
        assert_eq!(
            found
                .iter()
                .filter(|(_, step)| *step == Some("switch-1"))
                .map(|(rule, _)| *rule)
                .collect::<Vec<_>>(),
            [
                WorkflowLintRule::SwitchCaseNeverTaken,
                WorkflowLintRule::SwitchCaseUnknownComparison,
                WorkflowLintRule::MissingRequiredArgument,
                WorkflowLintRule::SwitchCaseNotConnected,
            ]
        );
        let unreadable = json!({
            "nodes": [
                node("n1", "manual", "manual", "Trigger", json!({})),
                node("n2", "switch-1", "switch", "Component", json!({ "value": "x", "cases": "{\"not\": \"a list\"}" })),
            ],
            "edges": [edge("n1", "n2", "success")]
        });
        assert!(rules(&lint_graph(&unreadable))
            .contains(&(WorkflowLintRule::SwitchCasesUnreadable, Some("switch-1"))));
    }

    /// A draft built and checked here as Node's `buildGraphFromDraft` and `lintWorkflowGraph`
    /// built and checked it: the same places, connections and issues, in the same order.
    #[test]
    fn a_draft_is_built_and_checked_as_node_did() {
        let args = json!({
            "steps": [
                { "id": "hook", "componentId": "webhook" },
                { "id": "sw", "componentId": "switch", "arguments": {
                    "value": "{{local.components.hook.returnValues.request-body.kind}}",
                    "cases": [
                        { "id": "case-1", "comparison": "==", "value": "Critical Incident" },
                        { "comparison": "contains", "value": "timeout" },
                        { "id": "case-3", "comparison": "is empty" }
                    ]
                } },
                { "id": "a", "componentId": "slack-send-message-to-channel", "arguments": {
                    "text": "Critical: {{local.components.hook.returnValues.request-body.title}}"
                } },
                { "id": "b", "componentId": "send-email", "arguments": {
                    "to": "ops@example.com",
                    "subject": "{{ local.components.hook.returnValues.request-body.title }}"
                } },
                { "id": "c", "componentId": "log", "arguments": {
                    "value": "{{local.components.later.returnValues.x}} {{local.components.a.returnValues.error}}"
                } },
                { "id": "later", "componentId": "incident-create-one", "arguments": { "json": { "title": "x" } } }
            ],
            "connections": [
                { "from": "hook", "to": "sw" },
                { "from": "sw", "to": "a", "fromOutput": "case-1" },
                { "from": "sw", "to": "b", "fromOutput": "case-2" },
                { "from": "sw", "to": "c", "fromOutput": "default" },
                { "from": "c", "to": "later" },
                { "from": "a", "to": "c", "fromOutput": "error" }
            ]
        });
        let draft = crate::builder::read_workflow_draft(args.as_object().unwrap_or(&Map::new()));
        assert!(crate::builder::check_workflow_draft(&draft).is_empty());
        let mut next = 0;
        let graph = crate::builder::build_graph_from_draft(&draft, &mut || {
            next += 1;
            format!("id-{next}")
        });
        let places: Vec<(Value, Value)> = graph["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|node| (node["data"]["id"].clone(), node["position"].clone()))
            .collect();
        assert_eq!(
            places,
            [
                (json!("hook"), json!({ "x": 100, "y": 100 })),
                (json!("sw"), json!({ "x": 100, "y": 320 })),
                (json!("a"), json!({ "x": 100, "y": 540 })),
                (json!("b"), json!({ "x": 396, "y": 540 })),
                (json!("c"), json!({ "x": 692, "y": 540 })),
                (json!("later"), json!({ "x": 692, "y": 760 })),
            ]
        );
        let handles: Vec<Value> = graph["edges"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|edge| {
                json!([
                    edge["id"],
                    edge["source"],
                    edge["target"],
                    edge["sourceHandle"]
                ])
            })
            .collect();
        assert_eq!(
            handles,
            [
                json!(["id-13", "id-1", "id-3", "out"]),
                json!(["id-14", "id-3", "id-5", "case-1"]),
                json!(["id-15", "id-3", "id-7", "case-2"]),
                json!(["id-16", "id-3", "id-9", "default"]),
                json!(["id-17", "id-9", "id-11", "out"]),
                json!(["id-18", "id-5", "id-9", "error"]),
            ]
        );
        assert_eq!(
            graph["nodes"][5]["data"]["arguments"]["json"],
            json!("{\"title\":\"x\"}")
        );
        let issues: Vec<(String, Option<String>, Option<String>, String)> = lint_graph(&graph)
            .into_iter()
            .map(|issue| {
                (
                    format!("{:?}", issue.rule),
                    issue.component_id,
                    issue.argument_id,
                    issue.message,
                )
            })
            .collect();
        let expected = |rule: &str, step: &str, argument: &str, message: &str| {
            (
                rule.to_string(),
                Some(step.to_string()),
                Some(argument.to_string()),
                message.to_string(),
            )
        };
        assert_eq!(
            issues,
            [
                expected("SwitchCaseNotConnected", "sw", "cases", "Nothing is connected to case 3, \"is empty\", so a run that matches it stops at this step."),
                expected("MissingRequiredArgument", "a", "webhook-url", "\"Slack Incoming Webhook URL\" is required but empty."),
                expected("MissingRequiredArgument", "b", "from", "\"From Email\" is required but empty."),
                expected("ReferenceHasWhitespace", "b", "subject", "\"Subject\" contains {{ local.components.hook.returnValues.request-body.title }}, which has extra spaces inside the braces. Write it as {{local.components.hook.returnValues.request-body.title}} for consistency."),
                expected("MissingRequiredArgument", "b", "smtp-host", "\"SMTP HOST\" is required but empty."),
                expected("MissingRequiredArgument", "b", "smtp-port", "\"SMTP Port\" is required but empty."),
                expected("UnknownReferencedReturnValue", "c", "value", "\"Value\" reads \"x\" from step \"later\", but that step does not return anything by that name."),
            ]
        );
    }

    #[test]
    fn an_empty_json_setting_is_empty_and_a_broken_one_is_said() {
        assert!(is_empty_argument_value(
            Some(&json!("{}")),
            Some("Database Query")
        ));
        assert!(is_empty_argument_value(Some(&json!(" [ ] ")), Some("JSON")));
        assert!(!is_empty_argument_value(Some(&json!("{}")), Some("Text")));
        assert!(!is_empty_argument_value(
            Some(&json!("{broken")),
            Some("JSON")
        ));
        assert!(!is_empty_argument_value(Some(&json!(false)), None));
        assert!(!is_empty_argument_value(Some(&json!(0)), None));
        assert!(is_empty_argument_value(Some(&json!({})), None));
        let graph = json!({
            "nodes": [
                node("n1", "manual", "manual", "Trigger", json!({})),
                node("n2", "find", "incident-find-one", "Component", json!({ "query": "{\"_id\": }", "select": "{\"title\": true}" })),
            ],
            "edges": [edge("n1", "n2", "success")]
        });
        let issues = lint_graph(&graph);
        assert!(issues
            .iter()
            .any(|issue| issue.rule == WorkflowLintRule::InvalidJson
                && issue.message.starts_with("\"Query\" is not valid JSON. ")));
    }

    #[test]
    fn lint_reports_identity_reachability_missing_outputs_choices_and_reference_errors() {
        // No trigger at all.
        let no_trigger = json!({
            "nodes": [node("n1", "step-a", "log", "Component", json!({ "value": "hi" }))],
            "edges": []
        });
        assert!(lint_graph(&no_trigger)
            .iter()
            .any(|i| i.rule == WorkflowLintRule::NoTrigger));

        let long_choice = "x".repeat(70);
        let graph = json!({
            "nodes": [
                node("t1", "start", "manual", "Trigger", json!({})),
                node("n_dup1", "dup", "log", "Component", json!({ "value": "first" })),
                node("n_dup2", "dup", "log", "Component", json!({ "value": "second" })),
                node("n_dot", "bad.id", "log", "Component", json!({ "value": "dotted" })),
                node("n_self", "self-step", "incident-find-one", "Component", json!({
                    "query": "{\"_id\": \"{{local.components.self-step.returnValues.model}} {{local.components.later.returnValues.model}} {{local.components.missing-step.returnValues.x}} {{badroot.foo}} {{local.components.orphan.returnValues.model}}\"}",
                    "select": "{\"_id\": true}"
                })),
                node("n_later", "later", "incident-find-one", "Component", json!({
                    "query": "{\"_id\": \"1\"}",
                    "select": "{\"_id\": true}"
                })),
                node("n_read_unselected", "reader", "log", "Component", json!({
                    "value": "{{local.components.later.returnValues.model.title}}"
                })),
                node("n_orphan", "orphan", "incident-find-one", "Component", json!({
                    "query": "{\"_id\": \"1\"}",
                    "select": "{\"_id\": true}"
                })),
                node("n_choice", "sw", "switch", "Component", json!({
                    "value": "a",
                    "cases": [{ "id": "case-1", "comparison": "==", "value": "a" }]
                })),
                node("n_choice_bad", "approval-step", "request-approval", "Component", json!({
                    "title": "Approve deploy",
                    "risk-level": long_choice
                })),
            ],
            "edges": [
                edge("t1", "n_dup1", "success"),
                edge("n_dup1", "n_dup2", "out"),
                edge("n_dup2", "n_dot", "out"),
                edge("n_dot", "n_self", "out"),
                edge("n_self", "n_later", "success"),
                edge("n_later", "n_read_unselected", "success"),
                edge("n_read_unselected", "n_choice", "out"),
                edge("n_choice", "n_choice_bad", "case-gone"),
            ]
        });

        let issues = lint_graph(&graph);
        let has = |rule: WorkflowLintRule| issues.iter().any(|i| i.rule == rule);
        assert!(has(WorkflowLintRule::DuplicateComponentId), "{issues:?}");
        assert!(has(WorkflowLintRule::ComponentIdContainsDot), "{issues:?}");
        assert!(has(WorkflowLintRule::UnreachableComponent), "{issues:?}");
        assert!(
            has(WorkflowLintRule::ConnectionFromMissingOutput),
            "{issues:?}"
        );
        assert!(has(WorkflowLintRule::UnknownChoice), "{issues:?}");
        assert!(has(WorkflowLintRule::UnknownReferenceRoot), "{issues:?}");
        assert!(
            has(WorkflowLintRule::UnknownReferencedComponent),
            "{issues:?}"
        );
        assert!(has(WorkflowLintRule::SelfReference), "{issues:?}");
        assert!(has(WorkflowLintRule::ForwardReference), "{issues:?}");
        assert!(
            has(WorkflowLintRule::ReferenceToFieldNotPassedOn),
            "{issues:?}"
        );
        assert!(
            has(WorkflowLintRule::ReferenceToUnreachableComponent),
            "{issues:?}"
        );
    }
}
