//! Real PostgreSQL proof for client-side statement timeout + `pg_cancel_backend`
//! + connection closure (`CancelOnTimeoutPool`, `#15434`).

use ou_db_pg::{CancelOnTimeoutPool, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::future::{poll_fn, Future};
use std::pin::pin;
use std::task::Poll;
use std::time::{Duration, Instant};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LIMIT: Duration = Duration::from_secs(2);
const SOON: Duration = Duration::from_secs(20);

/// The process that serves the statement which asks for it.
async fn backend_pid(timed: &CancelOnTimeoutPool) -> Result<i32, sqlx::Error> {
    timed
        .execute_with(|conn| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT pg_catalog.pg_backend_pid()")
                    .fetch_one(conn)
                    .await
            })
        })
        .await
}

/// Goes away from `beginning` at the worst moment: PostgreSQL has begun the transaction in its
/// process `pid`, and nobody has heard of it yet.
async fn go_away_once_begun<T>(
    beginning: impl Future<Output = T>,
    watch: &PgPool,
    pid: i32,
) -> TestResult {
    let mut beginning = pin!(beginning);
    let give_up_at = Instant::now() + SOON;
    while Instant::now() < give_up_at {
        let is_there =
            poll_fn(|context| Poll::Ready(beginning.as_mut().poll(context).is_ready())).await;
        if is_there {
            return Err("the transaction was there before anybody could go away".into());
        }
        // PostgreSQL has a second for what was just sent, and nobody reads its answer.
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let is_begun = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                                 WHERE pid = $1 AND state = 'idle in transaction')",
            )
            .bind(pid)
            .fetch_one(watch)
            .await?;
            if is_begun {
                return Ok(());
            }
        }
    }
    Err("no transaction was begun".into())
}

/// A request whose client goes away, or a job whose time is over, can end while its transaction
/// begins. What others write over the same connection later is no part of that transaction.
#[tokio::test]
async fn a_transaction_whose_caller_goes_away_while_it_begins_is_handed_to_nobody_else(
) -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let watch = PgPool::connect(db.url()).await?;
    sqlx::query("CREATE TABLE written_later (id INT PRIMARY KEY)")
        .execute(&watch)
        .await?;

    // With a limit for each statement, without one, and on the pool itself.
    for (id, limit, is_on_the_pool) in [(1, Some(LIMIT), false), (2, None, false), (3, None, true)]
    {
        // One connection: whoever comes next gets the one the transaction was begun on.
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(db.url())
            .await?;
        let timed = CancelOnTimeoutPool::new(pool.clone(), limit);
        let pid = backend_pid(&timed).await?;
        if is_on_the_pool {
            go_away_once_begun(pool.begin(), &watch, pid).await?;
        } else {
            go_away_once_begun(timed.begin(), &watch, pid).await?;
        }
        timed
            .execute_with(|conn| {
                Box::pin(async move {
                    sqlx::query("INSERT INTO written_later (id) VALUES ($1)")
                        .bind(id)
                        .execute(conn)
                        .await
                        .map(|_| ())
                })
            })
            .await?;
        let is_seen: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM written_later WHERE id = $1)")
                .bind(id)
                .fetch_one(&watch)
                .await?;
        assert!(is_seen, "row {id} was written, and nobody else sees it");
    }
    Ok(())
}

#[tokio::test]
async fn statement_outrunning_query_timeout_is_cancelled_on_postgres_and_closes_connection(
) -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    // No server-side statement_timeout: simulates a pooler that strips startup parameters.
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect(db.url())
        .await?;
    let timed = CancelOnTimeoutPool::new(pool.clone(), Some(Duration::from_millis(200)));

    // First two fast statements reuse the same connection and ask `pg_backend_pid()` only once.
    let pid_first: i32 = timed
        .execute_with(|conn| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT pg_backend_pid()")
                    .fetch_one(conn)
                    .await
            })
        })
        .await?;
    let pid_second: i32 = timed
        .execute_with(|conn| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT pg_backend_pid()")
                    .fetch_one(conn)
                    .await
            })
        })
        .await?;
    assert_eq!(pid_first, pid_second);
    assert_eq!(
        timed.pid_lookups(),
        1,
        "pg_backend_pid() must be asked once per connection"
    );

    // Run a 10-second statement past the 200 ms client timeout.
    let started = Instant::now();
    let slow = timed
        .execute_with(|conn| {
            Box::pin(async move {
                sqlx::query("SELECT pg_sleep(10)").execute(conn).await?;
                Ok(())
            })
        })
        .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "timed-out statement should cancel promptly, took {elapsed:?}"
    );
    let err = slow.err().ok_or("expected pg_sleep(10) to be cancelled")?;
    let sqlstate = err
        .as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.to_string());
    assert_eq!(
        sqlstate.as_deref(),
        Some("57014"),
        "expected PostgreSQL query_canceled (57014), got: {err}"
    );

    // The timed-out connection must have been closed, so the next query gets a new backend PID.
    let pid_after: i32 = timed
        .execute_with(|conn| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT pg_backend_pid()")
                    .fetch_one(conn)
                    .await
            })
        })
        .await?;
    assert_ne!(
        pid_after, pid_first,
        "timed-out connection must be closed and never returned to the pool"
    );

    // Confirm no lingering pg_sleep query remains active on the cancelled backend.
    let lingering: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_stat_activity WHERE pid = $1 AND state = 'active' AND query LIKE '%pg_sleep%'",
    )
    .bind(pid_first)
    .fetch_one(&pool)
    .await?;
    assert_eq!(lingering, 0, "cancelled backend must not keep running");

    // Pool closure must complete promptly even while `timed` is still in scope (`close_event`).
    tokio::time::timeout(Duration::from_secs(3), pool.close()).await?;
    drop(timed);
    Ok(())
}

#[tokio::test]
async fn transaction_statement_timeout_cancels_rolls_back_and_refuses_further_statements(
) -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect(db.url())
        .await?;
    sqlx::query("CREATE TABLE timeout_tx_test (id INT PRIMARY KEY)")
        .execute(&pool)
        .await?;

    let timed = CancelOnTimeoutPool::new(pool.clone(), Some(Duration::from_millis(200)));
    let mut tx = timed.begin().await?;
    tx.run(|conn| {
        Box::pin(async move {
            sqlx::query("INSERT INTO timeout_tx_test (id) VALUES (42)")
                .execute(conn)
                .await
                .map(|_| ())
        })
    })
    .await?;

    // Outrun query timeout inside the open transaction.
    let slow = tx
        .run(|conn| {
            Box::pin(async move {
                sqlx::query("SELECT pg_sleep(10)")
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .await;
    let err = slow.err().ok_or("expected transaction query to cancel")?;
    let sqlstate = err
        .as_database_error()
        .and_then(|e| e.code())
        .map(|c| c.to_string());
    assert_eq!(sqlstate.as_deref(), Some("57014"), "got: {err}");

    // Any subsequent statement on the poisoned transaction is refused without being sent.
    let after = tx
        .run(|conn| {
            Box::pin(async move {
                sqlx::query("INSERT INTO timeout_tx_test (id) VALUES (99)")
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .await;
    let after_err = after
        .err()
        .ok_or("expected poisoned transaction to refuse further statements")?;
    assert!(
        after_err.to_string().contains("statement was not sent"),
        "got: {after_err}"
    );
    drop(tx);

    // Because the timed-out connection closed, PostgreSQL rolled back row 42 automatically.
    let committed_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM timeout_tx_test")
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        committed_rows, 0,
        "closing timed-out connection must roll back its open transaction"
    );

    tokio::time::timeout(Duration::from_secs(3), pool.close()).await?;
    drop(timed);
    Ok(())
}

#[tokio::test]
async fn disabled_query_timeout_allows_queries_to_finish() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(db.url())
        .await?;
    let timed = CancelOnTimeoutPool::new(pool.clone(), None);
    let answer: i32 = timed
        .execute_with(|conn| {
            Box::pin(async move {
                sqlx::query_scalar("SELECT (pg_sleep(0.25) IS NOT NULL)::int")
                    .fetch_one(conn)
                    .await
            })
        })
        .await?;
    assert_eq!(answer, 1);
    assert_eq!(
        timed.pid_lookups(),
        0,
        "disabled timeout incurs zero pg_backend_pid() overhead"
    );

    // SqlxPgExecutor inherits and overrides query_timeout cleanly.
    let executor = SqlxPgExecutor::new(pool.clone(), None)
        .with_query_timeout(Some(Duration::from_millis(500)));
    assert_eq!(
        executor.timed_pool().effective_query_timeout(),
        Some(Duration::from_millis(500))
    );

    tokio::time::timeout(Duration::from_secs(3), pool.close()).await?;
    drop(executor);
    drop(timed);
    Ok(())
}

/// REGRESSION: Many distinct `CancelOnTimeoutPool` wrappers sharing one small
/// `PgPool` (such as `PgAuthResolver` + multiple `SqlxPgExecutor` instances in
/// `ou-app`) must never collectively hoard all pool slots and starve direct
/// `&pool` callers with `PoolTimedOut`.
#[tokio::test]
async fn many_wrappers_sharing_one_pool_never_starve_direct_pool_callers() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(Duration::from_secs(2))
        .connect(db.url())
        .await?;

    // Eight independent wrappers all share the same 5-connection pool.
    let wrappers: Vec<CancelOnTimeoutPool> = (0..8)
        .map(|_| CancelOnTimeoutPool::new(pool.clone(), Some(Duration::from_secs(5))))
        .collect();
    for wrapper in &wrappers {
        let one: i32 = wrapper
            .execute_with(|conn| {
                Box::pin(async move { sqlx::query_scalar("SELECT 1").fetch_one(conn).await })
            })
            .await?;
        assert_eq!(one, 1);
    }

    // Even before the idle hold TTL expires, direct `&pool` callers can acquire
    // all 5 connections simultaneously: the pool-wide cap leaves headroom right
    // away, and the active reaper yields the remaining cached idle connections
    // under pressure within ~100 ms.
    let mut held = Vec::new();
    for _ in 0..5 {
        let mut conn = pool.acquire().await?;
        let one: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&mut *conn).await?;
        assert_eq!(one, 1);
        held.push(conn);
    }
    drop(held);

    tokio::time::timeout(Duration::from_secs(3), pool.close()).await?;
    drop(wrappers);
    Ok(())
}

/// REGRESSION: Connections cached in `CancelOnTimeoutPool::idle` are actively
/// returned to `PgPool` once `LOCAL_IDLE_HOLD_MAX` elapses even when that
/// wrapper is never called again.
#[tokio::test]
async fn idle_cached_connections_are_actively_reaped_without_further_calls() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .acquire_timeout(Duration::from_secs(2))
        .connect(db.url())
        .await?;
    let timed = CancelOnTimeoutPool::new(pool.clone(), Some(Duration::from_secs(5)));

    let one: i32 = timed
        .execute_with(|conn| {
            Box::pin(async move { sqlx::query_scalar("SELECT 1").fetch_one(conn).await })
        })
        .await?;
    assert_eq!(one, 1);

    // Wait past the 2-second idle hold window without touching `timed` again;
    // the reaper must return the connection to `PgPool` (`num_idle == size`).
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        if pool.size() as usize == pool.num_idle() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        pool.size() as usize,
        pool.num_idle(),
        "reaper must return locally cached idle connections to PgPool"
    );

    tokio::time::timeout(Duration::from_secs(3), pool.close()).await?;
    drop(timed);
    Ok(())
}
