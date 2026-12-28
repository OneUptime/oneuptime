//! SQL Server table-health collection (`tiberius`, read-only intent).

use super::egress::{AllowedHosts, CollectCtx, GuardedHttpClient};
use super::*;
use ou_config::EnvSource;
use ou_data_source_reader::entra::{hosts_of_the_machine, EntraClient};
use ou_data_source_reader::sql_server::{
    self, numbered_parameters, tiberius_row, SqlServerClient, SqlServerTarget,
};
use ou_http_kit::{AllowlistEntry, Hosts};
use std::sync::Arc;
use tiberius::Query as TdsQuery;

/// Signs in to `target`, whose server is where `hosts` says, as `application`: with what its
/// connection string holds, or as the machine the probe runs on, since both are the probe's
/// owner's.
pub(crate) async fn open_sql_server(
    target: &SqlServerTarget,
    hosts: &dyn Hosts,
    application: &str,
    trusted_cas: &TrustedCas,
) -> Result<SqlServerClient, String> {
    let env = EnvSource::from_os_pairs(std::env::vars_os());
    let mut policy = default_data_observability_ssrf_policy();
    let own_hosts = hosts_of_the_machine(&env);
    policy.allowlist.extend(
        own_hosts
            .iter()
            .filter_map(|host| AllowlistEntry::parse(host)),
    );
    let transport = GuardedHttpClient::new(trusted_cas, &policy, CONNECT_TIMEOUT);
    let entra = EntraClient::new(Arc::new(transport)).as_this_machine(env);
    sql_server::open(target, hosts, application, &entra).await
}

pub(super) async fn tiberius_run(
    client: &mut SqlServerClient,
    sql: &str,
    params: &[Param],
) -> Result<Vec<Row>, String> {
    let rewritten = numbered_parameters(sql, params.len());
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
    ctx: &CollectCtx<'_>,
) -> Result<TableHealthSnapshot, String> {
    let (work, secrets) = (ctx.work, ctx.secrets);
    let target = SqlServerTarget::read(ctx.connection_string)?;
    let hosts = AllowedHosts(ctx.policy);
    let mut client = open_sql_server(&target, &hosts, APPLICATION_NAME, ctx.trusted_cas).await?;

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
            columns_are_inferred: None,
            is_change_time_from_data: None,
            columns_not_read: None,
            entity_set_name: None,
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
        connection_string: ctx.connection_string,
        collected_at,
        catalog,
        lineage,
        spend: None,
        columns_unknown: HashSet::new(),
        is_table_list_partial: false,
        check_results: reported_checks,
        freshness_ages: &freshness_ages,
        extra_warnings,
        work,
        secrets,
    }))
}

async fn read_sql_server_lineage(
    client: &mut SqlServerClient,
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
    client: &mut SqlServerClient,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::sql::fakes::{self, script, FakeServer, KnownHosts, TdsPreloginConfig};
    use ou_security_connectors::testing::{answer, field_of, FakeApi};
    use ou_tls::testing::{Certificate, TestError, Wanted, ECDHE_CBC};
    use serde_json::json;

    type TestResult = Result<(), TestError>;

    fn first_login(database: &FakeServer) -> Option<String> {
        database.statements().first().cloned()
    }

    #[tokio::test]
    async fn a_named_instance_is_read_at_the_port_its_server_names() -> TestResult {
        let database = fakes::sql_server(script(vec![])).await?;
        let browser = fakes::sql_server_browser(3, "REPORTS", database.addr.port()).await?;
        let hosts = KnownHosts(vec![("db.example.com", vec![browser, database.addr.ip()])]);
        let trusted = TrustedCas::default();
        let settings = "Database=shop;User Id=reader;Password=x;Encrypt=no";
        let target = SqlServerTarget::read(&format!("Server=db.example.com\\REPORTS;{settings}"))?;
        let mut client = open_sql_server(&target, &hosts, "app", &trusted).await?;
        tiberius_run(&mut client, "SELECT 1", &[]).await?;
        assert_eq!(
            first_login(&database).as_deref(),
            Some("<connect> user=reader application=app server=db.example.com database=shop")
        );

        let target = SqlServerTarget::read(&format!("Server=db.example.com\\OTHER;{settings}"))?;
        let unknown = open_sql_server(&target, &hosts, "app", &trusted).await;
        assert_eq!(
            unknown.err().as_deref(),
            Some("Port for OTHER not found in db.example.com")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_server_that_sends_its_client_on_is_followed_once_to_a_host_that_may_be_reached(
    ) -> TestResult {
        let node = fakes::sql_server(script(vec![])).await?;
        let here = || vec![node.addr.ip()];
        let named = |server: &FakeServer| {
            SqlServerTarget::read(&format!(
                "Server=db.example.com,{};Database=shop;User Id=reader;Password=x;Encrypt=no",
                server.addr.port()
            ))
        };
        let (port, trusted) = (node.addr.port(), TrustedCas::default());
        let listener = fakes::sql_server_sending_on("node1.example.com\\SHOP", port).await?;
        let target = named(&listener)?;
        let hosts = KnownHosts(vec![
            ("db.example.com", here()),
            ("node1.example.com", here()),
        ]);
        let mut client = open_sql_server(&target, &hosts, "app", &trusted).await?;
        tiberius_run(&mut client, "SELECT 1", &[]).await?;
        assert_eq!(
            first_login(&node).as_deref(),
            Some("<connect> user=reader application=app server=node1.example.com database=shop")
        );

        node.received.lock().clear();
        let one_host = KnownHosts(vec![("db.example.com", here())]);
        let refused = open_sql_server(&target, &one_host, "app", &trusted).await;
        assert_eq!(
            refused.err().as_deref(),
            Some("node1.example.com may not be connected to")
        );

        let twice = fakes::sql_server_sending_on("db.example.com", listener.addr.port()).await?;
        let refused = open_sql_server(&named(&twice)?, &hosts, "app", &trusted).await;
        assert!(refused.is_err());
        assert_eq!(first_login(&listener), first_login(&twice));
        assert_eq!(first_login(&node), None);
        Ok(())
    }

    #[tokio::test]
    async fn a_token_of_microsoft_entra_id_goes_over_tls_alone() -> TestResult {
        let own = Certificate::self_signed(Wanted::default())?;
        let speaking = TdsPreloginConfig::Tls(ECDHE_CBC.server(&own, None)?);
        let database = fakes::sql_server_with_prelogin(speaking, script(vec![])).await?;
        let api = FakeApi::new(|_, _| Ok(answer(200, &json!({"access_token": "abc"}))));
        let entra = EntraClient::new(api.clone());
        let hosts = KnownHosts(vec![("db.example.com", vec![database.addr.ip()])]);
        let named = |database: &FakeServer, settings: &str| {
            SqlServerTarget::read(&format!(
                "Server=db.example.com,{};Authentication=ActiveDirectoryServicePrincipal;Client Id=app;Client Secret=s3cret;Tenant Id=tenant;{settings}",
                database.addr.port()
            ))
        };

        let trusting = named(&database, "Encrypt=no;TrustServerCertificate=yes")?;
        sql_server::open(&trusting, &hosts, "app", &entra).await?;
        assert_eq!(
            first_login(&database).as_deref(),
            Some("<connect> user= application=app server=db.example.com database= token=abc")
        );
        let asked = &api.requests()[0];
        assert_eq!(
            asked.url,
            "https://login.microsoftonline.com/tenant/oauth2/v2.0/token"
        );
        assert_eq!(
            field_of(asked, "scope").as_deref(),
            Some("https://database.windows.net/.default")
        );

        // A server that nobody vouches for, and one that speaks no TLS, see no token.
        database.received.lock().clear();
        let checking = named(&database, "")?;
        let unproven = sql_server::open(&checking, &hosts, "app", &entra).await;
        assert!(unproven.is_err());
        let plain = fakes::sql_server(script(vec![])).await?;
        let target = named(&plain, "Encrypt=no;TrustServerCertificate=yes")?;
        let unencrypted = sql_server::open(&target, &hosts, "app", &entra).await;
        assert!(unencrypted.is_err());
        assert_eq!((first_login(&database), first_login(&plain)), (None, None));
        Ok(())
    }

    #[tokio::test]
    async fn a_login_that_is_not_taken_connects_to_nothing() -> TestResult {
        let database = fakes::sql_server(script(vec![])).await?;
        let hosts = KnownHosts(vec![("db.example.com", vec![database.addr.ip()])]);
        for (settings, why) in [
            ("Password=x", "The connection string names no user."),
            (
                "User Id=CORP\\ann;Password=x",
                "OneUptime does not sign in to SQL Server with a Windows account and its password. Use a SQL Server login, or Microsoft Entra ID.",
            ),
        ] {
            let target = SqlServerTarget::read(&format!(
                "Server=db.example.com,{};{settings}",
                database.addr.port()
            ))?;
            let refused = open_sql_server(&target, &hosts, "app", &TrustedCas::default()).await;
            assert_eq!(refused.err().as_deref(), Some(why));
        }
        assert_eq!(first_login(&database), None);
        Ok(())
    }
}
