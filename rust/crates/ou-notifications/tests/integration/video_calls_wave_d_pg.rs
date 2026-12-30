//! Wave D live-PostgreSQL + mock-HTTP integration tests for `video_calls::hooks` and
//! `video_calls::providers::load_connection` uncovered error & fallback branches.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::any;
use axum::{Json, Router};
use chrono::Utc;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::{
    find_table, CreateBy, HookContext, InteractionProps, ModelHooks, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_notifications::video_calls::{
    VideoCallCreateHooks, VideoCallProviderEndpoints, ALERT_VIDEO_CALL_TABLE,
    INCIDENT_VIDEO_CALL_TABLE,
};
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn video_call_hooks_missing_config_empty_join_links_huddles_and_lock_wiring() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let secret = "0123456789abcdef0123456789abcdef";

    // Mock provider returning 200 `{}` (missing join link) for Zoom & Google, and recording refusal for Teams
    let mode = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/zoom/token",
            any(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "access_token": "z-tok", "expires_in": 3600 })),
                )
            }),
        )
        .route(
            "/zoom/v2/users/{user}/meetings",
            any(|| async { (StatusCode::OK, Json(json!({ "id": 123 }))) }),
        )
        .route(
            "/google/token",
            any(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "access_token": "g-tok", "expires_in": 3600 })),
                )
            }),
        )
        .route(
            "/google/v2/spaces",
            any(|| async { (StatusCode::OK, Json(json!({ "name": "spaces/abc" }))) }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            any(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "access_token": "m-app-tok", "expires_in": 3600 })),
                )
            }),
        )
        .route(
            "/v1.0/me/events",
            any(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": { "message": "Calendars.ReadWrite missing" } })),
                )
            }),
        )
        .route(
            "/v1.0/me/onlineMeetings",
            any({
                let mode = Arc::clone(&mode);
                move || {
                    let mode = Arc::clone(&mode);
                    async move {
                        if mode.load(Ordering::SeqCst) == 0 {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "id": "teams-unrec-1",
                                    "joinWebUrl": "https://teams.microsoft.com/l/meetup-join/unrec-1"
                                })),
                            )
                        } else {
                            (StatusCode::OK, Json(json!({ "id": "teams-no-join" })))
                        }
                    }
                }
            }),
        )
        .fallback(any(|| async { StatusCode::NOT_FOUND }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let endpoints = VideoCallProviderEndpoints {
        zoom_client_id: Some("z-cid".to_owned()),
        zoom_client_secret: Some("z-csec".to_owned()),
        zoom_token_url: format!("{base}/zoom/token"),
        zoom_api_base_url: format!("{base}/zoom/v2"),
        google_client_id: Some("g-cid".to_owned()),
        google_client_secret: Some("g-csec".to_owned()),
        google_token_url: format!("{base}/google/token"),
        google_meet_api_base_url: format!("{base}/google/v2"),
        microsoft_client_id: Some("m-cid".to_owned()),
        microsoft_client_secret: Some("m-csec".to_owned()),
        microsoft_sign_in_origin: base.clone(),
        microsoft_graph_origin: base.clone(),
        microsoft_teams_lookup_delay: Duration::ZERO,
        ..VideoCallProviderEndpoints::default()
    };

    let inc_hooks: Arc<dyn ModelHooks> = Arc::new(
        VideoCallCreateHooks::with_endpoints(endpoints.clone(), true)
            .with_locks(Semaphore::in_process()),
    );
    let alert_hooks: Arc<dyn ModelHooks> = Arc::new(
        VideoCallCreateHooks::with_endpoints(endpoints, false).with_locks(Semaphore::in_process()),
    );
    let mut hooks = PgHookRegistry::new();
    hooks.register(INCIDENT_VIDEO_CALL_TABLE, Arc::clone(&inc_hooks))?;
    hooks.register(ALERT_VIDEO_CALL_TABLE, Arc::clone(&alert_hooks))?;
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    for (pid, name) in [(project_id, "VC Hooks A"), (other_project_id, "VC Hooks B")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(name)
        .bind(format!("vc-hk-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }

    // Seed IncidentSeverity, IncidentState, Incident (no incidentNumber -> `#` fallback!), AlertSeverity, AlertState, Alert
    let inc_sev_id = Uuid::new_v4();
    let inc_state_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Sev1', 'sev1', '#ff0000', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Investigating', 'investigating', '#ff0000', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'DB Down', $5, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .bind(format!("inc-{}", inc_id.simple()))
    .execute(&pool)
    .await?;

    let alert_sev_id = Uuid::new_v4();
    let alert_state_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', 'critical', '#ff0000', 1, NOW(), NOW(), 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Triggered', '#ff0000', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'High CPU', $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;

    let inc_table = find_table(INCIDENT_VIDEO_CALL_TABLE).ok_or("missing IncidentVideoCall")?;
    let alert_table = find_table(ALERT_VIDEO_CALL_TABLE).ok_or("missing AlertVideoCall")?;

    let fresh_exp = (Utc::now() + chrono::Duration::hours(2)).to_rfc3339();
    let insert_conn = |id: Uuid,
                       pid: Uuid,
                       provider: &str,
                       auth_method: &str,
                       config: Value,
                       secrets_val: Value| {
        let pool = pool.clone();
        let provider = provider.to_owned();
        let auth_method = auth_method.to_owned();
        async move {
            let enc = ou_crypto::encrypt(&secrets_val.to_string(), secret);
            sqlx::query(
                r#"INSERT INTO "VideoCallConnection"
                   ("_id", "projectId", "name", "provider", "authMethod", "config", "secrets", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'Conn', $3, $4, $5, $6, NOW(), NOW(), 1)"#,
            )
            .bind(id)
            .bind(pid)
            .bind(provider)
            .bind(auth_method)
            .bind(config)
            .bind(enc)
            .execute(&pool)
            .await?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
    };

    let inc_ctx = HookContext {
        service: &svc,
        table: inc_table,
    };
    let alert_ctx = HookContext {
        service: &svc,
        table: alert_table,
    };

    // 1. Missing connection & cross-project connection & blank provider (invoke hook directly to bypass PgService FK pre-check)
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(Uuid::new_v4()));
    let missing_err = inc_hooks
        .on_before_create(inc_ctx, CreateBy::new(d, InteractionProps::root()))
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(
        missing_err.contains("no longer exists"),
        "unexpected missing_err: {missing_err}"
    );

    let other_conn = Uuid::new_v4();
    insert_conn(
        other_conn,
        other_project_id,
        "Zoom",
        "OAuth",
        json!({}),
        json!({}),
    )
    .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(other_conn));
    let cross_err = inc_hooks
        .on_before_create(inc_ctx, CreateBy::new(d, InteractionProps::root()))
        .await
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(
        cross_err.contains("no longer exists"),
        "unexpected cross_err: {cross_err}"
    );

    let blank_conn = Uuid::new_v4();
    insert_conn(blank_conn, project_id, "   ", "OAuth", json!({}), json!({})).await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(blank_conn));
    assert!(inc_hooks
        .on_before_create(inc_ctx, CreateBy::new(d, InteractionProps::root()))
        .await
        .is_err_and(|e| e.to_string().contains("no provider")));

    // 2. Missing incidentId on connection start & missing alertId on Slack huddle
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("videoCallConnectionId".to_owned(), json!(blank_conn));
    assert!(inc_hooks
        .on_before_create(inc_ctx, CreateBy::new(d, InteractionProps::root()))
        .await
        .is_err_and(|e| e.to_string().contains("ID is required")));

    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("provider".to_owned(), json!("SlackHuddle"));
    assert!(alert_hooks
        .on_before_create(alert_ctx, CreateBy::new(d, InteractionProps::root()))
        .await
        .is_err_and(|e| e.to_string().contains("Alert ID is required")));

    // 3. Alert SlackHuddle: record not found, no Slack channel, channel present but Slack not connected, and valid server-write huddle link
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("alertId".to_owned(), json!(Uuid::new_v4()));
    d.insert("provider".to_owned(), json!("SlackHuddle"));
    assert!(alert_hooks
        .on_before_create(alert_ctx, CreateBy::new(d, InteractionProps::root()))
        .await
        .is_err_and(|e| e.to_string().contains("no Slack channel")));

    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("alertId".to_owned(), json!(alert_id));
    d.insert("provider".to_owned(), json!("SlackHuddle"));
    assert!(svc
        .create(alert_table, d, &InteractionProps::root(), Vec::new())
        .await
        .is_err_and(|e| e.to_string().contains("no Slack channel")));

    // Add a Slack channel without teamId to Alert -> hits `slack_team_id` None -> "Slack is not connected"
    sqlx::query(r#"UPDATE "Alert" SET "postUpdatesToWorkspaceChannels" = $1 WHERE "_id" = $2"#)
        .bind(json!([{ "workspaceType": "Slack", "id": "C12345678", "name": "alerts" }]))
        .bind(alert_id)
        .execute(&pool)
        .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("alertId".to_owned(), json!(alert_id));
    d.insert("provider".to_owned(), json!("SlackHuddle"));
    assert!(svc
        .create(alert_table, d, &InteractionProps::root(), Vec::new())
        .await
        .is_err_and(|e| e.to_string().contains("Slack is not connected")));

    // Server-write valid Slack huddle link succeeds immediately
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("alertId".to_owned(), json!(alert_id));
    d.insert("provider".to_owned(), json!("SlackHuddle"));
    d.insert(
        "joinUrl".to_owned(),
        json!("https://app.slack.com/huddle/T12345678/C12345678"),
    );
    let huddle_row = svc
        .create(alert_table, d, &InteractionProps::root(), Vec::new())
        .await?;
    assert_eq!(
        huddle_row.record.get("joinUrl").and_then(Value::as_str),
        Some("https://app.slack.com/huddle/T12345678/C12345678")
    );

    // 4. Zoom AppCredentials missing hostEmail, Zoom OAuth missing join_url & blank title, Google OAuth missing join link,
    //    Teams AppCredentials missing organizerUserId, Unsupported provider
    let z_no_host = Uuid::new_v4();
    insert_conn(
        z_no_host,
        project_id,
        "Zoom",
        "AppCredentials",
        json!({}),
        json!({ "accountId": "acc", "clientId": "cid", "clientSecret": "csec" }),
    )
    .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(z_no_host));
    assert!(svc
        .create(inc_table, d, &InteractionProps::root(), Vec::new())
        .await
        .is_err_and(|e| e.to_string().contains("missing hostEmail")));

    let z_oauth = Uuid::new_v4();
    insert_conn(
        z_oauth,
        project_id,
        "Zoom",
        "OAuth",
        json!({}),
        json!({ "accessToken": "z-fresh", "accessTokenExpiresAt": fresh_exp }),
    )
    .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(z_oauth));
    d.insert("title".to_owned(), json!("   "));
    assert!(svc
        .create(inc_table, d, &InteractionProps::root(), Vec::new())
        .await
        .is_err_and(|e| e.to_string().contains("returned no join link")));

    let g_oauth = Uuid::new_v4();
    insert_conn(
        g_oauth,
        project_id,
        "GoogleMeet",
        "OAuth",
        json!({}),
        json!({ "accessToken": "g-fresh", "accessTokenExpiresAt": fresh_exp }),
    )
    .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(g_oauth));
    assert!(svc
        .create(inc_table, d, &InteractionProps::root(), Vec::new())
        .await
        .is_err_and(|e| e.to_string().contains("returned no join link")));

    let m_no_org = Uuid::new_v4();
    insert_conn(
        m_no_org,
        project_id,
        "MicrosoftTeams",
        "AppCredentials",
        json!({}),
        json!({ "tenantId": "t1", "clientId": "c1", "clientSecret": "s1" }),
    )
    .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(m_no_org));
    assert!(svc
        .create(inc_table, d, &InteractionProps::root(), Vec::new())
        .await
        .is_err_and(|e| e.to_string().contains("missing organizerUserId")));
    // Let's add Teams OAuth without connectedAccount + calendar recording refused -> falls back to unrecorded & logs not_recorded!
    let m_oauth = Uuid::new_v4();
    insert_conn(
        m_oauth,
        project_id,
        "MicrosoftTeams",
        "OAuth",
        json!({}),
        json!({ "accessToken": "m-fresh", "accessTokenExpiresAt": fresh_exp }),
    )
    .await?;
    // Enable incident call recording on Project so Teams tries calendar recording, fails 403, and falls back to unrecorded!
    sqlx::query(
        r#"UPDATE "Project" SET "recordAndTranscribeIncidentCalls" = TRUE WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(m_oauth));
    d.insert("title".to_owned(), json!("   "));
    let teams_row = svc
        .create(inc_table, d, &InteractionProps::root(), Vec::new())
        .await?;
    assert_eq!(
        teams_row.record.get("joinUrl").and_then(Value::as_str),
        Some("https://teams.microsoft.com/l/meetup-join/unrec-1")
    );

    // Unsupported provider in VideoCallConnection
    let webex_conn = Uuid::new_v4();
    insert_conn(
        webex_conn,
        project_id,
        "Webex",
        "OAuth",
        json!({}),
        json!({ "accessToken": "w-fresh", "accessTokenExpiresAt": fresh_exp }),
    )
    .await?;
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(inc_id));
    d.insert("videoCallConnectionId".to_owned(), json!(webex_conn));
    assert!(svc
        .create(inc_table, d, &InteractionProps::root(), Vec::new())
        .await
        .is_err_and(|e| e.to_string().contains("cannot start a call")));

    // Nonexistent incident on connection start -> "Incident not found."
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("incidentId".to_owned(), json!(Uuid::new_v4()));
    d.insert("videoCallConnectionId".to_owned(), json!(m_oauth));
    assert!(inc_hooks
        .on_before_create(inc_ctx, CreateBy::new(d, InteractionProps::root()))
        .await
        .is_err_and(|e| e.to_string().contains("not found")));

    // CustomLink with blank title removes title field
    let mut d = Map::new();
    d.insert("projectId".to_owned(), json!(project_id));
    d.insert("alertId".to_owned(), json!(alert_id));
    d.insert("provider".to_owned(), json!("CustomLink"));
    d.insert("joinUrl".to_owned(), json!("https://meet.example.com/room"));
    d.insert("title".to_owned(), json!("   "));
    let custom_row = svc
        .create(alert_table, d, &InteractionProps::root(), Vec::new())
        .await?;
    assert!(custom_row.record.get("title").is_none_or(Value::is_null));

    srv.abort();
    Ok(())
}
