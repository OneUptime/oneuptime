//! Oracle Database table-health collector (`OracleConnection.ts` and `OracleCatalog` in
//! `TableHealthCollector.ts`). A process of its own reads the database ([`ou_oracle_reader`]).

use super::egress::{execute_checks_and_freshness, AllowedHosts, CheckQueryRunner};
use super::*;
use async_trait::async_trait;
use ou_data_source_reader::http::EngineError;
use ou_http_kit::SsrfPolicy;
use ou_oracle_reader::{Bind as OracleBind, Limits, OracleDatabase, OracleSettings};

fn oracle_user_join(alias: &str, column: &str) -> String {
    format!(
        "JOIN all_users {alias} ON {alias}.username = {column} AND {alias}.oracle_maintained = 'N'"
    )
}

async fn read_rows(
    database: &OracleDatabase,
    sql: &str,
    binds: Vec<OracleBind>,
) -> Result<Vec<Row>, String> {
    database.query(sql, binds, MAX_COLUMNS_PER_COLLECTION).await
}

#[async_trait]
impl CheckQueryRunner for OracleDatabase {
    async fn run_check_query(
        &mut self,
        sql: &str,
        params: &[String],
        _max_bytes_scanned: Option<u64>,
    ) -> Result<Vec<Row>, EngineError> {
        let binds = params.iter().cloned().map(OracleBind::Text).collect();
        read_rows(self, sql, binds)
            .await
            .map_err(EngineError::plain)
    }
}

#[async_trait]
trait OracleQuery: CheckQueryRunner + Send {
    async fn query(&mut self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, String>;
}

#[async_trait]
impl OracleQuery for OracleDatabase {
    async fn query(&mut self, sql: &str, binds: Vec<OracleBind>) -> Result<Vec<Row>, String> {
        read_rows(self, sql, binds).await
    }
}

pub(super) async fn collect_oracle(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let settings = OracleSettings::read(connection_string)?;
    let limits = Limits {
        connect: CONNECT_TIMEOUT,
        statement: STATEMENT_TIMEOUT,
    };
    let mut database = OracleDatabase::open(&settings, &AllowedHosts(policy), limits).await?;
    let outcome = collect_oracle_with(&mut database, connection_string, work, secrets).await;
    database.close().await;
    outcome
}

async fn collect_oracle_with<R: OracleQuery>(
    worker: &mut R,
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
) -> Result<TableHealthSnapshot, String> {
    let collected_at = Utc::now();
    let mut warnings = Vec::new();
    let mut materialized = HashSet::new();

    let mv_sql = format!(
        "SELECT m.owner AS table_schema, m.mview_name AS table_name FROM all_mviews m {}",
        oracle_user_join("u", "m.owner")
    );
    match worker.query(&mv_sql, Vec::new()).await {
        Ok(rows) => {
            for row in &rows {
                materialized.insert(catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                ));
            }
        }
        Err(err) => warnings.push(format!(
            "Materialized views were read as tables (ALL_MVIEWS could not be read): {}",
            utf16_prefix(&err, 200)
        )),
    }

    let mut sizes: HashMap<String, u64> = HashMap::new();
    for size_sql in [
        "SELECT owner AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
         FROM dba_segments WHERE segment_type LIKE 'TABLE%' GROUP BY owner, segment_name",
        "SELECT USER AS table_schema, segment_name AS table_name, SUM(bytes) AS size_bytes
         FROM user_segments WHERE segment_type LIKE 'TABLE%' GROUP BY segment_name",
    ] {
        if let Ok(rows) = worker.query(size_sql, Vec::new()).await {
            for row in &rows {
                if let Some(size) = read_count(row.get("size_bytes")) {
                    sizes.insert(
                        catalog_key(
                            &row.get("table_schema").as_text().unwrap_or_default(),
                            &row.get("table_name").as_text().unwrap_or_default(),
                        ),
                        size,
                    );
                }
            }
            break;
        }
    }

    let tables_sql = format!(
        "SELECT t.owner AS table_schema, t.table_name AS table_name, t.num_rows AS num_rows,
           m.inserts + m.updates + m.deletes AS write_count,
           ROUND((SYSDATE - m.timestamp) * 86400) AS seconds_since_change
         FROM all_tables t {}
         LEFT JOIN all_tab_modifications m ON m.table_owner = t.owner AND m.table_name = t.table_name
           AND m.partition_name IS NULL AND m.subpartition_name IS NULL
         WHERE t.temporary = 'N' AND t.nested = 'NO' AND t.secondary = 'N' AND t.dropped = 'NO'
         ORDER BY t.owner, t.table_name
         FETCH FIRST :1 ROWS ONLY",
        oracle_user_join("u", "t.owner")
    );
    let table_rows = worker
        .query(&tables_sql, vec![OracleBind::Int(work.max_tables as i64)])
        .await?;

    let mut tables = Vec::new();
    for row in &table_rows {
        let schema = utf16_prefix(
            &row.get("table_schema").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        let name = utf16_prefix(
            &row.get("table_name").as_text().unwrap_or_default(),
            MAX_IDENTIFIER_LENGTH,
        )
        .to_string();
        if schema.is_empty() || name.is_empty() {
            continue;
        }
        let key = catalog_key(&schema, &name);
        let kind = if materialized.contains(&key) {
            asset_kind::MATERIALIZED_VIEW
        } else {
            asset_kind::TABLE
        };
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: read_count(row.get("num_rows")),
            size_in_bytes: sizes.get(&key).copied(),
            write_count: read_count(row.get("write_count")),
            seconds_since_change: read_count(row.get("seconds_since_change")),
            read_count: None,
            seconds_since_read: None,
            columns: None,
            columns_are_inferred: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
        });
    }

    let views_sql = format!(
        "SELECT v.owner AS table_schema, v.view_name AS table_name FROM all_views v {}
         ORDER BY v.owner, v.view_name FETCH FIRST :1 ROWS ONLY",
        oracle_user_join("u", "v.owner")
    );
    match worker
        .query(&views_sql, vec![OracleBind::Int(work.max_tables as i64)])
        .await
    {
        Ok(rows) => {
            for row in &rows {
                let schema = utf16_prefix(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
                let name = utf16_prefix(
                    &row.get("table_name").as_text().unwrap_or_default(),
                    MAX_IDENTIFIER_LENGTH,
                )
                .to_string();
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
                        columns: None,
                        columns_are_inferred: None,
                        is_change_time_from_data: None,
                        columns_not_read: None,
                        entity_set_name: None,
                    });
                }
            }
        }
        Err(err) => warnings.push(format!(
            "Views were left out (ALL_VIEWS could not be read): {}",
            utf16_prefix(&err, 200)
        )),
    }

    let cols_sql = format!(
        "SELECT c.owner AS table_schema, c.table_name AS table_name, c.column_name AS column_name,
           c.data_type AS data_type, c.nullable AS is_nullable, c.column_id AS ordinal_position
         FROM all_tab_columns c {} ORDER BY c.owner, c.table_name, c.column_id FETCH FIRST :1 ROWS ONLY",
        oracle_user_join("u", "c.owner")
    );
    let columns = match worker
        .query(&cols_sql, vec![OracleBind::Int(work.max_columns as i64)])
        .await
    {
        Ok(rows) => rows.iter().filter_map(read_column_row).collect(),
        Err(err) => {
            warnings.push(format!(
                "Columns were left out (ALL_TAB_COLUMNS could not be read): {}",
                utf16_prefix(&err, 200)
            ));
            Vec::new()
        }
    };

    let lineage = if work.query_history_lookback_in_seconds > 0 {
        let limit = work.max_tables.min(MAX_LINEAGE_EDGES_PER_COLLECTION) as i64;
        let dep_sql = format!(
            "SELECT d.referenced_owner AS upstream_schema, d.referenced_name AS upstream_table,
               d.owner AS downstream_schema, d.name AS downstream_table
             FROM all_dependencies d {}
             WHERE d.type IN ('VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW')
               AND d.referenced_link_name IS NULL
             ORDER BY 3, 4, 1, 2 FETCH FIRST :1 ROWS ONLY",
            oracle_user_join("u", "d.owner")
        );
        match worker.query(&dep_sql, vec![OracleBind::Int(limit)]).await {
            Ok(rows) => Some(LineageRead {
                is_view_lineage_complete: rows.len() < limit as usize,
                edges: read_lineage_rows(&rows, VIEW_DEFINITION_SOURCE),
                warnings: Vec::new(),
            }),
            Err(_) => Some(LineageRead::empty()),
        }
    } else {
        None
    };

    let (extra_warnings, check_results, freshness_ages) =
        execute_checks_and_freshness(work, secrets, collected_at, worker).await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "oracle",
        connection_string,
        collected_at,
        catalog,
        lineage,
        spend: None,
        columns_unknown: HashSet::new(),
        is_table_list_partial: false,
        check_results,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeOracleRunner {
        answers: VecDeque<Result<Vec<Row>, String>>,
        seen_sql: Vec<String>,
    }

    impl FakeOracleRunner {
        fn new(answers: Vec<Result<Vec<Row>, String>>) -> Self {
            Self {
                answers: VecDeque::from(answers),
                seen_sql: Vec::new(),
            }
        }
    }

    #[async_trait]
    impl CheckQueryRunner for FakeOracleRunner {
        async fn run_check_query(
            &mut self,
            sql: &str,
            params: &[String],
            _max_bytes_scanned: Option<u64>,
        ) -> Result<Vec<Row>, EngineError> {
            let binds = params.iter().cloned().map(OracleBind::Text).collect();
            self.query(sql, binds).await.map_err(EngineError::plain)
        }
    }

    #[async_trait]
    impl OracleQuery for FakeOracleRunner {
        async fn query(&mut self, sql: &str, _binds: Vec<OracleBind>) -> Result<Vec<Row>, String> {
            self.seen_sql.push(sql.to_string());
            self.answers.pop_front().unwrap_or_else(|| Ok(Vec::new()))
        }
    }

    fn row(cells: &[(&str, Cell)]) -> Row {
        Row {
            cells: cells
                .iter()
                .map(|(k, v)| ((*k).to_string(), v.clone()))
                .collect(),
        }
    }

    fn minimal_work(lookback: u64) -> DataObservabilityProbeStoreWork {
        DataObservabilityProbeStoreWork {
            data_store_id: "00000000-0000-4000-8000-000000000001".to_string(),
            engine: Some("oracle".to_string()),
            probe_connection_variable: "ORA_CONN".to_string(),
            max_tables: 50,
            max_columns: 500,
            exclusions: Vec::new(),
            checks: Vec::new(),
            freshness_reads: Vec::new(),
            wait_when_busy: false,
            query_history_lookback_in_seconds: lookback,
            skipped_tables: None,
            watched_tables: Vec::new(),
        }
    }

    #[tokio::test]
    async fn collect_oracle_with_reads_mvs_segments_fallback_views_columns_and_lineage(
    ) -> Result<(), String> {
        let mut runner = FakeOracleRunner::new(vec![
            // 1. ALL_MVIEWS
            Ok(vec![row(&[
                ("table_schema", Cell::Text("APP".into())),
                ("table_name", Cell::Text("DAILY_SALES".into())),
            ])]),
            // 2. DBA_SEGMENTS denied -> falls back to USER_SEGMENTS
            Err("ORA-00942: table or view does not exist".into()),
            Ok(vec![row(&[
                ("table_schema", Cell::Text("APP".into())),
                ("table_name", Cell::Text("ORDERS".into())),
                ("size_bytes", Cell::Int(8192)),
            ])]),
            // 3. ALL_TABLES
            Ok(vec![
                row(&[
                    ("table_schema", Cell::Text("APP".into())),
                    ("table_name", Cell::Text("ORDERS".into())),
                    ("num_rows", Cell::Int(120)),
                    ("write_count", Cell::Int(15)),
                    ("seconds_since_change", Cell::Int(30)),
                ]),
                row(&[
                    ("table_schema", Cell::Text("APP".into())),
                    ("table_name", Cell::Text("DAILY_SALES".into())),
                    ("num_rows", Cell::Int(7)),
                ]),
            ]),
            // 4. ALL_VIEWS
            Ok(vec![row(&[
                ("table_schema", Cell::Text("APP".into())),
                ("table_name", Cell::Text("ACTIVE_ORDERS".into())),
            ])]),
            // 5. ALL_TAB_COLUMNS
            Ok(vec![row(&[
                ("table_schema", Cell::Text("APP".into())),
                ("table_name", Cell::Text("ORDERS".into())),
                ("column_name", Cell::Text("ID".into())),
                ("data_type", Cell::Text("NUMBER".into())),
                ("is_nullable", Cell::Text("N".into())),
                ("ordinal_position", Cell::Int(1)),
            ])]),
            // 6. ALL_DEPENDENCIES
            Ok(vec![row(&[
                ("upstream_schema", Cell::Text("APP".into())),
                ("upstream_table", Cell::Text("ORDERS".into())),
                ("downstream_schema", Cell::Text("APP".into())),
                ("downstream_table", Cell::Text("ACTIVE_ORDERS".into())),
            ])]),
        ]);
        let snapshot = collect_oracle_with(
            &mut runner,
            "oracle://scott:secret@db.internal:1521/ORCL",
            &minimal_work(3600),
            &["secret".to_string()],
        )
        .await?;
        assert_eq!(snapshot.tables.len(), 3);
        let orders = snapshot
            .tables
            .iter()
            .find(|t| t.name == "ORDERS")
            .ok_or("missing ORDERS")?;
        assert_eq!(orders.kind, asset_kind::TABLE);
        assert_eq!(orders.estimated_rows, Some(120));
        assert_eq!(orders.size_in_bytes, Some(8192));
        assert_eq!(orders.columns.as_ref().map(Vec::len), Some(1));
        let mv = snapshot
            .tables
            .iter()
            .find(|t| t.name == "DAILY_SALES")
            .ok_or("missing DAILY_SALES")?;
        assert_eq!(mv.kind, asset_kind::MATERIALIZED_VIEW);
        let view = snapshot
            .tables
            .iter()
            .find(|t| t.name == "ACTIVE_ORDERS")
            .ok_or("missing ACTIVE_ORDERS")?;
        assert_eq!(view.kind, asset_kind::VIEW);
        assert_eq!(snapshot.lineage.as_ref().map(Vec::len), Some(1));
        assert_eq!(snapshot.is_view_lineage_complete, Some(true));
        Ok(())
    }

    #[tokio::test]
    async fn collect_oracle_with_records_warnings_on_optional_view_failures() -> Result<(), String>
    {
        let mut runner = FakeOracleRunner::new(vec![
            Err("no all_mviews".into()),
            Err("no dba_segments".into()),
            Err("no user_segments".into()),
            Ok(vec![row(&[
                ("table_schema", Cell::Text("APP".into())),
                ("table_name", Cell::Text("ORDERS".into())),
            ])]),
            Err("no all_views".into()),
            Err("no all_tab_columns".into()),
            Err("no all_dependencies".into()),
        ]);
        let snapshot = collect_oracle_with(
            &mut runner,
            "oracle://scott:secret@db.internal:1521/ORCL",
            &minimal_work(3600),
            &["secret".to_string()],
        )
        .await?;
        assert_eq!(snapshot.tables.len(), 1);
        assert_eq!(snapshot.warnings.len(), 3);
        assert_eq!(snapshot.is_view_lineage_complete, Some(false));
        Ok(())
    }
}
