//! A session that is no longer pinned goes back to its normal retention, however many others
//! have a pinned copy and however short a run is.

use super::*;
use crate::execution::{CronRunReport, DeadlineReason};
use crate::rotation::CURSOR_NAMESPACE;
use ou_cache::{CacheError, CacheScript, LocalCacheBackend, ScriptAnswer};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use parking_lot::Mutex;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Keeps what the job notes, and ends its run with the session a test says.
struct Notes {
    cache: LocalCacheBackend,
    run: Mutex<(JobDeadline, usize)>,
}

impl Notes {
    fn new() -> Self {
        Self {
            cache: LocalCacheBackend::new(10_000),
            run: Mutex::new((JobDeadline::none(), usize::MAX)),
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
        self.cache.run_script(script, keys, args).await
    }
}

/// An application whose sessions have a pinned copy.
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

    /// Stores the chunks of `sessions` as they were recorded, and the header of their pinned
    /// copy.
    async fn recorded(&self, sessions: &[String]) -> TestResult {
        let started = ou_db_ch::format_clickhouse_datetime64(Utc::now() - ChronoDuration::days(1));
        let of_session = |session: &String| {
            json!({
                "projectId": self.id, "rumApplicationId": self.id, "sessionId": session,
                "version": 1, "retentionDate": "2099-01-01 00:00:00",
            })
        };
        let (mut headers, mut chunks) = (String::new(), String::new());
        for session in sessions {
            let mut header = of_session(session);
            header["startTime"] = json!(started);
            header["endTime"] = json!(started);
            header["isFinalized"] = json!(true);
            header["isPinnedCopy"] = json!(true);
            headers += &format!("{header}\n");
            let mut chunk = of_session(session);
            chunk["tabId"] = json!("a");
            chunks += &format!("{chunk}\n");
        }
        for (table, rows) in [("RumSessionV1", headers), ("RumSessionChunkV1", chunks)] {
            self.ch
                .insert_json_each_row_bytes(table, rows.as_bytes())
                .await?;
        }
        Ok(())
    }

    /// Lets the job run for so many sessions, or as long as it wants.
    async fn reconcile(&self, sessions: usize) -> TestResult<u64> {
        let mut deps = test_deps(self.pool.clone()).with_clickhouse(self.ch.clone());
        deps.cache = self.notes.clone();
        let report = CronRunReport::new();
        let time = self.notes.time_for(sessions);
        let done = reconcile_pinned_copies(&deps, &time, &report).await?;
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
}

/// 3,000 sessions are pinned and wait for their copy to be finished. The three that nobody has
/// pinned any more are found among them by the first run.
#[tokio::test]
async fn an_unpinned_session_is_found_among_thousands_that_are_pinned() -> TestResult {
    let Some(application) = Application::new().await? else {
        return Ok(());
    };
    let pinned: Vec<String> = (1..=3_000).map(|n| format!("pinned-{n}")).collect();
    let gone = ["gone-1", "of-nobody", "zero-pins"].map(String::from);
    application.recorded(&pinned).await?;
    application.recorded(&gone).await?;
    sqlx::query(
        r#"INSERT INTO "RumSessionPin" (version, "projectId", "rumApplicationId", "sessionId")
           SELECT 1, $1, $1, session FROM unnest($2::text[]) session"#,
    )
    .bind(application.id)
    .bind(&pinned)
    .execute(&application.pool)
    .await?;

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
    let sessions = ["a", "b", "c", "d", "e"].map(String::from);
    application.recorded(&sessions).await?;

    for (reverted, so_far) in [(2, 2), (2, 4), (1, 5)] {
        assert_eq!(application.reconcile(2).await?, reverted);
        assert_eq!(application.back_to_normal().await?, sessions[..so_far]);
    }
    Ok(())
}
