//! Setting up the server's WhatsApp in the Admin Dashboard, through the router against a real
//! PostgreSQL and a local server standing in for Meta's Graph API: what is asked of Meta, what is
//! saved, what the page is told, and what OneUptime Health then says of the server's WhatsApp.

mod router_support;
mod support;

use axum::http::StatusCode;
use axum::Router;
use ou_db_pg::testing::TestPgDatabase;
use ou_db_pg::{InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::messaging_push::WhatsAppClient;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::whatsapp_templates::WHATSAPP_TEMPLATES;
use ou_schema_ir::find_pg_table;
use router_support::{
    get_with_headers, post_json_with_headers, router, Reply, TestAuthFixture, TestResult,
};
use serde_json::{json, Value};
use std::sync::Arc;
use support::{Answer, FakeServer};
use uuid::Uuid;

type BoxError = Box<dyn std::error::Error>;

const TOKEN: &str = "EAAGm0PX4ZCpsBAtesttokenof40characters";
const NUMBER: &str = "109876543210987";
const ACCOUNT: &str = "208765432109876";

const ROUTES: [&str; 5] = [
    "connect",
    "verify-connection",
    "generate-webhook-token",
    "templates-status",
    "test",
];

/// A server whose Meta is `meta`, its database's settings empty.
struct Server {
    _database: TestPgDatabase,
    app: Router,
    service: Arc<PgService>,
    auth: TestAuthFixture,
    meta: FakeServer,
}

impl Server {
    async fn start(script: Vec<Answer>) -> Result<Option<Self>, BoxError> {
        let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version") VALUES ($1, 1) ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let auth = TestAuthFixture::build()?;
        let meta = FakeServer::start(script).await?;
        let state = NotificationRouterState {
            twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
            whatsapp_client: Some(Arc::new(WhatsAppClient::new(&meta.base))),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(auth.resolver.clone())
        .with_pg_stores(pool, Arc::clone(&service), None);
        Ok(Some(Self {
            _database: database,
            app: router(state),
            service,
            auth,
            meta,
        }))
    }

    async fn post_as(
        &self,
        headers: &[(&'static str, String)],
        route: &str,
        body: &Value,
    ) -> Result<Reply, BoxError> {
        let headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let path = format!("/api/notification/whatsapp/{route}");
        post_json_with_headers(&self.app, &path, &headers, body).await
    }

    /// What a master admin is answered.
    async fn ask(&self, route: &str, body: Value) -> Result<(StatusCode, Value), BoxError> {
        let reply = self
            .post_as(&self.auth.master_admin_headers(), route, &body)
            .await?;
        Ok((reply.status, reply.json()?))
    }

    async fn settings(&self) -> Result<PgRow, BoxError> {
        let table = find_pg_table("GlobalConfig").ok_or("no GlobalConfig")?;
        self.service
            .find_one_by_id(table, Uuid::nil(), None, &InteractionProps::root())
            .await?
            .ok_or_else(|| "no settings".into())
    }

    async fn connect(&self) -> TestResult {
        let body =
            json!({ "accessToken": TOKEN, "phoneNumberId": NUMBER, "businessAccountId": ACCOUNT });
        let (status, answer) = self.ask("connect", body).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        Ok(())
    }
}

/// The phone number as Meta answers it.
fn number() -> Answer {
    Answer::json(
        200,
        &json!({
            "id": NUMBER,
            "display_phone_number": "+1 415-555-0100",
            "verified_name": " OneUptime ",
            "quality_rating": "",
        }),
    )
}

fn refused(code: i64, message: &str) -> Answer {
    let error = json!({ "message": message, "type": "OAuthException", "code": code });
    Answer::json(400, &json!({ "error": error }))
}

fn bad_request(message: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "error": message }))
}

#[tokio::test]
async fn only_a_master_admin_sets_up_the_servers_whatsapp() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start(vec![number()]).await?);
    let body = json!({
        "accessToken": TOKEN, "phoneNumberId": NUMBER, "businessAccountId": ACCOUNT, "toPhone": "+14155550100",
    });
    let before = server.settings().await?;
    for route in ROUTES {
        let owner = server
            .post_as(&server.auth.owner_headers(), route, &body)
            .await?;
        assert_eq!(owner.status, StatusCode::UNPROCESSABLE_ENTITY, "{route}");
        let nobody = server.post_as(&[], route, &body).await?;
        assert!(
            nobody.status.is_client_error(),
            "{route}: {}",
            nobody.status
        );
    }
    assert_eq!(server.meta.hits(), 0);
    assert_eq!(server.settings().await?, before);
    Ok(())
}

/// Connect asks Meta about the number with the token, then keeps both.
#[tokio::test]
async fn connect_keeps_a_token_meta_knows_the_number_by() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start(vec![number()]).await?);
    let body = json!({
        "accessToken": format!(" {TOKEN} "), "phoneNumberId": NUMBER, "businessAccountId": ACCOUNT,
    });
    assert_eq!(
        server.ask("connect", body).await?,
        (
            StatusCode::OK,
            json!({
                "connected": true,
                "id": NUMBER,
                "displayPhoneNumber": "+1 415-555-0100",
                "verifiedName": "OneUptime",
            })
        )
    );
    let asked = server.meta.request(0)?;
    assert_eq!(asked.path, format!("/v23.0/{NUMBER}"));
    assert_eq!(
        asked.query.as_deref(),
        Some("fields=id%2Cdisplay_phone_number%2Cverified_name%2Cquality_rating")
    );
    assert_eq!(asked.header("authorization"), format!("Bearer {TOKEN}"));
    let settings = server.settings().await?;
    assert_eq!(settings.get("metaWhatsAppAccessToken"), Some(&json!(TOKEN)));
    assert_eq!(
        settings.get("metaWhatsAppPhoneNumberId"),
        Some(&json!(NUMBER))
    );
    assert_eq!(
        settings.get("metaWhatsAppBusinessAccountId"),
        Some(&json!(ACCOUNT))
    );

    // The saved ones, asked about again; without the account, which then stays as it is.
    let verified = server.ask("verify-connection", json!({})).await?;
    assert_eq!(verified.1["verified"], json!(true));
    assert_eq!(
        server.meta.request(1)?.header("authorization"),
        format!("Bearer {TOKEN}")
    );
    let other = json!({ "accessToken": TOKEN, "phoneNumberId": "555555555" });
    assert_eq!(server.ask("connect", other).await?.0, StatusCode::OK);
    let settings = server.settings().await?;
    assert_eq!(
        settings.get("metaWhatsAppPhoneNumberId"),
        Some(&json!("555555555"))
    );
    assert_eq!(
        settings.get("metaWhatsAppBusinessAccountId"),
        Some(&json!(ACCOUNT))
    );
    Ok(())
}

/// Nothing is kept of what is not a token or an id, or what Meta refuses.
#[tokio::test]
async fn connect_keeps_nothing_meta_does_not_take() -> TestResult {
    let script = vec![
        refused(190, "Error validating access token"),
        refused(100, &format!("Unsupported get request with {TOKEN}")),
        Answer::json(200, &json!({ "data": [] })),
    ];
    let server = ou_testkit::or_skip!(Server::start(script).await?);
    let before = server.settings().await?;
    let connect = |token: &str, number: &str, account: &str| {
        let body =
            json!({ "accessToken": token, "phoneNumberId": number, "businessAccountId": account });
        server.ask("connect", body)
    };
    assert_eq!(
        connect("", NUMBER, "").await?,
        bad_request("Access token is required.")
    );
    assert_eq!(
        connect(TOKEN, " ", "").await?,
        bad_request("Phone Number ID is required.")
    );
    assert_eq!(
        connect(TOKEN, NUMBER, "my business").await?,
        bad_request("Business Account ID must be the numeric WhatsApp Business Account ID (WABA ID) from Meta Business Manager.")
    );
    assert_eq!(
        connect(&format!("Bearer {TOKEN}"), NUMBER, "").await?,
        bad_request("That doesn't look like a valid Meta WhatsApp access token. Copy the full System User token from Meta Business Manager (no 'Bearer' prefix or spaces).")
    );
    assert_eq!(
        connect(TOKEN, "+1 415 555 0100", "").await?,
        bad_request("Phone Number ID must be the numeric ID from Meta WhatsApp Manager (digits only, not the phone number itself).")
    );
    assert_eq!(server.meta.hits(), 0);

    assert_eq!(
        connect(TOKEN, NUMBER, "").await?,
        bad_request("Meta rejected this access token (it may be invalid or expired). Generate a permanent System User token in Meta Business Manager.")
    );
    // Meta's words, without the token they repeat.
    assert_eq!(
        connect(TOKEN, NUMBER, "").await?,
        bad_request("Unsupported get request with [REDACTED]")
    );
    assert_eq!(
        connect(TOKEN, NUMBER, "").await?,
        bad_request("Meta Graph API did not return a valid WhatsApp phone number record.")
    );
    assert_eq!(server.meta.hits(), 3);
    assert_eq!(server.settings().await?, before);
    Ok(())
}

/// A server with no settings says which is missing, and where it is set.
#[tokio::test]
async fn a_server_without_settings_says_where_they_are_set() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start(vec![number()]).await?);
    let missing = bad_request(
        "Meta WhatsApp access token not configured. Please set it in the Admin Dashboard: https://oneuptime.example.com/admin",
    );
    assert_eq!(server.ask("verify-connection", json!({})).await?, missing);
    assert_eq!(
        server
            .ask("templates-status", json!({ "businessAccountId": ACCOUNT }))
            .await?,
        missing
    );
    assert_eq!(
        server
            .ask("test", json!({ "toPhone": "+14155550100" }))
            .await?,
        missing
    );
    assert_eq!(server.meta.hits(), 0);
    // Both given: nothing saved is needed.
    let given = json!({ "accessToken": TOKEN, "phoneNumberId": NUMBER });
    assert_eq!(
        server.ask("verify-connection", given).await?.0,
        StatusCode::OK
    );
    Ok(())
}

/// The token the webhook is set up with is the one it then takes.
#[tokio::test]
async fn meta_proves_itself_to_the_webhook_with_the_new_token() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start(vec![number()]).await?);
    let first = server.ask("generate-webhook-token", json!({})).await?.1;
    let (status, answer) = server.ask("generate-webhook-token", json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        answer["webhookUrl"],
        json!("https://oneuptime.example.com/api/notification/whatsapp/webhook")
    );
    let subscribe = |token: &Value| {
        let token = token.as_str().unwrap_or_default().to_owned();
        let path = format!(
            "/api/notification/whatsapp/webhook?hub.mode=subscribe&hub.challenge=1158&hub.verify_token={token}"
        );
        let app = server.app.clone();
        async move { get_with_headers(&app, &path, &[]).await }
    };
    let taken = subscribe(&answer["verifyToken"]).await?;
    assert_eq!(
        (taken.status, taken.text()),
        (StatusCode::OK, "1158".to_owned())
    );
    let token = answer["verifyToken"].as_str().ok_or("no token")?;
    assert_eq!(token.len(), 43);
    // The one before it is not taken any more.
    assert_ne!(first["verifyToken"], answer["verifyToken"]);
    let old = subscribe(&first["verifyToken"]).await?;
    assert_eq!(old.status, StatusCode::FORBIDDEN);
    Ok(())
}

/// Every template OneUptime sends, as Meta answers for it over as many pages as it lists them in.
#[tokio::test]
async fn the_templates_meta_approved_are_read_page_by_page() -> TestResult {
    let page = |templates: Value, after: Option<&str>| {
        let mut body = json!({ "data": templates, "paging": { "cursors": { "after": "last" } } });
        if let Some(after) = after {
            body["paging"] =
                json!({ "cursors": { "after": after }, "next": "https://graph.facebook.com/next" });
        }
        Answer::json(200, &body)
    };
    let script = vec![
        number(),
        page(
            json!([
                { "name": "oneuptime_created_alert", "status": "APPROVED", "language": "en", "category": "UTILITY", "rejected_reason": "NONE" },
                { "name": "somebody_elses", "status": "APPROVED", "language": "en" },
            ]),
            Some("page two"),
        ),
        page(
            json!([
                { "name": "oneuptime_created_incident", "status": "REJECTED", "language": "en", "rejected_reason": "INVALID_FORMAT" },
                { "name": "oneuptime_test_notification", "status": "PENDING", "language": "en_US" },
            ]),
            None,
        ),
        refused(200, "Permissions error"),
    ];
    let server = ou_testkit::or_skip!(Server::start(script).await?);
    let without_account = json!({ "accessToken": TOKEN, "phoneNumberId": NUMBER });
    server.ask("connect", without_account).await?;
    assert_eq!(
        server.ask("templates-status", json!({})).await?,
        bad_request("Add your Business Account ID first so OneUptime can check template approval status with Meta.")
    );
    let (status, answer) = server
        .ask("templates-status", json!({ "businessAccountId": ACCOUNT }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let count = WHATSAPP_TEMPLATES.len();
    for (name, expected) in [
        ("totalRequired", count),
        ("approvedCount", 1),
        ("pendingCount", 1),
        ("rejectedCount", 1),
        ("missingCount", count - 3),
    ] {
        assert_eq!(answer[name], json!(expected), "{name}");
    }
    let templates = answer["templates"].as_array().ok_or("no templates")?;
    assert_eq!(templates.len(), count);
    assert_eq!(
        templates.first(),
        Some(
            &json!({ "templateId": "oneuptime_created_alert", "language": "en", "status": "APPROVED", "category": "UTILITY" })
        )
    );
    assert!(templates.contains(&json!({ "templateId": "oneuptime_created_incident", "language": "en", "status": "REJECTED", "rejectedReason": "INVALID_FORMAT" })));
    let asked = server.meta.request(1)?;
    assert_eq!(asked.path, format!("/v23.0/{ACCOUNT}/message_templates"));
    let fields = "fields=name%2Cstatus%2Clanguage%2Ccategory%2Crejected_reason&limit=250";
    assert_eq!(asked.query.as_deref(), Some(fields));
    assert_eq!(
        server.meta.request(2)?.query,
        Some(format!("{fields}&after=page+two"))
    );

    let body = json!({ "businessAccountId": ACCOUNT });
    assert_eq!(
        server.ask("templates-status", body).await?,
        bad_request("This access token is missing required permissions. Grant whatsapp_business_messaging and whatsapp_business_management to your System User.")
    );
    Ok(())
}

/// The test goes out with the saved settings, and what Meta says of it is what OneUptime Health
/// says of the server's WhatsApp - but for one number's refusal, which is that number's.
#[tokio::test]
async fn the_test_message_goes_out_and_says_how_the_servers_whatsapp_is() -> TestResult {
    let script = vec![
        number(),
        Answer::json(200, &json!({ "messages": [{ "id": "wamid.1" }] })),
        refused(131_026, "Message undeliverable"),
        refused(190, "Error validating access token"),
    ];
    let server = ou_testkit::or_skip!(Server::start(script).await?);
    server.connect().await?;
    assert_eq!(
        server.ask("test", json!({})).await?,
        bad_request("toPhone is required")
    );
    assert_eq!(
        server.ask("test", json!({ "toPhone": "call me" })).await?,
        bad_request("Phone is not in valid format: call me")
    );
    let send = || server.ask("test", json!({ "toPhone": "+1 415 555 01 00" }));
    assert_eq!(send().await?, (StatusCode::OK, json!({})));
    let sent = server.meta.request(1)?;
    assert_eq!(sent.path, format!("/v23.0/{NUMBER}/messages"));
    assert_eq!(sent.header("authorization"), format!("Bearer {TOKEN}"));
    assert_eq!(
        sent.json()?,
        json!({
            "messaging_product": "whatsapp",
            "recipient_type": "individual",
            "to": "+14155550100",
            "type": "template",
            "template": { "name": "oneuptime_test_notification", "language": { "code": "en" } },
        })
    );
    let health = || async {
        let settings = server.settings().await?;
        let health = settings.get("serverSendingHealth").cloned();
        Ok::<_, BoxError>(health.ok_or("no health")?["whatsapp"].clone())
    };
    let healthy = health().await?;
    assert!(healthy["lastSucceededAt"].is_string(), "{healthy}");

    // One number's refusal does not say the server's WhatsApp fails.
    assert_eq!(send().await?, bad_request("Message undeliverable"));
    let after_one = health().await?;
    assert!(after_one["lastFailedAt"].is_null(), "{after_one}");
    assert!(
        after_one.to_string().contains("Meta error 131026"),
        "{after_one}"
    );

    assert_eq!(send().await?, bad_request("Error validating access token"));
    let failing = health().await?;
    assert!(failing["lastFailedAt"].is_string(), "{failing}");
    assert!(
        failing
            .to_string()
            .contains("Error validating access token"),
        "{failing}"
    );
    Ok(())
}
