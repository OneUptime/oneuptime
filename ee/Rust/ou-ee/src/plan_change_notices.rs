//! What a project's plan change tells people on OneUptime Cloud, once the new plan is written
//! (the end of Node's `ProjectService.changePlan` and `changeMarketplaceBilledPlan`, at
//! `9d77202ce4e`): every server works out the project's pay-as-you-go answer again
//! (`PayAsYouGoBillingService.invalidate`), replaced subscriptions the change could not cancel
//! are raised to the operator (`alertOnSubscriptionsPendingCancellation`), the project's owners
//! hear what a downgrade stopped (`PlanDowngradeOwnerNotice.notifyIfStopped`), and the
//! operator's Slack channel hears of the change (`sendSubscriptionChangeWebhookSlackNotification`,
//! `OperatorSlackNotice.getProjectPlanChangedText`). None of it ever fails the change.
//!
//! All but the owners' notice is told of every other change of a project's subscription too
//! ([`SubscriptionNotices`]): one that is reactivated, and one of a cloud marketplace that is
//! linked, suspended, ended or active again.

use crate::pg_billing::BillingMailer;
use chrono::{DateTime, Utc};
use ou_base_api::AuthResolver;
use ou_billing::SubscriptionPlans;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, PlanType, SqlxPgExecutor};
use ou_domain_core::billing_projects::PlanChanged;
use ou_notifications::slack::SlackClient;
use ou_telemetry::forget_billing_answer;
use parking_lot::RwLock;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Where the plan is changed in the Dashboard, under a project's own route
/// (`PROJECT_BILLING_SETTINGS_PATH`).
pub const PROJECT_BILLING_SETTINGS_PATH: &str = "settings/billing";

/// The records that stop working below their plan (`PlanCutoffCredential`), in Node's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanCutoffCredential {
    /// A project's API keys: refused below Growth.
    ApiKey,
    /// A project's SCIM connections: only remove people below Scale.
    ProjectScim,
    /// A status page's SCIM connections: only remove people below Scale.
    StatusPageScim,
}

/// Every kind, in the enum's order (`PLAN_CUTOFF_CREDENTIALS`).
pub const PLAN_CUTOFF_CREDENTIALS: [PlanCutoffCredential; 3] = [
    PlanCutoffCredential::ApiKey,
    PlanCutoffCredential::ProjectScim,
    PlanCutoffCredential::StatusPageScim,
];

impl PlanCutoffCredential {
    /// The plan a record of this kind needs (`PlanCutoffCredentialAccess.getRequiredPlan`): its
    /// table's billing plan for a create (`@TableBillingAccessControl`).
    pub const fn required_plan(self) -> PlanType {
        match self {
            Self::ApiKey => PlanType::Growth,
            Self::ProjectScim | Self::StatusPageScim => PlanType::Scale,
        }
    }
}

/// Whether a record of `credential`'s kind works on `plan` (`PlanCutoffCredentialAccess.isOnPlan`,
/// `SubscriptionPlan.isFeatureAccessibleOnCurrentPlan`): by the configured plans' order. A plan
/// this server does not configure answers nothing, as Node's lookup threw.
fn is_on_plan(
    plans: &SubscriptionPlans,
    credential: PlanCutoffCredential,
    plan: PlanType,
) -> Result<bool, String> {
    plans
        .is_feature_accessible_on_current_plan(credential.required_plan().as_str(), plan.as_str())
        .map_err(|err| err.to_string())
}

/// The kinds a move from `from_plan` to `to_plan` stops (`getCredentialsStoppedByMove`): those
/// the old plan includes and the new one does not. An unknown old plan, or a move to the same
/// plan, stops nothing.
pub fn credentials_stopped_by_move(
    plans: &SubscriptionPlans,
    from_plan: Option<PlanType>,
    to_plan: PlanType,
) -> Result<Vec<PlanCutoffCredential>, String> {
    let Some(from_plan) = from_plan.filter(|from_plan| *from_plan != to_plan) else {
        return Ok(Vec::new());
    };
    let mut stopped = Vec::new();
    for credential in PLAN_CUTOFF_CREDENTIALS {
        if is_on_plan(plans, credential, from_plan)? && !is_on_plan(plans, credential, to_plan)? {
            stopped.push(credential);
        }
    }
    Ok(stopped)
}

/// What a plan stopped: the counts of what worked before it (`StoppedByPlanChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoppedByPlanChange {
    pub api_keys: i64,
    pub scim_connections: i64,
}

/// How many of the project's records of those kinds there are to stop (`countStopped`): its API
/// keys that have not expired (an expired key stopped already), and its SCIM connections, the
/// project's and its status pages'.
pub async fn count_stopped(
    pool: &PgPool,
    project_id: Uuid,
    credentials: &[PlanCutoffCredential],
    now: DateTime<Utc>,
) -> Result<StoppedByPlanChange, sqlx::Error> {
    let mut stopped = StoppedByPlanChange::default();
    for credential in credentials {
        let count: i64 = match credential {
            PlanCutoffCredential::ApiKey => {
                sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "ApiKey"
                       WHERE "projectId" = $1 AND "expiresAt" > $2 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(now)
                .fetch_one(pool)
                .await?
            }
            PlanCutoffCredential::ProjectScim => {
                sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "ProjectSCIM"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_one(pool)
                .await?
            }
            PlanCutoffCredential::StatusPageScim => {
                sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "StatusPageSCIM"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_one(pool)
                .await?
            }
        };
        if *credential == PlanCutoffCredential::ApiKey {
            stopped.api_keys = count;
        } else {
            stopped.scim_connections += count;
        }
    }
    Ok(stopped)
}

/// `SafeHtml.escape`: text placed in the email's HTML as text.
fn escape_html(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

/// A project name as the notice names it, `fallback` for none.
fn named<'a>(project_name: Option<&'a str>, fallback: &'a str) -> &'a str {
    project_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback)
}

/// "API keys stopped working in Acme Production", "SCIM stopped adding people in Acme
/// Production", or both in one subject (`getSubject`).
pub fn notice_subject(stopped: StoppedByPlanChange, project_name: Option<&str>) -> String {
    let project = named(project_name, "your project");
    if stopped.api_keys > 0 && stopped.scim_connections > 0 {
        format!("API keys stopped working and SCIM stopped adding people in {project}")
    } else if stopped.api_keys > 0 {
        format!("API keys stopped working in {project}")
    } else {
        format!("SCIM stopped adding people in {project}")
    }
}

/// What need not be done again once the project is back on the plan (`getNothingToRedo`).
fn nothing_to_redo(stopped: StoppedByPlanChange) -> &'static str {
    if stopped.api_keys > 0 && stopped.scim_connections > 0 {
        "no new keys to make, and nothing to set up again in your identity provider"
    } else if stopped.api_keys > 0 {
        "there are no new keys to make"
    } else {
        "nothing needs setting up again in your identity provider"
    }
}

/// The project's Billing settings page (`getSettingsLink`), or none when the dashboard's
/// address has no host: the sentence already says where it is.
pub fn settings_link(dashboard_url: &str, project_id: Uuid) -> Option<String> {
    let dashboard = url::Url::parse(dashboard_url.trim()).ok()?;
    dashboard.host_str().filter(|host| !host.is_empty())?;
    Some(format!(
        "{}/{project_id}/{PROJECT_BILLING_SETTINGS_PATH}",
        dashboard.as_str().trim_end_matches('/')
    ))
}

/// The email's body (`getHtml`), for a plan change: the move, what stopped and what that means,
/// that people can still be removed through SCIM, that nothing was deleted, and where to
/// upgrade - with the link.
pub fn notice_html(
    project_id: Uuid,
    project_name: Option<&str>,
    from_plan: PlanType,
    to_plan: PlanType,
    stopped: StoppedByPlanChange,
    dashboard_url: &str,
) -> String {
    let project = named(project_name, "Your project");
    let api_key_plan = PlanCutoffCredential::ApiKey.required_plan().as_str();
    let scim_plan = PlanCutoffCredential::ProjectScim.required_plan().as_str();
    let mut paragraphs = vec![escape_html(&format!(
        "{project} moved from the {} plan to the {} plan.",
        from_plan.as_str(),
        to_plan.as_str()
    ))];
    if stopped.api_keys > 0 {
        let keys = if stopped.api_keys == 1 {
            "The project's API key".to_string()
        } else {
            format!("The project's {} API keys", stopped.api_keys)
        };
        paragraphs.push(escape_html(&format!(
            "{keys} stopped working: API keys need the {api_key_plan} plan. Every request made with one is refused - from Terraform, the CLI, an MCP client or your own scripts - until the project is back on {api_key_plan}."
        )));
    }
    if stopped.scim_connections > 0 {
        let connections = if stopped.scim_connections == 1 {
            "The project's SCIM connection".to_string()
        } else {
            format!(
                "The project's {} SCIM connections",
                stopped.scim_connections
            )
        };
        paragraphs.push(escape_html(&format!(
            "{connections} stopped adding people: SCIM needs the {scim_plan} plan. Your identity provider can still remove people from the project, so anyone who leaves loses their access as before, but it can no longer add people or change them until the project is back on {scim_plan}."
        )));
    }
    let nothing_deleted = format!(
        "Nothing was deleted. Upgrade the project in Project Settings > Billing and Invoices > Billing and they work fully again as they are: {}.",
        nothing_to_redo(stopped)
    );
    paragraphs.push(match settings_link(dashboard_url, project_id) {
        Some(link) => {
            let link = escape_html(&link);
            format!(
                "{} <br/> <a href=\"{link}\">{link}</a>",
                escape_html(&nothing_deleted)
            )
        }
        None => escape_html(&nothing_deleted),
    });
    paragraphs.push(escape_html(
        "Project Owners get this email when a plan change stops the project's API keys or SCIM provisioning.",
    ));
    paragraphs.join(" <br/> <br/> ")
}

/// What the owners' notice of a plan change did (`PlanDowngradeNoticeOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanDowngradeNoticeOutcome {
    /// Nothing worked before that does not work now: nobody was told.
    NothingStopped,
    /// The owners were emailed.
    Told,
    /// Counting or emailing failed; logged.
    Failed,
}

/// The plan `plan_id` is a price of (`getPlanType`), none when it is no configured plan's.
fn plan_type_of(plans: &SubscriptionPlans, plan_id: Option<&str>) -> Option<PlanType> {
    plans
        .plan_type(plan_id.filter(|id| !id.is_empty())?)
        .ok()
        .and_then(PlanType::parse)
}

/// Who hears that a project's subscription is another, or has another status: this server, which
/// goes by it from the project's next request on, every server, which works out again whether the
/// project may use what is billed by usage, and the people who run this one, in Slack. By default
/// nobody. None of it ever fails or holds up the change.
#[derive(Clone, Default)]
pub struct SubscriptionNotices {
    /// The cache every server's pay-as-you-go answer is shared in, and what each probe is told
    /// of its work.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// The operator's Slack channel for subscription changes.
    pub operator_slack: Option<OperatorSlack>,
    /// The plans and statuses this server remembers.
    pub plans: RememberedPlans,
}

/// The plan and status this server remembers of each project, for a minute: its access checks'
/// own memory, once it answers requests. Every clone is the same one.
#[derive(Clone, Default)]
pub struct RememberedPlans(Arc<RwLock<Option<Arc<dyn AuthResolver>>>>);

impl RememberedPlans {
    /// They are the ones `auth` remembers, from now on.
    pub fn kept_by(&self, auth: Arc<dyn AuthResolver>) {
        *self.0.write() = Some(auth);
    }

    async fn forget(&self, project_id: Uuid) {
        let auth = self.0.read().clone();
        if let Some(auth) = auth {
            auth.forget_current_plan(&project_id.to_string()).await;
        }
    }
}

/// A Slack channel of the operator's, and what posts to it.
#[derive(Clone)]
pub struct OperatorSlack {
    pub webhook: String,
    pub client: SlackClient,
}

/// Never prints the webhook: its address is the channel's credential.
impl std::fmt::Debug for OperatorSlack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperatorSlack").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for RememberedPlans {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RememberedPlans").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for SubscriptionNotices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscriptionNotices")
            .field("has_cache", &self.cache.is_some())
            .field("operator_slack", &self.operator_slack)
            .field("plans", &self.plans)
            .finish()
    }
}

impl SubscriptionNotices {
    /// This server's: its `cache`, and the channel its settings name
    /// (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`).
    pub fn from_env(env: &EnvSource, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        let webhook = env.get_non_empty("NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE");
        Self {
            cache,
            operator_slack: webhook.map(|webhook| OperatorSlack {
                webhook,
                client: SlackClient::default(),
            }),
            plans: RememberedPlans::default(),
        }
    }

    /// The project's plan, or the status of its subscription, is written: this server reads them
    /// again for the project's next request (`forgetCurrentPlan`). Others do within a minute.
    pub async fn forget_plan(&self, project_id: Uuid) {
        self.plans.forget(project_id).await;
    }

    /// The project's subscription is written: the plan and the pay-as-you-go answer from before
    /// are forgotten, and the operator hears of the change, and of `not_cancelled`, the
    /// subscriptions it replaced and could not cancel.
    pub async fn subscription_changed(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        not_cancelled: &[String],
    ) {
        self.forget_plan(project_id).await;
        forget_billing_answer(self.cache.as_deref(), &project_id.to_string()).await;
        self.alert_on_subscriptions_pending_cancellation(
            project_id,
            "a plan change",
            not_cancelled,
        );
        self.send_plan_changed_to_slack(pool, project_id).await;
    }

    /// `alertOnSubscriptionsPendingCancellation`: subscriptions that could not be cancelled after
    /// what is said in `after` are still open at the payment provider, recorded against the
    /// project no more, so somebody has to cancel them by hand.
    pub(crate) fn alert_on_subscriptions_pending_cancellation(
        &self,
        project_id: Uuid,
        after: &str,
        ids: &[String],
    ) {
        if ids.is_empty() {
            return;
        }
        tracing::error!(
            %project_id,
            "Could not cancel subscriptions of project {project_id} after {after}. They are still open at the payment provider and have to be cancelled by hand: {}",
            ids.join(", ")
        );
        if let Some(slack) = &self.operator_slack {
            post_operator_slack(
                slack,
                subscriptions_pending_cancellation_text(project_id, after, ids),
                "subscriptions that could not be cancelled",
                project_id,
            );
        }
    }

    /// `sendSubscriptionChangeWebhookSlackNotification`: the project read again, its plan and
    /// status as they are now, posted to the operator's channel in the background, so the change
    /// waits on no webhook.
    async fn send_plan_changed_to_slack(&self, pool: &PgPool, project_id: Uuid) {
        let Some(slack) = &self.operator_slack else {
            return;
        };
        type ProjectRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let row: Result<Option<ProjectRow>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "name", "createdOwnerName", "createdOwnerEmail", "planName",
                      "paymentProviderSubscriptionStatus"
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(pool)
        .await;
        let project = match row {
            Ok(Some((name, owner_name, owner_email, plan_name, status))) => PlanChangedProject {
                project_id,
                name,
                created_owner_name: owner_name,
                created_owner_email: owner_email,
                plan_name,
                subscription_status: status,
            },
            Ok(None) => {
                tracing::error!(
                    "Project {project_id} is not on this server any more, so its plan change was not posted to Slack."
                );
                return;
            }
            Err(err) => {
                tracing::error!(
                    "Project {project_id} could not be read again to post its plan change to Slack: {err}"
                );
                return;
            }
        };
        post_operator_slack(
            slack,
            project_plan_changed_text(&project),
            "plan change",
            project_id,
        );
    }
}

/// What the notices of a plan change are sent with.
pub struct PlanChangeNotices<'a> {
    pub pool: &'a PgPool,
    pub plans: &'a SubscriptionPlans,
    /// Where the owners' emails go out; none on a server that sends no billing email.
    pub mailer: Option<&'a dyn BillingMailer>,
    /// The Dashboard's address, the owners' email links to.
    pub dashboard_url: &'a str,
    /// Who hears of every change of a project's subscription.
    pub subscriptions: &'a SubscriptionNotices,
}

impl std::fmt::Debug for PlanChangeNotices<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlanChangeNotices")
            .field("dashboard_url", &self.dashboard_url)
            .field("has_mailer", &self.mailer.is_some())
            .field("subscriptions", self.subscriptions)
            .finish_non_exhaustive()
    }
}

impl PlanChangeNotices<'_> {
    /// Everything a plan change tells: what every change of a subscription does, then the owners'
    /// notice.
    pub async fn after_plan_change(&self, change: &PlanChanged) {
        let not_cancelled = &change.subscription_ids_pending_cancellation;
        self.subscriptions
            .subscription_changed(self.pool, change.project_id, not_cancelled)
            .await;
        self.notify_if_stopped(change, Utc::now()).await;
    }

    /// `PlanDowngradeOwnerNotice.notifyIfStopped`: tells the project's owners what moving from
    /// the old plan to the new one stopped, if it stopped anything, and records that they were
    /// told (`planCutoffNoticeSentAt`). Never fails.
    pub async fn notify_if_stopped(
        &self,
        change: &PlanChanged,
        now: DateTime<Utc>,
    ) -> PlanDowngradeNoticeOutcome {
        match self.tell_owners(change, now).await {
            Ok(outcome) => outcome,
            Err(err) => {
                tracing::error!(
                    "Billing: could not tell the owners of project {} what its plan change stopped: {err}",
                    change.project_id
                );
                PlanDowngradeNoticeOutcome::Failed
            }
        }
    }

    async fn tell_owners(
        &self,
        change: &PlanChanged,
        now: DateTime<Utc>,
    ) -> Result<PlanDowngradeNoticeOutcome, String> {
        let from_plan = plan_type_of(self.plans, change.from_plan_id.as_deref());
        let Some(to_plan) = plan_type_of(self.plans, Some(&change.to_plan_id)) else {
            return Ok(PlanDowngradeNoticeOutcome::NothingStopped);
        };
        let credentials = credentials_stopped_by_move(self.plans, from_plan, to_plan)?;
        // An unknown old plan stops nothing (`credentials_stopped_by_move`).
        let (false, Some(from_plan)) = (credentials.is_empty(), from_plan) else {
            return Ok(PlanDowngradeNoticeOutcome::NothingStopped);
        };
        let project_id = change.project_id;
        let stopped = count_stopped(self.pool, project_id, &credentials, now)
            .await
            .map_err(|err| err.to_string())?;
        if stopped.api_keys == 0 && stopped.scim_connections == 0 {
            return Ok(PlanDowngradeNoticeOutcome::NothingStopped);
        }
        let project_name: Option<String> =
            sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
                .bind(project_id)
                .fetch_optional(self.pool)
                .await
                .map_err(|err| err.to_string())?
                .flatten();
        let subject = notice_subject(stopped, project_name.as_deref());
        let message = notice_html(
            project_id,
            project_name.as_deref(),
            from_plan,
            to_plan,
            stopped,
            self.dashboard_url,
        );
        self.send_email_to_project_owners(project_id, &subject, &message)
            .await?;
        // So the one-time notice does not tell them again; best effort, the email went out.
        if let Err(err) =
            sqlx::query(r#"UPDATE "Project" SET "planCutoffNoticeSentAt" = $1 WHERE "_id" = $2"#)
                .bind(now)
                .bind(project_id)
                .execute(self.pool)
                .await
        {
            tracing::error!(
                "Billing: could not record that the owners of project {project_id} were told what its plan change stopped: {err}"
            );
        }
        Ok(PlanDowngradeNoticeOutcome::Told)
    }

    /// `ProjectService.sendEmailToProjectOwners`: the project's owners now - the accepted
    /// members of its owner teams - each sent the email, and a send that fails logged, never
    /// waited for.
    async fn send_email_to_project_owners(
        &self,
        project_id: Uuid,
        subject: &str,
        message: &str,
    ) -> Result<(), String> {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        let owners = ou_db_pg::project_people::owners(&service, project_id)
            .await
            .map_err(|err| err.to_string())?;
        let Some(mailer) = self.mailer else {
            return Err("no mailer is set up to email the project's owners".to_string());
        };
        for owner in owners {
            let Some(email) = owner.email.filter(|email| !email.trim().is_empty()) else {
                continue;
            };
            if let Err(err) = mailer
                .send_owner_email(&email, owner.id, subject, message, project_id)
                .await
            {
                tracing::error!(
                    project_id = %project_id,
                    "Could not email Project Owner {} of project {project_id}: {err}",
                    owner.id
                );
            }
        }
        Ok(())
    }
}

/// A project, read again after its plan changed, as the operator's message names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanChangedProject {
    pub project_id: Uuid,
    pub name: Option<String>,
    pub created_owner_name: Option<String>,
    pub created_owner_email: Option<String>,
    pub plan_name: Option<String>,
    pub subscription_status: Option<String>,
}

/// Text OneUptime did not write, placed in a Slack message as text (`mdText`): a project named
/// `<!channel>` notifies nobody.
fn slack_text(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '*' | '_' | '~' | '`' => {
                escaped.push('\\');
                escaped.push(ch);
            }
            other => escaped.push(other),
        }
    }
    escaped
}

/// A value as the message shows it: its text, "N/A" for none.
fn shown(value: Option<&str>) -> String {
    value
        .filter(|value| !value.is_empty())
        .map_or_else(|| "N/A".to_string(), slack_text)
}

/// "Jane Doe (jane@example.com)", or whichever of the two is known (`describePerson`).
fn describe_person(name: Option<&str>, email: Option<&str>) -> Option<String> {
    let name = name.map(str::trim).unwrap_or_default();
    let email = email.map(str::trim).unwrap_or_default();
    match (name.is_empty(), email.is_empty()) {
        (false, false) => Some(format!("{name} ({email})")),
        (true, true) => None,
        _ => Some(format!("{name}{email}")),
    }
}

/// `OperatorSlackNotice.getProjectPlanChangedText`: the project, who created it, and the plan
/// and subscription status it has now (billing is on wherever a plan changes).
pub fn project_plan_changed_text(project: &PlanChangedProject) -> String {
    let mut lines = vec![
        "*Project Plan Changed:*".to_string(),
        format!("*Project Name:* {}", shown(project.name.as_deref())),
        format!("*Project ID:* {}", project.project_id),
    ];
    if let Some(created_by) = describe_person(
        project.created_owner_name.as_deref(),
        project.created_owner_email.as_deref(),
    ) {
        lines.push(format!("*Project Created By:* {}", slack_text(&created_by)));
    }
    lines.push(format!("*Plan:* {}", shown(project.plan_name.as_deref())));
    lines.push(format!(
        "*Subscription Status:* {}",
        shown(project.subscription_status.as_deref())
    ));
    lines.join("\n")
}

/// `OperatorSlackNotice.getSubscriptionsPendingCancellationText`.
pub fn subscriptions_pending_cancellation_text(
    project_id: Uuid,
    after: &str,
    ids: &[String],
) -> String {
    let ids: Vec<String> = ids.iter().map(|id| slack_text(id)).collect();
    [
        format!("*Subscriptions could not be cancelled after {after}:*"),
        format!("*Project ID:* {project_id}"),
        format!(
            "*Subscriptions still open at the payment provider:* {}",
            ids.join(", ")
        ),
        "These are no longer recorded against the project and have to be cancelled by hand."
            .to_string(),
    ]
    .join("\n")
}

/// `OperatorSlackNotice.post`, in the background: a notice to the operator about what has
/// happened already, so it never fails or holds up what it is about. One Slack did not take is
/// logged.
fn post_operator_slack(slack: &OperatorSlack, text: String, about: &'static str, project_id: Uuid) {
    let OperatorSlack { webhook, client } = slack.clone();
    ou_runtime::requests::spawn(async move {
        if let Err(err) = client.send_incoming_webhook(&webhook, &text, None).await {
            tracing::error!(
                project_id = %project_id,
                "Error sending slack message for {about}: {err}"
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plans() -> SubscriptionPlans {
        SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,price_free,price_free_y,0,0,1,0",
            ),
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,price_growth,price_growth_y,22,220,2,0",
            ),
            (
                "SUBSCRIPTION_PLAN_SCALE",
                "Scale,price_scale,price_scale_y,99,990,3,0",
            ),
            (
                "SUBSCRIPTION_PLAN_ENTERPRISE",
                "Enterprise,price_ent,price_ent_y,-1,-1,4,0",
            ),
        ])
    }

    #[test]
    fn a_move_stops_what_the_old_plan_had_and_the_new_one_lacks() -> Result<(), String> {
        use PlanCutoffCredential::{ApiKey, ProjectScim, StatusPageScim};
        use PlanType::{Enterprise, Free, Growth, Scale};
        let plans = plans();
        for (from, to, stopped) in [
            (Some(Scale), Free, vec![ApiKey, ProjectScim, StatusPageScim]),
            (Some(Scale), Growth, vec![ProjectScim, StatusPageScim]),
            (Some(Enterprise), Growth, vec![ProjectScim, StatusPageScim]),
            (Some(Growth), Free, vec![ApiKey]),
            (Some(Free), Scale, vec![]),
            (Some(Growth), Growth, vec![]),
            (None, Free, vec![]),
        ] {
            assert_eq!(
                credentials_stopped_by_move(&plans, from, to)?,
                stopped,
                "{from:?} -> {to:?}"
            );
        }
        // A server without a Scale plan cannot tell: Node's lookup threw.
        let no_scale = SubscriptionPlans::from_env([(
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth,price_growth_y,22,220,2,0",
        )]);
        assert!(credentials_stopped_by_move(&no_scale, Some(Growth), Free).is_err());
        assert_eq!(plan_type_of(&plans, Some("price_scale_y")), Some(Scale));
        assert_eq!(plan_type_of(&plans, Some("")), None);
        assert_eq!(plan_type_of(&plans, None), None);
        assert_eq!(plan_type_of(&plans, Some("price_gone")), None);
        Ok(())
    }

    #[test]
    fn the_owners_notice_says_what_stopped_and_where_to_upgrade() {
        let project = Uuid::nil();
        let both = StoppedByPlanChange {
            api_keys: 2,
            scim_connections: 1,
        };
        let keys = StoppedByPlanChange {
            api_keys: 1,
            scim_connections: 0,
        };
        let scim = StoppedByPlanChange {
            api_keys: 0,
            scim_connections: 3,
        };
        assert_eq!(
            notice_subject(both, Some(" Acme ")),
            "API keys stopped working and SCIM stopped adding people in Acme"
        );
        assert_eq!(
            notice_subject(keys, None),
            "API keys stopped working in your project"
        );
        assert_eq!(
            notice_subject(scim, Some("")),
            "SCIM stopped adding people in your project"
        );
        assert_eq!(
            notice_html(project, Some("A&B"), PlanType::Scale, PlanType::Free, both, "https://oneuptime.com/dashboard"),
            "A&amp;B moved from the Scale plan to the Free plan. <br/> <br/> The project&#39;s 2 API keys stopped working: API keys need the Growth plan. Every request made with one is refused - from Terraform, the CLI, an MCP client or your own scripts - until the project is back on Growth. <br/> <br/> The project&#39;s SCIM connection stopped adding people: SCIM needs the Scale plan. Your identity provider can still remove people from the project, so anyone who leaves loses their access as before, but it can no longer add people or change them until the project is back on Scale. <br/> <br/> Nothing was deleted. Upgrade the project in Project Settings &gt; Billing and Invoices &gt; Billing and they work fully again as they are: no new keys to make, and nothing to set up again in your identity provider. <br/> <a href=\"https://oneuptime.com/dashboard/00000000-0000-0000-0000-000000000000/settings/billing\">https://oneuptime.com/dashboard/00000000-0000-0000-0000-000000000000/settings/billing</a> <br/> <br/> Project Owners get this email when a plan change stops the project&#39;s API keys or SCIM provisioning."
        );
        let keys_only = notice_html(project, None, PlanType::Growth, PlanType::Free, keys, "");
        assert!(keys_only.starts_with(
            "Your project moved from the Growth plan to the Free plan. <br/> <br/> The project&#39;s API key stopped working"
        ));
        assert!(keys_only.contains("as they are: there are no new keys to make. <br/> <br/>"));
        let scim_only = notice_html(project, None, PlanType::Scale, PlanType::Growth, scim, "");
        assert!(scim_only.contains("The project&#39;s 3 SCIM connections stopped adding people"));
        assert!(scim_only.contains("nothing needs setting up again in your identity provider."));
        assert_eq!(settings_link("not a url", project), None);
        assert_eq!(settings_link("file:///tmp", project), None);
        assert_eq!(
            escape_html(r#"<a href="x">'"#),
            "&lt;a href=&quot;x&quot;&gt;&#39;"
        );
    }

    #[test]
    fn the_operator_is_told_of_the_plan_and_of_what_could_not_be_cancelled() {
        let project_id = Uuid::nil();
        let project = PlanChangedProject {
            project_id,
            name: Some("<!channel> *Acme*".to_string()),
            created_owner_name: Some("Ada".to_string()),
            created_owner_email: Some("ada@acme.test".to_string()),
            plan_name: Some("Scale".to_string()),
            subscription_status: Some("active".to_string()),
        };
        assert_eq!(
            project_plan_changed_text(&project),
            "*Project Plan Changed:*\n*Project Name:* &lt;!channel&gt; \\*Acme\\*\n*Project ID:* 00000000-0000-0000-0000-000000000000\n*Project Created By:* Ada (ada@acme.test)\n*Plan:* Scale\n*Subscription Status:* active"
        );
        let unknown = PlanChangedProject {
            name: None,
            created_owner_name: None,
            created_owner_email: Some("ada@acme.test".to_string()),
            plan_name: Some(String::new()),
            subscription_status: None,
            ..project.clone()
        };
        assert_eq!(
            project_plan_changed_text(&unknown),
            "*Project Plan Changed:*\n*Project Name:* N/A\n*Project ID:* 00000000-0000-0000-0000-000000000000\n*Project Created By:* ada@acme.test\n*Plan:* N/A\n*Subscription Status:* N/A"
        );
        let nobody = PlanChangedProject {
            name: Some("Tom & Jerry".to_string()),
            created_owner_name: None,
            created_owner_email: None,
            ..project.clone()
        };
        assert_eq!(
            project_plan_changed_text(&nobody),
            "*Project Plan Changed:*\n*Project Name:* Tom &amp; Jerry\n*Project ID:* 00000000-0000-0000-0000-000000000000\n*Plan:* Scale\n*Subscription Status:* active"
        );
        assert_eq!(describe_person(Some(" Ada "), None).as_deref(), Some("Ada"));
        assert_eq!(describe_person(Some(" "), Some(" ")), None);
        assert_eq!(
            subscriptions_pending_cancellation_text(
                project_id,
                "a plan change",
                &["sub_1".to_string(), "sub_2".to_string()]
            ),
            "*Subscriptions could not be cancelled after a plan change:*\n*Project ID:* 00000000-0000-0000-0000-000000000000\n*Subscriptions still open at the payment provider:* sub\\_1, sub\\_2\nThese are no longer recorded against the project and have to be cancelled by hand."
        );
    }
}
