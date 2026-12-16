//! Live PostgreSQL integration tests for `ShownImageAccess` (#14161) and
//! `CustomFieldFileAPI` (#14162) directly over `PgCoreStore` + `build_router`
//! with zero test-store overlays.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::shown_image_access::record_shown_images;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::or_skip;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type UserTokens = Vec<(&'static str, String)>;

const JWT_SECRET: &str = "file-access-pg-jwt-secret";
const ENCRYPTION_SECRET: &str = "file-access-pg-encryption-secret";

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";

const MASTER: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const OWNER: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const MEMBER: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
const LABEL_MEMBER: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const OWNED_MEMBER: &str = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
const MONITOR_MEMBER: &str = "ffffffff-ffff-4fff-8fff-ffffffffffff";
const BLOCKED_MEMBER: &str = "99999999-9999-4999-8999-999999999999";

const TEAM_OWNED: &str = "77777777-7777-4777-8777-777777777777";
const LABEL_A: &str = "66666666-6666-4666-8666-666666666661";
const LABEL_B: &str = "66666666-6666-4666-8666-666666666662";

const READ_INCIDENT_API_KEY: &str = "0a000000-0000-4000-8000-000000000011";
const READ_MONITOR_API_KEY: &str = "0a000000-0000-4000-8000-000000000012";

fn uuid(s: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(Uuid::parse_str(s)?)
}

async fn seed_base_entities(pool: &PgPool) -> TestResult {
    for (uid, email, master) in [
        (MASTER, "master@example.com", true),
        (OWNER, "owner@example.com", false),
        (MEMBER, "member@example.com", false),
        (LABEL_MEMBER, "label@example.com", false),
        (OWNED_MEMBER, "owned@example.com", false),
        (MONITOR_MEMBER, "monitor@example.com", false),
        (BLOCKED_MEMBER, "blocked@example.com", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
               "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
               VALUES ($1, $2, 'User', $3, 'hash', true, $4, false, false, 1)"#,
        )
        .bind(uuid(uid)?)
        .bind(email)
        .bind(format!("user-{uid}"))
        .bind(master)
        .execute(pool)
        .await?;
    }

    for (pid, name) in [(PROJECT, "Primary"), (OTHER_PROJECT, "Other")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ($1, $2, $3, 1)"#,
        )
        .bind(uuid(pid)?)
        .bind(name)
        .bind(format!("proj-{pid}"))
        .execute(pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'Owned Team', 'owned-team-1234567890', 1)"#,
    )
    .bind(uuid(TEAM_OWNED)?)
    .bind(uuid(PROJECT)?)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
           VALUES ($1, $2, $3, true, 1)"#,
    )
    .bind(uuid(PROJECT)?)
    .bind(uuid(TEAM_OWNED)?)
    .bind(uuid(OWNED_MEMBER)?)
    .execute(pool)
    .await?;

    for (lid, name) in [(LABEL_A, "Alpha"), (LABEL_B, "Beta")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "isArchived", "version")
               VALUES ($1, $2, $3, $4, '#3498db', false, 1)"#,
        )
        .bind(uuid(lid)?)
        .bind(uuid(PROJECT)?)
        .bind(name)
        .bind(format!("label-{lid}"))
        .execute(pool)
        .await?;
    }

    Ok(())
}

fn build_app_and_tokens(pool: &PgPool) -> Result<(Router, UserTokens), Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    for pid in [PROJECT, OTHER_PROJECT] {
        resolver.add_project(ProjectAuthState {
            project_id: pid.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }

    let all_users = [
        (MASTER, true),
        (OWNER, false),
        (MEMBER, false),
        (LABEL_MEMBER, false),
        (OWNED_MEMBER, false),
        (MONITOR_MEMBER, false),
        (BLOCKED_MEMBER, false),
    ];
    let mut tokens = Vec::new();
    for (uid, is_master) in all_users {
        resolver.set_user_global_permissions(
            uid,
            UserGlobalAccessPermission {
                project_ids: vec![PROJECT.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            is_master_admin: is_master,
            session_id: Some(Uuid::new_v4().to_string()),
            exp: Some(4_102_444_800),
        })?;
        tokens.push((uid, token));
    }

    resolver.set_user_tenant_permissions(
        OWNER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        LABEL_MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Labels)
                .with_labels([LABEL_A])],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        OWNED_MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")
                .with_scope(PermissionScope::Owned)
                .with_team(TEAM_OWNED, Some("Owned Team"))],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        MONITOR_MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectMonitor")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        BLOCKED_MEMBER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ReadProjectIncident"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    resolver.add_project_api_key(
        uuid(READ_INCIDENT_API_KEY)?,
        PROJECT,
        "0a000000-0000-4000-8000-0000000000b1",
        "IncidentReaderKey",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    resolver.add_project_api_key(
        uuid(READ_MONITOR_API_KEY)?,
        PROJECT,
        "0a000000-0000-4000-8000-0000000000b2",
        "MonitorReaderKey",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectMonitor")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );

    let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(ENCRYPTION_SECRET));
    let config = CoreDomainConfig {
        encryption_secret: ENCRYPTION_SECRET.to_string(),
        billing_enabled: false,
        ..CoreDomainConfig::default()
    };
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        config, resolver, store,
    ));
    Ok((build_router(state), tokens))
}

fn token_for<'a>(tokens: &'a [(&'static str, String)], uid: &str) -> &'a str {
    tokens
        .iter()
        .find(|(id, _)| *id == uid)
        .map_or("", |(_, tok)| tok.as_str())
}

async fn send_get(
    app: &Router,
    uri: &str,
    bearer: Option<&str>,
    api_key: Option<&str>,
) -> Result<(StatusCode, Vec<u8>), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(key) = api_key {
        builder = builder
            .header("apikey", key)
            .header(HEADER_PROJECT_ID, PROJECT);
    }
    let req = builder.body(Body::empty())?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, bytes))
}

#[tokio::test]
async fn shown_image_access_enforces_table_label_owned_markdown_and_json_rbac_on_postgres(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_base_entities(&pool).await?;

    let state_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" ("projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, 'Identified', 'identified-1234567890', '#e74c3c', 1, 1) RETURNING "_id""#,
    )
    .bind(uuid(PROJECT)?)
    .fetch_one(&pool)
    .await?;
    let severity_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" ("projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, 'Critical', 'critical-1234567890', '#e74c3c', 1, 1) RETURNING "_id""#,
    )
    .bind(uuid(PROJECT)?)
    .fetch_one(&pool)
    .await?;

    let file_id = Uuid::new_v4();
    let token_hex = "aabbccddeeff00112233445566778899";
    let png_bytes: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "createdByUserId", "imageAccessToken",
           "isPublic", "name", "fileType", "file", "slug", "version")
           VALUES ($1, $2, $3, $4, false, 'outage.png', 'image/png', $5, 'outage-1234567890', 1)"#,
    )
    .bind(file_id)
    .bind(uuid(PROJECT)?)
    .bind(uuid(OWNER)?)
    .bind(token_hex)
    .bind(png_bytes)
    .execute(&pool)
    .await?;

    let incident_id = Uuid::new_v4();
    let md = format!("Outage screenshot: ![outage.png](https://oneuptime.example/file/image/access-token/{token_hex})");
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "description", "slug",
           "currentIncidentStateId", "incidentSeverityId", "version")
           VALUES ($1, $2, 'DB Outage', $3, 'db-outage-1234567890', $4, $5, 1)"#,
    )
    .bind(incident_id)
    .bind(uuid(PROJECT)?)
    .bind(&md)
    .bind(state_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;

    // Attach LABEL_B (LABEL_MEMBER only has LABEL_A).
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(uuid(LABEL_B)?)
        .execute(&pool)
        .await?;

    // Record ShownImage via our SQL helper.
    record_shown_images(
        &pool,
        "Incident",
        &[incident_id],
        &[uuid(PROJECT)?],
        &[token_hex.to_string()],
    )
    .await?;

    let (app, tokens) = build_app_and_tokens(&pool)?;
    let uri = format!("/api/file/image/access-token/{token_hex}");

    // 1. Project-wide ReadIncident member sees it; uploader and master see it.
    for uid in [MEMBER, OWNER, MASTER] {
        let (status, body) = send_get(&app, &uri, Some(token_for(&tokens, uid)), None).await?;
        assert_eq!(status, StatusCode::OK, "expected 200 for {uid}");
        assert_eq!(body, png_bytes);
    }

    // 2. Label-scoped member (LABEL_A only), monitor-only member, blocked member,
    //    and owned-only member (team does not own incident) are all denied (404).
    for uid in [LABEL_MEMBER, MONITOR_MEMBER, BLOCKED_MEMBER, OWNED_MEMBER] {
        let (status, _) = send_get(&app, &uri, Some(token_for(&tokens, uid)), None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "expected 404 for {uid}");
    }

    // 3. Granting LABEL_A on the incident immediately opens the image to LABEL_MEMBER.
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(uuid(LABEL_A)?)
        .execute(&pool)
        .await?;
    let (status, body) = send_get(&app, &uri, Some(token_for(&tokens, LABEL_MEMBER)), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png_bytes);

    // 4. Adding TEAM_OWNED as an incident owner opens it to OWNED_MEMBER (proving user_team_ids enrichment).
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerTeam" ("projectId", "incidentId", "teamId", "isOwnerNotified", "version")
           VALUES ($1, $2, $3, false, 1)"#,
    )
    .bind(uuid(PROJECT)?)
    .bind(incident_id)
    .bind(uuid(TEAM_OWNED)?)
    .execute(&pool)
    .await?;
    let (status, body) = send_get(&app, &uri, Some(token_for(&tokens, OWNED_MEMBER)), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png_bytes);

    // 5. Editing the incident to remove the token revokes access even while ShownImage row stays.
    sqlx::query(r#"UPDATE "Incident" SET "description" = 'Image removed' WHERE "_id" = $1"#)
        .bind(incident_id)
        .execute(&pool)
        .await?;
    let (status, _) = send_get(&app, &uri, Some(token_for(&tokens, MEMBER)), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // Uploader still sees their own uploaded project image.
    let (status, _) = send_get(&app, &uri, Some(token_for(&tokens, OWNER)), None).await?;
    assert_eq!(status, StatusCode::OK);

    // 6. Putting the image in a Markdown custom field (vs a Text custom field):
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" ("projectId", "name", "customFieldType", "version")
           VALUES ($1, 'Runbook', 'Markdown', 1), ($1, 'PlainText', 'Text', 1)"#,
    )
    .bind(uuid(PROJECT)?)
    .execute(&pool)
    .await?;
    // First put the token ONLY in the Text custom field -> NOT shown!
    sqlx::query(r#"UPDATE "Incident" SET "customFields" = $2 WHERE "_id" = $1"#)
        .bind(incident_id)
        .bind(json!({ "PlainText": format!("/file/image/access-token/{token_hex}") }))
        .execute(&pool)
        .await?;
    let (status, _) = send_get(&app, &uri, Some(token_for(&tokens, MEMBER)), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Now put the token in the Markdown custom field -> shown!
    sqlx::query(r#"UPDATE "Incident" SET "customFields" = $2 WHERE "_id" = $1"#)
        .bind(incident_id)
        .bind(json!({ "Runbook": format!("![x](/file/image/access-token/{token_hex})") }))
        .execute(&pool)
        .await?;
    let (status, _) = send_get(&app, &uri, Some(token_for(&tokens, MEMBER)), None).await?;
    assert_eq!(status, StatusCode::OK);

    // 7. JSON-embedded Markdown in Monitor.monitorSteps opens the image to MONITOR_MEMBER!
    let monitor_status_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" ("projectId", "name", "slug", "color", "priority", "isArchived", "version")
           VALUES ($1, 'Operational', 'operational-1234567890', '#2ecc71', 1, false, 1) RETURNING "_id""#,
    )
    .bind(uuid(PROJECT)?)
    .fetch_one(&pool)
    .await?;
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "monitorSteps", "disableActiveMonitoring",
           "disableActiveMonitoringBecauseOfManualIncident",
           "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
           "isArchived", "isOwnerNotifiedOfResourceCreation",
           "keepMonitoringDuringIncidents", "keepResponseContent", "version")
           VALUES ($1, $2, 'API Health', 'api-health-1234567890', 'API', $3, $4,
                   false, false, false, false, false, false, false, 1)"#,
    )
    .bind(monitor_id)
    .bind(uuid(PROJECT)?)
    .bind(monitor_status_id)
    .bind(json!({
        "monitorStepsInstanceArray": [{
            "remediationNotes": format!("![step](/file/image/access-token/{token_hex})")
        }]
    }))
    .execute(&pool)
    .await?;
    record_shown_images(
        &pool,
        "Monitor",
        &[monitor_id],
        &[uuid(PROJECT)?],
        &[token_hex.to_string()],
    )
    .await?;
    let (status, body) =
        send_get(&app, &uri, Some(token_for(&tokens, MONITOR_MEMBER)), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, png_bytes);

    Ok(())
}

#[tokio::test]
async fn custom_field_file_api_enforces_table_label_owned_block_and_api_key_rbac_on_postgres(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_base_entities(&pool).await?;

    let state_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentState" ("projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, 'Identified', 'identified-cf-1234567890', '#e74c3c', 1, 1) RETURNING "_id""#,
    )
    .bind(uuid(PROJECT)?)
    .fetch_one(&pool)
    .await?;
    let severity_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" ("projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, 'High', 'high-cf-1234567890', '#e74c3c', 1, 1) RETURNING "_id""#,
    )
    .bind(uuid(PROJECT)?)
    .fetch_one(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" ("projectId", "name", "customFieldType", "version")
           VALUES ($1, 'Attachments', 'MultipleFiles', 1)"#,
    )
    .bind(uuid(PROJECT)?)
    .execute(&pool)
    .await?;

    let file_id = Uuid::new_v4();
    let foreign_file_id = Uuid::new_v4();
    let pdf_bytes: &[u8] = b"%PDF-1.7 confidential report";
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "createdByUserId", "isPublic", "name",
           "fileType", "file", "slug", "version")
           VALUES ($1, $2, $3, false, 'report.pdf', 'application/pdf', $4, 'report-1234567890', 1)"#,
    )
    .bind(file_id)
    .bind(uuid(PROJECT)?)
    .bind(uuid(OWNER)?)
    .bind(pdf_bytes)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "createdByUserId", "isPublic", "name",
           "fileType", "file", "slug", "version")
           VALUES ($1, $2, $3, false, 'foreign.pdf', 'application/pdf', $4, 'foreign-1234567890', 1)"#,
    )
    .bind(foreign_file_id)
    .bind(uuid(OTHER_PROJECT)?)
    .bind(uuid(OWNER)?)
    .bind(b"foreign-secret".as_slice())
    .execute(&pool)
    .await?;

    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId",
           "incidentSeverityId", "customFields", "version")
           VALUES ($1, $2, 'Sec Incident', 'sec-incident-1234567890', $3, $4, $5, 1)"#,
    )
    .bind(incident_id)
    .bind(uuid(PROJECT)?)
    .bind(state_id)
    .bind(severity_id)
    .bind(json!({
        "Attachments": [
            { "fileId": file_id.to_string(), "name": "report.pdf" },
            { "fileId": foreign_file_id.to_string(), "name": "foreign.pdf" }
        ]
    }))
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(uuid(LABEL_B)?)
        .execute(&pool)
        .await?;

    let (app, tokens) = build_app_and_tokens(&pool)?;
    let uri = format!("/api/custom-field-file/{PROJECT}/incident/{incident_id}/{file_id}");
    let foreign_uri =
        format!("/api/custom-field-file/{PROJECT}/incident/{incident_id}/{foreign_file_id}");

    // 1. Permitted readers: MEMBER (ReadIncident), OWNER, MASTER, and ReadIncident API key.
    for uid in [MEMBER, OWNER, MASTER] {
        let (status, body) = send_get(&app, &uri, Some(token_for(&tokens, uid)), None).await?;
        assert_eq!(status, StatusCode::OK, "expected 200 for {uid}");
        assert_eq!(body, pdf_bytes);
    }
    let (status, body) = send_get(&app, &uri, None, Some(READ_INCIDENT_API_KEY)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, pdf_bytes);

    // 2. Denied callers (all masked as 404):
    //    - LABEL_MEMBER (only LABEL_A, incident has LABEL_B)
    //    - OWNED_MEMBER (team does not own incident yet)
    //    - MONITOR_MEMBER (only ReadMonitor)
    //    - BLOCKED_MEMBER (table-wide block on ReadIncident)
    //    - ReadMonitor API key
    for uid in [LABEL_MEMBER, OWNED_MEMBER, MONITOR_MEMBER, BLOCKED_MEMBER] {
        let (status, _) = send_get(&app, &uri, Some(token_for(&tokens, uid)), None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "expected 404 for {uid}");
    }
    let (status, _) = send_get(&app, &uri, None, Some(READ_MONITOR_API_KEY)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 3. Cross-project file held inside customFields is NEVER served, even to owner or master.
    for uid in [OWNER, MASTER] {
        let (status, _) = send_get(&app, &foreign_uri, Some(token_for(&tokens, uid)), None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    // 4. Attaching LABEL_A opens download to LABEL_MEMBER.
    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(uuid(LABEL_A)?)
        .execute(&pool)
        .await?;
    let (status, body) = send_get(&app, &uri, Some(token_for(&tokens, LABEL_MEMBER)), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, pdf_bytes);

    // 5. Making TEAM_OWNED an incident owner opens download to OWNED_MEMBER.
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerTeam" ("projectId", "incidentId", "teamId", "isOwnerNotified", "version")
           VALUES ($1, $2, $3, false, 1)"#,
    )
    .bind(uuid(PROJECT)?)
    .bind(incident_id)
    .bind(uuid(TEAM_OWNED)?)
    .execute(&pool)
    .await?;
    let (status, body) = send_get(&app, &uri, Some(token_for(&tokens, OWNED_MEMBER)), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, pdf_bytes);

    Ok(())
}

/// `#14421` Finding 8 (HTTP `Range` / `206 Partial Content` / `416 Range Not Satisfiable`
/// + `Accept-Ranges: bytes` for uploaded videos) & Finding 7 (`publishWhenShown` for due
/// scheduled status-page announcement images).
#[tokio::test]
async fn file_routes_support_http_range_requests_and_promote_due_announcements() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_base_entities(&pool).await?;

    let video_id = Uuid::new_v4();
    let video_bytes: &[u8] = b"0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "createdByUserId", "isPublic", "name",
           "fileType", "file", "slug", "version")
           VALUES ($1, $2, $3, true, 'demo.mp4', 'video/mp4', $4, 'demo-mp4-123456', 1)"#,
    )
    .bind(video_id)
    .bind(uuid(PROJECT)?)
    .bind(uuid(OWNER)?)
    .bind(video_bytes)
    .execute(&pool)
    .await?;

    let (app, _tokens) = build_app_and_tokens(&pool)?;
    let public_uri = format!("/api/file/image/{video_id}");

    // 1. Full GET advertises `Accept-Ranges: bytes`.
    let full_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(&public_uri)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(full_resp.status(), StatusCode::OK);
    assert_eq!(
        full_resp
            .headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        full_resp.into_body().collect().await?.to_bytes().as_ref(),
        video_bytes
    );

    // 2. Safari/iOS initial probe `Range: bytes=0-1` returns 206 + exact 2 bytes + Content-Range.
    let probe_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(&public_uri)
                .header("range", "bytes=0-1")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(probe_resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        probe_resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 0-1/16")
    );
    assert_eq!(
        probe_resp
            .headers()
            .get("accept-ranges")
            .and_then(|v| v.to_str().ok()),
        Some("bytes")
    );
    assert_eq!(
        probe_resp.into_body().collect().await?.to_bytes().as_ref(),
        b"01"
    );

    // 3. Suffix range `bytes=-4` and open-ended `bytes=12-`.
    let suffix_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(&public_uri)
                .header("range", "bytes=-4")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(suffix_resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        suffix_resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 12-15/16")
    );
    assert_eq!(
        suffix_resp.into_body().collect().await?.to_bytes().as_ref(),
        b"cdef"
    );

    let open_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(&public_uri)
                .header("range", "bytes=10-")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(open_resp.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        open_resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes 10-15/16")
    );
    assert_eq!(
        open_resp.into_body().collect().await?.to_bytes().as_ref(),
        b"abcdef"
    );

    // 4. Out-of-bounds range returns 416 Range Not Satisfiable with `Content-Range: bytes */16`.
    let oob_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(&public_uri)
                .header("range", "bytes=50-60")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(oob_resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);
    assert_eq!(
        oob_resp
            .headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()),
        Some("bytes */16")
    );

    // 5. Due scheduled public status page announcement promotes its private image on fetch
    //    via `/api/file/image/access-token/{token}` (`#14421` Finding 7).
    let ann_file_id = Uuid::new_v4();
    let ann_token = "11223344556677889900aabbccddeeff";
    let ann_bytes: &[u8] = b"\x89PNG\r\n\x1a\nannouncement";
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "projectId", "createdByUserId", "isPublic", "name",
           "fileType", "file", "slug", "imageAccessToken", "version")
           VALUES ($1, $2, $3, false, 'ann.png', 'image/png', $4, 'ann-123456', $5, 1)"#,
    )
    .bind(ann_file_id)
    .bind(uuid(PROJECT)?)
    .bind(uuid(OWNER)?)
    .bind(ann_bytes)
    .bind(ann_token)
    .execute(&pool)
    .await?;

    let sp_id = Uuid::new_v4();
    let ann_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage")
           VALUES ($1, 1, $2, 'Public SP', 'public-sp-123', true)"#,
    )
    .bind(sp_id)
    .bind(uuid(PROJECT)?)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" ("_id", "version", "projectId", "title",
           "description", "showAnnouncementAt", "endAnnouncementAt")
           VALUES ($1, 1, $2, 'Upgrade', $3, now() - interval '5 minutes', now() + interval '1 hour')"#,
    )
    .bind(ann_id)
    .bind(uuid(PROJECT)?)
    .bind(format!("See ![banner](/api/file/image/access-token/{ann_token})"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AnnouncementStatusPage" ("announcementId", "statusPageId")
           VALUES ($1, $2)"#,
    )
    .bind(ann_id)
    .bind(sp_id)
    .execute(&pool)
    .await?;

    // Anonymous fetch succeeds (200) and flips File.isPublic = true!
    let (ann_status, ann_body) = send_get(
        &app,
        &format!("/api/file/image/access-token/{ann_token}"),
        None,
        None,
    )
    .await?;
    assert_eq!(ann_status, StatusCode::OK);
    assert_eq!(ann_body, ann_bytes);
    let promoted: bool = sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
        .bind(ann_file_id)
        .fetch_one(&pool)
        .await?;
    assert!(
        promoted,
        "due scheduled announcement image must be promoted to isPublic = true"
    );

    Ok(())
}
