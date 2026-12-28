//! Oracle Database collector (Node's `OracleConnection.ts` and `OracleCatalog` in
//! `TableHealthCollector.ts`, at `9d77202ce4e`).
//!
//! A process of its own reads the database ([`ou_oracle_reader`]), over one connection for every
//! statement of the collection. Every query runs inside a transaction that is only read and
//! rolled back, bounded by `STATEMENT_TIMEOUT`.

use crate::data_observability::asset_facts::{asset_kind, data_table_key};
use crate::data_observability::check_planner::CheckLimits;
use crate::data_observability::collection::ApprovedHosts;
use crate::data_observability::engines::http::EngineError;
use crate::data_observability::engines::{
    read_column_row, read_count_cell, read_text_cell, read_view_lineage, CatalogRead,
    CatalogSession, LineageRead, RawTable, CONNECT_TIMEOUT, MAX_IDENTIFIER_LENGTH,
    STATEMENT_TIMEOUT,
};
use crate::data_observability::js::clamp_utf16;
use crate::data_observability::table_health::{
    TableHealthCollectOptions, MAX_COLUMNS_PER_COLLECTION, MAX_LINEAGE_EDGES_PER_COLLECTION,
};
use async_trait::async_trait;
use ou_database_agent::rows::Row;
use ou_oracle_reader::{Bind as OracleBind, Limits, OracleDatabase, OracleSettings};
use std::collections::{HashMap, HashSet};

fn oracle_user_join(alias: &str, column: &str) -> String {
    format!(
        "JOIN all_users {alias} ON {alias}.username = {column} AND {alias}.oracle_maintained = 'N'"
    )
}

/// What reads the database for a catalog.
#[async_trait]
trait OracleSession: Send + Sync {
    async fn rows(&self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, String>;
    async fn close(self: Box<Self>);
}

#[async_trait]
impl OracleSession for OracleDatabase {
    async fn rows(&self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, String> {
        self.query(sql, binds, MAX_COLUMNS_PER_COLLECTION).await
    }

    async fn close(self: Box<Self>) {
        OracleDatabase::close(*self).await;
    }
}

/// Oracle Database catalog session (`OracleCatalog`).
pub struct OracleCatalog {
    session: Box<dyn OracleSession>,
}

impl OracleCatalog {
    pub async fn open(
        connection_string: &str,
        approved: &ApprovedHosts<'_>,
    ) -> Result<Self, EngineError> {
        let settings = OracleSettings::read(connection_string).map_err(EngineError::plain)?;
        let limits = Limits {
            connect: CONNECT_TIMEOUT,
            statement: STATEMENT_TIMEOUT,
        };
        let opened = OracleDatabase::open(&settings, approved, limits).await;
        Ok(Self {
            session: Box::new(opened.map_err(EngineError::plain)?),
        })
    }

    async fn rows(&self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, EngineError> {
        let read = self.session.rows(sql, binds).await;
        read.map_err(EngineError::plain)
    }
}

#[async_trait]
impl CatalogSession for OracleCatalog {
    async fn read_lineage(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<LineageRead, EngineError> {
        let limit = options.max_tables.min(MAX_LINEAGE_EDGES_PER_COLLECTION) as i64;
        let sql = format!(
            "SELECT d.referenced_owner AS upstream_schema, d.referenced_name AS upstream_table,
               d.owner AS downstream_schema, d.name AS downstream_table
             FROM all_dependencies d
             {}
             WHERE d.type IN ('VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_link_name IS NULL
             ORDER BY 3, 4, 1, 2
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "d.owner")
        );
        Ok(
            read_view_lineage(|| async { self.rows(&sql, vec![OracleBind::Int(limit)]).await })
                .await,
        )
    }

    async fn read(
        &mut self,
        options: &TableHealthCollectOptions,
    ) -> Result<CatalogRead, EngineError> {
        let mut warnings = Vec::new();
        let mut materialized = HashSet::new();

        let mv_sql = format!(
            "SELECT m.owner AS table_schema, m.mview_name AS table_name
             FROM all_mviews m {}",
            oracle_user_join("u", "m.owner")
        );
        match self.rows(&mv_sql, Vec::new()).await {
            Ok(rows) => {
                for row in &rows {
                    let schema = row.get("table_schema").as_text().unwrap_or_default();
                    let name = row.get("table_name").as_text().unwrap_or_default();
                    materialized.insert(data_table_key(&schema, &name));
                }
            }
            Err(err) => {
                warnings.push(format!(
                    "Materialized views were read as tables (ALL_MVIEWS could not be read): {}",
                    clamp_utf16(&err.message, 200)
                ));
            }
        }

        let mut sizes: HashMap<String, u64> = HashMap::new();
        for size_sql in [
            "SELECT owner AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
             FROM dba_segments WHERE segment_type LIKE 'TABLE%' GROUP BY owner, segment_name",
            "SELECT USER AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
             FROM user_segments WHERE segment_type LIKE 'TABLE%' GROUP BY segment_name",
        ] {
            if let Ok(rows) = self.rows(size_sql, Vec::new()).await {
                for row in &rows {
                    if let Some(size) = read_count_cell(row.get("size_bytes")) {
                        let schema = row.get("table_schema").as_text().unwrap_or_default();
                        let name = row.get("table_name").as_text().unwrap_or_default();
                        sizes.insert(data_table_key(&schema, &name), size);
                    }
                }
                break;
            }
        }

        let tables_sql = format!(
            "SELECT t.owner AS table_schema, t.table_name AS table_name, t.num_rows AS num_rows,
               m.inserts + m.updates + m.deletes AS write_count,
               ROUND((SYSDATE - m.timestamp) * 86400) AS seconds_since_change
             FROM all_tables t
             {}
             LEFT JOIN all_tab_modifications m ON m.table_owner = t.owner AND m.table_name = t.table_name
               AND m.partition_name IS NULL AND m.subpartition_name IS NULL
             WHERE t.temporary = 'N' AND t.nested = 'NO' AND t.secondary = 'N' AND t.dropped = 'NO'
             ORDER BY t.owner, t.table_name
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "t.owner")
        );

        let mut tables = Vec::new();
        for row in self
            .rows(
                &tables_sql,
                vec![OracleBind::Int(options.max_tables as i64)],
            )
            .await?
        {
            let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
            let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
            if schema.is_empty() || name.is_empty() {
                continue;
            }
            let key = data_table_key(&schema, &name);
            let kind = if materialized.contains(&key) {
                asset_kind::MATERIALIZED_VIEW
            } else {
                asset_kind::TABLE
            };
            tables.push(RawTable {
                schema,
                name,
                kind: kind.to_string(),
                estimated_rows: read_count_cell(row.get("num_rows")),
                size_in_bytes: sizes.get(&key).copied(),
                write_count: read_count_cell(row.get("write_count")),
                seconds_since_change: read_count_cell(row.get("seconds_since_change")),
                read_count: None,
                seconds_since_read: None,
                columns_are_inferred: false,
                is_change_time_from_data: false,
                columns_not_read: false,
                entity_set_name: None,
            });
        }

        let views_sql = format!(
            "SELECT v.owner AS table_schema, v.view_name AS table_name
             FROM all_views v {}
             ORDER BY v.owner, v.view_name
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "v.owner")
        );
        match self
            .rows(&views_sql, vec![OracleBind::Int(options.max_tables as i64)])
            .await
        {
            Ok(rows) => {
                for row in &rows {
                    let schema = read_text_cell(row.get("table_schema"), MAX_IDENTIFIER_LENGTH);
                    let name = read_text_cell(row.get("table_name"), MAX_IDENTIFIER_LENGTH);
                    if !schema.is_empty() && !name.is_empty() {
                        tables.push(RawTable {
                            schema,
                            name,
                            kind: asset_kind::VIEW.to_string(),
                            estimated_rows: None,
                            size_in_bytes: None,
                            write_count: None,
                            seconds_since_change: None,
                            read_count: None,
                            seconds_since_read: None,
                            columns_are_inferred: false,
                            is_change_time_from_data: false,
                            columns_not_read: false,
                            entity_set_name: None,
                        });
                    }
                }
            }
            Err(err) => {
                warnings.push(format!(
                    "Views were left out (ALL_VIEWS could not be read): {}",
                    clamp_utf16(&err.message, 200)
                ));
            }
        }

        let cols_sql = format!(
            "SELECT c.owner AS table_schema, c.table_name AS table_name, c.column_name AS column_name,
               c.data_type AS data_type, c.nullable AS is_nullable, c.column_id AS ordinal_position
             FROM all_tab_columns c {}
             ORDER BY c.owner, c.table_name, c.column_id
             FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "c.owner")
        );
        let columns = match self
            .rows(&cols_sql, vec![OracleBind::Int(options.max_columns as i64)])
            .await
        {
            Ok(rows) => rows.iter().filter_map(read_column_row).collect(),
            Err(err) => {
                warnings.push(format!(
                    "Columns were left out (ALL_TAB_COLUMNS could not be read): {}",
                    clamp_utf16(&err.message, 200)
                ));
                Vec::new()
            }
        };

        tables.sort_by_key(|a| data_table_key(&a.schema, &a.name));
        tables.truncate(options.max_tables);

        Ok(CatalogRead {
            tables,
            columns,
            warnings,
            seconds_since_stats_reset: None,
            ..CatalogRead::default()
        })
    }

    async fn read_aggregate(
        &mut self,
        sql: &str,
        params: &[String],
        _limits: Option<&CheckLimits>,
    ) -> Result<Vec<Row>, EngineError> {
        let binds = params.iter().cloned().map(OracleBind::Text).collect();
        self.rows(sql, binds).await
    }

    async fn close(self: Box<Self>) {
        self.session.close().await;
    }
}

impl std::fmt::Debug for OracleCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OracleCatalog").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_observability::collection::{database_connection_approval, DatabaseHostGuard};
    use ou_database_agent::rows::Cell;
    use ou_http_kit::Hosts;
    use std::net::IpAddr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn row(cells: &[(&str, Cell)]) -> Row {
        let cells = cells.iter().cloned();
        Row {
            cells: cells.map(|(name, cell)| (name.to_string(), cell)).collect(),
        }
    }

    fn named(schema: &str, name: &str, others: &[(&str, Cell)]) -> Row {
        let place = [
            ("table_schema", Cell::Text(schema.to_string())),
            ("table_name", Cell::Text(name.to_string())),
        ];
        row(&[&place, others].concat())
    }

    /// A database that answers each statement as `answers` says.
    struct FakeSession {
        answers: fn(&str, &[OracleBind]) -> Result<Vec<Row>, String>,
        is_closed: Arc<AtomicBool>,
    }

    #[async_trait]
    impl OracleSession for FakeSession {
        async fn rows(&self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, String> {
            (self.answers)(sql, &binds)
        }

        async fn close(self: Box<Self>) {
            self.is_closed.store(true, Ordering::SeqCst);
        }
    }

    /// A catalog over such a database, and whether it was closed.
    fn catalog(
        answers: fn(&str, &[OracleBind]) -> Result<Vec<Row>, String>,
    ) -> (OracleCatalog, Arc<AtomicBool>) {
        let is_closed = Arc::new(AtomicBool::new(false));
        let session = Box::new(FakeSession {
            answers,
            is_closed: Arc::clone(&is_closed),
        });
        (OracleCatalog { session }, is_closed)
    }

    fn everything(sql: &str, binds: &[OracleBind]) -> Result<Vec<Row>, String> {
        Ok(if sql.contains("all_mviews") {
            vec![named("APP", "MV_SALES", &[])]
        } else if sql.contains("dba_segments") {
            vec![named("APP", "ORDERS", &[("size_bytes", Cell::Int(8192))])]
        } else if sql.contains("all_tables") {
            let orders = [
                ("num_rows", Cell::Int(50)),
                ("write_count", Cell::Int(12)),
                ("seconds_since_change", Cell::Int(30)),
            ];
            vec![
                named("APP", "ORDERS", &orders),
                named("APP", "MV_SALES", &[("num_rows", Cell::Int(5))]),
                named("", "IGNORED", &[]),
            ]
        } else if sql.contains("all_views") {
            vec![named("APP", "V_ORDERS", &[])]
        } else if sql.contains("all_tab_columns") {
            let id = [
                ("column_name", Cell::Text("ID".to_string())),
                ("data_type", Cell::Text("NUMBER".to_string())),
                ("is_nullable", Cell::Text("N".to_string())),
                ("ordinal_position", Cell::Int(1)),
            ];
            vec![named("APP", "ORDERS", &id)]
        } else if sql.contains("all_dependencies") {
            vec![row(&[
                ("upstream_schema", Cell::Text("APP".to_string())),
                ("upstream_table", Cell::Text("ORDERS".to_string())),
                ("downstream_schema", Cell::Text("APP".to_string())),
                ("downstream_table", Cell::Text("V_ORDERS".to_string())),
            ])]
        } else {
            let binds = i64::try_from(binds.len()).unwrap_or(0);
            vec![row(&[("value", Cell::Int(binds))])]
        })
    }

    #[tokio::test]
    async fn a_catalog_is_read_with_its_sizes_columns_lineage_and_checks() -> TestResult {
        let (mut read, is_closed) = catalog(everything);
        assert!(format!("{read:?}").contains("OracleCatalog"));
        let options = TableHealthCollectOptions::new();
        let found = read
            .read(&options)
            .await
            .map_err(EngineError::into_message)?;
        assert!(found.warnings.is_empty(), "{:?}", found.warnings);
        let tables: Vec<_> = found
            .tables
            .iter()
            .map(|table| {
                (
                    table.name.as_str(),
                    table.kind.as_str(),
                    table.size_in_bytes,
                )
            })
            .collect();
        assert_eq!(
            tables,
            [
                ("MV_SALES", asset_kind::MATERIALIZED_VIEW, None),
                ("ORDERS", asset_kind::TABLE, Some(8192)),
                ("V_ORDERS", asset_kind::VIEW, None),
            ]
        );
        assert_eq!(found.columns.len(), 1);
        let lineage = read.read_lineage(&options).await;
        assert_eq!(lineage.ok().map(|lineage| lineage.edges.len()), Some(1));
        let rows = read
            .read_aggregate("SELECT :1 FROM DUAL", &["v".to_string()], None)
            .await
            .map_err(EngineError::into_message)?;
        assert_eq!(rows[0].get("value"), &Cell::Int(1));
        Box::new(read).close().await;
        assert!(is_closed.load(Ordering::SeqCst));
        Ok(())
    }

    #[tokio::test]
    async fn what_a_reader_may_not_see_is_a_warning_and_its_own_segments_are_enough() -> TestResult
    {
        let (mut read, _) = catalog(|sql, _| {
            let is_forbidden = [
                "all_mviews",
                "dba_segments",
                "all_views",
                "all_tab_columns",
                "MISSING",
            ];
            if is_forbidden.iter().any(|view| sql.contains(view)) {
                return Err("ORA-00942: table or view does not exist".to_string());
            }
            Ok(vec![named("APP", "T1", &[("size_bytes", Cell::Int(1024))])])
        });
        let found = read.read(&TableHealthCollectOptions::new()).await;
        let found = found.map_err(EngineError::into_message)?;
        assert_eq!(found.warnings.len(), 3, "{:?}", found.warnings);
        assert_eq!(found.tables[0].size_in_bytes, Some(1024));
        let failed = read.read_aggregate("SELECT MISSING", &[], None).await;
        let why = failed.err().map(EngineError::into_message);
        assert!(why.is_some_and(|why| why.contains("ORA-00942")));
        Ok(())
    }

    #[tokio::test]
    async fn a_catalog_whose_tables_cannot_be_read_is_an_error() {
        let (mut read, _) = catalog(|_, _| Err("ORA-00942: no privileges".to_string()));
        let found = read.read(&TableHealthCollectOptions::new()).await;
        let why = found.err().map(EngineError::into_message);
        assert!(why.is_some_and(|why| why.contains("ORA-00942")));
    }

    #[tokio::test]
    async fn a_connection_that_cannot_be_read_or_made_says_why() {
        let nowhere = ApprovedHosts::default();
        let mut approved = ApprovedHosts::default();
        approved.approve("db.example.com", vec![IpAddr::from([198, 51, 100, 1])]);
        let named = "oracle://u:p@db.example.com:1521/ORCL";
        for (saved, hosts, said) in [
            ("bad", &nowhere, "The Oracle connection needs a user"),
            (
                "oracle://u:p@db.example.com:1521",
                &approved,
                "The Oracle connection needs",
            ),
            (
                named,
                &nowhere,
                "Database host db.example.com could not be reached.",
            ),
            // This program is a test here, and ends at once: as a process that a database brought
            // to its end.
            (named, &approved, "ended before it had answered"),
        ] {
            let opened = OracleCatalog::open(saved, hosts).await.err();
            let why = opened.map(EngineError::into_message).unwrap_or_default();
            assert!(why.contains(said), "{saved}: {why}");
        }
    }

    /// A guard that lets one host through.
    #[derive(Debug)]
    struct OneHost;

    #[async_trait]
    impl DatabaseHostGuard for OneHost {
        async fn refusal(&self, host: &str) -> Option<String> {
            (host != "198.51.100.7").then(|| format!("{host} is not allowed"))
        }
    }

    #[tokio::test]
    async fn a_host_is_reached_where_the_guard_approved_it_and_any_other_is_asked_for() -> TestResult
    {
        let mut nobody_to_ask = ApprovedHosts::default();
        let approved = vec![
            IpAddr::from([198, 51, 100, 1]),
            IpAddr::from([198, 51, 100, 2]),
        ];
        nobody_to_ask.approve("DB1.example.com", approved.clone());
        nobody_to_ask.approve("db2.example.com", Vec::new());
        let found = Hosts::addresses(&nobody_to_ask, "db1.example.com", 1521).await?;
        assert_eq!(found, approved);
        for unknown in ["db2.example.com", "198.51.100.7"] {
            let found = Hosts::addresses(&nobody_to_ask, unknown, 1521).await;
            let why = format!("Database host {unknown} could not be reached.");
            assert_eq!(found, Err(why));
        }

        let saved = r#"{"user":"u","password":"p","connectString":"198.51.100.7:1521/ORCL"}"#;
        let approved = database_connection_approval(&OneHost, "oracle", saved).await?;
        for (host, found) in [
            ("198.51.100.7", Ok(vec![IpAddr::from([198, 51, 100, 7])])),
            (
                "198.51.100.8",
                Err("198.51.100.8 is not allowed".to_string()),
            ),
        ] {
            assert_eq!(Hosts::addresses(&approved, host, 1521).await, found);
        }
        Ok(())
    }
}
