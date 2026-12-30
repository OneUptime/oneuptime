//! Live PostgreSQL + fake Bot Connector + fake Slack integration tests for:
//! - #14736: Microsoft Teams `miscData.installedTeams` lifecycle across `installationUpdate`,
//!   `conversationUpdate` (`membersAdded`, `membersRemoved`, `teamRenamed`, `teamDeleted`,
//!   `teamHardDeleted`), channel `message` backfill (`GET /v3/teams/{teamId}`), fan-out across
//!   all projects in the tenant, and listing via `WorkspaceUserGroupManager::available`.
//! - #14738: Slack Enterprise Grid `team_access_granted`/`team_access_revoked` event refresh,
//!   `WorkspaceAskToConnect` per-workspace `users.list` (`team_id`), `WorkspaceUserGroupManager`
//!   stale refresh (`auth.teams.list`), and Enterprise Grid inbound slash command resolution.

use crate::router_support;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use ou_notifications::workspace_ask_to_connect::{
    AskWorkspace, WorkspaceAskToConnect, SLACK_LOOKUP_ONE_BY_ONE_MAX,
};
use ou_notifications::workspace_user_groups::manager::WorkspaceUserGroupManager;
use ou_notifications::workspace_user_groups::{GroupWorkspace, WorkspaceUserGroupSync};
use parking_lot::Mutex;
use router_support::{router, send, until, FakeProvider, TestResult};
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

const BOT_APP_ID: &str = "00000000-0000-0000-0000-00000000b07";
const BOT_TOKEN: &str = "teams-bot-connector-token";
const SLACK_SECRET: &str = "8f742231b10e8888abcd99yyyzzz85a5";
const ENCRYPTION_SECRET: &str = "teams-slack-org-test-secret";

struct BotKeys {
    key_pair: RsaKeyPair,
    openid: FakeProvider,
    _jwks: FakeProvider,
}

async fn bot_keys() -> Result<BotKeys, Box<dyn std::error::Error>> {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let jwks = json!({
        "keys": [{
            "kid": "bot-key-1",
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"]
        }]
    });
    let jwks = FakeProvider::start(StatusCode::OK, &jwks.to_string()).await?;
    let metadata = json!({ "jwks_uri": format!("{}/keys", jwks.base_url) });
    let openid = FakeProvider::start(StatusCode::OK, &metadata.to_string()).await?;
    Ok(BotKeys {
        key_pair,
        openid,
        _jwks: jwks,
    })
}

fn sign_bot_jwt(
    key_pair: &RsaKeyPair,
    audience: &str,
    service_url: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "bot-key-1", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": audience,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": service_url
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut signature,
    )?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(signature)
    ))
}

#[derive(Default)]
struct FakeBotConnector {
    /// teamsThreadId -> (aadGroupId, name)
    teams: Mutex<HashMap<String, (String, String)>>,
    /// Recorded GET /v3/teams/{id} requests: (team_id, authorization_header)
    team_detail_calls: Mutex<Vec<(String, Option<String>)>>,
    /// Optional delay before answering GET /v3/teams/{id} to overlap concurrent requests.
    delay: Duration,
}

async fn get_team_details(
    State(fake): State<Arc<FakeBotConnector>>,
    Path(team_id): Path<String>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    if !fake.delay.is_zero() {
        tokio::time::sleep(fake.delay).await;
    }
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    fake.team_detail_calls.lock().push((team_id.clone(), auth));
    let found = fake.teams.lock().get(&team_id).cloned();
    match found {
        Some((aad_group_id, name)) => (
            StatusCode::OK,
            Json(json!({
                "id": team_id,
                "aadGroupId": aad_group_id,
                "name": name
            })),
        ),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": { "code": "NotFound" } })),
        ),
    }
}

async fn start_fake_bot_connector(
    fake: Arc<FakeBotConnector>,
) -> Result<String, Box<dyn std::error::Error>> {
    let app = Router::new()
        .route("/v3/teams/{team_id}", get(get_team_details))
        .with_state(fake);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(base)
}

async fn post_bot_activity(
    app: &Router,
    keys: &BotKeys,
    service_url: &str,
    activity: Value,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let jwt = sign_bot_jwt(&keys.key_pair, BOT_APP_ID, service_url)?;
    let req = Request::builder()
        .method("POST")
        .uri("/api/microsoft-bot/messages")
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {jwt}"))
        .body(Body::from(activity.to_string()))?;
    let reply = send(app, req).await?;
    Ok(reply.status)
}

async fn seed_project(pool: &PgPool, project: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(name)
    .bind(format!("proj-{project}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_workspace_auth(
    service: &PgService,
    project: Uuid,
    workspace_type: &str,
    workspace_project_id: &str,
    plain_token: &str,
    misc_data: Value,
) -> TestResult {
    let table = find_table("WorkspaceProjectAuthToken")
        .ok_or("WorkspaceProjectAuthToken table not found")?;
    let mut row = serde_json::Map::new();
    row.insert("projectId".into(), json!(project.to_string()));
    row.insert("workspaceType".into(), json!(workspace_type));
    row.insert("workspaceProjectId".into(), json!(workspace_project_id));
    row.insert("authToken".into(), json!(plain_token));
    row.insert("miscData".into(), misc_data);
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(())
}

async fn read_misc_data(
    pool: &PgPool,
    project: Uuid,
    workspace_type: &str,
) -> Result<Value, sqlx::Error> {
    let misc: Option<Value> = sqlx::query_scalar(
        r#"SELECT "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project)
    .bind(workspace_type)
    .fetch_one(pool)
    .await?;
    Ok(misc.unwrap_or_else(|| json!({})))
}

/// Issue #14736: Bot Framework activities maintain `miscData.installedTeams` across all
/// projects of the Microsoft Teams tenant, resolving `aadGroupId` via Bot Connector when
/// omitted, and `WorkspaceUserGroupManager::available` lists installed teams for the Connect form.
#[tokio::test]
async fn teams_installed_teams_tracks_lifecycle_and_appears_in_user_group_available() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));

    let tenant_id = "tenant-teams-14736";
    let (project_a, project_b) = (Uuid::new_v4(), Uuid::new_v4());
    seed_project(&pool, project_a, "Alpha Project").await?;
    seed_project(&pool, project_b, "Beta Project").await?;
    seed_workspace_auth(
        &service,
        project_a,
        "MicrosoftTeams",
        tenant_id,
        "graph-token-a",
        json!({ "teamId": tenant_id }),
    )
    .await?;
    seed_workspace_auth(
        &service,
        project_b,
        "MicrosoftTeams",
        tenant_id,
        "graph-token-b",
        json!({ "teamId": tenant_id }),
    )
    .await?;

    let connector = Arc::new(FakeBotConnector::default());
    connector.teams.lock().insert(
        "19:alpha@thread.tacv2".to_owned(),
        ("graph-alpha-1".to_owned(), "Alpha Ops".to_owned()),
    );
    connector.teams.lock().insert(
        "19:gamma@thread.tacv2".to_owned(),
        ("graph-gamma-3".to_owned(), "Gamma Platform".to_owned()),
    );
    let service_url = start_fake_bot_connector(Arc::clone(&connector)).await?;

    let keys = bot_keys().await?;
    let mut verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        BOT_APP_ID,
        Some(keys.openid.base_url.clone()),
    );
    verifier.enforce_trusted_service_url = false;
    let teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    let app = router(
        NotificationRouterState {
            bot_verifier: Some(Arc::new(verifier)),
            teams_client: Some(Arc::new(teams_client)),
            teams_bot_token: Some(BOT_TOKEN.to_owned()),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );

    // 1. installationUpdate (action = add) without aadGroupId -> resolves via GET /v3/teams/{id},
    //    writes installedTeams + serviceUrl on BOTH projects of the tenant.
    let status = post_bot_activity(
        &app,
        &keys,
        &service_url,
        json!({
            "type": "installationUpdate",
            "action": "add",
            "channelId": "msteams",
            "serviceUrl": service_url,
            "conversation": { "id": "19:alpha@thread.tacv2", "tenantId": tenant_id },
            "channelData": {
                "tenant": { "id": tenant_id },
                "team": { "id": "19:alpha@thread.tacv2", "name": "Alpha Ops" }
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let detail_calls = connector.team_detail_calls.lock().clone();
    assert_eq!(detail_calls.len(), 1);
    assert_eq!(detail_calls[0].0, "19:alpha@thread.tacv2");
    assert_eq!(
        detail_calls[0].1.as_deref(),
        Some("Bearer teams-bot-connector-token")
    );

    for pid in [project_a, project_b] {
        let misc = read_misc_data(&pool, pid, "MicrosoftTeams").await?;
        assert_eq!(misc["serviceUrl"], json!(service_url));
        let alpha = &misc["installedTeams"]["graph-alpha-1"];
        assert_eq!(alpha["id"], json!("graph-alpha-1"));
        assert_eq!(alpha["graphTeamId"], json!("graph-alpha-1"));
        assert_eq!(alpha["teamsThreadId"], json!("19:alpha@thread.tacv2"));
        assert_eq!(alpha["name"], json!("Alpha Ops"));
        assert_eq!(alpha["serviceUrl"], json!(service_url));
        assert!(alpha["addedAt"].as_str().is_some_and(|s| !s.is_empty()));
    }

    // The user group Connect form (`GET /api/workspace-user-group/available?workspaceType=MicrosoftTeams`)
    // now lists Alpha Ops!
    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&service));
    let manager = WorkspaceUserGroupManager::new(&engine);
    let available = manager
        .available(
            GroupWorkspace::MicrosoftTeams,
            None,
            project_a,
            &InteractionProps::root(),
        )
        .await?;
    assert_eq!(available.teams.len(), 1);
    assert_eq!(available.teams[0].team_id, "graph-alpha-1");
    assert_eq!(available.teams[0].name, "Alpha Ops");

    // 2. conversationUpdate teamRenamed (omitting aadGroupId) -> updates name without duplicating.
    let status = post_bot_activity(
        &app,
        &keys,
        &service_url,
        json!({
            "type": "conversationUpdate",
            "channelId": "msteams",
            "serviceUrl": service_url,
            "conversation": { "id": "19:alpha@thread.tacv2", "tenantId": tenant_id },
            "channelData": {
                "eventType": "teamRenamed",
                "tenant": { "id": tenant_id },
                "team": { "id": "19:alpha@thread.tacv2", "name": "Alpha Incident Response" }
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let misc_a = read_misc_data(&pool, project_a, "MicrosoftTeams").await?;
    assert_eq!(
        misc_a["installedTeams"].as_object().map(|m| m.len()),
        Some(1)
    );
    assert_eq!(
        misc_a["installedTeams"]["graph-alpha-1"]["name"],
        json!("Alpha Incident Response")
    );

    // 3. conversationUpdate membersAdded with bot recipient & aadGroupId -> adds Beta SRE with
    //    no extra Bot Connector call.
    let calls_before_beta = connector.team_detail_calls.lock().len();
    let status = post_bot_activity(
        &app,
        &keys,
        &service_url,
        json!({
            "type": "conversationUpdate",
            "channelId": "msteams",
            "serviceUrl": service_url,
            "recipient": { "id": "28:bot-id" },
            "membersAdded": [{ "id": "28:bot-id" }],
            "conversation": { "id": "19:beta@thread.tacv2", "tenantId": tenant_id },
            "channelData": {
                "tenant": { "id": tenant_id },
                "team": {
                    "id": "19:beta@thread.tacv2",
                    "aadGroupId": "graph-beta-2",
                    "name": "Beta SRE"
                }
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(connector.team_detail_calls.lock().len(), calls_before_beta);

    // 4. Channel message in unrecorded team Gamma -> backfills once, second message is a no-op!
    let gamma_msg = json!({
        "type": "message",
        "channelId": "msteams",
        "serviceUrl": service_url,
        "text": "hello bot",
        "from": { "id": "29:u1", "aadObjectId": "aad-user-1" },
        "conversation": {
            "id": "19:chan-gamma@thread.tacv2",
            "conversationType": "channel",
            "tenantId": tenant_id
        },
        "channelData": {
            "tenant": { "id": tenant_id },
            "team": { "id": "19:gamma@thread.tacv2" }
        }
    });
    let calls_before_gamma = connector.team_detail_calls.lock().len();
    assert_eq!(
        post_bot_activity(&app, &keys, &service_url, gamma_msg.clone()).await?,
        StatusCode::OK
    );
    assert_eq!(
        connector.team_detail_calls.lock().len(),
        calls_before_gamma + 1
    );
    assert_eq!(
        post_bot_activity(&app, &keys, &service_url, gamma_msg).await?,
        StatusCode::OK
    );
    assert_eq!(
        connector.team_detail_calls.lock().len(),
        calls_before_gamma + 1,
        "second channel message must not re-fetch team details when already recorded"
    );

    let available = manager
        .available(
            GroupWorkspace::MicrosoftTeams,
            None,
            project_a,
            &InteractionProps::root(),
        )
        .await?;
    let team_ids: Vec<&str> = available.teams.iter().map(|t| t.team_id.as_str()).collect();
    assert_eq!(
        team_ids,
        vec!["graph-alpha-1", "graph-beta-2", "graph-gamma-3"]
    );

    // 5. Removals: installationUpdate remove (Alpha), teamDeleted (Beta), membersRemoved (Gamma).
    assert_eq!(
        post_bot_activity(
            &app,
            &keys,
            &service_url,
            json!({
                "type": "installationUpdate",
                "action": "remove",
                "channelId": "msteams",
                "serviceUrl": service_url,
                "conversation": { "id": "19:alpha@thread.tacv2", "tenantId": tenant_id },
                "channelData": {
                    "tenant": { "id": tenant_id },
                    "team": { "id": "19:alpha@thread.tacv2" }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );
    assert_eq!(
        post_bot_activity(
            &app,
            &keys,
            &service_url,
            json!({
                "type": "conversationUpdate",
                "channelId": "msteams",
                "serviceUrl": service_url,
                "conversation": { "id": "19:beta@thread.tacv2", "tenantId": tenant_id },
                "channelData": {
                    "eventType": "teamDeleted",
                    "tenant": { "id": tenant_id },
                    "team": { "id": "19:beta@thread.tacv2" }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );
    assert_eq!(
        post_bot_activity(
            &app,
            &keys,
            &service_url,
            json!({
                "type": "conversationUpdate",
                "channelId": "msteams",
                "serviceUrl": service_url,
                "recipient": { "id": "28:bot-id" },
                "membersRemoved": [{ "id": "28:bot-id" }],
                "conversation": { "id": "19:gamma@thread.tacv2", "tenantId": tenant_id },
                "channelData": {
                    "tenant": { "id": tenant_id },
                    "team": { "id": "19:gamma@thread.tacv2" }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );

    for pid in [project_a, project_b] {
        let misc = read_misc_data(&pool, pid, "MicrosoftTeams").await?;
        assert_eq!(
            misc["installedTeams"].as_object().map(|m| m.len()),
            Some(0),
            "all removed teams must be cleared on every tenant project"
        );
    }
    let available = manager
        .available(
            GroupWorkspace::MicrosoftTeams,
            None,
            project_a,
            &InteractionProps::root(),
        )
        .await?;
    assert!(available.teams.is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------
// Issue #14738: Slack Enterprise Grid events, AskToConnect, user groups & commands
// ---------------------------------------------------------------------------

#[derive(Default)]
struct FakeOrgSlack {
    /// Workspaces returned by auth.teams.list
    teams: Mutex<Vec<(String, String)>>,
    /// Per-workspace members for users.list: team_id -> [(user_id, email)]
    workspace_members: Mutex<HashMap<String, Vec<(String, String)>>>,
    /// Recorded calls: (method, form_or_json)
    calls: Mutex<Vec<(String, Value)>>,
}

async fn fake_org_slack_handler(
    State(fake): State<Arc<FakeOrgSlack>>,
    Path(method): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Json<Value> {
    let is_json = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("json"));
    let parsed: Value = if is_json {
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    } else {
        let map: serde_json::Map<String, Value> = url::form_urlencoded::parse(&body)
            .into_owned()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        Value::Object(map)
    };
    fake.calls.lock().push((method.clone(), parsed.clone()));
    match method.as_str() {
        "auth.teams.list" => {
            let teams: Vec<Value> = fake
                .teams
                .lock()
                .iter()
                .map(|(id, name)| json!({ "id": id, "name": name }))
                .collect();
            Json(json!({ "ok": true, "teams": teams }))
        }
        "users.list" => {
            let team_id = parsed
                .get("team_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if team_id.is_empty() {
                return Json(json!({ "ok": false, "error": "missing_argument" }));
            }
            let members: Vec<Value> = fake
                .workspace_members
                .lock()
                .get(team_id)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|(id, email)| {
                    json!({
                        "id": id,
                        "name": id,
                        "profile": { "email": email, "real_name": id },
                        "is_bot": false,
                        "deleted": false
                    })
                })
                .collect();
            Json(json!({ "ok": true, "members": members }))
        }
        "chat.postMessage" => Json(json!({ "ok": true, "ts": "1700000000.000100" })),
        "usergroups.list" => Json(json!({
            "ok": true,
            "usergroups": [{
                "id": "S0GRID",
                "name": "Grid On-Call",
                "handle": "grid-oncall",
                "user_count": 2,
                "date_delete": 0
            }]
        })),
        _ => Json(json!({ "ok": true })),
    }
}

fn slack_signature(timestamp: i64, body: &str) -> Result<String, hmac::digest::InvalidLength> {
    let mut mac = Hmac::<Sha256>::new_from_slice(SLACK_SECRET.as_bytes())?;
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    Ok(format!("v0={}", hex::encode(mac.finalize().into_bytes())))
}

/// Issue #14738:
/// - `team_access_revoked` / `team_access_granted` refresh all projects of the Enterprise org,
///   recording `removedWorkspaces`, moving a removed default workspace, and pruning stale
///   `channelCache` entries from other workspaces.
/// - `WorkspaceAskToConnect` reads `users.list` per workspace (`team_id`) on Enterprise Grid.
/// - `WorkspaceUserGroupManager::available` refreshes stale (>10m) workspaces and passes `team_id`.
/// - Inbound `/api/slack/command` with `enterprise_id` + `is_enterprise_install=true` resolves
///   the Enterprise Grid project connection.
#[tokio::test]
async fn slack_enterprise_grid_events_ask_to_connect_user_groups_and_commands() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));

    let fake = Arc::new(FakeOrgSlack::default());
    *fake.teams.lock() = vec![
        ("T2".to_owned(), "Support".to_owned()),
        ("T3".to_owned(), "Platform".to_owned()),
    ];
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let slack_api = format!("http://{}/api", listener.local_addr()?);
    let fake_router = Router::new()
        .route("/api/{method}", post(fake_org_slack_handler))
        .with_state(Arc::clone(&fake));
    tokio::spawn(async move {
        let _ = axum::serve(listener, fake_router).await;
    });

    let org_id = "E0GRID14738";
    let (project_a, project_b) = (Uuid::new_v4(), Uuid::new_v4());
    seed_project(&pool, project_a, "Grid Alpha").await?;
    seed_project(&pool, project_b, "Grid Beta").await?;
    let initial_misc = json!({
        "teamId": org_id,
        "teamName": "Acme Grid",
        "botUserId": "UBOT",
        "isEnterpriseInstall": true,
        "enterpriseId": org_id,
        "enterpriseName": "Acme Grid",
        "workspaces": [
            { "id": "T1", "name": "Engineering" },
            { "id": "T2", "name": "Support" }
        ],
        "workspacesReadAt": Utc::now().to_rfc3339(),
        "defaultWorkspaceId": "T1",
        "channelCache": {
            "eng-alerts": { "id": "C1ENG", "name": "eng-alerts", "teamId": "T1" },
            "plat-alerts": { "id": "C3PLAT", "name": "plat-alerts", "teamId": "T3" },
            "manual-chan": { "id": "CMAN", "name": "manual-chan" }
        }
    });
    seed_workspace_auth(
        &service,
        project_a,
        "Slack",
        org_id,
        "xoxb-grid",
        initial_misc.clone(),
    )
    .await?;
    seed_workspace_auth(
        &service,
        project_b,
        "Slack",
        org_id,
        "xoxb-grid",
        initial_misc,
    )
    .await?;

    let slack_client = SlackClient::new(slack_api.clone(), false);
    let app = router(
        NotificationRouterState {
            slack_signing_secret: Some(SLACK_SECRET.to_owned()),
            slack_client: Some(Arc::new(slack_client.clone())),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );

    // 1. Send signed `team_access_revoked` event -> refreshes BOTH projects from auth.teams.list!
    let event_body = json!({
        "type": "event_callback",
        "enterprise_id": org_id,
        "event": { "type": "team_access_revoked", "team_ids": ["T1"] },
        "authorizations": [{
            "enterprise_id": org_id,
            "team_id": null,
            "is_enterprise_install": true
        }]
    })
    .to_string();
    let now = Utc::now().timestamp();
    let req = Request::builder()
        .method("POST")
        .uri("/api/slack/events")
        .header("content-type", "application/json")
        .header("x-slack-request-timestamp", now.to_string())
        .header("x-slack-signature", slack_signature(now, &event_body)?)
        .body(Body::from(event_body))?;
    let reply = send(&app, req).await?;
    assert_eq!(reply.status, StatusCode::OK);

    // Wait for background refresh_organization to update BOTH projects.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let misc_a = read_misc_data(&pool, project_a, "Slack").await?;
        let misc_b = read_misc_data(&pool, project_b, "Slack").await?;
        if misc_a["defaultWorkspaceId"] == json!("T3")
            && misc_b["defaultWorkspaceId"] == json!("T3")
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for team_access_revoked refresh: a={misc_a} b={misc_b}"
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    for pid in [project_a, project_b] {
        let misc = read_misc_data(&pool, pid, "Slack").await?;
        // "Platform" (T3) comes alphabetically before "Support" (T2), so removed default T1 moved to T3.
        assert_eq!(misc["defaultWorkspaceId"], json!("T3"));
        assert_eq!(
            misc["removedWorkspaces"],
            json!([{ "id": "T1", "name": "Engineering" }])
        );
        // channelCache dropped T1 ("eng-alerts"), kept new default T3 ("plat-alerts") and manual ("manual-chan").
        assert!(misc["channelCache"].get("eng-alerts").is_none());
        assert!(misc["channelCache"].get("plat-alerts").is_some());
        assert!(misc["channelCache"].get("manual-chan").is_some());
    }

    // 2. WorkspaceAskToConnect with >20 members -> calls `users.list` with `team_id=T3` and `team_id=T2`!
    let admin = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'admin@acme.test', 'Admin', $2, NOW(), NOW(), 1)"#,
    )
    .bind(admin)
    .bind(format!("admin-{admin}"))
    .execute(&pool)
    .await?;
    let mut t3_members = Vec::new();
    let mut t2_members = Vec::new();
    for i in 0..=(SLACK_LOOKUP_ONE_BY_ONE_MAX + 1) {
        let uid = Uuid::new_v4();
        let email = format!("member{i}@acme.test");
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(&email)
        .bind(format!("Member {i}"))
        .bind(format!("member-{uid}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_a)
        .bind(uid)
        .execute(&pool)
        .await?;
        if i == 0 {
            t3_members.push(("U_IN_T3".to_owned(), email));
        } else if i == 1 {
            t2_members.push(("U_IN_T2".to_owned(), email));
        }
    }
    fake.workspace_members
        .lock()
        .insert("T3".to_owned(), t3_members);
    fake.workspace_members
        .lock()
        .insert("T2".to_owned(), t2_members);
    fake.calls.lock().clear();

    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let asker =
        WorkspaceAskToConnect::new(pool.clone(), Arc::clone(&service), cache.clone(), cache)
            .with_slack_client(slack_client.clone())
            .with_waits(Duration::from_millis(1), Duration::from_millis(1));
    let (_, handle) = asker.start(project_a, AskWorkspace::Slack, admin).await?;
    if let Some(handle) = handle {
        handle.await?;
    }
    let calls = fake.calls.lock().clone();
    let user_list_teams: Vec<String> = calls
        .iter()
        .filter(|(m, _)| m == "users.list")
        .filter_map(|(_, body)| {
            body.get("team_id")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(user_list_teams, vec!["T3", "T2"]);
    let dm_targets: Vec<String> = calls
        .iter()
        .filter(|(m, _)| m == "chat.postMessage")
        .filter_map(|(_, body)| {
            body.get("channel")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect();
    assert!(dm_targets.contains(&"U_IN_T3".to_owned()), "{dm_targets:?}");
    assert!(dm_targets.contains(&"U_IN_T2".to_owned()), "{dm_targets:?}");

    // 3. Stale (>10m) WorkspaceUserGroupManager::available refreshes auth.teams.list and accepts new T4!
    let stale_at = (Utc::now() - ChronoDuration::minutes(15)).to_rfc3339();
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = "miscData" || jsonb_build_object('workspacesReadAt', $2::text)
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack'"#,
    )
    .bind(project_a)
    .bind(stale_at)
    .execute(&pool)
    .await?;
    fake.teams
        .lock()
        .push(("T4".to_owned(), "Security".to_owned()));
    fake.calls.lock().clear();

    let engine =
        WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&service)).with_slack(&slack_client);
    let manager = WorkspaceUserGroupManager::new(&engine);
    let avail = manager
        .available(
            GroupWorkspace::Slack,
            Some("T4"),
            project_a,
            &InteractionProps::root(),
        )
        .await?;
    assert!(avail
        .teams
        .iter()
        .any(|t| t.team_id == "T4" && t.name == "Security"));
    assert_eq!(avail.groups.len(), 1);
    assert_eq!(avail.groups[0].workspace_group_id, "S0GRID");
    let ug_calls = fake.calls.lock().clone();
    assert!(ug_calls.iter().any(|(m, _)| m == "auth.teams.list"));
    assert!(ug_calls.iter().any(|(m, b)| {
        m == "usergroups.list" && b.get("team_id").and_then(Value::as_str) == Some("T4")
    }));

    // 4. Inbound slash command from a workspace of the Enterprise Grid org resolves the org connection!
    let cmd_body = format!(
        "command=%2Foneuptime&text=incident&team_id=T2&enterprise_id={org_id}&is_enterprise_install=true&user_id=U_UNLINKED"
    );
    let ts = Utc::now().timestamp();
    let req = Request::builder()
        .method("POST")
        .uri("/api/slack/command")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-slack-request-timestamp", ts.to_string())
        .header("x-slack-signature", slack_signature(ts, &cmd_body)?)
        .body(Body::from(cmd_body))?;
    let cmd_reply = send(&app, req).await?;
    assert_eq!(cmd_reply.status, StatusCode::OK);
    // Found the projects the org is connected to: the unlinked user is told to connect their
    // account in one of them, and not that the workspace is not connected yet.
    assert_eq!(cmd_reply.text(), "");
    let told = || {
        let calls = fake.calls.lock();
        let told = calls
            .iter()
            .rev()
            .find(|(method, body)| method == "chat.postMessage" && body["channel"] == "U_UNLINKED");
        told.and_then(|(_, body)| body["text"].as_str().map(str::to_owned))
    };
    until(|| told().is_some()).await;
    let told = told().unwrap_or_default();
    assert!(
        told.starts_with("This Slack workspace is connected to more than one OneUptime project, and your Slack account isn't connected in any of them yet."),
        "{told}"
    );
    Ok(())
}

/// Issue #21686: concurrent Microsoft Teams `installationUpdate` and chat capture activities
/// targeting the same tenant serialize their `miscData` writes with row locks (`SELECT ... FOR
/// UPDATE`) after Bot Connector HTTP fetches complete, so no installed team or chat is lost.
#[tokio::test]
async fn concurrent_teams_installs_and_chats_preserve_all_entries() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: ENCRYPTION_SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));

    let tenant_id = "tenant-teams-21686-race";
    let project_id = Uuid::new_v4();
    seed_project(&pool, project_id, "Race Project").await?;
    seed_workspace_auth(
        &service,
        project_id,
        "MicrosoftTeams",
        tenant_id,
        "graph-token-race",
        json!({ "teamId": tenant_id }),
    )
    .await?;

    let connector = Arc::new(FakeBotConnector {
        delay: Duration::from_millis(20),
        ..FakeBotConnector::default()
    });
    for i in 0..25usize {
        connector.teams.lock().insert(
            format!("19:team-{i}@thread.tacv2"),
            (format!("graph-team-{i}"), format!("Team {i}")),
        );
    }
    let service_url = start_fake_bot_connector(Arc::clone(&connector)).await?;

    let keys = Arc::new(bot_keys().await?);
    let mut verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        BOT_APP_ID,
        Some(keys.openid.base_url.clone()),
    );
    verifier.enforce_trusted_service_url = false;
    let teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    let app = router(
        NotificationRouterState {
            bot_verifier: Some(Arc::new(verifier)),
            teams_client: Some(Arc::new(teams_client)),
            teams_bot_token: Some(BOT_TOKEN.to_owned()),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );

    // 1. Fire 20 parallel team installs (hitting delayed Bot Connector) + 10 parallel chat captures.
    let mut set = tokio::task::JoinSet::new();
    for i in 0..20usize {
        let app = app.clone();
        let keys = Arc::clone(&keys);
        let service_url = service_url.clone();
        set.spawn(async move {
            post_bot_activity(
                &app,
                &keys,
                &service_url,
                json!({
                    "type": "installationUpdate",
                    "action": "add",
                    "channelId": "msteams",
                    "serviceUrl": service_url,
                    "conversation": { "id": format!("19:team-{i}@thread.tacv2"), "tenantId": tenant_id },
                    "channelData": {
                        "tenant": { "id": tenant_id },
                        "team": { "id": format!("19:team-{i}@thread.tacv2"), "name": format!("Team {i}") }
                    }
                }),
            )
            .await
            .map_err(|e| e.to_string())
        });
    }
    for j in 0..10usize {
        let app = app.clone();
        let keys = Arc::clone(&keys);
        let service_url = service_url.clone();
        set.spawn(async move {
            post_bot_activity(
                &app,
                &keys,
                &service_url,
                json!({
                    "type": "installationUpdate",
                    "action": "add",
                    "channelId": "msteams",
                    "serviceUrl": service_url,
                    "from": { "name": format!("User {j}") },
                    "conversation": {
                        "id": format!("19:chat-{j}@unq.gbl.spaces"),
                        "conversationType": "groupChat",
                        "name": format!("Incident Room {j}"),
                        "tenantId": tenant_id
                    },
                    "channelData": { "tenant": { "id": tenant_id } }
                }),
            )
            .await
            .map_err(|e| e.to_string())
        });
    }
    while let Some(res) = set.join_next().await {
        assert_eq!(res??, StatusCode::OK);
    }

    let misc = read_misc_data(&pool, project_id, "MicrosoftTeams").await?;
    let installed = misc["installedTeams"]
        .as_object()
        .ok_or("missing installedTeams object")?;
    assert_eq!(
        installed.len(),
        20,
        "all 20 concurrently installed teams must be preserved; got {}",
        installed.len()
    );
    for i in 0..20usize {
        assert!(
            installed.contains_key(&format!("graph-team-{i}")),
            "missing graph-team-{i} from installedTeams"
        );
    }
    let chats = misc["availableChats"]
        .as_object()
        .ok_or("missing availableChats object")?;
    assert_eq!(
        chats.len(),
        10,
        "all 10 concurrently captured chats must be preserved; got {}",
        chats.len()
    );
    for j in 0..10usize {
        assert!(
            chats.contains_key(&format!("19:chat-{j}@unq.gbl.spaces")),
            "missing chat-{j} from availableChats"
        );
    }
    assert_eq!(misc["serviceUrl"], json!(service_url));

    // 2. Simultaneously remove teams 0..10 and install teams 20..25 -> exact final set is 10..25.
    let mut mixed = tokio::task::JoinSet::new();
    for i in 0..10usize {
        let app = app.clone();
        let keys = Arc::clone(&keys);
        let service_url = service_url.clone();
        mixed.spawn(async move {
            post_bot_activity(
                &app,
                &keys,
                &service_url,
                json!({
                    "type": "installationUpdate",
                    "action": "remove",
                    "channelId": "msteams",
                    "serviceUrl": service_url,
                    "conversation": { "id": format!("19:team-{i}@thread.tacv2"), "tenantId": tenant_id },
                    "channelData": {
                        "tenant": { "id": tenant_id },
                        "team": { "id": format!("19:team-{i}@thread.tacv2") }
                    }
                }),
            )
            .await
            .map_err(|e| e.to_string())
        });
    }
    for i in 20..25usize {
        let app = app.clone();
        let keys = Arc::clone(&keys);
        let service_url = service_url.clone();
        mixed.spawn(async move {
            post_bot_activity(
                &app,
                &keys,
                &service_url,
                json!({
                    "type": "installationUpdate",
                    "action": "add",
                    "channelId": "msteams",
                    "serviceUrl": service_url,
                    "conversation": { "id": format!("19:team-{i}@thread.tacv2"), "tenantId": tenant_id },
                    "channelData": {
                        "tenant": { "id": tenant_id },
                        "team": { "id": format!("19:team-{i}@thread.tacv2"), "name": format!("Team {i}") }
                    }
                }),
            )
            .await
            .map_err(|e| e.to_string())
        });
    }
    while let Some(res) = mixed.join_next().await {
        assert_eq!(res??, StatusCode::OK);
    }

    let misc_after = read_misc_data(&pool, project_id, "MicrosoftTeams").await?;
    let installed_after = misc_after["installedTeams"]
        .as_object()
        .ok_or("missing installedTeams object after mixed updates")?;
    assert_eq!(installed_after.len(), 15);
    for i in 0..10usize {
        assert!(!installed_after.contains_key(&format!("graph-team-{i}")));
    }
    for i in 10..25usize {
        assert!(installed_after.contains_key(&format!("graph-team-{i}")));
    }
    assert_eq!(
        misc_after["availableChats"]
            .as_object()
            .map(serde_json::Map::len),
        Some(10),
        "availableChats must remain intact across team installs/removals"
    );
    Ok(())
}
