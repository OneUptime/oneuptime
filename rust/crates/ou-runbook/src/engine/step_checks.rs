//! What a step needs before its job is sent (Node's `StepExecutors.ts`). A step that lacks it
//! fails at once and says what to do, instead of waiting for a Runner that could not carry it out
//! either.

use super::*;
use crate::js_json::js_text_or_empty;
use crate::kubectl_policy::js_trim;
use crate::variables::{
    get_runbook_job_secret_fields, get_runbook_job_variable_references, get_ssh_host_key_problem,
    parse_single_runbook_variable_reference, payload_str, RunbookVariableProblem,
    RunbookVariableProblemReason, RunbookVariableReference, REMOVED_CREDENTIAL_STEP_REFUSAL,
};

/// Why a step cannot be carried out as it is written, whichever Runner takes it.
pub(super) fn refusal_of_step(step_type: RunbookStepType, payload: &Value) -> Option<String> {
    let text = |field| js_trim(payload_str(payload, field));
    let has_no_script = text("script").is_empty();
    let refused = |why: &str| Some(why.to_string());
    match step_type {
        RunbookStepType::Ssh | RunbookStepType::Kubernetes
            if has_no_script && !text("credentialId").is_empty() =>
        {
            refused(REMOVED_CREDENTIAL_STEP_REFUSAL)
        }
        RunbookStepType::Ssh => {
            if text("host").is_empty() || text("username").is_empty() {
                return refused("This SSH step has no machine to sign in to. Open the step and fill in SSH to, as user@host.");
            }
            if text("signIn").is_empty() {
                return refused("This step has no key or password to sign in with. Open the step and pick the secret variable that holds it.");
            }
            refusal_of_secret_field(text("signIn"), "key or password to sign in with")
                .or_else(|| refusal_of_secret_field(text("passphrase"), "key passphrase"))
                .or_else(|| {
                    has_no_script.then(|| "This SSH step has no script to run.".to_string())
                })
                // Read as text whatever it is: a machine whose key was to be checked is never
                // signed in to without it.
                .or_else(|| {
                    get_ssh_host_key_problem(js_trim(&js_text_or_empty(payload.get("hostKey"))))
                })
        }
        RunbookStepType::Kubernetes => refusal_of_secret_field(text("kubeconfig"), "kubeconfig")
            .or_else(|| {
                has_no_script.then(|| "This kubectl step has no script to run.".to_string())
            }),
        _ => None,
    }
}

/// Why a field that takes a secret holds something else than one variable. An empty one is no
/// matter here.
fn refusal_of_secret_field(field: &str, what: &str) -> Option<String> {
    let is_fine = field.is_empty() || parse_single_runbook_variable_reference(field).is_some();
    (!is_fine).then(|| {
        format!("This step's {what} is not one secret variable. Open the step and pick a secret variable.")
    })
}

impl RunbookExecutionEngine {
    /// The variables that are kept under the names a step gives, of its project and of its
    /// runbook.
    pub(crate) async fn read_named_variables(
        &self,
        project_id: Uuid,
        runbook_id: Option<Uuid>,
        references: &[RunbookVariableReference],
    ) -> Result<Vec<RunbookVariableRecord>, PgRunbookStoreError> {
        let mut records = match self.attached_pg_store() {
            Some(store) => {
                store
                    .load_runbook_variables(project_id, runbook_id, references)
                    .await?
            }
            None => Vec::new(),
        };
        let read: HashSet<Uuid> = records.iter().map(|record| record.id).collect();
        let in_memory = self.get_runbook_variables_for_project(project_id);
        records.extend(
            in_memory
                .into_iter()
                .filter(|record| !read.contains(&record.id)),
        );
        Ok(records)
    }

    /// Why a step cannot have the variables it names: one that is gone or has no value, or a plain
    /// one where a secret belongs. Whether its Runner may have a secret is said when a Runner
    /// takes the job.
    pub(super) async fn refusal_of_variables(
        &self,
        job: &RunnerJob,
        runbook_id: Uuid,
    ) -> Result<Option<String>, EngineError> {
        let references = get_runbook_job_variable_references(job);
        if references.is_empty() {
            return Ok(None);
        }
        let runbook_id = Some(runbook_id);
        let records = self
            .read_named_variables(job.project_id, runbook_id, &references)
            .await?;
        let resolution = resolve_runbook_variables(
            job.project_id,
            runbook_id,
            &references,
            RunbookVariableAccess::Server,
            &records,
        );
        let plain_where_secret = get_runbook_job_secret_fields(job)
            .into_iter()
            .filter_map(parse_single_runbook_variable_reference)
            .filter(|reference| {
                let named = resolution.variables.get(&reference.key());
                named.is_some_and(|variable| !variable.is_secret)
            })
            .map(|reference| RunbookVariableProblem {
                reference,
                reason: RunbookVariableProblemReason::NotSecret,
            });
        let mut problems = resolution.problems.clone();
        problems.extend(plain_where_secret);
        Ok((!problems.is_empty()).then(|| describe_runbook_variable_problems(&problems)))
    }
}
