//! A pinned session is kept for as long as its pin says, also when its end is changed, and one
//! that is no longer pinned goes back to its normal retention, however many others have a pinned
//! copy and however short a run is.

use super::*;
use crate::execution::{CronRunReport, DeadlineReason};
use crate::rotation::CURSOR_NAMESPACE;
use ou_cache::{CacheError, CacheScript, LocalCacheBackend, ScriptAnswer};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use parking_lot::Mutex;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DAY: i64 = 24 * 60 * 60;

/// Until when the copies of a pin without an end are kept: 1 January 2100.
const FOR_GOOD: i64 = 4_102_444_800;

/// Keeps what the job notes, and ends its run with the session a test says.
struct Notes {
    cache: LocalCacheBackend,
    run: Mutex<(JobDeadline, usize)>,
    /// The session that is erased as soon as a job has asked whether one was.
    erased_next: Mutex<Option<String>>,
}

impl Notes {
    fn new() -> Self {
        Self {
            cache: LocalCacheBackend::new(10_000),
            run: Mutex::new((JobDeadline::none(), usize::MAX)),
            erased_next: Mutex::new(None),
        }
    }

    /// The time of a run that is over once it has begun with so many sessions.
    fn time_for(&self, sessions: usize) -> JobDeadline {
        let deadline = JobDeadline::none();
        *self.run.lock() = (deadline.clone(), sessions);
        deadline
    }
}

#[async_trait::async_trait]
impl CacheBackend for Notes {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.cache.get(key).await
    }
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        if key.starts_with(CURSOR_NAMESPACE) {
            let mut run = self.run.lock();
            run.1 = run.1.saturating_sub(1);
            if run.1 == 0 {
                run.0.end(DeadlineReason::Timeout("its time is up".into()));
            }
        }
        self.cache.set(key, value, ttl).await
    }
    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.delete(key).await
    }
    async fn run_script(
        &self,
        script: &CacheScript,
        keys: Vec<String>,
        args: Vec<String>,
    ) -> Result<ScriptAnswer, CacheError> {
        let key = keys.first().cloned().unwrap_or_default();
        let answer = self.cache.run_script(script, keys, args).await?;
        if key.starts_with("replay:erased:") {
            let erased = self.erased_next.lock().take();
            if let Some(session) = erased {
                let ttl = Duration::from_secs(60 * 60);
                self.cache.set_add_with_expiry(&key, &session, ttl).await?;
            }
        }
        Ok(answer)
    }
}

/// How a test stores a recording: as the copies of a pin or as it was recorded, which version of
/// it, and until when it is kept, in Unix seconds.
#[derive(Clone, Copy)]
struct Rows {
    is_pinned_copy: bool,
    version: u64,
    kept_until: i64,
}

/// An application whose sessions are pinned, or were.
struct Application {
    _dbs: (TestPgDatabase, TestClickHouseDatabase),
    pool: sqlx::PgPool,
    ch: ClickHouseClient,
    id: Uuid,
    notes: Arc<Notes>,
}

impl Application {
    async fn new() -> TestResult<Option<Self>> {
        let Some((pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let tables = ["RumSessionV1", "RumSessionChunkV1"];
        let Some((ch_db, ch)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(None);
        };
        // One id is enough for the project and its application.
        let id = Uuid::new_v4();
        let project = json!({ "_id": id, "name": "Shop", "slug": "shop" });
        seed_row(&pool, &id.to_string(), "Project", project).await?;
        let application = json!({
            "_id": id, "name": "Web", "slug": "web", "appIdentifier": "web",
        });
        seed_row(&pool, &id.to_string(), "RumApplication", application).await?;
        Ok(Some(Self {
            _dbs: (pg, ch_db),
            pool,
            ch,
            id,
            notes: Arc::new(Notes::new()),
        }))
    }

    fn row(&self, session: &str, rows: Rows) -> Value {
        json!({
            "projectId": self.id, "rumApplicationId": self.id, "sessionId": session,
            "isPinnedCopy": rows.is_pinned_copy, "version": rows.version,
            "retentionDate": rows.kept_until,
        })
    }

    async fn headers(&self, sessions: &[&str], rows: Rows) -> TestResult {
        let started = ou_db_ch::format_clickhouse_datetime64(Utc::now() - ChronoDuration::days(1));
        let mut lines = String::new();
        for session in sessions {
            let mut header = self.row(session, rows);
            header["startTime"] = json!(started);
            header["endTime"] = json!(started);
            header["isFinalized"] = json!(true);
            lines += &format!("{header}\n");
        }
        self.ch
            .insert_json_each_row_bytes("RumSessionV1", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// Stores the chunks `indexes` of each of `sessions`.
    async fn chunks(
        &self,
        sessions: &[&str],
        indexes: std::ops::Range<usize>,
        rows: Rows,
    ) -> TestResult {
        let mut lines = String::new();
        for session in sessions {
            for index in indexes.clone() {
                let mut chunk = self.row(session, rows);
                chunk["tabId"] = json!("a");
                chunk["chunkIndex"] = json!(index);
                chunk["payload"] = json!(format!("{session} {index}"));
                lines += &format!("{chunk}\n");
            }
        }
        self.ch
            .insert_json_each_row_bytes("RumSessionChunkV1", lines.as_bytes())
            .await?;
        Ok(())
    }

    /// Stores the chunks of `sessions` as they were recorded, and the header of their pinned
    /// copy.
    async fn recorded(&self, sessions: &[&str]) -> TestResult {
        let rows = |is_pinned_copy| Rows {
            is_pinned_copy,
            version: 1,
            kept_until: Utc::now().timestamp() + 1_000 * DAY,
        };
        self.headers(sessions, rows(true)).await?;
        self.chunks(sessions, 0..1, rows(false)).await
    }

    /// Pins `sessions` until `end`, in Unix seconds, or without one. `is_copied` says that the
    /// job made their copies already.
    async fn pin(&self, sessions: &[&str], end: Option<i64>, is_copied: bool) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "RumSessionPin"
                 (version, "projectId", "rumApplicationId", "sessionId", "expiresAt", "materializedAt")
               SELECT 1, $1, $1, session, $3, CASE WHEN $4 THEN now() END
               FROM unnest($2::text[]) session"#,
        )
        .bind(self.id)
        .bind(sessions)
        .bind(end.and_then(|end| DateTime::from_timestamp(end, 0)))
        .bind(is_copied)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn unpin(&self, session: &str) -> TestResult {
        sqlx::query(r#"DELETE FROM "RumSessionPin" WHERE "sessionId" = $1"#)
            .bind(session)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The sessions that have a pin, and whether it says that they were copied.
    async fn pins(&self) -> TestResult<Vec<(String, bool)>> {
        Ok(sqlx::query_as(
            r#"SELECT "sessionId", "materializedAt" IS NOT NULL FROM "RumSessionPin"
               ORDER BY "sessionId""#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    fn deps(&self) -> ExecutorDeps {
        let mut deps = test_deps(self.pool.clone()).with_clickhouse(self.ch.clone());
        deps.cache = self.notes.clone();
        deps
    }

    /// Lets the job that makes the copies run.
    async fn materialize(&self) -> TestResult<u64> {
        let report = CronRunReport::new();
        let done = materialize_pinned_sessions(&self.deps(), &JobDeadline::none(), &report).await?;
        assert!(!report.has_failed());
        Ok(done)
    }

    /// Lets the job that looks after them run for so many sessions, or as long as it wants.
    async fn reconcile(&self, sessions: usize) -> TestResult<u64> {
        let report = CronRunReport::new();
        let time = self.notes.time_for(sessions);
        let done = reconcile_pinned_copies(&self.deps(), &time, &report).await?;
        assert!(!report.has_failed());
        Ok(done)
    }

    /// The sessions whose header has its normal retention again.
    async fn back_to_normal(&self) -> TestResult<Vec<String>> {
        #[derive(serde::Deserialize)]
        struct Session {
            id: String,
        }
        let sql = format!(
            "SELECT DISTINCT sessionId AS id FROM {}.RumSessionV1 \
             WHERE isPinnedCopy = false ORDER BY id",
            self.ch.database()
        );
        let sessions = self.ch.query_json_rows::<Session>(&sql).await?;
        Ok(sessions.into_iter().map(|session| session.id).collect())
    }

    /// What the pages read of `session`, the newest row of each of its chunks and of its header:
    /// until when it is kept, and whether it is the copy of a pin.
    async fn kept(&self, session: &str) -> TestResult<Vec<(i64, bool)>> {
        #[derive(serde::Deserialize)]
        struct Newest {
            kept_until: i64,
            is_pinned_copy: bool,
        }
        let mut kept = Vec::new();
        for (table, one, is_whole) in [
            (
                "RumSessionChunkV1",
                "chunkIndex",
                "payload = concat(sessionId, ' ', toString(chunkIndex))",
            ),
            ("RumSessionV1", "sessionId", "isFinalized"),
        ] {
            let sql = format!(
                "SELECT toInt64(toUnixTimestamp(argMax(retentionDate, version))) AS kept_until, \
                 argMax(isPinnedCopy, version) AS is_pinned_copy \
                 FROM {}.{table} WHERE sessionId = '{session}' AND {is_whole} \
                 GROUP BY {one} ORDER BY {one}",
                self.ch.database()
            );
            let rows = self.ch.query_json_rows::<Newest>(&sql).await?;
            kept.extend(
                rows.into_iter()
                    .map(|row| (row.kept_until, row.is_pinned_copy)),
            );
        }
        Ok(kept)
    }

    /// Waits until ClickHouse has deleted every row of `session` that `which` names.
    async fn wait_until_deleted(&self, session: &str, which: &str) -> TestResult {
        #[derive(serde::Deserialize)]
        struct Left {
            left: u64,
        }
        for _ in 0..200 {
            let mut left = 0;
            for table in ["RumSessionChunkV1", "RumSessionV1"] {
                let sql = format!(
                    "SELECT count() AS left FROM {}.{table} \
                     WHERE sessionId = '{session}' AND {which}",
                    self.ch.database()
                );
                let rows = self.ch.query_json_rows::<Left>(&sql).await?;
                left += rows.first().map_or(0, |rows| rows.left);
            }
            if left == 0 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(format!("rows of {session} where {which} are still there").into())
    }
}

/// ClickHouse deletes a copy on the date it carries, whatever its pin says by then. Every run
/// gives the copies the date of their pin again, also when they are all that is left of the
/// recording: earlier releases kept those of a pin without an end for two years.
#[tokio::test]
async fn the_copies_of_a_recording_are_kept_for_as_long_as_its_pin_says() -> TestResult {
    let Some(application) = Application::new().await? else {
        return Ok(());
    };
    // What is past its date stays until ClickHouse gets to it, and in this test longer.
    for table in ["RumSessionChunkV1Local", "RumSessionV1Local"] {
        let database = application.ch.database();
        let sql = format!("SYSTEM STOP TTL MERGES {database}.{table}");
        application.ch.execute(&sql).await?;
    }
    let now = Utc::now().timestamp();
    let ends_in = |days: i64| Some(now + days * DAY);
    // The end of each pin, for how many days its copies are kept, and until when they should be.
    let pins = [
        ("as-it-was", ends_in(30), 31, now + 31 * DAY),
        ("ends-earlier", ends_in(20), 31, now + 21 * DAY),
        ("ends-later", ends_in(400), 31, now + 401 * DAY),
        ("has-no-end", None, 730, FOR_GOOD),
        ("past-its-date", None, -1, FOR_GOOD),
    ];
    for (session, end, days, _) in pins {
        let copies = Rows {
            is_pinned_copy: true,
            version: 2,
            kept_until: now + days * DAY,
        };
        application.headers(&[session], copies).await?;
        application.chunks(&[session], 0..2, copies).await?;
        application.pin(&[session], end, true).await?;
    }

    // All but the one that was right, and then none.
    for changed in [4, 0] {
        assert_eq!(application.reconcile(usize::MAX).await?, changed);
        for (session, _, _, kept_until) in pins {
            let kept = application.kept(session).await?;
            assert_eq!(kept, [(kept_until, true); 3], "{session}");
        }
    }
    assert_eq!(application.pins().await?.len(), pins.len());
    Ok(())
}

/// A visitor who comes back adds to a pinned recording. That is pinned with it, and once the pin
/// is gone the copies are deleted, also when a newer header says nothing of them.
#[tokio::test]
async fn what_is_added_to_a_pinned_recording_is_kept_with_it_and_goes_when_the_pin_does(
) -> TestResult {
    let Some(application) = Application::new().await? else {
        return Ok(());
    };
    let copies = Rows {
        is_pinned_copy: true,
        version: 2,
        kept_until: FOR_GOOD,
    };
    let added = Rows {
        is_pinned_copy: false,
        version: 3,
        kept_until: Utc::now().timestamp() + 30 * DAY,
    };
    for session in ["kept", "let-go"] {
        application.headers(&[session], copies).await?;
        application.chunks(&[session], 0..1, copies).await?;
        application.headers(&[session], added).await?;
        application.chunks(&[session], 1..2, added).await?;
    }
    application.pin(&["kept"], None, true).await?;

    assert_eq!(application.reconcile(usize::MAX).await?, 2);
    let kept = application.kept("kept").await?;
    assert_eq!(kept, [(FOR_GOOD, true); 3]);
    // What was recorded is left, with its header.
    application
        .wait_until_deleted("let-go", "isPinnedCopy")
        .await?;
    let ordinary = [(added.kept_until, false); 2];
    assert_eq!(application.kept("let-go").await?, ordinary);

    // Pinned once more, and let go again within the day.
    application.pin(&["let-go"], None, false).await?;
    assert_eq!(application.materialize().await?, 1);
    let kept = application.kept("let-go").await?;
    assert_eq!(kept, [(FOR_GOOD, true); 2]);
    application.unpin("let-go").await?;
    assert_eq!(application.reconcile(usize::MAX).await?, 1);
    application
        .wait_until_deleted("let-go", "isPinnedCopy")
        .await?;
    assert_eq!(application.kept("let-go").await?, ordinary);
    Ok(())
}

/// A pin copies what would go before it ends. One that has ended copies nothing and is removed.
#[tokio::test]
async fn a_new_pin_copies_a_recording_that_would_go_before_it_ends() -> TestResult {
    let Some(application) = Application::new().await? else {
        return Ok(());
    };
    let now = Utc::now().timestamp();
    let recorded = Rows {
        is_pinned_copy: false,
        version: 1,
        kept_until: now + 30 * DAY,
    };
    let pins = [
        ("ended", Some(now - DAY), (recorded.kept_until, false)),
        ("for-good", None, (FOR_GOOD, true)),
        ("longer", Some(now + 90 * DAY), (now + 91 * DAY, true)),
        ("shorter", Some(now + DAY), (recorded.kept_until, false)),
    ];
    for (session, end, _) in pins {
        application.headers(&[session], recorded).await?;
        application.chunks(&[session], 0..2, recorded).await?;
        application.pin(&[session], end, false).await?;
    }

    assert_eq!(application.materialize().await?, 3);
    assert_eq!(application.reconcile(usize::MAX).await?, 0);
    for (session, _, kept) in pins {
        assert_eq!(application.kept(session).await?, [kept; 3], "{session}");
    }
    let copied = ["for-good", "longer", "shorter"].map(|session| (session.to_string(), true));
    assert_eq!(application.pins().await?, copied);
    Ok(())
}

/// An erasure that begins while a pinned recording is copied does not see the copies: the job
/// that made them deletes them, and the pin.
#[tokio::test]
async fn a_recording_that_is_erased_while_it_is_copied_is_deleted() -> TestResult {
    let Some(application) = Application::new().await? else {
        return Ok(());
    };
    let rows = |is_pinned_copy, version| Rows {
        is_pinned_copy,
        version,
        kept_until: Utc::now().timestamp() + 30 * DAY,
    };
    for (session, is_copied) in [("new", false), ("copied", true)] {
        application.headers(&[session], rows(is_copied, 2)).await?;
        application
            .chunks(&[session], 0..2, rows(is_copied, 2))
            .await?;
        application.pin(&[session], None, is_copied).await?;
        *application.notes.erased_next.lock() = Some(session.to_string());
        let done = if is_copied {
            application.reconcile(usize::MAX).await?
        } else {
            application.materialize().await?
        };
        assert_eq!(done, 0, "{session}");
        assert!(application.pins().await?.is_empty(), "{session}");
        application.wait_until_deleted(session, "true").await?;
    }
    Ok(())
}

/// 3,000 sessions are pinned and wait for their copy to be finished. The three that nobody has
/// pinned any more are found among them by the first run.
#[tokio::test]
async fn an_unpinned_session_is_found_among_thousands_that_are_pinned() -> TestResult {
    let Some(application) = Application::new().await? else {
        return Ok(());
    };
    let pinned: Vec<String> = (1..=3_000).map(|n| format!("pinned-{n}")).collect();
    let pinned: Vec<&str> = pinned.iter().map(String::as_str).collect();
    let gone = ["gone-1", "of-nobody", "zero-pins"];
    application.recorded(&pinned).await?;
    application.recorded(&gone).await?;
    application.pin(&pinned, None, false).await?;

    assert_eq!(application.reconcile(usize::MAX).await?, 3);
    assert_eq!(application.back_to_normal().await?, gone);
    Ok(())
}

/// Runs that have time for two sessions each: every one begins behind the last of the one before.
#[tokio::test]
async fn a_run_whose_time_is_up_is_carried_on_by_the_next() -> TestResult {
    let Some(application) = Application::new().await? else {
        return Ok(());
    };
    let sessions = ["a", "b", "c", "d", "e"];
    application.recorded(&sessions).await?;

    for (reverted, so_far) in [(2, 2), (2, 4), (1, 5)] {
        assert_eq!(application.reconcile(2).await?, reverted);
        assert_eq!(application.back_to_normal().await?, sessions[..so_far]);
    }
    Ok(())
}
