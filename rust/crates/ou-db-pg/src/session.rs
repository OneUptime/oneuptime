//! The session settings and pool timings of the server's PostgreSQL pool
//! (`ou_config::PostgresSessionSettings`, read from `DATABASE_*`), applied to
//! its connect and pool options as the Node release's pool applied them
//! (#14400). `oneuptime migrate`'s pools take none of them.

use ou_config::PostgresSessionSettings;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgConnection};
use std::time::Duration;

/// Keeps `conn`'s session open while it sits idle holding a session-level
/// advisory lock for a job that works for long (#14725): `idle_session_timeout`
/// (`DATABASE_IDLE_SESSION_TIMEOUT_MS`) would otherwise end the session, and
/// free the lock, while the job still runs. Nothing changes where the session
/// asked for none, or before PostgreSQL 14, which has none.
pub async fn keep_while_idle(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT set_config(name, '0', false) FROM pg_settings \
          WHERE name = 'idle_session_timeout' AND setting <> '0'",
    )
    .execute(conn)
    .await
    .map(|_| ())
}

/// Gives `conn` back the `idle_session_timeout` it opened with, once the
/// lock [`keep_while_idle`] kept it for is freed and before the pool lends
/// it again.
pub async fn stop_keeping_while_idle(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT set_config(name, reset_val, false) FROM pg_settings \
          WHERE name = 'idle_session_timeout' AND setting <> reset_val",
    )
    .execute(conn)
    .await
    .map(|_| ())
}

/// `options`, asking for `session`'s settings as each connection opens
/// (libpq's `options` startup parameter), and logging a statement slower
/// than its threshold as a warning.
pub fn with_session_settings(
    options: PgConnectOptions,
    session: &PostgresSessionSettings,
) -> PgConnectOptions {
    let startup = session.startup_options();
    let options = if startup.is_empty() {
        options
    } else {
        options.options(startup)
    };
    match session.slow_statement_ms {
        None => options,
        Some(0) => options.log_slow_statements(log::LevelFilter::Off, Duration::ZERO),
        Some(ms) => options.log_slow_statements(log::LevelFilter::Warn, Duration::from_millis(ms)),
    }
}

/// `pool`, keeping an idle connection and a connection's age as `session`
/// says: 0 keeps either for ever, and unset leaves sqlx's own.
pub fn with_pool_timings(pool: PgPoolOptions, session: &PostgresSessionSettings) -> PgPoolOptions {
    let limit = |ms: u64| (ms > 0).then(|| Duration::from_millis(ms));
    let pool = match session.idle_timeout_ms {
        Some(ms) => pool.idle_timeout(limit(ms)),
        None => pool,
    };
    match session.max_lifetime_ms {
        Some(ms) => pool.max_lifetime(limit(ms)),
        None => pool,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_testkit::TestPgDatabase;
    use sqlx::{PgPool, Row};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn session() -> PostgresSessionSettings {
        PostgresSessionSettings {
            statement_timeout_ms: 1_500,
            query_timeout_ms: 6_500,
            lock_timeout_ms: 1_234,
            idle_in_transaction_session_timeout_ms: 60_000,
            idle_session_timeout_ms: 300_000,
            disable_jit: true,
            keepalive_initial_delay_ms: 9_500,
            idle_timeout_ms: Some(30_000),
            max_lifetime_ms: Some(0),
            slow_statement_ms: Some(250),
        }
    }

    #[tokio::test]
    async fn every_connection_of_the_pool_has_the_session_settings() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let base: PgConnectOptions = db.url().parse()?;
        let pool = with_pool_timings(PgPoolOptions::new().max_connections(2), &session())
            .connect_with(with_session_settings(base, &session()))
            .await?;
        for (name, expected) in [
            ("statement_timeout", "1500ms"),
            ("lock_timeout", "1234ms"),
            ("idle_in_transaction_session_timeout", "1min"),
            ("idle_session_timeout", "5min"),
            ("jit", "off"),
            // 9.5 s, rounded up to whole seconds. PostgreSQL shows the socket's own
            // value, in seconds and without a unit.
            ("tcp_keepalives_idle", "10"),
        ] {
            let row = sqlx::query(sqlx::AssertSqlSafe(format!("SHOW {name}")))
                .fetch_one(&pool)
                .await?;
            let value: String = row.try_get(0)?;
            assert_eq!(value, expected, "{name}");
        }
        // A statement over its time limit is cancelled by PostgreSQL.
        let cut = sqlx::query("SELECT pg_sleep(3)").execute(&pool).await;
        let code = cut.err().and_then(|err| {
            err.as_database_error()
                .and_then(|e| e.code())
                .map(|c| c.to_string())
        });
        assert_eq!(code.as_deref(), Some("57014"));
        assert_eq!(
            pool.options().get_idle_timeout(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(pool.options().get_max_lifetime(), None);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn unset_settings_take_nodes_defaults() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let base: PgConnectOptions = db.url().parse()?;
        let unset =
            PostgresSessionSettings::from_env(&ou_config::EnvSource::new(), &mut Vec::new());
        let pool = with_pool_timings(PgPoolOptions::new().max_connections(1), &unset)
            .connect_with(with_session_settings(base, &unset))
            .await?;
        for (name, expected) in [
            ("statement_timeout", "30s"),
            ("lock_timeout", "3s"),
            ("idle_in_transaction_session_timeout", "1min"),
            ("idle_session_timeout", "5min"),
            ("jit", "off"),
            ("tcp_keepalives_idle", "10"),
        ] {
            let row = sqlx::query(sqlx::AssertSqlSafe(format!("SHOW {name}")))
                .fetch_one(&pool)
                .await?;
            let value: String = row.try_get(0)?;
            assert_eq!(value, expected, "{name}");
        }
        assert_eq!(
            pool.options().get_idle_timeout(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            pool.options().get_max_lifetime(),
            Some(Duration::from_secs(600))
        );
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_session_kept_while_idle_holds_its_lock_past_the_idle_session_timeout() -> TestResult
    {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let base: PgConnectOptions = db.url().parse()?;
        let ends_idle_sessions = PostgresSessionSettings {
            idle_session_timeout_ms: 1_000,
            ..PostgresSessionSettings::default()
        };
        let pool = PgPoolOptions::new()
            .max_connections(3)
            .connect_with(with_session_settings(base, &ends_idle_sessions))
            .await?;
        let version: i32 = sqlx::query_scalar("SELECT current_setting('server_version_num')::int")
            .fetch_one(&pool)
            .await?;
        if version < 140_000 {
            return Ok(());
        }
        let is_held = |pool: PgPool| async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND granted \
                    AND classid = 0 AND objid = 4242 AND objsubid = 1)",
            )
            .fetch_one(&pool)
            .await
        };

        // A session that sits idle with its lock longer than PostgreSQL lets it is ended,
        // and its lock with it.
        let mut idle = pool.acquire().await?.detach();
        sqlx::query("SELECT pg_try_advisory_lock(4242)")
            .execute(&mut idle)
            .await?;
        tokio::time::sleep(Duration::from_millis(1_600)).await;
        assert!(sqlx::query("SELECT 1").execute(&mut idle).await.is_err());
        assert!(!is_held(pool.clone()).await?);

        // Kept while idle, it keeps the lock, and then opens with the pool's timeout again.
        let mut kept = pool.acquire().await?;
        keep_while_idle(&mut kept).await?;
        sqlx::query("SELECT pg_try_advisory_lock(4242)")
            .execute(&mut *kept)
            .await?;
        tokio::time::sleep(Duration::from_millis(1_600)).await;
        assert!(is_held(pool.clone()).await?);
        let timeout: String = sqlx::query_scalar("SHOW idle_session_timeout")
            .fetch_one(&mut *kept)
            .await?;
        assert_eq!(timeout, "0");
        sqlx::query("SELECT pg_advisory_unlock(4242)")
            .execute(&mut *kept)
            .await?;
        stop_keeping_while_idle(&mut kept).await?;
        let timeout: String = sqlx::query_scalar("SHOW idle_session_timeout")
            .fetch_one(&mut *kept)
            .await?;
        assert_eq!(timeout, "1s");
        drop(kept);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn keeping_a_session_that_asked_for_no_idle_session_timeout_changes_nothing() -> TestResult
    {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let base: PgConnectOptions = db.url().parse()?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(base)
            .await?;
        let mut conn = pool.acquire().await?;
        keep_while_idle(&mut conn).await?;
        stop_keeping_while_idle(&mut conn).await?;
        let timeout: Option<String> =
            sqlx::query_scalar("SELECT current_setting('idle_session_timeout', true)")
                .fetch_one(&mut *conn)
                .await?;
        assert!(
            matches!(timeout.as_deref(), None | Some("0")),
            "{timeout:?}"
        );
        drop(conn);
        pool.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn settings_with_nothing_in_them_leave_the_server_and_sqlx_their_own() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let base: PgConnectOptions = db.url().parse()?;
        let nothing = PostgresSessionSettings::default();
        let pool = with_pool_timings(PgPoolOptions::new().max_connections(1), &nothing)
            .connect_with(with_session_settings(base, &nothing))
            .await?;
        let timeout: String = sqlx::query_scalar("SHOW statement_timeout")
            .fetch_one(&pool)
            .await?;
        assert_eq!(timeout, "0");
        assert_eq!(
            pool.options().get_idle_timeout(),
            Some(Duration::from_secs(600))
        );
        assert_eq!(
            pool.options().get_max_lifetime(),
            Some(Duration::from_secs(1800))
        );
        pool.close().await;
        Ok(())
    }
}
