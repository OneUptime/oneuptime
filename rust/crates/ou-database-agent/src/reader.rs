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
use sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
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
    match settings.engine {
        DatabaseAgentEngine::Postgresql => {
            let mut options = PgConnectOptions::new()
                .host(&settings.host)
                .port(settings.port)
                .username(&login.username)
                .password(&login.password)
                .ssl_mode(match settings.tls {
                    DatabaseTlsMode::Off => PgSslMode::Disable,
                    DatabaseTlsMode::Verify => PgSslMode::VerifyFull,
                    DatabaseTlsMode::NoVerify => PgSslMode::Require,
                });
            if let Some(name) = database_name {
                options = options.database(name);
            }
            if let (DatabaseTlsMode::Verify, Some(ca)) = (settings.tls, &settings.ca_pem) {
                options = options.ssl_root_cert_from_pem(ca.clone());
            }
            ReadOnlySession::open_postgres(options).await
        }
        DatabaseAgentEngine::Mysql => {
            let mut options = MySqlConnectOptions::new()
                .host(&settings.host)
                .port(settings.port)
                .username(&login.username)
                .password(&login.password)
                .ssl_mode(match settings.tls {
                    DatabaseTlsMode::Off => MySqlSslMode::Disabled,
                    DatabaseTlsMode::Verify => MySqlSslMode::VerifyIdentity,
                    DatabaseTlsMode::NoVerify => MySqlSslMode::Required,
                });
            if let Some(name) = database_name {
                options = options.database(name);
            }
            if let (DatabaseTlsMode::Verify, Some(ca)) = (settings.tls, &settings.ca_pem) {
                options = options.ssl_ca_from_pem(ca.clone());
            }
            ReadOnlySession::open_mysql(options).await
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
    match session.rows(&statement.sql, &params).await {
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
    }
}
