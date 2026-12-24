//! A case is moved to Contained only by a check that read all its Response Plan is made from: a
//! step of its rule may be open that the check did not see (#18748).

use super::{
    build_service, seed_confirmed_block, seed_project_with_statuses, seed_security_case,
    status_json, CaseSeed, ScriptedTransport, SeededProject, CH_TABLES, TEST_SECRET,
};
use crate::common::TestResult;
use chrono::{DateTime, Duration, DurationRound, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_domain_platform::security_case_ingest::SOURCE_DETECTION_RULE;
use ou_domain_platform::security_case_step_checks::evidence::LiveEvidenceDeps;
use ou_domain_platform::security_case_step_checks::SecurityCaseStepCheckRunner;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A case about `address`, whose block is confirmed, opened by a rule that carries `steps`.
async fn case_of_a_rule(
    pool: &PgPool,
    project: &SeededProject,
    number: i32,
    address: &str,
    steps: Value,
    now: DateTime<Utc>,
) -> TestResult<Uuid> {
    let project_id = project.project_id;
    let opened_at = now - Duration::hours(1);
    let case = seed_security_case(
        pool,
        CaseSeed {
            project_id,
            status_id: project.open_status_id,
            priority_id: project.priority_id,
            number,
            grouping_key: &format!("ip:{address}"),
            entities: json!([{ "type": "IP Address", "value": address }]),
            mitre_tactics: json!([]),
            mitre_techniques: json!([]),
            opened_at,
            next_step_check_at: None,
            closed_at: None,
            ai_response_state: None,
        },
    )
    .await?;
    seed_confirmed_block(pool, project_id, case, address, now).await?;
    let rule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DetectionRule" (
               "_id", "version", "projectId", "name", "sigmaRuleYaml", "groupByField", "isEnabled",
               "isRealTime", "evaluationIntervalInMinutes", "matchCountThreshold", "responseSteps",
               "createdAt", "updatedAt"
           ) VALUES (gen_random_uuid(), 1, $1, 'Password guessing', $2, 'principalIp', true, false,
               5, 1, $3, NOW(), NOW())
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind("title: Password guessing\ndetection:\n  tried:\n    className: Authentication\n  ours:\n    principalUser|expand: '%our_people%'\n  condition: tried and ours")
    .bind(steps)
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityDetection" (
               "_id", "version", "projectId", "securityCaseId", "title", "severity", "source",
               "fingerprint", "ruleName", "detectionRuleId", "groupValue", "eventCount",
               "fireCount", "firstSeenAt", "lastSeenAt", "createdAt", "updatedAt"
           ) VALUES (gen_random_uuid(), 1, $1, $2, 'Password guessing', 'High', $3,
               $4, 'Password guessing', $5, $6, 3, 1, $7, $7, $7, $7)"#,
    )
    .bind(project_id)
    .bind(case)
    .bind(SOURCE_DETECTION_RULE)
    .bind(format!("{rule}:{address}"))
    .bind(rule)
    .bind(address)
    .bind(opened_at)
    .execute(pool)
    .await?;
    Ok(case)
}

#[tokio::test]
async fn a_check_that_could_not_read_all_of_a_case_does_not_say_it_is_contained() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(CH_TABLES).await?);
    let project = seed_project_with_statuses(&pool, true).await?;
    sqlx::query(
        r#"INSERT INTO "SecurityWatchlist" (
               "_id", "version", "projectId", "name", "entityType", "source"
           ) VALUES (gen_random_uuid(), 1, $1, 'our_people', 'User', 'Values')"#,
    )
    .bind(project.project_id)
    .execute(&pool)
    .await?;
    let started = Utc::now().duration_trunc(Duration::seconds(1))?;
    // The rule of the first asks for more than the block of the address, that of the second not.
    let by_hand = json!([
        { "id": "reset-passwords", "phase": "Contain", "text": "Reset the passwords it guessed." },
    ]);
    let (first, second) = ("198.51.100.81", "198.51.100.82");
    let cases = [
        (
            case_of_a_rule(&pool, &project, 1, first, by_hand, started).await?,
            first,
        ),
        (
            case_of_a_rule(&pool, &project, 2, second, json!([]), started).await?,
            second,
        ),
    ];
    let runner = SecurityCaseStepCheckRunner::new(LiveEvidenceDeps {
        pool: pool.clone(),
        service: build_service(&pool).await?,
        clickhouse: Some(clickhouse.clone()),
        cache: None,
        clouds: None,
        transport: ScriptedTransport::new(|_| status_json(404, json!({}))),
        encryption_secret: Some(TEST_SECRET.to_string()),
        previous_encryption_secret: None,
    });

    // Each read that fails, and what mends it.
    let in_postgres = |table: &str, column: &str| {
        let rename = |from: &str, to: &str| {
            format!(r#"ALTER TABLE "{table}" RENAME COLUMN "{from}" TO "{to}""#)
        };
        (rename(column, "gone"), rename("gone", column))
    };
    let unread = [
        ("detections", in_postgres("SecurityDetection", "ruleName")),
        ("rules", in_postgres("DetectionRule", "responseSteps")),
        ("a rule's lists", in_postgres("SecurityWatchlist", "name")),
        (
            "kept events",
            in_postgres("SecurityDetection", "matchedEvents"),
        ),
        (
            "events",
            (
                "RENAME TABLE SecurityEventItemV1 TO gone".to_string(),
                "RENAME TABLE gone TO SecurityEventItemV1".to_string(),
            ),
        ),
    ];
    let change = async |what: &str, statement: &str| -> TestResult {
        if what == "events" {
            clickhouse.execute(statement).await?;
        } else {
            let statement = sqlx::AssertSqlSafe(statement.to_string());
            sqlx::raw_sql(statement).execute(&pool).await?;
        }
        Ok(())
    };
    let status_of = async |case: Uuid| {
        sqlx::query_as::<_, (Uuid, Option<DateTime<Utc>>)>(
            r#"SELECT "securityCaseStatusId", "nextStepCheckAt" FROM "SecurityCase" WHERE "_id" = $1"#,
        )
        .bind(case)
        .fetch_one(&pool)
        .await
    };
    let mut now = started;
    for (what, (breaks, mends)) in unread {
        now += Duration::seconds(10);
        change(what, &breaks).await?;
        for (case, address) in cases {
            let outcome = runner.check_case_now(project.project_id, case, now).await?;
            assert!(!outcome.is_contained, "{what} unread: {outcome:?}");
            let (status, next) = status_of(case).await?;
            assert_eq!(status, project.open_status_id, "{what}");
            let soon = now + Duration::minutes(10);
            assert!(next.is_some_and(|next| next <= soon), "{what}: {next:?}");
            // What could be read is checked, and written.
            let block: (String, Option<DateTime<Utc>>) = sqlx::query_as(
                r#"SELECT "state", "checkedAt" FROM "SecurityCaseStepCheck"
                   WHERE "securityCaseId" = $1 AND "stepKey" = $2"#,
            )
            .bind(case)
            .bind(format!("contain:block-ip:{address}"))
            .fetch_one(&pool)
            .await?;
            assert_eq!(block, ("Verified".to_string(), Some(now)), "{what}");
        }
        change(what, &mends).await?;
    }

    // All of it can be read again: the next check decides, by the steps each case has.
    now += Duration::seconds(10);
    let mut contained = Vec::new();
    for (case, _) in cases {
        let outcome = runner.check_case_now(project.project_id, case, now).await?;
        contained.push(outcome.is_contained);
        let expected = if outcome.is_contained {
            project.contained_status_id
        } else {
            project.open_status_id
        };
        assert_eq!(status_of(case).await?.0, expected);
    }
    assert_eq!(contained, [false, true]);
    Ok(())
}
