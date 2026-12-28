//! What a finished replay session says of itself: how many pages, how long and how active.

use super::*;
use crate::execution::CronRunReport;
use crate::test_helpers::unreachable_pg_pool;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_testkit::TestClickHouseDatabase;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TABLES: [&str; 4] = [
    "RumSessionV1",
    "RumSessionChunkV1",
    "SpanItemV3",
    "ExceptionItemV3",
];

/// A chunk of `tab` between two seconds of the session, with so many events in it.
fn chunk(tab: &str, index: i64, (from, to): (i64, i64), events: i64) -> Value {
    json!({
        "tabId": tab, "chunkIndex": index, "eventCount": events, "recorderKind": "dom",
        "chunkStartOffsetMs": from * 1_000, "chunkEndOffsetMs": to * 1_000,
    })
}

/// `row` with the fields of `more`.
fn with(mut row: Value, more: Value) -> Value {
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    row
}

/// The chunk on `path`, reached by so many changes of the page.
fn on(chunk: Value, path: &str, changes: i64) -> Value {
    let url = format!("https://shop.example/{path}");
    with(
        chunk,
        json!({ "url": url, "routes": [url], "routeCount": changes }),
    )
}

/// The chunk that closes the recording of `tab`.
fn closing(tab: &str, index: i64, at: i64) -> Value {
    with(chunk(tab, index, (at, at), 0), json!({ "isFinal": true }))
}

/// The sessions of one application.
struct Recordings {
    _db: TestClickHouseDatabase,
    ch: ClickHouseClient,
    application: Uuid,
    started: DateTime<Utc>,
}

impl Recordings {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, ch)) = fresh_clickhouse_tables(&TABLES).await? else {
            return Ok(None);
        };
        Ok(Some(Self {
            _db: db,
            ch,
            application: Uuid::new_v4(),
            started: Utc::now() - ChronoDuration::hours(2),
        }))
    }

    async fn insert(&self, table: &str, session: &str, rows: Vec<Value>) -> TestResult {
        let arrived = Utc::now() - ChronoDuration::minutes(30);
        let rows: String = rows
            .into_iter()
            .map(|row| {
                let row = with(
                    json!({
                        "projectId": self.application, "rumApplicationId": self.application,
                        "sessionId": session, "version": arrived.timestamp_millis(),
                        "createdAt": ou_db_ch::format_clickhouse_datetime(arrived),
                        "retentionDate": "2099-01-01 00:00:00",
                    }),
                    row,
                );
                format!("{row}\n")
            })
            .collect();
        self.ch
            .insert_json_each_row_bytes(table, rows.as_bytes())
            .await?;
        Ok(())
    }

    /// Stores a header of the session.
    async fn header(&self, session: &str, header: Value) -> TestResult {
        let start = ou_db_ch::format_clickhouse_datetime64(self.started);
        let row = with(json!({ "startTime": start, "endTime": start }), header);
        self.insert("RumSessionV1", session, vec![row]).await
    }

    async fn chunks(&self, session: &str, chunks: Vec<Value>) -> TestResult {
        self.insert("RumSessionChunkV1", session, chunks).await
    }

    /// The columns `select` of the newest header of the session.
    async fn newest(&self, session: &str, select: &str) -> TestResult<Value> {
        let sql = format!(
            "SELECT {select} FROM {}.RumSessionV1 WHERE sessionId = '{session}' \
             ORDER BY version DESC LIMIT 1",
            self.ch.database()
        );
        let mut rows = self.ch.query_json_rows::<Value>(&sql).await?;
        Ok(rows.pop().ok_or("a header")?)
    }

    fn deps(&self) -> TestResult<ExecutorDeps> {
        Ok(test_deps(unreachable_pg_pool()?).with_clickhouse(self.ch.clone()))
    }
}

/// Pages, active and whole length, when it ended after its start, last page.
const COUNTS: &str = "toInt32(pageCount) AS pages, toInt32(activeMs) AS active, \
     toInt32(durationMs) AS length, \
     toInt32(toUnixTimestamp64Milli(endTime) - toUnixTimestamp64Milli(startTime)) AS ended, \
     exitUrl AS last";

#[tokio::test]
async fn a_finished_session_says_what_the_visitor_did() -> TestResult {
    let Some(recordings) = Recordings::new().await? else {
        return Ok(());
    };
    let pages = |from: i64| -> Vec<String> {
        (from..from + 50)
            .map(|page| format!("https://shop.example/p{page:03}"))
            .collect()
    };
    let many = |index: i64| {
        let pages = pages(index * 50 + 1);
        let last = pages.last().cloned().unwrap_or_default();
        with(
            chunk("a", index, (index * 60, index * 60 + 60), 40),
            json!({ "url": last, "routes": pages, "routeCount": 50 }),
        )
    };
    let phone = json!({ "recorderKind": "rn-view-tree" });
    let sessions = [
        // The last 16 seconds nothing but the recorder's own events.
        (
            "landing-page",
            vec![
                on(chunk("a", 0, (0, 15), 8), "home", 0),
                on(chunk("a", 1, (15, 30), 2), "home", 0),
                on(chunk("a", 2, (30, 31), 1), "home", 0),
            ],
            (0, 15, 31, "home"),
        ),
        (
            "back-and-forth",
            vec![
                on(chunk("a", 0, (0, 10), 9), "cart", 1),
                on(chunk("a", 1, (10, 20), 9), "home", 1),
                on(chunk("a", 2, (20, 30), 9), "cart", 1),
                on(chunk("a", 3, (30, 40), 9), "home", 1),
            ],
            (4, 40, 40, "home"),
        ),
        (
            "many-pages",
            vec![many(0), many(1), many(2)],
            (150, 180, 180, "p150"),
        ),
        // The tab whose name sorts last is not the one the visitor was in last.
        (
            "two-tabs",
            vec![
                on(chunk("a", 0, (0, 30), 20), "home", 1),
                on(chunk("a", 1, (30, 60), 20), "z", 1),
                on(chunk("b", 0, (10, 40), 3), "n", 1),
            ],
            (3, 60, 60, "z"),
        ),
        // Both tabs recorded the same ten minutes.
        (
            "side-by-side",
            vec![
                on(chunk("a", 0, (0, 600), 50), "home", 0),
                on(chunk("b", 0, (0, 600), 50), "home", 0),
            ],
            (0, 600, 600, "home"),
        ),
        // The recorder learned forty minutes later that the visitor had gone.
        (
            "left-open",
            vec![
                on(chunk("a", 0, (0, 30), 12), "home", 0),
                on(closing("a", 1, 2_415), "home", 0),
            ],
            (0, 30, 30, "home"),
        ),
        // An older recorder on a phone closed with the moment the app came back.
        (
            "phone",
            vec![
                with(on(chunk("a", 0, (0, 30), 12), "home", 0), phone.clone()),
                with(
                    with(on(closing("a", 1, 7_200), "home", 0), phone),
                    json!({ "eventCount": 1 }),
                ),
            ],
            (0, 30, 30, "home"),
        ),
        // Read for ten minutes without a click, then closed.
        (
            "long-read",
            vec![
                on(chunk("a", 0, (0, 30), 12), "home", 0),
                on(closing("a", 1, 600), "home", 0),
            ],
            (0, 30, 600, "home"),
        ),
        // Nothing to play in it at all.
        (
            "empty",
            vec![on(chunk("a", 0, (0, 2_400), 0), "home", 0)],
            (0, 0, 2_400, "home"),
        ),
    ];
    for (session, chunks, _) in &sessions {
        // What the header said while the session was recorded is not what counts.
        let live = json!({
            "isFinalized": false, "durationMs": 9_000_000, "pageCount": 7, "activeMs": 1,
            "exitUrl": "https://shop.example/live", "routes": ["https://shop.example/home"],
        });
        recordings.header(session, live).await?;
        recordings.chunks(session, chunks.clone()).await?;
    }

    let deps = recordings.deps()?;
    let report = CronRunReport::new();
    let mode = FinalizeMode::IdleTimeout;
    let finished = finalize_rum_sessions(&deps, mode, &JobDeadline::none(), &report).await?;
    assert_eq!(finished, 9);
    assert_eq!(report.into_failure(), None);
    for (session, _, (pages, active, length, last)) in &sessions {
        assert_eq!(
            recordings.newest(session, COUNTS).await?,
            json!({
                "pages": pages, "active": active * 1_000, "length": length * 1_000,
                "ended": length * 1_000, "last": format!("https://shop.example/{last}"),
            }),
            "{session}"
        );
    }

    // Every page of the session can be searched for.
    let routes = recordings.newest("many-pages", "routes").await?;
    let mut every_page = pages(1);
    every_page.extend(pages(51));
    every_page.extend(pages(101));
    every_page.insert(0, "https://shop.example/home".to_string());
    assert_eq!(routes["routes"], json!(every_page));
    let routes = recordings.newest("two-tabs", "routes").await?;
    assert_eq!(
        routes["routes"],
        json!([
            "https://shop.example/home",
            "https://shop.example/n",
            "https://shop.example/z"
        ])
    );
    Ok(())
}

#[tokio::test]
async fn a_session_an_earlier_version_finished_is_counted_again() -> TestResult {
    let Some(recordings) = Recordings::new().await? else {
        return Ok(());
    };
    let last_chunk = Utc::now() - ChronoDuration::minutes(20);
    let finished = |created: DateTime<Utc>, version: DateTime<Utc>, more: Value| {
        with(
            json!({
                "isFinalized": true, "sealedReason": "final-chunk", "chunkCount": 2,
                "createdAt": ou_db_ch::format_clickhouse_datetime(created),
                "version": version.timestamp_millis(),
                "durationMs": 2_415_000, "pageCount": 1, "activeMs": 30_000,
            }),
            more,
        )
    };
    let a_minute_later = last_chunk + ChronoDuration::seconds(61);
    let chunks = || {
        vec![
            on(chunk("a", 0, (0, 30), 12), "home", 0),
            on(closing("a", 1, 2_415), "home", 0),
        ]
    };
    // It left in the header when the last chunk had come.
    let earlier = finished(last_chunk, a_minute_later, json!({}));
    recordings.header("earlier", earlier.clone()).await?;
    recordings.chunks("earlier", chunks()).await?;
    // One that is kept for longer: its copies, too, are from the earlier header.
    recordings.header("pinned", earlier).await?;
    let pinned = json!({ "isPinnedCopy": true, "retentionDate": "2100-01-01 00:00:00" });
    let copied = last_chunk + ChronoDuration::minutes(5);
    recordings
        .header("pinned", finished(last_chunk, copied, pinned))
        .await?;
    recordings.chunks("pinned", chunks()).await?;
    // Node.js and this version write both times at once.
    recordings
        .header("today", finished(a_minute_later, a_minute_later, json!({})))
        .await?;
    recordings.chunks("today", chunks()).await?;
    // Nothing is left of it that could be counted.
    let lost = json!({ "sealedReason": "recording-lost", "chunkCount": 0 });
    recordings
        .header("lost", finished(last_chunk, a_minute_later, lost))
        .await?;

    let deps = recordings.deps()?;
    let spec = find_job_spec("Rum:SweepNeverFinalizedSessions", false).ok_or("the hourly job")?;
    let context = || WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    let job = TelemetryExecutor::new(deps);
    assert_eq!(job.execute(spec, &context()).await?.records_processed, 2);
    let select = "toInt32(durationMs) AS length, toInt32(pageCount) AS pages, \
                  isPinnedCopy AS isPinned, toString(retentionDate) AS kept";
    for (session, expected) in [
        ("earlier", (30_000, 0, false, "2099-01-01 00:00:00")),
        ("pinned", (30_000, 0, true, "2100-01-01 00:00:00")),
        ("today", (2_415_000, 1, false, "2099-01-01 00:00:00")),
        ("lost", (2_415_000, 1, false, "2099-01-01 00:00:00")),
    ] {
        let (length, pages, is_pinned, kept) = expected;
        assert_eq!(
            recordings.newest(session, select).await?,
            json!({ "length": length, "pages": pages, "isPinned": is_pinned, "kept": kept }),
            "{session}"
        );
    }
    // Once.
    assert_eq!(job.execute(spec, &context()).await?.records_processed, 0);
    Ok(())
}
