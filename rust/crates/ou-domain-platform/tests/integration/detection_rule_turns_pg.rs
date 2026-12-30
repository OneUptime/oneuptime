//! Whose scheduled detection rules run, and when (#17338), on the test PostgreSQL. A server of the
//! tests' own answers for ClickHouse: that no event matches a rule, as fast or as slowly as a
//! test needs it.

use crate::common::TestResult;
use crate::detection_rules_pg_ch::hooked_service;
use axum::body::Bytes;
use axum::http::Uri;
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::testing::ensure_project;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::time::sleep;
use uuid::Uuid;

const RULE: &str = "title: Failed sign-in\nlevel: high\ndetection:\n  selection:\n    statusName: Failure\n  condition: selection\n";

/// What a job works with. A query is answered once what `wait` makes of its address and body, one
/// of which names the project, is over: that nothing is there.
pub(crate) async fn deps_with<Wait>(
    pool: &PgPool,
    wait: impl Fn(String) -> Wait + Clone + Send + Sync + 'static,
) -> TestResult<ExecutorDeps>
where
    Wait: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let no_event = Router::new().fallback(move |address: Uri, body: Bytes| {
        let answered = wait(format!("{address} {}", String::from_utf8_lossy(&body)));
        async move {
            answered.await;
            ""
        }
    });
    tokio::spawn(async move { axum::serve(listener, no_event).await });
    let cache = Arc::new(LocalCacheBackend::new(64));
    Ok(
        ExecutorDeps::new(pool.clone(), hooked_service(pool)?, cache)
            .with_clickhouse(ClickHouseClient::new(ClickHouseConfig::new(url))?),
    )
}

/// `count` rules for the project, each due every five minutes, which never ran. The first was
/// made at `since`, and each other a minute after the one before.
async fn add_rules(pool: &PgPool, project: Uuid, since: DateTime<Utc>, count: i32) -> TestResult {
    ensure_project(pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml",
               "isEnabled", "isRealTime", "evaluationIntervalInMinutes", "matchCountThreshold",
               "createdByActorType", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, 'Failed sign-in ' || number, $2,
                  true, false, 5, 1, 'System', $3 + number * interval '1 minute', NOW()
           FROM generate_series(0, $4 - 1) AS number"#,
    )
    .bind(project)
    .bind(RULE)
    .bind(since)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

/// The rules in the order they were made: whether each has run.
async fn have_run(pool: &PgPool, project: Option<Uuid>) -> TestResult<Vec<bool>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "lastEvaluatedAt" IS NOT NULL FROM "DetectionRule"
           WHERE "projectId" = COALESCE($1, "projectId") ORDER BY "createdAt""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

/// ClickHouse needs a whole round for an answer, so that a round runs one rule for each of the
/// 16 projects at work: the 16 that have waited longest. So 48 rules of 24 projects have all
/// run after three rounds.
#[tokio::test]
async fn the_rules_that_have_waited_longest_run_first_and_none_waits_for_ever() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let round = StdDuration::from_secs(1);
    let deps = deps_with(&pool, move |_| sleep(round)).await?;
    let now = Utc::now();
    let long_ago = now - Duration::days(1);
    for (place, project) in (0_i64..).zip(std::iter::repeat_with(Uuid::new_v4).take(24)) {
        for since in [place, 24 + place] {
            add_rules(&pool, project, long_ago + Duration::minutes(since), 1).await?;
        }
    }
    for ran in [16, 32, 48] {
        let summary = evaluate_due_detection_rules(&deps, now, round).await?;
        assert_eq!(summary.rules_evaluated, 16, "{summary:?}");
        let first: Vec<bool> = (0..48).map(|rule| rule < ran).collect();
        assert_eq!(have_run(&pool, None).await?, first, "{ran} rules ran");
    }
    Ok(())
}

/// One project's 2,000 rules have waited longest, and are far more than a round has time for.
/// The one rule of each of 20 other projects runs in the first round.
#[tokio::test]
async fn a_project_with_thousands_of_rules_holds_up_no_other() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let big = Uuid::from_u128(1);
    let deps = deps_with(&pool, move |query| async move {
        if query.contains(&big.to_string()) {
            sleep(StdDuration::from_millis(20)).await;
        }
    })
    .await?;
    let now = Utc::now();
    add_rules(&pool, big, now - Duration::days(9), 2000).await?;
    let others: Vec<Uuid> = std::iter::repeat_with(Uuid::new_v4).take(20).collect();
    for project in &others {
        add_rules(&pool, *project, now - Duration::hours(1), 1).await?;
    }

    let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(4)).await?;
    for project in others {
        assert_eq!(have_run(&pool, Some(project)).await?, [true], "{summary:?}");
    }
    let of_the_big: Vec<bool> = have_run(&pool, Some(big)).await?;
    assert!(of_the_big.contains(&true) && of_the_big.contains(&false));
    Ok(())
}

/// ClickHouse does not answer for one project until the rules of the others have run.
#[tokio::test]
async fn a_slow_rule_holds_up_only_its_own_project() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slow = Uuid::from_u128(1);
    let (others_ran, answers) = watch::channel(false);
    let deps = deps_with(&pool, move |query| {
        let mut answers = answers.clone();
        async move {
            if query.contains(&slow.to_string()) {
                let _ = answers.wait_for(|others_ran| *others_ran).await;
            }
        }
    })
    .await?;
    let now = Utc::now();
    add_rules(&pool, slow, now - Duration::days(1), 1).await?;
    let others = [Uuid::new_v4(), Uuid::new_v4()];
    for project in others {
        add_rules(&pool, project, now - Duration::hours(1), 3).await?;
    }

    let round = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(60));
    let meanwhile = async {
        let mut ran = Vec::new();
        for _ in 0..500 {
            ran = have_run(&pool, None).await?;
            if ran.iter().filter(|ran| **ran).count() == 6 {
                break;
            }
            sleep(StdDuration::from_millis(20)).await;
        }
        others_ran.send(true)?;
        TestResult::Ok(ran)
    };
    let (summary, meanwhile) = tokio::join!(round, meanwhile);
    // The slow project's rule was made first.
    assert_eq!(meanwhile?, [false, true, true, true, true, true, true]);
    assert_eq!(summary?.rules_evaluated, 7);
    Ok(())
}

/// A round with the time for it runs every rule that is due, however many there are.
#[tokio::test]
async fn no_number_of_rules_ends_a_round() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps_with(&pool, |_| async {}).await?;
    let now = Utc::now();
    for project in std::iter::repeat_with(Uuid::new_v4).take(40) {
        add_rules(&pool, project, now - Duration::hours(1), 15).await?;
    }
    let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(300)).await?;
    assert_eq!(summary.rules_checked, 600, "{summary:?}");
    assert_eq!(summary.rules_evaluated, 600, "{summary:?}");
    assert_eq!(have_run(&pool, None).await?, [true; 600]);
    Ok(())
}
