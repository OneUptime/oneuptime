//! A message to a channel of a company's own Mattermost or Matrix server arrives, once, also when
//! that server is away for some seconds (#18130).
use crate::support::{read_request, refused_url, Answer, Captured, FakeServer};
use futures::future::try_join_all;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::workspace_bot_posts::{
    BotPost, BotPostResponse, PostBlock, WorkspaceBotPosts,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const TEAM: &str = "mmteamaaaaaaaaaaaaaaaaaaaa";

/// What a server that is away does: answers with this status, or cannot be reached.
const TROUBLES: [Option<u16>; 4] = [None, Some(429), Some(502), Some(503)];

/// What both servers answer to everything when they are there: the channel "ops", and the message.
fn there() -> Value {
    json!({
        "id": "mmpostaaaaaaaaaaaaaaaaaaaa",
        "name": "ops",
        "type": "O",
        "team_id": TEAM,
        "joined_rooms": ["!ops:example.com"],
        "event_id": "$event",
    })
}

fn is_message(path: &str) -> bool {
    path == "/api/v4/posts" || path.contains("/send/m.room.message/")
}

struct World {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let config = PgServiceConfig {
            encryption_secret: "servers-away-secret".to_string(),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        Ok(Some(Self {
            _db: db,
            pool,
            service: Arc::new(PgService::new(executor, config)),
        }))
    }

    /// A message to "ops" for a project of its own, whose server is at `base`.
    async fn post(&self, workspace: WorkspaceType, base: &str) -> TestResult<BotPostResponse> {
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Example', $2)"#,
        )
        .bind(project_id)
        .bind(format!("example-{}", project_id.simple()))
        .execute(&self.pool)
        .await?;
        let account = if workspace == WorkspaceType::Matrix {
            json!({ "homeserverUrl": base, "accessToken": "bot-token" })
        } else {
            json!({ "serverUrl": base, "accessToken": "bot-token", "teamId": TEAM })
        };
        let connection = json!({
            "projectId": project_id,
            "workspaceType": workspace.as_str(),
            "authToken": account.to_string(),
            "workspaceProjectId": workspace.as_str(),
            "miscData": {},
        });
        let connection = connection.as_object().cloned().unwrap_or_default();
        let table = find_table("WorkspaceProjectAuthToken").ok_or("no such table")?;
        self.service
            .create(table, connection, &InteractionProps::root(), Vec::new())
            .await?;

        let bots = WorkspaceBotPosts::new(self.pool.clone(), Arc::clone(&self.service))
            .with_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
                ..SsrfPolicy::default()
            });
        let blocks = [PostBlock::Markdown("Checkout is down".to_string())];
        let channels = ["ops".to_string()];
        let mut post = BotPost::new(workspace, &blocks);
        post.channel_names = &channels;
        Ok(bots.post(project_id, &post).await)
    }
}

#[tokio::test]
async fn a_message_arrives_once_when_the_server_is_away_for_three_seconds() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let away = Duration::from_secs(3);
    let mut posts = Vec::new();
    for workspace in [WorkspaceType::Mattermost, WorkspaceType::Matrix] {
        for trouble in TROUBLES {
            let (world, there) = (&world, Answer::json(200, &there()));
            posts.push(async move {
                let (posted, server) = if let Some(status) = trouble {
                    let trouble = Answer::new(status, "not now");
                    let server = FakeServer::away_for(away, trouble, there).await?;
                    (world.post(workspace, &server.base).await?, server)
                } else {
                    let refused = refused_url().await?;
                    let base = refused.to_string();
                    let starts = async {
                        tokio::time::sleep(away).await;
                        refused.start_server(vec![there])
                    };
                    let (posted, server) = tokio::join!(world.post(workspace, &base), starts);
                    (posted?, server?)
                };
                let case = format!("{}, {trouble:?}: {posted:?}", workspace.as_str());
                assert_eq!(posted.threads.len(), 1, "{case}");
                assert!(posted.errors.is_empty(), "{case}");
                let arrived = |it: &&Captured| is_message(&it.path) && it.answered.is_success();
                let messages = server.requests().iter().filter(arrived).count();
                assert_eq!(messages, 1, "{case}");
                TestResult::Ok(())
            });
        }
    }
    try_join_all(posts).await?;
    Ok(())
}

/// Mattermost would show a post that it was sent twice as two.
#[tokio::test]
async fn a_post_in_mattermost_goes_out_again_only_when_the_server_cannot_have_it() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let world = &world;
    let cases = [(429, 2), (503, 2), (500, 1), (502, 1), (504, 1)];
    try_join_all(cases.map(|(status, times)| async move {
        let there = Answer::json(200, &there());
        let trouble = Answer::new(status, "not now");
        let server = FakeServer::start(vec![there.clone(), trouble, there]).await?;
        let posted = world.post(WorkspaceType::Mattermost, &server.base).await?;
        let requests = server.requests();
        let messages = requests.iter().filter(|it| is_message(&it.path));
        assert_eq!(messages.count(), times, "{status}: {posted:?}");
        assert_eq!(posted.threads.len(), times - 1, "{status}: {posted:?}");
        TestResult::Ok(())
    }))
    .await?;
    Ok(())
}

/// A homeserver that takes the first message and breaks the connection off in place of its answer:
/// its base URL, and where each message came to.
async fn homeserver_that_breaks_off() -> std::io::Result<(String, Arc<Mutex<Vec<String>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let messages: Arc<Mutex<Vec<String>>> = Arc::default();
    let kept = Arc::clone(&messages);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let Some(head) = read_request(&mut stream).await else {
                continue;
            };
            let path = head.split(' ').nth(1).unwrap_or_default();
            if is_message(path) {
                let mut kept = kept.lock();
                kept.push(path.to_owned());
                if kept.len() == 1 {
                    continue;
                }
            }
            let body = there().to_string();
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(answer.as_bytes()).await;
        }
    });
    Ok((base, messages))
}

/// A homeserver knows a message by the id that it comes with: the same id twice is one message.
#[tokio::test]
async fn a_message_to_a_matrix_room_goes_out_again_under_its_id() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (base, messages) = homeserver_that_breaks_off().await?;
    let posted = world.post(WorkspaceType::Matrix, &base).await?;
    assert_eq!(posted.threads.len(), 1, "{posted:?}");
    let messages = messages.lock();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0], messages[1]);
    Ok(())
}
