//! #15502: a status page subscriber's own messages - the confirmation link, the welcome, the
//! link to manage the subscription - are written in its language, else its page's Default
//! Language, the manage link in the language the visitor reads the page in first; and with the
//! page's own templates where Node used them (`StatusPageSubscriberService`,
//! `StatusPageAPI.sendManageSubscriptionLinks`, `SubscriberLanguage` at `9d77202ce4e`).
use crate::common;
use crate::common::{send, send_json, TestResult};
use axum::http::{Method, StatusCode};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
use ou_domain_platform::status_page_subscribers::NewSubscriberMessages;
use ou_model_hooks::StatusPageSubscriberMessages;
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

/// A page whose Default Language is French, taking every channel, and what its subscribers
/// are sent.
struct FrenchPage {
    router: axum::Router,
    store: Arc<InMemoryPlatformStore>,
    notifier: Arc<RecordingSubscriberNotifier>,
    page_id: String,
}

impl FrenchPage {
    fn new(policy: impl FnOnce(&str, &str) -> StatusPageSubscriberPolicy) -> Self {
        let notifier = Arc::new(RecordingSubscriberNotifier::default());
        let (platform, store) = common::platform_parts();
        let state = Arc::new(
            platform.with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>),
        );
        let router = common::router(state);
        let project_id = Uuid::new_v4().to_string();
        let page_id = Uuid::new_v4().to_string();
        store.seed_status_page(StatusPageRecord {
            id: page_id.clone(),
            project_id: project_id.clone(),
            name: "Acme".to_string(),
            is_public: true,
            default_language: Some("fr".to_string()),
            ..StatusPageRecord::default()
        });
        store.seed_subscriber_policy(policy(&page_id, &project_id));
        Self {
            router,
            store,
            notifier,
            page_id,
        }
    }

    fn policy(page_id: &str, project_id: &str) -> StatusPageSubscriberPolicy {
        StatusPageSubscriberPolicy {
            status_page_id: page_id.to_string(),
            project_id: project_id.to_string(),
            page_title: "Acme".to_string(),
            domains: vec![common::verified_domain("status.acme.test", None)],
            enable_email_subscribers: true,
            enable_sms_subscribers: true,
            enable_slack_subscribers: true,
            enable_microsoft_teams_subscribers: true,
            enable_webhook_subscribers: true,
            default_language: Some("fr".to_string()),
            ..StatusPageSubscriberPolicy::default()
        }
    }

    /// Signs `body` up, read in the language `accept_language` names; the new subscriber's ID.
    async fn sign_up(
        &self,
        accept_language: Option<&str>,
        body: serde_json::Value,
    ) -> TestResult<String> {
        let headers: Vec<(&str, &str)> = accept_language
            .map(|language| vec![("accept-language", language)])
            .unwrap_or_default();
        let response = send_json(
            &self.router,
            Method::POST,
            &format!("/api/status-page/subscribe/{}", self.page_id),
            &headers,
            &body,
        )
        .await?;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text()?);
        Ok(response.json()?["subscriberId"]
            .as_str()
            .ok_or("subscriberId")?
            .to_string())
    }

    async fn manage_link(
        &self,
        accept_language: Option<&str>,
        body: serde_json::Value,
    ) -> TestResult<SubscriberNotificationMessage> {
        let before = self.notifier.messages().len();
        let headers: Vec<(&str, &str)> = accept_language
            .map(|language| vec![("accept-language", language)])
            .unwrap_or_default();
        let response = send_json(
            &self.router,
            Method::POST,
            &format!("/api/status-page/manage-subscription/{}", self.page_id),
            &headers,
            &body,
        )
        .await?;
        assert_eq!(response.status, StatusCode::OK, "{}", response.text()?);
        let messages = self.notifier.messages();
        assert_eq!(messages.len(), before + 1, "{messages:?}");
        Ok(messages.last().cloned().ok_or("no manage link")?)
    }

    fn last_message(&self) -> TestResult<SubscriberNotificationMessage> {
        Ok(self
            .notifier
            .messages()
            .last()
            .cloned()
            .ok_or("nothing was sent")?)
    }

    async fn stored_language(&self, subscriber_id: &str) -> TestResult<Option<String>> {
        Ok(self
            .store
            .get_subscriber_full(subscriber_id)
            .await?
            .ok_or("no subscriber")?
            .language)
    }
}

/// A sign-up in German on a page whose default is French: the subscriber keeps German, and its
/// confirmation and welcome are written in it; one in French, the page's default, keeps none and
/// follows the page, as does one whose request names no language. The manage link answers in
/// the language the page is read in, else the subscriber's own, else the page's; the manage
/// page's change stores the language it is read in, none for the page's default.
#[tokio::test]
async fn a_sign_up_in_german_on_a_french_page_is_written_to_in_german() -> TestResult {
    let page = FrenchPage::new(FrenchPage::policy);

    let lena = page
        .sign_up(
            Some("de-DE,de;q=0.9,en;q=0.8"),
            json!({ "subscriberEmail": "lena@acme.test" }),
        )
        .await?;
    assert_eq!(page.stored_language(&lena).await?.as_deref(), Some("de"));
    let confirmation = page.last_message()?;
    assert_eq!(confirmation.kind, SubscriberNotificationKind::Confirmation);
    assert_eq!(confirmation.language.as_deref(), Some("de"));

    let jean = page
        .sign_up(
            Some("fr-FR"),
            json!({ "subscriberEmail": "jean@acme.test" }),
        )
        .await?;
    assert_eq!(page.stored_language(&jean).await?, None);
    assert_eq!(page.last_message()?.language.as_deref(), Some("fr"));

    let quiet = page
        .sign_up(None, json!({ "subscriberPhone": "+33612345678" }))
        .await?;
    assert_eq!(page.stored_language(&quiet).await?, None);
    let text = page.last_message()?;
    assert_eq!(text.channel, "sms");
    assert_eq!(text.language.as_deref(), Some("fr"));

    // An API client's own language, when its request names none OneUptime writes in.
    let api = page
        .sign_up(
            Some("pl"),
            json!({ "subscriberEmail": "api@acme.test", "language": "ja" }),
        )
        .await?;
    assert_eq!(page.stored_language(&api).await?.as_deref(), Some("ja"));
    assert_eq!(page.last_message()?.language.as_deref(), Some("ja"));

    // Lena confirms: the welcome in German.
    let code = page
        .store
        .get_subscriber_full(&lena)
        .await?
        .ok_or("lena")?
        .subscription_confirmation_token
        .ok_or("code")?;
    let confirmed = send(
        &page.router,
        Method::GET,
        &format!("/api/status-page/confirm-subscription/{lena}?verification-token={code}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(confirmed.status, StatusCode::OK);
    let welcome = page.last_message()?;
    assert_eq!(welcome.kind, SubscriberNotificationKind::Subscribed);
    assert_eq!(welcome.language.as_deref(), Some("de"));

    // The manage link: the request's language first, else the subscriber's own, else the page's.
    let in_spanish = page
        .manage_link(Some("es"), json!({ "subscriberEmail": "lena@acme.test" }))
        .await?;
    assert_eq!(in_spanish.language.as_deref(), Some("es"));
    let in_german = page
        .manage_link(None, json!({ "subscriberEmail": "lena@acme.test" }))
        .await?;
    assert_eq!(in_german.language.as_deref(), Some("de"));
    let in_french = page
        .manage_link(None, json!({ "subscriberEmail": "jean@acme.test" }))
        .await?;
    assert_eq!(in_french.language.as_deref(), Some("fr"));

    // The manage page's change, read in Italian, then in French.
    let token = page
        .store
        .get_subscriber_full(&lena)
        .await?
        .ok_or("lena")?
        .record
        .unsubscribe_token;
    for (accept_language, stored) in [("it-IT", Some("it")), ("fr", None)] {
        let changed = send_json(
            &page.router,
            Method::PUT,
            &format!(
                "/api/status-page/update-subscription/{}/{lena}/{token}",
                page.page_id
            ),
            &[("accept-language", accept_language)],
            &json!({ "data": { "isSubscribedToAllResources": true } }),
        )
        .await?;
        assert_eq!(changed.status, StatusCode::OK, "{}", changed.text()?);
        assert_eq!(page.stored_language(&lena).await?.as_deref(), stored);
    }
    Ok(())
}

fn template(body: &str, subject: Option<&str>) -> SubscriberMessageTemplate {
    SubscriberMessageTemplate {
        email_subject: subject.map(str::to_string),
        template_body: body.to_string(),
    }
}

/// The page's own templates go where Node used them: an email's with the page's own SMTP
/// config (the confirmation, the welcome, the manage link), and for the manage link a text's
/// with its own Call & SMS config, Slack's and Microsoft Teams'; never a welcome text's.
#[tokio::test]
async fn a_page_s_own_templates_are_used_where_node_used_them() -> TestResult {
    let page = FrenchPage::new(|page_id, project_id| StatusPageSubscriberPolicy {
        smtp_config_id: Some(Uuid::new_v4().to_string()),
        call_sms_config_id: Some(Uuid::new_v4().to_string()),
        ..FrenchPage::policy(page_id, project_id)
    });
    let confirm_email = template(
        "<p>{{confirmationUrl}}</p>",
        Some("Bitte: {{statusPageName}}"),
    );
    let manage_sms = template("Manage {{statusPageName}}: {{manageSubscriptionUrl}}", None);
    let manage_slack = template("*{{statusPageName}}*: {{manageSubscriptionUrl}}", None);
    let welcome_sms = template("Welcome {{statusPageName}}", None);
    for (event_type, method, body) in [
        (
            "Subscriber Subscription Confirmation",
            "Email",
            &confirm_email,
        ),
        ("Subscriber Manage Subscription", "SMS", &manage_sms),
        ("Subscriber Manage Subscription", "Slack", &manage_slack),
        ("Subscriber Subscribed", "SMS", &welcome_sms),
        ("Subscriber Subscription Confirmation", "SMS", &welcome_sms),
    ] {
        page.store.seed_subscriber_message_template(
            &page.page_id,
            event_type,
            method,
            body.clone(),
        );
    }

    page.sign_up(None, json!({ "subscriberEmail": "lena@acme.test" }))
        .await?;
    assert_eq!(page.last_message()?.template, Some(confirm_email));

    page.sign_up(None, json!({ "subscriberPhone": "+33612345678" }))
        .await?;
    let confirm_text = page.last_message()?;
    assert_eq!(confirm_text.kind, SubscriberNotificationKind::Confirmation);
    assert_eq!(confirm_text.template, None);

    page.sign_up(
        None,
        json!({
            "slackIncomingWebhookUrl": "https://hooks.slack.com/services/T000/B000/XXXX",
            "slackWorkspaceName": "Acme Engineering",
        }),
    )
    .await?;
    let slack_welcome = page.last_message()?;
    assert_eq!(slack_welcome.kind, SubscriberNotificationKind::Subscribed);
    assert_eq!(slack_welcome.template, None);

    let text = page
        .manage_link(None, json!({ "subscriberPhone": "+33612345678" }))
        .await?;
    assert_eq!(text.template, Some(manage_sms));
    let slack = page
        .manage_link(None, json!({ "slackWorkspaceName": "Acme Engineering" }))
        .await?;
    assert_eq!(slack.template, Some(manage_slack));
    // No template of the manage link's email: the default.
    let email = page
        .manage_link(None, json!({ "subscriberEmail": "lena@acme.test" }))
        .await?;
    assert_eq!(email.template, None);
    Ok(())
}

/// A page without its own SMTP config, or its own Call & SMS config, sends OneUptime's default
/// email and text whatever templates it has (Node: "Use custom template only when custom SMTP
/// is configured").
#[tokio::test]
async fn a_page_s_email_and_text_templates_need_its_own_configs() -> TestResult {
    let page = FrenchPage::new(FrenchPage::policy);
    for (event_type, method) in [
        ("Subscriber Subscription Confirmation", "Email"),
        ("Subscriber Manage Subscription", "SMS"),
    ] {
        page.store.seed_subscriber_message_template(
            &page.page_id,
            event_type,
            method,
            template("{{statusPageName}}", None),
        );
    }
    page.sign_up(None, json!({ "subscriberEmail": "lena@acme.test" }))
        .await?;
    assert_eq!(page.last_message()?.template, None);
    page.sign_up(None, json!({ "subscriberPhone": "+33612345678" }))
        .await?;
    let text = page
        .manage_link(None, json!({ "subscriberPhone": "+33612345678" }))
        .await?;
    assert_eq!(text.template, None);
    Ok(())
}

/// On PostgreSQL: the page's Default Language is read with its subscriber policy, and its own
/// template of a message is the newest its own project linked it to, with a body; another
/// project's link, a deleted template and an empty one are none.
#[tokio::test]
async fn a_page_s_default_language_and_own_templates_are_read_from_postgres() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let config = PlatformConfig::default();
    let store = PgPlatformStore::new(pool.clone(), &config);
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    let page = Uuid::new_v4();
    for (id, name) in [(project, "Acme"), (other_project, "Other")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, NOW(), NOW())"#,
        )
        .bind(id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "defaultLanguage",
               "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Acme Status', $3, 'de', 1, NOW(), NOW())"#,
    )
    .bind(page)
    .bind(project)
    .bind(format!("acme-{page}"))
    .execute(&pool)
    .await?;
    let policy = store
        .get_status_page_subscriber_policy(&page.to_string())
        .await?
        .ok_or("no policy")?;
    assert_eq!(policy.default_language.as_deref(), Some("de"));

    // (project of the template and the link, method, body, deleted, age in minutes)
    let rows = [
        (project, "SMS", "Older {{statusPageName}}", false, 30),
        (project, "SMS", "Newer {{statusPageName}}", false, 10),
        (project, "SMS", "Deleted {{statusPageName}}", true, 1),
        (other_project, "Slack", "Another project's", false, 1),
        (project, "Microsoft Teams", "   ", false, 1),
    ];
    for (owner, method, body, deleted, age) in rows {
        let template_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriberNotificationTemplate"
                   ("_id", "version", "projectId", "templateName", "eventType",
                    "notificationMethod", "templateBody", "emailSubject", "createdAt", "updatedAt",
                    "deletedAt")
               VALUES ($1, 1, $2, $3, 'Subscriber Manage Subscription', $4, $5, NULL,
                       NOW() - make_interval(mins => $6), NOW(),
                       CASE WHEN $7 THEN NOW() ELSE NULL END)"#,
        )
        .bind(template_id)
        .bind(owner)
        .bind(format!("{method} {age}"))
        .bind(method)
        .bind(body)
        .bind(age)
        .bind(deleted)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriberNotificationTemplateStatusPage"
                   ("_id", "version", "projectId", "statusPageId",
                    "statusPageSubscriberNotificationTemplateId", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(owner)
        .bind(page)
        .bind(template_id)
        .execute(&pool)
        .await?;
    }
    let read = |method: &'static str| {
        let store = &store;
        let page = page.to_string();
        async move {
            store
                .get_subscriber_message_template(&page, "Subscriber Manage Subscription", method)
                .await
        }
    };
    assert_eq!(
        read("SMS").await?,
        Some(template("Newer {{statusPageName}}", None))
    );
    assert_eq!(read("Slack").await?, None);
    assert_eq!(read("Microsoft Teams").await?, None);
    assert_eq!(read("Email").await?, None);
    Ok(())
}

/// A subscriber on `page_id` of `project_id`, at `contact` (`email:`, `sms:` or `webhook:` and
/// its address), as the model API creates one.
fn created_subscriber(
    page_id: &str,
    project_id: &str,
    contact: &str,
    is_confirmed: bool,
) -> StatusPageSubscriberFull {
    let (kind, address) = contact.split_once(':').unwrap_or(("email", contact));
    let mut sub = StatusPageSubscriberFull::from_record(StatusPageSubscriberRecord {
        id: Uuid::new_v4().to_string(),
        status_page_id: page_id.to_string(),
        project_id: project_id.to_string(),
        subscriber_email: (kind == "email").then(|| address.to_string()),
        unsubscribe_token: "a".repeat(64),
        is_confirmed,
        is_unsubscribed: false,
        subscribed_resource_ids: Vec::new(),
    });
    sub.subscriber_phone = (kind == "sms").then(|| address.to_string());
    sub.subscriber_webhook = (kind == "webhook").then(|| address.to_string());
    sub.subscription_confirmation_token = Some("b".repeat(64));
    sub.is_added_by_team = true;
    sub
}

/// #15673: a subscriber the team creates through the API is sent what Node's `onCreateSuccess`
/// sent every new subscriber: its confirmation while it is not confirmed, else its welcome when
/// it was created to be sent one - in its language, else the page's; a webhook the team added
/// held to the rule for the team's own URLs. A page that is archived sends nothing.
#[tokio::test]
async fn a_subscriber_the_team_adds_is_sent_its_confirmation_or_welcome() -> TestResult {
    let notifier = Arc::new(RecordingSubscriberNotifier::default());
    let (platform, store) = common::platform_parts();
    let state = Arc::new(
        platform.with_subscriber_notifier(Arc::clone(&notifier) as Arc<dyn SubscriberNotifier>),
    );
    let project_id = Uuid::new_v4().to_string();
    let page_id = Uuid::new_v4().to_string();
    store.seed_subscriber_policy(FrenchPage::policy(&page_id, &project_id));
    let messages = NewSubscriberMessages::new(Arc::clone(&state));
    let sent_for = |sub: StatusPageSubscriberFull| {
        let store = Arc::clone(&store);
        let messages = &messages;
        let notifier = Arc::clone(&notifier);
        async move {
            let before = notifier.messages().len();
            let id = sub.record.id.clone();
            store.seed_subscriber_full(sub);
            messages.subscriber_created(&id).await;
            notifier.messages().get(before).cloned()
        }
    };

    // The team's own, confirmed: welcomed, in the page's language.
    let welcomed = sent_for(created_subscriber(
        &page_id,
        &project_id,
        "email:ops@acme.test",
        true,
    ))
    .await
    .ok_or("no welcome")?;
    assert_eq!(welcomed.kind, SubscriberNotificationKind::Subscribed);
    assert_eq!(welcomed.channel, "email");
    assert_eq!(welcomed.language.as_deref(), Some("fr"));
    assert!(welcomed.action_url.contains("/update-subscription/"));
    assert!(welcomed.is_added_by_team);

    // Not confirmed: the link that confirms it.
    let confirming = sent_for(created_subscriber(
        &page_id,
        &project_id,
        "email:new@acme.test",
        false,
    ))
    .await
    .ok_or("no confirmation")?;
    assert_eq!(confirming.kind, SubscriberNotificationKind::Confirmation);
    assert!(
        confirming
            .action_url
            .ends_with(&format!("verification-token={}", "b".repeat(64))),
        "{}",
        confirming.action_url
    );

    // Its own language; a text.
    let mut texted = created_subscriber(&page_id, &project_id, "sms:+33612345678", true);
    texted.language = Some("de".to_string());
    let text = sent_for(texted).await.ok_or("no text")?;
    assert_eq!(
        (text.channel.as_str(), text.language.as_deref()),
        ("sms", Some("de"))
    );

    // A webhook the team added.
    let posted = sent_for(created_subscriber(
        &page_id,
        &project_id,
        "webhook:https://hooks.acme.test/status",
        true,
    ))
    .await
    .ok_or("no post")?;
    assert_eq!(posted.channel, "webhook");
    assert!(posted.is_added_by_team);

    // Created not to be welcomed: nothing.
    let mut quiet = created_subscriber(&page_id, &project_id, "email:quiet@acme.test", true);
    quiet.send_you_have_subscribed_message = false;
    assert_eq!(sent_for(quiet).await, None);

    // An archived page sends nothing.
    store.seed_subscriber_policy(StatusPageSubscriberPolicy {
        is_archived: true,
        ..FrenchPage::policy(&page_id, &project_id)
    });
    assert_eq!(
        sent_for(created_subscriber(
            &page_id,
            &project_id,
            "email:late@acme.test",
            true,
        ))
        .await,
        None
    );
    Ok(())
}
