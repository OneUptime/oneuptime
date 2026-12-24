//! `pg_dump` and `pg_restore` of the test's own, as backups and restores call them: neither
//! PostgreSQL's client tools nor a server they fit are on every machine the tests run on. The
//! dump is a few bytes; a restore fills the database it is given with the one the test says the
//! dump holds, in PostgreSQL itself (a copy of it as a template), so what comes after a restore
//! meets a real database. Included by the test files that need it (`#[path]`), so not every file
//! uses every helper.
#![allow(dead_code)]

use axum::extract::{Query, State};
use axum::routing::get;
use axum::Router;
use parking_lot::Mutex;
use sqlx::{AssertSqlSafe, ConnectOptions, Connection, PgPool};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

/// What every dump starts with, and the rest of it.
pub const DUMP: &str = "PGDMP a custom-format archive";

/// The tools, in a folder of their own.
#[derive(Debug)]
pub struct PostgresTools {
    dir: tempfile::TempDir,
    restores: Restores,
}

#[derive(Debug, Clone)]
struct Restores {
    server: PgPool,
    /// The database whose copy a restore makes.
    holds: Arc<Mutex<Option<String>>>,
    /// The databases restored into.
    into: Arc<Mutex<Vec<String>>>,
}

async fn fill(
    State(restores): State<Restores>,
    Query(query): Query<HashMap<String, String>>,
) -> String {
    let database = query.get("database").cloned().unwrap_or_default();
    restores.into.lock().push(database.clone());
    let holds = restores.holds.lock().clone();
    let filled = async {
        let server = restores.server.connect_options().as_ref().clone();
        let mut connection = server.database("postgres").connect().await?;
        // The database it restores into is empty: a copy takes its place.
        for statement in [
            format!("DROP DATABASE \"{database}\" WITH (FORCE)"),
            format!(
                "CREATE DATABASE \"{database}\" TEMPLATE \"{}\"",
                holds.unwrap_or_else(|| "template0".to_string())
            ),
        ] {
            sqlx::raw_sql(AssertSqlSafe(statement))
                .execute(&mut connection)
                .await?;
        }
        connection.close().await
    };
    match filled.await {
        Ok(()) => "filled".to_string(),
        Err(err) => format!("not restored: {err}"),
    }
}

impl PostgresTools {
    /// The tools of PostgreSQL 18, for the server `pool` is connected to. The dump takes
    /// `seconds`.
    pub async fn new(pool: &PgPool, seconds: f32) -> Result<Self, Box<dyn std::error::Error>> {
        let restores = Restores {
            server: pool.clone(),
            holds: Arc::default(),
            into: Arc::default(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = Router::new()
            .route("/fill", get(fill))
            .with_state(restores.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        let tools = Self {
            dir: tempfile::TempDir::new()?,
            restores,
        };
        tools.write(
            "pg_dump",
            &format!(
                r#"
[ "$1" = "--version" ] && echo "pg_dump (PostgreSQL) 18.1" && exit 0
echo "$PGPASSWORD" >> "$(dirname "$0")/passwords"
readlink "/proc/$$/fd/1" >> "$(dirname "$0")/archives"
sleep {seconds}
printf '{DUMP}'
"#
            ),
        )?;
        tools.write(
            "pg_restore",
            &format!(
                r#"
[ "$1" = "--version" ] && echo "pg_restore (PostgreSQL) 18.1" && exit 0
readlink "/proc/$$/fd/0" >> "$(dirname "$0")/archives"
start="$(head -c 5)"
if [ -z "$start" ]; then
  echo "pg_restore: error: input file is too short (read 0, expected 5)" >&2
  exit 1
fi
if [ "$start" != "PGDMP" ]; then
  echo "pg_restore: error: input file does not appear to be a valid archive" >&2
  exit 1
fi
if [ "$1" = "--list" ]; then
  echo "1; 1259 16384 TABLE public Project postgres"
  exit 0
fi
echo "$PGPASSWORD" >> "$(dirname "$0")/passwords"
database="${{1#--dbname=}}"
cat > /dev/null
exec 3<>/dev/tcp/127.0.0.1/{port}
printf 'GET /fill?database=%s HTTP/1.0\r\n\r\n' "$database" >&3
answer="$(cat <&3)"
case "$answer" in
  *filled) exit 0 ;;
  *) echo "pg_restore: error: ${{answer##*$'\r\n'}}" >&2; exit 1 ;;
esac
"#
            ),
        )?;
        Ok(tools)
    }

    /// Writes one of the tools anew.
    pub fn write(&self, tool: &str, script: &str) -> std::io::Result<()> {
        let path = self.dir.path().join(tool);
        std::fs::write(&path, format!("#!/bin/bash\n{script}"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
    }

    /// The setting that has a server use them.
    pub fn setting(&self) -> (&'static str, String) {
        let dir = self.dir.path().to_string_lossy().into_owned();
        ("BACKUP_POSTGRES_BIN_DIR", dir)
    }

    /// Every dump holds the database `name` from now on: nothing may be connected to it.
    pub fn every_dump_holds(&self, name: &str) {
        *self.restores.holds.lock() = Some(name.to_string());
    }

    /// The databases restored into.
    pub fn restored_into(&self) -> Vec<String> {
        self.restores.into.lock().clone()
    }

    /// Where each dump was written to and each restore, and each list, read from, a line each: a
    /// pipe, or a file's path.
    pub fn archives(&self) -> std::io::Result<String> {
        std::fs::read_to_string(self.dir.path().join("archives"))
    }

    /// The password each dump and each restore was given, a line each.
    pub fn passwords(&self) -> std::io::Result<String> {
        std::fs::read_to_string(self.dir.path().join("passwords"))
    }
}

/// The name of the database `pool` is connected to.
pub fn database_of(pool: &PgPool) -> String {
    let options = pool.connect_options();
    options.get_database().unwrap_or_default().to_string()
}
