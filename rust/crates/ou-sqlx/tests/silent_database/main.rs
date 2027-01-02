//! What a pool does when PostgreSQL falls silent without closing its connections (#17633), and
//! that everything else is as with sqlx itself.

use futures::TryStreamExt;
use ou_sqlx as sqlx;
use ou_testkit::{or_skip, SilentRelay, TestPgDatabase};
use sqlx::postgres::{PgListener, PgPoolOptions};
use sqlx::{Connection, PgPool};
use std::future::Future;
use std::time::{Duration, Instant};
use tokio::time::{sleep, timeout};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// How long PostgreSQL has for an answer here.
const LIMIT: Duration = Duration::from_secs(1);

/// Longer than anything here may take: the limit, what comes after it, and a busy machine.
const SOON: Duration = Duration::from_secs(8);

fn limited(connections: u32) -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(connections)
        .acquire_timeout(SOON)
        .answer_within(Some(LIMIT))
}

fn is_read_timeout<T>(answer: &Result<T, sqlx::Error>) -> bool {
    matches!(answer, Err(sqlx::Error::Io(error))
        if error.kind() == std::io::ErrorKind::TimedOut
            && error.to_string() == sqlx::QUERY_READ_TIMEOUT_MESSAGE)
}

async fn backend_pid(connection: &mut sqlx::PgConnection) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(connection)
        .await
}

async fn one(pool: &PgPool) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar("SELECT 1").fetch_one(pool).await
}

/// Waits until `is_so`, for as long as [`SOON`].
async fn until<F: Future<Output = Result<bool, sqlx::Error>>>(
    mut is_so: impl FnMut() -> F,
) -> TestResult {
    let give_up_at = Instant::now() + SOON;
    while !is_so().await? {
        if Instant::now() > give_up_at {
            return Err("it did not come to be".into());
        }
        sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// The state #17633 is about: all of a pool's connections wait for answers that never come.
/// They end, and the pool's places are for new connections, on which PostgreSQL answers.
#[tokio::test(flavor = "multi_thread")]
async fn statements_on_silent_connections_end_and_the_next_are_answered() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let relay = SilentRelay::start(db.url()).await?;
    let pool = limited(5).connect_lazy(relay.url())?;
    let waiting: Vec<_> = (0..5)
        .map(|_| {
            let pool = pool.clone();
            tokio::spawn(async move { sqlx::query("SELECT pg_sleep(0.6)").execute(&pool).await })
        })
        .collect();
    until(|| async { Ok(relay.connections() == 5) }).await?;
    sleep(Duration::from_millis(200)).await;
    relay.fall_silent();

    // Asked while every place is taken by a statement that waits.
    assert_eq!(timeout(SOON, one(&pool)).await??, 1);
    for statement in waiting {
        let answer = timeout(SOON, statement).await??;
        assert!(is_read_timeout(&answer), "{answer:?}");
    }
    assert!(relay.connections() > 5, "a new connection was opened");
    until(|| async { Ok(pool.size() as usize == pool.num_idle()) }).await?;
    Ok(())
}

/// Without a limit nothing changes: the statement waits, as with sqlx itself. This is what the
/// scheduler, the escalations and the requests did.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_limit_a_statement_waits_for_ever() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let relay = SilentRelay::start(db.url()).await?;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(LIMIT)
        .connect_lazy(relay.url())?;
    let waiting = {
        let pool = pool.clone();
        tokio::spawn(async move { sqlx::query("SELECT pg_sleep(0.6)").execute(&pool).await })
    };
    until(|| async { Ok(relay.connections() == 1) }).await?;
    sleep(Duration::from_millis(200)).await;
    relay.fall_silent();
    let next = one(&pool).await;
    assert!(matches!(next, Err(sqlx::Error::PoolTimedOut)), "{next:?}");
    sleep(LIMIT * 2).await;
    assert!(!waiting.is_finished());
    waiting.abort();
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transaction_on_a_silent_connection_ends_and_nothing_more_is_asked_on_it() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let relay = SilentRelay::start(db.url()).await?;
    let pool = limited(1).connect_lazy(relay.url())?;
    sqlx::query("CREATE TABLE sent (page int)")
        .execute(&pool)
        .await?;

    let mut transaction = pool.begin().await?;
    sqlx::query("INSERT INTO sent VALUES (1)")
        .execute(&mut *transaction)
        .await?;
    relay.fall_silent();
    let answer = timeout(
        SOON,
        sqlx::query("INSERT INTO sent VALUES (2)").execute(&mut *transaction),
    )
    .await?;
    assert!(is_read_timeout(&answer), "{answer:?}");
    // The next one does not wait for the limit again.
    let asked_at = Instant::now();
    let refused = sqlx::query("INSERT INTO sent VALUES (3)")
        .execute(&mut *transaction)
        .await;
    assert!(refused
        .as_ref()
        .is_err_and(|error| error.to_string().contains("The statement was not sent")));
    assert!(asked_at.elapsed() < LIMIT / 2);
    transaction.rollback().await?;

    let sent: i64 = timeout(
        SOON,
        sqlx::query_scalar("SELECT count(*) FROM sent").fetch_one(&pool),
    )
    .await??;
    assert_eq!(sent, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_commit_without_an_answer_ends() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let relay = SilentRelay::start(db.url()).await?;
    let pool = limited(1).connect_lazy(relay.url())?;
    let mut transaction = pool.begin().await?;
    sqlx::query("CREATE TABLE sent (page int)")
        .execute(&mut *transaction)
        .await?;
    relay.fall_silent();
    let answer = timeout(SOON, transaction.commit()).await?;
    assert!(is_read_timeout(&answer), "{answer:?}");
    let is_there: bool = timeout(
        SOON,
        sqlx::query_scalar("SELECT to_regclass('sent') IS NOT NULL").fetch_one(&pool),
    )
    .await??;
    assert!(!is_there);
    Ok(())
}

/// sqlx tests a connection when it is given back, and waited for that answer for ever: the
/// place in the pool was lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_silent_connection_that_is_given_back_frees_its_place() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let relay = SilentRelay::start(db.url()).await?;
    let pool = limited(1).connect_lazy(relay.url())?;

    // At rest.
    let connection = pool.acquire().await?;
    relay.fall_silent();
    drop(connection);
    assert_eq!(timeout(SOON, one(&pool)).await??, 1);

    // In the middle of a transaction.
    let mut transaction = pool.begin().await?;
    sqlx::query("SELECT 1").execute(&mut *transaction).await?;
    relay.fall_silent();
    drop(transaction);
    assert_eq!(timeout(SOON, one(&pool)).await??, 1);

    // In the middle of a statement whose caller went away.
    let mut connection = pool.acquire().await?;
    let gone = timeout(
        Duration::from_millis(100),
        sqlx::query("SELECT pg_sleep(0.6)").execute(&mut *connection),
    )
    .await;
    assert!(gone.is_err());
    relay.fall_silent();
    drop(connection);
    assert_eq!(timeout(SOON, one(&pool)).await??, 1);

    // Asked to be given back at once, as the health page does.
    let mut connection = pool.acquire().await?;
    relay.fall_silent();
    timeout(SOON, connection.return_to_pool()).await?;
    assert_eq!(timeout(SOON, one(&pool)).await??, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_connection_that_fell_silent_is_replaced() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let relay = SilentRelay::start(db.url()).await?;
    let pool = limited(1).connect(relay.url()).await?;
    until(|| async { Ok(pool.num_idle() == 1) }).await?;
    relay.fall_silent();
    assert_eq!(timeout(SOON, one(&pool)).await??, 1);
    assert_eq!((relay.connections(), pool.size()), (2, 1));

    // Nobody answers a new connection either, until PostgreSQL is back.
    relay.go_dark();
    let nobody = timeout(SOON * 2, one(&pool)).await?;
    assert!(
        matches!(nobody, Err(sqlx::Error::PoolTimedOut)),
        "{nobody:?}"
    );
    relay.answer_new_ones();
    assert_eq!(timeout(SOON, one(&pool)).await??, 1);
    Ok(())
}

/// A statement that is only slow is stopped on the server too: it would hold its locks while
/// nobody waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_past_the_limit_is_stopped_on_the_server() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let pool = limited(2).connect_lazy(db.url())?;
    let mut connection = pool.acquire().await?;
    let pid = backend_pid(&mut connection).await?;
    let asked_at = Instant::now();
    let answer = timeout(
        SOON,
        sqlx::query("SELECT pg_sleep(60), $1::int")
            .bind(7)
            .execute(&mut *connection),
    )
    .await?;
    assert!(asked_at.elapsed() >= LIMIT);
    let stopped = answer
        .as_ref()
        .err()
        .and_then(sqlx::Error::as_database_error)
        .and_then(|error| error.code())
        .is_some_and(|code| code == "57014");
    assert!(stopped, "{answer:?}");
    drop(connection);

    // Its connection is closed, not given back.
    let admin = db.connect().await?;
    until(|| async {
        let is_gone: bool =
            sqlx::query_scalar("SELECT NOT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = $1)")
                .bind(pid)
                .fetch_one(&admin)
                .await?;
        Ok(is_gone)
    })
    .await?;
    assert_ne!(backend_pid(&mut *pool.acquire().await?).await?, pid);
    Ok(())
}

/// Another server that has just asked the same is not cut off with it.
#[tokio::test(flavor = "multi_thread")]
async fn the_same_statement_of_another_server_goes_on() -> TestResult {
    let limit = Duration::from_secs(4);
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let pool = limited(1)
        .answer_within(Some(limit))
        .connect_lazy(db.url())?;
    let another_server = PgPool::connect(db.url()).await?;
    let sleeps = |seconds: f64| {
        sqlx::query_scalar::<_, i32>("SELECT 1 + length(pg_sleep($1)::text)").bind(seconds)
    };
    let (stopped, goes_on) =
        tokio::join!(timeout(limit * 2, sleeps(60.0).fetch_one(&pool)), async {
            sleep(limit - Duration::from_secs(1)).await;
            sleeps(2.5).fetch_one(&another_server).await
        });
    assert!(stopped?.is_err());
    assert_eq!(goes_on?, 1);
    Ok(())
}

/// The limit is for the next answer, not for the whole statement: a long result that keeps
/// coming is not cut off.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_result_that_keeps_coming_has_its_time() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let pool = limited(1).connect_lazy(db.url())?;
    let started_at = Instant::now();
    // Each row is larger than what PostgreSQL collects before it sends it.
    let mut rows = sqlx::query_as::<_, (i32, String)>(
        "SELECT n, repeat('x', 20000) || pg_sleep(0.4)::text FROM generate_series(1, 6) n",
    )
    .fetch(&pool);
    let mut heard = Vec::new();
    while let Some((row, _)) = rows.try_next().await? {
        heard.push(row);
    }
    drop(rows);
    assert_eq!(heard, [1, 2, 3, 4, 5, 6]);
    assert!(started_at.elapsed() > LIMIT * 2);
    Ok(())
}

/// What takes long on purpose has its time: a statement on a connection whose limit was taken
/// away, one on a connection opened directly, and one of a pool without a limit.
#[tokio::test(flavor = "multi_thread")]
async fn what_takes_long_on_purpose_is_not_cut_off() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let limited_pool = limited(1).connect_lazy(db.url())?;
    let slow = || sqlx::query_scalar::<_, i32>("SELECT 1 + length(pg_sleep(2.2)::text)");
    let mut lent = limited_pool.acquire().await?;
    lent.answer_within(None);
    let mut own = sqlx::PgConnection::connect(db.url()).await?;
    let unlimited = PgPool::connect(db.url()).await?;
    let (lent_answer, own_answer, unlimited_answer) = tokio::join!(
        slow().fetch_one(&mut *lent),
        slow().fetch_one(&mut own),
        slow().fetch_one(&unlimited)
    );
    assert_eq!((lent_answer?, own_answer?, unlimited_answer?), (1, 1, 1));
    // The pool's own limit is back with the next one that lends the connection.
    drop(lent);
    let answer = timeout(SOON, slow().fetch_one(&limited_pool)).await?;
    assert!(answer.is_err(), "{answer:?}");
    own.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn transactions_and_savepoints_are_as_with_sqlx() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let pool = limited(1).connect_lazy(db.url())?;
    sqlx::raw_sql("CREATE TABLE kept (n int); CREATE TABLE other (n int)")
        .execute(&pool)
        .await?;
    let insert = |n: i32| sqlx::query("INSERT INTO kept VALUES ($1)").bind(n);

    let mut transaction = pool.begin().await?;
    insert(1).execute(&mut *transaction).await?;
    let mut savepoint = transaction.begin().await?;
    insert(2).execute(&mut *savepoint).await?;
    savepoint.rollback().await?;
    let mut savepoint = transaction.begin().await?;
    insert(3).execute(&mut *savepoint).await?;
    savepoint.commit().await?;
    transaction.commit().await?;

    // Dropped: rolled back.
    let mut transaction = pool.begin().await?;
    insert(4).execute(&mut *transaction).await?;
    drop(transaction);

    let kept: Vec<i32> = sqlx::query_scalar("SELECT n FROM kept ORDER BY n")
        .fetch_all(&pool)
        .await?;
    assert_eq!(kept, [1, 3]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_hears_what_is_notified() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let pool = limited(2).connect_lazy(db.url())?;
    let mut listener = PgListener::connect_with(&pool).await?;
    listener.listen("news").await?;
    // Longer than the limit without any news: that is no failure.
    let nothing = timeout(LIMIT * 2, listener.recv()).await;
    assert!(nothing.is_err());
    sqlx::query("SELECT pg_notify('news', 'it is back')")
        .execute(&pool)
        .await?;
    let heard = timeout(SOON, listener.recv()).await??;
    assert_eq!(heard.payload(), "it is back");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_can_leave_its_pool_or_be_closed() -> TestResult {
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let pool = limited(1).connect_lazy(db.url())?;

    let mut own = pool.acquire().await?.detach();
    let own_pid = backend_pid(&mut own).await?;
    let mut lent = pool.acquire().await?;
    let lent_pid = backend_pid(&mut lent).await?;
    assert_ne!(own_pid, lent_pid);
    own.ping().await?;
    own.close().await?;

    // Given back and lent again: the same one.
    drop(lent);
    let mut lent = pool.acquire().await?;
    assert_eq!(backend_pid(&mut lent).await?, lent_pid);

    lent.close_on_drop();
    drop(lent);
    let mut lent = pool.acquire().await?;
    let next_pid = backend_pid(&mut lent).await?;
    assert_ne!(next_pid, lent_pid);
    lent.close().await?;
    assert_ne!(backend_pid(&mut *pool.acquire().await?).await?, next_pid);

    pool.close().await;
    assert!(matches!(one(&pool).await, Err(sqlx::Error::PoolClosed)));
    Ok(())
}

/// A pool keeps its connections for as long as the server runs. One that carried a large value
/// holds no memory for it once it is back.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_in_its_pool_holds_nothing_of_what_it_carried() -> TestResult {
    // Memory that is taken in such pieces is the system's again as soon as it is freed.
    const LARGE: usize = 40 * 1024 * 1024;
    const CONNECTIONS: u32 = 4;
    let db = or_skip!(TestPgDatabase::create_empty().await?);
    let holds_now = || {
        ou_testkit::forget_most_memory()?;
        ou_testkit::most_memory_kb()
    };
    for limit in [None, Some(SOON * 4)] {
        let options = PgPoolOptions::new().max_connections(CONNECTIONS);
        let pool = options.answer_within(limit).connect_lazy(db.url())?;
        let mut lent = Vec::new();
        for _ in 0..CONNECTIONS {
            lent.push(pool.acquire().await?);
        }
        let before = holds_now()?;
        for mut connection in lent {
            let back: String = sqlx::query_scalar("SELECT $1")
                .bind("x".repeat(LARGE))
                .fetch_one(&mut *connection)
                .await?;
            assert_eq!(back.len(), LARGE);
        }
        until(|| async { Ok(pool.num_idle() == CONNECTIONS as usize) }).await?;
        let grown = holds_now()?.saturating_sub(before) / 1024;
        assert!(grown < 40, "{limit:?}: {grown} MiB");
        // They are as good as before.
        assert_eq!(one(&pool).await?, 1);
    }
    Ok(())
}
