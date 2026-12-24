//! A SQL Server database, sampled (the `SqlServerSession` of Node's
//! `Content/DatabaseSampler.ts`, at `9d77202ce4e`).
//!
//! Each statement runs in a batch of its own with the lock wait, the deadlock priority and the
//! text size that bound it, and asks for a readable secondary where there is one. The connection
//! string is read in each form a person has one: a URL, JDBC's, or ADO.NET's `Server=...;`.

use super::sampler::{Column, Table, MAX_VALUE_LENGTH};
use crate::data_observability::collection::ApprovedHosts;
use ou_http_kit::{AnswerSize, CountedAnswers};
use std::collections::HashMap;
use std::time::Duration;
use tiberius::{AuthMethod, Client, Config, EncryptionLevel, Row};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt as _};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one statement may run.
const STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);
const LOCK_TIMEOUT_IN_MS: u64 = 5_000;
const DEFAULT_PORT: u16 = 1433;
const APPLICATION_NAME: &str = "oneuptime-data-security";
/// The types converted with an ISO 8601 style, so dates read as dates.
const DATE_TYPES: [&str; 6] = [
    "date",
    "datetime",
    "datetime2",
    "smalldatetime",
    "datetimeoffset",
    "time",
];

/// Where a connection string points, and how it signs in.
#[derive(Clone, PartialEq, Eq)]
pub struct SqlServerTarget {
    /// The server.
    pub host: String,
    /// Its port.
    pub port: u16,
    user: String,
    password: String,
    database: Option<String>,
    is_encrypted: bool,
    trusts_certificate: bool,
}

impl std::fmt::Debug for SqlServerTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlServerTarget")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("database", &self.database)
            .finish_non_exhaustive()
    }
}

fn percent_decoded(text: &str) -> String {
    percent_encoding::percent_decode_str(text)
        .decode_utf8_lossy()
        .into_owned()
}

/// The part of `text` after a `mssql://` or `sqlserver://` scheme, JDBC's included.
fn after_scheme(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let start = if lower.starts_with("jdbc:") { 5 } else { 0 };
    ["mssql://", "sqlserver://"]
        .iter()
        .find(|scheme| lower[start..].starts_with(*scheme))
        .and_then(|scheme| text.get(start + scheme.len()..))
}

/// `key=value` pairs between semicolons, their keys in lower case without spaces, a quoted value
/// without its quotes.
fn pairs_of(text: &str) -> HashMap<String, String> {
    text.split(';')
        .filter_map(|pair| pair.split_once('='))
        .map(|(key, value)| {
            let value = value.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
                .unwrap_or(value);
            (
                key.to_lowercase().split_whitespace().collect::<String>(),
                unquoted.to_string(),
            )
        })
        .collect()
}

fn is_true(value: Option<&String>) -> bool {
    value.is_some_and(|value| matches!(value.to_lowercase().as_str(), "true" | "yes"))
}

fn is_false(value: Option<&String>) -> bool {
    value.is_some_and(|value| matches!(value.to_lowercase().as_str(), "false" | "no" | "optional"))
}

fn first(pairs: &HashMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| pairs.get(*key))
        .filter(|value| !value.is_empty())
        .cloned()
}

/// A server's host and port: `host`, `host:port`, or ADO.NET's `tcp:host,port`. A named instance
/// is found by its name through a service this server never asks, so it takes its port.
fn host_and_port(text: &str) -> (String, u16) {
    let text = text.trim();
    let text = text.strip_prefix("tcp:").unwrap_or(text);
    let text = text.split('\\').next().unwrap_or(text);
    match text.rsplit_once([':', ',']) {
        Some((host, port)) => (
            host.trim().to_string(),
            port.trim().parse().unwrap_or(DEFAULT_PORT),
        ),
        None => (text.to_string(), DEFAULT_PORT),
    }
}

/// `parseSqlServerConnectionString`: where a connection string points, or why it points nowhere.
pub fn read_sql_server_target(connection_string: &str) -> Result<SqlServerTarget, String> {
    const NO_SERVER: &str = "The connection string names no server.";
    let text = connection_string.trim();
    let target = match after_scheme(text) {
        // ADO.NET: Server=host,port;Database=...;User Id=...;Password=...
        None => {
            let pairs = pairs_of(text);
            let server =
                first(&pairs, &["server", "datasource", "address", "addr"]).ok_or(NO_SERVER)?;
            let (host, port) = host_and_port(&server);
            SqlServerTarget {
                host,
                port,
                user: first(&pairs, &["userid", "uid", "user", "username"]).unwrap_or_default(),
                password: first(&pairs, &["password", "pwd"]).unwrap_or_default(),
                database: first(&pairs, &["database", "initialcatalog"]),
                is_encrypted: !is_false(pairs.get("encrypt")),
                trusts_certificate: is_true(pairs.get("trustservercertificate")),
            }
        }
        Some(rest) => {
            let authority = rest.split(';').next().unwrap_or(rest);
            if authority.contains('@') {
                let url = url::Url::parse(&format!("mssql://{rest}"))
                    .map_err(|_| "The connection string is not a URL.".to_string())?;
                let query: HashMap<String, String> = url
                    .query_pairs()
                    .map(|(key, value)| (key.to_lowercase(), value.into_owned()))
                    .collect();
                let path = percent_decoded(url.path().trim_start_matches('/'));
                SqlServerTarget {
                    host: percent_decoded(url.host_str().unwrap_or_default()),
                    port: url.port().unwrap_or(DEFAULT_PORT),
                    user: percent_decoded(url.username()),
                    password: percent_decoded(url.password().unwrap_or_default()),
                    database: Some(path)
                        .filter(|path| !path.is_empty())
                        .or_else(|| first(&query, &["database", "databasename"])),
                    is_encrypted: !is_false(query.get("encrypt")),
                    trusts_certificate: is_true(query.get("trustservercertificate")),
                }
            } else {
                // JDBC: host[:port][;key=value]...
                let (server, options) = rest.split_once(';').unwrap_or((rest, ""));
                let pairs = pairs_of(options);
                let (host, port) = host_and_port(server);
                SqlServerTarget {
                    host,
                    port,
                    user: first(&pairs, &["user", "username"]).unwrap_or_default(),
                    password: first(&pairs, &["password"]).unwrap_or_default(),
                    database: first(&pairs, &["databasename", "database"]),
                    is_encrypted: !is_false(pairs.get("encrypt")),
                    trusts_certificate: is_true(pairs.get("trustservercertificate")),
                }
            }
        }
    };
    if target.host.is_empty() {
        return Err(NO_SERVER.to_string());
    }
    Ok(target)
}

const SQL_SERVER_SESSION_CLOSED: &str =
    "The SQL Server connection was closed after a previous statement timed out or failed.";

/// A connection to one SQL Server database.
pub(super) struct SqlServerSession {
    client: Option<Client<Compat<CountedAnswers<TcpStream>>>>,
}

fn quote(name: &str) -> Result<String, String> {
    if name.is_empty() || name.encode_utf16().count() > 128 || name.contains('\0') {
        return Err("A table or column name could not be quoted safely.".to_string());
    }
    Ok(format!("[{}]", name.replace(']', "]]")))
}

fn text_at(row: &Row, column: &str) -> Option<String> {
    row.try_get::<&str, _>(column)
        .ok()
        .flatten()
        .map(str::to_string)
}

impl SqlServerSession {
    /// Opens a read-only SQL Server session dialed strictly to guard-approved IP addresses from
    /// `approved` (failing closed when none are approved) while preserving `target.host` on the
    /// TDS `Config` for TLS SNI / certificate hostname verification.
    pub(super) async fn open(
        connection_string: &str,
        approved: &ApprovedHosts,
    ) -> Result<Self, String> {
        let target = read_sql_server_target(connection_string)?;
        let addresses = approved
            .addresses_of(&target.host)
            .filter(|addrs| !addrs.is_empty())
            .ok_or_else(|| format!("Database host {} could not be reached.", target.host))?;

        let mut last_error: Option<String> = None;
        for &address in addresses {
            let mut config = Config::new();
            config.host(&target.host);
            config.port(target.port);
            if let Some(database) = &target.database {
                config.database(database);
            }
            config.application_name(APPLICATION_NAME);
            // To a readable secondary, where there is one.
            config.readonly(true);
            config.authentication(AuthMethod::sql_server(&target.user, &target.password));
            config.encryption(if target.is_encrypted {
                EncryptionLevel::Required
            } else {
                EncryptionLevel::Off
            });
            if target.trusts_certificate {
                config.trust_cert();
            }
            let connect = async {
                let tcp = TcpStream::connect((address, target.port))
                    .await
                    .map_err(|error| error.to_string())?;
                let _ = tcp.set_nodelay(true);
                let tcp = CountedAnswers::new(tcp, AnswerSize::of_an_answer());
                Client::connect(config, tcp.compat_write())
                    .await
                    .map_err(|error| error.to_string())
            };
            match tokio::time::timeout(CONNECT_TIMEOUT, connect).await {
                Ok(Ok(client)) => {
                    return Ok(Self {
                        client: Some(client),
                    })
                }
                Ok(Err(error)) => last_error = Some(error),
                Err(_) => last_error = Some("Connecting timed out.".to_string()),
            }
        }
        Err(last_error.unwrap_or_else(|| "No database address to connect to.".to_string()))
    }

    pub(super) async fn close(mut self) {
        if let Some(client) = self.client.take() {
            let _ = tokio::time::timeout(CONNECT_TIMEOUT, client.close()).await;
        }
    }

    /// The rows of one statement, `params` standing for `@P1`, `@P2`...
    async fn rows(&mut self, sql: &str, params: &[&str]) -> Result<Vec<Row>, String> {
        let Some(client) = self.client.as_mut() else {
            return Err(SQL_SERVER_SESSION_CLOSED.to_string());
        };
        let bounded = format!(
            "SET LOCK_TIMEOUT {LOCK_TIMEOUT_IN_MS}; SET DEADLOCK_PRIORITY LOW; SET TEXTSIZE {}; {sql}",
            MAX_VALUE_LENGTH * 2
        );
        let params: Vec<&dyn tiberius::ToSql> = params
            .iter()
            .map(|param| param as &dyn tiberius::ToSql)
            .collect();
        let read = async {
            client
                .query(bounded, &params)
                .await?
                .into_first_result()
                .await
        };
        match tokio::time::timeout(STATEMENT_TIMEOUT, read).await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(error)) => {
                if !matches!(error, tiberius::error::Error::Server(_)) {
                    self.client = None;
                }
                Err(error.to_string())
            }
            Err(_) => {
                self.client = None;
                Err(format!(
                    "The statement ran past {} seconds.",
                    STATEMENT_TIMEOUT.as_secs()
                ))
            }
        }
    }

    pub(super) async fn tables(&mut self, limit: usize) -> Result<Vec<Table>, String> {
        let sql = format!(
            "SELECT TOP ({limit}) t.TABLE_SCHEMA AS table_schema, t.TABLE_NAME AS table_name,
              CAST((SELECT SUM(p.rows) FROM sys.partitions p
                WHERE p.object_id = OBJECT_ID(QUOTENAME(t.TABLE_SCHEMA) + N'.' + QUOTENAME(t.TABLE_NAME))
                  AND p.index_id IN (0, 1)) AS BIGINT) AS estimated_rows
            FROM INFORMATION_SCHEMA.TABLES t
            WHERE t.TABLE_TYPE = 'BASE TABLE'
              AND t.TABLE_SCHEMA NOT IN ('sys', 'INFORMATION_SCHEMA')
              AND COALESCE(OBJECTPROPERTY(OBJECT_ID(QUOTENAME(t.TABLE_SCHEMA) + N'.' + QUOTENAME(t.TABLE_NAME)), 'IsMSShipped'), 0) = 0
            ORDER BY t.TABLE_SCHEMA, t.TABLE_NAME"
        );
        Ok(self
            .rows(&sql, &[])
            .await?
            .iter()
            .filter_map(|row| {
                Some(Table {
                    schema: text_at(row, "table_schema").filter(|text| !text.is_empty())?,
                    name: text_at(row, "table_name").filter(|text| !text.is_empty())?,
                    estimated_rows: row
                        .try_get::<i64, _>("estimated_rows")
                        .ok()
                        .flatten()
                        .unwrap_or(-1),
                })
            })
            .collect())
    }

    pub(super) async fn columns(&mut self, table: &Table) -> Result<Vec<Column>, String> {
        let sql = "SELECT TOP (500) COLUMN_NAME AS column_name, DATA_TYPE AS data_type
            FROM INFORMATION_SCHEMA.COLUMNS
            WHERE TABLE_SCHEMA = @P1 AND TABLE_NAME = @P2
            ORDER BY ORDINAL_POSITION";
        Ok(self
            .rows(sql, &[&table.schema, &table.name])
            .await?
            .iter()
            .filter_map(|row| {
                Some(Column {
                    name: text_at(row, "column_name").filter(|text| !text.is_empty())?,
                    data_type: text_at(row, "data_type").unwrap_or_default().to_lowercase(),
                })
            })
            .collect())
    }

    pub(super) async fn sample(
        &mut self,
        table: &Table,
        columns: &[Column],
        rows: usize,
    ) -> Result<Vec<Vec<Option<String>>>, String> {
        let select = columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                let style = if DATE_TYPES.contains(&column.data_type.as_str()) {
                    ", 126"
                } else {
                    ""
                };
                Ok(format!(
                    "LEFT(CONVERT(NVARCHAR(MAX), {}{style}), {MAX_VALUE_LENGTH}) AS [c{index}]",
                    quote(&column.name)?
                ))
            })
            .collect::<Result<Vec<_>, String>>()?
            .join(", ");
        let from = format!("{}.{}", quote(&table.schema)?, quote(&table.name)?);
        let read = self
            .rows(
                &format!("SELECT TOP ({}) {select} FROM {from}", rows.max(1)),
                &[],
            )
            .await?;
        Ok(read
            .iter()
            .map(|row| {
                (0..columns.len())
                    .map(|index| {
                        row.try_get::<&str, _>(index)
                            .ok()
                            .flatten()
                            .map(str::to_string)
                    })
                    .collect()
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_string_is_read_in_each_form() {
        let url = read_sql_server_target(
            "mssql://reader:p%40ss@db.example.com:1444/shop?encrypt=false&trustServerCertificate=true",
        );
        let expected = SqlServerTarget {
            host: "db.example.com".to_string(),
            port: 1444,
            user: "reader".to_string(),
            password: "p@ss".to_string(),
            database: Some("shop".to_string()),
            is_encrypted: false,
            trusts_certificate: true,
        };
        assert_eq!(url.as_ref(), Ok(&expected));
        let jdbc = read_sql_server_target(
            "jdbc:sqlserver://db.example.com:1444;databaseName=shop;user=reader;password=p@ss;encrypt=false;trustServerCertificate=true",
        );
        assert_eq!(jdbc.as_ref(), Ok(&expected));
        let ado = read_sql_server_target(
            "Server=tcp:db.example.com,1444;Initial Catalog=shop;User Id=reader;Password='p@ss';Encrypt=False;TrustServerCertificate=True",
        );
        assert_eq!(ado.as_ref(), Ok(&expected));
        assert_eq!(
            read_sql_server_target("Server=db;User Id=sa;Password=x")
                .map(|t| (t.port, t.is_encrypted)),
            Ok((1433, true))
        );
        assert!(read_sql_server_target("Password=x").is_err());
        assert!(!format!("{expected:?}").contains("p@ss"));
    }

    #[test]
    fn a_name_is_quoted_by_doubling_its_bracket() {
        assert_eq!(quote("odd]name").as_deref(), Ok("[odd]]name]"));
        assert!(quote(&"x".repeat(129)).is_err());
    }

    #[tokio::test]
    async fn sql_server_session_fails_closed_without_approved_hosts_and_dials_pinned_ip() {
        let empty = ApprovedHosts::default();
        let err = SqlServerSession::open(
            "mssql://reader:secret@db.test.invalid:1433/shop?encrypt=false",
            &empty,
        )
        .await
        .err()
        .unwrap_or_default();
        assert_eq!(err, "Database host db.test.invalid could not be reached.");

        // Bind a local TCP listener on loopback and approve `db.test.invalid` -> 127.0.0.1.
        // If SqlServerSession::open dialed `db.test.invalid` via OS DNS it would fail DNS lookup
        // instead of reaching our listener; accepting a connection proves it dialed the pinned IP.
        let Ok(listener) = tokio::net::TcpListener::bind("127.0.0.1:0").await else {
            return;
        };
        let Ok(addr) = listener.local_addr() else {
            return;
        };
        let accepted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let accepted_flag = std::sync::Arc::clone(&accepted);
        let server = tokio::spawn(async move {
            if let Ok((_stream, _peer)) = listener.accept().await {
                accepted_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let mut approved = ApprovedHosts::default();
        approved.approve("db.test.invalid", vec![addr.ip()]);
        let conn = format!(
            "mssql://reader:secret@db.test.invalid:{}/shop?encrypt=false",
            addr.port()
        );
        // Server closes immediately after accept (no TDS handshake), so open returns an error,
        // AFTER dialing our pinned loopback address.
        let _ = SqlServerSession::open(&conn, &approved).await;
        let _ = server.await;
        assert!(
            accepted.load(std::sync::atomic::Ordering::SeqCst),
            "SqlServerSession::open must dial the pinned approved IP, not re-resolve db.test.invalid"
        );
    }

    #[tokio::test]
    async fn closed_sql_server_session_fails_fast() {
        let mut session = SqlServerSession { client: None };
        assert_eq!(
            session.rows("SELECT 1", &[]).await.err().as_deref(),
            Some(SQL_SERVER_SESSION_CLOSED)
        );
    }
}
