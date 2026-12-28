//! Whose turn it is in the pipelines that read a project's security data (#17337), on the test
//! PostgreSQL and Valkey. A server of the tests' own answers for ClickHouse: that nothing is
//! there.

use crate::common::TestResult;
use crate::detection_rule_turns_pg::deps_with;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_domain_platform::security_data_arrivals::SecurityDataArrivals;
use ou_domain_platform::security_event_forward::forward_security_events;
use ou_domain_platform::security_event_forward::send::{
    DestinationAnswer, DestinationRequest, DestinationTransport,
};
use ou_domain_platform::security_log_scan::scan_logs_for_security_events;
use ou_domain_platform::security_telemetry_scan::scan_telemetry_for_security_events;
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::threat_intel::matcher::ThreatIntelMatches;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::sleep;
use url::Url;
use uuid::Uuid;

const A_ROUND: Duration = Duration::from_secs(300);
/// How long the notes of these tests stay in Valkey.
const KEPT: Duration = Duration::from_secs(600);
/// What a project can turn on, and the table its data arrives in.
const TURNED_ON: [(&str, &str); 7] = [
    ("logs", "LogItemV3"),
    ("traces", "SpanItemV3"),
    ("network-flows", "NetworkFlowV1"),
    ("audit-log", "AuditLogV2"),
    ("rum-sessions", "RumSessionV1"),
    ("siem", "SecurityEventItemV1"),
    ("feed", "SecurityEventItemV1"),
];
/// Where the last turn of what is turned on is kept, and how many seconds before it at most: a
/// feed keeps up to when the events came that its check read.
const LAST_TURNS: [(&str, &str, i64); 4] = [
    ("SecurityLogSource", "lastScannedAt", 0),
    ("SecurityTelemetrySource", "lastScannedAt", 0),
    ("SecurityEventDestination", "lastAttemptAt", 0),
    ("ThreatIntelFeed", "lastEvaluatedAt", 31),
];

fn ago(seconds: i64) -> DateTime<Utc> {
    Utc::now() - TimeDelta::seconds(seconds)
}

/// The test Valkey, where arrivals are noted since an hour ago.
async fn valkey(url: &str) -> TestResult<Arc<ValkeyCacheBackend>> {
    let valkey = ValkeyCacheBackend::connect(url).await?;
    let since = ago(3600).timestamp_millis();
    for (_, table) in TURNED_ON {
        let key = format!("security-data-arrivals:{table}");
        let somebody = [Uuid::new_v4().to_string()];
        valkey.note_latest(&key, &somebody, since, KEPT).await?;
    }
    Ok(Arc::new(valkey))
}

/// The test Valkey behind a relay that has closed every connection and takes no other.
async fn valkey_that_went_away(url: &str) -> TestResult<Arc<ValkeyCacheBackend>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mut through = Url::parse(url)?;
    let host = through.host_str().ok_or("the URL names no server")?;
    let address = format!("{host}:{}", through.port().unwrap_or(6379));
    through.set_host(Some("127.0.0.1"))?;
    through
        .set_port(Some(listener.local_addr()?.port()))
        .map_err(|()| "the URL takes no port")?;
    let relay = tokio::spawn(async move {
        let mut passing = JoinSet::new();
        while let Ok((mut near, _)) = listener.accept().await {
            let address = address.clone();
            passing.spawn(async move {
                let mut far = TcpStream::connect(address).await?;
                copy_bidirectional(&mut near, &mut far).await
            });
        }
    });
    let valkey = ValkeyCacheBackend::connect(through.as_str()).await?;
    relay.abort();
    Ok(Arc::new(valkey))
}

/// A new project that turned `what` on. A turn a minute ago read what had arrived up to seven and a
/// half minutes ago: the next whole window of five minutes, as some data is read in, waits.
async fn turn_on(pool: &PgPool, what: &str) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    ensure_project(pool, project).await?;
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let (cursor, last_turn) = (iso(ago(450)), iso(ago(60)));
    let (table, columns, values) = match what {
        "logs" => (
            "SecurityLogSource",
            r#""cursor", "lastScannedAt""#,
            format!("'{cursor}', '{last_turn}'"),
        ),
        "siem" => (
            "SecurityEventDestination",
            r#""name", "provider", "config", "secrets", "cursor", "lastAttemptAt""#,
            format!(
                r#"'SIEM', 'splunk', '{{"hecUrl":"https://siem.example.com:8088"}}',
                   '{{"hecToken":"made-up"}}', '{cursor}', '{last_turn}'"#
            ),
        ),
        "feed" => (
            "ThreatIntelFeed",
            r#""name", "feedType", "listUrl", "lastEvaluatedAt""#,
            format!("'Bad', 'list', 'https://lists.example.com/bad.txt', '{last_turn}'"),
        ),
        kind => (
            "SecurityTelemetrySource",
            r#""kind", "cursor", "lastScannedAt""#,
            format!("'{kind}', '{cursor}', '{last_turn}'"),
        ),
    };
    let insert = format!(
        r#"INSERT INTO "{table}" ("_id", "version", "projectId", "isEnabled",
               "createdByActorType", {columns})
           VALUES (gen_random_uuid(), 1, '{project}', true, 'System', {values})"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(insert))
        .execute(pool)
        .await?;
    Ok(project)
}

/// Makes `at` the last turn of everything that is turned on.
async fn last_turn_was(pool: &PgPool, at: DateTime<Utc>) -> TestResult {
    for (table, column, _) in LAST_TURNS {
        let update = format!(r#"UPDATE "{table}" SET "{column}" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(update))
            .bind(at)
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// The projects that had a turn since `since`.
async fn had_a_turn(pool: &PgPool, since: DateTime<Utc>) -> TestResult<BTreeSet<Uuid>> {
    let mut projects = BTreeSet::new();
    for (table, column, seconds) in LAST_TURNS {
        let read = format!(r#"SELECT "projectId" FROM "{table}" WHERE "{column}" >= $1"#);
        let of_the_table: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(read))
            .bind(since - TimeDelta::seconds(seconds))
            .fetch_all(pool)
            .await?;
        projects.extend(of_the_table);
    }
    Ok(projects)
}

/// A SIEM nothing is sent to.
#[derive(Debug)]
struct NothingIsSent;

#[async_trait]
impl DestinationTransport for NothingIsSent {
    async fn post(&self, _: DestinationRequest) -> Result<DestinationAnswer, String> {
        Err("there is no event to send".to_string())
    }
}

/// A round of every pipeline. Returns the projects that had a turn.
async fn a_round(deps: &ExecutorDeps) -> TestResult<BTreeSet<Uuid>> {
    let began = Utc::now();
    let logs = scan_logs_for_security_events(deps, A_ROUND).await?;
    let telemetry = scan_telemetry_for_security_events(deps, A_ROUND).await?;
    let sent = forward_security_events(deps, &NothingIsSent, A_ROUND).await?;
    ThreatIntelMatches::new(deps.clone())
        .match_due_feeds(A_ROUND)
        .await?;
    let failed = [logs.sources_failed, telemetry.sources_failed, sent.failed];
    assert_eq!(failed, [0; 3]);
    had_a_turn(&deps.pool, began).await
}

/// Two projects for each thing a project can turn on, both looked at a minute ago. Then the data
/// it reads arrives for one, and all the other data for the other.
#[tokio::test]
async fn a_project_has_its_turn_when_its_data_arrived_or_its_last_is_five_minutes_old() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let url = ou_testkit::or_skip!(ou_testkit::service_url("OU_TEST_VALKEY_URL")?);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let alone = {
        let asked = Arc::clone(&asked);
        deps_with(&pool, move |query| {
            asked.lock().push(query);
            async {}
        })
        .await?
    };
    let valkey = valkey(&url).await?;
    let deps = alone.clone().with_valkey(Arc::clone(&valkey));

    let arrivals = SecurityDataArrivals::new(valkey);
    let row = |project: Uuid| json!({ "projectId": project, "body": "x" }).to_string();
    let (mut busy, mut idle) = (BTreeSet::new(), BTreeSet::new());
    for (what, table) in TURNED_ON {
        let (gets_it, gets_the_others) = (turn_on(&pool, what).await?, turn_on(&pool, what).await?);
        arrivals.note(table, row(gets_it).as_bytes());
        for (_, other) in TURNED_ON.iter().filter(|(_, other)| *other != table) {
            // As the server of a cluster names its own part of the table.
            let other = format!("oneuptime.{other}Local");
            arrivals.note(&other, row(gets_the_others).as_bytes());
        }
        busy.insert(gets_it);
        idle.insert(gets_the_others);
    }
    arrivals.write().await;
    assert_eq!(a_round(&deps).await?, busy);
    let asked = std::mem::take(&mut *asked.lock());
    let is_asked_for = |project: &Uuid| {
        let id = project.to_string();
        asked.iter().any(|query| query.contains(&id))
    };
    assert!(busy.iter().all(is_asked_for), "{asked:?}");
    assert!(!idle.iter().any(is_asked_for), "{asked:?}");

    let everybody: BTreeSet<Uuid> = busy.union(&idle).copied().collect();
    last_turn_was(&pool, ago(5 * 60)).await?;
    assert_eq!(a_round(&deps).await?, everybody);

    // Where nobody can tell what arrived, everybody has a turn every minute.
    last_turn_was(&pool, ago(60)).await?;
    assert_eq!(a_round(&alone).await?, everybody);
    last_turn_was(&pool, ago(60)).await?;
    let away = alone.with_valkey(valkey_that_went_away(&url).await?);
    assert_eq!(a_round(&away).await?, everybody);
    Ok(())
}

/// ClickHouse does not answer for the project that has waited longest until the logs of the 20
/// others are scanned.
#[tokio::test]
async fn a_scan_that_waits_holds_up_only_its_own_project() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let slow = turn_on(&pool, "logs").await?;
    last_turn_was(&pool, ago(3600)).await?;
    let mut others = BTreeSet::new();
    for _ in 0..20 {
        others.insert(turn_on(&pool, "logs").await?);
    }
    let (others_scanned, answers) = watch::channel(false);
    let deps = deps_with(&pool, move |query| {
        let mut answers = answers.clone();
        async move {
            if query.contains(&slow.to_string()) {
                let _ = answers.wait_for(|others_scanned| *others_scanned).await;
            }
        }
    })
    .await?;

    let began = Utc::now();
    let round = scan_logs_for_security_events(&deps, A_ROUND);
    let meanwhile = async {
        let mut scanned = BTreeSet::new();
        for _ in 0..500 {
            scanned = had_a_turn(&pool, began).await?;
            if scanned == others {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
        others_scanned.send(true)?;
        TestResult::Ok(scanned)
    };
    let (summary, meanwhile) = tokio::join!(round, meanwhile);
    assert_eq!(meanwhile?, others);
    assert_eq!(summary?.sources_scanned, 21);
    Ok(())
}

/// A round used to read the first thousand.
#[tokio::test]
async fn a_round_reaches_every_project_however_many_there_are() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::raw_sql(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           SELECT gen_random_uuid(), 1, 'Project', 'project-' || number
           FROM generate_series(1, 1001) AS number;
           INSERT INTO "SecurityLogSource" ("version", "projectId", "isEnabled",
               "createdByActorType")
           SELECT 1, "_id", true, 'System' FROM "Project";
           INSERT INTO "SecurityEventDestination" ("version", "projectId", "isEnabled",
               "createdByActorType", "name", "provider", "config", "secrets")
           SELECT 1, "_id", true, 'System', 'SIEM', 'splunk',
               '{"hecUrl":"https://siem.example.com:8088"}', '{"hecToken":"made-up"}'
           FROM "Project";"#,
    )
    .execute(&pool)
    .await?;
    let deps = deps_with(&pool, |_| async {}).await?;
    let logs = scan_logs_for_security_events(&deps, A_ROUND).await?;
    assert_eq!((logs.sources_scanned, logs.sources_failed), (1001, 0));
    let sent = forward_security_events(&deps, &NothingIsSent, A_ROUND).await?;
    assert_eq!((sent.destinations, sent.failed), (1001, 0));
    Ok(())
}
