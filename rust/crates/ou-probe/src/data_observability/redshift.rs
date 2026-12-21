//! Amazon Redshift table-health collection over PostgreSQL wire protocol.

use super::*;

// ============================================================================
// Amazon Redshift (PostgreSQL wire protocol with Redshift system views)
// ============================================================================

pub(super) const REDSHIFT_SCHEMA_FILTER: &str =
    "NOT IN ('pg_catalog', 'information_schema', 'pg_internal', 'pg_automv', 'catalog_history')";

pub(super) fn pg_row_to_agent_row(row: &PgRow) -> Row {
    Row {
        cells: row
            .columns()
            .iter()
            .enumerate()
            .map(|(idx, col)| {
                let name = col.name().to_string();
                let cell = pg_cell(row, idx, col.type_info().name());
                (name, cell)
            })
            .collect(),
    }
}

pub(super) fn pg_cell(row: &PgRow, index: usize, type_name: &str) -> Cell {
    let Ok(raw) = row.try_get_raw(index) else {
        return Cell::Null;
    };
    if raw.is_null() {
        return Cell::Null;
    }
    let is_text = raw.format() == PgValueFormat::Text;
    let text = || raw.as_str().ok().map(str::to_string);
    let bytes = || raw.as_bytes().ok();
    match type_name {
        "BOOL" => row.try_get::<bool, _>(index).map_or(Cell::Null, Cell::Bool),
        "INT2" => row
            .try_get::<i16, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT4" => row
            .try_get::<i32, _>(index)
            .map_or(Cell::Null, |v| Cell::Int(i64::from(v))),
        "INT8" => row.try_get::<i64, _>(index).map_or(Cell::Null, Cell::Int),
        "FLOAT4" => row
            .try_get::<f32, _>(index)
            .map_or(Cell::Null, |v| Cell::Float(f64::from(v))),
        "FLOAT8" => row.try_get::<f64, _>(index).map_or(Cell::Null, Cell::Float),
        "NUMERIC" => if is_text {
            text()
        } else {
            bytes().and_then(ou_database_agent::session::pg_numeric_text)
        }
        .map_or(Cell::Null, Cell::Decimal),
        "TIMESTAMPTZ" => row
            .try_get::<DateTime<Utc>, _>(index)
            .map_or(Cell::Null, Cell::Time),
        "TIMESTAMP" => row
            .try_get::<NaiveDateTime, _>(index)
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        "DATE" => row
            .try_get::<NaiveDate, _>(index)
            .ok()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |at| Cell::Time(at.and_utc())),
        _ => match bytes() {
            Some(b) => match std::str::from_utf8(b) {
                Ok(t) => Cell::Text(t.to_string()),
                Err(_) => Cell::Bytes(b.to_vec()),
            },
            None => Cell::Null,
        },
    }
}

pub(super) async fn redshift_rows(
    conn: &mut PgConnection,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, SessionError> {
    let limit = STATEMENT_TIMEOUT + Duration::from_secs(5);
    let fut = async {
        conn.execute(sqlx::raw_sql("BEGIN READ ONLY")).await?;
        let mut query = sqlx::query(AssertSqlSafe(sql.to_string())).persistent(false);
        for param in params {
            query = match param {
                Param::Int(v) => query.bind(*v),
                Param::Text(v) => query.bind(v.clone()),
            };
        }
        let res = query.fetch_all(&mut *conn).await;
        let _ = conn.execute(sqlx::raw_sql("ROLLBACK")).await;
        Ok::<Vec<Row>, sqlx::Error>(res?.iter().map(pg_row_to_agent_row).collect())
    };
    match tokio::time::timeout(limit, fut).await {
        Ok(res) => res.map_err(SessionError::from),
        Err(_) => Err(SessionError("Redshift statement timed out.".to_string())),
    }
}

pub(super) fn read_redshift_kind(cell: &Cell) -> Option<&'static str> {
    match cell.as_text()?.to_uppercase().as_str() {
        "BASE TABLE" => Some(asset_kind::TABLE),
        "VIEW" => Some(asset_kind::VIEW),
        _ => None,
    }
}

pub(super) fn read_redshift_size(cell: &Cell) -> Option<u64> {
    read_count(cell).map(|blocks| blocks.saturating_mul(1024 * 1024))
}

pub(super) fn redshift_tables_sql(with_info: bool) -> String {
    if with_info {
        format!(
            "SELECT t.table_schema, t.table_name, t.table_type,
               i.estimated_visible_rows AS estimated_rows, i.size AS size_blocks
             FROM svv_tables t
             LEFT JOIN svv_table_info i ON i.\"schema\" = t.table_schema AND i.\"table\" = t.table_name
             WHERE t.table_catalog = current_database()
               AND t.table_schema {REDSHIFT_SCHEMA_FILTER}
               AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
               AND t.table_type IN ('BASE TABLE', 'VIEW')
             ORDER BY t.table_schema, t.table_name
             LIMIT $1"
        )
    } else {
        format!(
            "SELECT t.table_schema, t.table_name, t.table_type,
               NULL::bigint AS estimated_rows, NULL::bigint AS size_blocks
             FROM svv_tables t
             WHERE t.table_catalog = current_database()
               AND t.table_schema {REDSHIFT_SCHEMA_FILTER}
               AND t.table_schema NOT LIKE 'pg\\_temp\\_%'
               AND t.table_type IN ('BASE TABLE', 'VIEW')
             ORDER BY t.table_schema, t.table_name
             LIMIT $1"
        )
    }
}

pub(super) async fn set_redshift_statement_timeout(
    conn: &mut PgConnection,
    timeout: Duration,
) -> Result<(), String> {
    let sql = format!("SET statement_timeout TO {}", timeout.as_millis());
    let inner = tokio::time::timeout(timeout, conn.execute(sqlx::raw_sql(AssertSqlSafe(sql))))
        .await
        .map_err(|_| "Setting Redshift statement_timeout timed out.".to_string())?;
    inner.map_err(|e| {
        format!(
            "Setting Redshift statement_timeout failed: {}",
            SessionError::from(e)
        )
    })?;
    Ok(())
}

pub(super) async fn collect_redshift(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
) -> Result<TableHealthSnapshot, String> {
    let normalized = without_redshift_scheme(connection_string);
    let options = PgConnectOptions::from_str(&normalized)
        .map_err(|e| e.to_string())?
        .application_name(APPLICATION_NAME)
        .statement_cache_capacity(0);

    let mut conn = tokio::time::timeout(CONNECT_TIMEOUT, options.connect())
        .await
        .map_err(|_| "Connecting to Redshift timed out.".to_string())?
        .map_err(|e| SessionError::from(e).to_string())?;

    if let Err(err) = set_redshift_statement_timeout(&mut conn, STATEMENT_TIMEOUT).await {
        let _ = conn.close().await;
        return Err(err);
    }

    let collected_at = Utc::now();
    let max_tables_param = [Param::Int(
        i64::try_from(work.max_tables).unwrap_or(i64::MAX),
    )];
    let max_columns_param = [Param::Int(
        i64::try_from(work.max_columns).unwrap_or(i64::MAX),
    )];
    let mut warnings = Vec::new();

    let table_rows = match redshift_rows(&mut conn, &redshift_tables_sql(true), &max_tables_param)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            warnings.push(format!(
                "Row counts and sizes were left out (svv_table_info needs SYSLOG ACCESS UNRESTRICTED): {}",
                utf16_prefix(&error.0, 200),
            ));
            match redshift_rows(&mut conn, &redshift_tables_sql(false), &max_tables_param).await {
                Ok(rows) => rows,
                Err(e) => {
                    let _ = conn.close().await;
                    return Err(e.to_string());
                }
            }
        }
    };

    let read_last_times = |rows: Result<Vec<Row>, SessionError>| -> Option<HashMap<String, u64>> {
        let rows = rows.ok()?;
        let mut map = HashMap::new();
        for row in rows {
            if let Some(secs) = read_count(row.get("seconds")) {
                let key = catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                );
                map.insert(key, secs);
            }
        }
        Some(map)
    };

    let writes = read_last_times(
        redshift_rows(
            &mut conn,
            "SELECT n.nspname AS table_schema, c.relname AS table_name,
               DATEDIFF(second, MAX(s.endtime), GETDATE()) AS seconds
             FROM (SELECT tbl, endtime FROM stl_insert UNION ALL SELECT tbl, endtime FROM stl_delete) s
             JOIN pg_class c ON c.oid = s.tbl
             JOIN pg_namespace n ON n.oid = c.relnamespace
             GROUP BY n.nspname, c.relname",
            &[],
        )
        .await,
    );
    let reads = read_last_times(
        redshift_rows(
            &mut conn,
            "SELECT n.nspname AS table_schema, c.relname AS table_name,
               DATEDIFF(second, MAX(s.endtime), GETDATE()) AS seconds
             FROM stl_scan s
             JOIN pg_class c ON c.oid = s.tbl
             JOIN pg_namespace n ON n.oid = c.relnamespace
             WHERE s.userid > 1
             GROUP BY n.nspname, c.relname",
            &[],
        )
        .await,
    );
    if writes.is_none() || reads.is_none() {
        warnings.push(
            "Last writes and reads were left out: the stl views need SYSLOG ACCESS UNRESTRICTED."
                .to_string(),
        );
    }

    let mut tables = Vec::new();
    for row in &table_rows {
        let Some(kind) = read_redshift_kind(row.get("table_type")) else {
            continue;
        };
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
        if name.is_empty() {
            continue;
        }
        let is_table = kind == asset_kind::TABLE;
        let key = catalog_key(&schema, &name);
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: if is_table {
                read_count(row.get("estimated_rows"))
            } else {
                None
            },
            size_in_bytes: if is_table {
                read_redshift_size(row.get("size_blocks"))
            } else {
                None
            },
            write_count: None,
            seconds_since_change: writes.as_ref().and_then(|m| m.get(&key).copied()),
            read_count: None,
            seconds_since_read: reads.as_ref().and_then(|m| m.get(&key).copied()),
            columns: None,
            is_change_time_from_data: None,
        });
    }

    let column_rows = match redshift_rows(
        &mut conn,
        &format!(
            "SELECT table_schema, table_name, column_name, data_type, is_nullable, ordinal_position
             FROM svv_columns
             WHERE table_catalog = current_database()
               AND table_schema {REDSHIFT_SCHEMA_FILTER}
             ORDER BY table_schema, table_name, ordinal_position
             LIMIT $1"
        ),
        &max_columns_param,
    )
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            let _ = conn.close().await;
            return Err(e.to_string());
        }
    };
    let columns: Vec<ColumnRow> = column_rows.iter().filter_map(read_column_row).collect();

    let lineage = read_redshift_lineage(&mut conn, work).await;
    let (extra_warnings, reported_checks, freshness_ages) =
        run_redshift_checks_and_freshness(&mut conn, work, secrets, collected_at).await;

    let _ = conn.close().await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset: None,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "redshift",
        connection_string,
        collected_at,
        catalog,
        lineage,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

async fn read_redshift_lineage(
    conn: &mut PgConnection,
    work: &DataObservabilityProbeStoreWork,
) -> Option<LineageRead> {
    if work.query_history_lookback_in_seconds == 0 {
        return None;
    }
    let lin_limit = [Param::Int(
        i64::try_from(MAX_LINEAGE_EDGES_PER_COLLECTION).unwrap_or(i64::MAX),
    )];
    let view_sql = postgres_view_lineage_sql(REDSHIFT_SCHEMA_FILTER);
    let mut lin = match redshift_rows(conn, &view_sql, &lin_limit).await {
        Ok(rows) => LineageRead {
            edges: read_lineage_rows(&rows, VIEW_DEFINITION_SOURCE),
            is_view_lineage_complete: rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION,
            warnings: Vec::new(),
        },
        Err(error) => LineageRead {
            edges: Vec::new(),
            is_view_lineage_complete: false,
            warnings: vec![format!(
                "The lineage of views was left out (their definitions could not be read): {}",
                utf16_prefix(&error.0, 200),
            )],
        },
    };
    let lookback = work.query_history_lookback_in_seconds;
    let query_sql = format!(
        "SELECT sn.nspname AS upstream_schema, sc.relname AS upstream_table,
           dn.nspname AS downstream_schema, dc.relname AS downstream_table,
           DATEDIFF(second, MAX(w.endtime), GETDATE()) AS seconds_since_seen,
           MAX(TRIM(u.usename)) AS seen_by
         FROM (SELECT query, tbl, MAX(endtime) AS endtime FROM stl_insert
           WHERE endtime > DATEADD(second, -{lookback}, GETDATE())
           GROUP BY query, tbl) w
         JOIN (SELECT DISTINCT query, tbl, userid FROM stl_scan
           WHERE type = 2 AND userid > 1
             AND endtime > DATEADD(second, -{lookback}, GETDATE())) r
           ON r.query = w.query AND r.tbl <> w.tbl
         JOIN pg_class dc ON dc.oid = w.tbl
         JOIN pg_namespace dn ON dn.oid = dc.relnamespace
         JOIN pg_class sc ON sc.oid = r.tbl
         JOIN pg_namespace sn ON sn.oid = sc.relnamespace
         LEFT JOIN pg_user u ON u.usesysid = r.userid
         WHERE dn.nspname {REDSHIFT_SCHEMA_FILTER}
           AND sn.nspname {REDSHIFT_SCHEMA_FILTER}
           AND dn.nspname NOT LIKE 'pg\\_%'
           AND sn.nspname NOT LIKE 'pg\\_%'
         GROUP BY sn.nspname, sc.relname, dn.nspname, dc.relname
         ORDER BY seconds_since_seen
         LIMIT $1"
    );
    match redshift_rows(conn, &query_sql, &lin_limit).await {
        Ok(rows) => lin
            .edges
            .extend(read_lineage_rows(&rows, QUERY_HISTORY_SOURCE)),
        Err(error) => lin.warnings.push(format!(
            "Lineage from the query log was left out (stl_insert and stl_scan need SYSLOG ACCESS UNRESTRICTED): {}",
            utf16_prefix(&error.0, 200),
        )),
    }
    Some(lin)
}

async fn run_redshift_checks_and_freshness(
    conn: &mut PgConnection,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    collected_at: DateTime<Utc>,
) -> (
    Vec<String>,
    Option<Vec<DataCheckRunResult>>,
    HashMap<String, Option<u64>>,
) {
    let mut extra_warnings = Vec::new();
    let mut check_results = Vec::new();
    for check in &work.checks {
        let params: Vec<Param> = check.params.iter().cloned().map(Param::Text).collect();
        match redshift_rows(conn, &check.sql, &params).await {
            Ok(rows) => {
                let values: Vec<DataCheckSegmentValue> =
                    read_check_rows(&check.check_type, check.is_segmented, &rows)
                        .into_iter()
                        .map(Into::into)
                        .collect();
                let failing_rows = match &check.sample {
                    None => None,
                    Some(sample) => {
                        if values.iter().any(|v| v.value > 0.0) {
                            let s_params: Vec<Param> =
                                sample.params.iter().cloned().map(Param::Text).collect();
                            match redshift_rows(conn, &sample.sql, &s_params).await {
                                Ok(sample_rows) => {
                                    Some(mask_failing_rows(&sample_rows, &sample.masked_columns))
                                }
                                Err(_) => None,
                            }
                        } else {
                            Some(Vec::new())
                        }
                    }
                };
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values,
                    error: None,
                    failing_rows,
                    restarted_after: None,
                });
            }
            Err(error) => {
                check_results.push(DataCheckRunResult {
                    check_id: check.check_id.clone(),
                    values: Vec::new(),
                    error: Some(
                        utf16_prefix(
                            &sanitize_error_message(&error.0, secrets),
                            MAX_CHECK_ERROR_LENGTH,
                        )
                        .to_string(),
                    ),
                    failing_rows: None,
                    restarted_after: None,
                });
            }
        }
    }

    let mut freshness_ages = HashMap::new();
    for read in &work.freshness_reads {
        let Some(sql) = read.sql.as_deref() else {
            freshness_ages.insert(read.table_key.clone(), None);
            continue;
        };
        let params: Vec<Param> = read.params.iter().cloned().map(Param::Text).collect();
        match redshift_rows(conn, sql, &params).await {
            Ok(rows) => {
                let age = rows
                    .first()
                    .and_then(|row| read_freshness_age(row.get("value"), collected_at));
                freshness_ages.insert(read.table_key.clone(), age);
            }
            Err(error) => {
                extra_warnings.push(format!(
                    "The freshness column of {} could not be read: {}",
                    read.table_key,
                    utf16_prefix(&error.0, 200),
                ));
            }
        }
    }

    let reported_checks = (!work.checks.is_empty()).then_some(check_results);
    (extra_warnings, reported_checks, freshness_ages)
}
