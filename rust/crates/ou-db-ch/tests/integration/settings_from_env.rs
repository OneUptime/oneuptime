//! The ClickHouse settings the Node.js release read, read again (#14400):
//! how inserts are compressed, how many requests are open at once, how long
//! an idle connection is kept, the ceilings of reads and the limits of each
//! read tier.

use ou_config::EnvSource;
use ou_db_ch::{
    configure_query_guardrail_tiers, gzip_decompress_bounded, ClickHouseClient, ClickHouseConfig,
    InsertCompression, QueryGuardrailTier, QuerySettings, Statement,
    DEFAULT_BACKGROUND_MAX_RESULT_ROWS, DEFAULT_IDLE_CONNECTION_TTL,
    DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ, DEFAULT_MAX_OPEN_CONNECTIONS,
};
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// One request as a server sees it.
#[derive(Debug, Default, Clone)]
struct SeenRequest {
    request_line: String,
    content_encoding: Option<String>,
    body: Vec<u8>,
}

async fn read_request(
    sock: &mut tokio::net::TcpStream,
) -> Result<Option<SeenRequest>, std::io::Error> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = sock.read(&mut buf).await?;
        if n == 0 {
            return Ok(None);
        }
        raw.extend_from_slice(&buf[..n]);
        let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let mut lines = head.lines();
        let mut seen = SeenRequest {
            request_line: lines.next().unwrap_or_default().to_string(),
            ..SeenRequest::default()
        };
        let mut length = 0usize;
        for line in lines {
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap_or(0);
                } else if name.eq_ignore_ascii_case("content-encoding") {
                    seen.content_encoding = Some(value.trim().to_string());
                }
            }
        }
        let start = end + 4;
        while raw.len() < start + length {
            let m = sock.read(&mut buf).await?;
            if m == 0 {
                break;
            }
            raw.extend_from_slice(&buf[..m]);
        }
        seen.body = raw[start..(start + length).min(raw.len())].to_vec();
        return Ok(Some(seen));
    }
}

/// A ClickHouse that answers each request with 200 after `delay`, keeps
/// what it was sent, and counts the requests open at once.
struct FakeClickHouse {
    url: String,
    seen: Arc<parking_lot::Mutex<Vec<SeenRequest>>>,
    most_open: Arc<AtomicUsize>,
}

async fn fake_clickhouse(delay: Duration) -> Result<FakeClickHouse, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let open = Arc::new(AtomicUsize::new(0));
    let most_open = Arc::new(AtomicUsize::new(0));
    let (server_seen, server_open, server_most) =
        (Arc::clone(&seen), Arc::clone(&open), Arc::clone(&most_open));
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let (seen, open, most) = (
                Arc::clone(&server_seen),
                Arc::clone(&server_open),
                Arc::clone(&server_most),
            );
            tokio::spawn(async move {
                let Ok(Some(request)) = read_request(&mut sock).await else {
                    return;
                };
                let now_open = open.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now_open, Ordering::SeqCst);
                seen.lock().push(request);
                tokio::time::sleep(delay).await;
                open.fetch_sub(1, Ordering::SeqCst);
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            });
        }
    });
    Ok(FakeClickHouse {
        url,
        seen,
        most_open,
    })
}

#[test]
fn the_settings_are_read_as_the_node_release_read_them() {
    let mut config = ClickHouseConfig::new("http://127.0.0.1:8123");
    assert!(config.apply_env(&EnvSource::new()).is_empty());
    assert_eq!(config.insert_compression, InsertCompression::Gzip);
    assert_eq!(config.max_open_connections, DEFAULT_MAX_OPEN_CONNECTIONS);
    assert_eq!(
        config.ingest_max_open_connections,
        DEFAULT_MAX_OPEN_CONNECTIONS
    );
    assert_eq!(config.idle_connection_ttl, DEFAULT_IDLE_CONNECTION_TTL);
    assert!(config.read_ceilings.is_empty());

    // The ingest pool takes the other's number when unset.
    let warnings = config.apply_env(&EnvSource::from_pairs([
        ("CLICKHOUSE_MAX_OPEN_CONNECTIONS", "12"),
        ("CLICKHOUSE_KEEP_ALIVE_IDLE_SOCKET_TTL_MS", "4000"),
        ("CLICKHOUSE_READ_MAX_ROWS_TO_READ", "5000000"),
        ("CLICKHOUSE_READ_MAX_RESULT_ROWS", " "),
        ("CLICKHOUSE_INSERT_COMPRESSION", " ZSTD "),
    ]));
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(config.max_open_connections, 12);
    assert_eq!(config.ingest_max_open_connections, 12);
    assert_eq!(config.idle_connection_ttl, Duration::from_millis(4000));
    assert_eq!(config.read_ceilings, vec![("max_rows_to_read", 5_000_000)]);
    assert_eq!(config.insert_compression, InsertCompression::Zstd);

    // A value that is no whole number above 0 is the default, with a warning.
    let warnings = config.apply_env(&EnvSource::from_pairs([
        ("CLICKHOUSE_MAX_OPEN_CONNECTIONS", "0"),
        ("CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS", "7"),
        ("CLICKHOUSE_KEEP_ALIVE_IDLE_SOCKET_TTL_MS", "soon"),
        ("CLICKHOUSE_READ_MAX_BYTES_TO_READ", "-1"),
        ("CLICKHOUSE_INSERT_COMPRESSION", "brotli"),
    ]));
    let keys: Vec<&str> = warnings.iter().map(|w| w.key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "CLICKHOUSE_INSERT_COMPRESSION",
            "CLICKHOUSE_MAX_OPEN_CONNECTIONS",
            "CLICKHOUSE_KEEP_ALIVE_IDLE_SOCKET_TTL_MS",
            "CLICKHOUSE_READ_MAX_BYTES_TO_READ",
        ]
    );
    assert_eq!(config.max_open_connections, DEFAULT_MAX_OPEN_CONNECTIONS);
    assert_eq!(config.ingest_max_open_connections, 7);
    assert_eq!(config.idle_connection_ttl, DEFAULT_IDLE_CONNECTION_TTL);
    assert!(config.read_ceilings.is_empty());
    assert_eq!(config.insert_compression, InsertCompression::Gzip);

    // CLICKHOUSE_COMPRESSION_REQUEST=false, 0 or no sends inserts as they are,
    // whatever the other says; anything else leaves it to the other.
    for (request, insert, compression) in [
        ("false", "zstd", InsertCompression::None),
        (" No ", "", InsertCompression::None),
        ("0", "gzip", InsertCompression::None),
        ("true", "none", InsertCompression::None),
        ("true", "", InsertCompression::Gzip),
        ("", "gzip", InsertCompression::Gzip),
        ("yes", "zstd", InsertCompression::Zstd),
    ] {
        let mut warnings = Vec::new();
        let read = InsertCompression::from_env(
            &EnvSource::from_pairs([
                ("CLICKHOUSE_COMPRESSION_REQUEST", request),
                ("CLICKHOUSE_INSERT_COMPRESSION", insert),
            ]),
            &mut warnings,
        );
        assert_eq!(read, compression, "{request} {insert}");
        assert!(warnings.is_empty());
    }
    assert_eq!(InsertCompression::Gzip.content_encoding(), Some("gzip"));
    assert_eq!(InsertCompression::Zstd.content_encoding(), Some("zstd"));
    assert_eq!(InsertCompression::None.content_encoding(), None);
}

#[tokio::test]
async fn inserts_go_compressed_as_the_settings_say() -> TestResult {
    let clickhouse = fake_clickhouse(Duration::ZERO).await?;
    let rows = br#"{"body":"one"}
{"body":"two"}
"#;
    for (insert, encoding) in [("", Some("gzip")), ("zstd", Some("zstd")), ("none", None)] {
        let mut config = ClickHouseConfig::new(&clickhouse.url);
        config.apply_env(&EnvSource::from_pairs([(
            "CLICKHOUSE_INSERT_COMPRESSION",
            insert,
        )]));
        ClickHouseClient::new(config)?
            .insert_json_each_row_bytes("LogItemV3", rows)
            .await?;
        let seen = clickhouse
            .seen
            .lock()
            .pop()
            .ok_or("ClickHouse was sent nothing")?;
        assert!(seen.request_line.contains("INSERT"), "{seen:?}");
        assert_eq!(seen.content_encoding.as_deref(), encoding);
        let body = match encoding {
            Some("gzip") => gzip_decompress_bounded(&seen.body, 1 << 20)?,
            Some(_) => {
                let mut read = Vec::new();
                ruzstd::decoding::StreamingDecoder::new(seen.body.as_slice())?
                    .read_to_end(&mut read)?;
                read
            }
            None => seen.body.clone(),
        };
        assert_eq!(body, rows);
    }
    Ok(())
}

#[tokio::test]
async fn reads_carry_the_ceilings_and_other_requests_do_not() -> TestResult {
    let clickhouse = fake_clickhouse(Duration::ZERO).await?;
    let mut config = ClickHouseConfig::new(&clickhouse.url);
    config.apply_env(&EnvSource::from_pairs([
        ("CLICKHOUSE_READ_MAX_BYTES_TO_READ", "1000"),
        ("CLICKHOUSE_READ_MAX_RESULT_ROWS", "50"),
    ]));
    let client = ClickHouseClient::new(config)?;
    let statement = Statement::from_sql("SELECT 1");

    client
        .query_statement_json_values(&statement, &QuerySettings::for_find())
        .await?;
    client
        .query_readonly_json_rows::<serde_json::Value>("SELECT 1", 5)
        .await?;
    client
        .execute_statement(&statement, &QuerySettings::default())
        .await?;
    client.execute("SELECT 1").await?;

    let seen: Vec<String> = clickhouse
        .seen
        .lock()
        .iter()
        .map(|request| request.request_line.clone())
        .collect();
    assert_eq!(seen.len(), 4);
    for read in &seen[..2] {
        assert!(read.contains("max_bytes_to_read=1000"), "{read}");
        assert!(read.contains("max_result_rows=50"), "{read}");
        assert!(!read.contains("max_rows_to_read"), "{read}");
    }
    for other in &seen[2..] {
        assert!(!other.contains("max_bytes_to_read"), "{other}");
        assert!(!other.contains("max_result_rows"), "{other}");
    }
    Ok(())
}

#[tokio::test]
async fn requests_wait_their_turn_past_the_open_connections() -> TestResult {
    let clickhouse = fake_clickhouse(Duration::from_millis(150)).await?;
    let mut config = ClickHouseConfig::new(&clickhouse.url);
    config.apply_env(&EnvSource::from_pairs([
        ("CLICKHOUSE_MAX_OPEN_CONNECTIONS", "1"),
        ("CLICKHOUSE_INGEST_MAX_OPEN_CONNECTIONS", "1"),
    ]));
    let client = ClickHouseClient::new(config)?;
    let (first, second, third) = tokio::join!(
        client.execute("SELECT 1"),
        client.execute("SELECT 2"),
        client.execute("SELECT 3"),
    );
    first?;
    second?;
    third?;
    assert_eq!(clickhouse.most_open.load(Ordering::SeqCst), 1);

    // Inserts have turns of their own: one read and one insert may be open
    // together, not two inserts.
    clickhouse.most_open.store(0, Ordering::SeqCst);
    let (read, first, second) = tokio::join!(
        client.execute("SELECT 1"),
        client.insert_json_each_row_bytes("LogItemV3", b"{}\n"),
        client.insert_json_each_row_bytes("LogItemV3", b"{}\n"),
    );
    read?;
    first?;
    second?;
    assert_eq!(clickhouse.most_open.load(Ordering::SeqCst), 2);
    Ok(())
}

#[test]
fn each_read_tier_takes_the_limits_its_settings_set() {
    // Before the process reads them, the defaults.
    assert_eq!(
        QueryGuardrailTier::Interactive.limits(),
        QueryGuardrailTier::Interactive.default_limits()
    );
    let warnings = configure_query_guardrail_tiers(&EnvSource::from_pairs([
        ("CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ", "123"),
        ("CLICKHOUSE_EXPORT_MAX_RESULT_ROWS", "7"),
        ("CLICKHOUSE_BACKGROUND_MAX_RESULT_ROWS", "lots"),
    ]));
    let keys: Vec<&str> = warnings.iter().map(|w| w.key.as_str()).collect();
    assert_eq!(keys, ["CLICKHOUSE_BACKGROUND_MAX_RESULT_ROWS"]);

    let interactive = QueryGuardrailTier::Interactive.limits();
    assert_eq!(interactive.max_rows_to_read, 123);
    assert_eq!(
        interactive.max_bytes_to_read,
        DEFAULT_INTERACTIVE_MAX_BYTES_TO_READ
    );
    assert_eq!(QueryGuardrailTier::Export.limits().max_result_rows, 7);
    assert_eq!(
        QueryGuardrailTier::Background.limits().max_result_rows,
        DEFAULT_BACKGROUND_MAX_RESULT_ROWS
    );
    assert!(QuerySettings::interactive()
        .with_tier(QueryGuardrailTier::Interactive)
        .to_sql_clause()
        .contains("max_rows_to_read = 123"));
    assert!(QuerySettings::export()
        .to_sql_clause()
        .contains("max_result_rows = 7"));

    // The process reads them once.
    configure_query_guardrail_tiers(&EnvSource::from_pairs([(
        "CLICKHOUSE_INTERACTIVE_MAX_ROWS_TO_READ",
        "9",
    )]));
    assert_eq!(
        QueryGuardrailTier::Interactive.limits().max_rows_to_read,
        123
    );
    assert_eq!(
        QueryGuardrailTier::ALL.map(QueryGuardrailTier::setting_prefix),
        [
            "CLICKHOUSE_INTERACTIVE",
            "CLICKHOUSE_SUGGESTION",
            "CLICKHOUSE_EXPORT",
            "CLICKHOUSE_BACKGROUND",
        ]
    );
}
