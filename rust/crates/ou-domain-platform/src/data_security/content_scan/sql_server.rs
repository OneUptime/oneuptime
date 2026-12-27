//! A SQL Server database, sampled (the `SqlServerSession` of Node's
//! `Content/DatabaseSampler.ts`, at `9d77202ce4e`).
//!
//! Each statement runs in a batch of its own with the lock wait, the deadlock priority and the
//! text size that bound it, and asks for a readable secondary where there is one.

use super::sampler::{Column, Table, MAX_VALUE_LENGTH};
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::table_health::default_collector_transport;
use ou_data_source_reader::entra::EntraClient;
use ou_data_source_reader::sql_server::{self, SqlServerClient, SqlServerTarget};
use std::time::Duration;
use tiberius::Row;

const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long one statement may run.
const STATEMENT_TIMEOUT: Duration = Duration::from_secs(30);
const LOCK_TIMEOUT_IN_MS: u64 = 5_000;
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

const SQL_SERVER_SESSION_CLOSED: &str =
    "The SQL Server connection was closed after a previous statement timed out or failed.";

/// A connection to one SQL Server database.
pub(super) struct SqlServerSession {
    client: Option<SqlServerClient>,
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
    /// Signs in to the server that `connection_string` names, at an address approved for it.
    pub(super) async fn open(
        connection_string: &str,
        approved: &ApprovedHosts,
    ) -> Result<Self, String> {
        let target = SqlServerTarget::read(connection_string)?;
        let addresses = approved
            .addresses_of(&target.host)
            .filter(|addrs| !addrs.is_empty())
            .ok_or_else(|| format!("Database host {} could not be reached.", target.host))?;
        let entra = EntraClient::new(default_collector_transport());
        let client = sql_server::open(&target, addresses, APPLICATION_NAME, &entra).await?;
        Ok(Self {
            client: Some(client),
        })
    }

    pub(super) async fn close(mut self) {
        if let Some(client) = self.client.take() {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, client.close()).await;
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
