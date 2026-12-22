//! SQL Server table-health collection (`tiberius`, read-only intent).

use super::egress::resolve_and_pin_host;
use super::*;
use ou_http_kit::SsrfPolicy;

// ============================================================================
// SQL Server (tiberius, read-only intent + LOCK_TIMEOUT + DEADLOCK_PRIORITY LOW)
// ============================================================================

/// Parsed SQL Server connection string (`parseSqlServerConnectionString` in `DatabaseSampler.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSqlServerConfig {
    /// Host or `host\instance`.
    pub server: String,
    /// TCP port (default 1433).
    pub port: u16,
    /// SQL Server username.
    pub user: Option<String>,
    /// SQL Server password.
    pub password: Option<String>,
    /// Database name.
    pub database: Option<String>,
    /// Encrypt TLS connection (defaults to `true`).
    pub encrypt: bool,
    /// Trust server TLS certificate without chain verification (defaults to `false`).
    pub trust_server_certificate: bool,
}

pub(super) fn strip_sql_server_scheme(trimmed: &str) -> Option<&str> {
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "jdbc:sqlserver://",
        "jdbc:mssql://",
        "sqlserver://",
        "mssql://",
    ] {
        if lower.starts_with(prefix) {
            return Some(&trimmed[prefix.len()..]);
        }
    }
    None
}

/// Parses SQL Server URL (`mssql://`/`sqlserver://`), JDBC (`jdbc:sqlserver://host:port;...`),
/// or ADO.NET (`Server=host,port;Database=...;User Id=...;Password=...`) connection strings.
pub fn parse_sql_server_connection_string(
    connection_string: &str,
) -> Result<ParsedSqlServerConfig, String> {
    let trimmed = connection_string.trim();
    if trimmed.is_empty() {
        return Err("SQL Server connection string is empty.".to_string());
    }

    if let Some(rest) = strip_sql_server_scheme(trimmed) {
        let semicolon = rest.find(';');
        let has_authority = rest.contains('@')
            && semicolon.is_none_or(|semi| rest.find('@').is_some_and(|at| at < semi));

        if !has_authority {
            // JDBC: host[:port][;key=value]...
            let host_part = semicolon.map_or(rest, |semi| &rest[..semi]);
            let (server, port) = if let Some(colon) = host_part.rfind(':') {
                let port = host_part[colon + 1..].parse::<u16>().unwrap_or(1433);
                (host_part[..colon].to_string(), port)
            } else {
                (host_part.to_string(), 1433)
            };
            let mut pairs = HashMap::new();
            if let Some(semi) = semicolon {
                for pair in rest[semi + 1..].split(';') {
                    if let Some((k, v)) = pair.split_once('=') {
                        pairs.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
            }
            return Ok(ParsedSqlServerConfig {
                server,
                port,
                user: pairs.get("user").or_else(|| pairs.get("username")).cloned(),
                password: pairs.get("password").cloned(),
                database: pairs
                    .get("databasename")
                    .or_else(|| pairs.get("database"))
                    .cloned(),
                encrypt: pairs.get("encrypt").map(String::as_str) != Some("false"),
                trust_server_certificate: pairs
                    .get("trustservercertificate")
                    .is_some_and(|v| v.eq_ignore_ascii_case("true")),
            });
        }

        let url = Url::parse(&format!("mssql://{rest}")).map_err(|e| e.to_string())?;
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
        let path_db = percent_decode(url.path().trim_start_matches('/')).unwrap_or_default();
        let database = if !path_db.is_empty() {
            Some(path_db)
        } else {
            params
                .get("database")
                .or_else(|| params.get("databaseName"))
                .filter(|s| !s.is_empty())
                .cloned()
        };
        let user = percent_decode(url.username()).filter(|s| !s.is_empty());
        let password = url
            .password()
            .and_then(percent_decode)
            .filter(|s| !s.is_empty());
        return Ok(ParsedSqlServerConfig {
            server: url.host_str().unwrap_or_default().to_string(),
            port: url.port().unwrap_or(1433),
            user,
            password,
            database,
            encrypt: params.get("encrypt").map(String::as_str) != Some("false"),
            trust_server_certificate: params
                .get("trustServerCertificate")
                .or_else(|| params.get("trustservercertificate"))
                .is_some_and(|v| v.eq_ignore_ascii_case("true")),
        });
    }

    // ADO.NET key=value; pairs.
    let mut pairs = HashMap::new();
    for pair in trimmed.split(';') {
        if let Some((k, v)) = pair.split_once('=') {
            let value = v.trim();
            let unquoted = ['"', '\'']
                .iter()
                .find_map(|q| value.strip_prefix(*q).and_then(|r| r.strip_suffix(*q)))
                .unwrap_or(value);
            pairs.insert(k.trim().to_ascii_lowercase(), unquoted.to_string());
        }
    }
    let raw_server = pairs
        .get("server")
        .or_else(|| pairs.get("data source"))
        .or_else(|| pairs.get("addr"))
        .or_else(|| pairs.get("address"))
        .cloned()
        .ok_or_else(|| "SQL Server connection string is missing Server.".to_string())?;
    let stripped_proto = raw_server
        .strip_prefix("tcp:")
        .or_else(|| raw_server.strip_prefix("TCP:"))
        .unwrap_or(&raw_server);
    let (server, port) = if let Some((h, p)) = stripped_proto.rsplit_once(',') {
        (
            h.trim().to_string(),
            p.trim().parse::<u16>().unwrap_or(1433),
        )
    } else if let Some((h, p)) = stripped_proto.rsplit_once(':') {
        (
            h.trim().to_string(),
            p.trim().parse::<u16>().unwrap_or(1433),
        )
    } else {
        (stripped_proto.trim().to_string(), 1433)
    };
    let encrypt = pairs
        .get("encrypt")
        .map(|v| {
            !matches!(
                v.to_ascii_lowercase().as_str(),
                "false" | "no" | "0" | "off"
            )
        })
        .unwrap_or(true);
    let trust_server_certificate = pairs
        .get("trustservercertificate")
        .or_else(|| pairs.get("trust server certificate"))
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "true" | "yes" | "1" | "on"));

    Ok(ParsedSqlServerConfig {
        server,
        port,
        user: pairs
            .get("user id")
            .or_else(|| pairs.get("uid"))
            .or_else(|| pairs.get("user"))
            .cloned(),
        password: pairs.get("password").or_else(|| pairs.get("pwd")).cloned(),
        database: pairs
            .get("database")
            .or_else(|| pairs.get("initial catalog"))
            .cloned(),
        encrypt,
        trust_server_certificate,
    })
}

/// Rewrites Node `mssql` parameter names (`@p0`, `@p1`, ...) to tiberius positional parameters
/// (`@P1`, `@P2`, ...) outside single-quoted string literals.
pub(super) fn rewrite_mssql_params_to_tiberius(sql: &str, param_count: usize) -> String {
    if param_count == 0 {
        return sql.to_string();
    }
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut in_single_quote = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\'' {
            in_single_quote = !in_single_quote;
            out.push('\'');
            i += 1;
            continue;
        }
        if !in_single_quote
            && b == b'@'
            && i + 2 < bytes.len()
            && (bytes[i + 1] == b'p' || bytes[i + 1] == b'P')
        {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let boundary =
                j == bytes.len() || !(bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_');
            if j > i + 2 && boundary {
                if let Ok(idx) = sql[i + 2..j].parse::<usize>() {
                    if idx < param_count {
                        out.push_str(&format!("@P{}", idx + 1));
                        i = j;
                        continue;
                    }
                }
            }
        }
        let ch = sql[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn tiberius_cell(data: &ColumnData<'static>) -> Cell {
    match data {
        ColumnData::U8(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I16(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I32(v) => v.map_or(Cell::Null, |n| Cell::Int(i64::from(n))),
        ColumnData::I64(v) => v.map_or(Cell::Null, Cell::Int),
        ColumnData::F32(v) => v.map_or(Cell::Null, |n| Cell::Float(f64::from(n))),
        ColumnData::F64(v) => v.map_or(Cell::Null, Cell::Float),
        ColumnData::Bit(v) => v.map_or(Cell::Null, Cell::Bool),
        ColumnData::String(v) => v.as_ref().map_or(Cell::Null, |s| Cell::Text(s.to_string())),
        ColumnData::Guid(v) => v.map_or(Cell::Null, |g| Cell::Text(g.to_string().to_uppercase())),
        ColumnData::Binary(v) => v.as_ref().map_or(Cell::Null, |b| Cell::Bytes(b.to_vec())),
        ColumnData::Numeric(v) => v.map_or(Cell::Null, |n| Cell::Float(n.into())),
        ColumnData::Xml(v) => v.as_ref().map_or(Cell::Null, |x| Cell::Text(x.to_string())),
        ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_) => {
            NaiveDateTime::from_sql(data)
                .ok()
                .flatten()
                .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc()))
        }
        ColumnData::Date(_) => NaiveDate::from_sql(data)
            .ok()
            .flatten()
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map_or(Cell::Null, |dt| Cell::Time(dt.and_utc())),
        ColumnData::Time(_) => NaiveTime::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |t| {
                Cell::Time(NaiveDateTime::new(NaiveDate::default(), t).and_utc())
            }),
        ColumnData::DateTimeOffset(_) => DateTime::<FixedOffset>::from_sql(data)
            .ok()
            .flatten()
            .map_or(Cell::Null, |dt| Cell::Time(dt.with_timezone(&Utc))),
    }
}

pub(super) fn tiberius_row(row: &tiberius::Row) -> Row {
    Row {
        cells: row
            .cells()
            .map(|(col, data)| (col.name().to_string(), tiberius_cell(data)))
            .collect(),
    }
}

pub(super) async fn tiberius_run(
    client: &mut TdsClient<tokio_util::compat::Compat<TcpStream>>,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, String> {
    let rewritten = rewrite_mssql_params_to_tiberius(sql, params.len());
    let prefixed = format!(
        "SET LOCK_TIMEOUT {}; SET DEADLOCK_PRIORITY LOW; {}",
        LOCK_TIMEOUT.as_millis(),
        rewritten
    );
    let fut = async {
        let mut query = TdsQuery::new(prefixed);
        for param in params {
            match param {
                Param::Int(n) => query.bind(*n),
                Param::Text(s) => query.bind(s.as_str()),
            }
        }
        let rows = query.query(client).await?.into_first_result().await?;
        Ok::<Vec<Row>, tiberius::error::Error>(rows.iter().map(tiberius_row).collect())
    };
    match tokio::time::timeout(STATEMENT_TIMEOUT, fut).await {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err("SQL Server statement timed out.".to_string()),
    }
}

pub(super) fn read_sql_server_kind(cell: &Cell) -> Option<&'static str> {
    match js_trim(&cell.as_text()?).to_uppercase().as_str() {
        "U" => Some(asset_kind::TABLE),
        "V" => Some(asset_kind::VIEW),
        _ => None,
    }
}

pub(super) async fn collect_sql_server(
    connection_string: &str,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    policy: &SsrfPolicy,
) -> Result<TableHealthSnapshot, String> {
    let parsed = parse_sql_server_connection_string(connection_string)?;
    let host_only = parsed.server.split('\\').next().unwrap_or(&parsed.server);
    let pinned_ips = resolve_and_pin_host(host_only, parsed.port, policy).await?;
    let pinned_ip = *pinned_ips
        .first()
        .ok_or_else(|| format!("SQL Server host {host_only} resolved to no IP addresses."))?;
    let mut cfg = TdsConfig::new();
    cfg.host(host_only);
    cfg.port(parsed.port);
    if let Some(ref db) = parsed.database {
        if !db.is_empty() {
            cfg.database(db);
        }
    }
    cfg.application_name(APPLICATION_NAME);
    cfg.readonly(true);
    cfg.authentication(AuthMethod::sql_server(
        parsed.user.as_deref().unwrap_or_default(),
        parsed.password.as_deref().unwrap_or_default(),
    ));
    if parsed.encrypt {
        cfg.encryption(EncryptionLevel::Required);
        if parsed.trust_server_certificate {
            cfg.trust_cert();
        }
    } else {
        cfg.encryption(EncryptionLevel::NotSupported);
        cfg.trust_cert();
    }

    let mut client = tokio::time::timeout(CONNECT_TIMEOUT, async {
        let tcp = TcpStream::connect((pinned_ip, parsed.port))
            .await
            .map_err(|e| e.to_string())?;
        tcp.set_nodelay(true).ok();
        TdsClient::connect(cfg, tcp.compat_write())
            .await
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "Connecting to SQL Server timed out.".to_string())??;

    let collected_at = Utc::now();
    let max_tables_param = [Param::Int(
        i64::try_from(work.max_tables).unwrap_or(i64::MAX),
    )];
    let max_columns_param = [Param::Int(
        i64::try_from(work.max_columns).unwrap_or(i64::MAX),
    )];
    let mut warnings = Vec::new();

    let table_rows = tiberius_run(
        &mut client,
        "SELECT TOP (@p0) s.name AS table_schema, o.name AS table_name, o.type AS object_type,
           (SELECT SUM(p.rows) FROM sys.partitions p
             WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)) AS estimated_rows
         FROM sys.objects o
         JOIN sys.schemas s ON s.schema_id = o.schema_id
         WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0
         ORDER BY s.name, o.name",
        &max_tables_param,
    )
    .await?;

    let role_rows = tiberius_run(
        &mut client,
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

    struct SqlServerStats {
        size_in_bytes: Option<u64>,
        seconds_since_change: Option<u64>,
        write_count: Option<u64>,
        read_count: Option<u64>,
        seconds_since_read: Option<u64>,
    }
    let mut stats_map: HashMap<String, SqlServerStats> = HashMap::new();
    match tiberius_run(
        &mut client,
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
        &max_tables_param,
    )
    .await
    {
        Ok(stat_rows) => {
            for row in stat_rows {
                let key = catalog_key(
                    &row.get("table_schema").as_text().unwrap_or_default(),
                    &row.get("table_name").as_text().unwrap_or_default(),
                );
                stats_map.insert(
                    key,
                    SqlServerStats {
                        size_in_bytes: read_count(row.get("size_bytes")),
                        seconds_since_change: if is_replica {
                            None
                        } else {
                            read_count(row.get("seconds_since_change"))
                        },
                        write_count: if is_replica {
                            None
                        } else {
                            read_count(row.get("write_count"))
                        },
                        read_count: if is_replica {
                            None
                        } else {
                            read_count(row.get("read_count"))
                        },
                        seconds_since_read: if is_replica {
                            None
                        } else {
                            read_count(row.get("seconds_since_read"))
                        },
                    },
                );
            }
        }
        Err(error) => {
            warnings.push(format!(
                "Sizes and last updates were left out (the login needs VIEW DATABASE STATE): {}",
                utf16_prefix(&error, 200),
            ));
        }
    }

    let mut tables = Vec::new();
    for row in &table_rows {
        let Some(kind) = read_sql_server_kind(row.get("object_type")) else {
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
        let stat = stats_map.get(&catalog_key(&schema, &name));
        tables.push(RawTable {
            schema,
            name,
            kind: kind.to_string(),
            estimated_rows: if is_table {
                read_count(row.get("estimated_rows"))
            } else {
                None
            },
            size_in_bytes: stat.and_then(|s| s.size_in_bytes),
            write_count: stat.and_then(|s| s.write_count),
            seconds_since_change: stat.and_then(|s| s.seconds_since_change),
            read_count: stat.and_then(|s| s.read_count),
            seconds_since_read: stat.and_then(|s| s.seconds_since_read),
            columns: None,
            is_change_time_from_data: None,
        });
    }

    let seconds_since_stats_reset = tiberius_run(
        &mut client,
        "SELECT DATEDIFF(SECOND, sqlserver_start_time, GETDATE()) AS seconds FROM sys.dm_os_sys_info",
        &[],
    )
    .await
    .ok()
    .and_then(|rows| rows.first().and_then(|r| read_count(r.get("seconds"))));

    let column_rows = tiberius_run(
        &mut client,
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
        &max_columns_param,
    )
    .await?;
    let columns: Vec<ColumnRow> = column_rows.iter().filter_map(read_column_row).collect();

    let lineage = read_sql_server_lineage(&mut client, work).await;
    let (extra_warnings, reported_checks, freshness_ages) =
        run_sql_server_checks_and_freshness(&mut client, work, secrets, collected_at).await;

    let _ = tokio::time::timeout(Duration::from_secs(5), client.close()).await;

    let catalog = CatalogRead {
        tables,
        columns,
        warnings,
        seconds_since_stats_reset,
    };
    Ok(finalize_snapshot(SnapshotInputs {
        engine: "sqlserver",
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

async fn read_sql_server_lineage(
    client: &mut TdsClient<tokio_util::compat::Compat<TcpStream>>,
    work: &DataObservabilityProbeStoreWork,
) -> Option<LineageRead> {
    if work.query_history_lookback_in_seconds == 0 {
        return None;
    }
    let lin_limit = [Param::Int(
        i64::try_from(MAX_LINEAGE_EDGES_PER_COLLECTION).unwrap_or(i64::MAX),
    )];
    match tiberius_run(
        client,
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
        &lin_limit,
    )
    .await
    {
        Ok(rows) => {
            let edges = read_lineage_rows(&rows, VIEW_DEFINITION_SOURCE);
            Some(LineageRead {
                edges,
                is_view_lineage_complete: rows.len() < MAX_LINEAGE_EDGES_PER_COLLECTION,
                warnings: Vec::new(),
            })
        }
        Err(error) => Some(LineageRead {
            edges: Vec::new(),
            is_view_lineage_complete: false,
            warnings: vec![format!(
                "The lineage of views was left out (their definitions could not be read): {}",
                utf16_prefix(&error, 200),
            )],
        }),
    }
}

async fn run_sql_server_checks_and_freshness(
    client: &mut TdsClient<tokio_util::compat::Compat<TcpStream>>,
    work: &DataObservabilityProbeStoreWork,
    secrets: &[String],
    collected_at: DateTime<Utc>,
) -> (
    Vec<String>,
    Option<Vec<DataCheckRunResult>>,
    HashMap<String, Option<u64>>,
) {
    let has_reads = !work.checks.is_empty() || !work.freshness_reads.is_empty();
    let waits = if has_reads && work.wait_when_busy {
        tiberius_run(
            client,
            "SELECT SUM(runnable_tasks_count) AS waiting, COUNT(*) AS schedulers
             FROM sys.dm_os_schedulers WHERE status = 'VISIBLE ONLINE'",
            &[],
        )
        .await
        .ok()
        .and_then(|rows| rows.first().cloned())
        .is_some_and(|row| {
            match (
                read_count(row.get("waiting")),
                read_count(row.get("schedulers")),
            ) {
                (Some(waiting), Some(schedulers)) => waiting > schedulers,
                _ => false,
            }
        })
    } else {
        false
    };

    let mut extra_warnings = Vec::new();
    if waits {
        extra_warnings.push(BUSY_DATABASE_WARNING.to_string());
    }

    let mut check_results = Vec::new();
    if !waits {
        for check in &work.checks {
            let params: Vec<Param> = check.params.iter().cloned().map(Param::Text).collect();
            match tiberius_run(client, &check.sql, &params).await {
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
                                match tiberius_run(client, &sample.sql, &s_params).await {
                                    Ok(sample_rows) => Some(mask_failing_rows(
                                        &sample_rows,
                                        &sample.masked_columns,
                                    )),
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
                                &sanitize_error_message(&error, secrets),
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
    }

    let mut freshness_ages = HashMap::new();
    if !waits {
        for read in &work.freshness_reads {
            let Some(sql) = read.sql.as_deref() else {
                freshness_ages.insert(read.table_key.clone(), None);
                continue;
            };
            let params: Vec<Param> = read.params.iter().cloned().map(Param::Text).collect();
            match tiberius_run(client, sql, &params).await {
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
                        utf16_prefix(&error, 200),
                    ));
                }
            }
        }
    }

    let reported_checks = (!work.checks.is_empty() && !waits).then_some(check_results);
    (extra_warnings, reported_checks, freshness_ages)
}
