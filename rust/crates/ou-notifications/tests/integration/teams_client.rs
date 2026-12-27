//! `MicrosoftTeamsClient` (Entra ID token exchange, proactive cards with their
//! size ladder, incoming webhooks) against a local fake that records every
//! request.

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_markdown::MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES;
use ou_notifications::teams::{
    build_adaptive_card_v15, build_incoming_webhook_message_card, MicrosoftTeamsClient,
    MicrosoftTeamsCloud, TeamsActivityResult, TeamsCardButton, TeamsError,
};
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const BUDGET_40K: usize = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[0];
const BUDGET_20K: usize = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[1];
const BUDGET_0: usize = MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[2];
const ACTIVITIES: &str = "/v3/conversations/conv-1/activities";
const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

/// One request the fake received.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    authorization: Option<String>,
    body: Vec<u8>,
}

impl Seen {
    fn json(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_slice(&self.body)
    }

    fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(&self.body)
            .into_owned()
            .collect()
    }

    /// The Adaptive Card a proactive activity carried.
    fn card(&self) -> Result<Value, serde_json::Error> {
        Ok(self.json()?["attachments"][0]["content"].clone())
    }
}

/// Scripted `(status, body)` replies, per path.
type Replies = HashMap<String, VecDeque<(StatusCode, String)>>;

/// Records every request and answers each path with its scripted replies in
/// order, then `201 {"id": "act-ok"}`.
#[derive(Debug, Clone, Default)]
struct FakeTeams {
    seen: Arc<Mutex<Vec<Seen>>>,
    replies: Arc<Mutex<Replies>>,
}

impl FakeTeams {
    async fn start() -> Result<(Self, String), Box<dyn std::error::Error>> {
        let fake = Self::default();
        let app = Router::new().fallback(answer).with_state(fake.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((fake, base))
    }

    fn reply(&self, path: &str, status: StatusCode, body: &str) {
        self.replies
            .lock()
            .entry(path.to_owned())
            .or_default()
            .push_back((status, body.to_owned()));
    }

    fn reply_json(&self, path: &str, status: StatusCode, body: Value) {
        self.reply(path, status, &body.to_string());
    }

    fn seen(&self, path: &str) -> Vec<Seen> {
        self.seen
            .lock()
            .iter()
            .filter(|s| s.path == path)
            .cloned()
            .collect()
    }

    fn request_count(&self) -> usize {
        self.seen.lock().len()
    }
}

fn header(headers: &HeaderMap, name: axum::http::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

async fn answer(State(fake): State<FakeTeams>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap_or_default();
    let path = parts.uri.path().to_owned();
    fake.seen.lock().push(Seen {
        path: path.clone(),
        authorization: header(&parts.headers, AUTHORIZATION),
        body: body.to_vec(),
    });
    let (status, body) = fake
        .replies
        .lock()
        .get_mut(&path)
        .and_then(VecDeque::pop_front)
        .unwrap_or((StatusCode::CREATED, json!({ "id": "act-ok" }).to_string()));
    (status, [(CONTENT_TYPE, "application/json")], body).into_response()
}

/// A base URL nothing listens on.
async fn closed_base() -> Result<String, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    drop(listener);
    Ok(format!("http://{addr}"))
}

fn png_markdown(alt: &str) -> String {
    format!("![{alt}](data:image/png;base64,{TINY_PNG_B64})")
}

/// Markdown whose card is over 20 KiB (UTF-16) and under 40 KiB.
fn long_markdown() -> String {
    "word ".repeat(3_000)
}

fn open_url(title: &str, url: &str) -> TeamsCardButton {
    TeamsCardButton {
        title: title.to_owned(),
        url: Some(url.to_owned()),
        data: None,
    }
}

fn body(card: &Value) -> Vec<Value> {
    card["body"].as_array().cloned().unwrap_or_default()
}

fn has_image(card: &Value) -> bool {
    body(card).iter().any(|element| element["type"] == "Image")
}

/// A client sending to the fake (hosts not enforced) with its sign-in there too.
fn client_for(base: &str, cloud: MicrosoftTeamsCloud) -> MicrosoftTeamsClient {
    let mut client = MicrosoftTeamsClient::new(cloud, false);
    client.sign_in_origin_override = Some(base.to_owned());
    client
}

async fn send_card(
    base: &str,
    markdown: &str,
    buttons: &[TeamsCardButton],
) -> Result<TeamsActivityResult, TeamsError> {
    client_for(base, MicrosoftTeamsCloud::Commercial)
        .send_proactive_card(Some(base), "conv-1", "bot-tok", "Alert", markdown, buttons)
        .await
}

fn api_error(
    result: Result<impl std::fmt::Debug, TeamsError>,
) -> Result<(u16, Option<String>, String), Box<dyn std::error::Error>> {
    match result {
        Err(TeamsError::Api {
            status_code,
            code,
            message,
        }) => Ok((status_code, code, message)),
        other => Err(format!("expected a Teams API error, got {other:?}").into()),
    }
}

fn token_error(result: Result<String, TeamsError>) -> Result<String, Box<dyn std::error::Error>> {
    match result {
        Err(TeamsError::TokenExchange(reason)) => Ok(reason),
        other => Err(format!("expected a refused sign-in, got {other:?}").into()),
    }
}

/// A server's app, registered in the organization `tenant`.
pub(crate) fn app_of(tenant: &str) -> TeamsAppCredentials {
    TeamsAppCredentials {
        client_id: Some("app-1".to_owned()),
        client_secret: Some("s3cret".to_owned()),
        tenant_id: Some(tenant.to_owned()),
    }
}

/// Why nobody was signed in for now: Microsoft was busy or gave no token.
fn unanswered(result: Result<String, TeamsError>) -> Result<String, Box<dyn std::error::Error>> {
    match result {
        Err(TeamsError::SignInNotAnswered(reason)) => Ok(reason),
        other => Err(format!("expected no answer to a sign-in, got {other:?}").into()),
    }
}

// ---------------------------------------------------------------------------
// Entra ID token exchange
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bot_token_is_requested_with_client_credentials_and_reused() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let path = "/tenant-1/oauth2/v2.0/token";
    fake.reply_json(
        path,
        StatusCode::OK,
        json!({ "access_token": "bot-tok", "expires_in": 3_600 }),
    );
    let client = client_for(&base, MicrosoftTeamsCloud::Commercial);

    assert_eq!(
        client.get_bot_access_token(&app_of("tenant-1")).await?,
        "bot-tok"
    );
    assert_eq!(
        client.get_bot_access_token(&app_of("tenant-1")).await?,
        "bot-tok"
    );
    let sent = fake.seen(path);
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].form(),
        vec![
            ("grant_type".to_owned(), "client_credentials".to_owned()),
            ("client_id".to_owned(), "app-1".to_owned()),
            ("client_secret".to_owned(), "s3cret".to_owned()),
            (
                "scope".to_owned(),
                "https://api.botframework.com/.default".to_owned()
            ),
        ]
    );
    Ok(())
}

/// An app that names no organization of its own signs its bot in at the Bot Framework's. Without
/// an app Microsoft is not asked.
#[tokio::test]
async fn the_bot_signs_in_where_its_app_is_registered() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    for (tenant, path) in [
        (Some(" tenant-1 "), "/tenant-1/oauth2/v2.0/token"),
        (Some("  "), "/botframework.com/oauth2/v2.0/token"),
        (None, "/botframework.com/oauth2/v2.0/token"),
    ] {
        fake.reply_json(path, StatusCode::OK, json!({ "access_token": "bot-tok" }));
        let app = TeamsAppCredentials {
            tenant_id: tenant.map(str::to_owned),
            ..app_of("")
        };
        let client = client_for(&base, MicrosoftTeamsCloud::Commercial);
        assert_eq!(client.get_bot_access_token(&app).await?, "bot-tok");
    }
    assert_eq!(fake.seen("/tenant-1/oauth2/v2.0/token").len(), 1);
    assert_eq!(fake.request_count(), 3);

    let client = client_for(&base, MicrosoftTeamsCloud::Commercial);
    for app in [
        TeamsAppCredentials {
            client_id: None,
            ..app_of("tenant-1")
        },
        TeamsAppCredentials {
            client_secret: Some(" ".to_owned()),
            ..app_of("tenant-1")
        },
    ] {
        let Err(error) = client.get_bot_access_token(&app).await else {
            return Err("a token without an app".into());
        };
        assert_eq!(
            error.to_string(),
            "This server's Microsoft Teams app is not set up. Set MICROSOFT_TEAMS_APP_CLIENT_ID and MICROSOFT_TEAMS_APP_CLIENT_SECRET."
        );
    }
    assert_eq!(fake.request_count(), 3);
    Ok(())
}

#[tokio::test]
async fn graph_token_is_requested_for_the_clouds_graph_and_kept_apart() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let path = "/tenant-1/oauth2/v2.0/token";
    fake.reply_json(path, StatusCode::OK, json!({ "access_token": "graph-tok" }));
    fake.reply_json(path, StatusCode::OK, json!({ "access_token": "bot-tok" }));
    let client = client_for(&base, MicrosoftTeamsCloud::GccHigh);

    assert_eq!(
        client
            .get_graph_access_token("tenant-1", "app-1", "s")
            .await?,
        "graph-tok"
    );
    assert_eq!(
        client.get_bot_access_token(&app_of("tenant-1")).await?,
        "bot-tok"
    );
    // Without expires_in a token is kept for an hour.
    assert_eq!(
        client
            .get_graph_access_token("tenant-1", "app-1", "s")
            .await?,
        "graph-tok"
    );

    let scopes: Vec<String> = fake
        .seen(path)
        .iter()
        .filter_map(|s| {
            s.form()
                .into_iter()
                .find(|(k, _)| k == "scope")
                .map(|(_, v)| v)
        })
        .collect();
    assert_eq!(
        scopes,
        vec![
            "https://graph.microsoft.us/.default".to_owned(),
            "https://api.botframework.us/.default".to_owned()
        ]
    );
    Ok(())
}

#[tokio::test]
async fn token_expiring_within_five_minutes_is_requested_again() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let path = "/tenant-1/oauth2/v2.0/token";
    fake.reply_json(
        path,
        StatusCode::OK,
        json!({ "access_token": "old", "expires_in": 300 }),
    );
    fake.reply_json(
        path,
        StatusCode::OK,
        json!({ "access_token": "new", "expires_in": 3_600 }),
    );
    let client = client_for(&base, MicrosoftTeamsCloud::Commercial);

    assert_eq!(
        client.get_bot_access_token(&app_of("tenant-1")).await?,
        "old"
    );
    assert_eq!(
        client.get_bot_access_token(&app_of("tenant-1")).await?,
        "new"
    );
    assert_eq!(fake.seen(path).len(), 2);
    Ok(())
}

#[tokio::test]
async fn tenant_is_one_escaped_path_segment() -> TestResult {
    // Node builds the URL with `encodeURIComponent(tenantId)`.
    let (fake, base) = FakeTeams::start().await?;
    let path = "/contoso%2F..%2Fx%3Fy%23z/oauth2/v2.0/token";
    fake.reply_json(path, StatusCode::OK, json!({ "access_token": "tok" }));
    let client = client_for(&base, MicrosoftTeamsCloud::Commercial);

    assert_eq!(
        client
            .get_bot_access_token(&app_of("contoso/../x?y#z"))
            .await?,
        "tok"
    );
    assert_eq!(fake.seen(path).len(), 1);
    Ok(())
}

#[tokio::test]
async fn refused_token_request_reports_its_status_and_reason() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let path = "/tenant-1/oauth2/v2.0/token";
    fake.reply_json(
        path,
        StatusCode::UNAUTHORIZED,
        json!({ "error": "invalid_client", "error_description": "AADSTS7000215: Invalid client secret." }),
    );
    fake.reply_json(
        path,
        StatusCode::BAD_REQUEST,
        json!({ "error": "unauthorized_client" }),
    );
    // A request that may be taken in a moment is sent four times.
    for _ in 0..4 {
        fake.reply(path, StatusCode::BAD_GATEWAY, "<html>Bad gateway</html>");
    }
    let mut client = client_for(&base, MicrosoftTeamsCloud::Commercial);
    client.retry_base_delay = std::time::Duration::ZERO;

    for expected in [
        "HTTP 401: AADSTS7000215: Invalid client secret.",
        "HTTP 400: unauthorized_client",
    ] {
        let reason = token_error(client.get_bot_access_token(&app_of("tenant-1")).await)?;
        assert_eq!(reason, expected);
    }
    let reason = unanswered(client.get_bot_access_token(&app_of("tenant-1")).await)?;
    assert_eq!(reason, "HTTP 502: token request rejected");
    Ok(())
}

#[tokio::test]
async fn token_answer_without_a_usable_token_is_refused() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let path = "/tenant-1/oauth2/v2.0/token";
    fake.reply(path, StatusCode::OK, "access_token=tok");
    fake.reply_json(path, StatusCode::OK, json!({ "token_type": "Bearer" }));
    fake.reply_json(path, StatusCode::OK, json!({ "access_token": "" }));
    let client = client_for(&base, MicrosoftTeamsCloud::Commercial);

    let reason = unanswered(client.get_bot_access_token(&app_of("tenant-1")).await)?;
    assert!(reason.starts_with("invalid token JSON"), "{reason}");
    for _ in 0..2 {
        let reason = unanswered(client.get_bot_access_token(&app_of("tenant-1")).await)?;
        assert_eq!(reason, "missing access_token");
    }
    Ok(())
}

#[tokio::test]
async fn a_sign_in_that_is_not_reached_is_not_refused() -> TestResult {
    let client = client_for(&closed_base().await?, MicrosoftTeamsCloud::Commercial);
    let result = client.get_bot_access_token(&app_of("tenant-1")).await;
    let Err(TeamsError::SignInNotReached(why)) = result else {
        return Err(format!("expected nobody to answer, got {result:?}").into());
    };
    assert_eq!(
        why,
        "Microsoft Entra ID could not be reached: the connection was refused."
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Proactive cards
// ---------------------------------------------------------------------------

#[tokio::test]
async fn card_is_posted_to_the_conversation_as_an_adaptive_card() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply_json(ACTIVITIES, StatusCode::CREATED, json!({ "id": "act-1" }));
    let buttons = [open_url("View", "https://oneuptime.local/incidents/1")];
    let markdown = format!("Database is down\n\n{}", png_markdown("CPU graph"));

    let sent = send_card(&format!("{base}/"), &markdown, &buttons).await?;
    assert_eq!(sent.activity_id, "act-1");
    assert_eq!(sent.budget_used, BUDGET_40K);
    assert!(!sent.stripped_images);

    let posted = fake.seen(ACTIVITIES);
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].authorization.as_deref(), Some("Bearer bot-tok"));
    assert_eq!(
        posted[0].json()?,
        json!({
            "type": "message",
            "attachments": [{
                "contentType": "application/vnd.microsoft.card.adaptive",
                "content": build_adaptive_card_v15("Alert", &markdown, &buttons, BUDGET_40K, true)
            }]
        })
    );
    Ok(())
}

#[tokio::test]
async fn service_url_off_the_teams_hosts_is_refused_when_enforced() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true);

    let refused = client
        .send_proactive_card(Some(&base), "conv-1", "bot-tok", "Alert", "Body", &[])
        .await;
    assert!(
        matches!(refused, Err(TeamsError::UntrustedServiceUrl(ref url)) if *url == base),
        "{refused:?}"
    );
    assert_eq!(fake.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn card_refused_for_its_images_is_sent_again_without_them() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply(ACTIVITIES, StatusCode::BAD_REQUEST, "{}");
    let markdown = format!("Database is down\n\n{}", png_markdown("CPU graph"));

    let sent = send_card(&base, &markdown, &[]).await?;
    assert_eq!(sent.budget_used, BUDGET_40K);
    assert!(sent.stripped_images);
    let posted = fake.seen(ACTIVITIES);
    assert_eq!(posted.len(), 2);
    assert!(has_image(&posted[0].card()?));
    assert_eq!(
        posted[1].card()?,
        build_adaptive_card_v15("Alert", &markdown, &[], BUDGET_40K, false)
    );
    Ok(())
}

#[tokio::test]
async fn image_free_card_refused_otherwise_is_the_error() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply(ACTIVITIES, StatusCode::BAD_REQUEST, "{}");
    fake.reply_json(
        ACTIVITIES,
        StatusCode::FORBIDDEN,
        json!({ "error": { "code": "BotNotInConversationRoster", "message": "removed" } }),
    );

    let (status, code, _) = api_error(send_card(&base, &png_markdown("graph"), &[]).await)?;
    assert_eq!(status, 403);
    assert_eq!(code.as_deref(), Some("BotNotInConversationRoster"));
    assert_eq!(fake.seen(ACTIVITIES).len(), 2);
    Ok(())
}

#[tokio::test]
async fn card_without_images_refused_with_400_is_not_sent_again() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let refusal = json!({ "code": "BadArgument", "message": "Unknown activity type" });
    fake.reply_json(ACTIVITIES, StatusCode::BAD_REQUEST, refusal.clone());

    let (status, code, message) = api_error(send_card(&base, "Body", &[]).await)?;
    assert_eq!((status, code.as_deref()), (400, Some("BadArgument")));
    assert_eq!(serde_json::from_str::<Value>(&message)?, refusal);
    assert_eq!(fake.seen(ACTIVITIES).len(), 1);
    Ok(())
}

#[tokio::test]
async fn too_large_card_steps_down_to_the_next_budget() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply(ACTIVITIES, StatusCode::PAYLOAD_TOO_LARGE, "");
    let markdown = long_markdown();

    let sent = send_card(&base, &markdown, &[]).await?;
    assert_eq!(sent.budget_used, BUDGET_20K);
    assert!(!sent.stripped_images);
    let posted = fake.seen(ACTIVITIES);
    assert_eq!(posted.len(), 2);
    assert_eq!(
        posted[1].card()?,
        build_adaptive_card_v15("Alert", &markdown, &[], BUDGET_20K, true)
    );
    assert!(posted[1].body.len() < posted[0].body.len());
    Ok(())
}

#[tokio::test]
async fn message_size_too_big_steps_down_whatever_the_status() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply_json(
        ACTIVITIES,
        StatusCode::BAD_REQUEST,
        json!({ "error": { "code": "MessageSizeTooBig" } }),
    );

    let sent = send_card(&base, &long_markdown(), &[]).await?;
    assert_eq!(sent.budget_used, BUDGET_20K);
    assert_eq!(fake.seen(ACTIVITIES).len(), 2);
    Ok(())
}

#[tokio::test]
async fn card_too_large_at_every_budget_is_the_last_refusal() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    for attempt in ["first", "second", "third"] {
        fake.reply(ACTIVITIES, StatusCode::PAYLOAD_TOO_LARGE, attempt);
    }
    let buttons = [open_url("View", "https://oneuptime.local/incidents/1")];

    let (status, _, message) = api_error(send_card(&base, &long_markdown(), &buttons).await)?;
    assert_eq!((status, message.as_str()), (413, "third"));
    let posted = fake.seen(ACTIVITIES);
    assert_eq!(posted.len(), 3);
    assert!(posted[2].card()?.get("actions").is_none());
    Ok(())
}

#[tokio::test]
async fn budget_whose_card_is_the_refused_one_is_skipped() -> TestResult {
    // A short card is the same at 40 KiB and 20 KiB: only the smallest, which
    // drops the buttons, is sent after the refusal (Node `sendCardWithinSizeLimit`).
    let (fake, base) = FakeTeams::start().await?;
    fake.reply(ACTIVITIES, StatusCode::PAYLOAD_TOO_LARGE, "");
    let buttons = [open_url("View", "https://oneuptime.local/incidents/1")];

    let sent = send_card(&base, "Body", &buttons).await?;
    assert_eq!(sent.budget_used, BUDGET_0);
    let posted = fake.seen(ACTIVITIES);
    assert_eq!(posted.len(), 2);
    assert!(posted[0].card()?.get("actions").is_some());
    assert!(posted[1].card()?.get("actions").is_none());
    Ok(())
}

#[tokio::test]
async fn short_card_refused_as_too_large_is_not_sent_again() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply(ACTIVITIES, StatusCode::PAYLOAD_TOO_LARGE, "too large");

    let (status, _, message) = api_error(send_card(&base, "Body", &[]).await)?;
    assert_eq!((status, message.as_str()), (413, "too large"));
    assert_eq!(fake.seen(ACTIVITIES).len(), 1);
    Ok(())
}

#[tokio::test]
async fn once_images_are_dropped_smaller_budgets_leave_them_out() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply(ACTIVITIES, StatusCode::BAD_REQUEST, "");
    fake.reply(ACTIVITIES, StatusCode::PAYLOAD_TOO_LARGE, "");
    let markdown = format!("{}\n\n{}", png_markdown("graph"), long_markdown());

    let sent = send_card(&base, &markdown, &[]).await?;
    assert_eq!(sent.budget_used, BUDGET_20K);
    assert!(sent.stripped_images);
    let posted = fake.seen(ACTIVITIES);
    assert_eq!(posted.len(), 3);
    assert_eq!(
        posted[2].card()?,
        build_adaptive_card_v15("Alert", &markdown, &[], BUDGET_20K, false)
    );
    Ok(())
}

#[tokio::test]
async fn unreachable_service_url_is_a_transport_error() -> TestResult {
    let sent = send_card(&closed_base().await?, "Body", &[]).await;
    assert!(matches!(sent, Err(TeamsError::Transport(_))), "{sent:?}");
    Ok(())
}

// ---------------------------------------------------------------------------
// Incoming webhooks
// ---------------------------------------------------------------------------

#[tokio::test]
async fn incoming_webhook_gets_the_message_card() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let client = client_for(&base, MicrosoftTeamsCloud::Commercial);

    client
        .send_incoming_webhook(
            &format!("{base}/webhookb2/x"),
            "DB Alert",
            "Database is down",
        )
        .await?;
    assert_eq!(
        fake.seen("/webhookb2/x")[0].json()?,
        build_incoming_webhook_message_card("DB Alert", "Database is down")
    );
    Ok(())
}

#[tokio::test]
async fn incoming_webhook_refusal_reports_its_status_and_body() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    fake.reply(
        "/webhookb2/x",
        StatusCode::BAD_REQUEST,
        "Summary or Text is required.",
    );
    let client = client_for(&base, MicrosoftTeamsCloud::Commercial);

    let (status, code, message) = api_error(
        client
            .send_incoming_webhook(&format!("{base}/webhookb2/x"), "", "")
            .await,
    )?;
    assert_eq!((status, code), (400, None));
    assert_eq!(message, "Summary or Text is required.");
    Ok(())
}

#[tokio::test]
async fn enforced_client_sends_nothing_to_an_unlisted_webhook() -> TestResult {
    let (fake, base) = FakeTeams::start().await?;
    let client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, true);
    let url = format!("{base}/webhookb2/x");

    let refused = client.send_incoming_webhook(&url, "Alert", "Body").await;
    assert!(
        matches!(refused, Err(TeamsError::UntrustedWebhookUrl(ref u)) if *u == url),
        "{refused:?}"
    );
    assert_eq!(fake.request_count(), 0);
    Ok(())
}

#[tokio::test]
async fn unreachable_incoming_webhook_is_a_transport_error() -> TestResult {
    let client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    let sent = client
        .send_incoming_webhook(
            &format!("{}/webhookb2/x", closed_base().await?),
            "Alert",
            "Body",
        )
        .await;
    assert!(matches!(sent, Err(TeamsError::Transport(_))), "{sent:?}");
    Ok(())
}
