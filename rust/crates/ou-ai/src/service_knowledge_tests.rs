//! Unit, router, and live-PostgreSQL tests covering `service_knowledge.rs`.

use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use chrono::Utc;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    PgRow, PgService, PgServiceConfig, ReadAudience, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use super::*;
use crate::ai_memory::{
    CodeFixOutcome, CodeFixOutcomeStatus, MemoryReader, MemorySubjectKind, VerifiedFix,
};
use crate::postmortem_memory::PostmortemTakeaway;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn covers_merge_fallback_text_summarize_code_fixes_and_row_parsers() {
    // merge: skips empty IDs, deduplicates, uses "Unnamed service" when name is empty
    let merged = merge(
        &[
            NamedService {
                id: String::new(),
                name: "Skip".to_string(),
            },
            NamedService {
                id: "s1".to_string(),
                name: String::new(),
            },
        ],
        &[
            NamedService {
                id: "s1".to_string(),
                name: "Duplicate".to_string(),
            },
            NamedService {
                id: "s2".to_string(),
                name: "Billing".to_string(),
            },
        ],
    );
    assert_eq!(
        merged,
        vec![
            NamedService {
                id: "s1".to_string(),
                name: "Unnamed service".to_string(),
            },
            NamedService {
                id: "s2".to_string(),
                name: "Billing".to_string(),
            },
        ]
    );

    // fallback_text + summarize with codeFixOutcomes
    let now = Utc::now();
    let mut case_no_cause = LearnedCase {
        kind: MemorySubjectKind::Alert,
        id: Uuid::new_v4(),
        number: Some(7),
        title: "Worker OOM".to_string(),
        cause: None,
        is_confirmed_analysis: false,
        fix: Some(VerifiedFix {
            text: "restarted deployment".to_string(),
            runbook_name: None,
            commands: vec!["kubectl rollout restart deploy/worker".to_string()],
        }),
        postmortem: Some(PostmortemTakeaway {
            root_cause: None,
            contributing_factors: vec!["Unbounded cache".to_string()],
            prevention_takeaways: vec!["Cap cache size".to_string()],
        }),
        code_fix_outcomes: vec![CodeFixOutcome {
            pull_request_id: "acme/worker#99".to_string(),
            pull_request_number: Some(99),
            title: "Bound worker cache".to_string(),
            repository: Some("acme/worker".to_string()),
            status: CodeFixOutcomeStatus::Verified,
            production_summary: Some("Memory steady for 24h".to_string()),
            decided_at: now,
            text: "PR #99 Bound worker cache (Verified)".to_string(),
        }],
        happened_at: now,
    };
    let fb = fallback_text(&case_no_cause);
    assert!(fb.contains("Worker OOM"));
    assert!(fb.contains("restarted deployment"));
    assert!(fb.contains("Bound worker cache"));

    let summary = summarize(
        Uuid::new_v4(),
        &[FailureMode {
            cases: vec![case_no_cause.clone()],
        }],
    );
    assert_eq!(
        summary["failures"][0]["codeFixOutcomes"][0]["pullRequestNumber"],
        99
    );
    assert_eq!(
        summary["failures"][0]["codeFixOutcomes"][0]["status"],
        "Verified"
    );
    assert_eq!(summary["failures"][0]["cause"], Value::Null);

    // group_into_failure_modes tie-breaker on equal count (newest first)
    case_no_cause.happened_at = now - chrono::Duration::hours(2);
    let newer = LearnedCase {
        id: Uuid::new_v4(),
        title: "DNS failure".to_string(),
        cause: Some("CoreDNS pod evicted".to_string()),
        happened_at: now,
        ..case_no_cause.clone()
    };
    let modes = group_into_failure_modes(vec![case_no_cause, newer]);
    assert_eq!(modes.len(), 2);
    assert_eq!(modes[0].cases[0].title, "DNS failure");

    // number_at across int, whole float, fractional float, string, non-numeric
    let mut row = PgRow::new();
    row.insert("i".to_string(), json!(12));
    row.insert("f_whole".to_string(), json!(34.0));
    row.insert("f_frac".to_string(), json!(1.5));
    row.insert("s".to_string(), json!("56"));
    row.insert("bad".to_string(), json!("abc"));
    assert_eq!(number_at(&row, "i"), Some(12));
    assert_eq!(number_at(&row, "f_whole"), Some(34));
    assert_eq!(number_at(&row, "f_frac"), None);
    assert_eq!(number_at(&row, "s"), Some(56));
    assert_eq!(number_at(&row, "bad"), None);
    assert_eq!(time_at(&row, "missing"), DateTime::<Utc>::UNIX_EPOCH);
}

#[tokio::test]
async fn covers_live_postgres_service_knowledge_read_notes_services_and_router() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let svc_primary = Uuid::new_v4();
    let svc_monitor = Uuid::new_v4();
    let mon_status_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let inc_state_open = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let alert_state_resolved = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Knowledge Co', $2)"#,
    )
    .bind(project_id)
    .bind(format!("knowledge-co-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "isArchived")
           VALUES ($1, 1, $2, 'Checkout', $3, FALSE),
                  ($4, 1, $2, 'Payments', $5, FALSE)"#,
    )
    .bind(svc_primary)
    .bind(project_id)
    .bind(format!("checkout-{}", svc_primary.simple()))
    .bind(svc_monitor)
    .bind(format!("payments-{}", svc_monitor.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isArchived")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1, FALSE)"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "disableActiveMonitoring",
               "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
               "isArchived", "isOwnerNotifiedOfResourceCreation",
               "keepMonitoringDuringIncidents", "keepResponseContent"
           )
           VALUES ($1, 1, $2, 'Payments API', $3, 'API', $4, FALSE, FALSE, FALSE, FALSE, FALSE, TRUE, FALSE)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("payments-api-{}", monitor_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ($1, $2)"#)
        .bind(monitor_id)
        .bind(svc_monitor)
        .execute(&pool)
        .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isResolvedState", "isArchived")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ffaa00', 1, FALSE, FALSE),
                  ($3, 1, $2, 'Resolved', 'resolved', '#00aa00', 2, TRUE, FALSE)"#,
    )
    .bind(inc_state_open)
    .bind(project_id)
    .bind(inc_state_resolved)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isResolvedState", "isArchived")
           VALUES ($1, 1, $2, 'Resolved', '#00aa00', 2, TRUE, FALSE)"#,
    )
    .bind(alert_state_resolved)
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Resolved incidents: one public linked to svc_primary & monitor, one private (must be skipped!), one excluded
    let inc_public = Uuid::new_v4();
    let inc_private = Uuid::new_v4();
    let inc_excluded = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "incidentNumber",
               "currentIncidentStateId", "incidentSeverityId", "rootCause",
               "postmortemNote", "isPrivate", "declaredAt",
               "isOwnerNotifiedOfResourceCreation", "isScopedToStatusPages",
               "linkedAlertCount", "pauseMonitoring"
           )
           VALUES
               ($1, 1, $2, 'Checkout pool exhausted', 'inc-1', 101, $3, $4,
                'Connection pool exhausted under burst traffic',
                E'## Action Items\n- Add connection pool alerts', FALSE, NOW(), FALSE, FALSE, 0, FALSE),
               ($5, 1, $2, 'Private security incident', 'inc-2', 102, $3, $4,
                'Secret token leaked', NULL, TRUE, NOW(), FALSE, FALSE, 0, FALSE),
               ($6, 1, $2, 'Excluded incident', 'inc-3', 103, $3, $4,
                'Excluded root cause', NULL, FALSE, NOW(), FALSE, FALSE, 0, FALSE)"#,
    )
    .bind(inc_public)
    .bind(project_id)
    .bind(inc_state_resolved)
    .bind(inc_sev_id)
    .bind(inc_private)
    .bind(inc_excluded)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentService" ("incidentId", "serviceId")
           VALUES ($1, $2), ($3, $2), ($4, $2)"#,
    )
    .bind(inc_public)
    .bind(svc_primary)
    .bind(inc_private)
    .bind(inc_excluded)
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_public)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

    // Resolved alerts: one linked to monitor (covers monitor-based alert read!), one private (skipped), one excluded
    let alert_public = Uuid::new_v4();
    let alert_private = Uuid::new_v4();
    let alert_excluded = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "alertNumber",
               "currentAlertStateId", "alertSeverityId", "rootCause",
               "isPrivate", "monitorId", "isOwnerNotifiedOfAlertCreation"
           )
           VALUES
               ($1, 1, $2, 'Payments latency spike', 201, $3, $4,
                'Database replica lag spiked after deploy', FALSE, $5, FALSE),
               ($6, 1, $2, 'Private alert', 202, $3, $4,
                'Secret cause', TRUE, $5, FALSE),
               ($7, 1, $2, 'Excluded alert', 203, $3, $4,
                'Should be excluded', FALSE, $5, FALSE)"#,
    )
    .bind(alert_public)
    .bind(project_id)
    .bind(alert_state_resolved)
    .bind(alert_sev_id)
    .bind(monitor_id)
    .bind(alert_private)
    .bind(alert_excluded)
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "AlertService" ("alertId", "serviceId") VALUES ($1, $2)"#)
        .bind(alert_public)
        .bind(svc_primary)
        .execute(&pool)
        .await?;

    // Team notes on svc_primary (1 valid + 1 whitespace-only skipped)
    sqlx::query(
        r#"INSERT INTO "ServiceAINote" ("_id", "version", "projectId", "serviceId", "note")
           VALUES ($1, 1, $2, $3, '  Always check PgBouncer first  '),
                  ($4, 1, $2, $3, '    ')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_primary)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // 1. resolved_incident_state_ids
    let resolved_ids = resolved_incident_state_ids(&pool, project_id).await?;
    assert_eq!(resolved_ids, vec![inc_state_resolved]);

    // 2. read_services_of_incident & read_services_of_alert
    let audience = ReadAudience::of_project(project_id);
    let inc_services = read_services_of_incident(&db, &audience, project_id, inc_public).await;
    assert_eq!(inc_services.len(), 2);
    assert!(inc_services.iter().any(|s| s.id == svc_primary.to_string()));
    assert!(inc_services.iter().any(|s| s.id == svc_monitor.to_string()));
    assert!(
        read_services_of_incident(&db, &audience, project_id, Uuid::new_v4())
            .await
            .is_empty()
    );

    let alert_services = read_services_of_alert(
        &db,
        &audience,
        project_id,
        &[NamedService {
            id: svc_primary.to_string(),
            name: "Checkout".to_string(),
        }],
        Some(monitor_id),
    )
    .await;
    assert_eq!(alert_services.len(), 2);
    let alert_no_mon = read_services_of_alert(&db, &audience, project_id, &[], None).await;
    assert!(alert_no_mon.is_empty());

    // 3. read_notes (empty / non-UUID / real service)
    assert!(
        read_notes(&db, MemoryReader::Audience(&audience), project_id, &[])
            .await?
            .is_empty()
    );
    let notes = read_notes(
        &db,
        MemoryReader::Audience(&audience),
        project_id,
        &[NamedService {
            id: svc_primary.to_string(),
            name: "Checkout".to_string(),
        }],
    )
    .await?;
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].notes.len(), 1);
    assert_eq!(notes[0].notes[0].note, "Always check PgBouncer first");

    // 4. read(): empty services -> empty; both services -> finds public incident & alert, skips private & excluded
    assert!(read(
        &db,
        &pool,
        MemoryReader::Audience(&audience),
        project_id,
        &[],
        None,
        None,
    )
    .await?
    .is_empty());

    let lessons = read(
        &db,
        &pool,
        MemoryReader::Audience(&audience),
        project_id,
        &[
            NamedService {
                id: svc_primary.to_string(),
                name: "Checkout".to_string(),
            },
            NamedService {
                id: svc_monitor.to_string(),
                name: "Payments".to_string(),
            },
        ],
        Some(inc_excluded),
        Some(alert_excluded),
    )
    .await?;
    assert_eq!(lessons.len(), 2);
    for l in &lessons {
        for mode in &l.failure_modes {
            for c in &mode.cases {
                assert_ne!(c.id, inc_private);
                assert_ne!(c.id, inc_excluded);
                assert_ne!(c.id, alert_private);
                assert_ne!(c.id, alert_excluded);
            }
        }
    }

    // 5. Router: GET /service-knowledge/{serviceId}
    let auth = Arc::new(InMemoryAuthResolver::new("svc-knowledge-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let state = Arc::new(ServiceKnowledgeState::new(
        auth,
        Arc::clone(&db),
        pool.clone(),
    ));
    assert!(format!("{state:?}").contains("ServiceKnowledgeState"));
    let app = build_service_knowledge_router(state);
    let auth_header = format!("Bearer {token}");

    // Bad service ID -> 400
    let bad = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/service-knowledge/not-a-uuid")
                .header("authorization", &auth_header)
                .header("tenantid", project_id.to_string())
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Missing service -> 404
    let missing = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/service-knowledge/{}", Uuid::new_v4()))
                .header("authorization", &auth_header)
                .header("tenantid", project_id.to_string())
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // Valid service -> 200 with Cache-Control no-store and both failures
    let ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/service-knowledge/{svc_primary}"))
                .header("authorization", &auth_header)
                .header("tenantid", project_id.to_string())
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(
        ok.headers()
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate")
    );
    let body: Value = serde_json::from_slice(&to_bytes(ok.into_body(), 1024 * 1024).await?)?;
    assert_eq!(body["serviceId"], svc_primary.to_string());
    assert!(!body["failures"].as_array().is_none_or(Vec::is_empty));

    // Unauthenticated -> 401
    let unauth = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/service-knowledge/{svc_primary}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    Ok(())
}
