use chrono::Utc;
use uuid::Uuid;

use super::{
    about, clickhouse_time, is_about_no_service, restricted_service_ids, to_fixed, DetectorContext,
    SetApart, ERROR_LOG_SPIKE, PRODUCT_FUNNEL_DROP,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn only_a_service_and_a_web_applications_own_readings_go_by_a_services_name() {
    // A host whose errors rose, a service, and what names no resource.
    assert!(is_about_no_service(ERROR_LOG_SPIKE, true, false));
    assert!(!is_about_no_service(ERROR_LOG_SPIKE, true, true));
    assert!(!is_about_no_service(ERROR_LOG_SPIKE, false, false));
    assert!(!is_about_no_service(PRODUCT_FUNNEL_DROP, true, false));
}

#[tokio::test]
async fn detector_context_debug_to_fixed_and_pg_helpers_are_covered() -> TestResult {
    assert_eq!(to_fixed(f64::NAN, 2), "0.00");
    assert_eq!(to_fixed(f64::INFINITY, 1), "0.0");
    assert_eq!(to_fixed(1.255, 2), "1.25");
    assert_eq!(to_fixed(1.5, 0), "2");
    let ts = clickhouse_time(Utc::now());
    assert!(ts.contains('-'));

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let svc_restricted = Uuid::new_v4();
    let svc_open = Uuid::new_v4();
    let suffix = project_id.simple().to_string();

    let ctx = DetectorContext {
        pool: &pool,
        clickhouse: None,
        project_id,
        now: Utc::now(),
        telemetry: None,
        cache: None,
        kept: None,
        sensitivity_multiplier: 1.5,
        suppressed_fingerprints: &["fp-1".to_string()],
        set_apart: &SetApart::default(),
    };
    let dbg = format!("{ctx:?}");
    assert!(dbg.contains("DetectorContext"));
    assert!(dbg.contains("sensitivity_multiplier"));

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'IS Proj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("is-proj-{suffix}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $3, 'ClaudeSvc', $4), ($2, 1, $3, 'OpenSvc', $5)"#,
    )
    .bind(svc_restricted)
    .bind(svc_open)
    .bind(project_id)
    .bind(format!("cs-{suffix}"))
    .bind(format!("os-{suffix}"))
    .execute(&pool)
    .await?;

    let places = about::places(&pool, project_id, &[svc_restricted, Uuid::new_v4()]).await;
    let named: Vec<&str> = places.values().map(|place| place.name.as_str()).collect();
    assert_eq!(named, ["ClaudeSvc"]);

    // One restricted company-tool connection + one "everyone" company-tool connection + one provider account
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection"
             ("_id", "version", "projectId", "name", "provider", "serviceId", "conversationReaders", "secrets")
           VALUES
             ($1, 1, $4, 'Claude', 'claude-enterprise', $5, 'owners-and-admins', '{}'),
             ($2, 1, $4, 'Copilot', 'microsoft-365-copilot', $6, 'everyone', '{}'),
             ($3, 1, $4, 'OpenAI', 'openai', $6, 'owners-and-admins', '{}')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(svc_restricted)
    .bind(svc_open)
    .execute(&pool)
    .await?;

    let restricted = restricted_service_ids(&pool, project_id)
        .await
        .map_err(|e| format!("restricted_service_ids: {e}"))?;
    assert!(restricted.contains(&svc_restricted.to_string()));
    assert!(!restricted.contains(&svc_open.to_string()));

    sqlx::query(r#"DELETE FROM "LlmObservabilityConnection" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "Service" WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "Project" WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    Ok(())
}
