//! What a provider's report on a message or a call that went out on the installation's own
//! account is checked with (#16834), through the app's routes against a real PostgreSQL: the
//! secret the settings of that channel give for the provider's webhooks. Not the key or the
//! password the messages are sent with, which open no webhook of any provider, and not the
//! secret of the other channel.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_store::GLOBAL_CONFIG_ID;
use ou_notifications::router::NotificationRouterState;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::provider_webhooks::{telnyx_public_key, PostTo, Webhook, PUBLIC_BASE};
use crate::router_support::{router, BoxError};
use crate::telephony_support::{page_status, seed_page};

type TestResult = Result<(), BoxError>;

/// What the installation's SMS, and its calls, are reported on with.
const SMS_SECRET: &str = "the-secret-of-sms-reports";
const CALL_SECRET: &str = "the-secret-of-call-reports";
/// What it sends them with.
const API_SECRET: &str = "the-secret-messages-are-sent-with";
/// The token in the address of every report.
const TOKEN: &str = "token-of-the-message";

/// A provider a channel sends through, with its settings and its secrets.
type Provider<'a> = (&'a str, Value, Value);

struct Installation {
    pool: PgPool,
    app: Router,
    project: Uuid,
}

impl Installation {
    async fn new() -> Result<Option<(ou_testkit::TestPgDatabase, Self)>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Reports', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(project.to_string())
        .execute(&pool)
        .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, None);
        Ok(Some((
            database,
            Self {
                app: router(state),
                pool,
                project,
            },
        )))
    }

    /// Has the server send its SMS through `sms` and place its calls through `calls`.
    async fn sends_through(&self, sms: Provider<'_>, calls: Provider<'_>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" (
                   "_id", "smsProvider", "smsProviderConfig", "smsProviderSecrets",
                   "callProvider", "callProviderConfig", "callProviderSecrets",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, $6, $7, NOW(), NOW(), 1)
               ON CONFLICT ("_id") DO UPDATE SET
                   "smsProvider" = EXCLUDED."smsProvider",
                   "smsProviderConfig" = EXCLUDED."smsProviderConfig",
                   "smsProviderSecrets" = EXCLUDED."smsProviderSecrets",
                   "callProvider" = EXCLUDED."callProvider",
                   "callProviderConfig" = EXCLUDED."callProviderConfig",
                   "callProviderSecrets" = EXCLUDED."callProviderSecrets""#,
        )
        .bind(Uuid::try_parse(GLOBAL_CONFIG_ID)?)
        .bind(sms.0)
        .bind(sms.1)
        .bind(sms.2.to_string())
        .bind(calls.0)
        .bind(calls.1)
        .bind(calls.2.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// An SMS that went out, which its provider knows as `sms-<its id>`.
    async fn sms(&self) -> Result<Uuid, BoxError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SmsLog" ("_id", "projectId", "toNumber", "status", "statusCallbackToken", "providerMessageId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, '+14155550100', 'Sent', $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(TOKEN)
        .bind(format!("sms-{id}"))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A call that was placed.
    async fn call(&self) -> Result<Uuid, BoxError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CallLog" ("_id", "projectId", "toNumber", "callData", "status", "statusCallbackToken", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, '+14155550100', '{}', 'Calling', $3, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(TOKEN)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn status_of_sms(&self, id: Uuid) -> Result<String, BoxError> {
        let query = r#"SELECT "status" FROM "SmsLog" WHERE "_id" = $1"#;
        Ok(sqlx::query_scalar(query)
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn status_of_call(&self, id: Uuid) -> Result<String, BoxError> {
        let query = r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#;
        Ok(sqlx::query_scalar(query)
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }

    async fn status_answered(&self, report: &Webhook) -> Result<StatusCode, BoxError> {
        Ok(report.post_to(&self.app).await?.status)
    }
}

/// `provider`, whose webhooks are signed with `webhook_secret` and whose messages were sent with
/// [`API_SECRET`], wherever each keeps those. It has no number to send from any more: that
/// opens no webhook.
fn provider<'a>(name: &'a str, webhook_secret: &str) -> Result<Provider<'a>, BoxError> {
    let (settings, secrets) = match name {
        "Telnyx" => (
            json!({ "publicKey": telnyx_public_key(webhook_secret)? }),
            json!({ "apiKey": API_SECRET }),
        ),
        "Vonage" => (
            json!({ "apiKey": API_SECRET, "applicationId": API_SECRET }),
            json!({ "apiSecret": API_SECRET, "privateKey": API_SECRET, "signatureSecret": webhook_secret }),
        ),
        "Plivo" => (
            json!({ "authId": API_SECRET }),
            json!({ "authToken": webhook_secret }),
        ),
        "SipVoiceGateway" => (
            json!({ "gatewayUrl": "http://sip-voice-gateway:3500" }),
            json!({ "sharedSecret": webhook_secret, "sipPassword": API_SECRET }),
        ),
        "AwsEndUserMessaging" => (
            json!({ "region": "us-east-1" }),
            json!({ "accessKeyId": "AKIAINSTALLATION", "secretAccessKey": API_SECRET, "webhookVerifyToken": webhook_secret }),
        ),
        _ => (
            json!({ "endpoint": "https://acs.example.com" }),
            json!({ "accessKey": API_SECRET, "webhookSecret": webhook_secret }),
        ),
    };
    Ok((name, settings, secrets))
}

/// `provider`'s report, signed with `secret`, that the SMS `id` arrived.
fn sms_delivered(provider: &str, secret: &str, id: Uuid) -> Result<Webhook, String> {
    let name = provider.to_ascii_lowercase();
    let path = format!("/sms/{name}-status-callback/{id}/{TOKEN}");
    match provider {
        "Telnyx" => {
            let body = json!({ "data": { "payload": { "to": [{ "status": "delivered" }] } } });
            Webhook::with_json(provider, secret, &path, &body)
        }
        "Plivo" => Webhook::by(provider, secret, &path, &[("Status", "delivered")]),
        _ => Webhook::by(provider, secret, &path, &[("status", "delivered")]),
    }
}

/// `provider`'s report, signed with `secret`, that the call `id` was picked up and ended.
fn call_completed(provider: &str, secret: &str, id: Uuid) -> Result<Webhook, String> {
    let name = match provider {
        "SipVoiceGateway" => "sip".to_owned(),
        _ => provider.to_ascii_lowercase(),
    };
    let path = format!("/call/{name}-status-callback/{id}/{TOKEN}");
    let field = match provider {
        "Telnyx" | "Plivo" => "CallStatus",
        _ => "status",
    };
    Webhook::by(provider, secret, &path, &[(field, "completed")])
}

#[tokio::test]
async fn a_report_is_checked_with_its_channel_s_webhook_secret_alone() -> TestResult {
    let Some((_database, installation)) = Installation::new().await? else {
        return Ok(());
    };
    for name in ["Telnyx", "Vonage", "Plivo", "SipVoiceGateway"] {
        let sms_provider = match name {
            // It places calls alone.
            "SipVoiceGateway" => "Vonage",
            other => other,
        };
        installation
            .sends_through(
                provider(sms_provider, SMS_SECRET)?,
                provider(name, CALL_SECRET)?,
            )
            .await?;
        let (sms, call) = (installation.sms().await?, installation.call().await?);

        let mut refused = vec![
            sms_delivered(sms_provider, API_SECRET, sms)?,
            sms_delivered(sms_provider, CALL_SECRET, sms)?,
            call_completed(name, API_SECRET, call)?,
            call_completed(name, SMS_SECRET, call)?,
        ];
        // Without a signature, and with one of another body.
        for mut report in [
            sms_delivered(sms_provider, SMS_SECRET, sms)?,
            call_completed(name, CALL_SECRET, call)?,
        ] {
            let signed = std::mem::take(&mut report.signed);
            let body = report.body.replace("delivered", "failed");
            let body = body.replace("completed", "failed");
            assert_ne!(body, report.body, "{name}");
            refused.push(report);
            let last = refused.last().ok_or("no report")?;
            refused.push(Webhook {
                path: last.path.clone(),
                content_type: last.content_type,
                signed,
                body,
            });
        }
        for report in &refused {
            assert_eq!(
                installation.status_answered(report).await?,
                StatusCode::FORBIDDEN,
                "{name}: {} {:?} {}",
                report.path,
                report.signed,
                report.body
            );
        }
        assert_eq!(installation.status_of_sms(sms).await?, "Sent", "{name}");
        assert_eq!(
            installation.status_of_call(call).await?,
            "Calling",
            "{name}"
        );

        for report in [
            sms_delivered(sms_provider, SMS_SECRET, sms)?,
            call_completed(name, CALL_SECRET, call)?,
        ] {
            let answered = installation.status_answered(&report).await?;
            assert_eq!(answered, StatusCode::OK, "{name}: {}", report.path);
        }
        assert_eq!(
            installation.status_of_sms(sms).await?,
            "Delivered",
            "{name}"
        );
        assert_eq!(
            installation.status_of_call(call).await?,
            "Success",
            "{name}"
        );
    }
    Ok(())
}

/// `name`'s settings without what its webhooks are signed with, which it may do without.
fn unsigned(name: &str) -> Result<Provider<'_>, BoxError> {
    let (name, mut settings, mut secrets) = provider(name, "")?;
    settings["publicKey"] = json!(" ");
    secrets["signatureSecret"] = json!(" ");
    Ok((name, settings, secrets))
}

/// The signature secret of a Vonage account and the public key of a Telnyx one are optional:
/// without them, the token of the message in the address is what a report is known by
/// (`verifyAgainstAnySecret`, `TelnyxDeliveryCallback.ts`).
#[tokio::test]
async fn an_account_without_a_webhook_secret_is_known_by_the_address_alone() -> TestResult {
    let Some((_database, installation)) = Installation::new().await? else {
        return Ok(());
    };
    for name in ["Vonage", "Telnyx"] {
        installation
            .sends_through(unsigned(name)?, unsigned(name)?)
            .await?;
        let (sms, call) = (installation.sms().await?, installation.call().await?);
        let reports = [
            sms_delivered(name, SMS_SECRET, sms)?,
            call_completed(name, CALL_SECRET, call)?,
        ];
        for mut report in reports {
            report.signed.clear();
            let elsewhere = Webhook {
                path: report.path.replace(TOKEN, "another-token"),
                content_type: report.content_type,
                signed: Vec::new(),
                body: report.body.clone(),
            };
            let answered = installation.status_answered(&elsewhere).await?;
            assert_eq!(answered, StatusCode::FORBIDDEN, "{}", elsewhere.path);
            let answered = installation.status_answered(&report).await?;
            assert_eq!(answered, StatusCode::OK, "{}", report.path);
        }
        assert_eq!(
            installation.status_of_sms(sms).await?,
            "Delivered",
            "{name}"
        );
        assert_eq!(
            installation.status_of_call(call).await?,
            "Success",
            "{name}"
        );
    }
    Ok(())
}

/// The SMS of a page did not arrive: the timeline of the person on call says so, and their policy
/// goes on (#17199).
#[tokio::test]
async fn a_page_telnyx_could_not_deliver_is_a_failed_page() -> TestResult {
    let Some((_database, installation)) = Installation::new().await? else {
        return Ok(());
    };
    installation
        .sends_through(unsigned("Telnyx")?, unsigned("Telnyx")?)
        .await?;
    let (project, page) = (Uuid::new_v4(), Uuid::new_v4());
    seed_page(&installation.pool, project, Uuid::new_v4(), page).await?;
    let sms = installation.sms().await?;
    sqlx::query(
        r#"UPDATE "SmsLog" SET "projectId" = $2, "userOnCallLogTimelineId" = $3 WHERE "_id" = $1"#,
    )
    .bind(sms)
    .bind(project)
    .bind(page)
    .execute(&installation.pool)
    .await?;

    let lost = json!({ "data": { "payload": { "to": [{ "status": "delivery_failed" }] } } });
    let path = format!("/sms/telnyx-status-callback/{sms}/{TOKEN}");
    let mut report = Webhook::with_json("Telnyx", SMS_SECRET, &path, &lost)?;
    report.signed.clear();
    let answered = installation.status_answered(&report).await?;
    assert_eq!(answered, StatusCode::OK);
    assert_eq!(installation.status_of_sms(sms).await?, "Undelivered");
    let page = page_status(&installation.pool, page).await?;
    assert_eq!(page.as_deref(), Some("Error"));
    Ok(())
}

/// AWS and Azure report on one address with a token of the account in it: the one set for that,
/// not the keys the messages are sent with, one of which AWS writes in every request.
#[tokio::test]
async fn the_keys_messages_are_sent_with_are_no_webhook_token() -> TestResult {
    let Some((_database, installation)) = Installation::new().await? else {
        return Ok(());
    };
    for (name, address) in [
        ("AwsEndUserMessaging", "/sms/aws-status-callback"),
        ("AzureCommunicationServices", "/sms/azure-acs-events"),
    ] {
        installation
            .sends_through(provider(name, SMS_SECRET)?, provider(name, CALL_SECRET)?)
            .await?;
        let sms = installation.sms().await?;
        let arrived = if name == "AwsEndUserMessaging" {
            let event = json!({ "eventType": "TEXT_DELIVERED", "originationMessageId": format!("sms-{sms}") });
            json!({ "Type": "Notification", "Message": event.to_string() })
        } else {
            json!([{
                "eventType": "Microsoft.Communication.SMSDeliveryReportReceived",
                "data": { "messageId": format!("sms-{sms}"), "deliveryStatus": "Delivered" },
            }])
        };
        let report = |token: &str| {
            let path = format!("{address}/{token}");
            Webhook::with_json(name, "", &path, &arrived)
        };
        for token in ["AKIAINSTALLATION", API_SECRET, CALL_SECRET, "another-token"] {
            let answered = installation.status_answered(&report(token)?).await?;
            assert_eq!(answered, StatusCode::FORBIDDEN, "{name}: {token}");
        }
        assert_eq!(installation.status_of_sms(sms).await?, "Sent", "{name}");
        let answered = installation.status_answered(&report(SMS_SECRET)?).await?;
        assert_eq!(answered, StatusCode::OK, "{name}");
        assert_eq!(
            installation.status_of_sms(sms).await?,
            "Delivered",
            "{name}"
        );
    }
    Ok(())
}

/// Settings that cannot be read are not settings without a secret: the report is neither taken
/// nor refused, and its provider sends it again.
#[tokio::test]
async fn a_report_waits_for_the_secrets_it_is_checked_with() -> TestResult {
    let Some((_database, installation)) = Installation::new().await? else {
        return Ok(());
    };
    let vonage = || provider("Vonage", SMS_SECRET);
    installation.sends_through(vonage()?, vonage()?).await?;
    let sms = installation.sms().await?;
    let mut unsigned = sms_delivered("Vonage", SMS_SECRET, sms)?;
    unsigned.signed.clear();
    let signed = sms_delivered("Vonage", SMS_SECRET, sms)?;
    let token = Webhook::with_json("Aws", "", "/sms/aws-status-callback/a-token", &json!({}))?;

    for (table, hide, show) in [
        (
            "GlobalConfig",
            r#"ALTER TABLE "GlobalConfig" RENAME TO "Hidden""#,
            r#"ALTER TABLE "Hidden" RENAME TO "GlobalConfig""#,
        ),
        (
            "ProjectCallSMSConfig",
            r#"ALTER TABLE "ProjectCallSMSConfig" RENAME TO "Hidden""#,
            r#"ALTER TABLE "Hidden" RENAME TO "ProjectCallSMSConfig""#,
        ),
    ] {
        sqlx::query(hide).execute(&installation.pool).await?;
        for report in [&unsigned, &signed, &token] {
            let answered = installation.status_answered(report).await?;
            assert_eq!(answered, StatusCode::INTERNAL_SERVER_ERROR, "{table}");
        }
        sqlx::query(show).execute(&installation.pool).await?;
    }
    assert_eq!(installation.status_of_sms(sms).await?, "Sent");
    let answered = installation.status_answered(&unsigned).await?;
    assert_eq!(answered, StatusCode::FORBIDDEN);
    let answered = installation.status_answered(&signed).await?;
    assert_eq!(answered, StatusCode::OK);
    assert_eq!(installation.status_of_sms(sms).await?, "Delivered");
    Ok(())
}
