use super::{
    describe_subscriber_contact, language_to_store, page_template_email, reader_language_of,
    status_page_language, subscriber_chat_message, subscriber_language, subscriber_sms_text,
    subscriber_webhook_payload, team_unsubscribe_notice_email, LiveSubscriberNotifier,
};
use crate::state::SubscriberMessageTemplate;
use crate::state::{
    NoticeRecipient, SubscriberNotificationKind, SubscriberNotificationMessage, SubscriberNotifier,
    TeamUnsubscribeNotice,
};
use crate::state::{StatusPageSubscriberFull, StatusPageSubscriberRecord};
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderValue};
use ou_cache::{CacheBackend, ValkeyCacheBackend};
use ou_db_pg::{DbError, PgRow};
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryLedger, LedgerRead, HOUR_MS};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::NotificationRecords;
use parking_lot::Mutex;
use serde_json::{json, Map};
use std::sync::Arc;
use std::time::Duration;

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

fn phone_message(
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
