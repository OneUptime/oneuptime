//! What is posted to `/sms/send` and `/call/make-call`, and the test SMS and the test call of the
//! Admin Dashboard, go out through what the server's settings say, or through nothing, and why
//! (#17416, #17458). A gateway is asked to report, and its reports are taken, where that is
//! switched on.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use ou_config::EnvSource;
use ou_crypto::hmac_sha256_hex;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::stores::PgNotificationDataStore;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::saved_telephony::save_server_telephony;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::router_support::{
    post_json, post_json_with_headers, router, send, BoxError, TestAuthFixture, TestResult,
};
use crate::support::{Answer, Captured, FakeServer};
use crate::telephony_support::{dispatcher_asking, save_account, PUBLIC_URL};

const TO: &str = "+15552223333";
const GATEWAY_SECRET: &str = "the secret of the gateway";

/// An installation with one project, whose Twilio and gateways are one stand-in.
struct Installation {
    _database: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    auth: TestAuthFixture,
    stand_in: FakeServer,
}

/// What the stand-in was asked: by which account and from which number, or as a gateway.
fn as_asked(request: &Captured) -> String {
    match request.path.split('/').collect::<Vec<_>>().as_slice() {
        ["", "2010-04-01", "Accounts", account, _] => {
            format!("{account} from {}", request.form_field("From"))
        }
        _ => format!("the gateway at {}", request.path),
    }
}

impl Installation {
    async fn start() -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let auth = TestAuthFixture::build()?;
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "enableSmsNotifications", "enableCallNotifications", "version")
               VALUES ($1::uuid, 'Acme', 'acme', TRUE, TRUE, 1)"#,
        )
        .bind(&auth.project_id)
        .execute(&pool)
        .await?;
        let taken = Answer::json(200, &json!({ "sid": "message-1", "id": "message-1" }));
        Ok(Some(Self {
            _database: database,
            pool,
            service,
            auth,
            stand_in: FakeServer::start(vec![taken]).await?,
        }))
    }

    /// The app of a server with this environment.
    fn app(&self, environment: &[(&str, &str)]) -> Result<Router, BoxError> {
        let environment = EnvSource::from_pairs(environment.iter().copied());
        let store = PgNotificationDataStore::new(self.pool.clone(), Arc::clone(&self.service));
        let mut state = NotificationRouterState {
            twilio_public_base_url: PUBLIC_URL.to_owned(),
            twilio_api_base_url_override: Some(self.stand_in.base.clone()),
            alternative_dispatcher: Arc::new(dispatcher_asking(&self.stand_in.base)?),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(self.auth.resolver.clone())
        .with_pg_stores(self.pool.clone(), Arc::clone(&self.service), None);
        state.data_store = Some(Arc::new(store.with_env(environment)));
        Ok(router(state))
    }

    /// What a message for the project posted to the internal route goes out through, or why
    /// nothing takes it, which its log says too.
    async fn posted(&self, app: &Router, is_call: bool) -> Result<String, BoxError> {
        let (path, body, logs) = if is_call {
            let call = json!({ "to": TO, "data": [{ "type": "Say", "sayMessage": "Disk full" }] });
            ("/call/make-call", json!({ "callRequest": call }), "CallLog")
        } else {
            ("/sms/send", json!({ "message": "Disk full" }), "SmsLog")
        };
        let mut body = body;
        body["to"] = json!(TO);
        body["projectId"] = json!(self.auth.project_id);
        let before = self.stand_in.hits();
        let reply = post_json(app, path, &body).await?;
        if reply.status == StatusCode::OK {
            return Ok(as_asked(&self.stand_in.request(before)?));
        }
        assert_eq!(self.stand_in.hits(), before, "nothing was sent");
        let why = reply.error()?;
        let newest = format!(
            r#"SELECT "status", "statusMessage" FROM "{logs}" ORDER BY "createdAt" DESC LIMIT 1"#
        );
        let logged: (String, String) = sqlx::query_as(sqlx::AssertSqlSafe(newest.as_str()))
            .fetch_one(&self.pool)
            .await?;
        assert_eq!(logged, ("Error".to_owned(), why.clone()));
        Ok(why)
    }

    /// The same for the test an admin sends, which says what is missing in the words of the
    /// Admin Dashboard.
    async fn tested(&self, app: &Router, is_call: bool) -> Result<String, BoxError> {
        let path = if is_call {
            "/server-test/call"
        } else {
            "/server-test/sms"
        };
        let headers = self.auth.master_admin_headers();
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let before = self.stand_in.hits();
        let reply = post_json_with_headers(app, path, &headers, &json!({ "toPhone": TO })).await?;
        let reply = reply.json()?;
        if reply["result"] == "accepted" {
            return Ok(as_asked(&self.stand_in.request(before)?));
        }
        assert_eq!(self.stand_in.hits(), before, "nothing was sent");
        assert_eq!(reply["result"], "not-set-up", "{reply}");
        Ok(reply["message"].as_str().unwrap_or_default().to_owned())
    }
}

#[tokio::test]
async fn a_message_is_sent_through_what_the_server_has_for_it_or_says_what_is_missing() -> TestResult
{
    let Some(installation) = Installation::start().await? else {
        return Ok(());
    };
    let account = "AC1 from +15550001111";
    let no_account = |what: &str| {
        format!("No Twilio account is set up to {what}. The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner, a Project Admin or someone with Create Call and SMS can add this project's own in Project Settings > Notifications > Notification Channels.")
    };
    let (no_sms, no_calls) = (no_account("send SMS"), no_account("make phone calls"));
    let twilio = |more: Value| {
        let mut saved = json!({
            "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
            "twilioPrimaryPhoneNumber": "+15550001111",
        });
        if let (Some(saved), Value::Object(more)) = (saved.as_object_mut(), more) {
            saved.extend(more);
        }
        saved
    };
    let sms_only = json!({
        "twilioAccountSID": "AC1", "twilioAuthToken": "token-1",
        "twilioUsedFor": "SMS only", "twilioSmsPhoneNumbers": "+447700900123; +15550002222",
    });
    let old_gateway = json!({
        "callAndSmsGatewayUrl": "https://gateway.example.com/old",
        "callAndSmsGatewaySecret": GATEWAY_SECRET,
    });
    type Environment = &'static [(&'static str, &'static str)];
    // For SMS and for calls: what is posted, and what an admin's test says.
    let cases: Vec<(&str, Value, Environment, [[&str; 2]; 2])> = vec![
        (
            "nothing",
            json!({}),
            &[],
            [
                [
                    &no_sms,
                    "No Twilio account or SMS gateway is set up under Settings > Call and SMS.",
                ],
                [
                    &no_calls,
                    "No Twilio account or call gateway is set up under Settings > Call and SMS.",
                ],
            ],
        ),
        (
            "an account for SMS only, which has no primary number",
            sms_only,
            &[],
            [
                ["AC1 from +15550002222"; 2],
                [
                    &no_calls,
                    "This Twilio config is used for SMS only, so it makes no calls.",
                ],
            ],
        ),
        (
            "an account of the environment for calls only",
            json!({}),
            &[
                ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
                ("GLOBAL_TWILIO_AUTH_TOKEN", "token-2"),
                ("GLOBAL_TWILIO_USED_FOR", "calls-only"),
                ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550003333"),
            ],
            [
                [
                    &no_sms,
                    "This Twilio config is used for calls only, so it sends no SMS.",
                ],
                ["AC2 from +15550003333"; 2],
            ],
        ),
        (
            "an account of the environment that lacks its token, and a saved one",
            twilio(json!({})),
            &[
                ("GLOBAL_TWILIO_ACCOUNT_SID", "AC2"),
                ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15550003333"),
            ],
            [["The Twilio account set by environment variables cannot send: GLOBAL_TWILIO_AUTH_TOKEN is not set: Twilio refuses the account without its auth token."; 2]; 2],
        ),
        (
            "Twilio, and the gateway that was used before",
            twilio(old_gateway),
            &[],
            [[account; 2]; 2],
        ),
        (
            "a gateway of the environment for calls alone",
            twilio(json!({})),
            &[
                ("GLOBAL_CALL_PROVIDER", "gateway"),
                (
                    "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
                    r#"{"url":"https://gateway.example.com/calls"}"#,
                ),
            ],
            [[account; 2], ["the gateway at /calls"; 2]],
        ),
        (
            "Twilio in the environment, and a gateway saved for both",
            twilio(json!({
                "smsProvider": "Gateway", "callProvider": "Gateway",
                "smsProviderConfig": { "Gateway": { "url": "https://gateway.example.com/hook" } },
            })),
            &[("GLOBAL_SMS_PROVIDER", "twilio")],
            [[account; 2], ["the gateway at /hook"; 2]],
        ),
        (
            "nobody OneUptime knows, and a key that is missing",
            twilio(json!({})),
            &[
                ("GLOBAL_SMS_PROVIDER", "telnix"),
                ("GLOBAL_CALL_PROVIDER", "Plivo"),
                (
                    "GLOBAL_CALL_PROVIDER_CONFIG_JSON",
                    r#"{"authId":"MA1","fromNumber":"+15550009999"}"#,
                ),
            ],
            [
                [r#"GLOBAL_SMS_PROVIDER is set to an unknown provider "telnix"."#; 2],
                ["GLOBAL_CALL_PROVIDER (Plivo): Plivo: Auth Token is required."; 2],
            ],
        ),
    ];
    for (name, saved, environment, expected) in cases {
        save_server_telephony(&installation.pool, &saved).await?;
        let app = installation.app(environment)?;
        for (is_call, [posted, tested]) in [false, true].into_iter().zip(expected) {
            let went = installation.posted(&app, is_call).await?;
            assert_eq!(went, posted, "{name}, a call: {is_call}");
            let went = installation.tested(&app, is_call).await?;
            assert_eq!(went, tested, "{name}, a test call: {is_call}");
        }
    }
    Ok(())
}

/// What the log of the only message says: its ID and its status.
async fn only_log(pool: &PgPool, logs: &str) -> Result<(String, String), sqlx::Error> {
    let only = format!(r#"SELECT "_id"::text, "status" FROM "{logs}""#);
    sqlx::query_as(sqlx::AssertSqlSafe(only.as_str()))
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_gateway_reports_on_a_message_where_that_is_switched_on() -> TestResult {
    for is_projects in [false, true] {
        for reports in [false, true] {
            let Some(installation) = Installation::start().await? else {
                return Ok(());
            };
            let settings = json!({
                "url": "https://gateway.example.com/hook", "enableStatusCallback": reports,
            });
            let secrets = json!({ "secret": GATEWAY_SECRET });
            let own = if is_projects {
                let project = &installation.auth.project_id;
                let service = &installation.service;
                Some(save_account(service, project, "Gateway", settings, &secrets).await?)
            } else {
                let saved = json!({
                    "smsProvider": "Gateway", "smsProviderConfig": { "Gateway": settings },
                    "callProvider": "Gateway", "smsProviderSecrets": { "Gateway": secrets },
                });
                save_server_telephony(&installation.pool, &saved).await?;
                None
            };
            let app = installation.app(&[])?;
            for (path, logs, channel, taken, done) in [
                (
                    "/sms/send",
                    "SmsLog",
                    "sms",
                    "Sent",
                    ("delivered", "Delivered"),
                ),
                (
                    "/call/make-call",
                    "CallLog",
                    "call",
                    "Success",
                    ("busy", "Busy"),
                ),
            ] {
                let which = format!("{channel}, a project's: {is_projects}, reports: {reports}");
                let body = json!({
                    "to": TO, "message": "Disk full",
                    "steps": [{ "type": "say", "message": "Disk full" }],
                    "projectId": installation.auth.project_id, "projectCallSmsConfigId": own,
                });
                let before = installation.stand_in.hits();
                let reply = post_json(&app, path, &body).await?;
                assert_eq!(reply.status, StatusCode::OK, "{which}: {}", reply.text());
                let told = installation.stand_in.request(before)?.json()?;
                let (log, status) = only_log(&installation.pool, logs).await?;
                let Some(address) = told["statusCallbackUrl"].as_str() else {
                    assert!(!reports, "{which}: {told}");
                    // Nobody will say more of it.
                    assert_eq!(status, taken, "{which}");
                    continue;
                };
                assert!(reports, "{which}: {told}");
                let until_it_reports = if channel == "call" { "Calling" } else { taken };
                assert_eq!(status, until_it_reports, "{which}");
                let of_the_log = format!("/call-and-sms-gateway/status-callback/{channel}/{log}/");
                let path = address.strip_prefix(&format!("{PUBLIC_URL}/notification"));
                let path = path.filter(|path| path.starts_with(&of_the_log));
                let path = path.ok_or_else(|| format!("{which}: {address}"))?;
                let report = json!({ "status": done.0 }).to_string();
                for (secret, answer, says) in [
                    ("another secret", StatusCode::FORBIDDEN, status.as_str()),
                    (GATEWAY_SECRET, StatusCode::OK, done.1),
                ] {
                    let signature = hmac_sha256_hex(secret.as_bytes(), report.as_bytes());
                    let request = Request::post(path)
                        .header("content-type", "application/json")
                        .header("x-oneuptime-signature", format!("sha256={signature}"))
                        .body(Body::from(report.clone()))?;
                    assert_eq!(send(&app, request).await?.status, answer, "{which}");
                    let (_, status) = only_log(&installation.pool, logs).await?;
                    assert_eq!(status, says, "{which}");
                }
            }
        }
    }
    Ok(())
}
