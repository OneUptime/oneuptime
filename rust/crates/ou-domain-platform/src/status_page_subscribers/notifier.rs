//! Live status page subscriber notification delivery (email, SMS, Slack, Teams, webhooks).

use super::*;
use crate::state::{
    SubscriberMessageTemplate, SubscriberNotificationKind, SubscriberNotificationMessage,
    SubscriberNotifier, TeamUnsubscribeNotice,
};
use async_trait::async_trait;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::milestones::ProjectMilestones;
use ou_db_pg::{AccessChangeRelay, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_delivery_ledger::{
    DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryDispatch, DeliveryProvider,
};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_i18n::dates::write_digits;
use ou_i18n::ServerTranslator;
use ou_notifications::another_try::NotSent;
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::email::{list_unsubscribe_headers, one_click_unsubscribe_url_from_page_link};
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_senders::{
    send_confirm_status_page_subscription_with_headers,
    send_manage_status_page_subscription_with_headers, send_subscribed_to_status_page_with_headers,
    subscription_email_subject, StatusPageSubscriptionEmail, CONFIRM_SUBSCRIPTION_SUBJECT,
    MANAGE_SUBSCRIPTION_SUBJECT, SUBSCRIBED_SUBJECT,
};
use ou_notifications::email_service::{
    EmailSendOptions, MailService, OutgoingEmail, ProviderMailTransports,
};
use ou_notifications::email_settings::server_email_environment;
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::slack::{markdown_to_webhook_text, SlackClient};
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::telephony_config::write_sms_message;
use ou_workers::executors::status_page_subscribers::{
    compile_email_body_template, compile_plain_template,
};
use ou_workers::subscriber_webhook::try_subscriber_webhook;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use serde_json::{json, Map};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Production SubscriberNotifier backed by `ou_notifications::MailService`
// ============================================================================

/// Production [`SubscriberNotifier`] sending emails via [`MailService`], texts through the
/// page's own Call & SMS config or the server's settings ([`ChannelDispatcher::send_sms`]), and
/// Slack / Microsoft Teams / generic webhooks via SSRF-checked pinned HTTP requests. A message
/// is sent in a task of its own: the route that sends it answers without waiting for it to go
/// out, and what cannot be sent is logged, as Node's best-effort sends were. A new subscriber's
/// first message is sent by a job, which tries again.
#[derive(Debug, Clone)]
pub struct LiveSubscriberNotifier {
    mail_service: Option<Arc<MailService>>,
    /// What a phone subscriber's texts go out through, as Node's `SmsService.sendSms`: the
    /// project's SMS log, its balance charged on a billed install, and OneUptime Health >
    /// Delivery told on whose settings each went. None without a database.
    sms_dispatcher: Option<ChannelDispatcher>,
    /// What a Slack channel's messages are posted with (`SlackUtil`).
    slack: SlackClient,
    /// What a Microsoft Teams channel's messages are posted with (`MicrosoftTeamsUtil`).
    teams: MicrosoftTeamsClient,
    /// Which addresses the webhooks that the team added may have.
    team_webhooks: SsrfPolicy,
}

/// The Slack client a subscriber's channel is posted to with: its incoming webhooks only.
pub(super) fn subscriber_slack_client() -> SlackClient {
    SlackClient::new("https://slack.com/api", true)
}

/// The Microsoft Teams client a subscriber's channel is posted to with: its incoming
/// webhooks only.
pub(super) fn subscriber_teams_client() -> MicrosoftTeamsClient {
    MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true)
}

/// Node's `SubscriberSmsText.confirmSubscription`: the link that confirms the subscription
/// last, so a phone shows it whole.
pub(super) const CONFIRM_SUBSCRIPTION_SMS: &str = "Confirm your subscription to {{statusPageName}} by text message within {{hours}} hours. Not you? Ignore this and you will not be subscribed. {{confirmationUrl}}";

/// Node's `SubscriberSmsText.subscribed`: the welcome, with the unsubscribe link.
pub(super) const SUBSCRIBED_SMS: &str = "You have been subscribed to {{statusPageName}}. To unsubscribe, click on the link: {{unsubscribeUrl}}";

/// Node's `SubscriberSmsText.manageSubscription`: the link to manage the subscription.
pub(super) const MANAGE_SUBSCRIPTION_SMS: &str = "You have selected to manage your subscription for the status page: {{statusPageName}}. You can manage your subscription here: {{manageUrl}}";

/// A phone subscriber's own text, as Node wrote it: the page's own template of the manage
/// link's text as written (`compileTemplate`), else OneUptime's words in the subscriber's
/// language (`writeInLanguage`) as OneUptime writes its own texts (`writeDefaultSubscriberSms`):
/// in GSM-7's characters but for its links, or - in another script - as written.
pub(super) fn subscriber_sms_text(message: &SubscriberNotificationMessage) -> String {
    if let Some(text) = compiled_template_text(message) {
        return text;
    }
    let translator = ServerTranslator::for_reader(message.language.as_deref());
    let text = match message.kind {
        SubscriberNotificationKind::Confirmation => {
            let hours = write_digits(
                &CONFIRMATION_LINK_TTL_HOURS.to_string(),
                translator.language(),
            );
            translator.translate_template(
                CONFIRM_SUBSCRIPTION_SMS,
                &[
                    ("statusPageName", message.page_title.as_str()),
                    ("hours", hours.as_str()),
                    ("confirmationUrl", message.action_url.as_str()),
                ],
            )
        }
        SubscriberNotificationKind::Subscribed => translator.translate_template(
            SUBSCRIBED_SMS,
            &[
                ("statusPageName", message.page_title.as_str()),
                ("unsubscribeUrl", message.unsubscribe_url.as_str()),
            ],
        ),
        SubscriberNotificationKind::ManageSubscriptionLink => manage_subscription_words(message),
    };
    write_sms_message(&text)
}

/// Whom a subscriber's text is about, for its SMS log and its count: the page's project and
/// the page, and the page's own Call & SMS config, which it goes out through - else the
/// server's settings, never the project's default config.
pub(super) fn subscriber_sms_about(message: &SubscriberNotificationMessage) -> NotificationAbout {
    let id = |raw: &str| Uuid::parse_str(raw.trim()).ok();
    NotificationAbout {
        project_id: id(&message.project_id),
        status_page_id: id(&message.status_page_id),
        project_call_sms_config_id: message.call_sms_config_id.as_deref().and_then(id),
        is_to_status_page_subscriber: true,
        ..NotificationAbout::default()
    }
}

/// Configuration for building a [`LiveSubscriberNotifier`] with the server's real
/// encryption secrets, shared cache, billing/egress policy, and public base URL.
pub struct LiveSubscriberNotifierParts<'a> {
    /// PostgreSQL pool (`None` disables live email and SMS delivery).
    pub pool: Option<PgPool>,
    /// Server environment source (`GLOBAL_EMAIL_*`, `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, etc.).
    pub env: &'a EnvSource,
    /// Primary `ENCRYPTION_SECRET` used to decrypt `ProjectSMTPConfig` / `GlobalConfig` secrets.
    pub encryption_secret: Option<String>,
    /// Optional previous `ENCRYPTION_SECRET_PREVIOUS` for seamless key rotation.
    pub previous_encryption_secret: Option<String>,
    /// Shared cache backend for SMTP/Graph OAuth token caching (Valkey in HA mode).
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Whether SaaS billing mode is enabled (defaults private-address egress blocking).
    pub is_billing_enabled: bool,
    /// Public host fallback when `public_base_url` is blank.
    pub host: &'a str,
    /// Public server base URL (`{HTTP_PROTOCOL}://{HOST}`).
    pub public_base_url: &'a str,
    /// Shared activation milestone recorder (`#21824`).
    pub milestones: Option<Arc<ProjectMilestones>>,
}

impl std::fmt::Debug for LiveSubscriberNotifierParts<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveSubscriberNotifierParts")
            .field("has_pool", &self.pool.is_some())
            .field("has_encryption_secret", &self.encryption_secret.is_some())
            .field("has_cache", &self.cache.is_some())
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("host", &self.host)
            .field("public_base_url", &self.public_base_url)
            .finish_non_exhaustive()
    }
}

impl LiveSubscriberNotifier {
    /// Builds a notifier backed by an existing [`MailService`] (used by tests and callers
    /// that construct their own mail transport).
    pub fn with_mail_service(mail_service: Arc<MailService>) -> Self {
        Self {
            mail_service: Some(mail_service),
            sms_dispatcher: None,
            slack: subscriber_slack_client(),
            teams: subscriber_teams_client(),
            team_webhooks: webhook_ssrf_policy_from_process_env(),
        }
    }

    /// Sends a phone subscriber's texts through `dispatcher`: the page's own Call & SMS config
    /// or the server's settings, as every text a status page sends.
    #[must_use]
    pub fn with_sms_dispatcher(mut self, dispatcher: ChannelDispatcher) -> Self {
        self.sms_dispatcher = Some(dispatcher);
        self
    }

    /// Returns the shared production `MailService` if configured.
    pub fn mail_service(&self) -> Option<Arc<MailService>> {
        self.mail_service.clone()
    }

    /// Builds a production notifier backed by `pool` and the server's email settings, reading
    /// `ENCRYPTION_SECRET`, `ENCRYPTION_SECRET_PREVIOUS`, and `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`
    /// from `env`, with admin links addressed to `{public_base_url}/admin`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn from_env(
        pool: Option<PgPool>,
        env: &EnvSource,
        is_billing_enabled: bool,
        host: &str,
        public_base_url: &str,
    ) -> Self {
        Self::from_parts(LiveSubscriberNotifierParts {
            pool,
            env,
            encryption_secret: env.get_non_empty("ENCRYPTION_SECRET"),
            previous_encryption_secret: env.previous_encryption_secret(),
            cache: None,
            is_billing_enabled,
            host,
            public_base_url,
            milestones: None,
        })
    }

    /// Builds a production notifier with explicit encryption secrets and shared cache backend.
    pub fn from_parts(parts: LiveSubscriberNotifierParts<'_>) -> Self {
        let Some(pool) = parts.pool else {
            return Self {
                mail_service: None,
                sms_dispatcher: None,
                slack: subscriber_slack_client(),
                teams: subscriber_teams_client(),
                team_webhooks: webhook_ssrf_policy_from_process_env(),
            };
        };
        let pg_config = PgServiceConfig {
            encryption_secret: parts
                .encryption_secret
                .filter(|secret| !secret.trim().is_empty())
                .unwrap_or_else(|| parts.env.encryption_secret_or_default()),
            previous_encryption_secret: parts
                .previous_encryption_secret
                .or_else(|| parts.env.previous_encryption_secret()),
            ..PgServiceConfig::without_key()
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            pg_config,
        ));
        let reading = server_email_environment(parts.env);
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled: parts.is_billing_enabled,
            server_support_email: None,
            year: None,
        };
        let mut warnings = Vec::new();
        let block_private = ou_config::should_block_private_addresses(
            parts.env,
            parts.is_billing_enabled,
            &mut warnings,
        );
        for warning in &warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        let cache = parts
            .cache
            .unwrap_or_else(|| Arc::new(LocalCacheBackend::new(1024)));
        let trimmed_base = parts.public_base_url.trim().trim_end_matches('/');
        let admin_dashboard_url = if trimmed_base.is_empty() {
            format!("https://{}/admin", parts.host.trim_end_matches('/'))
        } else {
            format!("{trimmed_base}/admin")
        };
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(ProviderMailTransports::new(
                cache,
                EgressPolicy::new(block_private),
            )),
            reading,
            render_settings,
            admin_dashboard_url,
        ));
        // The owners are told by email when the project's SMS is off or its balance too low.
        let milestones = parts
            .milestones
            .or_else(|| ou_db_pg::server_service().and_then(|svc| svc.milestones()))
            .unwrap_or_else(|| {
                Arc::new(ProjectMilestones::new(
                    pool.clone(),
                    AccessChangeRelay::new(),
                    None,
                ))
            });
        let sms_dispatcher = ChannelDispatcher::for_server(
            pool,
            Some(Arc::clone(&mail)),
            parts.env,
            parts.is_billing_enabled,
            parts.public_base_url,
            milestones,
        );
        Self {
            mail_service: Some(mail),
            sms_dispatcher: Some(sms_dispatcher),
            slack: subscriber_slack_client(),
            teams: subscriber_teams_client(),
            team_webhooks: webhook_ssrf_policy_from_process_env(),
        }
    }

    /// One text to a phone subscriber about its own subscription (Node's `sendText`): through
    /// the page's own Call & SMS config, else the server's settings, written to the project's
    /// SMS log and charged to its balance on a billed install when the server's account sends
    /// it. A text that cannot be sent is in the SMS log, saying why, and never fails the
    /// subscription.
    async fn send_sms_message(
        &self,
        message: &SubscriberNotificationMessage,
    ) -> Result<(), NotSent> {
        let Some(dispatcher) = self.sms_dispatcher.as_ref() else {
            // No database to send it with: failed, as Node's `SmsService` failed with nothing
            // to send through.
            let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Sms)
                .for_project(Some(message.project_id.as_str()));
            dispatch.end_as_sent(false);
            return Err(NotSent::for_good("There is nothing to send a text with."));
        };
        let text = subscriber_sms_text(message);
        let about = subscriber_sms_about(message);
        let outcome = dispatcher
            .send_sms(&message.destination, &text, &about)
            .await;
        if outcome.sent {
            return Ok(());
        }
        tracing::warn!(
            subscriber_id = %message.subscriber_id,
            status = %outcome.log_status,
            detail = %outcome.status_message,
            "A status page subscriber's text was not sent"
        );
        Err(NotSent {
            why: outcome.status_message,
            another_try: outcome.another_try,
        })
    }

    /// A Slack, Microsoft Teams or webhook subscriber's message about its own subscription, as
    /// Node posted it: Slack's to its incoming webhook in Slack's own Markdown
    /// (`SlackUtil.sendMessageToChannelViaIncomingWebhook`, `convertMarkdownToSlackRichText`),
    /// Microsoft Teams' as a card made from the Markdown
    /// (`MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook`), and a webhook's as its
    /// event (`StatusPageSubscriberWebhookUtil.sendWebhookNotification`), its URL held to the
    /// rule for the team's own URLs when the team added the subscriber. A message its channel has
    /// no words for is not sent.
    pub(super) async fn send_webhook_message(
        &self,
        message: &SubscriberNotificationMessage,
    ) -> Result<(), NotSent> {
        let url = message.destination.trim();
        let outcome = match message.channel.as_str() {
            "slack" => {
                let Some(markdown) = subscriber_chat_message(message) else {
                    return Ok(());
                };
                let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Slack)
                    .via(DeliveryProvider::Slack)
                    .to_destination(DeliveryDestination::IncomingWebhook)
                    .on_settings(DeliveryConfig::Project)
                    .for_project(Some(message.project_id.as_str()));
                let sent = self
                    .slack
                    .send_incoming_webhook(url, &markdown_to_webhook_text(&markdown), None)
                    .await
                    .map_err(NotSent::from);
                dispatch.end_as_sent(sent.is_ok());
                sent
            }
            "microsoft-teams" => {
                let Some(markdown) = subscriber_chat_message(message) else {
                    return Ok(());
                };
                let mut dispatch = DeliveryDispatch::start(DeliveryChannel::MicrosoftTeams)
                    .via(DeliveryProvider::MicrosoftTeams)
                    .to_destination(DeliveryDestination::IncomingWebhook)
                    .on_settings(DeliveryConfig::Project)
                    .for_project(Some(message.project_id.as_str()));
                let sent = self
                    .teams
                    .send_incoming_webhook(url, "", &markdown)
                    .await
                    .map_err(NotSent::from);
                dispatch.end_as_sent(sent.is_ok());
                sent
            }
            _ => {
                let Some(payload) = subscriber_webhook_payload(message) else {
                    return Ok(());
                };
                let visitors = SsrfPolicy::default();
                let policy = if message.is_added_by_team {
                    &self.team_webhooks
                } else {
                    &visitors
                };
                try_subscriber_webhook(policy, url, &payload).await
            }
        };
        if let Err(not_sent) = &outcome {
            tracing::warn!(
                error = %not_sent.why,
                channel = %message.channel,
                subscriber_id = %message.subscriber_id,
                "Status page subscriber webhook delivery failed"
            );
        }
        outcome
    }
}

/// The default subject of a subscriber's own email of `kind` (`SubscriberEmailText`).
pub(super) fn default_email_subject(kind: SubscriberNotificationKind) -> &'static str {
    match kind {
        SubscriberNotificationKind::Confirmation => CONFIRM_SUBSCRIPTION_SUBJECT,
        SubscriberNotificationKind::Subscribed => SUBSCRIBED_SUBJECT,
        SubscriberNotificationKind::ManageSubscriptionLink => MANAGE_SUBSCRIPTION_SUBJECT,
    }
}

/// A subscriber's own email written with the page's own template (`BlankTemplate`): its body
/// filled with the message's values, escaped into its HTML (`compileEmailBodyTemplate`), and
/// its subject - the template's own, filled, else the default in the message's language.
pub(super) fn page_template_email(
    message: &SubscriberNotificationMessage,
    template: &SubscriberMessageTemplate,
) -> OutgoingEmail {
    let values = template_values(message);
    let body = compile_email_body_template(&template.template_body, &values, &HashSet::new());
    let subject = template
        .email_subject
        .as_deref()
        .map(|subject| compile_plain_template(subject, &values))
        .unwrap_or_else(|| {
            subscription_email_subject(
                default_email_subject(message.kind),
                &message.page_title,
                Some(message_language(message)),
            )
        });
    let mut vars = Map::new();
    vars.insert("body".to_string(), json!(body));
    OutgoingEmail {
        to_email: message.destination.clone(),
        envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("BlankTemplate.hbs".to_string()),
            vars,
            body: None,
            language: None,
        },
        ..OutgoingEmail::default()
    }
}

#[async_trait]
impl SubscriberNotifier for LiveSubscriberNotifier {
    /// Hands `message` to a task of its own, which sends it: the route answers without waiting
    /// for the email, the text or the post to go out, as Node's routes answered
    /// (`MailService.sendMail(...).catch`, the posts' `.then(...).catch`, the manage links sent
    /// in the background).
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage) {
        let notifier = self.clone();
        ou_runtime::requests::spawn(async move {
            notifier.deliver(message).await;
        });
    }

    async fn deliver_subscriber_message(
        &self,
        message: SubscriberNotificationMessage,
    ) -> Result<(), NotSent> {
        self.send_on_its_channel(&message).await
    }

    fn has_queue(&self) -> bool {
        self.mail_service
            .as_ref()
            .is_some_and(|mail| mail.has_queue())
    }

    /// Hands the notice to a task of its own, as Node's `notifyTeamOfUnsubscribe` sent its
    /// emails without waiting for them (`MailService.sendMail(...).catch`): the unsubscribe is
    /// answered without waiting for the team's email to go out.
    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice) {
        let notifier = self.clone();
        ou_runtime::requests::spawn(async move {
            notifier.send_team_notice(notice).await;
        });
    }
}

impl LiveSubscriberNotifier {
    /// Sends one subscriber's message on its channel, waiting for it to go out; what cannot be
    /// sent is logged.
    pub(super) async fn deliver(&self, message: SubscriberNotificationMessage) {
        let _ = self.send_on_its_channel(&message).await;
    }

    async fn send_on_its_channel(
        &self,
        message: &SubscriberNotificationMessage,
    ) -> Result<(), NotSent> {
        match message.channel.as_str() {
            "sms" => self.send_sms_message(message).await,
            "slack" | "microsoft-teams" | "webhook" => self.send_webhook_message(message).await,
            "email" => self.send_email_message(message).await,
            _ => Ok(()),
        }
    }

    async fn send_email_message(
        &self,
        message: &SubscriberNotificationMessage,
    ) -> Result<(), NotSent> {
        let Some(ref mail) = self.mail_service else {
            return Err(NotSent::for_good("There is nothing to send an email with."));
        };
        let email_server = match message.smtp_config_id.as_deref() {
            Some(smtp_id) if !smtp_id.trim().is_empty() => {
                match mail.project_smtp_config_server(smtp_id).await {
                    Ok(server) => server,
                    // Not through OneUptime's own server: the reader does not know that sender.
                    Err(err) => {
                        tracing::error!(
                            error = %err,
                            smtp_config_id = %smtp_id,
                            subscriber_id = %message.subscriber_id,
                            "A status page subscriber's email was not sent: the page's own mail server cannot be used"
                        );
                        return Err(err.into());
                    }
                }
            }
            _ => None,
        };
        let one_click_url = one_click_unsubscribe_url_from_page_link(
            &message.status_page_url,
            &message.status_page_id,
            &message.subscriber_id,
            &message.unsubscribe_url,
        );
        let headers = list_unsubscribe_headers(&one_click_url);
        let options = EmailSendOptions {
            project_id: Some(message.project_id.clone()),
            email_server,
            about: EmailAbout {
                status_page_id: Some(message.status_page_id.clone()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        let params = StatusPageSubscriptionEmail {
            to_email: &message.destination,
            status_page_name: &message.page_title,
            status_page_url: &message.status_page_url,
            action_url: &message.action_url,
            logo_url: message.logo_url.as_deref(),
            footer_text: message.footer_text.as_deref(),
            unsubscribe_url: (!message.unsubscribe_url.trim().is_empty())
                .then_some(message.unsubscribe_url.as_str()),
            language: Some(message_language(message)),
            is_public_status_page: message.is_public_status_page,
        };
        let sent = match (&message.template, message.kind) {
            (Some(template), _) => {
                mail.send_with_headers(&page_template_email(message, template), &options, &headers)
                    .await
            }
            (None, SubscriberNotificationKind::Confirmation) => {
                send_confirm_status_page_subscription_with_headers(
                    mail, &params, &options, &headers,
                )
                .await
            }
            (None, SubscriberNotificationKind::Subscribed) => {
                send_subscribed_to_status_page_with_headers(mail, &params, &options, &headers).await
            }
            (None, SubscriberNotificationKind::ManageSubscriptionLink) => {
                send_manage_status_page_subscription_with_headers(mail, &params, &options, &headers)
                    .await
            }
        };
        if let Err(err) = &sent {
            tracing::warn!(
                error = %err,
                subscriber_id = %message.subscriber_id,
                "Status page subscriber email could not be delivered"
            );
        }
        sent.map_err(NotSent::from)
    }

    /// A notifier that posts to whatever address of this machine it is given.
    #[cfg(test)]
    pub(super) fn posting_to_this_machine() -> Self {
        Self {
            mail_service: None,
            sms_dispatcher: None,
            slack: SlackClient::new("https://slack.com/api", false),
            teams: MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false),
            team_webhooks: SsrfPolicy {
                allowlist: vec![ou_http_kit::ssrf::AllowlistEntry::ExactHost(
                    "127.0.0.1".to_owned(),
                )],
                ..SsrfPolicy::default()
            },
        }
    }

    /// Tells the page's owners and the subscriber's creator that a subscriber the team added
    /// unsubscribed itself: Node's `SimpleMessage` email, built by
    /// `StatusPageSubscriberUnsubscribeNotice.build`, to each with their user id.
    pub(super) async fn send_team_notice(&self, notice: TeamUnsubscribeNotice) {
        let Some(ref mail) = self.mail_service else {
            return;
        };
        let (subject, message) = team_unsubscribe_notice_email(&notice);
        let envelope = EmailEnvelope::simple_message(&subject, &message);
        for recipient in &notice.recipients {
            let email = OutgoingEmail {
                to_email: recipient.email.clone(),
                envelope: envelope.clone(),
                project_log_subject: None,
                cc_emails: Vec::new(),
                reply_to_email: None,
                attachments: Vec::new(),
            };
            let options = EmailSendOptions {
                project_id: Some(notice.project_id.clone()),
                about: EmailAbout {
                    user_id: Some(recipient.user_id.clone()),
                    ..EmailAbout::default()
                },
                ..EmailSendOptions::default()
            };
            if let Err(err) = mail.send(&email, &options).await {
                tracing::error!(
                    error = %err,
                    project_id = %notice.project_id,
                    status_page_id = %notice.status_page_id,
                    "The team's email about a subscriber unsubscribing could not be sent"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status_page_subscribers::tests::phone_message;
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::{Json, Router};
    use futures::future::join_all;
    use ou_crypto::encrypt;
    use ou_testkit::CapturedLog;
    use parking_lot::Mutex;
    use serde_json::Value;
    use std::time::{Duration, Instant};

    /// A notifier that posts to whatever address of this machine it is given.
    fn posting_to_this_machine() -> LiveSubscriberNotifier {
        LiveSubscriberNotifier::posting_to_this_machine()
    }

    /// #17076: an endpoint that restarts while somebody signs up with it, or asks for the link
    /// to its subscription, gets the message when it is back.
    #[tokio::test]
    async fn a_channel_that_is_away_for_five_seconds_is_told_of_its_subscription(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let begun = Instant::now();
        let taken: Arc<Mutex<Vec<String>>> = Arc::default();
        let endpoint = {
            let taken = Arc::clone(&taken);
            move |Json(body): Json<Value>| async move {
                if begun.elapsed() < Duration::from_secs(5) {
                    return StatusCode::SERVICE_UNAVAILABLE;
                }
                taken.lock().push(body.to_string());
                StatusCode::OK
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/hook", listener.local_addr()?);
        let app = Router::new().route("/hook", post(endpoint));
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        let notifier = posting_to_this_machine();
        let channels = ["webhook", "slack", "microsoft-teams"];
        let messages = channels.into_iter().flat_map(|channel| {
            [
                (channel, SubscriberNotificationKind::Subscribed),
                (channel, SubscriberNotificationKind::ManageSubscriptionLink),
            ]
        });
        join_all(messages.map(|(channel, kind)| {
            notifier.deliver(SubscriberNotificationMessage {
                channel: channel.to_owned(),
                destination: url.clone(),
                is_added_by_team: true,
                ..phone_message(kind, "Acme", None)
            })
        }))
        .await;
        server.abort();

        let taken = taken.lock().clone();
        assert_eq!(taken.len(), 2 * channels.len(), "{taken:?}");
        for said in [
            "\"eventType\":\"SubscriberSubscribed\"",
            "\"eventType\":\"SubscriberManageSubscription\"",
            "New Subscription to Acme",
            "You have selected to manage your subscription",
        ] {
            let is_said = taken.iter().any(|body| body.contains(said));
            assert!(is_said, "{said}: {taken:?}");
        }
        Ok(())
    }

    /// Whoever knows the address of a channel can write to it: one that cannot be reached is
    /// logged without it.
    #[tokio::test]
    async fn the_address_of_a_channel_that_is_away_is_not_logged(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let mut notifier = posting_to_this_machine();
        notifier.slack.retry_max_attempts = 0;
        notifier.teams.retry_max_attempts = 0;
        let log = CapturedLog::default();
        let listening = log.listen();
        for channel in ["slack", "microsoft-teams"] {
            notifier
                .deliver(SubscriberNotificationMessage {
                    channel: channel.to_owned(),
                    destination: format!("http://{closed}/s3cret"),
                    ..phone_message(SubscriberNotificationKind::Subscribed, "Acme", None)
                })
                .await;
        }
        drop(listening);
        let mut lines = log.lines();
        lines.retain(|line| line.contains("webhook delivery failed"));
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(!lines.concat().contains("s3cret"), "{lines:?}");
        Ok(())
    }

    /// Regression test for Part of `#16627` (`R3-T9-01`): `LiveSubscriberNotifier::from_env`
    /// must construct `PgService` with the real `ENCRYPTION_SECRET` + `ENCRYPTION_SECRET_PREVIOUS`
    /// (never `PgServiceConfig::default()`), honor `is_billing_enabled` /
    /// `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` on `EgressPolicy`, and use `{public_base_url}/admin`.
    #[tokio::test]
    async fn live_subscriber_notifier_decrypts_smtp_password_with_custom_and_previous_secret_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };

        let project_id = Uuid::new_v4();
        let smtp_current = Uuid::new_v4();
        let smtp_rotated = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'SMTP Secret Proj', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("smtp-sec-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let custom_secret = "non-default-prod-encryption-secret-32b";
        let previous_secret = "previous-rotated-encryption-secret-32b";
        let enc_current = encrypt("super-secret-smtp-pw", custom_secret);
        let enc_rotated = encrypt("rotated-secret-smtp-pw", previous_secret);

        for (cid, name, enc_pw) in [
            (smtp_current, "Current SMTP", enc_current),
            (smtp_rotated, "Rotated SMTP", enc_rotated),
        ] {
            sqlx::query(
                r#"INSERT INTO "ProjectSMTPConfig" (
                       "_id", "version", "projectId", "name", "slug",
                       "hostname", "port", "username", "password",
                       "fromEmail", "fromName", "secure", "createdAt", "updatedAt"
                   ) VALUES (
                       $1, 1, $2, $3, $4,
                       '127.0.0.1', 2525, 'mailer', $5,
                       'noreply@acme.test', 'Acme', false, NOW(), NOW()
                   )"#,
            )
            .bind(cid)
            .bind(project_id)
            .bind(name)
            .bind(format!("smtp-{}", cid.simple()))
            .bind(enc_pw)
            .execute(&pool)
            .await?;
        }

        let env = EnvSource::from_pairs([
            ("ENCRYPTION_SECRET", custom_secret),
            ("ENCRYPTION_SECRET_PREVIOUS", previous_secret),
        ]);
        let notifier = LiveSubscriberNotifier::from_env(
            Some(pool.clone()),
            &env,
            false,
            "status.local",
            "http://status.local:3000",
        );
        let mail = notifier
            .mail_service()
            .ok_or("mail_service must be present")?;

        // Both current-secret and rotated-previous-secret SMTP passwords decrypt cleanly!
        let srv_cur = mail
            .project_smtp_config_server(&smtp_current.to_string())
            .await?
            .ok_or("current smtp server missing")?;
        assert_eq!(srv_cur.password.as_deref(), Some("super-secret-smtp-pw"));

        let srv_rot = mail
            .project_smtp_config_server(&smtp_rotated.to_string())
            .await?
            .ok_or("rotated smtp server missing")?;
        assert_eq!(srv_rot.password.as_deref(), Some("rotated-secret-smtp-pw"));

        // When billing is enabled (SaaS), private 127.0.0.1 SMTP MUST be refused by EgressPolicy;
        // when billing is disabled (self-hosted), EgressPolicy permits 127.0.0.1 (so send fails
        // on connection refused, NOT private-address egress refusal).
        let saas_notifier = LiveSubscriberNotifier::from_env(
            Some(pool.clone()),
            &env,
            true,
            "oneuptime.com",
            "https://oneuptime.com",
        );
        let saas_mail = saas_notifier
            .mail_service()
            .ok_or("saas mail_service must be present")?;
        let email = OutgoingEmail {
            to_email: "sub@acme.test".to_string(),
            envelope: EmailEnvelope {
                subject: "Test".to_string(),
                is_subject_literal: true,
                template_type: None,
                vars: Map::new(),
                body: Some("<p>hi</p>".to_string()),
                language: None,
            },
            project_log_subject: None,
            cc_emails: Vec::new(),
            reply_to_email: None,
            attachments: Vec::new(),
        };
        let opts = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            email_server: Some(srv_cur),
            ..EmailSendOptions::default()
        };
        let saas_err = saas_mail
            .send(&email, &opts)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            saas_err.to_ascii_lowercase().contains("private")
                || saas_err.to_ascii_lowercase().contains("blocked")
                || saas_err.to_ascii_lowercase().contains("address"),
            "expected SaaS egress refusal on 127.0.0.1, got: {saas_err}"
        );

        let self_hosted_err = mail
            .send(&email, &opts)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            !self_hosted_err.to_ascii_lowercase().contains("private"),
            "self-hosted notifier must NOT reject private SMTP by egress policy, got: {self_hosted_err}"
        );

        Ok(())
    }
}
