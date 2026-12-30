//! A detection that is on its open case already is counted up there, however many closed cases
//! the project keeps, and every playbook of the project is looked at when one is added (#17564):
//! what a rule's run hands the case ingest, on a test PostgreSQL, and what the cases, their
//! timelines and the playbooks hold afterwards. A playbook for one rule starts on what that rule
//! finds (#17808).

use crate::detection_rules_pg_ch::{hooked_service, seed_project};
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_platform::security_case_ingest::{
    record_detections, SecurityCaseIngestResult, SecurityDetectionSignal, SOURCE_DETECTION_RULE,
};
use ou_domain_platform::security_signals::security_case_grouping_key;
use ou_domain_platform::testing::follow_ups::run_follow_ups;
use ou_jobs::PgJobQueue;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The users whose failed sign-ins the rule finds in every run.
const USERS: usize = 100;

fn user(number: usize) -> String {
    format!("user-{number}@example.com")
}

/// What the rule `rule` finds about the user `number`, now.
fn signal(project: Uuid, rule: &str, number: usize) -> SecurityDetectionSignal {
    SecurityDetectionSignal {
        project_id: project,
        source: SOURCE_DETECTION_RULE.to_string(),
        fingerprint: format!("{rule}:{number}"),
        title: rule.to_string(),
        severity: "High".to_string(),
        event_count: 5,
        group_value: Some(user(number)),
        seen_at: Utc::now(),
        ..SecurityDetectionSignal::default()
    }
}

/// A case for each of the first `users` users, opened `at` by what "Failed sign-ins" found, which
/// it has seen 13 times.
async fn store_cases(
    pool: &PgPool,
    project: Uuid,
    users: usize,
    is_closed: bool,
    at: DateTime<Utc>,
) -> TestResult {
    let signals: Vec<SecurityDetectionSignal> = (0..users)
        .map(|number| signal(project, "Failed sign-ins", number))
        .collect();
    let fingerprints: Vec<&str> = signals.iter().map(|s| s.fingerprint.as_str()).collect();
    let grouping_keys: Vec<String> = signals
        .iter()
        .map(|s| security_case_grouping_key(s.group_value.as_deref(), &s.fingerprint))
        .collect();
    sqlx::query(
        r#"WITH found AS MATERIALIZED (
               SELECT gen_random_uuid() AS "case", f."fingerprint", f."groupingKey"
               FROM UNNEST($2::text[], $3::text[]) AS f("fingerprint", "groupingKey")
           ), opened AS (
               INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "source",
                   "groupingKey", "securityCaseStatusId", "securityCasePriorityId",
                   "detectionCount", "createdAt", "updatedAt")
               SELECT found."case", 1, $1, 'Failed sign-ins', 'Detection Rule', found."groupingKey",
                      (SELECT "_id" FROM "SecurityCaseStatus"
                       WHERE "projectId" = $1 AND "isClosedStatus" = $4),
                      (SELECT "_id" FROM "SecurityCasePriority"
                       WHERE "projectId" = $1 AND "isHighPriority"),
                      1, $5, $5
               FROM found
           )
           INSERT INTO "SecurityDetection" ("_id", "version", "projectId", "securityCaseId",
               "title", "source", "severity", "fingerprint", "fireCount", "eventCount",
               "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, found."case", 'Failed sign-ins', 'Detection Rule',
                  'High', found."fingerprint", 13, 65, $5, $5, $5, $5
           FROM found"#,
    )
    .bind(project)
    .bind(&fingerprints)
    .bind(&grouping_keys)
    .bind(is_closed)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// A playbook of the project that starts when what `source` found is added to a case.
async fn store_playbook(pool: &PgPool, project: Uuid, name: &str, source: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "SecurityPlaybook" ("_id", "version", "projectId", "name", "trigger",
               "detectionSource", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'Detection Added', $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(name)
    .bind(source)
    .execute(pool)
    .await?;
    Ok(())
}

/// The names of the playbooks that were started.
async fn started_playbooks(pool: &PgPool, project: Uuid) -> TestResult<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT p."name" FROM "SecurityPlaybookRun" r
           JOIN "SecurityPlaybook" p ON p."_id" = r."securityPlaybookId"
           WHERE r."projectId" = $1 ORDER BY p."name""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

async fn worker(pool: &PgPool) -> TestResult<ExecutorDeps> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    Ok(ExecutorDeps::new(
        pool.clone(),
        hooked_service(pool)?,
        Arc::new(LocalCacheBackend::new(1024)),
    ))
}

#[tokio::test]
async fn a_detection_on_its_open_case_is_counted_up_however_many_closed_cases_there_are(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = worker(&pool).await?;
    let now = Utc::now();
    for (days_ago, is_closed) in [(4, true), (3, true), (2, true), (1, false)] {
        let at = now - Duration::days(days_ago);
        store_cases(&pool, project, USERS, is_closed, at).await?;
    }
    store_playbook(&pool, project, "Sign them out", SOURCE_DETECTION_RULE).await?;

    let run = (0..USERS)
        .map(|number| signal(project, "Failed sign-ins", number))
        .collect();
    assert_eq!(
        record_detections(&deps, run).await,
        SecurityCaseIngestResult {
            detections_repeated: 100,
            ..SecurityCaseIngestResult::default()
        }
    );

    // Each open case's detection was seen once more; those of the closed cases are as they were.
    let seen: Vec<(bool, i64, i64)> = sqlx::query_as(
        r#"SELECT s."isClosedStatus", d."fireCount"::bigint, COUNT(*)
           FROM "SecurityDetection" d
           JOIN "SecurityCase" c ON c."_id" = d."securityCaseId"
           JOIN "SecurityCaseStatus" s ON s."_id" = c."securityCaseStatusId"
           WHERE d."projectId" = $1 GROUP BY 1, 2 ORDER BY 1, 2"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(seen, [(false, 14, 100), (true, 13, 300)]);
    let told: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityCaseFeed" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(told, 0, "no case's timeline tells of a new detection");
    run_follow_ups(&deps, None).await?;
    assert!(started_playbooks(&pool, project).await?.is_empty());

    // What another rule finds about one of them is new on the case, and starts the playbook.
    let added = vec![signal(project, "Sign-in from two countries", 7)];
    assert_eq!(
        record_detections(&deps, added).await,
        SecurityCaseIngestResult {
            detections_added: 1,
            ..SecurityCaseIngestResult::default()
        }
    );
    run_follow_ups(&deps, None).await?;
    assert_eq!(started_playbooks(&pool, project).await?, ["Sign them out"]);
    Ok(())
}

#[tokio::test]
async fn a_playbook_for_one_rule_starts_on_what_that_rule_finds() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = worker(&pool).await?;
    store_cases(&pool, project, 1, false, Utc::now() - Duration::days(1)).await?;
    let rule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DetectionRule" ("_id", "version", "projectId", "name", "sigmaRuleYaml")
           VALUES ($1, 1, $2, 'Sign-in from two countries', 'title: Sign-in')"#,
    )
    .bind(rule)
    .bind(project)
    .execute(&pool)
    .await?;
    // One was saved with the ID in capitals, before they were kept in small letters.
    for (name, rule) in [
        ("For this rule", rule.to_string()),
        ("For it, in capitals", rule.to_string().to_uppercase()),
        ("For another rule", Uuid::new_v4().to_string()),
    ] {
        store_playbook(&pool, project, name, SOURCE_DETECTION_RULE).await?;
        sqlx::query(r#"UPDATE "SecurityPlaybook" SET "detectionRuleIds" = $2 WHERE "name" = $1"#)
            .bind(name)
            .bind(json!([rule]))
            .execute(&pool)
            .await?;
    }

    let mut added = signal(project, "Sign-in from two countries", 0);
    added.detection_rule_id = Some(rule);
    let result = record_detections(&deps, vec![added]).await;
    assert_eq!((result.detections_added, result.cases_opened), (1, 0));
    run_follow_ups(&deps, None).await?;
    assert_eq!(
        started_playbooks(&pool, project).await?,
        ["For it, in capitals", "For this rule"]
    );
    Ok(())
}

#[tokio::test]
async fn a_project_s_playbooks_are_all_looked_at_when_a_detection_is_added() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = worker(&pool).await?;
    store_cases(&pool, project, 1, false, Utc::now() - Duration::days(1)).await?;
    // More playbooks for what a threat intel feed finds than one read took, before the one that
    // is for what a rule finds and after it.
    for number in 0..250 {
        let name = format!("Feed {number}");
        store_playbook(&pool, project, &name, "Threat Intel").await?;
    }
    store_playbook(&pool, project, "Sign them out", SOURCE_DETECTION_RULE).await?;
    for number in 250..500 {
        let name = format!("Feed {number}");
        store_playbook(&pool, project, &name, "Threat Intel").await?;
    }

    let added = vec![signal(project, "Sign-in from two countries", 0)];
    let result = record_detections(&deps, added).await;
    assert_eq!((result.detections_added, result.cases_opened), (1, 0));
    run_follow_ups(&deps, None).await?;
    assert_eq!(started_playbooks(&pool, project).await?, ["Sign them out"]);
    Ok(())
}

/// When an older case was reopened alongside a newer open case sharing the same grouping key, a
/// new detection must join the newest open case even when the older case has a smaller UUID (#21797).
#[tokio::test]
async fn new_detection_joins_newest_open_case_not_older_reopened_with_smaller_uuid() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = seed_project(&pool).await?.project_id;
    let deps = worker(&pool).await?;

    let older_small_id = Uuid::from_u128(1);
    let newer_large_id = Uuid::from_u128(u128::MAX - 1);
    let sig = signal(project, "Rule 3", 0);
    let grouping_key = security_case_grouping_key(sig.group_value.as_deref(), &sig.fingerprint);
    let now = Utc::now();

    for (case_id, created_at, title) in [
        (older_small_id, now - Duration::hours(2), "Reopened older"),
        (newer_large_id, now - Duration::hours(1), "Newer open"),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "source",
                   "groupingKey", "securityCaseStatusId", "securityCasePriorityId",
                   "detectionCount", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Detection Rule', $4,
                   (SELECT "_id" FROM "SecurityCaseStatus" WHERE "projectId" = $2 AND "isClosedStatus" = false LIMIT 1),
                   (SELECT "_id" FROM "SecurityCasePriority" WHERE "projectId" = $2 AND "isHighPriority" LIMIT 1),
                   1, $5, $5)"#,
        )
        .bind(case_id)
        .bind(project)
        .bind(title)
        .bind(&grouping_key)
        .bind(created_at)
        .execute(&pool)
        .await?;
    }

    let result = record_detections(&deps, vec![sig]).await;
    assert_eq!((result.detections_added, result.cases_opened), (1, 0));

    let joined_case_id: Uuid = sqlx::query_scalar(
        r#"SELECT "securityCaseId" FROM "SecurityDetection"
           WHERE "projectId" = $1 AND "title" LIKE '%Rule 3%'
           LIMIT 1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(joined_case_id, newer_large_id);
    Ok(())
}
