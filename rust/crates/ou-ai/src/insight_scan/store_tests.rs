use chrono::{Duration, Utc};
use serde_json::json;
use uuid::Uuid;

use super::{
    find_stranded_detected_insights, reroute_stranded_insights, upsert_candidates_with_options,
    UpsertOptions, MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN, STATUS_DETECTED, STATUS_DISMISSED,
};
use crate::insight_scan::InsightCandidate;

#[tokio::test]
async fn list_and_reroute_stranded_insights_moves_detected_rows_to_action_required(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'Stranded Insight Test', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("strand-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown",
               "occurrenceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, $2, $2, 1, $3, 'ErrorSpike', $4, 'High', 'fp-strand-1',
                     'Stranded insight', 'Details', 5, $2, $2)"#,
    )
    .bind(insight_id)
    .bind(now)
    .bind(project_id)
    .bind(STATUS_DETECTED)
    .execute(&pool)
    .await?;

    let stranded = find_stranded_detected_insights(&pool, project_id).await?;
    assert_eq!(stranded, vec![insight_id]);

    let moved = reroute_stranded_insights(&pool, project_id).await?;
    assert_eq!(moved, 1);

    let after = find_stranded_detected_insights(&pool, project_id).await?;
    assert!(after.is_empty());
    Ok(())
}

fn candidate(
    fp: &str,
    insight_type: &'static str,
    severity: &'static str,
    service_id: Option<Uuid>,
    service_name: Option<&str>,
) -> InsightCandidate {
    InsightCandidate {
        insight_type,
        severity,
        fingerprint: fp.to_string(),
        title: format!("Title {fp}"),
        detail_markdown: format!("Detail for {fp}"),
        resource_id: None,
        telemetry_service_id: service_id,
        telemetry_exception_id: None,
        service_name: service_name.map(str::to_string),
        metric_name: None,
        trace_id: None,
        evidence: json!({"source": "test"}),
    }
}

#[tokio::test]
async fn upsert_candidates_covers_correlation_primary_promotion_open_updates_and_cap(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, $2, $2, 1, 'UpsertCorr', $3)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("up-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'billing', 'billing')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Seed a recently Dismissed insight matching primary candidate "fp-primary" (suppressed by cooldown!)
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown",
               "occurrenceCount", "firstSeenAt", "lastSeenAt", "telemetryServiceId", "serviceName"
           ) VALUES ($1, $2, $2, 1, $3, 'DeployRegression', $4, 'High', 'fp-primary',
                     'Primary', 'Details', 5, $2, $2, $5, 'billing')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - Duration::hours(1))
    .bind(project_id)
    .bind(STATUS_DISMISSED)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    // Seed an already-open insight on same service so episode correlation refreshes its evidence!
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown",
               "occurrenceCount", "firstSeenAt", "lastSeenAt", "telemetryServiceId", "serviceName"
           ) VALUES ($1, $2, $2, 1, $3, 'LogVolumeSpike', 'ActionRequired', 'Low', 'fp-open-existing',
                     'Open Existing', 'Details', 3, $2, $2, $4, 'billing')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - Duration::minutes(5))
    .bind(project_id)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    // Correlated batch: fp-primary (High DeployRegression -> suppressed by cooldown) + 2 siblings -> sibling 1 promoted, sibling 2 inherits!
    let batch = vec![
        candidate(
            "fp-primary",
            "DeployRegression",
            "High",
            Some(svc_id),
            Some("billing"),
        ),
        candidate(
            "fp-sib-1",
            "ExceptionSpike",
            "High",
            Some(svc_id),
            Some("billing"),
        ),
        candidate(
            "fp-sib-2",
            "TraceLatencyRegression",
            "Medium",
            Some(svc_id),
            Some("billing"),
        ),
    ];
    let res1 =
        upsert_candidates_with_options(&pool, project_id, &batch, now, UpsertOptions::default())
            .await;
    assert_eq!(res1.suppressed, 1);
    assert_eq!(res1.created.len(), 2);

    // Exceed MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN with skip_correlation=true -> hits dropped_by_cap!
    let mut cap_batch = Vec::new();
    for i in 0..=(MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN + 1) {
        cap_batch.push(candidate(
            &format!("fp-cap-{i}"),
            "ExceptionSpike",
            "Low",
            None,
            None,
        ));
    }
    let res2 = upsert_candidates_with_options(
        &pool,
        project_id,
        &cap_batch,
        now,
        UpsertOptions {
            skip_correlation: true,
            ..UpsertOptions::default()
        },
    )
    .await;
    assert_eq!(res2.created.len(), MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN);
    assert!(res2.dropped_by_cap >= 2);

    Ok(())
}
