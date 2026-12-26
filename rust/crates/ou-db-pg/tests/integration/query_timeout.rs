//! What the services' connections do (`CancelOnTimeoutPool`) with a statement that takes too
//! long (#15434) and with a connection that died, on a real PostgreSQL.

use ou_db_pg::{CancelOnTimeoutPool, SqlxPgExecutor};
use ou_testkit::{SilentRelay, TestPgDatabase};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Wake, Waker};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How long a statement may take here.
const LIMIT: Duration = Duration::from_secs(2);

/// Longer than anything here may take: the limit, what comes after it, and a busy machine.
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

async fn sleep_for_a_minute(timed: &CancelOnTimeoutPool) -> Result<(), sqlx::Error> {
    timed
        .execute_with(|conn| {
            Box::pin(async move {
                sqlx::query("SELECT pg_sleep(60)")
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .await
}

fn sqlstate(error: &sqlx::Error) -> Option<String> {
    let code = error.as_database_error()?.code()?;
    Some(code.into_owned())
}

/// Waits until `question` is answered with true.
async fn until(pool: &PgPool, question: &'static str, pid: i32) -> TestResult {
    let give_up_at = Instant::now() + SOON;
    while !sqlx::query_scalar::<_, bool>(question)
        .bind(pid)
        .fetch_one(pool)
        .await?
    {
        if Instant::now() > give_up_at {
            return Err(format!("not so: {question}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// Waits until all of `pool`'s connections are idle.
async fn until_idle(pool: &PgPool) -> TestResult {
    let give_up_at = Instant::now() + SOON;
    while pool.size() == 0 || pool.size() as usize != pool.num_idle() {
        if Instant::now() > give_up_at {
            return Err("a connection did not come back".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

const IS_GONE: &str = "SELECT NOT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1)";

#[tokio::test]
async fn statement_outrunning_query_timeout_is_cancelled_on_postgres_and_closes_connection(
) -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    // No server-side statement_timeout: simulates a pooler that strips startup parameters.
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect(db.url())
        .await?;
    let timed = CancelOnTimeoutPool::new(pool.clone(), Some(LIMIT));

    // Two fast statements after each other run on the same connection.
    let pid_first = backend_pid(&timed).await?;
    assert_eq!(backend_pid(&timed).await?, pid_first);

    let started = Instant::now();
    let error = sleep_for_a_minute(&timed)
        .await
        .err()
        .ok_or("the statement was not stopped")?;
    assert!(started.elapsed() < SOON, "{:?}", started.elapsed());
    assert_eq!(sqlstate(&error).as_deref(), Some("57014"), "{error}");

    // Its connection is closed, and the next statement gets another one.
    assert_ne!(backend_pid(&timed).await?, pid_first);
    until(&pool, IS_GONE, pid_first).await?;

    // Pool closure must complete promptly even while `timed` is still in scope (`close_event`).
    tokio::time::timeout(Duration::from_secs(3), pool.close()).await?;
    drop(timed);
    Ok(())
}

/// Behind a pooler that lends its connections by transaction, a connection's statements run in
/// whichever process is free: the one it was told of a moment ago may work for somebody else.
#[tokio::test]
async fn behind_a_pooler_only_the_statement_that_takes_too_long_is_stopped() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let somebody = PgPoolOptions::new()
        .max_connections(1)
        .connect(db.url())
        .await?;
    // Whoever asks which process serves it is told of somebody else's.
    sqlx::raw_sql("CREATE SCHEMA pooler; CREATE TABLE pooler.served AS SELECT pg_backend_pid() pid; CREATE FUNCTION pooler.pg_backend_pid() RETURNS int LANGUAGE sql AS 'SELECT pid FROM pooler.served'")
        .execute(&somebody)
        .await?;
    let pooled: PgConnectOptions = db.url().parse()?;
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .connect_with(pooled.options([("search_path", "pooler,pg_catalog,public")]))
        .await?;
    let timed = CancelOnTimeoutPool::new(pool.clone(), Some(LIMIT));
    let pid = backend_pid(&timed).await?;

    let theirs = tokio::spawn(async move {
        sqlx::query("SELECT pg_sleep(5)")
            .execute(&somebody)
            .await
            .map(|_| ())
    });
    let error = sleep_for_a_minute(&timed)
        .await
        .err()
        .ok_or("the statement was not stopped")?;
    theirs.await??;
    assert_eq!(sqlstate(&error).as_deref(), Some("57014"), "{error}");
    until(&pool, IS_GONE, pid).await?;
    Ok(())
}

/// PostgreSQL was restarted, or its machine is gone. sqlx's `try_acquire` lends an idle
/// connection without a test, so whoever got a dead one failed.
#[tokio::test]
async fn a_connection_that_died_while_it_was_idle_fails_no_statement() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let direct = db.connect().await?;
    let relay = SilentRelay::start(db.url()).await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .answer_within(Some(LIMIT))
        .connect_lazy(relay.url())?;
    let timed = CancelOnTimeoutPool::new(pool.clone(), Some(LIMIT));

    let closed = backend_pid(&timed).await?;
    until_idle(&pool).await?;
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(closed)
        .execute(&direct)
        .await?;
    until(&direct, IS_GONE, closed).await?;
    let silent = backend_pid(&timed).await?;
    assert_ne!(silent, closed);

    until_idle(&pool).await?;
    relay.fall_silent();
    assert_ne!(backend_pid(&timed).await?, silent);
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

    let timed = CancelOnTimeoutPool::new(pool.clone(), Some(LIMIT));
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
                sqlx::query("SELECT pg_sleep(60)")
                    .execute(conn)
                    .await
                    .map(|_| ())
            })
        })
        .await;
    let err = slow.err().ok_or("expected transaction query to cancel")?;
    assert_eq!(sqlstate(&err).as_deref(), Some("57014"), "got: {err}");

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

    // Whoever goes away in the middle of a statement leaves no open transaction behind.
    let mut left = timed.begin().await?;
    let pid = left
        .run(|conn| {
            Box::pin(async move {
                sqlx::query_scalar(
                    "INSERT INTO timeout_tx_test (id) VALUES (7) RETURNING pg_backend_pid()",
                )
                .fetch_one(conn)
                .await
            })
        })
        .await?;
    let statement = left.run(|conn| {
        Box::pin(async move {
            sqlx::query("SELECT pg_sleep(1)")
                .execute(conn)
                .await
                .map(|_| ())
        })
    });
    let went_away = tokio::time::timeout(Duration::from_millis(100), statement).await;
    assert!(went_away.is_err());
    drop(left);
    until(&pool, IS_GONE, pid).await?;

    tokio::time::timeout(Duration::from_secs(3), pool.close()).await?;
    drop(timed);
    Ok(())
}

/// Whether what is polled by hand was woken.
struct Woken(Notify);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.notify_one();
    }
}

/// Goes away from `beginning` at the worst moment: PostgreSQL has begun the transaction in its
/// process `pid`, and nobody has heard of it yet. `false` when its answer was read before anybody
/// saw that it had begun.
async fn go_away_once_begun<T>(
    beginning: impl Future<Output = T>,
    watch: &PgPool,
    pid: i32,
) -> Result<bool, Box<dyn std::error::Error>> {
    let mut beginning = pin!(beginning);
    let woken = Arc::new(Woken(Notify::new()));
    let waker = Waker::from(Arc::clone(&woken));
    while beginning
        .as_mut()
        .poll(&mut Context::from_waker(&waker))
        .is_pending()
    {
        // An answer wakes it, and nobody has read that yet. PostgreSQL says what it does before
        // it answers.
        tokio::time::timeout(SOON, woken.0.notified())
            .await
            .map_err(|_| "no transaction was begun")?;
        let is_begun = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                             WHERE pid = $1 AND state = 'idle in transaction')",
        )
        .bind(pid)
        .fetch_one(watch)
        .await?;
        if is_begun {
            return Ok(true);
        }
    }
    Ok(false)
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
        let mut has_gone_away = false;
        for _ in 0..50 {
            let pid = backend_pid(&timed).await?;
            has_gone_away = if is_on_the_pool {
                go_away_once_begun(pool.begin(), &watch, pid).await?
            } else {
                go_away_once_begun(timed.begin(), &watch, pid).await?
            };
            if has_gone_away {
                break;
            }
        }
        assert!(
            has_gone_away,
            "every transaction was there before anybody could go away"
        );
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
