//! Live status page subscriber notification delivery (email, SMS, Slack, Teams, webhooks).

use super::*;
use crate::state::{
    SubscriberMessageTemplate, SubscriberNotificationKind, SubscriberNotificationMessage,
    SubscriberNotifier, TeamUnsubscribeNotice,
};
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue};
use bytes::Bytes;
use http::Method;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::client::{send_pinned_request, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_i18n::dates::write_digits;
use ou_i18n::ServerTranslator;
use ou_notifications::custom_channel::webhook_ssrf_policy_from_process_env;
use ou_notifications::email_log::EmailAbout;
use ou_notifications::email_senders::{
    send_confirm_status_page_subscription, send_manage_status_page_subscription,
    send_subscribed_to_status_page, subscription_email_subject, StatusPageSubscriptionEmail,
    CONFIRM_SUBSCRIPTION_SUBJECT, MANAGE_SUBSCRIPTION_SUBJECT, SUBSCRIBED_SUBJECT,
};
use ou_notifications::email_service::{
    EmailSendOptions, MailService, OutgoingEmail, ProviderMailTransports,
};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient};
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::telephony_config::write_sms_message;
use ou_workers::executors::status_page_subscribers::{
    compile_email_body_template, compile_plain_template,
};
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

// ============================================================================
// Production SubscriberNotifier backed by `ou_notifications::MailService`
// ============================================================================

/// Production [`SubscriberNotifier`] sending emails via [`MailService`], texts through the
/// page's own Call & SMS config or the server's settings ([`ChannelDispatcher::send_sms`]), and
/// Slack / Microsoft Teams / generic webhooks via SSRF-checked pinned HTTP requests. A message
/// is sent in a task of its own: the route that sends it answers without waiting for it to go
/// out, and what cannot be sent is logged, as Node's best-effort sends were.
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

impl LiveSubscriberNotifier {
    /// Builds a notifier backed by an existing [`MailService`] (used by tests and callers
    /// that construct their own mail transport).
    pub fn with_mail_service(mail_service: Arc<MailService>) -> Self {
        Self {
            mail_service: Some(mail_service),
            sms_dispatcher: None,
            slack: subscriber_slack_client(),
            teams: subscriber_teams_client(),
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

    /// Builds a production notifier backed by `pool` and the server's email settings, whose
    /// texts go out through the page's own Call & SMS config or the server's settings - the
    /// environment's, else Admin Dashboard > Settings' - with the status callbacks addressed to
    /// `public_base_url` (`{HTTP_PROTOCOL}://{HOST}`).
    pub fn from_env(
        pool: Option<PgPool>,
        env: &EnvSource,
        is_billing_enabled: bool,
        host: &str,
        public_base_url: &str,
    ) -> Self {
        let Some(pool) = pool else {
            return Self {
                mail_service: None,
                sms_dispatcher: None,
                slack: subscriber_slack_client(),
                teams: subscriber_teams_client(),
            };
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mut env_map = BTreeMap::new();
        for key in SERVER_EMAIL_ENVIRONMENT_VARIABLES {
            if let Some(val) = env.get(key) {
                env_map.insert((*key).to_string(), val.to_string());
            }
        }
        let reading = read_server_email_environment(&env_map);
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled,
            server_support_email: None,
            year: None,
        };
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(ProviderMailTransports::new(
                Arc::new(LocalCacheBackend::new(1024)),
                EgressPolicy::new(true),
            )),
            reading,
            render_settings,
            format!("https://{host}/admin"),
        ));
        // The owners are told by email when the project's SMS is off or its balance too low.
        let sms_dispatcher = ChannelDispatcher::new(
            pool,
            Some(Arc::clone(&mail)),
            env,
            is_billing_enabled,
            public_base_url,
        );
        Self {
            mail_service: Some(mail),
            sms_dispatcher: Some(sms_dispatcher),
            slack: subscriber_slack_client(),
            teams: subscriber_teams_client(),
        }
    }

    /// One text to a phone subscriber about its own subscription (Node's `sendText`): through
    /// the page's own Call & SMS config, else the server's settings, written to the project's
    /// SMS log and charged to its balance on a billed install when the server's account sends
    /// it. A text that cannot be sent is in the SMS log, saying why, and never fails the
    /// subscription.
    pub(super) async fn send_sms_message(&self, message: &SubscriberNotificationMessage) {
        let Some(dispatcher) = self.sms_dispatcher.as_ref() else {
            // No database to send it with: failed, as Node's `SmsService` failed with nothing
            // to send through.
            let mut dispatch = ou_delivery_ledger::DeliveryDispatch::start(
                ou_delivery_ledger::DeliveryChannel::Sms,
            )
            .for_project(Some(message.project_id.as_str()));
            dispatch.end_as_sent(false);
            return;
        };
        let text = subscriber_sms_text(message);
        let about = subscriber_sms_about(message);
        let outcome = dispatcher
            .send_sms(&message.destination, &text, &about)
            .await;
        if !outcome.sent {
            tracing::warn!(
                subscriber_id = %message.subscriber_id,
                status = %outcome.log_status,
                detail = %outcome.status_message,
                "A status page subscriber's text was not sent"
            );
        }
    }

    /// A Slack, Microsoft Teams or webhook subscriber's message about its own subscription, as
    /// Node posted it: Slack's to its incoming webhook in Slack's own Markdown
    /// (`SlackUtil.sendMessageToChannelViaIncomingWebhook`, `convertMarkdownToSlackRichText`),
    /// Microsoft Teams' as a card made from the Markdown
    /// (`MicrosoftTeamsUtil.sendMessageToChannelViaIncomingWebhook`), and a webhook's as its
    /// event (`StatusPageSubscriberWebhookUtil.sendWebhookNotification`), its URL held to the
    /// rule for the team's own URLs when the team added the subscriber. Never fails the caller.
    pub(super) async fn send_webhook_message(&self, message: &SubscriberNotificationMessage) {
        let url = message.destination.trim();
        let outcome: Result<(), String> = match message.channel.as_str() {
            "slack" => {
                let Some(markdown) = subscriber_chat_message(message) else {
                    return;
                };
                self.slack
                    .send_incoming_webhook(url, &markdown_to_slack_mrkdwn(&markdown), None)
                    .await
                    .map_err(|err| err.to_string())
            }
            "microsoft-teams" => {
                let Some(markdown) = subscriber_chat_message(message) else {
                    return;
                };
                self.teams
                    .send_incoming_webhook(url, "", &markdown)
                    .await
                    .map_err(|err| err.to_string())
            }
            _ => {
                let Some(payload) = subscriber_webhook_payload(message) else {
                    return;
                };
                let policy = if message.is_added_by_team {
                    webhook_ssrf_policy_from_process_env()
                } else {
                    SsrfPolicy::default()
                };
                post_subscriber_webhook(&policy, url, &payload).await
            }
        };
        if let Err(err) = outcome {
            tracing::warn!(
                error = %err,
                channel = %message.channel,
                subscriber_id = %message.subscriber_id,
                "Status page subscriber webhook delivery failed"
            );
        }
    }
}

/// Posts `payload` to a subscriber's webhook at `raw_url`, checked against `policy` before it
/// is sent and sent to the addresses that check approved, following no redirect
/// (`SafeWebhookRequest`).
pub(super) async fn post_subscriber_webhook(
    policy: &SsrfPolicy,
    raw_url: &str,
    payload: &Value,
) -> Result<(), String> {
    let parsed = Url::parse(raw_url).map_err(|err| err.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Webhook URL must use http or https.".to_string());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Webhook URL has no host.".to_string())?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    policy
        .validate_hostname(bare)
        .map_err(|err| err.to_string())?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved: Vec<IpAddr> = if let Ok(ip) = bare.parse::<IpAddr>() {
        vec![ip]
    } else {
        tokio::net::lookup_host((bare, port))
            .await
            .map_err(|err| err.to_string())?
            .map(|addr| addr.ip())
            .collect()
    };
    policy
        .validate_url_and_ips(raw_url, &resolved)
        .map_err(|err| err.to_string())?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let retry = RetryConfig {
        max_attempts: 1,
        request_timeout: std::time::Duration::from_secs(10),
        ..RetryConfig::default()
    };
    send_pinned_request(
        policy,
        &retry,
        Method::POST,
        raw_url,
        resolved,
        headers,
        Some(Bytes::from(payload.to_string())),
    )
    .await
    .map(|_| ())
    .map_err(|err| err.to_string())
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
        tokio::spawn(async move {
            notifier.deliver(message).await;
        });
    }

    /// Hands the notice to a task of its own, as Node's `notifyTeamOfUnsubscribe` sent its
    /// emails without waiting for them (`MailService.sendMail(...).catch`): the unsubscribe is
    /// answered without waiting for the team's email to go out.
    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice) {
        let notifier = self.clone();
        tokio::spawn(async move {
            notifier.send_team_notice(notice).await;
        });
    }
}

impl LiveSubscriberNotifier {
    /// Sends one subscriber's message on its channel, waiting for it to go out; what cannot be
    /// sent is logged.
    pub(super) async fn deliver(&self, message: SubscriberNotificationMessage) {
        match message.channel.as_str() {
            "sms" => {
                self.send_sms_message(&message).await;
                return;
            }
            "slack" | "microsoft-teams" | "webhook" => {
                self.send_webhook_message(&message).await;
                return;
            }
            "email" => {}
            _ => return,
        }
        let Some(ref mail) = self.mail_service else {
            return;
        };
        let email_server = match message.smtp_config_id.as_deref() {
            Some(smtp_id) if !smtp_id.trim().is_empty() => {
                match mail.project_smtp_config_server(smtp_id).await {
                    Ok(server) => server,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            smtp_config_id = %smtp_id,
                            "Status page custom SMTP configuration could not be loaded; falling back to server email"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        let options = EmailSendOptions {
            project_id: Some(message.project_id.clone()),
            email_server,
            about: EmailAbout {
                status_page_id: Some(message.status_page_id.clone()),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        if let Some(template) = message.template.as_ref() {
            if let Err(err) = mail
                .send(&page_template_email(&message, template), &options)
                .await
            {
                tracing::warn!(
                    error = %err,
                    subscriber_id = %message.subscriber_id,
                    "Status page subscriber email could not be delivered"
                );
            }
            return;
        }
        let params = StatusPageSubscriptionEmail {
            to_email: &message.destination,
            status_page_name: &message.page_title,
            status_page_url: &message.status_page_url,
            action_url: &message.action_url,
            logo_url: message.logo_url.as_deref(),
            footer_text: message.footer_text.as_deref(),
            unsubscribe_url: (!message.unsubscribe_url.trim().is_empty())
                .then_some(message.unsubscribe_url.as_str()),
            language: Some(message_language(&message)),
            is_public_status_page: message.is_public_status_page,
        };
        let send_result = match message.kind {
            SubscriberNotificationKind::Confirmation => {
                send_confirm_status_page_subscription(mail, &params, &options).await
            }
            SubscriberNotificationKind::Subscribed => {
                send_subscribed_to_status_page(mail, &params, &options).await
            }
            SubscriberNotificationKind::ManageSubscriptionLink => {
                send_manage_status_page_subscription(mail, &params, &options).await
            }
        };
        if let Err(err) = send_result {
            tracing::warn!(
                error = %err,
                subscriber_id = %message.subscriber_id,
                "Status page subscriber email could not be delivered"
            );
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
        for recipient in &notice.recipients {
            let mut vars = Map::new();
            vars.insert("subject".to_string(), json!(subject));
            vars.insert("message".to_string(), json!(message));
            let email = OutgoingEmail {
                to_email: recipient.email.clone(),
                envelope: EmailEnvelope {
                    subject: subject.clone(),
                    is_subject_literal: true,
                    template_type: Some("SimpleMessage.hbs".to_string()),
                    vars,
                    body: None,
                    language: None,
                },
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
