//! Tells people of a project what they are owed about what the project sends with
//! ([`ou_notifications::project_notices`]): a connection to a workspace that takes no more posts, a
//! sender of the project's own that fails, a recharge that could not be charged. Each as it stands
//! when they are told, and nobody once it is over.

use async_trait::async_trait;
use ou_notifications::project_notices::{
    dashboard_url, BrokenConnectionNotice, FailingSenderNotice, RechargeFailedNotice,
    BROKEN_CONNECTION_NOTICE_JOB_NAME, FAILING_SENDER_NOTICE_JOB_NAME,
    RECHARGE_FAILED_NOTICE_JOB_NAME,
};
use ou_notifications::sms_or_call_auto_recharge::BILLING_FAILURE_NOTICE_WINDOW;
use ou_notifications::workspace_broken_state::owners_and_admins;

use crate::catalog::{DomainExecutorRegistry, JobDomain};
use crate::cron::HandlerError;
use crate::executors::support::{failed, ExecutorDeps};
use crate::owed_notices::{register_notice, simple_message, Notice, Telling};

/// Registers the jobs that tell them.
pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    register_notice::<BrokenConnectionNotice>(registry, deps);
    register_notice::<FailingSenderNotice>(registry, deps);
    register_notice::<RechargeFailedNotice>(registry, deps);
}

#[async_trait]
impl Notice for BrokenConnectionNotice {
    const JOB: &'static str = BROKEN_CONNECTION_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::OwnerNotifications;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let dashboard = dashboard_url(&deps.env);
        let email = self.email(&deps.pool, dashboard.as_deref()).await;
        let Some(email) = email.map_err(failed)? else {
            return Ok(());
        };
        let people = owners_and_admins(&deps.service, email.project_id).await;
        let envelope = simple_message(&email.subject, &email.html);
        telling
            .email_people(email.project_id, people.map_err(failed)?, &envelope)
            .await;
        Ok(())
    }
}

#[async_trait]
impl Notice for FailingSenderNotice {
    const JOB: &'static str = FAILING_SENDER_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::OwnerNotifications;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let dashboard = dashboard_url(&deps.env);
        let email = self.email(&deps.pool, dashboard.as_deref()).await;
        let Some(email) = email.map_err(failed)? else {
            return Ok(());
        };
        telling
            .email_project_owners(email.project_id, &email.subject, &email.html)
            .await?;
        if telling.has_told_somebody().await? {
            self.note_told(&deps.pool).await.map_err(failed)?;
        }
        Ok(())
    }
}

#[async_trait]
impl Notice for RechargeFailedNotice {
    const JOB: &'static str = RECHARGE_FAILED_NOTICE_JOB_NAME;
    const DOMAIN: JobDomain = JobDomain::OwnerNotifications;

    async fn tell(
        &self,
        deps: &ExecutorDeps,
        telling: &mut Telling<'_>,
    ) -> Result<(), HandlerError> {
        let Some(email) = self.email(&deps.pool).await.map_err(failed)? else {
            return Ok(());
        };
        let claim = self.daily_claim();
        if !telling.claim(&claim, BILLING_FAILURE_NOTICE_WINDOW).await {
            return Ok(());
        }
        telling
            .email_project_owners(email.project_id, &email.subject, &email.html)
            .await?;
        if telling.has_told_somebody().await? {
            self.note_told(&deps.pool).await.map_err(failed)?;
        }
        Ok(())
    }
}
