//! A monitor's new owner, as the app composes its hooks (`ou_app::database::register_model_hooks`)
//! with the live workspace engine (`ou_notifications::workspace_messaging::LiveWorkspaceMessaging`)
//! against a fake Slack, over a fresh copy of Node's baseline (`OU_TEST_PG_URL`; skipped without
//! it): the feed entry is posted to the monitor's channels and to the channel a rule names, and
//! the new owner is invited to the channel whose rule invites owners, and to no other (#14522).

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::routing::post;
use axum::{Json, Router};
use ou_app::database::{register_model_hooks, workflow_hook_deps};
use ou_config::EnvSource;
use ou_db_pg::workspace_messaging::{WorkspaceMessaging, WorkspaceMessagingRelay};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::ModelHookDeps;
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_messaging::LiveWorkspaceMessaging;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;

use crate::support::TestResult;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const MONITOR: &str = "22222222-2222-4222-8222-222222222222";
const STATUS: &str = "23232323-2323-4232-8232-232323232323";
const ADA: &str = "a0000000-0000-4000-8000-000000000001";
const BO: &str = "a0000000-0000-4000-8000-000000000002";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
/// The rule that opened the monitor's `C_MONITOR`, which invites its owners.
const INVITING_RULE: &str = "44444444-4444-4444-8444-444444444441";
/// The rule that opened the monitor's `C_QUIET`, which does not.
const QUIET_RULE: &str = "44444444-4444-4444-8444-444444444442";

/// What the fake Slack was asked: the method, and the request's body.
type SlackCalls = Arc<Mutex<Vec<(String, Value)>>>;

/// A fake Slack Web API that answers every method and keeps what it was asked.
async fn fake_slack() -> TestResult<(String, SlackCalls)> {
    let calls: SlackCalls = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route(
            "/api/{method}",
            post(
                |Path(method): Path<String>, State(calls): State<SlackCalls>, body: Bytes| async move {
                    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    calls.lock().push((method.clone(), parsed.clone()));
                    match method.as_str() {
                        "chat.postMessage" => Json(json!({
                            "ok": true,
                            "ts": "1700000000.000100",
                            "channel": parsed["channel"],
                        })),
                        // The workspace's channels, of which "general" is the one a rule names.
                        "conversations.list" => Json(json!({
                            "ok": true,
                            "channels": [{ "id": "C_GENERAL", "name": "general" }],
                        })),
                        _ => Json(json!({"ok": true})),
                    }
                },
            ),
        )
        .with_state(Arc::clone(&calls));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{address}/api"), calls))
}

async fn execute(pool: &sqlx::PgPool, sql: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(())
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Bo, the project's owner, as a request of theirs is made.
fn bo() -> InteractionProps {
    let mut props = InteractionProps::for_user(BO, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The calls of `method` the fake Slack has had, waiting up to ten seconds for `count` of them.
async fn calls_of(calls: &SlackCalls, method: &str, count: usize) -> Vec<Value> {
    let mut found = Vec::new();
    for _ in 0..100 {
        found = calls
            .lock()
            .iter()
            .filter(|(called, _)| called == method)
            .map(|(_, body)| body.clone())
            .collect();
        if found.len() >= count {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    found
}

#[tokio::test]
async fn a_monitor_s_new_owner_is_posted_to_its_channels_and_invited_to_them() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (slack_api, calls) = fake_slack().await?;
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{ADA}', 1, 'Ada Lovelace', 'ada@example.com', 'ada')"),
        format!("INSERT INTO \"User\" (_id, version, name, email, slug) VALUES ('{BO}', 1, 'Bo Owner', 'bo@example.com', 'bo')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{ADA}', true)"),
        format!("INSERT INTO \"TeamMember\" (version, \"projectId\", \"teamId\", \"userId\", \"hasAcceptedInvitation\") VALUES (1, '{PROJECT}', '{TEAM}', '{BO}', true)"),
        format!("INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) VALUES ('{STATUS}', 1, '{PROJECT}', 'Operational', 'operational', '#00ff00', 1)"),
        format!("INSERT INTO \"Monitor\" (_id, version, \"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\", \"postUpdatesToWorkspaceChannels\") VALUES ('{MONITOR}', 1, '{PROJECT}', 'API', 'api', 'Manual', '{STATUS}', '[{{\"workspaceType\": \"Slack\", \"id\": \"C_MONITOR\", \"name\": \"monitor-api\", \"notificationRuleId\": \"{INVITING_RULE}\"}}, {{\"workspaceType\": \"Slack\", \"id\": \"C_QUIET\", \"name\": \"monitor-api-quiet\", \"notificationRuleIds\": [\"{QUIET_RULE}\"]}}]'::jsonb)"),
        format!("INSERT INTO \"WorkspaceNotificationRule\" (_id, version, \"projectId\", name, \"eventType\", \"workspaceType\", \"notificationRule\") VALUES ('{INVITING_RULE}', 1, '{PROJECT}', 'A channel with its owners', 'Monitor', 'Slack', '{{\"shouldCreateNewChannel\": true, \"shouldInviteOwnersToNewChannel\": true}}'::jsonb)"),
        format!("INSERT INTO \"WorkspaceNotificationRule\" (_id, version, \"projectId\", name, \"eventType\", \"workspaceType\", \"notificationRule\") VALUES ('{QUIET_RULE}', 1, '{PROJECT}', 'A channel without them', 'Monitor', 'Slack', '{{\"shouldCreateNewChannel\": true, \"shouldInviteOwnersToNewChannel\": false}}'::jsonb)"),
        format!("INSERT INTO \"WorkspaceNotificationRule\" (_id, version, \"projectId\", name, \"eventType\", \"workspaceType\", \"notificationRule\") VALUES ('{}', 1, '{PROJECT}', 'Monitors', 'Monitor', 'Slack', '{{\"shouldPostToExistingChannel\": true, \"existingChannelNames\": \"general\"}}'::jsonb)", uuid::Uuid::new_v4()),
    ] {
        execute(&pool, &sql).await?;
    }

    // The hooks as the app registers them, posting through the relay the live engine fills.
    let relay = WorkspaceMessagingRelay::new();
    let deps = ModelHookDeps::new()
        .with_postgres(pool.clone())
        .with_workspace_messaging(relay.clone());
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &deps,
        &workflow_hook_deps(&EnvSource::default(), &pool),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "owner-channels-secret".to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let engine =
        LiveWorkspaceMessaging::new(pool.clone(), Arc::clone(&service), "https://oneuptime.test")
            .with_slack_client(SlackClient::new(slack_api, false));
    assert!(relay.fill(Arc::new(engine) as Arc<dyn WorkspaceMessaging>));

    // The project's Slack workspace, with its bot's user, which posting as the bot needs, and
    // Ada's account in it.
    let tokens = [
        (
            "WorkspaceProjectAuthToken",
            json!({"projectId": PROJECT, "workspaceType": "Slack", "workspaceProjectId": "T_ACME", "authToken": "xoxb-acme", "miscData": {"botUserId": "U_ONEUPTIME"}}),
        ),
        (
            "WorkspaceUserAuthToken",
            json!({"projectId": PROJECT, "userId": ADA, "workspaceType": "Slack", "workspaceUserId": "U_ADA", "authToken": "xoxp-ada", "miscData": {}}),
        ),
    ];
    for (table, token) in tokens {
        let table = find_table(table).ok_or("no token table")?;
        service
            .create(table, row(token), &InteractionProps::root(), Vec::new())
            .await?;
    }

    // Bo makes Ada an owner of the monitor.
    let owners = find_table("MonitorOwnerUser").ok_or("no MonitorOwnerUser")?;
    service
        .create(
            owners,
            row(json!({"monitorId": MONITOR, "userId": ADA, "projectId": PROJECT})),
            &bo(),
            Vec::new(),
        )
        .await?;

    let posts = calls_of(&calls, "chat.postMessage", 3).await;
    let channels: Vec<&str> = posts
        .iter()
        .filter_map(|body| body.get("channel").and_then(Value::as_str))
        .collect();
    assert_eq!(
        channels,
        vec!["C_MONITOR", "C_QUIET", "C_GENERAL"],
        "{posts:#?}"
    );
    for post in &posts {
        let text = post.to_string();
        assert!(
            text.contains("Ada Lovelace") && text.contains("as the owner"),
            "the entry, posted: {post}"
        );
    }
    let invites = calls_of(&calls, "conversations.invite", 1).await;
    assert_eq!(invites.len(), 1, "{invites:#?}");
    assert_eq!(invites[0]["channel"], json!("C_MONITOR"));
    assert!(invites[0].to_string().contains("U_ADA"), "{}", invites[0]);
    Ok(())
}
