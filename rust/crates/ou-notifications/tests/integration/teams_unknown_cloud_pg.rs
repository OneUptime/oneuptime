//! A server whose `MICROSOFT_TEAMS_CLOUD` names no Microsoft cloud (#18621). Messages, new
//! channels, the list of teams, on-call tags, invitations to connect an account and Microsoft
//! Teams meetings each say which setting to put right, and Microsoft is asked for nothing: a token
//! that is still good stays here too. A channel's own webhook says in its address where a message
//! goes, so it is still posted to, and links still open the commercial cloud's Teams.

use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::InteractionProps;
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy_set_as, THE_PROXY};
use ou_notifications::video_calls::{UnifiedVideoCallTokenStore, VideoCallProviderEndpoints};
use ou_notifications::workspace_ask_to_connect::{AskError, AskWorkspace, WorkspaceAskToConnect};
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_channel_links::teams_web_origin;
use ou_notifications::workspace_user_groups::{
    GroupWorkspace, ManagerError, Problem, TeamsAppCredentials, WorkspaceUserGroupManager,
    WorkspaceUserGroupSync,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::workspace_broken_posts_pg::{TestResult, World, TEAM};

const TEST: &str = "teams_unknown_cloud_pg::a_cloud_that_is_not_one_is_asked_for_nothing";

/// What is said everywhere of the setting that [`TEST`]'s server has.
const SENTENCE: &str = "MICROSOFT_TEAMS_CLOUD is \"gcc_hihg\", which names no Microsoft cloud. \
                        Set it to gcc, gcc-high or dod, or leave it unset for the commercial cloud.";

/// Whatever a server asks of Microsoft for a project that is connected, whose tokens are good
/// for another hour, is refused with [`SENTENCE`].
async fn nothing_is_asked() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let project = world.project("Acme").await?;
    world
        .connect(project, "MicrosoftTeams", "made.up.token")
        .await?;
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "authTokenExpiresAt" = now() + interval '1 hour'"#,
    )
    .execute(&world.pool)
    .await?;
    let posts = WorkspaceBotPosts::new(world.pool.clone(), Arc::clone(&world.service));
    let teams = WorkspaceType::MicrosoftTeams;
    let auth = posts.project_auth(project, teams).await?;
    let auth = auth.ok_or("the project is connected")?;

    // A message, in a channel by its name and in one by its id. Neither the channel nor the
    // project's connection is at fault.
    let blocks = [PostBlock::Markdown("Checkout is down".to_string())];
    let (names, ids) = (["ops".to_string()], ["19:ops@thread.tacv2".to_string()]);
    let post = BotPost {
        team_id: Some(TEAM),
        ..BotPost::new(teams, &blocks)
    };
    for post in [
        BotPost {
            channel_names: &names,
            ..post
        },
        BotPost {
            channel_ids: &ids,
            ..post
        },
    ] {
        let answer = posts.post(project, &post).await;
        assert!(answer.threads.is_empty(), "{answer:?}");
        assert_eq!(answer.errors.len(), 1, "{answer:?}");
        assert_eq!(answer.errors[0].error, SENTENCE);
        assert_eq!(answer.errors[0].refusal, None);
    }

    // A channel of a record's own, and the teams to choose from.
    let opened = posts
        .create_channel(project, teams, &auth, "Checkout", false, Some(TEAM))
        .await;
    assert_eq!(
        opened.err().map(|refused| refused.reason).as_deref(),
        Some(SENTENCE)
    );
    assert_eq!(
        posts.refresh_teams(project, &auth).await,
        Err(SENTENCE.to_string())
    );

    // The tags of who is on call: as they are kept in step, and as the settings offer them.
    let tags = WorkspaceUserGroupSync::new(world.pool.clone(), Arc::clone(&world.service))
        .with_teams(posts.teams_client().clone(), TeamsAppCredentials::default());
    let connection = auth.teams_connection(&project.to_string());
    let refused = tags.teams().access_token(&connection).await;
    let refused = refused.err().ok_or("no token goes out")?;
    assert_eq!(refused.problem, Problem::Refused);
    assert_eq!(refused.detail.as_deref(), SENTENCE.strip_suffix('.'));
    let offered = WorkspaceUserGroupManager::new(&tags)
        .available(
            GroupWorkspace::MicrosoftTeams,
            Some(TEAM),
            project,
            &InteractionProps::root(),
        )
        .await;
    let said = format!("Microsoft Teams refused: {SENTENCE}");
    assert_eq!(offered, Err(ManagerError::BadData(said)));

    // An invitation to connect one's account.
    let cache = Arc::new(LocalCacheBackend::new(10));
    let service = Arc::clone(&world.service);
    let invited = WorkspaceAskToConnect::new(world.pool.clone(), service, cache.clone(), cache)
        .start(project, AskWorkspace::MicrosoftTeams, Uuid::new_v4())
        .await;
    assert_eq!(invited.err(), Some(AskError::Refused(SENTENCE.to_string())));

    // A meeting, by an account that signed in and by an app of the project's own.
    let now = Utc::now();
    let account = Uuid::new_v4();
    let signed_in = json!({
        "accessToken": "made-up-token", "refreshToken": "made-up-refresh-token",
        "accessTokenExpiresAt": (now + Duration::hours(1)).to_rfc3339(),
    });
    sqlx::query(
        r#"INSERT INTO "VideoCallConnection" ("_id", "version", "projectId", "name", "provider",
               "authMethod", "secrets")
           VALUES ($1, 1, $2, 'Meetings', 'MicrosoftTeams', 'OAuth', $3)"#,
    )
    .bind(account)
    .bind(project)
    .bind(signed_in.to_string())
    .execute(&world.pool)
    .await?;
    let endpoints = VideoCallProviderEndpoints::from_env();
    let meetings = UnifiedVideoCallTokenStore::new(endpoints, "made-up-secret", None);
    let by_account = meetings
        .get_access_token(&world.pool, account, Some(project), now)
        .await;
    let app: Map<String, Value> = Map::from_iter(
        [
            ("tenantId", "tenant-1"),
            ("clientId", "app-1"),
            ("clientSecret", "made-up-app-secret"),
        ]
        .map(|(name, value)| (name.to_string(), json!(value))),
    );
    let by_app = meetings
        .get_app_credentials_access_token("MicrosoftTeams", &app, &app, now)
        .await;
    for token in [by_account, by_app] {
        let why = token.err().map(|refused| refused.to_string());
        assert_eq!(why.as_deref(), Some(SENTENCE));
    }

    // What needs no cloud: a channel's own webhook, and a link.
    let mut webhooks = posts.teams_client().clone();
    webhooks.retry_max_attempts = 0;
    let address = "https://example.webhook.office.com/webhookb2/not-a-token";
    let posted = webhooks
        .send_incoming_webhook(address, "Checkout is down", "Since 10:00")
        .await;
    let not_posted = posted.err().map(|error| error.to_string());
    assert!(
        not_posted
            .as_deref()
            .is_some_and(|why| why.contains("the outbound proxy")),
        "{not_posted:?}"
    );
    assert_eq!(teams_web_origin(), "https://teams.microsoft.com");
    Ok(())
}

#[tokio::test]
async fn a_cloud_that_is_not_one_is_asked_for_nothing() -> TestResult {
    if is_behind_a_proxy() {
        return nothing_is_asked().await;
    }
    let _database = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::PG_URL_VAR)?);
    let settings = [
        ("HTTPS_PROXY", THE_PROXY),
        ("HTTP_PROXY", THE_PROXY),
        ("MICROSOFT_TEAMS_CLOUD", " gcc_hihg "),
        ("MICROSOFT_TEAMS_APP_CLIENT_ID", "app-1"),
        ("MICROSOFT_TEAMS_APP_CLIENT_SECRET", "made-up-app-secret"),
    ];
    let (asked, _) = run_behind_a_proxy_set_as(TEST, &settings).await?;
    assert_eq!(asked, ["CONNECT example.webhook.office.com:443"]);
    Ok(())
}
