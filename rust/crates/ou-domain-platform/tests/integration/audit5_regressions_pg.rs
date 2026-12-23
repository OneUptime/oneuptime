//! Audit Round 5 live PostgreSQL & ClickHouse regression suite for `ou-domain-platform`:
//! - `A5-T3-03` (#16832): Validate public follow-up reply file uploads (MIME allowlist,
//!   non-empty base64, <=10MB/file, <=20MB total) and strictly forbid caller-supplied
//!   `fileId` attachment or hard-deletion of existing project `"File"` rows.
//! - `A5-T3-11` (#16840): Allow project API keys on `/api/security-blocklist-feed/:id/{rotate,revoke}-secret`,
//!   `/api/data-source/test`, and `/api/data-source/query` while preserving write guards and tenant isolation.
//! - `A5-T3-12` (#16841): Enforce strict `Content-Type: application/json` (HTTP 415) on all
//!   calendar feed POST mutations including `/api/on-call-calendar/feed/rotate`, and support
//!   `ENCRYPTION_SECRET_PREVIOUS` fallback when decrypting saved feed tokens on `/current`.
//! - `A5-T3-13` (#16842): Persist recommended SLO error-budget policy tiers through `PgService::create`
//!   (setting `createdByUserId`, `createdByActorType = 'User'`, and firing `SloErrorBudgetPolicyTierHooks`
//!   so `ServiceLevelObjective.nextEvaluationAt` is pulled forward immediately).
//! - `A5-T8-06` (#16895): Full `CanaryGateAPI` (`POST /api/canary-gate/evaluate` and
//!   `POST /api/canary-gate/flagger`) mounted inside `build_api_router` with RBAC/API-key/tenant
//!   checks, live ClickHouse `SpanItemV3`/`ExceptionItemV3`/`MetricItemV3` cohort reads,
//!   Argo Rollouts aliases, and Flagger status-code/metadata contracts.

use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::format_clickhouse_datetime64;
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_platform::canary_gate::{
    CanaryCohortTelemetryQuery, CanaryCustomMetricSpec, CanaryExceptionCohortSnapshot,
    CanaryMetricCohortSnapshot, CanarySpanCohortSnapshot, CanaryTelemetryReader,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::public_form::validate_follow_up_reply_files;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::status_pages_forms::{FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE};
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::{build_api_router, build_router, PlatformAuth, PlatformError};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::{
    api_key_headers, project_api_key_headers, send, send_json, user_headers, TestResult,
};

fn pg_state(pool: PgPool, config: PlatformConfig) -> Arc<PlatformDomainState> {
    let store = Arc::new(PgPlatformStore::new(pool, &config));
    Arc::new(PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ))
}

async fn seed_user(pool: &PgPool, user_id: Uuid, email: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Audit5 User', $2, $3, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(email)
    .bind(format!("a5-u-{}", user_id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_slo(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let slo_id = Uuid::new_v4();
    let two_hours_out = Utc::now() + Duration::hours(2);
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" (
               "_id", "projectId", "name", "description", "slug", "sliType",
               "targetPercentage", "currentSliPercentage",
               "errorBudgetRemainingPercentage", "errorBudgetRemainingSeconds",
               "currentBurnRate", "sloStatus", "windowType", "windowDays",
               "multiMonitorMode", "atRiskThresholdPercentage", "deploymentsAllowed",
               "nextEvaluationAt", "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, $2, $3, 'SLO desc', $4, 'Monitor Uptime',
               99.9, 99.95, 85.0, 2200, 0.4, 'Healthy', 'Rolling', 30,
               'Any Monitor Down', 20, true, $5, 1, 'System', NOW(), NOW()
           )"#,
    )
    .bind(slo_id)
    .bind(project_id)
    .bind(name)
    .bind(format!("slo-{}", slo_id.simple()))
    .bind(two_hours_out)
    .execute(pool)
    .await?;
    Ok(slo_id)
}

#[derive(Debug, Clone)]
struct StaticCanaryReader {
    spans: CanarySpanCohortSnapshot,
    exceptions: CanaryExceptionCohortSnapshot,
}

#[async_trait]
impl CanaryTelemetryReader for StaticCanaryReader {
    async fn read_span_cohort_telemetry(
        &self,
        _query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanarySpanCohortSnapshot, PlatformError> {
        Ok(self.spans.clone())
    }

    async fn read_exception_cohort_telemetry(
        &self,
        _query: &CanaryCohortTelemetryQuery,
    ) -> Result<CanaryExceptionCohortSnapshot, PlatformError> {
        Ok(self.exceptions.clone())
    }

    async fn read_metric_cohort_telemetry(
        &self,
        _query: &CanaryCohortTelemetryQuery,
        _metric_spec: &CanaryCustomMetricSpec,
    ) -> Result<CanaryMetricCohortSnapshot, PlatformError> {
        Ok(CanaryMetricCohortSnapshot::default())
    }
}

#[tokio::test]
async fn a5_t3_03_public_form_follow_up_reply_validates_files_and_forbids_file_id_pg() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "paymentProviderPlanId", "createdAt", "updatedAt"
           ) VALUES ($1, 1, 'Acme Forms', $2, 'Growth', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("a5-form-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let created_state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isCreatedState", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Created', $3, '#f59e0b', 1, true, NOW(), NOW())"#,
    )
    .bind(created_state_id)
    .bind(project_id)
    .bind(format!("st-{}", created_state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1, NOW(), NOW())"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .bind(format!("sev-{}", severity_id.simple()))
    .execute(&pool)
    .await?;

    // Seed an existing sensitive "File" in the same project (the victim file an attacker tries
    // to attach or hard-delete via a caller-supplied `fileId`).
    let victim_file_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "File" (
               "_id", "version", "projectId", "name", "fileType", "file", "slug", "isPublic",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'confidential.pdf', 'application/pdf', $3, $4, FALSE, NOW(), NOW())"#,
    )
    .bind(victim_file_id)
    .bind(project_id)
    .bind(b"%PDF-1.4 secret".as_slice())
    .bind(format!("file-{}", victim_file_id.simple()))
    .execute(&pool)
    .await?;

    let form_id = Uuid::new_v4();
    let share_key = Uuid::new_v4();
    let fields = json!([
        { "id": "title", "source": "TargetField", "label": "Title", "type": "ShortText", "targetField": "title", "isRequired": true },
        { "id": "email", "source": "Submitter", "label": "Email", "type": "Email", "submitterField": "Email", "isRequired": true }
    ]);
    sqlx::query(
        r#"INSERT INTO "Form" (
             "_id", "version", "projectId", "name", "shareKey", "isEnabled",
             "requireSignIn", "requireSsoForLogin", "enableFollowUps",
             "allowSignedInVisitorsToSeeAllRequests", "targetType",
             "fields", "targetSettings", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Support Form', $3, true, false, false, true, false, 'Incident', $4, $5, NOW(), NOW())"#,
    )
    .bind(form_id)
    .bind(project_id)
    .bind(share_key)
    .bind(&fields)
    .bind(json!({ "incidentSeverityId": severity_id.to_string() }))
    .execute(&pool)
    .await?;

    let config = PlatformConfig::default();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let hooked_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            store as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(hooked_svc),
    );
    let router = crate::common::router(state);
    let base_hdrs = [
        ("origin", "https://oneuptime.com"),
        (FORM_PAGE_HEADER, FORM_PAGE_HEADER_VALUE),
    ];

    // Submit the form to obtain a real follow-up credential.
    let sub = send_json(
        &router,
        Method::POST,
        &format!("/api/form/public/{share_key}/submit"),
        &base_hdrs,
        &json!({ "data": { "answers": { "title": "API Error", "email": "alice@acme.test" } } }),
    )
    .await?;
    assert_eq!(sub.status, StatusCode::OK, "{}", sub.text()?);
    let cred = sub.json()?["followUp"]["credential"]
        .as_str()
        .ok_or("missing followUp.credential")?
        .to_owned();
    let reply_path = format!("/api/form/public/{share_key}/follow-up/reply");

    // 1. Caller-supplied `fileId` paired with an invalid second file MUST return 400
    //    AND MUST NOT hard-delete or attach `victim_file_id`!
    let attack_delete = send_json(
        &router,
        Method::POST,
        &reply_path,
        &base_hdrs,
        &json!({
            "access": { "credential": cred },
            "answers": {
                "message": "Probe delete",
                "files": [
                    { "fileId": victim_file_id },
                    { "name": "broken.txt", "fileType": "text/plain", "data": "%%%not-base64%%%" }
                ]
            }
        }),
    )
    .await?;
    assert_eq!(
        attack_delete.status,
        StatusCode::BAD_REQUEST,
        "caller-supplied fileId must be rejected: {}",
        attack_delete.text()?
    );
    let victim_exists: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "File" WHERE "_id" = $1"#)
        .bind(victim_file_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        victim_exists, 1,
        "victim File MUST NOT be hard-deleted by rollback!"
    );

    // 2. Caller-supplied `fileId` alone MUST be rejected (400) and never attached!
    let attack_attach = send_json(
        &router,
        Method::POST,
        &reply_path,
        &base_hdrs,
        &json!({
            "access": { "credential": cred },
            "answers": {
                "message": "Probe attach",
                "files": [{ "fileId": victim_file_id }]
            }
        }),
    )
    .await?;
    assert_eq!(attack_attach.status, StatusCode::BAD_REQUEST);
    let victim_attached: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNoteFile" WHERE "fileId" = $1"#,
    )
    .bind(victim_file_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(victim_attached, 0, "victim File MUST NOT be attached");

    // 3. Disallowed MIME types (`text/html`, `image/svg+xml`, `application/javascript`) -> 400.
    let small_b64 = BASE64_STANDARD.encode(b"<script>alert(1)</script>");
    for bad_mime in ["text/html", "image/svg+xml", "application/javascript"] {
        let bad = send_json(
            &router,
            Method::POST,
            &reply_path,
            &base_hdrs,
            &json!({
                "access": { "credential": cred },
                "answers": {
                    "message": "Disallowed mime",
                    "files": [{ "name": "evil.html", "fileType": bad_mime, "data": small_b64 }]
                }
            }),
        )
        .await?;
        assert_eq!(
            bad.status,
            StatusCode::BAD_REQUEST,
            "MIME {bad_mime} must be rejected: {}",
            bad.text()?
        );
    }

    // 4. Empty data, >10 MB single file, and >20 MB total across files -> 400.
    let empty_resp = send_json(
        &router,
        Method::POST,
        &reply_path,
        &base_hdrs,
        &json!({
            "access": { "credential": cred },
            "answers": {
                "message": "Empty file",
                "files": [{ "name": "empty.txt", "fileType": "text/plain", "data": "" }]
            }
        }),
    )
    .await?;
    assert_eq!(empty_resp.status, StatusCode::BAD_REQUEST);

    let eleven_mb = BASE64_STANDARD.encode(vec![b'x'; 10 * 1024 * 1024 + 1024]);
    let oversized_single = send_json(
        &router,
        Method::POST,
        &reply_path,
        &base_hdrs,
        &json!({
            "access": { "credential": cred },
            "answers": {
                "message": "Too big single",
                "files": [{ "name": "big.txt", "fileType": "text/plain", "data": eleven_mb }]
            }
        }),
    )
    .await?;
    assert!(
        oversized_single.status == StatusCode::BAD_REQUEST
            || oversized_single.status == StatusCode::PAYLOAD_TOO_LARGE,
        "oversized single file must be rejected (400 or 413), got {}",
        oversized_single.status
    );
    let oversized_single_val =
        json!({ "name": "big.txt", "fileType": "text/plain", "data": eleven_mb });
    assert!(
        validate_follow_up_reply_files(&[&oversized_single_val], 5).is_err(),
        "validate_follow_up_reply_files must reject >10MB file"
    );

    let seven_mb = BASE64_STANDARD.encode(vec![b'y'; 7 * 1024 * 1024]);
    let seven_a = json!({ "name": "a.txt", "fileType": "text/plain", "data": seven_mb });
    let seven_b = json!({ "name": "b.txt", "fileType": "text/plain", "data": seven_mb });
    let seven_c = json!({ "name": "c.txt", "fileType": "text/plain", "data": seven_mb });
    assert!(
        validate_follow_up_reply_files(&[&seven_a, &seven_b, &seven_c], 5).is_err(),
        "validate_follow_up_reply_files must reject >20MB total across files"
    );

    // 5. Valid allowlisted file upload succeeds and stores a brand-new File row.
    let ok_b64 = BASE64_STANDARD.encode(b"diagnostic log snippet");
    let valid = send_json(
        &router,
        Method::POST,
        &reply_path,
        &base_hdrs,
        &json!({
            "access": { "credential": cred },
            "answers": {
                "message": "Attached logs",
                "files": [{ "name": "diag.txt", "fileType": "text/plain", "data": ok_b64 }]
            }
        }),
    )
    .await?;
    assert_eq!(valid.status, StatusCode::OK, "{}", valid.text()?);
    let attached_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNoteFile" WHERE "fileId" <> $1"#,
    )
    .bind(victim_file_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(attached_count, 1);

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a5_t3_11_api_keys_allowed_on_blocklist_feed_secrets_and_data_sources_pg() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    ensure_project(&pool, other_project_id).await?;

    let feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlocklistFeed" (
               "_id", "version", "projectId", "name", "firewall", "family",
               "secret", "secretHint", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Edge Firewall', 'Nftables', 'Both', $3, '6789', 'System', NOW(), NOW())"#,
    )
    .bind(feed_id)
    .bind(project_id)
    .bind(format!("tok-{}", feed_id.simple()))
    .execute(&pool)
    .await?;

    let config = PlatformConfig::default();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let hooked_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            store as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(hooked_svc),
    );
    let router = crate::common::router(state);

    let pid_str = project_id.to_string();
    let other_pid_str = other_project_id.to_string();
    let writable_key = api_key_headers(&pid_str);
    let readonly_key = project_api_key_headers(&pid_str, true);
    let outsider_key = api_key_headers(&other_pid_str);

    // 1. Blocklist feed rotate-secret & revoke-secret: writable API key -> 200; read-only -> 422; outsider -> 404/422.
    let rot_ro = send_json(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &readonly_key,
        &json!({}),
    )
    .await?;
    assert_eq!(rot_ro.status, StatusCode::UNPROCESSABLE_ENTITY);

    let rot_out = send_json(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &outsider_key,
        &json!({}),
    )
    .await?;
    assert!(
        rot_out.status == StatusCode::NOT_FOUND
            || rot_out.status == StatusCode::UNPROCESSABLE_ENTITY,
        "outsider key must not rotate another project's feed: {}",
        rot_out.status
    );

    let rot_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &writable_key,
        &json!({}),
    )
    .await?;
    assert_eq!(rot_ok.status, StatusCode::OK, "{}", rot_ok.text()?);
    assert!(rot_ok.json()?["secret"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    let rev_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/revoke-secret"),
        &writable_key,
        &json!({}),
    )
    .await?;
    assert_eq!(rev_ok.status, StatusCode::OK, "{}", rev_ok.text()?);

    // 2. DataSource test & query: project API key -> 200 (not 422 "human session required")!
    let ds_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSource" (
               "_id", "version", "projectId", "name", "slug", "dataSourceType",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Warehouse', $3, 'PostgreSQL', NOW(), NOW())"#,
    )
    .bind(ds_id)
    .bind(project_id)
    .bind(format!("ds-{}", ds_id.simple()))
    .execute(&pool)
    .await?;

    let ds_test = send_json(
        &router,
        Method::POST,
        "/api/data-source/test",
        &writable_key,
        &json!({ "dataSourceId": ds_id }),
    )
    .await?;
    assert_eq!(ds_test.status, StatusCode::OK, "{}", ds_test.text()?);

    let ds_query = send_json(
        &router,
        Method::POST,
        "/api/data-source/query",
        &readonly_key,
        &json!({
            "dataSourceId": ds_id,
            "query": "up",
            "startDate": "2026-03-01T00:00:00Z",
            "endDate": "2026-03-01T01:00:00Z"
        }),
    )
    .await?;
    assert_eq!(ds_query.status, StatusCode::OK, "{}", ds_query.text()?);

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a5_t3_12_calendar_feed_strict_json_csrf_415_and_previous_encryption_secret_pg(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    seed_user(&pool, user_id, "cal-a5@example.test").await?;

    let schedule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (
               "_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Primary Rotation', $3, NOW(), NOW())"#,
    )
    .bind(schedule_id)
    .bind(project_id)
    .bind(format!("sched-{}", schedule_id.simple()))
    .execute(&pool)
    .await?;

    let old_secret = "audit5-old-encryption-secret";
    let new_secret = "audit5-new-encryption-secret";
    let old_state = pg_state(
        pool.clone(),
        PlatformConfig {
            encryption_secret: old_secret.to_owned(),
            ..PlatformConfig::default()
        },
    );
    let old_router = crate::common::router(old_state);

    let pid_str = project_id.to_string();
    let uid_str = user_id.to_string();
    let owner = user_headers(&uid_str, &pid_str);

    // 1. ALL 7 calendar feed POST mutations MUST reject missing, empty, or non-JSON Content-Type with 415!
    let routes = [
        "/api/on-call-calendar/feed/rotate".to_owned(),
        format!("/api/on-call-calendar/schedule-feed/{schedule_id}/publish"),
        format!("/api/on-call-calendar/schedule-feed/{schedule_id}/rotate"),
        "/api/on-call-calendar/project-feed/publish".to_owned(),
        "/api/on-call-calendar/project-feed/rotate".to_owned(),
        "/api/scheduled-maintenance-calendar/project-feed/publish".to_owned(),
        "/api/scheduled-maintenance-calendar/project-feed/rotate".to_owned(),
    ];
    for path in &routes {
        // Missing Content-Type -> 415
        let no_ct = send(&old_router, Method::POST, path, &owner, None).await?;
        assert_eq!(
            no_ct.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "missing Content-Type on {path} must return 415"
        );
        // Empty Content-Type -> 415
        let mut empty_ct_hdrs = owner.clone();
        empty_ct_hdrs.push(("content-type", ""));
        let empty_ct = send(&old_router, Method::POST, path, &empty_ct_hdrs, None).await?;
        assert_eq!(
            empty_ct.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "empty Content-Type on {path} must return 415"
        );
        // text/plain -> 415
        let mut plain_hdrs = owner.clone();
        plain_hdrs.push(("content-type", "text/plain"));
        let plain_ct = send(
            &old_router,
            Method::POST,
            path,
            &plain_hdrs,
            Some(b"{}".to_vec()),
        )
        .await?;
        assert_eq!(
            plain_ct.status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "text/plain on {path} must return 415"
        );
    }

    // 2. Mint user feed with `application/json; charset=utf-8` under `old_secret`.
    let mut charset_hdrs = owner.clone();
    charset_hdrs.push(("content-type", "application/json; charset=utf-8"));
    let minted = send(
        &old_router,
        Method::POST,
        "/api/on-call-calendar/feed/rotate",
        &charset_hdrs,
        Some(b"{}".to_vec()),
    )
    .await?;
    assert_eq!(minted.status, StatusCode::OK, "{}", minted.text()?);
    let minted_https = minted.json()?["urls"]["https"]
        .as_str()
        .ok_or("missing urls.https")?
        .to_owned();

    // 3. After rotating ENCRYPTION_SECRET to `new_secret` with `previous_encryption_secret = Some(old_secret)`,
    //    GET /api/on-call-calendar/feed/current MUST decrypt the existing token via fallback!
    let rotated_state = pg_state(
        pool.clone(),
        PlatformConfig {
            encryption_secret: new_secret.to_owned(),
            previous_encryption_secret: Some(old_secret.to_owned()),
            ..PlatformConfig::default()
        },
    );
    let rotated_router = crate::common::router(rotated_state);
    let cur_with_prev = send(
        &rotated_router,
        Method::GET,
        "/api/on-call-calendar/feed/current",
        &owner,
        None,
    )
    .await?;
    assert_eq!(cur_with_prev.status, StatusCode::OK);
    let cur_json = cur_with_prev.json()?;
    assert_eq!(cur_json["exists"], true);
    assert_eq!(cur_json["needsRegeneration"], false);
    assert_eq!(cur_json["urls"]["https"], minted_https);

    // 4. Without `previous_encryption_secret`, `/current` reports `needsRegeneration: true`.
    let no_prev_state = pg_state(
        pool.clone(),
        PlatformConfig {
            encryption_secret: new_secret.to_owned(),
            previous_encryption_secret: None,
            ..PlatformConfig::default()
        },
    );
    let no_prev_router = crate::common::router(no_prev_state);
    let cur_no_prev = send(
        &no_prev_router,
        Method::GET,
        "/api/on-call-calendar/feed/current",
        &owner,
        None,
    )
    .await?;
    assert_eq!(cur_no_prev.status, StatusCode::OK);
    let no_prev_json = cur_no_prev.json()?;
    assert_eq!(no_prev_json["needsRegeneration"], true);
    assert!(no_prev_json["urls"].is_null());

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a5_t3_13_slo_recommended_error_budget_policy_tiers_created_via_pg_service_pg() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    ensure_project(&pool, project_id).await?;
    seed_user(&pool, user_id, "slo-a5@example.test").await?;

    let slo_single = seed_slo(&pool, project_id, "Payments SLO").await?;
    let slo_bulk = seed_slo(&pool, project_id, "Checkout SLO").await?;

    let config = PlatformConfig::default();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let hooked_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: config.encryption_secret.clone(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let state = Arc::new(
        PlatformDomainState::with_components(
            config,
            store as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(hooked_svc),
    );
    let router = crate::common::router(state);
    let pid_str = project_id.to_string();
    let uid_str = user_id.to_string();
    let owner = user_headers(&uid_str, &pid_str);

    // 1. Single add-recommended policy tier via PgService::create
    let single_res = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/add",
        &owner,
        &json!({ "serviceLevelObjectiveId": slo_single }),
    )
    .await?;
    assert_eq!(single_res.status, StatusCode::OK, "{}", single_res.text()?);

    // 2. Bulk add-recommended policy tier via PgService::create
    let bulk_res = send_json(
        &router,
        Method::POST,
        "/api/service-level-objective-error-budget-policy-tier/recommended-policy/bulk/add",
        &owner,
        &json!({ "serviceLevelObjectiveIds": [slo_bulk] }),
    )
    .await?;
    assert_eq!(bulk_res.status, StatusCode::OK, "{}", bulk_res.text()?);

    // 3. Verify BOTH SLOs got tiers attributed to `user_id` (`createdByActorType = 'User'`)
    //    AND `SloErrorBudgetPolicyTierHooks::on_create_success` nudged `nextEvaluationAt` immediate!
    for slo_id in [slo_single, slo_bulk] {
        let rows: Vec<(Option<Uuid>, Option<String>)> = sqlx::query_as(
            r#"SELECT "createdByUserId", "createdByActorType"
               FROM "ServiceLevelObjectiveErrorBudgetPolicyTier"
               WHERE "serviceLevelObjectiveId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(slo_id)
        .fetch_all(&pool)
        .await?;
        assert!(
            rows.len() >= 2,
            "expected recommended tiers created for {slo_id}, got {}",
            rows.len()
        );
        for (creator, actor_type) in rows {
            assert_eq!(
                creator,
                Some(user_id),
                "PgService::create must record caller createdByUserId"
            );
            assert_eq!(
                actor_type.as_deref(),
                Some("User"),
                "PgService::create must record createdByActorType = 'User', not 'System'"
            );
        }

        let next_eval: DateTime<Utc> = sqlx::query_scalar(
            r#"SELECT "nextEvaluationAt" FROM "ServiceLevelObjective" WHERE "_id" = $1"#,
        )
        .bind(slo_id)
        .fetch_one(&pool)
        .await?;
        assert!(
            next_eval <= Utc::now() + Duration::minutes(1),
            "on_create_success hook must pull nextEvaluationAt immediate (was +2h, got {next_eval})"
        );
    }

    pool.close().await;
    Ok(())
}

#[tokio::test]
async fn a5_t8_06_canary_gate_evaluate_and_flagger_end_to_end_pg_ch() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&[
            "SpanItemV3",
            "ExceptionItemV3",
            "MetricItemV3",
        ])
        .await?
    );

    let project_a = Uuid::new_v4();
    let project_b = Uuid::new_v4();
    ensure_project(&pool, project_a).await?;
    ensure_project(&pool, project_b).await?;

    let service_a = Uuid::new_v4();
    let service_b = Uuid::new_v4();
    for (svc_id, proj_id, name) in [
        (service_a, project_a, "checkout-api"),
        (service_b, project_b, "other-tenant-svc"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
        )
        .bind(svc_id)
        .bind(proj_id)
        .bind(name)
        .bind(format!("svc-{}", svc_id.simple()))
        .execute(&pool)
        .await?;
    }

    // Seed live ClickHouse SpanItemV3 + ExceptionItemV3 rows for service_a across 12 buckets:
    // baseline v1.0.0: 300 healthy spans (100ms), 0 errors, 1 original exception + 50 duplicates (duplicateOf != '').
    // canary   v1.1.0: 300 healthy spans (101ms), 0 errors, 1 original exception -> healthy PROMOTE!
    let now = Utc::now();
    let retention = format_clickhouse_datetime64(now + Duration::days(30));
    let mut span_ndjson = String::new();
    for bucket in 0..12i64 {
        let ts = format_clickhouse_datetime64(now - Duration::seconds((bucket + 1) * 30));
        for i in 0..25 {
            for (ver, dur_ns) in [
                ("v1.0.0", 100_000_000i64 + (i % 5) * 1_000_000),
                ("v1.1.0", 100_500_000i64 + (i % 5) * 1_000_000),
            ] {
                let row = json!({
                    "projectId": project_a.to_string(),
                    "primaryEntityId": service_a.to_string(),
                    "serviceId": service_a.to_string(),
                    "startTime": ts,
                    "endTime": ts,
                    "durationUnixNano": dur_ns,
                    "statusCode": 1,
                    "isEntrySpan": 1,
                    "retentionDate": retention,
                    "attributes": { "resource.service.version": ver },
                });
                span_ndjson.push_str(&row.to_string());
                span_ndjson.push('\n');
            }
        }
    }
    ch.insert_json_each_row_bytes("SpanItemV3", span_ndjson.as_bytes())
        .await?;

    let mut exc_ndjson = String::new();
    let exc_ts = format_clickhouse_datetime64(now - Duration::seconds(60));
    for (ver, dup_of) in [
        ("v1.0.0", ""),
        ("v1.1.0", ""),
        ("v1.1.0", "dup-fingerprint-ignored"),
        ("v1.1.0", "dup-fingerprint-ignored"),
    ] {
        let row = json!({
            "projectId": project_a.to_string(),
            "primaryEntityId": service_a.to_string(),
            "serviceId": service_a.to_string(),
            "time": exc_ts,
            "release": ver,
            "duplicateOf": dup_of,
            "retentionDate": retention,
        });
        exc_ndjson.push_str(&row.to_string());
        exc_ndjson.push('\n');
    }
    ch.insert_json_each_row_bytes("ExceptionItemV3", exc_ndjson.as_bytes())
        .await?;

    // Build router via `build_api_router` (the exact entry point mounted by `ou-app`)!
    let live_config = PlatformConfig::default();
    let store =
        Arc::new(PgPlatformStore::new(pool.clone(), &live_config).with_clickhouse(ch.clone()));
    let live_state = Arc::new(PlatformDomainState::with_components(
        live_config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let resolver = Arc::new(InMemoryAuthResolver::default());
    for pid in [project_a, project_b] {
        resolver.add_project(ProjectAuthState {
            project_id: pid.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let owner_uid = Uuid::new_v4().to_string();
    let no_svc_uid = Uuid::new_v4().to_string();
    let outsider_uid = Uuid::new_v4().to_string();
    resolver.set_user_tenant_permissions(
        &owner_uid,
        project_a.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        &no_svc_uid,
        project_a.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectIncident")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.set_user_tenant_permissions(
        &outsider_uid,
        project_b.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let api_key_id = Uuid::new_v4();
    resolver.add_project_api_key(
        api_key_id,
        project_a.to_string(),
        Uuid::new_v4().to_string(),
        "Canary CI Key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadService")],
            is_sso_sign_in_awaited: false,
        },
        true,
    );

    let sign_bearer = |uid: &str| -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
        let tok = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_owned(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        Ok(format!("Bearer {tok}"))
    };
    let owner_bearer = sign_bearer(&owner_uid)?;
    let no_svc_bearer = sign_bearer(&no_svc_uid)?;
    let outsider_bearer = sign_bearer(&outsider_uid)?;
    let pid_a = project_a.to_string();
    let api_key_str = api_key_id.to_string();

    let api_router = build_api_router(live_state, PlatformAuth::new(Arc::clone(&resolver) as _));

    // 1. Auth, RBAC, and tenant isolation checks on BOTH `/api/canary-gate/evaluate` and `/api/canary-gate/flagger`.
    let eval_payload = json!({
        "serviceId": service_a,
        "stableVersion": "v1.0.0",
        "canaryVersion": "v1.1.0",
        "windowMinutes": 15
    });
    for path in ["/api/canary-gate/evaluate", "/api/canary-gate/flagger"] {
        let anon = send_json(&api_router, Method::POST, path, &[], &eval_payload).await?;
        assert_eq!(anon.status, StatusCode::UNAUTHORIZED, "{path} anon -> 401");

        let no_perm = send_json(
            &api_router,
            Method::POST,
            path,
            &[("authorization", &no_svc_bearer), ("tenantid", &pid_a)],
            &eval_payload,
        )
        .await?;
        assert_eq!(
            no_perm.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path} without Service read -> 422"
        );

        let outsider = send_json(
            &api_router,
            Method::POST,
            path,
            &[("authorization", &outsider_bearer), ("tenantid", &pid_a)],
            &eval_payload,
        )
        .await?;
        assert_eq!(
            outsider.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path} non-member -> 422"
        );
    }

    // Cross-project serviceId -> 404 NotFound (never leaks Project B's service!).
    let cross_svc = send_json(
        &api_router,
        Method::POST,
        "/api/canary-gate/evaluate",
        &[("authorization", &owner_bearer), ("tenantid", &pid_a)],
        &json!({
            "serviceId": service_b,
            "baselineVersion": "v1.0.0",
            "canaryVersion": "v1.1.0"
        }),
    )
    .await?;
    assert_eq!(cross_svc.status, StatusCode::NOT_FOUND);

    // 2. Live ClickHouse evaluation via Project API key (`stableVersion` Argo alias) -> 200 PROMOTE!
    let live_eval = send_json(
        &api_router,
        Method::POST,
        "/api/canary-gate/evaluate",
        &[("apikey", &api_key_str), ("tenantid", &pid_a)],
        &eval_payload,
    )
    .await?;
    assert_eq!(live_eval.status, StatusCode::OK, "{}", live_eval.text()?);
    let live_json = live_eval.json()?;
    assert_eq!(live_json["pass"], true);
    assert_eq!(live_json["argoRollouts"]["ok"], true);
    assert_eq!(live_json["decision"], "promote");
    assert_eq!(live_json["verdict"], "Pass");
    assert_eq!(live_json["baselineVersion"], "v1.0.0");
    assert_eq!(live_json["canaryVersion"], "v1.1.0");

    // 3. Live ClickHouse Flagger webhook (`metadata` precedence + `name`/`namespace`/`phase`) -> 200 PROMOTE!
    let live_flagger = send_json(
        &api_router,
        Method::POST,
        "/api/canary-gate/flagger",
        &[("apikey", &api_key_str), ("tenantid", &pid_a)],
        &json!({
            "name": "checkout-api",
            "namespace": "prod",
            "phase": "Progressing",
            "metadata": {
                "serviceId": service_a.to_string(),
                "baselineVersion": "v1.0.0",
                "canaryVersion": "v1.1.0",
                "windowMinutes": "15"
            }
        }),
    )
    .await?;
    assert_eq!(
        live_flagger.status,
        StatusCode::OK,
        "{}",
        live_flagger.text()?
    );
    let live_flagger_json = live_flagger.json()?;
    assert_eq!(live_flagger_json["decision"], "promote");
    assert_eq!(live_flagger_json["flagger"]["pass"], true);
    assert_eq!(live_flagger_json["flagger"]["name"], "checkout-api");

    // 4. Degraded canary (error_rate jump 0% -> 25%): `/evaluate` returns 200 with decision="abort",
    //    `/flagger` returns 500 by default and configured `abortStatusCode` (409) when supplied!
    let degraded_reader = Arc::new(StaticCanaryReader {
        spans: CanarySpanCohortSnapshot {
            baseline_total_spans: 500,
            baseline_error_spans: 2,
            canary_total_spans: 500,
            canary_error_spans: 125,
            baseline_p50_ms: vec![100.0; 15],
            canary_p50_ms: vec![102.0; 15],
            baseline_p95_ms: vec![150.0; 15],
            canary_p95_ms: vec![155.0; 15],
            baseline_p99_ms: vec![200.0; 15],
            canary_p99_ms: vec![205.0; 15],
        },
        exceptions: CanaryExceptionCohortSnapshot::default(),
    });
    let degraded_config = PlatformConfig::default();
    let degraded_store = Arc::new(PgPlatformStore::new(pool.clone(), &degraded_config));
    let degraded_state = Arc::new(
        PlatformDomainState::with_components(
            degraded_config,
            degraded_store as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_canary_telemetry_reader(degraded_reader),
    );
    let degraded_router = build_router(
        degraded_state,
        PlatformAuth::new(Arc::clone(&resolver) as _),
    );

    let deg_eval = send_json(
        &degraded_router,
        Method::POST,
        "/api/canary-gate/evaluate",
        &[("authorization", &owner_bearer), ("tenantid", &pid_a)],
        &json!({
            "serviceId": service_a,
            "stableHash": "v1.0.0",
            "canaryHash": "v1.2.0-bad"
        }),
    )
    .await?;
    assert_eq!(deg_eval.status, StatusCode::OK);
    let deg_json = deg_eval.json()?;
    assert_eq!(deg_json["pass"], false);
    assert_eq!(deg_json["argoRollouts"]["ok"], false);
    assert_eq!(deg_json["decision"], "abort");
    assert_eq!(deg_json["verdict"], "Fail");
    assert!(deg_json["criticalFailures"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v == "error_rate")));

    let deg_flagger_default = send_json(
        &degraded_router,
        Method::POST,
        "/api/canary-gate/flagger",
        &[("apikey", &api_key_str), ("tenantid", &pid_a)],
        &json!({
            "metadata": {
                "serviceId": service_a.to_string(),
                "baselineVersion": "v1.0.0",
                "canaryVersion": "v1.2.0-bad"
            }
        }),
    )
    .await?;
    assert_eq!(
        deg_flagger_default.status,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    let deg_flagger_409 = send_json(
        &degraded_router,
        Method::POST,
        "/api/canary-gate/flagger",
        &[("apikey", &api_key_str), ("tenantid", &pid_a)],
        &json!({
            "metadata": {
                "serviceId": service_a.to_string(),
                "baselineVersion": "v1.0.0",
                "canaryVersion": "v1.2.0-bad",
                "failHttpStatusCode": "409"
            }
        }),
    )
    .await?;
    assert_eq!(deg_flagger_409.status, StatusCode::CONFLICT);
    assert_eq!(deg_flagger_409.json()?["decision"], "abort");

    // 5. Insufficient data (empty telemetry reader): fail-closed decision="hold", pass=false,
    //    Flagger honors `holdHttpStatusCode: 503`!
    let empty_state = pg_state(pool.clone(), PlatformConfig::default());
    let empty_router = build_api_router(empty_state, PlatformAuth::new(Arc::clone(&resolver) as _));
    let hold_flagger = send_json(
        &empty_router,
        Method::POST,
        "/api/canary-gate/flagger",
        &[("apikey", &api_key_str), ("tenantid", &pid_a)],
        &json!({
            "metadata": {
                "serviceId": service_a.to_string(),
                "baselineVersion": "v1.0.0",
                "canaryVersion": "v1.3.0-new",
                "holdHttpStatusCode": "503"
            }
        }),
    )
    .await?;
    assert_eq!(hold_flagger.status, StatusCode::SERVICE_UNAVAILABLE);
    let hold_json = hold_flagger.json()?;
    assert_eq!(hold_json["pass"], false);
    assert_eq!(hold_json["flagger"]["pass"], false);
    assert_eq!(hold_json["decision"], "hold");
    assert_eq!(hold_json["verdict"], "InsufficientData");

    pool.close().await;
    Ok(())
}
