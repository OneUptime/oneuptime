//! Live PostgreSQL integration tests for `#16299`:
//! - Bug 1: `POST /api/incident-episode-member/add-incidents` and
//!   `POST /api/alert-episode-member/add-alerts` create member rows through `PgService`, emitting
//!   `WorkflowTriggerEvent` (`on-create`), `AuditEvent`, and `RealtimeEvent`, skipping workflows
//!   for private records, stamping `addedBy` (`manual` vs `api`) + `addedByUserId` /
//!   `createdByUserId`, mirroring `incidentEpisodeId`/`alertEpisodeId` via `PgService::update_by`,
//!   and raising episode severity via `PgService::update_by` so feed entries, on-call rule
//!   re-evaluation, and `on-update` workflows fire.
//! - Bug 2: `POST /api/incident-episode` (`miscDataProps.incidentIdsToAdd`) and
//!   `POST /api/alert-episode` (`miscDataProps.alertIdsToAdd`) validate caller permissions,
//!   visibility/privacy, single-episode membership, and limits atomically before creation,
//!   default episode severity from the most severe founding member when omitted, create founding
//!   member rows (`isOwnerNotifiedOfIncidentAdded` / `isOwnerNotifiedOfAlertAdded = true`)
//!   through `PgService`, update episode counts/`last*AddedAt`, and post the consolidated
//!   members-added feed entry after Episode Created.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::metadata::find_table;
use ou_db_pg::service::{
    RecordingAuditEmitter, RecordingRealtimeEmitter, RecordingWorkflowEmitter,
};
use ou_db_pg::{
    CreateBy, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock, UndeliveredNotificationDispatcher,
};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct WiredService {
    service: Arc<PgService>,
    workflows: Arc<RecordingWorkflowEmitter>,
    audits: Arc<RecordingAuditEmitter>,
    realtime: Arc<RecordingRealtimeEmitter>,
}

fn build_wired_service(pool: &PgPool) -> TestResult<WiredService> {
    let mut registry = PgHookRegistry::new();
    register_base_model_hooks(&mut registry, &ModelHookDeps::default())?;
    let deps = IncidentsHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut registry, &deps)?;
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let audits = Arc::new(RecordingAuditEmitter::default());
    let realtime = Arc::new(RecordingRealtimeEmitter::default());
    let config = PgServiceConfig {
        hooks: registry,
        workflow_emitter: Some(workflows.clone()),
        audit_emitter: Some(audits.clone()),
        realtime_emitter: Some(realtime.clone()),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ));
    Ok(WiredService {
        service,
        workflows,
        audits,
        realtime,
    })
}

struct SeededFixtures {
    project_id: Uuid,
    other_project_id: Uuid,
    owner_user: Uuid,
    limited_user: Uuid,
    inc_created_state: Uuid,
    inc_sev1: Uuid,
    inc_sev3: Uuid,
    alert_created_state: Uuid,
    alert_sev1: Uuid,
    alert_sev3: Uuid,
}

async fn seed_fixtures(pool: &PgPool) -> TestResult<SeededFixtures> {
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let owner_user = Uuid::new_v4();
    let limited_user = Uuid::new_v4();
    let inc_created_state = Uuid::new_v4();
    let inc_sev1 = Uuid::new_v4();
    let inc_sev3 = Uuid::new_v4();
    let alert_created_state = Uuid::new_v4();
    let alert_sev1 = Uuid::new_v4();
    let alert_sev3 = Uuid::new_v4();

    for (pid, name) in [(project_id, "EpMain"), (other_project_id, "EpOther")] {
        sqlx::query(r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, $2, $3)"#)
            .bind(pid)
            .bind(name)
            .bind(format!("p-{}", pid.simple()))
            .execute(pool)
            .await?;
    }
    for (uid, name, email) in [
        (
            owner_user,
            "Maya Owner",
            format!("maya-{}@example.com", owner_user.simple()),
        ),
        (
            limited_user,
            "Sam Limited",
            format!("sam-{}@example.com", limited_user.simple()),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(format!("u-{}", uid.simple()))
        .execute(pool)
        .await?;
    }

    // Both users belong to a team in the project so `ProjectReferencesService` accepts
    // `addedByUserId` on `IncidentEpisodeMember` / `AlertEpisodeMember`.
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Responders', $3)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    for uid in [owner_user, limited_user] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ef4444', 1, TRUE, FALSE, FALSE)"#,
    )
    .bind(inc_created_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    for (sid, name, slug, order) in [
        (inc_sev1, "Sev 1", "sev-1", 1_i32),
        (inc_sev3, "Sev 3", "sev-3", 3_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
               VALUES ($1, 1, $2, $3, $4, '#ef4444', $5)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(order)
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
           VALUES ($1, 1, $2, 'Triggered', '#ef4444', 1, TRUE, FALSE, FALSE)"#,
    )
    .bind(alert_created_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    for (sid, name, slug, order) in [
        (alert_sev1, "Critical", "critical", 1_i32),
        (alert_sev3, "Minor", "minor", 3_i32),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order")
               VALUES ($1, 1, $2, $3, $4, '#f59e0b', $5)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(order)
        .execute(pool)
        .await?;
    }

    Ok(SeededFixtures {
        project_id,
        other_project_id,
        owner_user,
        limited_user,
        inc_created_state,
        inc_sev1,
        inc_sev3,
        alert_created_state,
        alert_sev1,
        alert_sev3,
    })
}

fn props_with_perms(
    user_id: Uuid,
    project_id: Uuid,
    perms: &[&str],
    teams: Vec<String>,
) -> InteractionProps {
    let mut tenant_map = HashMap::new();
    tenant_map.insert(
        project_id.to_string().to_lowercase(),
        UserTenantAccessPermission {
            permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    InteractionProps {
        is_root: false,
        is_master_admin: false,
        user_type: UserType::User,
        user_id: Some(user_id.to_string()),
        tenant_id: Some(project_id.to_string()),
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        }),
        user_tenant_access_permission: tenant_map,
        user_team_ids: teams,
        current_plan: Some(PlanType::Enterprise),
        ..InteractionProps::public()
    }
}

async fn post_json(
    router: &axum::Router,
    uri: &str,
    headers: &[(&str, &str)],
    body: &Value,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    let req = builder.body(Body::from(body.to_string()))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

async fn insert_incident(
    pool: &PgPool,
    project_id: Uuid,
    state_id: Uuid,
    sev_id: Uuid,
    num: i32,
    title: &str,
    is_private: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, description, "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "incidentNumberWithPrefix", "declaredAt", "isPrivate")
           VALUES ($1, 1, $2, $3, $4, 'desc', $5, $6, $7, $8, NOW(), $9)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(title)
    .bind(format!("inc-{}", id.simple()))
    .bind(state_id)
    .bind(sev_id)
    .bind(num)
    .bind(format!("INC-{num}"))
    .bind(is_private)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_alert(
    pool: &PgPool,
    project_id: Uuid,
    state_id: Uuid,
    sev_id: Uuid,
    num: i32,
    title: &str,
    is_private: bool,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, description, "currentAlertStateId", "alertSeverityId", "alertNumber", "alertNumberWithPrefix", "isPrivate")
           VALUES ($1, 1, $2, $3, 'desc', $4, $5, $6, $7, $8)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(title)
    .bind(state_id)
    .bind(sev_id)
    .bind(num)
    .bind(format!("ALT-{num}"))
    .bind(is_private)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn bulk_add_incidents_and_alerts_to_episode_fires_workflows_audits_and_severity_raise_pg(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = seed_fixtures(&pool).await?;
    let wired = build_wired_service(&pool)?;

    // Seed IncidentEpisode (Sev 3) + 3 incidents (Sev 3 public, Sev 1 public, Sev 3 private) + 1 API incident
    let inc_ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentEpisode" ("_id", version, "projectId", title, "currentIncidentStateId", "incidentSeverityId", "episodeNumber", "episodeNumberWithPrefix", "isPrivate")
           VALUES ($1, 1, $2, 'Checkout Outage', $3, $4, 1, 'IE-1', FALSE)"#,
    )
    .bind(inc_ep_id)
    .bind(f.project_id)
    .bind(f.inc_created_state)
    .bind(f.inc_sev3)
    .execute(&pool)
    .await?;
    let inc_pub_low = insert_incident(
        &pool,
        f.project_id,
        f.inc_created_state,
        f.inc_sev3,
        1,
        "Slow Checkout",
        false,
    )
    .await?;
    let inc_pub_high = insert_incident(
        &pool,
        f.project_id,
        f.inc_created_state,
        f.inc_sev1,
        2,
        "Checkout 500s",
        false,
    )
    .await?;
    let inc_private = insert_incident(
        &pool,
        f.project_id,
        f.inc_created_state,
        f.inc_sev3,
        3,
        "Private Billing",
        true,
    )
    .await?;
    let inc_api = insert_incident(
        &pool,
        f.project_id,
        f.inc_created_state,
        f.inc_sev3,
        4,
        "API Triggered",
        false,
    )
    .await?;

    // Seed AlertEpisode (Sev 3) + 3 alerts (Sev 3 public, Sev 1 public, Sev 3 private)
    let alert_ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertEpisode" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId", "episodeNumber", "episodeNumberWithPrefix", "isPrivate")
           VALUES ($1, 1, $2, 'DB Alert Storm', $3, $4, 1, 'AE-1', FALSE)"#,
    )
    .bind(alert_ep_id)
    .bind(f.project_id)
    .bind(f.alert_created_state)
    .bind(f.alert_sev3)
    .execute(&pool)
    .await?;
    let alert_pub_low = insert_alert(
        &pool,
        f.project_id,
        f.alert_created_state,
        f.alert_sev3,
        1,
        "High Connections",
        false,
    )
    .await?;
    let alert_pub_high = insert_alert(
        &pool,
        f.project_id,
        f.alert_created_state,
        f.alert_sev1,
        2,
        "DB Primary Down",
        false,
    )
    .await?;
    let alert_private = insert_alert(
        &pool,
        f.project_id,
        f.alert_created_state,
        f.alert_sev3,
        3,
        "Private Secret Alert",
        true,
    )
    .await?;

    // Auth resolver with interactive owner + API key
    let resolver = Arc::new(InMemoryAuthResolver::default());
    resolver.add_project(ProjectAuthState {
        project_id: f.project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        f.owner_user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![f.project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        f.owner_user.to_string(),
        f.project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let api_key_uuid = Uuid::new_v4();
    let api_key_str = api_key_uuid.to_string();
    resolver.add_project_api_key(
        api_key_uuid,
        f.project_id.to_string(),
        Uuid::new_v4().to_string(),
        "CI Key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let owner_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: f.owner_user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let owner_auth = format!("Bearer {owner_jwt}");
    let proj_hdr = f.project_id.to_string();

    let state = IncidentsDomainState::new(
        resolver,
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        "test-secret",
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&wired.service));
    let router = build_router(state);

    // 1. Bulk-add incidents as interactive user (2 public + 1 private)
    let (status, body) = post_json(
        &router,
        "/incident-episode-member/add-incidents",
        &[
            ("authorization", owner_auth.as_str()),
            (HEADER_PROJECT_ID, proj_hdr.as_str()),
        ],
        &json!({
            "incidentEpisodeId": inc_ep_id.to_string(),
            "incidentIds": [
                inc_pub_low.to_string(),
                inc_pub_high.to_string(),
                inc_private.to_string()
            ]
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "body={body}");
    assert_eq!(
        body["added"].as_array().map(Vec::len),
        Some(3),
        "body={body}"
    );
    assert_eq!(body["notAdded"].as_array().map(Vec::len), Some(0));

    // Verify WorkflowTriggerEvent (on-create) emitted for ONLY the 2 public IncidentEpisodeMember rows!
    let wf_events = wired.workflows.events();
    let member_creates: Vec<_> = wf_events
        .iter()
        .filter(|e| e.table_name == "IncidentEpisodeMember" && e.trigger == "on-create")
        .collect();
    assert_eq!(
        member_creates.len(),
        2,
        "expected 2 public IncidentEpisodeMember on-create workflow events (private skipped), got: {member_creates:?}"
    );
    for ev in &member_creates {
        let inc_id = ev
            .data
            .get("incidentId")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert_ne!(
            inc_id,
            inc_private.to_string(),
            "private incident must not fire workflow"
        );
        assert_eq!(
            ev.data.get("addedBy").and_then(Value::as_str),
            Some("manual")
        );
        assert_eq!(
            ev.data.get("addedByUserId").and_then(Value::as_str),
            Some(f.owner_user.to_string().as_str())
        );
        assert_eq!(
            ev.data.get("createdByUserId").and_then(Value::as_str),
            Some(f.owner_user.to_string().as_str())
        );
    }

    // Verify Audit & Realtime create events fired for IncidentEpisodeMember
    let audit_member_creates = wired
        .audits
        .events()
        .into_iter()
        .filter(|e| e.table_name == "IncidentEpisodeMember" && e.operation == "create")
        .count();
    assert_eq!(audit_member_creates, 3);
    let rt_member_creates = wired
        .realtime
        .events()
        .into_iter()
        .filter(|e| e.table_name == "IncidentEpisodeMember" && e.event_type == "create")
        .count();
    assert_eq!(rt_member_creates, 3);

    // Verify Incident.incidentEpisodeId updated via PgService (on-update workflow events emitted)
    let inc_updates: Vec<_> = wf_events
        .iter()
        .filter(|e| e.table_name == "Incident" && e.trigger == "on-update")
        .collect();
    assert!(
        inc_updates.len() >= 2,
        "expected Incident on-update events for incidentEpisodeId, got {inc_updates:?}"
    );
    let mirrored_ep: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentEpisodeId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(inc_pub_high)
            .fetch_one(&pool)
            .await?;
    assert_eq!(mirrored_ep, Some(inc_ep_id));

    // Verify IncidentEpisode severity raised to Sev 1 via PgService (on-update workflow + feed!)
    let ep_row = sqlx::query(
        r#"SELECT "incidentSeverityId", "incidentCount", "lastIncidentAddedAt"
           FROM "IncidentEpisode" WHERE "_id" = $1"#,
    )
    .bind(inc_ep_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ep_row.try_get::<Option<Uuid>, _>("incidentSeverityId")?,
        Some(f.inc_sev1)
    );
    assert_eq!(ep_row.try_get::<Option<i32>, _>("incidentCount")?, Some(3));
    assert!(ep_row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("lastIncidentAddedAt")?
        .is_some());

    let ep_sev_updates: Vec<_> = wf_events
        .iter()
        .filter(|e| {
            e.table_name == "IncidentEpisode"
                && e.trigger == "on-update"
                && e.data.get("incidentSeverityId").and_then(Value::as_str)
                    == Some(f.inc_sev1.to_string().as_str())
        })
        .collect();
    assert_eq!(
        ep_sev_updates.len(),
        1,
        "expected IncidentEpisode on-update workflow event when severity raised"
    );

    // 2. Bulk-add via API key -> addedBy = "api", addedByUserId = NULL
    let (api_status, api_body) = post_json(
        &router,
        "/incident-episode-member/add-incidents",
        &[
            ("apikey", api_key_str.as_str()),
            (HEADER_PROJECT_ID, proj_hdr.as_str()),
        ],
        &json!({
            "incidentEpisodeId": inc_ep_id.to_string(),
            "incidentIds": [inc_api.to_string(), inc_pub_low.to_string()]
        }),
    )
    .await?;
    assert_eq!(api_status, StatusCode::OK, "api_body={api_body}");
    assert_eq!(api_body["added"], json!([inc_api.to_string()]));
    assert_eq!(
        api_body["alreadyInEpisode"],
        json!([inc_pub_low.to_string()])
    );
    let api_member_row = sqlx::query(
        r#"SELECT "addedBy", "addedByUserId" FROM "IncidentEpisodeMember"
           WHERE "incidentEpisodeId" = $1 AND "incidentId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_ep_id)
    .bind(inc_api)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        api_member_row
            .try_get::<Option<String>, _>("addedBy")?
            .as_deref(),
        Some("api")
    );
    assert_eq!(
        api_member_row.try_get::<Option<Uuid>, _>("addedByUserId")?,
        None
    );

    // 3. Bulk-add alerts (2 public + 1 private) -> workflows fire for public, skip private, raise AlertEpisode severity!
    let (a_status, a_body) = post_json(
        &router,
        "/alert-episode-member/add-alerts",
        &[
            ("authorization", owner_auth.as_str()),
            (HEADER_PROJECT_ID, proj_hdr.as_str()),
        ],
        &json!({
            "alertEpisodeId": alert_ep_id.to_string(),
            "alertIds": [
                alert_pub_low.to_string(),
                alert_pub_high.to_string(),
                alert_private.to_string()
            ]
        }),
    )
    .await?;
    assert_eq!(a_status, StatusCode::OK, "a_body={a_body}");
    assert_eq!(a_body["added"].as_array().map(Vec::len), Some(3));

    let all_wf = wired.workflows.events();
    let alert_member_creates: Vec<_> = all_wf
        .iter()
        .filter(|e| e.table_name == "AlertEpisodeMember" && e.trigger == "on-create")
        .collect();
    assert_eq!(
        alert_member_creates.len(),
        2,
        "expected 2 public AlertEpisodeMember on-create workflow events (private skipped), got: {alert_member_creates:?}"
    );
    for ev in &alert_member_creates {
        let aid = ev.data.get("alertId").and_then(Value::as_str).unwrap_or("");
        assert_ne!(aid, alert_private.to_string());
        assert_eq!(
            ev.data.get("addedBy").and_then(Value::as_str),
            Some("manual")
        );
        assert_eq!(
            ev.data.get("addedByUserId").and_then(Value::as_str),
            Some(f.owner_user.to_string().as_str())
        );
    }

    let alert_ep_row = sqlx::query(
        r#"SELECT "alertSeverityId", "alertCount" FROM "AlertEpisode" WHERE "_id" = $1"#,
    )
    .bind(alert_ep_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        alert_ep_row.try_get::<Option<Uuid>, _>("alertSeverityId")?,
        Some(f.alert_sev1)
    );
    assert_eq!(
        alert_ep_row.try_get::<Option<i32>, _>("alertCount")?,
        Some(3)
    );
    assert!(
        all_wf.iter().any(|e| {
            e.table_name == "AlertEpisode"
                && e.trigger == "on-update"
                && e.data.get("alertSeverityId").and_then(Value::as_str)
                    == Some(f.alert_sev1.to_string().as_str())
        }),
        "expected AlertEpisode on-update workflow event when severity raised"
    );

    Ok(())
}

/// Adding records to an episode takes what one of them alone does: a team that owns a private
/// record, or a private episode, and may add to episodes. One team that lets its people see the
/// record and another that lets them add to episodes do not make up such a team.
#[tokio::test]
async fn bulk_add_takes_the_permission_of_the_teams_that_own_a_private_record_pg() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = seed_fixtures(&pool).await?;
    let wired = build_wired_service(&pool)?;
    let [observers, engineering] = [(); 2].map(|()| Uuid::new_v4());
    for (team, name) in [(observers, "Observers"), (engineering, "Engineering")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", version, "projectId", name, slug)
               VALUES ($1, 1, $2, $3, $1::text)"#,
        )
        .bind(team)
        .bind(f.project_id)
        .bind(name)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, TRUE)"#,
        )
        .bind(f.project_id)
        .bind(team)
        .bind(f.limited_user)
        .execute(&pool)
        .await?;
    }
    let owned_by_observers = async |table: &str, key: &str, record: Uuid| {
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", version, "projectId", "{key}", "teamId")
               VALUES (gen_random_uuid(), 1, $1, $2, $3)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(f.project_id)
            .bind(record)
            .bind(observers)
            .execute(&pool)
            .await
    };

    let resolver = Arc::new(InMemoryAuthResolver::default());
    resolver.add_project(ProjectAuthState {
        project_id: f.project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        f.limited_user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![f.project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let observers_may = |permission: &str| {
        let teams = [(permission, observers), ("ProjectMember", engineering)];
        resolver.set_user_tenant_permissions(
            f.limited_user.to_string(),
            f.project_id.to_string(),
            UserTenantAccessPermission {
                permissions: teams
                    .map(|(permission, team)| {
                        UserPermission::allow(permission).with_team(team.to_string(), None::<&str>)
                    })
                    .into(),
                is_sso_sign_in_awaited: false,
            },
            teams.map(|(_, team)| team.to_string()).into(),
        );
    };
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: f.limited_user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let (auth, project) = (format!("Bearer {jwt}"), f.project_id.to_string());
    let state = IncidentsDomainState::new(
        resolver.clone(),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), "test-secret", None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        "test-secret",
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&wired.service));
    let router = build_router(state);

    for (singular, kind) in [("incident", "Incident"), ("alert", "Alert")] {
        let is_incident = kind == "Incident";
        let mut records = Vec::new();
        for (number, is_private) in [(1, false), (2, true), (3, false)] {
            let record = if is_incident {
                let (state, severity) = (f.inc_created_state, f.inc_sev3);
                insert_incident(
                    &pool,
                    f.project_id,
                    state,
                    severity,
                    number,
                    "Breach",
                    is_private,
                )
                .await?
            } else {
                let (state, severity) = (f.alert_created_state, f.alert_sev3);
                insert_alert(
                    &pool,
                    f.project_id,
                    state,
                    severity,
                    number,
                    "Breach",
                    is_private,
                )
                .await?
            };
            records.push(record);
        }
        let [open, private, also_open] = records[..] else {
            return Err("three records".into());
        };
        let mut episodes = Vec::new();
        for is_private in [false, true] {
            let episode = Uuid::new_v4();
            let sql = format!(
                r#"INSERT INTO "{kind}Episode" ("_id", version, "projectId", title, "current{kind}StateId", "isPrivate")
                   VALUES ($1, 1, $2, 'Checkout', $3, $4)"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(episode)
                .bind(f.project_id)
                .bind(if is_incident {
                    f.inc_created_state
                } else {
                    f.alert_created_state
                })
                .bind(is_private)
                .execute(&pool)
                .await?;
            episodes.push(episode);
        }
        let [open_episode, private_episode] = episodes[..] else {
            return Err("two episodes".into());
        };
        owned_by_observers(
            &format!("{kind}OwnerTeam"),
            &format!("{singular}Id"),
            private,
        )
        .await?;
        owned_by_observers(
            &format!("{kind}EpisodeOwnerTeam"),
            &format!("{singular}EpisodeId"),
            private_episode,
        )
        .await?;
        let add = async |records: &[Uuid], episode: Uuid| {
            post_json(
                &router,
                &format!("/{singular}-episode-member/add-{singular}s"),
                &[
                    ("authorization", auth.as_str()),
                    (HEADER_PROJECT_ID, project.as_str()),
                ],
                &json!({ format!("{singular}EpisodeId"): episode, format!("{singular}Ids"): records }),
            )
            .await
        };
        let members = async || {
            let sql = format!(
                r#"SELECT "{singular}Id", "{singular}EpisodeId" FROM "{kind}EpisodeMember"
                   WHERE "deletedAt" IS NULL ORDER BY "createdAt""#
            );
            sqlx::query_as::<_, (Uuid, Uuid)>(sqlx::AssertSqlSafe(sql))
                .fetch_all(&pool)
                .await
        };

        // The team that owns them may only view them.
        observers_may("Viewer");
        let (status, body) = add(&[open], private_episode).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{kind}: {body}");
        let refusal = format!("You do not have permission to add {singular}s to this episode. ");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(message.starts_with(&refusal), "{kind}: {body}");
        assert_eq!(members().await?, []);
        let (status, body) = add(&[open, private], open_episode).await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        assert_eq!(body["added"], json!([open]), "{kind}");
        let reason = format!("This {singular} is private, and none of the teams of yours that own it may add it to an episode.");
        let not_added = json!([{ "id": private, "reason": reason }]);
        assert_eq!(body["notAdded"], not_added, "{kind}");
        assert_eq!(members().await?, [(open, open_episode)]);

        // Where it may add to episodes as well, so may they.
        observers_may("ProjectMember");
        let (status, body) = add(&[private, also_open], private_episode).await?;
        assert_eq!(status, StatusCode::OK, "{kind}: {body}");
        assert_eq!(body["added"], json!([private, also_open]), "{kind}");
    }
    Ok(())
}

#[tokio::test]
async fn create_episode_with_initial_members_validates_atomically_and_adds_founders_pg(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let f = seed_fixtures(&pool).await?;
    let wired = build_wired_service(&pool)?;

    let inc_ep_table = find_table("IncidentEpisode").ok_or("IncidentEpisode table")?;
    let alert_ep_table = find_table("AlertEpisode").ok_or("AlertEpisode table")?;
    let owner_props = props_with_perms(f.owner_user, f.project_id, &["ProjectOwner"], Vec::new());

    // Seed incidents (Sev 3 public, Sev 1 public, Sev 3 private, plus another-project incident)
    let inc_low = insert_incident(
        &pool,
        f.project_id,
        f.inc_created_state,
        f.inc_sev3,
        10,
        "Latency",
        false,
    )
    .await?;
    let inc_high = insert_incident(
        &pool,
        f.project_id,
        f.inc_created_state,
        f.inc_sev1,
        11,
        "Total Outage",
        false,
    )
    .await?;
    let inc_private = insert_incident(
        &pool,
        f.project_id,
        f.inc_created_state,
        f.inc_sev3,
        12,
        "Private PII",
        true,
    )
    .await?;

    let other_inc_state = Uuid::new_v4();
    let other_inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created-o', '#ef4444', 1, TRUE)"#,
    )
    .bind(other_inc_state).bind(f.other_project_id).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order")
           VALUES ($1, 1, $2, 'Sev 1', 'sev-1-o', '#ef4444', 1)"#,
    )
    .bind(other_inc_sev)
    .bind(f.other_project_id)
    .execute(&pool)
    .await?;
    let inc_other_proj = insert_incident(
        &pool,
        f.other_project_id,
        other_inc_state,
        other_inc_sev,
        99,
        "Other Proj",
        false,
    )
    .await?;

    let make_inc_ep_create = |props: &InteractionProps, ids_to_add: Value| {
        let mut row = PgRow::new();
        row.insert("projectId".to_string(), json!(f.project_id.to_string()));
        row.insert("title".to_string(), json!("New Episode With Members"));
        let mut cb = CreateBy::new(row, props.clone());
        cb.misc_data_props
            .insert("incidentIdsToAdd".to_string(), ids_to_add);
        cb
    };

    // 1. Atomic refusal tests — NONE may create an episode or burn episodeNumber!
    // 1a. Non-array / invalid UUID / empty / >100
    for bad in [
        json!("not-array"),
        json!(["not-a-uuid"]),
        json!([]),
        json!((0..101)
            .map(|i| format!("00000000-0000-4000-8000-{i:012}"))
            .collect::<Vec<_>>()),
    ] {
        let res = wired
            .service
            .create_with(inc_ep_table, make_inc_ep_create(&owner_props, bad))
            .await;
        assert!(
            matches!(res, Err(DbError::BadData(_))),
            "expected BadData, got {res:?}"
        );
    }

    // 1b. Caller with CreateIncidentEpisode but WITHOUT CreateIncidentEpisodeMember -> NotAuthorized
    let no_member_perm = props_with_perms(
        f.limited_user,
        f.project_id,
        &["CreateIncidentEpisode", "ReadIncident"],
        Vec::new(),
    );
    let res_perm = wired
        .service
        .create_with(
            inc_ep_table,
            make_inc_ep_create(&no_member_perm, json!([inc_low.to_string()])),
        )
        .await;
    assert!(
        matches!(res_perm, Err(DbError::NotAuthorized(_))),
        "expected NotAuthorized, got {res_perm:?}"
    );

    // 1c. Cross-project incident ID -> BadData
    let res_cross = wired
        .service
        .create_with(
            inc_ep_table,
            make_inc_ep_create(
                &owner_props,
                json!([inc_low.to_string(), inc_other_proj.to_string()]),
            ),
        )
        .await;
    assert!(
        matches!(res_cross, Err(DbError::BadData(ref m)) if m.contains("do not exist in this project")),
        "expected cross-project refusal, got {res_cross:?}"
    );

    // 1d. Unreadable private incident ID for limited user -> BadData
    let limited_with_add = props_with_perms(
        f.limited_user,
        f.project_id,
        &[
            "CreateIncidentEpisode",
            "CreateIncidentEpisodeMember",
            "ReadIncident",
        ],
        Vec::new(),
    );
    let res_priv_hidden = wired
        .service
        .create_with(
            inc_ep_table,
            make_inc_ep_create(&limited_with_add, json!([inc_private.to_string()])),
        )
        .await;
    assert!(
        matches!(res_priv_hidden, Err(DbError::BadData(ref m)) if m.contains("do not exist in this project")),
        "expected hidden private refusal, got {res_priv_hidden:?}"
    );

    // Confirm ZERO IncidentEpisode rows exist after all 4 refusals (atomic!)
    let ep_count_before: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncidentEpisode" WHERE "projectId" = $1"#,
    )
    .bind(f.project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ep_count_before, 0,
        "refused creates must not leave behind episodes"
    );

    // 2. Happy path: create IncidentEpisode with [inc_low, inc_high, inc_private] & NO severity ->
    //    defaults severity to Sev 1, creates 3 founding members (isOwnerNotifiedOfIncidentAdded=true),
    //    fires 2 public workflows (skips private), updates incidentCount=3, writes EpisodeCreated + IncidentAdded feed!
    let created = wired
        .service
        .create_with(
            inc_ep_table,
            make_inc_ep_create(
                &owner_props,
                json!([
                    inc_low.to_string(),
                    inc_high.to_string(),
                    inc_private.to_string(),
                    inc_low.to_string() // duplicate ignored cleanly
                ]),
            ),
        )
        .await?;
    let ep_id_str = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing episode _id")?;
    let ep_id = Uuid::parse_str(ep_id_str)?;
    assert_eq!(
        created
            .record
            .get("incidentSeverityId")
            .and_then(Value::as_str),
        Some(f.inc_sev1.to_string().as_str()),
        "expected severity defaulted to most severe founding member (Sev 1)"
    );
    assert_eq!(
        created.record.get("incidentCount").and_then(Value::as_i64),
        Some(3)
    );

    // Verify founding member rows in DB
    let member_rows = sqlx::query(
        r#"SELECT "incidentId", "addedBy", "addedByUserId", "createdByUserId", "isOwnerNotifiedOfIncidentAdded"
           FROM "IncidentEpisodeMember"
           WHERE "incidentEpisodeId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(ep_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(member_rows.len(), 3);
    for row in &member_rows {
        assert_eq!(
            row.try_get::<Option<String>, _>("addedBy")?.as_deref(),
            Some("manual")
        );
        assert_eq!(
            row.try_get::<Option<Uuid>, _>("addedByUserId")?,
            Some(f.owner_user)
        );
        assert_eq!(
            row.try_get::<Option<Uuid>, _>("createdByUserId")?,
            Some(f.owner_user)
        );
        assert_eq!(
            row.try_get::<Option<bool>, _>("isOwnerNotifiedOfIncidentAdded")?,
            Some(true)
        );
    }

    // Verify WorkflowTriggerEvent emitted for 2 public founding members and SKIPPED for private!
    let inc_member_wfs: Vec<_> = wired
        .workflows
        .events()
        .into_iter()
        .filter(|e| e.table_name == "IncidentEpisodeMember" && e.trigger == "on-create")
        .collect();
    assert_eq!(inc_member_wfs.len(), 2, "got {inc_member_wfs:?}");
    assert!(inc_member_wfs
        .iter()
        .all(|e| e.data.get("incidentId").and_then(Value::as_str)
            != Some(inc_private.to_string().as_str())));

    // Verify consolidated EpisodeCreated + IncidentAdded feed entries on IncidentEpisodeFeed!
    let ep_feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "incidentEpisodeFeedEventType" FROM "IncidentEpisodeFeed"
           WHERE "incidentEpisodeId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(ep_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        ep_feeds.iter().any(|t| t == "EpisodeCreated"),
        "feeds={ep_feeds:?}"
    );
    assert!(
        ep_feeds.iter().any(|t| t == "IncidentAdded"),
        "feeds={ep_feeds:?}"
    );

    // 3. Single-episode membership refusal when limitIncidentsToOneEpisode = TRUE!
    sqlx::query(r#"UPDATE "Project" SET "limitIncidentsToOneEpisode" = TRUE WHERE "_id" = $1"#)
        .bind(f.project_id)
        .execute(&pool)
        .await?;
    let res_single = wired
        .service
        .create_with(
            inc_ep_table,
            make_inc_ep_create(
                &owner_props,
                json!([inc_low.to_string(), inc_high.to_string()]),
            ),
        )
        .await;
    assert!(
        matches!(
            res_single,
            Err(DbError::BadData(ref m))
                if m.contains("INC-10 and INC-11 are already in an episode")
        ),
        "expected single-episode refusal naming INC-10 and INC-11, got {res_single:?}"
    );
    let ep_count_after_single: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "IncidentEpisode" WHERE "projectId" = $1"#,
    )
    .bind(f.project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        ep_count_after_single, 1,
        "single-membership refusal must not create an episode"
    );

    // 4. AlertEpisode with miscDataProps.alertIdsToAdd (happy path + single-membership atomic refusal)!
    let alert_low = insert_alert(
        &pool,
        f.project_id,
        f.alert_created_state,
        f.alert_sev3,
        20,
        "CPU Warm",
        false,
    )
    .await?;
    let alert_high = insert_alert(
        &pool,
        f.project_id,
        f.alert_created_state,
        f.alert_sev1,
        21,
        "Node Down",
        false,
    )
    .await?;
    let alert_priv = insert_alert(
        &pool,
        f.project_id,
        f.alert_created_state,
        f.alert_sev3,
        22,
        "Secret Alert",
        true,
    )
    .await?;

    let mut a_row = PgRow::new();
    a_row.insert("projectId".to_string(), json!(f.project_id.to_string()));
    a_row.insert("title".to_string(), json!("New Alert Episode"));
    let mut a_cb = CreateBy::new(a_row, owner_props.clone());
    a_cb.misc_data_props.insert(
        "alertIdsToAdd".to_string(),
        json!([
            alert_low.to_string(),
            alert_high.to_string(),
            alert_priv.to_string()
        ]),
    );
    let a_created = wired.service.create_with(alert_ep_table, a_cb).await?;
    let a_ep_id = Uuid::parse_str(
        a_created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing alert episode _id")?,
    )?;
    assert_eq!(
        a_created
            .record
            .get("alertSeverityId")
            .and_then(Value::as_str),
        Some(f.alert_sev1.to_string().as_str())
    );
    assert_eq!(
        a_created.record.get("alertCount").and_then(Value::as_i64),
        Some(3)
    );

    let a_members = sqlx::query(
        r#"SELECT "alertId", "isOwnerNotifiedOfAlertAdded" FROM "AlertEpisodeMember"
           WHERE "alertEpisodeId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(a_ep_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(a_members.len(), 3);
    assert!(a_members.iter().all(|r| r
        .try_get::<Option<bool>, _>("isOwnerNotifiedOfAlertAdded")
        .ok()
        .flatten()
        == Some(true)));

    let alert_member_wfs: Vec<_> = wired
        .workflows
        .events()
        .into_iter()
        .filter(|e| e.table_name == "AlertEpisodeMember" && e.trigger == "on-create")
        .collect();
    assert_eq!(alert_member_wfs.len(), 2, "got {alert_member_wfs:?}");

    let a_feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "alertEpisodeFeedEventType" FROM "AlertEpisodeFeed"
           WHERE "alertEpisodeId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(a_ep_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        a_feeds.iter().any(|t| t == "EpisodeCreated"),
        "a_feeds={a_feeds:?}"
    );
    assert!(
        a_feeds.iter().any(|t| t == "AlertAdded"),
        "a_feeds={a_feeds:?}"
    );

    // Single-episode membership refusal for AlertEpisode
    sqlx::query(r#"UPDATE "Project" SET "limitAlertsToOneEpisode" = TRUE WHERE "_id" = $1"#)
        .bind(f.project_id)
        .execute(&pool)
        .await?;
    let mut a_row2 = PgRow::new();
    a_row2.insert("projectId".to_string(), json!(f.project_id.to_string()));
    a_row2.insert("title".to_string(), json!("Should Refuse"));
    let mut a_cb2 = CreateBy::new(a_row2, owner_props);
    a_cb2
        .misc_data_props
        .insert("alertIdsToAdd".to_string(), json!([alert_low.to_string()]));
    let a_refused = wired.service.create_with(alert_ep_table, a_cb2).await;
    assert!(
        matches!(
            a_refused,
            Err(DbError::BadData(ref m)) if m.contains("Alert ALT-20 is already in an episode")
        ),
        "expected single-episode alert refusal, got {a_refused:?}"
    );

    Ok(())
}
