//! PostgreSQL's databases, as a backup, a restore and a restore drill use them (Node's
//! `ee/Server/Backup/Postgres/PostgresBackupEngine.ts`): what the server is and what a
//! database holds, the new database a restore fills beside the live one, and the switch that
//! puts it in the live one's place.
//!
//! A restore never touches the live database until the end: the backup goes into a new
//! database beside it, is checked, and only then switched in - the live database renamed
//! aside, the restored one renamed to its name - in a moment, with connections to it refused
//! and the open ones ended for that moment. OneUptime keeps working on the current data while
//! the restore runs, and reconnects to the restored data right after the switch. The user
//! needs CREATEDB (OneUptime's bundled PostgreSQL connects as a superuser, which has it).

use crate::backup_engine::said;
use crate::postgres_tools::get_postgres_major;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool, Row};
use std::time::Duration;

/// How long the switch waits for the connections it ended to go.
const SWITCH_CONNECTIONS_WAIT: Duration = Duration::from_secs(15);

/// The databases the switch and the new databases are made from: the first that opens.
const MAINTENANCE_DATABASES: [&str; 2] = ["postgres", "template1"];

/// The records people recognise, and how a backup's manifest names their counts.
const COUNTED_TABLES: [(&str, &str); 4] = [
    ("projects", "Project"),
    ("users", "User"),
    ("monitors", "Monitor"),
    ("statusPages", "StatusPage"),
];

/// What the PostgreSQL server is, and what the user may do (`PostgresServerInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostgresServerInfo {
    /// Its major version.
    pub major: u32,
    /// Its version (`18.1`).
    pub version: String,
    /// The live database.
    pub database: String,
    /// The live database's size.
    pub size_in_bytes: i64,
    /// The user OneUptime connects as.
    pub user: String,
    /// Whether that user is a superuser.
    pub is_superuser: bool,
    /// Whether that user may create databases, which a restore needs.
    pub can_create_databases: bool,
    /// The live database's encoding, which a restore's database takes.
    pub encoding: String,
}

/// What a database holds (`getContents`): how many of the records people recognise - a table
/// it does not have counts nothing - and the newest schema migration it ran.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostgresContents {
    /// `projects`, `users`, `monitors` and `statusPages`.
    pub counts: Map<String, Value>,
    /// The newest migration.
    pub last_migration: Option<String>,
}

/// A database name with a suffix, cut to PostgreSQL's 63-byte limit on the original's side:
/// `oneuptimedb` -> `oneuptimedb_restore_3f2a9c1b` (`getSuffixedDatabaseName`).
pub fn suffixed_database_name(base: &str, suffix: &str) -> String {
    let room = 63usize.saturating_sub(suffix.len());
    let mut name = base;
    while name.len() > room {
        let end = name
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index);
        name = &name[..end];
    }
    format!("{name}{suffix}")
}

fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The databases of the server OneUptime's pool is connected to.
#[derive(Debug, Clone)]
pub struct PostgresDatabases {
    pool: PgPool,
    live: String,
    /// The databases the switch and the new databases are made from: the first that opens.
    maintenance: [&'static str; 2],
}

impl PostgresDatabases {
    /// The server `pool` is connected to, with its live database.
    pub fn of(pool: &PgPool) -> Self {
        let options = pool.connect_options();
        let live = options.get_database().unwrap_or("postgres").to_string();
        Self {
            pool: pool.clone(),
            live,
            maintenance: MAINTENANCE_DATABASES,
        }
    }

    /// The same, making databases from `maintenance`: the first of them that opens (tests).
    #[must_use]
    pub fn with_maintenance_databases(mut self, maintenance: [&'static str; 2]) -> Self {
        self.maintenance = maintenance;
        self
    }

    /// The live database's name.
    pub fn live(&self) -> &str {
        &self.live
    }

    /// As the pool connects now: its password may change while a backup or a restore runs.
    async fn connect(&self, database: &str) -> Result<PgConnection, sqlx::Error> {
        let options = self.pool.connect_options().as_ref().clone();
        PgConnection::connect_with(&options.database(database)).await
    }

    /// The maintenance database: neither the live database nor a restored one, which may have
    /// no connection of ours while they are switched.
    async fn maintenance(&self) -> Result<PgConnection, sqlx::Error> {
        match self.connect(self.maintenance[0]).await {
            Err(err) if err.to_string().contains("does not exist") => {
                self.connect(self.maintenance[1]).await
            }
            other => other,
        }
    }

    /// What the server is (`getServerInfo`).
    pub async fn server_info(&self) -> Result<PostgresServerInfo, sqlx::Error> {
        let mut connection = self.connect(&self.live).await?;
        let row = sqlx::query(
            "SELECT current_setting('server_version_num')::int AS version_num,
                    current_setting('server_version') AS version,
                    current_database()::text AS database,
                    pg_database_size(current_database()) AS size,
                    current_user::text AS user_name,
                    r.rolsuper AS is_superuser,
                    r.rolcreatedb AS can_create_databases,
                    pg_encoding_to_char(d.encoding)::text AS encoding
               FROM pg_roles r, pg_database d
              WHERE r.rolname = current_user AND d.datname = current_database()",
        )
        .fetch_one(&mut connection)
        .await?;
        let _ = connection.close().await;
        let version_num: i32 = row.get("version_num");
        let version: String = row.get("version");
        Ok(PostgresServerInfo {
            major: get_postgres_major(u32::try_from(version_num).unwrap_or(0)),
            version: version
                .split_whitespace()
                .next()
                .unwrap_or_default()
                .to_string(),
            database: row.get("database"),
            size_in_bytes: row.get("size"),
            user: row.get("user_name"),
            is_superuser: row.get("is_superuser"),
            can_create_databases: row.get("can_create_databases"),
            encoding: row.get("encoding"),
        })
    }

    /// What `database` holds.
    pub async fn contents(&self, database: &str) -> Result<PostgresContents, sqlx::Error> {
        let mut connection = self.connect(database).await?;
        let mut counts = Map::new();
        for (key, table) in COUNTED_TABLES {
            if !has_table(&mut connection, &format!("public.\"{table}\"")).await? {
                continue;
            }
            let count: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
                r#"SELECT count(*) FROM public."{table}" WHERE "deletedAt" IS NULL"#
            )))
            .fetch_one(&mut connection)
            .await?;
            counts.insert(key.to_string(), json!(count));
        }
        let last_migration = if has_table(&mut connection, "public.migrations").await? {
            sqlx::query_scalar(
                "SELECT name::text FROM public.migrations ORDER BY timestamp DESC, id DESC LIMIT 1",
            )
            .fetch_optional(&mut connection)
            .await?
        } else {
            None
        };
        let _ = connection.close().await;
        Ok(PostgresContents {
            counts,
            last_migration,
        })
    }

    /// A new, empty database for a restore, with the live one's encoding: one left from before
    /// under its name goes first (`databaseExists`, `dropDatabase`, `createDatabase`).
    pub async fn create(&self, name: &str, encoding: &str) -> Result<(), sqlx::Error> {
        self.drop(name).await?;
        let mut connection = self.maintenance().await?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "CREATE DATABASE {} WITH TEMPLATE template0 ENCODING '{}'",
            quote_identifier(name),
            encoding.replace('\'', "''")
        )))
        .execute(&mut connection)
        .await?;
        let _ = connection.close().await;
        Ok(())
    }

    /// Drops a database the backups made, ending anything still connected to it.
    pub async fn drop(&self, name: &str) -> Result<(), sqlx::Error> {
        let mut connection = self.maintenance().await?;
        end_connections(&mut connection, &[name]).await?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "DROP DATABASE IF EXISTS {}",
            quote_identifier(name)
        )))
        .execute(&mut connection)
        .await?;
        let _ = connection.close().await;
        Ok(())
    }

    /// Puts the restored database in the live one's place (`switchOver`): connections to the
    /// live database are refused and the open ones ended (OneUptime's pools reconnect a moment
    /// later), the live database is renamed aside, and the restored one takes its name. If
    /// anything fails half way, the live database gets its name back and takes connections
    /// again.
    pub async fn switch_over(&self, restored: &str, set_aside: &str) -> Result<(), String> {
        let mut connection = self.maintenance().await.map_err(said)?;
        let mut is_live_renamed = false;
        let switched = self
            .switch_with(&mut connection, restored, set_aside, &mut is_live_renamed)
            .await;
        if let Err(err) = switched {
            // Put the live database back as it was; the error says what happened.
            if is_live_renamed {
                let _ = rename(&mut connection, set_aside, &self.live).await;
            }
            let _ = allow_connections(&mut connection, &self.live, true).await;
            return Err(format!(
                "Could not switch to the restored database: {err}. The current database was kept."
            ));
        }
        let _ = connection.close().await;
        Ok(())
    }

    async fn switch_with(
        &self,
        connection: &mut PgConnection,
        restored: &str,
        set_aside: &str,
        is_live_renamed: &mut bool,
    ) -> Result<(), String> {
        allow_connections(connection, &self.live, false)
            .await
            .map_err(said)?;
        let deadline = tokio::time::Instant::now() + SWITCH_CONNECTIONS_WAIT;
        let databases = [self.live.as_str(), restored];
        while count_connections(connection, &databases)
            .await
            .map_err(said)?
            > 0
        {
            still_waiting(&self.live, deadline)?;
            end_connections(connection, &databases)
                .await
                .map_err(said)?;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        rename(connection, &self.live, set_aside)
            .await
            .map_err(said)?;
        *is_live_renamed = true;
        rename(connection, restored, &self.live)
            .await
            .map_err(said)?;
        allow_connections(connection, set_aside, true)
            .await
            .map_err(said)
    }
}

/// `Ok` while the switch may still wait for the connections to `live` to close; past
/// `deadline`, why it waits no longer.
fn still_waiting(live: &str, deadline: tokio::time::Instant) -> Result<(), String> {
    if tokio::time::Instant::now() <= deadline {
        return Ok(());
    }
    Err(format!(
        "Connections to {live} did not close within {} seconds",
        SWITCH_CONNECTIONS_WAIT.as_secs()
    ))
}

async fn has_table(connection: &mut PgConnection, table: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(table)
        .fetch_one(connection)
        .await
}

/// Ends the connections to `databases` that are not this one.
async fn end_connections(
    connection: &mut PgConnection,
    databases: &[&str],
) -> Result<(), sqlx::Error> {
    let names: Vec<String> = databases.iter().map(ToString::to_string).collect();
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
         WHERE datname = ANY($1) AND pid <> pg_backend_pid()",
    )
    .bind(&names)
    .execute(connection)
    .await
    .map(|_| ())
}

/// How many connections to `databases` there are, besides this one.
async fn count_connections(
    connection: &mut PgConnection,
    databases: &[&str],
) -> Result<i64, sqlx::Error> {
    let names: Vec<String> = databases.iter().map(ToString::to_string).collect();
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = ANY($1) AND pid <> pg_backend_pid()",
    )
    .bind(&names)
    .fetch_one(connection)
    .await
}

async fn allow_connections(
    connection: &mut PgConnection,
    database: &str,
    allowed: bool,
) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(format!(
        "ALTER DATABASE {} WITH ALLOW_CONNECTIONS {allowed}",
        quote_identifier(database)
    )))
    .execute(connection)
    .await
    .map(|_| ())
}

async fn rename(connection: &mut PgConnection, from: &str, to: &str) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(AssertSqlSafe(format!(
        "ALTER DATABASE {} RENAME TO {}",
        quote_identifier(from),
        quote_identifier(to)
    )))
    .execute(connection)
    .await
    .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::{or_skip, TestPgDatabase, TestPgRole};
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    /// A backup or a restore that runs while PostgreSQL's password is rotated (#17484) goes on
    /// with the new one, which the pool has by then.
    #[tokio::test]
    async fn a_run_logs_in_with_the_password_the_pool_has_by_then(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let role = or_skip!(TestPgRole::create("the-first-password").await?);
        let db = or_skip!(TestPgDatabase::create_empty().await?);
        let options: PgConnectOptions = db.url().parse()?;
        let options = options.username(role.name());
        let pool =
            PgPoolOptions::new().connect_lazy_with(options.clone().password("the-first-password"));
        let databases = PostgresDatabases::of(&pool);
        assert_eq!(databases.server_info().await?.user, role.name());

        role.rotate("the-second-password").await?;
        pool.set_connect_options(options.password("the-second-password"));
        assert_eq!(databases.server_info().await?.user, role.name());
        Ok(())
    }

    #[tokio::test]
    async fn the_switch_waits_for_the_connections_until_its_deadline() {
        let later = tokio::time::Instant::now() + Duration::from_secs(60);
        assert_eq!(still_waiting("oneuptimedb", later), Ok(()));
        let passed = tokio::time::Instant::now();
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert_eq!(
            still_waiting("oneuptimedb", passed),
            Err("Connections to oneuptimedb did not close within 15 seconds".to_string())
        );
    }
}
