//! Why AI cannot work in a repository now, or that it can (Node's `CodeTaskGate.getBlocker`):
//! the project's plan and subscription, the caller's permission, the project's AI switch, the
//! repository's connection, the LLM provider and its credits, the daily limits, and a Runner
//! online to do the work - the one the repository picks in its settings, the project's default
//! Runner it follows, or a global Runner for one that picks none ([`super::runner`]).

use chrono::Utc;
use ou_db_pg::{DbError, InteractionProps, PgService, PlanType};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::access::{
    connection_summaries, not_reachable_message, ConnectionState, Repository,
    CODE_TASK_ASK_REFUSED_MESSAGE,
};
use super::runner::{RunnerChoice, RunnerStatus};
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

/// `CODE_TASK_REPOSITORY_NEEDS_OWN_RUNNER_MESSAGE`: a Git server on a private network, with
/// no Runner of the project's own.
pub const CODE_TASK_REPOSITORY_NEEDS_OWN_RUNNER_MESSAGE: &str = "This repository's Git server is on a network OneUptime does not reach, so a global Runner cannot work in it. Pick one of your own Runners on that network in the repository's settings in Code.";

/// Why AI cannot work now (`CodeTaskBlocker`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Blocker {
    pub(crate) kind: &'static str,
    pub(crate) message: String,
    /// The Runner of the project's own the repository works on, when it is known.
    pub(crate) runner_name: Option<String>,
}

impl Blocker {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            runner_name: None,
        }
    }

    /// As Code reads it.
    pub(crate) fn to_json(&self) -> Value {
        let mut json = Map::new();
        json.insert("type".to_string(), json!(self.kind));
        json.insert("message".to_string(), json!(self.message));
        if let Some(runner_name) = &self.runner_name {
            json.insert("runnerName".to_string(), json!(runner_name));
        }
        Value::Object(json)
    }

    /// `CodeTaskGate.toException`: refused with its own sentence, as an error of its kind.
    pub(crate) fn to_error(&self) -> DbError {
        match self.kind {
            "NoPermission" => DbError::NotAuthorized(self.message.clone()),
            "PlanRequired" | "SubscriptionUnpaid" => DbError::PaymentRequired(self.message.clone()),
            _ => DbError::BadData(self.message.clone()),
        }
    }
}

/// `getRepositoryRunnerBlocker`: what stops the repository's Runner doing the work, or None
/// while something online can.
pub(crate) fn runner_blocker(status: &RunnerStatus) -> Option<Blocker> {
    let message = status.describe()?;
    let is_project_runner = status.decision.is_project_runner();
    let kind = if is_project_runner {
        if status.takes_no_code_fixes {
            "RunnerTakesNoCodeFixes"
        } else {
            "RunnerNotOnline"
        }
    } else if status.decision == super::runner::Decision::NoRunner {
        "GlobalRunnersOff"
    } else if status.needs_own_runner_for_its_token() {
        "RepositoryTokenNeedsOwnRunner"
    } else if status.takes_no_code_fixes {
        "GlobalRunnersTakeNoCodeFixes"
    } else {
        "NoAgent"
    };
    let mut blocker = Blocker::new(kind, message);
    // The Runner the repository works on is named, so Code's notice says which one to check.
    if is_project_runner {
        blocker.runner_name = status.runner_name.clone();
    }
    Some(blocker)
}

/// What the gate reads.
pub(crate) struct Gate<'a> {
    pub(crate) db: &'a PgService,
    pub(crate) pool: &'a PgPool,
    /// Whether global Runners stay out of repositories reached with their connection's own
    /// token (OneUptime Cloud, `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY`).
    pub(crate) keeps_connection_tokens_off_global_runners: bool,
    /// Whether a blocker names the project's Runner it is about: whoever may not read the
    /// repository that picks it is not told.
    pub(crate) names_runners: bool,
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
        let connection = match repository {
            Some(repository) => {
                let summaries = connection_summaries(self.db, project_id, &[repository.id])
                    .await
                    .ok()
                    .unwrap_or_default();
                let connection = summaries.get(&repository.id).cloned();
                if connection
                    .as_ref()
                    .is_none_or(|c| c.state != ConnectionState::Connected)
                {
                    let kind = if connection
                        .as_ref()
                        .is_some_and(|c| c.state == ConnectionState::TokenRefused)
                    {
                        "RepositoryTokenRefused"
                    } else {
                        "RepositoryNotConnected"
                    };
                    return Some(Blocker::new(
                        kind,
                        not_reachable_message(connection.as_ref()),
                    ));
                }
                connection
            }
            None => None,
        };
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
        if status.reached_limit.is_some() {
            return Some(Blocker::new(
                "DailyLimitReached",
                project_daily_limit_message(&status),
            ));
        }
        // No repository yet: no Runner of its own to ask about.
        let (Some(repository), Some(connection)) = (repository, connection) else {
            return None;
        };
        let mut status = RunnerChoice {
            pool: self.pool,
            project_id,
            keeps_connection_tokens_off_global_runners: self
                .keeps_connection_tokens_off_global_runners,
        }
        .status_for_repository(repository.id, Utc::now())
        .await
        .inspect_err(|error| {
            tracing::warn!(
                repository_id = %repository.id,
                error = %error,
                "could not read the Runner a repository works on; not asking about it"
            );
        })
        .ok()?;
        // A Git server only a private network reaches is reached by a Runner of the project's
        // own on it - the one the repository picks, or the project's default Runner it
        // follows: a global Runner refuses its address.
        if !connection.is_reachable_from_server && !status.decision.is_project_runner() {
            return Some(Blocker::new(
                "RepositoryNeedsOwnRunner",
                CODE_TASK_REPOSITORY_NEEDS_OWN_RUNNER_MESSAGE,
            ));
        }
        if !self.names_runners {
            status.runner_name = None;
        }
        runner_blocker(&status)
    }

    /// `CodeFixReadiness.getLlmProviderCheck`: no provider, or a metered one whose credits
    /// are used up.
    pub(crate) async fn llm_provider_blocker(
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

#[cfg(test)]
#[path = "gate_tests.rs"]
mod coverage_tests;
