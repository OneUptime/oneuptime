//! Which database a client's call reaches, and which one a collector's resource is of
//! (`DatabaseTelemetryResolver.ts`).

use super::endpoint::{
    canonicalize, instance_name, is_host_relative, is_ip_literal, is_loopback, parse_host_and_port,
    server_display_name, split_host_instance, Address, CallerContext, DatabaseEndpoint, Named,
    Purpose, Scope,
};
use super::system::{
    display_name as engine_display_name, is_auto_creatable, is_compatibility_version_attribute,
    is_known, more_specific, normalize, refine_from_version,
};
use super::text::{canonical, read, trim, Attributes};

/// `DATABASE_SYSTEM_ATTRIBUTES`.
pub const SYSTEM_ATTRIBUTES: [&str; 2] = ["db.system.name", "db.system"];

/// `DATABASE_ADDRESS_ATTRIBUTES`: where a call goes, the surest first.
pub const ADDRESS_ATTRIBUTES: [&str; 4] = [
    "server.address",
    "net.peer.name",
    "network.peer.address",
    "net.sock.peer.addr",
];

/// `DATABASE_PORT_ATTRIBUTES`.
pub const PORT_ATTRIBUTES: [&str; 4] = [
    "server.port",
    "net.peer.port",
    "network.peer.port",
    "net.sock.peer.port",
];

/// `DATABASE_SERVER_ID_ATTRIBUTE`: the database's own row, which its collector names.
pub const DATABASE_SERVER_ID_ATTRIBUTE: &str = "oneuptime.database.server.id";

/// `DATABASE_AGENT_ATTRIBUTE`: the OneUptime database agent's mark.
pub const DATABASE_AGENT_ATTRIBUTE: &str = "oneuptime.database.agent";

/// `DATABASE_SERVER_FALLBACK_NAME`: what a database's telemetry is called when its resource
/// names neither an engine nor an endpoint (a bare `oneuptime.database.server.id`).
pub const FALLBACK_NAME: &str = "Database";

/// `DATABASE_VERSION_ATTRIBUTES`.
const VERSION_ATTRIBUTES: [&str; 5] = [
    "db.system.version",
    "redis.version",
    "oracle.db.version",
    "elasticsearch.node.version",
    "mongodb.version",
];

/// The database a client's call reaches ([`call_target`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallTarget {
    /// Its engine.
    pub system: String,
    /// Where it is reached.
    pub endpoint: DatabaseEndpoint,
    /// Whether that means one database everywhere.
    pub scope: Scope,
}

/// `resolveDatabaseCallTarget`: the database a span's attributes say it calls. `attribute`
/// answers the text of one, none for one it does not hold.
pub fn call_target(
    attribute: &dyn Fn(&str) -> Option<String>,
    caller: &CallerContext,
) -> Option<CallTarget> {
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| attribute(key).filter(|value| !value.is_empty()))
    };
    let system = normalize(&first(&SYSTEM_ATTRIBUTES)?)?;
    let address = first(&ADDRESS_ATTRIBUTES)?;
    let port = first(&PORT_ATTRIBUTES);
    let instance = instance_name(&system, attribute);
    let endpoint = canonicalize(
        &Address {
            system: &system,
            address: &address,
            port: port.as_deref(),
            instance: instance.as_deref(),
        },
        caller,
        Purpose::ClientCall,
    )?;
    let scope = endpoint.scope();
    Some(CallTarget {
        system,
        endpoint,
        scope,
    })
}

/// `UUID_REGEX`.
fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `isNonIdentityHost`: a host's name that is no database's: none at all, or the pod's or
/// the container's a collector runs beside. What the OneUptime database agent says is the
/// database's own.
fn is_no_identity(host: &str, attributes: &Attributes) -> bool {
    let host = canonical(host);
    if matches!(
        host.as_str(),
        "unknown" | "nohost" | "localhost.localdomain"
    ) || host.starts_with("unknown_service")
    {
        return true;
    }
    if read(attributes, DATABASE_AGENT_ATTRIBUTE).is_some() {
        return false;
    }
    if read(attributes, "k8s.pod.name").is_some_and(|pod| pod.to_lowercase() == host) {
        return true;
    }
    // `CONTAINER_ID_HOST_REGEX`: lower-case, and a short or a whole container id.
    matches!(host.len(), 12 | 64)
        && host
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `isStableCollectorEndpoint`: whether a collector's address goes on naming the database:
/// no pod's address, and no name only its own machine resolved.
fn is_stable(raw_host: &str, endpoint: &DatabaseEndpoint, attributes: &Attributes) -> bool {
    let network_host = |host: &str| {
        let lower = canonical(host);
        split_host_instance(&lower).0.to_string()
    };
    let host = network_host(&endpoint.host);
    if endpoint.scope() != Scope::Global {
        return false;
    }
    if is_ip_literal(&host) {
        let is_of_a_cluster = endpoint
            .kubernetes_cluster_name
            .as_deref()
            .is_some_and(|cluster| !trim(cluster).is_empty());
        let is_a_pod_s = ["k8s.pod.name", "k8s.pod.uid"]
            .iter()
            .any(|key| read(attributes, key).is_some());
        if is_of_a_cluster || is_a_pod_s {
            return false;
        }
    }
    let raw_host = network_host(raw_host);
    let is_single_label = !raw_host.contains('.') && !is_ip_literal(&raw_host);
    let was_qualified = !raw_host.is_empty()
        && is_single_label
        && !is_loopback(&raw_host)
        && !is_host_relative(&raw_host)
        && host != raw_host;
    !was_qualified
}

/// The database a collector's resource is of ([`resolve_resource`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDatabase {
    /// Its engine; empty for one only its row's id names.
    pub system: String,
    /// Where it is reached.
    pub endpoint: Option<DatabaseEndpoint>,
    /// The row its collector names.
    pub linked_server_id: Option<String>,
    /// What it is called until somebody names it.
    pub display_name: Option<String>,
    /// Its version.
    pub version: Option<String>,
    /// Whether its address goes on naming it.
    pub is_endpoint_stable: bool,
    /// Whether a row may be made for it.
    pub allow_create: bool,
}

/// `resolveDatabaseFromResourceAttributes`: the database `attributes` are of.
/// `receiver_system` is the engine the collector receiver reads, when one sent them.
pub fn resolve_resource(
    attributes: &Attributes,
    receiver_system: Option<&str>,
) -> Option<ResolvedDatabase> {
    let linked_server_id = read(attributes, DATABASE_SERVER_ID_ATTRIBUTE)
        .filter(|id| is_uuid(id))
        .map(str::to_ascii_lowercase);
    let stamped_system = SYSTEM_ATTRIBUTES
        .iter()
        .find_map(|key| read(attributes, key))
        .and_then(normalize);
    let receiver_system = receiver_system
        .filter(|system| is_known(system))
        .and_then(normalize);
    let address = read(attributes, "server.address");
    let mut system = match (receiver_system, stamped_system) {
        (Some(_), Some(stamped)) => stamped,
        (Some(receiver), None) => receiver,
        (None, Some(stamped)) if address.is_some() || linked_server_id.is_some() => stamped,
        (None, _) if linked_server_id.is_some() => String::new(),
        _ => return None,
    };

    let caller = CallerContext::of(attributes);
    let said = |key: &str| read(attributes, key);
    let candidates = [
        (address, said("server.port")),
        (said("service.instance.id").filter(|id| !is_uuid(id)), None),
        (said("mysql.instance.endpoint"), None),
        (
            said("mongodb_atlas.host.name"),
            said("mongodb_atlas.process.port"),
        ),
        (said("saphana.host"), None),
    ];
    let found = candidates.into_iter().find_map(|(address, port)| {
        let address = address?;
        let raw_host = parse_host_and_port(address)?.host;
        if is_no_identity(&raw_host, attributes) {
            return None;
        }
        let endpoint = canonicalize(
            &Address {
                system: &system,
                address,
                port,
                instance: None,
            },
            &caller,
            Purpose::Collector,
        )?;
        (!is_no_identity(&endpoint.host, attributes)).then_some((raw_host, endpoint))
    });
    if found.is_none() && linked_server_id.is_none() {
        return None;
    }
    if !system.is_empty() {
        if let Some(version) = version_of(attributes, &system) {
            if let Some(refined) = refine_from_version(&system, version)
                .and_then(|refined| more_specific(&system, &refined))
            {
                system = refined;
            }
        }
    }
    let version = version_of(attributes, &system).map(str::to_string);
    let is_endpoint_stable = found
        .as_ref()
        .is_some_and(|(raw_host, endpoint)| is_stable(raw_host, endpoint, attributes));
    let endpoint = found.map(|(_, endpoint)| endpoint);
    Some(ResolvedDatabase {
        display_name: endpoint
            .as_ref()
            .map(|endpoint| server_display_name(&system, Named::Endpoint(endpoint))),
        allow_create: is_endpoint_stable && is_auto_creatable(&system),
        system,
        endpoint,
        linked_server_id,
        version,
        is_endpoint_stable,
    })
}

/// `getDatabaseServerDisplayName`: what a database's telemetry is shown as - its endpoint's
/// display name ("PostgreSQL db.prod:5432"), else its engine's; none for a database only its
/// row's id names.
pub fn shown_name(resolved: &ResolvedDatabase) -> Option<String> {
    if let Some(name) = resolved
        .display_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        return Some(name.to_string());
    }
    (!resolved.system.is_empty()).then(|| engine_display_name(&resolved.system))
}

/// `getDatabaseEndpointForEntityKey`: the endpoint whose key the rows of a database's own
/// telemetry carry, given the row `row_id` discovery found for it. None when the resource
/// names a row by its id: when that row was found its key places the rows (the address
/// reported may be another database's, or nobody's yet), and when another or none was, the
/// rows are not provably that address's. Otherwise the endpoint: its owner's when a row was
/// found by it, and one a row that owns it later finds when none was.
pub fn endpoint_for_entity_key<'a>(
    resolved: &'a ResolvedDatabase,
    row_id: Option<&str>,
) -> Option<&'a DatabaseEndpoint> {
    let endpoint = resolved.endpoint.as_ref()?;
    if let Some(linked) = &resolved.linked_server_id {
        let row_id = row_id?;
        if row_id.to_lowercase() == linked.to_lowercase() {
            return None;
        }
    }
    Some(endpoint)
}

/// `readDatabaseVersion`: its own version, and never the one of the engine it stands in for.
fn version_of<'a>(attributes: &'a Attributes, system: &str) -> Option<&'a str> {
    VERSION_ATTRIBUTES
        .iter()
        .filter(|key| !is_compatibility_version_attribute(system, key))
        .find_map(|key| read(attributes, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(pairs: &[(&str, &str)], receiver: Option<&str>) -> Option<ResolvedDatabase> {
        let attributes: Attributes = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        resolve_resource(&attributes, receiver)
    }

    const LINKED: &str = "66666666-6666-4666-8666-666666666666";
    const OTHER: &str = "55555555-5555-4555-8555-555555555555";

    #[test]
    fn a_database_is_shown_by_its_endpoint_else_its_engine_else_by_nothing() {
        let by_endpoint = resolved(
            &[
                ("server.address", "orders-db.example.com"),
                ("server.port", "5432"),
            ],
            Some("postgresql"),
        );
        assert_eq!(
            by_endpoint.as_ref().and_then(shown_name).as_deref(),
            Some("PostgreSQL orders-db.example.com:5432")
        );
        let by_engine = resolved(
            &[
                ("oneuptime.database.server.id", LINKED),
                ("db.system.name", "postgresql"),
            ],
            None,
        );
        assert_eq!(
            by_engine.as_ref().and_then(shown_name).as_deref(),
            Some("PostgreSQL")
        );
        let by_id = resolved(&[("oneuptime.database.server.id", LINKED)], None);
        assert!(by_id.is_some());
        assert_eq!(by_id.as_ref().and_then(shown_name), None);
    }

    #[test]
    fn a_linked_batch_keys_no_endpoint_and_an_unlinked_one_keys_its_own() -> Result<(), String> {
        let address = [
            ("server.address", "orders-db.example.com"),
            ("server.port", "5432"),
        ];
        let unlinked = resolved(&address, Some("postgresql")).ok_or("a database")?;
        let endpoint = unlinked.endpoint.as_ref();
        // Resolved by its endpoint, or to no row at all: the endpoint.
        assert_eq!(endpoint_for_entity_key(&unlinked, Some(OTHER)), endpoint);
        assert_eq!(endpoint_for_entity_key(&unlinked, None), endpoint);

        let mut pairs = address.to_vec();
        let upper = LINKED.to_uppercase();
        pairs.push(("oneuptime.database.server.id", upper.as_str()));
        let linked = resolved(&pairs, Some("postgresql")).ok_or("a database")?;
        // The row it names: its key places the rows, the address keys nothing.
        assert_eq!(endpoint_for_entity_key(&linked, Some(LINKED)), None);
        assert_eq!(endpoint_for_entity_key(&linked, Some(&upper)), None);
        // Another row, the endpoint's owner: the endpoint.
        assert_eq!(endpoint_for_entity_key(&linked, Some(OTHER)), endpoint);
        // No row: not provably anyone's.
        assert_eq!(endpoint_for_entity_key(&linked, None), None);

        let without_address =
            resolved(&[("oneuptime.database.server.id", LINKED)], None).ok_or("a database")?;
        assert_eq!(endpoint_for_entity_key(&without_address, Some(OTHER)), None);
        Ok(())
    }
}
