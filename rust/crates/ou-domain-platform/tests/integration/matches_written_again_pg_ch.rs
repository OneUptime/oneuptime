//! What a match of a detection rule, scheduled or in real time, or of a threat intel feed opens
//! is written once the databases take it, on the test PostgreSQL and ClickHouse (#18740): each part
//! of it by the try that can, once, and the rule or the feed says what is missing until then. What
//! can never be written is given up after some tries, and keeps nothing else from going on.

use crate::common::stored_jobs::StoredJobs;
use crate::{detection_rules_pg_ch as rules, threat_intel_matches as feeds};
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_domain_platform::detection_rule_evaluator::{
    evaluate_due_detection_rules, DetectionEvalSummary,
};
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES, REFUSED};
use ou_security_rules::real_time::{self, MAX_LOOKS, REAL_TIME_JOB};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::cell::Cell;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const FINDINGS: &str = "SecurityEventItemV1";
/// What a match opens, by the table it is written to, and how a rule's row names it, in its order.
const PARTS: [(&str, &str); 5] = [
    ("SecurityDetection", "1 case"),
    ("Alert", "1 alert"),
    ("Incident", "1 incident"),
    (FINDINGS, "1 Detection Finding"),
    ("SecurityEntityRisk", "1 risk score"),
];
const DATABASE_FAILED: &str =
    "The database of OneUptime failed. The server's own log says what went wrong.";
const JUDGED_AGAIN: &str = "The same events are judged again, and nothing opens twice.";

/// A project, the databases it is kept in and a server on them.
struct World {
    pool: PgPool,
    ch: ClickHouseClient,
    project: Uuid,
    deps: ExecutorDeps,
}

impl World {
    async fn new(pool: PgPool, ch: ClickHouseClient) -> TestResult<Self> {
        let project = rules::seed_project(&pool).await?.project_id;
        let deps = ExecutorDeps::new(
            pool.clone(),
            rules::hooked_service(&pool)?,
            std::sync::Arc::new(LocalCacheBackend::new(1024)),
        )
        .with_clickhouse(ch.clone());
        Ok(Self {
            pool,
            ch,
            project,
            deps,
        })
    }

    /// What a match has written to `table` is refused from now on, or taken again.
    async fn takes(&self, table: &str, is_taken: bool) -> TestResult {
        if table == FINDINGS {
            let change = if is_taken {
                "DROP CONSTRAINT no_findings"
            } else {
                "ADD CONSTRAINT no_findings CHECK classUid != 2004"
            };
            // The table that holds the rows: the one they are written to hands them on.
            let table = format!("{}.{FINDINGS}Local", self.ch.database());
            self.ch
                .execute(&format!("ALTER TABLE {table} {change}"))
                .await?;
        } else {
            let times = if is_taken { 0 } else { u32::MAX };
            refuse_inserts(&self.pool, table, "", times, PASSES).await?;
        }
        Ok(())
    }

    /// What there is of the one match: its case and how often its detection fired in it, its
    /// alerts, incidents and findings, and how often it counted for a risk.
    async fn written(&self) -> TestResult<Value> {
        let mut written: Value = sqlx::query_scalar(
            r#"SELECT jsonb_build_object(
                   'SecurityCase', (SELECT COUNT(*) FROM "SecurityCase" WHERE "projectId" = $1),
                   'SecurityDetection', (SELECT COALESCE(SUM("fireCount"), 0)
                       FROM "SecurityDetection" WHERE "projectId" = $1),
                   'Alert', (SELECT COUNT(*) FROM "Alert" WHERE "projectId" = $1),
                   'Incident', (SELECT COUNT(*) FROM "Incident" WHERE "projectId" = $1),
                   'SecurityEntityRisk', (SELECT COALESCE(SUM((source->>'hits')::int), 0)
                       FROM "SecurityEntityRisk" risk, jsonb_array_elements(risk."contributions") source
                       WHERE risk."projectId" = $1))"#,
        )
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?;
        let findings = self
            .ch
            .execute(&format!(
                "SELECT count() FROM {}.{FINDINGS} WHERE projectId = '{}' AND classUid = 2004",
                self.ch.database(),
                self.project
            ))
            .await?;
        written[FINDINGS] = json!(findings.trim().parse::<i64>()?);
        Ok(written)
    }

    /// How many alerts are about `value`.
    async fn alerts_about(&self, value: &str) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "Alert" alert
               WHERE "projectId" = $1 AND strpos(to_jsonb(alert)::text, $2) > 0"#,
        )
        .bind(self.project)
        .bind(value)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The tries and the notices of rules and feeds, as if `interval` had passed since.
    async fn wait(&self, interval: &str) -> TestResult {
        sqlx::query(
            r#"UPDATE "ou_matches_to_write_again"
               SET "first_tried_at" = "first_tried_at" - $1::interval,
                   "gave_up_at" = "gave_up_at" - $1::interval"#,
        )
        .bind(interval)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The next minute of `clock` is stored, and what comes after it waits: a feed's check reads
    /// up to its end. Its middle.
    async fn a_minute_comes(&self, clock: &Cell<DateTime<Utc>>) -> TestResult<DateTime<Utc>> {
        let middle = clock.get() + Duration::seconds(30);
        clock.set(clock.get() + Duration::minutes(1));
        // A check stops ten seconds before the oldest of what waits.
        let waits_since = clock.get() + Duration::seconds(10);
        sqlx::query(
            r#"INSERT INTO "ou_stored_telemetry" ("holder", "stored_up_to", "told_at", "counts_until")
               VALUES ('server', $1, now(), 'infinity')
               ON CONFLICT ("holder") DO UPDATE SET "stored_up_to" = excluded."stored_up_to""#,
        )
        .bind(waits_since)
        .execute(&self.pool)
        .await?;
        Ok(middle)
    }

    async fn text_of(&self, table: &str, column: &str, id: Uuid) -> TestResult<Option<String>> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{column}" FROM "{table}" WHERE "_id" = $1"#
        )))
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Stores a failed sign-in from each address, by a user of its own: the events.
    async fn sign_ins(&self, addresses: &[&str], at: DateTime<Utc>) -> TestResult<Vec<Value>> {
        let events: Vec<Value> = addresses
            .iter()
            .map(|address| {
                let user = format!("user-of-{address}");
                rules::sign_in_event(self.project, &user, address, at, at)
            })
            .collect();
        rules::store_events(&self.ch, &events).await?;
        Ok(events)
    }

    /// A rule that opens all a match can.
    async fn rule(&self, is_real_time: bool) -> TestResult<Uuid> {
        let rule = rules::save_rule(
            &self.pool,
            self.project,
            "Failed sign-in",
            rules::FAILED_SIGN_IN_SIGMA,
            1,
            Some(true),
            Some(true),
            Some(true),
        )
        .await?;
        sqlx::query(r#"UPDATE "DetectionRule" SET "isRealTime" = $2 WHERE "_id" = $1"#)
            .bind(rule)
            .bind(is_real_time)
            .execute(&self.pool)
            .await?;
        Ok(rule)
    }

    /// A feed that opens all a match can, and knows `addresses`.
    async fn feed(&self, addresses: &[&str]) -> TestResult<Uuid> {
        let feed = feeds::seed_feed(&self.pool, self.project, "Known bad", [true; 4]).await?;
        let known: Vec<_> = addresses
            .iter()
            .map(|address| ("ipv4-addr", *address, 95, false, Duration::days(2)))
            .collect();
        feeds::seed_indicators(&self.ch, self.project, feed, &known).await?;
        Ok(feed)
    }

    /// The scheduled rules' run at `now`.
    async fn run_rules(&self, now: DateTime<Utc>) -> TestResult<DetectionEvalSummary> {
        Ok(evaluate_due_detection_rules(&self.deps, now, StdDuration::from_secs(120)).await?)
    }
}

/// Runs what judges one match with every part of it refused at first, and one more taken with each
/// try. `run` answers what the rule or the feed says after a try.
async fn each_part_is_written_by_the_try_that_can(
    world: &World,
    run: impl AsyncFn(i32) -> TestResult<Option<String>>,
) -> TestResult {
    let mut expected = json!({ "SecurityCase": 0 });
    for (table, _) in PARTS {
        world.takes(table, false).await?;
        expected[table] = json!(0);
    }
    for (taken, (table, _)) in PARTS.iter().enumerate() {
        let missing: Vec<&str> = PARTS[taken..].iter().map(|(_, part)| *part).collect();
        let missing = match missing.split_last() {
            Some((last, [])) => (*last).to_string(),
            Some((last, others)) => format!("{} and {last}", others.join(", ")),
            None => String::new(),
        };
        let said = run(i32::try_from(taken)?).await?;
        assert_eq!(
            said,
            Some(format!(
                "Not written of what matched: {missing}. {DATABASE_FAILED} {JUDGED_AGAIN}"
            ))
        );
        assert_eq!(world.written().await?, expected);

        world.takes(table, true).await?;
        expected[*table] = json!(1);
        if *table == "SecurityDetection" {
            expected["SecurityCase"] = json!(1);
        }
    }
    let last = i32::try_from(PARTS.len())?;
    assert_eq!(run(last).await?, None);
    assert_eq!(world.written().await?, expected);
    Ok(())
}

/// Runs what judges two matches, the alert of one of which cannot be written: refused every time,
/// and then failing for another reason for an hour. `store` brings the events of two addresses,
/// `run` answers what the rule or the feed says after a try.
async fn a_match_that_cannot_be_written_is_given_up(
    world: &World,
    gave_up: &str,
    store: impl AsyncFn(&[&str]) -> TestResult,
    run: impl AsyncFn() -> TestResult<Option<String>>,
) -> TestResult {
    let rounds = [
        (["203.0.113.7", "198.51.100.1"], REFUSED, 1),
        (["203.0.113.8", "198.51.100.2"], PASSES, 4),
    ];
    for ([refused, other], code, tries) in rounds {
        refuse_inserts(&world.pool, "Alert", refused, u32::MAX, code).await?;
        store(&[refused, other]).await?;
        for nth in 1..tries {
            let said = run().await?.unwrap_or_default();
            assert!(
                said.starts_with("Not written of what matched: 1 alert. ")
                    && said.ends_with(JUDGED_AGAIN),
                "{refused}, try {nth}: {said}"
            );
        }
        if code == PASSES {
            world.wait("1 hour").await?;
        }
        let said = run().await?.unwrap_or_default();
        let times = if tries == 1 { "try" } else { "tries" };
        let expected = format!("{gave_up} gave up on 1 alert after {tries} {times}. ");
        assert!(said.starts_with(&expected), "{refused}: {said}");
        assert_eq!(world.alerts_about(refused).await?, 0);
        assert_eq!(world.alerts_about(other).await?, 1);

        // It goes on, and says so for a day.
        assert_eq!(run().await?, Some(said));
    }
    world.wait("1 day").await?;
    assert_eq!(run().await?, None);
    let written = world.written().await?;
    assert_eq!(
        (&written["SecurityDetection"], &written[FINDINGS]),
        (&json!(4), &json!(4)),
        "{written}"
    );
    Ok(())
}

#[tokio::test]
async fn what_a_scheduled_rule_matched_is_written_once_by_the_runs_that_can() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let rule = world.rule(false).await?;
    let start = Utc::now() - Duration::hours(2);
    let events = ["203.0.113.7"];
    world
        .sign_ins(&events, start - Duration::minutes(4))
        .await?;
    each_part_is_written_by_the_try_that_can(&world, async |nth| {
        let ran = world.run_rules(start + Duration::minutes(6) * nth).await?;
        assert_eq!(ran.rules_evaluated + ran.rules_failed, 1, "{ran:?}");
        let (is_kept, has_failed): (bool, bool) = sqlx::query_as(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "ou_matches_to_write_again"
                   WHERE "source_id" = r."_id" AND "tries" > 0
               ), r."lastFailedAt" IS NOT NULL
               FROM "DetectionRule" r WHERE r."_id" = $1"#,
        )
        .bind(rule)
        .fetch_one(&world.pool)
        .await?;
        let failed = ran.rules_failed == 1;
        assert_eq!((is_kept, has_failed), (failed, failed), "run {nth}");
        world.text_of("DetectionRule", "lastError", rule).await
    })
    .await
}

#[tokio::test]
async fn what_a_real_time_rule_matched_is_written_once_by_the_tries_that_can() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let worker = StoredJobs::new(&world.deps).await?;
    let rule = world.rule(true).await?;
    let events = world.sign_ins(&["203.0.113.7"], Utc::now()).await?;
    real_time::screen(&world.pool, world.project, &events).await?;
    each_part_is_written_by_the_try_that_can(&world, async |nth| {
        let ended = worker.run_next(REAL_TIME_JOB).await?.ok_or("no job")?;
        let is_last = usize::try_from(nth)? == PARTS.len();
        assert_eq!(ended.is_ok(), is_last, "try {nth}: {ended:?}");
        world.text_of("DetectionRule", "lastError", rule).await
    })
    .await?;
    assert_eq!(worker.run_next(REAL_TIME_JOB).await?, None);
    Ok(())
}

#[tokio::test]
async fn what_a_feed_matched_is_written_once_by_the_checks_that_can() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let feed = world.feed(&["203.0.113.7"]).await?;
    let a_minute_ago = Utc::now() - Duration::minutes(1);
    world.sign_ins(&["203.0.113.7"], a_minute_ago).await?;
    let matcher = feeds::matches(&world.pool, &world.ch)?;
    each_part_is_written_by_the_try_that_can(&world, async |_| {
        matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
        world
            .text_of("ThreatIntelFeed", "lastMatchError", feed)
            .await
    })
    .await
}

#[tokio::test]
async fn a_scheduled_rule_goes_on_without_what_it_can_never_write() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let rule = world.rule(false).await?;
    let start = Utc::now() - Duration::hours(2);
    let runs = std::sync::atomic::AtomicI32::new(0);
    let next = || {
        let ran = runs.load(std::sync::atomic::Ordering::Relaxed);
        start + Duration::minutes(6) * ran
    };
    a_match_that_cannot_be_written_is_given_up(
        &world,
        "This run",
        async |addresses| {
            world
                .sign_ins(addresses, next() - Duration::minutes(4))
                .await
                .map(drop)
        },
        async || {
            world.run_rules(next()).await?;
            runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            world.text_of("DetectionRule", "lastError", rule).await
        },
    )
    .await
}

#[tokio::test]
async fn a_feed_goes_on_without_what_it_can_never_write() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let known = ["203.0.113.7", "203.0.113.8", "198.51.100.1", "198.51.100.2"];
    let feed = world.feed(&known).await?;
    let matcher = feeds::matches(&world.pool, &world.ch)?;
    // The feed has listed them for an hour.
    let clock = Cell::new(Utc::now() - Duration::minutes(30));
    a_match_that_cannot_be_written_is_given_up(
        &world,
        "This check",
        async |addresses| {
            let at = world.a_minute_comes(&clock).await?;
            world.sign_ins(addresses, at).await.map(drop)
        },
        async || {
            world.a_minute_comes(&clock).await?;
            matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
            world
                .text_of("ThreatIntelFeed", "lastMatchError", feed)
                .await
        },
    )
    .await
}

#[tokio::test]
async fn a_real_time_rule_goes_on_without_what_it_can_never_write() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let worker = StoredJobs::new(&world.deps).await?;
    let rule = world.rule(true).await?;
    let (refused, other) = ("203.0.113.7", "198.51.100.1");
    refuse_inserts(&world.pool, "Alert", refused, u32::MAX, REFUSED).await?;
    let events = world.sign_ins(&[refused, other], Utc::now()).await?;
    real_time::screen(&world.pool, world.project, &events).await?;
    let ends = worker.run(REAL_TIME_JOB).await?;
    let ended_well: Vec<bool> = ends.iter().map(Result::is_ok).collect();
    assert_eq!(ended_well, [true], "{ends:?}");

    // The next events of the rule are judged, and it still says what it gave up on.
    let next = "198.51.100.2";
    let events = world.sign_ins(&[next], Utc::now()).await?;
    real_time::screen(&world.pool, world.project, &events).await?;
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(ends.len() == 1 && ends[0].is_ok(), "{ends:?}");
    let said = world.text_of("DetectionRule", "lastError", rule).await?;
    let said = said.unwrap_or_default();
    assert!(
        said.starts_with("This run gave up on 1 alert after 1 try. "),
        "{said}"
    );
    for (address, alerts) in [(refused, 0), (other, 1), (next, 1)] {
        assert_eq!(world.alerts_about(address).await?, alerts, "{address}");
    }
    let written = world.written().await?;
    assert_eq!(
        (&written["SecurityDetection"], &written[FINDINGS]),
        (&json!(3), &json!(3)),
        "{written}"
    );
    Ok(())
}

/// A client of a ClickHouse that does not answer.
fn away() -> TestResult<ClickHouseClient> {
    Ok(ClickHouseClient::new(ClickHouseConfig::new(
        "http://127.0.0.1:1",
    ))?)
}

#[tokio::test]
async fn real_time_events_wait_for_clickhouse_for_a_day() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let worker = StoredJobs::new(&world.deps.clone().with_clickhouse(away()?)).await?;
    let rule = world.rule(true).await?;
    let events = world.sign_ins(&["203.0.113.7"], Utc::now()).await?;
    real_time::screen(&world.pool, world.project, &events).await?;
    let (mut looks, mut waited) = (1, 0.0);
    while let Some(ended) = worker.run_next(REAL_TIME_JOB).await? {
        // The last try of each look but the last has the events looked for again.
        looks += u32::from(ended.is_ok());
        let wait: Option<f64> = sqlx::query_scalar(
            r#"SELECT EXTRACT(EPOCH FROM "available_at" - now())::float8 FROM "ou_jobs"
               WHERE "status" = 'queued' AND "payload"->>'jobName' = $1"#,
        )
        .bind(REAL_TIME_JOB)
        .fetch_optional(&world.pool)
        .await?;
        waited += wait.unwrap_or_default();
    }
    assert_eq!(looks, MAX_LOOKS);
    assert!(waited > 24.0 * 60.0 * 60.0, "{waited} s");
    let said = world.text_of("DetectionRule", "lastError", rule).await?;
    let said = said.unwrap_or_default();
    assert!(
        said.starts_with("This run gave up on its events after 10 tries. "),
        "{said}"
    );
    Ok(())
}

#[tokio::test]
async fn a_feed_waits_for_clickhouse_and_then_checks_what_it_could_not_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let feed = world.feed(&["203.0.113.7", "203.0.113.8"]).await?;
    // The feed has listed them for an hour.
    let clock = Cell::new(Utc::now() - Duration::minutes(30));
    let at = world.a_minute_comes(&clock).await?;
    world.sign_ins(&["203.0.113.7"], at).await?;
    let budget = StdDuration::from_secs(60);
    let without = feeds::matches(&world.pool, &away()?)?;
    let said = || world.text_of("ThreatIntelFeed", "lastMatchError", feed);
    for nth in 1..=4 {
        without.match_due_feeds(budget).await?;
        let said = said().await?.unwrap_or_default();
        assert!(
            !said.is_empty() && !said.starts_with("This check gave up"),
            "check {nth}: {said}"
        );
    }
    let matcher = feeds::matches(&world.pool, &world.ch)?;
    for matched in [1, 0] {
        let (_, _, found) = matcher.match_due_feeds(budget).await?;
        assert_eq!(found.matched_indicators, matched);
        assert_eq!(said().await?, None);
        assert_eq!(world.alerts_about("203.0.113.7").await?, 1);
        world.a_minute_comes(&clock).await?;
    }

    // Away for an hour, the feed goes on with what came after, and says so.
    let at = world.a_minute_comes(&clock).await?;
    world.sign_ins(&["203.0.113.7"], at).await?;
    for _ in 0..3 {
        without.match_due_feeds(budget).await?;
    }
    world.wait("1 hour").await?;
    world.a_minute_comes(&clock).await?;
    without.match_due_feeds(budget).await?;
    let at = world.a_minute_comes(&clock).await?;
    world.sign_ins(&["203.0.113.8"], at).await?;
    let (_, _, found) = matcher.match_due_feeds(budget).await?;
    assert_eq!(found.matched_indicators, 1);
    let said = said().await?.unwrap_or_default();
    assert!(
        said.starts_with("This check gave up on its events after 4 tries. "),
        "{said}"
    );
    for (address, alerts) in [("203.0.113.7", 1), ("203.0.113.8", 1)] {
        assert_eq!(world.alerts_about(address).await?, alerts, "{address}");
    }
    Ok(())
}

#[tokio::test]
async fn a_run_that_waited_too_long_for_its_turn_opens_its_case_with_the_next_one() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let rule = world.rule(false).await?;
    let now = Utc::now() - Duration::hours(1);
    world
        .sign_ins(&["203.0.113.7"], now - Duration::minutes(4))
        .await?;

    // The project's cases are being written for longer than the run has time.
    let locks = Semaphore::in_process();
    let request = LockRequest::new("SecurityCaseIngest", world.project.to_string());
    let held = locks.lock(request).await?;
    let budget = StdDuration::from_secs(3);
    let failed = evaluate_due_detection_rules(&world.deps, now, budget).await?;
    assert_eq!(failed.rules_failed, 1);
    let written = world.written().await?;
    assert_eq!(
        (&written["Alert"], &written["SecurityCase"]),
        (&json!(1), &json!(0)),
        "{written}"
    );
    assert_eq!(
        world.text_of("DetectionRule", "lastError", rule).await?,
        Some(format!(
            "Not written of what matched: 1 case. The project's other detections were writing its cases for longer than this waits. {JUDGED_AGAIN}"
        ))
    );
    locks.release(&held).await?;

    let ran = world.run_rules(now + Duration::minutes(6)).await?;
    assert_eq!((ran.rules_evaluated, ran.cases_opened), (1, 1), "{ran:?}");
    assert_eq!(
        world.text_of("DetectionRule", "lastError", rule).await?,
        None
    );
    let each_once = json!({
        "SecurityCase": 1, "SecurityDetection": 1, "Alert": 1, "Incident": 1, FINDINGS: 1,
        "SecurityEntityRisk": 1,
    });
    assert_eq!(world.written().await?, each_once);
    Ok(())
}

#[tokio::test]
async fn a_match_with_null_byte_or_long_value_opens_all_records_without_stalling() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let rule = world.rule(false).await?;
    sqlx::query(r#"UPDATE "DetectionRule" SET "groupByField" = 'principalUser' WHERE "_id" = $1"#)
        .bind(rule)
        .execute(&world.pool)
        .await?;

    let start = Utc::now() - Duration::hours(1);
    let at = start - Duration::minutes(4);
    let long_user = format!("long-user-{}", "a".repeat(900));
    let events = vec![
        rules::sign_in_event(world.project, "ro\0ot", "198.51.100.201", at, at),
        rules::sign_in_event(world.project, &long_user, "198.51.100.202", at, at),
    ];
    rules::store_events(&world.ch, &events).await?;

    let ran = world.run_rules(start).await?;
    assert_eq!((ran.rules_evaluated, ran.rules_failed), (1, 0), "{ran:?}");
    assert_eq!(
        world.text_of("DetectionRule", "lastError", rule).await?,
        None
    );

    let written = world.written().await?;
    assert_eq!(
        written,
        json!({
            "SecurityCase": 2,
            "SecurityDetection": 2,
            "Alert": 2,
            "Incident": 2,
            FINDINGS: 2,
            "SecurityEntityRisk": 2,
        })
    );

    let alert_titles: Vec<String> = sqlx::query_scalar(
        r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(world.project)
    .fetch_all(&world.pool)
    .await?;
    assert_eq!(alert_titles.len(), 2);
    assert!(alert_titles
        .iter()
        .all(|t| t.chars().count() <= 500 && !t.contains('\0')));
    assert!(alert_titles.iter().any(|t| t.contains("ro\u{FFFD}ot")));
    assert!(alert_titles.iter().any(|t| t.ends_with('…')));

    let risk_values: Vec<String> = sqlx::query_scalar(
        r#"SELECT "entityValue" FROM "SecurityEntityRisk" WHERE "projectId" = $1"#,
    )
    .bind(world.project)
    .fetch_all(&world.pool)
    .await?;
    assert!(risk_values
        .iter()
        .all(|v| v.chars().count() <= 500 && !v.contains('\0')));
    assert!(risk_values.iter().any(|v| v == "ro\u{FFFD}ot"));
    assert!(risk_values
        .iter()
        .any(|v| v.starts_with("long-user-") && v.ends_with('…')));
    Ok(())
}

#[tokio::test]
async fn a_kept_stretch_never_holds_up_later_arrivals_for_a_rule_or_feed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let rule = world.rule(false).await?;
    let start = Utc::now() - Duration::hours(2);

    // First stretch: .201 hits a transient alert failure and is kept for retry.
    refuse_inserts(&world.pool, "Alert", "198.51.100.201", u32::MAX, PASSES).await?;
    world
        .sign_ins(&["198.51.100.201"], start - Duration::minutes(4))
        .await?;
    let first = world.run_rules(start).await?;
    assert_eq!(first.rules_failed, 1, "{first:?}");
    assert_eq!(world.alerts_about("198.51.100.201").await?, 0);

    // Later arrival: .211 arrives while .201 is still failing transiently.
    // The very next run must judge .211 immediately without waiting an hour.
    world
        .sign_ins(&["198.51.100.211"], start + Duration::minutes(2))
        .await?;
    let second = world.run_rules(start + Duration::minutes(6)).await?;
    assert_eq!(second.rules_failed, 1, "{second:?}");
    assert_eq!(world.alerts_about("198.51.100.201").await?, 0);
    assert_eq!(world.alerts_about("198.51.100.211").await?, 1);

    // Once the transient failure clears, .201's alert opens and .211 is not duplicated.
    world.takes("Alert", true).await?;
    let third = world.run_rules(start + Duration::minutes(12)).await?;
    assert_eq!(third.rules_evaluated, 1, "{third:?}");
    assert_eq!(world.alerts_about("198.51.100.201").await?, 1);
    assert_eq!(world.alerts_about("198.51.100.211").await?, 1);
    assert_eq!(
        world.text_of("DetectionRule", "lastError", rule).await?,
        None
    );

    // Same guarantee for threat intel feeds: a kept transient failure never stalls later arrivals.
    let feed = world.feed(&["203.0.113.201", "203.0.113.211"]).await?;
    let matcher = feeds::matches(&world.pool, &world.ch)?;
    let clock = Cell::new(Utc::now() - Duration::minutes(30));
    refuse_inserts(&world.pool, "Alert", "203.0.113.201", u32::MAX, PASSES).await?;
    let at1 = world.a_minute_comes(&clock).await?;
    world.sign_ins(&["203.0.113.201"], at1).await?;
    world.a_minute_comes(&clock).await?;
    matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
    assert_eq!(world.alerts_about("203.0.113.201").await?, 0);

    let at2 = world.a_minute_comes(&clock).await?;
    world.sign_ins(&["203.0.113.211"], at2).await?;
    world.a_minute_comes(&clock).await?;
    matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
    assert_eq!(world.alerts_about("203.0.113.201").await?, 0);
    assert_eq!(world.alerts_about("203.0.113.211").await?, 1);

    world.takes("Alert", true).await?;
    world.a_minute_comes(&clock).await?;
    matcher.match_due_feeds(StdDuration::from_secs(60)).await?;
    assert_eq!(world.alerts_about("203.0.113.201").await?, 1);
    assert_eq!(world.alerts_about("203.0.113.211").await?, 1);
    assert_eq!(
        world
            .text_of("ThreatIntelFeed", "lastMatchError", feed)
            .await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_database_data_refusal_like_sqlstate_22021_or_54000_is_given_up_at_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(rules::fresh_clickhouse().await?);
    let world = World::new(pool, ch).await?;
    let rule = world.rule(false).await?;
    let start = Utc::now() - Duration::hours(2);

    for (idx, (code, addr)) in [("22021", "198.51.100.51"), ("54000", "198.51.100.52")]
        .into_iter()
        .enumerate()
    {
        refuse_inserts(&world.pool, "Alert", addr, u32::MAX, code).await?;
        let run_at = start + Duration::minutes(6 * i64::try_from(idx)?);
        world
            .sign_ins(&[addr], run_at - Duration::minutes(4))
            .await?;
        let ran = world.run_rules(run_at).await?;
        assert_eq!((ran.rules_evaluated, ran.rules_failed), (1, 0), "{code}");
        let said = world
            .text_of("DetectionRule", "lastError", rule)
            .await?
            .unwrap_or_default();
        assert!(
            said.starts_with("This run gave up on 1 alert after 1 try. "),
            "{code}: {said}"
        );
    }
    Ok(())
}
