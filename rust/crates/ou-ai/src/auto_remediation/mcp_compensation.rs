//! How a fix of changes through MCP servers is undone, as its plan says (the MCP parts of Node's
//! `Types/AutoRemediation/CompensatingAction.ts`): each change that succeeded is undone by the
//! undo tool its server's tool names (`compensatingAction`), in the reverse order of the
//! changes, with arguments bound from what the change was sent (`input.<path>`) and what it
//! answered (`result.<path>`), or written as they are.
//!
//! Nothing here sends anything. A binding that cannot be resolved - a path that names a
//! forbidden property, a required value that is not there - becomes a failed step, never an undo
//! sent with arguments missing; a change that failed, never ran, only read, or has no undo is
//! skipped, saying why.

use serde_json::{json, Map, Value};

use crate::external_mcp_tools::is_external_mcp_tool_fingerprint;

/// Properties no path may name: what would reach an object's prototype in JavaScript
/// (`FORBIDDEN_PATH_SEGMENTS`).
const FORBIDDEN_PATH_SEGMENTS: [&str; 7] = [
    "__proto__",
    "constructor",
    "prototype",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];
/// The most segments a path has after its root (`MAX_BINDING_PATH_SEGMENTS`).
pub const MAX_BINDING_PATH_SEGMENTS: usize = 12;
/// The longest a segment, or an argument's name, may be (`MAX_BINDING_SEGMENT_CHARS`).
pub const MAX_BINDING_SEGMENT_CHARS: usize = 128;
/// The most arguments a binding maps (`MAX_COMPENSATING_PARAM_MAPPINGS`).
pub const MAX_COMPENSATING_PARAM_MAPPINGS: usize = 50;
/// The most bindings a plan keeps (`MAX_COMPENSATING_BINDINGS_PER_PLAN`).
pub const MAX_COMPENSATING_BINDINGS_PER_PLAN: usize = 50;
/// The most steps an undo has (`MAX_COMPENSATING_ROLLBACK_STEPS`).
pub const MAX_COMPENSATING_ROLLBACK_STEPS: usize = 20;
/// The most of an undo's answer kept (`MAX_COMPENSATING_RESULT_CHARS`).
pub const MAX_COMPENSATING_RESULT_CHARS: usize = 6_000;
/// The most of an undo's error kept (`MAX_COMPENSATING_ERROR_CHARS`).
pub const MAX_COMPENSATING_ERROR_CHARS: usize = 2_000;
/// How deep a value of a change's arguments is read (`MAX_COMPENSATING_INPUT_DEPTH`).
pub const MAX_COMPENSATING_INPUT_DEPTH: usize = 16;
/// How many of its top keys are read (`MAX_COMPENSATING_INPUT_KEYS`).
pub const MAX_COMPENSATING_INPUT_KEYS: usize = 100;
/// How large the arguments may be, as JSON (`MAX_COMPENSATING_INPUT_BYTES`).
pub const MAX_COMPENSATING_INPUT_BYTES: usize = 32 * 1024;
/// The highest array index a path reads (`MAX_ARRAY_INDEX_IN_PATH`).
pub const MAX_ARRAY_INDEX_IN_PATH: usize = 1_000;

stored_names! {
    /// How undoing a fix came out (`CompensatingRollbackOutcome`).
    pub enum RollbackOutcome {
        /// Every undo succeeded.
        Succeeded = "Succeeded",
        /// Some did.
        PartialFailure = "PartialFailure",
        /// None did.
        Failed = "Failed",
        /// There was nothing to undo with.
        NoRollbackConfigured = "NoRollbackConfigured",
        /// It was undone, or is being undone, already.
        AlreadyAttempted = "AlreadyAttempted",
    }
}

stored_names! {
    /// How undoing a fix stands (`CompensatingRollbackStatus`).
    pub enum RollbackStatus {
        /// Not yet.
        NotAttempted = "NotAttempted",
        /// It is being undone.
        Running = "Running",
        /// Every undo succeeded.
        Succeeded = "Succeeded",
        /// Some did.
        PartialFailure = "PartialFailure",
        /// None did.
        Failed = "Failed",
    }
}

stored_names! {
    /// How one undo stands (`McpCompensatingRollbackStepStatus`).
    pub enum StepStatus {
        /// Waiting to be sent.
        Pending = "Pending",
        /// Sent, and not answered yet.
        Running = "Running",
        /// The server did it.
        Succeeded = "Succeeded",
        /// It failed, or was refused before it was sent.
        Failed = "Failed",
        /// Never sent.
        Skipped = "Skipped",
    }
}

/// Whether `segment` is a property no path may name (`isForbiddenPathSegment`).
pub fn is_forbidden_path_segment(segment: &str) -> bool {
    FORBIDDEN_PATH_SEGMENTS.contains(&segment)
}

/// `value` trimmed and held to `max_chars` UTF-16 units with an ellipsis; none when it is no
/// text or blank (`readBoundedString`).
fn bounded_text(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let trimmed = crate::code_task::present::js_trim(value?.as_str()?);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.encode_utf16().count() <= max_chars {
        return Some(trimmed.to_string());
    }
    Some(format!(
        "{}…",
        crate::ask_ai::page_context::utf16_prefix(trimmed, max_chars.saturating_sub(1))
    ))
}

/// A copy of a JSON value without the properties no path may name, `max_depth` deep at most
/// (`sanitizeJsonValue`). Deeper parts are left out.
fn sanitized(value: &Value, depth: usize, max_depth: usize) -> Option<Value> {
    if depth > max_depth {
        return None;
    }
    Some(match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .filter_map(|item| sanitized(item, depth + 1, max_depth))
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .iter()
                .filter(|(key, _)| !is_forbidden_path_segment(key))
                .filter_map(|(key, item)| {
                    Some((key.clone(), sanitized(item, depth + 1, max_depth)?))
                })
                .collect(),
        ),
        other => other.clone(),
    })
}

/// A plain JSON object, sanitized and held to its bounds (`sanitizePlainJsonObject`); none for
/// anything else, or one too large.
pub fn sanitize_plain_object(
    value: &Value,
    max_depth: usize,
    max_top_level_keys: usize,
    max_bytes: usize,
) -> Option<Map<String, Value>> {
    let object = value.as_object()?;
    let mut kept = Map::new();
    for (key, item) in object {
        if kept.len() >= max_top_level_keys {
            break;
        }
        if is_forbidden_path_segment(key) {
            continue;
        }
        if let Some(item) = sanitized(item, 1, max_depth) {
            kept.insert(key.clone(), item);
        }
    }
    let size = serde_json::to_string(&kept).ok()?.encode_utf16().count();
    (size <= max_bytes).then_some(kept)
}

/// A change's arguments as a binding reads them.
fn sanitize_input(value: &Value) -> Map<String, Value> {
    sanitize_plain_object(
        value,
        MAX_COMPENSATING_INPUT_DEPTH,
        MAX_COMPENSATING_INPUT_KEYS,
        MAX_COMPENSATING_INPUT_BYTES,
    )
    .unwrap_or_default()
}

/// What a change answered, as a JSON object a `result.<path>` reads (`parseMcpCallResultPayload`):
/// none when it answered no object.
pub fn parse_result_payload(result_text: Option<&str>) -> Option<Map<String, Value>> {
    let trimmed = crate::code_task::present::js_trim(result_text?);
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    sanitize_plain_object(&parsed, MAX_BINDING_PATH_SEGMENTS + 2, 200, 64 * 1024)
}

/// What a path reads (`SafeDotPathResolutionResult`): a value, nothing there, or a path that may
/// not be read at all.
pub type Resolved = Result<Option<Value>, String>;

/// The value `path` - `input.<a.b>` or `result.<a.b>` - names (`resolveSafeDotPath`): only those
/// two roots, no forbidden property, bounded in depth and in array indices, and only a property
/// of the object's own.
pub fn resolve_path(
    path: &str,
    input: &Map<String, Value>,
    result: Option<&Map<String, Value>>,
) -> Resolved {
    let raw = path.trim();
    if raw.is_empty() {
        return Err("Binding path must not be empty.".to_string());
    }
    let segments: Vec<&str> = raw.split('.').collect();
    if segments.len() < 2 {
        return Err(format!(
            "Binding path \"{raw}\" must reference input.<field> or result.<field>."
        ));
    }
    if segments.len() - 1 > MAX_BINDING_PATH_SEGMENTS {
        return Err(format!(
            "Binding path \"{raw}\" exceeds maximum depth of {MAX_BINDING_PATH_SEGMENTS}."
        ));
    }
    let root = segments[0];
    if root != "input" && root != "result" {
        return Err(format!(
            "Binding path \"{raw}\" must start with \"input.\" or \"result.\"."
        ));
    }
    let fields = &segments[1..];
    for segment in fields {
        if segment.is_empty() || segment.encode_utf16().count() > MAX_BINDING_SEGMENT_CHARS {
            return Err(format!(
                "Binding path \"{raw}\" contains an empty or overly long segment."
            ));
        }
        if is_forbidden_path_segment(segment) {
            return Err(format!(
                "Binding path \"{raw}\" contains forbidden segment \"{segment}\"."
            ));
        }
    }
    let start = if root == "input" {
        input
    } else {
        match result {
            Some(result) => result,
            None => return Ok(None),
        }
    };
    let mut current: &Value = &Value::Null;
    let mut object: Option<&Map<String, Value>> = Some(start);
    for segment in fields {
        let next = match (object, current) {
            (Some(map), _) => map.get(*segment),
            (None, Value::Array(items)) => {
                let is_index = segment == &"0"
                    || (!segment.starts_with('0') && segment.bytes().all(|b| b.is_ascii_digit()));
                let index = segment.parse::<usize>().ok().filter(|_| is_index);
                match index {
                    Some(index) if index <= MAX_ARRAY_INDEX_IN_PATH => items.get(index),
                    _ => None,
                }
            }
            (None, _) => None,
        };
        let Some(next) = next else {
            return Ok(None);
        };
        current = next;
        object = current.as_object();
    }
    Ok(sanitized(current, 0, MAX_COMPENSATING_INPUT_DEPTH))
}

/// What a binding's expression reads (`resolveExpression`): a path, a template of
/// `{{input.<path>}}` placeholders - a single one keeps the value's own type, several are written
/// into the text and must each be a plain value - or nothing it may read.
fn resolve_expression(
    expression: &str,
    input: &Map<String, Value>,
    result: Option<&Map<String, Value>>,
) -> Resolved {
    let trimmed = expression.trim();
    if trimmed.is_empty() {
        return Err("Binding expression must not be empty.".to_string());
    }
    if trimmed.contains("{{") && trimmed.contains("}}") {
        let placeholders = template_placeholders(trimmed);
        if placeholders.is_empty() {
            return Err(format!("Malformed template expression \"{trimmed}\"."));
        }
        if let [(start, end, inner)] = placeholders[..] {
            if start == 0 && end == trimmed.len() {
                return resolve_path(inner, input, result);
            }
        }
        let mut rendered = String::new();
        let mut cursor = 0;
        for (start, end, inner) in placeholders {
            rendered.push_str(&trimmed[cursor..start]);
            let Some(value) = resolve_path(inner, input, result)? else {
                return Ok(None);
            };
            match value {
                Value::String(text) => rendered.push_str(&text),
                Value::Number(number) => rendered.push_str(&number.to_string()),
                Value::Bool(flag) => rendered.push_str(if flag { "true" } else { "false" }),
                _ => {
                    return Err(format!("Template placeholder \"{inner}\" resolved to a non-scalar value and cannot be interpolated into a string."));
                }
            }
            cursor = end;
        }
        rendered.push_str(&trimmed[cursor..]);
        return Ok(Some(Value::String(rendered)));
    }
    if trimmed.starts_with("input.") || trimmed.starts_with("result.") {
        return resolve_path(trimmed, input, result);
    }
    Err(format!("Unsupported binding expression \"{trimmed}\": must reference input.<field>, result.<field>, or {{{{input.<field>}}}}/{{{{result.<field>}}}}."))
}

/// The `{{ <path> }}` placeholders of a template, each with where it starts and ends and the path
/// it names (`TEMPLATE_PLACEHOLDER_PATTERN`, `/\{\{\s*([^{}]+?)\s*\}\}/g`).
fn template_placeholders(text: &str) -> Vec<(usize, usize, &str)> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(open) = text[from..].find("{{").map(|at| at + from) {
        let inner_start = open + 2;
        // The inner part holds no brace; it ends at the first "}}".
        match text[inner_start..].find(|ch| ch == '{' || ch == '}') {
            Some(stop) if text[inner_start + stop..].starts_with("}}") => {
                let inner = text[inner_start..inner_start + stop].trim();
                if inner.is_empty() {
                    from = open + 1;
                    continue;
                }
                let end = inner_start + stop + 2;
                found.push((open, end, inner));
                from = end;
            }
            _ => from = open + 1,
        }
    }
    found
}

/// How one argument of an undo is bound (`McpCompensatingParamBindingValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum ParamMapping {
    /// An expression: a path or a template.
    Expression(String),
    /// A mapping: from an expression, or a literal, with a default.
    Mapping {
        /// The expression it reads.
        from: Option<String>,
        /// The value it is, as written.
        literal: Option<Value>,
        /// What it is when `from` reads nothing.
        default_value: Option<Value>,
        /// Whether an undo without it is refused; on unless turned off.
        required: Option<bool>,
    },
}

/// An undo tool for a write tool (`McpCompensatingToolBinding`).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolBinding {
    /// The tool whose changes it undoes.
    pub write_tool_name: String,
    /// The tool that undoes them.
    pub undo_tool_name: String,
    /// Each of its arguments, and where it is read from.
    pub parameter_mappings: Vec<(String, ParamMapping)>,
    /// The undo tool's definition, as it was when the binding was set (`undoToolFingerprint`).
    pub undo_tool_fingerprint: Option<String>,
    /// What it does.
    pub description: Option<String>,
}

/// One mapping as stored (`parseParamMappingValue`).
fn parse_mapping(value: &Value) -> Option<ParamMapping> {
    if let Some(text) = value.as_str() {
        let trimmed = crate::code_task::present::js_trim(text);
        if trimmed.is_empty() || trimmed.encode_utf16().count() > 512 {
            return None;
        }
        return Some(ParamMapping::Expression(trimmed.to_string()));
    }
    let object = value.as_object()?;
    let from = bounded_text(object.get("from"), 512);
    let literal = object
        .get("literal")
        .and_then(|literal| sanitized(literal, 0, MAX_COMPENSATING_INPUT_DEPTH));
    if from.is_none() && literal.is_none() {
        return None;
    }
    Some(ParamMapping::Mapping {
        from,
        literal,
        default_value: object
            .get("defaultValue")
            .and_then(|default| sanitized(default, 0, MAX_COMPENSATING_INPUT_DEPTH)),
        required: object.get("required").and_then(Value::as_bool),
    })
}

impl ToolBinding {
    /// A binding as stored (`parseMcpCompensatingToolBinding`): none without both tools, or with
    /// a mapping of a forbidden or malformed argument.
    pub fn parse(value: &Value, default_write_tool_name: Option<&str>) -> Option<Self> {
        let object = value.as_object()?;
        let write_tool_name = bounded_text(object.get("writeToolName"), 128).or_else(|| {
            bounded_text(
                default_write_tool_name.map(|name| json!(name)).as_ref(),
                128,
            )
        })?;
        let undo_tool_name = bounded_text(object.get("undoToolName"), 128)?;
        let mut parameter_mappings = Vec::new();
        match object.get("parameterMappings") {
            None => {}
            Some(Value::Object(mappings)) => {
                for (key, raw) in mappings.iter().take(MAX_COMPENSATING_PARAM_MAPPINGS) {
                    if key.is_empty()
                        || key.encode_utf16().count() > MAX_BINDING_SEGMENT_CHARS
                        || is_forbidden_path_segment(key)
                    {
                        return None;
                    }
                    parameter_mappings.push((key.clone(), parse_mapping(raw)?));
                }
            }
            Some(_) => return None,
        }
        Some(Self {
            write_tool_name,
            undo_tool_name,
            parameter_mappings,
            undo_tool_fingerprint: object
                .get("undoToolFingerprint")
                .and_then(Value::as_str)
                .filter(|fingerprint| is_external_mcp_tool_fingerprint(fingerprint))
                .map(str::to_string),
            description: bounded_text(object.get("description"), 400),
        })
    }

    /// The arguments of its undo of a change sent `input`, which answered `result_text`
    /// (`resolveMcpCompensatingArguments`), or why there are none to send.
    pub fn resolve_arguments(
        &self,
        input: &Value,
        result_text: Option<&str>,
    ) -> Result<Map<String, Value>, String> {
        let input = sanitize_input(input);
        let result = parse_result_payload(result_text);
        let undo = &self.undo_tool_name;
        if self.parameter_mappings.len() > MAX_COMPENSATING_PARAM_MAPPINGS {
            return Err(format!("Compensating tool binding \"{undo}\" exceeds maximum of {MAX_COMPENSATING_PARAM_MAPPINGS} parameter mappings."));
        }
        let no_result = |expression: &str| {
            if expression.contains("result.") && result.is_none() {
                " (forward tool result is not a JSON object)"
            } else {
                ""
            }
        };
        let mut arguments = Map::new();
        for (name, mapping) in &self.parameter_mappings {
            if name.is_empty() || name.encode_utf16().count() > MAX_BINDING_SEGMENT_CHARS {
                return Err(format!(
                    "Compensating tool binding \"{undo}\" contains an invalid parameter name."
                ));
            }
            if is_forbidden_path_segment(name) {
                return Err(format!(
                    "Compensating tool binding \"{undo}\" uses forbidden parameter name \"{name}\"."
                ));
            }
            match mapping {
                ParamMapping::Expression(expression) => {
                    match resolve_expression(expression, &input, result.as_ref())
                        .map_err(|error| format!("Undo argument \"{name}\": {error}"))?
                    {
                        Some(value) => {
                            arguments.insert(name.clone(), value);
                        }
                        None => {
                            return Err(format!(
                                "Undo argument \"{name}\" could not be resolved from \"{expression}\"{}.",
                                no_result(expression)
                            ));
                        }
                    }
                }
                ParamMapping::Mapping {
                    from,
                    literal,
                    default_value,
                    required,
                } => {
                    if let (Some(literal), None) = (literal, from) {
                        arguments.insert(name.clone(), literal.clone());
                        continue;
                    }
                    let Some(from) = from.as_deref().filter(|from| !from.trim().is_empty()) else {
                        return Err(format!(
                            "Undo argument \"{name}\" must declare either \"from\" or \"literal\"."
                        ));
                    };
                    match resolve_expression(from, &input, result.as_ref())
                        .map_err(|error| format!("Undo argument \"{name}\": {error}"))?
                    {
                        Some(value) => {
                            arguments.insert(name.clone(), value);
                        }
                        None => match default_value {
                            Some(default) => {
                                arguments.insert(name.clone(), default.clone());
                            }
                            None if *required != Some(false) => {
                                return Err(format!(
                                    "Required undo argument \"{name}\" could not be resolved from \"{from}\"{}.",
                                    no_result(from)
                                ));
                            }
                            None => {}
                        },
                    }
                }
            }
        }
        Ok(arguments)
    }
}

/// A binding a plan keeps, for one server or every server (`McpCompensatingToolBindingEntry`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlanBinding {
    /// The binding.
    pub binding: ToolBinding,
    /// The server it is for; every server's tool of that name without one.
    pub server_id: Option<String>,
}

/// The bindings a plan keeps (`parseMcpCompensatingToolBindingEntries`).
pub fn parse_plan_bindings(value: Option<&Value>) -> Vec<PlanBinding> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|raw| {
            Some(PlanBinding {
                binding: ToolBinding::parse(raw, None)?,
                server_id: bounded_text(raw.get("serverId"), 64),
            })
        })
        .take(MAX_COMPENSATING_BINDINGS_PER_PLAN)
        .collect()
}

/// One undo of a plan (`McpCompensatingRollbackStep`).
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackStep {
    /// Its place: 1 undoes the last change that succeeded.
    pub rollback_sequence: i64,
    /// The place of the change it undoes.
    pub forward_sequence: i64,
    /// The server.
    pub server_id: String,
    /// What it was called then.
    pub server_name_snapshot: String,
    /// The tool the change was made with.
    pub forward_tool_name: String,
    /// The tool that undoes it.
    pub undo_tool_name: String,
    /// What the undo is sent.
    pub undo_arguments: Map<String, Value>,
    /// The undo tool's definition as it was when the binding was set.
    pub expected_undo_tool_fingerprint: Option<String>,
    /// How it stands.
    pub status: StepStatus,
    /// What the server answered.
    pub result_text: Option<String>,
    /// Why it failed.
    pub error_message: Option<String>,
    /// When it was sent.
    pub started_at: Option<String>,
    /// When it ended.
    pub completed_at: Option<String>,
}

/// A change no undo is made for, and why (`McpCompensatingRollbackSkippedCall`).
#[derive(Debug, Clone, PartialEq)]
pub struct SkippedCall {
    /// Its place.
    pub forward_sequence: i64,
    /// Its server.
    pub server_id: String,
    /// Its tool.
    pub tool_name: String,
    /// Why.
    pub reason: String,
}

/// How a plan is undone (`McpCompensatingRollbackPlan`).
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackPlan {
    /// How it stands.
    pub status: RollbackStatus,
    /// How it came out.
    pub outcome: Option<RollbackOutcome>,
    /// Its undos, in their order.
    pub steps: Vec<RollbackStep>,
    /// The changes it makes no undo for.
    pub skipped_calls: Vec<SkippedCall>,
    /// When it started.
    pub started_at: Option<String>,
    /// When it ended.
    pub completed_at: Option<String>,
    /// What it came to, in a sentence.
    pub summary: Option<String>,
    /// What went wrong, when it could not go on.
    pub error_message: Option<String>,
}

/// A change of a plan, as its undo reads it (`McpForwardCallForRollback`).
#[derive(Debug, Clone, PartialEq)]
pub struct ForwardCall {
    /// Its place.
    pub sequence: i64,
    /// Its server.
    pub server_id: String,
    /// What that was called then.
    pub server_name_snapshot: String,
    /// Its tool.
    pub tool_name: String,
    /// What it was sent.
    pub arguments: Value,
    /// How it went, as stored.
    pub status: String,
    /// Whether its tool only reads.
    pub was_read_only: bool,
    /// What it answered.
    pub result_text: Option<String>,
    /// Its own undo, kept with it.
    pub compensating_action: Option<ToolBinding>,
}

impl ForwardCall {
    /// Every change of a stored plan.
    pub fn of_plan(plan: &Value) -> Vec<Self> {
        plan.get("calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(|(index, call)| {
                let text = |key: &str| call.get(key).and_then(Value::as_str).map(str::to_string);
                let tool_name = text("toolName")?;
                Some(Self {
                    sequence: call
                        .get("sequence")
                        .and_then(Value::as_i64)
                        .unwrap_or(index as i64 + 1),
                    server_id: text("serverId")?,
                    server_name_snapshot: text("serverNameSnapshot")
                        .unwrap_or_else(|| "MCP server".to_string()),
                    compensating_action: call
                        .get("compensatingAction")
                        .and_then(|binding| ToolBinding::parse(binding, Some(&tool_name))),
                    tool_name,
                    arguments: call.get("arguments").cloned().unwrap_or(Value::Null),
                    status: text("status").unwrap_or_default(),
                    was_read_only: call.get("wasReadOnly").and_then(Value::as_bool) == Some(true),
                    result_text: text("resultText"),
                })
            })
            .collect()
    }
}

/// What the servers say of their tools, for the undo of a plan.
#[derive(Debug, Clone, Default)]
pub struct ServerTools {
    /// The undo each server's write tools name, by server (lower case).
    pub bindings: std::collections::HashMap<String, Vec<ToolBinding>>,
    /// The tools of each server that only read.
    pub read_only: std::collections::HashMap<String, std::collections::HashSet<String>>,
    /// Each tool's definition fingerprint, by server.
    pub fingerprints: std::collections::HashMap<String, std::collections::HashMap<String, String>>,
}

/// The undo of `calls`, newest first (`buildMcpCompensatingRollbackPlan`): a step for each change
/// that succeeded and has an undo - failed, with why, when its arguments cannot be bound - and the
/// rest skipped, saying why.
pub fn build_rollback_plan(
    calls: &[ForwardCall],
    plan_bindings: &[PlanBinding],
    servers: &ServerTools,
) -> RollbackPlan {
    let mut reversed: Vec<&ForwardCall> = calls.iter().collect();
    reversed.sort_by_key(|call| std::cmp::Reverse(call.sequence));
    let mut steps: Vec<RollbackStep> = Vec::new();
    let mut skipped: Vec<SkippedCall> = Vec::new();
    let skip = |call: &ForwardCall, reason: String| SkippedCall {
        forward_sequence: call.sequence,
        server_id: call.server_id.clone(),
        tool_name: call.tool_name.clone(),
        reason,
    };
    for call in reversed {
        if steps.len() >= MAX_COMPENSATING_ROLLBACK_STEPS {
            skipped.push(skip(
                call,
                format!("Exceeded maximum of {MAX_COMPENSATING_ROLLBACK_STEPS} rollback steps."),
            ));
            continue;
        }
        if call.status != "Succeeded" {
            skipped.push(skip(
                call,
                format!(
                    "Forward call status was {}; only succeeded calls are rolled back.",
                    call.status
                ),
            ));
            continue;
        }
        let server_key = call.server_id.trim().to_lowercase();
        let is_read_only = call.was_read_only
            || servers
                .read_only
                .get(&server_key)
                .is_some_and(|tools| tools.contains(&call.tool_name));
        if is_read_only {
            skipped.push(skip(
                call,
                "Tool is read-only; no compensating action needed.".to_string(),
            ));
            continue;
        }
        let binding = call
            .compensating_action
            .clone()
            .or_else(|| {
                plan_bindings
                    .iter()
                    .find(|entry| {
                        entry
                            .server_id
                            .as_deref()
                            .map(|id| id.trim().to_lowercase())
                            == Some(server_key.clone())
                            && entry.binding.write_tool_name == call.tool_name
                    })
                    .or_else(|| {
                        plan_bindings.iter().find(|entry| {
                            entry.server_id.is_none()
                                && entry.binding.write_tool_name == call.tool_name
                        })
                    })
                    .map(|entry| entry.binding.clone())
            })
            .or_else(|| {
                servers.bindings.get(&server_key).and_then(|bindings| {
                    bindings
                        .iter()
                        .find(|binding| binding.write_tool_name == call.tool_name)
                        .cloned()
                })
            });
        let Some(binding) = binding else {
            skipped.push(skip(
                call,
                "No compensating undo tool configured.".to_string(),
            ));
            continue;
        };
        let expected_undo_tool_fingerprint = binding.undo_tool_fingerprint.clone().or_else(|| {
            servers
                .fingerprints
                .get(&server_key)
                .and_then(|tools| tools.get(&binding.undo_tool_name))
                .cloned()
        });
        let resolved = binding.resolve_arguments(&call.arguments, call.result_text.as_deref());
        let (undo_arguments, status, error_message) = match resolved {
            Ok(arguments) => (arguments, StepStatus::Pending, None),
            Err(error) => (Map::new(), StepStatus::Failed, Some(error)),
        };
        steps.push(RollbackStep {
            rollback_sequence: steps.len() as i64 + 1,
            forward_sequence: call.sequence,
            server_id: call.server_id.clone(),
            server_name_snapshot: call.server_name_snapshot.clone(),
            forward_tool_name: call.tool_name.clone(),
            undo_tool_name: binding.undo_tool_name.clone(),
            undo_arguments,
            expected_undo_tool_fingerprint,
            status,
            result_text: None,
            error_message,
            started_at: None,
            completed_at: None,
        });
    }
    RollbackPlan {
        status: RollbackStatus::NotAttempted,
        outcome: None,
        steps,
        skipped_calls: skipped,
        started_at: None,
        completed_at: None,
        summary: None,
        error_message: None,
    }
}

/// What an undo came to (`McpCompensatingRollbackSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackSummary {
    /// How it stands.
    pub status: RollbackStatus,
    /// How it came out.
    pub outcome: RollbackOutcome,
    /// Undos that succeeded.
    pub succeeded: usize,
    /// Undos that failed.
    pub failed: usize,
    /// Undos skipped, or changes no undo was made for.
    pub skipped: usize,
    /// In a sentence.
    pub summary: String,
}

/// What `plan` came to (`summarizeMcpCompensatingRollback`).
pub fn summarize(plan: &RollbackPlan) -> RollbackSummary {
    if plan.steps.is_empty() {
        return RollbackSummary {
            status: RollbackStatus::NotAttempted,
            outcome: RollbackOutcome::NoRollbackConfigured,
            succeeded: 0,
            failed: 0,
            skipped: plan.skipped_calls.len(),
            summary:
                "No compensating undo actions were configured for the succeeded MCP tool calls."
                    .to_string(),
        };
    }
    let count = |status: StepStatus| {
        plan.steps
            .iter()
            .filter(|step| step.status == status)
            .count()
    };
    let succeeded = count(StepStatus::Succeeded);
    let skipped = count(StepStatus::Skipped);
    let failed = plan.steps.len() - succeeded - skipped;
    let total = plan.steps.len();
    let calls = if total == 1 { "call" } else { "calls" };
    let (status, outcome, summary) = if failed == 0 && skipped == 0 && succeeded == total {
        (
            RollbackStatus::Succeeded,
            RollbackOutcome::Succeeded,
            format!("Compensating rollback succeeded: {succeeded} of {total} MCP undo {calls} completed in reverse order."),
        )
    } else if succeeded > 0 {
        (
            RollbackStatus::PartialFailure,
            RollbackOutcome::PartialFailure,
            format!("Compensating rollback partially failed: {succeeded} of {total} MCP undo {calls} succeeded and {} did not complete. Manual review is required.", failed + skipped),
        )
    } else {
        (
            RollbackStatus::Failed,
            RollbackOutcome::Failed,
            format!("Compensating rollback failed: 0 of {total} MCP undo {calls} succeeded. Manual intervention is required."),
        )
    };
    RollbackSummary {
        status,
        outcome,
        succeeded,
        failed,
        skipped,
        summary,
    }
}

impl RollbackPlan {
    /// The plan as stored (`serializeMcpCompensatingRollbackPlan`).
    pub fn to_json(&self) -> Value {
        let mut json = Map::new();
        json.insert("status".to_string(), json!(self.status.as_str()));
        json.insert(
            "steps".to_string(),
            Value::Array(
                self.steps
                    .iter()
                    .map(|step| {
                        let mut stored = Map::new();
                        stored.insert(
                            "rollbackSequence".to_string(),
                            json!(step.rollback_sequence),
                        );
                        stored.insert("forwardSequence".to_string(), json!(step.forward_sequence));
                        stored.insert("serverId".to_string(), json!(step.server_id));
                        stored.insert(
                            "serverNameSnapshot".to_string(),
                            json!(step.server_name_snapshot),
                        );
                        stored.insert("forwardToolName".to_string(), json!(step.forward_tool_name));
                        stored.insert("undoToolName".to_string(), json!(step.undo_tool_name));
                        stored.insert(
                            "undoArguments".to_string(),
                            Value::Object(step.undo_arguments.clone()),
                        );
                        stored.insert("status".to_string(), json!(step.status.as_str()));
                        let mut optional = |key: &str, value: &Option<String>| {
                            if let Some(value) = value {
                                stored.insert(key.to_string(), json!(value));
                            }
                        };
                        optional(
                            "expectedUndoToolFingerprint",
                            &step.expected_undo_tool_fingerprint,
                        );
                        optional("resultText", &step.result_text);
                        optional("errorMessage", &step.error_message);
                        optional("startedAt", &step.started_at);
                        optional("completedAt", &step.completed_at);
                        Value::Object(stored)
                    })
                    .collect(),
            ),
        );
        if let Some(outcome) = self.outcome {
            json.insert("outcome".to_string(), json!(outcome.as_str()));
        }
        if !self.skipped_calls.is_empty() {
            json.insert(
                "skippedCalls".to_string(),
                Value::Array(
                    self.skipped_calls
                        .iter()
                        .map(|skip| {
                            json!({
                                "forwardSequence": skip.forward_sequence,
                                "serverId": skip.server_id,
                                "toolName": skip.tool_name,
                                "reason": skip.reason,
                            })
                        })
                        .collect(),
                ),
            );
        }
        for (key, value) in [
            ("startedAt", &self.started_at),
            ("completedAt", &self.completed_at),
            ("summary", &self.summary),
            ("errorMessage", &self.error_message),
        ] {
            if let Some(value) = value {
                json.insert(key.to_string(), json!(value));
            }
        }
        Value::Object(json)
    }

    /// A stored plan's status, when it has one (`parseMcpCompensatingRollbackPlan`'s first
    /// check): enough to tell an undo already attempted.
    pub fn stored_status(value: Option<&Value>) -> Option<RollbackStatus> {
        value?
            .get("status")
            .and_then(Value::as_str)
            .and_then(RollbackStatus::from_value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(value: Value) -> ToolBinding {
        ToolBinding::parse(&value, None).unwrap_or_else(|| unreachable!("a binding: {value}"))
    }

    #[test]
    fn a_path_reads_only_input_or_result_and_never_a_forbidden_property() {
        let input = json!({"id": "i-1", "tags": ["a", "b"], "nested": {"zone": "eu"}});
        let input = input.as_object().cloned().unwrap_or_default();
        let result = json!({"previous": 3}).as_object().cloned();
        assert_eq!(
            resolve_path("input.id", &input, None),
            Ok(Some(json!("i-1")))
        );
        assert_eq!(
            resolve_path("input.tags.1", &input, None),
            Ok(Some(json!("b")))
        );
        assert_eq!(resolve_path("input.tags.01", &input, None), Ok(None));
        assert_eq!(
            resolve_path("input.nested.zone", &input, None),
            Ok(Some(json!("eu")))
        );
        assert_eq!(resolve_path("input.missing", &input, None), Ok(None));
        assert_eq!(
            resolve_path("result.previous", &input, result.as_ref()),
            Ok(Some(json!(3)))
        );
        // A change that answered no object reads nothing from its answer.
        assert_eq!(resolve_path("result.previous", &input, None), Ok(None));
        assert!(resolve_path("env.HOME", &input, None).is_err());
        assert!(resolve_path("input", &input, None).is_err());
        assert!(resolve_path("input.__proto__.x", &input, None).is_err());
        assert!(resolve_path("input.a..b", &input, None).is_err());
        let deep = format!("input.{}", vec!["a"; 13].join("."));
        assert!(resolve_path(&deep, &input, None).is_err());
    }

    #[test]
    fn templates_keep_a_single_values_type_and_write_several_into_text() {
        let input = json!({"count": 3, "name": "web", "obj": {"a": 1}});
        let input = input.as_object().cloned().unwrap_or_default();
        assert_eq!(
            resolve_expression("{{ input.count }}", &input, None),
            Ok(Some(json!(3)))
        );
        assert_eq!(
            resolve_expression("scale {{input.name}} to {{input.count}}", &input, None),
            Ok(Some(json!("scale web to 3")))
        );
        assert!(resolve_expression("x {{input.obj}}", &input, None).is_err());
        assert_eq!(
            resolve_expression("x {{input.missing}}", &input, None),
            Ok(None)
        );
        assert!(resolve_expression("literal text", &input, None).is_err());
        assert!(resolve_expression("{{}} and }}{{", &input, None).is_err());
    }

    #[test]
    fn a_binding_resolves_its_arguments_or_refuses_to_send_any() {
        let restore = binding(json!({
            "writeToolName": "scale_service",
            "undoToolName": "scale_service",
            "parameterMappings": {
                "service": "input.service",
                "replicas": {"from": "result.previousReplicas"},
                "reason": {"literal": "rollback"},
                "dryRun": {"from": "input.dryRun", "defaultValue": false},
                "note": {"from": "input.note", "required": false}
            }
        }));
        let arguments = restore.resolve_arguments(
            &json!({"service": "web", "replicas": 9}),
            Some(r#"{"previousReplicas": 3}"#),
        );
        assert_eq!(
            arguments.map(Value::Object),
            Ok(json!({"service": "web", "replicas": 3, "reason": "rollback", "dryRun": false}))
        );
        // A required value its answer does not hold: nothing is sent.
        let refused = restore.resolve_arguments(&json!({"service": "web"}), Some("done"));
        assert_eq!(
            refused,
            Err("Required undo argument \"replicas\" could not be resolved from \"result.previousReplicas\" (forward tool result is not a JSON object).".to_string())
        );
    }

    #[test]
    fn a_binding_that_names_a_forbidden_argument_is_no_binding() {
        assert_eq!(
            ToolBinding::parse(
                &json!({"writeToolName": "w", "undoToolName": "u", "parameterMappings": {"__proto__": "input.x"}}),
                None
            ),
            None
        );
        assert_eq!(
            ToolBinding::parse(&json!({"writeToolName": "w"}), None),
            None
        );
        let named = ToolBinding::parse(&json!({"undoToolName": "u"}), Some("w"));
        assert_eq!(
            named.map(|binding| binding.write_tool_name),
            Some("w".to_string())
        );
    }

    fn call(sequence: i64, tool: &str, status: &str) -> ForwardCall {
        ForwardCall {
            sequence,
            server_id: "S1".to_string(),
            server_name_snapshot: "Cloud".to_string(),
            tool_name: tool.to_string(),
            arguments: json!({"id": format!("i-{sequence}")}),
            status: status.to_string(),
            was_read_only: false,
            result_text: None,
            compensating_action: None,
        }
    }

    #[test]
    fn the_undo_runs_newest_first_and_skips_what_it_cannot_undo() {
        let mut servers = ServerTools::default();
        servers.bindings.insert(
            "s1".to_string(),
            vec![binding(json!({
                "writeToolName": "stop_instance",
                "undoToolName": "start_instance",
                "parameterMappings": {"id": "input.id"}
            }))],
        );
        servers.read_only.insert(
            "s1".to_string(),
            ["describe".to_string()].into_iter().collect(),
        );
        let calls = vec![
            call(1, "stop_instance", "Succeeded"),
            call(2, "describe", "Succeeded"),
            call(3, "stop_instance", "Failed"),
            call(4, "resize", "Succeeded"),
            call(5, "stop_instance", "Succeeded"),
        ];
        let plan = build_rollback_plan(&calls, &[], &servers);
        let undone: Vec<(i64, i64, Value)> = plan
            .steps
            .iter()
            .map(|step| {
                (
                    step.rollback_sequence,
                    step.forward_sequence,
                    Value::Object(step.undo_arguments.clone()),
                )
            })
            .collect();
        assert_eq!(
            undone,
            [(1, 5, json!({"id": "i-5"})), (2, 1, json!({"id": "i-1"}))]
        );
        let skipped: Vec<(i64, &str)> = plan
            .skipped_calls
            .iter()
            .map(|skip| (skip.forward_sequence, skip.reason.as_str()))
            .collect();
        assert_eq!(
            skipped,
            [
                (4, "No compensating undo tool configured."),
                (
                    3,
                    "Forward call status was Failed; only succeeded calls are rolled back."
                ),
                (2, "Tool is read-only; no compensating action needed."),
            ]
        );
        assert_eq!(summarize(&plan).outcome, RollbackOutcome::Failed);
    }

    #[test]
    fn the_summary_says_how_the_undos_went() {
        let calls = vec![call(1, "stop", "Succeeded"), call(2, "stop", "Succeeded")];
        let plan_bindings = vec![PlanBinding {
            binding: binding(
                json!({"writeToolName": "stop", "undoToolName": "start", "parameterMappings": {"id": "input.id"}}),
            ),
            server_id: None,
        }];
        let mut plan = build_rollback_plan(&calls, &plan_bindings, &ServerTools::default());
        for step in &mut plan.steps {
            step.status = StepStatus::Succeeded;
        }
        let all = summarize(&plan);
        assert_eq!(all.outcome, RollbackOutcome::Succeeded);
        assert_eq!(
            all.summary,
            "Compensating rollback succeeded: 2 of 2 MCP undo calls completed in reverse order."
        );
        plan.steps[1].status = StepStatus::Failed;
        let some = summarize(&plan);
        assert_eq!(some.outcome, RollbackOutcome::PartialFailure);
        assert_eq!(some.summary, "Compensating rollback partially failed: 1 of 2 MCP undo calls succeeded and 1 did not complete. Manual review is required.");
        assert_eq!(
            summarize(&RollbackPlan {
                steps: Vec::new(),
                ..plan.clone()
            })
            .outcome,
            RollbackOutcome::NoRollbackConfigured
        );
        let stored = plan.to_json();
        assert_eq!(stored["steps"][0]["undoToolName"], json!("start"));
        assert_eq!(
            RollbackPlan::stored_status(Some(&stored)),
            Some(RollbackStatus::NotAttempted)
        );
    }
}
