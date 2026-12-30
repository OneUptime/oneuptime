//! A project has one connection to each chat tool (#18628). Another Mattermost server is refused
//! and changes nothing; connecting the same one again gives the connection its new token and takes
//! "Not working" away; two people who press Connect at the same moment make one connection.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use ou_domain_platform::state::PlatformConfig;
use ou_domain_platform::testing::ensure_project;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use tokio::sync::Barrier;
use uuid::Uuid;

use super::hooked_platform::HookedPlatform;
use super::matrix_answers_pg::ChatServer;
use super::r2_t3_p0_security_matrix::EnvVarGuard;
use crate::common::{send_json, user_headers, TestResult};

const OPS: &str = "ops00000000000000000000001";
const PLATFORM: &str = "platform000000000000000001";
const ELSEWHERE: &str = "elsewhere00000000000000001";

/// What the older connections of a project are taken away with, once, as the server is updated.
const KEEP_THE_NEWEST: &str =
    include_str!("../../../ou-db-pg/migrations/1809358400000-KeepOneConnectionPerChatTool.sql");

/// Servers on this machine may be asked for as long as these live.
fn this_machine_is_reachable() -> [EnvVarGuard; 2] {
    [
        EnvVarGuard::set("ALLOW_PRIVATE_NETWORK_WEBHOOKS", "true"),
        EnvVarGuard::set("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1"),
    ]
}

/// The address of a server on this machine that answers as `routes` say.
async fn serve(routes: Router) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move { axum::serve(listener, routes).await });
    Ok(address)
}

/// A Mattermost server whose bot is in `teams`. It lists them once `asked` have asked.
async fn mattermost(
    teams: &Arc<Mutex<Vec<&'static str>>>,
    asked: &Arc<Barrier>,
) -> TestResult<String> {
    let (teams, asked) = (Arc::clone(teams), Arc::clone(asked));
    let bot =
        json!({ "id": "bot00000000000000000000001", "username": "oneuptime", "is_bot": true });
    serve(
        Router::new()
            .route("/api/v4/users/me", get(move || async move { Json(bot) }))
            .route(
                "/api/v4/users/me/teams",
                get(move || {
                    let listed: Vec<Value> = teams
                        .lock()
                        .iter()
                        .map(|id| json!({ "id": id, "name": id, "display_name": id }))
                        .collect();
                    async move {
                        asked.wait().await;
                        Json(listed)
                    }
                }),
            ),
    )
    .await
}

/// A project and the owner who connects it.
struct Project {
    pool: PgPool,
    id: Uuid,
    owner: String,
    router: Router,
}

impl Project {
    async fn start(pool: &PgPool) -> TestResult<Self> {
        let id = Uuid::new_v4();
        ensure_project(pool, id).await?;
        Ok(Self {
            pool: pool.clone(),
            id,
            owner: Uuid::new_v4().to_string(),
            router: HookedPlatform::over(pool)?.router,
        })
    }

    /// What `route` answers the owner who sends `entered`.
    async fn send(&self, route: &str, entered: &Value) -> TestResult<(StatusCode, Value)> {
        let project = self.id.to_string();
        let headers = user_headers(&self.owner, &project);
        let answer = send_json(&self.router, Method::POST, route, &headers, entered).await?;
        Ok((answer.status, answer.json()?))
    }

    /// Connects it to the Mattermost server at `address`, with `team` as its default.
    async fn connect(
        &self,
        address: &str,
        token: &str,
        team: &str,
    ) -> TestResult<(StatusCode, Value)> {
        let entered = json!({ "serverUrl": address, "accessToken": token, "teamId": team });
        self.send("/api/mattermost/connect", &entered).await
    }

    /// Its live connections, whole.
    async fn connections(&self) -> TestResult<Vec<Value>> {
        Ok(sqlx::query_scalar(
            r#"SELECT to_jsonb(kept) FROM "WorkspaceProjectAuthToken" AS kept
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The one connection it has.
    async fn connection(&self) -> TestResult<Value> {
        let mut connections = self.connections().await?;
        assert_eq!(connections.len(), 1, "{connections:?}");
        Ok(connections.remove(0))
    }

    /// The chat tool refused a post: the connection is marked as not working.
    async fn refuse_a_post(&self) -> TestResult {
        sqlx::query(
            r#"UPDATE "WorkspaceProjectAuthToken"
               SET "brokenSince" = NOW(), "brokenReason" = 'The bot was deactivated.'
               WHERE "projectId" = $1"#,
        )
        .bind(self.id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

/// The token kept in `connection`, as the chat tool gave it.
fn token_of(connection: &Value) -> TestResult<Value> {
    let kept = connection["authToken"].as_str().unwrap_or_default();
    let secret = PlatformConfig::default().encryption_secret;
    let opened: Value = serde_json::from_str(
        &ou_crypto::decrypt_strict(kept, &secret).ok_or("not encrypted with this secret")?,
    )?;
    Ok(opened["accessToken"].clone())
}

#[tokio::test]
async fn a_project_is_connected_to_one_mattermost_server() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let _reachable = this_machine_is_reachable();
    let at_once = Arc::new(Barrier::new(1));
    let teams = Arc::new(Mutex::new(vec![OPS, PLATFORM]));
    let ours = mattermost(&teams, &at_once).await?;
    let another = mattermost(&Arc::new(Mutex::new(vec![ELSEWHERE])), &at_once).await?;
    let project = Project::start(&pool).await?;

    let (status, answer) = project.connect(&ours, "first-token", OPS).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    project.refuse_a_post().await?;
    let first = project.connection().await?;

    // Another server is refused, and the connection is as it was.
    let refused = "This OneUptime project is already connected to a different Mattermost workspace. Disconnect the existing Mattermost connection in Project Settings before connecting a new one.";
    assert_eq!(
        project.connect(&another, "other-token", ELSEWHERE).await?,
        (StatusCode::BAD_REQUEST, json!({ "message": refused }))
    );
    assert_eq!(project.connection().await?, first);

    // The same server again, with a new token and another default team: it works at once.
    let (status, answer) = project.connect(&ours, "second-token", PLATFORM).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let again = project.connection().await?;
    assert_eq!(again["_id"], first["_id"]);
    assert_eq!(again["workspaceProjectId"], json!(OPS));
    assert_eq!(again["miscData"]["teamId"], json!(PLATFORM));
    assert_eq!(token_of(&again)?, json!("second-token"));
    assert_eq!(
        (&again["brokenSince"], &again["brokenReason"]),
        (&Value::Null, &Value::Null)
    );

    // It is the same server when it has moved to a new address, and when the bot has left the team
    // that the project was connected with.
    let moved = mattermost(&teams, &at_once).await?;
    let (status, answer) = project.connect(&moved, "third-token", PLATFORM).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    teams.lock().retain(|team| *team != OPS);
    let (status, answer) = project.connect(&moved, "fourth-token", PLATFORM).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let last = project.connection().await?;
    assert_eq!(last["_id"], first["_id"]);
    assert_eq!(last["workspaceProjectId"], json!(OPS));
    assert_eq!(last["miscData"]["serverUrl"], json!(moved));
    assert_eq!(token_of(&last)?, json!("fourth-token"));
    Ok(())
}

#[tokio::test]
async fn two_people_who_connect_at_the_same_moment_make_one_connection() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let _reachable = this_machine_is_reachable();
    let both_asked = Arc::new(Barrier::new(2));
    let one = mattermost(&Arc::new(Mutex::new(vec![OPS])), &both_asked).await?;
    let other = mattermost(&Arc::new(Mutex::new(vec![ELSEWHERE])), &both_asked).await?;

    // Both to the same server.
    let project = Project::start(&pool).await?;
    let (first, second) = tokio::join!(
        project.connect(&one, "token-of-ada", OPS),
        project.connect(&one, "token-of-bob", OPS),
    );
    assert_eq!((first?.0, second?.0), (StatusCode::OK, StatusCode::OK));
    project.connection().await?;

    // Each to another one: the one who came first is connected.
    let project = Project::start(&pool).await?;
    let (first, second) = tokio::join!(
        project.connect(&one, "token-of-ada", OPS),
        project.connect(&other, "token-of-bob", ELSEWHERE),
    );
    let mut answered = [first?.0, second?.0];
    answered.sort();
    assert_eq!(answered, [StatusCode::OK, StatusCode::BAD_REQUEST]);
    project.connection().await?;
    Ok(())
}

#[tokio::test]
async fn matrix_connected_again_works_at_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let homeserver = ChatServer::start().await?;
    let project = Project::start(&pool).await?;
    for token in ["syt_first", "syt_second"] {
        let entered = json!({ "homeserverUrl": homeserver.address, "accessToken": token });
        let (status, answer) = project.send("/api/matrix/connect", &entered).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let connection = project.connection().await?;
        assert_eq!(token_of(&connection)?, json!(token));
        assert_eq!(
            (&connection["brokenSince"], &connection["brokenReason"]),
            (&Value::Null, &Value::Null)
        );
        project.refuse_a_post().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_mattermost_server_that_is_not_reached_is_told_in_the_guides_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let _reachable = this_machine_is_reachable();
    let project = Project::start(&pool).await?;
    let website = serve(Router::new()).await?;
    for (entered, said) in [
        (
            json!({ "serverUrl": " ", "accessToken": "a-token" }),
            "Please enter the address of your Mattermost server, for example https://chat.example.com.",
        ),
        (
            json!({ "serverUrl": website, "accessToken": "" }),
            "Please enter the access token of the Mattermost bot account.",
        ),
        (
            json!({ "serverUrl": website, "accessToken": "a token" }),
            "The Mattermost access token is not valid. Copy the token Mattermost showed when you created it for the bot account.",
        ),
        (
            json!({ "serverUrl": website, "accessToken": "a-token" }),
            "OneUptime could not reach the Mattermost server: it answered 404 Not Found.",
        ),
        // Typed without https://, as it is said out loud.
        (
            json!({ "serverUrl": "chat.example.invalid", "accessToken": "a-token" }),
            "OneUptime could not reach the Mattermost server: Mattermost server address ",
        ),
    ] {
        for route in ["/api/mattermost/teams", "/api/mattermost/connect"] {
            let (status, answer) = project.send(route, &entered).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let told = answer["message"].as_str().unwrap_or_default();
            assert!(told.starts_with(said), "{route} with {entered}: {told}");
        }
    }
    assert_eq!(project.connections().await?, Vec::<Value>::new());
    Ok(())
}

#[tokio::test]
async fn of_two_connections_to_a_chat_tool_the_newest_is_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::start(&pool).await?;
    let neighbour = Project::start(&pool).await?;
    for (project, tool, server, days_ago) in [
        (&project, "Mattermost", "newest", 1),
        (&project, "Mattermost", "oldest", 3),
        (&project, "Mattermost", "older", 2),
        (&project, "Slack", "slack", 9),
        (&neighbour, "Mattermost", "neighbour", 9),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("version", "projectId", "authToken",
                   "workspaceType", "workspaceProjectId", "miscData", "createdAt")
               VALUES (1, $1, 'a-token', $2, $3, '{}', NOW() - make_interval(days => $4))"#,
        )
        .bind(project.id)
        .bind(tool)
        .bind(server)
        .bind(days_ago)
        .execute(&pool)
        .await?;
    }
    sqlx::raw_sql(KEEP_THE_NEWEST).execute(&pool).await?;
    let kept: Vec<String> = sqlx::query_scalar(
        r#"SELECT "workspaceProjectId" FROM "WorkspaceProjectAuthToken"
           WHERE "deletedAt" IS NULL ORDER BY "workspaceProjectId""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(kept, ["neighbour", "newest", "slack"]);
    Ok(())
}
