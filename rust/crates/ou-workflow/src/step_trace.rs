//! What each step of a run did, as the run's row keeps it for the Steps view
//! (`WorkflowLog.stepTrace`, Node's `packages/Common/Types/Workflow/StepTrace.ts`).

use std::ops::{Deref, Not};

use chrono::{DateTime, Utc};
use ou_config::js_json::{self, JsObject, JsValue};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{json, Value};

use crate::approval::{iso_date, iso_string};
use crate::js;
use crate::redaction::{
    redact_secrets_from_json, redact_secrets_from_string, SensitiveValues,
    WORKFLOW_LOG_REDACTED_VALUE,
};
use crate::types::{WorkflowLogRecord, WorkflowStatus};

/// The most steps a row keeps (`MAX_TRACE_STEPS`).
const MAX_TRACE_STEPS: usize = 100;

/// The most of one value a row keeps, in UTF-16 units of its text or its JSON
/// (`MAX_TRACE_VALUE_LENGTH`).
const MAX_TRACE_VALUE_LENGTH: usize = 4_000;

/// What a value that was cut ends in (`TRUNCATED_VALUE_SUFFIX`).
pub(crate) const TRUNCATED_VALUE_SUFFIX: &str = "… (truncated)";

/// The steps of a run in the order they ran, the last hundred of them (`WorkflowStepTrace`). It
/// reads as the list of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepTrace {
    steps: Vec<WorkflowStepTraceEntry>,
    /// Whether older steps are left out.
    #[serde(rename = "truncated", skip_serializing_if = "Not::not")]
    is_truncated: bool,
    /// The step the run tested on its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub single_step_component_id: Option<String>,
    /// Why the run stopped, when no step of it says: it had no time left for the next one, or
    /// failed before its first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_error_message: Option<String>,
}

impl WorkflowStepTrace {
    /// Adds a step. The oldest goes when there is no room for it: a run that failed is read from
    /// its end (`appendTraceStep`).
    pub fn push(&mut self, step: WorkflowStepTraceEntry) {
        self.steps.push(step);
        if self.steps.len() > MAX_TRACE_STEPS {
            self.steps.remove(0);
            self.is_truncated = true;
        }
    }

    /// Takes what the run hides out of everything its steps were given, gave back and said
    /// (`redactWorkflowStepTrace`): a later step may have marked it.
    pub(crate) fn hide(&mut self, sensitive_values: &SensitiveValues, texts: &[String]) {
        for step in &mut self.steps {
            step.hide(sensitive_values, texts);
        }
        if let Some(message) = &mut self.run_error_message {
            *message = redact_secrets_from_string(message, texts);
        }
    }
}

impl Deref for WorkflowStepTrace {
    type Target = [WorkflowStepTraceEntry];

    fn deref(&self) -> &[WorkflowStepTraceEntry] {
        &self.steps
    }
}

impl FromIterator<WorkflowStepTraceEntry> for WorkflowStepTrace {
    fn from_iter<I: IntoIterator<Item = WorkflowStepTraceEntry>>(steps: I) -> Self {
        let mut trace = Self::default();
        for step in steps {
            trace.push(step);
        }
        trace
    }
}

/// What one step did (`WorkflowStepTraceEntry`). A field that is absent was not recorded, which
/// the Steps view tells from one that is empty.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkflowStepTraceEntry {
    /// The step's id on the canvas: "api-get-1".
    #[serde(rename = "componentId")]
    pub node_id: String,
    /// Its component: "api-get".
    #[serde(rename = "metadataId")]
    pub component_id: String,
    /// What the component is called: "API Get (JSON)".
    pub title: String,
    /// `Success`, or `Error` when the step stopped its run or left by its Error output.
    pub status: String,
    /// When it started.
    #[serde(serialize_with = "iso_date")]
    pub started_at: DateTime<Utc>,
    /// When it ended.
    #[serde(serialize_with = "iso_date")]
    pub completed_at: DateTime<Utc>,
    /// The time between the two.
    pub duration_in_ms: i64,
    /// What its settings came to when it started, as [`kept_values`] keeps them.
    #[serde(rename = "argumentValues")]
    pub arguments: JsValue,
    /// What it returned, kept the same way.
    pub return_values: JsValue,
    /// For each returned value that was cut, a copy cut down to its shape, from which the Builder
    /// suggests its fields.
    #[serde(skip_serializing_if = "JsValue::is_null")]
    pub return_value_samples: JsValue,
    /// The output it left by: "no". Empty when it left by none.
    #[serde(
        rename = "executedPort",
        serialize_with = "port_or_null",
        deserialize_with = "port_or_none"
    )]
    pub execute_port: String,
    /// Why it stopped the run. A step that left by its Error output says why in
    /// `executed_port_reason`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// What the canvas calls that output: "No".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executed_port_title: Option<String>,
    /// What that output is for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executed_port_description: Option<String>,
    /// Whether that output is a case of a Switch / Case, so that its title is the person's own.
    #[serde(skip_serializing_if = "Not::not")]
    pub executed_port_title_is_from_settings: bool,
    /// Why it left by that output, when it says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub executed_port_reason: Option<String>,
    /// The steps that output is connected to; none when it left by none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_steps: Option<Vec<WorkflowStepTraceNextStep>>,
    /// The names of its settings, in the order the Builder lists them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument_names: Option<Vec<WorkflowStepTraceFieldName>>,
    /// The names of what it returns, in the same way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_value_names: Option<Vec<WorkflowStepTraceFieldName>>,
    /// Each setting that reads a step's value or a variable, as it is written. Never a sensitive
    /// one.
    #[serde(skip_serializing_if = "JsValue::is_null")]
    pub argument_templates: JsValue,
    /// What the run noticed about the step that did not stop it.
    #[serde(
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "read_warnings"
    )]
    pub warnings: Vec<WorkflowStepTraceWarning>,
    /// Whether a dry run only said what it would have done.
    #[serde(skip_serializing_if = "Not::not")]
    pub is_dry_run_simulated: bool,
}

impl WorkflowStepTraceEntry {
    /// Takes `texts`, and values marked sensitive, out of what the step was given, gave back and
    /// said, and out of nothing else of it. A secret can be any word, also one the entry is made
    /// of, such as `Success`.
    pub(crate) fn hide(&mut self, sensitive_values: &SensitiveValues, texts: &[String]) {
        for values in [
            &mut self.arguments,
            &mut self.argument_templates,
            &mut self.return_values,
            &mut self.return_value_samples,
        ] {
            let less_sensitive = sensitive_values.redact_carried_values(&*values);
            *values = redact_secrets_from_json(&less_sensitive, texts);
        }
        let warnings = self.warnings.iter_mut().flat_map(|warning| {
            std::iter::once(&mut warning.message).chain(&mut warning.unresolved_references)
        });
        let said = [&mut self.error_message, &mut self.executed_port_reason];
        for text in said.into_iter().flatten().chain(warnings) {
            *text = redact_secrets_from_string(text, texts);
        }
    }
}

/// A step that the output taken is connected to (`WorkflowStepTraceNextStep`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepTraceNextStep {
    /// The step's id: "slack-1".
    pub component_id: String,
    /// What its component is called: "Send Message to Slack".
    pub title: String,
}

/// What the Builder calls a setting or a returned value (`WorkflowStepTraceFieldName`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStepTraceFieldName {
    /// Its id: "request-body".
    pub id: String,
    /// Its name: "Request Body".
    pub name: String,
}

/// A warning about a step, as its trace entry keeps it for the Steps view
/// (`WorkflowStepTraceWarning`): the sentence, and for one about a setting, which setting and
/// the `{{...}}` references in it that did not resolve - what marks the setting Did not resolve.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkflowStepTraceWarning {
    /// What the warning says.
    pub message: String,
    /// The setting it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument_id: Option<String>,
    /// The references in that setting that did not resolve, as written.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unresolved_references: Vec<String>,
}

impl WorkflowStepTraceWarning {
    /// A warning that says `message` and is about no setting.
    pub fn saying(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            ..Self::default()
        }
    }
}

/// No output is `null` on the row.
fn port_or_null<S: Serializer>(port: &str, serializer: S) -> Result<S::Ok, S::Error> {
    Some(port)
        .filter(|port| !port.is_empty())
        .serialize(serializer)
}

fn port_or_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    Option::deserialize(deserializer).map(Option::unwrap_or_default)
}

fn read_warnings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<WorkflowStepTraceWarning>, D::Error> {
    let kept: Vec<Value> = Vec::deserialize(deserializer)?;
    Ok(kept.iter().filter_map(read_warning).collect())
}

/// A kept warning: a sentence, as a trace written before warnings had more kept it, or an object.
fn read_warning(item: &Value) -> Option<WorkflowStepTraceWarning> {
    if let Value::String(message) = item {
        return Some(WorkflowStepTraceWarning::saying(message));
    }
    let references = item.get("unresolvedReferences").and_then(Value::as_array);
    Some(WorkflowStepTraceWarning {
        message: item.get("message")?.as_str()?.to_string(),
        argument_id: item
            .get("argumentId")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        unresolved_references: references
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect(),
    })
}

/// `text` cut to what a trace keeps of one value; none for one that fits.
fn cut_text(text: &str) -> Option<String> {
    let kept = js::utf16_prefix(text, MAX_TRACE_VALUE_LENGTH);
    (kept.len() < text.len()).then(|| format!("{kept}{TRUNCATED_VALUE_SUFFIX}"))
}

/// `text` as a trace keeps it (`truncateTraceValue`).
pub(crate) fn kept_text(text: String) -> String {
    cut_text(&text).unwrap_or(text)
}

/// `values` as a trace keeps them (`truncateTraceValues`), a list or an object that is too long as
/// its JSON, cut; and a sample of each such list and object (`sampleTraceValues`), or null.
pub(crate) fn kept_values(values: &JsValue) -> (JsValue, JsValue) {
    let mut kept = JsObject::new();
    let mut samples = JsObject::new();
    for (name, value) in values.as_object().into_iter().flat_map(JsObject::iter) {
        let cut = match value {
            JsValue::String(text) => cut_text(text),
            JsValue::Array(_) | JsValue::Object(_) => {
                let cut = cut_text(&js_json::stringify(value));
                if let Some(sample) = cut.as_ref().and_then(|_| sample(value)) {
                    samples.insert(name.clone(), sample);
                }
                cut
            }
            _ => None,
        };
        kept.insert(name, cut.map_or_else(|| value.clone(), JsValue::from));
    }
    if samples.is_empty() {
        return (kept.into(), JsValue::Null);
    }
    (kept.into(), samples.into())
}

/// How far a sample is cut down (`TraceSampleLevel`).
#[derive(Clone, Copy)]
struct SampleLevel {
    /// Longer strings are cut, and end in "…".
    max_string_length: usize,
    /// Items kept of each list, from its front.
    max_list_items: usize,
    /// Keys kept of each object.
    max_object_keys: usize,
    /// Below this depth an object is `{}` and a list is `[]`.
    max_depth: usize,
}

const fn level(
    max_string_length: usize,
    max_list_items: usize,
    max_object_keys: usize,
    max_depth: usize,
) -> SampleLevel {
    SampleLevel {
        max_string_length,
        max_list_items,
        max_object_keys,
        max_depth,
    }
}

/// `TRACE_SAMPLE_LEVELS`, the gentlest first.
const SAMPLE_LEVELS: [SampleLevel; 6] = [
    level(120, 2, 200, 8),
    level(60, 1, 100, 6),
    level(30, 1, 60, 6),
    level(16, 1, 40, 5),
    level(8, 1, 25, 4),
    level(0, 1, 15, 3),
];

/// `cutDown`. What stands for a hidden value is never cut: half of it would read as data.
fn cut_down(value: &JsValue, level: SampleLevel, depth: usize) -> JsValue {
    match value {
        JsValue::String(text) => {
            let kept = js::utf16_prefix(text, level.max_string_length);
            if kept.len() == text.len() || text == WORKFLOW_LOG_REDACTED_VALUE {
                value.clone()
            } else {
                format!("{kept}…").into()
            }
        }
        JsValue::Array(_) if depth >= level.max_depth => JsValue::Array(Vec::new()),
        JsValue::Array(items) => {
            let first = items.iter().take(level.max_list_items);
            JsValue::Array(first.map(|item| cut_down(item, level, depth + 1)).collect())
        }
        JsValue::Object(_) if depth >= level.max_depth => JsObject::new().into(),
        JsValue::Object(fields) => {
            let first = fields.iter().take(level.max_object_keys);
            let cut = first.map(|(key, value)| (key, cut_down(value, level, depth + 1)));
            cut.collect::<JsObject>().into()
        }
        other => other.clone(),
    }
}

/// A copy of a list or an object that is too long for a trace, cut down until it fits
/// (`sampleTraceValue`): its keys, the first item of each list and short strings. None when even
/// its keys are too long.
fn sample(value: &JsValue) -> Option<JsValue> {
    SAMPLE_LEVELS
        .iter()
        .map(|level| cut_down(value, *level, 0))
        .find(|cut| cut_text(&js_json::stringify(cut)).is_none())
}

/// The trace of `log` as its row holds it: with whether the run is a dry run, and while it waits,
/// with when it goes on.
pub fn serialize_step_trace(log: &WorkflowLogRecord) -> Value {
    let mut row = json!(log.step_trace);
    if log.is_dry_run {
        row["isDryRun"] = json!(true);
    }
    let waits_until = log
        .resume_at
        .filter(|_| log.workflow_status == WorkflowStatus::Waiting);
    if let Some(at) = waits_until {
        row["resumesAt"] = json!(iso_string(at));
    }
    row
}

/// A run's trace, read from its row.
#[derive(Debug, Default)]
pub struct ParsedStepTrace {
    /// The steps, and what the row says of them all.
    pub steps: WorkflowStepTrace,
    /// Whether the run is a dry run.
    pub is_dry_run: bool,
}

/// Reads a run's trace from its row (`parseTrace`). What does not read as one is empty: runs from
/// before the column have none, and their log tells the same.
pub fn deserialize_step_trace(row: &Value) -> ParsedStepTrace {
    let steps = row.get("steps").unwrap_or(row).as_array();
    let text = |key: &str| {
        let text = row.get(key)?.as_str()?;
        (!text.is_empty()).then(|| text.to_string())
    };
    let is_set = |key: &str| row.get(key) == Some(&Value::Bool(true));
    ParsedStepTrace {
        steps: WorkflowStepTrace {
            steps: steps.into_iter().flatten().filter_map(read_step).collect(),
            is_truncated: is_set("truncated"),
            single_step_component_id: text("singleStepComponentId"),
            run_error_message: text("runErrorMessage"),
        },
        is_dry_run: is_set("isDryRun"),
    }
}

/// A step of a trace. This server's first ones had the step's id under `nodeId`, its component's
/// under `componentId`, and stood in a list of their own.
fn read_step(step: &Value) -> Option<WorkflowStepTraceEntry> {
    let mut step = step.as_object()?.clone();
    if step.contains_key("nodeId") {
        for (was, is) in [
            ("componentId", "metadataId"),
            ("nodeId", "componentId"),
            ("arguments", "argumentValues"),
            ("executePort", "executedPort"),
            ("finishedAt", "completedAt"),
        ] {
            if let Some(value) = step.remove(was) {
                step.insert(is.to_string(), value);
            }
        }
    }
    let step: WorkflowStepTraceEntry = serde_json::from_value(step.into()).ok()?;
    (!step.node_id.is_empty()).then_some(step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::WorkflowRunAs;

    fn log_of(steps: Vec<WorkflowStepTraceEntry>) -> WorkflowLogRecord {
        let now = Utc::now();
        WorkflowLogRecord {
            id: "log-1".to_string(),
            project_id: "proj-1".to_string(),
            workflow_id: "wf-1".to_string(),
            workflow_status: WorkflowStatus::Success,
            logs: String::new(),
            step_trace: steps.into_iter().collect(),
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

    /// A short value is kept as it is. A long text is cut, and a long list or object is cut as
    /// its JSON, beside which a sample has its fields.
    #[test]
    fn a_long_value_is_kept_cut_with_a_sample_of_its_fields() {
        let long = "x".repeat(700_000);
        let list = vec![json!({ "name": "a", "id": 1 }); 20_000];
        let (kept, samples) = kept_values(
            &json!({ "said": long, "list": list, "short": ["y", { "a": null }], "matched": true })
                .into(),
        );
        assert_eq!(kept["short"], json!(["y", { "a": null }]));
        assert_eq!(kept["matched"], json!(true));
        let cut = format!(
            "{}{TRUNCATED_VALUE_SUFFIX}",
            &long[..MAX_TRACE_VALUE_LENGTH]
        );
        assert_eq!(kept["said"], json!(cut));
        let listed = json!(list).to_string();
        let cut = format!(
            "{}{TRUNCATED_VALUE_SUFFIX}",
            &listed[..MAX_TRACE_VALUE_LENGTH]
        );
        assert_eq!(kept["list"], json!(cut));
        let two = json!([{ "name": "a", "id": 1 }, { "name": "a", "id": 1 }]);
        assert_eq!(samples, json!({ "list": two }));

        // A length is one in JavaScript, where one of these characters counts as two.
        let just_fits = "😀".repeat(MAX_TRACE_VALUE_LENGTH / 2);
        assert_eq!(kept_text(just_fits.clone()), just_fits);
        assert_eq!(
            kept_text(format!("{just_fits}!")),
            format!("{just_fits}{TRUNCATED_VALUE_SUFFIX}")
        );
        let (kept, samples) = kept_values(&json!("no fields").into());
        assert_eq!(kept, json!({}));
        assert!(samples.is_null());
    }

    /// A step Node's runner recorded is written back as it was. What the run hides is taken out
    /// of what the step was given, gave back and said, and out of nothing else of it.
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
            "argumentNames": [{ "id": "say", "name": "hunter2" }],
            "returnValues": { "request-body": "[\"hunter2\"… (truncated)" },
            "returnValueNames": [],
            "returnValueSamples": { "request-body": ["hunter2"] },
            "executedPort": "success",
            "executedPortTitle": "Success",
            "executedPortTitleIsFromSettings": true,
            "executedPortDescription": "It went well.",
            "executedPortReason": "It said hunter2.",
            "nextSteps": [{ "componentId": "log-1", "title": "Log" }],
            "warnings": [
                { "message": "No hunter2.", "argumentId": "say",
                  "unresolvedReferences": ["{{hunter2}}"] },
            ],
            "isDryRunSimulated": true,
        });
        let trace = json!({
            "steps": [step],
            "truncated": true,
            "singleStepComponentId": "webhook-1",
            "runErrorMessage": "No time left for hunter2.",
        });
        let mut log = log_of(Vec::new());
        log.step_trace = deserialize_step_trace(&trace).steps;
        assert_eq!(serialize_step_trace(&log), trace);

        let texts = ["hunter2".to_string(), "Success".to_string()];
        log.step_trace.hide(&SensitiveValues::new(), &texts);
        let mut expected = trace;
        for (said, less_its_secrets) in [
            ("/steps/0/argumentValues/say", "[REDACTED], [REDACTED]"),
            (
                "/steps/0/argumentTemplates/say",
                "{{global.variables.word}}, [REDACTED]",
            ),
            (
                "/steps/0/returnValues/request-body",
                "[\"[REDACTED]\"… (truncated)",
            ),
            ("/steps/0/returnValueSamples/request-body/0", "[REDACTED]"),
            ("/steps/0/executedPortReason", "It said [REDACTED]."),
            ("/steps/0/warnings/0/message", "No [REDACTED]."),
            (
                "/steps/0/warnings/0/unresolvedReferences/0",
                "{{[REDACTED]}}",
            ),
            ("/runErrorMessage", "No time left for [REDACTED]."),
        ] {
            *expected.pointer_mut(said).ok_or(said)? = json!(less_its_secrets);
        }
        assert_eq!(serialize_step_trace(&log), expected);
        Ok(())
    }

    #[test]
    fn a_step_is_written_as_the_steps_view_reads_it() {
        let started_at = Utc::now();
        let entry = WorkflowStepTraceEntry {
            node_id: "api-get-1".to_string(),
            component_id: "api-get".to_string(),
            title: "API Get (JSON)".to_string(),
            status: "Success".to_string(),
            execute_port: "success".to_string(),
            arguments: json!({ "url": "https://example.com" }).into(),
            return_values: json!({ "response-status": 200 }).into(),
            warnings: vec![WorkflowStepTraceWarning::saying("Empty value: foo")],
            started_at,
            completed_at: started_at,
            ..Default::default()
        };
        let row = serialize_step_trace(&log_of(vec![entry]));
        let at = iso_string(started_at);
        assert_eq!(
            row,
            json!({ "steps": [{
                "componentId": "api-get-1",
                "metadataId": "api-get",
                "title": "API Get (JSON)",
                "status": "Success",
                "startedAt": at,
                "completedAt": at,
                "durationInMs": 0,
                "argumentValues": { "url": "https://example.com" },
                "returnValues": { "response-status": 200 },
                "executedPort": "success",
                "warnings": [{ "message": "Empty value: foo" }],
            }] })
        );
        let read = deserialize_step_trace(&row).steps;
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].node_id, "api-get-1");
        assert_eq!(read[0].component_id, "api-get");
        assert_eq!(read[0].execute_port, "success");
        assert_eq!(
            read[0].warnings,
            [WorkflowStepTraceWarning::saying("Empty value: foo")]
        );
    }

    #[test]
    fn a_warning_about_a_setting_names_it_and_its_unresolved_references() {
        let warning = WorkflowStepTraceWarning {
            message: "{{local.x}} in \"url\" did not resolve to anything.".to_string(),
            argument_id: Some("url".to_string()),
            unresolved_references: vec!["{{local.x}}".to_string()],
        };
        let written = json!(warning);
        assert_eq!(
            written,
            json!({
                "message": "{{local.x}} in \"url\" did not resolve to anything.",
                "argumentId": "url",
                "unresolvedReferences": ["{{local.x}}"],
            })
        );
        assert_eq!(read_warning(&written), Some(warning));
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
    fn a_trace_keeps_its_last_hundred_steps() {
        let steps = (0..105).map(|index| WorkflowStepTraceEntry {
            node_id: format!("step-{index}"),
            ..Default::default()
        });
        let mut log = log_of(steps.collect());
        log.is_dry_run = true;
        let row = serialize_step_trace(&log);
        assert_eq!(row["truncated"], true);
        assert_eq!(row["isDryRun"], true);
        assert_eq!(row["steps"].as_array().map(Vec::len), Some(MAX_TRACE_STEPS));
        assert_eq!(row["steps"][0]["componentId"], "step-5");
        assert_eq!(row["steps"][99]["componentId"], "step-104");

        // A run that goes on after a sleep still says that older steps are left out.
        let read = deserialize_step_trace(&row);
        assert!(read.is_dry_run);
        assert_eq!(json!(read.steps)["truncated"], true);
    }

    #[test]
    fn malformed_step_trace_returns_empty() {
        for row in [json!({ "steps": 1 }), json!([5, "a", null]), Value::Null] {
            assert!(deserialize_step_trace(&row).steps.is_empty(), "{row}");
        }
    }

    #[test]
    fn a_sample_is_cut_down_until_it_fits() {
        // Lists in lists, and a text that says it was hidden, which is never cut.
        let mut deep = json!([WORKFLOW_LOG_REDACTED_VALUE, "long".repeat(500)]);
        for _ in 0..10 {
            deep = json!([deep, { "k": "v".repeat(300) }]);
        }
        let (kept, samples) = kept_values(&json!({ "deep": deep, "text": "scalar" }).into());
        assert!(kept["deep"]
            .as_str()
            .is_some_and(|kept| kept.ends_with(TRUNCATED_VALUE_SUFFIX)));
        assert_eq!(samples["deep"].as_array().map(<[JsValue]>::len), Some(2));
        assert_eq!(samples.as_object().map(JsObject::len), Some(1));

        let hidden = json!({ "token": WORKFLOW_LOG_REDACTED_VALUE, "body": "b".repeat(5_000) });
        let (_, samples) = kept_values(&json!({ "answer": hidden }).into());
        assert_eq!(samples["answer"]["token"], WORKFLOW_LOG_REDACTED_VALUE);
        assert_eq!(
            samples["answer"]["body"],
            json!(format!("{}…", "b".repeat(120)))
        );

        // One whose keys alone are too long has no sample.
        let keys: serde_json::Map<String, Value> = (0..25)
            .map(|index| (format!("{}_{index}", "k".repeat(300)), json!(1)))
            .collect();
        let (_, samples) = kept_values(&json!({ "keys": keys }).into());
        assert!(samples.is_null());
    }

    #[test]
    fn a_waiting_run_says_when_it_goes_on_and_an_old_trace_is_read() {
        let now = Utc::now();
        let mut waiting = log_of(vec![WorkflowStepTraceEntry {
            node_id: "sleep-1".to_string(),
            status: "Success".to_string(),
            is_dry_run_simulated: true,
            error_message: Some("note".to_string()),
            ..Default::default()
        }]);
        waiting.resume_at = Some(now);
        assert_eq!(serialize_step_trace(&waiting)["resumesAt"], Value::Null);
        waiting.workflow_status = WorkflowStatus::Waiting;
        let row = serialize_step_trace(&waiting);
        assert_eq!(row["resumesAt"], json!(iso_string(now)));
        assert_eq!(row["steps"][0]["isDryRunSimulated"], true);
        assert_eq!(row["steps"][0]["executedPort"], Value::Null);
        assert_eq!(row["steps"][0]["errorMessage"], "note");
        assert!(deserialize_step_trace(&row).steps[0].is_dry_run_simulated);

        // The first shape this server wrote, on its own and in a trace.
        let old = json!({
            "nodeId": "n1",
            "componentId": "log",
            "status": "Error",
            "arguments": { "value": "v" },
            "returnValues": {},
            "executePort": "error",
            "errorMessage": "boom",
            "finishedAt": "2026-10-01T09:00:00Z",
        });
        for row in [json!([old]), json!({ "steps": [old] })] {
            let read = deserialize_step_trace(&row).steps;
            assert_eq!(read.len(), 1, "{row}");
            assert_eq!(read[0].node_id, "n1");
            assert_eq!(read[0].component_id, "log");
            assert_eq!(read[0].arguments, json!({ "value": "v" }));
            assert_eq!(read[0].execute_port, "error");
            assert_eq!(read[0].error_message.as_deref(), Some("boom"));
        }
    }
}
