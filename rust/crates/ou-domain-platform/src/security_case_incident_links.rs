//! Exact OneUptime records a security case names, linked onto an incident it declares or an alert
//! a playbook pages with (`SecurityConnections.readIncidentLinks`,
//! `SecurityConnectedRecords.resolve`, `SecurityConnectionMatch.ts`).
//!
//! Only **exact** connections among the kinds an incident or alert lists in Affected Resources
//! (`Host`, `DockerHost`, `PodmanHost`, `KubernetesCluster`, `OpenStackCloud`, `NetworkDevice`,
//! `CloudResource`, `Service`) are returned: a possible match (short host name, untyped `Other`
//! entity, private IP address, or address held by multiple records) is never linked.

use crate::security_signals::entities::{
    read_security_entities, SecurityEntity, ENTITY_DOMAIN, ENTITY_HOST, ENTITY_URL, ENTITY_USER,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseClient, QuerySettings,
    Statement,
};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::Ipv6Addr;
use uuid::Uuid;

/// The most linked records returned (`SECURITY_CONNECTION_MAX_RESOURCES`).
pub const MAX_LINKED_RESOURCES: usize = 10;
/// The most case entities inspected (`SECURITY_CONNECTION_MAX_ENTITIES`).
const MAX_ENTITIES: usize = 50;
/// The most addresses / cloud resource IDs looked up (`SECURITY_CONNECTION_MAX_ADDRESSES`).
const MAX_ADDRESSES: usize = 10;
/// The most rows read from one table query (`MAX_ROWS_PER_READ`).
const MAX_ROWS_PER_READ: i64 = 50;
/// The most rows read to count address holders (`MAX_ADDRESS_HOLDERS_READ`).
const MAX_ADDRESS_HOLDERS_READ: i64 = 25;
/// The most log resources / log owners read from ClickHouse (`MAX_LOG_RESOURCES`).
const MAX_LOG_RESOURCES: usize = 20;
/// Padding around a case's first/last detection (`SECURITY_CONNECTION_EVENT_PADDING_IN_MINUTES`).
const WINDOW_PADDING_MINUTES: i64 = 30;
/// Maximum length of a case connection window (`SECURITY_CONNECTION_MAX_WINDOW_IN_HOURS`).
const MAX_WINDOW_HOURS: i64 = 24;
/// Maximum DNS host name length (`MAX_HOST_NAME_LENGTH`).
const MAX_HOST_NAME_LENGTH: usize = 253;
/// Maximum cloud resource ID length (`MAX_RESOURCE_ID_LENGTH`).
const MAX_RESOURCE_ID_LENGTH: usize = 2048;
/// Maximum cloud endpoints kept (`CLOUD_ENDPOINTS_MAX`).
const MAX_CLOUD_ENDPOINTS: usize = 50;

const LOG_RESOURCE_TYPE_ATTR: &str = "oneuptime.log.resource.type";
const LOG_RESOURCE_ID_ATTR: &str = "oneuptime.log.resource.id";
const LOG_CLOUD_RESOURCE_ATTR: &str = "oneuptime.log.cloud.resource_id";

/// A kind of OneUptime record an incident or alert can be linked to
/// (`CONNECTION_KIND_AFFECTED_RESOURCES`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkedResourceKind {
    Host,
    DockerHost,
    PodmanHost,
    KubernetesCluster,
    OpenStackCloud,
    NetworkDevice,
    CloudResource,
    Service,
}

impl LinkedResourceKind {
    /// The relation column on `Incident` and `Alert` (`RECORD_RELATION_COLUMNS`).
    pub const fn relation_column(self) -> &'static str {
        match self {
            Self::Host => "hosts",
            Self::DockerHost => "dockerHosts",
            Self::PodmanHost => "podmanHosts",
            Self::KubernetesCluster => "kubernetesClusters",
            Self::OpenStackCloud => "openStackClouds",
            Self::NetworkDevice => "networkDevices",
            Self::CloudResource => "cloudResources",
            Self::Service => "services",
        }
    }

    /// How one record is called in a sentence (`SECURITY_CONNECTION_KIND_NOUNS`).
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::DockerHost => "Docker host",
            Self::PodmanHost => "Podman host",
            Self::KubernetesCluster => "Kubernetes cluster",
            Self::OpenStackCloud => "OpenStack cloud",
            Self::NetworkDevice => "Network device",
            Self::CloudResource => "Cloud resource",
            Self::Service => "Service",
        }
    }

    /// Ordering matching `SECURITY_CONNECTION_KINDS`.
    const fn order(self) -> u8 {
        match self {
            Self::Host => 0,
            Self::DockerHost => 1,
            Self::PodmanHost => 2,
            Self::KubernetesCluster => 3,
            Self::OpenStackCloud => 4,
            Self::NetworkDevice => 5,
            Self::CloudResource => 6,
            Self::Service => 7,
        }
    }

    /// Maps a log row's `ServiceType` attribute to a linkable kind (`LOG_RESOURCE_KINDS`).
    fn from_service_type(service_type: &str) -> Option<Self> {
        match service_type.trim() {
            "OpenTelemetry" => Some(Self::Service),
            "Host" => Some(Self::Host),
            "DockerHost" => Some(Self::DockerHost),
            "PodmanHost" => Some(Self::PodmanHost),
            "KubernetesCluster" => Some(Self::KubernetesCluster),
            "OpenStackCloud" => Some(Self::OpenStackCloud),
            "NetworkDevice" => Some(Self::NetworkDevice),
            "CloudResource" => Some(Self::CloudResource),
            _ => None,
        }
    }
}

/// One exact record a case names, ready to be linked onto an `Incident` or `Alert`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedCaseResource {
    /// What kind of record it is.
    pub kind: LinkedResourceKind,
    /// Its OneUptime ID.
    pub id: Uuid,
    /// Its display name.
    pub name: String,
}

/// Attaches `linked` onto an `Incident` or `Alert` record map about to be created
/// (`linkRecordToConnectedRecords`).
pub fn apply_linked_resources(record: &mut Map<String, Value>, linked: &[LinkedCaseResource]) {
    let mut by_relation: BTreeMap<&'static str, Vec<Uuid>> = BTreeMap::new();
    for item in linked {
        let ids = by_relation.entry(item.kind.relation_column()).or_default();
        if !ids.contains(&item.id) {
            ids.push(item.id);
        }
    }
    for (relation, ids) in by_relation {
        if !ids.is_empty() {
            let refs: Vec<Value> = ids.into_iter().map(|id| json!({ "_id": id })).collect();
            record.insert(relation.to_string(), Value::Array(refs));
        }
    }
}

/// The first feed item of an incident declared from a security case
/// (`incidentDeclaredFromCaseMarkdown`).
pub fn incident_declared_from_case_markdown(
    case_number: &str,
    case_url: &str,
    linked: &[LinkedCaseResource],
) -> MarkdownText {
    let declared = FeedMarkdown::template(
        &["🛡️ Declared from security case [", "](", ")."],
        &[MarkdownArg::Text(case_number), MarkdownArg::Text(case_url)],
    );
    if linked.is_empty() {
        return declared;
    }
    let items: Vec<MarkdownText> = linked
        .iter()
        .map(|record| {
            FeedMarkdown::template(
                &["", " **", "**"],
                &[
                    MarkdownArg::Text(record.kind.noun()),
                    MarkdownArg::Text(&record.name),
                ],
            )
        })
        .collect();
    let item_args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    let joined = FeedMarkdown::join(&item_args, ", ");
    FeedMarkdown::template(
        &["", " Resources affected, as the case names them: ", "."],
        &[
            MarkdownArg::Markdown(&declared),
            MarkdownArg::Markdown(&joined),
        ],
    )
}

/// Reads the exact OneUptime records `case_id` is connected to, among the kinds an incident or
/// alert lists (`SecurityConnections.readIncidentLinks`). Runs as OneUptime (root).
///
/// # Errors
///
/// When the security case row itself cannot be read from Postgres. Enrichment queries that fail
/// log an error and leave out only the kind that failed, matching Node's `Collector.read`.
pub async fn read_case_incident_links(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<Vec<LinkedCaseResource>, String> {
    let row = sqlx::query(
        r#"SELECT "entities", "firstDetectedAt", "lastDetectedAt", "createdAt"
           FROM "SecurityCase"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("Could not read security case for incident links: {error}"))?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let entities_json: Option<Value> = row.try_get("entities").ok().flatten();
    let entities = read_security_entities(entities_json.as_ref());
    let first_detected_at: Option<DateTime<Utc>> = row.try_get("firstDetectedAt").ok().flatten();
    let last_detected_at: Option<DateTime<Utc>> = row.try_get("lastDetectedAt").ok().flatten();
    let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
    let (window_start, window_end) =
        case_connection_window(first_detected_at, last_detected_at, created_at, Utc::now());

    let lookups = build_exact_lookups(&entities);
    let mut found: HashMap<(LinkedResourceKind, Uuid), LinkedCaseResource> = HashMap::new();

    // 1. Exact host/domain name matches.
    if !lookups.host_names.is_empty() {
        match_exact_names(pool, project_id, &lookups.host_names, &mut found).await;
    }

    // 2. Exact public single-holder IP address matches.
    if !lookups.public_addresses.is_empty() {
        match_exact_addresses(pool, project_id, &lookups.public_addresses, &mut found).await;
    }

    // 3. Exact cloud resource ID matches (ARN, Azure resource ID, GCP full resource name).
    if !lookups.resource_ids.is_empty() {
        match_exact_resource_ids(pool, project_id, &lookups.resource_ids, &mut found).await;
    }

    // 4. Exact log resource and log cloud-resource owner matches from ClickHouse events.
    if let Some(ch) = clickhouse {
        if !entities.is_empty() {
            match_log_sources(
                pool,
                ch,
                project_id,
                &entities,
                window_start,
                window_end,
                &mut found,
            )
            .await;
        }
    }

    let mut records: Vec<LinkedCaseResource> = found.into_values().collect();
    records.sort_by(|a, b| {
        a.kind
            .order()
            .cmp(&b.kind.order())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    records.truncate(MAX_LINKED_RESOURCES);
    Ok(records)
}

#[derive(Debug, Default)]
struct ExactLookups {
    /// Lower-cased exact host/domain names (never untyped `Other` entities).
    host_names: Vec<String>,
    /// Canonical public IP addresses with their original text spellings.
    public_addresses: Vec<(String, String)>,
    /// Cloud resource IDs keyed via `resource_id_match_key`.
    resource_ids: Vec<String>,
}

fn build_exact_lookups(entities: &[SecurityEntity]) -> ExactLookups {
    let mut lookups = ExactLookups::default();
    let mut seen: HashSet<String> = HashSet::new();
    let mut seen_hosts: HashSet<String> = HashSet::new();
    let mut seen_addrs: HashSet<String> = HashSet::new();
    let mut seen_rids: HashSet<String> = HashSet::new();

    for entity in entities.iter().take(MAX_ENTITIES) {
        let value = entity.value.trim();
        if value.is_empty() {
            continue;
        }
        let folded = value.to_lowercase();
        let seen_key = if is_cloud_resource_id_like(value) {
            format!("id:{}", resource_id_match_key(value))
        } else {
            folded.clone()
        };
        if !seen.insert(seen_key) {
            continue;
        }

        if let Some(addr) = canonical_address(value) {
            if address_scope(&addr) == Some(AddressScope::Public)
                && seen_addrs.len() < MAX_ADDRESSES
                && seen_addrs.insert(addr.clone())
            {
                lookups.public_addresses.push((addr, value.to_string()));
            }
            continue;
        }

        if entity.entity_type == ENTITY_URL
            || (entity.entity_type != ENTITY_USER && has_url_scheme(value))
        {
            // URLs only match monitors, which are never linked onto incidents/alerts.
            continue;
        }

        if entity.entity_type == ENTITY_USER || is_email_like(value) {
            // Users/emails are never linked onto incidents/alerts.
            continue;
        }

        if is_cloud_resource_id_like(value) {
            let key = resource_id_match_key(value);
            if seen_rids.len() < MAX_ADDRESSES && seen_rids.insert(key.clone()) {
                lookups.resource_ids.push(key);
            }
            continue;
        }

        // Untyped `Other` entities only produce `Possible` connections, so they are skipped here.
        if (entity.entity_type == ENTITY_HOST || entity.entity_type == ENTITY_DOMAIN)
            && is_host_name_like(value)
            && seen_hosts.insert(folded.clone())
        {
            lookups.host_names.push(folded);
        }
    }

    lookups
}

fn insert_linked(
    found: &mut HashMap<(LinkedResourceKind, Uuid), LinkedCaseResource>,
    kind: LinkedResourceKind,
    id: Uuid,
    name: String,
) {
    found
        .entry((kind, id))
        .or_insert(LinkedCaseResource { kind, id, name });
}

async fn match_exact_names(
    pool: &PgPool,
    project_id: Uuid,
    host_names: &[String],
    found: &mut HashMap<(LinkedResourceKind, Uuid), LinkedCaseResource>,
) {
    let wanted: HashSet<&str> = host_names.iter().map(String::as_str).collect();

    // Host
    match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
        r#"SELECT "_id", "name", "hostIdentifier" FROM "Host"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND (LOWER(COALESCE("hostIdentifier", '')) = ANY($2)
                  OR LOWER(COALESCE("name", '')) = ANY($2))
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(host_names)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name, identifier) in rows {
                if matches_any_folded(&wanted, &[identifier.as_deref(), name.as_deref()]) {
                    let display = non_empty(name.as_deref())
                        .or_else(|| non_empty(identifier.as_deref()))
                        .unwrap_or_default()
                        .to_string();
                    insert_linked(found, LinkedResourceKind::Host, id, display);
                }
            }
        }
        Err(error) => {
            tracing::error!("Security connections: Host records could not be read: {error}");
        }
    }

    // DockerHost
    match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
        r#"SELECT "_id", "name", "hostIdentifier" FROM "DockerHost"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND (LOWER(COALESCE("hostIdentifier", '')) = ANY($2)
                  OR LOWER(COALESCE("name", '')) = ANY($2))
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(host_names)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name, identifier) in rows {
                if matches_any_folded(&wanted, &[identifier.as_deref(), name.as_deref()]) {
                    let display = non_empty(name.as_deref())
                        .or_else(|| non_empty(identifier.as_deref()))
                        .unwrap_or_default()
                        .to_string();
                    insert_linked(found, LinkedResourceKind::DockerHost, id, display);
                }
            }
        }
        Err(error) => {
            tracing::error!("Security connections: DockerHost records could not be read: {error}");
        }
    }

    // PodmanHost
    match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
        r#"SELECT "_id", "name", "hostIdentifier" FROM "PodmanHost"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND (LOWER(COALESCE("hostIdentifier", '')) = ANY($2)
                  OR LOWER(COALESCE("name", '')) = ANY($2))
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(host_names)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name, identifier) in rows {
                if matches_any_folded(&wanted, &[identifier.as_deref(), name.as_deref()]) {
                    let display = non_empty(name.as_deref())
                        .or_else(|| non_empty(identifier.as_deref()))
                        .unwrap_or_default()
                        .to_string();
                    insert_linked(found, LinkedResourceKind::PodmanHost, id, display);
                }
            }
        }
        Err(error) => {
            tracing::error!("Security connections: PodmanHost records could not be read: {error}");
        }
    }

    // KubernetesCluster (by clusterIdentifier only, whole)
    match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
        r#"SELECT "_id", "name", "clusterIdentifier" FROM "KubernetesCluster"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND LOWER(COALESCE("clusterIdentifier", '')) = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(host_names)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name, identifier) in rows {
                if matches_any_folded(&wanted, &[identifier.as_deref()]) {
                    let display = non_empty(name.as_deref())
                        .or_else(|| non_empty(identifier.as_deref()))
                        .unwrap_or_default()
                        .to_string();
                    insert_linked(found, LinkedResourceKind::KubernetesCluster, id, display);
                }
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: KubernetesCluster records could not be read: {error}"
            );
        }
    }

    // OpenStackCloud (by name only, whole)
    match sqlx::query_as::<_, (Uuid, Option<String>)>(
        r#"SELECT "_id", "name" FROM "OpenStackCloud"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND LOWER(COALESCE("name", '')) = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(host_names)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name) in rows {
                if matches_any_folded(&wanted, &[name.as_deref()]) {
                    insert_linked(
                        found,
                        LinkedResourceKind::OpenStackCloud,
                        id,
                        name.unwrap_or_default(),
                    );
                }
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: OpenStackCloud records could not be read: {error}"
            );
        }
    }

    // NetworkDevice (name, hostname, dnsName)
    match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>, Option<String>)>(
        r#"SELECT "_id", "name", "hostname", "dnsName" FROM "NetworkDevice"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND (LOWER(COALESCE("name", '')) = ANY($2)
                  OR LOWER(COALESCE("hostname", '')) = ANY($2)
                  OR LOWER(COALESCE("dnsName", '')) = ANY($2))
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(host_names)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name, hostname, dns_name) in rows {
                if matches_any_folded(
                    &wanted,
                    &[name.as_deref(), hostname.as_deref(), dns_name.as_deref()],
                ) {
                    let display = non_empty(name.as_deref())
                        .or_else(|| non_empty(hostname.as_deref()))
                        .unwrap_or_default()
                        .to_string();
                    insert_linked(found, LinkedResourceKind::NetworkDevice, id, display);
                }
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: NetworkDevice records could not be read: {error}"
            );
        }
    }

    // CloudResource endpoints (exact normalized host name)
    let patterns: Vec<String> = host_names
        .iter()
        .map(|name| format!("%{}%", escape_like(name)))
        .collect();
    match sqlx::query_as::<_, (Uuid, Option<String>, Option<Value>)>(
        r#"SELECT "_id", "name", "cloudEndpoints" FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "cloudEndpoints" IS NOT NULL
             AND LOWER("cloudEndpoints"::text) LIKE ANY($2) ESCAPE '\'
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&patterns)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name, endpoints) in rows {
                let hosts = read_cloud_endpoint_hosts(endpoints.as_ref());
                if hosts
                    .names
                    .iter()
                    .any(|host| wanted.contains(host.as_str()))
                {
                    insert_linked(
                        found,
                        LinkedResourceKind::CloudResource,
                        id,
                        name.unwrap_or_default(),
                    );
                }
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: CloudResource endpoint records could not be read: {error}"
            );
        }
    }
}

async fn match_exact_addresses(
    pool: &PgPool,
    project_id: Uuid,
    addresses: &[(String, String)],
    found: &mut HashMap<(LinkedResourceKind, Uuid), LinkedCaseResource>,
) {
    for (address, original) in addresses {
        let spellings = address_spellings(address, original);
        let like_patterns: Vec<String> = spellings
            .iter()
            .map(|s| format!("%{}%", escape_like(&s.to_lowercase())))
            .collect();
        let lower_spellings: Vec<String> = spellings.iter().map(|s| s.to_lowercase()).collect();

        // Hosts + NetworkDevices share one holder count.
        let mut machine_holders: Vec<(LinkedResourceKind, Uuid, String)> = Vec::new();

        match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>, Option<String>)>(
            r#"SELECT "_id", "name", "hostIdentifier", "hostIpAddresses" FROM "Host"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "hostIpAddresses" IS NOT NULL
                 AND LOWER("hostIpAddresses") LIKE ANY($2) ESCAPE '\'
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&like_patterns)
        .bind(MAX_ADDRESS_HOLDERS_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                for (id, name, identifier, ips) in rows {
                    if record_reports_address(ips.as_deref(), address) {
                        let display = non_empty(name.as_deref())
                            .or_else(|| non_empty(identifier.as_deref()))
                            .unwrap_or_default()
                            .to_string();
                        machine_holders.push((LinkedResourceKind::Host, id, display));
                    }
                }
            }
            Err(error) => {
                tracing::error!(
                    "Security connections: Host address holders could not be read: {error}"
                );
            }
        }

        match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>, Option<String>)>(
            r#"SELECT "_id", "name", "hostname", "otherAddresses" FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (LOWER(COALESCE("hostname", '')) = ANY($2)
                      OR LOWER(COALESCE("otherAddresses", '')) LIKE ANY($3) ESCAPE '\')
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(&lower_spellings)
        .bind(&like_patterns)
        .bind(MAX_ADDRESS_HOLDERS_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                for (id, name, hostname, other) in rows {
                    let matches_hostname = hostname
                        .as_deref()
                        .and_then(canonical_address)
                        .is_some_and(|h| h == *address);
                    if matches_hostname || record_reports_address(other.as_deref(), address) {
                        let display = non_empty(name.as_deref())
                            .or_else(|| non_empty(hostname.as_deref()))
                            .unwrap_or_default()
                            .to_string();
                        machine_holders.push((LinkedResourceKind::NetworkDevice, id, display));
                    }
                }
            }
            Err(error) => {
                tracing::error!(
                    "Security connections: NetworkDevice address holders could not be read: {error}"
                );
            }
        }

        if machine_holders.len() == 1 {
            if let Some((kind, id, name)) = machine_holders.into_iter().next() {
                insert_linked(found, kind, id, name);
            }
        }

        // CloudResources have their own holder count (an instance and its host are one machine).
        match sqlx::query_as::<_, (Uuid, Option<String>, Option<Value>)>(
            r#"SELECT "_id", "name", "cloudEndpoints" FROM "CloudResource"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND "cloudEndpoints" IS NOT NULL
                 AND LOWER("cloudEndpoints"::text) LIKE ANY($2) ESCAPE '\'
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(&like_patterns)
        .bind(MAX_ADDRESS_HOLDERS_READ)
        .fetch_all(pool)
        .await
        {
            Ok(rows) => {
                let cloud_holders: Vec<(Uuid, String)> = rows
                    .into_iter()
                    .filter(|(_, _, endpoints)| {
                        read_cloud_endpoint_hosts(endpoints.as_ref())
                            .addresses
                            .iter()
                            .any(|a| a == address)
                    })
                    .map(|(id, name, _)| (id, name.unwrap_or_default()))
                    .collect();
                if cloud_holders.len() == 1 {
                    if let Some((id, name)) = cloud_holders.into_iter().next() {
                        insert_linked(found, LinkedResourceKind::CloudResource, id, name);
                    }
                }
            }
            Err(error) => {
                tracing::error!(
                    "Security connections: CloudResource address holders could not be read: {error}"
                );
            }
        }
    }
}

async fn match_exact_resource_ids(
    pool: &PgPool,
    project_id: Uuid,
    resource_ids: &[String],
    found: &mut HashMap<(LinkedResourceKind, Uuid), LinkedCaseResource>,
) {
    let lower_ids: Vec<String> = resource_ids.iter().map(|id| id.to_lowercase()).collect();
    match sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
        r#"SELECT "_id", "name", "providerResourceId" FROM "CloudResource"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND LOWER(COALESCE("providerResourceId", '')) = ANY($2)
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&lower_ids)
    .bind(MAX_ROWS_PER_READ)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => {
            for (id, name, provider_id) in rows {
                let row_key = resource_id_match_key(provider_id.as_deref().unwrap_or_default());
                if !row_key.is_empty() && resource_ids.iter().any(|wanted| wanted == &row_key) {
                    let display = non_empty(name.as_deref())
                        .or_else(|| non_empty(provider_id.as_deref()))
                        .unwrap_or_default()
                        .to_string();
                    insert_linked(found, LinkedResourceKind::CloudResource, id, display);
                }
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: CloudResource provider IDs could not be read: {error}"
            );
        }
    }
}

async fn match_log_sources(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    entities: &[SecurityEntity],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    found: &mut HashMap<(LinkedResourceKind, Uuid), LinkedCaseResource>,
) {
    let mut values: Vec<String> = Vec::new();
    for entity in entities {
        let trimmed = entity.value.trim();
        if !trimmed.is_empty() && !values.iter().any(|v| v == trimmed) {
            values.push(trimmed.to_string());
            if values.len() >= MAX_ENTITIES {
                break;
            }
        }
    }
    if values.is_empty() {
        return;
    }

    // A. Log resources (`oneuptime.log.resource.type`, `oneuptime.log.resource.id`).
    let mut stmt = Statement::from_sql("SELECT attributes[");
    stmt.push_param(ChParamType::String, LOG_RESOURCE_TYPE_ATTR);
    stmt.push_sql("] AS resourceType, attributes[");
    stmt.push_param(ChParamType::String, LOG_RESOURCE_ID_ATTR);
    stmt.push_sql("] AS resourceId, count() AS eventCount FROM ");
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window_start),
    );
    stmt.push_sql(" AND time <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window_end),
    );
    stmt.push_sql(" AND hasAny(observables, ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(&values));
    stmt.push_sql(") AND has(attributeKeys, ");
    stmt.push_param(ChParamType::String, LOG_RESOURCE_ID_ATTR);
    stmt.push_sql(
        ") GROUP BY resourceType, resourceId ORDER BY eventCount DESC, resourceId ASC LIMIT ",
    );
    stmt.push_param(ChParamType::UInt64, MAX_LOG_RESOURCES.to_string());

    let mut ids_by_kind: HashMap<LinkedResourceKind, Vec<Uuid>> = HashMap::new();
    match clickhouse
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await
    {
        Ok(rows) => {
            for row in rows {
                let Some(obj) = row.as_object() else {
                    continue;
                };
                let rtype = obj
                    .get("resourceType")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let rid = obj
                    .get("resourceId")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim();
                let (Some(kind), Ok(id)) = (
                    LinkedResourceKind::from_service_type(rtype),
                    Uuid::parse_str(rid),
                ) else {
                    continue;
                };
                let ids = ids_by_kind.entry(kind).or_default();
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: the logs behind the events could not be read: {error}"
            );
        }
    }

    for (kind, ids) in ids_by_kind {
        read_names_by_id(pool, project_id, kind, &ids, found).await;
    }

    // B. Log cloud resource owners (`oneuptime.log.cloud.resource_id`).
    let mut owner_stmt = Statement::from_sql("SELECT attributes[");
    owner_stmt.push_param(ChParamType::String, LOG_CLOUD_RESOURCE_ATTR);
    owner_stmt.push_sql("] AS cloudResourceId, count() AS eventCount FROM ");
    owner_stmt.push_identifier(clickhouse.database());
    owner_stmt.push_sql(".SecurityEventItemV1 WHERE projectId = ");
    owner_stmt.push_param(ChParamType::String, project_id.to_string());
    owner_stmt.push_sql(" AND time >= ");
    owner_stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window_start),
    );
    owner_stmt.push_sql(" AND time <= ");
    owner_stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window_end),
    );
    owner_stmt.push_sql(" AND hasAny(observables, ");
    owner_stmt.push_param(ChParamType::ArrayString, to_array_text(&values));
    owner_stmt.push_sql(") AND has(attributeKeys, ");
    owner_stmt.push_param(ChParamType::String, LOG_CLOUD_RESOURCE_ATTR);
    owner_stmt.push_sql(
        ") GROUP BY cloudResourceId ORDER BY eventCount DESC, cloudResourceId ASC LIMIT ",
    );
    owner_stmt.push_param(ChParamType::UInt64, MAX_LOG_RESOURCES.to_string());

    let mut stamped_ids: Vec<String> = Vec::new();
    match clickhouse
        .query_statement_json_values(&owner_stmt, &QuerySettings::interactive())
        .await
    {
        Ok(rows) => {
            for row in rows {
                if let Some(cid) = row
                    .as_object()
                    .and_then(|o| o.get("cloudResourceId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.len() <= MAX_RESOURCE_ID_LENGTH)
                {
                    let key = resource_id_match_key(cid);
                    if !key.is_empty() && !stamped_ids.iter().any(|s| s == &key) {
                        stamped_ids.push(key);
                    }
                }
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: the cloud resources behind the events could not be read: {error}"
            );
        }
    }

    if !stamped_ids.is_empty() {
        match_exact_resource_ids(pool, project_id, &stamped_ids, found).await;
    }
}

async fn read_names_by_id(
    pool: &PgPool,
    project_id: Uuid,
    kind: LinkedResourceKind,
    ids: &[Uuid],
    found: &mut HashMap<(LinkedResourceKind, Uuid), LinkedCaseResource>,
) {
    if ids.is_empty() {
        return;
    }
    let query = match kind {
        LinkedResourceKind::Service => {
            r#"SELECT "_id", COALESCE("name", '') AS "display" FROM "Service"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
        LinkedResourceKind::Host => {
            r#"SELECT "_id", COALESCE(NULLIF("name", ''), "hostIdentifier", '') AS "display" FROM "Host"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
        LinkedResourceKind::DockerHost => {
            r#"SELECT "_id", COALESCE(NULLIF("name", ''), "hostIdentifier", '') AS "display" FROM "DockerHost"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
        LinkedResourceKind::PodmanHost => {
            r#"SELECT "_id", COALESCE(NULLIF("name", ''), "hostIdentifier", '') AS "display" FROM "PodmanHost"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
        LinkedResourceKind::KubernetesCluster => {
            r#"SELECT "_id", COALESCE(NULLIF("name", ''), "clusterIdentifier", '') AS "display" FROM "KubernetesCluster"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
        LinkedResourceKind::OpenStackCloud => {
            r#"SELECT "_id", COALESCE("name", '') AS "display" FROM "OpenStackCloud"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
        LinkedResourceKind::NetworkDevice => {
            r#"SELECT "_id", COALESCE(NULLIF("name", ''), "hostname", '') AS "display" FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
        LinkedResourceKind::CloudResource => {
            r#"SELECT "_id", COALESCE(NULLIF("name", ''), "providerResourceId", '') AS "display" FROM "CloudResource"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#
        }
    };
    match sqlx::query_as::<_, (Uuid, String)>(query)
        .bind(project_id)
        .bind(ids)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => {
            for (id, display) in rows {
                insert_linked(found, kind, id, display);
            }
        }
        Err(error) => {
            tracing::error!(
                "Security connections: {:?} records by id could not be read: {error}",
                kind
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Pure matching helpers (`SecurityConnectionMatch.ts` / `CloudInventory.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AddressScope {
    Public,
    Private,
    Local,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn matches_any_folded(wanted: &HashSet<&str>, candidates: &[Option<&str>]) -> bool {
    candidates.iter().flatten().any(|candidate| {
        let folded = candidate.trim().to_lowercase();
        !folded.is_empty() && wanted.contains(folded.as_str())
    })
}

fn escape_like(value: &str) -> String {
    value
        .replace('\\', r"\\")
        .replace('%', r"\%")
        .replace('_', r"\_")
}

/// `getCaseConnectionWindow` (`SecurityConnectionMatch.ts`).
pub fn case_connection_window(
    first_detected_at: Option<DateTime<Utc>>,
    last_detected_at: Option<DateTime<Utc>>,
    created_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let last = last_detected_at
        .or(first_detected_at)
        .or(created_at)
        .unwrap_or(now);
    let first = first_detected_at.unwrap_or(last);
    let raw_end = last + Duration::minutes(WINDOW_PADDING_MINUTES);
    let end = if raw_end <= now {
        raw_end
    } else if now >= last {
        now
    } else {
        last
    };
    let earliest = end - Duration::hours(MAX_WINDOW_HOURS);
    let base_start = if first < last { first } else { last };
    let raw_start = base_start - Duration::minutes(WINDOW_PADDING_MINUTES);
    let start = if raw_start < earliest {
        earliest
    } else {
        raw_start
    };
    (start, end)
}

/// `isHostNameLike` (`SecurityConnectionMatch.ts`).
pub fn is_host_name_like(value: &str) -> bool {
    let text = value.trim();
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_HOST_NAME_LENGTH {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    let mut prev_dot = false;
    for &b in bytes {
        if b == b'.' {
            if prev_dot {
                return false;
            }
            prev_dot = true;
            continue;
        }
        prev_dot = false;
        if !b.is_ascii_alphanumeric() && b != b'-' && b != b'_' {
            return false;
        }
    }
    canonical_address(text).is_none()
}

fn has_url_scheme(value: &str) -> bool {
    let Some(scheme_len) = value.find("://") else {
        return false;
    };
    if !(2..=16).contains(&scheme_len) {
        return false;
    }
    for (idx, b) in value.as_bytes()[..scheme_len].iter().enumerate() {
        let is_letter = b.is_ascii_alphabetic();
        if !is_letter
            && (idx == 0 || !(b.is_ascii_digit() || *b == b'+' || *b == b'-' || *b == b'.'))
        {
            return false;
        }
    }
    true
}

fn is_email_like(value: &str) -> bool {
    let text = value.trim();
    if text.is_empty() || text.len() > 254 {
        return false;
    }
    let Some(at) = text.find('@') else {
        return false;
    };
    if at == 0 || at != text.rfind('@').unwrap_or(at) || at == text.len() - 1 {
        return false;
    }
    if text.bytes().any(|b| b <= 32 || b == 127) {
        return false;
    }
    let domain = &text[at + 1..];
    domain
        .find('.')
        .is_some_and(|dot| dot > 0 && dot < domain.len() - 1)
}

/// `canonicalAddress` (`SecurityConnectionMatch.ts`).
pub fn canonical_address(value: &str) -> Option<String> {
    let text = value.trim();
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    if let Some(octets) = read_ipv4(text) {
        return Some(format!(
            "{}.{}.{}.{}",
            octets[0], octets[1], octets[2], octets[3]
        ));
    }
    let stripped = text.split('%').next().unwrap_or(text);
    let v6: Ipv6Addr = stripped.parse().ok()?;
    let segments = v6.segments();
    if segments[..5].iter().all(|&s| s == 0) && segments[5] == 0xffff {
        return Some(format!(
            "{}.{}.{}.{}",
            segments[6] >> 8,
            segments[6] & 0xff,
            segments[7] >> 8,
            segments[7] & 0xff
        ));
    }
    Some(
        segments
            .iter()
            .map(|s| format!("{s:x}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

fn read_ipv4(text: &str) -> Option<[u8; 4]> {
    let mut iter = text.split('.');
    let mut octets = [0u8; 4];
    for slot in &mut octets {
        let part = iter.next()?;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse::<u8>().ok()?;
    }
    if iter.next().is_some() {
        return None;
    }
    Some(octets)
}

fn address_scope(canonical: &str) -> Option<AddressScope> {
    if let Some([a, b, _, _]) = read_ipv4(canonical) {
        if a == 0 || a == 127 || (a == 169 && b == 254) || a >= 224 {
            return Some(AddressScope::Local);
        }
        if a == 10
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 168)
            || (a == 100 && (64..=127).contains(&b))
        {
            return Some(AddressScope::Private);
        }
        return Some(AddressScope::Public);
    }
    let groups: Vec<u16> = canonical
        .split(':')
        .map(|g| u16::from_str_radix(g, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    if groups.len() != 8 {
        return None;
    }
    let first = groups[0];
    if groups[..7].iter().all(|&g| g == 0) && (groups[7] == 0 || groups[7] == 1) {
        return Some(AddressScope::Local);
    }
    if (first & 0xffc0) == 0xfe80 || (first & 0xff00) == 0xff00 {
        return Some(AddressScope::Local);
    }
    if (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfec0 {
        return Some(AddressScope::Private);
    }
    Some(AddressScope::Public)
}

fn address_spellings(canonical: &str, original: &str) -> Vec<String> {
    let mut spellings = vec![canonical.to_string()];
    if !original.is_empty() && !spellings.iter().any(|s| s.eq_ignore_ascii_case(original)) {
        spellings.push(original.to_string());
    }
    if let Ok(v6) = canonical.parse::<Ipv6Addr>() {
        let compressed = v6.to_string();
        if !spellings
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&compressed))
        {
            spellings.push(compressed);
        }
    }
    spellings
}

fn record_reports_address(record_addresses: Option<&str>, canonical_wanted: &str) -> bool {
    let Some(text) = record_addresses else {
        return false;
    };
    for part in text.split(',') {
        for piece in part.split(' ') {
            if let Some(addr) = canonical_address(piece) {
                if address_scope(&addr) != Some(AddressScope::Local) && addr == canonical_wanted {
                    return true;
                }
            }
        }
    }
    false
}

/// `isCloudResourceIdLike` (`SecurityConnectionMatch.ts`).
pub fn is_cloud_resource_id_like(value: &str) -> bool {
    let text = value.trim();
    if text.len() < 8 || text.len() > MAX_RESOURCE_ID_LENGTH {
        return false;
    }
    if text.bytes().any(|b| b <= 32 || b == 127) {
        return false;
    }
    let folded = text.to_lowercase();
    if folded.starts_with("arn:") {
        let colons = folded.bytes().filter(|&b| b == b':').count();
        return colons >= 5 && !folded.ends_with(':');
    }
    if folded.starts_with("/subscriptions/") {
        return folded.len() > "/subscriptions/".len();
    }
    if folded.starts_with("//") {
        if let Some(idx) = folded.find(".googleapis.com/") {
            return idx > 2 && idx + ".googleapis.com/".len() < folded.len();
        }
    }
    false
}

fn azure_resource_id_key(value: &str) -> Option<String> {
    let text = value.trim();
    let prefix = "/subscriptions/";
    if text.len() < prefix.len() || !text[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return None;
    }
    let mut end = text.len();
    while end > prefix.len() && text.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    let key = text[..end].to_lowercase();
    is_cloud_resource_id_like(&key).then_some(key)
}

/// `getResourceIdMatchKey` (`SecurityConnectionMatch.ts`).
pub fn resource_id_match_key(value: &str) -> String {
    azure_resource_id_key(value).unwrap_or_else(|| value.trim().to_string())
}

/// `normalizeCloudHost` (`CloudInventory.ts`).
fn normalize_cloud_host(value: &str) -> String {
    let mut text = value.trim().to_lowercase();
    if text.is_empty() {
        return String::new();
    }
    if let Some(scheme) = text.find("://") {
        text = text[scheme + 3..].to_string();
    }
    for sep in ['/', '?', '#'] {
        if let Some(idx) = text.find(sep) {
            text.truncate(idx);
        }
    }
    if let Some(at) = text.rfind('@') {
        text = text[at + 1..].to_string();
    }
    if text.starts_with('[') {
        return match text.find(']') {
            Some(close) if close > 1 => text[1..close].to_string(),
            _ => String::new(),
        };
    }
    if let Some(colon) = text.find(':') {
        if !text[colon + 1..].contains(':') {
            text.truncate(colon);
        }
    }
    while text.ends_with('.') {
        text.pop();
    }
    if text.len() > MAX_HOST_NAME_LENGTH || text.chars().any(char::is_whitespace) {
        return String::new();
    }
    text
}

struct CloudEndpointHosts {
    names: Vec<String>,
    addresses: Vec<String>,
}

fn read_cloud_endpoint_hosts(value: Option<&Value>) -> CloudEndpointHosts {
    let mut names = Vec::new();
    let mut addresses = Vec::new();
    let Some(Value::Array(items)) = value else {
        return CloudEndpointHosts { names, addresses };
    };
    let mut seen = HashSet::new();
    for item in items {
        if seen.len() >= MAX_CLOUD_ENDPOINTS {
            break;
        }
        let Some(raw) = item.as_str() else {
            continue;
        };
        let host = normalize_cloud_host(raw);
        if host.is_empty() || !seen.insert(host.clone()) {
            continue;
        }
        if let Some(addr) = canonical_address(&host) {
            if address_scope(&addr) != Some(AddressScope::Local) && !addresses.contains(&addr) {
                addresses.push(addr);
            }
        } else if is_host_name_like(&host) && !names.contains(&host) {
            names.push(host);
        }
    }
    CloudEndpointHosts { names, addresses }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_signals::entities::{ENTITY_IP_ADDRESS, ENTITY_OTHER};

    #[test]
    fn exact_lookups_ignore_untyped_other_and_private_or_local_addresses() {
        let entities = vec![
            SecurityEntity {
                entity_type: ENTITY_HOST.to_string(),
                value: "Web-1.Acme.Internal".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_OTHER.to_string(),
                value: "untyped-host".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_IP_ADDRESS.to_string(),
                value: "10.0.0.5".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_IP_ADDRESS.to_string(),
                value: "127.0.0.1".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_IP_ADDRESS.to_string(),
                value: "203.0.113.7".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_OTHER.to_string(),
                value: "arn:aws:s3:::Orders-Prod".to_string(),
            },
            SecurityEntity {
                entity_type: ENTITY_OTHER.to_string(),
                value: "/Subscriptions/sub-1/resourceGroups/RG/providers/Microsoft.Compute/virtualMachines/VM1/".to_string(),
            },
        ];
        let lookups = build_exact_lookups(&entities);
        assert_eq!(lookups.host_names, vec!["web-1.acme.internal"]);
        assert_eq!(
            lookups.public_addresses,
            vec![("203.0.113.7".to_string(), "203.0.113.7".to_string())]
        );
        assert_eq!(
            lookups.resource_ids,
            vec![
                "arn:aws:s3:::Orders-Prod".to_string(),
                "/subscriptions/sub-1/resourcegroups/rg/providers/microsoft.compute/virtualmachines/vm1".to_string(),
            ]
        );
    }

    #[test]
    fn canonical_address_and_endpoints_match_node_rules() {
        assert_eq!(
            canonical_address("::ffff:203.0.113.9"),
            Some("203.0.113.9".to_string())
        );
        assert_eq!(
            canonical_address("2001:0DB8::7"),
            Some("2001:db8:0:0:0:0:0:7".to_string())
        );
        let parsed = read_cloud_endpoint_hosts(Some(&json!([
            "https://Shop.Acme.Example:443/admin",
            "203.0.113.10",
            "127.0.0.1"
        ])));
        assert_eq!(parsed.names, vec!["shop.acme.example"]);
        assert_eq!(parsed.addresses, vec!["203.0.113.10"]);
    }

    #[test]
    fn incident_declared_from_case_markdown_lists_linked_resources() {
        let empty = incident_declared_from_case_markdown("SEC-1", "https://app.test/case/1", &[]);
        assert_eq!(
            empty.as_str(),
            "🛡️ Declared from security case [SEC-1](https://app.test/case/1)."
        );

        let linked = vec![
            LinkedCaseResource {
                kind: LinkedResourceKind::Host,
                id: Uuid::new_v4(),
                name: "web-1".to_string(),
            },
            LinkedCaseResource {
                kind: LinkedResourceKind::KubernetesCluster,
                id: Uuid::new_v4(),
                name: "prod-k8s".to_string(),
            },
            LinkedCaseResource {
                kind: LinkedResourceKind::Service,
                id: Uuid::new_v4(),
                name: "checkout".to_string(),
            },
        ];
        let with_links =
            incident_declared_from_case_markdown("SEC-1", "https://app.test/case/1", &linked);
        assert_eq!(
            with_links.as_str(),
            "🛡️ Declared from security case [SEC-1](https://app.test/case/1). Resources affected, as the case names them: Host **web-1**, Kubernetes cluster **prod-k8s**, Service **checkout**."
        );
    }
}
