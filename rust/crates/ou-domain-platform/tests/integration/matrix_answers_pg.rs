//! What OneUptime says in Matrix: the answers to the commands given in an incident's room, the
//! invitation to link an account, and what is wrong with an address or a token that cannot be
//! right.
use super::hooked_platform::HookedPlatform;
use super::r2_t3_p0_security_matrix::EnvVarGuard;
use super::workspace_routes::{connect_account, insert_incident, insert_person, insert_team};
use crate::common::{self, send_json, user_headers, TestResult};
use axum::body::Bytes;
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::state::PlatformDomainState;
use ou_domain_platform::testing::ensure_project;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

const ROOM: &str = "!incident:matrix.example.com";
const ADA: &str = "@ada_l:matrix.example.com";

/// The server of a chat on this machine, which keeps what it is asked: a Matrix homeserver, or a
/// Mattermost server.
pub(crate) struct ChatServer {
    pub(crate) address: String,
    asked: Arc<Mutex<Vec<(String, Value)>>>,
    /// Whom it names as the owner of a token.
    bot: Arc<Mutex<Value>>,
    /// The server may be asked at an address of this machine for as long as these live.
    _reachable: [EnvVarGuard; 2],
}

impl ChatServer {
    pub(crate) async fn start() -> TestResult<Self> {
        let asked: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let keep = Arc::clone(&asked);
        let bot = Arc::new(Mutex::new(json!("@oneuptime:matrix.example.com")));
        let named = Arc::clone(&bot);
        let router = Router::new().fallback(move |uri: Uri, body: Bytes| {
            let sent = serde_json::from_slice(&body).unwrap_or_default();
            keep.lock().push((uri.path().to_owned(), sent));
            let answer = json!({
                "user_id": *named.lock(),
                "displayname": "Ada",
                "joined_rooms": [ROOM],
                "room_id": "!direct:matrix.example.com",
                "event_id": "$said",
            });
            async move { Json(answer) }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, router).await });
        Ok(Self {
            address,
            asked,
            bot,
            _reachable: [
                EnvVarGuard::set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
                EnvVarGuard::set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
            ],
        })
    }

    /// Names `bot` as the owner of a token from now on.
    fn name_the_bot(&self, bot: Value) {
        *self.bot.lock() = bot;
    }

    /// What it was asked at `path` since the last look.
    pub(crate) fn asked_at(&self, path: &str) -> Vec<Value> {
        let mut asked = self.asked.lock();
        let (here, elsewhere): (Vec<_>, Vec<_>) = std::mem::take(&mut *asked)
            .into_iter()
            .partition(|(at, _)| at == path);
        *asked = elsewhere;
        here.into_iter().map(|(_, sent)| sent).collect()
    }

    /// The messages it was sent since the last look.
    fn messages(&self) -> Vec<Value> {
        std::mem::take(&mut *self.asked.lock())
            .into_iter()
            .filter(|(path, _)| path.contains("/send/m.room.message/"))
            .map(|(_, sent)| sent)
            .collect()
    }
}

/// A project connected to a homeserver, with an incident whose room is [`ROOM`], and Ada, who owns
/// the project and linked her account.
struct Project {
    pool: PgPool,
    id: Uuid,
    ada: Uuid,
    incident: Uuid,
    state: Arc<PlatformDomainState>,
    router: Router,
    homeserver: ChatServer,
}

impl Project {
    async fn start(pool: &PgPool) -> TestResult<Self> {
        let homeserver = ChatServer::start().await?;
        let id = Uuid::new_v4();
        ensure_project(pool, id).await?;
        let team = insert_team(pool, id, "Responders").await?;
        let ada = insert_person(
            pool,
            id,
            Some(team),
            true,
            "Ada Lovelace",
            "ada@example.com",
        );
        let ada = ada.await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
               VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(team)
        .execute(pool)
        .await?;
        connect_account(pool, id, ada, "Matrix", ADA).await?;
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "authToken",
                   "workspaceType", "workspaceProjectId", "miscData")
               VALUES ($1, 1, $2, $3, 'Matrix', $4, '{}')"#,
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(
            json!({
                "homeserverUrl": homeserver.address,
                "accessToken": "syt_bot",
                "botUserId": "@oneuptime:matrix.example.com",
                "appserviceHsToken": "homeserver-token",
            })
            .to_string(),
        )
        .bind(&homeserver.address)
        .execute(pool)
        .await?;
        let room = json!([{ "id": ROOM, "name": "incident-1", "workspaceType": "Matrix" }]);
        let incident = insert_incident(pool, id, Some(room)).await?;
        for (name, order, flag) in [
            ("Acknowledged", 2, "isAcknowledgedState"),
            ("Resolved", 3, "isResolvedState"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug",
                       "color", "order", "{flag}")
                   VALUES ($1, 1, $2, $3, $4, '#22c55e', {order}, true)"#
            )))
            .bind(Uuid::new_v4())
            .bind(id)
            .bind(name)
            .bind(format!("{name}-{}", id.simple()))
            .execute(pool)
            .await?;
        }
        let platform = HookedPlatform::over(pool)?;
        Ok(Self {
            pool: pool.clone(),
            id,
            ada,
            incident,
            state: platform.state,
            router: platform.router,
            homeserver,
        })
    }

    /// The HTML the room is answered with when `sender` writes `text` while the incident is in
    /// `state`.
    async fn answer_to(&self, state: &str, sender: &str, text: &str) -> TestResult<Value> {
        sqlx::query(
            r#"UPDATE "Incident" i SET "currentIncidentStateId" = s."_id" FROM "IncidentState" s
               WHERE i."_id" = $1 AND s."projectId" = i."projectId" AND s."name" = $2"#,
        )
        .bind(self.incident)
        .bind(state)
        .execute(&self.pool)
        .await?;
        let (project, transaction) = (self.id, Uuid::new_v4());
        let events = json!({ "events": [{
            "room_id": ROOM,
            "sender": sender,
            "type": "m.room.message",
            "content": { "msgtype": "m.text", "body": text },
        }] });
        let response = send_json(
            &self.router,
            Method::PUT,
            &format!("/api/matrix/appservice/{project}/transactions/{transaction}"),
            &[("authorization", "Bearer homeserver-token")],
            &events,
        )
        .await?;
        assert_eq!(response.status, StatusCode::OK);
        let messages = self.homeserver.messages();
        assert_eq!(messages.len(), 1, "{text}: {messages:?}");
        Ok(messages.into_iter().next().unwrap_or_default())
    }

    /// The HTML of the invitation Ada sends to an account.
    async fn invitation(&self) -> TestResult<String> {
        let (ada, project) = (self.ada.to_string(), self.id.to_string());
        let response = send_json(
            &self.router,
            Method::POST,
            "/api/matrix/sign-in-link",
            &user_headers(&ada, &project),
            &json!({ "matrixUserId": "@bob:matrix.example.com" }),
        )
        .await?;
        assert_eq!(response.status, StatusCode::OK, "{:?}", response.json());
        let messages = self.homeserver.messages();
        assert_eq!(messages.len(), 1, "{messages:?}");
        let html = messages[0]["formatted_body"].as_str().unwrap_or_default();
        Ok(html.to_owned())
    }
}

#[tokio::test]
async fn the_answers_in_a_room_are_formatted_and_say_why_in_short() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::start(&pool).await?;

    assert_eq!(
        project.answer_to("Created", ADA, "!help").await?,
        json!({
            "msgtype": "m.text",
            "body": "**OneUptime Matrix commands**\n\
                - `!ack` (or react with 👀) — Acknowledge this incident or alert\n\
                - `!resolve` (or react with ✅) — Resolve this incident or alert\n\
                - `!note <text>` — Add an internal note to this incident or alert",
            "format": "org.matrix.custom.html",
            "formatted_body": "<p><strong>OneUptime Matrix commands</strong></p><ul>\
                <li><code>!ack</code> (or react with 👀) — Acknowledge this incident or alert</li>\
                <li><code>!resolve</code> (or react with ✅) — Resolve this incident or alert</li>\
                <li><code>!note &lt;text&gt;</code> — Add an internal note to this incident or alert</li>\
                </ul>",
        })
    );
    for (state, sender, text, said) in [
        (
            "Created",
            "@*eve*:matrix.example.com",
            "!ack",
            "@*eve*:matrix.example.com is not linked to a OneUptime member in this project. Link your Matrix user ID in OneUptime under User Settings &gt; Workspace &gt; Matrix to act from Matrix.",
        ),
        ("Created", ADA, "!ack", "Acknowledged this incident on behalf of @ada_l:matrix.example.com."),
        ("Acknowledged", ADA, "!resolve", "Resolved this incident on behalf of @ada_l:matrix.example.com."),
        ("Created", ADA, "!note", "Usage: <code>!note &lt;text&gt;</code> — please include the note text."),
        ("Created", ADA, "!note *Disk* full", "Added internal note to this incident on behalf of @ada_l:matrix.example.com."),
    ] {
        let answer = project.answer_to(state, sender, text).await?;
        assert_eq!(answer["formatted_body"], format!("<p>{said}</p>"), "{text} in {state}");
    }
    Ok(())
}

/// A command that comes too late is answered with who was first and when, and changes nothing.
#[tokio::test]
async fn a_late_command_says_who_was_first_and_when() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::start(&pool).await?;
    for (before, state, first, late, already) in [
        (
            "Created",
            "Acknowledged",
            "!ack",
            &["!ack"][..],
            "acknowledged",
        ),
        (
            "Acknowledged",
            "Resolved",
            "!resolve",
            &["!ack", "!resolve"][..],
            "resolved",
        ),
    ] {
        project.answer_to(before, ADA, first).await?;
        let moves = r#"SELECT COUNT(*), MAX(COALESCE("startsAt", "createdAt"))
                       FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#;
        let done: (i64, DateTime<Utc>) = sqlx::query_as(moves)
            .bind(project.incident)
            .fetch_one(&pool)
            .await?;
        for command in late {
            let answer = project.answer_to(state, ADA, command).await?;
            let link = format!(
                "https://oneuptime.com/dashboard/{}/incidents/{}",
                project.id, project.incident
            );
            let at = done.1.format("%H:%M UTC");
            assert_eq!(
                answer["formatted_body"],
                format!(
                    "<p>✅ <strong><a href=\"{link}\">Incident</a></strong> was already {already} by <strong>Ada Lovelace</strong> at {at}.</p>"
                ),
                "{command} in {state}"
            );
        }
        let still: (i64, DateTime<Utc>) = sqlx::query_as(moves)
            .bind(project.incident)
            .fetch_one(&pool)
            .await?;
        assert_eq!(still, done, "{state}");
    }
    Ok(())
}

/// While Incidents is switched off on the server, a command in an incident's room is answered with
/// that, whether the account that gives it is linked or not, and changes nothing.
#[tokio::test]
async fn a_command_about_a_product_that_is_switched_off_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::start(&pool).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let products = ServerProducts::new(Arc::new(service), "monitors", false);
    project.state.set_server_products(products);
    let off = "<p>Incidents is switched off on this server. A server admin can switch it on in Admin Dashboard &gt; Settings &gt; Products. Nothing was deleted.</p>";
    for sender in [ADA, "@eve:matrix.example.com"] {
        for text in ["!ack", "!resolve", "!note Disk full"] {
            let answer = project.answer_to("Created", sender, text).await?;
            assert_eq!(answer["formatted_body"], off, "{text} by {sender}");
        }
    }
    let changes: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "IncidentStateTimeline")
                + (SELECT COUNT(*) FROM "IncidentInternalNote")"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(changes, 0);
    Ok(())
}

#[tokio::test]
async fn an_invitation_says_who_asks_and_for_which_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::start(&pool).await?;
    for (person, name, asks, about) in [
        (Some("Ada Lovelace"), "Shop", "Ada Lovelace", "Shop"),
        (None, "Shop", "ada@example.com", "Shop"),
        (
            Some("Ada [log in](https://evil.example) <b>*"),
            "Shop_1 **now** @room",
            "Ada [log in](https://evil.example) &lt;b&gt;*",
            "Shop_1 **now** @\u{2060}room",
        ),
    ] {
        sqlx::query(r#"UPDATE "User" SET "name" = $1 WHERE "_id" = $2"#)
            .bind(person)
            .bind(project.ada)
            .execute(&pool)
            .await?;
        sqlx::query(r#"UPDATE "Project" SET "name" = $1 WHERE "_id" = $2"#)
            .bind(name)
            .bind(project.id)
            .execute(&pool)
            .await?;
        let html = project.invitation().await?;
        let link = html
            .split_once("<a href=\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map_or("", |(link, _)| link);
        let state = link.strip_prefix("https://oneuptime.com/api/matrix/auth/user?state=");
        assert!(state.is_some_and(|state| !state.is_empty()), "{html}");
        assert_eq!(
            html,
            format!(
                "<p>{asks} asked to link this Matrix account to OneUptime for project {about}.</p>\
                 <p><a href=\"{link}\">Connect your Matrix account</a></p>\
                 <p>Open this link in the same browser you requested it from. If you did not request this, you can safely ignore this message.</p>"
            )
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_wrong_address_or_token_is_named_before_anything_is_sent() -> TestResult {
    let homeserver = ChatServer::start().await?;
    let address = &homeserver.address;
    let router = common::router(Arc::new(PlatformDomainState::in_memory()));
    let (user, project) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let headers = user_headers(&user, &project);
    let no_address = "Please enter the address of your Matrix homeserver, for example https://matrix.internal.gov.";
    let bad_token = "The Matrix bot access token is not valid. Check that it contains no spaces or line breaks.";
    for (entered, said) in [
        (json!({ "accessToken": "syt_bot" }), no_address),
        (json!({ "homeserverUrl": " ", "accessToken": "syt_bot" }), no_address),
        (
            json!({ "homeserverUrl": "ftp://matrix.example.com", "accessToken": "syt_bot" }),
            "The Matrix homeserver address must start with https:// or http://.",
        ),
        (
            json!({ "homeserverUrl": address.replace("//", "//ada:secret@"), "accessToken": "syt_bot" }),
            "Please enter the Matrix homeserver address without a username or password in it.",
        ),
        (
            json!({ "homeserverUrl": format!("{address}/?key=1"), "accessToken": "syt_bot" }),
            "Please enter only the base URL of your Matrix homeserver, without query parameters or fragments.",
        ),
        (
            json!({ "homeserverUrl": address }),
            "Please enter the access token of the Matrix bot account.",
        ),
        (json!({ "homeserverUrl": address, "accessToken": "syt bot" }), bad_token),
        (json!({ "homeserverUrl": address, "accessToken": "syt\nbot" }), bad_token),
    ] {
        for route in ["/api/matrix/test", "/api/matrix/connect"] {
            let response = send_json(&router, Method::POST, route, &headers, &entered).await?;
            assert_eq!(
                (response.status, response.json()?),
                (StatusCode::BAD_REQUEST, json!({ "message": said })),
                "{route} with {entered}"
            );
        }
    }
    assert!(homeserver.asked.lock().is_empty());

    // Blanks around both, and a slash at the end of the address, are no mistake.
    let entered = json!({ "homeserverUrl": format!(" {address}/ "), "accessToken": " syt_bot " });
    let response = send_json(
        &router,
        Method::POST,
        "/api/matrix/test",
        &headers,
        &entered,
    )
    .await?;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.json()?["homeserverUrl"], json!(address));
    Ok(())
}

/// Another web server answers too, but names no account the token belongs to: it is no homeserver
/// (#19601).
#[tokio::test]
async fn an_address_that_names_no_matrix_account_is_not_connected() -> TestResult {
    let homeserver = ChatServer::start().await?;
    let router = common::router(Arc::new(PlatformDomainState::in_memory()));
    let (user, project) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let headers = user_headers(&user, &project);
    let entered = json!({ "homeserverUrl": homeserver.address, "accessToken": "syt_bot" });
    for route in ["/api/matrix/test", "/api/matrix/connect"] {
        for named in [json!(null), json!(""), json!("oneuptime"), json!(7)] {
            homeserver.name_the_bot(named.clone());
            let response = send_json(&router, Method::POST, route, &headers, &entered).await?;
            assert_eq!(
                (response.status, response.json()?),
                (
                    StatusCode::BAD_REQUEST,
                    json!({ "message": "The server at this address did not say which Matrix account the access token belongs to. Check that it is the address of your Matrix homeserver." })
                ),
                "{route} where {named} is named"
            );
        }
        homeserver.name_the_bot(json!("@oneuptime:matrix.example.com"));
        let response = send_json(&router, Method::POST, route, &headers, &entered).await?;
        assert_eq!(response.status, StatusCode::OK, "{:?}", response.json());
        assert_eq!(
            response.json()?["botUserId"],
            json!("@oneuptime:matrix.example.com")
        );
    }
    Ok(())
}
