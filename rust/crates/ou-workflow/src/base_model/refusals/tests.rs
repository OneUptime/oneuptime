use async_trait::async_trait;
use serde_json::{json, Map, Value};

use super::*;
use crate::base_model::{run_base_model_component, ERROR_RUNNING_COMPONENT};
use crate::components::BaseModelStore;
use crate::principal::RunAsGrant;
use crate::step_log::StepLog;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const LABEL: &str = "22222222-2222-4222-8222-222222222222";
/// What a person who may not make a label is told.
const ASK: &str = "You do not have permission to create labels. Ask a Project Owner.";

/// A run that acts as `run_as`, or as the custom role `role`.
fn run_as(run_as: RunAsKind, role: Option<&str>) -> RunPrincipal {
    RunPrincipal {
        project_id: PROJECT.to_string(),
        grant: Some(RunAsGrant {
            run_as,
            custom_role_name: role.map(str::to_string),
            ..RunAsGrant::default()
        }),
        ..RunPrincipal::default()
    }
}

/// A store that refuses whatever it is asked.
#[derive(Debug)]
struct Refuses(WorkflowError);

#[async_trait]
impl BaseModelStore for Refuses {
    async fn is_private_record(&self, _: &str, _: &str) -> bool {
        false
    }

    async fn create_one(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        Err(self.0.clone())
    }

    async fn find_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: Option<&Map<String, Value>>,
        _: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        Err(self.0.clone())
    }

    async fn update_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: &Map<String, Value>,
        _: usize,
        _: usize,
    ) -> Result<usize, WorkflowError> {
        Err(self.0.clone())
    }

    async fn delete_many(
        &self,
        _: &str,
        _: &RunPrincipal,
        _: &Map<String, Value>,
        _: usize,
        _: usize,
    ) -> Result<usize, WorkflowError> {
        Err(self.0.clone())
    }
}

/// What the log says after "Error running component" when the store refuses the component of
/// `table` with `error`: its Error output has the same as its reason.
async fn said_of(
    table: &str,
    component_id: &str,
    settings: Value,
    error: WorkflowError,
) -> Result<Vec<String>, WorkflowError> {
    let settings = settings.as_object().cloned().unwrap_or_default();
    let principal = run_as(RunAsKind::Default, None);
    let mut logs = StepLog::default();
    let outcome = run_base_model_component(
        component_id,
        table,
        &settings,
        &Refuses(error),
        &principal,
        &mut logs,
    )
    .await?;
    let said = logs.to_vec();
    let [first, reason @ ..] = said.as_slice() else {
        return Ok(said);
    };
    assert_eq!(first, ERROR_RUNNING_COMPONENT);
    assert_eq!(outcome.execute_port, "error");
    assert_eq!(outcome.execute_port_reason, Some(reason.join(" ")));
    Ok(reason.to_vec())
}

fn column_refused(column: &str) -> WorkflowError {
    WorkflowError::ColumnRefused {
        column: column.to_string(),
        message: format!("User is not allowed to create on {column} column of Incident."),
    }
}

#[test]
fn a_refusal_says_which_step_it_was_and_what_it_was_held_to() {
    let admin = run_as(RunAsKind::Default, None);
    let owner = run_as(RunAsKind::ProjectOwner, None);
    let role = run_as(RunAsKind::CustomRole, Some("Responders"));
    let nameless = run_as(RunAsKind::CustomRole, None);
    let ask = || WorkflowError::NotAuthorized(ASK.to_string());
    let step = "\"Create One Label\"";
    for (principal, error, said) in [
        (
            &admin,
            ask(),
            format!("{step} was refused. Workflow steps can do only what a Project Admin of this project can do: {ASK}"),
        ),
        (
            &owner,
            ask(),
            format!("{step} was refused. This workflow runs as Project Owner, so its steps can do only what a Project Owner of this project can do: {ASK}"),
        ),
        (
            &role,
            ask(),
            format!("{step} was refused. This workflow runs as the custom role \"Responders\", so its steps can do only what that role allows: {ASK}"),
        ),
        (
            &nameless,
            ask(),
            format!("{step} was refused. This workflow runs as a custom role, so its steps can do only what that role allows: {ASK}"),
        ),
        (
            &admin,
            column_refused("slug"),
            format!("{step} was refused. Workflow steps can do only what a Project Admin of this project can do: User is not allowed to create on slug column of Incident."),
        ),
        (
            &role,
            WorkflowError::StepRefused("A person has to make this change.".to_string()),
            format!("{step} was refused. A person has to make this change."),
        ),
        (
            &admin,
            WorkflowError::PaymentRequired("Labels need the Growth plan.".to_string()),
            format!("{step} was refused because of this project's plan: Labels need the Growth plan."),
        ),
        (
            &admin,
            WorkflowError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()),
            format!("{step} did not run: {PLAN_UNKNOWN_MESSAGE}"),
        ),
    ] {
        assert_eq!(describe("Create One Label", principal, &error), Some(said));
    }
    // Any other failure is told as it is.
    for error in [
        WorkflowError::BadData("Name is required.".to_string()),
        WorkflowError::Internal("the database is down".to_string()),
    ] {
        assert_eq!(describe("Create One Label", &role, &error), None);
        assert_eq!(
            why_it_failed("Create One Label", &role, &error),
            error.to_string()
        );
    }
}

/// Every step says it in the run's log, and gives it as the reason of its Error output.
#[tokio::test]
async fn every_refused_step_says_so_in_the_log_and_on_its_error_output() -> Result<(), WorkflowError>
{
    let query = json!({ "name": "a" });
    for (action, title, settings) in [
        (
            "find-one",
            "Find One Label",
            json!({ "query": query, "select": { "name": true } }),
        ),
        (
            "find-many",
            "Find Many Labels",
            json!({ "query": query, "select": { "name": true } }),
        ),
        ("create-one", "Create One Label", json!({ "json": query })),
        (
            "create-many",
            "Create Many Labels",
            json!({ "json-array": [query] }),
        ),
        (
            "update-one",
            "Update One Label",
            json!({ "query": query, "data": query }),
        ),
        (
            "update-many",
            "Update Many Labels",
            json!({ "query": query, "data": query }),
        ),
        ("delete-one", "Delete One Label", json!({ "query": query })),
        (
            "delete-many",
            "Delete Many Labels",
            json!({ "query": query }),
        ),
    ] {
        let refused = WorkflowError::NotAuthorized(ASK.to_string());
        let said = said_of("Label", &format!("label-{action}"), settings, refused).await?;
        assert_eq!(
            said,
            [format!("\"{title}\" was refused. Workflow steps can do only what a Project Admin of this project can do: {ASK}")]
        );
    }
    Ok(())
}

/// A trigger that reads fields to pass on has no Error output: the run stops with the same words,
/// which the run writes to its log.
#[tokio::test]
async fn a_refused_trigger_stops_the_run_with_the_same_words() {
    let settings = json!({ "_id": LABEL, "select": { "name": true } });
    let stopped = |error| said_of("Label", "label-on-update", settings.clone(), error);
    assert_eq!(
        stopped(WorkflowError::NotAuthorized(ASK.to_string())).await,
        Err(WorkflowError::BadData(format!(
            "\"On Update Label\" was refused. Workflow steps can do only what a Project Admin of this project can do: {ASK}"
        )))
    );
    let down = WorkflowError::Internal("the database is down".to_string());
    assert_eq!(stopped(down.clone()).await, Err(down));
}

/// After a key that is no column come the columns there are, whichever of the step's settings
/// holds it, written as an object or as text.
#[tokio::test]
async fn a_key_that_is_no_column_is_followed_by_the_columns_there_are() -> Result<(), WorkflowError>
{
    let label = Table::find("Label").ok_or(WorkflowError::NotFound("Label".to_string()))?;
    let tip = format!(
        "Tip: \"titel\" is not a column on Label. Check every key in this component's Query, Select and Data arguments. Columns you can use: {}.",
        label.describe_columns()
    );
    assert!(tip.contains(" name, "), "{tip}");
    let unknown = "Unknown update column 'titel' on Label.";
    for settings in [
        json!({ "query": { "name": "a" }, "data": { "color": "#fff", "titel": "x" } }),
        json!({ "query": { "titel": "a" }, "data": "{ \"color\": \"#fff\" }" }),
        json!({ "query": "{ \"name\": \"a\" }", "data": "{ \"titel\": \"x\" }" }),
    ] {
        let refused = WorkflowError::BadData(unknown.to_string());
        let said = said_of("Label", "label-update-one", settings, refused).await?;
        assert_eq!(said, [unknown, &tip]);
    }
    // Bad data of another kind says nothing of the columns, whatever else the settings hold.
    let other = "Color must be a color.";
    let settings = json!({ "query": { "name": "a" }, "data": { "color": "x", "titel": "x" } });
    let refused = WorkflowError::BadData(other.to_string());
    let said = said_of("Label", "label-update-one", settings, refused).await?;
    assert_eq!(said, [other]);
    Ok(())
}

/// Create One has a setting for the template an incident is declared from. Create Many has none.
#[tokio::test]
async fn an_incidents_template_in_json_object_is_pointed_at_its_setting(
) -> Result<(), WorkflowError> {
    let record = json!({ "title": "Down", "createdIncidentTemplateId": LABEL });
    let refused = || column_refused("createdIncidentTemplateId");
    let one = json!({ "json": record });
    let said = said_of("Incident", "incident-create-one", one.clone(), refused()).await?;
    assert_eq!(
        said,
        [
            "\"Create One Incident\" was refused. Workflow steps can do only what a Project Admin of this project can do: User is not allowed to create on createdIncidentTemplateId column of Incident.",
            "Tip: to declare the Incident from a template, pick the template under Incident Template on this step, and take \"createdIncidentTemplateId\" out of JSON Object."
        ]
    );
    let many = json!({ "json-array": [record] });
    let said = said_of("Incident", "incident-create-many", many, refused()).await?;
    assert_eq!(said.len(), 1, "{said:?}");
    let slug = column_refused("slug");
    let said = said_of("Incident", "incident-create-one", one, slug).await?;
    assert_eq!(said.len(), 1, "{said:?}");
    Ok(())
}
