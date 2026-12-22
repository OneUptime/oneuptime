use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::store::AiRunRecord;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn offer_cache_evicts_oldest_at_capacity_and_clears() {
    let mut cache = OfferCache::default();
    let now = Instant::now();
    let offer = CodeAgentTelemetryOffer::Refused("no scope".to_string());
    for i in 0..=MAX_CACHED_SCOPES {
        cache.insert(format!("key-{i}"), offer.clone(), now);
    }
    assert_eq!(cache.entries.len(), MAX_CACHED_SCOPES);
    assert!(!cache.entries.contains_key("key-0"));
    assert!(cache
        .entries
        .contains_key(&format!("key-{MAX_CACHED_SCOPES}")));

    cache.insert("key-1".to_string(), offer, now);
    assert_eq!(cache.entries.len(), MAX_CACHED_SCOPES);

    cache.clear();
    assert!(cache.entries.is_empty());
    assert!(cache.order.is_empty());
}

#[tokio::test]
async fn telemetry_scope_covers_named_by_task_subject_services_and_release_enrichment() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let scope = TelemetryScope::new(db, pool.clone());
    scope.clear_cache();

    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'TelScopeProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ts-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Checkout API', 'checkout-api')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId", "exceptionType", "message",
               "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt",
               "firstSeenInRelease", "lastSeenInRelease"
           ) VALUES (
               $1, 1, $2, $3, 'TypeError', 'cannot read id',
               'TypeError: cannot read id\n    at charge (dist/bundle.js:1:42)',
               'fp-release-1', 7, $4, $4, '1.2.3', '1.2.3'
           )"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(now)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ($1, 1, $2, 'Checkout down', 'checkout-down', $3, $4, 1)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "order", "color")
           VALUES ($1, 1, $2, 'Firing', 1, '#ff0000')"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Critical', 'critical', 1, '#ff0000')"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "alertNumber")
           VALUES ($1, 1, $2, 'High error rate', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // 1. add_exception_facts & add_subject_facts with release (exercises enrich_batch & enrich)
    let mut facts = FactsOfServices {
        facts: vec![ServiceFacts {
            id: svc_id,
            name: "Checkout API".to_string(),
            stack_traces: Vec::new(),
        }],
        position_by_id: HashMap::from([(svc_id, 0)]),
        id_by_name: HashMap::from([("checkout api".to_string(), svc_id)]),
    };
    scope.add_exception_facts(project_id, &mut facts).await?;
    assert_eq!(facts.facts[0].stack_traces.len(), 1);

    let subject_exc = ScopeSubject {
        task_type: CodeFixTaskType::FixException,
        telemetry_exception_id: Some(exc_id),
        task_context: json!({}),
    };
    scope
        .add_subject_facts(project_id, &subject_exc, &mut facts)
        .await?;
    assert!(!facts.facts[0].stack_traces.is_empty());

    // 2. read_named_by_task for Incident run, Alert run, and FixPerformance subject service lookup
    let mut base_run = AiRunRecord::new(
        Uuid::new_v4().to_string(),
        project_id.to_string(),
        "CodeFix",
        "Running",
    );
    base_run.triggered_by_incident_id = Some(inc_id.to_string());
    base_run.triggered_by_alert_id = Some(alert_id.to_string());
    base_run.triggered_by_telemetry_exception_id = Some(exc_id.to_string());
    base_run.task_context = Some(json!({"serviceName": "Checkout API"}));
    let services = vec![ScopedService {
        id: svc_id,
        name: "Checkout API".to_string(),
        method: "name-match",
        evidence: "name matched".to_string(),
        path_in_repository: None,
    }];

    let _named_inc = scope
        .read_named_by_task(
            project_id,
            &base_run,
            CodeFixTaskType::FixPerformance,
            &services,
        )
        .await;

    let mut alert_run = base_run.clone();
    alert_run.triggered_by_incident_id = None;
    let _named_alert = scope
        .read_named_by_task(
            project_id,
            &alert_run,
            CodeFixTaskType::FixException,
            &services,
        )
        .await;

    let subj_ids = scope
        .read_subject_service_ids(
            project_id,
            &base_run,
            CodeFixTaskType::FixPerformance,
            &services,
        )
        .await;
    assert!(subj_ids.contains(&svc_id.to_string().to_lowercase()));

    Ok(())
}
