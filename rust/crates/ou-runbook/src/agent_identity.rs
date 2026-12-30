//! What an AI agent says of itself when it registers: which resource it serves, and its version
//! (Node's `getValidResourceIdentifier`, `resolveDatabaseServerId` and `normalizeAgentVersion`).
//!
//! An identity OneUptime cannot use is refused with words that say what to set on the agent. A
//! resource OneUptime does not have yet is added as its telemetry would add it, so that no agent
//! stands for something no page shows. Which cloud account an agent connects is decided in
//! [`crate::cloud_account_agent`].

use crate::cloud_account_agent::{Refused, RESOURCE_NAME_ENV};
use ou_resource_policy::core::utf16_prefix;
use ou_resource_policy::types::AiResourceType;
use ou_telemetry::discovery::{database_report, Batch, DiscoveredResource, Heartbeat};
use ou_telemetry::inventory::xcp_ng::default_pool_name;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::service_resolution::{NonServiceResourceKind, TelemetryPillar};
use serde_json::Value;
use uuid::Uuid;

/// The longest version, and the longest name of a resource, that is kept.
const MAX_NAME_LENGTH: usize = 100;
/// The longest identity of a database, which is its address.
const MAX_DATABASE_IDENTITY_LENGTH: usize = 500;

const IDENTIFIER_INVALID: &str = "resource_identifier_invalid";
const NOT_FOUND: &str = "resource_not_found";

fn refused(reason: &'static str, message: String) -> Refused {
    Refused {
        reason,
        message,
        told_on: None,
    }
}

/// The version an agent or a Runner reports, as its row keeps it.
pub(crate) fn kept_version(reported: Option<&str>) -> Option<&str> {
    let version = reported?.trim();
    (!version.is_empty()).then(|| utf16_prefix(version, MAX_NAME_LENGTH))
}

/// What an agent of `kind` calls its resource, when OneUptime can use it.
pub(crate) fn identity_of(kind: AiResourceType, reported: Option<&str>) -> Result<String, Refused> {
    let info = kind.info();
    let (agent, resource) = (info.agent_display_name, info.sentence_name);
    let variables = format!(
        "{} (or {RESOURCE_NAME_ENV})",
        info.identity_env_vars.join(" / ")
    );
    let Some(identity) = reported else {
        let message = format!(
            "The {agent} did not say which {resource} it serves. Set {variables} on the agent."
        );
        return Err(refused(IDENTIFIER_INVALID, message));
    };
    let limit = match kind {
        AiResourceType::DatabaseServer => MAX_DATABASE_IDENTITY_LENGTH,
        _ => MAX_NAME_LENGTH,
    };
    let length = identity.encode_utf16().count();
    if length > limit {
        return Err(refused(IDENTIFIER_INVALID, format!("The {resource} identity is {length} characters long; the limit is {limit}. Set a shorter {variables} on the agent.")));
    }
    if kind != AiResourceType::XcpNgPool {
        return Ok(identity.to_string());
    }
    // Telemetry finds a pool by this UUID, in lower case: no other name would ever be its.
    let pool = identity.to_lowercase();
    if Uuid::parse_str(&pool).is_ok_and(|id| id.to_string() == pool) {
        return Ok(pool);
    }
    let shown = utf16_prefix(identity, 64);
    Err(refused(IDENTIFIER_INVALID, format!("The {agent} said it serves the pool \"{shown}\", which is not a pool's UUID. Set {variables} on the agent to the XAPI UUID of the pool it serves (on the pool's Settings in OneUptime), or leave it unset when Xen Orchestra manages one pool.")))
}

/// The resource called `identity` that an agent of `kind` serves, for OneUptime to add. A
/// database whose `identity` is a name somebody gave it is found at the address its agent
/// reports in `posture`.
pub(crate) fn resource_to_add(
    kind: AiResourceType,
    identity: &str,
    posture: &Value,
) -> Result<DiscoveredResource, Refused> {
    let discovered = match kind {
        AiResourceType::Host => NonServiceResourceKind::Host,
        AiResourceType::DockerHost => NonServiceResourceKind::DockerHost,
        AiResourceType::PodmanHost => NonServiceResourceKind::PodmanHost,
        AiResourceType::DockerSwarmCluster => NonServiceResourceKind::DockerSwarmCluster,
        AiResourceType::ProxmoxCluster => NonServiceResourceKind::ProxmoxCluster,
        AiResourceType::VMwareVCenter => NonServiceResourceKind::VMwareVCenter,
        AiResourceType::CephCluster => NonServiceResourceKind::CephCluster,
        AiResourceType::OpenStackCloud => NonServiceResourceKind::OpenStackCloud,
        AiResourceType::XcpNgPool => NonServiceResourceKind::XcpNgPool,
        AiResourceType::DatabaseServer => NonServiceResourceKind::DatabaseServer,
        // Only its connection adds an account.
        AiResourceType::AwsAccount
        | AiResourceType::AzureSubscription
        | AiResourceType::GoogleCloudProject => {
            let noun = kind.info().sentence_name;
            let message = format!("An AI agent adds no {noun}. Connect {identity} under Cloud → Connect, then restart the agent.");
            return Err(refused(NOT_FOUND, message));
        }
    };
    let mut resource = DiscoveredResource::new(discovered, identity);
    resource.heartbeat = Heartbeat::Agent;
    match kind {
        AiResourceType::XcpNgPool => resource.name = Some(default_pool_name(None, identity)),
        AiResourceType::DatabaseServer => {
            let address = DatabaseAddress::of_identity(identity)
                .or_else(|| DatabaseAddress::of_posture(posture))
                .ok_or_else(|| {
                    let shown = utf16_prefix(identity, 64);
                    refused(IDENTIFIER_INVALID, format!("The Database AI agent's identity \"{shown}\" names neither a database id nor an endpoint. Set DATABASE_SERVER_ID to the database's id in OneUptime, or DATABASE_SYSTEM, DATABASE_SERVER_ADDRESS and DATABASE_SERVER_PORT to its endpoint."))
                })?;
            let report = database_report(&address.attributes(), Batch::of(TelemetryPillar::Metrics))
                .filter(|report| report.endpoint().is_some())
                .ok_or_else(|| {
                    let shown = utf16_prefix(address.address, 128);
                    refused(NOT_FOUND, format!("\"{shown}\" is not an address OneUptime can identify a database server by (a loopback or unreadable address). Set DATABASE_SERVER_ADDRESS to the host name your applications use for this database, or DATABASE_SERVER_ID to its id in OneUptime."))
                })?;
            resource.database = Some(Box::new(report));
        }
        _ => {}
    }
    Ok(resource)
}

/// Why the database `resource` was not added.
pub(crate) fn database_not_added(resource: &DiscoveredResource) -> Refused {
    let report = resource.database.as_ref();
    let endpoint = report
        .and_then(|report| report.endpoint())
        .map_or_else(|| resource.identifier.clone(), |endpoint| endpoint.format());
    refused(NOT_FOUND, format!("No database in this project owns {endpoint}, and OneUptime could not add one for it (a private or single-label address, an engine it does not add automatically, or the project's automatic-add budget). Add the database in OneUptime (or wait for its collector to report it), then set DATABASE_SERVER_ID to its id."))
}

/// Where an agent says its database is.
struct DatabaseAddress<'a> {
    system: &'a str,
    /// With its port, or without one.
    address: &'a str,
    port: Option<i64>,
}

impl<'a> DatabaseAddress<'a> {
    /// `<system>|<address>[:<port>]` (`parseDatabaseEndpointIdentity`).
    fn of_identity(identity: &'a str) -> Option<Self> {
        let (system, address) = identity.split_once('|')?;
        let (system, address) = (system.trim(), address.trim());
        let is_one = !system.is_empty() && !address.is_empty() && !address.contains('|');
        is_one.then_some(Self {
            system,
            address,
            port: None,
        })
    }

    /// What the agent reports of its settings (`readDatabaseEndpointFromPosture`).
    fn of_posture(posture: &'a Value) -> Option<Self> {
        let details = posture.get("details")?;
        let text = |key: &str| {
            let said = details.get(key)?.as_str()?.trim();
            (!said.is_empty()).then_some(said)
        };
        let port = details.get("serverPort").and_then(Value::as_i64);
        Some(Self {
            system: text("databaseSystem")?,
            address: text("serverAddress")?,
            port: port.filter(|port| (1..=65535).contains(port)),
        })
    }

    /// What the Database Agent's collector says of the same database.
    fn attributes(&self) -> Vec<KeyValue> {
        let port = self.port.map(|port| port.to_string());
        let said = [
            ("db.system.name", Some(self.system.to_lowercase())),
            ("server.address", Some(self.address.to_string())),
            ("server.port", port),
            ("oneuptime.database.agent", Some("true".to_string())),
        ];
        said.into_iter()
            .filter_map(|(key, value)| {
                Some(KeyValue {
                    key: key.to_string(),
                    value: AnyValue::String(value?),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn words(refused: Refused) -> (&'static str, String) {
        (refused.reason, refused.message)
    }

    #[test]
    fn an_identity_oneuptime_cannot_use_is_refused_with_what_to_set() -> Result<(), String> {
        let long = "n".repeat(101);
        for (kind, reported, says) in [
            (
                AiResourceType::DockerHost,
                None,
                "The Docker AI agent did not say which Docker host it serves. Set DOCKER_HOST_NAME (or ONEUPTIME_AI_AGENT_RESOURCE_NAME) on the agent.",
            ),
            (
                AiResourceType::DockerHost,
                Some(long.as_str()),
                "The Docker host identity is 101 characters long; the limit is 100. Set a shorter DOCKER_HOST_NAME (or ONEUPTIME_AI_AGENT_RESOURCE_NAME) on the agent.",
            ),
            (
                AiResourceType::XcpNgPool,
                Some("rack-1"),
                "The XCP-ng AI agent said it serves the pool \"rack-1\", which is not a pool's UUID. Set XCP_NG_POOL_ID (or ONEUPTIME_AI_AGENT_RESOURCE_NAME) on the agent to the XAPI UUID of the pool it serves (on the pool's Settings in OneUptime), or leave it unset when Xen Orchestra manages one pool.",
            ),
        ] {
            let answer = identity_of(kind, reported).map_err(words);
            assert_eq!(answer, Err((IDENTIFIER_INVALID, says.to_string())));
        }
        let pool = "613F541C-4BED-FC77-7CA8-2DB6B68F079C";
        for (kind, reported, identity) in [
            (AiResourceType::Host, "Web-01", "Web-01"),
            (AiResourceType::DatabaseServer, long.as_str(), long.as_str()),
            (
                AiResourceType::XcpNgPool,
                pool,
                "613f541c-4bed-fc77-7ca8-2db6b68f079c",
            ),
        ] {
            let kept = identity_of(kind, Some(reported)).map_err(|refused| refused.message)?;
            assert_eq!(kept, identity);
        }
        Ok(())
    }

    #[test]
    fn a_database_is_found_by_the_address_its_agent_names() -> Result<(), String> {
        let nothing = Value::Null;
        let settings = json!({ "details": {
            "databaseSystem": "PostgreSQL",
            "serverAddress": "orders.example.com",
            "serverPort": 6432,
        }});
        for (identity, posture, endpoint) in [
            (
                "mysql|Orders.example.com:3307",
                &nothing,
                "orders.example.com:3307",
            ),
            (
                "postgresql|orders.example.com",
                &nothing,
                "orders.example.com:5432",
            ),
            ("Orders", &settings, "orders.example.com:6432"),
        ] {
            let resource = resource_to_add(AiResourceType::DatabaseServer, identity, posture)
                .map_err(|refused| refused.message)?;
            let report = resource.database.ok_or("no database")?;
            let named = report.endpoint().map(|endpoint| endpoint.format());
            assert_eq!(named.as_deref(), Some(endpoint), "{identity}");
        }
        for (identity, reason, says) in [
            (
                "Orders",
                IDENTIFIER_INVALID,
                "names neither a database id nor an endpoint",
            ),
            (
                "postgresql|",
                IDENTIFIER_INVALID,
                "names neither a database id nor an endpoint",
            ),
            (
                "postgresql|localhost:5432",
                NOT_FOUND,
                "\"localhost:5432\" is not an address",
            ),
        ] {
            let resource = resource_to_add(AiResourceType::DatabaseServer, identity, &nothing);
            let (because, message) = resource.map_err(words).err().ok_or("it was let in")?;
            assert_eq!(because, reason, "{identity}");
            assert!(message.contains(says), "{identity}: {message}");
        }
        Ok(())
    }

    #[test]
    fn a_long_version_is_kept_cut() {
        let long = "9".repeat(150);
        assert_eq!(kept_version(Some(&long)).map(str::len), Some(100));
        assert_eq!(kept_version(Some(" 18.8.0 ")), Some("18.8.0"));
        assert_eq!(kept_version(Some("  ")), None);
        assert_eq!(kept_version(None), None);
    }
}
