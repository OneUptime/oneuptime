use super::{
    check_public_webhook, confirm_subscription, default_email_subject, describe_subscriber_contact,
    describe_subscriber_limit, enforce_subscriber_rate_limit, get_subscription,
    get_unsubscribe_link_details, holds_its_contact, is_valid_email, is_valid_slack_webhook,
    language_to_store, manage_subscription, normalize_subscriber_language, notice_channel_name,
    page_template_email, read_resource_ids, reader_language_of, resolve_status_page_base_url,
    resolve_status_page_logo_url, status_page_language, subscribe, subscriber_chat_message,
    subscriber_language, subscriber_list_tab, subscriber_list_url, subscriber_sms_text,
    subscriber_webhook_payload, team_unsubscribe_notice_email, unsubscribe_with_link,
    update_subscription, validate_public_subscriber_webhook, verify_subscriber_token,
    ConfirmSubscriptionQuery, LiveSubscriberNotifier, NewSubscriberMessages, SubscriberMessageKind,
    SubscriberMessageLimits, SubscriberRateLimitChannel, SubscriberRateLimitContact,
    SubscriberRateLimitScope,
};
use crate::pg_store::PgPlatformStore;
use crate::state::{
    NoticeRecipient, PlatformConfig, PlatformDomainState, PlatformStore, StatusPageSubscriberFull,
    StatusPageSubscriberPolicy, StatusPageSubscriberRecord, SubscriberMessageTemplate,
    SubscriberNotificationKind, SubscriberNotificationMessage, SubscriberNotifier,
    TeamUnsubscribeNotice,
};
use crate::{PlatformError, RequestHeaders};
use async_trait::async_trait;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::Utc;
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::{DbError, PgRow};
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryLedger, LedgerRead, HOUR_MS};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::{is_valid_teams_incoming_webhook_url, StatusPageSubscriberMessages};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::smtp_egress::HostResolver;
use ou_security::{CounterRefusal, DistinctRefusal, RateLimitStore, RateLimitStoreError};
use ou_workers::subscriber_webhook::post_to_subscriber_webhook;
use parking_lot::Mutex;
use serde_json::{json, Map};
use std::collections::{BTreeMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use uuid::Uuid;

static LEDGER_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

#[derive(Debug, Clone)]
struct CapturedEmail {
    server_id: Option<String>,
    from_email: Option<String>,
    to: String,
    subject: String,
    body: String,
}

#[derive(Debug, Default)]
struct CapturingStore {
    smtp_row: Option<PgRow>,
    email_logs: Mutex<Vec<EmailLogRow>>,
}

#[async_trait]
impl NotificationRecords for CapturingStore {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn record_send_result(
        &self,
        _timeline_id: &str,
        _succeeded: bool,
        _status_message: &str,
    ) -> Result<bool, DbError> {
        Ok(true)
    }
}

#[async_trait]
impl EmailStore for CapturingStore {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(None)
    }

    async fn create_email_log(&self, row: &EmailLogRow) -> Result<(), DbError> {
        self.email_logs.lock().push(row.clone());
        Ok(())
    }

    async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
        Ok(())
    }

    async fn project_smtp_config(&self, id: &str) -> Result<Option<PgRow>, DbError> {
        Ok(self.smtp_row.clone().filter(|row| {
            row.get("_id")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s == id)
        }))
    }
}

#[derive(Debug)]
struct CapturingTransport {
    server_id: Option<String>,
    from_email: Option<String>,
    sent: Arc<Mutex<Vec<CapturedEmail>>>,
}

#[async_trait]
impl MailTransport for CapturingTransport {
    fn provider_name(&self) -> &'static str {
        "CapturingSMTP"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push(CapturedEmail {
            server_id: self.server_id.clone(),
            from_email: self.from_email.clone(),
            to: message.to.clone(),
            subject: message.subject.clone(),
            body: message.html.clone(),
        });
        Ok(Some("captured-msg-id".to_string()))
    }
}

#[derive(Debug, Default)]
struct CapturingTransports {
    sent: Arc<Mutex<Vec<CapturedEmail>>>,
}

#[async_trait]
impl MailTransports for CapturingTransports {
    async fn transport(
        &self,
        server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(CapturingTransport {
            server_id: server.id.clone(),
            from_email: Some(server.from_email.clone()),
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(CapturingTransport {
            server_id: None,
            from_email: Some(config.from_email.clone()),
            sent: Arc::clone(&self.sent),
        })
    }
}

#[tokio::test]
async fn live_subscriber_notifier_renders_all_three_templates_with_branding_and_custom_smtp() {
    let smtp_id = "smtp-custom-1";
    let mut smtp_row = Map::new();
    smtp_row.insert("_id".to_string(), json!(smtp_id));
    smtp_row.insert("hostname".to_string(), json!("smtp.acme.test"));
    smtp_row.insert("port".to_string(), json!(587));
    smtp_row.insert("fromEmail".to_string(), json!("status@acme.test"));
    smtp_row.insert("fromName".to_string(), json!("Acme Status"));
    smtp_row.insert("username".to_string(), json!("status-mailer"));
    smtp_row.insert("password".to_string(), json!("secret-smtp-pass"));
    smtp_row.insert("secure".to_string(), json!(false));

    let store = Arc::new(CapturingStore {
        smtp_row: Some(smtp_row),
        email_logs: Mutex::new(Vec::new()),
    });
    let transports = Arc::new(CapturingTransports::default());
    let mail = Arc::new(MailService::new(
        store.clone(),
        transports.clone(),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    let notifier = LiveSubscriberNotifier::with_mail_service(mail);

    for (kind, action_url, expected_template) in [
        (
            SubscriberNotificationKind::Confirmation,
            "https://status.acme.test/confirm/1",
            "ConfirmStatusPageSubscription.hbs",
        ),
        (
            SubscriberNotificationKind::Subscribed,
            "https://status.acme.test/manage/1",
            "SubscribedToStatusPage.hbs",
        ),
        (
            SubscriberNotificationKind::ManageSubscriptionLink,
            "https://status.acme.test/manage/2",
            "ManageExistingStatusPageSubscriberSubscription.hbs",
        ),
    ] {
        notifier
            .deliver(SubscriberNotificationMessage {
                kind,
                project_id: "proj-1".to_string(),
                status_page_id: "sp-1".to_string(),
                subscriber_id: "sub-1".to_string(),
                page_title: "Acme Cloud Status".to_string(),
                channel: "email".to_string(),
                destination: "alice@example.com".to_string(),
                action_url: action_url.to_string(),
                unsubscribe_url: "https://status.acme.test/unsubscribe/1".to_string(),
                language: None,
                status_page_url: "https://status.acme.test".to_string(),
                logo_url: Some("https://cdn.acme.test/logo.png".to_string()),
                is_public_status_page: true,
                smtp_config_id: Some(smtp_id.to_string()),
                call_sms_config_id: None,
                footer_text: Some("Acme Status Footer".to_string()),
                template: None,
                is_added_by_team: false,
            })
            .await;

        let logs = store.email_logs.lock();
        let last_log = logs.last();
        assert_eq!(
            last_log.and_then(|r| r.template_type.as_deref()),
            Some(expected_template)
        );
        assert_eq!(
            last_log.and_then(|r| r.about.status_page_id.as_deref()),
            Some("sp-1")
        );
        assert_eq!(
            last_log.and_then(|r| r.about.project_smtp_config_id.as_deref()),
            Some(smtp_id)
        );
    }

    let sent = transports.sent.lock();
    assert_eq!(sent.len(), 3);
    for msg in sent.iter() {
        assert_eq!(msg.server_id.as_deref(), Some(smtp_id));
        assert_eq!(msg.from_email.as_deref(), Some("status@acme.test"));
        assert_eq!(msg.to, "alice@example.com");
        assert!(
            msg.subject.contains("Acme Cloud Status"),
            "subject={}",
            msg.subject
        );
        assert!(msg.body.contains("Acme Cloud Status"), "body={}", msg.body);
        assert!(
            msg.body.contains("https://cdn.acme.test/logo.png"),
            "expected logo URL in rendered template"
        );
        assert!(
            msg.body.contains("<html") || msg.body.contains("<table"),
            "expected rendered HTML template, not plain 1-line text"
        );
    }
    assert!(sent[0].body.contains("https://status.acme.test/confirm/1"));
    assert!(sent[1].body.contains("https://status.acme.test"));
    assert!(sent[1]
        .body
        .contains("https://status.acme.test/unsubscribe/1"));
    assert!(sent[2].body.contains("https://status.acme.test/manage/2"));
}

pub(super) fn phone_message(
    kind: SubscriberNotificationKind,
    page_title: &str,
    language: Option<&str>,
) -> SubscriberNotificationMessage {
    SubscriberNotificationMessage {
        kind,
        project_id: "0c1f0b55-35a5-4d58-9c39-4d4d3f6bb6a1".to_string(),
        status_page_id: "6d4b1d62-6b34-4c38-9b9b-1d2a4f0e4c10".to_string(),
        subscriber_id: "sub-1".to_string(),
        page_title: page_title.to_string(),
        channel: "sms".to_string(),
        destination: "+14155550100".to_string(),
        action_url: "https://status.acme.test/confirm/1?verification-token=abc".to_string(),
        unsubscribe_url: "https://status.acme.test/unsubscribe/1-abc".to_string(),
        language: language.map(str::to_string),
        status_page_url: "https://status.acme.test".to_string(),
        logo_url: None,
        is_public_status_page: true,
        smtp_config_id: None,
        call_sms_config_id: Some("a3a1f9a8-7f26-4d0e-8d43-3f3b1c2d9e77".to_string()),
        footer_text: None,
        template: None,
        is_added_by_team: false,
    }
}

/// A phone subscriber's own texts are written in Node's words (`SubscriberSmsText`), in
/// the subscriber's language, in GSM-7's characters but for their links
/// (`writeDefaultSubscriberSms`): a curly apostrophe in the page's name goes out as `'`.
#[test]
fn a_subscriber_s_texts_are_written_in_node_s_words() {
    assert_eq!(
        subscriber_sms_text(&phone_message(
            SubscriberNotificationKind::Confirmation,
            "Acme\u{2019}s Status",
            None,
        )),
        "Confirm your subscription to Acme's Status by text message within 24 hours. Not you? Ignore this and you will not be subscribed. https://status.acme.test/confirm/1?verification-token=abc"
    );
    assert_eq!(
        subscriber_sms_text(&phone_message(
            SubscriberNotificationKind::Subscribed,
            "Acme Status",
            None,
        )),
        "You have been subscribed to Acme Status. To unsubscribe, click on the link: https://status.acme.test/unsubscribe/1-abc"
    );
    let mut manage = phone_message(
        SubscriberNotificationKind::ManageSubscriptionLink,
        "Acme Status",
        None,
    );
    manage.action_url = "https://status.acme.test/update-subscription/1/abc".to_string();
    assert_eq!(
        subscriber_sms_text(&manage),
        "You have selected to manage your subscription for the status page: Acme Status. You can manage your subscription here: https://status.acme.test/update-subscription/1/abc"
    );
    // In the subscriber's own language.
    assert_eq!(
        subscriber_sms_text(&phone_message(
            SubscriberNotificationKind::Subscribed,
            "Acme Status",
            Some("de"),
        )),
        "Sie haben Acme Status abonniert. Zum Abbestellen öffnen Sie diesen Link: https://status.acme.test/unsubscribe/1-abc"
    );
}

/// A subscriber's text is about the page's project and the page, and goes out through the
/// page's own Call & SMS config - else the server's, never the project's default.
#[test]
fn a_subscriber_s_text_names_the_page_and_its_own_sms_config() {
    let message = phone_message(SubscriberNotificationKind::Confirmation, "Acme", None);
    let about = super::subscriber_sms_about(&message);
    assert_eq!(
        about.project_id.map(|id| id.to_string()).as_deref(),
        Some("0c1f0b55-35a5-4d58-9c39-4d4d3f6bb6a1")
    );
    assert_eq!(
        about.status_page_id.map(|id| id.to_string()).as_deref(),
        Some("6d4b1d62-6b34-4c38-9b9b-1d2a4f0e4c10")
    );
    assert_eq!(
        about
            .project_call_sms_config_id
            .map(|id| id.to_string())
            .as_deref(),
        Some("a3a1f9a8-7f26-4d0e-8d43-3f3b1c2d9e77")
    );
    assert!(about.is_to_status_page_subscriber);
    assert!(about.user_on_call_log_timeline_id.is_none());
    let without = SubscriberNotificationMessage {
        call_sms_config_id: None,
        ..message
    };
    let about = super::subscriber_sms_about(&without);
    assert!(about.project_call_sms_config_id.is_none());
    assert!(about.is_to_status_page_subscriber);
}

/// Without a database there is nothing to send a subscriber's text with: counted as failed
/// for OneUptime Health > Delivery, as Node's `SmsService` failed with nothing to send
/// through. Keys of this test's own in the Valkey every test shares, taken out after.
#[tokio::test]
async fn a_subscriber_s_text_with_nothing_to_send_it_is_counted_failed(
) -> Result<(), Box<dyn std::error::Error>> {
    let _guard = LEDGER_LOCK.lock().await;
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let prefix = format!("ou-domain-platform-test:{}:", uuid::Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    ou_delivery_ledger::install(ledger.clone());
    let notifier = LiveSubscriberNotifier::from_env(
        None,
        &ou_config::EnvSource::new(),
        false,
        "oneuptime.test",
        "https://oneuptime.test",
    );
    notifier
        .deliver(phone_message(
            SubscriberNotificationKind::Confirmation,
            "Acme Cloud Status",
            None,
        ))
        .await;

    // Counted without being waited for.
    let mut read = LedgerRead::default();
    for _ in 0..50 {
        read = ledger.read(chrono::Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let hour = chrono::Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    for hour in [hour - HOUR_MS, hour] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    for config in DeliveryConfig::ALL {
        let key = ledger.failed_projects_key(DeliveryChannel::Sms, config);
        valkey.delete(&key).await?;
    }
    let fields: Vec<(String, u64)> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    assert_eq!(fields, vec![("sms|server|0|failed|".to_string(), 1)]);
    Ok(())
}

/// Every status page subscriber welcome post (webhook, Slack, Microsoft Teams) is counted once
/// in OneUptime Health > Delivery across retries and on address refusal; a channel with no
/// message for a kind (such as Slack confirmation) is not counted.
#[tokio::test]
async fn a_subscriber_s_webhook_slack_and_teams_welcomes_are_counted_once(
) -> Result<(), Box<dyn std::error::Error>> {
    let _guard = LEDGER_LOCK.lock().await;
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let prefix = format!("ou-domain-platform-test:{}:", Uuid::new_v4());
    let ledger = DeliveryLedger::new(Arc::clone(&valkey)).with_prefix(&prefix);
    ou_delivery_ledger::install(ledger.clone());

    let retry_attempts = Arc::new(AtomicUsize::new(0));
    let retry_handler = {
        let retry_attempts = Arc::clone(&retry_attempts);
        move || {
            let retry_attempts = Arc::clone(&retry_attempts);
            async move {
                if retry_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                }
            }
        }
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let app = Router::new()
        .route("/ok", post(|| async { StatusCode::OK }))
        .route("/retry", post(retry_handler));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let notifier = LiveSubscriberNotifier::posting_to_this_machine();
    notifier
        .deliver(SubscriberNotificationMessage {
            channel: "webhook".to_owned(),
            destination: format!("{base}/retry"),
            is_added_by_team: true,
            ..phone_message(SubscriberNotificationKind::Subscribed, "Acme", None)
        })
        .await;
    notifier
        .deliver(SubscriberNotificationMessage {
            channel: "webhook".to_owned(),
            destination: "http://127.0.0.1:1/blocked".to_owned(),
            is_added_by_team: false,
            ..phone_message(SubscriberNotificationKind::Subscribed, "Acme", None)
        })
        .await;
    for channel in ["slack", "microsoft-teams"] {
        notifier
            .deliver(SubscriberNotificationMessage {
                channel: channel.to_owned(),
                destination: format!("{base}/ok"),
                is_added_by_team: true,
                ..phone_message(SubscriberNotificationKind::Subscribed, "Acme", None)
            })
            .await;
    }
    // Confirmation has no Slack chat message, so nothing is posted or counted.
    notifier
        .deliver(SubscriberNotificationMessage {
            channel: "slack".to_owned(),
            destination: format!("{base}/ok"),
            is_added_by_team: true,
            ..phone_message(SubscriberNotificationKind::Confirmation, "Acme", None)
        })
        .await;
    server.abort();

    let mut read = LedgerRead::default();
    for _ in 0..50 {
        read = ledger.read(Utc::now()).await?;
        if read.hours.iter().map(|count| count.count).sum::<u64>() >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let hour = Utc::now().timestamp_millis().div_euclid(HOUR_MS) * HOUR_MS;
    for hour in [hour - HOUR_MS, hour] {
        valkey.delete(&ledger.minutes_key(hour)).await?;
        valkey.delete(&ledger.hours_key(hour)).await?;
    }
    for channel in [
        DeliveryChannel::Webhook,
        DeliveryChannel::Slack,
        DeliveryChannel::MicrosoftTeams,
    ] {
        for config in DeliveryConfig::ALL {
            let key = ledger.failed_projects_key(channel, config);
            valkey.delete(&key).await?;
        }
    }

    assert_eq!(retry_attempts.load(Ordering::SeqCst), 2);
    let fields: BTreeMap<String, u64> = read
        .hours
        .iter()
        .map(|count| (count.key.to_field(), count.count))
        .collect();
    let expected: BTreeMap<String, u64> = [
        ("webhook|project|0|sent|".to_owned(), 1),
        ("webhook|project|0|failed|".to_owned(), 1),
        ("slack|project|0|sent|".to_owned(), 1),
        ("microsoft_teams|project|0|sent|".to_owned(), 1),
    ]
    .into_iter()
    .collect();
    assert_eq!(fields, expected);
    Ok(())
}

/// Node's `SubscriberLanguage`: a subscriber's own language, else its page's default, else
/// English; a reader's Accept-Language stored only when it is not the page's default.
#[test]
fn a_subscriber_is_written_to_in_its_language_else_its_page_s() {
    assert_eq!(status_page_language(Some("fr")), "fr");
    assert_eq!(status_page_language(Some("de-AT")), "de");
    assert_eq!(status_page_language(Some("xx")), "en");
    assert_eq!(status_page_language(None), "en");
    assert_eq!(subscriber_language(Some("de"), Some("fr")), "de");
    assert_eq!(subscriber_language(None, Some("fr")), "fr");
    assert_eq!(subscriber_language(Some("pl"), Some("fr")), "fr");
    assert_eq!(subscriber_language(None, None), "en");
    assert_eq!(language_to_store("de", Some("fr")), Some("de".to_string()));
    assert_eq!(language_to_store("fr", Some("fr")), None);
    assert_eq!(language_to_store("en", None), None);

    let mut headers = HeaderMap::new();
    assert_eq!(reader_language_of(&headers), None);
    headers.insert(
        header::ACCEPT_LANGUAGE,
        HeaderValue::from_static("pl, de-DE;q=0.8, en;q=0.5"),
    );
    assert_eq!(reader_language_of(&headers), Some("de"));
}

fn manage_message(channel: &str, language: &str) -> SubscriberNotificationMessage {
    SubscriberNotificationMessage {
        channel: channel.to_string(),
        action_url: "https://status.acme.test/update-subscription/1/abc".to_string(),
        language: Some(language.to_string()),
        ..phone_message(
            SubscriberNotificationKind::ManageSubscriptionLink,
            "Acme \u{201C}Cloud\u{201D}",
            None,
        )
    }
}

/// A text in another script keeps its punctuation (`writeSmsMessage`), and the page's own
/// template of the manage link's text goes out as written, filled with its values.
#[test]
fn a_manage_link_text_is_in_the_reader_s_script_or_the_page_s_own_template() {
    let russian = subscriber_sms_text(&manage_message("sms", "ru"));
    assert!(russian.contains("Acme \u{201C}Cloud\u{201D}"), "{russian}");
    assert!(
        russian.ends_with("https://status.acme.test/update-subscription/1/abc"),
        "{russian}"
    );
    // In English, GSM-7's look-alikes.
    let english = subscriber_sms_text(&manage_message("sms", "en"));
    assert!(english.contains("Acme \"Cloud\""), "{english}");

    let templated = SubscriberNotificationMessage {
        template: Some(SubscriberMessageTemplate {
            email_subject: None,
            template_body: "{{statusPageName}} \u{2019}manage\u{2019}: {{manageSubscriptionUrl}} | {{unsubscribeUrl}} | {{statusPageUrl}} {{unknown}}".to_string(),
        }),
        ..manage_message("sms", "de")
    };
    assert_eq!(
        subscriber_sms_text(&templated),
        "Acme \u{201C}Cloud\u{201D} \u{2019}manage\u{2019}: https://status.acme.test/update-subscription/1/abc | https://status.acme.test/unsubscribe/1-abc | https://status.acme.test {{unknown}}"
    );
}

/// Slack and Microsoft Teams are written Node's words in the reader's language: the welcome
/// (`subscribedChatMessage`), the manage link (`SubscriberSmsText.manageSubscription`) or
/// the page's own template of it; a channel is sent no confirmation.
#[test]
fn a_channel_s_messages_are_node_s_words_in_its_language() {
    let welcome = SubscriberNotificationMessage {
        kind: SubscriberNotificationKind::Subscribed,
        channel: "slack".to_string(),
        page_title: "Acme [EU]".to_string(),
        language: Some("en".to_string()),
        ..manage_message("slack", "en")
    };
    let markdown = subscriber_chat_message(&welcome).unwrap_or_default();
    assert!(
        markdown.starts_with("## \u{1F4E2} New Subscription to Acme \\[EU\\]\n\n**You have successfully subscribed to receive status updates!**"),
        "{markdown}"
    );
    assert!(
        markdown.contains("\u{1F517} **Status Page:** [Acme \\[EU\\]](https://status.acme.test)"),
        "{markdown}"
    );
    assert!(
        markdown.contains("\u{1F515} **Unsubscribe:** [Stop these notifications](https://status.acme.test/unsubscribe/1-abc)"),
        "{markdown}"
    );
    assert!(
        markdown.ends_with("Stay informed about service availability! \u{1F680}"),
        "{markdown}"
    );
    let german = subscriber_chat_message(&SubscriberNotificationMessage {
        language: Some("de".to_string()),
        ..welcome.clone()
    })
    .unwrap_or_default();
    assert!(german.contains("Neues Abonnement von"), "{german}");

    let manage =
        subscriber_chat_message(&manage_message("microsoft-teams", "de")).unwrap_or_default();
    assert!(manage.starts_with("Sie möchten Ihr Abonnement"), "{manage}");
    let own = subscriber_chat_message(&SubscriberNotificationMessage {
        template: Some(SubscriberMessageTemplate {
            email_subject: None,
            template_body: "Manage **{{statusPageName}}**: {{manageSubscriptionUrl}}".to_string(),
        }),
        ..manage_message("slack", "de")
    });
    assert_eq!(
        own.as_deref(),
        Some("Manage **Acme \u{201C}Cloud\u{201D}**: https://status.acme.test/update-subscription/1/abc")
    );
    let confirmation = SubscriberNotificationMessage {
        kind: SubscriberNotificationKind::Confirmation,
        ..manage_message("slack", "en")
    };
    assert_eq!(subscriber_chat_message(&confirmation), None);
    assert_eq!(subscriber_webhook_payload(&confirmation), None);
}

/// A webhook is posted Node's events (`StatusPageWebhookPayload`).
#[test]
fn a_webhook_is_posted_node_s_subscription_events() {
    let manage = subscriber_webhook_payload(&manage_message("webhook", "fr"));
    assert_eq!(
        manage,
        Some(json!({
            "eventType": "SubscriberManageSubscription",
            "statusPageId": "6d4b1d62-6b34-4c38-9b9b-1d2a4f0e4c10",
            "statusPageName": "Acme \u{201C}Cloud\u{201D}",
            "statusPageUrl": "https://status.acme.test",
            "unsubscribeUrl": "https://status.acme.test/unsubscribe/1-abc",
            "data": {
                "manageSubscriptionUrl": "https://status.acme.test/update-subscription/1/abc",
                "message": ou_i18n::ServerTranslator::for_reader(Some("fr")).translate_template(
                    super::MANAGE_SUBSCRIPTION_SMS,
                    &[
                        ("statusPageName", "Acme \u{201C}Cloud\u{201D}"),
                        ("manageUrl", "https://status.acme.test/update-subscription/1/abc"),
                    ],
                ),
            },
        }))
    );
    let welcome = subscriber_webhook_payload(&SubscriberNotificationMessage {
        kind: SubscriberNotificationKind::Subscribed,
        ..manage_message("webhook", "fr")
    });
    assert_eq!(
        welcome
            .as_ref()
            .and_then(|p| p.pointer("/data/message"))
            .cloned(),
        Some(json!(
            "You have been subscribed to Acme \u{201C}Cloud\u{201D}."
        ))
    );
    assert_eq!(
        welcome.as_ref().and_then(|p| p.get("eventType")).cloned(),
        Some(json!("SubscriberSubscribed"))
    );
}

/// A subscriber's email is written in its language - subject and template - and with the
/// page's own template when it has one (`BlankTemplate`, its values escaped into the HTML).
#[tokio::test]
async fn a_subscriber_s_email_is_in_its_language_or_the_page_s_own_template() {
    // The page's own SMTP config, which a page's own email template goes out with.
    let smtp_id = "smtp-acme";
    let mut smtp_row = Map::new();
    smtp_row.insert("_id".to_string(), json!(smtp_id));
    smtp_row.insert("hostname".to_string(), json!("smtp.acme.test"));
    smtp_row.insert("port".to_string(), json!(587));
    smtp_row.insert("fromEmail".to_string(), json!("status@acme.test"));
    smtp_row.insert("fromName".to_string(), json!("Acme Status"));
    smtp_row.insert("username".to_string(), json!("status-mailer"));
    smtp_row.insert("password".to_string(), json!("secret-smtp-pass"));
    smtp_row.insert("secure".to_string(), json!(false));
    let store = Arc::new(CapturingStore {
        smtp_row: Some(smtp_row),
        email_logs: Mutex::new(Vec::new()),
    });
    let transports = Arc::new(CapturingTransports::default());
    let mail = Arc::new(MailService::new(
        store.clone(),
        transports.clone(),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    let notifier = LiveSubscriberNotifier::with_mail_service(mail);
    let email = |language: &str| SubscriberNotificationMessage {
        kind: SubscriberNotificationKind::Confirmation,
        channel: "email".to_string(),
        destination: "lena@example.com".to_string(),
        action_url: "https://status.acme.test/confirm/1?verification-token=abc".to_string(),
        page_title: "Acme".to_string(),
        language: Some(language.to_string()),
        smtp_config_id: Some(smtp_id.to_string()),
        ..phone_message(SubscriberNotificationKind::Confirmation, "Acme", None)
    };
    notifier.deliver(email("de")).await;
    notifier
        .deliver(SubscriberNotificationMessage {
            template: Some(SubscriberMessageTemplate {
                email_subject: Some("Bitte bestätigen: {{statusPageName}}".to_string()),
                template_body: "<p>{{statusPageName}} <a href=\"{{confirmationUrl}}\">ok</a></p>"
                    .to_string(),
            }),
            page_title: "Acme <b>&</b>".to_string(),
            ..email("de")
        })
        .await;
    let logs = store.email_logs.lock().clone();
    let sent = transports.sent.lock().clone();
    assert_eq!(sent.len(), 2, "{logs:?}");
    assert_eq!(sent[0].subject, "Bestätigen Sie Ihr Abonnement von Acme");
    assert!(
        sent[0].body.contains("Abonnement bestätigen"),
        "{}",
        sent[0].body
    );
    assert_eq!(
        logs.first().and_then(|row| row.template_type.as_deref()),
        Some("ConfirmStatusPageSubscription.hbs")
    );
    assert_eq!(sent[1].subject, "Bitte bestätigen: Acme <b>&</b>");
    assert!(
        sent[1].body.contains("<p>Acme &lt;b&gt;&amp;&lt;/b&gt; <a href=\"https://status.acme.test/confirm/1?verification-token=abc\">ok</a></p>"),
        "{}",
        sent[1].body
    );
    assert_eq!(
        logs.get(1).and_then(|row| row.template_type.as_deref()),
        Some("BlankTemplate.hbs")
    );
    // The page's template without a subject of its own: the default, in the language.
    let without_subject = page_template_email(
        &email("fr"),
        &SubscriberMessageTemplate {
            email_subject: None,
            template_body: "x".to_string(),
        },
    );
    assert_eq!(
        without_subject.envelope.subject,
        "Confirmez votre abonnement à Acme"
    );
}

/// A transport that holds every email until `gate` lets it go.
#[derive(Debug)]
struct HeldTransports {
    gate: Arc<tokio::sync::Notify>,
    sent: Arc<Mutex<Vec<CapturedEmail>>>,
}

#[derive(Debug)]
struct HeldTransport {
    gate: Arc<tokio::sync::Notify>,
    sent: Arc<Mutex<Vec<CapturedEmail>>>,
}

#[async_trait]
impl MailTransport for HeldTransport {
    fn provider_name(&self) -> &'static str {
        "HeldSMTP"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.gate.notified().await;
        self.sent.lock().push(CapturedEmail {
            server_id: None,
            from_email: None,
            to: message.to.clone(),
            subject: message.subject.clone(),
            body: message.html.clone(),
        });
        Ok(Some("held-msg-id".to_string()))
    }
}

#[async_trait]
impl MailTransports for HeldTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(HeldTransport {
            gate: Arc::clone(&self.gate),
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(HeldTransport {
            gate: Arc::clone(&self.gate),
            sent: Arc::clone(&self.sent),
        })
    }
}

/// A live notifier whose mail server holds every email until the returned gate lets it go,
/// and the emails it took.
fn held_notifier() -> (
    LiveSubscriberNotifier,
    Arc<tokio::sync::Notify>,
    Arc<Mutex<Vec<CapturedEmail>>>,
) {
    let held = held_mail();
    (held.notifier, held.gate, held.sent)
}

/// A live notifier whose mail server holds every email until `gate` lets it go, the emails
/// it took, and the store their logs are written to.
struct HeldMail {
    notifier: LiveSubscriberNotifier,
    gate: Arc<tokio::sync::Notify>,
    sent: Arc<Mutex<Vec<CapturedEmail>>>,
    store: Arc<CapturingStore>,
}

fn held_mail() -> HeldMail {
    let mut smtp_row = Map::new();
    smtp_row.insert("_id".to_string(), json!("smtp-held"));
    smtp_row.insert("hostname".to_string(), json!("smtp.acme.test"));
    smtp_row.insert("port".to_string(), json!(587));
    smtp_row.insert("fromEmail".to_string(), json!("status@acme.test"));
    smtp_row.insert("fromName".to_string(), json!("Acme Status"));
    smtp_row.insert("username".to_string(), json!("status-mailer"));
    smtp_row.insert("password".to_string(), json!("secret-smtp-pass"));
    smtp_row.insert("secure".to_string(), json!(false));
    let store = Arc::new(CapturingStore {
        smtp_row: Some(smtp_row),
        email_logs: Mutex::new(Vec::new()),
    });
    let gate = Arc::new(tokio::sync::Notify::new());
    let sent: Arc<Mutex<Vec<CapturedEmail>>> = Arc::default();
    let transports = Arc::new(HeldTransports {
        gate: Arc::clone(&gate),
        sent: Arc::clone(&sent),
    });
    // The server's own mail settings, for what is sent without the page's SMTP.
    let server_email: std::collections::BTreeMap<String, String> = [
        ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@oneuptime.test"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.oneuptime.test"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_SMTP_USERNAME", "mailer"),
        ("GLOBAL_EMAIL_SMTP_PASSWORD", "test-password"),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    let mail_store: Arc<dyn EmailStore> = Arc::<CapturingStore>::clone(&store);
    let mail = Arc::new(MailService::new(
        mail_store,
        transports,
        ou_notifications::email_settings::read_server_email_environment(&server_email),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    HeldMail {
        notifier: LiveSubscriberNotifier::with_mail_service(mail),
        gate,
        sent,
        store,
    }
}

/// Lets the held mail server take its emails, and waits until it took `count`.
async fn release_and_wait_for(
    gate: &tokio::sync::Notify,
    sent: &Mutex<Vec<CapturedEmail>>,
    count: usize,
) -> Vec<CapturedEmail> {
    for _ in 0..100 {
        gate.notify_waiters();
        if sent.lock().len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sent.lock().clone()
}

/// #17205: a page whose own mail server cannot be used, here for want of a sender address, sends
/// no email: OneUptime's own address is not one its subscribers know.
#[tokio::test]
async fn no_email_leaves_from_another_server_than_the_page_s_own() {
    let mut without_sender = Map::new();
    without_sender.insert("_id".to_string(), json!("smtp-1"));
    without_sender.insert("hostname".to_string(), json!("smtp.example.com"));
    without_sender.insert("port".to_string(), json!(587));
    let transports = Arc::new(CapturingTransports::default());
    let mail = Arc::new(MailService::new(
        Arc::new(CapturingStore {
            smtp_row: Some(without_sender),
            email_logs: Mutex::new(Vec::new()),
        }),
        transports.clone(),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    let notifier = LiveSubscriberNotifier::with_mail_service(mail);
    for kind in [
        SubscriberNotificationKind::Confirmation,
        SubscriberNotificationKind::Subscribed,
        SubscriberNotificationKind::ManageSubscriptionLink,
    ] {
        notifier
            .deliver(SubscriberNotificationMessage {
                channel: "email".to_string(),
                destination: "lena@example.com".to_string(),
                smtp_config_id: Some("smtp-1".to_string()),
                ..phone_message(kind, "Acme", None)
            })
            .await;
    }
    assert!(transports.sent.lock().is_empty());
}

/// #15827: a visitor's sign-up, confirmation and manage link are answered without waiting
/// for the message to go out, as Node's routes answered: the notifier hands the message to
/// a task of its own, which sends it once the mail server takes it.
#[tokio::test]
async fn a_subscriber_s_message_is_sent_without_holding_up_its_route() {
    let (notifier, gate, sent) = held_notifier();
    let message = SubscriberNotificationMessage {
        channel: "email".to_string(),
        destination: "lena@example.com".to_string(),
        smtp_config_id: Some("smtp-held".to_string()),
        ..phone_message(SubscriberNotificationKind::Confirmation, "Acme", None)
    };

    // Answered while the mail server still holds the email.
    let answered = tokio::time::timeout(
        Duration::from_secs(2),
        notifier.send_subscriber_message(message),
    )
    .await;
    assert!(answered.is_ok(), "the send waited for the mail server");
    assert!(sent.lock().is_empty());

    // Sent once the mail server takes it.
    let sent = release_and_wait_for(&gate, &sent, 1).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].to, "lena@example.com");
    assert!(sent[0].subject.contains("Acme"), "{}", sent[0].subject);
}

/// The team's email about a subscriber it added unsubscribing is sent without holding up
/// the unsubscribe, as Node's `notifyTeamOfUnsubscribe` sent it (`sendMail(...).catch`).
#[tokio::test]
async fn the_team_s_unsubscribe_notice_is_sent_without_holding_up_the_unsubscribe() {
    let (notifier, gate, sent) = held_notifier();
    let notice = team_notice("Email", "lena@example.com", "unsubscribe-link");

    let answered = tokio::time::timeout(
        Duration::from_secs(2),
        notifier.send_team_unsubscribe_notice(notice),
    )
    .await;
    assert!(
        answered.is_ok(),
        "the unsubscribe waited for the mail server"
    );
    assert!(sent.lock().is_empty());

    let sent = release_and_wait_for(&gate, &sent, 1).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].to, "owner@acme.test");
}

fn subscriber(id: &str) -> StatusPageSubscriberFull {
    StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: id.to_string(),
        status_page_id: "22222222-2222-4222-8222-222222222222".to_string(),
        project_id: "11111111-1111-4111-8111-111111111111".to_string(),
        subscriber_email: None,
        unsubscribe_token: String::new(),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    })
}

/// #15847: an unsubscribe link's page, and the team's notice, say which subscription it
/// cancels as Node's `describeContact` did: the channel as the status page reads it, a
/// phone masked digit by digit, a workspace's name, and a webhook's host, never its URL.
#[test]
fn a_subscription_is_described_as_node_described_it() {
    let described = describe_subscriber_contact;
    let email = StatusPageSubscriberFull {
        record: StatusPageSubscriberRecord {
            subscriber_email: Some(" lena@example.com\u{FEFF}".to_string()),
            ..subscriber("1").record
        },
        ..subscriber("1")
    };
    assert_eq!(
        described(&email, true),
        Some(("Email", "lena@example.com".to_string()))
    );

    let phone = StatusPageSubscriberFull {
        subscriber_phone: Some("+1 415 555 0100".to_string()),
        ..subscriber("2")
    };
    assert_eq!(
        described(&phone, true),
        Some((
            "SMS",
            "+\u{2022} \u{2022}\u{2022}\u{2022} \u{2022}\u{2022}\u{2022} 0100".to_string()
        ))
    );
    assert_eq!(
        described(&phone, false),
        Some(("SMS", "+1 415 555 0100".to_string()))
    );
    let short = StatusPageSubscriberFull {
        subscriber_phone: Some("123".to_string()),
        ..subscriber("3")
    };
    assert_eq!(described(&short, true), Some(("SMS", "123".to_string())));

    let slack = StatusPageSubscriberFull {
        slack_incoming_webhook_url: Some("https://hooks.slack.com/services/T/B/x".to_string()),
        ..subscriber("4")
    };
    assert_eq!(described(&slack, true), Some(("Slack", String::new())));
    let slack_named = StatusPageSubscriberFull {
        slack_workspace_name: Some("Acme".to_string()),
        ..subscriber("5")
    };
    assert_eq!(
        described(&slack_named, true),
        Some(("Slack", "Acme".to_string()))
    );
    let teams = StatusPageSubscriberFull {
        microsoft_teams_incoming_webhook_url: Some("https://acme.webhook.office.com/x".to_string()),
        microsoft_teams_workspace_name: Some("Acme Teams".to_string()),
        ..subscriber("6")
    };
    assert_eq!(
        described(&teams, true),
        Some(("MicrosoftTeams", "Acme Teams".to_string()))
    );

    let webhook = StatusPageSubscriberFull {
        subscriber_webhook: Some(
            "https://user:pass@Hooks.Example.COM:8443/secret-token?x=1".to_string(),
        ),
        ..subscriber("7")
    };
    assert_eq!(
        described(&webhook, true),
        Some(("Webhook", "hooks.example.com".to_string()))
    );
    let not_a_url = StatusPageSubscriberFull {
        subscriber_webhook: Some("hooks.example.com/x".to_string()),
        ..subscriber("8")
    };
    assert_eq!(
        described(&not_a_url, true),
        Some(("Webhook", String::new()))
    );

    assert_eq!(described(&subscriber("9"), true), None);
}

fn utc(text: &str) -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&chrono::Utc))
        .unwrap_or_default()
}

fn team_notice(channel: &str, contact: &str, source: &str) -> TeamUnsubscribeNotice {
    TeamUnsubscribeNotice {
        project_id: "11111111-1111-4111-8111-111111111111".to_string(),
        status_page_id: "22222222-2222-4222-8222-222222222222".to_string(),
        subscriber_id: "33333333-3333-4333-8333-333333333333".to_string(),
        status_page_name: "Acme <Status>".to_string(),
        channel: channel.to_string(),
        contact: contact.to_string(),
        source: source.to_string(),
        recipients: vec![NoticeRecipient {
            user_id: "44444444-4444-4444-8444-444444444444".to_string(),
            email: "owner@acme.test".to_string(),
        }],
        unsubscribed_at: utc("2026-12-19T13:05:00Z"),
        added_by_name: Some("Ann & Bo".to_string()),
        added_at: Some(utc("2026-11-02T08:30:00Z")),
        subscriber_list_url:
            "https://oneuptime.test/dashboard/p/status-pages/s/subscribers?channel=sms".to_string(),
    }
}

/// #15845: the team's email about a subscriber it added unsubscribing says what Node's
/// `StatusPageSubscriberUnsubscribeNotice.build` said, every value in it escaped.
#[test]
fn the_team_is_told_in_node_s_words() {
    let (subject, message) =
        team_unsubscribe_notice_email(&team_notice("SMS", "+1 415 555 0100", "unsubscribe-link"));
    assert_eq!(
        subject,
        "A subscriber your team added unsubscribed from Acme <Status>"
    );
    assert_eq!(
        message,
        concat!(
            "<p>The SMS subscriber <strong>+1 415 555 0100</strong> unsubscribed from the status page <strong>Acme &lt;Status&gt;</strong> using the unsubscribe link in a notification, at Dec 19, 2026, 13:05 UTC. It will not receive this page's notifications any more.</p>",
            "<p>Ann &amp; Bo added this subscriber on Nov 2, 2026, 08:30 UTC. Anyone who reads a shared address, such as a mailing list, can unsubscribe it for everyone who reads it. If that is what happened, add it back or add the people who still need these notifications.</p>",
            "<p>You are receiving this because you own this status page or added this subscriber. <a href=\"https://oneuptime.test/dashboard/p/status-pages/s/subscribers?channel=sms\">View the status page's subscribers</a>.</p>",
        )
    );

    // A subscriber with no contact on its channel, cancelled on the page, by someone unknown.
    let (_, message) = team_unsubscribe_notice_email(&TeamUnsubscribeNotice {
        added_by_name: Some("  ".to_string()),
        added_at: None,
        ..team_notice("Slack", "", "manage-subscription")
    });
    assert!(
        message.starts_with(
            "<p>A Slack subscriber unsubscribed from the status page <strong>Acme &lt;Status&gt;</strong> on the status page's Update Subscription page, at Dec 19, 2026, 13:05 UTC."
        ),
        "{message}"
    );
    assert!(
        message.contains("<p>Someone on your team added this subscriber. Anyone"),
        "{message}"
    );
}

/// #15845: the notice is the `SimpleMessage` email, to each teammate with their user id.
#[tokio::test]
async fn the_team_s_notice_is_a_simple_message_to_each_teammate() {
    let HeldMail {
        notifier,
        gate,
        sent,
        store,
    } = held_mail();
    let notice = TeamUnsubscribeNotice {
        recipients: vec![
            NoticeRecipient {
                user_id: "44444444-4444-4444-8444-444444444444".to_string(),
                email: "owner@acme.test".to_string(),
            },
            NoticeRecipient {
                user_id: "55555555-5555-4555-8555-555555555555".to_string(),
                email: "adder@acme.test".to_string(),
            },
        ],
        ..team_notice("Email", "lena@example.com", "unsubscribe-link")
    };
    notifier.send_team_unsubscribe_notice(notice).await;
    let sent = release_and_wait_for(&gate, &sent, 2).await;
    let to: Vec<&str> = sent.iter().map(|email| email.to.as_str()).collect();
    assert_eq!(to, vec!["owner@acme.test", "adder@acme.test"]);
    assert!(sent.iter().all(
        |email| email.subject == "A subscriber your team added unsubscribed from Acme <Status>"
    ));
    assert!(
        sent[0]
            .body
            .contains("The email subscriber <strong>lena@example.com</strong>"),
        "{}",
        sent[0].body
    );
    // Each email's log is written once its mail server took it.
    for _ in 0..100 {
        if store.email_logs.lock().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let logs = store.email_logs.lock().clone();
    assert_eq!(logs.len(), 2, "{logs:?}");
    assert!(logs
        .iter()
        .all(|row| row.template_type.as_deref() == Some("SimpleMessage.hbs")));
}

#[tokio::test]
async fn live_subscriber_webhook_and_chat_delivery_cover_http_and_error_paths(
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    assert!(
        default_email_subject(SubscriberNotificationKind::Confirmation)
            .to_lowercase()
            .contains("confirm")
    );
    assert!(
        default_email_subject(SubscriberNotificationKind::Subscribed)
            .to_lowercase()
            .contains("subscribed")
    );
    assert!(
        default_email_subject(SubscriberNotificationKind::ManageSubscriptionLink)
            .to_lowercase()
            .contains("manage")
    );

    // Local mock webhook server for Slack, Teams, and custom webhook subscriber delivery
    let hits: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let hits_clone = Arc::clone(&hits);
    let app = Router::new().route(
        "/hook",
        post(move |body: axum::body::Bytes| {
            let hits = Arc::clone(&hits_clone);
            async move {
                hits.lock().push(String::from_utf8_lossy(&body).to_string());
                axum::http::StatusCode::OK
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let hook_url = format!("http://{addr}/hook");

    // Direct post_to_subscriber_webhook: error cases + loopback allowlisted success
    let default_policy = SsrfPolicy::default();
    assert!(
        post_to_subscriber_webhook(&default_policy, "not a url", &json!({}))
            .await
            .is_err()
    );
    assert!(
        post_to_subscriber_webhook(&default_policy, "ftp://example.com/x", &json!({}))
            .await
            .is_err()
    );
    assert!(
        post_to_subscriber_webhook(&default_policy, &hook_url, &json!({"ok": true}))
            .await
            .is_err()
    );

    let local_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".into())],
        ..SsrfPolicy::default()
    };
    post_to_subscriber_webhook(&local_policy, &hook_url, &json!({"event": "subscribed"})).await?;
    assert_eq!(hits.lock().len(), 1);

    // send_webhook_message across slack, microsoft-teams, and webhook (error & team-added paths)
    let store = Arc::new(CapturingStore::default());
    let transports = Arc::new(CapturingTransports::default());
    let mail = Arc::new(MailService::new(
        store,
        transports,
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    let notifier = LiveSubscriberNotifier::with_mail_service(mail);
    for (channel, is_team) in [
        ("slack", false),
        ("microsoft-teams", false),
        ("webhook", false),
        ("webhook", true),
    ] {
        let msg = SubscriberNotificationMessage {
            kind: SubscriberNotificationKind::Subscribed,
            project_id: "p1".into(),
            status_page_id: "sp1".into(),
            subscriber_id: "sub1".into(),
            page_title: "Acme Status".into(),
            channel: channel.into(),
            destination: hook_url.clone(),
            action_url: "https://status.acme.test/manage/1".into(),
            unsubscribe_url: "https://status.acme.test/unsub/1".into(),
            language: Some("en".into()),
            status_page_url: "https://status.acme.test".into(),
            logo_url: None,
            is_public_status_page: true,
            smtp_config_id: None,
            call_sms_config_id: None,
            footer_text: None,
            template: None,
            is_added_by_team: is_team,
        };
        // Slack's and Microsoft Teams' own addresses only, and none of this machine's for a
        // visitor's webhook: another try would be refused too.
        let sent = notifier.send_webhook_message(&msg).await;
        let is_refused = sent.is_err_and(|not_sent| !not_sent.another_try.is_due());
        assert!(is_refused || is_team, "{channel}");
    }
    Ok(())
}

#[derive(Debug)]
pub(super) struct FailingRateLimitStore;

#[async_trait]
impl RateLimitStore for FailingRateLimitStore {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }

    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("valkey down".into()))
    }

    async fn increment_by(
        &self,
        _key: &str,
        _amount: u64,
        _ttl_secs: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("valkey down".into()))
    }

    async fn decrement_by(
        &self,
        _key: &str,
        _amount: u64,
        _ttl_secs: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("valkey down".into()))
    }

    async fn check_and_add_distinct(
        &self,
        _address_key: &str,
        _network_key: Option<&str>,
        _value: Option<&str>,
        _address_limit: u64,
        _network_limit: u64,
        _ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("valkey down".into()))
    }

    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Err(RateLimitStoreError::Unavailable("valkey down".into()))
    }
}

fn empty_sub_record() -> StatusPageSubscriberRecord {
    StatusPageSubscriberRecord {
        id: String::new(),
        status_page_id: String::new(),
        project_id: String::new(),
        subscriber_email: None,
        unsubscribe_token: String::new(),
        is_confirmed: false,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    }
}

/// A DNS that finds every name at this address, or none.
#[derive(Debug)]
struct Finds(Option<[u8; 4]>);

#[async_trait]
impl HostResolver for Finds {
    async fn resolve(&self, _host: &str) -> Result<Vec<IpAddr>, String> {
        let address = self.0.ok_or("no such host")?;
        Ok(vec![IpAddr::from(address)])
    }
}

/// What is logged.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `#17279`: whoever opens a status page could sign up with any URL, and find out from the
/// answers which names the server's own network has. Whoever runs the server reads the cause in
/// its debug log.
#[tokio::test]
async fn a_visitor_is_not_told_whether_a_webhooks_host_name_exists() {
    let logged = Logged::default();
    let writer = logged.clone();
    let debug_log = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let _logging = tracing::subscriber::set_default(debug_log);
    let mut said = Vec::new();
    for found in [
        None,
        Some([10, 0, 0, 5]),
        Some([127, 0, 0, 1]),
        Some([93, 184, 216, 34]),
    ] {
        let answer = check_public_webhook("https://db.example.com/hook", &Finds(found)).await;
        said.push(answer.err().map(|error| error.to_string()));
    }
    let not_reached = Some("Webhook URL could not be reached.".to_string());
    assert_eq!(
        said,
        [not_reached.clone(), not_reached.clone(), not_reached, None]
    );
    let log = String::from_utf8_lossy(&logged.0.lock()).into_owned();
    for cause in [
        "db.example.com could not be resolved - no such host",
        "db.example.com resolved to 10.0.0.5",
        "db.example.com resolved to 127.0.0.1",
    ] {
        assert!(log.contains(cause), "{cause}: {log}");
    }
    // An address is refused for what it shows.
    let written = check_public_webhook("https://10.0.0.5/hook", &Finds(None)).await;
    assert_eq!(
        written.err().map(|error| error.to_string()).as_deref(),
        Some("Webhook URL points to a private network address and is not allowed. Use a webhook URL on the public internet.")
    );
}

#[tokio::test]
async fn subscriber_validation_urls_limits_and_rate_limit_behaviors() {
    // 1. Teams webhook hosts
    assert!(is_valid_teams_incoming_webhook_url(
        "https://acme.webhook.office.com/webhookb2/abc"
    ));
    assert!(is_valid_teams_incoming_webhook_url(
        "https://prod.logic.azure.com/workflows/1"
    ));
    assert!(is_valid_teams_incoming_webhook_url(
        "https://env.environment.api.powerplatform.com/invoke"
    ));
    assert!(is_valid_teams_incoming_webhook_url(
        "https://outlook.office365.com/webhook/1"
    ));
    assert!(!is_valid_teams_incoming_webhook_url(
        "http://acme.webhook.office.com/x"
    ));
    assert!(!is_valid_teams_incoming_webhook_url(
        "https://evil.example.com/hook"
    ));
    assert!(!is_valid_teams_incoming_webhook_url("not a url"));

    // 2. Public subscriber webhook SSRF validation
    assert!(validate_public_subscriber_webhook("not-a-url")
        .await
        .is_err());
    assert!(validate_public_subscriber_webhook("ftp://93.184.216.34/a")
        .await
        .is_err());
    assert!(validate_public_subscriber_webhook("https://localhost/hook")
        .await
        .is_err());
    assert!(validate_public_subscriber_webhook("https://127.0.0.1/hook")
        .await
        .is_err());
    assert!(validate_public_subscriber_webhook("https://10.0.0.1/hook")
        .await
        .is_err());
    assert!(
        validate_public_subscriber_webhook("https://93.184.216.34/hook")
            .await
            .is_ok()
    );

    // 3. holds_its_contact
    let now = Utc::now();
    let mut sub = StatusPageSubscriberFull::from_record(empty_sub_record());
    sub.record.is_unsubscribed = true;
    assert!(!holds_its_contact(&sub, now));
    sub.record.is_unsubscribed = false;
    sub.record.is_confirmed = true;
    assert!(holds_its_contact(&sub, now));
    sub.record.is_confirmed = false;
    sub.created_at = Some(now - chrono::Duration::hours(2));
    assert!(holds_its_contact(&sub, now));
    sub.created_at = Some(now - chrono::Duration::hours(25));
    assert!(!holds_its_contact(&sub, now));
    sub.created_at = None;
    assert!(holds_its_contact(&sub, now));

    // 4. resolve_status_page_base_url & resolve_status_page_logo_url
    let state = PlatformDomainState::in_memory();
    let mut policy = StatusPageSubscriberPolicy {
        domains: vec![crate::state::StatusPageDomainRecord {
            full_domain: "status.acme.test".into(),
            is_ssl_provisioned: true,
            ..Default::default()
        }],
        logo_url: Some("https://cdn.acme.test/logo.png".into()),
        ..StatusPageSubscriberPolicy::default()
    };
    assert_eq!(
        resolve_status_page_base_url(&state, &policy, "sp-1"),
        "https://status.acme.test"
    );
    assert_eq!(
        resolve_status_page_logo_url(&state, &policy).as_deref(),
        Some("https://cdn.acme.test/logo.png")
    );
    policy.logo_url = Some("/img/logo.png".into());
    assert!(resolve_status_page_logo_url(&state, &policy)
        .unwrap_or_default()
        .ends_with("/img/logo.png"));
    policy.domains.clear();
    policy.logo_url = Some("img/bare.png".into());
    assert!(resolve_status_page_base_url(&state, &policy, "sp-1").ends_with("/status-page/sp-1"));
    assert!(resolve_status_page_logo_url(&state, &policy)
        .unwrap_or_default()
        .ends_with("/img/bare.png"));
    policy.logo_url = Some("   ".into());
    assert!(resolve_status_page_logo_url(&state, &policy).is_none());

    // 5. read_resource_ids + SubscriberMessageLimits::from_env + refusal descriptions
    let ids = read_resource_ids(
        &json!({ "r": ["id-1", { "_id": "id-2" }, { "value": "id-3" }, "", { "x": 1 }] }),
        "r",
    );
    assert_eq!(ids, vec!["id-1", "id-2", "id-3"]);

    let env = EnvSource::from_pairs([
        ("PUBLIC_MESSAGE_RATE_LIMIT_WINDOW_SECONDS", "300"),
        ("PUBLIC_MESSAGE_RATE_LIMIT_TEXT_MESSAGES_PER_IP", "2"),
    ]);
    let mut warnings = Vec::new();
    let parsed_limits = SubscriberMessageLimits::from_env(&env, &mut warnings);
    assert_eq!(parsed_limits.client_window_secs, 300);
    assert_eq!(parsed_limits.text_messages_per_ip, 2);

    let ref_v6 = CounterRefusal {
        scope: SubscriberRateLimitScope::ClientTextMessages,
        is_first_refusal_in_window: true,
        ipv6_network_64: Some("2001:db8::/64".into()),
    };
    assert!(
        describe_subscriber_limit(&ref_v6, Some(SubscriberRateLimitChannel::TextMessage))
            .contains("2001:db8::/64")
    );
    assert!(SubscriberMessageKind::ManageLink
        .client_text_message_refusal()
        .contains("text message"));
    assert!(SubscriberMessageKind::SignUp
        .contact_refusal(SubscriberRateLimitChannel::Slack)
        .contains("Slack"));
    assert!(SubscriberMessageKind::ManageLink
        .contact_refusal(SubscriberRateLimitChannel::MicrosoftTeams)
        .contains("Microsoft Teams"));
    assert!(SubscriberMessageKind::SignUp
        .contact_refusal(SubscriberRateLimitChannel::Webhook)
        .contains("webhook"));

    // 6. Rate limit enforcement: SMS per-IP limit, contact limit, and unavailable store fail-closed (SMS) vs fail-open (Email)
    let mut tight_cfg = PlatformConfig::default();
    tight_cfg.subscriber_message_limits.text_messages_per_ip = 1;
    tight_cfg.subscriber_message_limits.sign_ups = (10, 1);
    let tight_state = PlatformDomainState::with_components(
        tight_cfg,
        state.store.clone(),
        state.data_source_executor.clone(),
        state.oauth_provider.clone(),
        state.health_probe.clone(),
    );
    let sms_contact = SubscriberRateLimitContact::for_phone("+14155550101");
    let p1 = enforce_subscriber_rate_limit(
        &tight_state,
        SubscriberMessageKind::SignUp,
        Some("198.51.100.1"),
        &sms_contact,
    )
    .await;
    assert!(p1.is_ok());
    let p2 = enforce_subscriber_rate_limit(
        &tight_state,
        SubscriberMessageKind::SignUp,
        Some("198.51.100.1"),
        &SubscriberRateLimitContact::for_phone("+14155550102"),
    )
    .await;
    assert!(p2.is_err());

    let email_contact = SubscriberRateLimitContact::for_email("bob@example.test");
    assert!(email_contact.is_ok());
    if let Ok(ec) = email_contact {
        let e1 = enforce_subscriber_rate_limit(
            &tight_state,
            SubscriberMessageKind::SignUp,
            Some("198.51.100.2"),
            &ec,
        )
        .await;
        assert!(e1.is_ok());
        // Second attempt for same contact from different IP hits contact limit.
        let e2 = enforce_subscriber_rate_limit(
            &tight_state,
            SubscriberMessageKind::SignUp,
            Some("198.51.100.3"),
            &ec,
        )
        .await;
        assert!(e2.is_err());

        // Failing rate-limit store: SMS fails closed (503), Email fails open (Ok).
        let make_fail_cfg = || {
            let mut cfg = PlatformConfig::default();
            cfg.subscriber_message_limits.text_messages_per_ip = 1;
            cfg.subscriber_message_limits.sign_ups = (10, 1);
            cfg
        };
        let failing_state = PlatformDomainState::with_components(
            make_fail_cfg(),
            state.store.clone(),
            state.data_source_executor.clone(),
            state.oauth_provider.clone(),
            state.health_probe.clone(),
        )
        .with_rate_limits(Arc::new(FailingRateLimitStore), &EnvSource::default());
        assert!(enforce_subscriber_rate_limit(
            &failing_state,
            SubscriberMessageKind::ManageLink,
            Some("198.51.100.4"),
            &sms_contact,
        )
        .await
        .is_err());
        assert!(enforce_subscriber_rate_limit(
            &failing_state,
            SubscriberMessageKind::ManageLink,
            Some("198.51.100.4"),
            &ec,
        )
        .await
        .is_ok());

        // Store that succeeds on per-client counters (`:c:`) and fails on per-contact counters:
        // SMS still fails closed (503) and email fails open (Ok).
        #[derive(Debug)]
        struct FailOnContactRateLimitStore;

        #[async_trait]
        impl RateLimitStore for FailOnContactRateLimitStore {
            fn now_ms(&self) -> u64 {
                1_700_000_000_000
            }

            async fn get_count(&self, key: &str) -> Result<u64, RateLimitStoreError> {
                if key.contains(":c:") {
                    Ok(0)
                } else {
                    Err(RateLimitStoreError::Unavailable(
                        "contact store down".into(),
                    ))
                }
            }

            async fn increment_by(
                &self,
                key: &str,
                delta: u64,
                _ttl_seconds: u64,
            ) -> Result<u64, RateLimitStoreError> {
                if key.contains(":c:") {
                    Ok(delta)
                } else {
                    Err(RateLimitStoreError::Unavailable(
                        "contact store down".into(),
                    ))
                }
            }

            async fn decrement_by(
                &self,
                _key: &str,
                _amount: u64,
                _ttl_secs: u64,
            ) -> Result<u64, RateLimitStoreError> {
                Ok(0)
            }

            async fn check_and_add_distinct(
                &self,
                _address_key: &str,
                _network_key: Option<&str>,
                _value: Option<&str>,
                _address_limit: u64,
                _network_limit: u64,
                _ttl_seconds: u64,
            ) -> Result<DistinctRefusal, RateLimitStoreError> {
                Ok(DistinctRefusal::Allowed)
            }

            async fn claim_once(
                &self,
                _key: &str,
                _value: &str,
                _ttl_seconds: u64,
            ) -> Result<bool, RateLimitStoreError> {
                Ok(true)
            }
        }

        let contact_fail_state = PlatformDomainState::with_components(
            make_fail_cfg(),
            state.store.clone(),
            state.data_source_executor.clone(),
            state.oauth_provider.clone(),
            state.health_probe.clone(),
        )
        .with_rate_limits(Arc::new(FailOnContactRateLimitStore), &EnvSource::default());
        assert!(matches!(
            enforce_subscriber_rate_limit(
                &contact_fail_state,
                SubscriberMessageKind::ManageLink,
                Some("198.51.100.5"),
                &sms_contact,
            )
            .await,
            Err(PlatformError::ServiceUnavailable { .. })
        ));
        assert!(enforce_subscriber_rate_limit(
            &contact_fail_state,
            SubscriberMessageKind::ManageLink,
            Some("198.51.100.5"),
            &ec,
        )
        .await
        .is_ok());
    }
}

#[tokio::test]
async fn pg_subscribers_full_lifecycle_and_routes_work_against_live_pg(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cfg = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let page_id = Uuid::new_v4();
    let monitor_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let resource_id = Uuid::new_v4();
    let sub_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Sub Test Project', $2, true, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("sub-proj-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "slug", "email", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Page Owner', $2, $3, true, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("sp-owner-{}", user_id.simple()))
    .bind(format!("sp-owner-{}@example.test", user_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus"
             ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1, true, NOW(), NOW())"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .bind(format!("op-{}", monitor_status_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor"
             ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'API Monitor', $3, 'Website', $4, NOW(), NOW())"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPage"
             ("_id", "version", "projectId", "name", "slug", "pageTitle", "isPublicStatusPage", "showSubscriberPageOnStatusPage", "enableEmailSubscribers", "enableSmsSubscribers", "enableSlackSubscribers", "enableMicrosoftTeamsSubscribers", "enableWebhookSubscribers", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Acme Status', $3, 'Acme Live Status', true, true, true, true, true, true, true, NOW(), NOW())"#,
    )
    .bind(page_id)
    .bind(project_id)
    .bind(format!("sp-{}", page_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "StatusPageResource"
             ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 'API', 1, NOW(), NOW())"#,
    )
    .bind(resource_id)
    .bind(project_id)
    .bind(page_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    // 1. Of the resources asked about, those the page shows: not what is no ID or names nothing.
    let page = page_id.to_string();
    let asked = [
        "not-a-uuid".to_string(),
        resource_id.to_string().to_uppercase(),
        Uuid::new_v4().to_string(),
    ];
    let shown = store.resources_shown_to_visitors(&page, &asked).await?;
    assert_eq!(shown, HashSet::from([resource_id.to_string()]));
    let of_no_page = store.resources_shown_to_visitors("no-page", &asked).await?;
    assert!(of_no_page.is_empty(), "{of_no_page:?}");

    // 2. Upsert full subscriber with resource join, atomic unsubscribe (idempotent), soft delete
    let token = "a".repeat(64);
    let sub_full = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: sub_id.to_string(),
        status_page_id: page_id.to_string(),
        project_id: project_id.to_string(),
        subscriber_email: Some("visitor@example.test".into()),
        unsubscribe_token: token,
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: vec![resource_id.to_string()],
    });
    store.upsert_subscriber_full(sub_full).await?;
    let loaded = store.get_subscriber_full(&sub_id.to_string()).await?;
    assert!(loaded.is_some());

    let unsub1 = store
        .atomic_unsubscribe_subscriber(&page_id.to_string(), &sub_id.to_string(), Utc::now())
        .await?;
    assert!(unsub1.is_some());
    let unsub2 = store
        .atomic_unsubscribe_subscriber(&page_id.to_string(), &sub_id.to_string(), Utc::now())
        .await?;
    assert!(unsub2.is_none());

    store.soft_delete_subscriber(&sub_id.to_string()).await?;
    assert_eq!(
        store
            .find_user_name_or_email(&user_id.to_string())
            .await?
            .as_deref(),
        Some("Page Owner")
    );
    assert_eq!(
        store
            .find_status_page_name(&page_id.to_string())
            .await?
            .as_deref(),
        Some("Acme Status")
    );
    let _ = store
        .find_status_page_notice_recipients(&page_id.to_string(), Some(&user_id.to_string()))
        .await?;
    assert!(store
        .signed_in_status_page_reader(
            &page_id.to_string(),
            &Uuid::new_v4().to_string(),
            &Uuid::new_v4().to_string(),
        )
        .await?
        .is_none());

    // 3. Exercise subscribe & manage_subscription routes against live PG
    let in_mem = PlatformDomainState::in_memory();
    let state = Arc::new(PlatformDomainState::with_components(
        cfg,
        store,
        in_mem.data_source_executor.clone(),
        in_mem.oauth_provider.clone(),
        in_mem.health_probe.clone(),
    ));
    // Foreign statusPageResources rejected by live PG store (routes.rs:246-249).
    assert!(subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "subscriberEmail": "badres@example.test",
            "isSubscribedToAllResources": false,
            "statusPageResources": [Uuid::new_v4().to_string()]
        })),
    )
    .await
    .is_err());
    let sub_resp = subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "subscriberEmail": "newsub@example.test",
            "isSubscribedToAllResources": true
        })),
    )
    .await?;
    assert_eq!(sub_resp.0["subscribed"], json!(true));
    assert!(sub_resp.0["subscriberId"].is_string());

    let manage_resp = manage_subscription(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({ "subscriberEmail": "newsub@example.test" })),
    )
    .await?;
    assert!(manage_resp.0.is_object());

    // 4. Exercise subscribe across SMS, Slack, Teams, Webhook + error paths (multi-contact, bad language, duplicate)
    assert!(subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "subscriberEmail": "a@example.test",
            "subscriberPhone": "+14155550199"
        })),
    )
    .await
    .is_err());

    assert!(subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "subscriberEmail": "badlang@example.test",
            "language": "xx-INVALID"
        })),
    )
    .await
    .is_err());

    let sms_sub = subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "subscriberPhone": "+14155550188",
            "isSubscribedToAllResources": true
        })),
    )
    .await?;
    assert_eq!(sms_sub.0["subscribed"], json!(true));

    let slack_sub = subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "slackIncomingWebhookUrl": "https://hooks.slack.com/services/T000/B000/XXXX",
            "slackWorkspaceName": "AcmeSlack",
            "isSubscribedToAllResources": true
        })),
    )
    .await?;
    assert_eq!(slack_sub.0["subscribed"], json!(true));

    let teams_sub = subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "microsoftTeamsIncomingWebhookUrl": "https://acme.webhook.office.com/webhookb2/xyz",
            "microsoftTeamsWorkspaceName": "AcmeTeams",
            "isSubscribedToAllResources": true
        })),
    )
    .await?;
    assert_eq!(teams_sub.0["subscribed"], json!(true));

    let hook_sub = subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({
            "subscriberWebhook": "https://93.184.216.34/status-hook",
            "isSubscribedToAllResources": true
        })),
    )
    .await?;
    assert_eq!(hook_sub.0["subscribed"], json!(true));

    // Manage subscription across SMS, Slack, Teams, and Webhook channels
    for payload in [
        json!({ "subscriberPhone": "+14155550188" }),
        json!({ "slackWorkspaceName": "AcmeSlack" }),
        json!({ "microsoftTeamsWorkspaceName": "AcmeTeams" }),
        json!({ "subscriberWebhook": "https://93.184.216.34/status-hook" }),
    ] {
        let m = manage_subscription(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path(page_id.to_string()),
            Json(payload),
        )
        .await?;
        assert_eq!(m.0["status"], json!("ok"));
    }

    // Confirm subscription with wrong token fails; missing subscriber fails
    let new_sub_id = sub_resp.0["subscriberId"]
        .as_str()
        .ok_or("missing subscriberId")?
        .to_string();
    assert!(confirm_subscription(
        State(Arc::clone(&state)),
        Path(new_sub_id),
        axum::extract::Query(ConfirmSubscriptionQuery {
            verification_token: Some("0".repeat(64)),
        }),
    )
    .await
    .is_err());
    assert!(confirm_subscription(
        State(Arc::clone(&state)),
        Path(Uuid::new_v4().to_string()),
        axum::extract::Query(ConfirmSubscriptionQuery {
            verification_token: Some("0".repeat(64)),
        }),
    )
    .await
    .is_err());

    // Archived status page refuses subscribe
    sqlx::query(r#"UPDATE "StatusPage" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(page_id)
        .execute(&pool)
        .await?;
    assert!(subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({ "subscriberEmail": "archived@example.test" })),
    )
    .await
    .is_err());

    // Disabled subscribes refuses subscribe & manage_subscription
    sqlx::query(
        r#"UPDATE "StatusPage" SET "isArchived" = false, "showSubscriberPageOnStatusPage" = false WHERE "_id" = $1"#,
    )
    .bind(page_id)
    .execute(&pool)
    .await?;
    assert!(subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({ "subscriberEmail": "disabled@example.test" })),
    )
    .await
    .is_err());
    assert!(manage_subscription(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({ "subscriberEmail": "disabled@example.test" })),
    )
    .await
    .is_err());

    // Blocked project refuses subscribe
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    assert!(subscribe(
        State(Arc::clone(&state)),
        RequestHeaders::anonymous(HeaderMap::new()),
        Path(page_id.to_string()),
        Json(json!({ "subscriberEmail": "blocked@example.test" })),
    )
    .await
    .is_err());

    // Cleanup seeded rows
    let _ = sqlx::query(
        r#"DELETE FROM "StatusPageSubscriberStatusPageResource" WHERE "statusPageResourceId" = $1"#,
    )
    .bind(resource_id)
    .execute(&pool)
    .await;
    let _ = sqlx::query(r#"DELETE FROM "StatusPageSubscriber" WHERE "statusPageId" = $1"#)
        .bind(page_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "StatusPageResource" WHERE "_id" = $1"#)
        .bind(resource_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "StatusPage" WHERE "_id" = $1"#)
        .bind(page_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Monitor" WHERE "_id" = $1"#)
        .bind(monitor_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "MonitorStatus" WHERE "_id" = $1"#)
        .bind(monitor_status_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "User" WHERE "_id" = $1"#)
        .bind(user_id)
        .execute(&pool)
        .await;
    let _ = sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await;
    Ok(())
}

#[tokio::test]
async fn subscriber_validation_routes_and_notifier_cover_all_channels_and_unsubscribe_flows(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Validation helpers
    assert_eq!(normalize_subscriber_language(None)?, None);
    assert_eq!(normalize_subscriber_language(Some(&json!(null)))?, None);
    assert_eq!(normalize_subscriber_language(Some(&json!("  ")))?, None);
    assert!(normalize_subscriber_language(Some(&json!(123))).is_err());
    assert_eq!(
        normalize_subscriber_language(Some(&json!("zh_Hant-TW")))?,
        Some("zh-TW".to_string())
    );
    assert_eq!(
        normalize_subscriber_language(Some(&json!("zh-HK")))?,
        Some("zh-TW".to_string())
    );
    assert_eq!(
        normalize_subscriber_language(Some(&json!("zh-Hans")))?,
        Some("zh-CN".to_string())
    );
    assert_eq!(
        normalize_subscriber_language(Some(&json!("nb-NO")))?,
        Some("no".to_string())
    );
    assert_eq!(
        normalize_subscriber_language(Some(&json!("de-AT")))?,
        Some("de".to_string())
    );
    assert!(normalize_subscriber_language(Some(&json!("xx-YY"))).is_err());

    assert!(is_valid_email("user@example.com"));
    assert!(!is_valid_email("bad email@example.com"));
    assert!(!is_valid_email("no-at-sign"));
    assert!(!is_valid_email("a@.example.com"));
    assert!(is_valid_slack_webhook(
        "https://hooks.slack.com/services/T0/B0/XX"
    ));
    assert!(!is_valid_slack_webhook(
        "http://hooks.slack.com/services/T0/B0/XX"
    ));
    assert!(!is_valid_slack_webhook("https://example.com/services/T0"));
    assert!(is_valid_teams_incoming_webhook_url(
        "https://contoso.webhook.office.com/webhookb2/abc"
    ));
    assert!(!is_valid_teams_incoming_webhook_url(
        "http://contoso.webhook.office.com/webhookb2/abc"
    ));
    assert!(!is_valid_teams_incoming_webhook_url(
        "https://evil.example/webhook"
    ));

    assert!(validate_public_subscriber_webhook("not a url")
        .await
        .is_err());
    assert!(
        validate_public_subscriber_webhook("ftp://93.184.216.34/hook")
            .await
            .is_err()
    );
    assert!(validate_public_subscriber_webhook("http://127.0.0.1/hook")
        .await
        .is_err());
    assert!(validate_public_subscriber_webhook("http://10.0.0.5/hook")
        .await
        .is_err());
    assert!(
        validate_public_subscriber_webhook("https://93.184.216.34/hook")
            .await
            .is_ok()
    );

    let now = Utc::now();
    let mut sub_check = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: Uuid::new_v4().to_string(),
        status_page_id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        subscriber_email: Some("hold@example.test".into()),
        unsubscribe_token: "b".repeat(64),
        is_confirmed: false,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    });
    assert!(holds_its_contact(&sub_check, now));
    sub_check.created_at = Some(now - chrono::Duration::hours(1));
    assert!(holds_its_contact(&sub_check, now));
    sub_check.created_at = Some(now - chrono::Duration::hours(30));
    assert!(!holds_its_contact(&sub_check, now));
    sub_check.record.is_confirmed = true;
    assert!(holds_its_contact(&sub_check, now));
    sub_check.record.is_unsubscribed = true;
    assert!(!holds_its_contact(&sub_check, now));

    // 2. Notice email formatting & channel tab/name helpers
    for (ch, expected_name, expected_tab) in [
        ("SMS", "SMS subscriber", Some("sms")),
        ("Slack", "Slack subscriber", Some("slack")),
        (
            "MicrosoftTeams",
            "Microsoft Teams subscriber",
            Some("microsoft-teams"),
        ),
        ("Webhook", "webhook subscriber", Some("webhook")),
        ("Email", "email subscriber", None),
    ] {
        assert_eq!(notice_channel_name(ch), expected_name);
        assert_eq!(subscriber_list_tab(ch), expected_tab);
    }
    let state = Arc::new(PlatformDomainState::in_memory());
    assert!(subscriber_list_url(&state, "p1", "sp1", "Email")
        .ends_with("/p1/status-pages/sp1/subscribers"));
    assert!(subscriber_list_url(&state, "p1", "sp1", "Slack").contains("?channel=slack"));

    let (subj_empty, body_empty) = team_unsubscribe_notice_email(&TeamUnsubscribeNotice {
        project_id: "p1".into(),
        status_page_id: "sp1".into(),
        subscriber_id: "s1".into(),
        status_page_name: "Acme <Status>".into(),
        channel: "Email".into(),
        contact: "   ".into(),
        source: "manage-subscription".into(),
        recipients: Vec::new(),
        unsubscribed_at: now,
        added_by_name: None,
        added_at: None,
        subscriber_list_url: "https://status.example.test/list".into(),
    });
    assert!(subj_empty.contains("Acme <Status>"));
    assert!(body_empty.contains("A email subscriber"));
    assert!(body_empty.contains("Someone on your team"));
    assert!(body_empty.contains("Update Subscription page"));

    // 3. NewSubscriberMessages + routes: get_unsubscribe_link_details, unsubscribe_with_link,
    //    get_subscription, update_subscription, verify_subscriber_token
    let hooks = NewSubscriberMessages::new(Arc::clone(&state));
    assert!(format!("{hooks:?}").contains("NewSubscriberMessages"));
    hooks.subscriber_created("nonexistent-id").await;

    let page_id = Uuid::new_v4().to_string();
    let project_id = Uuid::new_v4().to_string();
    let sub_id = Uuid::new_v4().to_string();
    let token = "c".repeat(64);
    let mut team_sub = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: sub_id.clone(),
        status_page_id: page_id.clone(),
        project_id: project_id.clone(),
        subscriber_email: Some("team-added@example.test".into()),
        unsubscribe_token: token.clone(),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    });
    team_sub.is_added_by_team = true;
    team_sub.created_by_user_id = Some(Uuid::new_v4().to_string());
    state.store.upsert_subscriber_full(team_sub).await?;

    // Missing page policy -> subscriber_created returns cleanly
    hooks.subscriber_created(&sub_id).await;

    // Invalid / non-UUID unsubscribe details
    let bad_uuid_resp = get_unsubscribe_link_details(
        State(Arc::clone(&state)),
        Path(("not-uuid".into(), "also-bad".into(), token.clone())),
    )
    .await?;
    assert_eq!(bad_uuid_resp.status(), axum::http::StatusCode::OK);

    let bad_tok_resp = get_unsubscribe_link_details(
        State(Arc::clone(&state)),
        Path((page_id.clone(), sub_id.clone(), "d".repeat(64))),
    )
    .await?;
    assert_eq!(bad_tok_resp.status(), axum::http::StatusCode::OK);
    let not_valid = verify_subscriber_token(&state, &page_id, &sub_id, &"d".repeat(64)).await;
    // It says how to get a new link.
    assert!(
        matches!(&not_valid, Err(crate::PlatformError::BadData(words)) if words.contains("use Manage Existing Subscription")),
        "{not_valid:?}"
    );
    assert!(verify_subscriber_token(&state, &page_id, &sub_id, &token)
        .await
        .is_ok());

    // Valid subscribed details + get_subscription + update_subscription
    let valid_details = get_unsubscribe_link_details(
        State(Arc::clone(&state)),
        Path((page_id.clone(), sub_id.clone(), token.clone())),
    )
    .await?;
    assert_eq!(valid_details.status(), axum::http::StatusCode::OK);

    let got_sub = get_subscription(
        State(Arc::clone(&state)),
        Path((page_id.clone(), sub_id.clone(), token.clone())),
    )
    .await?;
    assert_eq!(got_sub.status(), axum::http::StatusCode::OK);

    // update_subscription with no recognized fields -> 400
    assert!(update_subscription(
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Path((page_id.clone(), sub_id.clone(), token.clone())),
        Json(json!({ "unknownField": 1 })),
    )
    .await
    .is_err());

    // update_subscription updating resources, all flags, event types, language, and unsubscribing
    let mut lang_hdrs = HeaderMap::new();
    lang_hdrs.insert(header::ACCEPT_LANGUAGE, HeaderValue::from_static("fr-FR"));
    let updated = update_subscription(
        State(Arc::clone(&state)),
        lang_hdrs,
        Path((page_id.clone(), sub_id.clone(), token.clone())),
        Json(json!({
            "subscribedResourceIds": [],
            "isSubscribedToAllResources": false,
            "isSubscribedToAllEventTypes": false,
            "statusPageEventTypes": ["Incident"],
            "language": "de",
            "isUnsubscribed": true
        })),
    )
    .await?;
    assert_eq!(updated.0["updated"], json!(true));
    assert_eq!(updated.0["isUnsubscribed"], json!(true));

    // Re-subscribe via update_subscription (`isUnsubscribed: false`) then unsubscribe_with_link
    let resub = update_subscription(
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Path((page_id.clone(), sub_id.clone(), token.clone())),
        Json(json!({ "isUnsubscribed": false })),
    )
    .await?;
    assert_eq!(resub.0["isUnsubscribed"], json!(false));

    let unsub_invalid = unsubscribe_with_link(
        State(Arc::clone(&state)),
        Path((page_id.clone(), sub_id.clone(), "e".repeat(64))),
    )
    .await?;
    assert_eq!(unsub_invalid.status(), axum::http::StatusCode::OK);

    let unsub_ok = unsubscribe_with_link(
        State(Arc::clone(&state)),
        Path((page_id.clone(), sub_id.clone(), token.clone())),
    )
    .await?;
    assert_eq!(unsub_ok.status(), axum::http::StatusCode::OK);

    // 4. LiveSubscriberNotifier::from_env (None + live pool) & deliver across channels
    let env = EnvSource::new();
    let no_pool_notifier =
        LiveSubscriberNotifier::from_env(None, &env, false, "localhost", "http://localhost");
    for (channel, dest, kind) in [
        (
            "sms",
            "+15551234567",
            SubscriberNotificationKind::Confirmation,
        ),
        (
            "email",
            "a@example.test",
            SubscriberNotificationKind::Subscribed,
        ),
        (
            "webhook",
            "ftp://invalid",
            SubscriberNotificationKind::ManageSubscriptionLink,
        ),
        ("unknown", "x", SubscriberNotificationKind::Subscribed),
    ] {
        no_pool_notifier
            .deliver(SubscriberNotificationMessage {
                kind,
                project_id: project_id.clone(),
                status_page_id: page_id.clone(),
                subscriber_id: sub_id.clone(),
                page_title: "Acme Status".into(),
                channel: channel.into(),
                destination: dest.into(),
                action_url: "https://status.example.test/manage".into(),
                unsubscribe_url: "https://status.example.test/unsub".into(),
                language: Some("en".into()),
                status_page_url: "https://status.example.test".into(),
                logo_url: None,
                is_public_status_page: true,
                smtp_config_id: None,
                call_sms_config_id: None,
                footer_text: None,
                template: None,
                is_added_by_team: false,
            })
            .await;
    }
    no_pool_notifier
        .send_team_notice(TeamUnsubscribeNotice {
            project_id: project_id.clone(),
            status_page_id: page_id.clone(),
            subscriber_id: sub_id.clone(),
            status_page_name: "Acme".into(),
            channel: "Email".into(),
            contact: "a@example.test".into(),
            source: "unsubscribe-link".into(),
            recipients: vec![NoticeRecipient {
                user_id: Uuid::new_v4().to_string(),
                email: "owner@example.test".into(),
            }],
            unsubscribed_at: now,
            added_by_name: Some("Alice".into()),
            added_at: Some(now),
            subscriber_list_url: "https://status.example.test/list".into(),
        })
        .await;

    if let Some((_pg_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
        let live_notifier = LiveSubscriberNotifier::from_env(
            Some(pool),
            &env,
            false,
            "localhost",
            "http://localhost",
        );
        // Exercises `deliver` with live mail_service & sms_dispatcher (fails gracefully without SMTP/SMS creds)
        live_notifier
            .deliver(SubscriberNotificationMessage {
                kind: SubscriberNotificationKind::Confirmation,
                project_id: project_id.clone(),
                status_page_id: page_id.clone(),
                subscriber_id: sub_id.clone(),
                page_title: "Acme".into(),
                channel: "sms".into(),
                destination: "+15551234567".into(),
                action_url: "https://status.example.test/confirm".into(),
                unsubscribe_url: String::new(),
                language: None,
                status_page_url: "https://status.example.test".into(),
                logo_url: None,
                is_public_status_page: true,
                smtp_config_id: None,
                call_sms_config_id: None,
                footer_text: None,
                template: None,
                is_added_by_team: false,
            })
            .await;
    }

    assert!(
        post_to_subscriber_webhook(&SsrfPolicy::default(), "ftp://example.com", &json!({}))
            .await
            .is_err()
    );
    assert!(
        post_to_subscriber_webhook(&SsrfPolicy::default(), "http://127.0.0.1/x", &json!({}))
            .await
            .is_err()
    );

    // 5. Exercise every subscribe() & manage_subscription() validation error branch on an
    //    in-memory status page (missing/multiple contacts, disabled channels, invalid formats).
    let mem = Arc::new(crate::state::InMemoryPlatformStore::new());
    let p_id = Uuid::new_v4().to_string();
    let sp_id = Uuid::new_v4().to_string();
    mem.seed_status_page(crate::state::StatusPageRecord {
        id: sp_id.clone(),
        project_id: p_id.clone(),
        name: "Validation Status".into(),
        is_public: true,
        ..crate::state::StatusPageRecord::default()
    });
    let base_mem_state = PlatformDomainState::in_memory();
    let v_state = Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(),
        Arc::clone(&mem) as Arc<dyn PlatformStore>,
        base_mem_state.data_source_executor.clone(),
        base_mem_state.oauth_provider.clone(),
        base_mem_state.health_probe.clone(),
    ));
    let anon = || RequestHeaders::anonymous(HeaderMap::new());
    // 5a. All 5 channels disabled while subscriber page is enabled -> exercises channel-disabled rejections
    mem.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: sp_id.clone(),
        project_id: p_id.clone(),
        page_title: "Validation Status".into(),
        show_subscriber_page_on_status_page: true,
        is_public_status_page: true,
        enable_email_subscribers: false,
        enable_sms_subscribers: false,
        enable_slack_subscribers: false,
        enable_microsoft_teams_subscribers: false,
        enable_webhook_subscribers: false,
        ..StatusPageSubscriberPolicy::default()
    });
    for disabled_body in [
        json!({}),
        json!({ "subscriberEmail": "a@example.com", "subscriberPhone": "+15551234567" }),
        json!({ "subscriberEmail": "ok@example.com" }),
        json!({ "subscriberPhone": "+15551234567" }),
        json!({ "slackIncomingWebhookUrl": "https://hooks.slack.com/services/T0/B0/XX" }),
        json!({ "microsoftTeamsIncomingWebhookUrl": "https://contoso.webhook.office.com/webhookb2/abc" }),
        json!({ "subscriberWebhook": "https://93.184.216.34/hook" }),
    ] {
        assert!(subscribe(
            State(Arc::clone(&v_state)),
            anon(),
            Path(sp_id.clone()),
            Json(disabled_body),
        )
        .await
        .is_err());
    }

    // 5b. All 5 channels enabled with allowed_subscriber_email_domains -> exercises format + domain rejections
    mem.seed_subscriber_policy(StatusPageSubscriberPolicy {
        status_page_id: sp_id.clone(),
        project_id: p_id.clone(),
        page_title: "Validation Status".into(),
        show_subscriber_page_on_status_page: true,
        is_public_status_page: true,
        enable_email_subscribers: true,
        enable_sms_subscribers: true,
        enable_slack_subscribers: true,
        enable_microsoft_teams_subscribers: true,
        enable_webhook_subscribers: true,
        allowed_subscriber_email_domains: vec!["acme.test".into()],
        ..StatusPageSubscriberPolicy::default()
    });
    for bad_body in [
        json!({ "subscriberEmail": "not-an-email" }),
        json!({ "subscriberEmail": "user@other.test" }),
        json!({ "subscriberPhone": "123" }),
        json!({ "slackIncomingWebhookUrl": "https://evil.example/hook" }),
        json!({ "microsoftTeamsIncomingWebhookUrl": "https://evil.example/hook" }),
        json!({ "subscriberWebhook": "http://127.0.0.1/ssrf" }),
    ] {
        assert!(subscribe(
            State(Arc::clone(&v_state)),
            anon(),
            Path(sp_id.clone()),
            Json(bad_body),
        )
        .await
        .is_err());
    }
    // Valid sign-ups across SMS, Slack, Teams, Webhook, and allowed-domain Email!
    for ok_sub in [
        json!({ "subscriberEmail": "dev@acme.test" }),
        json!({ "subscriberPhone": "+15551234567" }),
        json!({ "slackIncomingWebhookUrl": "https://hooks.slack.com/services/T0/B0/XX", "slackWorkspaceName": "Acme" }),
        json!({ "microsoftTeamsIncomingWebhookUrl": "https://contoso.webhook.office.com/webhookb2/abc", "microsoftTeamsWorkspaceName": "Contoso" }),
        json!({ "subscriberWebhook": "https://93.184.216.34/hook" }),
    ] {
        let resp = subscribe(
            State(Arc::clone(&v_state)),
            anon(),
            Path(sp_id.clone()),
            Json(ok_sub),
        )
        .await?;
        assert_eq!(resp.0["subscribed"], json!(true));
    }
    // manage_subscription error branches (no contact, invalid email) + non-email channel lookups
    assert!(manage_subscription(
        State(Arc::clone(&v_state)),
        anon(),
        Path(sp_id.clone()),
        Json(json!({})),
    )
    .await
    .is_err());
    assert!(manage_subscription(
        State(Arc::clone(&v_state)),
        anon(),
        Path(sp_id.clone()),
        Json(json!({ "subscriberEmail": "bad-email" })),
    )
    .await
    .is_err());
    for ok_manage in [
        json!({ "subscriberPhone": "+15551234567" }),
        json!({ "slackWorkspaceName": "Acme" }),
        json!({ "microsoftTeamsWorkspaceName": "Contoso" }),
        json!({ "subscriberWebhook": "https://93.184.216.34/hook" }),
    ] {
        let resp = manage_subscription(
            State(Arc::clone(&v_state)),
            anon(),
            Path(sp_id.clone()),
            Json(ok_manage),
        )
        .await?;
        assert!(resp.0.is_object());
    }
    Ok(())
}

#[derive(Debug)]
struct FailingMailTransport;

#[async_trait]
impl MailTransport for FailingMailTransport {
    fn provider_name(&self) -> &'static str {
        "FailingSMTP"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Err(EmailError::Transport("simulated smtp failure".into()))
    }
}

#[derive(Debug)]
struct FailingMailTransports;

#[async_trait]
impl MailTransports for FailingMailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(FailingMailTransport))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(FailingMailTransport)
    }
}

#[derive(Debug)]
struct FailingAtomicCache;

#[async_trait]
impl ou_cache::AtomicCacheBackend for FailingAtomicCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: Duration,
    ) -> Result<bool, ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("cache down".into()))
    }

    async fn take(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("cache down".into()))
    }

    async fn delete_if_value(
        &self,
        _key: &str,
        _expected: &str,
    ) -> Result<bool, ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("cache down".into()))
    }
}

#[tokio::test]
async fn subscriber_routes_cover_default_policy_limits_tokens_and_cache_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let mem = Arc::new(crate::state::InMemoryPlatformStore::new());
    let sp_id = Uuid::new_v4().to_string();
    let p_id = Uuid::new_v4().to_string();

    // 1. Default policy fallback (no seeded subscriber policy -> falls back to StatusPageRecord).
    let mut fallback_page = crate::state::StatusPageRecord {
        id: sp_id.clone(),
        project_id: p_id.clone(),
        name: "Fallback Page".into(),
        page_title: Some("   ".into()),
        is_public: true,
        is_archived: true,
        is_project_blocked: false,
        ..crate::state::StatusPageRecord::default()
    };
    mem.seed_status_page(fallback_page.clone());
    let base_state = PlatformDomainState::in_memory();
    let cfg = PlatformConfig {
        is_billing_enabled: true,
        ..PlatformConfig::default()
    };
    let mut raw_state = PlatformDomainState::with_components(
        cfg,
        mem.clone(),
        base_state.data_source_executor.clone(),
        base_state.oauth_provider.clone(),
        base_state.health_probe.clone(),
    );
    raw_state.workspace_lock_cache = Arc::new(FailingAtomicCache);
    let state = Arc::new(raw_state);
    let anon = || RequestHeaders::anonymous(HeaderMap::new());

    assert!(subscribe(
        State(Arc::clone(&state)),
        anon(),
        Path(sp_id.clone()),
        Json(json!({ "subscriberEmail": "a@example.test" })),
    )
    .await
    .is_err());
    fallback_page.is_archived = false;
    mem.seed_status_page(fallback_page);
    let manage_ok = manage_subscription(
        State(Arc::clone(&state)),
        anon(),
        Path(sp_id.clone()),
        Json(json!({ "subscriberEmail": "a@example.test" })),
    )
    .await?;
    assert!(manage_ok.0.is_object());

    // 2. Blocked project, archived page, unpaid subscription, free-plan limit, invalid resource IDs.
    let base_policy = StatusPageSubscriberPolicy {
        status_page_id: sp_id.clone(),
        project_id: p_id.clone(),
        page_title: "Policy Page".into(),
        show_subscriber_page_on_status_page: true,
        is_public_status_page: true,
        enable_email_subscribers: true,
        ..StatusPageSubscriberPolicy::default()
    };
    for pol in [
        StatusPageSubscriberPolicy {
            is_project_blocked: true,
            ..base_policy.clone()
        },
        StatusPageSubscriberPolicy {
            is_archived: true,
            ..base_policy.clone()
        },
        StatusPageSubscriberPolicy {
            is_subscription_unpaid: true,
            ..base_policy.clone()
        },
    ] {
        mem.seed_subscriber_policy(pol);
        assert!(subscribe(
            State(Arc::clone(&state)),
            anon(),
            Path(sp_id.clone()),
            Json(json!({ "subscriberEmail": "blocked@example.test" })),
        )
        .await
        .is_err());
    }
    // Free-plan subscriber limit (100 existing project subscribers in store).
    let other_sp = Uuid::new_v4().to_string();
    for i in 0..100 {
        mem.upsert_subscriber_full(StatusPageSubscriberFull::from_record(
            StatusPageSubscriberRecord {
                id: Uuid::new_v4().to_string(),
                status_page_id: other_sp.clone(),
                project_id: p_id.clone(),
                subscriber_email: Some(format!("s{i}@example.test")),
                unsubscribe_token: format!("{i:064x}"),
                is_confirmed: true,
                is_unsubscribed: false,
                subscribed_resource_ids: Vec::new(),
            },
        ))
        .await?;
    }
    mem.seed_subscriber_policy(StatusPageSubscriberPolicy {
        is_free_plan: true,
        ..base_policy.clone()
    });
    assert!(subscribe(
        State(Arc::clone(&state)),
        anon(),
        Path(sp_id.clone()),
        Json(json!({ "subscriberEmail": "overlimit@example.test" })),
    )
    .await
    .is_err());
    mem.seed_subscriber_policy(base_policy);

    // 3. Invalid tokens on update_subscription and unsubscribe_with_link + team-added flag + cache dedup fallback.
    assert!(update_subscription(
        State(Arc::clone(&state)),
        HeaderMap::new(),
        Path((
            sp_id.clone(),
            Uuid::new_v4().to_string(),
            "bad-token".to_string()
        )),
        Json(json!({})),
    )
    .await
    .is_err());
    let bad_unsub = unsubscribe_with_link(
        State(Arc::clone(&state)),
        Path((
            sp_id.clone(),
            Uuid::new_v4().to_string(),
            "bad-token".to_string(),
        )),
    )
    .await?;
    assert_eq!(bad_unsub.status(), axum::http::StatusCode::OK);

    let team_sub_id = Uuid::new_v4().to_string();
    let tok = "b".repeat(64);
    let mut team_sub = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: team_sub_id.clone(),
        status_page_id: sp_id.clone(),
        project_id: p_id.clone(),
        subscriber_email: Some("team-added@example.test".into()),
        unsubscribe_token: tok.clone(),
        is_confirmed: true,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    });
    team_sub.is_added_by_team = true;
    mem.upsert_subscriber_full(team_sub).await?;
    let details = get_unsubscribe_link_details(
        State(Arc::clone(&state)),
        Path((sp_id.clone(), team_sub_id.clone(), tok.clone())),
    )
    .await?;
    assert_eq!(details.status(), axum::http::StatusCode::OK);
    let details_bytes = axum::body::to_bytes(details.into_body(), 16_384).await?;
    let details_json: serde_json::Value = serde_json::from_slice(&details_bytes)?;
    assert_eq!(details_json["wasAddedByTeam"], json!(true));
    let unsub =
        unsubscribe_with_link(State(Arc::clone(&state)), Path((sp_id, team_sub_id, tok))).await?;
    assert_eq!(unsub.status(), axum::http::StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn subscriber_mod_and_notifier_cover_helper_webhook_and_mail_failure_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let sp_id = Uuid::new_v4().to_string();
    let p_id = Uuid::new_v4().to_string();
    let now = Utc::now();

    assert!(SubscriberMessageKind::ManageLink
        .client_refusal()
        .contains("Too many links"));
    assert_eq!(
        SubscriberRateLimitChannel::TextMessage.contact_name(),
        "this phone number"
    );
    assert!(SubscriberRateLimitContact::for_email("not-a-valid-mailbox").is_err());
    let permit = super::SubscriberRateLimitPermit {
        contact_key: Some(("k".into(), 60_000)),
    };
    permit.give_back(&FailingRateLimitStore).await;
    assert_eq!(
        default_email_subject(SubscriberNotificationKind::Subscribed),
        "You have been subscribed to {{statusPageName}}"
    );

    for title in [
        "\nsecond line",
        "https://status.example.test",
        "mailto:a@b.test",
        "Acme Status\nLine 2",
    ] {
        let msg = SubscriberNotificationMessage {
            kind: SubscriberNotificationKind::Subscribed,
            project_id: p_id.clone(),
            status_page_id: sp_id.clone(),
            subscriber_id: "sub-1".into(),
            page_title: title.into(),
            channel: "sms".into(),
            destination: "+15551234567".into(),
            action_url: "https://status.example.test/manage".into(),
            unsubscribe_url: "https://status.example.test/unsub".into(),
            language: None,
            status_page_url: "https://status.example.test".into(),
            logo_url: None,
            is_public_status_page: true,
            smtp_config_id: None,
            call_sms_config_id: None,
            footer_text: None,
            template: None,
            is_added_by_team: false,
        };
        assert!(!subscriber_sms_text(&msg).is_empty());
        assert!(subscriber_chat_message(&msg).is_some());
    }

    // post_to_subscriber_webhook error paths.
    let strict = SsrfPolicy::default();
    assert!(post_to_subscriber_webhook(&strict, "not a url", &json!({}))
        .await
        .is_err());
    assert!(
        post_to_subscriber_webhook(&strict, "ftp://example.com/hook", &json!({}))
            .await
            .is_err()
    );
    assert!(
        post_to_subscriber_webhook(&strict, "http://127.0.0.1/hook", &json!({}))
            .await
            .is_err()
    );
    assert!(
        post_to_subscriber_webhook(&strict, "https://no-such-r2-t3.invalid/hook", &json!({}))
            .await
            .is_err()
    );

    let mut env_map = std::collections::BTreeMap::new();
    env_map.insert("INTERNAL_SMTP_EMAIL".into(), "noreply@example.test".into());
    env_map.insert("INTERNAL_SMTP_HOST".into(), "smtp.example.test".into());
    env_map.insert("INTERNAL_SMTP_PORT".into(), "587".into());
    let email_store = Arc::new(CapturingStore::default());
    let mail = Arc::new(MailService::new(
        email_store,
        Arc::new(FailingMailTransports),
        ou_notifications::email_settings::read_server_email_environment(&env_map),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ));
    let notifier = LiveSubscriberNotifier::with_mail_service(mail);

    for (channel, kind) in [
        ("slack", SubscriberNotificationKind::Confirmation),
        ("microsoft-teams", SubscriberNotificationKind::Confirmation),
        ("webhook", SubscriberNotificationKind::Confirmation),
        ("slack", SubscriberNotificationKind::Subscribed),
        ("microsoft-teams", SubscriberNotificationKind::Subscribed),
        ("webhook", SubscriberNotificationKind::Subscribed),
        ("email", SubscriberNotificationKind::Subscribed),
    ] {
        notifier
            .deliver(SubscriberNotificationMessage {
                kind,
                project_id: p_id.clone(),
                status_page_id: sp_id.clone(),
                subscriber_id: "sub-w".into(),
                page_title: "Acme".into(),
                channel: channel.into(),
                destination: if channel == "email" {
                    "user@example.test".into()
                } else {
                    "http://127.0.0.1:1/blocked".into()
                },
                action_url: "https://status.example.test/manage".into(),
                unsubscribe_url: "https://status.example.test/unsub".into(),
                language: None,
                status_page_url: "https://status.example.test".into(),
                logo_url: None,
                is_public_status_page: true,
                smtp_config_id: None,
                call_sms_config_id: None,
                footer_text: None,
                template: None,
                is_added_by_team: false,
            })
            .await;
    }

    notifier
        .send_team_notice(TeamUnsubscribeNotice {
            project_id: p_id,
            status_page_id: sp_id,
            subscriber_id: "sub-w".into(),
            status_page_name: "Acme".into(),
            channel: "Email".into(),
            contact: "user@example.test".into(),
            source: "unsubscribe-link".into(),
            recipients: vec![NoticeRecipient {
                user_id: Uuid::new_v4().to_string(),
                email: "owner@example.test".into(),
            }],
            unsubscribed_at: now,
            added_by_name: None,
            added_at: None,
            subscriber_list_url: "https://oneuptime.com/subs".into(),
        })
        .await;

    Ok(())
}
