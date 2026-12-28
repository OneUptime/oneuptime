//! The service security events name first takes its project's label and owner rules (#14664):
//! the scans write the row with their own SQL, where no hook runs, so they apply the rules
//! themselves, as `ServiceService.onCreateSuccess` applied them to the service ingest made
//! through it - once, as it is made. Over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::testing::ToldWorkflows;
use ou_domain_platform::security_event_rows::telemetry_service_from_name;
use ou_model_hooks::resource_rules::testing::{ruled, rules_for_every_new, seed, took};
use serde_json::json;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn the_service_security_events_name_first_takes_its_projects_rules() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    let row = json!({ "_id": project, "name": "Security", "slug": "security" });
    seed(&pool, &project.to_string(), "Project", row).await?;
    let rules = rules_for_every_new(&pool, &project.to_string(), "Service").await?;
    let told = ToldWorkflows::install(&pool);

    let made = telemetry_service_from_name(&pool, project, "edge-proxy").await?;
    let service = made.service_id.to_string();
    assert_eq!(ruled(&pool, "Service", &service).await?, took(&rules));

    // Named again: found, not made or ruled again.
    let again = telemetry_service_from_name(&pool, project, "EDGE-PROXY").await?;
    assert_eq!(again, made);
    let services: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Service" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(services, 1);
    // The workflows that wait for a new service started on it once.
    assert_eq!(told.created("Service"), [service]);
    Ok(())
}

/// What OneUptime files its own security events under is kept in the project's inventory, and
/// seen again with each further event (#20515).
#[tokio::test]
async fn the_service_of_security_events_is_in_inventory_and_seen_with_its_events() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    let row = json!({ "_id": project, "name": "Security", "slug": "security" });
    seed(&pool, &project.to_string(), "Project", row).await?;
    let name = "OneUptime Audit Log";
    let made = telemetry_service_from_name(&pool, project, name).await?;
    let not_seen_since = sqlx::query(
        r#"UPDATE "Service" SET "lastSeenAt" = NOW() - INTERVAL '1 day'
           WHERE "_id" = $1 AND "lastSeenAt" > NOW() - INTERVAL '1 minute'"#,
    )
    .bind(made.service_id)
    .execute(&pool)
    .await?;
    assert_eq!(not_seen_since.rows_affected(), 1);

    telemetry_service_from_name(&pool, project, name).await?;
    let is_seen: bool = sqlx::query_scalar(
        r#"SELECT "lastSeenAt" > NOW() - INTERVAL '1 minute' FROM "Service" WHERE "_id" = $1"#,
    )
    .bind(made.service_id)
    .fetch_one(&pool)
    .await?;
    assert!(is_seen);
    let items: Vec<(String, Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "entityType", "resourceType", "resourceId" FROM "InventoryItem"
           WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let item = (
        "service".to_string(),
        Some("Service".to_string()),
        Some(made.service_id),
    );
    assert_eq!(items, [item]);
    Ok(())
}

/// The detections and a connected product are filed under a service of their own when a person
/// calls another service so (#18829).
#[tokio::test]
async fn security_events_are_filed_beside_a_service_that_is_only_shown_under_their_name(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = Uuid::new_v4();
    let row = json!({ "_id": project, "name": "Security", "slug": "security" });
    seed(&pool, &project.to_string(), "Project", row).await?;
    for (name, own) in [
        ("OneUptime Detections", "shop"),
        ("CrowdStrike Falcon", "cart"),
    ] {
        let shown_so = json!({ "name": name, "telemetryServiceName": own });
        let shown_so = seed(&pool, &project.to_string(), "Service", shown_so).await?;
        let made = telemetry_service_from_name(&pool, project, name).await?;
        assert_ne!(made.service_id.to_string(), shown_so);
        let again = telemetry_service_from_name(&pool, project, name).await?;
        assert_eq!(again, made);
        let shown: String = sqlx::query_scalar(r#"SELECT "name" FROM "Service" WHERE "_id" = $1"#)
            .bind(made.service_id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(shown, format!("{name} (2)"));
    }
    Ok(())
}
