//! What a run writes down about its steps for whoever reads it: the lines of its log
//! (`RunWorkflow.log`) and the entries of its trace (`recordStep`).

use std::borrow::Cow;
use std::collections::HashSet;

use chrono::Utc;
use ou_config::js_json::{JsObject, JsValue};
use serde_json::Value;

use super::{names, RunStep, RunSteps, WorkflowRunState, ERROR_PORT};
use crate::builder::out_ports::{is_out_port_from_settings, port_taken};
use crate::builder::template_syntax::find_template_placeholders;
use crate::components::{ComponentDescriptor, ComponentRunOutcome};
use crate::js;
use crate::redaction::{
    get_secret_values_for_redaction, redact_secrets_from_json, redact_secrets_from_string,
    redact_sensitive_fields,
};
use crate::step_trace::{
    kept_text, kept_values, WorkflowStepTraceEntry, WorkflowStepTraceFieldName,
    WorkflowStepTraceNextStep,
};
use crate::types::{WorkflowError, WorkflowStatus};

impl WorkflowRunState<'_> {
    /// Writes a line to the run's log.
    pub(super) fn say(&mut self, text: &str) {
        self.log.say(Utc::now(), text, &self.hidden);
    }

    /// Writes a step's settings, or what it returned, to the run's log, as [`Self::shown`] gives
    /// them.
    pub(super) fn say_values(&mut self, shown: &JsValue) {
        self.log.say_values(Utc::now(), shown);
    }

    /// Hides from now on what `returned` holds that the component marks sensitive.
    pub(super) fn carry_sensitive(&mut self, desc: &ComponentDescriptor, returned: &JsValue) {
        self.sensitive_values
            .carry(returned, &names(&desc.sensitive_return_value_ids));
        self.hide_all_known();
    }

    /// Hides from now on every secret and sensitive value the run knows of by now.
    pub(super) fn hide_all_known(&mut self) {
        let sensitive = self.sensitive_values.texts();
        let known = self.secrets.iter().chain(&sensitive);
        self.hidden = get_secret_values_for_redaction(known.map(String::as_str));
    }

    /// A step's settings, or what it returned, as the run may write them: without the ones that
    /// are sensitive, and without what is hidden.
    pub(super) fn shown(&self, values: &JsValue, sensitive_ids: &[&str]) -> JsValue {
        let without_fields = redact_sensitive_fields(values, sensitive_ids);
        let without_carried = self.sensitive_values.redact_carried_values(&without_fields);
        drop(without_fields);
        redact_secrets_from_json(&without_carried, &self.hidden)
    }

    /// `text` as the trace keeps it.
    fn kept(&self, text: &str) -> String {
        kept_text(redact_secrets_from_string(text, &self.hidden))
    }

    /// The trace's entry of a step that starts now.
    pub(super) fn entry_of(&self, step: &RunStep<'_>) -> WorkflowStepTraceEntry {
        let name_of = |id: &String, name: &String| WorkflowStepTraceFieldName {
            id: id.clone(),
            name: name.clone(),
        };
        let settings = step.component.arguments.iter();
        let returns = step.component.return_values.iter();
        WorkflowStepTraceEntry {
            node_id: step.node.id.clone(),
            component_id: step.node.component_id.clone(),
            title: step.component.title.clone(),
            status: "Success".to_string(),
            started_at: Utc::now(),
            arguments: JsObject::new().into(),
            return_values: JsObject::new().into(),
            argument_names: Some(settings.map(|of| name_of(&of.id, &of.name)).collect()),
            return_value_names: Some(returns.map(|of| name_of(&of.id, &of.name)).collect()),
            argument_templates: self.templates_of(step),
            is_dry_run_simulated: self.req.is_dry_run && !step.desc.is_dry_run_executable,
            ..WorkflowStepTraceEntry::default()
        }
    }

    /// Each setting of a step that reads a step's value or a variable, as it is written
    /// (`getArgumentTemplates`). Never a sensitive one, which can hold a secret beside the
    /// reference.
    fn templates_of(&self, step: &RunStep<'_>) -> JsValue {
        let mut templates = JsObject::new();
        for setting in &step.component.arguments {
            let written = step.node.arguments.get(&setting.id);
            let text = match written {
                Some(Value::String(text)) => Cow::Borrowed(text.as_str()),
                Some(list @ (Value::Array(_) | Value::Object(_))) => {
                    Cow::Owned(js::json_stringify(list))
                }
                _ => continue,
            };
            let is_sensitive = step.desc.sensitive_argument_ids.contains(&setting.id);
            if !is_sensitive && !find_template_placeholders(&text).is_empty() {
                templates.insert(
                    setting.id.clone(),
                    written.map(JsValue::from).unwrap_or_default(),
                );
            }
        }
        if templates.is_empty() {
            return JsValue::Null;
        }
        let shown = redact_secrets_from_json(&templates.into(), &self.hidden);
        kept_values(&shown).0
    }

    /// Notes by which output a step left, and why, as its card on the canvas has it. `settings`
    /// are what it ran with.
    pub(super) fn record_port(
        &self,
        step: &RunStep<'_>,
        run: &RunSteps<'_>,
        entry: &mut WorkflowStepTraceEntry,
        outcome: &ComponentRunOutcome,
        settings: &JsObject,
    ) {
        let id = outcome.execute_port.as_str();
        // An approval that is waited for has left by none.
        if id.is_empty() {
            return;
        }
        let came_to = || settings.clone().into();
        let port = port_taken(step.component, &step.node.arguments, came_to, id);
        let mut why = outcome.execute_port_reason.as_deref();
        if id == ERROR_PORT {
            entry.status = "Error".to_string();
            let returned = outcome.return_values.get("error");
            why = why.or_else(|| returned.and_then(JsValue::as_str));
        }
        let mut next = self.workflow.graph.outgoing_targets(&step.node.id, id);
        let mut seen = HashSet::new();
        next.retain(|node_id| seen.insert(node_id.clone()));
        let title_of = |node_id: &String| run.by_id.get(node_id).map(|step| &step.component.title);

        entry.execute_port = port.id;
        entry.executed_port_title = Some(port.title);
        entry.executed_port_description =
            Some(port.description).filter(|description| !description.is_empty());
        entry.executed_port_title_is_from_settings = is_out_port_from_settings(step.component, id);
        entry.executed_port_reason = why.map(|why| self.kept(why));
        let next = next.into_iter().map(|node_id| WorkflowStepTraceNextStep {
            title: title_of(&node_id).unwrap_or(&node_id).clone(),
            component_id: node_id,
        });
        entry.next_steps = Some(next.collect());
    }

    /// Adds a step that has ended to the run's trace: with `error`, it stops the run.
    pub(super) fn record(
        &mut self,
        mut entry: WorkflowStepTraceEntry,
        error: Option<&WorkflowError>,
    ) {
        if let Some(error) = error {
            entry.status = "Error".to_string();
            entry.error_message = Some(self.kept(&error.to_string()));
        }
        entry.completed_at = Utc::now();
        let (started, ended) = (entry.started_at, entry.completed_at);
        entry.duration_in_ms = ended.timestamp_millis() - started.timestamp_millis();
        self.trace.push(entry);
    }

    /// Ends the run with `error`. Its trace says why once: on the step that stopped it, or for the
    /// whole run when no step did (`recordRunFailure`).
    pub(super) fn fail(&mut self, error: &WorkflowError) {
        let message = error.to_string();
        self.say(&message);
        let last = self.trace.last();
        if last.and_then(|step| step.error_message.as_ref()).is_none() {
            self.trace.run_error_message = Some(self.kept(&message));
        }
        self.final_status = WorkflowStatus::Error;
        if matches!(error, WorkflowError::Timeout(_)) {
            self.say("Workflow Timed out.");
            self.final_status = WorkflowStatus::Timeout;
        }
    }

    /// Puts the run's log and trace on its row, without what is hidden by now: a line may be older
    /// than what the run knows to be secret (`cleanLogs`).
    pub(super) fn write_down(&mut self) {
        self.log_record.logs = self.log.text(&self.hidden);
        self.trace.hide(&self.sensitive_values, &self.hidden);
        self.log_record.step_trace = self.trace.clone();
    }
}
