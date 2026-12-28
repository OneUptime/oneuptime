//! What a project's owners are owed about its AI: that the AI credits are used up, that a daily
//! limit stopped it, that Auto Recharge could not charge for AI credits, and that a rule which fixed
//! without asking asks for approval again. Each is written down with what happened
//! ([`ou_db_pg::owed_notices`]). A job of the workers tells them, as it stands by then, and nobody
//! once it is over.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::DbError;
use ou_markdown::SafeHtml;
use ou_notifications::project_messaging::project_name;
use ou_notifications::project_notices::dashboard_url;
use ou_workers::catalog::{DomainExecutorRegistry, JobDomain};
use ou_workers::cron::HandlerError;
use ou_workers::executors::support::failed;
use ou_workers::owed_notices::{register_notice, Notice, Telling};
use ou_workers::ExecutorDeps;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::billing::{auto_recharge_settings, needs_recharge};
use crate::daily_limits::{
    get_limits, get_reached_limit, ProjectAiDailyLimit, ProjectAiDailyLimitValues,
    ProjectAiDailyUsage,
};
use crate::notifications::{
    billing_failure_notice_throttle_key, AiAutoRechargeFailedOwnerNotice,
    AiCreditsUsedUpOwnerNotice, ProjectAiDailyLimitOwnerNotice, BILLING_FAILURE_NOTICE_WINDOW,
};
use crate::store::pg::PgAiStore;
use crate::store::{ProjectAiRow, ProjectAiStore as _};
use crate::usage::ProjectAiDailyLimitStatus;

/// Registers the jobs that tell a project's owners about its AI.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<AiCreditsUsedUpNotice>(registry, deps);
    register_notice::<AiDailyLimitNotice>(registry, deps);
    register_notice::<AiRechargeFailedNotice>(registry, deps);
    register_notice::<RuleAsksAgainNotice>(registry, deps);
}

/// What is owed for `notice`, of what is so since `at`. While one of `key` waits, another is not
/// written down.
fn owed_since(notice: &impl Notice, key: String, at: DateTime<Utc>) -> OwedNotice {
    let name = format!("{key}:{}", at.timestamp_millis());
    notice.owed(name).unless_owed(key)
}

/// The project's AI as it is now: none for a project that is gone, or that has turned its AI off.
async fn ai_of(deps: &ExecutorDeps, project_id: Uuid) -> Result<Option<ProjectAiRow>, DbError> {
    let project = store_of(deps).project_ai_row(project_id).await?;
    Ok(project.filter(|project| project.enable_ai))
}

fn store_of(deps: &ExecutorDeps) -> PgAiStore {
    PgAiStore::new(deps.pool.clone(), Arc::clone(&deps.service))
}

/// A project whose AI credits are used up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiCreditsUsedUpNotice {
    /// The project.
    pub project_id: Uuid,
}

impl AiCreditsUsedUpNotice {
    /// What is owed for credits found used up at `at`.
    pub(crate) fn owed_since(self, at: DateTime<Utc>) -> OwedNotice {
        owed_since(&self, format!("ai-credits-used-up:{}", self.project_id), at)
    }
}

#[async_trait]
impl Notice for AiCreditsUsedUpNotice {
    const JOB: &'static str = "AICredits:TellOwnersTheyAreUsedUp";
    const DOMAIN: JobDomain = JobDomain::Ai;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let project = ai_of(deps, self.project_id).await.map_err(failed)?;
        let used_up = project.filter(|project| project.ai_current_balance_in_usd_cents <= 0);
        let Some(project) = used_up else {
            return Ok(());
        };
        let name = project_name(&deps.pool, self.project_id).await;
        let subject = AiCreditsUsedUpOwnerNotice::subject(name.map_err(failed)?.as_deref());
        let html = AiCreditsUsedUpOwnerNotice::html(
            dashboard_url(&deps.env).as_deref(),
            self.project_id,
            auto_recharge_settings(&project, None).is_set_up,
        );
        telling
            .email_project_owners(self.project_id, &subject, &html)
            .await
    }
}

/// A daily limit of a project's own that stopped its AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiDailyLimitNotice {
    /// The project.
    pub project_id: Uuid,
    /// The limit.
    pub limit: ProjectAiDailyLimit,
    /// The tokens its AI had used that day.
    pub used_tokens: u64,
    /// The cents it was billed for them.
    pub spent_in_usd_cents: i64,
    /// When the day's count starts again.
    pub resets_at: DateTime<Utc>,
}

impl AiDailyLimitNotice {
    /// The limit that stopped the project's AI by `status`: none when no limit did.
    pub fn of(project_id: Uuid, status: &ProjectAiDailyLimitStatus) -> Option<Self> {
        Some(Self {
            project_id,
            limit: status.reached_limit?,
            used_tokens: status.usage.used_tokens_today,
            spent_in_usd_cents: status.usage.spent_today_in_usd_cents,
            resets_at: status.resets_at,
        })
    }

    /// What is owed for the limit reached at `at`.
    pub(crate) fn owed_since(&self, at: DateTime<Utc>) -> OwedNotice {
        let limit = match self.limit {
            ProjectAiDailyLimit::Tokens => "tokens",
            ProjectAiDailyLimit::Spend => "spend",
        };
        // The next day's is another notice: this one is over by then.
        let day = self.resets_at.date_naive();
        let key = format!("ai-daily-limit:{}:{limit}:{day}", self.project_id);
        owed_since(self, key, at)
    }

    /// Where the project stands with the limit as it is set now: none once it lets the AI go on,
    /// because it was raised or removed.
    fn status_now(
        &self,
        project: &ProjectAiRow,
        is_billing_enabled: bool,
    ) -> Option<ProjectAiDailyLimitStatus> {
        let set = get_limits(
            project.ai_daily_token_limit,
            project.ai_daily_spend_limit_in_usd,
            is_billing_enabled,
        );
        let is_spend_counted = self.limit == ProjectAiDailyLimit::Spend;
        let limits = ProjectAiDailyLimitValues {
            token_limit: set.token_limit.filter(|_| !is_spend_counted),
            spend_limit_in_usd: set.spend_limit_in_usd.filter(|_| is_spend_counted),
        };
        let usage = ProjectAiDailyUsage {
            used_tokens_today: self.used_tokens,
            spent_today_in_usd_cents: self.spent_in_usd_cents,
        };
        let reached = get_reached_limit(&limits, &usage, is_spend_counted)?;
        Some(ProjectAiDailyLimitStatus {
            limits,
            reached_limit: Some(reached),
            usage,
            is_spend_counted,
            resets_at: self.resets_at,
            last_reached_at: None,
        })
    }
}

#[async_trait]
impl Notice for AiDailyLimitNotice {
    const JOB: &'static str = "AIDailyLimit:TellOwnersItIsReached";
    const DOMAIN: JobDomain = JobDomain::Ai;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        if Utc::now() >= self.resets_at {
            return Ok(());
        }
        let project = ai_of(deps, self.project_id).await.map_err(failed)?;
        let status = project.and_then(|project| self.status_now(&project, deps.billing_enabled));
        let Some(status) = status else {
            return Ok(());
        };
        let name = project_name(&deps.pool, self.project_id).await;
        let name = name.map_err(failed)?;
        let subject = ProjectAiDailyLimitOwnerNotice::subject(self.limit, name.as_deref());
        let html = ProjectAiDailyLimitOwnerNotice::html(
            dashboard_url(&deps.env).as_deref(),
            self.project_id,
            &status,
            true,
        );
        telling
            .email_project_owners(self.project_id, &subject, &html)
            .await
    }
}

/// Auto Recharge of a project's AI credits that could not charge the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiRechargeFailedNotice {
    /// The project.
    pub project_id: Uuid,
    /// What the email says, as plain text: what to put right, by why the charge failed.
    pub body: String,
}

impl AiRechargeFailedNotice {
    /// What is owed for a charge that failed at `at`.
    pub(crate) fn owed_since(&self, at: DateTime<Utc>) -> OwedNotice {
        let key = format!("ai-recharge-failed:{}", self.project_id);
        owed_since(self, key, at)
    }
}

#[async_trait]
impl Notice for AiRechargeFailedNotice {
    const JOB: &'static str = "AICredits:TellOwnersARechargeFailed";
    const DOMAIN: JobDomain = JobDomain::Ai;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let store = store_of(deps);
        let project = store.project_ai_row(self.project_id).await;
        // Credits that were added meanwhile leave nothing to put right.
        if !(project.map_err(failed)?).is_some_and(|project| needs_recharge(&project, None)) {
            return Ok(());
        }
        // They hear of failed charges once a day at most.
        let claim = billing_failure_notice_throttle_key(self.project_id);
        if !telling.claim(&claim, BILLING_FAILURE_NOTICE_WINDOW).await {
            return Ok(());
        }
        let name = project_name(&deps.pool, self.project_id).await;
        let subject = AiAutoRechargeFailedOwnerNotice::subject(name.map_err(failed)?.as_deref());
        telling
            .email_project_owners(self.project_id, &subject, &SafeHtml::new().text(&self.body))
            .await?;
        if telling.has_told_somebody().await? {
            let noted = store.mark_failed_ai_balance_charge_notified(self.project_id);
            noted.await.map_err(failed)?;
        }
        Ok(())
    }
}

/// A rule that fixed without asking, and asks for approval again because its fixes stopped helping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuleAsksAgainNotice {
    /// The project.
    pub(crate) project_id: Uuid,
    /// The rule.
    pub(crate) rule_id: Uuid,
    /// The email's subject, as it stands.
    pub(crate) subject: String,
    /// Plain-text summary of why the rule asks again.
    #[serde(default)]
    pub(crate) summary: String,
    /// Link to the project's AI rule settings page.
    #[serde(default)]
    pub(crate) settings_url: String,
    /// Legacy fallback for notices written before structured fields were stored.
    #[serde(default)]
    pub(crate) html: String,
}

impl RuleAsksAgainNotice {
    /// What is owed for a rule turned down at `at`.
    pub(crate) fn owed_since(&self, at: DateTime<Utc>) -> OwedNotice {
        owed_since(self, format!("rule-asks-again:{}", self.rule_id), at)
    }
}

#[async_trait]
impl Notice for RuleAsksAgainNotice {
    const JOB: &'static str = "AutoRemediationRule:TellOwnersItAsksAgain";
    const DOMAIN: JobDomain = JobDomain::Ai;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        // Whoever let it fix without asking again has looked at it.
        let asks: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "AutoRemediationRule"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL AND "executionMode" = 'Suggest'
               )"#,
        )
        .bind(self.rule_id)
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;
        if !asks {
            return Ok(());
        }
        let html = if self.summary.is_empty() && !self.html.is_empty() {
            SafeHtml::new().lines(&self.html)
        } else {
            SafeHtml::new()
                .text(&self.summary)
                .lit(" <br/> <br/> Review AI rule settings here: ")
                .link(&self.settings_url, &self.settings_url)
        };
        telling
            .email_project_owners(self.project_id, &self.subject, &html)
            .await
    }
}
