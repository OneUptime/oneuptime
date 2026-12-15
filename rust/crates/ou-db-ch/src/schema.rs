//! The ClickHouse tables and materialized views the Node release's migrate
//! job creates, applied by this release.
//!
//! `baseline/schema.sql` holds them as ClickHouse prints them (`SHOW CREATE`),
//! written by `Scripts/RustCodegen/GenerateDatabaseBaseline.js` from a real
//! run of the Node migrate job: the storage tables, then the Distributed
//! tables over them, then the materialized views, each after an
//! `-- ou:statement <name>` line. Their database and cluster are written
//! `__OU_DATABASE__` and `__OU_CLUSTER__`, which `CLICKHOUSE_DATABASE` and
//! `CLICKHOUSE_CLUSTER_NAME` fill in.
//!
//! Every install runs ClickHouse as a cluster (one node with an embedded
//! Keeper by default, `Clickhouse/config.d/cluster.xml`), and the Node release
//! creates everything `ON CLUSTER`, as this does; a ClickHouse without the
//! cluster is refused, as the Node release refuses it.
//!
//! A table that exists is left as it is, and then has to have every column
//! the baseline gives it: one that lacks some was last migrated by an older
//! release, which the Node release's migrate job brings up to date.

use crate::client::{ClickHouseClient, ClickHouseError};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

const BASELINE_SQL: &str = include_str!("../baseline/schema.sql");
const STATEMENT_MARKER: &str = "-- ou:statement ";
const DATABASE_PLACEHOLDER: &str = "__OU_DATABASE__";
const CLUSTER_PLACEHOLDER: &str = "__OU_CLUSTER__";
const DISTRIBUTED_ENGINE: &str = "ENGINE = Distributed(";

/// What a baseline statement creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObjectKind {
    /// A table: a storage table, or a Distributed table over one.
    Table,
    /// A materialized view.
    MaterializedView,
}

/// One table or materialized view of the baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineObject {
    name: String,
    kind: ObjectKind,
    columns: Vec<String>,
    statement: String,
}

impl BaselineObject {
    /// Its name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it is.
    pub fn kind(&self) -> ObjectKind {
        self.kind
    }

    /// Its columns.
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// Its statement as the baseline holds it, placeholders and all.
    pub fn statement(&self) -> &str {
        &self.statement
    }
}

/// The ClickHouse baseline: every table and materialized view, in the order
/// they are created.
#[derive(Debug, Clone)]
pub struct ClickHouseBaseline {
    objects: Vec<BaselineObject>,
}

impl ClickHouseBaseline {
    /// The baseline built into this release.
    pub fn embedded() -> Result<&'static ClickHouseBaseline, ClickHouseError> {
        static EMBEDDED: OnceLock<Result<ClickHouseBaseline, String>> = OnceLock::new();
        EMBEDDED
            .get_or_init(|| ClickHouseBaseline::read(BASELINE_SQL))
            .as_ref()
            .map_err(String::clone)
            .map_err(ClickHouseError::Schema)
    }

    /// Reads a baseline written as `baseline/schema.sql` is.
    pub fn parse(text: &str) -> Result<Self, ClickHouseError> {
        Self::read(text).map_err(ClickHouseError::Schema)
    }

    /// `parse`, with the reason a baseline is broken as text.
    fn read(text: &str) -> Result<Self, String> {
        let mut objects: Vec<BaselineObject> = Vec::new();
        let mut names = BTreeSet::new();
        let mut current: Option<(String, Vec<&str>)> = None;
        for line in text.lines() {
            if let Some(name) = line.strip_prefix(STATEMENT_MARKER) {
                if let Some((name, lines)) = current.take() {
                    objects.push(object(name, &lines)?);
                }
                if !names.insert(name.trim().to_string()) {
                    return Err(invalid(format!("{} is created twice", name.trim())));
                }
                current = Some((name.trim().to_string(), Vec::new()));
            } else if let Some((_, lines)) = current.as_mut() {
                lines.push(line);
            }
        }
        if let Some((name, lines)) = current.take() {
            objects.push(object(name, &lines)?);
        }
        if objects.is_empty() {
            return Err(invalid("it creates nothing".to_string()));
        }
        Ok(Self { objects })
    }

    /// Its tables and materialized views, in the order they are created.
    pub fn objects(&self) -> &[BaselineObject] {
        &self.objects
    }
}

fn invalid(reason: String) -> String {
    format!("the baseline is broken: {reason}")
}

fn object(name: String, lines: &[&str]) -> Result<BaselineObject, String> {
    let statement = lines.join("\n").trim().to_string();
    let table_head = format!("CREATE TABLE {DATABASE_PLACEHOLDER}.{name}");
    let view_head = format!("CREATE MATERIALIZED VIEW {DATABASE_PLACEHOLDER}.{name} ");
    let kind = if statement.starts_with(&format!("{table_head}\n")) {
        ObjectKind::Table
    } else if statement.starts_with(&view_head) {
        ObjectKind::MaterializedView
    } else {
        return Err(invalid(format!(
            "the statement for {name} does not create {DATABASE_PLACEHOLDER}.{name}"
        )));
    };
    // A column line, as SHOW CREATE prints it: four spaces, then the quoted name.
    let columns = statement
        .lines()
        .filter_map(|line| line.strip_prefix("    `"))
        .filter_map(|rest| rest.split_once('`').map(|(column, _)| column.to_string()))
        .collect::<Vec<_>>();
    if columns.is_empty() {
        return Err(invalid(format!("{name} has no columns")));
    }
    Ok(BaselineObject {
        name,
        kind,
        columns,
        statement,
    })
}

/// Where the baseline goes: `CLICKHOUSE_DATABASE`, `CLICKHOUSE_CLUSTER_NAME`
/// and `CLICKHOUSE_SHARDING_KEY`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterTarget {
    database: String,
    cluster: String,
    sharding_key: Option<String>,
}

impl ClusterTarget {
    /// The database `database` on the cluster `cluster`, each table sharded
    /// by its own key unless `sharding_key` replaces them all.
    pub fn new(
        database: &str,
        cluster: &str,
        sharding_key: Option<&str>,
    ) -> Result<Self, ClickHouseError> {
        let database = database.trim();
        let cluster = cluster.trim();
        let plain = |text: &str, extra: &[char]| {
            !text.is_empty()
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || extra.contains(&c))
        };
        if !plain(database, &[]) {
            return Err(ClickHouseError::Schema(format!(
                "CLICKHOUSE_DATABASE must be letters, digits and underscores, not {database:?}"
            )));
        }
        if !plain(cluster, &['-', '.']) {
            return Err(ClickHouseError::Schema(format!(
                "CLICKHOUSE_CLUSTER_NAME must be letters, digits, '_', '-' and '.', not {cluster:?}"
            )));
        }
        Ok(Self {
            database: database.to_string(),
            cluster: cluster.to_string(),
            sharding_key: sharding_key
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map(str::to_string),
        })
    }

    /// The database.
    pub fn database(&self) -> &str {
        &self.database
    }

    /// The cluster.
    pub fn cluster(&self) -> &str {
        &self.cluster
    }

    /// The statement that creates `object` here, if it is not there yet.
    pub fn render(&self, object: &BaselineObject) -> String {
        let (keyword, head_end) = match object.kind {
            ObjectKind::Table => ("CREATE TABLE", "CREATE TABLE".len()),
            ObjectKind::MaterializedView => {
                ("CREATE MATERIALIZED VIEW", "CREATE MATERIALIZED VIEW".len())
            }
        };
        let name_end = head_end + 1 + DATABASE_PLACEHOLDER.len() + 1 + object.name.len();
        let rest = &object.statement[name_end..];
        let mut statement = format!(
            "{keyword} IF NOT EXISTS {}.{} ON CLUSTER '{}'{}",
            self.database,
            object.name,
            self.cluster,
            rest.replace(DATABASE_PLACEHOLDER, &self.database)
                .replace(CLUSTER_PLACEHOLDER, &self.cluster)
        );
        if let Some(key) = &self.sharding_key {
            statement = with_sharding_key(&statement, key);
        }
        statement
    }
}

/// `statement` with the sharding key of its Distributed engine (the fourth
/// argument, the rest of its line) replaced by `key`.
fn with_sharding_key(statement: &str, key: &str) -> String {
    statement
        .lines()
        .map(|line| match line.strip_prefix(DISTRIBUTED_ENGINE) {
            Some(arguments) => {
                // Three quoted arguments: cluster, database, table.
                let mut end = 0;
                for _ in 0..3 {
                    match arguments[end..].find("', ") {
                        Some(at) => end += at + 3,
                        None => return line.to_string(),
                    }
                }
                format!("{DISTRIBUTED_ENGINE}{}{key})", &arguments[..end])
            }
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What `apply_clickhouse_baseline` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseSchemaReport {
    /// The database was created.
    pub database_created: bool,
    /// Tables and materialized views created, in order.
    pub created: Vec<String>,
    /// Those that were there already.
    pub existing: usize,
}

/// What `apply_clickhouse_baseline` would do, found without changing anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClickHouseSchemaPlan {
    /// The cluster is defined on the server.
    pub cluster_found: bool,
    /// The database exists.
    pub database_exists: bool,
    /// Tables and materialized views it would create.
    pub missing: Vec<String>,
    /// Columns that existing tables lack, which this release does not add.
    pub missing_columns: BTreeMap<String, Vec<String>>,
}

/// Looks at the server: what `apply_clickhouse_baseline` would do.
///
/// On a multi-node cluster (or when connected to a server outside the cluster),
/// inspects every replica via `clusterAllReplicas(...)` so newly joined shards,
/// added replicas, or wiped disks still receive `CREATE ... IF NOT EXISTS ON CLUSTER`.
pub async fn plan_clickhouse_baseline(
    client: &ClickHouseClient,
    baseline: &ClickHouseBaseline,
    target: &ClusterTarget,
) -> Result<ClickHouseSchemaPlan, ClickHouseError> {
    let cluster_hosts = query_cluster_hosts(client, target).await?;
    let cluster_found = cluster_hosts.hosts > 0;

    if !cluster_found || (cluster_hosts.hosts == 1 && cluster_hosts.is_local) {
        let database_exists = query_count(
            client,
            &format!(
                "SELECT count() FROM system.databases WHERE name = '{}'",
                target.database
            ),
        )
        .await?
            > 0;
        let existing = existing_columns(client, target).await?;
        let missing = baseline
            .objects
            .iter()
            .filter(|object| !existing.contains_key(&object.name))
            .map(|object| object.name.clone())
            .collect();
        return Ok(ClickHouseSchemaPlan {
            cluster_found,
            database_exists,
            missing,
            missing_columns: missing_columns(baseline, &existing),
        });
    }

    match inspect_cluster_state(client, target).await {
        Ok(state) => {
            let missing = baseline
                .objects
                .iter()
                .filter(|object| {
                    state
                        .table_host_counts
                        .get(&object.name)
                        .copied()
                        .unwrap_or(0)
                        < cluster_hosts.hosts
                })
                .map(|object| object.name.clone())
                .collect();
            let missing_cols = missing_columns_across_cluster(
                baseline,
                &state.table_host_counts,
                &state.column_host_counts,
            );
            Ok(ClickHouseSchemaPlan {
                cluster_found: true,
                database_exists: state.database_hosts >= cluster_hosts.hosts,
                missing,
                missing_columns: missing_cols,
            })
        }
        Err(err) => {
            tracing::warn!(
                cluster = %target.cluster,
                database = %target.database,
                hosts = cluster_hosts.hosts,
                error = %err,
                "Could not inspect every ClickHouse replica via clusterAllReplicas; falling back to issuing idempotent CREATE ... IF NOT EXISTS ON CLUSTER for every baseline object"
            );
            let local_existing = existing_columns(client, target).await.unwrap_or_default();
            Ok(ClickHouseSchemaPlan {
                cluster_found: true,
                database_exists: false,
                missing: baseline.objects.iter().map(|o| o.name.clone()).collect(),
                missing_columns: missing_columns(baseline, &local_existing),
            })
        }
    }
}

/// Creates the database and every table and materialized view of `baseline`
/// that is not there yet, on the cluster; then checks that those that were
/// there have every column.
pub async fn apply_clickhouse_baseline(
    client: &ClickHouseClient,
    baseline: &ClickHouseBaseline,
    target: &ClusterTarget,
) -> Result<ClickHouseSchemaReport, ClickHouseError> {
    let plan = plan_clickhouse_baseline(client, baseline, target).await?;
    if !plan.cluster_found {
        return Err(ClickHouseError::Schema(format!(
            "ClickHouse has no cluster named '{}' (CLICKHOUSE_CLUSTER_NAME). OneUptime creates its tables on a cluster: the ClickHouse it ships runs the one-node cluster of Clickhouse/config.d/cluster.xml, and one you run yourself needs a cluster of that name in its remote_servers, with Keeper",
            target.cluster
        )));
    }
    if !plan.missing_columns.is_empty() {
        return Err(behind(&plan.missing_columns));
    }
    if !plan.database_exists {
        client
            .execute_on_server(&format!(
                "CREATE DATABASE IF NOT EXISTS {} ON CLUSTER '{}'",
                target.database, target.cluster
            ))
            .await?;
    }
    let mut created = Vec::new();
    for object in baseline
        .objects
        .iter()
        .filter(|object| plan.missing.contains(&object.name))
    {
        client
            .execute_on_server(&target.render(object))
            .await
            .map_err(|err| {
                ClickHouseError::Schema(format!("creating {} failed: {err}", object.name))
            })?;
        created.push(object.name.clone());
    }
    Ok(ClickHouseSchemaReport {
        database_created: !plan.database_exists,
        existing: baseline.objects.len() - created.len(),
        created,
    })
}

fn behind(missing_columns: &BTreeMap<String, Vec<String>>) -> ClickHouseError {
    let tables = missing_columns
        .iter()
        .map(|(table, columns)| format!("{table} ({})", columns.join(", ")))
        .collect::<Vec<_>>()
        .join("; ");
    ClickHouseError::Schema(format!(
        "ClickHouse was last migrated by an older OneUptime release: these tables lack columns this release reads: {tables}. Run the migrate job of the Node release of this version first (it adds them), then this one"
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClusterHosts {
    hosts: u64,
    is_local: bool,
}

#[derive(Debug, Default)]
struct ClusterSchemaState {
    database_hosts: u64,
    table_host_counts: BTreeMap<String, u64>,
    column_host_counts: BTreeMap<(String, String), u64>,
}

async fn query_cluster_hosts(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<ClusterHosts, ClickHouseError> {
    let text = client
        .execute_on_server(&format!(
            "SELECT uniqExact(host_name, port), max(is_local) FROM system.clusters WHERE cluster = '{}' FORMAT TSVRaw",
            target.cluster
        ))
        .await?;
    parse_cluster_hosts(&text)
}

fn parse_cluster_hosts(text: &str) -> Result<ClusterHosts, ClickHouseError> {
    let line = text.trim();
    let (hosts_str, is_local_str) = line.split_once('\t').ok_or_else(|| {
        ClickHouseError::Protocol(format!("expected cluster host summary, got {text:?}"))
    })?;
    let hosts = hosts_str.trim().parse::<u64>().map_err(|_| {
        ClickHouseError::Protocol(format!("expected cluster host count, got {text:?}"))
    })?;
    let is_local = is_local_str.trim().parse::<u64>().map_err(|_| {
        ClickHouseError::Protocol(format!("expected cluster is_local flag, got {text:?}"))
    })? == 1;
    Ok(ClusterHosts { hosts, is_local })
}

async fn inspect_cluster_state(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<ClusterSchemaState, ClickHouseError> {
    let database_hosts = query_count(
        client,
        &format!(
            "SELECT count() FROM clusterAllReplicas('{}', system.databases) WHERE name = '{}' FORMAT TSVRaw",
            target.cluster, target.database
        ),
    )
    .await?;

    let tables_text = client
        .execute_on_server(&format!(
            "SELECT name, count() FROM clusterAllReplicas('{}', system.tables) \
             WHERE database = '{}' GROUP BY name FORMAT TSVRaw",
            target.cluster, target.database
        ))
        .await?;
    let table_host_counts = parse_name_counts(&tables_text)?;

    let columns_text = client
        .execute_on_server(&format!(
            "SELECT table, name, count() FROM clusterAllReplicas('{}', system.columns) \
             WHERE database = '{}' GROUP BY table, name FORMAT TSVRaw",
            target.cluster, target.database
        ))
        .await?;
    let column_host_counts = parse_table_column_counts(&columns_text)?;

    Ok(ClusterSchemaState {
        database_hosts,
        table_host_counts,
        column_host_counts,
    })
}

fn parse_name_counts(text: &str) -> Result<BTreeMap<String, u64>, ClickHouseError> {
    let mut out = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (name, count_str) = line.split_once('\t').ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected table host count row, got {line:?}"))
        })?;
        let count = parse_count(count_str)?;
        out.insert(name.to_string(), count);
    }
    Ok(out)
}

fn parse_table_column_counts(
    text: &str,
) -> Result<BTreeMap<(String, String), u64>, ClickHouseError> {
    let mut out = BTreeMap::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let mut fields = line.split('\t');
        let table = fields.next().ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected column host count row, got {line:?}"))
        })?;
        let column = fields.next().ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected column host count row, got {line:?}"))
        })?;
        let count_str = fields.next().ok_or_else(|| {
            ClickHouseError::Protocol(format!("expected column host count row, got {line:?}"))
        })?;
        let count = parse_count(count_str)?;
        out.insert((table.to_string(), column.to_string()), count);
    }
    Ok(out)
}

fn missing_columns_across_cluster(
    baseline: &ClickHouseBaseline,
    table_host_counts: &BTreeMap<String, u64>,
    column_host_counts: &BTreeMap<(String, String), u64>,
) -> BTreeMap<String, Vec<String>> {
    baseline
        .objects
        .iter()
        .filter_map(|object| {
            let table_hosts = table_host_counts.get(&object.name).copied().unwrap_or(0);
            if table_hosts == 0 {
                return None;
            }
            let missing: Vec<String> = object
                .columns
                .iter()
                .filter(|column| {
                    column_host_counts
                        .get(&(object.name.clone(), (*column).clone()))
                        .copied()
                        .unwrap_or(0)
                        < table_hosts
                })
                .cloned()
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

async fn query_count(client: &ClickHouseClient, sql: &str) -> Result<u64, ClickHouseError> {
    parse_count(&client.execute_on_server(sql).await?)
}

fn parse_count(text: &str) -> Result<u64, ClickHouseError> {
    text.trim()
        .parse()
        .map_err(|_| ClickHouseError::Protocol(format!("expected a count, got {text:?}")))
}

/// The columns of every table and view in the target database.
async fn existing_columns(
    client: &ClickHouseClient,
    target: &ClusterTarget,
) -> Result<BTreeMap<String, BTreeSet<String>>, ClickHouseError> {
    let text = client
        .execute_on_server(&format!(
            "SELECT t.name, c.name FROM system.tables AS t \
             LEFT JOIN system.columns AS c ON c.database = t.database AND c.table = t.name \
             WHERE t.database = '{}' FORMAT TSVRaw",
            target.database
        ))
        .await?;
    let mut tables: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let mut fields = line.split('\t');
        let table = fields.next().unwrap_or_default().to_string();
        let columns = tables.entry(table).or_default();
        columns.extend(fields.filter(|c| !c.is_empty()).map(str::to_string));
    }
    Ok(tables)
}

fn missing_columns(
    baseline: &ClickHouseBaseline,
    existing: &BTreeMap<String, BTreeSet<String>>,
) -> BTreeMap<String, Vec<String>> {
    baseline
        .objects
        .iter()
        .filter_map(|object| {
            let columns = existing.get(&object.name)?;
            let missing: Vec<String> = object
                .columns
                .iter()
                .filter(|column| !columns.contains(*column))
                .cloned()
                .collect();
            (!missing.is_empty()).then(|| (object.name.clone(), missing))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ClickHouseConfig;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const SAMPLE: &str = "-- a header\n\n-- ou:statement EventsLocal\nCREATE TABLE __OU_DATABASE__.EventsLocal\n(\n    `projectId` String,\n    `time` DateTime CODEC(Delta, ZSTD(1)),\n    INDEX idx_time time TYPE minmax GRANULARITY 1\n)\nENGINE = ReplicatedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')\nORDER BY (projectId, time)\n\n-- ou:statement Events\nCREATE TABLE __OU_DATABASE__.Events\n(\n    `projectId` String,\n    `time` DateTime\n)\nENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', 'EventsLocal', cityHash64(projectId))\n\n-- ou:statement Events_mv\nCREATE MATERIALIZED VIEW __OU_DATABASE__.Events_mv TO __OU_DATABASE__.EventsLocal\n(\n    `projectId` String,\n    `time` DateTime\n)\nAS SELECT projectId, time\nFROM __OU_DATABASE__.EventsLocal\n";

    #[test]
    fn the_embedded_baseline_is_the_node_releases() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::embedded()?;
        assert!(std::ptr::eq(baseline, ClickHouseBaseline::embedded()?));
        assert_eq!(baseline.objects().len(), 81);
        let views = baseline
            .objects()
            .iter()
            .filter(|o| o.kind() == ObjectKind::MaterializedView)
            .count();
        assert_eq!(views, 11);
        // Storage tables first, the views last.
        let first_view = baseline
            .objects()
            .iter()
            .position(|o| o.kind() == ObjectKind::MaterializedView)
            .unwrap_or(0);
        assert!(baseline.objects()[first_view..]
            .iter()
            .all(|o| o.kind() == ObjectKind::MaterializedView));
        let log = baseline
            .objects()
            .iter()
            .find(|o| o.name() == "LogItemV3Local");
        assert!(
            log.is_some_and(|log| log.columns().iter().any(|c| c == "projectId")
                && log.statement().contains("ReplicatedMergeTree"))
        );
        Ok(())
    }

    #[test]
    fn statements_are_read_with_their_kind_and_columns() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let names: Vec<&str> = baseline.objects().iter().map(|o| o.name()).collect();
        assert_eq!(names, ["EventsLocal", "Events", "Events_mv"]);
        assert_eq!(baseline.objects()[0].kind(), ObjectKind::Table);
        assert_eq!(baseline.objects()[0].columns(), ["projectId", "time"]);
        assert_eq!(baseline.objects()[2].kind(), ObjectKind::MaterializedView);
        Ok(())
    }

    #[test]
    fn broken_baselines_are_refused() {
        let reason = |text: &str| {
            ClickHouseBaseline::parse(text)
                .err()
                .map(|err| err.to_string())
                .unwrap_or_default()
        };
        assert!(reason("-- nothing here").contains("creates nothing"));
        assert!(reason("-- ou:statement A\nCREATE TABLE __OU_DATABASE__.A\n(\n    `x` String\n)\n-- ou:statement A\nCREATE TABLE __OU_DATABASE__.A\n(\n    `x` String\n)").contains("A is created twice"));
        assert!(
            reason("-- ou:statement A\nCREATE TABLE __OU_DATABASE__.B\n(\n    `x` String\n)")
                .contains("does not create __OU_DATABASE__.A")
        );
        assert!(reason("-- ou:statement A\nDROP TABLE A").contains("does not create"));
        assert!(
            reason("-- ou:statement A\nCREATE TABLE __OU_DATABASE__.A\nAS other")
                .contains("A has no columns")
        );
    }

    #[test]
    fn targets_take_plain_names_only() -> Result<(), ClickHouseError> {
        let target = ClusterTarget::new(" oneuptime ", "cluster-1.a", Some("  "))?;
        assert_eq!(target.database(), "oneuptime");
        assert_eq!(target.cluster(), "cluster-1.a");
        assert!(matches!(
            ClusterTarget::new("one;drop", "oneuptime", None),
            Err(ClickHouseError::Schema(reason)) if reason.contains("CLICKHOUSE_DATABASE")
        ));
        assert!(matches!(
            ClusterTarget::new("oneuptime", "", None),
            Err(ClickHouseError::Schema(reason)) if reason.contains("CLICKHOUSE_CLUSTER_NAME")
        ));
        assert!(matches!(
            ClusterTarget::new("oneuptime", "a'b", None),
            Err(ClickHouseError::Schema(_))
        ));
        Ok(())
    }

    #[test]
    fn statements_are_rendered_for_the_target() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;
        let local = target.render(&baseline.objects()[0]);
        assert!(local.starts_with(
            "CREATE TABLE IF NOT EXISTS telemetry.EventsLocal ON CLUSTER 'prod'\n(\n"
        ));
        assert!(local.contains("'/clickhouse/tables/{uuid}/{shard}'"));
        let distributed = target.render(&baseline.objects()[1]);
        assert!(distributed.ends_with(
            "ENGINE = Distributed('prod', 'telemetry', 'EventsLocal', cityHash64(projectId))"
        ));
        let view = target.render(&baseline.objects()[2]);
        assert!(view.starts_with(
            "CREATE MATERIALIZED VIEW IF NOT EXISTS telemetry.Events_mv ON CLUSTER 'prod' TO telemetry.EventsLocal\n"
        ));
        assert!(!view.contains(DATABASE_PLACEHOLDER));

        // CLICKHOUSE_SHARDING_KEY replaces every table's own key.
        let sharded = ClusterTarget::new("telemetry", "prod", Some("rand()"))?;
        assert!(sharded
            .render(&baseline.objects()[1])
            .ends_with("ENGINE = Distributed('prod', 'telemetry', 'EventsLocal', rand())"));
        assert_eq!(
            sharded.render(&baseline.objects()[0]),
            target.render(&baseline.objects()[0])
        );
        Ok(())
    }

    #[test]
    fn a_malformed_distributed_engine_is_left_alone() {
        assert_eq!(
            with_sharding_key("ENGINE = Distributed(cluster)\nORDER BY x", "k"),
            "ENGINE = Distributed(cluster)\nORDER BY x"
        );
    }

    #[test]
    fn counts_are_read_from_the_answer() {
        assert!(matches!(parse_count("3\n"), Ok(3)));
        assert!(matches!(
            parse_count("Code: 60"),
            Err(ClickHouseError::Protocol(reason)) if reason.contains("expected a count")
        ));
    }

    #[test]
    fn missing_columns_are_named_per_table() -> Result<(), ClickHouseError> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let mut existing = BTreeMap::new();
        existing.insert(
            "EventsLocal".to_string(),
            BTreeSet::from(["projectId".to_string()]),
        );
        existing.insert(
            "Events".to_string(),
            BTreeSet::from(["projectId".to_string(), "time".to_string()]),
        );
        let missing = missing_columns(&baseline, &existing);
        assert_eq!(missing.len(), 1);
        assert_eq!(missing["EventsLocal"], ["time"]);
        let error = behind(&missing).to_string();
        assert!(error.contains("EventsLocal (time)"));
        assert!(error.contains("older OneUptime release"));
        Ok(())
    }

    #[test]
    fn reports_and_plans_serialize_in_camel_case() -> Result<(), serde_json::Error> {
        let report = ClickHouseSchemaReport {
            database_created: true,
            created: vec!["A".into()],
            existing: 2,
        };
        let value = serde_json::to_value(&report)?;
        assert_eq!(value["databaseCreated"], true);
        assert_eq!(
            serde_json::from_value::<ClickHouseSchemaReport>(value)?,
            report
        );
        let plan = ClickHouseSchemaPlan {
            cluster_found: true,
            database_exists: false,
            missing: vec!["A".into()],
            missing_columns: BTreeMap::new(),
        };
        let value = serde_json::to_value(&plan)?;
        assert_eq!(value["clusterFound"], true);
        assert_eq!(serde_json::from_value::<ClickHouseSchemaPlan>(value)?, plan);
        assert_eq!(
            serde_json::to_value(ObjectKind::MaterializedView)?,
            "materializedView"
        );
        Ok(())
    }

    struct MockSchemaServer {
        client: ClickHouseClient,
        seen: Arc<Mutex<Vec<String>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    async fn spawn_mock_schema_server<F>(
        responder: F,
    ) -> Result<MockSchemaServer, Box<dyn std::error::Error>>
    where
        F: Fn(&str) -> (&'static str, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = Arc::clone(&seen);
        let responder = Arc::new(responder);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut content_len = 0usize;
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header_str = String::from_utf8_lossy(&raw[..pos]);
                        for line in header_str.lines() {
                            if let Some((_, v)) = line
                                .split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        let body_start = pos + 4;
                        while raw.len() < body_start + content_len {
                            let Ok(m) = sock.read(&mut buf).await else {
                                break;
                            };
                            if m == 0 {
                                break;
                            }
                            raw.extend_from_slice(&buf[..m]);
                        }
                        let end = (body_start + content_len).min(raw.len());
                        let sql = String::from_utf8_lossy(&raw[body_start..end]).into_owned();
                        seen_clone.lock().push(sql.clone());
                        let (status, body) = responder(&sql);
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        break;
                    }
                }
            }
        });

        let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;
        Ok(MockSchemaServer {
            client,
            seen,
            handle,
        })
    }

    #[tokio::test]
    async fn multi_node_cluster_with_new_shard_or_wiped_replica_recreates_missing_objects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;

        // 2-host cluster where Host 1 has the DB + all 3 objects, but Host 2 (new shard /
        // wiped replica) has none of them yet -> counts are 1 < 2.
        let mock = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)") {
                (
                    "200 OK",
                    "EventsLocal\t1\nEvents\t1\nEvents_mv\t1\n".to_string(),
                )
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\t1\nEventsLocal\ttime\t1\n\
                     Events\tprojectId\t1\nEvents\ttime\t1\n\
                     Events_mv\tprojectId\t1\nEvents_mv\ttime\t1\n"
                        .to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let plan = plan_clickhouse_baseline(&mock.client, &baseline, &target).await?;
        assert!(plan.cluster_found);
        assert!(
            !plan.database_exists,
            "database missing on Host 2 must require CREATE DATABASE ON CLUSTER"
        );
        assert_eq!(plan.missing, ["EventsLocal", "Events", "Events_mv"]);
        assert!(plan.missing_columns.is_empty());

        let report = apply_clickhouse_baseline(&mock.client, &baseline, &target).await?;
        assert!(report.database_created);
        assert_eq!(report.created, ["EventsLocal", "Events", "Events_mv"]);
        assert_eq!(report.existing, 0);

        let queries = mock.seen.lock().clone();
        assert!(queries
            .iter()
            .any(|q| q.contains("clusterAllReplicas('prod', system.tables)")));
        assert!(queries
            .iter()
            .any(|q| q == "CREATE DATABASE IF NOT EXISTS telemetry ON CLUSTER 'prod'"));
        assert!(queries.iter().any(|q| {
            q.starts_with("CREATE TABLE IF NOT EXISTS telemetry.EventsLocal ON CLUSTER 'prod'")
        }));
        assert!(queries.iter().any(|q| {
            q.starts_with(
                "CREATE MATERIALIZED VIEW IF NOT EXISTS telemetry.Events_mv ON CLUSTER 'prod'",
            )
        }));

        mock.handle.abort();
        Ok(())
    }

    #[tokio::test]
    async fn multi_node_cluster_creates_only_objects_lacking_on_some_replica_and_detects_column_skew(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let baseline = ClickHouseBaseline::parse(SAMPLE)?;
        let target = ClusterTarget::new("telemetry", "prod", None)?;

        // Case 1: Host 2 lacks only Events_mv (count 1 < 2), everything else on both hosts.
        let mock = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)") {
                (
                    "200 OK",
                    "EventsLocal\t2\nEvents\t2\nEvents_mv\t1\n".to_string(),
                )
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\t2\nEventsLocal\ttime\t2\n\
                     Events\tprojectId\t2\nEvents\ttime\t2\n\
                     Events_mv\tprojectId\t1\nEvents_mv\ttime\t1\n"
                        .to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let report = apply_clickhouse_baseline(&mock.client, &baseline, &target).await?;
        assert!(!report.database_created);
        assert_eq!(report.created, ["Events_mv"]);
        assert_eq!(report.existing, 2);
        let ddl: Vec<String> = mock
            .seen
            .lock()
            .iter()
            .filter(|q| q.starts_with("CREATE "))
            .cloned()
            .collect();
        assert_eq!(ddl.len(), 1);
        assert!(ddl[0].contains("Events_mv ON CLUSTER 'prod'"));
        mock.handle.abort();

        // Case 2: Both hosts have Events, but one host is missing column `time`.
        let mock2 = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.databases)") {
                ("200 OK", "2\n".to_string())
            } else if sql.contains("clusterAllReplicas('prod', system.tables)") {
                (
                    "200 OK",
                    "EventsLocal\t2\nEvents\t2\nEvents_mv\t2\n".to_string(),
                )
            } else if sql.contains("clusterAllReplicas('prod', system.columns)") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\t2\nEventsLocal\ttime\t2\n\
                     Events\tprojectId\t2\nEvents\ttime\t1\n\
                     Events_mv\tprojectId\t2\nEvents_mv\ttime\t2\n"
                        .to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let plan = plan_clickhouse_baseline(&mock2.client, &baseline, &target).await?;
        assert!(plan.missing.is_empty());
        assert_eq!(plan.missing_columns["Events"], ["time"]);
        assert!(matches!(
            apply_clickhouse_baseline(&mock2.client, &baseline, &target).await,
            Err(ClickHouseError::Schema(msg)) if msg.contains("Events (time)")
        ));
        mock2.handle.abort();

        // Case 3: clusterAllReplicas fails (e.g. missing REMOTE grant) -> conservative fallback
        // still issues idempotent CREATE DATABASE/TABLE IF NOT EXISTS ON CLUSTER.
        let mock3 = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "2\t1\n".to_string())
            } else if sql.contains("clusterAllReplicas(") {
                (
                    "403 Forbidden",
                    "Code: 497. DB::Exception: Not enough privileges (ACCESS_DENIED)".to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let report3 = apply_clickhouse_baseline(&mock3.client, &baseline, &target).await?;
        assert!(report3.database_created);
        assert_eq!(report3.created, ["EventsLocal", "Events", "Events_mv"]);
        mock3.handle.abort();

        // Case 4: Single-node local cluster queries local system.tables without clusterAllReplicas.
        let mock4 = spawn_mock_schema_server(|sql| {
            if sql.contains("FROM system.clusters") {
                ("200 OK", "1\t1\n".to_string())
            } else if sql.contains("FROM system.databases") {
                ("200 OK", "1\n".to_string())
            } else if sql.contains("FROM system.tables AS t") {
                (
                    "200 OK",
                    "EventsLocal\tprojectId\nEventsLocal\ttime\n\
                     Events\tprojectId\nEvents\ttime\n\
                     Events_mv\tprojectId\nEvents_mv\ttime\n"
                        .to_string(),
                )
            } else {
                ("200 OK", String::new())
            }
        })
        .await?;

        let plan4 = plan_clickhouse_baseline(&mock4.client, &baseline, &target).await?;
        assert!(plan4.cluster_found);
        assert!(plan4.database_exists);
        assert!(plan4.missing.is_empty());
        assert!(!mock4
            .seen
            .lock()
            .iter()
            .any(|q| q.contains("clusterAllReplicas(")));
        mock4.handle.abort();

        Ok(())
    }
}
