//! PostgreSQL's databases, as a backup, a restore and a restore drill use them (Node's
//! `ee/Server/Backup/Postgres/PostgresBackupEngine.ts`): what the server is and what a
//! database holds, the new database a restore fills beside the live one, and the switch that
//! puts it in the live one's place.
//!
//! A restore never touches the live database until the end: the backup goes into a new
//! database beside it, is checked, and only then switched in - the live database renamed
//! aside, the restored one renamed to its name - in one transaction, with the open connections
//! ended and new ones waiting for that moment. OneUptime keeps working on the current data while
//! the restore runs, and reconnects to the restored data right after the switch. The user
//! needs CREATEDB (OneUptime's bundled PostgreSQL connects as a superuser, which has it).

use crate::backup_engine::said;
use crate::postgres_tools::get_postgres_major;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, Connection, PgConnection, PgPool, Row};
use std::pin::pin;
use std::time::Duration;
use tokio::time::error::Elapsed;
use tokio::time::{interval, sleep, timeout, Instant};

/// How long the switch waits for the connections it ends to go, and for a PostgreSQL that went
/// away in the middle of it to answer again. Twice as long, and the switch is given up.
const SWITCH_WAIT: Duration = Duration::from_secs(15);

/// How often the connections are ended while the switch waits for them to go.
const END_CONNECTIONS_EVERY: Duration = Duration::from_millis(250);

/// What PostgreSQL answers where a database has connections, and so cannot be renamed.
const OBJECT_IN_USE: &str = "55006";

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
    /// [`SWITCH_WAIT`], or less in a test.
    switch_wait: Duration,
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
            switch_wait: SWITCH_WAIT,
        }
    }

    /// The same, making databases from `maintenance`: the first of them that opens (tests).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_maintenance_databases(mut self, maintenance: [&'static str; 2]) -> Self {
        self.maintenance = maintenance;
        self
    }

    /// The same, with a switch that waits for `wait` at most (tests).
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_switch_wait(mut self, wait: Duration) -> Self {
        self.switch_wait = wait;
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
        postgres_server_info_from_row(&row)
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

    /// Puts the restored database in the live one's place (`switchOver`): the live database is
    /// renamed aside, and the restored one takes its name. Both happen in one transaction, so
    /// PostgreSQL itself keeps the live database as it was where anything fails half way, this
    /// server stops, or its connection breaks (#17866).
    pub async fn switch_over(&self, restored: &str, set_aside: &str) -> Result<(), String> {
        let mut connection = self.maintenance().await.map_err(said)?;
        let new = database_id(&mut connection, restored).await.map_err(said)?;
        let renamed = self.rename_both(connection, restored, set_aside);
        let renamed = timeout(self.switch_wait * 2, renamed).await;
        let silent = |_| Err("PostgreSQL did not answer in time".to_string());
        let Err(err) = renamed.unwrap_or_else(silent) else {
            return Ok(());
        };
        // The answer to a switch that was made can be lost with the connection.
        let kept = match self.live_id().await {
            Ok(live) if live.is_some() && live == new => return Ok(()),
            Ok(_) => "The current database was kept.".to_string(),
            Err(_) => format!("PostgreSQL does not answer any more. If it has a database called {set_aside}, that is the data from before, and the restored data is in its place."),
        };
        Err(format!(
            "Could not switch to the restored database: {err}. {kept}"
        ))
    }

    /// Renames both databases. PostgreSQL renames none that has connections, so they are ended
    /// until it has: while it waits for them to go, it lets no new one in.
    async fn rename_both(
        &self,
        mut ending: PgConnection,
        restored: &str,
        set_aside: &str,
    ) -> Result<(), String> {
        let mut renaming = self.maintenance().await.map_err(said)?;
        let databases = [self.live.as_str(), restored];
        let deadline = Instant::now() + self.switch_wait;
        loop {
            let mut ended = Ok(());
            let mut rounds = interval(END_CONNECTIONS_EVERY);
            let renamed = {
                let mut names = pin!(self.change_names(&mut renaming, restored, set_aside));
                loop {
                    tokio::select! {
                        renamed = &mut names => break renamed,
                        _ = rounds.tick() => ended = end_connections(&mut ending, &databases).await,
                    }
                }
            };
            match renamed {
                Err(err) if is_in_use(&err) => {
                    still_waiting(&self.live, self.switch_wait, deadline, ended)?;
                }
                renamed => {
                    let _ = renaming.close().await;
                    let _ = ending.close().await;
                    return renamed.map_err(said);
                }
            }
        }
    }

    /// Both new names, or neither: PostgreSQL also gives up by itself where nothing more comes
    /// over the connection.
    async fn change_names(
        &self,
        connection: &mut PgConnection,
        restored: &str,
        set_aside: &str,
    ) -> Result<(), sqlx::Error> {
        let mut transaction = connection.begin().await?;
        sqlx::raw_sql(AssertSqlSafe(format!(
            "SET LOCAL idle_in_transaction_session_timeout = {}",
            self.switch_wait.as_millis()
        )))
        .execute(&mut *transaction)
        .await?;
        rename(&mut transaction, &self.live, set_aside).await?;
        rename(&mut transaction, restored, &self.live).await?;
        transaction.commit().await
    }

    /// Which database has the live one's name, asked until PostgreSQL answers or the wait is over.
    async fn live_id(&self) -> Result<Option<i64>, Elapsed> {
        let answered = async {
            loop {
                let asked = async {
                    let mut connection = self.maintenance().await?;
                    database_id(&mut connection, &self.live).await
                };
                match asked.await {
                    Ok(id) => return id,
                    Err(_) => sleep(END_CONNECTIONS_EVERY).await,
                }
            }
        };
        timeout(self.switch_wait, answered).await
    }
}

/// Whether a database was not renamed because it has connections.
fn is_in_use(err: &sqlx::Error) -> bool {
    let code = err.as_database_error().and_then(|err| err.code());
    code.as_deref() == Some(OBJECT_IN_USE)
}

/// `Ok` while the switch may still wait for the connections to `live` to close; past
/// `deadline`, why it waits no longer: where they could not be ended, with what PostgreSQL said.
fn still_waiting(
    live: &str,
    wait: Duration,
    deadline: Instant,
    ended: Result<(), sqlx::Error>,
) -> Result<(), String> {
    if Instant::now() <= deadline {
        return Ok(());
    }
    let why = ended.map_or_else(|err| format!(" ({err})"), |()| String::new());
    Err(format!(
        "Connections to {live} did not close within {} seconds{why}",
        wait.as_secs()
    ))
}

/// A database's own number, which it keeps when it is renamed.
async fn database_id(
    connection: &mut PgConnection,
    database: &str,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar("SELECT oid::bigint FROM pg_database WHERE datname = $1")
        .bind(database)
        .fetch_optional(connection)
        .await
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

fn postgres_server_info_from_row(
    row: &sqlx::postgres::PgRow,
) -> Result<PostgresServerInfo, sqlx::Error> {
    let version_num: i32 = row.try_get("version_num")?;
    let version: String = row.try_get("version")?;
    Ok(PostgresServerInfo {
        major: get_postgres_major(u32::try_from(version_num).unwrap_or(0)),
        version: version
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string(),
        database: row.try_get("database")?,
        size_in_bytes: row.try_get("size")?,
        user: row.try_get("user_name")?,
        is_superuser: row.try_get("is_superuser")?,
        can_create_databases: row.try_get("can_create_databases")?,
        encoding: row.try_get("encoding")?,
    })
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

    #[test]
    fn the_switch_waits_for_the_connections_until_its_deadline() {
        let (wait, now) = (Duration::from_secs(15), Instant::now());
        let waits = |deadline: Instant, ended| still_waiting("oneuptimedb", wait, deadline, ended);
        assert_eq!(waits(now + wait, Ok(())), Ok(()));
        let passed = now - Duration::from_millis(5);
        let said = "Connections to oneuptimedb did not close within 15 seconds";
        assert_eq!(waits(passed, Ok(())), Err(said.to_string()));
        let refused = sqlx::Error::Protocol("permission denied".to_string());
        let why = refused.to_string();
        assert_eq!(waits(passed, Err(refused)), Err(format!("{said} ({why})")));
    }

    #[tokio::test]
    async fn server_info_row_reader_returns_error_on_missing_column_without_panicking(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let bad_row = sqlx::query(r#"SELECT 1 AS "wrong""#)
            .fetch_one(&pool)
            .await?;
        assert!(postgres_server_info_from_row(&bad_row).is_err());
        Ok(())
    }
}
