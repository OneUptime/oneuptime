//! The session settings and pool timings of the server's PostgreSQL pool
//! (`ou_config::PostgresSessionSettings`, read from `DATABASE_*`), applied to
//! its connect and pool options as the Node release's pool applied them
//! (#14400). `oneuptime migrate`'s pools take none of them.

use ou_config::PostgresSessionSettings;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::ConnectOptions;
use std::time::Duration;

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
    use sqlx::Row;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn session() -> PostgresSessionSettings {
        PostgresSessionSettings {
            statement_timeout_ms: 1_500,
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
    async fn unset_settings_take_nodes_defaults_but_the_statement_and_idle_session_limits(
    ) -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let base: PgConnectOptions = db.url().parse()?;
        let unset =
            PostgresSessionSettings::from_env(&ou_config::EnvSource::new(), &mut Vec::new());
        let pool = with_pool_timings(PgPoolOptions::new().max_connections(1), &unset)
            .connect_with(with_session_settings(base, &unset))
            .await?;
        for (name, expected) in [
            ("statement_timeout", "0"),
            ("lock_timeout", "3s"),
            ("idle_in_transaction_session_timeout", "1min"),
            ("idle_session_timeout", "0"),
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
