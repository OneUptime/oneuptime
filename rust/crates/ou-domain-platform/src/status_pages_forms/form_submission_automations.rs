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
use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderValue, Method};
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_markdown::neutralize_chat_control_sequences;
use ou_workers::user_notifications::resolve_url_ips;
use ou_workflow::{PgRunQueue, RunRequest};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What a server runs its forms' On Submit pages with.
#[derive(Debug, Clone, Default)]
pub struct FormAutomations {
    /// The queue a form's workflow is started on; `None` where no server composed it.
    pub workflow_runs: Option<Arc<PgRunQueue>>,
    /// Where a form's webhook may be sent: to public addresses only, unless a test's own server
    /// is to be reached.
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
            send_submission_webhook(&state.form_automations.webhook_policy, url, &body).await;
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

pub(super) async fn send_submission_webhook(policy: &SsrfPolicy, url: &str, submission: &Value) {
    if let Err(error) = post_submission(policy, url, submission).await {
        tracing::warn!(%error, "Could not send a form's submission to its webhook.");
    }
}

/// Posts a submission at the addresses of `url` that `policy` lets OneUptime call, following no
/// redirect (`SafeWebhookRequest.post`).
async fn post_submission(policy: &SsrfPolicy, url: &str, submission: &Value) -> Result<(), String> {
    // A name the policy refuses is not even looked up.
    policy
        .validate_url(url)
        .map_err(|error| error.to_string())?;
    let addresses = resolve_url_ips(url).await?;
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: Duration::from_secs(10),
        ..RetryConfig::default()
    };
    let json = HeaderValue::from_static("application/json");
    send_pinned_request(
        policy,
        &retry,
        Method::POST,
        url,
        addresses,
        HeaderMap::from_iter([(header::CONTENT_TYPE, json)]),
        Some(Bytes::from(submission.to_string())),
    )
    .await
    .map(|_| ())
    .map_err(|error| error.to_string())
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
    use ou_http_kit::AllowlistEntry;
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
        send_submission_webhook(&policy, &url, &json!({ "ok": true })).await;
        drop(listening);
        let warned: Vec<String> = (log.lines().into_iter())
            .filter(|line| line.starts_with("WARN"))
            .collect();
        assert_eq!(
            warned,
            [format!("WARN Could not send a form's submission to its webhook. error=HTTP request failed: connect ECONNREFUSED 127.0.0.1:{port}")]
        );
        Ok(())
    }
}
