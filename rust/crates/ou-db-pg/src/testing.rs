//! Databases for tests, this crate's and those of the crates above it
//! (enable the `testing` feature in `[dev-dependencies]`).
//!
//! `fresh_database` hands each test a database of its own holding the
//! baseline, as `oneuptime migrate` leaves a new installation's. Applying the
//! baseline takes a while, so it is applied once per server and baseline, to
//! a template database (`ou_tpl_<fingerprint>`, kept for the next run), and
//! each test gets a copy of that. Without `OU_TEST_PG_URL` the helpers return
//! `None` and the test skips, unless `OU_TEST_REQUIRE_SERVICES=1`.

use crate::{run_schema_migrations_with, Baseline, MigrationOptions, PgError};
use ou_testkit::{
    execute_admin, quote_pg_ident, service_url, unique_name, TestPgDatabase, TestkitError,
    PG_URL_VAR,
};
use sqlx::{Connection, PgConnection, PgPool};

/// Why a fixture could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum TestingError {
    /// The test server could not be found or used.
    #[error("test server: {0}")]
    Testkit(#[from] TestkitError),
    /// The baseline could not be applied.
    #[error("baseline: {0}")]
    Pg(#[from] PgError),
    /// Postgres refused a statement.
    #[error("postgres: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// `OU_TEST_PG_URL` is not a URL.
    #[error("OU_TEST_PG_URL: {0}")]
    Url(#[from] url::ParseError),
}

/// A database of the test's own, holding the embedded baseline; `None` to skip.
pub async fn fresh_database() -> Result<Option<TestPgDatabase>, TestingError> {
    let Some(admin_url) = service_url(PG_URL_VAR)? else {
        return Ok(None);
    };
    let template = baseline_template(&admin_url).await?;
    Ok(Some(
        TestPgDatabase::create_on(&admin_url, Some(&template)).await?,
    ))
}

/// `fresh_database`, with a pool of connections to it.
pub async fn fresh_pool() -> Result<Option<(TestPgDatabase, PgPool)>, TestingError> {
    match fresh_database().await? {
        Some(db) => {
            let pool = db.connect().await?;
            Ok(Some((db, pool)))
        }
        None => Ok(None),
    }
}

/// The name of the template holding the embedded baseline on the server
/// `admin_url` names, built first if it is not there. Processes that start
/// at once take turns at building it, under an advisory lock of the admin
/// database.
pub async fn baseline_template(admin_url: &str) -> Result<String, TestingError> {
    let baseline = Baseline::embedded()?;
    let template = format!("ou_tpl_{}", &baseline.fingerprint()[..24]);

    let mut admin = PgConnection::connect(admin_url).await?;
    let lock_key = template_lock_key(&template);
    sqlx::query("SELECT pg_advisory_lock($1)")
        .bind(lock_key)
        .execute(&mut admin)
        .await?;
    let built = build_template_unless_there(admin_url, &mut admin, baseline, &template).await;
    let _ = sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(lock_key)
        .execute(&mut admin)
        .await;
    let _ = admin.close().await;
    built.map(|()| template)
}

async fn build_template_unless_there(
    admin_url: &str,
    admin: &mut PgConnection,
    baseline: &Baseline,
    template: &str,
) -> Result<(), TestingError> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_database WHERE datname = $1)")
            .bind(template)
            .fetch_one(&mut *admin)
            .await?;
    if exists {
        return Ok(());
    }

    // Built under another name and renamed when done, so a build that
    // stops part way never passes for a template.
    let building = unique_name("ou_tplb");
    execute_admin(
        admin_url,
        &format!("CREATE DATABASE {}", quote_pg_ident(&building)),
    )
    .await?;
    let db_url = {
        let mut url = url::Url::parse(admin_url)?;
        url.set_path(&format!("/{building}"));
        url.to_string()
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&db_url)
        .await?;
    let applied =
        run_schema_migrations_with(&pool, baseline, &[], MigrationOptions::default()).await;
    pool.close().await;
    applied?;
    execute_admin(
        admin_url,
        &format!(
            "ALTER DATABASE {} RENAME TO {}",
            quote_pg_ident(&building),
            quote_pg_ident(template)
        ),
    )
    .await?;
    // Nobody connects to it, so copying it never waits for a session to end.
    execute_admin(
        admin_url,
        &format!(
            "ALTER DATABASE {} WITH ALLOW_CONNECTIONS false",
            quote_pg_ident(template)
        ),
    )
    .await?;
    Ok(())
}

/// A lock key of its own for each template name.
fn template_lock_key(template: &str) -> i64 {
    template
        .bytes()
        .fold(0x4f55_5450_4c00_0000_i64, |key, byte| {
            key.wrapping_mul(31).wrapping_add(i64::from(byte))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_errors_say_where_they_come_from() {
        let cases = [
            (
                TestingError::from(TestkitError::ClickHouse("x".into())),
                "test server: clickhouse: x",
            ),
            (
                TestingError::from(PgError::InvalidBaseline("y".into())),
                "baseline: the database baseline is broken: y",
            ),
            (
                TestingError::from(sqlx::Error::PoolClosed),
                "postgres: attempted to acquire a connection on a closed pool",
            ),
            (
                TestingError::from(url::ParseError::EmptyHost),
                "OU_TEST_PG_URL: empty host",
            ),
        ];
        for (error, text) in cases {
            assert_eq!(error.to_string(), text);
        }
    }

    #[tokio::test]
    async fn a_broken_server_url_is_reported() {
        assert!(matches!(
            baseline_template("postgres://u:p@127.0.0.1:1/postgres").await,
            Err(TestingError::Sqlx(_))
        ));
    }

    #[test]
    fn template_lock_keys_differ_by_name() {
        assert_ne!(template_lock_key("ou_tpl_a"), template_lock_key("ou_tpl_b"));
        assert_eq!(template_lock_key("ou_tpl_a"), template_lock_key("ou_tpl_a"));
    }
}
