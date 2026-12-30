//! Live [`NotificationDispatcher`] over PostgreSQL and the `ou-notifications` transports.
//!
//! Dispatches on-call pages (`dispatch_page`), on-call setup reminders
//! (`dispatch_setup_reminder`), and external holiday calendar refreshes
//! (`refresh_holiday_calendar`).

mod calendar;
mod delivery;
mod first_tries;
mod held;
mod held_records;
mod loading;
pub mod older_servers;
mod on_its_way;
mod page_call;
mod page_facts;
mod summary;
pub(crate) mod test_page_facts;
mod undelivered;
pub(crate) mod unusable;
mod waiting;
mod webhook_page;
pub(crate) mod without_rule;

pub use calendar::parse_ics_holidays_in_window;
pub(crate) use calendar::{
    normalize_external_calendar_link, HOLIDAYS_PER_CALENDAR, HOLIDAY_MAX_LENGTH_IN_DAYS,
};
pub(crate) use delivery::LaterRule;
pub(crate) use held::{channel_of, Held};
pub(crate) use held_records::{hold_pages_again, let_held_pages_through, HeldRecord};
pub(crate) use on_its_way::sent_right_now;
pub(crate) use page_facts::in_one_line;
pub(crate) use summary::{DueSummary, HeldPage, Standing};
#[cfg(test)]
pub(crate) use waiting::{line_given_up, line_while_waiting, METHOD_IS_GONE};
pub(crate) use waiting::{waits_for_its_next_try, DueAgain, NOT_KNOWN_YET, NOT_SENT_YET};

use crate::escalation::{ON_CALL_PAGE_SENT_STATUS_MESSAGE, TEST_PAGE_RULES_RAN_MESSAGE};
use crate::page_links::short_link_url;
use crate::paging_feed::channels::OnCallPageChannel;
use crate::paging_feed::own_entry::OwnEntry;
use crate::paging_feed::text::STEP_NOTIFICATION_SENT;
use crate::paging_feed::PagingFeed;
use crate::pg::pg_err;
use crate::readiness::{PersonReadiness, SetupReminder};
use crate::schedule_math::HolidayDates;
use crate::state::{
    DispatchPageOutcome, DomainError, HolidayCalendarRecord, NotificationDispatcher,
    SETUP_REMINDER_NOT_SENT_MESSAGE,
};
use async_trait::async_trait;
#[cfg(test)]
use base64::engine::general_purpose::{STANDARD as B64_STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
#[cfg(test)]
use base64::Engine;
use chrono::Utc;
#[cfg(test)]
use chrono::{DateTime, NaiveDate, NaiveDateTime};
#[cfg(test)]
use delivery::paged_record;
use delivery::NotificationToSend;
use first_tries::FirstTries;
use loading::PagingSwitches;
use ou_base_api::signing_key::token_signing_key;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::milestones::ProjectMilestones;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
#[cfg(test)]
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_delivery_ledger::{CustomChannelIdentity, DeliveryChannel};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::custom_channel::{webhook_ssrf_policy, CustomChannelConfig};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, OutgoingEmail,
};
use ou_notifications::email_templates::{EmailEnvelope, SafeHtml};
use ou_notifications::messaging_push::{ExpoPushClient, TelegramClient, WhatsAppClient};
use ou_notifications::push_support::build_expo_push_client;
use ou_notifications::rules::{
    is_opted_out, is_rule_for_severity, NotificationChannel, UserOnCallPageStatus,
    UserRuleEvaluationPolicy, FALLBACK_CLAIM_KEY,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::MicrosoftTeamsClient;
use ou_notifications::voice_sms::AlternativeTelephonyDispatcher;
use ou_runtime::app_metrics::notification::TriggerType;
use ou_workers::external_calendars::{
    fetch_calendar, work_out, CalendarReadError, CalendarReadFailure, LinkAccess,
};
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use rand::Rng;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::fmt;
use std::sync::{Arc, OnceLock};
use unusable::{UnusableLine, UnusableMethod, UserMethods};
use uuid::Uuid;
use waiting::FeedOfSendResults;
use without_rule::{Fallback, NoRuleSends};

/// The kinds of rule that are for a page, whether its severity is an incident's or an alert's,
/// and the severity.
type RuleScope = (Vec<&'static str>, bool, Option<Uuid>);

type UserPushRow = (
    Uuid,
    String,
    String,
    Option<String>,
    bool,
    bool,
    Option<String>,
    Option<i32>,
);
type ExecutionMetaRow = (Option<i32>, Option<String>, bool, Option<Uuid>);

struct PushLogEntry<'a> {
    title: &'a str,
    body: &'a str,
    device_type: Option<&'a str>,
    device_name: Option<&'a str>,
    log_status: &'a str,
    status_message: &'a str,
    about: &'a NotificationAbout,
}

/// Default Slack Web API base URL.
const DEFAULT_SLACK_API_BASE_URL: &str = "https://slack.com/api";

/// The four page rule types evaluated for on-call paging.
pub(crate) const PAGE_RULE_TYPES: [&str; 4] = [
    "When incident on-call policy is executed",
    "When incident episode on-call policy is executed",
    "When alert on-call policy is executed",
    "When alert episode on-call policy is executed",
];

/// GlobalConfig singleton row ID (`ObjectID.getZeroObjectID()`).
const GLOBAL_CONFIG_ID: Uuid = Uuid::nil();

/// What the run's line says of a page that went out.
const SENT_LINE: (&str, &str) = (STEP_NOTIFICATION_SENT, ON_CALL_PAGE_SENT_STATUS_MESSAGE);

/// What a page that went nowhere notes with the lines about the methods that cannot be used. It
/// is not the fallback's: a page that is started again still goes there once it can.
const SENT_NOWHERE_CLAIM_KEY: &str = "__sent_nowhere__";

/// What a page says whose person's first rule comes later.
pub(crate) const WAITING_FOR_LATER_RULES_MESSAGE: &str =
    "Waiting for scheduled notification rules.";

/// Live [`NotificationDispatcher`] backed by PostgreSQL and `ou-notifications` transports.
#[derive(Clone)]
pub struct LiveNotificationDispatcher {
    pool: PgPool,
    mail_service: Option<Arc<MailService>>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    expo_push_client: ExpoPushClient,
    expo_push_client_overridden: bool,
    telegram_client: TelegramClient,
    whatsapp_client: WhatsAppClient,
    slack_client: SlackClient,
    /// What posts to Microsoft Teams: a test's own client, or the one that
    /// [`ChannelDispatcher::new`] makes for the cloud in `MICROSOFT_TEAMS_CLOUD`, kept from the
    /// first page on, so that the pages share the token of the bot.
    teams_client: OnceLock<MicrosoftTeamsClient>,
    twilio_base_url: Option<String>,
    /// What a test sends with through the providers besides Twilio.
    alternative_dispatcher: Option<AlternativeTelephonyDispatcher>,
    /// The policy a test set for pages to webhooks, custom channels and push apps; `None` for
    /// the server's own ([`Self::effective_webhook_ssrf_policy`]).
    webhook_ssrf_policy: Option<SsrfPolicy>,
    /// Whether a page to a browser goes only where the browsers' makers run their push services,
    /// as it does unless a test runs one itself ([`Self::with_browsers_anywhere`]).
    enforce_web_push_allowlist: bool,
    /// The policy a test set for the links of holiday calendars; `None` for the server's own
    /// ([`Self::calendar_access`]).
    calendar_ssrf_policy: Option<SsrfPolicy>,
    billing_enabled: bool,
    public_base_url: String,
    env: Option<EnvSource>,
    cache: Option<Arc<dyn CacheBackend>>,
    paging_feed: Option<PagingFeed>,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// What adds the person a page reaches to the channels of the record it pages for; none,
    /// and nobody is added.
    workspace_messaging: Option<Arc<dyn WorkspaceMessaging>>,
    milestones: Arc<ProjectMilestones>,
}

impl fmt::Debug for LiveNotificationDispatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveNotificationDispatcher")
            .field("has_mail_service", &self.mail_service.is_some())
            .field("webhook_ssrf_policy", &self.webhook_ssrf_policy)
            .field("calendar_ssrf_policy", &self.calendar_ssrf_policy)
            .field("enterprise_features", &self.enterprise_features)
            .finish_non_exhaustive()
    }
}

/// What a page sends its person, and when.
enum PagePlan<'a> {
    /// What is `due` as the page starts, and later what the rules left say.
    Rules {
        due: Vec<DueRule<'a>>,
        has_rules_left: bool,
    },
    /// None of their rules can send it: it goes to the methods they verified.
    Fallback(NoRuleSends, DueRule<'a>),
    /// None of their rules can send it, and the project does not fall back on people's methods,
    /// or they verified no method that can.
    Nowhere(NoRuleSends, Fallback, DueRule<'a>),
    /// They chose not to be paged for records like this one.
    OptedOut,
}

/// A rule of the person that is due as their page starts, or their fallback, and the methods it
/// reaches that no rule before it does.
struct DueRule<'a> {
    claim: String,
    rule_id: Option<Uuid>,
    push_level: Option<String>,
    methods: Vec<&'a DispatchTargetMethod>,
    /// The methods that cannot be used, each with the rule that names it.
    unusable: Vec<(Uuid, &'a UnusableMethod)>,
}

impl DueRule<'_> {
    /// The lines of the log for its methods that cannot be used.
    fn not_sent(&self) -> Vec<UnusableLine> {
        let unusable = self.unusable.iter();
        unusable
            .map(|(rule_id, method)| UnusableLine::new(*rule_id, method))
            .collect()
    }
}

impl LiveNotificationDispatcher {
    /// Creates a production live notification dispatcher requiring the server's shared
    /// [`ProjectMilestones`] recorder so omitting milestones does not compile (`#21824`).
    pub fn for_server(
        pool: PgPool,
        mail_service: Option<Arc<MailService>>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
        milestones: Arc<ProjectMilestones>,
    ) -> Self {
        let default_expo_client = build_expo_push_client(None, None);
        Self {
            pool,
            mail_service,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            expo_push_client: default_expo_client,
            expo_push_client_overridden: false,
            telegram_client: TelegramClient::default(),
            whatsapp_client: WhatsAppClient::default(),
            slack_client: SlackClient::new(DEFAULT_SLACK_API_BASE_URL, true),
            teams_client: OnceLock::new(),
            twilio_base_url: None,
            alternative_dispatcher: None,
            webhook_ssrf_policy: None,
            enforce_web_push_allowlist: true,
            calendar_ssrf_policy: None,
            billing_enabled: false,
            public_base_url: "http://localhost".to_string(),
            env: None,
            cache: None,
            paging_feed: None,
            enterprise_features: Arc::new(CommunityEditionFeatures),
            workspace_messaging: None,
            milestones,
        }
    }

    /// Test-only constructor with default analytics-free [`ProjectMilestones`]. Production code
    /// must call [`Self::for_server`].
    #[cfg(any(test, feature = "testing"))]
    pub fn new(
        pool: PgPool,
        mail_service: Option<Arc<MailService>>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let milestones = Arc::new(ProjectMilestones::new(
            pool.clone(),
            ou_db_pg::AccessChangeRelay::new(),
            None,
        ));
        Self::for_server(
            pool,
            mail_service,
            encryption_secret,
            previous_encryption_secret,
            milestones,
        )
    }

    /// Overrides the [`ProjectMilestones`] recorder in tests (`#14805`).
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_milestones(mut self, milestones: Arc<ProjectMilestones>) -> Self {
        self.milestones = milestones;
        self
    }

    /// Returns the shared [`ProjectMilestones`] recorder wired into this dispatcher.
    #[cfg(test)]
    pub(crate) fn milestones(&self) -> Arc<ProjectMilestones> {
        Arc::clone(&self.milestones)
    }

    /// Asks `features` which Enterprise features work now: a page goes to a custom channel only
    /// while custom channels are active. Without it, none is, as on the Community Edition.
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// Adds the person each page reaches to the Slack, Microsoft Teams, Mattermost and Matrix
    /// channels of the record it pages for whose rules add on-call responders, through
    /// `messaging` (`runWorkspaceRulesForOnCallNotification`).
    pub fn with_workspace_messaging(mut self, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        self.workspace_messaging = Some(messaging);
        self
    }

    /// What this dispatcher tells of the steps and notifications it writes, when it tells.
    pub fn paging_feed(&self) -> Option<&PagingFeed> {
        self.paging_feed.as_ref()
    }

    /// Tells `feed` of each notification of a page this dispatcher writes and of what became
    /// of it, and of each step it marks sent, as the tables' hooks tell of a write through the
    /// records' service ([`crate::paging_feed`]).
    pub fn with_paging_feed(mut self, feed: PagingFeed) -> Self {
        self.paging_feed = Some(feed);
        self
    }

    /// Configures a shared cache (Valkey) used to enqueue pending Expo push receipts (`#14453`).
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Configures the server environment (`config.env`) used for telephony provider settings
    /// (`GLOBAL_TWILIO_*`, `SMS_DEFAULT_COST_IN_CENTS`, etc.).
    pub fn with_env(mut self, env: EnvSource) -> Self {
        self.env = Some(env);
        self
    }

    /// Configures whether messaging balance billing is enforced (`BILLING_ENABLED`).
    pub fn with_billing_enabled(mut self, enabled: bool) -> Self {
        self.billing_enabled = enabled;
        self
    }

    /// Configures the public installation base URL used in signed acknowledge/escalate links.
    pub fn with_public_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.public_base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    fn build_channel_dispatcher(&self) -> ChannelDispatcher {
        let mut env = self.server_env();
        if !self.encryption_secret.is_empty() {
            env.set("ENCRYPTION_SECRET", self.encryption_secret.clone());
        }
        if let Some(ref prev) = self.previous_encryption_secret {
            env.set("ENCRYPTION_SECRET_PREVIOUS", prev.clone());
        }
        let dispatcher = ChannelDispatcher::for_server(
            self.pool.clone(),
            self.mail_service.clone(),
            &env,
            self.billing_enabled,
            self.public_base_url.clone(),
            Arc::clone(&self.milestones),
        );
        let teams_client = self
            .teams_client
            .get_or_init(|| dispatcher.teams_client().clone());
        let mut dispatcher = dispatcher
            .with_telegram_client(self.telegram_client.clone())
            .with_whatsapp_client(self.whatsapp_client.clone())
            .with_slack_client(self.slack_client.clone())
            .with_teams_client(teams_client.clone())
            .with_ssrf_policy(self.effective_webhook_ssrf_policy(&env))
            .with_enterprise_features(Arc::clone(&self.enterprise_features));
        if let Some(alternative) = &self.alternative_dispatcher {
            dispatcher = dispatcher.with_alternative_dispatcher(alternative.clone());
        }
        if self.expo_push_client_overridden {
            dispatcher = dispatcher.with_expo_push_client(self.expo_push_client.clone());
        }
        if let Some(ref cache) = self.cache {
            dispatcher = dispatcher.with_cache(Arc::clone(cache));
        }
        if let Some(ref base) = self.twilio_base_url {
            dispatcher = dispatcher.with_twilio_base_url(base.clone());
        }
        if let Some(feed) = &self.paging_feed {
            dispatcher = dispatcher.with_send_result_observer(Arc::new(FeedOfSendResults {
                feed: feed.clone(),
                told_before: HashSet::new(),
            }));
        }
        dispatcher
    }

    /// Overrides the SSRF policy used when fetching external holiday calendars (e.g., to
    /// allow loopback test servers).
    #[cfg(any(test, feature = "testing"))]
    pub fn with_calendar_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.calendar_ssrf_policy = Some(policy);
        self
    }

    /// The key the links of a page and the keys pressed on its call are signed with, which
    /// they are checked with.
    async fn signing_key(&self) -> Result<String, sqlx::Error> {
        token_signing_key(&self.pool, Some(&self.encryption_secret))
            .await
            .map_err(|error| sqlx::Error::Configuration(error.into()))
    }

    /// Creates a `ShortLink` row pointing to `target_url` and returns `{base}/l/{shortId}`,
    /// falling back to `target_url` if the short link cannot be stored.
    async fn create_short_link(&self, target_url: &str) -> String {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let short_id: String = {
            let mut rng = rand::thread_rng();
            (0..8)
                .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
                .collect()
        };
        let inserted = sqlx::query(
            r#"INSERT INTO "ShortLink" ("_id", "shortId", "link", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 1, 'System', now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(&short_id)
        .bind(target_url)
        .execute(&self.pool)
        .await;
        if inserted.is_ok() {
            short_link_url(&self.public_base_url, &short_id)
        } else {
            target_url.to_string()
        }
    }

    /// The server's settings.
    fn server_env(&self) -> EnvSource {
        let env = self.env.clone();
        env.unwrap_or_else(|| EnvSource::from_process_env().unwrap_or_default())
    }

    /// How the links of holiday calendars are read: as those of the maintenance calendars.
    fn calendar_access(&self) -> LinkAccess {
        let access = LinkAccess::from_env(&self.server_env(), self.billing_enabled);
        match &self.calendar_ssrf_policy {
            Some(policy) => LinkAccess {
                policy: policy.clone(),
                ..access
            },
            None => access,
        }
    }

    /// Overrides the SSRF policy used when delivering user/custom webhooks.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_webhook_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.webhook_ssrf_policy = Some(policy);
        self
    }

    /// The same, with browsers whose push service a test runs itself.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn with_browsers_anywhere(mut self) -> Self {
        self.enforce_web_push_allowlist = false;
        self
    }

    /// What a page to a person's webhook, a custom channel or a push app may reach: what the
    /// server's settings (`env`) let every other webhook reach, as in Node, unless a
    /// test set one ([`Self::with_webhook_ssrf_policy`]).
    fn effective_webhook_ssrf_policy(&self, env: &EnvSource) -> SsrfPolicy {
        match &self.webhook_ssrf_policy {
            Some(policy) => policy.clone(),
            None => webhook_ssrf_policy(env),
        }
    }

    /// Overrides the Expo Push client (e.g., pointing at a local mock server in tests).
    pub fn with_expo_push_client(mut self, client: ExpoPushClient) -> Self {
        self.expo_push_client = client;
        self.expo_push_client_overridden = true;
        self
    }

    /// Overrides the Telegram client.
    pub fn with_telegram_client(mut self, client: TelegramClient) -> Self {
        self.telegram_client = client;
        self
    }

    /// Overrides the WhatsApp client.
    pub fn with_whatsapp_client(mut self, client: WhatsAppClient) -> Self {
        self.whatsapp_client = client;
        self
    }

    /// Overrides the Slack client.
    pub fn with_slack_client(mut self, client: SlackClient) -> Self {
        self.slack_client = client;
        self
    }

    /// Overrides the Microsoft Teams client.
    pub fn with_teams_client(mut self, client: MicrosoftTeamsClient) -> Self {
        self.teams_client = OnceLock::from(client);
        self
    }

    /// Overrides the Twilio API base URL (e.g., for mock servers in tests).
    pub fn with_twilio_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.twilio_base_url = Some(base_url.into());
        self
    }

    /// Sends through the providers besides Twilio with `dispatcher` (one that asks a stand-in for
    /// them, in tests).
    pub fn with_alternative_dispatcher(
        mut self,
        dispatcher: AlternativeTelephonyDispatcher,
    ) -> Self {
        self.alternative_dispatcher = Some(dispatcher);
        self
    }

    /// A value a column keeps encrypted at rest, as its readers see it; `None` when it is blank,
    /// or cannot be read with this server's secrets.
    fn decrypt_secret(&self, stored: Option<String>) -> Option<String> {
        ou_crypto::read_stored_value(
            stored?.trim(),
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .filter(|read| !read.trim().is_empty())
    }

    async fn load_page_row(
        &self,
        project_uuid: Uuid,
        exec_uuid: Uuid,
        user_uuid: Uuid,
    ) -> Result<Option<(LoadedPageRow, Option<String>)>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT u."_id", u."projectId", u."userId", u."onCallDutyPolicyExecutionLogId",
                      u."onCallDutyPolicyId", u."onCallDutyPolicyExecutionLogTimelineId",
                      u."onCallDutyPolicyEscalationRuleId", u."userBelongsToTeamId",
                      u."onCallDutyScheduleId", u."userNotificationEventType",
                      u."triggeredByIncidentId", u."triggeredByAlertId",
                      u."triggeredByIncidentEpisodeId", u."triggeredByAlertEpisodeId",
                      e."testPageRecordKind", e."testPageSeverityId", u."status"
               FROM "UserOnCallLog" u
               JOIN "OnCallDutyPolicyExecutionLog" e
                 ON e."_id" = u."onCallDutyPolicyExecutionLogId" AND e."deletedAt" IS NULL
               WHERE u."projectId" = $1
                 AND u."onCallDutyPolicyExecutionLogId" = $2
                 AND u."userId" = $3
                 AND u."deletedAt" IS NULL
               ORDER BY (u."status" = 'Scheduled') DESC, u."createdAt" DESC, u."_id" DESC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .bind(exec_uuid)
        .bind(user_uuid)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| Ok((page_row_of(&row)?, row.try_get("status")?)))
            .transpose()
    }

    async fn plan_page_rule_deliveries<'a>(
        &self,
        page: &LoadedPageRow,
        (rule_types, is_incident_sev, severity_id): &RuleScope,
        methods: &'a UserMethods,
        eval_policy: UserRuleEvaluationPolicy,
        switches: &PagingSwitches,
    ) -> Result<PagePlan<'a>, sqlx::Error> {
        // Evaluate matching UserNotificationRule rows.
        // Only rules that either opt out or reference a method that is still there count as
        // matched (`#14414` Finding 8: a dangling rule pointing to a deleted method must NOT
        // silently suppress zero-rule fallback!).
        let rules = sqlx::query(
            r#"SELECT "_id", "notifyAfterMinutes", COALESCE("repeatEveryMinutes", 0) AS "repeatEveryMinutes",
                      COALESCE("isOptOut", false) AS "isOptOut",
                      "pushNotificationLevel",
                      "incidentSeverityId", "alertSeverityId",
                      "userEmailId", "userSmsId", "userCallId", "userPushId",
                      "userWhatsAppId", "userTelegramId", "userSlackId",
                      "userMicrosoftTeamsId", "userMattermostId",
                      "userWebhookId", "customNotificationChannelId"
               FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = $2
                 AND "ruleType" = ANY($3) AND "deletedAt" IS NULL
               ORDER BY "notifyAfterMinutes" ASC, "_id" ASC"#,
        )
        .bind(page.project_id)
        .bind(page.user_id)
        .bind(rule_types)
        .fetch_all(&self.pool)
        .await?;

        let mut can_any_rule_send = false;
        let mut channels_off: Vec<&'static str> = Vec::new();
        // The methods of all rules for the page that cannot be used, and the rules that come
        // later and name no others.
        let mut unusable: Vec<(Uuid, &'a UnusableMethod)> = Vec::new();
        let mut cannot_send_later: Vec<DueRule<'a>> = Vec::new();
        let mut has_opted_out = false;
        let mut has_delayed_or_repeating_rules = false;
        let mut due: Vec<DueRule<'a>> = Vec::new();
        let mut seen: HashSet<(DispatchChannel, Uuid)> = HashSet::new();

        for rule in &rules {
            let rule_id: Uuid = rule.try_get("_id")?;
            let notify_after: i32 = rule.try_get("notifyAfterMinutes").unwrap_or(0);
            let repeat_every: i32 = rule.try_get("repeatEveryMinutes").unwrap_or(0);
            let opt_out: bool = rule.try_get("isOptOut").unwrap_or(false);
            let push_level: Option<String> = rule.try_get("pushNotificationLevel").ok().flatten();
            let inc_sev: Option<Uuid> = rule.try_get("incidentSeverityId").ok().flatten();
            let alert_sev: Option<Uuid> = rule.try_get("alertSeverityId").ok().flatten();
            let rule_sev = if *is_incident_sev { inc_sev } else { alert_sev };
            if !is_rule_for_severity(*severity_id, rule_sev) {
                continue;
            }
            if is_opted_out(Some(opt_out)) {
                has_opted_out = true;
                continue;
            }
            let candidates = [
                (
                    DispatchChannel::Email,
                    rule.try_get("userEmailId").ok().flatten(),
                ),
                (
                    DispatchChannel::Sms,
                    rule.try_get("userSmsId").ok().flatten(),
                ),
                (
                    DispatchChannel::Call,
                    rule.try_get("userCallId").ok().flatten(),
                ),
                (
                    DispatchChannel::Push,
                    rule.try_get("userPushId").ok().flatten(),
                ),
                (
                    DispatchChannel::WhatsApp,
                    rule.try_get("userWhatsAppId").ok().flatten(),
                ),
                (
                    DispatchChannel::Telegram,
                    rule.try_get("userTelegramId").ok().flatten(),
                ),
                (
                    DispatchChannel::Slack,
                    rule.try_get("userSlackId").ok().flatten(),
                ),
                (
                    DispatchChannel::MicrosoftTeams,
                    rule.try_get("userMicrosoftTeamsId").ok().flatten(),
                ),
                (
                    DispatchChannel::Mattermost,
                    rule.try_get("userMattermostId").ok().flatten(),
                ),
                (
                    DispatchChannel::Webhook,
                    rule.try_get("userWebhookId").ok().flatten(),
                ),
                (
                    DispatchChannel::CustomChannel,
                    rule.try_get("customNotificationChannelId").ok().flatten(),
                ),
            ];
            let named = candidates.into_iter();
            let (live_methods, others) =
                methods.of_rule(named.filter_map(|(channel, id)| Some((channel, id?))));
            if live_methods.is_empty() && others.is_empty() {
                // Rule references a deleted method — ignore it so fallback or other live rules
                // can still reach the responder (#14414 Finding 8).
                continue;
            }
            let others: Vec<_> = others.into_iter().map(|method| (rule_id, method)).collect();
            unusable.extend(&others);
            // Beside a rule that can send the page, one that cannot, as its channels are off or
            // its methods cannot be used, runs too: the log says why nothing went out by it.
            if live_methods.iter().all(|m| switches.is_off(m.channel)) {
                channels_off.extend(live_methods.iter().map(|m| m.channel.name()));
            } else {
                can_any_rule_send = true;
            }
            let is_later = notify_after > 0 && !page.is_test_page;
            if live_methods.is_empty() && is_later {
                cannot_send_later.push(DueRule {
                    claim: rule_id.to_string(),
                    rule_id: Some(rule_id),
                    push_level,
                    methods: Vec::new(),
                    unusable: others,
                });
                continue;
            }
            if !live_methods.is_empty() && (repeat_every > 0 || is_later) {
                has_delayed_or_repeating_rules = true;
            }
            if is_later {
                continue;
            }
            due.push(DueRule {
                claim: rule_id.to_string(),
                rule_id: Some(rule_id),
                push_level,
                methods: live_methods
                    .into_iter()
                    .filter(|method| seen.insert((method.channel, method.method_id)))
                    .collect(),
                unusable: others
                    .into_iter()
                    .filter(|(_, method)| seen.insert((method.channel, method.method_id)))
                    .collect(),
            });
        }

        // Zero-rule fallback via Node's `choose_fallback_methods` (#14110).
        // Respects `Project.disableOnCallNotificationFallback` for both live and test pages
        // (`UserOnCallLogService.handleNoMatchingNotificationRule`). A rule of theirs counts for
        // more than an opt-out beside it, also one whose channels are off.
        if !can_any_rule_send {
            if has_opted_out && channels_off.is_empty() {
                return Ok(PagePlan::OptedOut);
            }
            let mut named = HashSet::new();
            unusable.retain(|(_, method)| named.insert((method.channel, method.method_id)));
            let cannot_be_used = unusable.iter().map(|(_, method)| (*method).clone());
            let why = NoRuleSends::why(channels_off, cannot_be_used.collect());
            let mut rule = DueRule {
                claim: SENT_NOWHERE_CLAIM_KEY.to_string(),
                rule_id: None,
                push_level: None,
                methods: Vec::new(),
                unusable,
            };
            if switches.is_fallback_off {
                return Ok(PagePlan::Nowhere(why, Fallback::SwitchedOff, rule));
            }
            rule.methods = self
                .select_zero_rule_fallback(page, &methods.usable, eval_policy, switches)
                .await?;
            if rule.methods.is_empty() {
                return Ok(PagePlan::Nowhere(why, Fallback::NoMethod, rule));
            }
            rule.claim = FALLBACK_CLAIM_KEY.to_string();
            return Ok(PagePlan::Fallback(why, rule));
        }

        // The job that runs later rules says it of them as well, but nobody keeps the page open
        // for rules that can send nothing.
        if !has_delayed_or_repeating_rules {
            for rule in &mut cannot_send_later {
                rule.unusable
                    .retain(|(_, method)| seen.insert((method.channel, method.method_id)));
            }
            due.extend(cannot_send_later);
        }
        Ok(PagePlan::Rules {
            due,
            has_rules_left: has_delayed_or_repeating_rules,
        })
    }

    /// Finds the page of a person in a run, and starts it.
    async fn start_page_of(
        &self,
        project_id: Uuid,
        execution_log_id: Uuid,
        user_id: Uuid,
        message: &str,
    ) -> Result<DispatchPageOutcome, sqlx::Error> {
        let Some((page, status)) = self
            .load_page_row(project_id, execution_log_id, user_id)
            .await?
        else {
            return Ok(DispatchPageOutcome::NotSent);
        };
        // A page that starts now (`startUserNotificationRulesExecution`), not one promoted
        // from another policy's page, whose person was added as that one paged them.
        if status.as_deref() == Some(UserOnCallPageStatus::Scheduled.as_str()) {
            self.add_to_record_channels(&page).await;
        }
        self.start_page(&page, message).await
    }

    /// Starts `page`: runs the person's rules that are due as it starts, or their fallback.
    /// After an error nothing of it went out, and it can be started again: a rule that ran
    /// does not run twice.
    pub(crate) async fn start_page(
        &self,
        page: &LoadedPageRow,
        message: &str,
    ) -> Result<DispatchPageOutcome, sqlx::Error> {
        if page.lacks_what_it_tests() {
            self.note_unreadable_test(page).await?;
            return Ok(DispatchPageOutcome::NotSent);
        }
        let eval_policy = self.rule_evaluation_policy().await?;
        let switches = self.paging_switches(page.project_id).await?;
        let methods = self
            .load_user_methods(page.project_id, page.user_id, eval_policy)
            .await?;
        let scope = self.resolve_rule_scope(page).await?;
        let plan = self
            .plan_page_rule_deliveries(page, &scope, &methods, eval_policy, &switches)
            .await?;
        let (due, mut has_rules_left, fallback) = match plan {
            PagePlan::Rules {
                due,
                has_rules_left,
            } => (due, has_rules_left, None),
            PagePlan::Fallback(why, rule) => {
                let mut channels: Vec<_> = rule.methods.iter().map(|m| m.channel.name()).collect();
                channels.dedup();
                (vec![rule], false, Some((why, Fallback::To(channels))))
            }
            PagePlan::Nowhere(why, fallback, rule) => {
                let not_sent = rule.not_sent();
                if !not_sent.is_empty() {
                    self.write_notifications(page, &rule.claim, &[], &not_sent)
                        .await?;
                }
                let nothing_sent = FirstTries::default();
                self.note_fallback(page, &scope, why, (fallback, None), nothing_sent)
                    .await?;
                return Ok(DispatchPageOutcome::NotSent);
            }
            PagePlan::OptedOut => {
                self.note_opt_out(page, &scope).await?;
                return Ok(DispatchPageOutcome::NotSent);
            }
        };
        let mut cannot_be_sent = Vec::new();
        if due.iter().all(|rule| rule.methods.is_empty()) {
            for rule in due {
                let not_sent = rule.not_sent();
                if self
                    .write_notifications(page, &rule.claim, &[], &not_sent)
                    .await?
                    .is_some()
                {
                    cannot_be_sent.extend(not_sent.iter().map(|line| line.id));
                }
            }
            self.note_page(
                page,
                UserOnCallPageStatus::Executing,
                WAITING_FOR_LATER_RULES_MESSAGE,
                SENT_LINE,
            )
            .await?;
            self.tell_feed_of(&cannot_be_sent).await;
            return Ok(DispatchPageOutcome::WaitingForDelayedRules);
        }

        // Each due rule is claimed with its notifications, and they are sent behind the
        // pager. Matching Node (`UserOnCallLogService.onCreateSuccess` +
        // `UserNotificationRuleService`): once a responder's notifications are handed over,
        // `UserOnCallLog` transitions to `Executing`/`Completed` and
        // `OnCallDutyPolicyExecutionLogTimeline` to `"Notification Sent"`, whatever their
        // transports answer: `UserOnCallLogTimeline` and `EmailLog` say so.
        let mut to_send = self.page_to_send(page, message, true).await?;
        let (own_entry_to_come, own_entry) = OwnEntry::to_come();
        to_send.own_entry = Some(own_entry);
        let mut notifications = Vec::new();
        let (mut held, mut failed) = (Held::default(), None);
        for rule in due {
            let not_sent = rule.not_sent();
            let of_rule: Vec<NotificationToSend> = rule
                .methods
                .into_iter()
                .map(|method| {
                    NotificationToSend::new(rule.rule_id, method, rule.push_level.as_deref(), 0)
                })
                .collect();
            match self
                .write_notifications(page, &rule.claim, &of_rule, &not_sent)
                .await
            {
                Ok(Some(of_these)) => {
                    notifications.extend(of_these.without(of_rule));
                    held.add(of_these);
                    cannot_be_sent.extend(not_sent.iter().map(|line| line.id));
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(
                        user_on_call_log_id = %page.user_on_call_log_id,
                        %error,
                        "Could not run a notification rule of a page; the job that runs every minute does"
                    );
                    failed = Some(error);
                }
            }
        }
        if let Some(error) = failed {
            if notifications.is_empty() && held.line().is_none() {
                return Err(error);
            }
            has_rules_left = true;
        }
        let first_tries = self.send_behind(to_send, notifications).await;

        let noted = if let Some((why, fallback)) = fallback {
            // What it says of the page names the methods that cannot be used: the feed is told
            // of them with it.
            cannot_be_sent.clear();
            self.note_fallback(page, &scope, why, (fallback, held.line()), first_tries)
                .await
        } else {
            let status = if has_rules_left {
                UserOnCallPageStatus::Executing
            } else {
                UserOnCallPageStatus::Completed
            };
            let message = match held.line() {
                Some(line) => line,
                None if page.is_test_page => TEST_PAGE_RULES_RAN_MESSAGE,
                None => ON_CALL_PAGE_SENT_STATUS_MESSAGE,
            };
            self.note_page(page, status, message, (STEP_NOTIFICATION_SENT, message))
                .await
        };
        // The page went out: a note of it that cannot be written does not send it again.
        if let Err(error) = noted {
            tracing::error!(
                user_on_call_log_id = %page.user_on_call_log_id,
                %error,
                "Could not note that a page went out"
            );
        }
        // The feed says who is paged, and may say now what could not be sent.
        drop(own_entry_to_come);
        held.catch_up(&self.pool).await;
        self.tell_feed_of(&cannot_be_sent).await;
        Ok(DispatchPageOutcome::Sent)
    }

    /// Leaves a page that could not be started to the job that runs every minute: it starts
    /// what it finds paging (`handStartedLogToTheWorker`).
    async fn leave_page_to_job(&self, project_id: Uuid, execution_log_id: Uuid, user_id: Uuid) {
        let left = sqlx::query(
            r#"UPDATE "UserOnCallLog"
               SET "status" = 'Executing', "version" = "version" + 1, "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "onCallDutyPolicyExecutionLogId" = $2 AND "userId" = $3
                 AND "status" IN ('Scheduled', 'Started') AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(execution_log_id)
        .bind(user_id)
        .execute(&self.pool)
        .await;
        if let Err(error) = left {
            tracing::error!(
                %execution_log_id,
                %user_id,
                %error,
                "Could not leave a page to the job that runs every minute; it finds the page a minute later"
            );
        }
    }
}

#[async_trait]
impl NotificationDispatcher for LiveNotificationDispatcher {
    async fn dispatch_page(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .dispatch_page_outcome(project_id, execution_log_id, user_id, message)
            .await?
            .is_reached())
    }

    async fn dispatch_page_outcome(
        &self,
        project_id: &str,
        execution_log_id: &str,
        user_id: &str,
        message: &str,
    ) -> Result<DispatchPageOutcome, DomainError> {
        let (Ok(project_id), Ok(execution_log_id), Ok(user_id)) = (
            Uuid::parse_str(project_id.trim()),
            Uuid::parse_str(execution_log_id.trim()),
            Uuid::parse_str(user_id.trim()),
        ) else {
            return Ok(DispatchPageOutcome::NotSent);
        };
        match self
            .start_page_of(project_id, execution_log_id, user_id, message)
            .await
        {
            Ok(outcome) => Ok(outcome),
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %execution_log_id,
                    %user_id,
                    %error,
                    "Could not start a page; the job that runs every minute starts it again"
                );
                self.leave_page_to_job(project_id, execution_log_id, user_id)
                    .await;
                Ok(DispatchPageOutcome::StartsLater)
            }
        }
    }

    async fn dispatch_setup_reminder(
        &self,
        project_id: &str,
        person: &PersonReadiness,
    ) -> Result<(), DomainError> {
        let Some(mail) = &self.mail_service else {
            return Err(DomainError::ServiceUnavailable(
                SETUP_REMINDER_NOT_SENT_MESSAGE.to_string(),
            ));
        };
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let project_name: Option<String> = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications"))?;
        let project = (project_id, project_name.as_deref().unwrap_or_default());
        let dashboard = format!("{}/dashboard", self.public_base_url);
        let SetupReminder { subject, message } = SetupReminder::to(person, project, &dashboard);

        let email = OutgoingEmail {
            to_email: person.user_email.trim().to_string(),
            envelope: EmailEnvelope::simple_message(&subject, &message),
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(project_uuid.to_string()),
            about: EmailAbout {
                user_id: Some(person.user_id.clone()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };

        mail.send(&email, &options).await.map_err(|err| match err {
            EmailSendError::BadData(m) | EmailSendError::NotNow(m) => DomainError::BadData(m),
            EmailSendError::ProjectBlocked(m) => DomainError::Forbidden(m),
            other => DomainError::ServiceUnavailable(other.to_string()),
        })
    }

    async fn dispatch_admin_notification_rule_change(
        &self,
        project_id: &str,
        actor_user_id: &str,
        target_user_id: &str,
        action: &str,
    ) -> Result<(), DomainError> {
        let Some(mail) = &self.mail_service else {
            return Ok(());
        };
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(());
        };
        let Ok(actor_uuid) = Uuid::parse_str(actor_user_id.trim()) else {
            return Ok(());
        };
        let Ok(target_uuid) = Uuid::parse_str(target_user_id.trim()) else {
            return Ok(());
        };
        let owner_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "email" FROM "User"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(target_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications"))?;
        let Some((_, owner_email_opt)) = owner_row else {
            return Ok(());
        };
        let owner_email = owner_email_opt
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if owner_email.is_empty() {
            return Ok(());
        }
        let actor_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "email" FROM "User"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(actor_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications"))?;
        let actor_description = match actor_row {
            Some((name, email)) => {
                let n = name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("A Project Admin");
                let e = email
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(actor_user_id);
                format!("{n} ({e})")
            }
            None => format!("A Project Admin ({actor_user_id})"),
        };
        let project_name: String = sqlx::query_scalar(
            r#"SELECT "name" FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_err("live_notifications"))?
        .unwrap_or_else(|| "your project".to_string());

        let verb = match action {
            "Create" => "added",
            "Delete" => "deleted",
            _ => "changed",
        };
        let subject = format!("Your on-call notification rules were {verb} by an administrator");
        let consequence = if action == "Delete" {
            "Your notification rules decide how OneUptime reaches you when you are paged. With them removed you may no longer be notified when you are on call, so add new rules if this was not what you expected, and tell your Project Owners."
        } else {
            "Your notification rules decide how OneUptime reaches you when you are paged. If you were not expecting this change, review your rules now and tell your Project Owners."
        };
        let trimmed_base = self.public_base_url.trim();
        let settings_link = (!trimmed_base.is_empty()).then(|| {
            format!(
                "{}/dashboard/{}/user-settings/on-call-rules",
                trimmed_base.trim_end_matches('/'),
                project_uuid
            )
        });
        let mut message = SafeHtml::new()
            .text(&actor_description)
            .lit(" ")
            .lit(verb)
            .lit(" your on-call notification rules in ")
            .text(&project_name)
            .lit(".<br/><br/>")
            .lit(consequence);
        if let Some(href) = settings_link.as_deref() {
            message = message
                .lit("<br/><br/>")
                .link(href, "Review your notification rules");
        }

        let email = OutgoingEmail {
            to_email: owner_email,
            envelope: EmailEnvelope::simple_message(&subject, &message),
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: Some(project_uuid.to_string()),
            about: EmailAbout {
                user_id: Some(target_uuid.to_string()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        if let Err(err) = mail.send(&email, &options).await {
            tracing::warn!(
                error = %err,
                project_id = %project_uuid,
                target_user_id = %target_uuid,
                "could not send admin notification rule change email"
            );
        }
        Ok(())
    }

    async fn refresh_holiday_calendar(
        &self,
        calendar: &HolidayCalendarRecord,
    ) -> Result<Vec<HolidayDates>, CalendarReadFailure> {
        let link = calendar.calendar_url.as_deref().unwrap_or_default();
        let (link, _host) =
            normalize_external_calendar_link(link).map_err(|_| CalendarReadError::NotAllowed)?;
        let text = fetch_calendar(&link, &self.calendar_access()).await?;
        let now = Utc::now();
        Ok(work_out(move || parse_ics_holidays_in_window(&text, now)).await?)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DispatchChannel {
    Push,
    Email,
    Slack,
    MicrosoftTeams,
    Mattermost,
    Sms,
    Call,
    WhatsApp,
    Telegram,
    Webhook,
    CustomChannel,
}

impl DispatchChannel {
    pub(crate) const fn timeline_column(self) -> &'static str {
        match self {
            Self::Push => "userPushId",
            Self::Email => "userEmailId",
            Self::Slack => "userSlackId",
            Self::MicrosoftTeams => "userMicrosoftTeamsId",
            Self::Mattermost => "userMattermostId",
            Self::Sms => "userSmsId",
            Self::Call => "userCallId",
            Self::WhatsApp => "userWhatsAppId",
            Self::Telegram => "userTelegramId",
            Self::Webhook => "userWebhookId",
            Self::CustomChannel => "customNotificationChannelId",
        }
    }

    pub(crate) const fn to_notification_channel(self) -> NotificationChannel {
        match self {
            Self::Push => NotificationChannel::Push,
            Self::Email => NotificationChannel::Email,
            Self::Slack => NotificationChannel::Slack,
            Self::MicrosoftTeams => NotificationChannel::MicrosoftTeams,
            Self::Mattermost => NotificationChannel::Mattermost,
            Self::Sms => NotificationChannel::Sms,
            Self::Call => NotificationChannel::Call,
            Self::WhatsApp => NotificationChannel::WhatsApp,
            Self::Telegram => NotificationChannel::Telegram,
            Self::Webhook => NotificationChannel::Webhook,
            Self::CustomChannel => NotificationChannel::CustomChannel,
        }
    }

    pub(crate) const fn from_notification_channel(ch: NotificationChannel) -> Self {
        match ch {
            NotificationChannel::Push => Self::Push,
            NotificationChannel::Email => Self::Email,
            NotificationChannel::Slack => Self::Slack,
            NotificationChannel::MicrosoftTeams => Self::MicrosoftTeams,
            NotificationChannel::Mattermost => Self::Mattermost,
            NotificationChannel::Sms => Self::Sms,
            NotificationChannel::Call => Self::Call,
            NotificationChannel::WhatsApp => Self::WhatsApp,
            NotificationChannel::Telegram => Self::Telegram,
            NotificationChannel::Webhook => Self::Webhook,
            NotificationChannel::CustomChannel => Self::CustomChannel,
        }
    }

    pub(crate) const fn from_page_channel(channel: OnCallPageChannel) -> Self {
        match channel {
            OnCallPageChannel::Push => Self::Push,
            OnCallPageChannel::Email => Self::Email,
            OnCallPageChannel::Slack => Self::Slack,
            OnCallPageChannel::MicrosoftTeams => Self::MicrosoftTeams,
            OnCallPageChannel::Mattermost => Self::Mattermost,
            OnCallPageChannel::Sms => Self::Sms,
            OnCallPageChannel::Call => Self::Call,
            OnCallPageChannel::WhatsApp => Self::WhatsApp,
            OnCallPageChannel::Telegram => Self::Telegram,
            OnCallPageChannel::Webhook => Self::Webhook,
            OnCallPageChannel::CustomChannel => Self::CustomChannel,
        }
    }

    pub(crate) const fn delivery_channel(self) -> DeliveryChannel {
        match self {
            Self::Email => DeliveryChannel::Email,
            Self::Sms => DeliveryChannel::Sms,
            Self::Call => DeliveryChannel::Call,
            Self::Push => DeliveryChannel::Push,
            Self::WhatsApp => DeliveryChannel::WhatsApp,
            Self::Telegram => DeliveryChannel::Telegram,
            Self::Slack => DeliveryChannel::Slack,
            Self::MicrosoftTeams => DeliveryChannel::MicrosoftTeams,
            Self::Mattermost => DeliveryChannel::Mattermost,
            Self::Webhook => DeliveryChannel::Webhook,
            Self::CustomChannel => DeliveryChannel::CustomChannel,
        }
    }

    pub(crate) fn sending_message(self, destination: &str, repeat_number: u32) -> String {
        match self {
            Self::Email => format!("Sending email to {destination}."),
            Self::Sms => format!("Sending SMS to {destination}."),
            Self::Call => format!("Making a call to {destination}."),
            Self::WhatsApp => format!("Sending WhatsApp message to {destination}."),
            Self::Telegram => "Sending Telegram message.".to_string(),
            Self::Slack => "Sending Slack message.".to_string(),
            Self::MicrosoftTeams => "Sending Microsoft Teams message.".to_string(),
            Self::Mattermost => "Sending Mattermost message.".to_string(),
            Self::Push => {
                if repeat_number > 0 {
                    format!("Sending repeat push notification (#{repeat_number}).")
                } else {
                    "Sending push notification.".to_string()
                }
            }
            Self::Webhook | Self::CustomChannel => "Sending webhook notification.".to_string(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct DispatchTargetMethod {
    pub(crate) channel: DispatchChannel,
    pub(crate) method_id: Uuid,
    pub(crate) destination: String,
    pub(crate) extra: Option<String>,
    pub(crate) device_name: Option<String>,
    pub(crate) custom_channel_name: Option<String>,
    pub(crate) custom_channel: Option<CustomChannelConfig>,
    pub(crate) secret: Option<String>,
    pub(crate) is_critical: bool,
    pub(crate) critical_sound: Option<String>,
    pub(crate) critical_volume: Option<u8>,
    pub(crate) is_verified: bool,
    pub(crate) added_by_admin: bool,
}

impl DispatchTargetMethod {
    pub(crate) fn custom_channel_identity(&self) -> Option<CustomChannelIdentity> {
        if self.channel != DispatchChannel::CustomChannel {
            return None;
        }
        CustomChannelIdentity::of(
            self.method_id.to_string(),
            self.custom_channel_name.as_deref(),
        )
    }
}

#[derive(Clone)]
pub(crate) struct LoadedPageRow {
    pub(crate) user_on_call_log_id: Uuid,
    pub(crate) project_id: Uuid,
    pub(crate) user_id: Uuid,
    pub(crate) execution_log_id: Uuid,
    pub(crate) policy_id: Option<Uuid>,
    pub(crate) execution_log_timeline_id: Uuid,
    pub(crate) escalation_rule_id: Option<Uuid>,
    /// The team the person is paged as a member of.
    pub(crate) team_id: Option<Uuid>,
    /// The schedule that names them: they are on call in it, or next.
    pub(crate) schedule_id: Option<Uuid>,
    pub(crate) event_type: String,
    pub(crate) incident_id: Option<Uuid>,
    pub(crate) alert_id: Option<Uuid>,
    pub(crate) incident_episode_id: Option<Uuid>,
    pub(crate) alert_episode_id: Option<Uuid>,
    pub(crate) is_test_page: bool,
    pub(crate) test_page_record_kind: Option<String>,
    pub(crate) test_page_severity_id: Option<Uuid>,
}

/// A person's page, read with its run's test columns.
fn page_row_of(row: &PgRow) -> Result<LoadedPageRow, sqlx::Error> {
    let event_type: String = row.try_get("userNotificationEventType")?;
    let test_page_record_kind: Option<String> = row.try_get("testPageRecordKind")?;
    Ok(LoadedPageRow {
        user_on_call_log_id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        user_id: row.try_get("userId")?,
        execution_log_id: row.try_get("onCallDutyPolicyExecutionLogId")?,
        policy_id: row.try_get("onCallDutyPolicyId")?,
        execution_log_timeline_id: row.try_get("onCallDutyPolicyExecutionLogTimelineId")?,
        escalation_rule_id: row.try_get("onCallDutyPolicyEscalationRuleId")?,
        team_id: row.try_get("userBelongsToTeamId")?,
        schedule_id: row.try_get("onCallDutyScheduleId")?,
        incident_id: row.try_get("triggeredByIncidentId")?,
        alert_id: row.try_get("triggeredByAlertId")?,
        incident_episode_id: row.try_get("triggeredByIncidentEpisodeId")?,
        alert_episode_id: row.try_get("triggeredByAlertEpisodeId")?,
        is_test_page: event_type.eq_ignore_ascii_case("Test Page")
            || test_page_record_kind.is_some(),
        test_page_record_kind,
        test_page_severity_id: row.try_get("testPageSeverityId")?,
        event_type,
    })
}

impl LoadedPageRow {
    pub(crate) fn trigger_type(&self) -> Option<TriggerType> {
        if self.incident_id.is_some() {
            Some(TriggerType::Incident)
        } else if self.alert_id.is_some() {
            Some(TriggerType::Alert)
        } else if self.incident_episode_id.is_some() {
            Some(TriggerType::IncidentEpisode)
        } else if self.alert_episode_id.is_some() {
            Some(TriggerType::AlertEpisode)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Default)]
struct PageContent {
    project_name: String,
    record_number: String,
    /// The record's number on its own, and with the project's prefix.
    number: Option<i32>,
    number_with_prefix: Option<String>,
    record_title: String,
    record_description: String,
    root_cause: String,
    severity_name: String,
    severity_color: String,
    state_name: String,
    state_color: String,
    page_again_number: Option<i32>,
    page_message: Option<String>,
    is_observer_page: bool,
    triggered_by_name: Option<String>,
}

fn strip_duplicate_page_prefix(text: &str) -> &str {
    let trimmed = text.trim();
    for prefix in [
        "On-Call Page:",
        "on-call page:",
        "ON-CALL PAGE:",
        "OneUptime On-Call Page:",
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let r = rest.trim();
            if !r.is_empty() {
                return r;
            }
        }
    }
    trimmed
}

#[cfg(test)]
fn decode_b64_flexible(raw: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| URL_SAFE.decode(trimmed))
        .or_else(|_| B64_STANDARD.decode(trimmed))
        .ok()
}

/// Assembles a standard RFC 5958 PKCS#8 v1 DER document for an EC P-256 keypair from
/// base64url/base64 VAPID public (65-byte uncompressed `0x04 || X || Y`) and private
/// (32-byte big-endian scalar) keys, as stored in `VAPID_PUBLIC_KEY` / `VAPID_PRIVATE_KEY`
/// or `"InstanceVapidKey"`.
#[cfg(test)]
pub(crate) fn assemble_p256_pkcs8_der(pub_b64: &str, priv_b64: &str) -> Option<Vec<u8>> {
    let pub_bytes = decode_b64_flexible(pub_b64)?;
    let priv_bytes = decode_b64_flexible(priv_b64)?;
    if pub_bytes.len() != 65 || pub_bytes[0] != 0x04 || priv_bytes.len() != 32 {
        return None;
    }
    let mut der = Vec::with_capacity(138);
    // SEQUENCE (135 bytes)
    der.extend_from_slice(&[0x30, 0x81, 0x87]);
    // INTEGER 0 (version)
    der.extend_from_slice(&[0x02, 0x01, 0x00]);
    // AlgorithmIdentifier: id-ecPublicKey (1.2.840.10045.2.1), prime256v1 (1.2.840.10045.3.1.7)
    der.extend_from_slice(&[
        0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86,
        0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
    ]);
    // OCTET STRING (109 bytes) wrapping ECPrivateKey SEQUENCE (107 bytes)
    der.extend_from_slice(&[0x04, 0x6d, 0x30, 0x6b]);
    // ECPrivateKey version INTEGER 1
    der.extend_from_slice(&[0x02, 0x01, 0x01]);
    // privateKey OCTET STRING (32 bytes)
    der.extend_from_slice(&[0x04, 0x20]);
    der.extend_from_slice(&priv_bytes);
    // [1] EXPLICIT BIT STRING (65-byte uncompressed public point, 0 unused bits)
    der.extend_from_slice(&[0xa1, 0x44, 0x03, 0x42, 0x00]);
    der.extend_from_slice(&pub_bytes);
    Some(der)
}

fn fit(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page of nobody in particular, for the records named.
    fn page_for(records: [Option<Uuid>; 4]) -> LoadedPageRow {
        let [incident_id, alert_id, incident_episode_id, alert_episode_id] = records;
        LoadedPageRow {
            user_on_call_log_id: Uuid::nil(),
            project_id: Uuid::from_u128(7),
            user_id: Uuid::nil(),
            execution_log_id: Uuid::nil(),
            policy_id: None,
            execution_log_timeline_id: Uuid::nil(),
            escalation_rule_id: None,
            team_id: None,
            schedule_id: None,
            event_type: "Incident Created".to_string(),
            incident_id,
            alert_id,
            incident_episode_id,
            alert_episode_id,
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
        }
    }

    #[test]
    fn a_page_adds_its_person_to_the_channels_of_the_one_record_it_is_for() {
        let id = Some(Uuid::from_u128(42));
        let cases = [
            ([id, None, None, None], WorkspaceEventType::Incident),
            ([None, id, None, None], WorkspaceEventType::Alert),
            ([None, None, id, None], WorkspaceEventType::IncidentEpisode),
            ([None, None, None, id], WorkspaceEventType::AlertEpisode),
        ];
        for (records, event_type) in cases {
            assert_eq!(
                paged_record(&page_for(records)),
                Some(WorkspaceRecord::new(
                    Uuid::from_u128(7).to_string(),
                    event_type,
                    Uuid::from_u128(42).to_string(),
                ))
            );
        }
        // A page for no record, or for two, adds nobody anywhere.
        assert_eq!(paged_record(&page_for([None; 4])), None);
        assert_eq!(paged_record(&page_for([id, id, None, None])), None);
    }

    fn utc_date(y: i32, m: u32, d: u32) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
        let nd = NaiveDate::from_ymd_opt(y, m, d).ok_or("invalid test date")?;
        Ok(NaiveDateTime::from(nd).and_utc())
    }

    #[test]
    fn parses_all_day_events_ignores_timed_meetings_and_expands_rrule_rdate_exdate_overrides(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ics = concat!(
            "BEGIN:VCALENDAR\r\n",
            "VERSION:2.0\r\n",
            "PRODID:-//OneUptime//Holidays//EN\r\n",
            // Annual fixed holiday starting in 2020 -> must expand into 2026!
            "BEGIN:VEVENT\r\n",
            "UID:xmas@example.com\r\n",
            "DTSTART;VALUE=DATE:20201225\r\n",
            "DTEND;VALUE=DATE:20201226\r\n",
            "RRULE:FREQ=YEARLY\r\n",
            "SUMMARY:Christmas\r\n",
            "  Day\\, Observed\r\n",
            "BEGIN:VALARM\r\n",
            "TRIGGER:-PT15M\r\n",
            "DURATION:PT5M\r\n",
            "SUMMARY:Alarm text that must not overwrite VEVENT summary\r\n",
            "END:VALARM\r\n",
            "END:VEVENT\r\n",
            // US Thanksgiving: 4th Thursday of November (2026-11-26)
            "BEGIN:VEVENT\r\n",
            "UID:thanksgiving@example.com\r\n",
            "DTSTART;VALUE=DATE:20201126\r\n",
            "DTEND;VALUE=DATE:20201127\r\n",
            "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=4TH\r\n",
            "SUMMARY:Thanksgiving\r\n",
            "END:VEVENT\r\n",
            // US Memorial Day: last Monday of May (2026-05-25)
            "BEGIN:VEVENT\r\n",
            "UID:memorial@example.com\r\n",
            "DTSTART;VALUE=DATE:20200525\r\n",
            "DTEND;VALUE=DATE:20200526\r\n",
            "RRULE:FREQ=YEARLY;BYMONTH=5;BYDAY=-1MO\r\n",
            "SUMMARY:Memorial Day\r\n",
            "END:VEVENT\r\n",
            // Recurring holiday with EXDATE & RDATE & RECURRENCE-ID override
            "BEGIN:VEVENT\r\n",
            "UID:newyear@example.com\r\n",
            "DTSTART;VALUE=DATE:20260101\r\n",
            "DURATION:P2D\r\n",
            "RRULE:FREQ=YEARLY;COUNT=2\r\n",
            "EXDATE;VALUE=DATE:20270101\r\n",
            "RDATE;VALUE=DATE:20260619\r\n",
            "SUMMARY:New Year Holiday\r\n",
            "END:VEVENT\r\n",
            // Timed meeting MUST be ignored (#14417 Finding 2)
            "BEGIN:VEVENT\r\n",
            "UID:standup@example.com\r\n",
            "DTSTART:20260704T090000Z\r\n",
            "DTEND:20260704T100000Z\r\n",
            "SUMMARY:Team Standup\r\n",
            "END:VEVENT\r\n",
            // Cancelled holiday MUST be ignored
            "BEGIN:VEVENT\r\n",
            "UID:cancelled@example.com\r\n",
            "STATUS:CANCELLED\r\n",
            "DTSTART;VALUE=DATE:20260801\r\n",
            "DTEND;VALUE=DATE:20260802\r\n",
            "SUMMARY:Cancelled Day\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );

        let now = utc_date(2026, 3, 1)?;
        let holidays = parse_ics_holidays_in_window(ics, now)?;
        assert!(
            !holidays
                .iter()
                .any(|h| h.name.as_deref() == Some("Team Standup")),
            "timed meetings must not be imported as holidays"
        );
        assert!(
            !holidays
                .iter()
                .any(|h| h.name.as_deref() == Some("Cancelled Day")),
            "cancelled events must not be imported"
        );
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("New Year Holiday")
                && h.starts_on == "2026-01-01"
                && h.ends_on == "2026-01-02"
        }));
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("New Year Holiday")
                && h.starts_on == "2026-06-19"
                && h.ends_on == "2026-06-20"
        }));
        assert!(
            !holidays.iter().any(|h| h.starts_on == "2027-01-01"),
            "EXDATE must exclude 2027-01-01"
        );
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("Memorial Day")
                && h.starts_on == "2026-05-25"
                && h.ends_on == "2026-05-25"
        }));
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("Thanksgiving")
                && h.starts_on == "2026-11-26"
                && h.ends_on == "2026-11-26"
        }));
        assert!(holidays.iter().any(|h| {
            h.name.as_deref() == Some("Christmas Day, Observed")
                && h.starts_on == "2026-12-25"
                && h.ends_on == "2026-12-25"
        }));

        assert_eq!(
            parse_ics_holidays_in_window("not an ics file", now),
            Err(ou_ical::CalendarError::NotACalendar)
        );
        Ok(())
    }

    #[test]
    fn recurrence_id_override_replaces_master_occurrence() -> Result<(), Box<dyn std::error::Error>>
    {
        let ics = concat!(
            "BEGIN:VCALENDAR\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:company-day@example.com\r\n",
            "DTSTART;VALUE=DATE:20260401\r\n",
            "DTEND;VALUE=DATE:20260402\r\n",
            "RRULE:FREQ=MONTHLY;COUNT=2\r\n",
            "SUMMARY:Company Day\r\n",
            "END:VEVENT\r\n",
            "BEGIN:VEVENT\r\n",
            "UID:company-day@example.com\r\n",
            "RECURRENCE-ID;VALUE=DATE:20260501\r\n",
            "DTSTART;VALUE=DATE:20260504\r\n",
            "DTEND;VALUE=DATE:20260505\r\n",
            "SUMMARY:Company Day Moved\r\n",
            "END:VEVENT\r\n",
            "END:VCALENDAR\r\n",
        );
        let holidays = parse_ics_holidays_in_window(ics, utc_date(2026, 4, 1)?)?;
        assert_eq!(holidays.len(), 2);
        assert_eq!(holidays[0].starts_on, "2026-04-01");
        assert_eq!(holidays[0].name.as_deref(), Some("Company Day"));
        assert_eq!(holidays[1].starts_on, "2026-05-04");
        assert_eq!(holidays[1].name.as_deref(), Some("Company Day Moved"));
        Ok(())
    }

    #[test]
    fn assembles_valid_p256_pkcs8_der_for_vapid() -> Result<(), Box<dyn std::error::Error>> {
        // Test vector: private scalar = 1, public point = P-256 generator G.
        let mut priv_bytes = [0u8; 32];
        priv_bytes[31] = 1;
        let pub_bytes: [u8; 65] = [
            0x04, // uncompressed
            0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4,
            0x40, 0xf2, 0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45,
            0xd8, 0x98, 0xc2, 0x96, // Gx
            0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f,
            0x9e, 0x16, 0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68,
            0x37, 0xbf, 0x51, 0xf5, // Gy
        ];
        let der = assemble_p256_pkcs8_der(
            &URL_SAFE_NO_PAD.encode(pub_bytes),
            &URL_SAFE_NO_PAD.encode(priv_bytes),
        )
        .ok_or("failed to assemble PKCS#8 DER")?;
        let auth = ou_notifications::messaging_push::build_vapid_authorization(
            "https://fcm.googleapis.com/fcm/send/test",
            "mailto:oncall@example.com",
            &der,
            1_700_000_000,
        )?;
        assert!(auth.starts_with("vapid t="));
        assert!(auth.contains(", k="));
        Ok(())
    }

    /// Somebody else's calendar may say any number: its holidays are read, whatever they say.
    #[test]
    fn a_calendar_with_any_numbers_is_read() -> Result<(), Box<dyn std::error::Error>> {
        let now = utc_date(2026, 12, 17)?;
        for number in [
            "4294967295",
            "1000000",
            "99999999999999",
            "9223372036854775807",
        ] {
            let mut ics = "BEGIN:VCALENDAR\r\n".to_string();
            for freq in ["DAILY", "WEEKLY", "MONTHLY", "YEARLY"] {
                ics.push_str(&format!(
                    "BEGIN:VEVENT\r\nUID:{freq}\r\nDTSTART;VALUE=DATE:20261224\r\nRRULE:FREQ={freq};INTERVAL={number}\r\nSUMMARY:{freq}\r\nEND:VEVENT\r\n"
                ));
            }
            for unit in ["PREFIXD", "PREFIXW", "PTPREFIXH", "PTPREFIXS"] {
                let length = unit.replace("PREFIX", number);
                let length = if length.starts_with("PT") {
                    length
                } else {
                    format!("P{length}")
                };
                ics.push_str(&format!(
                    "BEGIN:VEVENT\r\nUID:{unit}\r\nDTSTART;VALUE=DATE:20261225\r\nDURATION:{length}\r\nSUMMARY:{unit}\r\nEND:VEVENT\r\n"
                ));
            }
            ics.push_str("END:VCALENDAR\r\n");
            let holidays = parse_ics_holidays_in_window(&ics, now)
                .map_err(|err| format!("{number}: {err}"))?;
            // A length too large to be read is one day, one of more than a year no holiday.
            let too_long = match number {
                "1000000" => "PREFIXD",
                "4294967295" => "PTPREFIXS",
                _ => "",
            };
            for name in [
                "DAILY",
                "WEEKLY",
                "MONTHLY",
                "YEARLY",
                "PREFIXD",
                "PTPREFIXS",
            ] {
                assert_eq!(
                    holidays
                        .iter()
                        .any(|holiday| holiday.name.as_deref() == Some(name)),
                    name != too_long,
                    "{number} {name}: {holidays:?}"
                );
            }
        }
        Ok(())
    }
}
