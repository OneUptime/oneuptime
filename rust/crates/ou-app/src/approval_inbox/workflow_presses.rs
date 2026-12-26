//! Approve and Dismiss pressed on the message of a workflow's request in Slack, Microsoft Teams or
//! Mattermost. In this order:
//!
//! 1. a request that is no longer kept is said to be gone;
//! 2. whoever may not open its workflow is told so, and nothing of what became of it;
//! 3. one that was decided, or whose time is over, is not decided: the answer says what happened;
//! 4. otherwise the press decides as the approval inbox does ([`decide_approval_of`]).

use super::{workflow_refusal, WorkflowApprovals};
use async_trait::async_trait;
use chrono::Utc;
use ou_ai::unified_approval::{
    decide_approval_of, ApprovalContext, ApprovalError, UnifiedApprovalDecisionAction,
    UnifiedApprovalDecisionRequest,
};
use ou_ai::AiError;
use ou_notifications::chat_members::{ChatMember, ChatRefusal};
use ou_notifications::workflow_approval::{
    WorkflowApprovalPress, WorkflowApprovalPressed, WorkflowApprovalPresses,
};
use ou_workflow::{ApprovalRecord, ApprovalStatus};

#[async_trait]
impl WorkflowApprovalPresses for WorkflowApprovals {
    async fn press(
        &self,
        member: &ChatMember,
        press: &WorkflowApprovalPress,
    ) -> Result<WorkflowApprovalPressed, ChatRefusal> {
        let (action, does) = if press.approve {
            (
                UnifiedApprovalDecisionAction::Approve,
                "approve this workflow's request",
            )
        } else {
            (
                UnifiedApprovalDecisionAction::Dismiss,
                "dismiss this workflow's request",
            )
        };
        let refused = |error: ApprovalError| refusal(error, does);
        let context = ApprovalContext::new(
            &member.project_id.to_string(),
            &member.user_id.to_string(),
            &member.props,
            Utc::now(),
        );
        let Some(asked) = self.asked_about(&context, press).await.map_err(refused)? else {
            return Ok(WorkflowApprovalPressed::Gone);
        };
        let shown = self.shown(&context, std::slice::from_ref(&asked)).await;
        if shown.map_err(refused)?.is_empty() {
            return Err(ChatRefusal::Said(format!(
                "You do not have permission to {does}."
            )));
        }
        if let Some(happened) = what_happened(&asked) {
            return Ok(happened);
        }
        let request = UnifiedApprovalDecisionRequest {
            action,
            plan_fingerprint: press.plan_fingerprint.clone(),
            reason: None,
            expected_approval_step: None,
            targets: None,
            tool_decisions: None,
            from: None,
        };
        let decided = decide_approval_of(self, &context, &asked.approval_id, &request).await;
        match decided {
            Ok(decided) if press.approve => Ok(WorkflowApprovalPressed::Approved {
                title: asked.title,
                received: decided.received_approvals,
                required: decided.required_approvals,
            }),
            Ok(_) => Ok(WorkflowApprovalPressed::Dismissed { title: asked.title }),
            // Somebody may have been a moment faster: what they decided is what there is to say.
            Err(error) => match self.asked_about(&context, press).await {
                Ok(Some(now)) => what_happened(&now).ok_or_else(|| refused(error)),
                _ => Err(refused(error)),
            },
        }
    }
}

impl WorkflowApprovals {
    /// The request a message asked about, with its time taken into account; none when it is no
    /// longer kept. The messages of one that was decided are drawn again where they do not say so.
    async fn asked_about(
        &self,
        context: &ApprovalContext,
        press: &WorkflowApprovalPress,
    ) -> Result<Option<ApprovalRecord>, ApprovalError> {
        self.engine
            .approval_asked_about(&context.project_id, &press.approval_id)
            .await
            .map_err(workflow_refusal)
    }
}

/// What became of a request that can no longer be decided; none while it can.
fn what_happened(record: &ApprovalRecord) -> Option<WorkflowApprovalPressed> {
    let title = record.title.clone();
    match record.status {
        ApprovalStatus::Pending | ApprovalStatus::AwaitingSecondApproval => None,
        ApprovalStatus::Approved => Some(WorkflowApprovalPressed::WasApproved {
            title,
            by: record.approver_user_ids.clone(),
        }),
        ApprovalStatus::Dismissed => Some(WorkflowApprovalPressed::WasDismissed {
            title,
            by: record.decided_by_user_id.iter().cloned().collect(),
        }),
        ApprovalStatus::Expired => Some(WorkflowApprovalPressed::RanOutOfTime { title }),
    }
}

/// What a member is told when `error` kept them from what the button `does`: what the inbox says,
/// where it has words for them.
fn refusal(error: ApprovalError, does: &str) -> ChatRefusal {
    match error {
        ApprovalError::Ai(AiError::Internal(why)) => {
            tracing::error!(%why, "A press on a workflow's request for approval failed.");
            ChatRefusal::Unavailable(format!("Could not {does}. Please try again in a minute."))
        }
        said => ChatRefusal::Said(said.to_string()),
    }
}
