//! What asks for attention is a problem that hurts somebody and lasts; the rest is noted (#14366).

use super::*;

/// The project's insights that ask for attention: their titles, in order.
pub(super) async fn asking(pool: &PgPool, project_id: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "title" FROM "AIInsight"
            WHERE "projectId" = $1 AND "status" = 'ActionRequired' ORDER BY "title" COLLATE "C""#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

/// Of three new exceptions one was raised for a moment as its service started, one goes on, and
/// one is of a job that fails every night.
#[tokio::test]
async fn what_goes_on_asks_after_five_scans_a_nightly_failure_the_second_night_and_a_burst_never(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let service_id = seed_service(&pool, project_id, "checkout").await?;
    let (burst, lasting, nightly) = ("connection refused", "card declined", "disk is full");
    for message in [burst, lasting, nightly] {
        seed_exception(
            &pool,
            ExceptionSeed {
                project_id,
                entity_id: service_id,
                message,
                fingerprint: message,
                count: 60,
                first_seen_at: Utc::now(),
                error_class: "unknown",
                merged_into: None,
            },
        )
        .await?;
    }
    let scanner = InsightScanner::new(pool.clone(), None, products(&pool, ""), None);
    // Minutes go by, and what goes on is raised again before the next scan.
    let scan_after = async |minutes: i32, goes_on: Vec<&'static str>| {
        sqlx::query(
            r#"UPDATE "TelemetryException"
                  SET "firstSeenAt" = "firstSeenAt" - make_interval(mins => $1),
                      "lastSeenAt" = CASE WHEN "message" = ANY($2) THEN NOW()
                                          ELSE "lastSeenAt" - make_interval(mins => $1) END"#,
        )
        .bind(minutes)
        .bind(&goes_on[..])
        .execute(&pool)
        .await?;
        time_passes(&pool, project_id, minutes).await?;
        let summary = scanner.scan_all_projects(&never_out_of_time).await;
        Ok::<_, sqlx::Error>((summary.created, summary.now_asking))
    };

    assert_eq!(scan_after(0, vec![]).await?, (3, 0));
    for _ in 0..4 {
        assert_eq!(scan_after(15, vec![lasting]).await?, (0, 0));
    }
    assert_eq!(scan_after(15, vec![lasting]).await?, (0, 1));
    let of = |message: &str| format!("New exception: TypeError: {message} in checkout");
    assert_eq!(asking(&pool, project_id).await?, [of(lasting)]);

    // A day after it was first raised.
    assert_eq!(
        scan_after(24 * 60 - 75, vec![lasting, nightly]).await?,
        (0, 1)
    );
    assert_eq!(asking(&pool, project_id).await?, [of(lasting), of(nightly)]);
    let noted: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "title", "severity" FROM "AIInsight"
            WHERE "projectId" = $1 AND "status" = 'Detected'"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(noted, [(of(burst), "High".to_string())]);
    Ok(())
}

const NOTE_SUGGESTIONS: &str =
    include_str!("../../../../ou-db-pg/migrations/1809358690000-NoteSuggestionsOfAiInsights.sql");

/// An open insight as a release before this one left it, and what it becomes.
struct Before {
    kind: &'static str,
    severity: &'static str,
    status: &'static str,
    verdict: Option<&'static str>,
    has_fix: bool,
    /// Why a function was filed for (`ProfileHotspot`).
    reason: Option<&'static str>,
    becomes: (&'static str, &'static str),
}

const NOBODY_ANSWERED: Before = Before {
    kind: "LogNoisyPattern",
    severity: "Medium",
    status: "ActionRequired",
    verdict: None,
    has_fix: false,
    reason: None,
    becomes: ("Detected", "Low"),
};

#[tokio::test]
async fn open_suggestions_of_before_are_noted_unless_somebody_answered_them() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool, true, false).await?;
    let asks = |severity| ("ActionRequired", severity);
    let before = [
        NOBODY_ANSWERED,
        Before {
            kind: "ExceptionMissingStackTrace",
            ..NOBODY_ANSWERED
        },
        Before {
            kind: "MetricHighCardinality",
            severity: "High",
            ..NOBODY_ANSWERED
        },
        Before {
            kind: "MetricHistogramBuckets",
            ..NOBODY_ANSWERED
        },
        Before {
            kind: "MetricDrift",
            severity: "Low",
            ..NOBODY_ANSWERED
        },
        Before {
            kind: "ProfileHotspot",
            severity: "High",
            reason: Some("Hot"),
            ..NOBODY_ANSWERED
        },
        // It grew, and an exception hurts somebody: both ask as before.
        Before {
            kind: "ProfileHotspot",
            severity: "High",
            reason: Some("Grew"),
            becomes: asks("High"),
            ..NOBODY_ANSWERED
        },
        Before {
            kind: "NewException",
            becomes: asks("Medium"),
            ..NOBODY_ANSWERED
        },
        // Somebody answered, or a fix is on its way.
        Before {
            verdict: Some("Confirmed"),
            becomes: asks("Medium"),
            ..NOBODY_ANSWERED
        },
        Before {
            has_fix: true,
            becomes: asks("Medium"),
            ..NOBODY_ANSWERED
        },
        Before {
            status: "FixOpened",
            has_fix: true,
            becomes: ("FixOpened", "Medium"),
            ..NOBODY_ANSWERED
        },
        Before {
            status: "Dismissed",
            verdict: Some("Dismissed"),
            becomes: ("Dismissed", "Medium"),
            ..NOBODY_ANSWERED
        },
        Before {
            status: "Resolved",
            verdict: Some("Confirmed"),
            becomes: ("Resolved", "Medium"),
            ..NOBODY_ANSWERED
        },
    ];
    let mut ids = Vec::new();
    for insight in &before {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AIInsight" ("version", "projectId", "insightType", "status", "severity",
                   "fingerprint", "title", "detailMarkdown", "evidence", "humanVerdict",
                   "fixAiRunId", "firstSeenAt", "lastSeenAt")
               VALUES (1, $1, $2, $3, $4, gen_random_uuid()::text, 'x', 'x', $5, $6,
                       CASE WHEN $7 THEN gen_random_uuid() END, NOW(), NOW()) RETURNING "_id""#,
        )
        .bind(project_id)
        .bind(insight.kind)
        .bind(insight.status)
        .bind(insight.severity)
        .bind(
            insight
                .reason
                .map(|reason| json!({ "profile": { "reason": reason } })),
        )
        .bind(insight.verdict)
        .bind(insight.has_fix)
        .fetch_one(&pool)
        .await?;
        ids.push(id);
    }

    // As every migration, it may run again.
    for _ in 0..2 {
        sqlx::raw_sql(NOTE_SUGGESTIONS).execute(&pool).await?;
        for (id, insight) in ids.iter().zip(&before) {
            let now: (String, String) =
                sqlx::query_as(r#"SELECT "status", "severity" FROM "AIInsight" WHERE "_id" = $1"#)
                    .bind(id)
                    .fetch_one(&pool)
                    .await?;
            let (status, severity) = insight.becomes;
            assert_eq!(
                now,
                (status.to_string(), severity.to_string()),
                "{} {} {} {:?} {:?}",
                insight.kind,
                insight.status,
                insight.severity,
                insight.verdict,
                insight.reason
            );
        }
    }
    Ok(())
}
