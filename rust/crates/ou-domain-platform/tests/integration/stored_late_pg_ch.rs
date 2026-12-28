//! What waited to be stored, as ClickHouse took nothing in for some minutes, and is stored under
//! the time it came (#18855): a scheduled detection rule, a threat intel feed, the scan of a
//! project's logs and the forwarding to its SIEM read no further than what waits, all of it once
//! it is stored, and go on in the end without what never is, which their pages say.

use crate::detection_rules_pg_ch::{
    findings_by_message, hooked_service, save_rule, seed_project, sign_in_event,
    FAILED_SIGN_IN_SIGMA,
};
use crate::security_log_scan_pg_ch::{add_source, events_of, log_row};
use crate::threat_intel_matches::{findings, seed_feed, seed_indicators};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, WalConfig};
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::security_arrivals::iso;
use ou_domain_platform::security_event_forward::forward_security_events;
use ou_domain_platform::security_event_forward::send::{
    DestinationAnswer, DestinationRequest, DestinationTransport,
};
use ou_domain_platform::security_log_scan::scan_logs_for_security_events;
use ou_domain_platform::threat_intel::matcher::ThreatIntelMatches;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_workers::stored_telemetry::Storing;
use ou_workers::waiting_telemetry::Telling;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::{Duration as StdDuration, SystemTime};
use tokio::sync::watch;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const EVENTS: &str = "SecurityEventItemV1";
const LOGS: &str = "LogItemV3";
const INDICATORS: &str = "ThreatIntelIndicatorItemV1";
/// Whose sign-ins fail, one address a minute, and whose work, which only the logs tell of.
const FAILED_FROM: &str = "203.0.113.";
const WORKED_FROM: &str = "198.51.100.";
const BUDGET: StdDuration = StdDuration::from_secs(120);

/// A SIEM that takes every event, and what each says.
#[derive(Debug, Default)]
struct Siem(Mutex<Vec<String>>);

#[async_trait]
impl DestinationTransport for Siem {
    async fn post(&self, request: DestinationRequest) -> Result<DestinationAnswer, String> {
        let events = request.body.lines();
        let events = events.filter_map(|line| serde_json::from_str::<Value>(line).ok());
        let said = events.filter_map(|event| Some(event["event"]["message"].as_str()?.to_string()));
        self.0.lock().extend(said);
        Ok(DestinationAnswer {
            status: 200,
            body: r#"{"text":"Success","code":0}"#.to_string(),
        })
    }
}

/// The last numbers of the addresses in `network` that `texts` name, the highest first.
fn numbers_of<'a>(network: &str, texts: impl IntoIterator<Item = &'a str>) -> Vec<i64> {
    let number_of = |text: &str| {
        let (_, rest) = text.split_once(network)?;
        let number = rest.split(|c: char| !c.is_ascii_digit()).next()?;
        number.parse::<i64>().ok()
    };
    let mut numbers: Vec<i64> = texts.into_iter().filter_map(number_of).collect();
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    numbers
}

/// A project with a rule that runs every minute, a feed, its logs and a SIEM turned on. Each of
/// the four has read up to 14 minutes before the start.
struct World {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    deps: ExecutorDeps,
    siem: Siem,
    project: Uuid,
    rule: Uuid,
    feed: Uuid,
    start: DateTime<Utc>,
}

impl World {
    async fn new(pool: PgPool, clickhouse: ClickHouseClient) -> TestResult<Self> {
        let project = seed_project(&pool).await?.project_id;
        let start = Utc::now();
        let place = start - Duration::minutes(14);
        let rule = save_rule(
            &pool,
            project,
            "Failed sign-in",
            FAILED_SIGN_IN_SIGMA,
            1,
            Some(false),
            Some(false),
            Some(true),
        )
        .await?;
        let feed = seed_feed(&pool, project, "Known bad", [false, false, true, false]).await?;
        add_source(&pool, project, place).await?;
        for statement in [
            r#"UPDATE "DetectionRule" SET "evaluationIntervalInMinutes" = 1, "lastEvaluatedAt" = $2
               WHERE "projectId" = $1"#,
            r#"UPDATE "ThreatIntelFeed" SET "lastEvaluatedAt" = $2 WHERE "projectId" = $1"#,
            r#"INSERT INTO "SecurityEventDestination" ("version", "projectId", "name", "provider",
                   "config", "secrets", "sendScope", "isEnabled", "createdByActorType", "cursor")
               VALUES (1, $1, 'SIEM', 'splunk', '{"hecUrl":"https://siem.example.com:8088"}',
                   '{"hecToken":"made-up"}', 'all-events', true, 'System',
                   to_char($2 AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#,
        ] {
            sqlx::query(statement)
                .bind(project)
                .bind(place)
                .execute(&pool)
                .await?;
        }
        let deps = ExecutorDeps::new(
            pool.clone(),
            hooked_service(&pool)?,
            Arc::new(LocalCacheBackend::new(1024)),
        )
        .with_clickhouse(clickhouse.clone());
        Ok(Self {
            pool,
            clickhouse,
            deps,
            siem: Siem::default(),
            project,
            rule,
            feed,
            start,
        })
    }

    fn before_the_start(&self, minutes: i64) -> DateTime<Utc> {
        self.start - Duration::minutes(minutes)
    }

    /// The feed knows the address whose sign-in failed at each of these `minutes`.
    async fn knows_the_addresses_of(&self, minutes: &[i64]) -> TestResult {
        let addresses = minutes
            .iter()
            .map(|minute| format!("{FAILED_FROM}{minute}"));
        let addresses: Vec<String> = addresses.collect();
        let known = addresses.iter().map(|address| {
            let address = address.as_str();
            ("ipv4-addr", address, 95, false, Duration::days(2))
        });
        let known: Vec<_> = known.collect();
        seed_indicators(&self.clickhouse, self.project, self.feed, &known).await
    }

    /// An event of a sign-in that failed `minutes` before the start and came then, as ingest
    /// stores it.
    fn failed(&self, minutes: i64) -> Value {
        let at = self.before_the_start(minutes);
        let address = format!("{FAILED_FROM}{minutes}");
        sign_in_event(self.project, "alice", &address, at, at)
    }

    /// A log line that says `body` and came `minutes` before the start.
    fn line(&self, minutes: i64, body: &str) -> Value {
        let at = self.before_the_start(minutes);
        log_row(self.project, body, at, at)
    }

    /// What came in the minute of one failed sign-in: its event, and the line of one that worked.
    fn came(&self, minutes: i64) -> [(&'static str, Value); 2] {
        let worked = format!(
            "sshd[2210]: Accepted password for bob from {WORKED_FROM}{minutes} port 52314 ssh2"
        );
        [
            (EVENTS, self.failed(minutes)),
            (LOGS, self.line(minutes, &worked)),
        ]
    }

    async fn store(&self, table: &str, row: &Value) -> TestResult {
        let row = format!("{row}\n");
        self.clickhouse
            .insert_json_each_row_bytes(table, row.as_bytes())
            .await?;
        Ok(())
    }

    /// The rule, at `now`, the feed, the scan and the forwarding go on as far as they may.
    async fn read_on(&self, now: DateTime<Utc>) -> TestResult {
        let rules = evaluate_due_detection_rules(&self.deps, now, BUDGET).await?;
        ThreatIntelMatches::new(self.deps.clone())
            .match_due_feeds(BUDGET)
            .await?;
        let logs = scan_logs_for_security_events(&self.deps, BUDGET).await?;
        let sent = forward_security_events(&self.deps, &self.siem, BUDGET).await?;
        let failed = [rules.rules_failed, logs.sources_failed, sent.failed];
        assert_eq!(failed, [0; 3]);
        Ok(())
    }

    /// Up to when each of the four has read.
    async fn places(&self) -> TestResult<[DateTime<Utc>; 4]> {
        let read = r#"
            SELECT "DetectionRule"."lastEvaluatedAt", "ThreatIntelFeed"."lastEvaluatedAt",
                "SecurityLogSource"."cursor"::timestamptz,
                "SecurityEventDestination"."cursor"::timestamptz
            FROM "DetectionRule", "ThreatIntelFeed", "SecurityLogSource", "SecurityEventDestination""#;
        let (rule, feed, logs, siem) = sqlx::query_as(read).fetch_one(&self.pool).await?;
        Ok([rule, feed, logs, siem])
    }

    /// The minutes whose sign-ins each of the four has read, as often as it did.
    async fn have_read(&self) -> TestResult<[Vec<i64>; 4]> {
        let judged = findings_by_message(&self.clickhouse, self.rule).await?;
        let matched = findings(&self.clickhouse, self.project).await?;
        let stored = events_of(&self.clickhouse, self.project).await?;
        let signed_in = stored
            .iter()
            .filter_map(|event| event["principalIp"].as_str());
        Ok([
            numbers_of(FAILED_FROM, judged.iter().map(String::as_str)),
            numbers_of(FAILED_FROM, matched.iter().map(|(value, _)| value.as_str())),
            numbers_of(WORKED_FROM, signed_in),
            numbers_of(FAILED_FROM, self.siem.0.lock().iter().map(String::as_str)),
        ])
    }

    /// Up to when the servers say that all is stored.
    async fn stored_up_to(&self) -> Result<DateTime<Utc>, sqlx::Error> {
        let storing = Storing::read(&self.pool).await?;
        Ok(storing.clock(Utc::now(), Duration::zero()))
    }

    /// A server says that all it received is stored up to `minutes` before now.
    async fn says(&self, server: &str, minutes: i32) -> TestResult {
        let word = r#"
            INSERT INTO "ou_stored_telemetry" ("holder", "stored_up_to", "told_at", "moved_at", "counts_until")
            VALUES ($1, now() - make_interval(mins => $2), now(), NULL, 'infinity')
            ON CONFLICT ("holder") DO UPDATE SET "stored_up_to" = excluded."stored_up_to",
                "told_at" = excluded."told_at", "moved_at" = excluded."told_at""#;
        sqlx::query(word)
            .bind(server)
            .bind(minutes)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// What the pages of the rule and of the feed say of their last run, and whether that of the
    /// logs says that some were left out.
    async fn pages(&self) -> TestResult<(String, String, bool)> {
        let read = r#"
            SELECT coalesce("DetectionRule"."lastError", ''),
                coalesce("ThreatIntelFeed"."lastMatchError", ''),
                coalesce(("SecurityLogSource"."lastScanResult"->>'skippedBacklog')::boolean, false)
            FROM "DetectionRule", "ThreatIntelFeed", "SecurityLogSource""#;
        Ok(sqlx::query_as(read).fetch_one(&self.pool).await?)
    }
}

/// Waits until `is_so` says yes.
async fn until(what: &str, is_so: impl AsyncFn() -> Result<bool, sqlx::Error>) -> TestResult {
    for _ in 0..300 {
        if is_so().await? {
            return Ok(());
        }
        tokio::time::sleep(StdDuration::from_millis(100)).await;
    }
    Err(format!("not within 30 seconds: {what}").into())
}

/// Two servers keep what came since ten and since eight minutes ago, and ClickHouse takes nothing
/// in. Each reader stops before the oldest of it, then before that of the second server, and has
/// read every event and line once in the end.
#[tokio::test]
async fn what_is_stored_late_is_read_once_by_every_reader() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [EVENTS, LOGS, INDICATORS];
    let (_chdb, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let world = World::new(pool, clickhouse).await?;
    let waiting = [10, 9, 8, 7];
    world.knows_the_addresses_of(&waiting).await?;
    // Nothing for the readers. The one part it makes is too many for another.
    let at = world.before_the_start(12);
    let mut worked = sign_in_event(world.project, "bob", "192.0.2.1", at, at);
    worked["statusName"] = Value::from("Success");
    world.store(EVENTS, &worked).await?;
    let healthy = world.line(12, "GET /healthz 200 1ms");
    world.store(LOGS, &healthy).await?;
    for table in [EVENTS, LOGS] {
        let refuse = format!("ALTER TABLE {table}Local MODIFY SETTING max_parts_in_total = 1");
        world.clickhouse.execute(&refuse).await?;
    }

    let folder = tempfile::tempdir()?;
    let mut config = WalBatcherConfig::new(WalConfig::new(folder.path()));
    config.retry_max_delay = StdDuration::from_millis(500);
    let log = Arc::new(WalBatchWriter::open(config)?);
    for minutes in waiting {
        let rows = world.came(minutes).into_iter();
        let batches =
            rows.map(|(table, row)| (table.to_string(), format!("{row}\n").into_bytes(), 1));
        log.commit_request_batches(batches.collect()).await?;
    }
    let received = SystemTime::from(world.before_the_start(10));
    log.wal().received_since(received).await?;
    let (_stop, stopping) = watch::channel(false);
    let flusher = log.spawn_background_flusher(world.clickhouse.clone(), stopping);
    let telling = Telling::of_log(world.pool.clone(), Arc::clone(&log), false);
    let stored_since = async |since: DateTime<Utc>| {
        let stored_up_to = world.stored_up_to().await?;
        Ok::<_, sqlx::Error>(stored_up_to > since)
    };
    let nine_minutes = world.before_the_start(9);
    let is_told = async || stored_since(nine_minutes).await.map(|is_stored| !is_stored);
    until("it is told what waits", is_told).await?;

    world.read_on(Utc::now()).await?;
    assert_eq!(world.have_read().await?, [[0_i64; 0]; 4]);
    let places = world.places().await?;
    let before_the_oldest = world.before_the_start(12)..world.before_the_start(10);
    let have_stopped = places.iter().all(|place| before_the_oldest.contains(place));
    assert!(have_stopped, "{places:?}");

    // The first server stores what it kept. The other one keeps what came since.
    let word = r#"INSERT INTO "ou_stored_telemetry" ("holder", "stored_up_to", "told_at", "counts_until")
                  VALUES ('another', $1, now(), 'infinity')"#;
    let since = world.before_the_start(8) - Duration::seconds(15);
    sqlx::query(word).bind(since).execute(&world.pool).await?;
    for table in [EVENTS, LOGS] {
        let take = format!("ALTER TABLE {table}Local RESET SETTING max_parts_in_total");
        world.clickhouse.execute(&take).await?;
    }
    let is_stored = async || stored_since(nine_minutes).await;
    until("the first server has stored what it kept", is_stored).await?;
    world.read_on(Utc::now()).await?;
    assert_eq!(world.have_read().await?, [[10_i64, 9]; 4]);
    let places = world.places().await?;
    assert!(places.iter().all(|place| *place < since), "{places:?}");

    world.says("another", 0).await?;
    let is_stored = async || stored_since(world.start).await;
    until("all is stored", is_stored).await?;
    world.read_on(Utc::now()).await?;
    assert_eq!(world.have_read().await?, [waiting; 4]);
    world.read_on(Utc::now() + Duration::minutes(2)).await?;
    assert_eq!(world.have_read().await?, [waiting; 4]);
    let (rule, feed, some_logs_left_out) = world.pages().await?;
    assert_eq!((rule.as_str(), feed.as_str()), ("", ""));
    assert!(!some_logs_left_out);
    flusher.abort();
    telling.finish().await;
    Ok(())
}

/// A server that stores nothing more keeps the readers for an hour while another one stores on.
/// Then they go on, and their pages say for a day what they may not have seen.
#[tokio::test]
async fn what_is_never_stored_keeps_no_reader_for_good() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [EVENTS, LOGS, INDICATORS];
    let (_chdb, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let world = World::new(pool, clickhouse).await?;
    world.knows_the_addresses_of(&[10]).await?;
    for (table, row) in world.came(10) {
        world.store(table, &row).await?;
    }
    let before = world.places().await?;
    let stands = r#"INSERT INTO "ou_stored_telemetry" ("holder", "stored_up_to", "told_at", "counts_until")
                    VALUES ('stands', now() - interval '50 minutes', now(), 'infinity')"#;
    sqlx::query(stands).execute(&world.pool).await?;
    // Said twice: the second time it has stored something since.
    for _ in 0..2 {
        world.says("stores", 0).await?;
    }
    world.read_on(Utc::now()).await?;
    assert_eq!(world.have_read().await?, [[0_i64; 0]; 4]);
    assert_eq!(world.places().await?, before);

    let longer = r#"UPDATE "ou_stored_telemetry" SET "stored_up_to" = now() - interval '61 minutes'
                    WHERE "holder" = 'stands'"#;
    sqlx::query(longer).execute(&world.pool).await?;
    world.says("stores", 0).await?;
    world.read_on(Utc::now()).await?;
    assert_eq!(world.have_read().await?, [[10_i64]; 4]);

    // The server is taken away. The pages still say it after the next run.
    sqlx::query(r#"DELETE FROM "ou_stored_telemetry""#)
        .execute(&world.pool)
        .await?;
    let [rule_ran_until, ..] = world.places().await?;
    world.read_on(Utc::now() + Duration::minutes(2)).await?;
    let [rule_runs_until, ..] = world.places().await?;
    assert!(rule_runs_until > rule_ran_until);
    assert_eq!(world.have_read().await?, [[10_i64]; 4]);
    let (rule, feed, some_logs_left_out) = world.pages().await?;
    let since = "every event that arrived between";
    assert!(
        rule.starts_with(&format!("This run did not judge {since}")),
        "{rule}"
    );
    assert!(
        feed.starts_with(&format!("This check did not compare {since}")),
        "{feed}"
    );
    assert!(some_logs_left_out);
    let read =
        r#"SELECT "lastSendResult"->'storedTooLate' IS NOT NULL FROM "SecurityEventDestination""#;
    let is_said: bool = sqlx::query_scalar(read).fetch_one(&world.pool).await?;
    assert!(is_said);
    Ok(())
}

/// A project turns its logs and its SIEM on while a server has not stored for some minutes. What
/// arrived before is not for them, so their pages say nothing of it. Of what arrived since they say
/// what they went on without.
#[tokio::test]
async fn what_is_turned_on_says_nothing_of_the_time_before() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [EVENTS, LOGS, INDICATORS];
    let (_chdb, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let world = World::new(pool, clickhouse).await?;
    // Both were off for three hours before: the logs are read from then on, and the SIEM, whose
    // events were sent up to when it was turned off, says when that was.
    let turn_on = async |minutes: i64| {
        let on_again = Utc::now() - Duration::minutes(minutes);
        let off = on_again - Duration::hours(3);
        sqlx::query(r#"UPDATE "SecurityLogSource" SET "cursor" = $1"#)
            .bind(iso(on_again))
            .execute(&world.pool)
            .await?;
        sqlx::query(
            r#"UPDATE "SecurityEventDestination" SET "cursor" = $1, "lastSendResult" = $2"#,
        )
        .bind(iso(off))
        .bind(json!({ "turnedOff": [{ "from": iso(off), "to": iso(on_again) }] }))
        .execute(&world.pool)
        .await?;
        Ok::<_, sqlx::Error>(iso(on_again))
    };
    // From when on each says that something was left out: nothing when it says nothing.
    let said = async || {
        let read = r#"
            SELECT coalesce("SecurityLogSource"."lastScanResult"->>'skippedFrom', ''),
                coalesce("SecurityEventDestination"."lastSendResult"->'storedTooLate'->>'arrivedFrom', '')
            FROM "SecurityLogSource", "SecurityEventDestination""#;
        sqlx::query_as::<_, (String, String)>(read)
            .fetch_one(&world.pool)
            .await
    };
    let nothing = || (String::new(), String::new());

    world.says("stands", 10).await?;
    turn_on(0).await?;
    for _ in 0..2 {
        world.read_on(Utc::now()).await?;
        assert_eq!(said().await?, nothing());
    }

    // It has not stored for an hour, while another one stores. They were turned on again five
    // minutes ago, and go on.
    let longer = r#"UPDATE "ou_stored_telemetry" SET "stored_up_to" = now() - interval '61 minutes'
                    WHERE "holder" = 'stands'"#;
    sqlx::query(longer).execute(&world.pool).await?;
    for _ in 0..2 {
        world.says("stores", 0).await?;
    }
    let on_again: DateTime<Utc> = turn_on(5).await?.parse()?;
    for _ in 0..2 {
        world.read_on(Utc::now()).await?;
        let (logs, siem) = said().await?;
        assert_eq!(logs.parse::<DateTime<Utc>>()?, on_again);
        assert_eq!(siem.parse::<DateTime<Utc>>()?, on_again);
    }
    Ok(())
}

/// A feed goes by when events came, not by when they happened, and one check that failed is made
/// again over the same events.
#[tokio::test]
async fn a_feed_compares_what_came_since_its_last_check_that_worked() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = [EVENTS, LOGS, INDICATORS];
    let (_chdb, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let world = World::new(pool, clickhouse).await?;
    world.knows_the_addresses_of(&[10, 200]).await?;
    world.store(EVENTS, &world.failed(10)).await?;
    let happened = world.before_the_start(200);
    let address = format!("{FAILED_FROM}200");
    let came = world.before_the_start(9);
    let late = sign_in_event(world.project, "carol", &address, happened, came);
    world.store(EVENTS, &late).await?;

    let feeds = ThreatIntelMatches::new(world.deps.clone());
    let away = format!("RENAME TABLE {INDICATORS} TO Away");
    world.clickhouse.execute(&away).await?;
    let before = world.places().await?;
    let (_, _, found) = feeds.match_due_feeds(BUDGET).await?;
    assert_eq!(found.total_matches, 0);
    assert_eq!(world.places().await?, before);
    let (_, why, _) = world.pages().await?;
    assert_ne!(why, "");

    let back = format!("RENAME TABLE Away TO {INDICATORS}");
    world.clickhouse.execute(&back).await?;
    for _ in 0..2 {
        feeds.match_due_feeds(BUDGET).await?;
        let [_, matched, _, _] = world.have_read().await?;
        assert_eq!(matched, [200_i64, 10]);
    }
    let (_, why, _) = world.pages().await?;
    assert_eq!(why, "");
    Ok(())
}
