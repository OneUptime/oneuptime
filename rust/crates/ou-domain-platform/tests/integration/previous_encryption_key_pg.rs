//! What was encrypted with the key before this one (`ENCRYPTION_SECRET_PREVIOUS`) is read while a
//! server's key is being changed: the address of a calendar link, the link a form's follower is
//! emailed, and a data product's badge.

use crate::common::{member_headers, send, send_json, user_headers, TestResult};
use crate::hooked_platform::HookedPlatform;
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    FormFollowUpRecord, InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider,
    PlatformConfig, PlatformDomainState,
};
use ou_domain_platform::status_pages_forms::{
    notify_form_followers_of_state_change, FormFollowUpStateChangeInput,
};
use ou_domain_platform::testing::ensure_project;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::owed_emails::send_queued_emails;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const OLD_KEY: &str = "the key a server had until today";
const NEW_KEY: &str = "the key a server has from today";

pub(crate) fn config(key: &str, previous: Option<&str>) -> PlatformConfig {
    PlatformConfig {
        is_billing_enabled: false,
        encryption_secret: key.to_string(),
        previous_encryption_secret: previous.map(str::to_string),
        host: "oneuptime.acme.test".to_string(),
        http_protocol: "https".to_string(),
        ..PlatformConfig::default()
    }
}

#[tokio::test]
async fn a_calendar_link_is_shown() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let [project, user, schedule] = std::array::from_fn(|_| Uuid::new_v4());
    ensure_project(&pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Ann', 'ann@acme.test', 'ann', NOW(), NOW())"#,
    )
    .bind(user)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (
               "_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Primary', 'primary', NOW(), NOW())"#,
    )
    .bind(schedule)
    .bind(project)
    .execute(&pool)
    .await?;
    let (project, user) = (project.to_string(), user.to_string());
    let owner = user_headers(&user, &project);

    let before = HookedPlatform::with_config(&pool, config(OLD_KEY, None))?;
    let during = HookedPlatform::with_config(&pool, config(NEW_KEY, Some(OLD_KEY)))?;
    let after = HookedPlatform::with_config(&pool, config(NEW_KEY, None))?;
    let schedule_link = format!("/api/on-call-calendar/schedule-feed/{schedule}");
    for (link, make) in [
        ("/api/on-call-calendar/feed", "rotate"),
        (schedule_link.as_str(), "publish"),
        ("/api/on-call-calendar/project-feed", "publish"),
        (
            "/api/scheduled-maintenance-calendar/project-feed",
            "publish",
        ),
    ] {
        let uri = format!("{link}/{make}");
        let made = send_json(&before.router, Method::POST, &uri, &owner, &json!({})).await?;
        assert_eq!(made.status, StatusCode::OK, "{uri}: {}", made.text()?);
        let address = made.json()?["urls"]["https"].clone();
        assert!(address.is_string(), "{uri}: {}", made.text()?);

        let uri = format!("{link}/current");
        let shown = send(&during.router, Method::GET, &uri, &owner, None).await?;
        assert_eq!(shown.status, StatusCode::OK, "{uri}: {}", shown.text()?);
        let status = shown.json()?;
        assert_eq!(status["urls"]["https"], address, "{uri}");
        assert_eq!(status["needsRegeneration"], false, "{uri}");

        // Once the key before is gone, the link has to be made anew.
        let shown = send(&after.router, Method::GET, &uri, &owner, None).await?;
        let status = shown.json()?;
        assert_eq!(status["exists"], true, "{uri}");
        assert_eq!(status["urls"], Value::Null, "{uri}");
        assert_eq!(status["needsRegeneration"], true, "{uri}");
    }

    pool.close().await;
    Ok(())
}

/// Every email sent through it, kept.
#[derive(Debug, Clone, Default)]
pub(crate) struct Mailbox(pub(crate) Arc<Mutex<Vec<EmailMessage>>>);

#[async_trait]
impl MailTransport for Mailbox {
    fn provider_name(&self) -> &'static str {
        "Mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Mailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}

/// A platform over `pool` whose emails go to `mailbox`.
pub(crate) fn mailing(
    pool: &PgPool,
    config: PlatformConfig,
    mailbox: &Mailbox,
) -> PlatformDomainState {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            ..PgServiceConfig::default()
        },
    );
    let mail = MailService::new(
        Arc::new(PgEmailStore::new(Arc::new(service))),
        Arc::new(mailbox.clone()),
        ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(ServerEmailSettings {
                email_server_type: Some("Sendgrid".to_string()),
                sendgrid_api_key: Some("SG.test".to_string()),
                sendgrid_from_email: Some("support@acme.test".to_string()),
                sendgrid_from_name: Some("Acme".to_string()),
                ..ServerEmailSettings::default()
            }),
            ..ServerEmailEnvironmentReading::default()
        },
        EmailRenderSettings::default(),
        "https://oneuptime.acme.test/admin".to_string(),
    );
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let mut state = PlatformDomainState::with_components(
        config,
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    );
    state.mail_service = Some(Arc::new(mail));
    state
}

/// An incident that a form's request opened and `email` follows, and the news that it is resolved.
pub(crate) async fn a_followed_incident(
    pool: &PgPool,
    state: &PlatformDomainState,
    email: &str,
) -> TestResult<FormFollowUpStateChangeInput> {
    let [project, form, incident, investigating, resolved, severity] =
        std::array::from_fn(|_| Uuid::new_v4());
    ensure_project(pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "order", "isResolvedState",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $3, 'Investigating', 'investigating', '#f59e0b', 1, FALSE, NOW(), NOW()),
                    ($2, 1, $3, 'Resolved', 'resolved', '#10b981', 2, TRUE, NOW(), NOW())"#,
    )
    .bind(investigating)
    .bind(resolved)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(severity)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "currentIncidentStateId",
               "incidentSeverityId", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Checkout is down', 'checkout', $3, $4, NOW(), NOW())"#,
    )
    .bind(incident)
    .bind(project)
    .bind(resolved)
    .bind(severity)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Form" (
               "_id", "version", "projectId", "name", "shareKey", "isEnabled", "enableFollowUps",
               "targetType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Support', $3, TRUE, TRUE, 'Incident', NOW(), NOW())"#,
    )
    .bind(form)
    .bind(project)
    .bind(Uuid::new_v4())
    .execute(pool)
    .await?;

    let follower = Uuid::new_v4().to_string();
    state
        .store
        .create_follow_up(FormFollowUpRecord {
            record_id: incident.to_string(),
            record_type: "Incident".to_string(),
            form_id: form.to_string(),
            project_id: project.to_string(),
            submitter_email: email.to_string(),
            answers: json!([]),
            replies: Vec::new(),
            followers: BTreeMap::from([(follower, email.to_string())]),
        })
        .await?;
    Ok(FormFollowUpStateChangeInput {
        project_id: project.to_string(),
        record_type: "Incident".to_string(),
        record_id: incident.to_string(),
        state_id: resolved.to_string(),
    })
}

#[tokio::test]
async fn a_forms_follower_is_emailed_their_own_link() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mailbox = Mailbox::default();
    let before = mailing(&pool, config(OLD_KEY, None), &mailbox);
    let told = a_followed_incident(&pool, &before, "ann@acme.test").await?;
    let stored: String =
        sqlx::query_scalar(r#"SELECT "accessToken" FROM "FormSubmissionFollower""#)
            .fetch_one(&pool)
            .await?;
    let token = ou_crypto::read_stored_value(&stored, OLD_KEY, None).ok_or("a token")?;
    assert_ne!(token, stored);

    let during = mailing(&pool, config(NEW_KEY, Some(OLD_KEY)), &mailbox);
    assert_eq!(
        notify_form_followers_of_state_change(&during, told.clone()).await?,
        1
    );
    let mail = during.mail_service.clone().ok_or("a mail service")?;
    assert_eq!(send_queued_emails(&pool, &mail).await?, 1);
    let sent = std::mem::take(&mut *mailbox.0.lock());
    let [email] = sent.as_slice() else {
        return Err(format!("one email, not {}", sent.len()).into());
    };
    assert_eq!(email.to, "ann@acme.test");
    assert!(email.html.contains(&token), "{}", email.html);

    // With neither key there is no link to send, and what is stored is never sent as one.
    let after = mailing(&pool, config(NEW_KEY, None), &mailbox);
    assert_eq!(
        notify_form_followers_of_state_change(&after, told).await?,
        0
    );
    let mail = after.mail_service.clone().ok_or("a mail service")?;
    assert_eq!(send_queued_emails(&pool, &mail).await?, 0);
    assert!(mailbox.0.lock().is_empty());

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a_data_products_badge_is_shown() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let during = HookedPlatform::with_config(&pool, config(NEW_KEY, Some(OLD_KEY)))?;
    let after = HookedPlatform::with_config(&pool, config(NEW_KEY, None))?;
    let badge = async |platform: &HookedPlatform, product: Uuid, token: &str| {
        let token =
            percent_encoding::utf8_percent_encode(token, percent_encoding::NON_ALPHANUMERIC);
        let uri = format!("/api/data-observability/data-products/{product}/badge?token={token}");
        send(&platform.router, Method::GET, &uri, &[], None)
            .await
            .map(|answer| answer.status)
    };

    let mut products = Vec::new();
    for key in [OLD_KEY, NEW_KEY] {
        let product = Uuid::new_v4();
        let stored = ou_crypto::encrypt("the badge's token", key);
        sqlx::query(
            r#"INSERT INTO "DataProduct" (
                   "_id", "version", "projectId", "name", "badgeToken", "status"
               ) VALUES ($1, 1, $2, $3, $4, 'Late')"#,
        )
        .bind(product)
        .bind(project)
        .bind(format!("Revenue {product}"))
        .bind(&stored)
        .execute(&pool)
        .await?;
        assert_eq!(
            badge(&during, product, "the badge's token").await?,
            StatusCode::OK
        );
        for wrong in ["", "another token", &stored] {
            assert_eq!(badge(&during, product, wrong).await?, StatusCode::NOT_FOUND);
        }
        products.push(product);
    }
    let [old, new] = products.as_slice() else {
        return Err("two products".into());
    };
    assert_eq!(
        badge(&after, *old, "the badge's token").await?,
        StatusCode::NOT_FOUND
    );

    // A new token is kept encrypted with the key of today.
    let (project, user) = (project.to_string(), Uuid::new_v4().to_string());
    let admin = member_headers(&user, &project, "ProjectAdmin");
    let reset = send_json(
        &after.router,
        Method::POST,
        &format!("/api/data-observability/data-products/{new}/badge/reset"),
        &admin,
        &json!({}),
    )
    .await?;
    assert_eq!(reset.status, StatusCode::OK, "{}", reset.text()?);
    let token = reset.json()?["badgeToken"]
        .as_str()
        .ok_or("a token")?
        .to_string();
    let stored: String =
        sqlx::query_scalar(r#"SELECT "badgeToken" FROM "DataProduct" WHERE "_id" = $1"#)
            .bind(new)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        ou_crypto::read_stored_value(&stored, NEW_KEY, None).as_deref(),
        Some(token.as_str())
    );
    assert!(!stored.contains(&token));
    assert_eq!(badge(&after, *new, &token).await?, StatusCode::OK);
    assert_eq!(
        badge(&after, *new, "the badge's token").await?,
        StatusCode::NOT_FOUND
    );

    pool.close().await;
    Ok(())
}
