use std::sync::Arc;

use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::{evaluate_all, AutonomyReport, AutonomyServices};
use crate::notifications::NoopAiNotificationSender;
use crate::store::pg::PgAiStore;

#[test]
fn autonomy_report_summary_formats_normal_and_cut_short_sweeps() {
    let normal = AutonomyReport {
        projects: 4,
        failed: 1,
        first_error: Some("boom".to_string()),
        turned_down: 2,
        ready: 3,
        tuned: 1,
        is_cut_short: false,
    };
    let s_normal = normal.summary();
    assert!(s_normal.contains("evaluated 4 project(s): 2 rule(s)"));
    assert!(s_normal.contains("3 are ready to stop asking"));
    assert!(s_normal.contains("1 detector(s) tuned"));
    assert!(s_normal.contains("1 project(s) could not be evaluated"));

    let cut = AutonomyReport {
        is_cut_short: true,
        ..normal
    };
    assert!(cut
        .summary()
        .contains("evaluated 4 project(s) before its time ran out:"));
}

#[tokio::test]
async fn evaluate_all_formats_debug_and_stops_cleanly_when_out_of_time(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "enableAi")
           VALUES ($1, $2, $2, 1, 'Autonomy Test', $3, TRUE)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("auto-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let services = AutonomyServices {
        pool: pool.clone(),
        db: Arc::clone(&service),
        cache: Arc::new(LocalCacheBackend::new(1024)),
        projects: Arc::new(PgAiStore::new(pool, service)),
        emails: Arc::new(NoopAiNotificationSender),
        dashboard_url: "https://oneuptime.example.com".to_string(),
    };
    let dbg = format!("{services:?}");
    assert!(dbg.contains("AutonomyServices"));
    assert!(dbg.contains("https://oneuptime.example.com"));

    // Cut short immediately
    let cut_report = evaluate_all(&services, now, &|| false).await?;
    assert!(cut_report.is_cut_short);
    assert_eq!(cut_report.projects, 0);

    // Full sweep with time available
    let full_report = evaluate_all(&services, now, &|| true).await?;
    assert!(!full_report.is_cut_short);
    assert!(full_report.projects >= 1);
    Ok(())
}
