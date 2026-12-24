//! Behavioral coverage tests for `data_security` (`sql_sampler.rs`, `search_sampler.rs`,
//! and `data_security.rs` work parsing, PII classification, shadow drafts, and posture checks).

#[cfg(target_os = "linux")]
use super::search_sampler::MAPPING_RULES;
use super::search_sampler::{
    build_search_path, check_search_endpoint_from_probe, collapse_star_runs,
    format_search_http_error, group_indices, is_backing_index, is_search_field_excluded,
    is_search_group_excluded, matches_glob, plaintext_url_of, read_access_control,
    read_data_streams, read_listed_indices, read_search_connection, read_search_engine,
    read_total_hits, sample_search_store, search_get, to_index_pattern, SearchAccessControl,
    SearchGetError,
};
use super::sql_sampler::{
    mysql_ro_query, parse_sql_server_connection, quote_mysql_identifier, quote_postgres_identifier,
    quote_sql_server_identifier, sample_database,
};
use super::*;
use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn};
use axum::{
    extract::{Path as AxumPath, Query},
    http::{HeaderMap, StatusCode},
    routing::get,
    Router,
};
#[cfg(target_os = "linux")]
use ou_data_classifier::index_mapping::MappedFields;
use ou_data_classifier::ner_model::ScanPart;
use ou_tls::testing::{Certificate, Server, Speaks, TestError, Wanted};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TDS_INT: [u8; 2] = [0x26, 4];
const TDS_NVARCHAR: [u8; 8] = [0xe7, 200, 0, 0x09, 0x04, 0xd0, 0x00, 0x34];

fn tds_int_cell(value: i32) -> Option<Vec<u8>> {
    let mut cell = vec![4];
    cell.extend_from_slice(&value.to_le_bytes());
    Some(cell)
}

fn tds_text_cell(text: &str) -> Option<Vec<u8>> {
    let units = text
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let mut cell = (units.len() as u16).to_le_bytes().to_vec();
    cell.extend(units);
    Some(cell)
}

fn bytes_cell(s: &str) -> Option<Vec<u8>> {
    Some(s.as_bytes().to_vec())
}

fn compiled_options(
    max_tables: usize,
    max_rows: usize,
    max_bytes: u64,
    exclusions: Vec<String>,
    time_limit_secs: i64,
) -> CompiledScanOptions {
    let work = DataSecurityProbeStoreWork {
        data_store_id: "ds-cov-1".to_string(),
        kind: "PostgreSQL".to_string(),
        engine: Some("postgresql".to_string()),
        probe_connection_variable: "SCAN_DB_URL".to_string(),
        limits: DataSecurityProbeLimits {
            max_rows_per_table: max_rows,
            max_tables,
            max_bytes_total: max_bytes,
            time_limit_in_seconds: 60,
        },
        exclusions,
        custom_data_types: vec![CustomDataTypeDefinition {
            data_type_id: "custom:acct".to_string(),
            pattern: Some(r"ACCT-\d{6}".to_string()),
            ignore_case: false,
            keywords: Vec::new(),
            requires_keyword: false,
            name_hints: vec!["account_code".to_string()],
            validator: CustomDataTypeValidator::None,
        }],
        disabled_data_type_ids: Vec::new(),
        allowed_values: vec!["4111-1111-1111-1111".to_string()],
        fingerprint_key: "fp-key-123456".to_string(),
        find_names_and_addresses: false,
        places: ScanPlaces::default(),
        password_fields: Vec::new(),
        shadow_data_types: vec![ShadowDraft {
            key: "shadow:draft1".to_string(),
            definition: CustomDataTypeDefinition {
                data_type_id: "custom:shadow".to_string(),
                pattern: Some(r"SHDW-\d{4}".to_string()),
                ignore_case: false,
                keywords: Vec::new(),
                requires_keyword: false,
                name_hints: Vec::new(),
                validator: CustomDataTypeValidator::None,
            },
        }],
    };
    let mut opts = build_scan_options(&work, Utc::now(), None);
    opts.deadline = Utc::now() + ChronoDuration::seconds(time_limit_secs);
    opts
}

// ============================================================================
// 1. SQL Sampler (`sql_sampler.rs`): PG, MySQL, SQL Server, limits, TABLESAMPLE
// ============================================================================

/// The driver keeps each type a server describes inside the one made of it, and lets go of them a
/// step of the stack for each. This many would end the probe.
#[tokio::test]
async fn a_database_that_describes_types_without_end_is_an_error_of_its_scan() -> TestResult {
    let port = ou_postgres_relay::testing::serve(100_000, None).await?;
    let server = format!("postgres://reader:secret@127.0.0.1:{port}/shop?sslmode=disable");
    let options = compiled_options(10, 10, 100_000, Vec::new(), 60);
    let scanned = sample_database("postgresql", &server, &options).await?;
    assert!(!scanned.is_complete);
    let warned = scanned.warnings.join(" ");
    assert!(warned.contains("more than 100 levels deep"), "{warned}");
    Ok(())
}

#[tokio::test]
async fn sql_sampler_covers_identifiers_pg_mysql_sqlserver_tablesample_and_caps() -> TestResult {
    // Identifier quoting & validation
    assert_eq!(quote_postgres_identifier("a\"b")?, "\"a\"\"b\"");
    assert_eq!(quote_mysql_identifier("a`b")?, "`a``b`");
    assert_eq!(quote_sql_server_identifier("a]b")?, "[a]]b]");
    assert!(quote_postgres_identifier("").is_err());
    assert!(quote_mysql_identifier("a\0b").is_err());
    assert!(quote_sql_server_identifier(&"x".repeat(200)).is_err());

    // parse_sql_server_connection variants
    assert!(parse_sql_server_connection("").is_err());
    assert!(parse_sql_server_connection("Database=d").is_err());
    assert!(parse_sql_server_connection("jdbc:sqlserver://h:1435;databaseName=d;user=u;password=p;encrypt=false;trustServerCertificate=true").is_ok());
    assert!(parse_sql_server_connection("jdbc:mssql://h").is_ok());
    assert!(parse_sql_server_connection(
        "mssql://u:p@h:1436/d?encrypt=false&trustServerCertificate=true"
    )
    .is_ok());
    assert!(parse_sql_server_connection("sqlserver://u:p@h/?database=d").is_ok());
    assert!(parse_sql_server_connection("Server=tcp:h,1437;Database=d;User Id=u;Password='p';Encrypt=off;Trust Server Certificate=on").is_ok());
    assert!(
        parse_sql_server_connection("Data Source=h:1438;Initial Catalog=d;UID=u;PWD=\"p\"").is_ok()
    );
    assert!(parse_sql_server_connection("Address=h;User=u").is_ok());

    // 1. PostgreSQL full scan: normal table, large table (TABLESAMPLE fallback to LIMIT), excluded table/column, skipped bytea column, PII + password + shadow detection!
    let pg_srv = fakes::postgres(script(vec![
        (
            "FROM information_schema.tables",
            Answer::Rows(
                vec![
                    FakeColumn::pg("table_schema", 25),
                    FakeColumn::pg("table_name", 25),
                    FakeColumn::pg("estimated_rows", 20),
                ],
                vec![
                    vec![bytes_cell("public"), bytes_cell("users"), bytes_cell("50")],
                    vec![
                        bytes_cell("public"),
                        bytes_cell("big_events"),
                        bytes_cell("50000"),
                    ],
                    vec![
                        bytes_cell("ignored"),
                        bytes_cell("skip_me"),
                        bytes_cell("10"),
                    ],
                    vec![
                        bytes_cell("public"),
                        bytes_cell("only_blobs"),
                        bytes_cell("5"),
                    ],
                ],
            ),
        ),
        (
            "FROM information_schema.columns",
            Answer::Rows(
                vec![
                    FakeColumn::pg("column_name", 25),
                    FakeColumn::pg("data_type", 25),
                ],
                vec![
                    vec![bytes_cell("email"), bytes_cell("text")],
                    vec![bytes_cell("password"), bytes_cell("text")],
                    vec![bytes_cell("account_code"), bytes_cell("text")],
                    vec![bytes_cell("raw_bin"), bytes_cell("bytea")],
                    vec![bytes_cell("excluded_col"), bytes_cell("text")],
                ],
            ),
        ),
        (
            "TABLESAMPLE SYSTEM",
            Answer::Rows(
                vec![
                    FakeColumn::pg("c0", 25),
                    FakeColumn::pg("c1", 25),
                    FakeColumn::pg("c2", 25),
                ],
                // Return 0 rows from TABLESAMPLE so fallback full `LIMIT` runs!
                vec![],
            ),
        ),
        (
            "FROM \"public\".\"users\"",
            Answer::Rows(
                vec![
                    FakeColumn::pg("c0", 25),
                    FakeColumn::pg("c1", 25),
                    FakeColumn::pg("c2", 25),
                ],
                vec![
                    vec![
                        bytes_cell("alice@example.com"),
                        bytes_cell("MyPlaintextPass123!"),
                        bytes_cell("ACCT-123456 SHDW-9999"),
                    ],
                    vec![
                        bytes_cell("bob@example.com"),
                        bytes_cell("AnotherClearPass456!"),
                        bytes_cell("ACCT-654321"),
                    ],
                ],
            ),
        ),
        (
            "FROM \"public\".\"big_events\"",
            Answer::Rows(
                vec![
                    FakeColumn::pg("c0", 25),
                    FakeColumn::pg("c1", 25),
                    FakeColumn::pg("c2", 25),
                ],
                vec![vec![
                    bytes_cell("carol@example.com"),
                    None,
                    bytes_cell("ACCT-111222"),
                ]],
            ),
        ),
        (
            "FROM \"public\".\"only_blobs\"",
            Answer::Rows(vec![FakeColumn::pg("c0", 25)], vec![]),
        ),
    ]))
    .await?;

    let pg_url = format!(
        "postgres://reader:pgsecret@127.0.0.1:{}/app",
        pg_srv.addr.port()
    );
    let opts = compiled_options(
        2,
        10,
        1_000_000,
        vec!["ignored".to_string(), "users.excluded_col".to_string()],
        60,
    );
    let res = sample_database("postgresql", &pg_url, &opts).await?;
    assert_eq!(res.objects_read, 2);
    assert!(res.rows_read >= 3);
    assert!(!res.is_complete); // 3 eligible tables > max_tables=2
    assert!(res.warnings.iter().any(|w| w.contains("not sampled")));
    assert!(!res.locations.is_empty());
    assert!(res.shadow_counts.is_some());

    // Expired deadline before connect
    let expired_opts = compiled_options(10, 10, 10_000, Vec::new(), -5);
    let expired_res = sample_database("postgresql", &pg_url, &expired_opts).await?;
    assert!(!expired_res.is_complete);
    assert!(expired_res.warnings[0].contains("time limit"));

    // Byte cap & 5 consecutive failures & list_tables failure
    let byte_cap_opts = compiled_options(10, 10, 10, Vec::new(), 60);
    let byte_res = sample_database("postgresql", &pg_url, &byte_cap_opts).await?;
    assert!(!byte_res.is_complete);
    assert!(byte_res.warnings.iter().any(|w| w.contains("bytes")));

    let err_pg = fakes::postgres(script(vec![(
        "FROM information_schema.tables",
        Answer::Error("42501".to_string(), "cannot list tables".to_string()),
    )]))
    .await?;
    let err_url = format!("postgres://u:p@127.0.0.1:{}/app", err_pg.addr.port());
    let list_err_res = sample_database("postgresql", &err_url, &opts).await?;
    assert!(!list_err_res.is_complete);
    assert!(list_err_res.warnings[0].contains("Could not list"));

    let fail6_pg = fakes::postgres(script(vec![
        (
            "FROM information_schema.tables",
            Answer::Rows(
                vec![
                    FakeColumn::pg("table_schema", 25),
                    FakeColumn::pg("table_name", 25),
                    FakeColumn::pg("estimated_rows", 20),
                ],
                (0..7)
                    .map(|i| {
                        vec![
                            bytes_cell("s"),
                            bytes_cell(&format!("t{i}")),
                            bytes_cell("10"),
                        ]
                    })
                    .collect(),
            ),
        ),
        (
            "FROM information_schema.columns",
            Answer::Error("42501".to_string(), "denied".to_string()),
        ),
    ]))
    .await?;
    let fail6_url = format!("postgres://u:p@127.0.0.1:{}/app", fail6_pg.addr.port());
    let fail6_res = sample_database(
        "postgresql",
        &fail6_url,
        &compiled_options(10, 10, 100_000, Vec::new(), 60),
    )
    .await?;
    assert!(fail6_res
        .warnings
        .iter()
        .any(|w| w.contains("5 tables in a row")));

    // The Dashboard knows each of these sentences, and shows it in the language of its reader.
    let known = ou_testkit::ScanWarnings::read()?;
    for sampled in [&res, &expired_res, &byte_res, &list_err_res, &fail6_res] {
        let said = &sampled.warnings;
        assert!(known.unknown(said).is_empty(), "{said:?}");
    }

    // 2. MySQL / MariaDB scan (including MAX_EXECUTION_TIME fallback to max_statement_time)
    let my_srv = fakes::mysql(script(vec![
        (
            "MAX_EXECUTION_TIME",
            Answer::Error("1193".to_string(), "Unknown system variable".to_string()),
        ),
        (
            "information_schema.TABLES",
            Answer::Rows(
                vec![
                    FakeColumn::mysql("table_schema", 0xfd, 0, 0x21),
                    FakeColumn::mysql("table_name", 0xfd, 0, 0x21),
                    FakeColumn::mysql("estimated_rows", 0x08, 0, 0x21),
                ],
                vec![vec![
                    bytes_cell("shop"),
                    bytes_cell("customers"),
                    bytes_cell("20"),
                ]],
            ),
        ),
        (
            "information_schema.COLUMNS",
            Answer::Rows(
                vec![
                    FakeColumn::mysql("column_name", 0xfd, 0, 0x21),
                    FakeColumn::mysql("data_type", 0xfd, 0, 0x21),
                ],
                vec![vec![bytes_cell("email"), bytes_cell("varchar")]],
            ),
        ),
        (
            "FROM `shop`.`customers`",
            Answer::Rows(
                vec![FakeColumn::mysql("c0", 0xfd, 0, 0x21)],
                vec![vec![bytes_cell("mysql@example.com")]],
            ),
        ),
    ]))
    .await?;
    let my_url = format!("mariadb://root:pw@127.0.0.1:{}/shop", my_srv.addr.port());
    let my_res = sample_database(
        "mysql",
        &my_url,
        &compiled_options(10, 10, 100_000, Vec::new(), 60),
    )
    .await?;
    assert_eq!(my_res.objects_read, 1);
    assert_eq!(my_res.rows_read, 1);

    // 3. SQL Server scan via `fakes::sql_server` (including datetime style 126 + text/int cells)
    let tds_srv = fakes::sql_server(script(vec![
        (
            "INFORMATION_SCHEMA.TABLES",
            Answer::Rows(
                vec![
                    FakeColumn::tds("table_schema", &TDS_NVARCHAR),
                    FakeColumn::tds("table_name", &TDS_NVARCHAR),
                    FakeColumn::tds("estimated_rows", &TDS_INT),
                ],
                vec![vec![
                    tds_text_cell("dbo"),
                    tds_text_cell("accounts"),
                    tds_int_cell(25),
                ]],
            ),
        ),
        (
            "INFORMATION_SCHEMA.COLUMNS",
            Answer::Rows(
                vec![
                    FakeColumn::tds("column_name", &TDS_NVARCHAR),
                    FakeColumn::tds("data_type", &TDS_NVARCHAR),
                ],
                vec![
                    vec![tds_text_cell("email"), tds_text_cell("nvarchar")],
                    vec![tds_text_cell("created_at"), tds_text_cell("datetime2")],
                ],
            ),
        ),
        (
            "FROM [dbo].[accounts]",
            Answer::Rows(
                vec![
                    FakeColumn::tds("c0", &TDS_NVARCHAR),
                    FakeColumn::tds("c1", &TDS_NVARCHAR),
                ],
                vec![vec![
                    tds_text_cell("mssql@example.com"),
                    tds_text_cell("2026-01-01T00:00:00"),
                ]],
            ),
        ),
    ]))
    .await?;
    let tds_url = format!(
        "mssql://sa:pw@127.0.0.1:{}/crm?encrypt=false",
        tds_srv.addr.port()
    );
    let tds_res = sample_database(
        "sqlserver",
        &tds_url,
        &compiled_options(10, 10, 100_000, Vec::new(), 60),
    )
    .await?;
    assert_eq!(tds_res.objects_read, 1);
    assert_eq!(tds_res.rows_read, 1);

    // 4. Unsupported SQL engine
    assert!(sample_database("oracle", "oracle://h/db", &opts)
        .await
        .is_err());

    Ok(())
}

/// A scan that stops at a limit says where, and the next one goes on there.
#[tokio::test]
async fn a_scan_goes_on_with_the_tables_that_the_last_one_left() -> TestResult {
    let table = |name| vec![bytes_cell("public"), bytes_cell(name), bytes_cell("1")];
    let email = |address| {
        let column = vec![FakeColumn::pg("c0", 25)];
        Answer::Rows(column, vec![vec![bytes_cell(address)]])
    };
    let server = fakes::postgres(script(vec![
        (
            "FROM information_schema.tables",
            Answer::Rows(
                vec![
                    FakeColumn::pg("table_schema", 25),
                    FakeColumn::pg("table_name", 25),
                    FakeColumn::pg("estimated_rows", 20),
                ],
                vec![table("a"), table("b"), table("c")],
            ),
        ),
        (
            "FROM information_schema.columns",
            Answer::Rows(
                vec![
                    FakeColumn::pg("column_name", 25),
                    FakeColumn::pg("data_type", 25),
                ],
                vec![vec![bytes_cell("email"), bytes_cell("text")]],
            ),
        ),
        ("FROM \"public\".\"a\"", email("ann@acme.io")),
        ("FROM \"public\".\"b\"", email("bob@acme.io")),
        ("FROM \"public\".\"c\"", email("cyd@acme.io")),
    ]))
    .await?;
    let url = format!(
        "postgres://reader:pgsecret@127.0.0.1:{}/app",
        server.addr.port()
    );

    // A scan has bytes for two of the three.
    let mut options = compiled_options(10, 10, 15, Vec::new(), 60);
    let mut read = Vec::new();
    for _ in 0..3 {
        let scan = sample_database("postgresql", &url, &options).await?;
        assert!(!scan.is_complete);
        assert_eq!(
            scan.warnings,
            ["The scan read its 15 bytes after 2 of 3 tables."]
        );
        options.places = ScanPlaces::read(scan.next_state.as_ref());
        assert_eq!(options.places.part, Some(ScanPart { passed: 2, all: 3 }));
        let counted: Vec<&String> = scan.sensitive_records.keys().collect();
        assert_eq!(counted.len(), 2);
        assert!(counted.iter().all(|table| scan.read_log.contains(table)));
        read.push(scan.read_log.join(" "));
    }
    assert_eq!(
        read,
        [
            "public.a public.b",
            "public.c public.a",
            "public.b public.c"
        ]
    );

    // One that cannot begin leaves the place where it was, and says that it read nothing.
    let places = options.places.clone();
    options.deadline = Utc::now() - ChronoDuration::seconds(1);
    let late = sample_database("postgresql", &url, &options).await?;
    assert!(places.scan.is_some());
    assert_eq!(ScanPlaces::read(late.next_state.as_ref()), places.unmoved());

    let whole = compiled_options(10, 10, 100_000, Vec::new(), 60);
    let whole = sample_database("postgresql", &url, &whole).await?;
    assert!(whole.is_complete);
    assert_eq!(whole.next_state, None);
    Ok(())
}

/// A password as it should be kept.
const HASHED: &str = "0123456789abcdef0123456789abcdef";

/// One more scan of a PostgreSQL whose tables each have a column `password`, with what it holds;
/// a table without it cannot be read. The columns that are known to hold passwords after it.
async fn password_columns(
    tables: &[(&'static str, Option<&'static str>)],
    options: &mut CompiledScanOptions,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let tables = tables.to_vec();
    let server = fakes::postgres(Arc::new(move |statement: &str| {
        let text = |name: &str| FakeColumn::pg(name, 25);
        if statement.contains("FROM information_schema.tables") {
            let rows = FakeColumn::pg("estimated_rows", 20);
            let columns = vec![text("table_schema"), text("table_name"), rows];
            let table = |name| vec![bytes_cell("public"), bytes_cell(name), bytes_cell("1")];
            return Answer::Rows(
                columns,
                tables.iter().map(|(name, _)| table(name)).collect(),
            );
        }
        if statement.contains("FROM information_schema.columns") {
            let column = vec![bytes_cell("password"), bytes_cell("text")];
            return Answer::Rows(vec![text("column_name"), text("data_type")], vec![column]);
        }
        let read = tables
            .iter()
            .find(|(name, _)| statement.contains(&format!("FROM \"public\".\"{name}\"")));
        match read {
            Some((_, Some(password))) => {
                Answer::Rows(vec![text("c0")], vec![vec![bytes_cell(password)]])
            }
            Some(_) => Answer::Error("42501".to_string(), "permission denied".to_string()),
            None => Answer::Done,
        }
    }))
    .await?;
    let port = server.addr.port();
    let url = format!("postgres://reader:pgsecret@127.0.0.1:{port}/app");
    let scan = sample_database("postgresql", &url, options).await?;
    Ok(known_after(scan, options))
}

/// The fields that are known to hold passwords after a scan, for `options` to begin the next with.
fn known_after(scan: ContentScanResult, options: &mut CompiledScanOptions) -> Vec<String> {
    options.places = ScanPlaces::read(scan.next_state.as_ref());
    options.password_fields = scan.plaintext_password_fields;
    options.password_fields.sort_unstable();
    options.password_fields.clone()
}

#[tokio::test]
async fn passwords_count_until_their_table_is_read_without_them() -> TestResult {
    let mut tables = [
        ("a", Some("sunflower 7")),
        ("b", Some(HASHED)),
        ("c", Some("tulip 8")),
    ];
    // A scan has bytes for one of the three.
    let mut options = compiled_options(10, 10, 5, Vec::new(), 60);
    for known in [
        &["public.a.password"][..],
        // The table with them is left to a later scan.
        &["public.a.password"][..],
        &["public.a.password", "public.c.password"][..],
    ] {
        assert_eq!(password_columns(&tables, &mut options).await?, known);
    }
    // They are hashed, and the scan that comes to their table sees it.
    tables[0].1 = Some(HASHED);
    let left = ["public.c.password"];
    assert_eq!(password_columns(&tables, &mut options).await?, left);

    // No room, a limit on the tables, a table that cannot be read, and no time.
    let denied = [tables[0], tables[1], ("c", None)];
    for (tables, max_tables, max_bytes, seconds) in [
        (&tables, 10, 0, 60),
        (&tables, 1, 1_000, 60),
        (&denied, 10, 1_000, 60),
        (&tables, 10, 1_000, -1),
    ] {
        options.limits.max_tables = max_tables;
        options.limits.max_bytes_total = max_bytes;
        options.deadline = Utc::now() + ChronoDuration::seconds(seconds);
        assert_eq!(password_columns(tables, &mut options).await?, left);
    }

    // It is read without them, is gone, or is left out by the exclusions.
    options.deadline = Utc::now() + ChronoDuration::minutes(1);
    let hashed = [tables[0], tables[1], ("c", Some(HASHED))];
    for (tables, line, max_bytes) in [
        (&hashed[..], "", 1_000),
        (&tables[..2], "", 1_000),
        (&denied[..], "public.c", 1_000),
        (&tables[..], "c.password", 0),
    ] {
        options.password_fields = left.map(ToString::to_string).to_vec();
        options.exclusions = vec![line.to_string()];
        options.limits.max_bytes_total = max_bytes;
        let known = password_columns(tables, &mut options).await?;
        assert!(known.is_empty(), "{known:?} without {line:?}");
    }
    Ok(())
}

// ============================================================================
// 2. Search Sampler (`search_sampler.rs`) & Data Security Work Parsing (`data_security.rs`)
// ============================================================================

/// The name and the status of an index, and the password in its one document. The cluster fails to
/// read an index without it.
type Index = (&'static str, &'static str, Option<&'static str>);

/// One more scan of a cluster, which answers with `streams` when it is asked for its data streams.
/// The fields that are known to hold passwords after it.
async fn password_fields(
    indices: &[Index],
    streams: StatusCode,
    options: &mut CompiledScanOptions,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let listed = indices.iter().map(|(name, status, _)| {
        let documents = (*status == "open").then_some(1);
        json!({ "index": name, "status": status, "docs.count": documents })
    });
    let listed = Value::Array(listed.collect()).to_string();
    let indices = indices.to_vec();
    let read = move |AxumPath(index): AxumPath<String>| {
        let held = indices.iter().find(|(name, ..)| *name == index);
        let password = held.and_then(|(_, _, password)| *password);
        let hit = json!({ "_source": { "password": password } });
        let answer = match password {
            Some(_) => (StatusCode::OK, json!({ "hits": { "hits": [hit] } })),
            None => (StatusCode::BAD_GATEWAY, json!({ "error": "no shard" })),
        };
        async move { (answer.0, answer.1.to_string()) }
    };
    let app = Router::new()
        .route("/", get(|| async { "{}" }))
        .route("/_cat/indices", get(move || async move { listed }))
        .route("/_data_stream", get(move || async move { streams }))
        .route("/{index}/_search", get(read));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let cluster = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let cas = TrustedCas::default();
    let scan = sample_search_store("Elasticsearch", &cluster, options, &cas).await?;
    server.abort();
    let known = ou_testkit::ScanWarnings::read()?;
    assert!(known.unknown(&scan.warnings).is_empty(), "{scan:?}");
    Ok(known_after(scan, options))
}

#[tokio::test]
async fn passwords_count_until_their_index_is_read_without_them() -> TestResult {
    const NONE: StatusCode = StatusCode::NOT_FOUND;
    let mut indices = [
        ("accounts", "open", Some("sunflower 7")),
        ("billing", "open", Some(HASHED)),
        ("customers", "open", Some("tulip 8")),
    ];
    // A scan has bytes for one of the three.
    let mut options = compiled_options(10, 10, 5, Vec::new(), 60);
    for known in [
        &["accounts › password"][..],
        // The index with them is left to a later scan.
        &["accounts › password"][..],
        &["accounts › password", "customers › password"][..],
    ] {
        assert_eq!(password_fields(&indices, NONE, &mut options).await?, known);
    }
    // They are hashed, and the scan that comes to their index sees it.
    indices[0].2 = Some(HASHED);
    let left = ["customers › password"];
    assert_eq!(password_fields(&indices, NONE, &mut options).await?, left);

    // No room, a limit on the indices, and one that cannot be read or was closed.
    let denied = [indices[0], indices[1], ("customers", "open", None)];
    let closed = [indices[0], indices[1], ("customers", "close", None)];
    for (indices, max_tables, max_bytes) in [
        (&indices, 10, 0),
        (&indices, 1, 100_000),
        (&denied, 10, 100_000),
        (&closed, 10, 100_000),
    ] {
        options.limits.max_tables = max_tables;
        options.limits.max_bytes_total = max_bytes;
        assert_eq!(password_fields(indices, NONE, &mut options).await?, left);
    }

    // It is read without them, is gone, or is left out by the exclusions.
    let hashed = [indices[0], indices[1], ("customers", "open", Some(HASHED))];
    for (indices, line, max_bytes) in [
        (&hashed[..], "", 100_000),
        (&indices[..2], "", 100_000),
        (&denied[..], "cust*", 100_000),
        (&indices[..], "customers.password", 0),
    ] {
        options.password_fields = left.map(ToString::to_string).to_vec();
        options.exclusions = vec![line.to_string()];
        options.limits.max_bytes_total = max_bytes;
        let known = password_fields(indices, NONE, &mut options).await?;
        assert!(known.is_empty(), "{known:?} without {line:?}");
    }

    // A data stream is there while the cluster cannot say which it has.
    options.exclusions.clear();
    options.limits.max_bytes_total = 100_000;
    options.password_fields = vec!["app-logs › password".to_string()];
    let busy = password_fields(&indices, StatusCode::SERVICE_UNAVAILABLE, &mut options).await?;
    assert_eq!(busy, ["app-logs › password", "customers › password"]);
    assert_eq!(password_fields(&indices, NONE, &mut options).await?, left);
    Ok(())
}

/// Reading stops at the limit.
#[tokio::test]
async fn an_answer_of_a_search_cluster_is_read_up_to_a_limit() -> TestResult {
    let sent = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&sent);
    let app = Router::new().fallback(move || {
        let counted = Arc::clone(&counted);
        async move {
            let part = move |number| {
                counted.store(number, Ordering::Relaxed);
                Ok::<_, std::convert::Infallible>(bytes::Bytes::from_static(&[b' '; 65_536]))
            };
            axum::body::Body::from_stream(futures::stream::iter((1..=1_600).map(part)))
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/_search", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let answer = search_get(&Client::new(), &url, None, Duration::from_secs(30)).await;
    assert!(matches!(answer, Err(SearchGetError::TooLarge)));
    let sent = sent.load(Ordering::Relaxed);
    assert!(sent < 800, "{sent} of 1,600 parts were read");
    Ok(())
}

#[tokio::test]
async fn the_documents_of_an_index_are_read_while_there_is_room_for_their_values() -> TestResult {
    // A page of two hundred documents whose values take about 100 MB.
    let page = || async {
        let records = r#"{"a":1},"#.repeat(128 * 1024);
        let document = format!(r#"{{"_source":{{"a":[{records}0]}}}}"#);
        let empty = r#",{"_source":{}}"#.repeat(SEARCH_PAGE_SIZE - 1);
        format!(r#"{{"hits":{{"hits":[{document}{empty}]}}}}"#)
    };
    let indices = r#"[{"index": "events", "status": "open", "docs.count": "1000"}]"#;
    let app = Router::new()
        .route("/", get(|| async { "{}" }))
        .route("/_cat/indices", get(move || async move { indices }))
        .route("/{index}/_search", get(page));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let cluster = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let result = sample_search_store(
        "Elasticsearch",
        &cluster,
        &compiled_options(10, 1_000, 50_000_000, Vec::new(), 60),
        &TrustedCas::default(),
    )
    .await?;
    assert_eq!(result.rows_read, 400);
    assert!(!result.is_complete);
    assert_eq!(
        result.warnings,
        ["Read only 400 documents of events: the values of more of them would take over 256 MB of memory."]
    );
    let known = ou_testkit::ScanWarnings::read()?;
    let warning = &result.warnings[0];
    assert_eq!(known.key_of(warning), Some("searchDocumentsOutOfMemory"));
    Ok(())
}

#[tokio::test]
async fn search_sampler_covers_connection_parsing_grouping_posture_and_live_http_scans(
) -> TestResult {
    // Connection string parsing error & valid cases
    for bad in [
        "",
        "{not-json",
        "[]",
        r#"{"url":"https://es:9200","extra":"x"}"#,
        r#"{"url":123}"#,
        r#"{"username":"u"}"#,
        r#"{"url":"https://u:p@es:9200"}"#,
        r#"{"url":"https://es:9200","verifyCertificate":"true"}"#,
        r#"{"url":"https://es:9200","username":"u","apiKey":"k"}"#,
        r#"{"url":"https://es:9200","caCertificate":"not-a-pem"}"#,
        r#"{"url":"http://es:9200","verifyCertificate":false}"#,
        r#"{"url":"https://es:9200","apiKey":"   "}"#,
        "ftp://es:9200",
        "https://es:9200#frag",
        "https://es:9200?foo=bar",
        "https://es:9200?verify_certificate=maybe",
        "https://u:p@es:9200?api_key=k",
    ] {
        assert!(
            read_search_connection(bad).is_err(),
            "expected err for {bad}"
        );
    }
    let j_api = read_search_connection(r#"{"url":"https://es:9200/","apiKey":"id:secret"}"#)?;
    assert!(j_api
        .authorization
        .as_deref()
        .is_some_and(|a| a.starts_with("ApiKey ")));
    let j_basic = read_search_connection(
        r#"{"url":"https://es:9200","username":"r","password":"p","caCertificate":"-----BEGIN CERTIFICATE-----\nabc\n-----END CERTIFICATE-----","verifyCertificate":true}"#,
    )?;
    assert!(j_basic.ca_certificate_pem.is_some());
    let u_api = read_search_connection("https://es:9200?api_key=abc123&verify_certificate=0")?;
    assert!(u_api.danger_accept_invalid_certs);
    assert!(
        search_connection_secrets("https://es:9200?api_key=my_api_key_secret")
            .iter()
            .any(|s| s == "my_api_key_secret")
    );

    // Pattern & glob & mapping & posture helpers
    assert_eq!(to_index_pattern("logs-2026.01.15"), "logs-*");
    assert_eq!(collapse_star_runs("a-1.*-2"), "a-*-2");
    assert_eq!(collapse_star_runs("a**b"), "a*b");
    assert!(matches_glob("logs-prod-01", "logs-*-01"));
    assert!(!matches_glob("logs-prod-02", "logs-*-01"));
    assert!(matches_glob("exact", "EXACT"));
    assert!(is_backing_index(".ds-logs-2026.01.01-000001"));
    assert!(!is_backing_index("logs-2026.01.01"));

    let listed = read_listed_indices(Some(&json!([
        { "index": ".ds-app-logs-2026.01.01-000001", "status": "open", "docs.count": "15", "creation.date": "100" },
        { "index": ".system-idx", "status": "open", "docs.count": 5, "creation.date": 50 },
        { "index": "orders-2026.01.01", "status": "open", "docs.count": "10", "creation.date": "200" },
        { "index": "orders-2026.01.02", "status": "open", "docs.count": "0", "creation.date": "300" },
        { "index": "closed-idx", "status": "close", "docs.count": "10", "creation.date": "10" }
    ])));
    let streams = read_data_streams(Some(&json!({
        "data_streams": [
            { "name": ".hidden-ds", "indices": [{ "index_name": ".system-idx" }] },
            { "name": "app-logs", "indices": [{ "index_name": ".ds-app-logs-2026.01.01-000001" }], "timestamp_field": { "name": "ts" } }
        ]
    })));
    let mut groups = group_indices(&listed, &streams);
    groups.retain(|group| group.is_open);
    assert_eq!(groups.len(), 2);
    assert!(is_search_group_excluded(&groups[0], &["app-*".to_string()]));
    for (path, line, is_out) in [
        ("user.email", "app-logs.user.email", true),
        ("user.email", "app-logs.user", true),
        ("user.email", "app-logs.use", false),
        // As a finding shows it.
        ("items[].sku", "app-logs › items[].sku", true),
        ("items[].sku", "app-logs.items.sku", true),
    ] {
        let is_excluded = is_search_field_excluded(&groups[0], path, &[line.to_string()]);
        assert_eq!(is_excluded, is_out, "{path} by {line}");
    }

    let path = build_search_path("orders", 0, 10, Some("@timestamp"), &["vec".to_string()]);
    assert!(path.contains("_source_excludes"));
    assert_eq!(
        read_search_engine(
            Some(&json!({ "version": { "distribution": "opensearch" } })),
            "Elasticsearch"
        ),
        "opensearch"
    );
    assert_eq!(
        read_search_engine(
            Some(&json!({ "version": { "number": "8.0" } })),
            "OpenSearch"
        ),
        "elasticsearch"
    );
    assert_eq!(read_search_engine(None, "OpenSearch"), "opensearch");
    assert_eq!(
        plaintext_url_of("https://es.local:9200"),
        Some("http://es.local:9200".to_string())
    );
    assert!(
        format_search_http_error(400, r#"{"error":{"type":"x","reason":"y"}}"#).contains("x: y")
    );
    assert!(format_search_http_error(500, r#"{"error":"boom"}"#).contains("boom"));
    assert_eq!(format_search_http_error(500, ""), "HTTP 500");
    assert_eq!(
        read_access_control(Some(401), ""),
        SearchAccessControl::CredentialsRequired
    );
    assert_eq!(
        read_access_control(Some(200), ""),
        SearchAccessControl::AnonymousAllowed
    );
    assert_eq!(
        read_access_control(Some(404), ""),
        SearchAccessControl::None
    );
    assert_eq!(
        read_access_control(Some(500), "Security must be explicitly enabled"),
        SearchAccessControl::None
    );
    assert_eq!(
        read_access_control(Some(500), "oops"),
        SearchAccessControl::Unknown
    );
    assert_eq!(read_access_control(None, ""), SearchAccessControl::Unknown);
    assert_eq!(
        read_total_hits(Some(&json!({ "hits": { "total": { "value": 42 } } }))),
        Some(42)
    );
    assert_eq!(
        read_total_hits(Some(&json!({ "hits": { "total": 7 } }))),
        Some(7)
    );

    // Mock OpenSearch HTTP server driving full `sample_search_store`!
    let sort_fail_once = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({ "version": { "distribution": "opensearch", "number": "2.11.0" } }).to_string(),
                )
            }),
        )
        .route(
            "/_cat/indices",
            get(|| async {
                (
                    StatusCode::OK,
                    json!([
                        { "index": ".ds-app-logs-2026.01.01-000001", "status": "open", "docs.count": "12", "creation.date": "100" },
                        { "index": "users-2026.01.01", "status": "open", "docs.count": "5", "creation.date": "200" },
                        { "index": "empty-idx", "status": "open", "docs.count": "0", "creation.date": "300" },
                        { "index": "excluded-idx", "status": "open", "docs.count": "10", "creation.date": "400" }
                    ])
                    .to_string(),
                )
            }),
        )
        .route(
            "/_data_stream",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "data_streams": [{
                            "name": "app-logs",
                            "indices": [{ "index_name": ".ds-app-logs-2026.01.01-000001" }],
                            "timestamp_field": { "name": "@timestamp" }
                        }]
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/_plugins/_security/authinfo",
            get(|| async { (StatusCode::OK, json!({ "user": "anon" }).to_string()) }),
        )
        .route(
            "/_search",
            get(|| async { (StatusCode::OK, json!({ "hits": { "total": { "value": 17 }, "hits": [] } }).to_string()) }),
        )
        .route(
            "/{index}/_mapping",
            get(|AxumPath(index): AxumPath<String>| async move {
                (
                    StatusCode::OK,
                    json!({
                        index: {
                            "mappings": {
                                "properties": {
                                    "@timestamp": { "type": "date" },
                                    "email": { "type": "keyword" },
                                    "password": { "type": "keyword" },
                                    "embedding": { "type": "dense_vector" }
                                }
                            }
                        }
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/{index}/_search",
            get({
                let sf = Arc::clone(&sort_fail_once);
                move |Query(q): Query<HashMap<String, String>>| {
                    let sf = Arc::clone(&sf);
                    async move {
                        if q.get("sort").is_some_and(|s| s.contains("@timestamp"))
                            && sf.fetch_add(1, Ordering::Relaxed) == 0
                        {
                            return (
                                StatusCode::BAD_REQUEST,
                                json!({ "error": { "type": "search_phase_execution_exception", "reason": "no mapping for @timestamp" } }).to_string(),
                            );
                        }
                        (
                            StatusCode::OK,
                            json!({
                                "hits": {
                                    "total": { "value": 2 },
                                    "hits": [
                                        { "_source": { "email": "os1@example.com", "password": "ClearPassword99!", "note": "SHDW-1234" } },
                                        { "_source": { "email": "os2@example.com", "password": "ClearPassword88!", "code": "ACCT-998877" } }
                                    ]
                                }
                            })
                            .to_string(),
                        )
                    }
                }
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!(
        "http://reader:espass@127.0.0.1:{}",
        listener.local_addr()?.port()
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let cas = TrustedCas::default();
    let opts = compiled_options(10, 5, 1_000_000, vec!["excluded-*".to_string()], 60);
    let os_res = sample_search_store("OpenSearch", &base, &opts, &cas).await?;
    assert_eq!(os_res.objects_read, 2);
    assert!(os_res.rows_read >= 2);
    assert!(os_res
        .posture
        .as_ref()
        .is_some_and(|p| p.anonymous_read == Some(Some(true))));
    assert!(os_res
        .posture
        .as_ref()
        .is_some_and(|p| p.encryption_in_transit_enforced == Some(Some(false))));
    assert_eq!(os_res.next_state, None);
    let in_each: Vec<u64> = os_res.sensitive_records.values().copied().collect();
    assert_eq!(in_each.len(), 3, "the empty one too: {in_each:?}");
    assert_eq!(os_res.estimated_records, Some(in_each.iter().sum()));
    assert!(in_each.contains(&0));

    // A scan with bytes for one index leaves the other to the next, which goes on there.
    let mut one_index = compiled_options(10, 5, 100, vec!["excluded-*".to_string()], 60);
    let mut read = Vec::new();
    for _ in 0..2 {
        let scan = sample_search_store("OpenSearch", &base, &one_index, &cas).await?;
        assert!(!scan.is_complete);
        assert_eq!(
            scan.warnings,
            ["The scan read its 100 bytes after 1 of 3 indices."]
        );
        one_index.places = ScanPlaces::read(scan.next_state.as_ref());
        assert_eq!(one_index.places.part, Some(ScanPart { passed: 1, all: 3 }));
        read.extend(scan.read_log);
    }
    read.sort_unstable();
    let mut both = os_res.read_log.clone();
    both.sort_unstable();
    assert_eq!(read, both);

    // Also test CredentialsRequired posture + 401/500 root errors + redirect + scan_store work parsing!
    let auth_mode = Arc::new(AtomicUsize::new(0));
    let es_err_app = Router::new()
        .route(
            "/",
            get({
                let m = Arc::clone(&auth_mode);
                move || {
                    let m = Arc::clone(&m);
                    async move {
                        match m.fetch_add(1, Ordering::Relaxed) {
                            0 => (
                                StatusCode::UNAUTHORIZED,
                                HeaderMap::new(),
                                r#"{"error":"unauthorized"}"#.to_string(),
                            ),
                            1 => (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                HeaderMap::new(),
                                r#"{"error":"down"}"#.to_string(),
                            ),
                            2 => (StatusCode::FOUND, HeaderMap::new(), String::new()),
                            _ => (
                                StatusCode::OK,
                                HeaderMap::new(),
                                json!({ "version": { "number": "8.12.0" } }).to_string(),
                            ),
                        }
                    }
                }
            }),
        )
        .route(
            "/_cat/indices",
            get(|| async { (StatusCode::FORBIDDEN, "no cat") }),
        )
        .route(
            "/_security/_authenticate",
            get(|| async { (StatusCode::UNAUTHORIZED, "auth required") }),
        );

    let el = TcpListener::bind("127.0.0.1:0").await?;
    let ebase = format!("http://127.0.0.1:{}", el.local_addr()?.port());
    tokio::spawn(async move {
        let _ = axum::serve(el, es_err_app).await;
    });
    assert!(sample_search_store("Elasticsearch", &ebase, &opts, &cas)
        .await
        .is_err());
    assert!(sample_search_store("Elasticsearch", &ebase, &opts, &cas)
        .await
        .is_err());
    assert!(sample_search_store("Elasticsearch", &ebase, &opts, &cas)
        .await
        .is_err());
    let no_cat = sample_search_store("Elasticsearch", &ebase, &opts, &cas).await?;
    assert!(!no_cat.is_complete);
    assert!(no_cat
        .posture
        .as_ref()
        .is_some_and(|p| p.anonymous_read == Some(Some(false))));

    // Check posture when `_security/_authenticate` returns 404 (`SearchAccessControl::None`)
    let no_sec_app = Router::new()
        .route(
            "/_security/_authenticate",
            get(|| async { (StatusCode::NOT_FOUND, "none") }),
        )
        .route(
            "/_search",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({ "hits": { "total": 5 } }).to_string(),
                )
            }),
        );
    let nl = TcpListener::bind("127.0.0.1:0").await?;
    let nbase = format!("http://127.0.0.1:{}", nl.local_addr()?.port());
    tokio::spawn(async move {
        let _ = axum::serve(nl, no_sec_app).await;
    });
    let nconn = read_search_connection(&nbase)?;
    let nhttp = Client::new();
    let nposture = check_search_endpoint_from_probe(&nhttp, &nconn, "elasticsearch", Some(5)).await;
    assert_eq!(nposture.anonymous_read, Some(Some(true)));
    assert_eq!(nposture.anonymous_write, Some(Some(true)));

    // `scan_store` & `read_probe_store_work` edge cases (customDataTypes, shadowDataTypes, invalid var, missing var, findNamesAndAddresses)
    let work_json = json!({
        "dataStoreId": "ds-scan-1",
        "kind": "Elasticsearch",
        "engine": "search",
        "probeConnectionVariable": "SEARCH_URL",
        "limits": { "maxRowsPerTable": 5, "maxTables": 5, "maxBytesTotal": 50000, "timeLimitInSeconds": 30 },
        "customDataTypes": [{ "dataTypeId": "custom:id", "pattern": "ID-\\d+", "nameHints": ["custom_id"] }],
        "shadowDataTypes": [{ "key": "shadow:k1", "definition": { "pattern": "SH-\\d+" } }],
        "findNamesAndAddresses": true,
        "resumeAt": "users-*",
        "modelResumeAt": "app-logs",
        "plaintextPasswordFields": ["users-* › password"]
    });
    let parsed_w = read_probe_store_work(&work_json).ok_or("expected parsed scan work")?;
    assert_eq!(
        parsed_w.places,
        ScanPlaces {
            scan: Some("users-*".to_string()),
            model: Some("app-logs".to_string()),
            part: None,
        }
    );
    assert_eq!(parsed_w.password_fields, ["users-* › password"]);
    assert_eq!(parsed_w.custom_data_types.len(), 1);
    assert_eq!(parsed_w.shadow_data_types.len(), 1);
    assert!(read_probe_store_work(&json!({
        "dataStoreId": "ds-bad",
        "kind": "PostgreSQL",
        "engine": "search",
        "probeConnectionVariable": "X"
    }))
    .is_none());

    let bad_var = scan_store(
        &json!({ "dataStoreId": "d1", "kind": "PostgreSQL", "probeConnectionVariable": "ONEUPTIME_SECRET" }),
        &|_| Some("postgres://u:p@h/db".to_string()),
        &cas,
    )
    .await
    .ok_or("expected bad var")?;
    assert!(bad_var.error.is_some());

    let miss_var = scan_store(
        &json!({ "storeId": "d2", "kind": "MySQL", "connectionEnvVar": "SCAN_MY_URL" }),
        &|_| None,
        &cas,
    )
    .await
    .ok_or("expected miss var")?;
    assert!(miss_var.error.is_some());

    let no_eng = scan_store(
        &json!({ "id": "d3", "probeConnectionVariable": "SCAN_OPAQUE" }),
        &|_| Some("opaque-str".to_string()),
        &cas,
    )
    .await
    .ok_or("expected no eng")?;
    assert!(no_eng.error.is_some());

    assert_eq!(probe_engine_of_kind(Some("MariaDB")), Some("mysql"));
    assert_eq!(
        infer_engine_from_connection_string(r#"{"url":"https://es:9200"}"#),
        Some(SEARCH_PROBE_ENGINE)
    );
    assert_eq!(
        infer_engine_from_connection_string("host=h dbname=d"),
        Some("postgresql")
    );
    assert_eq!(
        infer_engine_from_connection_string("Server=h;UID=u"),
        Some("sqlserver")
    );

    Ok(())
}

#[tokio::test]
async fn data_security_d2_covers_engine_inference_secret_extractors_and_search_edge_cases(
) -> TestResult {
    // 1. probe_engine_of_kind & infer_engine_from_connection_string all arms
    for (k, exp) in [
        (Some("PostgreSQL"), Some("postgresql")),
        (Some("MySQL"), Some("mysql")),
        (Some("SQL Server"), Some("sqlserver")),
        (Some("Elasticsearch"), Some(SEARCH_PROBE_ENGINE)),
        (Some("OpenSearch"), Some(SEARCH_PROBE_ENGINE)),
        (Some("postgres"), Some("postgresql")),
        (Some("mssql"), Some("sqlserver")),
        (Some("search"), Some(SEARCH_PROBE_ENGINE)),
        (Some("unknown"), None),
        (None, None),
    ] {
        assert_eq!(probe_engine_of_kind(k), exp);
    }
    for (cs, exp) in [
        ("postgres://u:p@h/d", Some("postgresql")),
        ("mysql://u:p@h/d", Some("mysql")),
        ("jdbc:sqlserver://h:1433", Some("sqlserver")),
        ("https://es:9200", Some(SEARCH_PROBE_ENGINE)),
        ("not-a-conn", None),
    ] {
        assert_eq!(infer_engine_from_connection_string(cs), exp);
    }

    // 2. connection_secrets & search_connection_secrets (URL, url_user_info fallback, semicolon, nested JSON, auth headers, api_key)
    let cs_fallback =
        "custom+v1://alice:s3cr%21et@bad host/db;Password='semi-pass';Secret=\"sec-val\"";
    let secs = connection_secrets(cs_fallback);
    assert!(secs.iter().any(|s| s == "s3cr!et"));
    assert!(secs.iter().any(|s| s == "semi-pass"));
    assert!(secs.iter().any(|s| s == "sec-val"));

    let json_cs = json!({
        "url": "https://es:9200",
        "password": "p\"quoted",
        "nested": {"apiToken": "tok-1234", "deep": [{"secretKey": "k-deep", "lvl3": {"lvl4": {"token": "too-deep"}}}]}
    })
    .to_string();
    let jsecs = connection_secrets(&json_cs);
    assert!(jsecs.iter().any(|s| s == "tok-1234"));
    assert!(jsecs.iter().any(|s| s == "k-deep"));

    let search_secs = search_connection_secrets("https://es:9200/?api_key=my+key%20val");
    assert!(search_secs.iter().any(|s| s.contains("my")));
    let basic_secs = search_connection_secrets(
        &json!({"url": "https://es:9200", "username": "user", "password": "pass"}).to_string(),
    );
    assert!(basic_secs.iter().any(|s| s == "dXNlcjpwYXNz"));
    let apikey_secs = search_connection_secrets(
        &json!({"url": "https://es:9200", "apiKey": "ak-secret-value"}).to_string(),
    );
    assert!(apikey_secs.iter().any(|s| s == "ak-secret-value"));

    // 3. sample_search_store edge cases: expired deadline, bad CA PEM, max_tables cap, consecutive mapping failures, max_bytes_total cap
    let cas = TrustedCas::default();
    let expired_opts = compiled_options(10, 10, 1_000_000, Vec::new(), -5);
    let expired_res =
        sample_search_store("Elasticsearch", "http://127.0.0.1:9", &expired_opts, &cas).await?;
    assert!(!expired_res.is_complete);
    assert!(expired_res
        .warnings
        .iter()
        .any(|w| w.contains("time limit")));

    let bad_ca_opts = compiled_options(10, 10, 1_000_000, Vec::new(), 60);
    let bad_ca = sample_search_store(
        "Elasticsearch",
        &json!({"url": "https://127.0.0.1:9", "caCertificate": "NOT-A-PEM"}).to_string(),
        &bad_ca_opts,
        &cas,
    )
    .await;
    assert!(bad_ca.is_err());

    // Live mock search server returning 8 indices whose /_mapping returns 500 (hits max_tables + MAX_CONSECUTIVE_FAILURES!)
    let app = Router::new()
        .route(
            "/",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({"version": {"distribution": "opensearch", "number": "2.11.0"}})
                        .to_string(),
                )
            }),
        )
        .route(
            "/_cat/indices",
            get(|| async {
                let mut rows = Vec::new();
                for i in 0..8 {
                    rows.push(json!({
                        "index": format!("idx-{i}"),
                        "docs.count": "10",
                        "status": "open"
                    }));
                }
                (StatusCode::OK, Value::Array(rows).to_string())
            }),
        )
        .route(
            "/_data_stream",
            get(|| async { (StatusCode::OK, json!({"data_streams": []}).to_string()) }),
        )
        .route(
            "/{idx}/_mapping",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": "mapping broken"}).to_string(),
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // max_tables = 6 (of 8 indices -> capped warning) + 5 consecutive mapping failures -> stopped early!
    let fail_opts = compiled_options(6, 10, 1_000_000, Vec::new(), 60);
    let fail_res = sample_search_store(
        "OpenSearch",
        &format!("http://127.0.0.1:{port}"),
        &fail_opts,
        &cas,
    )
    .await?;
    assert!(!fail_res.is_complete);
    assert!(fail_res.warnings.iter().any(|w| w.contains("not sampled")));
    assert!(fail_res.warnings.iter().any(|w| w.contains("in a row")));

    // Also test max_bytes_total = 0 -> immediate byte cap warning!
    let byte_opts = compiled_options(6, 10, 0, Vec::new(), 60);
    let byte_res = sample_search_store(
        "OpenSearch",
        &format!("http://127.0.0.1:{port}"),
        &byte_opts,
        &cas,
    )
    .await?;
    assert!(!byte_res.is_complete);
    assert!(byte_res.warnings.iter().any(|w| w.contains("bytes")));

    // 4. SQL sampler byte cap (max_bytes_total = 0) & expired deadline on PostgreSQL mock
    let pg_srv = fakes::postgres(script(vec![
        (
            "current_setting",
            Answer::Rows(
                vec![
                    FakeColumn::pg("ssl", 25),
                    FakeColumn::pg("ssl_min_protocol_version", 25),
                ],
                vec![vec![bytes_cell("on"), bytes_cell("TLSv1.3")]],
            ),
        ),
        (
            "information_schema.tables",
            Answer::Rows(
                vec![
                    FakeColumn::pg("table_schema", 25),
                    FakeColumn::pg("table_name", 25),
                    FakeColumn::pg("reltuples", 25),
                ],
                vec![vec![
                    bytes_cell("public"),
                    bytes_cell("users"),
                    bytes_cell("10"),
                ]],
            ),
        ),
    ]))
    .await?;
    let pg_url = format!(
        "postgres://reader:secret@127.0.0.1:{}/appdb",
        pg_srv.addr.port()
    );
    let pg_zero_bytes = sample_database(
        "postgresql",
        &pg_url,
        &compiled_options(5, 5, 0, Vec::new(), 60),
    )
    .await?;
    assert!(!pg_zero_bytes.is_complete);
    assert!(pg_zero_bytes.warnings.iter().any(|w| w.contains("bytes")));
    let pg_expired = sample_database(
        "postgresql",
        &pg_url,
        &compiled_options(5, 5, 1_000_000, Vec::new(), -5),
    )
    .await?;
    assert!(!pg_expired.is_complete);
    assert!(pg_expired.warnings.iter().any(|w| w.contains("time limit")));

    // The Dashboard knows each of these sentences, and shows it in the language of its reader.
    let known = ou_testkit::ScanWarnings::read()?;
    for sampled in [
        &expired_res,
        &fail_res,
        &byte_res,
        &pg_zero_bytes,
        &pg_expired,
    ] {
        let said = &sampled.warnings;
        assert!(known.unknown(said).is_empty(), "{said:?}");
    }

    srv.abort();
    Ok(())
}

/// A scan keeps no names of an index's fields but those it asks the cluster to leave out.
#[cfg(target_os = "linux")]
#[test]
fn the_fields_of_an_index_are_counted_and_not_kept() -> std::io::Result<()> {
    let fields: Map<String, Value> = (0..20_000)
        .map(|index| (index.to_string(), json!({ "type": "binary" })))
        .collect();
    let long = "n".repeat(100_000);
    let mapping = json!({ "orders": { "mappings": { "properties": {
        "@timestamp": { "type": "date" },
        "id": { "type": "keyword" },
        long: { "properties": fields },
    } } } });
    let before = ou_testkit::most_memory_kb()?;
    let mapped = MappedFields::read(&mapping, MAPPING_RULES);
    let expected = MappedFields {
        readable: 2,
        has_timestamp: true,
        left_out: Vec::new(),
    };
    assert_eq!(mapped, expected);
    let took = ou_testkit::most_memory_kb()? - before;
    assert!(took < 10_000, "{took} kB");
    Ok(())
}

/// Every CA a connection gives is trusted, and no other.
#[tokio::test]
async fn a_cluster_is_held_to_the_cas_of_its_connection() -> Result<(), TestError> {
    let ca = |name| Certificate::self_signed(Wanted::authority(name));
    let (first, second) = (ca("First CA")?, ca("Second CA")?);
    let certificate = second.sign(Wanted {
        names: &["localhost"],
        ..Wanted::default()
    })?;
    let answer = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
    let context = Speaks::Tls13.server(&certificate, None)?;
    let server = Server::answering(context, answer).await?;
    let both = format!("{}{}", first.pem()?, second.pem()?);
    for (cas, is_reached) in [(both, true), (first.pem()?, false)] {
        let connection = json!({
            "url": format!("https://localhost:{}", server.port()),
            "caCertificate": cas,
        });
        let options = compiled_options(10, 10, 1_000_000, Vec::new(), 60);
        let trusted = TrustedCas::default();
        let read =
            sample_search_store("OpenSearch", &connection.to_string(), &options, &trusted).await;
        let said = read.err().unwrap_or_default();
        assert_eq!(said.contains("refused the user"), is_reached, "{said}");
    }
    Ok(())
}

/// The login may write.
#[tokio::test]
async fn a_real_mysql_is_sampled_one_statement_at_a_time() -> TestResult {
    for database in ou_testkit::TestMySqlDatabase::on_each_server().await? {
        database
            .execute("CREATE TABLE people (`e;mail` VARCHAR(40))")
            .await?;
        database
            .execute("INSERT INTO people VALUES ('ada@example.com'), ('bob@example.com')")
            .await?;
        let sampled = sample_database(
            "mysql",
            database.url(),
            &compiled_options(10, 10, 100_000, Vec::new(), 60),
        )
        .await?;
        assert_eq!((sampled.objects_read, sampled.rows_read), (1, 2));

        let mut connection = connect_mysql(&database.url().parse()?).await?;
        let mut read = async |sql: &str| {
            let rows = mysql_ro_query(&mut connection, Duration::from_secs(10), sql, &[]).await?;
            Ok::<_, String>(rows.len())
        };
        assert_eq!(read("SELECT `e;mail` FROM people").await?, 2);
        assert!(read("SELECT 1; SELECT 2").await.is_err());
        assert!(read("SELECT 1; DELETE FROM people").await.is_err());
        assert_eq!(database.number("SELECT COUNT(*) FROM people").await?, 2);
    }
    Ok(())
}
