//! What a process with `TELEMETRY_WRITER_URL` set does with the rows its write-ahead log drains
//! (#14694): it posts them to a telemetry writer, keeps them until the writer took them, and
//! never inserts them into ClickHouse itself.

use chrono::{TimeDelta, Utc};
use ou_config::EnvSource;
use ou_db_ch::{
    gzip_decompress_bounded, ClickHouseClient, ClickHouseConfig, LocalDiskWal,
    TelemetryWriterClient, TelemetryWriterSettings, WalConfig, WalRecord,
    TELEMETRY_WRITER_HISTORY_HEADER,
};
use parking_lot::Mutex;
use std::ops::Range;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const CLUSTER_KEY: &str = "a-cluster-key-of-this-install";

/// One post as a writer sees it, its body as it was before it was compressed.
#[derive(Debug, Clone, Default)]
struct Post {
    path: String,
    cluster_key: String,
    content_type: String,
    was_compressed: bool,
    is_of_a_history: bool,
    body: String,
}

impl Post {
    /// The rows under the first line.
    fn rows(&self) -> Vec<&str> {
        self.body.lines().skip(1).collect()
    }
}

async fn read_post(socket: &mut TcpStream) -> std::io::Result<Post> {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 8192];
    let head_end = loop {
        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        raw.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let header = |name: &str| {
        head.lines()
            .filter_map(|line| line.split_once(": "))
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.to_string())
            .unwrap_or_default()
    };
    let length: usize = header("content-length").parse().unwrap_or(0);
    let mut body = raw[head_end + 4..].to_vec();
    while body.len() < length {
        let read = socket.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    let was_compressed = header("content-encoding") == "gzip";
    if was_compressed {
        body = gzip_decompress_bounded(&body, 64 * 1024 * 1024)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
    }
    Ok(Post {
        path: head.split(' ').nth(1).unwrap_or_default().to_string(),
        cluster_key: header("clusterkey"),
        content_type: header("content-type"),
        was_compressed,
        is_of_a_history: !header(TELEMETRY_WRITER_HISTORY_HEADER).is_empty(),
        body: String::from_utf8_lossy(&body).to_string(),
    })
}

/// A telemetry writer that answers each post with what `answer` says of it.
struct Writer {
    url: String,
    posts: Arc<Mutex<Vec<Post>>>,
}

async fn writer(answer: impl Fn(&Post) -> u16 + Send + 'static) -> std::io::Result<Writer> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let posts = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&posts);
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let Ok(post) = read_post(&mut socket).await else {
                continue;
            };
            let status = answer(&post);
            seen.lock().push(post);
            let said = "{\"message\":\"said by the writer\",\"rowsRefused\":true}";
            let answer = format!(
                "HTTP/1.1 {status} Answer\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{said}",
                said.len()
            );
            let _ = socket.write_all(answer.as_bytes()).await;
        }
    });
    Ok(Writer { url, posts })
}

/// A process that posts to the writer at `url`, with the other settings `more`. Its ClickHouse is
/// at a port nothing listens on: a row it inserted itself would be an error.
fn forwarding(url: &str, more: &[(&str, &str)]) -> TestResult<ClickHouseClient> {
    let mut pairs = vec![("TELEMETRY_WRITER_URL", url)];
    pairs.extend_from_slice(more);
    let env = EnvSource::from_pairs(pairs);
    let settings = TelemetryWriterSettings::from_env(&env, &mut Vec::new()).ok_or("no writer")?;
    let writer = TelemetryWriterClient::new(settings, CLUSTER_KEY)?;
    let client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    Ok(client.delivering_through(writer))
}

/// A log holding `records`, ready to drain.
fn log_of(directory: &tempfile::TempDir, records: &[(&str, &str)]) -> TestResult<LocalDiskWal> {
    let log = LocalDiskWal::open(WalConfig::new(directory.path()))?;
    for (table, rows) in records {
        log.append_sync(&WalRecord {
            table: (*table).to_string(),
            payload: rows.as_bytes().to_vec(),
        })?;
    }
    Ok(log)
}

#[tokio::test]
async fn what_the_log_drains_is_posted_to_the_writer_and_forgotten_once_it_took_it() -> TestResult {
    let writer = writer(|_| 200).await?;
    let directory = tempfile::tempdir()?;
    let large = format!("{{\"body\":\"{}\"}}\n", "x".repeat(6000));
    let log = log_of(
        &directory,
        &[
            ("LogItemV3", "{\"a\":1}\n{\"a\":2}\n"),
            ("LogItemV3", "{\"a\":3}\n"),
            ("SpanItemV3", &large),
        ],
    )?;
    let report = forwarding(&writer.url, &[])?
        .flush_wal_detailed(&log)
        .await?;
    assert_eq!(report.flushed_records, 3);
    assert_eq!(log.read_all_sync()?.len(), 0);

    let mut posts = writer.posts.lock().clone();
    posts.sort_by(|a, b| a.body.cmp(&b.body));
    assert_eq!(posts.len(), 2, "one batch a table: {posts:?}");
    for post in &posts {
        assert_eq!(post.path, "/telemetry-writer/insert");
        assert_eq!(post.cluster_key, CLUSTER_KEY);
        assert_eq!(post.content_type, "application/x-ndjson");
    }
    let header = |post: &Post| -> TestResult<serde_json::Value> {
        let line = post.body.lines().next().ok_or("no first line")?;
        Ok(serde_json::from_str(line)?)
    };
    let logs = posts
        .iter()
        .find(|post| post.body.contains("LogItemV3"))
        .ok_or("no logs")?;
    assert_eq!(header(logs)?["rowCount"], 3);
    assert_eq!(logs.rows(), ["{\"a\":1}", "{\"a\":2}", "{\"a\":3}"]);
    // A small post is not worth compressing; a large one is.
    assert!(!logs.was_compressed);
    let spans = posts
        .iter()
        .find(|post| post.body.contains("SpanItemV3"))
        .ok_or("no spans")?;
    assert!(spans.was_compressed);
    assert_eq!(spans.rows(), [large.trim_end()]);
    Ok(())
}

/// The writer writes them apart from others' rows, which would wait for them.
#[tokio::test]
async fn the_rows_of_a_history_are_posted_as_such() -> TestResult {
    let writer = writer(|_| 200).await?;
    let directory = tempfile::tempdir()?;
    let now = Utc::now();
    let logs = |days: Range<i64>| -> String {
        let row = |day| {
            let time = (now - TimeDelta::days(day)).format("%Y-%m-%d %H:%M:%S");
            format!("{{\"time\":\"{time}\"}}\n")
        };
        days.map(row).collect()
    };
    let (year, today) = (logs(0..365), logs(0..1));
    let log = log_of(&directory, &[("LogItemV3", &year), ("LogItemV3", &today)])?;
    forwarding(&writer.url, &[])?
        .flush_wal_detailed(&log)
        .await?;
    assert!(log.read_all_sync()?.is_empty());

    let posts = writer.posts.lock().clone();
    let shape = |post: &Post| (post.is_of_a_history, post.rows().len());
    let mut shapes: Vec<_> = posts.iter().map(shape).collect();
    // Those of the last week first, with what others sent.
    assert_eq!(shapes.remove(0), (false, 9));
    shapes.sort_unstable();
    assert_eq!(shapes, [(true, 57), (true, 100), (true, 100), (true, 100)]);
    Ok(())
}

#[tokio::test]
async fn rows_a_busy_writer_refuses_stay_in_the_log_and_are_posted_again() -> TestResult {
    let is_busy = Arc::new(Mutex::new(true));
    let busy = Arc::clone(&is_busy);
    let writer = writer(move |_| if *busy.lock() { 429 } else { 200 }).await?;
    let directory = tempfile::tempdir()?;
    let log = log_of(&directory, &[("LogItemV3", "{\"a\":1}\n")])?;
    let client = forwarding(&writer.url, &[])?;
    let refused = client.flush_wal_detailed(&log).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(log.read_all_sync()?.len(), 1);

    *is_busy.lock() = false;
    client.flush_wal_detailed(&log).await?;
    assert_eq!(log.read_all_sync()?.len(), 0);
    let posts = writer.posts.lock().clone();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0].body, posts[1].body, "the same rows and token");

    // So do those of a writer that is not there, or is no writer.
    let elsewhere = tempfile::tempdir()?;
    let log = log_of(&elsewhere, &[("LogItemV3", "{\"a\":1}\n")])?;
    let away = forwarding("http://127.0.0.1:1", &[])?;
    assert!(away.flush_wal_detailed(&log).await.is_err());
    assert_eq!(log.read_all_sync()?.len(), 1);
    assert_eq!(log.dead_letter_count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_row_the_writer_refuses_is_set_aside_and_the_others_are_kept() -> TestResult {
    // ClickHouse refuses the post with the bad row, whichever rows are with it.
    let writer = writer(|post| if post.body.contains("bad") { 400 } else { 200 }).await?;
    let directory = tempfile::tempdir()?;
    let rows = "{\"a\":1}\n{\"a\":2}\n{\"a\":\"bad\"}\n{\"a\":4}\n";
    let log = log_of(&directory, &[("LogItemV3", rows)])?;
    let report = forwarding(&writer.url, &[])?
        .flush_wal_detailed(&log)
        .await?;
    assert_eq!(report.dead_lettered_records, 1);
    assert_eq!(log.read_all_sync()?.len(), 0);
    let posts = writer.posts.lock().clone();
    let taken: Vec<&str> = posts
        .iter()
        .filter(|post| !post.body.contains("bad"))
        .flat_map(Post::rows)
        .collect();
    assert_eq!(taken, ["{\"a\":1}", "{\"a\":2}", "{\"a\":4}"]);
    Ok(())
}

#[tokio::test]
async fn a_batch_larger_than_a_post_may_be_goes_in_several() -> TestResult {
    let writer = writer(|_| 200).await?;
    let directory = tempfile::tempdir()?;
    let rows: String = (0..8).map(|n| format!("{{\"row\":{n}}}\n")).collect();
    let log = log_of(&directory, &[("LogItemV3", &rows)])?;
    let settings = [
        ("TELEMETRY_WRITER_MAX_BODY_BYTES", "25"),
        ("TELEMETRY_WRITER_NDJSON", "false"),
    ];
    forwarding(&writer.url, &settings)?
        .flush_wal_detailed(&log)
        .await?;
    let posts = writer.posts.lock().clone();
    assert_eq!(posts.len(), 4, "two rows each: {posts:?}");
    // In order, and each in one JSON envelope when NDJSON is off.
    let mut seen = Vec::new();
    for post in &posts {
        assert_eq!(post.content_type, "application/json");
        let envelope: serde_json::Value = serde_json::from_str(&post.body)?;
        assert_eq!(envelope["tableName"], "LogItemV3");
        let rows = envelope["rows"].as_array().ok_or("rows")?;
        seen.extend(rows.iter().filter_map(|row| row["row"].as_u64()));
    }
    assert_eq!(seen, [0, 1, 2, 3, 4, 5, 6, 7]);
    Ok(())
}

/// What a process hands the writers is counted as Node's writer client counted it: the bytes as
/// written (`raw`) and, gzipped, as sent (`gzip`), and each batch split before it was posted, by
/// table; the write-ahead log's flush of it counts too. The counters are this process's, and
/// nextest runs each test in a process of its own.
#[tokio::test]
async fn what_is_handed_to_the_writers_is_counted_by_its_bytes_and_its_splits() -> TestResult {
    use ou_runtime::app_metrics::telemetry_ingest::{
        FANIN_FLUSH_COUNT, PERSISTED_ROWS, WRITER_FORWARD_BYTES, WRITER_FORWARD_SPLITS_COUNT,
    };
    let writer = writer(|_| 200).await?;
    let directory = tempfile::tempdir()?;
    let rows: String = (0..8).map(|n| format!("{{\"row\":{n}}}\n")).collect();
    let log = log_of(&directory, &[("LogItemV3", &rows)])?;
    let settings = [
        ("TELEMETRY_WRITER_MAX_BODY_BYTES", "25"),
        ("TELEMETRY_WRITER_COMPRESS", "false"),
    ];
    forwarding(&writer.url, &settings)?
        .flush_wal_detailed(&log)
        .await?;
    let posted: usize = writer.posts.lock().iter().map(|post| post.body.len()).sum();
    let bytes = |encoding: &'static str| {
        WRITER_FORWARD_BYTES.sum_of(&[("db.collection.name", "LogItemV3"), ("encoding", encoding)])
    };
    assert_eq!(bytes("raw"), posted as f64);
    assert_eq!(bytes("gzip"), 0.0);
    // Eight rows in posts of two: halved three times.
    assert_eq!(
        WRITER_FORWARD_SPLITS_COUNT.sum_of(&[("db.collection.name", "LogItemV3")]),
        3.0
    );
    assert_eq!(
        FANIN_FLUSH_COUNT.sum_of(&[("db.collection.name", "LogItemV3"), ("outcome", "success")]),
        1.0
    );
    // The writers, not this process, put the rows in ClickHouse.
    assert_eq!(
        PERSISTED_ROWS.sum_of(&[("db.collection.name", "LogItemV3")]),
        0.0
    );

    // A batch large enough to be gzipped counts as sent, too.
    let big: String = (0..200)
        .map(|n| format!("{{\"row\":{n},\"padding\":\"{}\"}}\n", "x".repeat(40)))
        .collect();
    let directory = tempfile::tempdir()?;
    let log = log_of(&directory, &[("SpanItemV3", &big)])?;
    forwarding(&writer.url, &[])?
        .flush_wal_detailed(&log)
        .await?;
    let gzipped =
        WRITER_FORWARD_BYTES.sum_of(&[("db.collection.name", "SpanItemV3"), ("encoding", "gzip")]);
    let raw =
        WRITER_FORWARD_BYTES.sum_of(&[("db.collection.name", "SpanItemV3"), ("encoding", "raw")]);
    assert!(gzipped > 0.0 && gzipped < raw, "{gzipped} {raw}");
    Ok(())
}
