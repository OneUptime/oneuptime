use super::*;
use crate::build_router;
use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_db_pg::UserGlobalAccessPermission;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn runner(
    id: &str,
    name: &str,
    can_run_code_fixes: Option<bool>,
    takes_code_fixes: Option<bool>,
    agent_version: Option<&str>,
    last_alive_ms: Option<i64>,
) -> GlobalRunnerRecord {
    GlobalRunnerRecord {
        id: id.to_string(),
        name: name.to_string(),
        description: Some(format!("Desc for {name}")),
        last_alive_ms,
        can_run_runbooks: true,
        is_global_runner: true,
        can_run_code_fixes,
        takes_code_fixes,
        agent_version: agent_version.map(str::to_string),
    }
}

#[test]
fn does_runner_take_code_fixes_matches_runner_code_fixes_rules() {
    let alive = Some(1_767_225_600_000);
    // 1. Server switch off always refuses, even when runner says true
    assert!(!does_runner_take_code_fixes(&runner(
        "1",
        "a",
        Some(false),
        Some(true),
        Some("18.0.0"),
        alive,
    )));
    // 2. Explicit true from heartbeat
    assert!(does_runner_take_code_fixes(&runner(
        "2",
        "a",
        Some(true),
        Some(true),
        Some("10.0.0"),
        alive,
    )));
    // 3. Explicit false from heartbeat
    assert!(!does_runner_take_code_fixes(&runner(
        "3",
        "a",
        Some(true),
        Some(false),
        Some("18.0.0"),
        alive,
    )));
    // 4a. Never heartbeated -> true even with placeholder 1.0.0
    assert!(does_runner_take_code_fixes(&runner(
        "4",
        "a",
        Some(true),
        None,
        Some("1.0.0"),
        None,
    )));
    // 4b. Version checks around 14.0.94
    assert!(does_runner_take_code_fixes(&runner(
        "5",
        "a",
        None,
        None,
        Some("14.0.94"),
        alive,
    )));
    assert!(does_runner_take_code_fixes(&runner(
        "6",
        "a",
        None,
        None,
        Some("v14.0.95-rc.1"),
        alive,
    )));
    assert!(!does_runner_take_code_fixes(&runner(
        "7",
        "a",
        None,
        None,
        Some("14.0.94-rc.1"),
        alive,
    )));
    assert!(!does_runner_take_code_fixes(&runner(
        "8",
        "a",
        None,
        None,
        Some("14.0.93"),
        alive,
    )));
    assert!(!does_runner_take_code_fixes(&runner(
        "9",
        "a",
        None,
        None,
        Some("unknown"),
        alive,
    )));
    assert!(!does_runner_take_code_fixes(&runner(
        "10", "a", None, None, None, alive,
    )));
}

#[tokio::test]
async fn post_global_runners_requires_auth_ignores_caller_query_and_hides_private_columns(
) -> TestResult {
    let store = Arc::new(InMemoryCoreStore::new());
    store.insert_global_runner(runner(
        "00000000-0000-4000-8000-000000000002",
        "Zulu Global",
        Some(false),
        Some(true),
        Some("18.0.0"),
        Some(1_767_225_600_000),
    ));
    store.insert_global_runner(runner(
        "00000000-0000-4000-8000-000000000001",
        "Alpha Global",
        Some(true),
        None,
        Some("15.0.0"),
        Some(1_767_225_600_000),
    ));
    store.insert_global_runner(GlobalRunnerRecord {
        id: "00000000-0000-4000-8000-000000000003".to_string(),
        name: "Project Runner".to_string(),
        is_global_runner: false,
        ..GlobalRunnerRecord::default()
    });

    let resolver = Arc::new(InMemoryAuthResolver::new("global-runners-test-jwt"));
    let user_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    resolver.set_user_global_permissions(
        user_id,
        UserGlobalAccessPermission {
            project_ids: Vec::new(),
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some("sess-1".to_string()),
        is_master_admin: false,
        exp: None,
    })?;

    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::clone(&resolver) as Arc<dyn AuthResolver>,
        Arc::clone(&store) as Arc<dyn CoreStore>,
    ));
    let app = build_router(state);

    // Anonymous -> 401
    let unauth_req = Request::builder()
        .method(Method::POST)
        .uri("/api/runner/global-runners")
        .header("content-type", "application/json")
        .body(Body::from(r#"{"query":{},"select":{"key":true}}"#))?;
    let unauth_resp = app.clone().oneshot(unauth_req).await?;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    // Signed-in user with NO project permissions -> 200, sorted by name, private columns absent
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/runner/global-runners")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"query":{"_id":"nope"},"select":{"key":true,"hostInfo":true,"agentVersion":true,"canRunCodeFixes":true},"sort":{"name":-1},"limit":1,"skip":5}"#,
        ))?;
    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["count"], 2);
    assert_eq!(body["skip"], 0);
    assert_eq!(body["limit"], 2);
    let rows = body["data"].as_array().ok_or("data array")?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "Alpha Global");
    assert_eq!(rows[0]["takesCodeFixes"], true);
    assert_eq!(rows[0]["isGlobalRunner"], true);
    assert_eq!(rows[0]["canRunRunbooks"], true);
    assert_eq!(rows[1]["name"], "Zulu Global");
    assert_eq!(rows[1]["takesCodeFixes"], false);
    for row in rows {
        let obj = row.as_object().ok_or("runner object")?;
        assert!(!obj.contains_key("key"));
        assert!(!obj.contains_key("hostInfo"));
        assert!(!obj.contains_key("agentVersion"));
        assert!(!obj.contains_key("canRunCodeFixes"));
    }
    Ok(())
}

#[tokio::test]
async fn run_monitor_status_change_side_effects_files_feed_item_when_job_not_queued(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let pid = Uuid::new_v4();
    let mid = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'MonFeed', $2, 1)"#,
    )
    .bind(pid)
    .bind(format!("monfeed-{}", &pid.to_string()[..8]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "projectId", "name", "slug", "color", "priority",
               "isOperationalState", "isOfflineState", "isArchived", "version"
           ) VALUES ($1, $2, 'Offline', 'offline-mf', '#ff0000', 2, false, true, false, 1)"#,
    )
    .bind(status_id)
    .bind(pid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents",
               "keepResponseContent", "version"
           ) VALUES ($1, $2, 'Payments API', 'payments-mf', 'API', $3, false, false, false, false, false, false, false, 1)"#,
    )
    .bind(mid)
    .bind(pid)
    .bind(status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" (
               "_id", "projectId", "monitorId", "monitorStatusId",
               "isOwnerNotified", "isMonitoringOff", "startsAt", "rootCause", "version"
           ) VALUES ($1, $2, $3, $4, false, false, NOW(), 'Connection refused', 1)"#,
    )
    .bind(tl_id)
    .bind(pid)
    .bind(mid)
    .bind(status_id)
    .execute(&pool)
    .await?;

    let store: Arc<dyn CoreStore> = Arc::new(crate::PgCoreStore::new(pool.clone()));
    let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::new("mon-feed-secret"));
    let state = CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), auth, store);
    let row = MonitorStatusTimelineRow {
        id: tl_id.to_string(),
        project_id: pid.to_string(),
        monitor_id: mid.to_string(),
        monitor_status_id: status_id.to_string(),
        is_operational: false,
        is_monitoring_off: false,
        starts_at_ms: Utc::now().timestamp_millis(),
        ends_at_ms: None,
        state_change_log: None,
        root_cause: None,
        is_owner_notified: false,
    };

    // status_changed=false is a no-op.
    run_monitor_status_change_side_effects(&state, &row, false, StatusChangeFollowUp::NotQueued)
        .await;
    let before: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "MonitorFeed" WHERE "monitorId" = $1"#)
            .bind(mid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(before, 0);

    // status_changed=true with NotQueued files the feed item inline.
    run_monitor_status_change_side_effects(&state, &row, true, StatusChangeFollowUp::NotQueued)
        .await;
    let feed_rows: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "monitorFeedEventType"
           FROM "MonitorFeed" WHERE "monitorId" = $1"#,
    )
    .bind(mid)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        feed_rows.len(),
        1,
        "expected 1 inline MonitorFeed row: {feed_rows:?}"
    );
    assert!(!feed_rows[0].0.is_empty());

    // Missing timeline_id is a safe no-op.
    file_status_change_feed_item_here(&state, &pool, pid, mid, Uuid::new_v4()).await;
    Ok(())
}
