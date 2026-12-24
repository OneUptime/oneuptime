//! Scheduled runs where the server's clock and PostgreSQL's differ: they are queued and run when
//! they are due by PostgreSQL's, once, whatever the servers' own clocks say (#17522).
//!
//! It is PostgreSQL's clock that is set off here: the server's is this machine's.

use crate::support::{
    backend_on, booted, config, drive, eventually, quick, runtime, runtime_on, schedule, Fallible,
    Probe, TestResult, WITHIN,
};
use chrono::{DateTime, TimeDelta, Utc};
use ou_testkit::CapturedLog;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::PgQueueBackend;
use serde_json::json;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

/// Sets the clock of `pool`'s database `ahead` seconds ahead of this machine's.
async fn set_clock(pool: &PgPool, ahead: i64) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "CREATE OR REPLACE FUNCTION public.now() RETURNS timestamptz LANGUAGE sql STABLE
         AS $$ SELECT pg_catalog.now() + INTERVAL '{ahead} seconds' $$"
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// A database of the test's own that holds the queue's tables and whose clock is `ahead` seconds
/// ahead of this machine's; `None` to skip.
async fn queue_db_ahead(ahead: i64) -> Fallible<Option<(TestPgDatabase, PgPool)>> {
    let Some(db) = TestPgDatabase::create_empty().await? else {
        return Ok(None);
    };
    let pool = db.connect().await?;
    set_clock(&pool, ahead).await?;
    // Every connection made after this finds that function before PostgreSQL's own.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "ALTER DATABASE {} SET search_path = public, pg_catalog",
        ou_testkit::quote_pg_ident(db.name())
    )))
    .execute(&pool)
    .await?;
    pool.close().await;
    let pool = db.connect().await?;
    PgQueueBackend::new(pool.clone()).ensure_schema().await?;
    Ok(Some((db, pool)))
}

/// Whether a run of `job_name` was queued for its next time as the database's clock saw it, at
/// most `period` seconds ahead, and has `status` by now.
async fn queued_for_its_time(
    pool: &PgPool,
    job_name: &str,
    period: f64,
    status: &str,
) -> Fallible<bool> {
    let runs: Vec<(bool, bool, String)> = sqlx::query_as(
        r#"SELECT "available_at" > "created_at",
                  "available_at" > "created_at" + make_interval(secs => $2), "status"
           FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#,
    )
    .bind(job_name)
    .bind(period)
    .fetch_all(pool)
    .await?;
    if runs.iter().any(|(_, too_far_ahead, _)| *too_far_ahead) {
        return Err(format!("{job_name} is queued for a later time than its next").into());
    }
    Ok(runs
        .iter()
        .any(|(ahead, _, run_status)| *ahead && run_status == status))
}

/// The due time of each run of `probe`, in the order they ran.
fn due_times(probe: &Probe) -> Fallible<Vec<DateTime<Utc>>> {
    let payloads = probe.payloads();
    let mut times = Vec::new();
    for payload in &payloads {
        let due = payload["dueAt"].as_str().ok_or("a due time")?;
        times.push(DateTime::parse_from_rfc3339(due)?.to_utc());
    }
    Ok(times)
}

/// How far off each server that said so found its clock: seconds behind PostgreSQL's, less than
/// zero when ahead of it, the least first.
fn said_of_clocks(log: &CapturedLog) -> Fallible<Vec<i64>> {
    let mut said = Vec::new();
    for line in log.lines() {
        let Some((_, clock)) = line.split_once("This server's clock is ") else {
            continue;
        };
        let (seconds, side) = clock.split_once(" seconds ").ok_or("how far off")?;
        let is_behind = side.starts_with("behind PostgreSQL's.");
        assert!(
            is_behind || side.starts_with("ahead of PostgreSQL's."),
            "{line}"
        );
        let seconds: i64 = seconds.parse()?;
        said.push(if is_behind { seconds } else { -seconds });
    }
    said.sort_unstable();
    Ok(said)
}

/// A server whose clock is `behind` seconds behind that of `pool`'s database runs a job of every
/// second and one of every ten when they are due, and has the next run of one of every minute
/// queued for its time.
async fn runs_when_due(behind: i64, pool: &PgPool) -> TestResult {
    let runtime = runtime_on(pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let jobs = [
        ("Test:EverySecond", "* * * * * *", 1.0, "completed"),
        ("Test:EveryTenSeconds", "*/10 * * * * *", 10.0, "completed"),
        ("Test:EveryMinute", "* * * * *", 60.0, "queued"),
    ];
    for (job_name, spec, ..) in jobs {
        schedule(&runtime, job_name, spec, Probe::new());
    }
    let driving = drive(&runtime, quick());
    for (job_name, _, period, status) in jobs {
        let what = format!("{job_name} {status} for its time, {behind} s behind");
        eventually(&what, WITHIN, || {
            queued_for_its_time(pool, job_name, period, status)
        })
        .await?;
    }
    driving.stop(WITHIN).await?;
    Ok(())
}

/// Servers up to ten minutes behind PostgreSQL's clock and ahead of it: each runs its jobs when
/// they are due, and says once in the log how far off its clock is.
#[tokio::test]
async fn jobs_run_when_they_are_due_however_far_off_the_servers_clock_is() -> TestResult {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let mut databases = Vec::new();
    for behind in [-600, -300, -60, -5, 5, 60, 120, 600] {
        databases.push((behind, ou_testkit::or_skip!(queue_db_ahead(behind).await?)));
    }
    let servers = databases
        .iter()
        .map(|(behind, (_, pool))| runs_when_due(*behind, pool));
    futures::future::try_join_all(servers).await?;

    let said = said_of_clocks(&log)?;
    assert_eq!(said.len(), databases.len(), "{said:?}");
    for ((behind, _), said) in databases.iter().zip(&said) {
        // The slower the answer, the less of it is proven.
        let (far, said_far) = (behind.abs(), said.abs());
        assert_eq!(said.signum(), behind.signum(), "{behind}: {said}");
        assert!(said_far <= far && said_far * 3 > far, "{behind}: {said}");
    }
    Ok(())
}

/// Two servers, one a minute behind the other: each run is queued and run once, and none is made
/// up for the minute between their clocks.
#[tokio::test]
async fn servers_whose_clocks_differ_run_each_run_once() -> TestResult {
    let log = CapturedLog::default();
    let _listening = log.listen();
    let (_db, pool) = ou_testkit::or_skip!(queue_db_ahead(0).await?);
    let started: DateTime<Utc> = sqlx::query_scalar("SELECT NOW()").fetch_one(&pool).await?;
    let probe = Probe::new();
    let mut servers = Vec::new();
    for (worker, behind) in [("worker-a", 0), ("worker-b", 60)] {
        let clock = Arc::new(move || Utc::now() - TimeDelta::seconds(behind));
        let runtime = Arc::new(runtime(&pool, config(worker, &[])).with_clock(clock));
        booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
        schedule(
            &runtime,
            "Test:EverySecond",
            "* * * * * *",
            Arc::clone(&probe),
        );
        servers.push(drive(&runtime, quick()));
    }
    eventually("run it four times", WITHIN, || async {
        Ok(probe.runs() >= 4)
    })
    .await?;
    for server in servers {
        server.stop(WITHIN).await?;
    }

    let ran = due_times(&probe)?;
    let times: BTreeSet<_> = ran.iter().collect();
    assert_eq!(times.len(), ran.len(), "{ran:?}");
    assert!(ran.iter().all(|due| *due > started), "{started}: {ran:?}");
    let said = said_of_clocks(&log)?;
    assert!(
        matches!(said[..], [behind] if behind > 30 && behind <= 60),
        "{said:?}"
    );
    Ok(())
}

/// PostgreSQL's clock was ten minutes ahead and is set right: jobs run by the time it says now,
/// not ten minutes later when the runs queued before fall due.
#[tokio::test]
async fn jobs_go_on_when_the_databases_clock_is_set_back() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db_ahead(600).await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::new();
    schedule(
        &runtime,
        "Test:EverySecond",
        "* * * * * *",
        Arc::clone(&probe),
    );
    let driving = drive(&runtime, quick());
    eventually("run it", WITHIN, || async { Ok(probe.runs() >= 1) }).await?;

    set_clock(&pool, 0).await?;
    let set_at: DateTime<Utc> = sqlx::query_scalar("SELECT NOW()").fetch_one(&pool).await?;
    eventually("run it by the clock set right", WITHIN, || async {
        let due = due_times(&probe)?;
        Ok(due.iter().any(|due| *due < set_at + TimeDelta::minutes(5)))
    })
    .await?;
    driving.stop(WITHIN).await?;
    Ok(())
}

/// A job queued for a while later is looked for when it is due, not only at the next look around,
/// also by a server whose clock is a minute behind.
#[tokio::test]
async fn a_job_held_back_is_taken_when_it_is_due() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db_ahead(60).await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:HeldBack", Some(30_000), probe.handler());
    let driving = drive(&runtime, quick());
    let mut job = ou_jobs::EnqueueJob::new(
        "WorkerNotifications",
        json!({ "jobName": "Test:HeldBack", "data": {} }),
    );
    job.delay = Duration::from_secs(1);
    // A loaded machine can be late with one, but not with each of many.
    eventually("take one within two seconds", WITHIN * 2, || async {
        let ran = probe.runs();
        let id = backend_on(&pool).enqueue(&job).await?.ok_or("queued")?;
        eventually("take it", WITHIN, || async { Ok(probe.runs() > ran) }).await?;
        let in_time: bool = sqlx::query_scalar(
            r#"SELECT "processed_at" < "available_at" + INTERVAL '2 seconds'
               FROM "ou_jobs" WHERE "id" = $1"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        Ok(in_time)
    })
    .await?;
    driving.stop(WITHIN).await?;
    Ok(())
}
