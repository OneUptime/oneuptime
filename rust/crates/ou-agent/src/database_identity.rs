//! Which database a Database Agent serves, said as the collector beside it says it (Node's
//! `resolveDatabaseIdentity` in `agents/ResourceAIAgent/Config.ts` at `9d77202ce4e`): the id
//! OneUptime gave the database (`DATABASE_SERVER_ID`), or its endpoint as applications name it,
//! `<system>|<address>[:<port>]` from `DATABASE_SYSTEM`, `DATABASE_SERVER_ADDRESS` and
//! `DATABASE_SERVER_PORT` - the names the agent's installer writes.

use crate::data_observability::{
    DATABASE_SERVER_ADDRESS_ENV, DATABASE_SERVER_PORT_ENV, DATABASE_SYSTEM_ENV,
};
use ou_config::EnvSource;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The id of the database in OneUptime, when its owner gave it.
pub const DATABASE_SERVER_ID_ENV: &str = "DATABASE_SERVER_ID";

/// A Database Agent's database.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DatabaseIdentity {
    /// What the agent registers as; none when its environment names no database.
    pub identifier: Option<String>,
    /// The database's id in OneUptime, when it was given one.
    pub resource_id: Option<String>,
    /// The database's engine and endpoint, for the agent's posture.
    pub details: Map<String, Value>,
}

/// A port from 1 to 65535.
pub fn parse_tcp_port(text: &str) -> Option<u16> {
    if text.is_empty() || text.len() > 5 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u16>().ok().filter(|port| *port >= 1)
}

/// `formatDatabaseHost`: lower-cased, with no trailing dot, an IPv6 address in brackets.
pub fn format_database_host(host: &str) -> String {
    let lower = host.trim().to_lowercase();
    let bare = lower
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(&lower);
    let bare = bare.trim_end_matches('.');
    if bare.contains(':') {
        format!("[{bare}]")
    } else {
        bare.to_string()
    }
}

/// `resolveDatabaseServerEndpoint`: the host and port an address names - `host`, `host:port`,
/// `[v6]:port` or SQL Server's `host,port` - the port set apart winning over the address's.
pub fn resolve_database_server_endpoint(address: &str, port: Option<u16>) -> (String, Option<u16>) {
    let value = address.trim();
    let split: Option<(&str, Option<&str>)> = if let Some(rest) = value.strip_prefix('[') {
        rest.split_once(']')
            .and_then(|(inside, after)| match after {
                "" => Some((inside, None)),
                other => other
                    .strip_prefix(':')
                    .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
                    .map(|port| (inside, Some(port))),
            })
    } else {
        let one_separator = |separator: char| {
            value.split_once(separator).filter(|(host, port)| {
                let port = port.trim_start();
                !host.is_empty()
                    && !host.contains([':', ',', '[', ']'])
                    && !port.is_empty()
                    && port.bytes().all(|b| b.is_ascii_digit())
            })
        };
        one_separator(':')
            .or_else(|| one_separator(','))
            .map(|(host, port)| (host, Some(port.trim_start())))
    };
    match split {
        Some((host, address_port)) => (
            format_database_host(host),
            port.or_else(|| address_port.and_then(parse_tcp_port)),
        ),
        None => (format_database_host(value), port),
    }
}

/// `buildDatabaseEndpointIdentifier`: `<system>|<address>[:<port>]`.
pub fn database_endpoint_identifier(system: &str, address: &str, port: Option<u16>) -> String {
    let (host, port) = resolve_database_server_endpoint(address, port);
    let port = port.map(|port| format!(":{port}")).unwrap_or_default();
    format!("{}|{host}{port}", system.trim().to_lowercase())
}

/// `resolveDatabaseIdentity`: `named` (`ONEUPTIME_AI_AGENT_RESOURCE_NAME`) first, then the
/// database's id, then its endpoint.
pub fn resolve_database_identity(env: &EnvSource, named: Option<&str>) -> DatabaseIdentity {
    let read = |name: &str| env.get(name).unwrap_or_default().trim().to_string();
    let uuid = |text: &str| Uuid::parse_str(text).ok().map(|id| id.to_string());
    let system = read(DATABASE_SYSTEM_ENV).to_lowercase();
    let address = read(DATABASE_SERVER_ADDRESS_ENV);
    let port_setting = read(DATABASE_SERVER_PORT_ENV);
    let port = parse_tcp_port(&port_setting);
    if !port_setting.is_empty() && port.is_none() {
        tracing::warn!("{DATABASE_SERVER_PORT_ENV}=\"{port_setting}\" is not a port (1-65535), so it is left out of this database's identity.");
    }
    let mut details = Map::new();
    if !system.is_empty() {
        details.insert("databaseSystem".to_string(), json!(system));
    }
    if !address.is_empty() {
        let (host, port) = resolve_database_server_endpoint(&address, port);
        details.insert("serverAddress".to_string(), json!(host));
        if let Some(port) = port {
            details.insert("serverPort".to_string(), json!(port));
        }
    }
    if let Some(named) = named.map(str::trim).filter(|name| !name.is_empty()) {
        return DatabaseIdentity {
            identifier: Some(named.to_string()),
            resource_id: uuid(named),
            details,
        };
    }
    let server_id = read(DATABASE_SERVER_ID_ENV);
    if !server_id.is_empty() {
        if let Some(id) = uuid(&server_id) {
            return DatabaseIdentity {
                identifier: Some(id.clone()),
                resource_id: Some(id),
                details,
            };
        }
        tracing::warn!("{DATABASE_SERVER_ID_ENV}=\"{server_id}\" is not a database id (a UUID), so the agent ignores it (like the collector does) and registers the database by its endpoint. Copy the id from the database's Documentation tab in OneUptime.");
    }
    DatabaseIdentity {
        identifier: (!system.is_empty() && !address.is_empty())
            .then(|| database_endpoint_identifier(&system, &address, port)),
        resource_id: None,
        details,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> EnvSource {
        EnvSource::from_pairs(pairs.iter().copied())
    }

    #[test]
    fn an_agent_is_known_by_the_endpoint_its_installer_wrote() {
        let identity = resolve_database_identity(
            &env(&[
                (DATABASE_SYSTEM_ENV, "PostgreSQL"),
                (DATABASE_SERVER_ADDRESS_ENV, "DB.example.com."),
                (DATABASE_SERVER_PORT_ENV, "5433"),
            ]),
            None,
        );
        assert_eq!(
            identity.identifier.as_deref(),
            Some("postgresql|db.example.com:5433")
        );
        assert_eq!(identity.resource_id, None);
        assert_eq!(
            Value::Object(identity.details),
            json!({ "databaseSystem": "postgresql", "serverAddress": "db.example.com", "serverPort": 5433 })
        );
        for (address, port, expected) in [
            ("db:6000", None, "mysql|db:6000"),
            ("db:6000", Some(3307), "mysql|db:3307"),
            ("[2001:DB8::1]:3306", None, "mysql|[2001:db8::1]:3306"),
            ("2001:db8::1", None, "mysql|[2001:db8::1]"),
            ("sql1, 1433", None, "mysql|sql1:1433"),
            ("db:99999", None, "mysql|db"),
        ] {
            assert_eq!(
                database_endpoint_identifier("mysql", address, port),
                expected
            );
        }
    }

    #[test]
    fn the_databases_own_id_comes_before_its_endpoint() {
        const ID: &str = "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d";
        let pairs = [
            (
                DATABASE_SERVER_ID_ENV,
                "0B6B4FD3-4D3F-4F2E-9F43-6A1E2F3B4C5D",
            ),
            (DATABASE_SYSTEM_ENV, "mysql"),
            (DATABASE_SERVER_ADDRESS_ENV, "db"),
        ];
        let identity = resolve_database_identity(&env(&pairs), None);
        assert_eq!(identity.identifier.as_deref(), Some(ID));
        assert_eq!(identity.resource_id.as_deref(), Some(ID));
        // A name set on the agent comes first; one that is no id pins no database.
        let named = resolve_database_identity(&env(&pairs), Some("orders"));
        assert_eq!(named.identifier.as_deref(), Some("orders"));
        assert_eq!(named.resource_id, None);
        // An id that is none is left, and nothing named is said to be nothing.
        let not_an_id = resolve_database_identity(&env(&[(DATABASE_SERVER_ID_ENV, "7")]), None);
        assert_eq!(not_an_id.identifier, None);
    }
}
