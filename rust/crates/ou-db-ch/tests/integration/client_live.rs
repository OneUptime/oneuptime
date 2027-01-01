//! The ClickHouse client against a real server (`OU_TEST_CLICKHOUSE_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): every parameter
//! type a statement binds, a statement that brings its own `SETTINGS`, and
//! the ways a query fails or runs out of time.

use chrono::{Duration as ChronoDuration, NaiveDate, Utc};
use ou_db_ch::wal::{LocalDiskWal, WalConfig, WalRecord};
use ou_db_ch::{
    ChParamType, ClickHouseClient, ClickHouseConfig, ClickHouseError, ParamOptions, QuerySettings,
    SettingValue, Statement,
};
use ou_testkit::ClickHouseServer;
use serde_json::json;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A client of the server's `system` database, waiting at most `timeout` for
/// an answer: these reads need no tables of their own.
fn server_client(
    timeout: Duration,
) -> Result<Option<ClickHouseClient>, Box<dyn std::error::Error>> {
    let Some(server) = ClickHouseServer::from_env()? else {
        return Ok(None);
    };
    let mut config = ClickHouseConfig::new(server.base_url);
    config.database = "system".to_string();
    config.username = server.username;
    config.password = server.password;
    config.request_timeout = timeout;
    Ok(Some(ClickHouseClient::new(config)?))
}

#[tokio::test]
async fn every_parameter_type_binds_as_clickhouse_reads_it() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    let bound = [
        ("s", ChParamType::String, "it's"),
        ("b", ChParamType::Bool, "true"),
        ("i32", ChParamType::Int32, "-7"),
        ("i64", ChParamType::Int64, "9000000000"),
        (
            "i128",
            ChParamType::Int128,
            "170141183460469231731687303715884105727",
        ),
        ("u8", ChParamType::UInt8, "255"),
        ("u64", ChParamType::UInt64, "18446744073709551615"),
        ("d", ChParamType::Double, "0.5"),
        ("dt", ChParamType::DateTime, "2026-05-14 09:08:07"),
        (
            "dt64",
            ChParamType::DateTime64,
            "2026-05-14 09:08:07.123456789",
        ),
        ("j", ChParamType::Json, r#"{"a":"x"}"#),
        ("as", ChParamType::ArrayString, "['a','it\\'s']"),
        ("ai32", ChParamType::ArrayInt32, "[1,-2]"),
        ("ai64", ChParamType::ArrayInt64, "[9000000000]"),
        ("af64", ChParamType::ArrayFloat64, "[0.5,1.5]"),
    ];
    let mut statement = Statement::from_sql("SELECT ");
    for (index, (alias, ty, value)) in bound.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        // As text, so a 128-bit value reads back whole.
        statement.push_sql("toString(");
        statement.push_param(*ty, *value);
        statement.push_sql(&format!(") AS {alias}, toTypeName("));
        statement.push_param(*ty, *value);
        statement.push_sql(&format!(") AS {alias}_type"));
    }
    let rows = client
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    assert_eq!(
        rows,
        vec![json!({
            "s": "it's", "s_type": "String",
            "b": "true", "b_type": "Bool",
            "i32": "-7", "i32_type": "Int32",
            "i64": "9000000000", "i64_type": "Int64",
            "i128": "170141183460469231731687303715884105727", "i128_type": "Int128",
            "u8": "255", "u8_type": "UInt8",
            "u64": "18446744073709551615", "u64_type": "UInt64",
            "d": "0.5", "d_type": "Float64",
            "dt": "2026-05-14 09:08:07", "dt_type": "DateTime",
            "dt64": "2026-05-14 09:08:07.123456789", "dt64_type": "DateTime64(9)",
            "j": "{\"a\":\"x\"}", "j_type": "JSON",
            "as": "['a','it\\'s']", "as_type": "Array(String)",
            "ai32": "[1,-2]", "ai32_type": "Array(Int32)",
            "ai64": "[9000000000]", "ai64_type": "Array(Int64)",
            "af64": "[0.5,1.5]", "af64_type": "Array(Float64)",
        })]
    );
    Ok(())
}

#[tokio::test]
async fn a_statement_keeps_its_own_settings_and_failures_say_what_failed() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);

    // A statement with its own SETTINGS is sent as it is: a second clause
    // would not parse, and its own setting is the one the query runs with.
    let own =
        Statement::from_sql("SELECT getSetting('max_threads') AS threads SETTINGS max_threads = 3");
    let rows = client
        .query_statement_json_values(&own, &QuerySettings::interactive())
        .await?;
    assert_eq!(rows, vec![json!({"threads": 3})]);

    // Bounded scan memory is a clause ClickHouse accepts.
    let bounded = client
        .query_statement_json_values(
            &Statement::from_sql("SELECT getSetting('max_block_size') AS block"),
            &QuerySettings::interactive().with_bound_scan_memory(true),
        )
        .await?;
    assert_eq!(bounded, vec![json!({"block": 8192})]);

    // A query ClickHouse stops at max_execution_time is a timeout.
    let slow = "SELECT count() FROM system.numbers SETTINGS max_execution_time = 1, timeout_overflow_mode = 'throw'";
    match client.execute(slow).await {
        Err(ClickHouseError::Timeout(message)) => {
            assert!(message.contains("TIMEOUT_EXCEEDED"), "{message}");
        }
        other => return Err(format!("expected a timeout, got {other:?}").into()),
    }
    // Any other refusal is an HTTP error carrying ClickHouse's answer.
    match client.execute("SELEC 1").await {
        Err(ClickHouseError::Http(message)) => {
            assert!(message.contains("SYNTAX_ERROR"), "{message}");
        }
        other => return Err(format!("expected a syntax error, got {other:?}").into()),
    }
    assert_eq!(client.execute("SELECT 1").await?.trim(), "1");
    Ok(())
}

#[tokio::test]
async fn a_request_that_outlives_the_client_timeout_is_a_timeout() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_millis(200))?);
    match client.execute("SELECT sleep(2)").await {
        Err(ClickHouseError::Timeout(message)) => {
            assert!(message.contains("error sending request"), "{message}");
        }
        other => return Err(format!("expected a timeout, got {other:?}").into()),
    }
    Ok(())
}

/// A text parameter reaches ClickHouse as written, whatever it holds: as
/// `@clickhouse/client` sends one for Node, its backslashes, tabs, line
/// breaks and quotes are escaped for ClickHouse to read back.
#[tokio::test]
async fn text_parameters_reach_clickhouse_as_written() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    let text = "C:\\temp\\new\tcolumn\nline\r'quoted' \\";
    let json_text = r#"{"path":"C:\\temp"}"#;
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_param(ChParamType::String, text);
    statement.push_sql(" AS s, toString(");
    statement.push_param(ChParamType::Json, json_text);
    statement.push_sql(") AS j, ");
    statement.push_text_array_param(&[text.to_string()], ParamOptions::plain());
    statement.push_sql(" AS a, ");
    statement.push_identifier("s");
    statement.push_sql(" AS i");
    let rows = client
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    assert_eq!(
        rows,
        vec![json!({"s": text, "j": json_text, "a": [text], "i": text})]
    );
    Ok(())
}

/// ClickHouse refuses a parameter of more than 128 KiB, and a project can have thousands of
/// metrics or services to name in one: such a list reaches it whole all the same.
#[tokio::test]
async fn a_list_longer_than_one_parameter_may_be_reaches_clickhouse_whole() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    let names: Vec<String> = (0..10_000)
        .map(|number| format!("http.server.request.duration.of.route.{number}"))
        .collect();
    let mut statement = Statement::from_sql(
        "SELECT number FROM numbers(10002) \
         WHERE concat('http.server.request.duration.of.route.', toString(number)) NOT IN ",
    );
    statement.push_text_array_param(&names, ParamOptions::plain());
    let rows = client
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    assert_eq!(
        rows,
        [json!({ "number": 10000 }), json!({ "number": 10001 })]
    );
    Ok(())
}

#[tokio::test]
async fn a_refusal_that_quotes_a_time_limit_is_no_timeout() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    // ClickHouse quotes the query in its errors, SETTINGS and all: a query
    // refused for another reason under a max_execution_time is an HTTP
    // error, as Node's isTimeLimitError reads its code and type.
    for sql in [
        "SELEC 1 SETTINGS max_execution_time = 5",
        "SELECT nope FROM system.one SETTINGS max_execution_time = 5, timeout_overflow_mode = 'throw'",
    ] {
        match client.execute(sql).await {
            Err(ClickHouseError::Http(message)) => {
                assert!(message.contains("max_execution_time = 5"), "{message}");
            }
            other => return Err(format!("expected an HTTP error for {sql}, got {other:?}").into()),
        }
    }
    // As is a statement run under the settings of an interactive read.
    match client
        .query_statement_json_values(
            &Statement::from_sql("SELECT nope FROM system.one"),
            &QuerySettings::interactive(),
        )
        .await
    {
        Err(ClickHouseError::Http(message)) => {
            assert!(message.contains("max_execution_time"), "{message}");
            assert!(message.contains("UNKNOWN_IDENTIFIER"), "{message}");
        }
        other => return Err(format!("expected an HTTP error, got {other:?}").into()),
    }
    Ok(())
}

/// A query run under settings of its own answers ClickHouse's body as it was
/// sent, in the format the query names: `FORMAT JSON`'s `meta` and `data`,
/// read under the settings given; a refused one is an HTTP error.
#[tokio::test]
async fn a_query_with_settings_answers_its_own_format() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    let body = client
        .query_with_settings(
            "SELECT getSetting('max_result_rows') AS rows, number FROM numbers(5) FORMAT JSON",
            &[
                ("max_result_rows", "3"),
                ("result_overflow_mode", "break"),
                ("readonly", "2"),
                ("output_format_json_quote_64bit_integers", "1"),
            ],
        )
        .await?;
    let answer: serde_json::Value = serde_json::from_str(&body)?;
    assert_eq!(answer["meta"][0]["name"], "rows");
    assert_eq!(answer["meta"][1]["type"], "UInt64");
    // The settings were applied: the setting read back, and 64-bit integers
    // quoted (`getSetting` answers a constant of the smallest type, UInt8).
    assert_eq!(answer["data"][0]["rows"], 3);
    assert_eq!(answer["data"][0]["number"], "0");
    let returned = answer["data"].as_array().map(Vec::len).unwrap_or(0);
    assert!((3..=5).contains(&returned), "{answer}");
    match client
        .query_with_settings("SELECT nope FROM system.one", &[("readonly", "2")])
        .await
    {
        Err(ClickHouseError::Http(message)) => {
            assert!(message.contains("UNKNOWN_IDENTIFIER"), "{message}");
        }
        other => return Err(format!("expected an HTTP error, got {other:?}").into()),
    }
    match client
        .query_with_settings(
            "SELECT sleepEachRow(1) FROM numbers(3)",
            &[("max_execution_time", "1"), ("max_block_size", "1")],
        )
        .await
    {
        Err(ClickHouseError::Timeout(_)) | Err(ClickHouseError::Http(_)) => {}
        other => return Err(format!("expected a refusal, got {other:?}").into()),
    }
    Ok(())
}

/// A server that gives an answer up does not stop working on the query by that: each one left
/// behind takes from all that are asked after it.
#[tokio::test]
async fn a_query_ends_once_nobody_waits_for_its_answer() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(1))?);
    let watching = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    let marker = ou_testkit::unique_name("ends_by_itself");
    // Most of a minute for one thread.
    let slow = format!(
        "SELECT count() AS {marker} FROM numbers(6000000000)
         WHERE sipHash64(number) = 1 SETTINGS max_threads = 1"
    );
    let still_runs = format!(
        "SELECT query FROM system.processes
         WHERE query LIKE '%{marker}%' AND query NOT LIKE '%system.processes%'"
    );
    let whole = client.query_json_rows::<serde_json::Value>(&slow).await;
    assert!(whole.is_err(), "{whole:?}");
    let by_row = async { client.stream_json_rows(&slow).await?.next_row().await };
    assert!(by_row.await.is_err());

    let gave_up = Instant::now();
    loop {
        let left = watching
            .query_json_rows::<serde_json::Value>(&still_runs)
            .await?;
        if left.is_empty() {
            return Ok(());
        }
        let waited = gave_up.elapsed();
        assert!(waited < Duration::from_secs(10), "{waited:?}: {left:?}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// What the rows of a stream end in.
async fn stream_to_its_end(
    client: &ClickHouseClient,
    statement: &Statement,
    settings: &QuerySettings,
) -> Result<usize, ClickHouseError> {
    let mut rows = client
        .stream_statement_json_rows(statement, settings)
        .await?;
    let mut count = 0;
    while rows.next_row().await?.is_some() {
        count += 1;
    }
    Ok(count)
}

/// A read over a limit says which one and what to change, whether ClickHouse refuses it outright
/// or stops it after its first rows, and whether it is read whole or row by row. ClickHouse's own
/// words, which name its settings and its version, are not among them.
#[tokio::test]
async fn a_read_over_a_limit_says_what_to_change() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    let limited = |limits: &[(&str, u64)]| {
        limits
            .iter()
            .fold(QuerySettings::default(), |settings, (limit, value)| {
                settings.with_additional(*limit, SettingValue::Int(*value))
            })
            .with_additional(
                "result_overflow_mode",
                SettingValue::Str("throw".to_string()),
            )
            .with_additional(
                "timeout_overflow_mode",
                SettingValue::Str("throw".to_string()),
            )
    };
    let narrow = "Try a shorter time range or more specific filters.";
    for (sql, limits, message) in [
        (
            "SELECT count() FROM numbers(3000000)",
            limited(&[("max_rows_to_read", 2_500_000)]),
            format!("This query would read more than 2.5 million rows, more than one query may read. {narrow}"),
        ),
        (
            "SELECT sum(length(toString(number))) FROM numbers(1000000)",
            limited(&[("max_bytes_to_read", 1_536)]),
            format!("This query would read more than 1.5\u{a0}KiB of data, more than one query may read. {narrow}"),
        ),
        (
            "SELECT number FROM numbers(100000)",
            limited(&[("max_result_rows", 1_000)]),
            "This query's answer is larger than one query may return. Ask for fewer rows, or try a shorter time range or more specific filters.".to_string(),
        ),
        // Its first rows are sent before its time is up.
        (
            "SELECT number, sleepEachRow(0.001) AS slept FROM numbers(5000)",
            limited(&[("max_execution_time", 1), ("max_block_size", 100)]),
            format!("This query took longer than 1 second and was stopped before it finished. {narrow}"),
        ),
    ] {
        let statement = Statement::from_sql(sql);
        let whole = client.query_statement_json_values(&statement, &limits).await;
        let streamed = stream_to_its_end(&client, &statement, &limits).await;
        for error in [whole.err(), streamed.err()] {
            let said = match &error {
                Some(ClickHouseError::TooLarge { message, .. } | ClickHouseError::Timeout(message)) => message,
                other => return Err(format!("{sql}: {other:?}").into()),
            };
            assert_eq!(*said, message, "{sql}");
        }
    }
    Ok(())
}

/// A lookup for a list to choose from reads up to its limit and answers what it found, where any
/// other read is refused before its first row.
#[tokio::test]
async fn a_read_within_a_budget_answers_what_it_found_and_whether_that_is_all() -> TestResult {
    let client = ou_testkit::or_skip!(server_client(Duration::from_secs(30))?);
    for (rows, is_complete) in [(900_000, true), (3_000_000, false)] {
        let statement = Statement::from_sql(format!(
            "SELECT number % 3 AS n, toUInt32(count()) AS counted FROM numbers({rows}) \
             GROUP BY n ORDER BY n"
        ));
        let found = client
            .query_statement_within_budget(&statement, &QuerySettings::suggestion())
            .await?;
        assert_eq!(found.is_complete, is_complete, "{rows}");
        let numbers: Vec<_> = found.rows.iter().map(|row| row["n"].clone()).collect();
        assert_eq!(numbers, [0, 1, 2], "{rows}");
        let counted: u64 = found
            .rows
            .iter()
            .filter_map(|row| row["counted"].as_u64())
            .sum();
        assert_eq!(counted == rows, is_complete, "{counted} of {rows}");
    }
    Ok(())
}

/// A ClickHouse that refuses the connection, and one that hangs up without an answer, is away:
/// the read may be tried again.
#[tokio::test]
async fn a_clickhouse_that_does_not_answer_is_away() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{address}")))?;
    let read = Statement::from_sql("SELECT 1");
    let hanging_up = tokio::spawn(async move {
        for _ in 0..2 {
            drop(listener.accept().await);
        }
    });
    for answer in ["hung up", "refused"] {
        let whole = client
            .query_statement_json_values(&read, &QuerySettings::interactive())
            .await;
        assert!(
            matches!(whole, Err(ClickHouseError::Away(_))),
            "{answer}: {whole:?}"
        );
        let streamed = stream_to_its_end(&client, &read, &QuerySettings::interactive()).await;
        assert!(
            matches!(streamed, Err(ClickHouseError::Away(_))),
            "{answer}: {streamed:?}"
        );
        if answer == "hung up" {
            // It is no longer there from here on.
            while !hanging_up.is_finished() {
                tokio::task::yield_now().await;
            }
        }
    }
    Ok(())
}

/// Regression test for #21223 (#12716): a real ClickHouse server with `async_insert = true`
/// accepts an unsorted backfill spanning more than 1,000 days (1,200 distinct day partitions)
/// through both `insert_received_telemetry` and `LocalDiskWal::flush_wal_detailed` without
/// failing with `TOO_MANY_PARTITIONS_PER_INSERT_BLOCK` or dead-lettering any rows.
#[tokio::test]
async fn a_backfill_over_one_thousand_days_lands_in_real_clickhouse() -> TestResult {
    let server = ou_testkit::or_skip!(ClickHouseServer::from_env()?);
    let db_name = format!(
        "ou_backfill_part_{}_{}",
        std::process::id(),
        Utc::now().timestamp_micros().unsigned_abs()
    );
    let mut admin_cfg = ClickHouseConfig::new(server.base_url.clone());
    admin_cfg.database = "system".to_string();
    admin_cfg.username = server.username.clone();
    admin_cfg.password = server.password.clone();
    admin_cfg.request_timeout = Duration::from_secs(60);
    let admin = ClickHouseClient::new(admin_cfg)?;

    admin
        .execute(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
        .await?;

    let run = async {
        let mut cfg = ClickHouseConfig::new(server.base_url);
        cfg.database = db_name.clone();
        cfg.username = server.username;
        cfg.password = server.password;
        cfg.request_timeout = Duration::from_secs(60);
        cfg.insert_settings.async_insert = true;
        cfg.insert_settings.wait_for_async_insert = true;
        cfg.insert_settings.max_partitions_per_insert_block = 1_000;
        let client = ClickHouseClient::new(cfg)?;

        client
            .execute(
                "CREATE TABLE LogItemV3 ( \
                     _id String, \
                     projectId String, \
                     time DateTime64(9), \
                     body String \
                 ) ENGINE = MergeTree() \
                 PARTITION BY toYYYYMMDD(time) \
                 ORDER BY (projectId, time, _id)",
            )
            .await?;

        let base = NaiveDate::from_ymd_opt(2020, 1, 1).unwrap_or(NaiveDate::MIN);
        let project_id = "11111111-1111-4111-8111-111111111111";

        // 1. Direct `insert_received_telemetry` with 1,200 unsorted days.
        let mut direct_ndjson = String::new();
        for day in (0..1_200).rev() {
            let date = base + ChronoDuration::days(day);
            direct_ndjson.push_str(&format!(
                "{{\"_id\":\"direct-{day}\",\"projectId\":\"{project_id}\",\"time\":\"{} 12:00:00.000000000\",\"body\":\"direct\"}}\n",
                date.format("%Y-%m-%d")
            ));
        }
        client
            .insert_received_telemetry("LogItemV3", direct_ndjson.as_bytes())
            .await?;

        // 2. WAL flush with an unsorted 1,200-day backfill sandwiched between today's rows.
        let dir = tempfile::tempdir()?;
        let wal = LocalDiskWal::open(WalConfig::new(dir.path().join("wal")))?;
        let today_row = format!(
            "{{\"_id\":\"today-1\",\"projectId\":\"{project_id}\",\"time\":\"2026-12-27 12:00:00.000000000\",\"body\":\"today\"}}\n"
        );
        let mut wal_backfill = String::new();
        for day in (0..1_200).rev() {
            let date = base + ChronoDuration::days(day);
            wal_backfill.push_str(&format!(
                "{{\"_id\":\"wal-{day}\",\"projectId\":\"{project_id}\",\"time\":\"{} 13:00:00.000000000\",\"body\":\"wal\"}}\n",
                date.format("%Y-%m-%d")
            ));
        }
        wal.append_sync(&WalRecord {
            table: "LogItemV3".into(),
            payload: today_row.into_bytes(),
        })?;
        wal.append_sync(&WalRecord {
            table: "LogItemV3".into(),
            payload: wal_backfill.into_bytes(),
        })?;

        let report = client.flush_wal_detailed(&wal).await?;
        assert_eq!(report.dead_lettered_records, 0);
        assert_eq!(report.flushed_records, 2);

        let rows: Vec<serde_json::Value> = client
            .query_json_rows(&format!(
                "SELECT count() AS cnt, uniqExact(toYYYYMMDD(time)) AS days FROM {db_name}.LogItemV3"
            ))
            .await?;
        let cnt = rows
            .first()
            .and_then(|r| r.get("cnt"))
            .and_then(|v| v.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| v.as_u64()))
            .unwrap_or(0);
        let days = rows
            .first()
            .and_then(|r| r.get("days"))
            .and_then(|v| v.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| v.as_u64()))
            .unwrap_or(0);
        assert_eq!(cnt, 2_401);
        assert_eq!(days, 1_201);
        Ok::<(), Box<dyn std::error::Error>>(())
    }
    .await;

    let _ = admin
        .execute(&format!("DROP DATABASE IF EXISTS {db_name}"))
        .await;
    run
}
