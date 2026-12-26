//! Structured `WorkflowLog.stepTrace` serialization and deserialization matching
//! `packages/Common/Types/Workflow/StepTrace.ts` (`parseTrace`, `truncateTraceValues`,
//! `sampleTraceValues`, `appendTraceStep`).
//!
//! Node and the Dashboard expect `WorkflowLog.stepTrace` to be a JSON object:
//! `{ "steps": [ { "componentId", "metadataId", "title", "status", "startedAt",
//! "completedAt", "durationInMs", "argumentValues", "returnValues", "returnValueSamples",
//! "executedPort", "errorMessage", "warnings", "isDryRunSimulated" } ],
//! "truncated", "isDryRun", "runErrorMessage", "resumesAt" }`.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::TextRoom;
use serde_json::{json, Map, Value};

use crate::components::ComponentRegistry;
use crate::types::{
    WorkflowLogRecord, WorkflowStatus, WorkflowStepTraceEntry, WorkflowStepTraceWarning,
};

/// Maximum number of steps retained in a persisted `WorkflowLog.stepTrace` (`MAX_TRACE_STEPS`).
pub const MAX_TRACE_STEPS: usize = 100;

/// Maximum serialized length (in chars) of any single trace value (`MAX_TRACE_VALUE_LENGTH`).
pub const MAX_TRACE_VALUE_LENGTH: usize = 4_000;

/// Suffix appended when a trace value is cut to fit (`TRUNCATED_VALUE_SUFFIX`).
pub const TRUNCATED_VALUE_SUFFIX: &str = "… (truncated)";

const TRACE_REDACTED_MARKER: &str = "[REDACTED]";

#[derive(Debug, Clone, Copy)]
struct TraceSampleLevel {
    max_string_length: usize,
    max_list_items: usize,
    max_object_keys: usize,
    max_depth: usize,
}

const TRACE_SAMPLE_LEVELS: [TraceSampleLevel; 6] = [
    TraceSampleLevel {
        max_string_length: 120,
        max_list_items: 2,
        max_object_keys: 200,
        max_depth: 8,
    },
    TraceSampleLevel {
        max_string_length: 60,
        max_list_items: 1,
        max_object_keys: 100,
        max_depth: 6,
    },
    TraceSampleLevel {
        max_string_length: 30,
        max_list_items: 1,
        max_object_keys: 60,
        max_depth: 6,
    },
    TraceSampleLevel {
        max_string_length: 16,
        max_list_items: 1,
        max_object_keys: 40,
        max_depth: 5,
    },
    TraceSampleLevel {
        max_string_length: 8,
        max_list_items: 1,
        max_object_keys: 25,
        max_depth: 4,
    },
    TraceSampleLevel {
        max_string_length: 0,
        max_list_items: 1,
        max_object_keys: 15,
        max_depth: 3,
    },
];

fn truncate_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// A text longer than a trace value may be, cut to fit; none for one that fits.
fn cut_text(text: &str) -> Option<String> {
    let (end, _) = text.char_indices().nth(MAX_TRACE_VALUE_LENGTH)?;
    Some(format!("{}{TRUNCATED_VALUE_SUFFIX}", &text[..end]))
}

/// Shrinks one trace value to fit within `MAX_TRACE_VALUE_LENGTH` (`truncateTraceValue`).
pub fn truncate_trace_value(value: &Value) -> Value {
    let cut = match value {
        Value::String(text) => cut_text(text),
        Value::Null | Value::Bool(_) | Value::Number(_) => None,
        Value::Array(_) | Value::Object(_) => cut_text(&value.to_string()),
    };
    cut.map_or_else(|| value.clone(), Value::String)
}

/// Truncates every value in a JSON object for trace persistence (`truncateTraceValues`).
pub fn truncate_trace_values(value: &Value) -> Map<String, Value> {
    let Some(obj) = value.as_object() else {
        return Map::new();
    };
    obj.iter()
        .map(|(k, v)| (k.clone(), truncate_trace_value(v)))
        .collect()
}

fn cut_down(value: &Value, level: TraceSampleLevel, depth: usize) -> Value {
    match value {
        Value::String(s) => {
            if s.chars().count() <= level.max_string_length || s == TRACE_REDACTED_MARKER {
                Value::String(s.clone())
            } else {
                Value::String(format!("{}…", truncate_chars(s, level.max_string_length)))
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
        Value::Array(items) => {
            if depth >= level.max_depth {
                return Value::Array(Vec::new());
            }
            Value::Array(
                items
                    .iter()
                    .take(level.max_list_items)
                    .map(|item| cut_down(item, level, depth + 1))
                    .collect(),
            )
        }
        Value::Object(map) => {
            if depth >= level.max_depth {
                return Value::Object(Map::new());
            }
            let cut: Map<String, Value> = map
                .iter()
                .take(level.max_object_keys)
                .map(|(k, v)| (k.clone(), cut_down(v, level, depth + 1)))
                .collect();
            Value::Object(cut)
        }
    }
}

/// Produces a structural sample of a large object/array that exceeded `MAX_TRACE_VALUE_LENGTH`
/// (`sampleTraceValue`), so the Builder can suggest fields of large webhook payloads.
pub fn sample_trace_value(value: &Value) -> Option<Value> {
    if !matches!(value, Value::Object(_) | Value::Array(_)) {
        return None;
    }
    let serialized = value.to_string();
    if serialized.chars().count() <= MAX_TRACE_VALUE_LENGTH {
        return None;
    }
    for level in TRACE_SAMPLE_LEVELS {
        let cut = cut_down(value, level, 0);
        if cut.to_string().chars().count() <= MAX_TRACE_VALUE_LENGTH {
            return Some(cut);
        }
    }
    None
}

/// Runs [`sample_trace_value`] over every key of `value` (`sampleTraceValues`).
pub fn sample_trace_values(value: &Value) -> Map<String, Value> {
    let Some(obj) = value.as_object() else {
        return Map::new();
    };
    let mut out = Map::new();
    for (k, v) in obj {
        if let Some(sample) = sample_trace_value(v) {
            out.insert(k.clone(), sample);
        }
    }
    out
}

fn format_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn component_title(component_id: &str) -> String {
    ComponentRegistry::new()
        .get(component_id)
        .map(|desc| desc.title.clone())
        .unwrap_or_else(|| component_id.to_string())
}

/// A step as a run keeps it until it ends. One whose values take more than a megabyte is kept as
/// its row will hold it, with each value cut ([`truncate_trace_value`]).
pub(crate) fn kept_step(mut entry: WorkflowStepTraceEntry) -> WorkflowStepTraceEntry {
    let room = TextRoom::of_megabytes(1);
    let said = entry.error_message.as_ref().map_or(0, String::len);
    let is_short = room
        .take(said)
        .and_then(|()| room.take_value(&entry.arguments))
        .and_then(|()| room.take_value(&entry.return_values))
        .is_ok();
    if is_short {
        return entry;
    }
    entry.error_message = entry
        .error_message
        .map(|said| cut_text(&said).unwrap_or(said));
    entry.stored = Some(stored_step(&entry));
    entry.arguments = Value::Object(truncate_trace_values(&entry.arguments));
    entry.return_values = Value::Object(truncate_trace_values(&entry.return_values));
    entry
}

/// A step as Node's `WorkflowStepTrace` lists it.
fn stored_step(entry: &WorkflowStepTraceEntry) -> Map<String, Value> {
    let is_dry_run_simulated = entry.status == "DryRunSimulated";
    let status = if entry.status == "Error" {
        "Error"
    } else {
        "Success"
    };
    let timestamp = format_iso(entry.finished_at);
    let argument_values = truncate_trace_values(&entry.arguments);
    let return_values = truncate_trace_values(&entry.return_values);
    let return_value_samples = sample_trace_values(&entry.return_values);
    let executed_port = if entry.execute_port.is_empty() {
        Value::Null
    } else {
        Value::String(entry.execute_port.clone())
    };

    let mut obj = Map::new();
    obj.insert(
        "componentId".to_string(),
        Value::String(entry.node_id.clone()),
    );
    obj.insert(
        "metadataId".to_string(),
        Value::String(entry.component_id.clone()),
    );
    obj.insert(
        "title".to_string(),
        Value::String(component_title(&entry.component_id)),
    );
    obj.insert("status".to_string(), Value::String(status.to_string()));
    obj.insert("startedAt".to_string(), Value::String(timestamp.clone()));
    obj.insert("completedAt".to_string(), Value::String(timestamp));
    obj.insert("durationInMs".to_string(), Value::from(0));
    obj.insert("argumentValues".to_string(), Value::Object(argument_values));
    obj.insert("returnValues".to_string(), Value::Object(return_values));
    if !return_value_samples.is_empty() {
        obj.insert(
            "returnValueSamples".to_string(),
            Value::Object(return_value_samples),
        );
    }
    obj.insert("executedPort".to_string(), executed_port);
    if let Some(ref err) = entry.error_message {
        if !err.is_empty() {
            obj.insert("errorMessage".to_string(), Value::String(err.clone()));
        }
    }
    if !entry.warnings.is_empty() {
        let warnings: Vec<Value> = entry.warnings.iter().map(warning_json).collect();
        obj.insert("warnings".to_string(), Value::Array(warnings));
    }
    if is_dry_run_simulated {
        obj.insert("isDryRunSimulated".to_string(), Value::Bool(true));
    }
    obj
}

/// Converts a [`WorkflowLogRecord`]'s step trace into Node's exact `WorkflowStepTrace` JSON
/// wrapper object expected by `packages/Common/Types/Workflow/StepTrace.ts` (`parseTrace`).
pub fn serialize_step_trace(log: &WorkflowLogRecord) -> Value {
    let truncated = log.step_trace.len() > MAX_TRACE_STEPS;
    let slice_start = log.step_trace.len().saturating_sub(MAX_TRACE_STEPS);
    let kept = &log.step_trace[slice_start..];

    let steps: Vec<Value> = kept
        .iter()
        .map(|entry| {
            let stored = entry.stored.clone();
            Value::Object(stored.unwrap_or_else(|| stored_step(entry)))
        })
        .collect();

    let mut wrapper = Map::new();
    wrapper.insert("steps".to_string(), Value::Array(steps));
    if truncated {
        wrapper.insert("truncated".to_string(), Value::Bool(true));
    }
    if log.is_dry_run {
        wrapper.insert("isDryRun".to_string(), Value::Bool(true));
    }
    if log.workflow_status == WorkflowStatus::Waiting {
        if let Some(resumes_at) = log.resume_at {
            wrapper.insert(
                "resumesAt".to_string(),
                Value::String(format_iso(resumes_at)),
            );
        }
    }
    if matches!(
        log.workflow_status,
        WorkflowStatus::Error | WorkflowStatus::Timeout
    ) && kept.last().is_none_or(|s| s.status != "Error")
    {
        if let Some(last_line) = log.logs.lines().rev().find(|line| !line.trim().is_empty()) {
            wrapper.insert(
                "runErrorMessage".to_string(),
                Value::String(last_line.trim().to_string()),
            );
        }
    }
    Value::Object(wrapper)
}

/// Parsed result of reading `WorkflowLog.stepTrace` from PostgreSQL: the step list and whether
/// the wrapper marked `isDryRun: true`.
#[derive(Debug, Default)]
pub struct ParsedStepTrace {
    /// Steps in execution order.
    pub steps: Vec<WorkflowStepTraceEntry>,
    /// Whether the trace wrapper recorded `isDryRun: true`.
    pub is_dry_run: bool,
}

fn parse_timestamp(value: Option<&Value>) -> DateTime<Utc> {
    value
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(Utc::now)
}

fn parse_node_step_entry(step: &Map<String, Value>) -> Option<WorkflowStepTraceEntry> {
    // Node shape: componentId = canvas node id, metadataId = component catalog id.
    let node_id = step.get("componentId").and_then(Value::as_str)?.to_string();
    let component_id = step
        .get("metadataId")
        .and_then(Value::as_str)
        .unwrap_or(&node_id)
        .to_string();
    let raw_status = step
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("Success");
    let status = if step.get("isDryRunSimulated") == Some(&Value::Bool(true)) {
        "DryRunSimulated".to_string()
    } else {
        raw_status.to_string()
    };
    let execute_port = step
        .get("executedPort")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let arguments = step
        .get("argumentValues")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let return_values = step
        .get("returnValues")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let warnings = step
        .get("warnings")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(read_warning).collect())
        .unwrap_or_default();
    let error_message = step
        .get("errorMessage")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let finished_at = parse_timestamp(step.get("completedAt").or_else(|| step.get("startedAt")));

    Some(WorkflowStepTraceEntry {
        node_id,
        component_id,
        status,
        execute_port,
        arguments,
        return_values,
        warnings,
        error_message,
        finished_at,
        stored: Some(step.clone()),
    })
}

/// A step's entry as its row holds it, less the run's secrets: `redact` goes over what the step
/// was given, gave back and said, and over nothing else of it. A secret can be any word, also one
/// the entry is made of, such as `Success` (`redactWorkflowStepTrace`).
pub(crate) fn redact_stored_step(
    stored: &Map<String, Value>,
    redact: impl Fn(&Value) -> Value,
) -> Map<String, Value> {
    let redact_fields = |fields: &mut Map<String, Value>, names: &[&str]| {
        for name in names {
            if let Some(value) = fields.get_mut(*name) {
                *value = redact(value);
            }
        }
    };
    let mut step = stored.clone();
    redact_fields(
        &mut step,
        &[
            "argumentValues",
            "argumentTemplates",
            "returnValues",
            "returnValueSamples",
            "errorMessage",
            "executedPortReason",
        ],
    );
    let warnings = step.get_mut("warnings").and_then(Value::as_array_mut);
    for warning in warnings.into_iter().flatten() {
        match warning {
            Value::Object(fields) => redact_fields(fields, &["message", "unresolvedReferences"]),
            said => *said = redact(said),
        }
    }
    step
}

/// Reads `WorkflowLog.stepTrace` back from PostgreSQL, accepting BOTH Node's `{ steps: [...] }`
/// wrapper object (preserving steps written by Node or Rust across resumes) AND legacy bare
/// `WorkflowStepTraceEntry[]` arrays. Tolerates malformed values by returning empty steps.
pub fn deserialize_step_trace(value: &Value) -> ParsedStepTrace {
    match value {
        Value::Object(wrapper) => {
            let Some(steps_val) = wrapper.get("steps").and_then(Value::as_array) else {
                return ParsedStepTrace::default();
            };
            let is_dry_run = wrapper.get("isDryRun") == Some(&Value::Bool(true));
            let steps = steps_val
                .iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    if obj.contains_key("nodeId") {
                        serde_json::from_value::<WorkflowStepTraceEntry>(item.clone()).ok()
                    } else {
                        parse_node_step_entry(obj)
                    }
                })
                .collect();
            ParsedStepTrace { steps, is_dry_run }
        }
        Value::Array(_) => {
            let steps = serde_json::from_value::<Vec<WorkflowStepTraceEntry>>(value.clone())
                .unwrap_or_default();
            ParsedStepTrace {
                steps,
                is_dry_run: false,
            }
        }
        _ => ParsedStepTrace::default(),
    }
}

/// A step's warning as the Steps view reads it (`WorkflowStepTraceWarning`): its sentence, and
/// for one about a setting, the setting and the references in it that did not resolve.
fn warning_json(warning: &WorkflowStepTraceWarning) -> Value {
    let mut out = Map::from_iter([("message".to_string(), json!(warning.message))]);
    if let Some(argument_id) = &warning.argument_id {
        out.insert("argumentId".to_string(), json!(argument_id));
    }
    if !warning.unresolved_references.is_empty() {
        out.insert(
            "unresolvedReferences".to_string(),
            json!(warning.unresolved_references),
        );
    }
    Value::Object(out)
}

/// A kept warning: a sentence, as a trace written before warnings had more kept it, or the
/// object [`warning_json`] writes.
fn read_warning(item: &Value) -> Option<WorkflowStepTraceWarning> {
    match item {
        Value::String(message) => Some(WorkflowStepTraceWarning::saying(message.clone())),
        Value::Object(map) => Some(WorkflowStepTraceWarning {
            message: map.get("message").and_then(Value::as_str)?.to_string(),
            argument_id: map
                .get("argumentId")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            unresolved_references: map
                .get("unresolvedReferences")
                .and_then(Value::as_array)
                .map(|references| {
                    references
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::WorkflowRunAs;

    fn sample_log(entries: Vec<WorkflowStepTraceEntry>) -> WorkflowLogRecord {
        let now = Utc::now();
        WorkflowLogRecord {
            id: "log-1".to_string(),
            project_id: "proj-1".to_string(),
            workflow_id: "wf-1".to_string(),
            workflow_status: WorkflowStatus::Success,
            logs: String::new(),
            step_trace: entries,
            trigger_values: json!({}).into(),
            resume_data: None,
            resume_at: None,
            created_at: now,
            started_at: Some(now),
            updated_at: now,
            completed_at: Some(now),
            started_by_user_id: None,
            run_as: WorkflowRunAs::Default,
            run_as_given_by_user_id: None,
            run_as_given_by_api_key_id: None,
            run_as_given_by_api_key_name: None,
            is_test_run: false,
            is_dry_run: false,
        }
    }

    #[test]
    fn a_long_step_is_kept_as_its_row_will_hold_it() {
        let step = |result: Value| WorkflowStepTraceEntry {
            node_id: "step-1".to_string(),
            component_id: "transform-data".to_string(),
            status: "Error".to_string(),
            execute_port: "error".to_string(),
            arguments: json!({ "input": "x".repeat(700_000), "operation": "trim" }),
            return_values: json!({ "result": result, "matched": true }),
            warnings: vec![WorkflowStepTraceWarning::saying("Empty value: a")],
            error_message: Some("refused".to_string()),
            finished_at: Utc::now(),
            stored: None,
        };
        let row = |step: &WorkflowStepTraceEntry| {
            serialize_step_trace(&sample_log(vec![step.clone()])).to_string()
        };
        let short = kept_step(step(json!(["y"])));
        assert!(short.stored.is_none() && short.return_values["result"] == json!(["y"]));

        let list = vec![json!({ "id": 1, "name": "a" }); 20_000];
        for result in [json!("y".repeat(700_000)), Value::Array(list)] {
            let whole = step(result);
            let kept = kept_step(whole.clone());
            assert_eq!(row(&kept), row(&whole));
            let left = [&kept.arguments, &kept.return_values].map(|kept| kept.to_string().len());
            assert!(left.iter().all(|length| *length < 6_000), "{left:?}");
        }

        let mut said = step(Value::Null);
        said.error_message = Some("z".repeat(2_000_000));
        let said = kept_step(said).error_message.unwrap_or_default();
        assert_eq!(
            said,
            format!("{}{TRUNCATED_VALUE_SUFFIX}", "z".repeat(4_000))
        );
    }

    /// A step Node's runner recorded, with more than this runner's own entries say, is written
    /// back as it was. A secret is taken out of what the step was given, gave back and said, and
    /// out of nothing else of it.
    #[test]
    fn a_step_read_from_a_runs_row_is_written_back_as_it_was() -> Result<(), &'static str> {
        let step = json!({
            "componentId": "webhook-1",
            "metadataId": "webhook",
            "title": "Webhook",
            "status": "Success",
            "startedAt": "2026-10-01T09:00:00.000Z",
            "completedAt": "2026-10-01T09:00:02.500Z",
            "durationInMs": 2500,
            "argumentValues": { "say": "Success, hunter2" },
            "argumentTemplates": { "say": "{{global.variables.word}}, hunter2" },
            "returnValues": { "request-body": "[\"hunter2\"… (truncated)" },
            "returnValueSamples": { "request-body": ["hunter2"] },
            "executedPort": "success",
            "executedPortTitle": "Success",
            "executedPortReason": "It said hunter2.",
            "nextSteps": [{ "componentId": "log-1", "title": "Log" }],
            "warnings": [{ "message": "No hunter2.", "argumentId": "say" }],
        });
        let trace = json!({ "steps": [step], "truncated": true });
        let read = deserialize_step_trace(&trace).steps;
        let written = serialize_step_trace(&sample_log(read.clone()));
        assert_eq!(written["steps"], trace["steps"]);

        let secrets = ["hunter2".to_string(), "Success".to_string()];
        let stored = read[0].stored.as_ref().ok_or("the step as it was stored")?;
        let redacted = redact_stored_step(stored, |value| {
            crate::redaction::redact_secrets_from_json(value, &secrets)
        });
        let mut expected = step;
        for (said, less_its_secrets) in [
            ("/argumentValues/say", "[REDACTED], [REDACTED]"),
            (
                "/argumentTemplates/say",
                "{{global.variables.word}}, [REDACTED]",
            ),
            ("/returnValues/request-body", "[\"[REDACTED]\"… (truncated)"),
            ("/returnValueSamples/request-body/0", "[REDACTED]"),
            ("/executedPortReason", "It said [REDACTED]."),
            ("/warnings/0/message", "No [REDACTED]."),
        ] {
            *expected.pointer_mut(said).ok_or(said)? = json!(less_its_secrets);
        }
        assert_eq!(Value::Object(redacted), expected);
        Ok(())
    }

    #[test]
    fn serializes_node_wrapper_shape_and_roundtrips() {
        let now = Utc::now();
        let entry = WorkflowStepTraceEntry {
            node_id: "api-get-1".to_string(),
            component_id: "api-get".to_string(),
            status: "Success".to_string(),
            execute_port: "success".to_string(),
            arguments: json!({ "url": "https://example.com" }),
            return_values: json!({ "response-status": 200 }),
            warnings: vec![WorkflowStepTraceWarning::saying("Empty value: foo")],
            error_message: None,
            finished_at: now,
            stored: None,
        };
        let log = sample_log(vec![entry]);
        let serialized = serialize_step_trace(&log);

        assert!(serialized.is_object());
        let steps = serialized["steps"].as_array();
        assert!(steps.is_some_and(|s| s.len() == 1));
        let step = &serialized["steps"][0];
        assert_eq!(step["componentId"], "api-get-1");
        assert_eq!(step["metadataId"], "api-get");
        assert_eq!(step["title"], "API Get (JSON)");
        assert_eq!(step["status"], "Success");
        assert_eq!(step["executedPort"], "success");
        assert_eq!(step["argumentValues"]["url"], "https://example.com");
        assert_eq!(step["returnValues"]["response-status"], 200);
        assert_eq!(step["warnings"][0]["message"], "Empty value: foo");
        assert!(step["startedAt"].is_string());
        assert!(step["completedAt"].is_string());
        assert!(step["durationInMs"].is_number());

        let parsed = deserialize_step_trace(&serialized);
        assert_eq!(parsed.steps.len(), 1);
        assert_eq!(parsed.steps[0].node_id, "api-get-1");
        assert_eq!(parsed.steps[0].component_id, "api-get");
        assert_eq!(parsed.steps[0].execute_port, "success");
        assert_eq!(
            parsed.steps[0].warnings,
            vec![WorkflowStepTraceWarning::saying("Empty value: foo")]
        );
    }

    #[test]
    fn a_warning_about_a_setting_names_it_and_its_unresolved_references() {
        let warning = WorkflowStepTraceWarning {
            message: "{{local.x}} in \"url\" did not resolve to anything.".to_string(),
            argument_id: Some("url".to_string()),
            unresolved_references: vec!["{{local.x}}".to_string()],
        };
        assert_eq!(
            warning_json(&warning),
            json!({
                "message": "{{local.x}} in \"url\" did not resolve to anything.",
                "argumentId": "url",
                "unresolvedReferences": ["{{local.x}}"],
            })
        );
        assert_eq!(read_warning(&warning_json(&warning)), Some(warning));
        // A trace kept before warnings named their setting: a sentence, or one in an object.
        assert_eq!(
            read_warning(&json!("Empty value: foo")),
            Some(WorkflowStepTraceWarning::saying("Empty value: foo"))
        );
        assert_eq!(
            read_warning(&json!({ "message": "m", "unresolvedReferences": [1, "{{a}}"] })),
            Some(WorkflowStepTraceWarning {
                message: "m".to_string(),
                argument_id: None,
                unresolved_references: vec!["{{a}}".to_string()],
            })
        );
        assert_eq!(read_warning(&json!({ "argumentId": "url" })), None);
        assert_eq!(read_warning(&json!(5)), None);
    }

    #[test]
    fn truncates_over_100_steps_keeping_newest_and_samples_large_values() {
        let now = Utc::now();
        let entries: Vec<WorkflowStepTraceEntry> = (0..105)
            .map(|idx| WorkflowStepTraceEntry {
                node_id: format!("step-{idx}"),
                component_id: "log".to_string(),
                status: "Success".to_string(),
                execute_port: "out".to_string(),
                arguments: json!({}),
                return_values: json!({ "big": { "payload": "x".repeat(5_000) } }),
                warnings: Vec::new(),
                error_message: None,
                finished_at: now,
                stored: None,
            })
            .collect();
        let mut log = sample_log(entries);
        log.is_dry_run = true;
        let serialized = serialize_step_trace(&log);
        assert_eq!(serialized["truncated"], true);
        assert_eq!(serialized["isDryRun"], true);
        let steps = serialized["steps"].as_array();
        assert_eq!(steps.map(Vec::len), Some(MAX_TRACE_STEPS));
        assert_eq!(serialized["steps"][0]["componentId"], "step-5");
        assert_eq!(serialized["steps"][99]["componentId"], "step-104");
        assert!(serialized["steps"][99]["returnValueSamples"]["big"].is_object());
    }

    #[test]
    fn malformed_step_trace_returns_empty() {
        assert!(deserialize_step_trace(&json!({ "steps": 1 }))
            .steps
            .is_empty());
        assert!(deserialize_step_trace(&Value::Null).steps.is_empty());
    }

    #[test]
    fn covers_truncation_sampling_depth_waiting_error_and_legacy_deserialization() {
        // String > MAX_TRACE_VALUE_LENGTH truncated; scalars unchanged; non-object returns empty
        let long_str = Value::String("a".repeat(MAX_TRACE_VALUE_LENGTH + 50));
        let trunc = truncate_trace_value(&long_str);
        assert!(trunc
            .as_str()
            .is_some_and(|s| s.ends_with(TRUNCATED_VALUE_SUFFIX)));
        assert_eq!(truncate_trace_value(&json!(true)), json!(true));
        assert!(truncate_trace_values(&json!("not-object")).is_empty());
        assert!(sample_trace_values(&json!(42)).is_empty());
        assert!(sample_trace_value(&json!("scalar")).is_none());
        assert!(sample_trace_value(&json!({"small": 1})).is_none());

        // Deeply nested array + object + [REDACTED] + many keys exceeding earlier levels
        let mut deep = json!([TRACE_REDACTED_MARKER, "long".repeat(500)]);
        for _ in 0..10 {
            deep = json!([deep, { "k": "v".repeat(300) }]);
        }
        let sampled = sample_trace_value(&deep);
        assert!(sampled.is_some());

        // Huge un-samplable object with 200 huge keys (even level 5 still > 4000 chars -> None)
        let mut huge_keys = Map::new();
        for i in 0..25 {
            huge_keys.insert(format!("{}_{i}", "k".repeat(300)), json!(1));
        }
        assert!(sample_trace_value(&Value::Object(huge_keys)).is_none());

        // Waiting with resumesAt, DryRunSimulated, empty port, errorMessage, and Error runErrorMessage
        let now = Utc::now();
        let mut waiting_log = sample_log(vec![WorkflowStepTraceEntry {
            node_id: "n-sim".to_string(),
            component_id: "unknown-comp".to_string(),
            status: "DryRunSimulated".to_string(),
            execute_port: String::new(),
            arguments: json!({ "x": 1 }),
            return_values: json!({}),
            warnings: Vec::new(),
            error_message: Some("note".to_string()),
            finished_at: now,
            stored: None,
        }]);
        waiting_log.workflow_status = WorkflowStatus::Waiting;
        waiting_log.resume_at = Some(now);
        let w_ser = serialize_step_trace(&waiting_log);
        assert!(w_ser["resumesAt"].is_string());
        assert_eq!(w_ser["steps"][0]["isDryRunSimulated"], true);
        assert_eq!(w_ser["steps"][0]["executedPort"], Value::Null);
        assert_eq!(w_ser["steps"][0]["errorMessage"], "note");
        let w_parsed = deserialize_step_trace(&w_ser);
        assert_eq!(w_parsed.steps[0].status, "DryRunSimulated");

        let mut err_log = sample_log(Vec::new());
        err_log.workflow_status = WorkflowStatus::Timeout;
        err_log.logs = "line 1\nTimed out after 120s\n   ".to_string();
        let e_ser = serialize_step_trace(&err_log);
        assert_eq!(e_ser["runErrorMessage"], "Timed out after 120s");

        // Legacy bare array and legacy nodeId inside steps wrapper
        let legacy_entry = WorkflowStepTraceEntry {
            node_id: "n1".to_string(),
            component_id: "log".to_string(),
            status: "Error".to_string(),
            execute_port: "error".to_string(),
            arguments: json!({}),
            return_values: json!({}),
            warnings: Vec::new(),
            error_message: Some("boom".to_string()),
            finished_at: now,
            stored: None,
        };
        let bare = deserialize_step_trace(&json!([legacy_entry.clone()]));
        assert_eq!(bare.steps.len(), 1);
        let wrapped_legacy = deserialize_step_trace(&json!({ "steps": [legacy_entry] }));
        assert_eq!(wrapped_legacy.steps.len(), 1);
    }
}
