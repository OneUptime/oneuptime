//! Why AI cannot work in a repository now, or that it can (Node's `CodeTaskGate.getBlocker`):
//! the project's plan and subscription, the caller's permission, the project's AI switch, the
//! repository's connection, the LLM provider and its credits, and the daily limits.
//!
//! Node also reads the repository's Runner choice and whether a Runner that takes code
//! fixes is online; this server does not read Runners yet, so those blockers are not
//! answered here - a task asked while no Runner is online waits in the queue.

use chrono::Utc;
use ou_db_pg::{InteractionProps, PgService, PlanType};
use serde_json::{json, Value};
use uuid::Uuid;

use super::access::{
    connection_summaries, not_reachable_message, ConnectionState, Repository,
    CODE_TASK_ASK_REFUSED_MESSAGE,
};
use crate::billing::{AiBilling, AutoRechargeState};
use crate::governance::AI_DISABLED_MESSAGE;
use crate::store::{LlmProviderStore, ProjectAiStore};
use crate::usage::{project_daily_limit_message, AiUsage, AlreadyRead};

/// `CODE_TASK_PLAN_REQUIRED_MESSAGE`.
pub const CODE_TASK_PLAN_REQUIRED_MESSAGE: &str = "AI in Code needs the Growth plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing.";

/// `CODE_TASK_SUBSCRIPTION_UNPAID_MESSAGE`.
pub const CODE_TASK_SUBSCRIPTION_UNPAID_MESSAGE: &str = "This project's subscription is unpaid. Update the payment method in Project Settings > Billing and Invoices > Billing to use AI.";

/// The LLM provider check's answer when there is none (`getLlmProviderCheck`).
pub const CODE_FIX_NO_LLM_PROVIDER_DETAIL: &str = "AI fix tasks need an LLM provider. Add one in Project Settings > AI > LLM Providers. Self-hosted instances can alternatively set the GLOBAL_LLM_PROVIDER_* environment variables to register a global provider for every project.";

/// `CODE_FIX_AI_CREDITS_USED_UP_DETAIL`.
pub const CODE_FIX_AI_CREDITS_USED_UP_DETAIL: &str = "AI fix tasks would use the OneUptime-hosted LLM provider, which is paid from this project's AI credits, and they are used up. A Project Owner or someone with Manage Billing can add AI credits in Project Settings → AI → AI Credits. A provider of the project's own (Project Settings > AI > LLM Providers) needs no AI credits.";

/// Why AI cannot work now (`CodeTaskBlocker`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Blocker {
    pub(crate) kind: &'static str,
    pub(crate) message: String,
}

impl Blocker {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// As Code reads it.
    pub(crate) fn to_json(&self) -> Value {
        json!({ "type": self.kind, "message": self.message })
    }
}

/// What the gate reads.
pub(crate) struct Gate<'a> {
    pub(crate) db: &'a PgService,
    pub(crate) projects: &'a dyn ProjectAiStore,
    pub(crate) providers: &'a dyn LlmProviderStore,
    pub(crate) usage: &'a AiUsage,
    pub(crate) billing: &'a AiBilling,
}

impl Gate<'_> {
    /// `CodeTaskGate.getBlocker`: the first reason AI cannot work in `repository` for the
    /// caller, or None. A failed read is no blocker: the gate is asked again on start.
    pub(crate) async fn blocker(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        repository: Option<&Repository>,
        can_ask: bool,
    ) -> Option<Blocker> {
        let billing_enabled = self.billing.is_billing_enabled();
        if billing_enabled && props.is_subscription_unpaid {
            return Some(Blocker::new(
                "SubscriptionUnpaid",
                CODE_TASK_SUBSCRIPTION_UNPAID_MESSAGE,
            ));
        }
        if billing_enabled
            && props
                .current_plan
                .is_some_and(|plan| plan < PlanType::Growth)
        {
            return Some(Blocker::new(
                "PlanRequired",
                CODE_TASK_PLAN_REQUIRED_MESSAGE,
            ));
        }
        if !can_ask {
            return Some(Blocker::new("NoPermission", CODE_TASK_ASK_REFUSED_MESSAGE));
        }
        let project = self
            .projects
            .project_ai_row(project_id)
            .await
            .ok()
            .flatten();
        let Some(project) = project.filter(|project| project.enable_ai) else {
            return Some(Blocker::new("AiDisabled", AI_DISABLED_MESSAGE));
        };
        if let Some(repository) = repository {
            let summaries = connection_summaries(self.db, project_id, &[repository.id])
                .await
                .ok()
                .unwrap_or_default();
            let connection = summaries.get(&repository.id);
            if connection.is_none_or(|c| c.state != ConnectionState::Connected) {
                let kind = if connection.is_some_and(|c| c.state == ConnectionState::TokenRefused) {
                    "RepositoryTokenRefused"
                } else {
                    "RepositoryNotConnected"
                };
                return Some(Blocker::new(kind, not_reachable_message(connection)));
            }
        }
        if let Some(blocker) = self
            .llm_provider_blocker(project_id, &project, billing_enabled)
            .await
        {
            return Some(blocker);
        }
        let status = self
            .usage
            .project_daily_limit_status(
                project_id,
                AlreadyRead {
                    project: Some(Some(&project)),
                    is_billed: None,
                    llm_provider: None,
                },
                Utc::now(),
            )
            .await
            .ok()?;
        status
            .reached_limit
            .map(|_| Blocker::new("DailyLimitReached", project_daily_limit_message(&status)))
    }

    /// `CodeFixReadiness.getLlmProviderCheck`: no provider, or a metered one whose credits
    /// are used up.
    async fn llm_provider_blocker(
        &self,
        project_id: Uuid,
        project: &crate::store::ProjectAiRow,
        billing_enabled: bool,
    ) -> Option<Blocker> {
        let owned = self
            .providers
            .project_providers(project_id)
            .await
            .ok()
            .and_then(|providers| providers.into_iter().next());
        let provider = match owned {
            Some(provider) => Some(provider),
            None => self
                .providers
                .unowned_global_provider()
                .await
                .ok()
                .flatten(),
        };
        let Some(provider) = provider else {
            return Some(Blocker::new(
                "NoLlmProvider",
                CODE_FIX_NO_LLM_PROVIDER_DETAIL,
            ));
        };
        let is_metered = provider.is_global_llm
            && provider.cost_per_million_tokens_in_usd_cents.unwrap_or(0) > 0
            && billing_enabled;
        if is_metered
            && project.ai_current_balance_in_usd_cents <= 0
            && self.billing.auto_recharge_state(project_id, project).await
                != AutoRechargeState::Ready
        {
            return Some(Blocker::new(
                "NoAiCredits",
                CODE_FIX_AI_CREDITS_USED_UP_DETAIL,
            ));
        }
        None
    }
}
