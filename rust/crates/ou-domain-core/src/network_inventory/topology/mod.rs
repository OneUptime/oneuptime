//! The network map of a project or of one of its sites (`POST /network-device/topology`,
//! `NetworkDeviceTopology`): reads the devices and what is known of their ports, their
//! neighbours and their links, and draws them ([`graph`]).

mod graph;
mod identity;
mod link_rules;
mod roles;
#[cfg(test)]
mod tests;

use super::reads::{
    answer, any_of, asked_site, count_in, flag_in, id_in, ids_in, not_checked, number_in, related,
    text_in, ProjectReads, Rows, LIMIT_PER_PROJECT,
};
use super::{assert_can_read, auth_project_request, now_of};
use crate::network_controller::inventory::{stored_reading, CONTROLLER_KEY};
use crate::network_controller::meraki::normalize_mac;
use crate::network_controller::topology::CONTROLLER_LINKS_KEY;
use crate::network_manufacturer::ManufacturerInputs;
use crate::network_site_rollup::is_monitor_backed;
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use graph::{
    CdpNeighbor, ControllerLink, Device, Endpoint, Graph, Interface, Link, LldpNeighbor,
    MonitorNotChecked, Sources, Status,
};
use identity::looks_like_ipv4;
use link_rules::{LabelledDevice, Rule, Warning, TRUNCATED_NOTE};
use ou_db_pg::PgRow;
use ou_model_hooks::js;
use ou_model_hooks::line_items::read_date;
use roles::ConfiguredRole;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The most devices seen on ports that are read for one map (`MAX_TOPOLOGY_ENDPOINTS`).
const MAX_ENDPOINTS: u32 = 2_000;
/// The most devices the link rules are tried on (`MAX_LINK_RULE_DEVICES`).
const MAX_RULE_DEVICES: usize = LIMIT_PER_PROJECT as usize * 10;
/// How long a controller's reading of the links is drawn (`CONTROLLER_LINKS_CURRENT_FOR_MS`).
const CONTROLLER_LINKS_HOURS: i64 = 24;

/// What the page is answered.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    #[serde(flatten)]
    graph: Graph,
    /// Whether devices are missing from the map.
    is_truncated: bool,
    /// Whether some ports are drawn without their state.
    interfaces_truncated: bool,
    link_rule_warnings: Vec<Warning>,
}

/// `POST /network-device/topology`.
pub(super) async fn network_device_topology(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let (project_id, props, asked) =
        auth_project_request(&state, &headers, qp, &body, false).await?;
    let site = asked_site(&asked)?;
    assert_can_read("NetworkDevice", &props)?;
    let Some(pool) = state.store.pg_pool() else {
        return answer(Answer::default());
    };
    let reads = ProjectReads::of_caller(&state, pool, &project_id, &props).await?;
    answer(draw(&reads, site.as_deref(), now_of(&state)).await?)
}

async fn draw(
    reads: &ProjectReads,
    site: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Answer, DomainError> {
    let devices = reads
        .rows(
            "NetworkDevice",
            Rows::of(devices_at(site), device_columns()),
        )
        .await?;
    let ids: Vec<String> = devices.iter().filter_map(|row| id_in(row, "_id")).collect();
    let is_truncated = devices.len() >= LIMIT_PER_PROJECT as usize;
    let interfaces = read_interfaces(reads, &ids).await?;
    let (endpoints, endpoints_truncated) = read_endpoints(reads, &ids, &devices).await?;
    let link_rows = reads
        .rows("NetworkDeviceLink", Rows::of(json!({}), link_columns()))
        .await?;
    let statuses = read_statuses(reads, &devices, &link_rows).await?;
    let mut links: Vec<Link> = link_rows
        .iter()
        .filter_map(|row| link_of(row, &statuses))
        .collect();
    let (by_rule, link_rule_warnings) = links_by_rule(reads, site, &devices, is_truncated).await?;
    // After those people drew: a rule speaks of many devices, a link of two.
    links.extend(by_rule);
    let sources = Sources {
        devices: devices
            .iter()
            .filter_map(|row| device_of(row, &interfaces.macs, &statuses, now))
            .collect(),
        interfaces: interfaces.interfaces,
        endpoints,
        links,
        hidden: read_hidden(reads).await?,
        roles: read_roles(reads).await?,
    };
    let mut graph = graph::build(&sources, now);
    graph.endpoints_truncated |= endpoints_truncated;
    Ok(Answer {
        graph,
        is_truncated,
        interfaces_truncated: interfaces.is_truncated,
        link_rule_warnings,
    })
}

/// The devices of the map: of the project, or of the one site; never archived ones, which no list
/// shows either.
fn devices_at(site: Option<&str>) -> Value {
    match site {
        Some(site) => json!({ "isArchived": false, "siteId": site }),
        None => json!({ "isArchived": false }),
    }
}

fn device_columns() -> Value {
    json!({
        "_id": true,
        "name": true,
        "hostname": true,
        "macAddress": true,
        "sysName": true,
        "isReachable": true,
        "currentMonitorStatusId": true,
        "monitoringMethod": true,
        "monitorId": true,
        "monitor": { "isArchived": true, "disableActiveMonitoring": true },
        "interfacesUp": true,
        "interfacesDown": true,
        "vendor": true,
        "deviceModel": true,
        "sysDescr": true,
        "sysObjectId": true,
        "discoveredDetails": true,
        "lastSnmpSeenAt": true,
        "networkDeviceRole": { "key": true },
        "deviceRole": true,
        "serialNumber": true,
        "labels": { "_id": true },
        "siteId": true,
        "site": { "name": true },
        "walkInterfaces": true,
        "lldpNeighbors": true,
        "cdpNeighbors": true,
        "collectEndpoints": true,
    })
}

fn link_columns() -> Value {
    json!({
        "_id": true,
        "name": true,
        "fromDeviceId": true,
        "toDeviceId": true,
        "parentDeviceId": true,
        "fromPortName": true,
        "toPortName": true,
        "monitor": {
            "currentMonitorStatusId": true,
            "isArchived": true,
            "disableActiveMonitoring": true,
        },
    })
}

/// The entries of a JSON column that are what the server writes there.
fn entries<T: DeserializeOwned>(list: Option<&Value>) -> Vec<T> {
    let list = list.and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|entry| T::deserialize(entry).ok())
        .collect()
}

fn device_of(
    row: &PgRow,
    macs: &HashMap<String, Vec<String>>,
    statuses: &HashMap<String, Status>,
    now: DateTime<Utc>,
) -> Option<Device> {
    let id = id_in(row, "_id")?;
    let said = |column: &str| text_in(row, column).filter(|text| !text.is_empty());
    let details = row.get("discoveredDetails");
    let known = ManufacturerInputs::of_row(row);
    let answered = |column: &str, field: &str| {
        let column = row.get(column).and_then(Value::as_str);
        known.answered(column, field).map(str::to_string)
    };
    // A Meraki box tells its dashboard what it does not tell a poll.
    let controller = stored_reading(details, CONTROLLER_KEY).map(|(reading, _)| reading);
    let by_controller = |field: &str| {
        let value = controller?.get("values")?.get(field)?.as_str()?;
        Some(value.to_string()).filter(|value| !value.is_empty())
    };
    let links = stored_reading(details, CONTROLLER_LINKS_KEY)
        .filter(|(_, read_at)| now - *read_at <= Duration::hours(CONTROLLER_LINKS_HOURS))
        .map(|(reading, _)| reading);
    let method = text_in(row, "monitoringMethod");
    let is_by_monitor = is_monitor_backed(method.as_deref());
    let monitor_not_checked =
        id_in(row, "monitorId")
            .filter(|_| is_by_monitor)
            .and_then(|monitor_id| {
                Some(MonitorNotChecked {
                    monitor_id,
                    reason: not_checked(related(row, "monitor")?)?.to_string(),
                })
            });
    let role = related(row, "networkDeviceRole").and_then(|role| text_in(role, "key"));
    Some(Device {
        name: said("name")
            .or_else(|| said("hostname"))
            .unwrap_or_else(|| "Unnamed device".to_string()),
        hostname: text_in(row, "hostname"),
        sys_name: text_in(row, "sysName"),
        is_reachable: flag_in(row, "isReachable"),
        // A device its probe polls is as its poll says, whatever a monitor of its ports makes
        // of it.
        monitor_status: id_in(row, "currentMonitorStatusId")
            .filter(|_| is_by_monitor)
            .and_then(|status| statuses.get(&status).copied()),
        monitoring_method: method,
        interfaces_up: count_in(row, "interfacesUp"),
        interfaces_down: count_in(row, "interfacesDown"),
        vendor: said("vendor")
            .map(|vendor| js::trim(&vendor).to_string())
            .filter(|vendor| !vendor.is_empty())
            .or_else(|| controller.map(|_| "Cisco Meraki".to_string())),
        device_model: answered("deviceModel", "model").or_else(|| by_controller("model")),
        sys_descr: answered("sysDescr", "sysDescr"),
        sys_object_id: answered("sysObjectId", "sysObjectId"),
        device_role: role
            .filter(|role| !role.is_empty())
            .or_else(|| text_in(row, "deviceRole")),
        serial_number: said("serialNumber").or_else(|| by_controller("serialNumber")),
        is_neighbor_discovery_enabled: flag_in(row, "walkInterfaces"),
        mac_addresses: macs
            .get(&id)
            .into_iter()
            .flatten()
            .cloned()
            .chain(by_controller("macAddress"))
            .collect(),
        mac_address: text_in(row, "macAddress"),
        site_id: id_in(row, "siteId"),
        lldp_neighbors: entries::<LldpNeighbor>(row.get("lldpNeighbors")),
        cdp_neighbors: entries::<CdpNeighbor>(row.get("cdpNeighbors")),
        controller_links: entries::<ControllerLink>(links.and_then(|links| links.get("links"))),
        controller_provider: links.and_then(|links| text_in(links, "provider")),
        is_endpoint_collection_enabled: flag_in(row, "collectEndpoints"),
        is_described_by_controller: Some(controller.is_some()),
        monitor_not_checked,
        id,
    })
}

/// The interfaces of the devices, and their MACs by device: a neighbour may be known by one of
/// them alone.
#[derive(Default)]
struct Interfaces {
    interfaces: Vec<Interface>,
    macs: HashMap<String, Vec<String>>,
    is_truncated: bool,
}

/// Those of the devices of this map, not of the project: a page of the project's would leave out
/// the ports of a map of one site.
async fn read_interfaces(
    reads: &ProjectReads,
    devices: &[String],
) -> Result<Interfaces, DomainError> {
    if devices.is_empty() {
        return Ok(Interfaces::default());
    }
    let select = json!({
        "_id": true,
        "networkDeviceId": true,
        "interfaceIndex": true,
        "name": true,
        "macAddress": true,
        "isOperationallyUp": true,
        "isAdministrativelyUp": true,
        "speedInMbps": true,
        "utilizationPercent": true,
        "inRateMbps": true,
        "outRateMbps": true,
        "errorsPerSecond": true,
    });
    let query = json!({ "networkDeviceId": any_of(devices.iter().cloned()) });
    let rows = reads
        .rows("NetworkInterface", Rows::of(query, select))
        .await?;
    let mut found = Interfaces {
        is_truncated: rows.len() >= LIMIT_PER_PROJECT as usize,
        ..Interfaces::default()
    };
    for row in &rows {
        let (Some(device), Some(interface_index)) = (
            id_in(row, "networkDeviceId"),
            count_in(row, "interfaceIndex"),
        ) else {
            continue;
        };
        if let Some(mac) = text_in(row, "macAddress").filter(|mac| !mac.is_empty()) {
            found.macs.entry(device.clone()).or_default().push(mac);
        }
        found.interfaces.push(Interface {
            network_device_id: device,
            interface_index,
            name: text_in(row, "name"),
            is_operationally_up: flag_in(row, "isOperationallyUp"),
            is_administratively_up: flag_in(row, "isAdministrativelyUp"),
            speed_in_mbps: number_in(row, "speedInMbps"),
            utilization_percent: number_in(row, "utilizationPercent"),
            in_rate_mbps: number_in(row, "inRateMbps"),
            out_rate_mbps: number_in(row, "outRateMbps"),
            errors_per_second: number_in(row, "errorsPerSecond"),
        });
    }
    Ok(found)
}

fn endpoint_columns() -> Value {
    json!({
        "_id": true,
        "macAddress": true,
        "ipAddress": true,
        "vendor": true,
        "classification": true,
        "vlanId": true,
        "attachedNetworkDeviceId": true,
        "attachedInterfaceIndex": true,
        "attachedPortName": true,
        "lastSeenAt": true,
        "hostname": true,
        "attachmentSource": true,
        "siteId": true,
    })
}

/// The devices seen on the ports of the map's devices, by their MACs, and whether there are more.
///
/// Where there are more, those that are devices of the map are asked for by name: the port of a
/// device nothing walks is only known from there, and it is not to float because its MAC is far
/// down the list.
async fn read_endpoints(
    reads: &ProjectReads,
    devices: &[String],
    rows: &[PgRow],
) -> Result<(Vec<Endpoint>, bool), DomainError> {
    read_endpoints_capped(reads, devices, rows, MAX_ENDPOINTS).await
}

async fn read_endpoints_capped(
    reads: &ProjectReads,
    devices: &[String],
    rows: &[PgRow],
    max_endpoints: u32,
) -> Result<(Vec<Endpoint>, bool), DomainError> {
    if devices.is_empty() {
        return Ok((Vec::new(), false));
    }
    let on_their_ports = |more: Option<(&str, Vec<String>)>| {
        let mut query = Map::new();
        query.insert(
            "attachedNetworkDeviceId".to_string(),
            any_of(devices.iter().cloned()),
        );
        if let Some((column, values)) = more {
            query.insert(column.to_string(), any_of(values));
        }
        Rows::of(Value::Object(query), endpoint_columns())
    };
    let first = Rows {
        sort: json!({ "macAddress": "ASC" }),
        limit: max_endpoints,
        ..on_their_ports(None)
    };
    let mut found = reads.rows("NetworkEndpoint", first).await?;
    let is_truncated = found.len() >= max_endpoints as usize;
    if is_truncated {
        let column = |name: &'static str| {
            rows.iter()
                .filter_map(move |row| row.get(name).and_then(Value::as_str))
        };
        let macs: Vec<String> = column("macAddress").filter_map(normalize_mac).collect();
        let addresses: Vec<String> = column("hostname")
            .map(js::trim)
            .filter(|hostname| looks_like_ipv4(hostname))
            .map(str::to_string)
            .collect();
        for (column, values) in [("macAddress", macs), ("ipAddress", addresses)] {
            if !values.is_empty() {
                let more = on_their_ports(Some((column, values)));
                found.extend(reads.rows("NetworkEndpoint", more).await?);
            }
        }
    }
    let mut seen = HashSet::new();
    let endpoints = found
        .iter()
        .filter_map(endpoint_of)
        .filter(|endpoint| seen.insert(endpoint.id.clone()))
        .collect();
    Ok((endpoints, is_truncated))
}

fn endpoint_of(row: &PgRow) -> Option<Endpoint> {
    Some(Endpoint {
        id: id_in(row, "_id")?,
        mac_address: text_in(row, "macAddress").filter(|mac| !mac.is_empty())?,
        ip_address: text_in(row, "ipAddress"),
        vendor: text_in(row, "vendor"),
        classification: text_in(row, "classification"),
        vlan_id: count_in(row, "vlanId"),
        attached_network_device_id: id_in(row, "attachedNetworkDeviceId"),
        attached_interface_index: count_in(row, "attachedInterfaceIndex"),
        attached_port_name: text_in(row, "attachedPortName"),
        last_seen_at: read_date(row.get("lastSeenAt")),
        site_id: id_in(row, "siteId"),
        hostname: text_in(row, "hostname"),
        attachment_source: text_in(row, "attachmentSource"),
    })
}

/// The status that colours a link: its monitor's, while that is checked.
fn status_of_link(row: &PgRow) -> Option<String> {
    let monitor = related(row, "monitor")?;
    match not_checked(monitor) {
        None => id_in(monitor, "currentMonitorStatusId"),
        Some(_) => None,
    }
}

/// The monitor statuses in use as the map shows them: the offline one is down, and every other up,
/// for a degraded device answers.
async fn read_statuses(
    reads: &ProjectReads,
    devices: &[PgRow],
    links: &[PgRow],
) -> Result<HashMap<String, Status>, DomainError> {
    let in_use: HashSet<String> = devices
        .iter()
        .filter_map(|row| id_in(row, "currentMonitorStatusId"))
        .chain(links.iter().filter_map(status_of_link))
        .collect();
    if in_use.is_empty() {
        return Ok(HashMap::new());
    }
    let query = json!({ "_id": any_of(in_use) });
    let select = json!({ "_id": true, "isOfflineState": true });
    let statuses = reads.of_statuses()?;
    let rows = statuses
        .rows("MonitorStatus", Rows::of(query, select))
        .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let status = match flag_in(row, "isOfflineState") {
                Some(true) => Status::Down,
                _ => Status::Up,
            };
            Some((id_in(row, "_id")?, status))
        })
        .collect())
}

fn link_of(row: &PgRow, statuses: &HashMap<String, Status>) -> Option<Link> {
    Some(Link {
        from_device_id: id_in(row, "fromDeviceId")?,
        to_device_id: id_in(row, "toDeviceId")?,
        name: text_in(row, "name"),
        from_port_name: text_in(row, "fromPortName"),
        to_port_name: text_in(row, "toPortName"),
        monitor_status: status_of_link(row).and_then(|status| statuses.get(&status).copied()),
        parent_device_id: id_in(row, "parentDeviceId"),
    })
}

fn labelled(row: &PgRow) -> Option<LabelledDevice> {
    Some(LabelledDevice {
        id: id_in(row, "_id")?,
        label_ids: ids_in(row, "labels").into_iter().collect(),
        site_id: id_in(row, "siteId"),
        site_name: related(row, "site").and_then(|site| text_in(site, "name")),
    })
}

/// The links the project's rules draw, the parent above the child, and what is to be said of the
/// rules that could not.
async fn links_by_rule(
    reads: &ProjectReads,
    site: Option<&str>,
    devices: &[PgRow],
    is_truncated: bool,
) -> Result<(Vec<Link>, Vec<Warning>), DomainError> {
    let select = json!({
        "_id": true,
        "name": true,
        "scope": true,
        "childDeviceLabels": { "_id": true },
        "parentDeviceLabels": { "_id": true },
    });
    let turned_on = Rows::of(json!({ "isEnabled": true }), select);
    let rules: Vec<Rule> = reads
        .rows("NetworkDeviceLinkRule", turned_on)
        .await?
        .iter()
        .filter_map(|row| {
            Some(Rule {
                id: id_in(row, "_id")?,
                name: text_in(row, "name"),
                child_label_ids: ids_in(row, "childDeviceLabels"),
                parent_label_ids: ids_in(row, "parentDeviceLabels"),
                scope: text_in(row, "scope"),
            })
        })
        .collect();
    // "Exactly one device has the parent labels" is asked of all devices. Of a part of them the
    // answer is wrong, not incomplete: the one it needs may be in the other part.
    let (devices, is_truncated) = if is_truncated && rules.iter().any(Rule::has_labels) {
        every_device(reads, site).await?
    } else {
        (devices.iter().filter_map(labelled).collect(), false)
    };
    let mut links = Vec::new();
    let mut warnings = Vec::new();
    for rule in &rules {
        let (drawn, warning) = link_rules::resolve(rule, &devices);
        links.extend(drawn.into_iter().map(|link| Link {
            from_device_id: link.child,
            parent_device_id: Some(link.parent.clone()),
            to_device_id: link.parent,
            name: rule.name.clone(),
            ..Link::default()
        }));
        warnings.extend(warning.map(|mut warning| {
            if is_truncated {
                warning.message = format!("{} {TRUNCATED_NOTE}", warning.message);
            }
            warning
        }));
    }
    Ok((links, warnings))
}

/// Every device the rules may speak of, page by page, and whether there are still more
/// (`sweepLinkRuleDevices`). By id: devices imported together were all created at one moment, and
/// a page sorted by it could leave some out.
async fn every_device(
    reads: &ProjectReads,
    site: Option<&str>,
) -> Result<(Vec<LabelledDevice>, bool), DomainError> {
    every_device_paged(reads, site, LIMIT_PER_PROJECT, MAX_RULE_DEVICES).await
}

async fn every_device_paged(
    reads: &ProjectReads,
    site: Option<&str>,
    page_size: u32,
    max_devices: usize,
) -> Result<(Vec<LabelledDevice>, bool), DomainError> {
    let page = |skip: usize, limit: u32| {
        let select = json!({
            "_id": true,
            "siteId": true,
            "site": { "name": true },
            "labels": { "_id": true },
        });
        Rows {
            sort: json!({ "_id": "ASC" }),
            skip,
            limit,
            ..Rows::of(devices_at(site), select)
        }
    };
    let mut devices = Vec::new();
    let mut read = 0;
    while read < max_devices {
        let rows = reads.rows("NetworkDevice", page(read, page_size)).await?;
        read += rows.len();
        devices.extend(rows.iter().filter_map(labelled));
        if rows.len() < page_size as usize {
            return Ok((devices, false));
        }
    }
    let next = reads.rows("NetworkDevice", page(read, 1)).await?;
    Ok((devices, !next.is_empty()))
}

/// The nodes the project has taken off the map. As the server reads them, like the roles: the
/// map is one picture, the same for everybody.
async fn read_hidden(reads: &ProjectReads) -> Result<HashSet<String>, DomainError> {
    let all = Rows::of(json!({}), json!({ "nodeKey": true }));
    let rows = reads
        .of_server()
        .rows("NetworkTopologySuppression", all)
        .await?;
    Ok(rows
        .iter()
        .filter_map(|row| text_in(row, "nodeKey"))
        .filter(|key| !key.is_empty())
        .collect())
}

async fn read_roles(reads: &ProjectReads) -> Result<Vec<ConfiguredRole>, DomainError> {
    let select = json!({
        "_id": true,
        "key": true,
        "name": true,
        "topologyShape": true,
        "topologyIcon": true,
        "isCoreLayer": true,
        "isSnmpWalkable": true,
    });
    let in_order = Rows {
        sort: json!({ "order": "ASC" }),
        ..Rows::of(json!({}), select)
    };
    let rows = reads
        .of_server()
        .rows("NetworkDeviceRole", in_order)
        .await?;
    Ok(rows
        .iter()
        .map(|row| ConfiguredRole {
            id: id_in(row, "_id"),
            key: text_in(row, "key").unwrap_or_default(),
            name: text_in(row, "name").unwrap_or_default(),
            topology_shape: text_in(row, "topologyShape"),
            topology_icon: text_in(row, "topologyIcon"),
            is_core_layer: flag_in(row, "isCoreLayer"),
            is_snmp_walkable: flag_in(row, "isSnmpWalkable"),
        })
        .collect())
}
