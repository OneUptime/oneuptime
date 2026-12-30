//! Where the server of a calling or SMS provider may be, and what a project is told when that
//! server takes no message (#16831): nothing is sent into a private network the installation did
//! not open, to where a redirect leads, or to a server whose certificate is not trusted; and what
//! a server that a project names answers is never repeated to the project.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use axum::http::StatusCode;
use axum::Router;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::testing::{https_server, TestCa};
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::{
    AlternativeProviderConfig, AlternativeTelephonyDispatcher, TelephonyProviderKind,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::router_support::{post_json_with_headers, router, BoxError, TestAuthFixture};
use crate::support::{Answer, FakeServer};
use crate::telephony_support::{dispatcher_asking, save_account};

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const FROM: &str = "+14155550100";
const TO: &str = "+14155550199";
const SECRET: &str = "the-secret-of-the-gateway";
const PRIVATE: &str = "SIP Voice Gateway: request failed (Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.).";
const FORBIDDEN: &str = "SIP Voice Gateway: request failed (Webhook URL points to a private, loopback, or link-local address and is not allowed.).";
/// What a server in the installation's network might answer whoever asks it.
const INTERNAL: &str = "dial postgres://admin:hunter22@10.0.0.9:5432/prod: connection refused";

/// The dispatcher of an installation with these `ALLOW_PRIVATE_NETWORK_WEBHOOKS` and
/// `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`.
fn installation(allow: Option<&str>, allowlist: Option<&str>) -> AlternativeTelephonyDispatcher {
    let settings = [
        ("ALLOW_PRIVATE_NETWORK_WEBHOOKS", allow),
        ("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", allowlist),
    ];
    let env = EnvSource::from_pairs(
        settings
            .into_iter()
            .filter_map(|(name, value)| value.map(|value| (name, value))),
    );
    AlternativeTelephonyDispatcher::new().with_ssrf_policy(webhook_ssrf_policy(&env))
}

fn gateway_at(url: &str) -> AlternativeProviderConfig {
    AlternativeProviderConfig {
        kind: TelephonyProviderKind::SipVoiceGateway,
        base_url: url.to_owned(),
        api_key: SECRET.to_owned(),
        from: FROM.to_owned(),
        ..AlternativeProviderConfig::default()
    }
}

/// Why a call through `gateway` was not taken, and why the test of it was not.
async fn refusals(
    dispatcher: &AlternativeTelephonyDispatcher,
    gateway: &AlternativeProviderConfig,
) -> (Option<String>, Option<String>) {
    let call = dispatcher.dispatch(gateway, TO, "Disk full", true).await;
    let test = dispatcher.test_sip_voice_gateway(gateway).await;
    (
        call.err().map(|refused| refused.to_string()),
        test.err().map(|refused| refused.to_string()),
    )
}

/// The same reason for both.
fn both(why: &str) -> (Option<String>, Option<String>) {
    (Some(why.to_owned()), Some(why.to_owned()))
}

#[tokio::test]
async fn a_gateway_in_a_private_network_is_asked_only_where_the_installation_opens_it() -> TestResult
{
    let server = FakeServer::start(vec![Answer::json(200, &json!({ "ok": true }))]).await?;
    let closed = installation(None, None);
    for url in [
        "http://10.0.0.10:3500",
        "http://172.18.0.4:3500",
        "https://192.168.1.20",
        "http://100.64.0.9:3500",
        "http://[fd00::1]:3500",
    ] {
        assert_eq!(
            refusals(&closed, &gateway_at(url)).await,
            both(PRIVATE),
            "{url}"
        );
    }
    // Opening private networks opens neither the server itself nor its cloud's metadata.
    let opened = installation(Some("true"), None);
    for url in [
        server.base.as_str(),
        "http://localhost:3500",
        "http://[::1]:3500",
        "http://169.254.169.254/latest",
    ] {
        for dispatcher in [&closed, &opened] {
            assert_eq!(
                refusals(dispatcher, &gateway_at(url)).await,
                both(FORBIDDEN),
                "{url}"
            );
        }
    }
    assert_eq!(server.hits(), 0, "nothing was sent");

    // The address the operator named, and that one alone.
    let listed = installation(None, Some("127.0.0.1"));
    assert_eq!(
        refusals(&listed, &gateway_at(&server.base)).await,
        (None, None)
    );
    let asked: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(asked, ["/call", "/test"]);
    assert_eq!(
        refusals(&listed, &gateway_at("http://10.0.0.10:3500")).await,
        both(PRIVATE)
    );
    Ok(())
}

#[tokio::test]
async fn a_gateway_that_redirects_is_not_followed() -> TestResult {
    let elsewhere = FakeServer::start(vec![Answer::new(200, "{}")]).await?;
    let location = format!("{}/latest/meta-data", elsewhere.base);
    let listed = installation(None, Some("127.0.0.1"));
    for status in [301, 302, 303, 307, 308] {
        let redirect = Answer::new(status, "").with_header("location", location.clone());
        let gateway = FakeServer::start(vec![redirect]).await?;
        assert_eq!(
            refusals(&listed, &gateway_at(&gateway.base)).await,
            both(&format!("SIP Voice Gateway returned HTTP {status}."))
        );
    }
    assert_eq!(elsewhere.hits(), 0, "nothing was sent there");
    Ok(())
}

#[tokio::test]
async fn a_gateway_s_certificate_is_checked_as_its_configuration_says() -> TestResult {
    let ca = TestCa::new("Gateway CA")?;
    let another = TestCa::new("Another CA")?;
    let (base, taken) = https_server(&ca, &["127.0.0.1"]).await?;
    let gateway = |trusted: Option<String>, is_checked: Option<bool>| AlternativeProviderConfig {
        custom_ca_pem: trusted,
        reject_unauthorized: is_checked,
        ..gateway_at(&base)
    };
    let listed = installation(None, Some("127.0.0.1"));
    for untrusted in [
        gateway(None, None),
        gateway(None, Some(true)),
        gateway(Some(another.pem()), None),
    ] {
        assert_eq!(
            refusals(&listed, &untrusted).await,
            both("SIP Voice Gateway: request failed (its certificate is self-signed, or signed by a CA that is not trusted).")
        );
    }
    assert_eq!(taken.load(Ordering::SeqCst), 0, "nothing was sent");
    for trusted in [gateway(Some(ca.pem()), None), gateway(None, Some(false))] {
        assert_eq!(refusals(&listed, &trusted).await, (None, None));
    }
    assert_eq!(taken.load(Ordering::SeqCst), 4);
    Ok(())
}

/// What became of a project's tests: each answer, and what the project's log says.
type Told = (StatusCode, Value);
type LogRow = (String, Option<String>);

struct Project {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: Router,
    auth: TestAuthFixture,
}

impl Project {
    /// A project with SMS and calls turned on, on an installation that sends through
    /// `dispatcher`.
    async fn on(dispatcher: AlternativeTelephonyDispatcher) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let auth = TestAuthFixture::build()?;
        let state = NotificationRouterState {
            alternative_dispatcher: Arc::new(dispatcher),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(auth.resolver.clone())
        .with_pg_stores(pool.clone(), Arc::clone(&service), None);
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "enableSmsNotifications", "enableCallNotifications", "version")
               VALUES ($1::uuid, 'Acme', $1, TRUE, TRUE, 1)"#,
        )
        .bind(&auth.project_id)
        .execute(&pool)
        .await?;
        Ok(Some(Self {
            _database: database,
            pool,
            service,
            app: router(state),
            auth,
        }))
    }

    /// The project's own account with `provider`.
    async fn account(
        &self,
        provider: &str,
        settings: Value,
        secrets: Value,
    ) -> Result<String, BoxError> {
        let project = &self.auth.project_id;
        save_account(&self.service, project, provider, settings, &secrets).await
    }

    /// The account of a gateway at `url`.
    async fn gateway(&self, url: &str) -> Result<String, BoxError> {
        self.account(
            "SipVoiceGateway",
            json!({ "gatewayUrl": url, "fromNumber": FROM }),
            json!({ "gatewaySecret": SECRET }),
        )
        .await
    }

    /// What the project's owner is told of a test through `account`: of a call, or an SMS.
    async fn test(&self, channel: &str, account: &str) -> Result<Told, BoxError> {
        let owner = self.auth.owner_headers();
        let owner: Vec<(&str, &str)> = owner.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let body = json!({ "callSMSConfigId": account, "toPhone": TO });
        let path = format!("/api/notification/{channel}/test");
        let reply = post_json_with_headers(&self.app, &path, &owner, &body).await?;
        Ok((reply.status, reply.json()?))
    }

    /// What the project's logs say of its calls, and then of its SMS, the oldest first.
    async fn log(&self) -> Result<Vec<LogRow>, BoxError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "statusMessage" FROM (
                   SELECT 1 AS "log", "createdAt", "status", "statusMessage" FROM "CallLog"
                   UNION ALL
                   SELECT 2, "createdAt", "status", "statusMessage" FROM "SmsLog"
               ) "logs" ORDER BY "log", "createdAt""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

fn refused(why: &str) -> Told {
    (StatusCode::BAD_REQUEST, json!({ "error": why }))
}

fn logged(why: &str) -> LogRow {
    ("Error".to_owned(), Some(why.to_owned()))
}

/// The person who set a gateway up reads that it refused the call, and with which status: not
/// what it answered, which is any server's answer that the gateway's address leads to.
#[tokio::test]
async fn a_project_is_not_shown_what_the_servers_it_names_answer() -> Result<(), BoxError> {
    let installation = installation(None, Some("127.0.0.1")).without_waits();
    let Some(project) = Project::on(installation).await? else {
        return Ok(());
    };
    let server = FakeServer::start(vec![Answer::new(502, INTERNAL)]).await?;
    let gateway = project.gateway(&server.base).await?;
    let template = project
        .account(
            "HttpTemplate",
            json!({ "url": server.base, "fromNumber": FROM }),
            json!({}),
        )
        .await?;

    let call = "SIP Voice Gateway returned HTTP 502.";
    let sms = "HTTP Template returned HTTP 502.";
    assert_eq!(project.test("call", &gateway).await?, refused(call));
    assert_eq!(project.test("sms", &template).await?, refused(sms));
    assert_eq!(project.log().await?, [logged(call), logged(sms)]);
    // Three tries each.
    assert_eq!(server.hits(), 6);

    // Where a server may not be asked at all, the project reads why.
    let private = project.gateway("http://10.0.0.10:3500").await?;
    assert_eq!(project.test("call", &private).await?, refused(PRIVATE));
    assert_eq!(project.log().await?[1], logged(PRIVATE));
    Ok(())
}

/// A gateway says why it could not place a call in an answer of its own, which the project reads
/// without the gateway's secret. However long it is, the log says that the call failed.
#[tokio::test]
async fn why_a_gateway_could_not_place_a_call_is_told_and_logged() -> Result<(), BoxError> {
    let Some(project) = Project::on(installation(None, Some("127.0.0.1"))).await? else {
        return Ok(());
    };
    let long = "The PBX is busy. ".repeat(60);
    let failed =
        |why: &str| Answer::json(200, &json!({ "outcome": "failed", "statusMessage": why }));
    let server = FakeServer::start(vec![
        failed(&format!("The PBX refused\n{SECRET}.")),
        failed("  "),
        failed(&long),
    ])
    .await?;
    let gateway = project.gateway(&server.base).await?;

    let told = [
        "The PBX refused [redacted].".to_owned(),
        "SIP call failed.".to_owned(),
        format!("{}...", &long[..500]),
    ];
    for why in &told {
        assert_eq!(project.test("call", &gateway).await?, refused(why));
    }
    let log = project.log().await?;
    assert_eq!(log[..2], [logged(&told[0]), logged(&told[1])]);
    assert_eq!(log[2], logged(&format!("{}…", &long[..499])));
    Ok(())
}

/// Vonage and Azure take the request for an SMS, and say in their answer that they did not send
/// it. Whoever tests the account reads why (#17196).
#[tokio::test]
async fn a_test_sms_that_was_taken_and_not_sent_says_why() -> Result<(), BoxError> {
    let refusing = [
        json!({ "message-count": "1", "messages": [{ "status": "4", "error-text": format!("Invalid credentials {SECRET}") }] }),
        json!({ "value": [{ "to": TO, "successful": false, "errorMessage": "Invalid To phone number format." }] }),
    ];
    let server =
        FakeServer::start(refusing.map(|answer| Answer::json(202, &answer)).into()).await?;
    let Some(project) = Project::on(dispatcher_asking(&server.base)?).await? else {
        return Ok(());
    };
    let mut told = Vec::new();
    for (provider, settings, secrets, why) in [
        (
            "Vonage",
            json!({ "apiKey": "key-1", "fromNumber": FROM }),
            json!({ "apiSecret": SECRET }),
            "Vonage did not send the SMS (Invalid credentials [redacted]). Check the provider's API Key, API Secret and From Number, and the number the SMS was sent to.",
        ),
        (
            "Azure Communication Services",
            json!({ "endpoint": "https://acme.communication.azure.com", "fromNumber": FROM }),
            json!({ "accessKey": "YWNjZXNzIGtleQ==" }),
            "Azure Communication Services did not send the SMS (Invalid To phone number format.). Check the provider's From Number and the number the SMS was sent to.",
        ),
    ] {
        let account = project.account(provider, settings, secrets).await?;
        assert_eq!(project.test("sms", &account).await?, refused(why));
        told.push(logged(why));
    }
    assert_eq!(project.log().await?, told);
    Ok(())
}
