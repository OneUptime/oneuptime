//! What a form does by itself once a submission's record stands (its On Submit page): posts the
//! submission to a webhook and starts a workflow (`FormService.runPostSubmissionAutomations`).
//! Neither waits for the other, and neither can fail the submission: its record is there, and
//! the visitor must not send it again.

use crate::pg_store::id_of;
use crate::public_form::{
    target_setting_string, target_setting_uuid, BuiltPublicForm, CreatedFormSubmission,
    FormFieldBinding, FormTargetType, SortedFormAnswers,
};
use crate::state::{FormRecord, PlatformDomainState};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_markdown::neutralize_chat_control_sequences;
use ou_workers::subscriber_webhook::{post_to_webhook, Patience};
use ou_workflow::{PgRunQueue, RunRequest};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use uuid::Uuid;

/// The visitor waits for the webhook: it is asked once more, and both tries together, with what
/// is waited between them, are cut off after 15 seconds.
const WEBHOOK_PATIENCE: Patience = Patience {
    retries: 1,
    answer_timeout: Duration::from_secs(10),
    gives_up_after: Duration::from_secs(15),
};

/// What a server runs its forms' On Submit pages with.
#[derive(Debug, Clone, Default)]
pub struct FormAutomations {
    /// The queue a form's workflow is started on; `None` where no server composed it.
    pub workflow_runs: Option<Arc<PgRunQueue>>,
    /// Where a form's webhook may be sent: follows the installation's webhook policy
    /// (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`, `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`).
    pub webhook_policy: SsrfPolicy,
}

/// Sends the submission to the webhook and starts the workflow the form names, side by side.
pub(super) async fn run_submission_automations(
    state: &PlatformDomainState,
    form: &FormRecord,
    built: &BuiltPublicForm,
    created: &CreatedFormSubmission,
    sorted: &SortedFormAnswers,
    answers: &Map<String, Value>,
) {
    let settings = form.target_settings.as_ref();
    let webhook_url = target_setting_string(settings, "webhookUrl");
    let workflow_id = target_setting_uuid(settings, "triggerWorkflowId");
    if webhook_url.is_none() && workflow_id.is_none() {
        return;
    }
    let submission = submission_values(form, built, created, sorted, answers);
    let body = Value::Object(submission.clone());
    let webhook = async {
        if let Some(url) = &webhook_url {
            let policy = &state.form_automations.webhook_policy;
            send_submission_webhook(policy, &form.id, url, &body).await;
        }
    };
    let workflow = async {
        if let Some(workflow_id) = workflow_id {
            start_submission_workflow(state, form, workflow_id, submission).await;
        }
    };
    tokio::join!(webhook, workflow);
}

/// What the webhook is sent and the workflow's Manual trigger returns. A step of the workflow may
/// post any of it to a chat as it is, so nothing the visitor typed mentions anybody in it: their
/// answers are stored that way, and a name, which is stored as they typed it, is broken here.
fn submission_values(
    form: &FormRecord,
    built: &BuiltPublicForm,
    created: &CreatedFormSubmission,
    sorted: &SortedFormAnswers,
    answers: &Map<String, Value>,
) -> Map<String, Value> {
    let submitter_name = sorted.submitter_name.as_deref().unwrap_or_default();
    let mut answers = answers.clone();
    for field in &built.all_fields {
        let binding = built.bindings.get(&field.id);
        let is_name = matches!(binding, Some(FormFieldBinding::Submitter { .. }));
        if let (true, Some(answer)) = (is_name || field.is_file_field, answers.get_mut(&field.id)) {
            break_mentions_in_names(answer);
        }
    }
    [
        ("formId", json!(form.id)),
        ("formName", json!(form.title)),
        (
            "targetType",
            json!(FormTargetType::from_stored(&form.target_type).as_str()),
        ),
        (
            "submissionId",
            json!(created.submission_id.as_deref().unwrap_or_default()),
        ),
        ("createdRecordId", json!(created.record_id)),
        (
            "reference",
            json!(created.reference.as_deref().unwrap_or_default()),
        ),
        ("title", json!(created.title)),
        (
            "submitterName",
            json!(neutralize_chat_control_sequences(submitter_name)),
        ),
        (
            "submitterEmail",
            json!(sorted.submitter_email.as_deref().unwrap_or_default()),
        ),
        ("answers", Value::Object(answers)),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value))
    .collect()
}

/// Breaks the mentions in a name somebody typed: their own, or the one of each file they sent.
fn break_mentions_in_names(answer: &mut Value) {
    match answer {
        Value::String(name) => *name = neutralize_chat_control_sequences(name),
        Value::Array(files) => files.iter_mut().for_each(break_mentions_in_names),
        Value::Object(file) => {
            if let Some(name) = file.get_mut("name") {
                break_mentions_in_names(name);
            }
        }
        _ => {}
    }
}

/// Posts a submission to the form's webhook. One that does not take it is in the server's log
/// with the form, for whoever wonders why nothing arrives.
pub(super) async fn send_submission_webhook(
    policy: &SsrfPolicy,
    form_id: &str,
    url: &str,
    submission: &Value,
) {
    let post = post_to_webhook(policy, url, submission, &WEBHOOK_PATIENCE);
    let posted = timeout(WEBHOOK_PATIENCE.gives_up_after, post)
        .await
        .unwrap_or_else(|_| Err("the endpoint did not answer in time".to_string()));
    if let Err(error) = posted {
        tracing::warn!(%form_id, %error, "Could not send a form's submission to its webhook.");
    }
}

/// Starts the form's workflow with what was submitted. A workflow that is off, archived, deleted
/// or of another project is not started (`FormWorkflowTrigger`).
async fn start_submission_workflow(
    state: &PlatformDomainState,
    form: &FormRecord,
    workflow_id: Uuid,
    submission: Map<String, Value>,
) {
    let (Some(runs), Some(pool), Some(project_id)) = (
        state.form_automations.workflow_runs.as_deref(),
        state.store.pg_pool(),
        id_of(&form.project_id),
    ) else {
        tracing::warn!(form_id = %form.id, "This server starts no workflows for its forms.");
        return;
    };
    let is_started = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS (
               SELECT 1 FROM "Workflow"
               WHERE "_id" = $1 AND "projectId" = $2 AND "isEnabled" IS TRUE
                   AND "isArchived" IS FALSE AND "deletedAt" IS NULL)"#,
    )
    .bind(workflow_id)
    .bind(project_id)
    .fetch_one(pool)
    .await;
    let started = match is_started {
        Ok(false) => return,
        Ok(true) => {
            let run = RunRequest {
                workflow_id: workflow_id.to_string(),
                return_values: submission,
                record_trigger_chain: Vec::new(),
            };
            runs.add_workflow_to_queue(run)
                .await
                .map_err(|error| error.to_string())
        }
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = started {
        tracing::error!(
            form_id = %form.id,
            %workflow_id,
            %error,
            "Could not start the workflow of a form that was submitted. The submission stands."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_config::EnvSource;
    use ou_http_kit::AllowlistEntry;
    use ou_notifications::custom_channel::webhook_ssrf_policy;
    use ou_testkit::CapturedLog;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn a_webhook_that_cannot_be_reached_is_logged_without_its_address() -> std::io::Result<()>
    {
        // Nothing listens on a port that was just let go.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        drop(listener);
        let policy = SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let url = format!("http://127.0.0.1:{port}/catch/1234?token=s3cr3t");
        let log = CapturedLog::default();
        let listening = log.listen();
        send_submission_webhook(&policy, "the-form", &url, &json!({ "ok": true })).await;
        drop(listening);
        let warned: Vec<String> = (log.lines().into_iter())
            .filter(|line| line.starts_with("WARN"))
            .collect();
        assert_eq!(
            warned,
            ["WARN Could not send a form's submission to its webhook. form_id=the-form error=connect ECONNREFUSED"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_private_network_webhook_refusal_names_the_installation_settings() {
        let log = CapturedLog::default();
        let listening = log.listen();
        send_submission_webhook(
            &SsrfPolicy::default(),
            "the-form",
            "http://10.1.2.3:8080/form?token=s3cr3t",
            &json!({ "ok": true }),
        )
        .await;
        drop(listening);
        let warned: Vec<String> = (log.lines().into_iter())
            .filter(|line| line.starts_with("WARN"))
            .collect();
        assert_eq!(warned.len(), 1, "{warned:?}");
        assert!(
            warned[0].contains("ALLOW_PRIVATE_NETWORK_WEBHOOKS")
                && warned[0].contains("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST"),
            "refusal should tell the operator how to allow it: {:?}",
            warned[0]
        );
        assert!(
            !warned[0].contains("s3cr3t"),
            "refusal must not leak url secret: {:?}",
            warned[0]
        );

        let allowed = webhook_ssrf_policy(&EnvSource::from_pairs([(
            "ALLOW_PRIVATE_NETWORK_WEBHOOKS",
            "true",
        )]));
        assert!(allowed.allow_private_networks);
    }
}
