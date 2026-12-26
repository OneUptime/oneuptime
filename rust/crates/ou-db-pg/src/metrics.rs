//! PostgreSQL client self-metrics: `db.client.operation.*`, `db.client.error.count`,
//! `db.client.lock_contention.count`, `db.client.timeout.count` and
//! `db.client.connection.count` (#14608).
//!
//! The server's own pools are watched ([`count_statements`]), so that every statement over their
//! connections counts, whoever asks it, and every wait for one ([`pool_snapshot`]). Each is also a
//! span in the trace it is asked in. What a probe or a data source asks a customer's database does
//! not count: those pools are not watched.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ou_runtime::app_metrics::database::{self, DbPoolRole, DbSystem, PostgresPoolSnapshot};
use ou_runtime::own_telemetry::{CallSpan, DatabaseCall, DatabaseServer};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, StatementEnd, StatementWatcher, WatchedStatement};

/// The pool of `role` made with `options`, whose statements the metrics count, and the
/// connections it could not lend. It connects as `connection` says.
pub fn count_statements(
    options: PgPoolOptions,
    role: DbPoolRole,
    connection: &PgConnectOptions,
) -> PgPoolOptions {
    let server = DatabaseServer {
        address: connection.get_host().to_string(),
        port: connection.get_port(),
        namespace: connection.get_database().unwrap_or_default().to_string(),
    };
    options.watched_by(Arc::new(CountedPool { role, server }))
}

/// How many connections of `pool` are in use, and idle, and how many callers wait for one.
pub fn pool_snapshot(pool: &PgPool, role: DbPoolRole) -> PostgresPoolSnapshot {
    let count = |number: usize| u64::try_from(number).unwrap_or(u64::MAX);
    let idle = count(pool.num_idle());
    PostgresPoolSnapshot {
        role,
        used: u64::from(pool.size()).saturating_sub(idle),
        idle,
        pending: count(pool.num_waiting()),
    }
}

/// Counts what is asked over the connections of the pool of `role`.
struct CountedPool {
    role: DbPoolRole,
    server: DatabaseServer,
}

impl StatementWatcher for CountedPool {
    fn asked(&self, sql: &str) -> Box<dyn WatchedStatement> {
        let operation = database::summarize_sql_operation(sql);
        let call = DatabaseCall {
            system: DbSystem::Postgres,
            server: &self.server,
            pool: Some(self.role),
            operation,
            statement: Some(sql),
        };
        Box::new(CountedStatement {
            operation,
            role: self.role,
            asked_at: Instant::now(),
            span: CallSpan::of_database(&call, Duration::ZERO),
        })
    }

    fn not_lent(&self, error: &sqlx::Error) {
        let error_type = describe_sqlx_error(error);
        database::record_error(DbSystem::Postgres, "POOL", self.role, &error_type);
        if matches!(error, sqlx::Error::PoolTimedOut) {
            database::record_timeout(DbSystem::Postgres, "acquire_timeout");
        }
    }
}

/// One statement, from when it is asked.
struct CountedStatement {
    operation: &'static str,
    role: DbPoolRole,
    asked_at: Instant,
    /// What the trace it is asked in says of it.
    span: CallSpan,
}

impl WatchedStatement for CountedStatement {
    fn ended(mut self: Box<Self>, end: StatementEnd<'_>) {
        let is_answered = matches!(end, StatementEnd::Answered);
        database::record_operation(
            DbSystem::Postgres,
            self.operation,
            self.role,
            is_answered,
            self.asked_at.elapsed(),
        );
        let error_type = match end {
            StatementEnd::Answered => return self.span.answered(),
            StatementEnd::GivenUp => "Cancelled".to_string(),
            StatementEnd::Failed(error) => {
                count_what_it_failed_for(error);
                let code = error.as_database_error().and_then(|error| error.code());
                if let Some(code) = code {
                    self.span.say("db.response.status_code", &*code);
                }
                let error_type = describe_sqlx_error(error);
                self.span.failed(&error_type, &error.to_string());
                error_type
            }
        };
        database::record_error(DbSystem::Postgres, self.operation, self.role, &error_type);
    }
}

/// Counts a lock that was not free (`55P03`), a deadlock (`40P01`) and a statement that took too
/// long, as PostgreSQL says (`57014`) or as it does not answer. That no connection was free is
/// counted where the pool lent none.
fn count_what_it_failed_for(error: &sqlx::Error) {
    let code = error.as_database_error().and_then(|error| error.code());
    match code.as_deref() {
        Some(code @ ("55P03" | "40P01")) => database::record_lock_contention(code),
        Some("57014") => database::record_timeout(DbSystem::Postgres, "query_timeout"),
        None if crate::query_timeout::is_query_read_timeout(error) => {
            database::record_timeout(DbSystem::Postgres, "query_timeout");
        }
        _ => {}
    }
}

/// Bounded `error.type` label for a `sqlx::Error`, matching Node's `describeDatabaseError`:
/// 5-character SQLSTATE when PostgreSQL answered with one, else the error variant name.
fn describe_sqlx_error(err: &sqlx::Error) -> String {
    if let Some(code) = err.as_database_error().and_then(|db| db.code()) {
        if code.len() == 5 {
            return code.into_owned();
        }
    }
    match err {
        sqlx::Error::PoolTimedOut => "PoolTimedOut".to_string(),
        sqlx::Error::PoolClosed => "PoolClosed".to_string(),
        sqlx::Error::Io(_) => "IoError".to_string(),
        sqlx::Error::Tls(_) => "TlsError".to_string(),
        sqlx::Error::Protocol(_) => "ProtocolError".to_string(),
        sqlx::Error::RowNotFound => "RowNotFound".to_string(),
        sqlx::Error::ColumnDecode { .. } => "ColumnDecode".to_string(),
        sqlx::Error::WorkerCrashed => "WorkerCrashed".to_string(),
        sqlx::Error::Database(_) => "DatabaseError".to_string(),
        _ => "Error".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::TryStreamExt;
    use ou_runtime::own_telemetry::{own_telemetry_collector, OtlpSpanStatus};
    use ou_testkit::TestPgDatabase;
    use tracing::Instrument;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the metrics have counted of the pool of `role`.
    #[derive(Clone, Copy)]
    struct Counted(DbPoolRole);

    impl Counted {
        fn statements(self, operation: &str, outcome: &str) -> f64 {
            database::OPERATION_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("db.operation.name", operation),
                ("db.pool.role", self.0.as_str()),
                ("outcome", outcome),
            ])
        }

        fn errors(self, operation: &str, error_type: &str) -> f64 {
            database::ERROR_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("db.operation.name", operation),
                ("db.pool.role", self.0.as_str()),
                ("error.type", error_type),
            ])
        }
    }

    fn timeouts(reason: &str) -> f64 {
        database::TIMEOUT_COUNT.sum_of(&[("db.system.name", "postgresql"), ("reason", reason)])
    }

    #[tokio::test]
    async fn every_statement_over_a_counted_pool_counts_whoever_asks_it() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let role = DbPoolRole::Primary;
        let counted = Counted(role);
        let options = PgPoolOptions::new().max_connections(3);
        let connection = db.url().parse()?;
        let pool = count_statements(options, role, &connection)
            .connect_with(connection)
            .await?;

        // As a job writes its own queries: over the pool, over a connection, in a transaction.
        sqlx::query("CREATE TABLE beds (id int PRIMARY KEY)")
            .execute(&pool)
            .await?;
        let mut transaction = pool.begin().await?;
        sqlx::query("INSERT INTO beds SELECT generate_series(1, 5)")
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        let mut connection = pool.acquire().await?;
        let ids: Vec<i32> = sqlx::query_scalar("SELECT id FROM beds")
            .fetch_all(&mut *connection)
            .await?;
        assert_eq!(ids.len(), 5);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM beds")
            .fetch_one(&pool)
            .await?;
        assert_eq!(count, 5);
        // Whoever has read enough rows stops: that was no failure.
        {
            let mut rows = sqlx::query("SELECT id FROM beds").fetch(&pool);
            assert!(rows.try_next().await?.is_some());
        }
        for (operation, times) in [
            ("CREATE", 1.0),
            ("BEGIN", 1.0),
            ("INSERT", 1.0),
            ("COMMIT", 1.0),
            ("SELECT", 3.0),
        ] {
            assert_eq!(
                counted.statements(operation, "success"),
                times,
                "{operation}"
            );
            assert_eq!(counted.statements(operation, "error"), 0.0, "{operation}");
        }

        // A pool nobody counts, as a data source has: nothing.
        let theirs = PgPoolOptions::new().connect(db.url()).await?;
        sqlx::query("SELECT id FROM beds").execute(&theirs).await?;
        assert_eq!(counted.statements("SELECT", "success"), 3.0);
        Ok(())
    }

    /// In the trace of a request each statement is a span with its table, and without its values.
    #[tokio::test]
    async fn a_statement_is_a_span_of_the_trace_it_is_asked_in() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let options: PgConnectOptions = db.url().parse()?;
        let pool = count_statements(PgPoolOptions::new(), DbPoolRole::Default, &options)
            .connect_with(options.clone())
            .await?;
        let collector = own_telemetry_collector();
        collector.configure(false, true, false, 1.0);
        let tee = collector.tee_subscriber(tracing::Dispatch::none());
        let _traces = tracing::subscriber::set_default(tee);
        let ask = async {
            let of_a_name = "SELECT relname FROM pg_class WHERE relname = 'a name'";
            let known = sqlx::query(of_a_name).execute(&pool).await;
            let unknown = sqlx::query("SELECT id FROM no_such_table")
                .execute(&pool)
                .await;
            (known.is_ok(), unknown.is_ok())
        };
        let request = tracing::info_span!("request");
        assert_eq!(ask.instrument(request).await, (true, false));

        let mut spans = collector.drain_spans(100);
        let request = spans.pop_if(|last| last.name == "request");
        let request = request.map(|request| request.span_id);
        assert!(request.is_some());
        let [known, unknown] = spans.as_slice() else {
            return Err(format!("not the two statements: {spans:?}").into());
        };
        for (statement, name) in [
            (known, "SELECT pg_class"),
            (unknown, "SELECT no_such_table"),
        ] {
            assert_eq!((statement.name.as_str(), statement.kind), (name, 3));
            assert_eq!(statement.parent_span_id, request);
            let database = options.get_database().unwrap_or_default().into();
            let database = ("db.namespace".to_string(), database);
            assert!(statement.attributes.contains(&database), "{statement:?}");
        }
        assert_eq!(known.status, OtlpSpanStatus::Unset);
        assert!(!format!("{known:?}").contains("a name"), "{known:?}");
        assert!(matches!(unknown.status, OtlpSpanStatus::Error(_)));
        let code = ("db.response.status_code".to_string(), "42P01".into());
        assert!(unknown.attributes.contains(&code), "{unknown:?}");
        Ok(())
    }

    #[tokio::test]
    async fn a_statement_that_fails_counts_with_what_it_failed_for() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let role = DbPoolRole::Replica;
        let counted = Counted(role);
        let options: PgConnectOptions = db.url().parse()?;
        let options = options.options([("statement_timeout", "300"), ("lock_timeout", "50")]);
        let pool = count_statements(PgPoolOptions::new().max_connections(3), role, &options)
            .connect_with(options)
            .await?;

        assert!(sqlx::query("SELECT id FROM no_such_table")
            .execute(&pool)
            .await
            .is_err());
        assert_eq!(counted.errors("SELECT", "42P01"), 1.0);

        let before = timeouts("query_timeout");
        assert!(sqlx::query("SELECT pg_sleep(5)")
            .execute(&pool)
            .await
            .is_err());
        assert_eq!(counted.errors("SELECT", "57014"), 1.0);
        assert_eq!(timeouts("query_timeout") - before, 1.0);

        let asked = sqlx::query("SELECT pg_sleep(0.25)").execute(&pool);
        assert!(tokio::time::timeout(Duration::from_millis(50), asked)
            .await
            .is_err());
        assert_eq!(counted.errors("SELECT", "Cancelled"), 1.0);
        assert_eq!(counted.statements("SELECT", "error"), 3.0);

        sqlx::query("CREATE TABLE beds (id int PRIMARY KEY)")
            .execute(&pool)
            .await?;
        sqlx::query("INSERT INTO beds VALUES (1)")
            .execute(&pool)
            .await?;
        let mut holder = pool.begin().await?;
        sqlx::query("UPDATE beds SET id = 2")
            .execute(&mut *holder)
            .await?;
        let locked = || {
            database::LOCK_CONTENTION_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("db.response.status_code", "55P03"),
            ])
        };
        let before = locked();
        assert!(sqlx::query("UPDATE beds SET id = 3")
            .execute(&pool)
            .await
            .is_err());
        assert_eq!(counted.errors("UPDATE", "55P03"), 1.0);
        assert_eq!(locked() - before, 1.0);
        holder.rollback().await?;
        assert_eq!(counted.statements("ROLLBACK", "success"), 1.0);
        Ok(())
    }

    #[tokio::test]
    async fn whoever_waits_for_a_connection_is_counted_until_he_has_it() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let role = DbPoolRole::Default;
        let options = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(Duration::from_millis(500));
        let connection = db.url().parse()?;
        let pool = count_statements(options, role, &connection)
            .connect_with(connection)
            .await?;
        let held = pool.acquire().await?;
        let full = pool_snapshot(&pool, role);
        assert_eq!((full.used, full.idle, full.pending), (1, 0, 0));

        // A query a job writes itself waits as every other one does.
        let asking = tokio::spawn({
            let pool = pool.clone();
            async move { sqlx::query("SELECT 1").execute(&pool).await }
        });
        let mut saw_it_wait = false;
        for _ in 0..80 {
            if pool_snapshot(&pool, role).pending == 1 {
                saw_it_wait = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(saw_it_wait);
        drop(held);
        asking.await??;
        assert_eq!(pool_snapshot(&pool, role).pending, 0);

        let _held = pool.acquire().await?;
        let before = timeouts("acquire_timeout");
        let refused = sqlx::query("SELECT 1").execute(&pool).await;
        assert!(matches!(refused, Err(sqlx::Error::PoolTimedOut)));
        assert_eq!(timeouts("acquire_timeout") - before, 1.0);
        let counted = Counted(role);
        assert_eq!(counted.errors("POOL", "PoolTimedOut"), 1.0);
        assert_eq!(counted.errors("SELECT", "PoolTimedOut"), 1.0);
        assert_eq!(pool_snapshot(&pool, role).pending, 0);
        Ok(())
    }
}
