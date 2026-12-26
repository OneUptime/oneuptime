//! The messages in Slack, Microsoft Teams and Mattermost that asked for a decision on a request:
//! where each of them is, and having them say how the request stands once that changed.

use super::{ApprovalRecord, ApprovalStore};
use crate::components::IntegrationBackend;
use crate::types::WorkflowError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// The call that sends a request's card to one of the places its step names.
pub(crate) const NOTIFY: &str = "request-approval-notify";
/// The call that draws the messages of a request again. It is given the request as it is kept.
pub(crate) const UPDATE: &str = "request-approval-update";

/// Where a message that asks for a decision is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalMessage {
    /// `slack`, `teams` or `mattermost`.
    pub kind: String,
    /// The id of its channel, in Microsoft Teams of the conversation.
    pub channel: String,
    /// Its own id there.
    pub message_id: String,
    /// The Mattermost team its buttons are signed for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_id: Option<String>,
    /// Whether it is in a direct or group message of Mattermost, which belongs to no team.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_direct: bool,
}

impl ApprovalMessage {
    /// The message that a [`NOTIFY`] call says it sent; none for an email, which cannot be
    /// changed any more.
    pub(super) fn sent(answer: &Value) -> Option<Self> {
        let message = answer.get("message")?;
        serde_json::from_value(message.clone()).ok()
    }
}

/// Has the messages that asked for `record` say how it stands now, behind what the caller goes
/// on with: a chat that is slow to answer holds up neither a run nor whoever decided.
pub(crate) fn redraw_messages(
    store: &Arc<ApprovalStore>,
    backend: &Arc<dyn IntegrationBackend>,
    record: &ApprovalRecord,
) {
    if record.messages.is_empty() {
        return;
    }
    let (store, backend) = (Arc::clone(store), Arc::clone(backend));
    let (project_id, approval_id) = (record.project_id.clone(), record.approval_id.clone());
    ou_runtime::requests::spawn(async move {
        let drawn = draw_as_it_stands(&store, backend.as_ref(), &project_id, &approval_id);
        if let Err(error) = drawn.await {
            tracing::warn!(
                %error,
                %approval_id,
                "The messages that asked for a workflow's approval do not say how it stands."
            );
        }
    });
}

/// Draws a request's messages as it is kept, and again if it changed meanwhile: of two decisions
/// that come one right after the other, the messages say the later one.
async fn draw_as_it_stands(
    store: &ApprovalStore,
    backend: &dyn IntegrationBackend,
    project_id: &str,
    approval_id: &str,
) -> Result<(), WorkflowError> {
    let mut drawn = None;
    while let Some(record) = store.get(project_id, approval_id).await? {
        if drawn == Some(record.revision) {
            break;
        }
        drawn = Some(record.revision);
        let request = serde_json::to_value(&record)
            .map_err(|error| WorkflowError::Internal(error.to_string()))?;
        let request = request.as_object().cloned().unwrap_or_default();
        backend
            .execute_integration(UPDATE, project_id, &request)
            .await?;
    }
    Ok(())
}
