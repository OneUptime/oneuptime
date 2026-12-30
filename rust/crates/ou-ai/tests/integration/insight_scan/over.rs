//! What is over ends by itself, and is back when it returns (#14364): an insight whose problem was
//! not found for a week and a day, and at once the insight about an exception that somebody closed.

use std::collections::BTreeSet;

use ou_ai::insight_scan::scanner::look_of_lane;
use ou_ai::insight_scan::{InsightScanSummary, PORTED_INSIGHT_TYPES};
use ou_ai::telemetry_ai::lanes::TelemetryAiLane;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};

use super::turns::LooksAreDue;
use super::*;

/// The minutes of a day.
const DAY: i32 = 24 * 60;

const NEW: &str = "New exception: TypeError: card declined in checkout";
const BACK: &str = "Exception is back: TypeError: card declined in checkout";

/// An insight: its title, status and severity, and why it ended.
type Stands = (String, String, String, Option<String>);

fn stands(title: &str, status: &str, severity: &str, because: Option<&str>) -> Stands {
    (
        title.to_string(),
        status.to_string(),
        severity.to_string(),
        because.map(str::to_string),
    )
}

/// A shop whose checkout raises an exception.
struct Shop {
    pool: PgPool,
    project_id: Uuid,
    exception: Uuid,
    scanner: InsightScanner,
}

impl Shop {
    /// The first scan found it just now.
    async fn open(pool: &PgPool) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let project_id = seed_project(pool, true, false).await?;
        let exception = ExceptionSeed {
            project_id,
            entity_id: seed_service(pool, project_id, "checkout").await?,
            message: "card declined",
            fingerprint: "card declined",
            count: 60,
            first_seen_at: Utc::now(),
            error_class: "unknown",
            merged_into: None,
        };
        let shop = Self {
            pool: pool.clone(),
            project_id,
            exception: seed_exception(pool, exception).await?,
            scanner: InsightScanner::new(pool.clone(), None, products(pool, ""), None),
        };
        assert_eq!(shop.scan_after(0, true).await?.created, 1);
        Ok(shop)
    }

    /// Minutes go by, and the exception is raised again before the next scan, or not.
    async fn scan_after(
        &self,
        minutes: i32,
        is_raised: bool,
    ) -> Result<InsightScanSummary, sqlx::Error> {
        sqlx::query(
            r#"UPDATE "TelemetryException"
                  SET "firstSeenAt" = "firstSeenAt" - make_interval(mins => $2),
                      "lastSeenAt" = CASE WHEN $3 THEN NOW()
                                          ELSE "lastSeenAt" - make_interval(mins => $2) END
                WHERE "_id" = $1"#,
        )
        .bind(self.exception)
        .bind(minutes)
        .bind(is_raised)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "AIInsight"
                  SET "humanVerdictAt" = "humanVerdictAt" - make_interval(mins => $2)
                WHERE "projectId" = $1"#,
        )
        .bind(self.project_id)
        .bind(minutes)
        .execute(&self.pool)
        .await?;
        time_passes(&self.pool, self.project_id, minutes).await?;
        Ok(self.scanner.scan_all_projects(&never_out_of_time).await)
    }

    async fn write_exception(&self, change: &str) -> Result<(), sqlx::Error> {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "TelemetryException" SET {change} WHERE "_id" = $1"#
        )))
        .bind(self.exception)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// How the insights stand, the oldest first.
    async fn stand(&self) -> Result<Vec<Stands>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "title", "status", "severity", "evidence" ->> 'closedBecause'
                 FROM "AIInsight" WHERE "projectId" = $1 ORDER BY "createdAt""#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await
    }
}

#[tokio::test]
async fn an_exception_is_found_as_long_as_it_goes_on_and_again_when_it_is_back() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(&pool).await?;
    for day in 1..=10 {
        let scan = shop.scan_after(DAY, true).await?;
        let did = (scan.created, scan.refreshed, scan.ended);
        assert_eq!(did, (0, 1, 0), "day {day}");
    }
    assert_eq!(
        shop.stand().await?,
        [stands(NEW, "ActionRequired", "High", None)]
    );

    // It stopped a week ago, and then a week and a day ago.
    assert_eq!(shop.scan_after(7 * DAY, false).await?.ended, 0);
    assert_eq!(shop.scan_after(DAY, false).await?.ended, 1);
    let ended = stands(NEW, "Resolved", "High", Some("NotFound"));
    assert_eq!(shop.stand().await?, std::slice::from_ref(&ended));

    // What is back is noted until it lasts, as every problem.
    assert_eq!(shop.scan_after(DAY, true).await?.created, 1);
    let back = stands(BACK, "Detected", "Medium", None);
    assert_eq!(shop.stand().await?, [ended.clone(), back]);
    let scan = shop.scan_after(75, true).await?;
    assert_eq!((scan.refreshed, scan.now_asking), (1, 1));
    let back = stands(BACK, "ActionRequired", "Medium", None);
    assert_eq!(shop.stand().await?, [ended, back]);
    // It began again as it was found, not when the exception was first raised.
    let began: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "evidence" -> 'exception' ->> 'firstSeenAt' FROM "AIInsight"
            WHERE "projectId" = $1 ORDER BY "createdAt""#,
    )
    .bind(shop.project_id)
    .fetch_all(&pool)
    .await?;
    let [Some(_), None] = &began[..] else {
        return Err(format!("{began:?}").into());
    };
    Ok(())
}

#[tokio::test]
async fn an_insight_ends_with_its_exception_and_is_back_when_that_is_raised_again() -> TestResult {
    for closed in ["isResolved", "isArchived"] {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let shop = Shop::open(&pool).await?;
        shop.scan_after(75, true).await?;
        shop.write_exception(&format!(r#""{closed}" = TRUE"#))
            .await?;
        assert_eq!(shop.scan_after(15, false).await?.ended, 1, "{closed}");
        let ended = stands(NEW, "Resolved", "High", Some("ExceptionClosed"));
        assert_eq!(shop.stand().await?, std::slice::from_ref(&ended));

        // It is quiet for a day, as after a person closed the insight.
        shop.write_exception(&format!(r#""{closed}" = FALSE"#))
            .await?;
        let scan = shop.scan_after(DAY - 60, true).await?;
        assert_eq!((scan.created, scan.suppressed), (0, 1), "{closed}");
        // The exception is two days old by now, and new no more.
        assert_eq!(shop.scan_after(DAY, true).await?.created, 1, "{closed}");
        let back = stands(BACK, "Detected", "Medium", None);
        assert_eq!(shop.stand().await?, [ended, back]);
    }
    Ok(())
}

/// A person closed the insight about an exception that goes on.
#[tokio::test]
async fn what_a_person_resolved_and_goes_on_is_back_after_a_day() -> TestResult {
    for (status, verdict, days_before, minutes, is_back) in [
        ("Resolved", "Confirmed", 0, DAY - 60, false),
        ("Resolved", "Confirmed", 0, DAY + 60, true),
        // Confirmed long before it was resolved.
        ("Resolved", "Confirmed", 10, DAY + 60, true),
        // No scan came for nine days: whether it was gone in between nobody knows.
        ("Resolved", "Confirmed", 0, 9 * DAY, false),
        ("Dismissed", "Dismissed", 0, 2 * DAY, false),
        ("Dismissed", "Dismissed", 0, 31 * DAY, false),
    ] {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let shop = Shop::open(&pool).await?;
        shop.scan_after(3 * DAY, true).await?;
        sqlx::query(
            r#"UPDATE "AIInsight"
                  SET "status" = $2, "humanVerdict" = $3,
                      "humanVerdictAt" = NOW() - make_interval(days => $4)
                WHERE "projectId" = $1"#,
        )
        .bind(shop.project_id)
        .bind(status)
        .bind(verdict)
        .bind(days_before)
        .execute(&pool)
        .await?;
        let mut expected = vec![stands(NEW, status, "High", None)];
        if is_back {
            expected.push(stands(BACK, "Detected", "Medium", None));
        }
        shop.scan_after(minutes, true).await?;
        assert_eq!(
            shop.stand().await?,
            expected,
            "{status}, answered {days_before} days before, {minutes} minutes"
        );
    }
    Ok(())
}

/// Requests that fail with an exception wait behind the insight about it, and end with that.
#[tokio::test]
async fn what_waits_behind_an_insight_ends_in_the_same_scan() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let shop = Shop::open(&pool).await?;
    let behind = Uuid::new_v4();
    let error = json!({ "exceptionType": "TypeError", "exceptionMessage": "card declined" });
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
               "severity", "fingerprint", "title", "detailMarkdown", "telemetryServiceId",
               "firstSeenAt", "lastSeenAt", "evidence")
           SELECT $2, 1, "projectId", 'TraceFailingOperation', 'Detected', 'High', 'fails',
                  'POST /orders fails', 'x', "telemetryServiceId", "firstSeenAt", "lastSeenAt", $3
             FROM "AIInsight" WHERE "projectId" = $1"#,
    )
    .bind(shop.project_id)
    .bind(behind)
    .bind(json!({ "trace": { "error": error } }))
    .execute(&pool)
    .await?;
    let is_closed = async || {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT "status" = 'Resolved' AND "evidence" ? 'relatedTo'
                      AND NOT "evidence" ? 'closedBecause'
                 FROM "AIInsight" WHERE "_id" = $1"#,
        )
        .bind(behind)
        .fetch_one(&pool)
        .await
    };
    shop.scan_after(7 * DAY, false).await?;
    assert!(!is_closed().await?);
    assert_eq!(shop.scan_after(DAY, false).await?.ended, 1);
    assert!(is_closed().await?);
    Ok(())
}

/// A project with all of OneUptime AI on, and what each of its looks reads. It has an open insight
/// of every kind, found last three weeks ago.
async fn with_every_kind(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let project_id = seed_project(pool, true, true).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableProfileInsights" = TRUE, "enableTraceInsights" = TRUE,
                  "enableLogInsights" = TRUE, "enableMetricInsights" = TRUE
            WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(pool)
    .await?;
    seed_rum_application(pool, project_id, "Storefront", false).await?;
    let goes_on = ExceptionSeed {
        project_id,
        entity_id: seed_service(pool, project_id, "checkout").await?,
        message: "card declined",
        fingerprint: "card declined",
        count: 500,
        first_seen_at: Utc::now() - Duration::days(30),
        error_class: "unknown",
        merged_into: None,
    };
    seed_exception(pool, goes_on).await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
               "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt")
           SELECT gen_random_uuid(), 1, $1, kind, 'ActionRequired', 'Medium', kind, kind, 'x',
                  NOW() - INTERVAL '21 days', NOW() - INTERVAL '21 days'
             FROM UNNEST($2::text[]) AS kind"#,
    )
    .bind(project_id)
    .bind(&PORTED_INSIGHT_TYPES[..])
    .execute(pool)
    .await?;
    Ok(project_id)
}

#[tokio::test]
async fn an_insight_ends_in_a_scan_that_looked_for_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = with_every_kind(&pool).await?;
    let nowhere = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    // The kinds still open after a scan.
    let open_after = async |telemetry: Option<&ClickHouseClient>, are_due: bool| {
        InsightScanner::new(pool.clone(), telemetry.cloned(), products(&pool, ""), None)
            .with_telemetry_reads(Arc::new(Profiler::default()))
            .with_look_claims(Arc::new(LooksAreDue(are_due)))
            .scan_all_projects(&never_out_of_time)
            .await;
        sqlx::query_scalar::<_, String>(
            r#"SELECT "insightType" FROM "AIInsight"
                WHERE "projectId" = $1 AND "status" = 'ActionRequired'"#,
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await
        .map(BTreeSet::from_iter)
    };
    let mut open: BTreeSet<String> = PORTED_INSIGHT_TYPES.map(str::to_string).into();

    // Without its telemetry the server can tell only of what it keeps in its own database.
    for kind in ["NewException", "ExceptionMissingStackTrace"] {
        open.remove(kind);
    }
    assert_eq!(open_after(Some(&nowhere), true).await?, open);
    assert_eq!(open_after(None, true).await?, open);

    // No hourly and no daily look is due.
    open.retain(|kind| {
        TelemetryAiLane::of_insight_type(kind)
            .is_some_and(|lane| !look_of_lane(lane).is_on_every_scan())
            || kind.ends_with("Drift")
    });
    assert_eq!(open_after(Some(&clickhouse), false).await?, open);

    assert_eq!(open_after(Some(&clickhouse), true).await?, BTreeSet::new());
    Ok(())
}
