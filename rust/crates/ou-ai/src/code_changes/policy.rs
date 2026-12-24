//! A change of code asked of the policy gateway, as every other change of OneUptime AI is
//! (Node's `evaluateCodeWritePolicy`): before its card, when nobody has approved it, and again
//! before it is made, approved by the person who asked for it.

use serde_json::{json, Map};

use super::asked::AskedChange;
use crate::policy_gateway::types::{
    PolicyActionCategory, PolicyDecisionEffect, PolicyEvaluationRequest, PolicyExecutionPlane,
    PolicyRiskTier, PolicyTarget,
};
use crate::policy_gateway::PolicyGateway;
use crate::setup_actions::SetupActionContext;

/// Why the project's policies do not let a change be made now.
pub(super) struct NotAllowed {
    /// In the gateway's words.
    pub(super) why: String,
    /// Whether the approval of the person who asked for it is all that is missing.
    pub(super) needs_only_approval: bool,
}

/// Asks whether `change` may be written to the branch `written_to`; none when it may.
/// `is_approved`: whether the person who asked for it approved it.
pub(super) async fn not_allowed(
    gateway: &PolicyGateway,
    ctx: &SetupActionContext,
    change: &AskedChange<'_>,
    written_to: &str,
    is_approved: bool,
) -> Option<NotAllowed> {
    let actor = ctx.user_id().map(|id| id.to_string());
    let mut request = PolicyEvaluationRequest::new(
        ctx.project_id.to_string(),
        PolicyExecutionPlane::CodeWrite,
        change.kind.action(),
        PolicyRiskTier::StandardWrite,
    );
    request.category = Some(PolicyActionCategory::FeatureChange);
    request.is_automated = Some(!is_approved);
    request.approved_by_user_ids = Some(actor.iter().filter(|_| is_approved).cloned().collect());
    request.actor_user_id = actor;
    request.target = Some(PolicyTarget {
        repository: Some(change.repository.full_name()),
        repository_id: Some(change.repository.id.to_string()),
        branch_name: Some(written_to.to_string()),
        default_branch_name: Some(change.default_branch.clone()),
        // A protected branch was refused before this is asked.
        is_branch_protected: Some(false),
        file_paths: Some(change.file_paths()),
        ..PolicyTarget::default()
    });
    request.correlation_id = ctx.conversation.as_ref().map(|chat| chat.id.to_string());
    request.metadata = (!change.words.title.is_empty())
        .then(|| Map::from_iter([("pullRequestTitle".to_string(), json!(change.words.title))]));
    let decision = gateway.evaluate(request, None).await.decision;
    (!decision.allowed).then(|| NotAllowed {
        needs_only_approval: decision.effect == PolicyDecisionEffect::RequireApproval
            && !decision
                .separation_of_duties
                .disallow_requester_self_approval,
        why: decision.summary,
    })
}
