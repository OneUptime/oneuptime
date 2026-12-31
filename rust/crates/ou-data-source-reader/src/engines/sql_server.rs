//! Microsoft SQL Server collector over `tiberius` (Node's `SqlServerCatalog` in
//! `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! Connects with `ApplicationIntent=ReadOnly`, TLS encryption enabled by default, and pins TCP
//! dialing to addresses approved by [`ou_http_kit::Hosts`] while keeping TLS SNI on the original
//! host. Every query runs with `SET LOCK_TIMEOUT 5000; SET DEADLOCK_PRIORITY LOW;`.

use crate::engines::http::EngineError;
use crate::engines::{
    asset_kind, clamp_utf16, data_table_key, read_column_row, read_count_cell, read_lookback,
    read_text_cell, read_view_lineage, CatalogRead, CatalogSession, CheckLimits,
    EngineCollectOptions, LineageRead, RawTable, APPLICATION_NAME, CONNECT_TIMEOUT,
    LOCK_TIMEOUT_IN_MS, MAX_IDENTIFIER_LENGTH, MAX_LINEAGE_EDGES_PER_COLLECTION,
    READ_REPLICA_WARNING, STATEMENT_TIMEOUT,
};
use crate::entra::EntraClient;
use crate::sql_server::{
    self, numbered_parameters, tiberius_row, SqlServerClient, SqlServerTarget,
};
use async_trait::async_trait;
use ou_database_agent::rows::{Cell, Row};
use ou_http_kit::Hosts;
use ou_security_connectors::transport::ConnectorTransport;
use std::collections::HashMap;
use std::sync::Arc;
use tiberius::Query as TdsQuery;

/// Maps a SQL Server `sys.objects.type` (`U` / `V`) to a Data Asset kind (`readSqlServerKind`).
pub fn read_sql_server_kind(cell: &Cell) -> Option<&'static str> {
    match cell.as_text()?.trim().to_uppercase().as_str() {
        "U" => Some(asset_kind::TABLE),
        "V" => Some(asset_kind::VIEW),
        _ => None,
    }
}

enum SqlServerParam<'a> {
    Int(i64),
    Text(&'a str),
}

const SQL_SERVER_CONNECTION_CLOSED: &str =
    "The SQL Server connection was closed after a previous statement timed out or failed.";

/// SQL Server catalog session (`SqlServerCatalog`).
pub struct SqlServerCatalog {
    client: Option<SqlServerClient>,
}

impl SqlServerCatalog {
    /// Signs in to the server that `connection_string` names, at an address approved for it.
    /// `transport` asks Microsoft Entra ID for the token of a string that signs in with one.
    pub async fn open(
        connection_string: &str,
        hosts: &dyn Hosts,
        transport: Arc<dyn ConnectorTransport>,
    ) -> Result<Self, EngineError> {
        let entra = EntraClient::new(transport);
        Self::open_with_entra(connection_string, hosts, &entra).await
    }

    /// Signs in to the server that `connection_string` names using a preconfigured [`EntraClient`]
    /// (for example with probe machine identity enabled).
    pub async fn open_with_entra(
        connection_string: &str,
        hosts: &dyn Hosts,
        entra: &EntraClient,
    ) -> Result<Self, EngineError> {
        let target = SqlServerTarget::read(connection_string).map_err(EngineError::plain)?;
        let client = sql_server::open(&target, hosts, APPLICATION_NAME, entra)
            .await
            .map_err(EngineError::plain)?;
        Ok(Self::from_client(client))
    }

    /// Wraps an already-opened [`SqlServerClient`] in a [`SqlServerCatalog`].
    pub fn from_client(client: SqlServerClient) -> Self {
        Self {
            client: Some(client),
        }
    }

    /// Runs a statement that begins or ends a transaction. As a batch: [`Self::run`] sends a call
    /// of `sp_executesql`, which SQL Server fails when it leaves more transactions than it found.
    async fn run_batch(&mut self, sql: &str) -> Result<(), EngineError> {
        let Some(client) = self.client.as_mut() else {
            return Err(EngineError::plain(SQL_SERVER_CONNECTION_CLOSED));
        };
        let fut = async { client.simple_query(sql).await?.into_results().await };
        let told = match tokio::time::timeout(STATEMENT_TIMEOUT, fut).await {
            Ok(Ok(_)) => return Ok(()),
            Ok(Err(err)) => EngineError::plain(err.to_string()),
            Err(_) => EngineError::plain("SQL Server statement timed out."),
        };
        self.client = None;
        Err(told)
    }

    async fn run(
        &mut self,
        sql: &str,
        params: &[SqlServerParam<'_>],
    ) -> Result<Vec<Row>, EngineError> {
        let Some(client) = self.client.as_mut() else {
            return Err(EngineError::plain(SQL_SERVER_CONNECTION_CLOSED));
        };
        let rewritten = numbered_parameters(sql, params.len());
        let prefixed = format!(
            "SET LOCK_TIMEOUT {LOCK_TIMEOUT_IN_MS}; SET DEADLOCK_PRIORITY LOW; {rewritten}"
        );
        let fut = async {
            let mut query = TdsQuery::new(prefixed);
            for param in params {
                match param {
                    SqlServerParam::Int(n) => query.bind(*n),
                    SqlServerParam::Text(s) => query.bind(*s),
                }
            }
            let rows = query.query(client).await?.into_first_result().await?;
            Ok::<Vec<Row>, tiberius::error::Error>(rows.iter().map(tiberius_row).collect())
        };
        match tokio::time::timeout(STATEMENT_TIMEOUT, fut).await {
            Ok(Ok(rows)) => Ok(rows),
            Ok(Err(err)) => {
                // Only clean TDS server error tokens leave the wire framing synchronized; any
                // I/O, TLS, or protocol error leaves the connection poisoned and must drop it.
                if !matches!(err, tiberius::error::Error::Server(_)) {
                    self.client = None;
                }
                Err(EngineError::plain(err.to_string()))
            }
            Err(_) => {
                self.client = None;
                Err(EngineError::plain("SQL Server statement timed out."))
            }
        }
    }
}

#[async_trait]
impl CatalogSession for SqlServerCatalog {
    async fn is_busy(&mut self) -> Result<bool, EngineError> {
        let rows = self
            .run(
                "SELECT SUM(runnable_tasks_count) AS waiting, COUNT(*) AS schedulers
                 FROM sys.dm_os_schedulers WHERE status = 'VISIBLE ONLINE'",
                &[],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(false);
        };
        let waiting = read_count_cell(row.get("waiting"));
        let schedulers = read_count_cell(row.get("schedulers"));
        Ok(matches!((waiting, schedulers), (Some(w), Some(s)) if w > s))
    }

    async fn read_lineage(
        &mut self,
        options: &EngineCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        if read_lookback(options) == 0 {
            return Ok(LineageRead::default());
        }
        let max_edges = MAX_LINEAGE_EDGES_PER_COLLECTION as i64;
        Ok(read_view_lineage(|| async {
            self.run(
                "SELECT DISTINCT TOP (@p0) vs.name AS downstream_schema, v.name AS downstream_table,
                   os.name AS upstream_schema, o.name AS upstream_table
                 FROM sys.sql_expression_dependencies d
                 JOIN sys.views v ON v.object_id = d.referencing_id
                 JOIN sys.schemas vs ON vs.schema_id = v.schema_id
                 JOIN sys.objects o ON o.object_id = d.referenced_id
                 JOIN sys.schemas os ON os.schema_id = o.schema_id
                 WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 AND v.is_ms_shipped = 0
                   AND o.object_id <> v.object_id
                 ORDER BY downstream_schema, downstream_table, upstream_schema, upstream_table",
                &[SqlServerParam::Int(max_edges)],
            )
            .await
        })
        .await)
    }

    async fn read(&mut self, options: &EngineCollectOptions) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let max_tables = options.max_tables as i64;
        let max_columns = options.max_columns as i64;

        let table_rows = self
            .run(
                "SELECT TOP (@p0) s.name AS table_schema, o.name AS table_name, o.type AS object_type,
                   (SELECT SUM(p.rows) FROM sys.partitions p
                     WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)) AS estimated_rows
                 FROM sys.objects o
                 JOIN sys.schemas s ON s.schema_id = o.schema_id
                 WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0
                 ORDER BY s.name, o.name",
                &[SqlServerParam::Int(max_tables)],
            )
            .await?;

        let role_rows = self
            .run(
                "SELECT CAST(DATABASEPROPERTYEX(DB_NAME(), 'Updateability') AS nvarchar(20)) AS updateability",
                &[],
            )
            .await?;
        let is_replica = role_rows
            .first()
            .and_then(|r| r.get("updateability").as_text())
            .is_some_and(|v| v == "READ_ONLY");
        if is_replica {
            warnings.push(READ_REPLICA_WARNING.to_string());
        }

        struct TableStats {
            size_in_bytes: Option<u64>,
            seconds_since_change: Option<u64>,
            write_count: Option<u64>,
            read_count: Option<u64>,
            seconds_since_read: Option<u64>,
        }

        let mut statistics: HashMap<String, TableStats> = HashMap::new();
        match self
            .run(
                "SELECT TOP (@p0) s.name AS table_schema, o.name AS table_name,
                   (SELECT SUM(ps.reserved_page_count) FROM sys.dm_db_partition_stats ps
                     WHERE ps.object_id = o.object_id) * CAST(8192 AS bigint) AS size_bytes,
                   (SELECT DATEDIFF(SECOND, MAX(u.last_user_update), GETDATE()) FROM sys.dm_db_index_usage_stats u
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS seconds_since_change,
                   (SELECT SUM(u.user_updates) FROM sys.dm_db_index_usage_stats u
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS write_count,
                   (SELECT SUM(u.user_seeks + u.user_scans + u.user_lookups) FROM sys.dm_db_index_usage_stats u
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS read_count,
                   (SELECT DATEDIFF(SECOND, MAX(r.last_read), GETDATE())
                     FROM sys.dm_db_index_usage_stats u
                     CROSS APPLY (VALUES (u.last_user_seek), (u.last_user_scan), (u.last_user_lookup)) AS r(last_read)
                     WHERE u.database_id = DB_ID() AND u.object_id = o.object_id) AS seconds_since_read
                 FROM sys.objects o
                 JOIN sys.schemas s ON s.schema_id = o.schema_id
                 WHERE o.type = 'U' AND o.is_ms_shipped = 0
                 ORDER BY s.name, o.name",
                &[SqlServerParam::Int(max_tables)],
            )
            .await
        {
            Ok(stat_rows) => {
                for row in &stat_rows {
                    let schema = row.get("table_schema").as_text().unwrap_or_default();
                    let name = row.get("table_name").as_text().unwrap_or_default();
                    statistics.insert(
                        data_table_key(&schema, &name),
                        TableStats {
                            size_in_bytes: read_count_cell(row.get("size_bytes")),
                            seconds_since_change: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("seconds_since_change"))
                            },
                            write_count: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("write_count"))
                            },
                            read_count: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("read_count"))
                            },
                            seconds_since_read: if is_replica {
                                None
                            } else {
                                read_count_cell(row.get("seconds_since_read"))
                            },
                        },
                    );
                }
            }
            Err(err) => {
                warnings.push(format!(
                    "Sizes and last updates were left out (the login needs VIEW DATABASE STATE): {}",
                    clamp_utf16(&err.message, 200)
                ));
            }
        }

        let mut tables = Vec::new();
        for row in &table_rows {
            let Some(kind) = read_sql_server_kind(row.get("object_type")) else {
                continue;
            };
            let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
            let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
            if name.is_empty() {
                continue;
            }
            let is_table = kind == asset_kind::TABLE;
            let stats = statistics.get(&data_table_key(&schema, &name));
            tables.push(RawTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: if is_table {
                    read_count_cell(row.get("estimated_rows"))
                } else {
                    None
                },
                size_in_bytes: stats.and_then(|s| s.size_in_bytes),
                write_count: stats.and_then(|s| s.write_count),
                seconds_since_change: stats.and_then(|s| s.seconds_since_change),
                read_count: stats.and_then(|s| s.read_count),
                seconds_since_read: stats.and_then(|s| s.seconds_since_read),
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        let seconds_since_stats_reset = self
            .run(
                "SELECT DATEDIFF(SECOND, sqlserver_start_time, GETDATE()) AS seconds FROM sys.dm_os_sys_info",
                &[],
            )
            .await
            .ok()
            .and_then(|rows| rows.first().and_then(|r| read_count_cell(r.get("seconds"))));

        let column_rows = self
            .run(
                "SELECT TOP (@p0) TABLE_SCHEMA AS table_schema, TABLE_NAME AS table_name, COLUMN_NAME AS column_name,
                   DATA_TYPE + CASE
                     WHEN CHARACTER_MAXIMUM_LENGTH IS NULL THEN ''
                     WHEN CHARACTER_MAXIMUM_LENGTH = -1 THEN '(max)'
                     ELSE '(' + CAST(CHARACTER_MAXIMUM_LENGTH AS varchar(12)) + ')'
                   END AS data_type,
                   IS_NULLABLE AS is_nullable, ORDINAL_POSITION AS ordinal_position
                 FROM INFORMATION_SCHEMA.COLUMNS
                 WHERE TABLE_SCHEMA NOT IN ('sys', 'INFORMATION_SCHEMA')
                 ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION",
                &[SqlServerParam::Int(max_columns)],
            )
            .await?;

        let columns = column_rows.iter().filter_map(read_column_row).collect();

        Ok(CatalogRead {
            tables,
            columns,
            warnings,
            seconds_since_stats_reset,
            ..CatalogRead::default()
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let bound: Vec<SqlServerParam<'_>> = params
            .iter()
            .map(|s| SqlServerParam::Text(s.as_str()))
            .collect();
        // Defense in depth: wrap aggregate/custom-SQL execution in an explicit transaction
        // that is always rolled back (ApplicationIntent=ReadOnly alone is ignored on
        // standalone/primary SQL Server instances).
        self.run_batch("BEGIN TRANSACTION").await?;
        let outcome = self.run(sql, &bound).await;
        if self.client.is_some()
            && self
                .run_batch("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION")
                .await
                .is_err()
        {
            self.client = None;
        }
        outcome
    }

    async fn close(mut self: Box<Self>) {
        if let Some(client) = self.client.take() {
            let _ = tokio::time::timeout(CONNECT_TIMEOUT, client.close()).await;
        }
    }
}

impl std::fmt::Debug for SqlServerCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlServerCatalog").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::{answer, FakeApi};
    use serde_json::json;

    #[tokio::test]
    async fn closed_sql_server_catalog_fails_fast_instead_of_reusing_poisoned_connection() {
        let mut catalog = SqlServerCatalog { client: None };
        let err = catalog
            .run("SELECT 1", &[])
            .await
            .err()
            .map(EngineError::into_message);
        assert_eq!(err.as_deref(), Some(SQL_SERVER_CONNECTION_CLOSED));
    }

    #[test]
    fn classifies_sql_server_object_kinds() {
        assert_eq!(
            read_sql_server_kind(&Cell::Text("U ".to_string())),
            Some(asset_kind::TABLE)
        );
        assert_eq!(
            read_sql_server_kind(&Cell::Text("V".to_string())),
            Some(asset_kind::VIEW)
        );
        assert_eq!(read_sql_server_kind(&Cell::Text("P".to_string())), None);
    }

    #[tokio::test]
    async fn sql_server_catalog_open_refusals_and_closed_session_methods() {
        let empty = crate::engines::TestApprovedHosts::default();
        let transport: Arc<dyn ConnectorTransport> =
            FakeApi::new(|_, _| Ok(answer(500, &json!({}))));
        for unreached in [
            "Database=only",
            "mssql://u:p@unapproved.example.com:1433/db",
        ] {
            let catalog = SqlServerCatalog::open(unreached, &empty, transport.clone()).await;
            assert!(catalog.is_err(), "{unreached}");
        }

        // Approved loopback port that closes immediately exercises TCP connect + error path cleanly.
        if let Ok(listener) = tokio::net::TcpListener::bind("127.0.0.1:0").await {
            if let Ok(addr) = listener.local_addr() {
                drop(listener);
                let mut approved = crate::engines::TestApprovedHosts::default();
                approved.approve("127.0.0.1", vec![std::net::IpAddr::from([127, 0, 0, 1])]);
                assert!(SqlServerCatalog::open(
                    &format!(
                        "mssql://u:p@127.0.0.1:{}/db?encrypt=false&trustServerCertificate=true",
                        addr.port()
                    ),
                    &approved,
                    transport,
                )
                .await
                .is_err());
            }
        }

        // Closed SqlServerCatalog exercises CatalogSession trait methods & Debug.
        let mut cat = SqlServerCatalog { client: None };
        assert!(format!("{cat:?}").contains("SqlServerCatalog"));
        assert!(cat.is_busy().await.is_err());
        let mut opts = EngineCollectOptions::new();
        assert!(cat.read(&opts).await.is_err());
        opts.query_history_lookback_in_seconds = 0;
        assert!(cat.read_lineage(&opts).await.is_ok());
        opts.query_history_lookback_in_seconds = 3600;
        let lin_err = cat.read_lineage(&opts).await;
        assert!(lin_err.ok().is_some_and(|l| !l.warnings.is_empty()));
        assert!(cat
            .read_aggregate("SELECT @p0", &["a".into()], None)
            .await
            .is_err());
        Box::new(cat).close().await;
    }
}
