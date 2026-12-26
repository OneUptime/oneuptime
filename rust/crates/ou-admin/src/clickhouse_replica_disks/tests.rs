use std::sync::Arc;

use axum::http::{StatusCode, Uri};
use axum::Router;
use chrono::Utc;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::ReplicaDisk;
use crate::health_findings::PgInstallationHealthFindings;
use crate::instance_capacity_read::read_clickhouse_disks;
use crate::status_health::InstallationHealthLevel;
use crate::support_bundle_probes::clickhouse_stats;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// Where the three replicas of a cluster are.
const HOSTS: &[&str] = &[
    "clickhouse-0.clickhouse.example.com",
    "clickhouse-1.clickhouse.example.com",
    "clickhouse-2.clickhouse.example.com",
];

/// A ClickHouse that is no cluster.
const NO_CLUSTER: &[&str] = &[];

/// How a replica calls itself, and how many of its 100 GB are free: none while it does not answer.
type Replica = (&'static str, Option<u64>);

const ALL_ANSWER: &[Replica] = &[
    ("clickhouse-0", Some(60)),
    ("clickhouse-1", Some(50)),
    ("clickhouse-2", Some(4)),
];
const ONE_IS_AWAY: &[Replica] = &[
    ("clickhouse-0", Some(60)),
    ("clickhouse-1", None),
    ("clickhouse-2", Some(4)),
];

/// A ClickHouse server: the first of `replicas`, which its cluster has at `hosts`.
#[derive(Clone, Copy)]
struct Server {
    hosts: &'static [&'static str],
    replicas: &'static [Replica],
    /// Its user may not ask other servers.
    asks_no_others: bool,
}

impl Server {
    fn answer(&self, uri: &Uri, sql: &str) -> (StatusCode, String) {
        let disk = |(number, replica): (usize, &Replica)| {
            let gigabytes = |count: u64| (count * 1_000_000_000).to_string();
            let free = replica.1?;
            Some(json!({
                "shard_num": number + 1, "host": replica.0, "name": "default",
                "disk_name": "default", "path": "/var/lib/clickhouse/",
                "free_space": gigabytes(free), "unreserved_space": gigabytes(free),
                "total_space": gigabytes(100), "is_local_writable": 1,
            }))
        };
        let disks: Vec<Value> = self.replicas.iter().enumerate().filter_map(disk).collect();
        let hosts = self.hosts.iter().map(|host| json!({ "host_name": host }));
        let is_across = sql.contains("clusterAllReplicas(");
        let skips = uri
            .query()
            .is_some_and(|query| query.contains("skip_unavailable_shards=1"));
        let rows: Vec<Value> = if sql.contains("system.clusters") {
            hosts.collect()
        } else if !sql.contains("system.disks") {
            Vec::new()
        } else if !is_across {
            disks.into_iter().take(1).collect()
        } else if self.asks_no_others {
            // Its word "cluster" does not say that there is none.
            let refused = "Code: 516. DB::Exception: clickhouse-1.clickhouse.svc.cluster.local: Authentication failed. (AUTHENTICATION_FAILED)";
            return (StatusCode::FORBIDDEN, refused.to_string());
        } else if disks.len() < self.replicas.len() && !skips {
            let refused = "Code: 279. DB::NetException: All connection tries failed. (ALL_CONNECTION_TRIES_FAILED)";
            return (StatusCode::INTERNAL_SERVER_ERROR, refused.to_string());
        } else {
            disks
        };
        let lines = rows.iter().map(|row| format!("{row}\n")).collect();
        (StatusCode::OK, lines)
    }

    async fn start(
        self,
    ) -> Result<Arc<ClickHouseClient>, Box<dyn std::error::Error + Send + Sync>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let answer = move |uri: Uri, sql: String| async move { self.answer(&uri, &sql) };
        tokio::spawn(async move {
            let _ = axum::serve(listener, Router::new().fallback(answer)).await;
        });
        Ok(Arc::new(ClickHouseClient::new(ClickHouseConfig::new(url))?))
    }
}

/// A replica that is away hides its own disks alone, and the ClickHouse page names it.
#[tokio::test]
async fn the_page_shows_the_disks_of_the_replicas_that_answer_and_names_the_others() -> TestResult {
    let addresses: &[&str] = &["10.0.0.1", "10.0.0.2", "10.0.0.3"];
    let one_machine: &[&str] = &["server.example.com", "server.example.com"];
    let on_one_machine: &[Replica] = &[("server", Some(60)), ("server", Some(50))];
    for (hosts, replicas, asks_no_others, shown, unanswered) in [
        (HOSTS, ALL_ANSWER, false, vec![60, 50, 4], json!([])),
        (HOSTS, ONE_IS_AWAY, false, vec![60, 4], json!([HOSTS[1]])),
        // What the replicas call themselves does not tell which is away.
        (
            addresses,
            ONE_IS_AWAY,
            false,
            vec![60, 4],
            json!(["1 of 3 replicas"]),
        ),
        (one_machine, on_one_machine, false, vec![60, 50], json!([])),
        // No cluster, or no way to ask it: the server asked.
        (NO_CLUSTER, ALL_ANSWER, false, vec![60], json!([])),
        (HOSTS, ALL_ANSWER, true, vec![60], json!([])),
    ] {
        let server = Server {
            hosts,
            replicas,
            asks_no_others,
        };
        let client = server.start().await?;
        let page = clickhouse_stats(Some(&client), None, "oneuptime", Utc::now()).await;
        let free: Vec<u64> = page["diskByNode"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|disk| Some(disk["freeInBytes"].as_u64()? / 1_000_000_000))
            .collect();
        assert_eq!(free, shown, "{page}");
        assert_eq!(page["unansweredReplicas"], unanswered, "{page}");
    }
    Ok(())
}

/// OneUptime Health judges the disks of every replica that answers, and says what it could not
/// check, with what to do about it.
#[tokio::test]
async fn health_judges_the_disks_that_answer_and_says_which_replica_does_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let look_at_replicas =
        "Check that every ClickHouse replica is running, and read its log for the reason.";
    let look_at_log = "Read the app's log for the reason, then check again.";
    for (hosts, replicas, asks_no_others, short_of_room, unchecked) in [
        (HOSTS, ALL_ANSWER, false, Some("clickhouse-2 default"), None),
        (
            HOSTS,
            ONE_IS_AWAY,
            false,
            Some("clickhouse-2 default"),
            Some((
                "Could not be checked on clickhouse-1.clickhouse.example.com, which did not answer.",
                look_at_replicas,
            )),
        ),
        (NO_CLUSTER, ALL_ANSWER, false, None, None),
        (
            HOSTS,
            ALL_ANSWER,
            true,
            None,
            Some(("Could not be checked: ", look_at_log)),
        ),
    ] {
        let server = Server {
            hosts,
            replicas,
            asks_no_others,
        };
        let report = PgInstallationHealthFindings::new(pool.clone())
            .with_clickhouse(server.start().await?)
            .with_clickhouse_cluster("oneuptime")
            .evaluate_detailed()
            .await;
        let found = |id: &str| report.findings.iter().find(|finding| finding.id == id);
        let disk = found("clickhouse-disk").and_then(|finding| finding.values.get("disk"));
        assert_eq!(disk.map(String::as_str), short_of_room);

        let gap = found("unchecked-clickhouse-disk");
        assert_eq!(gap.is_some(), unchecked.is_some(), "{gap:?}");
        let is_checked = report.checked.iter().any(|check| check == "clickhouse-disk");
        assert_eq!(is_checked, unchecked.is_none());
        if let (Some(gap), Some((sentence, fix))) = (gap, unchecked) {
            assert_eq!(gap.level, InstallationHealthLevel::Warn);
            assert!(gap.sentence.starts_with(sentence), "{}", gap.sentence);
            assert_eq!(gap.fix_sentence.as_deref(), Some(fix));
        }
    }
    Ok(())
}

/// The capacity limits and the messages to master admins get the disks of every replica that
/// answers, with word of one that does not, and never those of one server as if they were all.
#[tokio::test]
async fn the_limits_are_judged_on_the_disks_of_every_replica_that_answers() -> TestResult {
    for (hosts, replicas, asks_no_others, expected) in [
        (HOSTS, ALL_ANSWER, false, Some((3, false))),
        (HOSTS, ONE_IS_AWAY, false, Some((2, true))),
        (NO_CLUSTER, ALL_ANSWER, false, Some((1, false))),
        (HOSTS, ALL_ANSWER, true, None),
    ] {
        let server = Server {
            hosts,
            replicas,
            asks_no_others,
        };
        let client = server.start().await?;
        let disks = read_clickhouse_disks(&client, "oneuptime").await;
        let read = disks.map(|disks| (disks.readings.len(), disks.is_partial));
        assert_eq!(read, expected);
    }
    Ok(())
}

/// ClickHouse gives a large number as text, and what is neither is refused.
#[test]
fn a_disk_is_read_from_numbers_and_from_text() -> TestResult {
    let disk = |free: Value| {
        serde_json::from_value::<ReplicaDisk>(json!({
            "shard_num": 1, "host": "clickhouse-0", "disk_name": "default", "path": "/",
            "free_space": free, "unreserved_space": 40, "total_space": 100,
            "is_local_writable": 1,
        }))
    };
    assert_eq!(disk(json!("40"))?.free_space, 40.0);
    assert_eq!(disk(json!(40))?.free_space, 40.0);
    assert!(disk(json!(true)).is_err());
    Ok(())
}
