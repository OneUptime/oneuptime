//! ClickHouse's half of a backup, a restore and a restore drill (Node's
//! `ee/Server/Backup/ClickHouse/ClickhouseBackupEngine.ts`).
//!
//! ClickHouse backs itself up: `BACKUP DATABASE ... ON CLUSTER ... TO S3(...)` (or
//! `AzureBlobStorage(...)`) writes the telemetry database straight from ClickHouse to the
//! storage, every shard's part of it, while ClickHouse keeps taking inserts. Nothing passes
//! through OneUptime, so a backup of hundreds of gigabytes needs no room on its server.
//! `RESTORE` reads it back the same way. Both run `ASYNC` with an id OneUptime picks, and are
//! followed through `system.backups` on every replica, whichever node the next query lands on.
//! Credentials go into the statement as string literals; ClickHouse hides them in
//! `system.backups` and its query log, and OneUptime never logs the statement.
//!
//! Restoring replaces the database: the current one is renamed aside (its materialized views
//! dropped at once - after a restart they would bind to the restored tables by name and count
//! every insert twice), the backup is restored under the database's own name, and the one set
//! aside is dropped only once the restore succeeded; a failed restore puts it back.

use crate::backup_engine::{clickhouse_identifier, clickhouse_string};
use ou_db_ch::client::ClickHouseClient;
use serde_json::Value;
use std::time::Duration;

/// How often a running backup or restore is asked how it is doing.
pub const CLICKHOUSE_BACKUP_POLL_INTERVAL: Duration = Duration::from_secs(5);

/// A distributed DDL (`RENAME`, `DROP ON CLUSTER`) may take this long.
pub const CLICKHOUSE_DDL_REQUEST_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// For how many polls ClickHouse may not know an operation it was just given: 30 seconds at
/// [`CLICKHOUSE_BACKUP_POLL_INTERVAL`].
const MISSING_GRACE_POLLS: u32 = 6;

/// Security Events' address vault and user vault: never in a backup, so their 30-day retention
/// and erasure hold in backups too (#10506). A restore brings them back empty.
pub const CLICKHOUSE_TABLES_EXCLUDED_FROM_BACKUP: [&str; 4] = [
    "SecurityAddressVaultV1Local",
    "SecurityAddressVaultV1",
    "SecurityUserVaultV1Local",
    "SecurityUserVaultV1",
];

/// How one operation is going (`ClickhouseBackupState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickhouseBackupState {
    /// Some replica is still working.
    Running,
    /// Every replica is done.
    Succeeded,
    /// A replica failed it.
    Failed,
    /// No replica knows the id: ClickHouse restarted, or it never started.
    Missing,
}

/// How one operation is going, and how much of it (`ClickhouseBackupStatus`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickhouseBackupStatus {
    /// How it is going.
    pub state: ClickhouseBackupState,
    /// What ClickHouse said when it failed.
    pub error: String,
    /// The files it holds.
    pub file_count: u64,
    /// Their size.
    pub total_size_in_bytes: u64,
    /// The files read so far, by a restore.
    pub files_read: u64,
    /// The bytes read so far, by a restore.
    pub bytes_read: u64,
}

/// A number of a JSON row: ClickHouse quotes 64-bit ones.
fn number(row: &Value, key: &str) -> u64 {
    match &row[key] {
        Value::Number(number) => number.as_u64().unwrap_or(0),
        Value::String(text) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

/// The state of one operation from the rows every replica reports for its id
/// (`aggregateClickhouseBackupRows`): failed when any replica failed it, done when every
/// replica is done, running otherwise, missing when none knows it.
pub fn aggregate_clickhouse_backup_rows(rows: &[Value]) -> ClickhouseBackupStatus {
    let largest = |key: &str| rows.iter().map(|row| number(row, key)).max().unwrap_or(0);
    let status_of = |row: &Value| row["status"].as_str().unwrap_or_default().to_string();
    let failed = rows.iter().find(|row| {
        let status = status_of(row);
        status.ends_with("_FAILED") || status.ends_with("_CANCELLED")
    });
    let (state, error) = match failed {
        Some(row) => (
            ClickhouseBackupState::Failed,
            row["error"]
                .as_str()
                .filter(|error| !error.is_empty())
                .map_or_else(|| status_of(row), str::to_string),
        ),
        None if rows.is_empty() => (ClickhouseBackupState::Missing, String::new()),
        None if rows
            .iter()
            .all(|row| matches!(status_of(row).as_str(), "BACKUP_CREATED" | "RESTORED")) =>
        {
            (ClickhouseBackupState::Succeeded, String::new())
        }
        None => (ClickhouseBackupState::Running, String::new()),
    };
    ClickhouseBackupStatus {
        state,
        error,
        file_count: largest("num_files"),
        total_size_in_bytes: largest("total_size"),
        files_read: largest("files_read"),
        bytes_read: largest("bytes_read"),
    }
}

/// What ClickHouse said, in an operator's words (`describeClickhouseBackupError`): the error
/// without its stack trace, and for the failures people meet, what to change. ClickHouse makes
/// the connection to the storage itself, so its network must reach the storage as well as
/// OneUptime's.
pub fn describe_clickhouse_backup_error(error: &str) -> String {
    let text = error.split("Stack trace").next().unwrap_or_default();
    let text = if text.trim().is_empty() { error } else { text };
    let text = text.trim().trim_end_matches([',', '.', ' ']);
    let said = format!("ClickHouse said: {text}.");
    let lower = text.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|word| lower.contains(word));
    let advice = if says(&["backup_already_exists"]) {
        "A ClickHouse backup is already at this place in the storage."
    } else if says(&["backup_not_found"]) {
        "ClickHouse found no backup at this place in the storage."
    } else if says(&["not enough privileges"]) {
        "The ClickHouse user may not run BACKUP or RESTORE. Grant it BACKUP, and the S3 or AZURE source."
    } else if says(&[
        "access_denied",
        "http response code: 403",
        "authorizationpermissionmismatch",
        "authenticationfailed",
    ]) {
        "The storage refused ClickHouse's request: check that the key may read, write, list and delete in the bucket."
    } else if says(&["bucket does not exist", "nosuchbucket", "containernotfound"]) {
        "The bucket or container does not exist."
    } else if says(&[
        "couldn't resolve",
        "could not resolve",
        "connection refused",
        "timeout",
        "timed out",
        "no route to host",
    ]) {
        "ClickHouse could not reach the storage: ClickHouse connects to it itself, so its network must reach the storage too."
    } else if says(&["not enough space", "no space left"]) {
        "ClickHouse ran out of disk space. Free some, then try again."
    } else {
        return said;
    };
    format!("{advice} {said}")
}

/// ClickHouse's backups of one telemetry database (`ClickhouseBackupEngine`).
#[derive(Debug, Clone)]
pub struct ClickhouseBackups {
    client: ClickHouseClient,
    database: String,
    cluster: String,
    poll_interval: Duration,
}

impl ClickhouseBackups {
    /// The telemetry database `database` of the cluster `cluster`. The client asks the server
    /// itself, not the telemetry database: a restore renames that away.
    pub fn new(client: ClickHouseClient, database: &str, cluster: &str) -> Self {
        Self {
            client,
            database: database.to_string(),
            cluster: cluster.to_string(),
            poll_interval: CLICKHOUSE_BACKUP_POLL_INTERVAL,
        }
    }

    /// The same, asking how an operation is doing every `interval` (tests).
    #[must_use]
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    /// The telemetry database.
    pub fn database(&self) -> &str {
        &self.database
    }

    /// Runs a statement of a backup or a restore. A host that is late with it is an error: what
    /// comes next needs it done everywhere.
    async fn command(&self, sql: &str) -> Result<(), String> {
        self.client
            .execute_on_server_with_settings(sql, &[("distributed_ddl_output_mode", "throw")])
            .await
            .map(|_| ())
            .map_err(|err| err.to_string())
    }

    async fn rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        let text = self
            .client
            .execute_on_server(&format!("{sql} FORMAT JSONEachRow"))
            .await
            .map_err(|err| err.to_string())?;
        Ok(text
            .lines()
            .filter_map(|line| serde_json::from_str(line.trim()).ok())
            .collect())
    }

    async fn one_number(&self, sql: &str, key: &str) -> Result<u64, String> {
        Ok(self
            .rows(sql)
            .await?
            .first()
            .map_or(0, |row| number(row, key)))
    }

    fn on_cluster(&self) -> String {
        format!(" ON CLUSTER {}", clickhouse_string(&self.cluster))
    }

    fn all_replicas(&self, table: &str) -> String {
        format!(
            "clusterAllReplicas({}, {table})",
            clickhouse_string(&self.cluster)
        )
    }

    /// Its version.
    pub async fn server_version(&self) -> Result<String, String> {
        Ok(self
            .rows("SELECT version() AS version")
            .await?
            .first()
            .and_then(|row| row["version"].as_str().map(str::to_string))
            .unwrap_or_default())
    }

    /// The telemetry database's size on disk, every replica's parts together.
    pub async fn size_in_bytes(&self) -> Result<u64, String> {
        let sql = format!(
            "SELECT sum(bytes_on_disk) AS bytes FROM {} WHERE active AND database = {}",
            self.all_replicas("system.parts"),
            clickhouse_string(&self.database)
        );
        self.one_number(&sql, "bytes").await
    }

    /// Whether a database is there.
    pub async fn database_exists(&self, database: &str) -> Result<bool, String> {
        let sql = format!(
            "SELECT count() AS count FROM system.databases WHERE name = {}",
            clickhouse_string(database)
        );
        Ok(self.one_number(&sql, "count").await? > 0)
    }

    /// How many tables a database has.
    pub async fn count_tables(&self, database: &str) -> Result<u64, String> {
        let sql = format!(
            "SELECT count() AS count FROM system.tables WHERE database = {}",
            clickhouse_string(database)
        );
        self.one_number(&sql, "count").await
    }

    /// How many rows a database's tables hold on this node, as ClickHouse counts them.
    pub async fn count_rows(&self, database: &str) -> Result<u64, String> {
        let sql = format!(
            "SELECT sum(total_rows) AS count FROM system.tables WHERE database = {}",
            clickhouse_string(database)
        );
        self.one_number(&sql, "count").await
    }

    /// The free space on the default disk of the node with the least of it: a restore writes
    /// its parts to every node. Fails when no node lists that disk, rather than answer none.
    pub async fn free_space_in_bytes(&self) -> Result<u64, String> {
        let sql = format!(
            "SELECT min(free_space) AS bytes, count() AS disks FROM {} WHERE name = 'default'",
            self.all_replicas("system.disks")
        );
        let rows = self.rows(&sql).await?;
        match rows.first() {
            Some(row) if number(row, "disks") > 0 => Ok(number(row, "bytes")),
            _ => Err("ClickHouse lists no default disk in system.disks".to_string()),
        }
    }

    /// Starts a backup of the telemetry database at `engine` (its place in the storage) and
    /// returns at once; [`Self::wait`] follows it. A structure-only one (the destination
    /// test) writes the tables' definitions alone.
    pub async fn start_backup(
        &self,
        engine: &str,
        id: &str,
        structure_only: bool,
    ) -> Result<(), String> {
        let excluded = CLICKHOUSE_TABLES_EXCLUDED_FROM_BACKUP
            .map(clickhouse_identifier)
            .join(", ");
        let sql = format!(
            "BACKUP DATABASE {} EXCEPT TABLES {excluded}{} TO {engine} SETTINGS id = {}{} ASYNC",
            clickhouse_identifier(&self.database),
            self.on_cluster(),
            clickhouse_string(id),
            structure_only_setting(structure_only)
        );
        self.command(&sql)
            .await
            .map_err(|err| describe_clickhouse_backup_error(&err))
    }

    /// Starts restoring the backup at `engine` of `source_database` as `as_database`.
    pub async fn start_restore(
        &self,
        engine: &str,
        id: &str,
        source_database: &str,
        as_database: &str,
        structure_only: bool,
    ) -> Result<(), String> {
        let target = if as_database == source_database {
            String::new()
        } else {
            format!(" AS {}", clickhouse_identifier(as_database))
        };
        let sql = format!(
            "RESTORE DATABASE {}{target}{} FROM {engine} SETTINGS id = {}{} ASYNC",
            clickhouse_identifier(source_database),
            self.on_cluster(),
            clickhouse_string(id),
            structure_only_setting(structure_only)
        );
        self.command(&sql)
            .await
            .map_err(|err| describe_clickhouse_backup_error(&err))
    }

    /// How an operation is going, on every replica.
    pub async fn status(&self, id: &str) -> Result<ClickhouseBackupStatus, String> {
        let sql = format!(
            "SELECT status, error, num_files, total_size, files_read, bytes_read FROM {} WHERE id = {}",
            self.all_replicas("system.backups"),
            clickhouse_string(id)
        );
        Ok(aggregate_clickhouse_backup_rows(&self.rows(&sql).await?))
    }

    /// Waits for the operation `id`, saying how it goes ([`ClickhouseWait::next`]).
    pub fn wait(&self, id: &str) -> ClickhouseWait<'_> {
        ClickhouseWait {
            backups: self,
            id: id.to_string(),
            started: tokio::time::Instant::now(),
            is_first: true,
        }
    }

    /// Renames a database on every node at once.
    pub async fn rename_database(&self, from: &str, to: &str) -> Result<(), String> {
        self.command(&format!(
            "RENAME DATABASE {} TO {}{}",
            clickhouse_identifier(from),
            clickhouse_identifier(to),
            self.on_cluster()
        ))
        .await
    }

    /// Drops a database on every node.
    pub async fn drop_database(&self, database: &str) -> Result<(), String> {
        self.command(&format!(
            "DROP DATABASE IF EXISTS {}{} SYNC",
            clickhouse_identifier(database),
            self.on_cluster()
        ))
        .await
    }

    /// Drops a database's materialized views (`dropMaterializedViews`): those of the one a
    /// restore sets aside name their tables by the original database's name, and once
    /// ClickHouse restarts they would bind to the restored tables and write every insert into
    /// them a second time.
    pub async fn drop_materialized_views(&self, database: &str) -> Result<(), String> {
        let sql = format!(
            "SELECT name FROM system.tables WHERE database = {} AND engine = 'MaterializedView'",
            clickhouse_string(database)
        );
        for row in self.rows(&sql).await? {
            let name = row["name"].as_str().unwrap_or_default();
            self.command(&format!(
                "DROP VIEW IF EXISTS {}.{}{} SYNC",
                clickhouse_identifier(database),
                clickhouse_identifier(name),
                self.on_cluster()
            ))
            .await?;
        }
        Ok(())
    }
}

/// The wait for one operation ([`ClickhouseBackups::wait`]).
#[derive(Debug)]
pub struct ClickhouseWait<'a> {
    backups: &'a ClickhouseBackups,
    id: String,
    started: tokio::time::Instant,
    is_first: bool,
}

impl ClickhouseWait<'_> {
    /// How the operation is going - at once, and then every poll interval - and whether every
    /// replica is done with it. Fails with ClickHouse's own words when it failed, and when no
    /// replica knows it any more (ClickHouse was restarted while it ran).
    pub async fn next(&mut self) -> Result<(ClickhouseBackupStatus, bool), String> {
        if !self.is_first {
            tokio::time::sleep(self.backups.poll_interval).await;
        }
        self.is_first = false;
        let status =
            self.backups.status(&self.id).await.map_err(|err| {
                format!("Could not ask ClickHouse how the backup is going: {err}")
            })?;
        match status.state {
            ClickhouseBackupState::Succeeded => Ok((status, true)),
            ClickhouseBackupState::Failed => Err(describe_clickhouse_backup_error(&status.error)),
            ClickhouseBackupState::Missing
                if self.started.elapsed() > self.backups.poll_interval * MISSING_GRACE_POLLS =>
            {
                Err("ClickHouse no longer knows this backup: it may have restarted while the backup ran. Try again.".to_string())
            }
            ClickhouseBackupState::Missing | ClickhouseBackupState::Running => Ok((status, false)),
        }
    }

    /// Waits until every replica is done with it.
    pub async fn done(mut self) -> Result<(), String> {
        while !self.next().await?.1 {}
        Ok(())
    }
}

fn structure_only_setting(structure_only: bool) -> &'static str {
    if structure_only {
        ", structure_only = 1"
    } else {
        ""
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_replicas_rows_say_how_an_operation_goes_whatever_their_numbers_look_like() {
        let rows = [
            json!({ "status": "CREATING_BACKUP", "num_files": "12", "total_size": 7 }),
            json!({ "status": "BACKUP_CREATED", "num_files": 3, "total_size": null }),
        ];
        let status = aggregate_clickhouse_backup_rows(&rows);
        assert_eq!(status.state, ClickhouseBackupState::Running);
        assert_eq!((status.file_count, status.total_size_in_bytes), (12, 7));
        assert_eq!(number(&json!({ "n": "many" }), "n"), 0);
        assert_eq!(number(&json!({ "n": -1 }), "n"), 0);

        // A replica that failed without words is told by its status.
        let failed = aggregate_clickhouse_backup_rows(&[json!({ "status": "BACKUP_CANCELLED" })]);
        assert_eq!(
            (failed.state, failed.error.as_str()),
            (ClickhouseBackupState::Failed, "BACKUP_CANCELLED")
        );
        let missing = aggregate_clickhouse_backup_rows(&[]);
        assert_eq!(missing.state, ClickhouseBackupState::Missing);
    }

    #[test]
    fn what_clickhouse_said_comes_with_what_to_change() {
        for (error, advice) in [
            (
                "Code: 598. BACKUP_ALREADY_EXISTS",
                "is already at this place",
            ),
            (
                "Code: 597. BACKUP_NOT_FOUND",
                "found no backup at this place",
            ),
            (
                "Not enough privileges. To execute this query",
                "may not run BACKUP",
            ),
            (
                "HTTP response code: 403",
                "The storage refused ClickHouse's request",
            ),
            (
                "AuthenticationFailed",
                "The storage refused ClickHouse's request",
            ),
            ("The specified bucket does not exist", "does not exist"),
            ("ContainerNotFound", "does not exist"),
            ("Couldn't resolve host name", "could not reach the storage"),
            (
                "Timeout exceeded while reading",
                "could not reach the storage",
            ),
            ("No space left on device", "ran out of disk space"),
        ] {
            let said = describe_clickhouse_backup_error(error);
            assert!(said.contains(advice), "{error}: {said}");
            assert!(
                said.ends_with(&format!("ClickHouse said: {error}.")),
                "{said}"
            );
        }
        assert_eq!(
            describe_clickhouse_backup_error("Code: 1. Something else.\nStack trace: 0x1"),
            "ClickHouse said: Code: 1. Something else."
        );
        assert_eq!(
            describe_clickhouse_backup_error("Stack trace: only"),
            "ClickHouse said: Stack trace: only."
        );
    }
}
