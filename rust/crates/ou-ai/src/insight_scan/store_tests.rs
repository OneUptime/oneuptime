use chrono::{Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{upsert_candidates, MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN};
use crate::insight_scan::turns::turn_of;
use crate::insight_scan::InsightCandidate;
use crate::store::{AiInsightAction, AiPipelineStore as _, PgAiPipelinesStore};

fn candidate(fp: &str, insight_type: &'static str, severity: &'static str) -> InsightCandidate {
    InsightCandidate {
        insight_type,
        severity,
        fingerprint: fp.to_string(),
        title: format!("Title {fp}"),
        detail_markdown: format!("Detail for {fp}"),
        resource_id: None,
        telemetry_service_id: None,
        telemetry_exception_id: None,
        service_name: None,
        metric_name: None,
        trace_id: None,
        evidence: json!({"source": "test"}),
    }
}

async fn project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Findings', $2)"#,
    )
    .bind(id)
    .bind(id.to_string())
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn an_open_finding_is_refreshed_and_keeps_what_was_written_on_it_since(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool).await?;
    let first_seen_at = Utc::now() - Duration::hours(2);
    let owners = json!({ "owners": ["@example/payments"], "team": null });
    let first = "5229aaaa-0000-4000-8000-000000000002";
    let cases = [
        (None, json!({"source": "test"})),
        (Some(json!({"source": "old"})), json!({"source": "test"})),
        (
            Some(json!({"source": "old", "codeOwners": owners})),
            json!({"source": "test", "codeOwners": owners}),
        ),
        (
            Some(json!({"source": "old", "relatedTo": first})),
            json!({"source": "test", "relatedTo": first}),
        ),
        (
            Some(json!({"relatedTo": first, "codeOwners": owners, "exception": {}})),
            json!({"source": "test", "relatedTo": first, "codeOwners": owners}),
        ),
    ];
    for (index, (kept, expected)) in cases.into_iter().enumerate() {
        let fingerprint = format!("fp-{index}");
        for status in ["Detected", "ActionRequired", "FixOpened"] {
            let fingerprint = format!("{fingerprint}-{status}");
            sqlx::query(
                r#"INSERT INTO "AIInsight" (
                       "_id", "version", "projectId", "insightType", "status", "severity",
                       "fingerprint", "title", "detailMarkdown", "occurrenceCount", "firstSeenAt",
                       "lastSeenAt", "evidence"
                   ) VALUES ($1, 1, $2, 'ErrorLogSpike', $3, 'Medium', $4, 'Error logs', 'Many', 3,
                             $5, $5, $6)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(status)
            .bind(&fingerprint)
            .bind(first_seen_at)
            .bind(&kept)
            .execute(&pool)
            .await?;
            let found = candidate(&fingerprint, "ErrorLogSpike", "High");
            let filed = upsert_candidates(&pool, project_id, &[found], Utc::now()).await;
            assert_eq!((filed.refreshed, filed.created.len()), (1, 0), "{kept:?}");
            let row: (String, String, i32, bool, Value) = sqlx::query_as(
                r#"SELECT "status", "severity", "occurrenceCount",
                          "lastSeenAt" > "firstSeenAt" + INTERVAL '1 hour', "evidence"
                     FROM "AIInsight" WHERE "projectId" = $1 AND "fingerprint" = $2"#,
            )
            .bind(project_id)
            .bind(&fingerprint)
            .fetch_one(&pool)
            .await?;
            assert_eq!(
                row,
                (
                    status.to_string(),
                    "High".to_string(),
                    4,
                    true,
                    expected.clone()
                ),
                "{kept:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_scan_files_ten_new_findings_and_says_whose_turn_found_the_others(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool).await?;
    let service = Uuid::new_v4();
    let found: Vec<InsightCandidate> = (0..MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN + 2)
        .map(|index| InsightCandidate {
            telemetry_service_id: (index % 2 == 0).then_some(service),
            ..candidate(&format!("fp-{index}"), "ExceptionSpike", "Medium")
        })
        .collect();

    let first = upsert_candidates(&pool, project_id, &found, Utc::now()).await;
    assert_eq!(first.created.len(), MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN);
    assert_eq!((first.dropped_by_cap, first.failed), (2, 0));
    // One of the two was found in no service's turn.
    assert_eq!(
        first.past_cap,
        [("ExceptionSpike", turn_of(&service.to_string(), None))]
    );

    let second = upsert_candidates(&pool, project_id, &found, Utc::now()).await;
    assert_eq!(second.refreshed, 10);
    assert_eq!((second.created.len(), second.dropped_by_cap), (2, 0));
    Ok(())
}

/// How somebody closed a finding, how severe it was, and how many days ago.
type Closed<'a> = (&'a str, &'a str, i64);

/// "No" holds for 30 days, or until the finding is worse than what people said no to.
#[tokio::test]
async fn a_dismissed_finding_is_filed_again_after_30_days_or_when_it_gets_worse(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool).await?;
    let now = Utc::now();
    // What people closed, the earliest first, how severe it is now, and whether it is filed again.
    let closed: [(&[Closed<'_>], &str, bool); 13] = [
        (&[("Dismissed", "Medium", 29)], "Medium", false),
        (&[("Dismissed", "Medium", 31)], "Medium", true),
        (&[("Dismissed", "Medium", 1)], "High", true),
        (&[("Dismissed", "Low", 1)], "Medium", true),
        (&[("Dismissed", "High", 1)], "High", false),
        (&[("Dismissed", "High", 1)], "Medium", false),
        // Filed again as High, and Medium once more when it was closed: they said no to High.
        (
            &[("Dismissed", "Medium", 3), ("Dismissed", "Medium", 1)],
            "High",
            false,
        ),
        (
            &[("Dismissed", "Low", 3), ("Dismissed", "Low", 1)],
            "Medium",
            false,
        ),
        // It got worse each time.
        (
            &[("Dismissed", "Low", 3), ("Dismissed", "Low", 1)],
            "High",
            true,
        ),
        (
            &[("Dismissed", "Low", 3), ("Dismissed", "Medium", 1)],
            "High",
            true,
        ),
        // The first no is long past: the second was to a finding of its own.
        (
            &[("Dismissed", "Medium", 40), ("Dismissed", "Medium", 1)],
            "High",
            true,
        ),
        // Resolved: quiet for a day, whatever it is.
        (&[("Resolved", "Medium", 0)], "High", false),
        (&[("Resolved", "Medium", 2)], "Medium", true),
    ];
    for (index, (closed, severity, is_filed)) in closed.into_iter().enumerate() {
        let fingerprint = format!("fp-{index}");
        for (status, was, days_ago) in closed {
            sqlx::query(
                r#"INSERT INTO "AIInsight" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "insightType",
                       "status", "severity", "fingerprint", "title", "detailMarkdown",
                       "occurrenceCount", "firstSeenAt", "lastSeenAt", "humanVerdictAt"
                   ) VALUES ($1, $2, $2, 1, $3, 'ErrorLogSpike', $4, $5, $6, 'Error logs', 'Many',
                             1, $2, $2, $2)"#,
            )
            .bind(Uuid::new_v4())
            .bind(now - Duration::days(*days_ago))
            .bind(project_id)
            .bind(*status)
            .bind(*was)
            .bind(&fingerprint)
            .execute(&pool)
            .await?;
        }
        let found = candidate(&fingerprint, "ErrorLogSpike", severity);
        let filed = upsert_candidates(&pool, project_id, &[found], now).await;
        assert_eq!(
            (filed.created.len() == 1, filed.suppressed == 1),
            (is_filed, !is_filed),
            "{closed:?}, then {severity}"
        );
    }
    Ok(())
}

/// Whoever says that a finding is true may resolve it days later: it is quiet from then on.
#[tokio::test]
async fn a_finding_confirmed_days_before_it_was_resolved_stays_quiet_for_a_day(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool).await?;
    let store = PgAiPipelinesStore::new(pool.clone());
    let found = [candidate("fp", "ErrorLogSpike", "Medium")];
    let resolved_at = Utc::now();
    let confirmed_at = resolved_at - Duration::days(3);

    let filed = upsert_candidates(&pool, project_id, &found, confirmed_at).await;
    let insight = filed.created.first().ok_or("not filed")?.to_string();
    let confirm = AiInsightAction::Verdict {
        verdict: "Confirmed".to_string(),
        user_id: None,
    };
    store.apply_insight_action(&insight, confirm).await?;
    sqlx::query(r#"UPDATE "AIInsight" SET "humanVerdictAt" = $1"#)
        .bind(confirmed_at)
        .execute(&pool)
        .await?;
    let still_open = upsert_candidates(&pool, project_id, &found, resolved_at).await;
    assert_eq!(still_open.refreshed, 1);
    let resolve = AiInsightAction::Resolve { user_id: None };
    store.apply_insight_action(&insight, resolve).await?;

    for (hours_later, is_filed) in [(0, false), (23, false), (25, true)] {
        let now = resolved_at + Duration::hours(hours_later);
        let again = upsert_candidates(&pool, project_id, &found, now).await;
        assert_eq!(
            (again.created.len() == 1, again.suppressed == 1),
            (is_filed, !is_filed),
            "{hours_later} hours after it was resolved"
        );
    }
    Ok(())
}

/// Dismissing always writes its own verdict time, so the 30 days count from that verdict.
#[tokio::test]
async fn a_dismissed_finding_counts_its_30_days_from_its_verdict(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = project(&pool).await?;
    let found = [candidate("fp", "ErrorLogSpike", "Medium")];
    let now = Utc::now();

    let filed = upsert_candidates(&pool, project_id, &found, now).await;
    let insight_id = *filed.created.first().ok_or("not filed")?;
    for (days_ago, is_filed) in [(0, false), (29, false), (31, true)] {
        sqlx::query(
            r#"UPDATE "AIInsight"
                  SET "status" = 'Dismissed', "humanVerdict" = 'Dismissed',
                      "humanVerdictAt" = $2
                WHERE "_id" = $1"#,
        )
        .bind(insight_id)
        .bind(now - Duration::days(days_ago))
        .execute(&pool)
        .await?;
        let again = upsert_candidates(&pool, project_id, &found, now).await;
        assert_eq!(
            (again.created.len() == 1, again.suppressed == 1),
            (is_filed, !is_filed),
            "{days_ago} days after dismissal"
        );
    }
    Ok(())
}
