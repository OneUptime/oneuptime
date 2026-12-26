//! What a run says of a step the database refused (`LogComponentError.ts`): which step it was, and
//! what held it back, before the refusal's own reason; then what whoever built the workflow can do
//! about it.
//!
//! A step does not act as the person who built it, but as a Project Admin, or as what the workflow
//! runs as. The refusal's own words are those a person gets, and tell even a Project Owner to ask
//! a Project Owner.

#[cfg(test)]
mod tests;

use ou_db_pg::PLAN_UNKNOWN_MESSAGE;
use serde_json::{Map, Value};

use super::{base_model_descriptors_for_table, entries_of, Step, Table};
use crate::json_tolerant::parse_tolerant_json;
use crate::principal::{RunAsKind, RunPrincipal};
use crate::run_as;
use crate::types::WorkflowError;

/// The column an incident keeps its template in, which OneUptime alone writes.
const TEMPLATE_COLUMN: &str = "createdIncidentTemplateId";

/// The title of the component `component_id` of `table`, as the builder shows it.
pub(super) fn title_of(component_id: &str, table: Table) -> String {
    base_model_descriptors_for_table(table.descriptor)
        .into_iter()
        .find(|component| component.id == component_id)
        .map_or_else(|| component_id.to_string(), |component| component.title)
}

/// What is said when `error` refuses the step titled `title` ("Create One Label") of a run of
/// `principal` (`describeRefusal`). None for any other failure.
pub(super) fn describe(
    title: &str,
    principal: &RunPrincipal,
    error: &WorkflowError,
) -> Option<String> {
    Some(match error {
        WorkflowError::NotAuthorized(reason) if reason == PLAN_UNKNOWN_MESSAGE => {
            format!("\"{title}\" did not run: {reason}")
        }
        WorkflowError::PaymentRequired(reason) => {
            format!("\"{title}\" was refused because of this project's plan: {reason}")
        }
        WorkflowError::StepRefused(reason) => format!("\"{title}\" was refused. {reason}"),
        WorkflowError::NotAuthorized(reason)
        | WorkflowError::ColumnRefused {
            message: reason, ..
        } => format!("\"{title}\" was refused. {}: {reason}", ceiling(principal)),
        _ => return None,
    })
}

/// Why the step titled `title` failed: [`describe`] when it was refused, else `error` as it is.
pub(crate) fn why_it_failed(
    title: &str,
    principal: &RunPrincipal,
    error: &WorkflowError,
) -> String {
    describe(title, principal, error).unwrap_or_else(|| error.to_string())
}

/// The most a step of the run can do (`describeStepCeiling`).
fn ceiling(principal: &RunPrincipal) -> String {
    let grant = principal.grant().unwrap_or_default();
    let runs_as = run_as::describe(grant.run_as, grant.custom_role_name.as_deref());
    match grant.run_as {
        RunAsKind::Default => {
            "Workflow steps can do only what a Project Admin of this project can do".to_string()
        }
        RunAsKind::ProjectOwner => format!(
            "This workflow runs as {runs_as}, so its steps can do only what a Project Owner of this project can do"
        ),
        RunAsKind::CustomRole => {
            format!("This workflow runs as {runs_as}, so its steps can do only what that role allows")
        }
    }
}

/// What to change in the step's settings `args`, where `error` is about one of them: a key of its
/// Query or its Data that is no column (`buildColumnHint`; a select's refusal lists the columns
/// itself), or an incident's template that Create One is given in JSON Object, where no caller may
/// write it, and not in the setting for it (`buildTemplateColumnHint`).
pub(super) fn tip(
    step: Step,
    table: Table,
    args: &Map<String, Value>,
    error: &WorkflowError,
) -> Option<String> {
    let record = table.singular_or("record");
    match error {
        WorkflowError::ColumnRefused { column, .. } => {
            let is_template =
                step == Step::CreateOne && table.name() == "Incident" && column == TEMPLATE_COLUMN;
            is_template.then(|| format!(
                "Tip: to declare the {record} from a template, pick the template under Incident Template on this step, and take \"{TEMPLATE_COLUMN}\" out of JSON Object."
            ))
        }
        WorkflowError::BadData(reason) => {
            let key = ["query", "data"]
                .into_iter()
                .filter_map(|setting| args.get(setting))
                .flat_map(keys_in)
                .find(|key| !table.is_column(key) && reason.contains(key.as_str()))?;
            Some(format!(
                "Tip: \"{key}\" is not a column on {record}. Check every key in this component's Query, Select and Data arguments. Columns you can use: {}.",
                table.describe_columns()
            ))
        }
        _ => None,
    }
}

/// The keys of a setting that is a JSON object, or text of one.
fn keys_in(setting: &Value) -> Vec<String> {
    let object = match setting {
        Value::String(text) => parse_tolerant_json(text).unwrap_or_default(),
        other => other.clone(),
    };
    entries_of(object).into_iter().map(|(key, _)| key).collect()
}
