//! "Send Test" beside a channel or a chat in Project Settings goes the way a notification goes
//! there. It arrives where notifications arrive, and says who sent it. Where a notification would
//! not arrive, it says why. Notification Logs keeps both.
use super::workspace_routes::{insert_person, insert_team};
use crate::common::{self, send, send_json, user_headers, TestResult};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::{Json, Router};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_http_kit::ssrf::{AllowlistEntry, SsrfPolicy};
use ou_notifications::teams::fake_microsoft::FakeMicrosoft;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tokio::net::TcpListener;
use uuid::Uuid;

/// A team in Microsoft Teams with the app, a channel of it, and one it shares with another
/// organization.
const TEAM: &str = "team-of-acme";
const OPS: &str = "19:ops@thread.tacv2";
const PARTNERS: &str = "19:partners@thread.tacv2";
/// A team without the app, and a channel of it.
const SALES: &str = "team-of-sales";
const LEADS: &str = "19:leads@thread.tacv2";
/// A chat with the app.
const CHAT: &str = "19:on-call@thread.v2";

/// A public channel in Mattermost that the bot has yet to join, and a private one nobody added it
/// to.
const ALERTS: &str = "alerts00000000000000000001";
const WAR_ROOM: &str = "warroom0000000000000000001";
const POST: &str = "post0000000000000000000001";

const TEAMS_CHANNEL: &str = "/api/microsoft-teams/channels/test";
const TEAMS_CHAT: &str = "/api/microsoft-teams/chats/test";
const MATTERMOST_CHANNEL: &str = "/api/mattermost/channels/test";
const SLACK_CHANNEL: &str = "/api/slack/channels/test";

/// A Mattermost server of a test's own, whose bot posts only in the channels it is in.
#[derive(Clone, Default)]
struct Mattermost {
    joined: Arc<Mutex<Vec<String>>>,
    posts: Arc<Mutex<Vec<Value>>>,
}

async fn answer_the_bot(
    State(mattermost): State<Mattermost>,
    uri: Uri,
    body: Bytes,
) -> (StatusCode, Json<Value>) {
    let sent: Value = serde_json::from_slice(&body).unwrap_or_default();
    let refused = |status: StatusCode, id: &str| (status, Json(json!({ "id": id, "message": "" })));
    let path = uri.path().trim_start_matches("/api/v4/");
    let answer = match path.split('/').collect::<Vec<_>>()[..] {
        ["users", "me"] => json!({ "id": "bot00000000000000000000001" }),
        ["channels", ALERTS] => json!({ "id": ALERTS, "name": "alerts", "type": "O" }),
        ["channels", WAR_ROOM] => json!({ "id": WAR_ROOM, "name": "war-room", "type": "P" }),
        ["channels", channel, "members"] => {
            mattermost.joined.lock().push(channel.to_owned());
            sent
        }
        ["posts"] => {
            let joined = mattermost.joined.lock().clone();
            if !joined
                .iter()
                .any(|channel| sent["channel_id"] == channel.as_str())
            {
                return refused(StatusCode::FORBIDDEN, "api.context.permissions.app_error");
            }
            mattermost.posts.lock().push(sent);
            json!({ "id": POST })
        }
        _ => return refused(StatusCode::NOT_FOUND, "app.channel.get.existing.app_error"),
    };
    (StatusCode::OK, Json(answer))
}

/// A project connected to its organization in Microsoft Teams, to a Mattermost server, and to
/// Slack without a bot. Ada owns it.
struct Acme {
    pool: PgPool,
    project: Uuid,
    ada: Uuid,
    microsoft: FakeMicrosoft,
    mattermost: Mattermost,
    app: Router,
}

impl Acme {
    async fn start(pool: PgPool) -> TestResult<Self> {
        let microsoft = FakeMicrosoft::start().await?;
        let mattermost = Mattermost::default();
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let server = format!("http://{}", listener.local_addr()?);
        let answers = Router::new()
            .fallback(answer_the_bot)
            .with_state(mattermost.clone());
        tokio::spawn(async move { axum::serve(listener, answers).await });

        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let team = insert_team(&pool, project, "Owners").await?;
        let ada = insert_person(
            &pool,
            project,
            Some(team),
            true,
            "Ada Lovelace",
            "ada@example.com",
        )
        .await?;

        let config = PlatformConfig::default();
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: config.encryption_secret.clone(),
                ..PgServiceConfig::default()
            },
        ));
        let on_this_machine = SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        };
        let posts = WorkspaceBotPosts::new(pool.clone(), service)
            .with_teams_client(microsoft.client())
            .with_teams_app(FakeMicrosoft::app())
            .with_ssrf_policy(on_this_machine);
        let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
        let state = PlatformDomainState::with_components(
            config,
            store,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_workspace_bot_posts(posts);
        let acme = Self {
            app: common::router(Arc::new(state)),
            pool,
            project,
            ada,
            microsoft,
            mattermost,
        };

        let teams = json!({
            "botId": "bot-of-the-server",
            "installedTeams": {
                TEAM: { "id": TEAM, "graphTeamId": TEAM, "name": "Acme", "serviceUrl": acme.microsoft.address() },
            },
            "availableChats": {
                CHAT: { "id": CHAT, "name": "On-call", "serviceUrl": acme.microsoft.address() },
            },
        });
        acme.connect("MicrosoftTeams", "tenant-of-acme", "graph", &teams)
            .await?;
        let bot = json!({ "serverUrl": server, "accessToken": "token-of-the-bot" }).to_string();
        acme.connect("Mattermost", "team", &bot, &json!({})).await?;
        acme.connect(
            "Slack",
            "T0ACME",
            "xoxb-acme",
            &json!({ "teamId": "T0ACME" }),
        )
        .await?;
        for (team, channels) in [
            (
                TEAM,
                vec![(OPS, "Ops", "standard"), (PARTNERS, "Partners", "shared")],
            ),
            (SALES, vec![(LEADS, "Leads", "standard")]),
        ] {
            let mut listed = Vec::new();
            for (id, name, membership) in channels {
                let channel =
                    json!({ "id": id, "displayName": name, "membershipType": membership });
                let path = format!("/v1.0/teams/{team}/channels/{id}");
                acme.microsoft.answers(&path, channel.clone());
                listed.push(channel);
            }
            let path = format!("/v1.0/teams/{team}/channels");
            acme.microsoft.answers(&path, json!({ "value": listed }));
        }
        let apps = format!("/v1.0/teams/{SALES}/installedApps");
        acme.microsoft.answers(&apps, json!({ "value": [] }));
        Ok(acme)
    }

    async fn connect(
        &self,
        workspace: &str,
        organization: &str,
        token: &str,
        misc_data: &Value,
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("version", "projectId", "workspaceType",
                   "workspaceProjectId", "authToken", "miscData")
               VALUES (1, $1, $2, $3, $4, $5)"#,
        )
        .bind(self.project)
        .bind(workspace)
        .bind(organization)
        .bind(token)
        .bind(misc_data)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Ada presses "Send Test".
    async fn test(&self, route: &str, asked: &Value) -> TestResult<(StatusCode, Value)> {
        let (ada, project) = (self.ada.to_string(), self.project.to_string());
        let headers = user_headers(&ada, &project);
        let answer = send_json(&self.app, Method::POST, route, &headers, asked).await?;
        Ok((answer.status, answer.json()?))
    }

    /// Why Ada's test is refused.
    async fn refused(&self, route: &str, asked: &Value) -> TestResult<String> {
        let (status, answer) = self.test(route, asked).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{route} {asked}: {answer}");
        let said = answer["message"].as_str();
        Ok(said.ok_or("a refusal without words")?.to_owned())
    }

    /// What Notification Logs says of Ada's tests: where each went, in which thread, and what
    /// became of it.
    async fn logged(&self) -> TestResult<Vec<Value>> {
        let rows = sqlx::query_scalar(
            r#"SELECT jsonb_build_array("workspaceType", "channelId", "channelName", "threadId",
                   "status", "statusMessage")
               FROM "WorkspaceNotificationLog"
               WHERE "projectId" = $1 AND "userId" = $2 AND "actionType" = 'SendMessage'
               ORDER BY "createdAt""#,
        );
        let rows = rows.bind(self.project).bind(self.ada);
        Ok(rows.fetch_all(&self.pool).await?)
    }

    /// Whether anything was posted anywhere.
    fn has_posted(&self) -> bool {
        let in_teams = [OPS, PARTNERS, LEADS, CHAT].map(|place| self.microsoft.posted_in(place));
        !in_teams.iter().all(Vec::is_empty) || !self.mattermost.posts.lock().is_empty()
    }
}

#[tokio::test]
async fn a_test_arrives_where_notifications_arrive() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    for (route, asked) in [
        (
            TEAMS_CHANNEL,
            json!({ "teamId": TEAM, "channelId": format!(" {OPS} ") }),
        ),
        (TEAMS_CHAT, json!({ "chatId": CHAT })),
        // The bot joins a public channel, as it does for a notification.
        (MATTERMOST_CHANNEL, json!({ "channelId": ALERTS })),
    ] {
        let answer = acme.test(route, &asked).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})), "{route}");
    }
    let in_mattermost = acme.mattermost.posts.lock().clone();
    for (posts, place) in [
        (acme.microsoft.posted_in(OPS), "channel"),
        (acme.microsoft.posted_in(CHAT), "chat"),
        (in_mattermost, "channel"),
    ] {
        assert_eq!(posts.len(), 1, "{posts:?}");
        let message = posts[0].to_string();
        for words in [
            "This is a test notification sent from the OneUptime project **Acme** by ".to_owned(),
            "Ada Lovelace".to_owned(),
            format!("OneUptime can post notifications to this {place}. No action is needed."),
        ] {
            assert!(message.contains(&words), "{words} in {message}");
        }
    }
    let sent = "Test notification sent from Project Settings";
    assert_eq!(
        acme.logged().await?,
        [
            json!(["MicrosoftTeams", OPS, "Ops", "activity-1", "Success", sent]),
            json!([
                "MicrosoftTeams",
                CHAT,
                "On-call",
                "activity-2",
                "Success",
                sent
            ]),
            json!(["Mattermost", ALERTS, "alerts", POST, "Success", sent]),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_test_that_does_not_arrive_says_why() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;

    // What names no channel and no chat of the project is refused before anything is sent.
    let nowhere = "Please choose a channel or a chat to send the test notification to.";
    let not_in_the_team = "This channel was not found in the selected team. It may have been renamed or deleted, or it may be a shared channel, which Microsoft Teams does not let bots post in. Click Refresh Channels and try again.";
    for (route, asked, why) in [
        (TEAMS_CHANNEL, json!({ "teamId": TEAM }), nowhere),
        (TEAMS_CHAT, json!({ "chatId": "  " }), nowhere),
        (MATTERMOST_CHANNEL, json!({ "channelId": 7 }), nowhere),
        (
            MATTERMOST_CHANNEL,
            json!({ "channelId": "alerts" }),
            "The Mattermost channel id is not valid.",
        ),
        (
            TEAMS_CHANNEL,
            json!({ "channelId": OPS }),
            "Please select the team this channel belongs to.",
        ),
        (
            TEAMS_CHANNEL,
            json!({ "teamId": TEAM, "channelId": PARTNERS }),
            not_in_the_team,
        ),
        (
            TEAMS_CHANNEL,
            json!({ "teamId": TEAM, "channelId": LEADS }),
            not_in_the_team,
        ),
        (
            TEAMS_CHANNEL,
            json!({ "teamId": "team-of-somebody-else", "channelId": OPS }),
            "Could not load the channels of the selected team from Microsoft Teams. ",
        ),
    ] {
        let said = acme.refused(route, &asked).await?;
        assert!(said.starts_with(why), "{asked}: {said}");
    }
    assert_eq!(acme.logged().await?, Vec::<Value>::new());

    // A place the bot cannot post in is told of as Notification Logs tells of a notification.
    for (route, asked, place, why) in [
        (
            TEAMS_CHANNEL,
            json!({ "teamId": SALES, "channelId": LEADS }),
            "\"Leads\"",
            "The OneUptime app is not installed in the Microsoft Teams team that owns \"Leads\".",
        ),
        (
            TEAMS_CHAT,
            json!({ "chatId": "19:elsewhere@thread.v2" }),
            "\"19:elsewhere@thread.v2\"",
            "This chat is not connected to OneUptime. Please add the OneUptime app to the chat in Microsoft Teams and try again.",
        ),
        (
            MATTERMOST_CHANNEL,
            json!({ "channelId": WAR_ROOM }),
            "~war-room",
            "OneUptime's bot is not a member of the private Mattermost channel war-room. Add the bot to the channel in Mattermost, then try again.",
        ),
        (
            SLACK_CHANNEL,
            json!({ "channelId": "C0GENERAL" }),
            "#C0GENERAL",
            "OneUptime cannot post in Slack with this project's connection. Please ask a Project Admin to reconnect Slack in Project Settings > Workspace > Slack.",
        ),
    ] {
        let said = acme.refused(route, &asked).await?;
        let because = said.strip_prefix(&format!(
            "Could not send the test notification to {place}. "
        ));
        let because = because.ok_or_else(|| format!("{place}: {said}"))?;
        assert!(because.starts_with(why), "{place}: {because}");
        // As much of it as a row holds.
        let kept: String = because.chars().take(500).collect();
        let logged = acme.logged().await?;
        let last = logged.last().ok_or("a test that is not in Notification Logs")?;
        assert_eq!((&last[4], &last[5]), (&json!("Error"), &json!(kept)));
    }
    assert_eq!(acme.logged().await?.len(), 4);
    assert!(!acme.has_posted());

    // A project that is not connected is told to connect.
    sqlx::query(r#"UPDATE "WorkspaceProjectAuthToken" SET "deletedAt" = NOW()"#)
        .execute(&acme.pool)
        .await?;
    for (route, asked, workspace) in [
        (
            TEAMS_CHANNEL,
            json!({ "teamId": TEAM, "channelId": OPS }),
            "Microsoft Teams",
        ),
        (TEAMS_CHAT, json!({ "chatId": CHAT }), "Microsoft Teams"),
        (
            MATTERMOST_CHANNEL,
            json!({ "channelId": ALERTS }),
            "Mattermost",
        ),
        (SLACK_CHANNEL, json!({ "channelId": "C0GENERAL" }), "Slack"),
    ] {
        assert_eq!(
            acme.refused(route, &asked).await?,
            format!("This project is not connected to {workspace}. Please go to Project Settings and connect {workspace} first.")
        );
    }
    Ok(())
}

/// Microsoft Teams lets no bot post in a shared channel.
#[tokio::test]
async fn the_channels_of_a_team_are_those_the_bot_can_post_in() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let acme = Acme::start(pool).await?;
    let (ada, project) = (acme.ada.to_string(), acme.project.to_string());
    let route = format!("/api/microsoft-teams/channels?teamId={TEAM}");
    let headers = user_headers(&ada, &project);
    let listed = send(&acme.app, Method::GET, &route, &headers, None).await?;
    assert_eq!(
        (listed.status, listed.json()?),
        (
            StatusCode::OK,
            json!({ "channels": [{ "id": OPS, "name": "Ops" }] })
        )
    );
    Ok(())
}
