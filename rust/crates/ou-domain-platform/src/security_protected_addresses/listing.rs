//! Automatic protected-entity listing for the Protected Entities page.

use super::checker::*;
use super::*;
use ou_db_pg::{InteractionProps, PgService};
use serde_json::Value;
use std::collections::HashSet;
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// What the Protected Entities page lists (`listAutomaticProtections`)
// ---------------------------------------------------------------------------------------------

/// The most of a source's addresses the Protected Entities page lists
/// (`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`).
pub(crate) const PROTECTED_ADDRESSES_LISTED_PER_SOURCE: usize = 50;

/// The most Google Cloud forwarding rules read to name one that Google's front ends reach
/// (`GOOGLE_LOAD_BALANCERS_NAMED`).
pub(super) const GOOGLE_LOAD_BALANCERS_NAMED: u32 = 20;

/// The cloud resource type of a Google Cloud forwarding rule, which every Google Cloud load
/// balancer has (`GCP_FORWARDING_RULE_TYPE`).
pub(super) const GCP_FORWARDING_RULE_TYPE: &str = "compute.googleapis.com/ForwardingRule";

/// The addresses one source protects, as the Protected Entities page lists them
/// (`SecurityProtectedAddressGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedAddressGroup {
    /// Where they come from.
    pub source: ProtectedAddressSource,
    /// At most [`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`] of them.
    pub protections: Vec<AddressProtection>,
    /// More than the page lists.
    pub has_more: bool,
    /// `false` when the source could not be read, or not by this reader: its addresses are
    /// protected all the same, but not listed.
    pub is_read: bool,
}

impl ProtectedAddressGroup {
    /// A source's group from what it read, or one listed as not read.
    pub(super) fn of(
        source: ProtectedAddressSource,
        reading: Result<SourceReading, String>,
    ) -> Self {
        match reading {
            Ok(reading) => {
                let has_more = !reading.is_complete
                    || reading.protections.len() > PROTECTED_ADDRESSES_LISTED_PER_SOURCE;
                let mut protections = reading.protections;
                protections.truncate(PROTECTED_ADDRESSES_LISTED_PER_SOURCE);
                Self {
                    source,
                    protections,
                    has_more,
                    is_read: true,
                }
            }
            Err(error) => {
                tracing::warn!(
                    source = source.as_str(),
                    error = %error,
                    "SecurityProtectedAddresses: could not list the project's addresses of a source"
                );
                Self {
                    source,
                    protections: Vec::new(),
                    has_more: false,
                    is_read: false,
                }
            }
        }
    }

    /// The group as the route answers it: `{ source, hasMore, isRead, protections }`, each
    /// protection `{ protectedValue, name?, kind?, where? }`.
    pub fn to_json(&self) -> Value {
        let protections: Vec<Value> = self
            .protections
            .iter()
            .map(|protection| {
                let mut listed = serde_json::Map::new();
                listed.insert(
                    "protectedValue".to_string(),
                    Value::String(protection.protected_value.clone()),
                );
                if !protection.name.is_empty() {
                    listed.insert("name".to_string(), Value::String(protection.name.clone()));
                }
                if let Some(kind) = &protection.kind {
                    listed.insert("kind".to_string(), Value::String(kind.clone()));
                }
                if let Some(location) = &protection.location {
                    listed.insert("where".to_string(), Value::String(location.clone()));
                }
                Value::Object(listed)
            })
            .collect();
        serde_json::json!({
            "source": self.source.as_str(),
            "hasMore": self.has_more,
            "isRead": self.is_read,
            "protections": protections,
        })
    }
}

/// A complete reading of `protections`.
pub(super) fn whole(protections: Vec<AddressProtection>) -> SourceReading {
    SourceReading {
        protections,
        is_complete: true,
    }
}

/// `{ "_type": "NotNull" }`: a column that holds anything (`QueryHelper.notNull`).
pub(super) fn not_null() -> Value {
    serde_json::json!({ "_type": "NotNull" })
}

/// One more row of `table` than `limit`, as `props` reads them (`findBy` with the reader's
/// props): the reader's own permissions decide, so a kind of record they may not read is not
/// read, and they are shown no record they may not see.
pub(super) async fn find_as_reader(
    service: &PgService,
    table: &str,
    query: Value,
    select: &Value,
    limit: u32,
    props: &InteractionProps,
) -> Result<Vec<ou_db_pg::PgRow>, String> {
    let descriptor = ou_db_pg::metadata::find_table(table)
        .ok_or_else(|| format!("{table} is not a table this server knows"))?;
    let (Value::Object(query), Some(select)) = (query, select.as_object()) else {
        return Err(format!("a read of {table} was not asked as Node asks it"));
    };
    service
        .find_by(
            descriptor,
            query,
            Some(select),
            None,
            0,
            limit,
            props,
            false,
        )
        .await
        .map(|found| found.rows)
        .map_err(|error| error.to_string())
}

/// What a source of record lists for the page: the rows `find_as_reader` read, at most
/// [`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`] of them, and whether it read them all.
pub(super) fn keep_listed(mut rows: Vec<ou_db_pg::PgRow>) -> (Vec<ou_db_pg::PgRow>, bool) {
    let is_complete = rows.len() <= PROTECTED_ADDRESSES_LISTED_PER_SOURCE;
    rows.truncate(PROTECTED_ADDRESSES_LISTED_PER_SOURCE);
    (rows, is_complete)
}

/// One past what the page lists of a source, as a read asks it.
pub(super) fn listed_read_limit() -> u32 {
    u32::try_from(PROTECTED_ADDRESSES_LISTED_PER_SOURCE + 1).unwrap_or(u32::MAX)
}

impl ProtectedAddresses {
    /// What OneUptime protects of `project_id` by itself, source by source, at most
    /// [`PROTECTED_ADDRESSES_LISTED_PER_SOURCE`] of each, read as `props` reads through
    /// `service` (`listAutomaticProtections`): a kind of record the reader may not read is listed
    /// as not read, never by its records (its addresses are protected all the same). OneUptime's
    /// own probes, the edge in front of the app and the Trusted Proxies are read as OneUptime,
    /// as Node's page reads them. Never fails.
    pub async fn list_automatic_protections(
        &self,
        project_id: Uuid,
        service: &PgService,
        props: &InteractionProps,
    ) -> Vec<ProtectedAddressGroup> {
        let scan = SourceScan {
            contains: None,
            limit: PROTECTED_ADDRESSES_LISTED_PER_SOURCE,
        };
        let project = Value::String(project_id.to_string());
        let mut groups = vec![
            ProtectedAddressGroup::of(
                ProtectedAddressSource::LocalRange,
                Ok(whole(local_range_protections())),
            ),
            ProtectedAddressGroup::of(
                ProtectedAddressSource::OneUptimeCloud,
                Ok(whole(oneuptime_cloud_protections(&self.ip_whitelist))),
            ),
        ];
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::Probe,
            list_project_probes(service, &project, props).await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::GlobalProbe,
            self.read_global_probes(&scan)
                .await
                .map_err(|error| error.to_string()),
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::AddressName,
            list_records(
                service,
                "NetworkAddressName",
                serde_json::json!({ "projectId": project, "address": not_null() }),
                &serde_json::json!({ "_id": true, "name": true, "address": true }),
                props,
                address_name_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::Host,
            list_records(
                service,
                "Host",
                serde_json::json!({
                    "projectId": project,
                    "isArchived": false,
                    "hostIpAddresses": not_null(),
                }),
                &serde_json::json!({
                    "_id": true,
                    "name": true,
                    "hostIdentifier": true,
                    "hostIpAddresses": true,
                }),
                props,
                host_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::KubernetesNode,
            list_records(
                service,
                "KubernetesResource",
                serde_json::json!({ "projectId": project, "kind": "Node", "status": not_null() }),
                &serde_json::json!({ "_id": true, "name": true, "kind": true, "status": true }),
                props,
                kubernetes_node_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::CloudResource,
            list_records(
                service,
                "CloudResource",
                serde_json::json!({
                    "projectId": project,
                    "isArchived": false,
                    "cloudEndpoints": not_null(),
                }),
                &serde_json::json!({
                    "_id": true,
                    "name": true,
                    "cloudProvider": true,
                    "cloudResourceType": true,
                    "cloudEndpoints": true,
                    "cloudProperties": true,
                    "cloudConnection": { "name": true },
                }),
                props,
                cloud_resource_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::NetworkDevice,
            list_records(
                service,
                "NetworkDevice",
                serde_json::json!({
                    "projectId": project,
                    "isArchived": false,
                    "hostname": not_null(),
                }),
                &serde_json::json!({
                    "_id": true,
                    "name": true,
                    "hostname": true,
                    "otherAddresses": true,
                }),
                props,
                network_device_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::NetworkEndpoint,
            list_records(
                service,
                "NetworkEndpoint",
                serde_json::json!({ "projectId": project, "ipAddress": not_null() }),
                &serde_json::json!({ "_id": true, "ipAddress": true, "hostname": true }),
                props,
                network_endpoint_protections,
            )
            .await,
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::Edge,
            self.read_edges(project_id)
                .await
                .map_err(|error| error.to_string()),
        ));
        let (name, location) = google_load_balancer_name(service, &project, props).await;
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::GoogleFrontEnd,
            Ok(whole(protections_of(
                GOOGLE_LOAD_BALANCER_SOURCE_RANGES,
                ProtectedAddressSource::GoogleFrontEnd,
                &name,
                None,
                None,
                Some(&location),
            ))),
        ));
        groups.push(ProtectedAddressGroup::of(
            ProtectedAddressSource::TrustedProxy,
            self.read_trusted_proxies(project_id)
                .await
                .map_err(|error| error.to_string()),
        ));
        groups
    }
}

/// A source of record's rows as the reader reads them, each turned into its protections by
/// `protections`.
pub(super) async fn list_records(
    service: &PgService,
    table: &str,
    query: Value,
    select: &Value,
    props: &InteractionProps,
    protections: fn(&ou_db_pg::PgRow) -> Vec<AddressProtection>,
) -> Result<SourceReading, String> {
    let rows = find_as_reader(service, table, query, select, listed_read_limit(), props).await?;
    let (rows, is_complete) = keep_listed(rows);
    Ok(SourceReading {
        protections: rows.iter().flat_map(protections).collect(),
        is_complete,
    })
}

/// The project's own probes as the reader reads them, by the address each checks in from and
/// the addresses on its own network interfaces, each probe once (`readProjectProbes`).
pub(super) async fn list_project_probes(
    service: &PgService,
    project: &Value,
    props: &InteractionProps,
) -> Result<SourceReading, String> {
    let select = serde_json::json!({
        "_id": true,
        "name": true,
        "egressIpAddress": true,
        "interfaceIpAddresses": true,
    });
    let by_check_in = find_as_reader(
        service,
        "Probe",
        serde_json::json!({ "projectId": project, "egressIpAddress": not_null() }),
        &select,
        listed_read_limit(),
        props,
    )
    .await?;
    let by_interface = find_as_reader(
        service,
        "Probe",
        serde_json::json!({ "projectId": project, "interfaceIpAddresses": not_null() }),
        &select,
        listed_read_limit(),
        props,
    )
    .await?;
    let limit = PROTECTED_ADDRESSES_LISTED_PER_SOURCE;
    let mut seen: HashSet<String> = HashSet::new();
    let mut probes: Vec<Vec<AddressProtection>> = Vec::new();
    for row in by_check_in.iter().chain(by_interface.iter()) {
        let Some(record_id) = row.record_id() else {
            continue;
        };
        if !seen.insert(record_id) {
            continue;
        }
        let protections = probe_protections(row, ProtectedAddressSource::Probe);
        if !protections.is_empty() {
            probes.push(protections);
        }
    }
    let is_complete =
        by_check_in.len() <= limit && by_interface.len() <= limit && probes.len() <= limit;
    Ok(SourceReading {
        protections: probes.into_iter().take(limit).flatten().collect(),
        is_complete,
    })
}

/// One of the project's Google Cloud load balancers that Google's front ends or health checks
/// reach, as the reader reads them: its forwarding rule's name and the cloud account it is in,
/// empty for a project with none the reader can read (`readGoogleLoadBalancerName`). A rule
/// with no load balancing scheme is a Private Service Connect endpoint, which no health check
/// reaches.
pub(super) async fn google_load_balancer_name(
    service: &PgService,
    project: &Value,
    props: &InteractionProps,
) -> (String, String) {
    let rules = find_as_reader(
        service,
        "CloudResource",
        serde_json::json!({
            "projectId": project,
            "isArchived": false,
            "cloudResourceType": GCP_FORWARDING_RULE_TYPE,
        }),
        &serde_json::json!({
            "_id": true,
            "name": true,
            "cloudProperties": true,
            "cloudConnection": { "name": true },
        }),
        GOOGLE_LOAD_BALANCERS_NAMED,
        props,
    )
    .await;
    let rules = match rules {
        Ok(rules) => rules,
        Err(error) => {
            tracing::debug!(error = %error, "SecurityProtectedAddresses: could not name a Google Cloud load balancer of the project for this reader");
            return (String::new(), String::new());
        }
    };
    for rule in &rules {
        let scheme = rule
            .json("cloudProperties")
            .get("loadBalancingScheme")
            .map(|scheme| match scheme {
                Value::String(text) => text.trim().to_string(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default();
        let name = rule.text("name").trim().to_string();
        if !name.is_empty() && !scheme.is_empty() {
            return (name, rule.connection_name());
        }
    }
    (String::new(), String::new())
}
