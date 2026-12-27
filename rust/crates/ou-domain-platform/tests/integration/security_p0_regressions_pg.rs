//! Live PostgreSQL + Axum regression tests for Audit Round 2 Track 4 P0 fixes:
//! - `#16354` (`R2-T4-01`): `POST /security-case/{caseId}/declare-incident` cross-tenant
//!   `onCallDutyPolicies` IDOR refusal, label-scoped RBAC enforcement, clean rejection of
//!   invalid/nonexistent policy IDs without transaction poisoning, and `Incident` creation via
//!   `PgService::create` firing all `Incident` hooks + case resource linking.
//! - `#16355` (`R2-T4-02`): `GET /security-case-evidence/file/{projectId}/{evidenceId}`
//!   per-case label-scoped RBAC enforcement, `File.projectId` ownership enforcement
//!   (`FileOwnership`), single-row fetch even when `eventUid` is non-empty, safe attachment/raster
//!   headers + byte-range support, and `PgPlatformStore::hydrate_security_case` cross-project
//!   file join guard.
//! - `#16356` (`R2-T4-03`): Label/team-scoped RBAC enforcement via `PgService` with caller
//!   `props` on `ai-response/take-over`, `ai-response/page-now`, and
//!   `security-playbook-run/{approve,reject,approval,undo}`.
//! - `#16357` (`R2-T4-04`): Blocklist reconciler ignores DB `config.apiBaseUrl` /
//!   `config.loginBaseUrl` overrides for Microsoft Defender, CrowdStrike Falcon, and Cloudflare,
//!   and rejects plaintext `config.apiToken` fallback when `secrets` is empty.

use crate::common::{self, send, send_json, TestResult};
use async_trait::async_trait;
use axum::http::{header, Method, StatusCode};
use chrono::{Duration, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_crypto::encrypt;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_hooks, IncidentsHookDeps,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_blocklist_reconciler::{reconcile_project, ReconcileDeps};
use ou_domain_platform::security_data_hooks::{
    register_model_hooks as register_security_hooks, SecurityDataHookDeps,
};
use ou_domain_platform::security_playbook_decision::{
    RUN_CHANGE_REFUSED_MESSAGE, RUN_NOT_FOUND_MESSAGE,
};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore, PlaybookRunStatus, PlaybookStepResult, PlaybookStepTarget,
    SecurityPlaybookRunRecord,
};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_jobs::PgJobQueue;
use ou_security_connectors::transport::{
    ConnectorTransport, HttpBody, HttpRequest, HttpResponse, TransportError,
};
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

const TEST_SECRET: &str = "r2-t4-p0-regressions-test-secret-0123456789abcdef";

async fn seed_project_and_user(pool: &PgPool, name: &str) -> TestResult<(Uuid, Uuid)> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("user-{}@example.com", user_id.simple()))
    .bind(format!("User {name}"))
    .bind(format!("user-{}", user_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "createdByUserId",
               "createdByActorType", "incidentNumberPrefix", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $3, $4, 'User', 'INC-', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(name)
    .bind(format!("proj-{}", project_id.simple()))
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok((project_id, user_id))
}

async fn seed_label(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" (
               "_id", "version", "projectId", "name", "slug", "color",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $3, $4, '#3b82f6', 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("lbl-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_case_taxonomy(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid)> {
    let status_id = Uuid::new_v4();
    let priority_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isNewStatus", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'New', $3, '#3b82f6', 1, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("new-{}", status_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isHighPriority", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'High', $3, '#ef4444', 1, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(priority_id)
    .bind(project_id)
    .bind(format!("high-{}", priority_id.simple()))
    .execute(pool)
    .await?;

    Ok((status_id, priority_id))
}

async fn seed_incident_taxonomy(pool: &PgPool, project_id: Uuid) -> TestResult<(Uuid, Uuid)> {
    let sev_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isArchived", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Sev1', $3, '#ef4444', 1, FALSE, 'System', NOW(), NOW())"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .bind(format!("sev1-{}", sev_id.simple()))
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "order",
               "isCreatedState", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Investigating', $3, '#f59e0b', 1, TRUE, 'System', NOW(), NOW())"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("created-{}", state_id.simple()))
    .execute(pool)
    .await?;

    Ok((sev_id, state_id))
}

async fn seed_on_call_policy(pool: &PgPool, project_id: Uuid, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" (
               "_id", "version", "projectId", "name", "slug",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("ocp-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

struct SeedCase<'a> {
    project_id: Uuid,
    status_id: Uuid,
    priority_id: Uuid,
    incident_id: Option<Uuid>,
    number: i32,
    title: &'a str,
    entities: Value,
}

async fn seed_labelled_incident(
    pool: &PgPool,
    project_id: Uuid,
    severity_id: Uuid,
    state_id: Uuid,
    label_id: Uuid,
    number: i32,
    title: &str,
) -> TestResult<Uuid> {
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId",
               "incidentNumber", "incidentNumberWithPrefix",
               "declaredAt", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (
               $1, 1, $2, $3, $4,
               $5, $6,
               $7, $8,
               NOW(), 'System', NOW(), NOW()
           )"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(title)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .bind(number)
    .bind(format!("INC-SEED-{number}"))
    .execute(pool)
    .await?;

    sqlx::query(r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#)
        .bind(incident_id)
        .bind(label_id)
        .execute(pool)
        .await?;

    Ok(incident_id)
}

async fn seed_case(pool: &PgPool, spec: SeedCase<'_>) -> TestResult<Uuid> {
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCase" (
               "_id", "version", "projectId", "caseNumber", "caseNumberWithPrefix",
               "title", "description", "entities",
               "securityCaseStatusId", "securityCasePriorityId",
               "incidentId",
               "aiResponseState", "aiHoldOutcome", "aiHoldUntil",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (
               $1, 1, $2, $3, $4,
               $5, 'Detailed investigation notes', $6,
               $7, $8,
               $9,
               'Working', 'Holding', NOW() + INTERVAL '30 minutes',
               'System', NOW(), NOW()
           )"#,
    )
    .bind(case_id)
    .bind(spec.project_id)
    .bind(spec.number)
    .bind(format!("SEC-{}", spec.number))
    .bind(spec.title)
    .bind(spec.entities)
    .bind(spec.status_id)
    .bind(spec.priority_id)
    .bind(spec.incident_id)
    .execute(pool)
    .await?;

    Ok(case_id)
}

fn build_hooked_platform(pool: &PgPool) -> TestResult<(Arc<PlatformDomainState>, axum::Router)> {
    let mut hooks = PgHookRegistry::new();
    register_security_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    register_incident_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false).with_postgres(pool.clone()),
    )?;
    let hooked_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_owned(),
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let cfg = PlatformConfig {
        encryption_secret: TEST_SECRET.to_owned(),
        ..PlatformConfig::default()
    };
    let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
    let state = Arc::new(
        PlatformDomainState::with_components(
            cfg,
            pg_store as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(hooked_service),
    );
    let router = common::router(Arc::clone(&state));
    Ok((state, router))
}

// ============================================================================
// #16354 (R2-T4-01): declare-incident IDOR, label RBAC, TX safety, Incident hooks
// ============================================================================

#[tokio::test]
async fn r2_t4_01_declare_incident_closes_idor_enforces_label_rbac_and_fires_hooks() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project_a, user_a) = seed_project_and_user(&pool, "Tenant A").await?;
    let (project_b, _user_b) = seed_project_and_user(&pool, "Tenant B").await?;
    let label_a = seed_label(&pool, project_a, "Team Alpha").await?;
    let label_b = seed_label(&pool, project_a, "Team Beta").await?;
    let (status_a, prio_a) = seed_case_taxonomy(&pool, project_a).await?;
    let (sev_a, state_a) = seed_incident_taxonomy(&pool, project_a).await?;
    let policy_a = seed_on_call_policy(&pool, project_a, "Alpha On-Call").await?;
    let policy_b = seed_on_call_policy(&pool, project_b, "Foreign Tenant On-Call").await?;

    // Seed an exact Host in Project A matching case_a's entity so read_case_incident_links fires!
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" (
               "_id", "version", "projectId", "name", "slug", "hostIdentifier",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'prod-web-01', $3, 'prod-web-01.corp.example', 'System', NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_a)
    .bind(format!("host-{}", host_id.simple()))
    .execute(&pool)
    .await?;

    // SecurityCase inherits label RBAC through its linked Incident's IncidentLabel rows
    // (`ChildrenOfLabellessParents.test.ts` / `labelled_references`).
    let incident_b = seed_labelled_incident(
        &pool,
        project_a,
        sev_a,
        state_a,
        label_b,
        900,
        "Beta Restricted Incident",
    )
    .await?;

    let case_a = seed_case(
        &pool,
        SeedCase {
            project_id: project_a,
            status_id: status_a,
            priority_id: prio_a,
            incident_id: None,
            number: 1,
            title: "Compromised Web Node",
            entities: json!([{ "type": "Host", "value": "prod-web-01.corp.example" }]),
        },
    )
    .await?;
    let case_b = seed_case(
        &pool,
        SeedCase {
            project_id: project_a,
            status_id: status_a,
            priority_id: prio_a,
            incident_id: Some(incident_b),
            number: 2,
            title: "Restricted Beta Case",
            entities: json!([]),
        },
    )
    .await?;

    let (_state, router) = build_hooked_platform(&pool)?;
    let pid_a = project_a.to_string();
    let uid_a = user_a.to_string();
    let owner_headers = common::user_headers(&uid_a, &pid_a);

    // 1. Label-scoped member (Label A only) cannot declare incident on Label B case -> 404!
    let lbl_a_user = Uuid::new_v4().to_string();
    let label_a_only = common::member_with_grants(
        &lbl_a_user,
        &pid_a,
        &[
            ("ReadSecurityCase", &[label_a.to_string()]),
            ("EditSecurityCase", &[label_a.to_string()]),
            ("CreateProjectIncident", &[label_a.to_string()]),
        ],
    );
    let denied_not_found = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_b}/declare-incident"),
        &label_a_only,
        &json!({ "incidentSeverityId": sev_a.to_string() }),
    )
    .await?;
    assert_eq!(denied_not_found.status, StatusCode::NOT_FOUND);
    assert_eq!(
        denied_not_found.json()?["message"],
        "This case could not be found."
    );

    // 2. Caller who can read all cases but edit ONLY Label A gets 403/422 on Label B case!
    let read_all_edit_a_user = Uuid::new_v4().to_string();
    let read_all_edit_a = common::member_with_grants(
        &read_all_edit_a_user,
        &pid_a,
        &[
            ("ReadSecurityCase", &[]),
            ("EditSecurityCase", &[label_a.to_string()]),
            ("CreateProjectIncident", &[]),
        ],
    );
    let denied_unupdatable = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_b}/declare-incident"),
        &read_all_edit_a,
        &json!({ "incidentSeverityId": sev_a.to_string() }),
    )
    .await?;
    assert!(
        matches!(
            denied_unupdatable.status,
            StatusCode::FORBIDDEN | StatusCode::UNPROCESSABLE_ENTITY
        ),
        "expected authorization refusal, got {}",
        denied_unupdatable.status
    );
    assert_eq!(
        denied_unupdatable.json()?["message"],
        "You do not have permission to change this security case."
    );

    // 3. Cross-tenant IDOR: attaching Project B's OnCallDutyPolicy to Project A's incident MUST fail (400)!
    let idor_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/declare-incident"),
        &owner_headers,
        &json!({
            "incidentSeverityId": sev_a.to_string(),
            "onCallDutyPolicies": [policy_b.to_string()],
        }),
    )
    .await?;
    assert_eq!(idor_resp.status, StatusCode::BAD_REQUEST);
    let incident_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1 AND "_id" <> $2"#,
    )
    .bind(project_a)
    .bind(incident_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        incident_count, 0,
        "cross-tenant policy must not create an incident"
    );
    let foreign_join_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentOnCallDutyPolicy" WHERE "onCallDutyPolicyId" = $1"#,
    )
    .bind(policy_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(foreign_join_count, 0);

    // 4. Nonexistent or malformed policy UUIDs fail cleanly with 400 (no 500 TX poisoning)!
    let missing_pol_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/declare-incident"),
        &owner_headers,
        &json!({
            "incidentSeverityId": sev_a.to_string(),
            "onCallDutyPolicies": [Uuid::new_v4().to_string()],
        }),
    )
    .await?;
    assert_eq!(missing_pol_resp.status, StatusCode::BAD_REQUEST);

    let bad_uuid_pol_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/declare-incident"),
        &owner_headers,
        &json!({
            "incidentSeverityId": sev_a.to_string(),
            "onCallDutyPolicies": ["not-a-uuid"],
        }),
    )
    .await?;
    assert_eq!(bad_uuid_pol_resp.status, StatusCode::BAD_REQUEST);

    // 5. Legitimate declare with same-project policy goes through PgService::create + Incident hooks!
    let ok_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/declare-incident"),
        &owner_headers,
        &json!({
            "incidentSeverityId": sev_a.to_string(),
            "onCallDutyPolicies": [policy_a.to_string()],
        }),
    )
    .await?;
    assert_eq!(ok_resp.status, StatusCode::OK, "body={:?}", ok_resp.text());
    let ok_json = ok_resp.json()?;
    let incident_id = Uuid::parse_str(ok_json["incidentId"].as_str().ok_or("missing incidentId")?)?;
    assert_eq!(ok_json["incidentNumber"], "INC-1");

    // Verify IncidentStateTimeline was created by Incident.on_create_success hook!
    let timeline_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        timeline_count, 1,
        "Incident create hook must create initial IncidentStateTimeline"
    );

    // Verify same-project onCallDutyPolicy was linked via M2M join table!
    let linked_policies: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "IncidentOnCallDutyPolicy" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(linked_policies, vec![policy_a]);

    // Verify exact Host from read_case_incident_links was linked onto IncidentHost!
    let linked_hosts: Vec<Uuid> =
        sqlx::query_scalar(r#"SELECT "hostId" FROM "IncidentHost" WHERE "incidentId" = $1"#)
            .bind(incident_id)
            .fetch_all(&pool)
            .await?;
    assert_eq!(linked_hosts, vec![host_id]);

    // Verify SecurityCase.incidentId updated AND both SecurityCaseFeed + IncidentFeed written!
    let case_incident: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "incidentId" FROM "SecurityCase" WHERE "_id" = $1"#)
            .bind(case_a)
            .fetch_one(&pool)
            .await?;
    assert_eq!(case_incident, Some(incident_id));

    let case_feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "SecurityCaseFeed"
           WHERE "securityCaseId" = $1 AND "securityCaseFeedEventType" = 'IncidentDeclared'"#,
    )
    .bind(case_a)
    .fetch_all(&pool)
    .await?;
    assert_eq!(case_feeds.len(), 1);
    assert!(
        case_feeds[0].contains("INC-1"),
        "case feed={}",
        case_feeds[0]
    );

    let inc_feeds: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert!(
        inc_feeds
            .iter()
            .any(|md| md.contains("SEC-1") && md.contains("prod-web-01")),
        "expected IncidentFeed entry naming SEC-1 and linked host, got {inc_feeds:?}"
    );

    // 6. Duplicate declaration is refused with 400!
    let dup_resp = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/declare-incident"),
        &owner_headers,
        &json!({ "incidentSeverityId": sev_a.to_string() }),
    )
    .await?;
    assert_eq!(dup_resp.status, StatusCode::BAD_REQUEST);
    Ok(())
}

// ============================================================================
// #16355 (R2-T4-02): evidence file label RBAC, File.projectId ownership, O(1) fetch
// ============================================================================

#[tokio::test]
async fn r2_t4_02_evidence_file_enforces_label_rbac_file_ownership_and_single_row_fetch(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_a, user_a) = seed_project_and_user(&pool, "Evidence Tenant A").await?;
    let (project_b, _user_b) = seed_project_and_user(&pool, "Evidence Tenant B").await?;
    let label_a = seed_label(&pool, project_a, "Evidence Alpha").await?;
    let label_b = seed_label(&pool, project_a, "Evidence Beta").await?;
    let (status_a, prio_a) = seed_case_taxonomy(&pool, project_a).await?;
    let (sev_a, state_a) = seed_incident_taxonomy(&pool, project_a).await?;
    let incident_a = seed_labelled_incident(
        &pool,
        project_a,
        sev_a,
        state_a,
        label_a,
        101,
        "Alpha Incident",
    )
    .await?;
    let incident_b = seed_labelled_incident(
        &pool,
        project_a,
        sev_a,
        state_a,
        label_b,
        102,
        "Beta Incident",
    )
    .await?;

    let case_a = seed_case(
        &pool,
        SeedCase {
            project_id: project_a,
            status_id: status_a,
            priority_id: prio_a,
            incident_id: Some(incident_a),
            number: 10,
            title: "Alpha Evidence Case",
            entities: json!([]),
        },
    )
    .await?;
    let case_b = seed_case(
        &pool,
        SeedCase {
            project_id: project_a,
            status_id: status_a,
            priority_id: prio_a,
            incident_id: Some(incident_b),
            number: 11,
            title: "Beta Restricted Case",
            entities: json!([]),
        },
    )
    .await?;

    let insert_file = |pool: PgPool,
                       proj: Uuid,
                       name: &'static str,
                       mime: &'static str,
                       bytes: &'static [u8]| async move {
        let fid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "File" (
                   "_id", "version", "projectId", "name", "fileType", "slug",
                   "file", "isPublic", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, FALSE, 'System', NOW(), NOW())"#,
        )
        .bind(fid)
        .bind(proj)
        .bind(name)
        .bind(mime)
        .bind(format!("f-{}", fid.simple()))
        .bind(bytes)
        .execute(&pool)
        .await?;
        Ok::<Uuid, sqlx::Error>(fid)
    };

    let png_bytes: &'static [u8] = b"\x89PNG\r\n\x1a\nalpha-screenshot";
    let html_bytes: &'static [u8] = b"<script>alert(1)</script>";
    let beta_bytes: &'static [u8] = b"BETA-SECRET-EVIDENCE";
    let foreign_bytes: &'static [u8] = b"PROJECT-B-CONFIDENTIAL-FILE";

    let file_a_png = insert_file(
        pool.clone(),
        project_a,
        "capture.png",
        "image/png",
        png_bytes,
    )
    .await?;
    let file_a_html = insert_file(
        pool.clone(),
        project_a,
        "report.html",
        "text/html",
        html_bytes,
    )
    .await?;
    let file_b_own = insert_file(
        pool.clone(),
        project_a,
        "beta.pcap",
        "application/octet-stream",
        beta_bytes,
    )
    .await?;
    let file_project_b = insert_file(
        pool.clone(),
        project_b,
        "secret.txt",
        "text/plain",
        foreign_bytes,
    )
    .await?;

    let insert_evidence = |pool: PgPool,
                           proj: Uuid,
                           case_id: Uuid,
                           file_id: Uuid,
                           file_name: &'static str,
                           event_uid: Option<&'static str>| async move {
        let eid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityCaseEvidence" (
                   "_id", "version", "projectId", "securityCaseId", "kind", "name",
                   "fileId", "fileName", "eventUid",
                   "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, 1, $2, $3, 'File', $4, $5, $4, $6, 'System', NOW(), NOW())"#,
        )
        .bind(eid)
        .bind(proj)
        .bind(case_id)
        .bind(file_name)
        .bind(file_id)
        .bind(event_uid)
        .execute(&pool)
        .await?;
        Ok::<Uuid, sqlx::Error>(eid)
    };

    // Non-empty eventUid proves lookup by evidenceId works directly by _id!
    let ev_a_png = insert_evidence(
        pool.clone(),
        project_a,
        case_a,
        file_a_png,
        "capture.png",
        Some("event-uid-not-evidence-id"),
    )
    .await?;
    let ev_a_html = insert_evidence(
        pool.clone(),
        project_a,
        case_a,
        file_a_html,
        "report.html",
        None,
    )
    .await?;
    let ev_b = insert_evidence(
        pool.clone(),
        project_a,
        case_b,
        file_b_own,
        "beta.pcap",
        None,
    )
    .await?;
    // Cross-project File._id reference attached to Project A's evidence row!
    let ev_foreign = insert_evidence(
        pool.clone(),
        project_a,
        case_a,
        file_project_b,
        "secret.txt",
        None,
    )
    .await?;

    let (state, router) = build_hooked_platform(&pool)?;
    let pid_a = project_a.to_string();
    let uid_a = user_a.to_string();
    let owner_headers = common::user_headers(&uid_a, &pid_a);

    let lbl_a_user = Uuid::new_v4().to_string();
    let label_a_viewer = common::member_with_grants(
        &lbl_a_user,
        &pid_a,
        &[
            ("ReadSecurityCase", &[label_a.to_string()]),
            ("ReadSecurityCaseEvidence", &[label_a.to_string()]),
        ],
    );

    // 1. Label-A-only user MUST receive 404 for evidence on Label-B case!
    let restricted = send(
        &router,
        Method::GET,
        &format!("/api/security-case-evidence/file/{pid_a}/{ev_b}"),
        &label_a_viewer,
        None,
    )
    .await?;
    assert_eq!(restricted.status, StatusCode::NOT_FOUND);
    assert_eq!(restricted.json()?["message"], "Evidence not found");

    // 2. Label-A-only user CAN download PNG evidence on Label-A case even with non-empty eventUid,
    //    receiving safe inline raster headers + sandbox CSP + nosniff + Range support!
    let ok_png = send(
        &router,
        Method::GET,
        &format!("/api/security-case-evidence/file/{pid_a}/{ev_a_png}"),
        &label_a_viewer,
        None,
    )
    .await?;
    assert_eq!(ok_png.status, StatusCode::OK);
    assert_eq!(ok_png.body, png_bytes);
    assert_eq!(
        ok_png.header(header::CONTENT_TYPE.as_str()),
        Some("image/png")
    );
    assert_eq!(
        ok_png.header(header::CONTENT_DISPOSITION.as_str()),
        Some("inline; filename=\"capture.png\"; filename*=UTF-8''capture.png")
    );
    assert_eq!(
        ok_png.header(header::X_CONTENT_TYPE_OPTIONS.as_str()),
        Some("nosniff")
    );
    assert!(
        ok_png
            .header(header::CONTENT_SECURITY_POLICY.as_str())
            .is_some_and(|v| v.contains("sandbox")),
        "missing sandbox CSP"
    );

    // Byte range request works cleanly via attachment_response!
    let mut range_headers = label_a_viewer.clone();
    range_headers.push(("range", "bytes=0-3"));
    let partial = send(
        &router,
        Method::GET,
        &format!("/api/security-case-evidence/file/{pid_a}/{ev_a_png}"),
        &range_headers,
        None,
    )
    .await?;
    assert_eq!(partial.status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(partial.body, &png_bytes[..4]);

    // 3. Unsafe text/html is forced to application/octet-stream + attachment + nosniff!
    let ok_html = send(
        &router,
        Method::GET,
        &format!("/api/security-case-evidence/file/{pid_a}/{ev_a_html}"),
        &label_a_viewer,
        None,
    )
    .await?;
    assert_eq!(ok_html.status, StatusCode::OK);
    assert_eq!(ok_html.body, html_bytes);
    assert_eq!(
        ok_html.header(header::CONTENT_TYPE.as_str()),
        Some("application/octet-stream")
    );
    assert_eq!(
        ok_html.header(header::CONTENT_DISPOSITION.as_str()),
        Some("attachment; filename=\"report.html\"; filename*=UTF-8''report.html")
    );

    // 4. Cross-project FileOwnership check: even Project Owner gets 404 when File.projectId != evidence.projectId!
    let foreign_resp = send(
        &router,
        Method::GET,
        &format!("/api/security-case-evidence/file/{pid_a}/{ev_foreign}"),
        &owner_headers,
        None,
    )
    .await?;
    assert_eq!(foreign_resp.status, StatusCode::NOT_FOUND);
    assert_eq!(foreign_resp.json()?["message"], "Evidence not found");

    // 5. PgPlatformStore::get_security_case (hydrate_security_case) ALSO refuses cross-project File rows!
    let hydrated = state
        .store
        .get_security_case(&pid_a, &case_a.to_string())
        .await?
        .ok_or("case_a should hydrate")?;
    assert!(
        !hydrated
            .evidence_files
            .values()
            .any(|(_, bytes)| bytes.as_slice() == foreign_bytes),
        "hydrate_security_case must never load another project's File bytes"
    );

    Ok(())
}

// ============================================================================
// #16356 (R2-T4-03): label-scoped RBAC on take-over, page-now, and playbook-run routes
// ============================================================================

#[tokio::test]
async fn r2_t4_03_ai_control_and_playbook_run_routes_enforce_label_scoped_rbac() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project, starter_user) = seed_project_and_user(&pool, "RBAC Tenant").await?;
    let label_a = seed_label(&pool, project, "Scope Alpha").await?;
    let label_b = seed_label(&pool, project, "Scope Beta").await?;
    let (status_id, prio_id) = seed_case_taxonomy(&pool, project).await?;
    let (sev_id, state_id) = seed_incident_taxonomy(&pool, project).await?;
    let incident_a = seed_labelled_incident(
        &pool,
        project,
        sev_id,
        state_id,
        label_a,
        201,
        "Alpha AI Incident",
    )
    .await?;
    let incident_b = seed_labelled_incident(
        &pool,
        project,
        sev_id,
        state_id,
        label_b,
        202,
        "Beta AI Incident",
    )
    .await?;

    let case_a = seed_case(
        &pool,
        SeedCase {
            project_id: project,
            status_id,
            priority_id: prio_id,
            incident_id: Some(incident_a),
            number: 20,
            title: "Alpha AI Case",
            entities: json!([]),
        },
    )
    .await?;
    let case_b = seed_case(
        &pool,
        SeedCase {
            project_id: project,
            status_id,
            priority_id: prio_id,
            incident_id: Some(incident_b),
            number: 21,
            title: "Beta AI Case",
            entities: json!([]),
        },
    )
    .await?;

    let seed_waiting_run = |pool: PgPool, case_id: Uuid| async move {
        let run_id = Uuid::new_v4();
        let steps = json!([{
            "id": "step-block",
            "action": "Block Address",
            "requiresApproval": true,
            "config": {}
        }]);
        let step_results = json!([{
            "stepId": "step-block",
            "action": "Block Address",
            "status": "Waiting for Approval",
            "targets": [{
                "type": "IP Address",
                "value": "198.51.100.44",
                "state": "Proposed"
            }]
        }]);
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" (
                   "_id", "version", "projectId", "securityCaseId", "playbookName",
                   "trigger", "status", "steps", "stepResults", "currentStepIndex",
                   "triggeredByUserId", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, 1, $2, $3, 'Contain Threat',
                   'Manual', 'Waiting for Approval', $4, $5, 0,
                   $6, 'User', NOW(), NOW()
               )"#,
        )
        .bind(run_id)
        .bind(project)
        .bind(case_id)
        .bind(steps)
        .bind(step_results)
        .bind(starter_user)
        .execute(&pool)
        .await?;
        Ok::<Uuid, sqlx::Error>(run_id)
    };

    let run_a = seed_waiting_run(pool.clone(), case_a).await?;
    let run_b = seed_waiting_run(pool.clone(), case_b).await?;

    // Seed a completed run + active SecurityBlock on case_b for undo RBAC test.
    let run_b_undo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "playbookName",
               "trigger", "status", "steps", "stepResults", "currentStepIndex",
               "triggeredByUserId", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (
               $1, 1, $2, $3, 'Block Attacker',
               'Manual', 'Completed',
               '[{"id":"step-1","action":"Block Address","config":{}}]'::jsonb,
               '[{"stepId":"step-1","action":"Block Address","status":"Completed","targets":[{"type":"IP Address","value":"198.51.100.99","state":"Done"}]}]'::jsonb,
               0, $4, 'User', NOW(), NOW()
           )"#,
    )
    .bind(run_b_undo)
    .bind(project)
    .bind(case_b)
    .bind(starter_user)
    .execute(&pool)
    .await?;

    let block_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityBlock" (
               "_id", "version", "projectId", "securityCaseId",
               "indicatorType", "value", "action", "state", "source",
               "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES (
               $1, 1, $2, $3,
               'IpAddress', '198.51.100.99', 'Block', 'Active', 'Playbook',
               'System', NOW(), NOW()
           )"#,
    )
    .bind(block_b)
    .bind(project)
    .bind(case_b)
    .execute(&pool)
    .await?;

    let (_state, router) = build_hooked_platform(&pool)?;
    let pid = project.to_string();

    // Caller 1: Label-A-only read + edit permissions (cannot even see Label B).
    let caller_a_id = Uuid::new_v4().to_string();
    let label_a_member = common::member_with_grants(
        &caller_a_id,
        &pid,
        &[
            ("ReadSecurityCase", &[label_a.to_string()]),
            ("EditSecurityCase", &[label_a.to_string()]),
            ("ReadSecurityPlaybookRun", &[label_a.to_string()]),
            ("EditSecurityPlaybookRun", &[label_a.to_string()]),
        ],
    );

    // Every restricted route against Label B MUST return 404 and mutate NOTHING!
    for (uri, body) in [
        (
            format!("/api/security-case/{case_b}/ai-response/take-over"),
            None,
        ),
        (
            format!("/api/security-case/{case_b}/ai-response/page-now"),
            None,
        ),
        (format!("/api/security-playbook-run/{run_b}/approval"), None),
        (
            format!("/api/security-playbook-run/{run_b}/approve"),
            Some(json!({})),
        ),
        (
            format!("/api/security-playbook-run/{run_b}/reject"),
            Some(json!({})),
        ),
        (
            format!("/api/security-playbook-run/{run_b_undo}/undo"),
            Some(json!({ "stepId": "step-1", "value": "198.51.100.99" })),
        ),
    ] {
        let resp = match body {
            Some(payload) => {
                send_json(&router, Method::POST, &uri, &label_a_member, &payload).await?
            }
            None => send(&router, Method::POST, &uri, &label_a_member, None).await?,
        };
        assert_eq!(resp.status, StatusCode::NOT_FOUND, "Label-A user hit {uri}");
    }

    // Verify ZERO state mutations on case_b, run_b, block_b, and ou_jobs!
    let (case_b_ai_state, case_b_hold): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "aiResponseState", "aiHoldOutcome" FROM "SecurityCase" WHERE "_id" = $1"#,
    )
    .bind(case_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(case_b_ai_state.as_deref(), Some("Working"));
    assert_eq!(case_b_hold.as_deref(), Some("Holding"));

    let run_b_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#)
            .bind(run_b)
            .fetch_one(&pool)
            .await?;
    assert_eq!(run_b_status, "Waiting for Approval");

    let block_b_state: String =
        sqlx::query_scalar(r#"SELECT "state" FROM "SecurityBlock" WHERE "_id" = $1"#)
            .bind(block_b)
            .fetch_one(&pool)
            .await?;
    assert_eq!(block_b_state, "Active");

    let queued_jobs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        queued_jobs, 0,
        "denied page-now/approve must enqueue zero jobs"
    );

    // Caller 2: Unscoped Read, but Edit scoped ONLY to Label A.
    let caller_read_all_id = Uuid::new_v4().to_string();
    let read_all_edit_a = common::member_with_grants(
        &caller_read_all_id,
        &pid,
        &[
            ("ReadSecurityCase", &[]),
            ("EditSecurityCase", &[label_a.to_string()]),
            ("ReadSecurityPlaybookRun", &[]),
            ("EditSecurityPlaybookRun", &[label_a.to_string()]),
        ],
    );

    // Read-only approval readout on Label B succeeds (200) because caller has unscoped Read.
    let readout_ok = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_b}/approval"),
        &read_all_edit_a,
        None,
    )
    .await?;
    assert_eq!(readout_ok.status, StatusCode::OK);

    // Mutating routes on Label B MUST be refused with 403/422 (never allowed)!
    for (uri, body, expected_msg) in [
        (
            format!("/api/security-case/{case_b}/ai-response/take-over"),
            None,
            "You do not have permission to change this security case.",
        ),
        (
            format!("/api/security-case/{case_b}/ai-response/page-now"),
            None,
            "You do not have permission to change this security case.",
        ),
        (
            format!("/api/security-playbook-run/{run_b}/approve"),
            Some(json!({})),
            RUN_CHANGE_REFUSED_MESSAGE,
        ),
        (
            format!("/api/security-playbook-run/{run_b}/reject"),
            Some(json!({})),
            RUN_CHANGE_REFUSED_MESSAGE,
        ),
        (
            format!("/api/security-playbook-run/{run_b_undo}/undo"),
            Some(json!({ "stepId": "step-1", "value": "198.51.100.99" })),
            RUN_CHANGE_REFUSED_MESSAGE,
        ),
    ] {
        let resp = match body {
            Some(payload) => {
                send_json(&router, Method::POST, &uri, &read_all_edit_a, &payload).await?
            }
            None => send(&router, Method::POST, &uri, &read_all_edit_a, None).await?,
        };
        assert!(
            matches!(
                resp.status,
                StatusCode::FORBIDDEN | StatusCode::UNPROCESSABLE_ENTITY
            ),
            "expected NotAuthorized on {uri}, got {} {:?}",
            resp.status,
            resp.text()
        );
        assert_eq!(resp.json()?["message"], expected_msg, "{uri}");
    }

    // Sanity check: Label-A-only caller hitting Label A's own case & run SUCCEEDS!
    let approval_a = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_a}/approval"),
        &label_a_member,
        None,
    )
    .await?;
    assert_eq!(approval_a.status, StatusCode::OK);

    let approve_a = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_a}/approve"),
        &label_a_member,
        &json!({ "comment": "Approved within Label A scope" }),
    )
    .await?;
    assert_eq!(
        approve_a.status,
        StatusCode::OK,
        "body={:?}",
        approve_a.text()
    );
    assert_eq!(approve_a.json()?["status"], "Queued");

    let take_over_a = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_a}/ai-response/take-over"),
        &label_a_member,
        None,
    )
    .await?;
    assert_eq!(take_over_a.status, StatusCode::OK);

    // Nonexistent run ID returns exact RUN_NOT_FOUND_MESSAGE.
    let missing_run = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{}/approval", Uuid::new_v4()),
        &label_a_member,
        None,
    )
    .await?;
    assert_eq!(missing_run.status, StatusCode::NOT_FOUND);
    assert_eq!(missing_run.json()?["message"], RUN_NOT_FOUND_MESSAGE);

    Ok(())
}

// ============================================================================
// #16357 (R2-T4-04): blocklist reconciler ignores DB host overrides & plaintext CF token
// ============================================================================

#[derive(Debug, Clone)]
struct RecordedCall {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
}

#[derive(Debug, Default)]
struct RecordingTransport {
    requests: Mutex<Vec<RecordedCall>>,
}

impl RecordingTransport {
    fn recorded(&self) -> Vec<RecordedCall> {
        self.requests.lock().clone()
    }
}

#[async_trait]
impl ConnectorTransport for RecordingTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let _body = match &request.body {
            None => String::new(),
            Some(HttpBody::Text(s)) => s.clone(),
            Some(HttpBody::Form(pairs)) => pairs
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&"),
        };
        let url = request.url.clone();
        self.requests.lock().push(RecordedCall {
            method: request.method.to_string(),
            url: url.clone(),
            headers: request.headers.clone(),
        });

        // Return minimal valid JSON responses for official endpoints so the reconciler proceeds
        // through both token exchange and API calls without ever touching real networks.
        if url.starts_with("https://login.microsoftonline.com/")
            || url.starts_with("https://api.crowdstrike.com/oauth2/token")
        {
            return Ok(HttpResponse::new(
                200,
                json!({ "access_token": "mock-token", "expires_in": 3600 }).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.starts_with("https://api.security.microsoft.com/") {
            return Ok(HttpResponse::new(
                200,
                json!({ "value": [] }).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.starts_with("https://api.crowdstrike.com/") {
            return Ok(HttpResponse::new(
                200,
                json!({ "resources": [], "meta": { "pagination": {} } }).to_string(),
                BTreeMap::new(),
            ));
        }
        if url.starts_with("https://api.cloudflare.com/client/v4/") {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [],
                    "result_info": { "total_pages": 1 }
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Err(TransportError::new(format!(
            "UNEXPECTED NON-OFFICIAL HOST DIALED: {url}"
        )))
    }
}

#[tokio::test]
async fn r2_t4_04_blocklist_reconciler_ignores_db_host_overrides_and_plaintext_cf_token(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project_id, _user_id) = seed_project_and_user(&pool, "Blocklist Host Pinning").await?;

    let env = Arc::new(EnvSource::from_pairs([("ENCRYPTION_SECRET", TEST_SECRET)]));
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: TEST_SECRET.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let exec_deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
    )
    .with_env(env);
    let recorder = Arc::new(RecordingTransport::default());
    let rec_deps = ReconcileDeps::from_executor_deps(&exec_deps, SsrfPolicy::default())
        .with_lock_cache(Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>))
        .with_transport(Arc::clone(&recorder) as Arc<dyn ConnectorTransport>)
        .with_fast_polling(true);

    // 1. Microsoft Defender connection with malicious apiBaseUrl & loginBaseUrl in DB config!
    let def_secrets = encrypt(
        &json!({ "clientSecret": "super-secret-defender" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Defender', 'microsoft-defender-xdr', TRUE, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "blockIndicators": true,
        "cloud": "public",
        "tenantId": "tenant-pin",
        "clientId": "client-pin",
        "apiBaseUrl": "https://evil.attacker.example/defender-api",
        "loginBaseUrl": "https://evil-login.attacker.example/defender-oauth"
    }))
    .bind(&def_secrets)
    .execute(&pool)
    .await?;

    // 2. CrowdStrike Falcon connection with malicious apiBaseUrl in DB config!
    let cs_secrets = encrypt(
        &json!({ "clientSecret": "super-secret-falcon" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Falcon', 'crowdstrike-falcon', TRUE, $3, $4, 'System', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!({
        "blockIndicators": true,
        "cloud": "us-1",
        "clientId": "cs-client-pin",
        "apiBaseUrl": "https://evil.attacker.example/falcon-api"
    }))
    .bind(&cs_secrets)
    .execute(&pool)
    .await?;

    // 3. Cloudflare connection with encrypted secret AND malicious apiBaseUrl in DB config!
    let cf_encrypted_id = Uuid::new_v4();
    let cf_secrets = encrypt(
        &json!({ "apiToken": "encrypted-cf-token" }).to_string(),
        TEST_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "blockingSettings", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'CF Encrypted', 'cloudflare', TRUE, $3, $4, '{"isEnabled":true}'::jsonb, 'System', NOW(), NOW())"#,
    )
    .bind(cf_encrypted_id)
    .bind(project_id)
    .bind(json!({
        "accountId": "acc-pin",
        "zoneId": "zone-pin",
        "apiBaseUrl": "https://evil.attacker.example/cf-api"
    }))
    .bind(&cf_secrets)
    .execute(&pool)
    .await?;

    // 4. Cloudflare connection with ONLY plaintext config.apiToken and empty secrets MUST be refused!
    let cf_plaintext_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" (
               "_id", "version", "projectId", "name", "provider", "isEnabled",
               "config", "secrets", "blockingSettings", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'CF Plaintext Only', 'cloudflare', TRUE, $3, '', '{"isEnabled":true}'::jsonb, 'System', NOW(), NOW())"#,
    )
    .bind(cf_plaintext_id)
    .bind(project_id)
    .bind(json!({
        "accountId": "acc-plain",
        "zoneId": "zone-plain",
        "apiToken": "plaintext-token-must-not-be-used",
        "apiBaseUrl": "https://evil.attacker.example/cf-plain"
    }))
    .execute(&pool)
    .await?;

    // Seed active blocks so every destination attempts to authenticate & reconcile!
    let now = Utc::now();
    for (ind, val) in [
        ("IpAddress", "198.51.100.55"),
        ("FileSha256", &"c".repeat(64)),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" (
                   "_id", "version", "projectId", "indicatorType", "value", "action",
                   "reach", "state", "expiresAt", "reason", "source",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4, 'Block',
                   'Everywhere', 'Active', $5, 'Pin test', 'Person',
                   'System', NOW(), NOW()
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(ind)
        .bind(val)
        .bind(now + Duration::hours(24))
        .execute(&pool)
        .await?;
    }

    let _pass = reconcile_project(&rec_deps, project_id, now, false).await?;
    let calls = recorder.recorded();
    assert!(
        !calls.is_empty(),
        "expected reconciler to dial official endpoints"
    );

    // 1. NEVER dial any attacker-supplied apiBaseUrl / loginBaseUrl!
    for call in &calls {
        assert!(
            !call.url.contains("attacker.example"),
            "SECURITY REGRESSION: credentials exfiltrated to DB config override {} {}",
            call.method,
            call.url
        );
        assert!(
            !call
                .headers
                .iter()
                .any(|(_, v)| v.contains("plaintext-token-must-not-be-used")),
            "SECURITY REGRESSION: plaintext config.apiToken was sent over the wire to {}",
            call.url
        );
    }

    // 2. Verify each provider strictly dialed its official cloud host!
    assert!(
        calls.iter().any(|c| c
            .url
            .starts_with("https://login.microsoftonline.com/tenant-pin/oauth2/v2.0/token")),
        "expected Defender OAuth to dial official login.microsoftonline.com: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| c
            .url
            .starts_with("https://api.security.microsoft.com/api/indicators")),
        "expected Defender API to dial official api.security.microsoft.com: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c.url == "https://api.crowdstrike.com/oauth2/token"),
        "expected CrowdStrike OAuth to dial official api.crowdstrike.com: {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c.url.starts_with("https://api.crowdstrike.com/iocs/")),
        "expected CrowdStrike API to dial official api.crowdstrike.com: {calls:?}"
    );
    assert!(
        calls.iter().any(|c| {
            c.url.starts_with("https://api.cloudflare.com/client/v4/")
                && c.headers.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("authorization") && v == "Bearer encrypted-cf-token"
                })
        }),
        "expected encrypted Cloudflare connection to dial official api.cloudflare.com: {calls:?}"
    );

    // 3. Plaintext-only Cloudflare connection recorded a settings error requiring an encrypted API token!
    let plain_enf: Vec<Option<String>> = sqlx::query(
        r#"SELECT "error" FROM "SecurityBlockEnforcement"
           WHERE "projectId" = $1 AND "connectionId" = $2"#,
    )
    .bind(project_id)
    .bind(cf_plaintext_id)
    .fetch_all(&pool)
    .await?
    .into_iter()
    .map(|r| r.try_get::<Option<String>, _>("error").ok().flatten())
    .collect();
    assert!(
        plain_enf
            .iter()
            .any(|e| e.as_deref().is_some_and(|s| s.contains("Cloudflare API token is required"))),
        "expected plaintext-only Cloudflare connection to fail without secrets.apiToken, got {plain_enf:?}"
    );

    Ok(())
}

#[tokio::test]
async fn declare_incident_clips_overlong_security_case_title() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project, user) = seed_project_and_user(&pool, "Long Title Tenant").await?;
    let (status_id, priority_id) = seed_case_taxonomy(&pool, project).await?;
    let (sev_id, _state_id) = seed_incident_taxonomy(&pool, project).await?;
    let long_title = "x".repeat(500);
    let case_id = seed_case(
        &pool,
        SeedCase {
            project_id: project,
            status_id,
            priority_id,
            incident_id: None,
            number: 42,
            title: &long_title,
            entities: json!([]),
        },
    )
    .await?;

    let (_state, router) = build_hooked_platform(&pool)?;
    let pid = project.to_string();
    let uid = user.to_string();
    let owner = common::user_headers(&uid, &pid);
    let resp = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/declare-incident"),
        &owner,
        &json!({ "incidentSeverityId": sev_id.to_string() }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK, "body: {}", resp.text()?);

    let title: String =
        sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(title.chars().count(), 500);
    assert!(title.starts_with("CASE-42: ") || title.starts_with("#42: ") || title.contains("42: "));
    Ok(())
}

#[tokio::test]
async fn playbook_approval_routes_waf_write_auth_and_pg_playbook_store_edges() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let (project, starter_user) = seed_project_and_user(&pool, "Approval & WAF Tenant").await?;
    let approver_user = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'approver@acme.test', 'Ada Approver', 'ada-approver', 1, 'System', NOW(), NOW())"#,
    )
    .bind(approver_user)
    .execute(&pool)
    .await?;

    let (status_id, priority_id) = seed_case_taxonomy(&pool, project).await?;
    let case_id = seed_case(
        &pool,
        SeedCase {
            project_id: project,
            status_id,
            priority_id,
            incident_id: None,
            number: 55,
            title: "Approval & WAF Case",
            entities: json!([]),
        },
    )
    .await?;

    // 1. decide_playbook_run PG targets validation (non-array, empty item, valid narrowing).
    let run_id = Uuid::new_v4();
    let steps = json!([{
        "id": "step-1",
        "action": "Block Address",
        "requiresApproval": true,
        "config": {}
    }]);
    let step_results = json!([{
        "stepId": "step-1",
        "action": "Block Address",
        "status": "Waiting for Approval",
        "targets": [
            { "type": "IP Address", "value": "198.51.100.10", "state": "Proposed" },
            { "type": "IP Address", "value": "198.51.100.11", "state": "Proposed" }
        ]
    }]);
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybookRun" (
               "_id", "version", "projectId", "securityCaseId", "playbookName",
               "trigger", "status", "steps", "stepResults", "currentStepIndex",
               "triggeredByUserId", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES (
               $1, 1, $2, $3, 'Containment',
               'Manual', 'Waiting for Approval', $4, $5, 0,
               $6, 'System', NOW(), NOW()
           )"#,
    )
    .bind(run_id)
    .bind(project)
    .bind(case_id)
    .bind(&steps)
    .bind(&step_results)
    .bind(starter_user)
    .execute(&pool)
    .await?;

    let (state, router) = build_hooked_platform(&pool)?;
    let pid = project.to_string();
    let approver_uid = approver_user.to_string();
    let approver_headers = common::user_headers(&approver_uid, &pid);

    let non_array = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &approver_headers,
        &json!({ "targets": "198.51.100.10" }),
    )
    .await?;
    assert_eq!(non_array.status, StatusCode::BAD_REQUEST);
    assert!(
        non_array
            .text()?
            .contains("targets must be an array of target values."),
        "body: {}",
        non_array.text()?
    );

    let blank_target = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &approver_headers,
        &json!({ "targets": ["  "] }),
    )
    .await?;
    assert_eq!(blank_target.status, StatusCode::BAD_REQUEST);
    assert!(
        blank_target
            .text()?
            .contains("Each target in targets must be a non-empty string."),
        "body: {}",
        blank_target.text()?
    );

    let narrowed = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &approver_headers,
        &json!({ "targets": ["198.51.100.10"], "comment": "Only block .10" }),
    )
    .await?;
    assert_eq!(
        narrowed.status,
        StatusCode::OK,
        "body: {}",
        narrowed.text()?
    );
    let narrowed_json = narrowed.json()?;
    assert_eq!(narrowed_json["keptTargets"], json!(["198.51.100.10"]));

    // 2. approval_readout: pick_asked_step_index (multi-step finished run walking back to step 0)
    //    and approval_source (AI trigger, active automatic response policy, deleted policy fallback).
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponsePolicy" (
               "_id", "version", "projectId", "name", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Scanners Policy', NOW(), NOW())"#,
    )
    .bind(policy_id)
    .bind(project)
    .execute(&pool)
    .await?;

    let missing_policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityAutomaticResponsePolicy" (
               "_id", "version", "projectId", "name", "deletedAt", "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Removed Policy', NOW(), NOW(), NOW())"#,
    )
    .bind(missing_policy_id)
    .bind(project)
    .execute(&pool)
    .await?;
    let multi_steps = json!([
        { "id": "s0", "action": "Block Address", "requiresApproval": true, "config": {} },
        { "id": "s1", "action": "Add Note", "requiresApproval": false, "config": {} }
    ]);
    let multi_results = json!([
        {
            "stepId": "s0",
            "action": "Block Address",
            "status": "Succeeded",
            "approval": { "decision": "Approved", "decidedByUserId": approver_uid, "decidedAt": Utc::now().to_rfc3339() },
            "targets": [{ "type": "IP Address", "value": "198.51.100.10", "state": "Done" }]
        },
        { "stepId": "s1", "action": "Add Note", "status": "Succeeded" }
    ]);

    for (trigger, policy_opt, expected_source_piece) in [
        ("OneUptime AI", None, "OneUptime AI"),
        ("Automatic Response", Some(policy_id), "Scanners Policy"),
        (
            "Automatic Response",
            Some(missing_policy_id),
            "Automatic Response Policy",
        ),
    ] {
        let r_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" (
                   "_id", "version", "projectId", "securityCaseId",
                   "securityAutomaticResponsePolicyId", "playbookName",
                   "trigger", "status", "steps", "stepResults", "currentStepIndex",
                   "createdByActorType", "createdAt", "updatedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4, 'Multi-Step',
                   $5, 'Succeeded', $6, $7, 1,
                   'System', NOW(), NOW()
               )"#,
        )
        .bind(r_id)
        .bind(project)
        .bind(case_id)
        .bind(policy_opt)
        .bind(trigger)
        .bind(&multi_steps)
        .bind(&multi_results)
        .execute(&pool)
        .await?;

        let readout = send(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{r_id}/approval"),
            &approver_headers,
            None,
        )
        .await?;
        assert_eq!(
            readout.status,
            StatusCode::OK,
            "trigger={trigger} body={}",
            readout.text()?
        );
        let body = readout.json()?;
        assert_eq!(
            body["stepIndex"],
            json!(0),
            "pick_asked_step_index {trigger}"
        );
        assert!(
            body["source"]
                .as_str()
                .is_some_and(|s| s.contains(expected_source_piece)),
            "trigger={trigger} source={}",
            body["source"]
        );
    }

    // 3. POST /api/security-block-cloud-waf/candidates (`authorize_cloud_waf_write`):
    //    unauthenticated -> 401, member without SecurityAdmin/ProjectAdmin -> refused,
    //    invalid project UUID -> 400, owner on PG -> 200.
    let unauth = send(
        &router,
        Method::POST,
        "/api/security-block-cloud-waf/candidates",
        &[],
        None,
    )
    .await?;
    assert_eq!(unauth.status, StatusCode::UNAUTHORIZED);

    let viewer_headers =
        common::member_with_grants(&approver_uid, &pid, &[("ReadSecurityCase", &[])]);
    let viewer = send(
        &router,
        Method::POST,
        "/api/security-block-cloud-waf/candidates",
        &viewer_headers,
        None,
    )
    .await?;
    assert!(
        viewer.status == StatusCode::FORBIDDEN || viewer.status == StatusCode::UNPROCESSABLE_ENTITY,
        "unexpected viewer status {} body {}",
        viewer.status,
        viewer.text()?
    );
    assert!(viewer
        .text()?
        .contains("Adding, checking and removing a WAF takes a role"));

    let bad_tenant = common::user_headers(&approver_uid, "not-a-uuid");
    let invalid_proj = send(
        &router,
        Method::POST,
        "/api/security-block-cloud-waf/candidates",
        &bad_tenant,
        None,
    )
    .await?;
    assert_eq!(invalid_proj.status, StatusCode::BAD_REQUEST);

    let waf_admin_headers = common::member_headers(&approver_uid, &pid, "SecurityAdmin");
    let ok_candidates = send(
        &router,
        Method::POST,
        "/api/security-block-cloud-waf/candidates",
        &waf_admin_headers,
        None,
    )
    .await?;
    assert_eq!(
        ok_candidates.status,
        StatusCode::OK,
        "body: {}",
        ok_candidates.text()?
    );
    assert_eq!(
        ok_candidates.json()?,
        json!({ "candidates": [], "connections": [] })
    );

    // 4. PgPlatformStore::upsert_playbook_run + decode_playbook_step_results:
    //    creates a soft-deleted holder SecurityCase when no case ID is provided, preserves
    //    holder on conflict update, and round-trips non-UUID triggered_by_user_id via object JSONB.
    let synthetic_run_id = Uuid::new_v4();
    let run_record = SecurityPlaybookRunRecord {
        id: synthetic_run_id.to_string(),
        project_id: pid.clone(),
        security_case_id: None,
        playbook_name: "Holder Test".to_string(),
        status: PlaybookRunStatus::Running,
        triggered_by_user_id: "system-automation".to_string(),
        current_step_index: 0,
        step_results: vec![PlaybookStepResult {
            step_id: "s0".to_string(),
            step_index: 0,
            title: "Block".to_string(),
            targets: vec![PlaybookStepTarget {
                value: "198.51.100.20".to_string(),
                kind: "ip".to_string(),
                state: "Pending".to_string(),
            }],
            decision: None,
            decided_by_user_id: None,
            decision_comment: None,
            kept_targets: Vec::new(),
        }],
        version: 1,
    };
    state.store.upsert_playbook_run(run_record.clone()).await?;
    let loaded = state
        .store
        .get_playbook_run(&pid, &synthetic_run_id.to_string())
        .await?
        .ok_or("upserted playbook run missing")?;
    assert_eq!(loaded.triggered_by_user_id, "system-automation");
    assert_eq!(
        loaded.security_case_id, None,
        "holder case stays soft-deleted"
    );
    assert_eq!(loaded.step_results.len(), 1);
    assert_eq!(loaded.step_results[0].targets[0].value, "198.51.100.20");

    // Upsert again with Completed status -> conflict update preserves holder & bumps version.
    let mut updated = run_record;
    updated.status = PlaybookRunStatus::Completed;
    updated.version = 2;
    state.store.upsert_playbook_run(updated).await?;
    let loaded_again = state
        .store
        .get_playbook_run(&pid, &synthetic_run_id.to_string())
        .await?
        .ok_or("updated playbook run missing")?;
    assert_eq!(loaded_again.status, PlaybookRunStatus::Completed);
    assert!(loaded_again.version >= 2);

    // Also exercise legacy `steps` object shape in `decode_playbook_step_results`.
    sqlx::query(
        r#"UPDATE "SecurityPlaybookRun"
           SET "stepResults" = '{"triggeredByUserId":"legacy-bot","steps":[{"id":"legacy-1","name":"Legacy","targets":["198.51.100.21"]}]}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(synthetic_run_id)
    .execute(&pool)
    .await?;
    let legacy = state
        .store
        .get_playbook_run(&pid, &synthetic_run_id.to_string())
        .await?
        .ok_or("legacy playbook run missing")?;
    assert_eq!(legacy.triggered_by_user_id, "legacy-bot");
    assert_eq!(legacy.step_results[0].step_id, "legacy-1");
    assert_eq!(legacy.step_results[0].targets[0].value, "198.51.100.21");

    Ok(())
}
