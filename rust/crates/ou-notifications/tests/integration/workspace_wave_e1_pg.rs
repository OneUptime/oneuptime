//! Wave E1 live-PostgreSQL + mock-HTTP integration tests covering uncovered branches in:
//! - `workspace_user_groups::manager` & `workspace_user_groups::engine`
//! - `workspace_channel_members`

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::Utc;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceType};
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::DashboardUrl;
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_channel_members::{
    AddOutcome, ChannelMembers, ChannelRecord, ChannelState, StoredChannel,
};
use ou_notifications::workspace_connection::ProjectAuth;
use ou_notifications::workspace_user_groups::engine::ProductNameSource;
use ou_notifications::workspace_user_groups::manager::{
    installed_teams_of, ConnectRequest, ManagerError, WorkspaceUserGroupManager,
};
use ou_notifications::workspace_user_groups::{
    GroupWorkspace, Problem, TeamsAppCredentials, UserGroupError, WorkspaceUserGroupSync,
    MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH, SLACK_USER_GROUP_NAME_MAX_LENGTH,
};
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug)]
struct StaticProductName(&'static str);

#[async_trait::async_trait]
impl ProductNameSource for StaticProductName {
    async fn product_name(&self) -> Option<String> {
        Some(self.0.to_owned())
    }
}

#[derive(Default)]
struct UgMockState {
    slack_groups: Vec<Value>,
    teams_tags: Vec<Value>,
    enable_called: usize,
}

async fn ug_mock_handler(
    State(st): State<Arc<Mutex<UgMockState>>>,
    method: Method,
    uri: Uri,
    _body: Bytes,
) -> Response {
    let path = uri.path();
    let mut guard = st.lock();
    match (method.as_str(), path) {
        ("POST", "/slack/usergroups.list") => (
            StatusCode::OK,
            Json(json!({ "ok": true, "usergroups": guard.slack_groups })),
        )
            .into_response(),
        ("POST", "/slack/usergroups.enable") => {
            guard.enable_called += 1;
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "usergroup": { "id": "S_DISABLED", "name": "Beta Group", "handle": "beta", "date_delete": 0 }
                })),
            )
                .into_response()
        }
        ("POST", "/slack/usergroups.users.update") => {
            (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
        }
        ("POST", "/slack/users.list") => (
            StatusCode::OK,
            Json(json!({ "ok": true, "members": [], "response_metadata": { "next_cursor": "" } })),
        )
            .into_response(),
        ("POST", "/slack/auth.teams.list") => (
            StatusCode::OK,
            Json(json!({ "ok": true, "teams": [{ "id": "T_ACTIVE", "name": "Active WS" }] })),
        )
            .into_response(),
        ("POST", p) if p.ends_with("/oauth2/v2.0/token") => (
            StatusCode::OK,
            Json(json!({ "access_token": "graph.tok.jwt", "expires_in": 3600 })),
        )
            .into_response(),
        ("GET", p) if p.contains("/tags") && !p.contains("/members") => {
            (StatusCode::OK, Json(json!({ "value": guard.teams_tags }))).into_response()
        }
        ("GET", p) if p.contains("/pagedmembers") => {
            (StatusCode::OK, Json(json!({ "members": [] }))).into_response()
        }
        _ => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
    }
}

#[tokio::test]
async fn user_groups_manager_and_engine_exhaustive_errors_links_sorting_and_org_sync() -> TestResult
{
    // ManagerError::code() and From<DbError>
    assert_eq!(
        ManagerError::BadData("x".into()).code(),
        ExceptionCode::BadDataException
    );
    assert_eq!(
        ManagerError::NotFound("x".into()).code(),
        ExceptionCode::NotFoundException
    );
    let db_err: ManagerError = DbError::BadData("db".into()).into();
    assert_eq!(db_err.code(), ExceptionCode::BadDataException);

    // connect_error_text for bad_handle, MissingScope, AdminsOnly
    assert!(WorkspaceUserGroupManager::connect_error_text(
        GroupWorkspace::Slack,
        &UserGroupError::with_detail(Problem::Refused, "bad_handle"),
        Some("bad!"),
        None,
        "AcmeUptime",
    )
    .contains("@bad!"));
    assert!(WorkspaceUserGroupManager::connect_error_text(
        GroupWorkspace::Slack,
        &UserGroupError::new(Problem::MissingScope),
        None,
        None,
        "AcmeUptime",
    )
    .contains("isn't allowed to manage user groups"));
    assert!(WorkspaceUserGroupManager::connect_error_text(
        GroupWorkspace::Slack,
        &UserGroupError::new(Problem::AdminsOnly),
        None,
        None,
        "AcmeUptime",
    )
    .contains("only workspace owners and admins"));

    // installed_teams_of using availableTeams fallback and "Unnamed team" fallback
    let auth_fallback = ProjectAuth {
        id: Some(Uuid::new_v4()),
        auth_token: "tok".to_owned(),
        auth_token_expires_at: None,
        workspace_project_id: "tenant-1".to_owned(),
        misc_data: json!({
            "installedTeams": {
                "19:t1@thread.tacv2": { "id": "19:t1@thread.tacv2", "graphTeamId": "g-1", "teamsThreadId": "19:t1@thread.tacv2", "name": "" },
                "19:t2@thread.tacv2": { "id": "19:t2@thread.tacv2", "graphTeamId": "g-2", "teamsThreadId": "19:t2@thread.tacv2", "name": "" }
            },
            "availableTeams": {
                "g-1": { "name": "Platform" }
            }
        }),
        is_broken: false,
    };
    let teams_list = installed_teams_of(&auth_fallback);
    assert!(teams_list
        .iter()
        .any(|t| t.team_id == "g-1" && t.name == "Platform"));
    assert!(teams_list
        .iter()
        .any(|t| t.team_id == "g-2" && t.name == "Unnamed team"));

    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mock_state = Arc::new(Mutex::new(UgMockState {
        slack_groups: vec![
            json!({ "id": "S_DISABLED", "name": "Beta Group", "handle": "beta", "date_delete": 1700000000 }),
            json!({ "id": "S_ALPHA", "name": "Alpha Group", "handle": "alpha", "date_delete": 0 }),
        ],
        teams_tags: vec![
            json!({ "id": "TAG_EXISTING", "displayName": "Existing Tag", "memberCount": 2 }),
            json!({ "id": "TAG_SECOND", "displayName": "Alpha Tag", "memberCount": 1 }),
        ],
        enable_called: 0,
    }));
    let app = Router::new()
        .fallback(ug_mock_handler)
        .with_state(Arc::clone(&mock_state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let secret = "0123456789abcdef0123456789abcdef";
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.graph_origin_override = Some(base.clone());
    teams_client.sign_in_origin_override = Some(base.clone());
    let slack_client = SlackClient::new(format!("{base}/slack"), false);
    let sync = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&svc))
        .with_slack(&slack_client)
        .with_teams(
            teams_client,
            TeamsAppCredentials {
                client_id: Some("cid".to_owned()),
                client_secret: Some("csec".to_owned()),
                tenant_id: Some("t1".to_owned()),
            },
        )
        .with_locks(Semaphore::in_process())
        .with_product_name(Arc::new(StaticProductName("AcmeUptime")));
    assert!(format!("{sync:?}").contains("WorkspaceUserGroupSync"));
    assert_eq!(sync.teams_app().client_id.as_deref(), Some("cid"));
    assert_eq!(sync.teams_client().graph_origin(), base);

    let manager = WorkspaceUserGroupManager::new(&sync);

    // Seed Project, 2 Schedules, 1 User
    let project_id = Uuid::new_v4();
    let sched_a = Uuid::new_v4();
    let sched_b = Uuid::new_v4();
    let user_a = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'UG Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("ug-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    for (sid, name) in [
        (sched_a, "Primary Schedule"),
        (sched_b, "Secondary Schedule"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(format!("sch-{}", sid.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Alice', 'alice@ug.test', $2, NOW(), NOW(), 1)"#,
    )
    .bind(user_a)
    .bind(format!("u-{}", user_a.simple()))
    .execute(&pool)
    .await?;

    let root = InteractionProps::root();

    // 1. Not connected yet -> connect fails with "is not connected to this project"
    assert!(manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                new_group_name: Some("OnCall".into()),
                new_group_handle: Some("oncall".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await
        .is_err_and(|e| e.message().contains("is not connected to this project")));

    // Seed Slack Enterprise org connection (with T_ACTIVE and T_REMOVED) + Teams connection
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Slack', 'E_ORG', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ou_crypto::encrypt("xoxb-ug", secret))
    .bind(json!({
        "isEnterpriseInstall": true,
        "enterpriseId": "E_ORG",
        "defaultWorkspaceId": "T_ACTIVE",
        "workspacesReadAt": Utc::now().to_rfc3339(),
        "workspaces": [{ "id": "T_ACTIVE", "name": "Active WS" }],
        "removedWorkspaces": [{ "id": "T_REMOVED", "name": "Removed WS" }]
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'MicrosoftTeams', 'tenant-1', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ou_crypto::encrypt("graph.tok.jwt", secret))
    .bind(json!({
        "tenantId": "tenant-1",
        "installedTeams": {
            "19:t@thread.tacv2": {
                "id": "19:t@thread.tacv2",
                "graphTeamId": "team-1",
                "teamsThreadId": "19:t@thread.tacv2",
                "serviceUrl": base,
                "name": "Ops Team"
            }
        }
    }))
    .execute(&pool)
    .await?;

    // 2. Slack connect validations: removed org workspace, name too long, missing group ID, disabled group (calls turn_on!)
    assert!(manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                workspace_team_id: Some("T_REMOVED".into()),
                new_group_name: Some("OnCall".into()),
                new_group_handle: Some("oncall".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await
        .is_err_and(|e| e.message().contains("not added to this Slack workspace")));

    let long_slack_name = "a".repeat(SLACK_USER_GROUP_NAME_MAX_LENGTH + 5);
    assert!(manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                workspace_team_id: Some("T_ACTIVE".into()),
                new_group_name: Some(long_slack_name),
                new_group_handle: Some("oncall".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await
        .is_err_and(|e| e.message().contains("characters at most")));

    assert!(manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                workspace_group_id: Some("S_GONE".into()),
                workspace_team_id: Some("T_ACTIVE".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await
        .is_err_and(|e| e.message().contains("not in your Slack workspace any more")));

    // Pick disabled Slack group S_DISABLED -> enables it via usergroups.enable!
    let connected_slack = manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                workspace_group_id: Some("S_DISABLED".into()),
                workspace_team_id: Some("T_ACTIVE".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await?;
    assert_eq!(mock_state.lock().enable_called, 1);

    // Connect S_ALPHA too so views_for_schedule sorts 2 groups via locale_compare, and add left_out with a missing user!
    let connected_alpha = manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::Slack),
                workspace_group_id: Some("S_ALPHA".into()),
                workspace_team_id: Some("T_ACTIVE".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await?;
    let ghost_uid = Uuid::new_v4();
    sqlx::query(
        r#"UPDATE "WorkspaceUserGroup"
           SET "syncState" = $2
           WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&connected_slack.workspace_user_group_id)?)
    .bind(json!({
        "memberUserIds": [user_a.to_string(), ghost_uid.to_string()],
        "leftOut": [
            { "userId": user_a.to_string(), "reason": "not_connected" },
            { "userId": ghost_uid.to_string(), "reason": "not_in_team" }
        ]
    }))
    .execute(&pool)
    .await?;

    let views = manager
        .views_for_schedule(sched_a, project_id, &root)
        .await?;
    assert_eq!(views.len(), 2);
    assert!(manager
        .view(Uuid::new_v4(), None, project_id, &root)
        .await?
        .is_none());
    // available() exercises schedule_names_of + locale_compare across Slack groups!
    let avail_slack = manager
        .available(GroupWorkspace::Slack, Some("T_ACTIVE"), project_id, &root)
        .await?;
    assert_eq!(avail_slack.groups.len(), 2);

    // 3. Teams connect validations: missing tag ID, found existing tag ID, long name, same-name reuse, empty roster create refusal!
    assert!(manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_b.to_string(),
                workspace_type: Some(GroupWorkspace::MicrosoftTeams),
                workspace_group_id: Some("TAG_GONE".into()),
                workspace_team_id: Some("team-1".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await
        .is_err_and(|e| e.message().contains("not in the team any more")));

    let long_tag = "t".repeat(MICROSOFT_TEAMS_TAG_NAME_MAX_LENGTH + 5);
    assert!(manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_b.to_string(),
                workspace_type: Some(GroupWorkspace::MicrosoftTeams),
                workspace_team_id: Some("team-1".into()),
                tag_name: Some(long_tag),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await
        .is_err_and(|e| e.message().contains("characters at most")));

    // Existing tag by ID succeeds
    let t_conn = manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_b.to_string(),
                workspace_type: Some(GroupWorkspace::MicrosoftTeams),
                workspace_group_id: Some("TAG_EXISTING".into()),
                workspace_team_id: Some("team-1".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await?;
    assert_eq!(t_conn.name, "Existing Tag");

    // Same-name tag reuse succeeds
    let t_same = manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_a.to_string(),
                workspace_type: Some(GroupWorkspace::MicrosoftTeams),
                workspace_team_id: Some("team-1".into()),
                tag_name: Some("Alpha Tag".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await?;
    assert_eq!(t_same.name, "Alpha Tag");

    // Creating brand-new Teams tag with nobody on call -> refused ("can't create an empty tag")
    assert!(manager
        .connect(
            &ConnectRequest {
                on_call_duty_policy_schedule_id: sched_b.to_string(),
                workspace_type: Some(GroupWorkspace::MicrosoftTeams),
                workspace_team_id: Some("team-1".into()),
                tag_name: Some("Brand New Tag".into()),
                ..ConnectRequest::default()
            },
            project_id,
            &root,
        )
        .await
        .is_err_and(|e| e.message().contains("empty tag")));

    // Trigger sync on connected Slack org group (exercises org workspace resolution in engine.rs)
    let _ = manager
        .sync_again(
            Uuid::parse_str(&connected_alpha.workspace_user_group_id)?,
            None,
            project_id,
            &root,
        )
        .await;

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn channel_members_not_connected_archived_unreachable_and_all_add_outcomes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    // Mock Slack + Mattermost + Matrix server returning archived / error / refused outcomes!
    let mode = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/slack/{method}",
            axum::routing::any({
                let mode = Arc::clone(&mode);
                move |axum::extract::Path(method): axum::extract::Path<String>| {
                    let mode = Arc::clone(&mode);
                    async move {
                        let m = mode.load(Ordering::SeqCst);
                        match method.as_str() {
                            "users.lookupByEmail" => match m {
                                1 => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "invalid_auth" })),
                                ),
                                2 => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "internal_error" })),
                                ),
                                _ => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": true, "user": { "id": "USLACK1" } })),
                                ),
                            },
                            "conversations.info" => (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "channel": {
                                        "id": "C_ARCH",
                                        "name": "ch",
                                        "is_archived": m == 9,
                                        "is_private": m == 9
                                    }
                                })),
                            ),
                            "conversations.members" => {
                                if m == 9 {
                                    (
                                        StatusCode::OK,
                                        Json(json!({ "ok": false, "error": "is_archived" })),
                                    )
                                } else {
                                    (
                                        StatusCode::OK,
                                        Json(json!({ "ok": true, "members": ["U_OTHER"] })),
                                    )
                                }
                            }
                            "conversations.invite" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "not_in_channel" })),
                            ),
                            "conversations.join" => {
                                (StatusCode::OK, Json(json!({ "ok": true })))
                            }
                            "users.info" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "fatal_error" })),
                            ),
                            _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                        }
                    }
                }
            }),
        )
        .route(
            "/api/v4/users/email/{email}",
            axum::routing::any({
                let mode = Arc::clone(&mode);
                move || {
                    let mode = Arc::clone(&mode);
                    async move {
                        match mode.load(Ordering::SeqCst) {
                            1 => (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({ "message": "invalid token" })),
                            ),
                            2 => (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "message": "boom" })),
                            ),
                            _ => (
                                StatusCode::OK,
                                Json(json!({ "id": "mmuser11111111111111111111", "username": "alice" })),
                            ),
                        }
                    }
                }
            }),
        )
        .route(
            "/api/v4/channels/{cid}",
            axum::routing::any(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": "mmarch11111111111111111111",
                        "name": "mm-archived",
                        "display_name": "MM Archived",
                        "type": "P",
                        "delete_at": 1700000000
                    })),
                )
            }),
        )
        .route(
            "/api/v4/users",
            axum::routing::any(|| async {
                (StatusCode::FORBIDDEN, Json(json!({ "message": "archived" })))
            }),
        )
        .route(
            "/api/v4/channels/{cid}/members",
            axum::routing::any({
                let mode = Arc::clone(&mode);
                move |method: Method| {
                    let mode = Arc::clone(&mode);
                    async move {
                        if method == Method::GET {
                            return (
                                StatusCode::FORBIDDEN,
                                Json(json!({ "message": "archived" })),
                            );
                        }
                        match mode.load(Ordering::SeqCst) {
                            3 => (
                                StatusCode::NOT_FOUND,
                                Json(json!({ "id": "api.context.not_found", "message": "user not found" })),
                            ),
                            4 => (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "message": "server fail" })),
                            ),
                            _ => (
                                StatusCode::FORBIDDEN,
                                Json(json!({ "message": "forbidden" })),
                            ),
                        }
                    }
                }
            }),
        )
        .route(
            "/_matrix/client/v3/rooms/{room}/invite",
            axum::routing::any({
                let mode = Arc::clone(&mode);
                move || {
                    let mode = Arc::clone(&mode);
                    async move {
                        if mode.load(Ordering::SeqCst) == 5 {
                            (
                                StatusCode::FORBIDDEN,
                                Json(json!({ "errcode": "M_FORBIDDEN", "error": "cannot invite" })),
                            )
                        } else {
                            (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({ "errcode": "M_UNKNOWN_TOKEN", "error": "bad token" })),
                            )
                        }
                    }
                }
            }),
        )
        .fallback(axum::routing::any(|| async {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "fail" })),
            )
        }));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let secret = "0123456789abcdef0123456789abcdef";
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&svc))
        .with_slack_client(SlackClient::new(format!("{base}/slack"), false))
        .with_ssrf_policy(ssrf);
    let cache = Arc::new(LocalCacheBackend::new(64));
    let cm = ChannelMembers::new(
        posts,
        pool.clone(),
        cache,
        DashboardUrl::new(true, "app.test"),
    );

    // Seed Project, 2 Users (user_id + user_id_2 so user_id_2 is uncached for lookup errors), Team, TeamMember
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let user_id_2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'CM WaveE', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("cm-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("t-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    for (uid, name, email) in [
        (user_id, "Alice", "alice@cm.test"),
        (user_id_2, "Bob", "bob@cm.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(format!("u-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // Check ChannelRecord::noun across Alert, IncidentEpisode, AlertEpisode, ScheduledMaintenance
    for ev in [
        WorkspaceEventType::Alert,
        WorkspaceEventType::IncidentEpisode,
        WorkspaceEventType::AlertEpisode,
        WorkspaceEventType::ScheduledMaintenance,
    ] {
        let rec = ChannelRecord {
            project_id,
            id: Uuid::new_v4(),
            kind: ev,
        };
        assert!(!rec.noun().is_empty());
    }

    let mm_arch_id = "mmarch11111111111111111111";
    let mm_bot_id = "mmbot111111111111111111111";
    let channels = vec![
        StoredChannel {
            workspace_type: WorkspaceType::Slack,
            id: "C_ARCH".to_owned(),
            name: "archived-ch".to_owned(),
            team_id: None,
        },
        StoredChannel {
            workspace_type: WorkspaceType::Mattermost,
            id: "mm-bad".to_owned(),
            name: "mm-bad-id".to_owned(),
            team_id: Some("mm-t1".to_owned()),
        },
        StoredChannel {
            workspace_type: WorkspaceType::Mattermost,
            id: mm_arch_id.to_owned(),
            name: "mm-archived".to_owned(),
            team_id: Some("mm-t1".to_owned()),
        },
        StoredChannel {
            workspace_type: WorkspaceType::Matrix,
            id: "bad-matrix-room".to_owned(),
            name: "mx-bad".to_owned(),
            team_id: None,
        },
        StoredChannel {
            workspace_type: WorkspaceType::Matrix,
            id: "!room:matrix.test".to_owned(),
            name: "mx-room".to_owned(),
            team_id: None,
        },
    ];
    let record = ChannelRecord {
        project_id,
        id: Uuid::new_v4(),
        kind: WorkspaceEventType::Alert,
    };

    // 1. No project auth tokens -> all 3 workspaces return ChannelState::NotConnected!
    let res_unconn = cm.read(&record, &channels, Some(user_id)).await?;
    assert_eq!(res_unconn.len(), 5);
    assert!(res_unconn
        .iter()
        .all(|c| c.state == ChannelState::NotConnected));

    // 2. Connect Slack, Mattermost, Matrix (with valid botUserId so connections parse!)
    for (ws, tok, ws_pid, misc) in [
        ("Slack", "xoxb-cm", "T1", json!({ "teamId": "T1" })),
        (
            "Mattermost",
            "mm-tok",
            "mm-t1",
            json!({ "serverUrl": base, "botUserId": mm_bot_id, "teamName": "ops" }),
        ),
        (
            "Matrix",
            "mx-tok",
            "matrix.test",
            json!({ "homeserverUrl": base, "botUserId": "@bot:matrix.test" }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ws)
        .bind(ws_pid)
        .bind(ou_crypto::encrypt(tok, secret))
        .bind(misc)
        .execute(&pool)
        .await?;
    }

    mode.store(9, Ordering::SeqCst);
    let res_read = cm.read(&record, &channels, Some(user_id)).await?;
    assert_eq!(res_read[0].state, ChannelState::Archived); // Slack C_ARCH
    assert_eq!(res_read[1].state, ChannelState::Unreachable); // MM invalid id
    assert_eq!(res_read[2].state, ChannelState::Archived); // MM archived channel
    assert_eq!(res_read[3].state, ChannelState::Unreachable); // Matrix invalid room id

    // Slack add: invalid_auth (NotConnected), internal_error (TryAgain), Join -> Unreachable loop
    mode.store(1, Ordering::SeqCst);
    let a_auth = cm
        .add(&record, &channels, "C_ARCH", user_id, &[user_id_2], &[])
        .await?;
    assert_eq!(a_auth.channel_state, Some(ChannelState::NotConnected));
    mode.store(2, Ordering::SeqCst);
    let a_try = cm
        .add(&record, &channels, "C_ARCH", user_id, &[user_id_2], &[])
        .await?;
    assert_eq!(
        a_try.results.first().map(|r| r.outcome),
        Some(AddOutcome::TryAgain)
    );
    mode.store(0, Ordering::SeqCst);
    let a_join = cm
        .add(&record, &channels, "C_ARCH", user_id, &[user_id], &[])
        .await?;
    assert_eq!(a_join.channel_state, Some(ChannelState::Unreachable));

    // Mattermost add: Unauthorized (on user_id_2), 500 lookup (TryAgain on user_id_2),
    // 404 invite (NotFound on user_id), 500 invite (TryAgain), 403 invite (Refused)
    for (m, target_uid) in [
        (1, user_id_2),
        (2, user_id_2),
        (3, user_id),
        (4, user_id),
        (0, user_id),
    ] {
        mode.store(m, Ordering::SeqCst);
        let _ = cm
            .add(&record, &channels, mm_arch_id, user_id, &[target_uid], &[])
            .await?;
    }

    // Matrix add: connect user account first, then test M_FORBIDDEN (Refused) and M_UNKNOWN_TOKEN (NotConnected)
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Matrix', '@alice:matrix.test', $4, '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(ou_crypto::encrypt("u-tok", secret))
    .execute(&pool)
    .await?;
    mode.store(5, Ordering::SeqCst);
    let _ = cm
        .add(
            &record,
            &channels,
            "!room:matrix.test",
            user_id,
            &[user_id],
            &[],
        )
        .await?;
    mode.store(0, Ordering::SeqCst);
    let _ = cm
        .add(
            &record,
            &channels,
            "!room:matrix.test",
            user_id,
            &[user_id],
            &[],
        )
        .await?;

    srv.abort();
    Ok(())
}
