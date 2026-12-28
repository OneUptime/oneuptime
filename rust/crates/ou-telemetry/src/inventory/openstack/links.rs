//! Which part of an OpenStack cloud a host is, for the link ingest makes
//! (`Host.openStackCloudId`): the instance its own `host.id` names, or else the hypervisor its
//! name matches, and never a link on a guess. Node's `OpenStackLinks` (the names a machine
//! answers to) and the reads of `OpenStackAcrossProducts.findCloudOfHost`.
//!
//! Every read is bounded: a name many hosts share, or two clouds hold, says nothing, so no
//! read needs more rows than it takes to see that.

use super::kind;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// `HYPERVISOR_NAME_MATCHES_READ`: two hypervisors of a name is already no answer, so a read
/// never needs to hold a third.
const HYPERVISOR_NAME_MATCHES_READ: i64 = 3;

/// `HOST_NAME_MATCHES_READ`: hosts are read past two, because a guest whose own id says what
/// it is, or a host linked to another cloud, is no rival. A name this many hosts share says
/// nothing.
const HOST_NAME_MATCHES_READ: usize = 50;

/// `readCloudsOfProject`'s bound on the clouds of a project.
const CLOUDS_READ: i64 = 200;

/// `OPENSTACK_HOST_NAME_MAX_LENGTH`: what DNS allows, so anything longer names no machine.
const HOST_NAME_MAX_LENGTH: usize = 255;

/// `NAMES_OF_NO_MACHINE_IN_PARTICULAR`: names every machine answers to. An agent reporting
/// one has not said which machine it is on, and neither has a hypervisor.
const NAMES_OF_NO_MACHINE_IN_PARTICULAR: [&str; 6] = [
    "localhost",
    "localhost.localdomain",
    "localhost6",
    "localhost6.localdomain6",
    "ip6-localhost",
    "ip6-loopback",
];

/// `isOpenStackInstanceId`: whether `value` is an instance's UUID, of any case.
pub fn is_instance_id(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    value.len() == 36
        && value.char_indices().all(|(at, character)| match at {
            8 | 13 | 18 | 23 => character == '-',
            _ => character.is_ascii_hexdigit(),
        })
}

/// `isOpenStackAddress`: an IPv6 address, or one of digits and dots.
fn is_address(name: &str) -> bool {
    name.contains(':')
        || name
            .chars()
            .all(|character| character == '.' || character.is_ascii_digit())
}

/// `toOpenStackHostName`: the name trimmed and in lower case, or nothing when it names no
/// machine in particular.
fn to_host_name(name: Option<&str>) -> String {
    let lower = name.unwrap_or_default().trim().to_lowercase();
    if lower.encode_utf16().count() > HOST_NAME_MAX_LENGTH
        || NAMES_OF_NO_MACHINE_IN_PARTICULAR.contains(&lower.as_str())
    {
        String::new()
    } else {
        lower
    }
}

/// `isOpenStackHostNameMatch`: whether a host's name and a hypervisor's are one machine.
/// Nova keeps a host's full name or its short one, and so does a machine's agent, so a short
/// name matches a long one whose first part it is. Two full names in different domains are
/// two machines, and an address is only ever itself.
pub fn is_host_name_match(host_name: Option<&str>, hypervisor_name: Option<&str>) -> bool {
    let first = to_host_name(host_name);
    let second = to_host_name(hypervisor_name);
    if first.is_empty() || second.is_empty() {
        return false;
    }
    if first == second {
        return true;
    }
    if is_address(&first) || is_address(&second) {
        return false;
    }
    if first.contains('.') == second.contains('.') {
        return false;
    }
    if first.contains('.') {
        first.starts_with(&format!("{second}."))
    } else {
        second.starts_with(&format!("{first}."))
    }
}

/// `OpenStackHostNameForms`: what [`is_host_name_match`] accepts for a name, as a database
/// can be asked it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostNameForms {
    /// The names it can equal, in lower case.
    pub names: Vec<String>,
    /// The short name any of whose domains it can have, in lower case.
    pub any_domain_of: Option<String>,
}

/// `getOpenStackHostNameForms`.
pub fn host_name_forms(name: Option<&str>) -> HostNameForms {
    let lower = to_host_name(name);
    if lower.is_empty() {
        return HostNameForms::default();
    }
    if is_address(&lower) {
        return HostNameForms {
            names: vec![lower],
            any_domain_of: None,
        };
    }
    match lower.find('.') {
        None => HostNameForms {
            names: vec![lower.clone()],
            any_domain_of: Some(lower),
        },
        Some(dot) => {
            let short = lower[..dot].to_string();
            let names = if short.is_empty() {
                vec![lower]
            } else {
                vec![lower, short]
            };
            HostNameForms {
                names,
                any_domain_of: None,
            }
        }
    }
}

/// `getOnlyOpenStackMatch`: the one thing that matched, or nothing. Two matches are two
/// guesses.
pub fn only_match<T>(mut matches: Vec<T>) -> Option<T> {
    if matches.len() == 1 {
        matches.pop()
    } else {
        None
    }
}

/// `escapeLike`: `\`, `%` and `_` match only themselves.
fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// A part of a cloud a host can be: an instance or a hypervisor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudPart {
    /// Its row.
    pub id: Uuid,
    /// The cloud it is a part of.
    pub open_stack_cloud_id: Option<Uuid>,
    /// The hypervisor's name, or the instance's hypervisor's.
    pub hypervisor_name: Option<String>,
    /// [`kind::INSTANCE`] or [`kind::HYPERVISOR`].
    pub kind: String,
    /// What OpenStack calls it: an instance's UUID, a hypervisor's region and name.
    pub external_id: Option<String>,
    /// Its name.
    pub name: Option<String>,
}

/// The columns a [`CloudPart`] is read from, in this order.
const CLOUD_PART_COLUMNS: &str =
    r#""_id", "openStackCloudId", "hypervisorName", "kind", "externalId", "name""#;

/// A row of [`CLOUD_PART_COLUMNS`].
type CloudPartRow = (
    Uuid,
    Option<Uuid>,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
);

impl From<CloudPartRow> for CloudPart {
    fn from(
        (id, open_stack_cloud_id, hypervisor_name, kind, external_id, name): CloudPartRow,
    ) -> Self {
        Self {
            id,
            open_stack_cloud_id,
            hypervisor_name,
            kind,
            external_id,
            name,
        }
    }
}

/// A host a machine's name could be.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NamedHost {
    id: Uuid,
    host_identifier: Option<String>,
    host_id: Option<String>,
    open_stack_cloud_id: Option<Uuid>,
}

/// The columns a [`NamedHost`] is read from.
type NamedHostRow = (Uuid, Option<String>, Option<String>, Option<Uuid>);

impl From<NamedHostRow> for NamedHost {
    fn from((id, host_identifier, host_id, open_stack_cloud_id): NamedHostRow) -> Self {
        Self {
            id,
            host_identifier,
            host_id,
            open_stack_cloud_id,
        }
    }
}

/// `readCloudIdsToSearch`: the host's own cloud when it has one, else every cloud of the
/// project nobody archived.
async fn clouds_to_search(
    pool: &PgPool,
    project_id: Uuid,
    cloud: Option<Uuid>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if let Some(cloud) = cloud {
        return Ok(vec![cloud]);
    }
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "OpenStackCloud"
           WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(CLOUDS_READ)
    .fetch_all(pool)
    .await
}

/// `readInstancesById`: the instances of this UUID in the clouds searched, two at most:
/// two clouds holding one UUID is a restored copy, and neither can be chosen.
async fn instances_by_id(
    pool: &PgPool,
    project_id: Uuid,
    instance_id: &str,
    cloud: Option<Uuid>,
) -> Result<Vec<CloudPart>, sqlx::Error> {
    let clouds = clouds_to_search(pool, project_id, cloud).await?;
    if clouds.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<CloudPartRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT {CLOUD_PART_COLUMNS} FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = ANY($2) AND "kind" = $3
             AND "externalId" = $4 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 2"#
    )))
    .bind(project_id)
    .bind(&clouds)
    .bind(kind::INSTANCE)
    .bind(instance_id)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(CloudPart::from).collect())
}

/// `readInstanceIdsAmong`: which of these UUIDs are instances in these clouds.
async fn instance_ids_among(
    pool: &PgPool,
    project_id: Uuid,
    clouds: &[Uuid],
    instance_ids: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    if clouds.is_empty() || instance_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let found: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "externalId" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = ANY($2) AND "kind" = $3
             AND "deletedAt" IS NULL AND "externalId" = ANY($4)"#,
    )
    .bind(project_id)
    .bind(clouds)
    .bind(kind::INSTANCE)
    .bind(instance_ids)
    .fetch_all(pool)
    .await?;
    Ok(found.into_iter().collect())
}

/// `readHypervisorsByHostName`: the hypervisors the name matches, asked exactly as
/// [`is_host_name_match`] matches, so a bound read cannot cut one of two real matches.
async fn hypervisors_by_host_name(
    pool: &PgPool,
    project_id: Uuid,
    host_name: &str,
    cloud: Option<Uuid>,
) -> Result<Vec<CloudPart>, sqlx::Error> {
    let forms = host_name_forms(Some(host_name));
    if forms.names.is_empty() {
        return Ok(Vec::new());
    }
    let clouds = clouds_to_search(pool, project_id, cloud).await?;
    if clouds.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<CloudPartRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"SELECT {CLOUD_PART_COLUMNS} FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "kind" = $2 AND "deletedAt" IS NULL
             AND "openStackCloudId" = ANY($3)
             AND (LOWER("hypervisorName") = ANY($4) OR LOWER("hypervisorName") LIKE $5)
           LIMIT $6"#
    )))
    .bind(project_id)
    .bind(kind::HYPERVISOR)
    .bind(&clouds)
    .bind(&forms.names)
    // `LIKE NULL` is never true: no domain on offer matches nothing.
    .bind(
        forms
            .any_domain_of
            .as_deref()
            .map(|short| format!("{}.%", escape_like(short))),
    )
    .bind(HYPERVISOR_NAME_MATCHES_READ)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(CloudPart::from)
        .filter(|row| is_host_name_match(Some(host_name), row.hypervisor_name.as_deref()))
        .collect())
}

/// `readHostsNamed`: the project's hosts nobody archived that are a machine of this name.
async fn hosts_named(
    pool: &PgPool,
    project_id: Uuid,
    host_name: &str,
) -> Result<Vec<NamedHost>, sqlx::Error> {
    const SELECT: &str = r#"SELECT "_id", "hostIdentifier", "hostId", "openStackCloudId"
        FROM "Host"
        WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL"#;
    let forms = host_name_forms(Some(host_name));
    if forms.names.is_empty() {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(HOST_NAME_MATCHES_READ).unwrap_or(i64::MAX);
    let named: Vec<NamedHostRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        r#"{SELECT} AND LOWER("hostIdentifier") = ANY($2) ORDER BY "createdAt" DESC LIMIT $3"#
    )))
    .bind(project_id)
    .bind(&forms.names)
    .bind(limit)
    .fetch_all(pool)
    .await?;
    let with_domain: Vec<NamedHostRow> =
        match forms.any_domain_of.as_deref() {
            Some(short) => sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"{SELECT} AND LOWER("hostIdentifier") LIKE $2 ORDER BY "createdAt" DESC LIMIT $3"#
            )))
            .bind(project_id)
            .bind(format!("{}%", escape_like(&format!("{short}."))))
            .bind(limit)
            .fetch_all(pool)
            .await?,
            None => Vec::new(),
        };
    let mut by_id: BTreeMap<Uuid, NamedHost> = BTreeMap::new();
    for host in named.into_iter().chain(with_domain).map(NamedHost::from) {
        by_id.insert(host.id, host);
    }
    Ok(by_id
        .into_values()
        .filter(|host| is_host_name_match(host.host_identifier.as_deref(), Some(host_name)))
        .collect())
}

/// `readMachinesNamed`: the hosts that could be a machine of this name in this cloud. A host
/// whose own `host.id` says it is an instance is no machine anyone can mistake it for, and
/// neither is a host linked to another cloud.
async fn machines_named(
    pool: &PgPool,
    project_id: Uuid,
    host_name: &str,
    cloud: Option<Uuid>,
) -> Result<Vec<NamedHost>, sqlx::Error> {
    let all_named = hosts_named(pool, project_id, host_name).await?;
    // More than a read holds: whoever was left out could be a rival, so all of them are.
    if all_named.len() >= HOST_NAME_MATCHES_READ {
        return Ok(all_named);
    }
    let named: Vec<NamedHost> = all_named
        .into_iter()
        .filter(|host| match (cloud, host.open_stack_cloud_id) {
            (Some(cloud), Some(own)) => own == cloud,
            _ => true,
        })
        .collect();
    let claimed: Vec<String> = named
        .iter()
        .map(|host| host.host_id.as_deref().unwrap_or_default().to_lowercase())
        .filter(|id| is_instance_id(Some(id)))
        .collect();
    if claimed.is_empty() {
        return Ok(named);
    }
    let clouds = clouds_to_search(pool, project_id, None).await?;
    let instances = instance_ids_among(pool, project_id, &clouds, &claimed).await?;
    Ok(named
        .into_iter()
        .filter(|host| {
            !instances.contains(&host.host_id.as_deref().unwrap_or_default().to_lowercase())
        })
        .collect())
}

/// `findHypervisorOfHost`: a hypervisor and a host are one machine when each is the only
/// thing the other could be.
async fn hypervisor_of_host(
    pool: &PgPool,
    project_id: Uuid,
    host_identifier: &str,
    cloud: Option<Uuid>,
) -> Result<Option<CloudPart>, sqlx::Error> {
    let Some(hypervisor) =
        only_match(hypervisors_by_host_name(pool, project_id, host_identifier, cloud).await?)
    else {
        return Ok(None);
    };
    let Some(hypervisor_name) = hypervisor
        .hypervisor_name
        .as_deref()
        .filter(|name| !name.is_empty())
    else {
        return Ok(None);
    };
    let machines = machines_named(
        pool,
        project_id,
        hypervisor_name,
        hypervisor.open_stack_cloud_id,
    )
    .await?;
    let own = host_identifier.trim().to_lowercase();
    let is_only_this_host = machines.iter().all(|machine| {
        machine
            .host_identifier
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_lowercase()
            == own
    });
    Ok(is_only_this_host.then_some(hypervisor))
}

/// `findPartOfHost`: the instance a host's `host.id` names, else the hypervisor its name
/// matches. Instance first: a UUID cannot match by chance, and a guest can be called
/// anything, a hypervisor's name included. A host's own cloud, once it has one, is the only
/// one it is looked for in.
pub async fn find_part_of_host(
    pool: &PgPool,
    project_id: Uuid,
    host_id_attribute: Option<&str>,
    host_identifier: Option<&str>,
    cloud: Option<Uuid>,
) -> Result<Option<CloudPart>, sqlx::Error> {
    if is_instance_id(host_id_attribute) {
        let instance_id = host_id_attribute.unwrap_or_default().to_lowercase();
        let instances = instances_by_id(pool, project_id, &instance_id, cloud).await?;
        // A UUID two clouds hold still says this is an instance, only not which one: a name
        // cannot settle that, however well it fits a hypervisor.
        if !instances.is_empty() {
            return Ok(only_match(instances));
        }
    }
    let Some(host_identifier) = host_identifier.filter(|name| !name.is_empty()) else {
        return Ok(None);
    };
    hypervisor_of_host(pool, project_id, host_identifier, cloud).await
}

/// `findCloudOfHost`: the cloud a host is a part of. `None` is "not yet, or not on a guess":
/// a name two clouds hold links to neither.
pub async fn find_cloud_of_host(
    pool: &PgPool,
    project_id: Uuid,
    host_id_attribute: Option<&str>,
    host_identifier: Option<&str>,
) -> Result<Option<Uuid>, sqlx::Error> {
    Ok(
        find_part_of_host(pool, project_id, host_id_attribute, host_identifier, None)
            .await?
            .and_then(|part| part.open_stack_cloud_id),
    )
}

/// `OpenStackPlacement`, as much of it as Topology draws: where a host is in its cloud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placement {
    /// The cloud's name: every part's identity starts with it.
    pub cloud_name: Option<String>,
    /// Whether the host is an instance, not a hypervisor.
    pub is_instance: bool,
    /// The part's own id: an instance's UUID.
    pub external_id: String,
    /// The part's name.
    pub name: Option<String>,
    /// The hypervisor's name, or the instance's hypervisor's.
    pub hypervisor_name: Option<String>,
}

/// `getPlacementOfHost` and `toPlacement`: the part of its cloud a linked host is, looked
/// for in that cloud alone. `None` for a host that is gone, not linked, or no part found.
pub async fn placement_of_host(
    pool: &PgPool,
    project_id: Uuid,
    host_id: Uuid,
) -> Result<Option<Placement>, sqlx::Error> {
    let host: Option<(Option<String>, Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "hostId", "hostIdentifier", "openStackCloudId" FROM "Host"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(host_id)
    .fetch_optional(pool)
    .await?;
    let Some((said, host_identifier, Some(cloud))) = host else {
        return Ok(None);
    };
    let Some(part) = find_part_of_host(
        pool,
        project_id,
        said.as_deref(),
        host_identifier.as_deref(),
        Some(cloud),
    )
    .await?
    else {
        return Ok(None);
    };
    let cloud_name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "name" FROM "OpenStackCloud" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(part.open_stack_cloud_id)
    .fetch_optional(pool)
    .await?;
    Ok(Some(Placement {
        cloud_name: cloud_name.flatten(),
        is_instance: part.kind != kind::HYPERVISOR,
        external_id: part.external_id.unwrap_or_default(),
        name: part.name,
        hypervisor_name: part.hypervisor_name,
    }))
}

/// `getPlacementEntities`' attributes: the cloud, the hypervisor, the instance and the
/// service (`service`, with its namespace) Topology draws under them. `None` without a
/// cloud's name, without which each part would be another part.
pub fn placement_attributes(
    placement: &Placement,
    service: Option<(&str, Option<&str>)>,
) -> Option<BTreeMap<String, String>> {
    let cloud_name = placement
        .cloud_name
        .as_deref()
        .filter(|name| !name.is_empty())?;
    let mut attributes = BTreeMap::new();
    attributes.insert("openstack.cloud.name".to_string(), cloud_name.to_string());
    if let Some(hypervisor) = placement
        .hypervisor_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        attributes.insert(
            "openstack.hypervisor.name".to_string(),
            hypervisor.to_string(),
        );
    }
    if placement.is_instance {
        attributes.insert(
            "openstack.instance.id".to_string(),
            placement.external_id.clone(),
        );
        if let Some(name) = placement.name.as_deref().filter(|name| !name.is_empty()) {
            attributes.insert("openstack.instance.name".to_string(), name.to_string());
        }
    }
    if let Some((service_name, namespace)) = service.filter(|(name, _)| !name.is_empty()) {
        attributes.insert("service.name".to_string(), service_name.to_string());
        // A namespace is part of a service's identity: leaving it out would draw another.
        if let Some(namespace) = namespace.filter(|namespace| !namespace.is_empty()) {
            attributes.insert("service.namespace".to_string(), namespace.to_string());
        }
    }
    Some(attributes)
}

/// `SERVICE_PLACEMENT_FRESH_DAYS`: a service is on a host for a day after it last said so.
const SERVICE_PLACEMENT_FRESH_DAYS: i32 = 1;

/// `readServiceEntitiesOnHosts`: the services the entity graph says ran on the host of
/// `host_key` within the last day, by name and namespace.
pub async fn services_on_host(
    pool: &PgPool,
    project_id: Uuid,
    host_key: &str,
) -> Result<Vec<(Option<String>, Option<String>)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT DISTINCT service."identifyingAttributes"->>'service.name',
                  service."identifyingAttributes"->>'service.namespace'
           FROM "InventoryItemRelationship" AS rel
           JOIN "InventoryItem" AS service
             ON service."projectId" = rel."projectId"
            AND service."entityKey" = rel."fromEntityKey"
            AND service."entityType" = 'service'
            AND service."deletedAt" IS NULL
           WHERE rel."projectId" = $1
             AND rel."relationshipType" = 'hosted-on'
             AND rel."toEntityKey" = $2
             AND rel."lastSeenAt" >= NOW() - make_interval(days => $3)
             AND rel."deletedAt" IS NULL
           LIMIT 500"#,
    )
    .bind(project_id)
    .bind(host_key)
    .bind(SERVICE_PLACEMENT_FRESH_DAYS)
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_id_is_a_uuid_of_any_case_and_nothing_else() {
        assert!(is_instance_id(Some("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b")));
        assert!(is_instance_id(Some("3F2A1B4C-5D6E-4F70-8A9B-0C1D2E3F4A5B")));
        for not_one in [
            None,
            Some(""),
            Some("i-0abc"),
            Some("3f2a1b4c5d6e4f708a9b0c1d2e3f4a5b"),
            Some("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5g"),
            Some(" 3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b"),
            Some("3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b-vda"),
        ] {
            assert!(!is_instance_id(not_one), "{not_one:?}");
        }
    }

    #[test]
    fn a_short_name_matches_a_full_one_it_begins_and_nothing_else_does() {
        let matches = |a: &str, b: &str| is_host_name_match(Some(a), Some(b));
        assert!(matches("compute-01", "compute-01"));
        assert!(matches(" Compute-01 ", "compute-01"));
        assert!(matches("compute-01", "compute-01.dc1.example.com"));
        assert!(matches("compute-01.dc1.example.com", "compute-01"));
        // Two full names in different domains are two machines.
        assert!(!matches(
            "compute-01.dc1.example.com",
            "compute-01.dc2.example.com"
        ));
        // A prefix that is not the first label.
        assert!(!matches("compute-0", "compute-01.dc1.example.com"));
        // An address is only ever itself.
        assert!(matches("10.0.0.5", "10.0.0.5"));
        assert!(!matches("10", "10.0.0.5"));
        assert!(!matches("fe80::1", "fe80"));
        // Names of no machine in particular, and nothing.
        assert!(!matches("localhost", "localhost"));
        assert!(!is_host_name_match(None, Some("compute-01")));
        assert!(!matches(&"a".repeat(256), &"a".repeat(256)));
    }

    #[test]
    fn a_name_s_forms_are_what_a_match_accepts() {
        assert_eq!(
            host_name_forms(Some(" Compute-01 ")),
            HostNameForms {
                names: vec!["compute-01".into()],
                any_domain_of: Some("compute-01".into()),
            }
        );
        assert_eq!(
            host_name_forms(Some("compute-01.dc1.example.com")),
            HostNameForms {
                names: vec!["compute-01.dc1.example.com".into(), "compute-01".into()],
                any_domain_of: None,
            }
        );
        assert_eq!(
            host_name_forms(Some(".example.com")),
            HostNameForms {
                names: vec![".example.com".into()],
                any_domain_of: None,
            }
        );
        assert_eq!(
            host_name_forms(Some("10.0.0.5")),
            HostNameForms {
                names: vec!["10.0.0.5".into()],
                any_domain_of: None,
            }
        );
        assert_eq!(host_name_forms(Some("localhost")), HostNameForms::default());
        assert_eq!(host_name_forms(None), HostNameForms::default());
    }

    #[test]
    fn only_one_match_is_an_answer() {
        assert_eq!(only_match(Vec::<u8>::new()), None);
        assert_eq!(only_match(vec![7]), Some(7));
        assert_eq!(only_match(vec![7, 8]), None);
    }

    #[test]
    fn a_placement_draws_its_cloud_hypervisor_instance_and_service() {
        let instance = Placement {
            cloud_name: Some("lab".into()),
            is_instance: true,
            external_id: "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".into(),
            name: Some("web-1".into()),
            hypervisor_name: Some("compute1".into()),
        };
        let attributes = placement_attributes(&instance, Some(("checkout", Some("shop"))));
        assert_eq!(
            attributes,
            Some(BTreeMap::from([
                ("openstack.cloud.name".to_string(), "lab".to_string()),
                (
                    "openstack.hypervisor.name".to_string(),
                    "compute1".to_string()
                ),
                (
                    "openstack.instance.id".to_string(),
                    "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b".to_string()
                ),
                ("openstack.instance.name".to_string(), "web-1".to_string()),
                ("service.name".to_string(), "checkout".to_string()),
                ("service.namespace".to_string(), "shop".to_string()),
            ]))
        );
        // A hypervisor is no instance; no service, no service; no cloud's name, nothing.
        let hypervisor = Placement {
            is_instance: false,
            external_id: "RegionOne/compute1".into(),
            name: Some("compute1".into()),
            ..instance.clone()
        };
        assert_eq!(
            placement_attributes(&hypervisor, None),
            Some(BTreeMap::from([
                ("openstack.cloud.name".to_string(), "lab".to_string()),
                (
                    "openstack.hypervisor.name".to_string(),
                    "compute1".to_string()
                ),
            ]))
        );
        let nameless = Placement {
            cloud_name: None,
            ..instance
        };
        assert_eq!(
            placement_attributes(&nameless, Some(("checkout", None))),
            None
        );
    }

    #[test]
    fn like_s_own_characters_match_only_themselves() {
        assert_eq!(escape_like(r"a_b%c\d"), r"a\_b\%c\\d");
    }
}
