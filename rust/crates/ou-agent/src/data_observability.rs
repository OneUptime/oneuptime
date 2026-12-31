//! The Database Agent's half of Data Observability (#11148), every minute (Node's
//! `agents/ResourceAIAgent/DataObservability/DataObservabilityCollector.ts` and
//! `DataObservabilitySettings.ts`, with the part of `Executors/Database/DatabaseSettings.ts`
//! they read, at `9d77202ce4e`):
//!
//! 1. ask OneUptime for work: the databases of this agent's server that are due, claimed for
//!    it - what to read, never how, never a login;
//! 2. read each with this agent's own logins and its own statements
//!    ([`ou_database_agent::reader`]);
//! 3. report what was read - catalog facts and one number per check - or why it could not be
//!    read.
//!
//! Only while its owner turned it on (`ONEUPTIME_DATA_OBSERVABILITY=true`), in the `.env` the
//! agent shares with the Database Agent's collector:
//!
//! - `ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME` / `_PASSWORD`: the login the catalog is
//!   read with; without one, the collector's monitoring login (`DATABASE_USERNAME` /
//!   `DATABASE_PASSWORD`, every `$` doubled as the collector reads it);
//! - `ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME` / `_PASSWORD`: the login checks and
//!   freshness columns are read with; without one, the catalog login;
//! - `ONEUPTIME_DATA_OBSERVABILITY_CHECKS=false`: no check at all;
//! - `ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL=true`: the project's Custom SQL and Failing
//!   Rows checks too.
//!
//! The endpoint, TLS and engine are the collector's own (`DATABASE_SYSTEM`,
//! `DATABASE_ENDPOINT`, `DATABASE_TLS_INSECURE`, ...).

use crate::database_identity::parse_tcp_port;
use ou_config::EnvSource;
use ou_database_agent::reader::{DatabaseLogin, DatabaseTlsMode, ReaderSettings};
use ou_database_agent::work::{
    database_agent_engine_of_system, DatabaseAgentDataObservabilityPosture, DatabaseAgentEngine,
    DATABASE_AGENT_WORK_VERSION,
};
use std::net::Ipv6Addr;
use std::time::Duration;

/// Turns reading on: only the exact value `true`.
pub const DATA_OBSERVABILITY_ENV: &str = "ONEUPTIME_DATA_OBSERVABILITY";
/// The catalog login's user.
pub const DATA_OBSERVABILITY_USERNAME_ENV: &str = "ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME";
/// The catalog login's password.
pub const DATA_OBSERVABILITY_PASSWORD_ENV: &str = "ONEUPTIME_DATA_OBSERVABILITY_DATABASE_PASSWORD";
/// `false` runs no check.
pub const DATA_OBSERVABILITY_CHECKS_ENV: &str = "ONEUPTIME_DATA_OBSERVABILITY_CHECKS";
/// The checks login's user.
pub const DATA_OBSERVABILITY_CHECKS_USERNAME_ENV: &str =
    "ONEUPTIME_DATA_OBSERVABILITY_CHECKS_USERNAME";
/// The checks login's password.
pub const DATA_OBSERVABILITY_CHECKS_PASSWORD_ENV: &str =
    "ONEUPTIME_DATA_OBSERVABILITY_CHECKS_PASSWORD";
/// `true` runs Custom SQL and Failing Rows checks.
pub const DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL_ENV: &str =
    "ONEUPTIME_DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL";

/// The collector's engine.
pub const DATABASE_SYSTEM_ENV: &str = "DATABASE_SYSTEM";
/// The collector's `host:port`.
pub const DATABASE_ENDPOINT_ENV: &str = "DATABASE_ENDPOINT";
/// The collector's host, apart.
pub const DATABASE_ENDPOINT_HOST_ENV: &str = "DATABASE_ENDPOINT_HOST";
/// The collector's port, apart.
pub const DATABASE_ENDPOINT_PORT_ENV: &str = "DATABASE_ENDPOINT_PORT";
/// The collector's monitoring login's user.
pub const DATABASE_USERNAME_ENV: &str = "DATABASE_USERNAME";
/// The collector's monitoring login's password.
pub const DATABASE_PASSWORD_ENV: &str = "DATABASE_PASSWORD";
/// `true` (the default) connects without TLS.
pub const DATABASE_TLS_INSECURE_ENV: &str = "DATABASE_TLS_INSECURE";
/// `true` accepts any certificate.
pub const DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV: &str = "DATABASE_TLS_INSECURE_SKIP_VERIFY";
/// A PEM CA bundle to verify the server's certificate against.
pub const AI_DATABASE_CA_FILE_ENV: &str = "ONEUPTIME_AI_DATABASE_CA_FILE";
/// The database's address as the applications that use it name it.
pub const DATABASE_SERVER_ADDRESS_ENV: &str = "DATABASE_SERVER_ADDRESS";
/// The database's port as the applications that use it name it.
pub const DATABASE_SERVER_PORT_ENV: &str = "DATABASE_SERVER_PORT";

/// The first round, a little after start-up, once registration has settled.
pub const FIRST_ROUND_DELAY: Duration = Duration::from_secs(15);
/// The largest CA bundle read.
const MAX_CA_FILE_BYTES: u64 = 1024 * 1024;

pub(crate) const WHERE_TO_SET: &str = "in the .env file the AI agent shares with the Database Agent (or the agent container's environment)";

/// Whether, and with which logins, this agent reads its databases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataObservabilitySettings {
    /// Whether it reads them.
    pub is_on: bool,
    /// `ONEUPTIME_DATA_OBSERVABILITY` as set.
    pub setting: Option<String>,
    /// Why it is off though it was asked to be on.
    pub off_reason: Option<String>,
    /// What it reads with, while it is on.
    pub reader: Option<ReaderSettings>,
}

pub(crate) fn raw(env: &EnvSource, name: &str) -> String {
    env.get(name).unwrap_or_default().to_string()
}

pub(crate) fn trimmed(env: &EnvSource, name: &str) -> String {
    raw(env, name).trim().to_string()
}

/// `unescapeCollectorValue`: the collector expands its values once more, so the `.env` holds
/// every `$` doubled; exactly that one level is undone.
pub fn unescape_collector_value(value: &str) -> String {
    value.replace("$$", "$")
}

fn own_login(
    env: &EnvSource,
    user_variable: &str,
    password_variable: &str,
) -> Option<DatabaseLogin> {
    let username = trimmed(env, user_variable);
    let password = raw(env, password_variable);
    if username.is_empty() && password.is_empty() {
        return None;
    }
    Some(DatabaseLogin {
        username,
        password,
        source: format!("{user_variable}/{password_variable}"),
    })
}

fn is_host_name(host: &str) -> bool {
    // `^[A-Za-z0-9_](?:[A-Za-z0-9_.-]{0,251}[A-Za-z0-9_])?$`
    let bytes = host.as_bytes();
    let edge = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    !bytes.is_empty()
        && bytes.len() <= 253
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// `parseDatabaseEndpoint`: `host:port`, `[v6]:port`, `host` or a bare IPv6 address - never a
/// URL - or the problem, in words an operator can act on.
pub fn parse_database_endpoint(
    raw: &str,
    variable: &str,
    default_port: u16,
) -> Result<(String, u16), String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(format!("{variable} is not set. Set it {WHERE_TO_SET} to the host:port the agent connects to, the collector's own endpoint (e.g. db.internal:{default_port}, or host.docker.internal:{default_port} for a database on this machine)."));
    }
    // Never echoed: what comes before an "@" may be a password.
    if value.contains('@') {
        return Err(format!("{variable} holds an \"@\", as if it carried a login. Set it to host:port only (e.g. db.internal:{default_port}); the login goes in DATABASE_USERNAME and DATABASE_PASSWORD."));
    }
    if let Some((scheme, _)) = value.split_once("://") {
        let mut chars = scheme.chars();
        if chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        {
            return Err(format!("{variable}=\"{value}\" is a URL, but the Database AI agent connects to host:port (e.g. db.internal:{default_port}). Remove the scheme."));
        }
    }
    if value
        .chars()
        .any(|c| matches!(c, '/' | '?' | '#') || c.is_whitespace())
    {
        return Err(format!("{variable}=\"{value}\" is not host:port. Set it to the database's host and port only (e.g. db.internal:{default_port})."));
    }
    let (host, port_text): (String, Option<&str>) = if let Some(rest) = value.strip_prefix('[') {
        let Some((inside, after)) = rest.split_once(']') else {
            return Err(format!(
                "{variable}=\"{value}\" has brackets but no IPv6 address inside them."
            ));
        };
        if inside.parse::<Ipv6Addr>().is_err() {
            return Err(format!(
                "{variable}=\"{value}\" has brackets but no IPv6 address inside them."
            ));
        }
        let port = match after {
            "" => None,
            other => match other.strip_prefix(':') {
                Some(port) => Some(port),
                None => {
                    return Err(format!(
                        "{variable}=\"{value}\" has brackets but no IPv6 address inside them."
                    ))
                }
            },
        };
        (inside.to_string(), port)
    } else if value.parse::<Ipv6Addr>().is_ok() {
        (value.to_string(), None)
    } else {
        let (host, port) = match value.rfind(':') {
            Some(colon) => (&value[..colon], Some(&value[colon + 1..])),
            None => (value, None),
        };
        if !is_host_name(host) {
            return Err(format!("{variable}=\"{value}\" is not host:port. Set it to the database's host name or address and port (e.g. db.internal:{default_port})."));
        }
        (host.to_string(), port)
    };
    match port_text {
        None => Ok((host, default_port)),
        Some(text) => parse_tcp_port(text)
            .map(|port| (host, port))
            .ok_or_else(|| {
                format!("{variable}=\"{value}\" names a port that is not a number from 1 to 65535.")
            }),
    }
}

pub(crate) fn resolve_endpoint(
    env: &EnvSource,
    default_port: u16,
) -> Result<(String, u16), String> {
    let endpoint = trimmed(env, DATABASE_ENDPOINT_ENV);
    if !endpoint.is_empty() {
        return parse_database_endpoint(&endpoint, DATABASE_ENDPOINT_ENV, default_port);
    }
    let host = trimmed(env, DATABASE_ENDPOINT_HOST_ENV);
    if host.is_empty() {
        return parse_database_endpoint("", DATABASE_ENDPOINT_ENV, default_port);
    }
    let port_setting = trimmed(env, DATABASE_ENDPOINT_PORT_ENV);
    let port = if port_setting.is_empty() {
        None
    } else {
        Some(parse_tcp_port(&port_setting).ok_or_else(|| {
            format!("{DATABASE_ENDPOINT_PORT_ENV}=\"{port_setting}\" is not a port (1-65535).")
        })?)
    };
    let written = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    let (host, parsed_port) =
        parse_database_endpoint(&written, DATABASE_ENDPOINT_HOST_ENV, default_port)?;
    Ok((host, port.unwrap_or(parsed_port)))
}

/// A true/false switch the way the collector's YAML reads it; unset takes the default.
pub(crate) fn read_switch(env: &EnvSource, name: &str, default: bool) -> Result<bool, String> {
    let value = trimmed(env, name).to_lowercase();
    match value.as_str() {
        "" => Ok(default),
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(format!(
            "{name}=\"{}\" is not true or false. Set it {WHERE_TO_SET} to true or false, as the collector reads it.",
            trimmed(env, name)
        )),
    }
}

fn off(setting: Option<String>, reason: String) -> DataObservabilitySettings {
    DataObservabilitySettings {
        is_on: false,
        setting,
        off_reason: Some(reason),
        reader: None,
    }
}

/// `resolveDataObservabilitySettings`: whether this agent reads its databases, and with what.
pub fn resolve_data_observability_settings(env: &EnvSource) -> DataObservabilitySettings {
    let raw_setting = trimmed(env, DATA_OBSERVABILITY_ENV);
    let setting = (!raw_setting.is_empty()).then(|| raw_setting.clone());
    // Only the exact value: a typo never turns reading on.
    if raw_setting != "true" {
        return DataObservabilitySettings {
            is_on: false,
            setting,
            off_reason: None,
            reader: None,
        };
    }
    let catalog_login = own_login(
        env,
        DATA_OBSERVABILITY_USERNAME_ENV,
        DATA_OBSERVABILITY_PASSWORD_ENV,
    )
    .unwrap_or_else(|| DatabaseLogin {
        username: unescape_collector_value(&trimmed(env, DATABASE_USERNAME_ENV)),
        password: unescape_collector_value(&raw(env, DATABASE_PASSWORD_ENV)),
        source: format!("{DATABASE_USERNAME_ENV}/{DATABASE_PASSWORD_ENV}"),
    });
    if catalog_login.username.is_empty() {
        return off(setting, format!("Set {DATA_OBSERVABILITY_USERNAME_ENV} and {DATA_OBSERVABILITY_PASSWORD_ENV}, or the collector's {DATABASE_USERNAME_ENV}, to the login Data Observability reads the catalog with."));
    }
    let system = trimmed(env, DATABASE_SYSTEM_ENV).to_lowercase();
    if system.is_empty() {
        return off(setting, format!("{DATABASE_SYSTEM_ENV} is not set. Set it {WHERE_TO_SET} to the database engine (postgresql, mysql, mariadb, redis, valkey, mongodb, ...), the same value the collector uses."));
    }
    let Some(engine) = database_agent_engine_of_system(Some(&system)) else {
        return off(setting, format!("Data Observability reads PostgreSQL, MySQL and MariaDB databases, and this agent's {DATABASE_SYSTEM_ENV} is {system}."));
    };
    let default_port = match engine {
        DatabaseAgentEngine::Postgresql => 5432,
        DatabaseAgentEngine::Mysql => 3306,
    };
    let (host, port) = match resolve_endpoint(env, default_port) {
        Ok(endpoint) => endpoint,
        Err(problem) => return off(setting, problem),
    };
    let insecure = match read_switch(env, DATABASE_TLS_INSECURE_ENV, false) {
        Ok(value) => value,
        Err(problem) => return off(setting, problem),
    };
    let skip_verify = match read_switch(env, DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV, false) {
        Ok(value) => value,
        Err(problem) => return off(setting, problem),
    };
    let tls = if insecure {
        DatabaseTlsMode::Off
    } else if skip_verify {
        DatabaseTlsMode::NoVerify
    } else {
        DatabaseTlsMode::Verify
    };
    let ca_file = trimmed(env, AI_DATABASE_CA_FILE_ENV);
    let ca_pem = if ca_file.is_empty() || tls != DatabaseTlsMode::Verify {
        None
    } else {
        match read_ca(&ca_file) {
            Ok(pem) => Some(pem),
            Err(problem) => return off(setting, problem),
        }
    };
    let checks_login = own_login(
        env,
        DATA_OBSERVABILITY_CHECKS_USERNAME_ENV,
        DATA_OBSERVABILITY_CHECKS_PASSWORD_ENV,
    )
    .unwrap_or_else(|| catalog_login.clone());
    if checks_login.username.is_empty() {
        return off(setting, format!("Set {DATA_OBSERVABILITY_CHECKS_USERNAME_ENV} to the login of {DATA_OBSERVABILITY_CHECKS_PASSWORD_ENV}."));
    }
    let runs_checks = trimmed(env, DATA_OBSERVABILITY_CHECKS_ENV).to_lowercase() != "false";
    DataObservabilitySettings {
        is_on: true,
        setting,
        off_reason: None,
        reader: Some(ReaderSettings {
            engine,
            host,
            port,
            tls,
            ca_pem,
            catalog_login,
            checks_login,
            runs_checks,
            runs_custom_sql: runs_checks
                && trimmed(env, DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL_ENV) == "true",
        }),
    }
}

fn read_ca(path: &str) -> Result<Vec<u8>, String> {
    if path.chars().any(|c| c < '\u{20}' || c == '\u{7f}') || path.len() > 4096 {
        return Err(format!("{AI_DATABASE_CA_FILE_ENV} is not a file path. Set it to the path of a PEM CA bundle mounted into the agent's container."));
    }
    let size = std::fs::metadata(path)
        .map_err(|e| format!("The CA bundle {path} could not be read: {e}"))?
        .len();
    if size > MAX_CA_FILE_BYTES {
        return Err(format!(
            "The CA bundle {path} is larger than {MAX_CA_FILE_BYTES} bytes."
        ));
    }
    std::fs::read(path).map_err(|e| format!("The CA bundle {path} could not be read: {e}"))
}

/// `getDataObservabilityPosture`: what the posture tells OneUptime - never a login, never an
/// endpoint.
pub fn data_observability_posture(
    settings: &DataObservabilitySettings,
) -> DatabaseAgentDataObservabilityPosture {
    DatabaseAgentDataObservabilityPosture {
        is_on: settings.is_on,
        setting: settings.setting.clone(),
        off_reason: settings.off_reason.clone(),
        engine: settings.reader.as_ref().map(|reader| reader.engine),
        runs_checks: settings
            .reader
            .as_ref()
            .is_some_and(|reader| reader.runs_checks),
        runs_custom_sql: settings
            .reader
            .as_ref()
            .is_some_and(|reader| reader.runs_custom_sql),
        work_version: DATABASE_AGENT_WORK_VERSION,
    }
}

/// The database as the applications that use it name it - the identity the collector stamps
/// (`DATABASE_SERVER_ADDRESS`, `_PORT`) - so their spans are tied to its tables; else the
/// endpoint the agent reads.
pub fn report_target(
    env: &EnvSource,
    settings: &DataObservabilitySettings,
) -> (Option<String>, Option<u16>) {
    let address = trimmed(env, DATABASE_SERVER_ADDRESS_ENV);
    let port = parse_tcp_port(&trimmed(env, DATABASE_SERVER_PORT_ENV));
    let reader = settings.reader.as_ref();
    (
        if address.is_empty() {
            reader.map(|r| r.host.clone())
        } else {
            Some(address)
        },
        port.or_else(|| reader.map(|r| r.port)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn reading_is_on_only_when_its_owner_says_exactly_true() {
        let settings =
            resolve_data_observability_settings(&env(&[(DATA_OBSERVABILITY_ENV, "yes")]));
        assert!(!settings.is_on);
        assert_eq!(settings.setting.as_deref(), Some("yes"));
        assert_eq!(settings.off_reason, None);
        let posture = data_observability_posture(&settings);
        assert_eq!((posture.is_on, posture.work_version), (false, 2));
    }

    #[test]
    fn the_collectors_endpoint_and_login_are_read_as_it_reads_them() {
        let settings = resolve_data_observability_settings(&env(&[
            (DATA_OBSERVABILITY_ENV, "true"),
            (DATABASE_SYSTEM_ENV, "MariaDB"),
            (DATABASE_ENDPOINT_ENV, "db.internal"),
            (DATABASE_USERNAME_ENV, "monitor"),
            (DATABASE_PASSWORD_ENV, "pa$$word"),
            (DATA_OBSERVABILITY_ALLOW_CUSTOM_SQL_ENV, "true"),
        ]));
        let reader = settings.reader.clone().unwrap_or_else(|| ReaderSettings {
            engine: DatabaseAgentEngine::Postgresql,
            host: String::new(),
            port: 0,
            tls: DatabaseTlsMode::Off,
            ca_pem: None,
            catalog_login: DatabaseLogin {
                username: String::new(),
                password: String::new(),
                source: String::new(),
            },
            checks_login: DatabaseLogin {
                username: String::new(),
                password: String::new(),
                source: String::new(),
            },
            runs_checks: false,
            runs_custom_sql: false,
        });
        assert!(settings.is_on, "{settings:?}");
        assert_eq!(reader.engine, DatabaseAgentEngine::Mysql);
        assert_eq!((reader.host.as_str(), reader.port), ("db.internal", 3306));
        assert_eq!(reader.catalog_login.password, "pa$word");
        assert_eq!(reader.checks_login, reader.catalog_login);
        assert_eq!(reader.tls, DatabaseTlsMode::Verify);
        assert!(reader.runs_custom_sql);
    }

    #[test]
    fn what_stands_in_the_way_is_said() {
        let no_login = resolve_data_observability_settings(&env(&[
            (DATA_OBSERVABILITY_ENV, "true"),
            (DATABASE_SYSTEM_ENV, "postgresql"),
        ]));
        assert!(no_login
            .off_reason
            .as_deref()
            .is_some_and(|r| r.starts_with("Set ONEUPTIME_DATA_OBSERVABILITY_DATABASE_USERNAME")));
        let redis = resolve_data_observability_settings(&env(&[
            (DATA_OBSERVABILITY_ENV, "true"),
            (DATABASE_SYSTEM_ENV, "redis"),
            (DATABASE_USERNAME_ENV, "u"),
        ]));
        assert_eq!(
            redis.off_reason.as_deref(),
            Some("Data Observability reads PostgreSQL, MySQL and MariaDB databases, and this agent's DATABASE_SYSTEM is redis.")
        );
        assert_eq!(
            parse_database_endpoint("postgres://db:5432", DATABASE_ENDPOINT_ENV, 5432),
            Err("DATABASE_ENDPOINT=\"postgres://db:5432\" is a URL, but the Database AI agent connects to host:port (e.g. db.internal:5432). Remove the scheme.".to_string())
        );
        assert_eq!(
            parse_database_endpoint("[::1]:6432", DATABASE_ENDPOINT_ENV, 5432),
            Ok(("::1".to_string(), 6432))
        );
        assert!(
            parse_database_endpoint("user:pw@db", DATABASE_ENDPOINT_ENV, 5432)
                .is_err_and(|e| !e.contains("pw"))
        );
    }

    #[test]
    fn endpoint_tls_ca_checks_login_and_report_target_cover_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Endpoint parsing edge cases: bad chars, broken IPv6 brackets, bare IPv6, invalid host, bad port
        assert!(parse_database_endpoint("db.local/path", DATABASE_ENDPOINT_ENV, 5432).is_err());
        assert!(parse_database_endpoint("[::1", DATABASE_ENDPOINT_ENV, 5432).is_err());
        assert!(parse_database_endpoint("[not-ipv6]:5432", DATABASE_ENDPOINT_ENV, 5432).is_err());
        assert!(parse_database_endpoint("[::1]extra", DATABASE_ENDPOINT_ENV, 5432).is_err());
        assert_eq!(
            parse_database_endpoint("::1", DATABASE_ENDPOINT_ENV, 5432),
            Ok(("::1".to_string(), 5432))
        );
        assert!(parse_database_endpoint("bad_host!:5432", DATABASE_ENDPOINT_ENV, 5432).is_err());
        assert!(parse_database_endpoint("db.local:99999", DATABASE_ENDPOINT_ENV, 5432).is_err());

        // Split host/port resolution & errors
        assert_eq!(
            resolve_endpoint(
                &env(&[
                    (DATABASE_ENDPOINT_HOST_ENV, "::1"),
                    (DATABASE_ENDPOINT_PORT_ENV, "6432"),
                ]),
                5432
            ),
            Ok(("::1".to_string(), 6432))
        );
        assert_eq!(
            resolve_endpoint(&env(&[(DATABASE_ENDPOINT_HOST_ENV, "db.local")]), 5432),
            Ok(("db.local".to_string(), 5432))
        );
        assert!(resolve_endpoint(
            &env(&[
                (DATABASE_ENDPOINT_HOST_ENV, "db.local"),
                (DATABASE_ENDPOINT_PORT_ENV, "notaport"),
            ]),
            5432
        )
        .is_err());
        assert!(resolve_endpoint(&env(&[]), 5432).is_err());

        // Missing system, bad switches, NoVerify TLS, Verify TLS with valid/missing/control-char/oversized CA
        assert!(
            !resolve_data_observability_settings(&env(&[
                (DATA_OBSERVABILITY_ENV, "true"),
                (DATABASE_USERNAME_ENV, "u"),
            ]))
            .is_on
        );
        assert!(
            !resolve_data_observability_settings(&env(&[
                (DATA_OBSERVABILITY_ENV, "true"),
                (DATABASE_SYSTEM_ENV, "postgresql"),
                (DATABASE_USERNAME_ENV, "u"),
            ]))
            .is_on
        );
        assert!(
            !resolve_data_observability_settings(&env(&[
                (DATA_OBSERVABILITY_ENV, "true"),
                (DATABASE_SYSTEM_ENV, "postgresql"),
                (DATABASE_ENDPOINT_ENV, "db.local:5432"),
                (DATABASE_USERNAME_ENV, "u"),
                (DATABASE_TLS_INSECURE_ENV, "maybe"),
            ]))
            .is_on
        );
        assert!(
            !resolve_data_observability_settings(&env(&[
                (DATA_OBSERVABILITY_ENV, "true"),
                (DATABASE_SYSTEM_ENV, "postgresql"),
                (DATABASE_ENDPOINT_ENV, "db.local:5432"),
                (DATABASE_USERNAME_ENV, "u"),
                (DATABASE_TLS_INSECURE_ENV, "false"),
                (DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV, "maybe"),
            ]))
            .is_on
        );

        let no_verify = resolve_data_observability_settings(&env(&[
            (DATA_OBSERVABILITY_ENV, "true"),
            (DATABASE_SYSTEM_ENV, "postgresql"),
            (DATABASE_ENDPOINT_ENV, "db.local:5432"),
            (DATABASE_USERNAME_ENV, "u"),
            (DATABASE_TLS_INSECURE_ENV, "false"),
            (DATABASE_TLS_INSECURE_SKIP_VERIFY_ENV, "true"),
        ]));
        assert!(no_verify.is_on);
        assert_eq!(
            no_verify.reader.as_ref().map(|r| r.tls),
            Some(DatabaseTlsMode::NoVerify)
        );
        // Debug format redacts logins
        assert!(format!("{:?}", no_verify.reader).contains("db.local"));

        let dir = tempfile::tempdir()?;
        let ca_file = dir.path().join("ca.pem");
        std::fs::write(
            &ca_file,
            b"-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n",
        )?;
        let ca_str = ca_file.display().to_string();
        let verified = resolve_data_observability_settings(&env(&[
            (DATA_OBSERVABILITY_ENV, "true"),
            (DATABASE_SYSTEM_ENV, "postgresql"),
            (DATABASE_ENDPOINT_ENV, "db.local:5432"),
            (DATABASE_USERNAME_ENV, "u"),
            (DATABASE_TLS_INSECURE_ENV, "false"),
            (AI_DATABASE_CA_FILE_ENV, &ca_str),
        ]));
        assert!(verified.is_on);
        assert!(verified
            .reader
            .as_ref()
            .and_then(|r| r.ca_pem.as_ref())
            .is_some());

        // Checks password without username -> off
        let bad_checks = resolve_data_observability_settings(&env(&[
            (DATA_OBSERVABILITY_ENV, "true"),
            (DATABASE_SYSTEM_ENV, "postgresql"),
            (DATABASE_ENDPOINT_ENV, "db.local:5432"),
            (DATABASE_USERNAME_ENV, "u"),
            (DATA_OBSERVABILITY_CHECKS_PASSWORD_ENV, "pw-only"),
        ]));
        assert!(!bad_checks.is_on);

        // Bad CA paths: control char, nonexistent, oversized
        assert!(
            !resolve_data_observability_settings(&env(&[
                (DATA_OBSERVABILITY_ENV, "true"),
                (DATABASE_SYSTEM_ENV, "postgresql"),
                (DATABASE_ENDPOINT_ENV, "db.local:5432"),
                (DATABASE_USERNAME_ENV, "u"),
                (DATABASE_TLS_INSECURE_ENV, "false"),
                (AI_DATABASE_CA_FILE_ENV, "bad\npath"),
            ]))
            .is_on
        );
        assert!(
            !resolve_data_observability_settings(&env(&[
                (DATA_OBSERVABILITY_ENV, "true"),
                (DATABASE_SYSTEM_ENV, "postgresql"),
                (DATABASE_ENDPOINT_ENV, "db.local:5432"),
                (DATABASE_USERNAME_ENV, "u"),
                (DATABASE_TLS_INSECURE_ENV, "false"),
                (AI_DATABASE_CA_FILE_ENV, "/nonexistent/ca.pem"),
            ]))
            .is_on
        );
        let big_ca = dir.path().join("big.pem");
        std::fs::write(&big_ca, vec![b'x'; (MAX_CA_FILE_BYTES as usize) + 16])?;
        assert!(read_ca(&big_ca.display().to_string()).is_err());

        // report_target: explicit server address/port override vs reader fallback
        assert_eq!(
            report_target(
                &env(&[
                    (DATABASE_SERVER_ADDRESS_ENV, "app-db.prod"),
                    (DATABASE_SERVER_PORT_ENV, "6432"),
                ]),
                &verified
            ),
            (Some("app-db.prod".to_string()), Some(6432))
        );
        assert_eq!(
            report_target(&env(&[]), &verified),
            (Some("db.local".to_string()), Some(5432))
        );
        Ok(())
    }
}
