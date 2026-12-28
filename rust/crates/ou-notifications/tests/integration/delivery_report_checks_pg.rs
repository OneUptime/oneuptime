//! What a provider's report on a message or a call that went out on the installation's own
//! account is checked with (#16834), through the app's routes against a real PostgreSQL: the
//! secret the settings of that channel give for the provider's webhooks. Not the key or the
//! password the messages are sent with, which open no webhook of any provider, and not the
//! secret of the other channel. Twilio alone signs with the token its messages are sent with.

use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email_store::GLOBAL_CONFIG_ID;
use ou_notifications::provider_webhooks::twilio_callbacks_counted;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_notifications::twilio_requests::{PgTwilioAccounts, TwilioCallbackChecks};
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
    /// Where OneUptime Health finds how many of Twilio's reports were refused.
    cache: Arc<LocalCacheBackend>,
}

impl Installation {
    async fn new() -> Result<Option<(ou_testkit::TestPgDatabase, Self)>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let project = a_project(&pool).await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let cache = Arc::new(LocalCacheBackend::new(256));
        let accounts = Arc::new(PgTwilioAccounts::new(pool.clone(), EnvSource::new()));
        let checks = TwilioCallbackChecks::new(accounts, cache.clone(), cache.clone());
        let state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_callback_checks: Some(Arc::new(checks)),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, None);
        Ok(Some((
            database,
            Self {
                app: router(state),
                pool,
                project,
                cache,
            },
        )))
    }

    /// An account of `project`, whose token is `token`, in the words that settings are stored in:
    /// its provider, what it is used for, the number it sends from and those it sends SMS from.
    async fn account_of(
        &self,
        project: Uuid,
        sid: &str,
        [provider, used_for, number, sms_numbers]: [&str; 4],
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug",
                   "providerType", "usedFor", "twilioAccountSID", "twilioAuthToken",
                   "twilioPrimaryPhoneNumber", "twilioSmsPhoneNumbers", "version")
               VALUES (gen_random_uuid(), $1, $2, gen_random_uuid()::text, $3, $4, $2, 'token',
                   $5, $6, 1)"#,
        )
        .bind(project)
        .bind(sid)
        .bind(provider)
        .bind(used_for)
        .bind(number)
        .bind(sms_numbers)
        .execute(&self.pool)
        .await?;
        Ok(())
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

async fn a_project(pool: &PgPool) -> Result<Uuid, BoxError> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Reports', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(project.to_string())
    .execute(pool)
    .await?;
    Ok(project)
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

/// Twilio signs a report with the token of the account that the message went out on. That is any
/// of the project's that has what it needs to send, whatever the project sends through by now, or
/// the server's.
#[tokio::test]
async fn a_report_of_twilio_is_taken_from_each_account_that_can_send() -> TestResult {
    let Some((_database, installation)) = Installation::new().await? else {
        return Ok(());
    };
    let server = json!({
        "twilioAccountSID": "AC0", "twilioAuthToken": "token",
        "twilioPrimaryPhoneNumber": "+15550000000",
    });
    save_server_telephony(&installation.pool, &server).await?;
    let another = a_project(&installation.pool).await?;
    let everything = ["Twilio", "Calls and SMS", "+15550009999", ""];
    installation.account_of(another, "AC9", everything).await?;
    let project = installation.project;
    for (sid, account, is_taken) in [
        ("AC1", ["Twilio", "Calls and SMS", "+15550001111", ""], true),
        ("AC2", ["Twilio", "SMS only", "", "+15550002222"], true),
        // The API stores the shorter names too.
        ("AC3", ["Twilio", "SMS", "", "+15550003333"], true),
        ("AC4", ["Twilio", "Calls", "+15550004444", ""], true),
        ("AC5", ["Twilio", "SMS only", "", ""], false),
        ("AC6", ["Twilio", "Calls only", "", "+15550006666"], false),
        ("", everything, false),
        (
            "AC8",
            ["Telnyx", "Calls and SMS", "+15550008888", ""],
            false,
        ),
    ] {
        installation.account_of(project, sid, account).await?;
        assert_eq!(
            says_it_arrived(&installation, sid).await?,
            is_taken,
            "{sid}"
        );
    }
    assert!(says_it_arrived(&installation, "AC0").await?);
    assert!(!says_it_arrived(&installation, "AC9").await?);
    Ok(())
}

/// Whether an SMS of the project is delivered, when the account `sid` says so.
async fn says_it_arrived(installation: &Installation, sid: &str) -> Result<bool, BoxError> {
    let sms = installation.sms().await?;
    let path = format!("/sms/status-callback/{sms}/{TOKEN}");
    let says = [("AccountSid", sid), ("MessageStatus", "delivered")];
    let report = Webhook::by("Twilio", "token", &path, &says)?;
    let answered = installation.status_answered(&report).await?;
    let (is_taken, status) = match answered {
        StatusCode::OK => (true, "Delivered"),
        StatusCode::FORBIDDEN => (false, "Sent"),
        other => return Err(format!("{sid}: {other}").into()),
    };
    assert_eq!(installation.status_of_sms(sms).await?, status, "{sid}");
    Ok(is_taken)
}

/// A report that no account signed which sends for the project changes nothing, and OneUptime
/// Health counts it by its kind. Neither one to an address with the token of no message is counted,
/// nor one that cannot be checked: that is an error of the server, and Twilio sends it again.
#[tokio::test]
async fn a_report_that_twilio_did_not_sign_changes_nothing_and_is_counted() -> TestResult {
    let Some((_database, installation)) = Installation::new().await? else {
        return Ok(());
    };
    let everything = ["Twilio", "Calls and SMS", "+15550001111", ""];
    let another = a_project(&installation.pool).await?;
    for (project, sid) in [(installation.project, "AC1"), (another, "AC2")] {
        installation.account_of(project, sid, everything).await?;
    }
    let sms = [("Sent", "Delivered"), ("MessageStatus", "delivered")];
    let call = [("Calling", "Success"), ("CallStatus", "completed")];
    let voicemail = [("Calling", "Voicemail"), ("AnsweredBy", "machine_start")];
    for (kind, route, [(before, after), says]) in [
        ("smsStatus", "sms/status-callback", sms),
        ("callStatus", "call/status-callback", call),
        ("callAnsweringMachine", "call/amd-callback", voicemail),
    ] {
        let is_sms = route.starts_with("sms");
        let id = if is_sms {
            installation.sms().await?
        } else {
            installation.call().await?
        };
        let status = async || {
            if is_sms {
                installation.status_of_sms(id).await
            } else {
                installation.status_of_call(id).await
            }
        };
        let report = |sid: &str, auth_token: &str, token: &str| {
            let path = format!("/{route}/{id}/{token}");
            Webhook::by("Twilio", auth_token, &path, &[("AccountSid", sid), says])
        };
        let mut unsigned = report("AC1", "token", TOKEN)?;
        unsigned.signed.clear();
        for refused in [
            unsigned,
            report("AC1", "another-token", TOKEN)?,
            report("AC2", "token", TOKEN)?,
            report("AC1", "token", "another-message")?,
        ] {
            let answered = installation.status_answered(&refused).await?;
            assert_eq!(
                answered,
                StatusCode::FORBIDDEN,
                "{} {}",
                refused.path,
                refused.body
            );
        }
        let genuine = report("AC1", "token", TOKEN)?;
        for (statement, answer) in [
            (
                r#"ALTER TABLE "ProjectCallSMSConfig" RENAME TO "Hidden""#,
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                r#"ALTER TABLE "Hidden" RENAME TO "ProjectCallSMSConfig""#,
                StatusCode::OK,
            ),
        ] {
            assert_eq!(status().await?, before, "{kind}");
            let counted = twilio_callbacks_counted(&*installation.cache, kind, Utc::now()).await?;
            assert_eq!(
                (counted.refused, counted.is_one_taken),
                (3, false),
                "{kind}"
            );
            sqlx::query(statement).execute(&installation.pool).await?;
            let answered = installation.status_answered(&genuine).await?;
            assert_eq!(answered, answer, "{kind}");
        }
        assert_eq!(status().await?, after, "{kind}");
        let counted = twilio_callbacks_counted(&*installation.cache, kind, Utc::now()).await?;
        assert_eq!((counted.refused, counted.is_one_taken), (3, true), "{kind}");
    }
    Ok(())
}
