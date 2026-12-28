//! ClickHouse's disks as OneUptime Health, the capacity limits, the messages to master admins and
//! the support bundle read them: those of every replica that answers, and which replicas do not
//! (`getClickhouseDiskSnapshotsOfAnsweringReplicas`). One that is away hides its own disks alone.
//!
//! Not for what prunes telemetry: that asks every replica, and does nothing on a part of the
//! cluster's view.

use std::collections::HashSet;

use ou_db_ch::diagnostics::normalize_host_label;
use ou_db_ch::{quote_clickhouse_string, ClickHouseClient, ClickHouseError};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

#[cfg(test)]
mod tests;

/// The seconds ClickHouse has for each read.
const READ_SECONDS: u64 = 10;

/// One disk of a replica.
#[derive(Debug, Deserialize)]
pub(crate) struct ReplicaDisk {
    /// The replica's number: ClickHouse counts each as a shard of its own here.
    #[serde(deserialize_with = "number")]
    pub(crate) shard_num: f64,
    #[serde(default)]
    pub(crate) host: String,
    #[serde(default)]
    pub(crate) disk_name: String,
    #[serde(default)]
    pub(crate) path: String,
    #[serde(deserialize_with = "number")]
    pub(crate) free_space: f64,
    #[serde(deserialize_with = "number")]
    pub(crate) unreserved_space: f64,
    #[serde(deserialize_with = "number")]
    pub(crate) total_space: f64,
    #[serde(deserialize_with = "number")]
    is_local_writable: f64,
}

/// What the replicas answered about their disks.
#[derive(Debug)]
pub(crate) struct ReplicaDisks {
    /// The writable local disks of those that answered.
    pub(crate) disks: Vec<ReplicaDisk>,
    /// Those that did not, by host. Where the hosts that did do not tell which, how many of how
    /// many: "1 of 3 replicas".
    pub(crate) unanswered: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ConfiguredReplica {
    #[serde(default)]
    host_name: String,
}

/// A ClickHouse number, which JSON gives as a string for 64-bit integers.
fn number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Number(number) => Ok(number.as_f64().unwrap_or(0.0)),
        Value::String(text) => text.trim().parse().map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom("not a number")),
    }
}

/// The SQL of every disk of `source`, whose replicas `shard_num` tells apart.
fn disks_sql(shard_num: &str, source: &str) -> String {
    format!(
        "SELECT {shard_num} AS shard_num, hostName() AS host, name AS disk_name, path, free_space, \
         unreserved_space, total_space, (total_space > 0 AND is_remote = 0 AND is_read_only = 0 \
         AND is_broken = 0) AS is_local_writable FROM {source} \
         ORDER BY shard_num ASC, host ASC, disk_name ASC"
    )
}

/// The disks of the replicas of `cluster` that answer. A ClickHouse without that cluster is the
/// server asked.
pub(crate) async fn read_replica_disks(
    client: &ClickHouseClient,
    cluster: &str,
) -> Result<ReplicaDisks, ClickHouseError> {
    let cluster = quote_clickhouse_string(cluster);
    let configured: Vec<ConfiguredReplica> = client
        .query_readonly_json_rows(
            &format!(
                "SELECT host_name FROM system.clusters WHERE cluster = {cluster} \
                 ORDER BY shard_num ASC, replica_num ASC"
            ),
            READ_SECONDS,
        )
        .await?;
    if configured.is_empty() {
        return read_disks_of_server_asked(client).await;
    }
    let across = format!("clusterAllReplicas({cluster}, system.disks)");
    let rows: Vec<ReplicaDisk> = client
        .query_readonly_json_rows_with(
            &disks_sql("_shard_num", &across),
            READ_SECONDS,
            &[("skip_unavailable_shards", "1")],
        )
        .await?;
    // A replica answered when any of its disks is listed, also one that is not judged.
    let hosts: Vec<String> = configured
        .into_iter()
        .map(|replica| replica.host_name)
        .collect();
    Ok(ReplicaDisks {
        unanswered: unanswered_replicas(&hosts, &rows),
        disks: writable(rows),
    })
}

/// The disks of the server asked alone.
pub(crate) async fn read_disks_of_server_asked(
    client: &ClickHouseClient,
) -> Result<ReplicaDisks, ClickHouseError> {
    let rows: Vec<ReplicaDisk> = client
        .query_readonly_json_rows(&disks_sql("1", "system.disks"), READ_SECONDS)
        .await?;
    Ok(ReplicaDisks {
        disks: writable(rows),
        unanswered: Vec::new(),
    })
}

fn writable(mut rows: Vec<ReplicaDisk>) -> Vec<ReplicaDisk> {
    rows.retain(|disk| disk.is_local_writable == 1.0);
    rows
}

/// Which of the replicas set up at `hosts` have no disk among `rows`.
fn unanswered_replicas(hosts: &[String], rows: &[ReplicaDisk]) -> Vec<String> {
    let answered: HashSet<String> = rows
        .iter()
        .map(|disk| normalize_host_label(&disk.host))
        .collect();
    // Those on one machine call themselves the same, but have a number each.
    let numbers: HashSet<u64> = rows.iter().map(|disk| disk.shard_num as u64).collect();
    let missing = hosts
        .len()
        .saturating_sub(answered.len().max(numbers.len()));
    if missing == 0 {
        return Vec::new();
    }
    let unanswered: Vec<String> = hosts
        .iter()
        .filter(|host| !answered.contains(&normalize_host_label(host)))
        .cloned()
        .collect();
    if unanswered.len() == missing {
        unanswered
    } else {
        vec![format!("{missing} of {} replicas", hosts.len())]
    }
}
