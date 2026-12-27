//! Which open insights end by themselves, and which stay.

use std::collections::HashMap;

use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_workers::receiving_coverage::ReceivingCoverage;
use sqlx::PgPool;
use uuid::Uuid;

use super::end_what_is_over;
use crate::insight_scan::turns::{PastGate, StillFound, Turns};
use crate::insight_scan::PORTED_INSIGHT_TYPES;
use crate::telemetry_ai::lanes::TelemetryAiLane;

type Failure = Box<dyn std::error::Error>;

/// How an insight stands: its status, and why it ended.
type Stands = (String, Option<String>);

fn stays(status: &str) -> Stands {
    (status.to_string(), None)
}

fn ended(because: &str) -> Stands {
    ("Resolved".to_string(), Some(because.to_string()))
}

/// This many minutes short of a week and a day ago, or longer ago for less than none.
fn short_of_eight_days(minutes: i64) -> DateTime<Utc> {
    (Utc::now() - Duration::days(8) + Duration::minutes(minutes)).trunc_subsecs(3)
}

fn days_ago(days: i64) -> DateTime<Utc> {
    (Utc::now() - Duration::days(days)).trunc_subsecs(3)
}

/// An insight of a project, found last at `found_at`.
struct Filed<'a> {
    insight_type: &'a str,
    status: &'a str,
    found_at: DateTime<Utc>,
    verdict: Option<&'a str>,
    answered_at: Option<DateTime<Utc>>,
    /// The exception it is about.
    exception: Option<Uuid>,
    /// The insight it waits behind.
    behind: Option<Uuid>,
    service: Option<Uuid>,
}

/// Asks for attention, and was found last three weeks ago.
fn old(insight_type: &str) -> Filed<'_> {
    Filed {
        insight_type,
        status: "ActionRequired",
        found_at: days_ago(21),
        verdict: None,
        answered_at: None,
        exception: None,
        behind: None,
        service: None,
    }
}

struct Project {
    pool: PgPool,
    id: Uuid,
    looked_for: Vec<&'static str>,
    still_found: StillFound,
}

impl Project {
    /// In which every kind of insight was looked for.
    async fn open(pool: &PgPool) -> Result<Self, Failure> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'S', $2)"#,
        )
        .bind(id)
        .bind(id.to_string())
        .execute(pool)
        .await?;
        Ok(Self {
            pool: pool.clone(),
            id,
            looked_for: PORTED_INSIGHT_TYPES.to_vec(),
            still_found: StillFound::default(),
        })
    }

    async fn file(&self, filed: Filed<'_>) -> Result<Uuid, Failure> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt",
                   "lastSeenAt", "humanVerdict", "humanVerdictAt", "telemetryExceptionId",
                   "telemetryServiceId", "evidence")
               VALUES ($1, 1, $2, $3, $4, 'Medium', $1::text, 'x', 'x', $5, $5, $6, $7, $8, $9,
                       CASE WHEN $10::uuid IS NOT NULL
                            THEN jsonb_build_object('relatedTo', $10) END)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(filed.insight_type)
        .bind(filed.status)
        .bind(filed.found_at)
        .bind(filed.verdict)
        .bind(filed.answered_at)
        .bind(filed.exception)
        .bind(filed.service)
        .bind(filed.behind)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn exception(&self, raised_at: DateTime<Utc>) -> Result<Uuid, Failure> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
                   "message", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt")
               VALUES ($1, 1, $2, $1, 'x', $1::text, 9, $3, $3)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(raised_at)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn write(&self, sql: &str, id: Uuid) -> Result<(), Failure> {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The end of a scan: how many insights ended.
    async fn end(&self) -> Result<u64, sqlx::Error> {
        let receiving = ReceivingCoverage::new(self.pool.clone()).without_cache();
        end_what_is_over(
            &self.pool,
            &receiving,
            self.id,
            &self.looked_for,
            &self.still_found,
        )
        .await
    }

    async fn stands(&self, insights: &[Uuid]) -> Result<Vec<Stands>, Failure> {
        let mut found = Vec::new();
        for insight in insights {
            found.push(
                sqlx::query_as(
                    r#"SELECT "status", "evidence" ->> 'closedBecause' FROM "AIInsight"
                        WHERE "_id" = $1"#,
                )
                .bind(insight)
                .fetch_one(&self.pool)
                .await?,
            );
        }
        Ok(found)
    }

    /// When an insight was found last, as it says, and what a person said about it.
    async fn says(&self, insight: Uuid) -> Result<(DateTime<Utc>, Option<String>), Failure> {
        Ok(sqlx::query_as(
            r#"SELECT "lastSeenAt", "humanVerdict" FROM "AIInsight" WHERE "_id" = $1"#,
        )
        .bind(insight)
        .fetch_one(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn every_kind_ends_once_it_was_not_found_for_a_week_and_a_day() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::open(&pool).await?;
    let mut filed = Vec::new();
    for insight_type in PORTED_INSIGHT_TYPES {
        for status in ["Detected", "ActionRequired"] {
            for minutes in [5, -5] {
                let found_at = short_of_eight_days(minutes);
                let insight = Filed {
                    status,
                    found_at,
                    ..old(insight_type)
                };
                filed.push((status, minutes, found_at, project.file(insight).await?));
            }
        }
    }

    assert_eq!(project.end().await?, filed.len() as u64 / 2);
    for (status, minutes, found_at, insight) in filed {
        let expected = if minutes > 0 {
            stays(status)
        } else {
            ended("NotFound")
        };
        assert_eq!(project.stands(&[insight]).await?, [expected], "{minutes}");
        // Nobody judged it, and it says since when it was not found.
        assert_eq!(project.says(insight).await?, (found_at, None));
    }
    assert_eq!(project.end().await?, 0);
    Ok(())
}

#[tokio::test]
async fn what_nobody_looked_for_does_not_end() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut project = Project::open(&pool).await?;
    let mut filed = Vec::new();
    for insight_type in PORTED_INSIGHT_TYPES {
        filed.push(project.file(old(insight_type)).await?);
    }
    let (looked_for, left) = PORTED_INSIGHT_TYPES.split_at(PORTED_INSIGHT_TYPES.len() / 2);
    project.looked_for = looked_for.to_vec();

    assert_eq!(project.end().await?, looked_for.len() as u64);
    let mut expected = vec![ended("NotFound"); looked_for.len()];
    expected.extend(vec![stays("ActionRequired"); left.len()]);
    assert_eq!(project.stands(&filed).await?, expected);
    Ok(())
}

/// The looks came to one of two services every hour, and left the other one waiting.
#[tokio::test]
async fn an_insight_whose_service_waits_for_its_turn_does_not_end() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut project = Project::open(&pool).await?;
    let (comes, waits) = (Uuid::new_v4(), Uuid::new_v4());
    let mut filed = Vec::new();
    for service in [comes, waits] {
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $1::text, $1::text)"#,
        )
        .bind(service)
        .bind(project.id)
        .execute(&pool)
        .await?;
        let insight = Filed {
            service: Some(service),
            found_at: days_ago(9),
            ..old("LogErrorPattern")
        };
        filed.push(project.file(insight).await?);
    }
    let gates = [PastGate {
        services: vec![comes.to_string(), waits.to_string()],
        reads: 1,
    }];
    let mut turns = Turns::new(TelemetryAiLane::Log);
    let mut read = HashMap::from([(comes.to_string(), true), (waits.to_string(), true)]);
    for hours_ago in (0..=10 * 24).rev() {
        let at = Utc::now() - Duration::hours(hours_ago);
        turns.note(at, &gates, &read, false);
        read.remove(&waits.to_string());
    }
    let cache = LocalCacheBackend::new(10);
    turns.keep(&cache, project.id).await;
    project.still_found = StillFound::load(&cache, project.id).await;

    assert_eq!(project.end().await?, 1);
    assert_eq!(
        project.stands(&filed).await?,
        [ended("NotFound"), stays("ActionRequired")]
    );
    Ok(())
}

/// OneUptime was off from the eleventh day ago until an hour ago.
#[tokio::test]
async fn days_without_a_server_do_not_count() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::open(&pool).await?;
    let now = Utc::now();
    for (from, until) in [
        (now - Duration::days(60), now - Duration::days(11)),
        (now - Duration::hours(1), now),
    ] {
        sqlx::query(
            r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
               VALUES ($1, $2, 1)"#,
        )
        .bind(from)
        .bind(until)
        .execute(&pool)
        .await?;
    }
    let mut filed = Vec::new();
    // Not found for a day, for six days, and for eight days in which it could have been.
    for days in [12, 17, 19] {
        let insight = Filed {
            found_at: days_ago(days),
            ..old("TraceFailingOperation")
        };
        filed.push(project.file(insight).await?);
    }

    assert_eq!(project.end().await?, 1);
    let stays = stays("ActionRequired");
    assert_eq!(
        project.stands(&filed).await?,
        [stays.clone(), stays, ended("NotFound")]
    );

    // Without its record of when it received, nobody can tell.
    sqlx::query(r#"ALTER TABLE "InstanceReceivingPeriod" RENAME TO "Away""#)
        .execute(&pool)
        .await?;
    let another = project.file(old("TraceFailingOperation")).await?;
    assert!(project.end().await.is_err());
    assert_eq!(
        project.stands(&[another]).await?,
        [("ActionRequired".to_string(), None)]
    );
    Ok(())
}

#[tokio::test]
async fn what_a_person_confirmed_stays_and_what_they_brought_back_counts_from_then_on(
) -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::open(&pool).await?;
    let mut filed = Vec::new();
    for (status, verdict, answered_at, expected) in [
        (
            "ActionRequired",
            Some("Confirmed"),
            21,
            stays("ActionRequired"),
        ),
        ("Detected", Some("Confirmed"), 21, stays("Detected")),
        // A person's Reopen takes the verdict away.
        ("ActionRequired", None, 7, stays("ActionRequired")),
        ("ActionRequired", None, 9, ended("NotFound")),
        // Its fix is on its way, or it is closed.
        ("FixOpened", None, 21, stays("FixOpened")),
        ("Resolved", Some("Confirmed"), 21, stays("Resolved")),
        ("Dismissed", Some("Dismissed"), 21, stays("Dismissed")),
    ] {
        let insight = Filed {
            status,
            verdict,
            answered_at: Some(days_ago(answered_at)),
            ..old("TraceLatencyRegression")
        };
        filed.push((project.file(insight).await?, expected));
    }
    let deleted = project.file(old("TraceLatencyRegression")).await?;
    project
        .write(
            r#"UPDATE "AIInsight" SET "deletedAt" = NOW() WHERE "_id" = $1"#,
            deleted,
        )
        .await?;
    filed.push((deleted, stays("ActionRequired")));
    let other_project = Project::open(&pool).await?;
    let of_another = other_project.file(old("TraceLatencyRegression")).await?;
    filed.push((of_another, stays("ActionRequired")));

    assert_eq!(project.end().await?, 1);
    for (insight, expected) in filed {
        assert_eq!(project.stands(&[insight]).await?, [expected]);
    }
    Ok(())
}

#[tokio::test]
async fn what_others_wait_behind_stays_as_long_as_one_of_them_is_found() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::open(&pool).await?;
    let first = project.file(old("DeployRegression")).await?;
    let mut filed = vec![first];
    for found in [21, 1] {
        let insight = Filed {
            status: "Detected",
            found_at: days_ago(found),
            behind: Some(first),
            ..old("LogErrorPattern")
        };
        filed.push(project.file(insight).await?);
    }

    assert_eq!(project.end().await?, 0);
    let (in_front, waits) = (stays("ActionRequired"), stays("Detected"));
    assert_eq!(
        project.stands(&filed).await?,
        [in_front, waits.clone(), waits.clone()]
    );

    project
        .write(
            r#"UPDATE "AIInsight" SET "lastSeenAt" = NOW() - INTERVAL '9 days' WHERE "_id" = $1"#,
            filed[2],
        )
        .await?;
    // What waits ends with it, as the insights are put in their places.
    assert_eq!(project.end().await?, 1);
    assert_eq!(
        project.stands(&filed).await?,
        [ended("NotFound"), waits.clone(), waits]
    );
    Ok(())
}

#[tokio::test]
async fn a_new_exception_counts_from_when_it_was_raised_last() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Project::open(&pool).await?;
    let mut filed = Vec::new();
    for (insight_type, raised, expected) in [
        ("NewException", 7, None),
        ("NewException", 9, Some(9)),
        ("NewException", 30, Some(21)),
        // It goes on, but no more often than usual.
        ("ExceptionSpike", 0, Some(21)),
    ] {
        let raised_at = days_ago(raised);
        let insight = Filed {
            exception: Some(project.exception(raised_at).await?),
            ..old(insight_type)
        };
        filed.push((raised, raised_at, expected, project.file(insight).await?));
    }

    assert_eq!(project.end().await?, 3);
    for (raised, raised_at, expected, insight) in filed {
        let Some(since) = expected else {
            assert_eq!(project.stands(&[insight]).await?, [stays("ActionRequired")]);
            continue;
        };
        assert_eq!(project.stands(&[insight]).await?, [ended("NotFound")]);
        let (found_at, _) = project.says(insight).await?;
        if since == raised {
            assert_eq!(found_at, raised_at);
        } else {
            assert_eq!((Utc::now() - found_at).num_days(), since);
        }
    }
    Ok(())
}

#[tokio::test]
async fn what_is_about_an_exception_that_somebody_closed_ends_at_once() -> Result<(), Failure> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut project = Project::open(&pool).await?;
    // Whether or not it was looked for.
    project.looked_for = Vec::new();
    let first = project.file(old("DeployRegression")).await?;
    let mut filed = Vec::new();
    for insight_type in ["NewException", "ExceptionSpike"] {
        for closed in ["isResolved", "isArchived"] {
            let exception = project.exception(Utc::now()).await?;
            project
                .write(
                    &format!(
                        r#"UPDATE "TelemetryException" SET "{closed}" = TRUE WHERE "_id" = $1"#
                    ),
                    exception,
                )
                .await?;
            let about = |status, behind, answered_at| Filed {
                status,
                behind,
                answered_at,
                found_at: Utc::now(),
                exception: Some(exception),
                ..old(insight_type)
            };
            for (insight, expected) in [
                (
                    about("ActionRequired", None, None),
                    ended("ExceptionClosed"),
                ),
                (
                    about("Detected", Some(first), None),
                    ended("ExceptionClosed"),
                ),
                // A person said something about the insight itself.
                (
                    about("ActionRequired", None, Some(days_ago(30))),
                    stays("ActionRequired"),
                ),
                (about("FixOpened", None, None), stays("FixOpened")),
            ] {
                filed.push((project.file(insight).await?, expected));
            }
        }
    }
    let goes_on = Filed {
        exception: Some(project.exception(Utc::now()).await?),
        ..old("NewException")
    };
    filed.push((project.file(goes_on).await?, stays("ActionRequired")));

    assert_eq!(project.end().await?, 8);
    for (insight, expected) in filed {
        assert_eq!(project.stands(&[insight]).await?, [expected]);
    }
    Ok(())
}
