//! One database read for Data Observability, on the Database Agent (Node's
//! `agents/ResourceAIAgent/DataObservability/DataObservabilityReader.ts` at `9d77202ce4e`).
//!
//! What runs is decided here, by this agent's own statements, whatever the server sent:
//!
//! - the catalog, with its fixed statements, over the catalog login;
//! - each due check, refused unless every table and column it reads is in the catalog just
//!   read, then built here - its names quoted as the engine quotes a name, its values bound -
//!   over the checks login. A Custom SQL or Failing Rows check runs only where the agent's owner
//!   allowed it (`ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL`);
//! - each freshness column, judged and built the same way.
//!
//! Every statement runs in a read-only transaction of its own with time limits. What is
//! reported is catalog facts and one number per check - never a row, never a login: a message
//! that holds a password has it masked first.

use crate::catalog::{is_busy, read_mysql_catalog, read_postgres_catalog, read_view_lineage_of};
use crate::js::utf16_prefix;
use crate::refused_tls::refused_tls;
use crate::rows::{assemble_tables, filter_lineage, read_check_rows, read_freshness_age};
use crate::session::{Param, ReadOnlySession, SessionError};
use crate::statements::{
    build_check_statement, build_freshness_statement, catalog_key, check_refusal,
    freshness_refusal, DatabaseAgentCatalog,
};
use crate::work::{
    DatabaseAgentCheck, DatabaseAgentCheckResult, DatabaseAgentCheckValue, DatabaseAgentEngine,
    DatabaseAgentReport, DatabaseAgentSnapshot, DatabaseAgentTable, DatabaseAgentTarget,
    DatabaseAgentWork, DATABASE_AGENT_MAX_ERROR_LENGTH, DATABASE_AGENT_MAX_WARNINGS,
    DATABASE_AGENT_MAX_WARNING_LENGTH,
};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::tls_error;
use ou_resource_policy::database::DatabaseEngine;
use sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use sqlx::postgres::PgSslMode;
use std::collections::{HashMap, HashSet};

/// What a replica cannot say, as the agent words it.
pub const READ_REPLICA_WARNING: &str = "This database is a read replica, so its write counters are the primary's to keep: a table's change time comes from its freshness column, or is not known.";

/// Why the checks that were due wait.
pub const BUSY_DATABASE_WARNING: &str =
    "The database looked busy, so the checks that were due wait for the next collection.";

/// Why no check runs on an agent whose owner turned them off.
pub const CHECKS_OFF_REFUSAL: &str = "This Database Agent runs no checks: its owner turned them off (ONEUPTIME_DATA_OBSERVABILITY_CHECKS=false).";

/// Why an agent that is off reads nothing.
pub const OFF_REFUSAL: &str = "This Database Agent does not read databases for Data Observability: its owner has not turned it on (ONEUPTIME_DATA_OBSERVABILITY=true).";

/// A password shorter than this is not masked in messages (it would mangle them).
const MIN_MASKED_SECRET_LENGTH: usize = 4;
const MASKED_SECRET: &str = "[redacted]";

/// One login, and the variables it came from (never its password).
#[derive(Clone, PartialEq, Eq)]
pub struct DatabaseLogin {
    /// The user.
    pub username: String,
    /// The password: never logged, printed or reported.
    pub password: String,
    /// The variables it came from.
    pub source: String,
}

impl std::fmt::Debug for DatabaseLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DatabaseLogin")
            .field("username", &self.username)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

/// How the agent speaks TLS to its database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseTlsMode {
    /// No TLS (`DATABASE_TLS_INSECURE=true`, the collector's default).
    Off,
    /// TLS, the certificate verified.
    Verify,
    /// TLS, any certificate accepted.
    NoVerify,
}

/// What the agent reads its databases with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderSettings {
    /// The engine its server runs.
    pub engine: DatabaseAgentEngine,
    /// The host it connects to.
    pub host: String,
    /// The port.
    pub port: u16,
    /// How it speaks TLS.
    pub tls: DatabaseTlsMode,
    /// A PEM CA bundle to verify the server's certificate against.
    pub ca_pem: Option<Vec<u8>>,
    /// The login the catalog is read with.
    pub catalog_login: DatabaseLogin,
    /// The login checks and freshness columns are read with.
    pub checks_login: DatabaseLogin,
    /// Whether it runs checks at all.
    pub runs_checks: bool,
    /// Whether it runs Custom SQL and Failing Rows checks.
    pub runs_custom_sql: bool,
}

/// `maskSecrets`: a message with every login's password masked, bounded.
pub fn mask_secrets(message: &str, secrets: &[&str], max_length: usize) -> String {
    let mut masked = message.to_string();
    for secret in secrets {
        if secret.chars().count() >= MIN_MASKED_SECRET_LENGTH {
            masked = masked.replace(secret, MASKED_SECRET);
        }
    }
    utf16_prefix(&masked, max_length).to_string()
}

/// `openReadOnlySession`: one database (or, on MySQL/MariaDB, every database of the server
/// when none is named) with one login.
pub async fn open_session(
    settings: &ReaderSettings,
    login: &DatabaseLogin,
    database_name: Option<&str>,
) -> Result<ReadOnlySession, SessionError> {
    let engine = match settings.engine {
        DatabaseAgentEngine::Postgresql => DatabaseEngine::PostgreSql,
        DatabaseAgentEngine::Mysql => DatabaseEngine::MySql,
    };
    let explain = |error: sqlx::Error| {
        let refused = tls_error(&error).and_then(|reason| refused_tls(&reason, engine));
        match refused {
            Some(said) => SessionError(format!(
                "Could not connect to {}: {said}",
                engine.display_name()
            )),
            None => error.into(),
        }
    };
    match settings.engine {
        DatabaseAgentEngine::Postgresql => {
            let fallback_db = if login.username.is_empty() {
                "postgres"
            } else {
                login.username.as_str()
            };
            let mut options = ou_postgres_relay::clean_options()
                .host(&settings.host)
                .port(settings.port)
                .username(&login.username)
                .password(&login.password)
                .database(database_name.unwrap_or(fallback_db))
                .ssl_mode(match settings.tls {
                    DatabaseTlsMode::Off => PgSslMode::Disable,
                    DatabaseTlsMode::Verify => PgSslMode::VerifyFull,
                    DatabaseTlsMode::NoVerify => PgSslMode::Require,
                });
            if let (DatabaseTlsMode::Verify, Some(ca)) = (settings.tls, &settings.ca_pem) {
                options = options.ssl_root_cert_from_pem(ca.clone());
            }
            ReadOnlySession::open_postgres(options, None, explain).await
        }
        DatabaseAgentEngine::Mysql => {
            let mut options = MySqlConnectOptions::new()
                .host(&settings.host)
                .port(settings.port)
                .username(&login.username)
                .password(&login.password)
                .ssl_mode(match (settings.tls, &settings.ca_pem) {
                    (DatabaseTlsMode::Off, _) => MySqlSslMode::Disabled,
                    // The certificate MySQL makes itself names no host, so Node's driver never
                    // looked at the name. The CA's signature is enough where it is one's own CA.
                    (DatabaseTlsMode::Verify, Some(_)) => MySqlSslMode::VerifyCa,
                    (DatabaseTlsMode::Verify, None) => MySqlSslMode::VerifyIdentity,
                    (DatabaseTlsMode::NoVerify, _) => MySqlSslMode::Required,
                });
            if let Some(name) = database_name {
                options = options.database(name);
            }
            if let (DatabaseTlsMode::Verify, Some(ca)) = (settings.tls, &settings.ca_pem) {
                options = options.ssl_ca_from_pem(ca.clone());
            }
            ReadOnlySession::open_mysql(options, None, explain).await
        }
    }
}

/// `getCatalogOfTables`: the catalog as checks are judged against.
pub fn catalog_of_tables(tables: &[DatabaseAgentTable]) -> DatabaseAgentCatalog {
    tables
        .iter()
        .map(|table| {
            (
                catalog_key(&table.schema, &table.name),
                table.columns.as_ref().map(|columns| {
                    columns
                        .iter()
                        .map(|column| column.name.clone())
                        .collect::<HashSet<String>>()
                }),
            )
        })
        .collect()
}

/// `runDatabaseAgentCheck`: one check, judged against the catalog, built here and run
/// read-only; its error is the reason it was refused, or the database's own words.
pub async fn run_check(
    session: &mut ReadOnlySession,
    check: &DatabaseAgentCheck,
    catalog: &DatabaseAgentCatalog,
    allows_custom_sql: bool,
    secrets: &[&str],
) -> DatabaseAgentCheckResult {
    let failed = |error: String| DatabaseAgentCheckResult {
        check_id: check.check_id.clone(),
        values: Vec::new(),
        error: Some(error),
    };
    if let Some(refusal) = check_refusal(check, catalog, allows_custom_sql) {
        return failed(refusal);
    }
    let statement = match build_check_statement(session.engine(), check, allows_custom_sql) {
        Ok(statement) => statement,
        Err(refusal) => return failed(refusal.0),
    };
    let params: Vec<Param> = statement.params.iter().cloned().map(Param::Text).collect();
    let reading = session.rows_of_check(&check.check_type, &statement.sql, &params);
    match reading.await {
        Ok(rows) => DatabaseAgentCheckResult {
            check_id: check.check_id.clone(),
            values: read_check_rows(&check.check_type, statement.is_segmented, &rows)
                .into_iter()
                .map(|value| DatabaseAgentCheckValue {
                    segment: value.segment,
                    value: value.value,
                })
                .collect(),
            error: None,
        },
        Err(error) => failed(mask_secrets(&error.0, secrets, 500)),
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `collectDatabase`: one work item read, never failing - a database it cannot reach, a login
/// it refuses, become the report's error, with every password masked.
pub async fn collect_database(
    work: &DatabaseAgentWork,
    settings: Option<&ReaderSettings>,
    target_host: Option<String>,
    target_port: Option<u16>,
) -> DatabaseAgentReport {
    let started_at = iso(Utc::now());
    let secrets: Vec<String> = settings
        .map(|s| {
            vec![
                s.catalog_login.password.clone(),
                s.checks_login.password.clone(),
            ]
        })
        .unwrap_or_default();
    let secret_refs: Vec<&str> = secrets.iter().map(String::as_str).collect();
    let fail = |error: &str| DatabaseAgentReport {
        data_store_id: work.data_store_id.clone(),
        started_at: started_at.clone(),
        snapshot: None,
        error: Some(mask_secrets(
            error,
            &secret_refs,
            DATABASE_AGENT_MAX_ERROR_LENGTH,
        )),
    };
    let Some(settings) = settings else {
        return fail(OFF_REFUSAL);
    };
    if work.engine != settings.engine {
        return fail(&format!(
            "This Database Agent reads {} databases, and this database is read as {}. Choose the agent of the server it is on.",
            settings.engine.display_name(),
            work.engine.display_name()
        ));
    }
    if work.database_name.is_none() && !settings.engine.supports_server_wide() {
        return fail(
            "Name the database on this PostgreSQL server to read, in this database's Settings.",
        );
    }
    let mut catalog_session = match open_session(
        settings,
        &settings.catalog_login,
        work.database_name.as_deref(),
    )
    .await
    {
        Ok(session) => session,
        Err(error) => return fail(&error.0),
    };
    let mut checks_session: Option<ReadOnlySession> = None;
    let read = collect_with(
        work,
        settings,
        &mut catalog_session,
        &mut checks_session,
        &secret_refs,
        DatabaseAgentTarget {
            database_name: work.database_name.clone(),
            host: target_host,
            port: target_port,
        },
    )
    .await;
    if let Some(session) = checks_session {
        session.close().await;
    }
    catalog_session.close().await;
    match read {
        Ok(snapshot) => DatabaseAgentReport {
            data_store_id: work.data_store_id.clone(),
            started_at,
            snapshot: Some(snapshot),
            error: None,
        },
        Err(error) => fail(&error.0),
    }
}

async fn collect_with(
    work: &DatabaseAgentWork,
    settings: &ReaderSettings,
    catalog_session: &mut ReadOnlySession,
    checks_session: &mut Option<ReadOnlySession>,
    secrets: &[&str],
    target: DatabaseAgentTarget,
) -> Result<DatabaseAgentSnapshot, SessionError> {
    let collected_at = Utc::now();
    let read = match settings.engine {
        DatabaseAgentEngine::Postgresql => {
            read_postgres_catalog(
                catalog_session,
                work.max_tables,
                work.max_columns,
                READ_REPLICA_WARNING,
            )
            .await?
        }
        DatabaseAgentEngine::Mysql => {
            read_mysql_catalog(catalog_session, work.max_tables, work.max_columns).await?
        }
    };
    let assembled = assemble_tables(
        read.tables,
        read.columns,
        work.max_tables,
        work.max_columns,
        &work.exclusions,
        &HashSet::new(),
    );
    let mut warnings: Vec<String> = read.warnings;
    warnings.extend(assembled.warnings);
    let lineage = if work.reads_view_lineage {
        Some(read_view_lineage_of(catalog_session).await)
    } else {
        None
    };
    if let Some(warning) = lineage.as_ref().and_then(|l| l.warning.clone()) {
        warnings.push(warning);
    }
    let catalog = catalog_of_tables(&assembled.tables);
    let mut check_results = Vec::new();
    let mut freshness: HashMap<String, Option<u64>> = HashMap::new();
    let has_reads = !work.checks.is_empty() || !work.freshness_reads.is_empty();
    if has_reads && !settings.runs_checks {
        for check in &work.checks {
            check_results.push(DatabaseAgentCheckResult {
                check_id: check.check_id.clone(),
                values: Vec::new(),
                error: Some(CHECKS_OFF_REFUSAL.to_string()),
            });
        }
    } else if has_reads {
        if work.wait_when_busy && is_busy(catalog_session).await {
            warnings.push(BUSY_DATABASE_WARNING.to_string());
        } else {
            // The checks login reads rows; the catalog login's connection serves when they
            // are one.
            if settings.checks_login != settings.catalog_login {
                *checks_session = Some(
                    open_session(
                        settings,
                        &settings.checks_login,
                        work.database_name.as_deref(),
                    )
                    .await?,
                );
            }
            let session = match checks_session.as_mut() {
                Some(session) => session,
                None => catalog_session,
            };
            // Each check on its own: one that cannot run never stops the others.
            for check in &work.checks {
                check_results.push(
                    run_check(session, check, &catalog, settings.runs_custom_sql, secrets).await,
                );
            }
            for item in &work.freshness_reads {
                if let Some(refusal) = freshness_refusal(item, &catalog) {
                    warnings.push(refusal);
                    continue;
                }
                let read = match build_freshness_statement(
                    settings.engine,
                    &item.schema_name,
                    &item.table_name,
                    &item.column_name,
                ) {
                    Ok(sql) => session.rows(&sql, &[]).await,
                    Err(refusal) => Err(SessionError(refusal.0)),
                };
                match read {
                    Ok(rows) => {
                        freshness.insert(
                            catalog_key(&item.schema_name, &item.table_name),
                            rows.first()
                                .and_then(|row| read_freshness_age(row.get("value"), collected_at)),
                        );
                    }
                    Err(error) => warnings.push(format!(
                        "The freshness column of {} could not be read: {}",
                        item.table_key,
                        utf16_prefix(&error.0, 200)
                    )),
                }
            }
        }
    }
    let tables = assembled
        .tables
        .into_iter()
        .map(|mut table| {
            if let Some(age) = freshness.get(&catalog_key(&table.schema, &table.name)) {
                table.seconds_since_change = *age;
                table.is_change_time_from_data = Some(true);
            }
            table
        })
        .collect();
    let has_busy_warning = warnings.iter().any(|w| w == BUSY_DATABASE_WARNING);
    let (lineage_edges, is_view_lineage_complete) = match lineage {
        Some(lineage) => (
            Some(filter_lineage(lineage.edges, &work.exclusions)),
            Some(lineage.is_complete),
        ),
        None => (None, None),
    };
    Ok(DatabaseAgentSnapshot {
        engine: settings.engine,
        collected_at: iso(collected_at),
        tables,
        is_complete: assembled.is_complete,
        warnings: warnings
            .iter()
            .take(DATABASE_AGENT_MAX_WARNINGS)
            .map(|warning| mask_secrets(warning, secrets, DATABASE_AGENT_MAX_WARNING_LENGTH))
            .collect(),
        seconds_since_stats_reset: read.seconds_since_stats_reset,
        target,
        check_results: (!work.checks.is_empty() && !has_busy_warning).then_some(check_results),
        lineage: lineage_edges,
        is_view_lineage_complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check_types::{CUSTOM_SQL, NULL_PERCENT, ROW_COUNT};
    use crate::session::fake_mysql::{spawn, FakeCol, FakeReply, FakeVal};
    use crate::work::DatabaseAgentFreshnessRead;
    use ou_testkit::{FreshMySql, MySqlLogin};
    use ou_tls::testing::{
        cases, mysql_over_tls, postgres_over_tls, Certificate, Speaks, TestError, Wanted,
        NO_USER_IS_LET_IN,
    };
    use sqlx::postgres::PgConnection;
    use sqlx::{AssertSqlSafe, Connection, Executor};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn login(user: &str, pass: &str) -> DatabaseLogin {
        DatabaseLogin {
            username: user.to_string(),
            password: pass.to_string(),
            source: "TEST_ENV".to_string(),
        }
    }

    fn base_work(engine: DatabaseAgentEngine, db: Option<&str>) -> DatabaseAgentWork {
        DatabaseAgentWork {
            data_store_id: "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d".to_string(),
            engine,
            database_name: db.map(str::to_string),
            max_tables: 500,
            max_columns: 5000,
            exclusions: Vec::new(),
            checks: Vec::new(),
            freshness_reads: Vec::new(),
            wait_when_busy: false,
            reads_view_lineage: false,
        }
    }

    #[test]
    fn passwords_are_masked_in_what_is_reported() {
        assert_eq!(
            mask_secrets(
                "password authentication failed: s3cret!",
                &["s3cret!", "ab"],
                1000
            ),
            "password authentication failed: [redacted]"
        );
        assert_eq!(mask_secrets("abcdef", &[], 3), "abc");
        let debug_login = format!("{:?}", login("reader", "top-secret-password"));
        assert!(debug_login.contains("reader"));
        assert!(!debug_login.contains("top-secret-password"));
    }

    /// It remembers nobody's login yet, and speaks no TLS.
    #[tokio::test]
    async fn a_mysql_that_has_just_started_lets_the_agent_in() -> TestResult {
        for account in [MySqlLogin::CachingSha2, MySqlLogin::Sha256] {
            let database = FreshMySql::start(MySqlLogin::CachingSha2, account, None).await?;
            let reader = login(FreshMySql::USER, FreshMySql::PASSWORD);
            let settings = ReaderSettings {
                engine: DatabaseAgentEngine::Mysql,
                host: "127.0.0.1".to_string(),
                port: database.port(),
                tls: DatabaseTlsMode::Off,
                ca_pem: None,
                catalog_login: reader.clone(),
                checks_login: reader.clone(),
                runs_checks: true,
                runs_custom_sql: false,
            };
            let session = open_session(&settings, &reader, None).await;
            assert!(session.is_ok(), "{account:?}: {:?}", session.err());
            assert_eq!(database.signed_in(), 1);
        }
        Ok(())
    }

    /// What comes of a session with the database on `port` of this machine, which lets nobody in,
    /// for one who trusts what `ca` signed.
    async fn why_not(
        engine: DatabaseAgentEngine,
        port: u16,
        ca: &Certificate,
    ) -> Result<String, TestError> {
        let reader = login("reader", "a made-up password");
        let settings = ReaderSettings {
            engine,
            host: "localhost".to_string(),
            port,
            tls: DatabaseTlsMode::Verify,
            ca_pem: Some(ca.pem()?.into_bytes()),
            catalog_login: reader.clone(),
            checks_login: reader.clone(),
            runs_checks: true,
            runs_custom_sql: false,
        };
        let ended = open_session(&settings, &reader, Some("app")).await;
        Ok(ended.err().ok_or("nobody is let in")?.to_string())
    }

    /// A MySQL 5.7 as Oracle builds it has no elliptic curve, and rustls no other key exchange.
    #[tokio::test]
    async fn a_mysql_5_7_is_reached_over_tls() -> Result<(), TestError> {
        let certificate = Certificate::self_signed(Wanted::default())?;
        let server = mysql_over_tls(Speaks::MySql57, &certificate, None).await?;
        let said = why_not(DatabaseAgentEngine::Mysql, server.port(), &certificate).await?;
        assert!(said.contains(NO_USER_IS_LET_IN), "{said}");
        Ok(())
    }

    /// The certificates people make themselves are taken as the AI agent beside this takes them,
    /// and a refusal says what to do (#18645).
    #[tokio::test]
    async fn a_databases_certificate_is_taken_or_refused_with_what_to_do() -> Result<(), TestError>
    {
        for engine in [DatabaseAgentEngine::Postgresql, DatabaseAgentEngine::Mysql] {
            for case in cases()? {
                let kind = format!("{engine:?}, {}", case.kind);
                let speaks = Speaks::Tls13;
                let server = match engine {
                    DatabaseAgentEngine::Postgresql => {
                        postgres_over_tls(speaks, &case.certificate, None).await?
                    }
                    DatabaseAgentEngine::Mysql => {
                        mysql_over_tls(speaks, &case.certificate, None).await?
                    }
                };
                let said = why_not(engine, server.port(), &case.ca).await?;
                // Node's driver for MySQL never looked at the name.
                let looks_at_names = engine == DatabaseAgentEngine::Postgresql;
                let is_checked = |words: &&str| looks_at_names || !words.starts_with("Host:");
                let Some(words) = case.refused.filter(is_checked) else {
                    assert!(said.contains(NO_USER_IS_LET_IN), "{kind}: {said}");
                    continue;
                };
                assert!(said.starts_with("Could not connect to "), "{kind}: {said}");
                assert!(
                    said.contains(": the server's TLS certificate "),
                    "{kind}: {said}"
                );
                assert!(said.contains(words), "{kind}: {said}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn collect_database_refuses_off_mismatch_missing_pg_db_and_masks_connect_errors() {
        let work = base_work(DatabaseAgentEngine::Postgresql, Some("postgres"));
        let off = collect_database(&work, None, None, None).await;
        assert_eq!(off.error.as_deref(), Some(OFF_REFUSAL));

        let mysql_settings = ReaderSettings {
            engine: DatabaseAgentEngine::Mysql,
            host: "127.0.0.1".to_string(),
            port: 1,
            tls: DatabaseTlsMode::Off,
            ca_pem: None,
            catalog_login: login("u", "super-secret-pass"),
            checks_login: login("u", "super-secret-pass"),
            runs_checks: true,
            runs_custom_sql: false,
        };
        let mismatch = collect_database(&work, Some(&mysql_settings), None, None).await;
        assert!(mismatch
            .error
            .as_deref()
            .is_some_and(|e| e.contains("MySQL") && e.contains("PostgreSQL")));

        let pg_settings = ReaderSettings {
            engine: DatabaseAgentEngine::Postgresql,
            host: "127.0.0.1".to_string(),
            port: 1,
            tls: DatabaseTlsMode::NoVerify,
            ca_pem: None,
            catalog_login: login("u", "super-secret-pass"),
            checks_login: login("u", "super-secret-pass"),
            runs_checks: true,
            runs_custom_sql: false,
        };
        let no_db = collect_database(
            &base_work(DatabaseAgentEngine::Postgresql, None),
            Some(&pg_settings),
            None,
            None,
        )
        .await;
        assert!(no_db
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Name the database")));

        let unreachable = collect_database(&work, Some(&pg_settings), None, None).await;
        assert!(unreachable.error.is_some());
        assert!(!unreachable
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("super-secret-pass"));

        // Verify TLS option builders for PG Verify+CA and MySQL Verify+CA / NoVerify.
        let mut pg_verify = pg_settings.clone();
        pg_verify.tls = DatabaseTlsMode::Verify;
        pg_verify.ca_pem = Some(b"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----".to_vec());
        assert!(
            open_session(&pg_verify, &pg_verify.catalog_login, Some("app"))
                .await
                .is_err()
        );

        let mut my_verify = mysql_settings.clone();
        my_verify.tls = DatabaseTlsMode::Verify;
        my_verify.ca_pem = Some(b"-----BEGIN CERTIFICATE-----\n-----END CERTIFICATE-----".to_vec());
        assert!(
            open_session(&my_verify, &my_verify.catalog_login, Some("app"))
                .await
                .is_err()
        );

        my_verify.tls = DatabaseTlsMode::NoVerify;
        my_verify.ca_pem = None;
        assert!(open_session(&my_verify, &my_verify.catalog_login, None)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn collect_database_runs_end_to_end_on_live_postgres() -> TestResult {
        let Ok(pg_url) = std::env::var("OU_TEST_PG_URL") else {
            if std::env::var("OU_TEST_REQUIRE_SERVICES").as_deref() == Ok("1") {
                return Err("OU_TEST_PG_URL is required when OU_TEST_REQUIRE_SERVICES=1".into());
            }
            return Ok(());
        };
        let parsed = pg_url
            .strip_prefix("postgres://")
            .or_else(|| pg_url.strip_prefix("postgresql://"))
            .ok_or("invalid OU_TEST_PG_URL")?;
        let (creds, host_and_db) = parsed.split_once('@').ok_or("missing @")?;
        let (user, pass) = creds.split_once(':').ok_or("missing :")?;
        let (host_port, db) = host_and_db.split_once('/').ok_or("missing /db")?;
        let (host, port_str) = host_port.split_once(':').ok_or("missing :port")?;
        let port: u16 = port_str.parse()?;

        let schema = format!(
            "ou_da_reader_{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        );
        let mut admin = PgConnection::connect(&pg_url).await?;
        admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "CREATE SCHEMA \"{schema}\";
                 CREATE TABLE \"{schema}\".\"orders\" (
                     id integer NOT NULL,
                     status text,
                     updated_at timestamptz NOT NULL
                 );
                 CREATE VIEW \"{schema}\".\"orders_v\" AS SELECT id, status FROM \"{schema}\".\"orders\";
                 INSERT INTO \"{schema}\".\"orders\" VALUES
                     (1, 'open', NOW() - INTERVAL '30 seconds'),
                     (2, NULL, NOW() - INTERVAL '10 seconds');"
            ))))
            .await?;

        let mut work = base_work(DatabaseAgentEngine::Postgresql, Some(db));
        work.reads_view_lineage = true;
        work.wait_when_busy = true;
        work.checks = vec![
            DatabaseAgentCheck {
                check_id: "11111111-1111-4111-8111-111111111111".to_string(),
                check_type: ROW_COUNT.to_string(),
                schema_name: schema.clone(),
                table_name: "orders".to_string(),
                column_name: None,
                segment_column: None,
                accepted_values: None,
                pattern: None,
                reference_schema_name: None,
                reference_table_name: None,
                reference_column_name: None,
                custom_sql: None,
                sample_percent: None,
            },
            DatabaseAgentCheck {
                check_id: "22222222-2222-4222-8222-222222222222".to_string(),
                check_type: NULL_PERCENT.to_string(),
                schema_name: schema.clone(),
                table_name: "orders".to_string(),
                column_name: Some("status".to_string()),
                segment_column: None,
                accepted_values: None,
                pattern: None,
                reference_schema_name: None,
                reference_table_name: None,
                reference_column_name: None,
                custom_sql: None,
                sample_percent: None,
            },
            DatabaseAgentCheck {
                check_id: "33333333-3333-4333-8333-333333333333".to_string(),
                check_type: CUSTOM_SQL.to_string(),
                schema_name: schema.clone(),
                table_name: "orders".to_string(),
                column_name: None,
                segment_column: None,
                accepted_values: None,
                pattern: None,
                reference_schema_name: None,
                reference_table_name: None,
                reference_column_name: None,
                custom_sql: Some(format!("SELECT COUNT(*) FROM \"{schema}\".\"orders\"")),
                sample_percent: None,
            },
            DatabaseAgentCheck {
                check_id: "44444444-4444-4444-8444-444444444444".to_string(),
                check_type: NULL_PERCENT.to_string(),
                schema_name: schema.clone(),
                table_name: "missing_tbl".to_string(),
                column_name: Some("status".to_string()),
                segment_column: None,
                accepted_values: None,
                pattern: None,
                reference_schema_name: None,
                reference_table_name: None,
                reference_column_name: None,
                custom_sql: None,
                sample_percent: None,
            },
        ];
        work.freshness_reads = vec![
            DatabaseAgentFreshnessRead {
                table_key: format!("{schema}.orders"),
                schema_name: schema.clone(),
                table_name: "orders".to_string(),
                column_name: "updated_at".to_string(),
            },
            DatabaseAgentFreshnessRead {
                table_key: format!("{schema}.missing_tbl"),
                schema_name: schema.clone(),
                table_name: "missing_tbl".to_string(),
                column_name: "updated_at".to_string(),
            },
        ];

        // Use distinct checks_login.source so the separate checks_session open/close path runs too.
        let mut checks_login = login(user, pass);
        checks_login.source = "CHECKS_ENV".to_string();
        let settings = ReaderSettings {
            engine: DatabaseAgentEngine::Postgresql,
            host: host.to_string(),
            port,
            tls: DatabaseTlsMode::Off,
            ca_pem: None,
            catalog_login: login(user, pass),
            checks_login,
            runs_checks: true,
            runs_custom_sql: true,
        };

        let report =
            collect_database(&work, Some(&settings), Some(host.to_string()), Some(port)).await;

        // Also test runs_checks = false refusal path.
        let mut no_checks_settings = settings.clone();
        no_checks_settings.runs_checks = false;
        let checks_off = collect_database(&work, Some(&no_checks_settings), None, None).await;

        let _ = admin
            .execute(sqlx::raw_sql(AssertSqlSafe(format!(
                "DROP SCHEMA IF EXISTS \"{schema}\" CASCADE"
            ))))
            .await;
        let _ = admin.close().await;

        assert!(report.error.is_none(), "error: {:?}", report.error);
        let snap = report.snapshot.ok_or("expected snapshot")?;
        let orders = snap
            .tables
            .iter()
            .find(|t| t.schema == schema && t.name == "orders")
            .ok_or("expected orders table")?;
        assert_eq!(orders.is_change_time_from_data, Some(true));
        assert!(orders.seconds_since_change.is_some());
        let results = snap.check_results.ok_or("expected check_results")?;
        assert_eq!(results.len(), 4);
        assert_eq!(results[0].values[0].value, 2.0);
        assert_eq!(results[1].values[0].value, 50.0);
        assert_eq!(results[2].values[0].value, 2.0);
        assert!(results[3].error.is_some());
        assert!(snap
            .lineage
            .as_ref()
            .is_some_and(|edges| edges.iter().any(|e| e.downstream_table == "orders_v")));
        assert!(snap.warnings.iter().any(|w| w.contains("missing_tbl")));

        let off_snap = checks_off.snapshot.ok_or("expected checks_off snapshot")?;
        let off_results = off_snap.check_results.ok_or("expected off check_results")?;
        assert!(off_results
            .iter()
            .all(|r| r.error.as_deref() == Some(CHECKS_OFF_REFUSAL)));
        Ok(())
    }

    #[tokio::test]
    async fn collect_database_mysql_handles_busy_and_query_errors() -> TestResult {
        let busy = Arc::new(AtomicBool::new(true));
        let busy_bg = Arc::clone(&busy);
        let port = spawn(move |sql| {
            if sql.contains("information_schema.TABLES") {
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::text("table_schema"),
                        FakeCol::text("table_name"),
                        FakeCol::text("table_type"),
                        FakeCol::text("estimated_rows"),
                        FakeCol::text("size_bytes"),
                        FakeCol::text("seconds_since_change"),
                    ],
                    rows: vec![vec![
                        FakeVal::Text(b"app".to_vec()),
                        FakeVal::Text(b"orders".to_vec()),
                        FakeVal::Text(b"BASE TABLE".to_vec()),
                        FakeVal::Text(b"10".to_vec()),
                        FakeVal::Text(b"1024".to_vec()),
                        FakeVal::Text(b"5".to_vec()),
                    ]],
                };
            }
            if sql.contains("performance_schema.table_io_waits_summary_by_table") {
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::text("table_schema"),
                        FakeCol::text("table_name"),
                        FakeCol::text("write_count"),
                        FakeCol::text("read_count"),
                    ],
                    rows: vec![],
                };
            }
            if sql.contains("performance_schema.global_status") {
                return FakeReply::Rows {
                    cols: vec![FakeCol::text("seconds")],
                    rows: vec![vec![FakeVal::Text(b"100".to_vec())]],
                };
            }
            if sql.contains("information_schema.COLUMNS") {
                return FakeReply::Rows {
                    cols: vec![
                        FakeCol::text("table_schema"),
                        FakeCol::text("table_name"),
                        FakeCol::text("column_name"),
                        FakeCol::text("data_type"),
                        FakeCol::text("is_nullable"),
                        FakeCol::text("ordinal_position"),
                    ],
                    rows: vec![vec![
                        FakeVal::Text(b"app".to_vec()),
                        FakeVal::Text(b"orders".to_vec()),
                        FakeVal::Text(b"updated_at".to_vec()),
                        FakeVal::Text(b"datetime".to_vec()),
                        FakeVal::Text(b"NO".to_vec()),
                        FakeVal::Text(b"1".to_vec()),
                    ]],
                };
            }
            if sql.contains("Threads_running") {
                let n = if busy_bg.load(Ordering::SeqCst) {
                    b"80".to_vec()
                } else {
                    b"1".to_vec()
                };
                return FakeReply::Rows {
                    cols: vec![FakeCol::text("Value")],
                    rows: vec![vec![FakeVal::Text(n)]],
                };
            }
            if sql.contains("@@max_connections") {
                return FakeReply::Rows {
                    cols: vec![FakeCol::text("max_connections")],
                    rows: vec![vec![FakeVal::Text(b"100".to_vec())]],
                };
            }
            if sql.contains("MAX(`updated_at`)") || sql.contains("COUNT(*)") {
                return FakeReply::Err(1142, "denied with secret-mysql-pw".to_string());
            }
            FakeReply::Ok
        })
        .await?;

        let settings = ReaderSettings {
            engine: DatabaseAgentEngine::Mysql,
            host: "127.0.0.1".to_string(),
            port,
            tls: DatabaseTlsMode::Off,
            ca_pem: None,
            catalog_login: login("root", "secret-mysql-pw"),
            checks_login: login("root", "secret-mysql-pw"),
            runs_checks: true,
            runs_custom_sql: false,
        };
        let mut work = base_work(DatabaseAgentEngine::Mysql, Some("app"));
        work.wait_when_busy = true;
        work.checks.push(DatabaseAgentCheck {
            check_id: "55555555-5555-4555-8555-555555555555".to_string(),
            check_type: ROW_COUNT.to_string(),
            schema_name: "app".to_string(),
            table_name: "orders".to_string(),
            column_name: None,
            segment_column: None,
            accepted_values: None,
            pattern: None,
            reference_schema_name: None,
            reference_table_name: None,
            reference_column_name: None,
            custom_sql: None,
            sample_percent: None,
        });
        work.freshness_reads.push(DatabaseAgentFreshnessRead {
            table_key: "app.orders".to_string(),
            schema_name: "app".to_string(),
            table_name: "orders".to_string(),
            column_name: "updated_at".to_string(),
        });

        // When busy: checks wait, busy warning emitted, check_results is None.
        let busy_report = collect_database(&work, Some(&settings), None, None).await;
        let busy_snap = busy_report.snapshot.ok_or("expected busy snapshot")?;
        assert!(busy_snap
            .warnings
            .iter()
            .any(|w| w == BUSY_DATABASE_WARNING));
        assert!(busy_snap.check_results.is_none());

        // When not busy: check & freshness errors mask password cleanly.
        busy.store(false, Ordering::SeqCst);
        let err_report = collect_database(&work, Some(&settings), None, None).await;
        let err_snap = err_report.snapshot.ok_or("expected err snapshot")?;
        let res = err_snap.check_results.ok_or("expected check_results")?;
        assert!(res[0]
            .error
            .as_deref()
            .is_some_and(|e| e.contains("[redacted]") && !e.contains("secret-mysql-pw")));
        assert!(err_snap
            .warnings
            .iter()
            .any(|w| w.contains("[redacted]") && !w.contains("secret-mysql-pw")));
        Ok(())
    }
}
