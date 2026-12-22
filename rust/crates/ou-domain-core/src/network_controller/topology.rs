//! What Meraki knows is plugged into what (Node's `NetworkControllerTopology`): the links it
//! sees by LLDP and CDP, kept on the devices for the map, and the clients on their ports, put
//! on the Discovered Devices list and used to learn the MACs of devices here.
//!
//! A wired client is placed on the port it is on. A wireless one is placed only when it is a
//! device of the project: a guest network's phones are no part of the map.

use super::clients::ControllerClient;
use super::inventory::{reader_id, stored_reading, InventoryOutcome, ReadBy};
use super::links::{ControllerLink, LinkEnd};
use super::matching::{DeviceMatch, InventoryCandidate, MatchRule};
use super::meraki::{normalize_mac, ControllerDevice};
use super::reader::{iso, ControllerRead};
use crate::infra_jobs::discovered_inventory::{
    clean_discovered_text, merge_discovered_details, DiscoveredDetailsPatch, WhenHeld,
};
use crate::network_endpoints::{
    write_sightings, AddressSighting, Attachment, ControllerSighting, Sighting,
};
use crate::network_mac_learning::{learn_from_bindings, Reader};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use uuid::Uuid;

/// The key of a controller's links in a device's discovered details
/// (`DISCOVERED_DETAILS_CONTROLLER_LINKS_KEY`).
pub const CONTROLLER_LINKS_KEY: &str = "controllerLinks";
/// The links one device keeps (`MAX_CONTROLLER_LINKS_PER_DEVICE`).
const MAX_LINKS_PER_DEVICE: usize = 256;
/// The longest a link's text is (`MAX_CONTROLLER_LINK_TEXT_LENGTH`).
const LINK_TEXT: usize = 100;
/// MACs and addresses looked up at a time (`DEVICE_LOOKUP_CHUNK_SIZE`).
const LOOKUP_CHUNK: usize = 500;

/// A controller's device that is a device here (`ControllerPlacedDevice`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placed {
    id: Uuid,
    site_id: Option<Uuid>,
}

/// What recording what is plugged into what did (`ControllerTopologyOutcome`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TopologyOutcome {
    /// The clients put on a port.
    pub placed_client_count: usize,
    /// The boxes with wired clients that are no device here.
    pub unplaced_device_count: usize,
    /// The devices with links.
    pub linked_device_count: usize,
}

/// `getPlacedDevicesBySerial`: the device here each of the controller's is, the surest match
/// of two.
fn placed_by_serial(
    matches: &HashMap<String, DeviceMatch<'_>>,
    candidates: &[InventoryCandidate],
) -> HashMap<String, Placed> {
    let sites: HashMap<&str, Option<Uuid>> = candidates
        .iter()
        .map(|candidate| (candidate.id.trim(), candidate.site_id))
        .collect();
    let mut chosen: HashMap<&str, (MatchRule, &str)> = HashMap::new();
    for (id, matched) in matches {
        let this = (matched.rule, id.as_str());
        let held = chosen.entry(&matched.device.serial).or_insert(this);
        *held = (*held).min(this);
    }
    chosen
        .into_iter()
        .filter_map(|(serial, (_, id))| {
            let placed = Placed {
                id: Uuid::parse_str(id).ok()?,
                site_id: sites.get(id).copied().flatten(),
            };
            Some((serial.to_string(), placed))
        })
        .collect()
}

/// A device of the project, as a wireless client is compared with it.
#[derive(Debug, Clone, Default)]
struct Managed {
    macs: HashSet<String>,
    /// An address is a device's in its own site only.
    addresses: HashSet<(Option<Uuid>, String)>,
}

/// The clients to place, each with the device it is on, and how many boxes with wired clients
/// are no device here.
type Placements<'a> = (Vec<(&'a ControllerClient, Placed)>, usize);

/// `planClientPlacements`.
fn plan_placements<'a>(
    clients: &'a [ControllerClient],
    devices: &[ControllerDevice],
    placed: &HashMap<String, Placed>,
    managed: &Managed,
) -> Placements<'a> {
    let own_macs: HashSet<&str> = devices.iter().map(|device| device.mac.as_str()).collect();
    let mut placements = Vec::new();
    let mut unplaced: HashSet<&str> = HashSet::new();
    for client in clients
        .iter()
        .filter(|client| !own_macs.contains(client.mac.as_str()))
    {
        let Some(device) = placed.get(&client.device_serial) else {
            if !client.is_wireless {
                unplaced.insert(&client.device_serial);
            }
            continue;
        };
        let is_managed = managed.macs.contains(&client.mac)
            || (!client.ip.is_empty()
                && managed
                    .addresses
                    .contains(&(device.site_id, client.ip.clone())));
        if !client.is_wireless || is_managed {
            placements.push((client, *device));
        }
    }
    (placements, unplaced.len())
}

/// `toStoredLink` and `readControllerLink`: a link from one of its ends, or `None` when the
/// other says nothing of what it is.
fn stored_link(
    own: &LinkEnd,
    peer: &LinkEnd,
    protocols: &[&'static str],
    placed: &HashMap<String, Placed>,
    listed: &HashMap<&str, &ControllerDevice>,
) -> Option<Value> {
    let known = listed.get(peer.serial.as_str());
    let first = |said: &str, known: Option<&String>| {
        let said = if said.is_empty() {
            known.map_or("", String::as_str)
        } else {
            said
        };
        clean_discovered_text(Some(said), LINK_TEXT)
    };
    let peer_device = placed.get(&peer.serial).map(|device| device.id.to_string());
    let name = first(&peer.name, known.map(|device| &device.name));
    let mac = first(&peer.mac, known.map(|device| &device.mac))
        .as_deref()
        .and_then(normalize_mac);
    let ip = first(&peer.ip, known.map(|device| &device.lan_ip))
        .filter(|ip| ip.parse::<IpAddr>().is_ok());
    if peer_device.is_none() && name.is_none() && mac.is_none() && ip.is_none() {
        return None;
    }
    let mut link = Map::new();
    link.insert("protocols".to_string(), json!(protocols));
    for (key, value) in [
        ("port", first(&own.port, None)),
        ("peerDeviceId", peer_device),
        ("peerName", name),
        ("peerPort", first(&peer.port, None)),
        ("peerMac", mac),
        ("peerIp", ip),
        (
            "peerPlatform",
            first(&peer.platform, known.map(|device| &device.model)),
        ),
    ] {
        if let Some(value) = value {
            link.insert(key.to_string(), json!(value));
        }
    }
    Some(Value::Object(link))
}

/// `planControllerLinks`: each device's links as they are now, and those of a device that has
/// none any more - its network was asked, or it is gone from the controller - taken away.
fn plan_links(
    read_by: ReadBy<'_>,
    links: &[ControllerLink],
    read: &ControllerRead,
    placed: &HashMap<String, Placed>,
    inventory: &InventoryOutcome<'_>,
) -> (Vec<DiscoveredDetailsPatch>, usize) {
    let listed: HashMap<&str, &ControllerDevice> = read
        .devices
        .iter()
        .map(|device| (device.serial.as_str(), device))
        .collect();
    let mut by_device: HashMap<Uuid, Vec<Value>> = HashMap::new();
    for link in links {
        let [first, second] = &link.ends;
        for (own, peer) in [(first, second), (second, first)] {
            let Some(device) = placed.get(&own.serial) else {
                continue;
            };
            let held = by_device.entry(device.id).or_default();
            if held.len() < MAX_LINKS_PER_DEVICE {
                held.extend(stored_link(own, peer, &link.protocols, placed, &listed));
            }
        }
    }
    let connection_id = read_by.connection_id.to_string();
    let mut reader = json!({ "type": "networkController", "id": connection_id });
    if let Some(name) = clean_discovered_text(Some(read_by.name), LINK_TEXT) {
        reader["name"] = json!(name);
    }
    let networks: HashSet<&str> = read.link_network_ids.iter().map(String::as_str).collect();
    let mut patches = Vec::new();
    let mut linked = 0;
    let mut seen = HashSet::new();
    for candidate in &inventory.candidates {
        let Ok(device_id) = Uuid::parse_str(candidate.id.trim()) else {
            continue;
        };
        if !seen.insert(device_id) {
            continue;
        }
        if let Some(links) = by_device.get(&device_id).filter(|links| !links.is_empty()) {
            linked += 1;
            let reading = json!({
                "provider": "meraki",
                "readBy": reader,
                "readAt": iso(read_by.read_at),
                "links": links,
            });
            patches.push(DiscoveredDetailsPatch {
                device_id,
                set: Map::from_iter([(CONTROLLER_LINKS_KEY.to_string(), reading)]),
                unset: Vec::new(),
            });
            continue;
        }
        let stored = stored_reading(candidate.discovered_details.as_ref(), CONTROLLER_LINKS_KEY);
        let is_ours = stored.is_some_and(|(reading, _)| reader_id(reading) == connection_id);
        let is_gone = match inventory.matches.get(candidate.id.trim()) {
            Some(matched) => networks.contains(matched.device.controller_network_id.as_str()),
            None => read.is_device_list_complete,
        };
        if is_ours && is_gone {
            patches.push(DiscoveredDetailsPatch {
                device_id,
                set: Map::new(),
                unset: vec![CONTROLLER_LINKS_KEY.to_string()],
            });
        }
    }
    (patches, linked)
}

/// `findClientCandidates`: the project's devices with one of the MACs or addresses.
async fn find_managed(
    pool: &PgPool,
    project_id: Uuid,
    clients: &[&ControllerClient],
) -> Result<Managed, sqlx::Error> {
    let mut managed = Managed::default();
    for chunk in clients.chunks(LOOKUP_CHUNK) {
        let macs: Vec<&str> = chunk.iter().map(|client| client.mac.as_str()).collect();
        let addresses: Vec<&str> = chunk
            .iter()
            .map(|client| client.ip.as_str())
            .filter(|address| !address.is_empty())
            .collect();
        let rows = sqlx::query(
            r#"SELECT "hostname", "macAddress", "siteId" FROM "NetworkDevice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isArchived" = false
                 AND ("macAddress" = ANY($2::text[]) OR "hostname" = ANY($3::text[]))"#,
        )
        .bind(project_id)
        .bind(&macs)
        .bind(&addresses)
        .fetch_all(pool)
        .await?;
        for row in &rows {
            let mac: Option<String> = row.try_get("macAddress")?;
            managed.macs.extend(mac.as_deref().and_then(normalize_mac));
            let address: Option<String> = row.try_get("hostname")?;
            let address = address.unwrap_or_default().trim().to_string();
            if !address.is_empty() {
                managed.addresses.insert((row.try_get("siteId")?, address));
            }
        }
    }
    Ok(managed)
}

/// `NetworkControllerTopology.record`: the links kept on the devices, the clients put on the
/// list with the port they are on, and the MACs they teach.
pub async fn record_topology(
    pool: &PgPool,
    read_by: ReadBy<'_>,
    read: &ControllerRead,
    inventory: &InventoryOutcome<'_>,
) -> Result<TopologyOutcome, sqlx::Error> {
    let placed = placed_by_serial(&inventory.matches, &inventory.candidates);
    let (patches, linked_device_count) = plan_links(read_by, &read.links, read, &placed, inventory);
    merge_discovered_details(pool, read_by.project_id, &patches, WhenHeld::Wait).await?;

    let wireless: Vec<&ControllerClient> = read
        .clients
        .iter()
        .filter(|client| client.is_wireless && placed.contains_key(&client.device_serial))
        .collect();
    let managed = find_managed(pool, read_by.project_id, &wireless).await?;
    let (placements, unplaced_device_count) =
        plan_placements(&read.clients, &read.devices, &placed, &managed);
    let filled = |text: &String| (!text.is_empty()).then(|| text.clone());
    let short = |text: &String| filled(text).map(|text| cut(&text));
    let sightings: Vec<Sighting> = placements
        .iter()
        .map(|(client, device)| Sighting {
            mac: client.mac.clone(),
            device_id: device.id,
            site_id: device.site_id,
            attachment: Some(Attachment {
                interface_index: None,
                port_name: short(&client.port),
                vlan_id: client.vlan_id,
            }),
            address: filled(&client.ip).map(|address| AddressSighting {
                address,
                router_interface_index: None,
            }),
            controller: Some(ControllerSighting {
                source: "meraki".to_string(),
                hostname: short(&client.name),
                seen_at: client.last_seen_at,
            }),
            vendor: filled(&client.manufacturer),
        })
        .collect();
    write_sightings(pool, read_by.project_id, &sightings, read_by.read_at).await?;

    // `getClientBindingsBySite`.
    let mut by_site: BTreeMap<Option<Uuid>, Vec<(String, String)>> = BTreeMap::new();
    for (client, device) in placements
        .iter()
        .filter(|(client, _)| !client.ip.is_empty())
    {
        by_site
            .entry(device.site_id)
            .or_default()
            .push((client.mac.clone(), client.ip.clone()));
    }
    let reader = Reader::NetworkController {
        id: read_by.connection_id,
        name: read_by.name.to_string(),
    };
    for (site_id, bindings) in by_site {
        if let Err(error) = learn_from_bindings(
            pool,
            read_by.project_id,
            site_id,
            &bindings,
            &reader,
            read_by.read_at,
        )
        .await
        {
            tracing::error!(
                "Network controller connection {}: the MAC addresses of a site's clients could not be learned: {error}",
                read_by.connection_id
            );
        }
    }
    Ok(TopologyOutcome {
        placed_client_count: placements.len(),
        unplaced_device_count,
        linked_device_count,
    })
}

/// `truncateShortText`.
fn cut(text: &str) -> String {
    super::meraki::substring_utf16(text, LINK_TEXT).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(mac: &str, on: &str, is_wireless: bool, ip: &str) -> ControllerClient {
        ControllerClient {
            mac: mac.to_string(),
            ip: ip.to_string(),
            device_serial: on.to_string(),
            is_wireless,
            ..ControllerClient::default()
        }
    }

    fn at(id: u128, site: Option<u128>) -> Placed {
        Placed {
            id: Uuid::from_u128(id),
            site_id: site.map(Uuid::from_u128),
        }
    }

    #[test]
    fn a_wired_client_is_placed_and_a_wireless_one_only_when_it_is_a_device_here() {
        let placed = HashMap::from([
            ("SW".to_string(), at(1, Some(9))),
            ("AP".to_string(), at(2, Some(9))),
        ]);
        let clients = [
            client("00:00:00:00:00:01", "SW", false, "10.0.0.1"),
            client("00:00:00:00:00:02", "AP", true, "10.0.0.2"),
            client("00:00:00:00:00:03", "AP", true, "10.0.0.3"),
            client("00:00:00:00:00:04", "AP", true, "10.0.0.4"),
            // The address of a device of another site.
            client("00:00:00:00:00:05", "AP", true, "10.0.0.5"),
            // On a switch that is no device here, twice, and the controller's own box.
            client("00:00:00:00:00:06", "GONE", false, ""),
            client("00:00:00:00:00:07", "GONE", false, ""),
            client("aa:aa:aa:aa:aa:aa", "SW", false, ""),
        ];
        let own = [ControllerDevice {
            mac: "aa:aa:aa:aa:aa:aa".to_string(),
            ..ControllerDevice::default()
        }];
        let site = |n: u128| Some(Uuid::from_u128(n));
        let managed = Managed {
            macs: HashSet::from(["00:00:00:00:00:02".to_string()]),
            addresses: HashSet::from([
                (site(9), "10.0.0.3".to_string()),
                (site(8), "10.0.0.5".to_string()),
            ]),
        };
        let (placements, unplaced) = plan_placements(&clients, &own, &placed, &managed);
        let macs: Vec<&str> = placements
            .iter()
            .map(|(client, _)| client.mac.as_str())
            .collect();
        assert_eq!(
            macs,
            vec![
                "00:00:00:00:00:01",
                "00:00:00:00:00:02",
                "00:00:00:00:00:03"
            ]
        );
        assert_eq!(unplaced, 1);
    }

    #[test]
    fn of_two_devices_that_are_one_box_the_surest_is_it() {
        let device = ControllerDevice {
            serial: "Q2SW".to_string(),
            ..ControllerDevice::default()
        };
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let matched = |rule: MatchRule| DeviceMatch {
            device: &device,
            rule,
        };
        let matches = HashMap::from([
            (a.to_string(), matched(MatchRule::MacAddress)),
            (b.to_string(), matched(MatchRule::SerialNumber)),
            (c.to_string(), matched(MatchRule::SerialNumber)),
        ]);
        let placed = placed_by_serial(&matches, &[]);
        assert_eq!(placed.get("Q2SW").map(|device| device.id), Some(b));
    }

    #[test]
    fn a_link_is_told_with_what_the_controller_knows_of_the_other_end() {
        let peer = ControllerDevice {
            serial: "Q2MX".to_string(),
            name: "Edge".to_string(),
            mac: "bb:bb:bb:bb:bb:bb".to_string(),
            lan_ip: "10.0.0.254".to_string(),
            model: "MX68".to_string(),
            ..ControllerDevice::default()
        };
        let listed = HashMap::from([("Q2MX", &peer)]);
        let placed = HashMap::from([("Q2MX".to_string(), at(7, None))]);
        let end = |serial: &str, port: &str| LinkEnd {
            serial: serial.to_string(),
            port: port.to_string(),
            ..LinkEnd::default()
        };
        let link = stored_link(
            &end("Q2SW", "Port 1"),
            &end("Q2MX", "Port 3"),
            &["lldp"],
            &placed,
            &listed,
        );
        assert_eq!(
            link,
            Some(json!({
                "protocols": ["lldp"],
                "port": "Port 1",
                "peerDeviceId": Uuid::from_u128(7).to_string(),
                "peerName": "Edge",
                "peerPort": "Port 3",
                "peerMac": "bb:bb:bb:bb:bb:bb",
                "peerIp": "10.0.0.254",
                "peerPlatform": "MX68",
            }))
        );
        let nothing = stored_link(
            &end("Q2SW", "Port 1"),
            &end("", "Port 3"),
            &[],
            &placed,
            &listed,
        );
        assert_eq!(nothing, None);
    }

    #[tokio::test]
    async fn network_controller_topology_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>>
    {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let sw_id = Uuid::new_v4();
        let stale_id = Uuid::new_v4();
        let client_dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'Topo', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("topo-{pid}"))
        .execute(&pool)
        .await?;
        for (did, name, ip, mac) in [
            (sw_id, "sw-1", "10.0.0.1", "00:11:22:33:44:01"),
            (stale_id, "sw-old", "10.0.0.2", "00:11:22:33:44:02"),
            (client_dev_id, "laptop-1", "10.0.0.50", "00:11:22:33:44:50"),
        ] {
            sqlx::query(
                r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "macAddress", "isArchived", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, FALSE, 1, NOW(), NOW())"#,
            )
            .bind(did)
            .bind(pid)
            .bind(name)
            .bind(format!("{name}-{did}"))
            .bind(ip)
            .bind(mac)
            .execute(&pool)
            .await?;
        }

        let sw_dev = ControllerDevice {
            serial: "Q2SW-1".into(),
            mac: "00:11:22:33:44:01".into(),
            name: "sw-1".into(),
            lan_ip: "10.0.0.1".into(),
            controller_network_id: "N_1".into(),
            ..ControllerDevice::default()
        };
        let read = ControllerRead {
            devices: vec![sw_dev.clone()],
            links: vec![ControllerLink {
                ends: [
                    LinkEnd {
                        serial: "Q2SW-1".into(),
                        port: "Port 1".into(),
                        name: "sw-1".into(),
                        mac: "00:11:22:33:44:01".into(),
                        ip: "10.0.0.1".into(),
                        platform: "MS120".into(),
                    },
                    LinkEnd {
                        serial: "Q2GW-1".into(),
                        port: "Port 2".into(),
                        name: "gw-1".into(),
                        mac: "00:11:22:33:44:99".into(),
                        ip: "10.0.0.254".into(),
                        platform: "MX68".into(),
                    },
                ],
                protocols: vec!["lldp"],
            }],
            clients: vec![
                ControllerClient {
                    mac: "00:11:22:33:44:50".into(),
                    ip: "10.0.0.50".into(),
                    name: "laptop-1".into(),
                    device_serial: "Q2SW-1".into(),
                    port: "Port 4".into(),
                    is_wireless: true,
                    manufacturer: "Apple".into(),
                    ..ControllerClient::default()
                },
                ControllerClient {
                    mac: "00:11:22:33:44:77".into(),
                    ip: "10.0.0.77".into(),
                    name: "printer".into(),
                    device_serial: "Q2SW-1".into(),
                    port: "Port 5".into(),
                    is_wireless: false,
                    ..ControllerClient::default()
                },
            ],
            link_network_ids: vec!["N_1".into()],
            is_device_list_complete: true,
            ..ControllerRead::default()
        };
        let candidates = vec![
            InventoryCandidate {
                id: sw_id.to_string(),
                hostname: Some("10.0.0.1".into()),
                mac_address: Some("00:11:22:33:44:01".into()),
                serial_number: Some("Q2SW-1".into()),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: stale_id.to_string(),
                hostname: Some("10.0.0.2".into()),
                mac_address: Some("00:11:22:33:44:02".into()),
                discovered_details: Some(json!({
                    CONTROLLER_LINKS_KEY: {
                        "readBy": { "id": conn_id.to_string() },
                        "readAt": "2026-01-01T00:00:00Z",
                        "links": []
                    }
                })),
                ..InventoryCandidate::default()
            },
        ];
        let mut matches = HashMap::new();
        matches.insert(
            sw_id.to_string(),
            DeviceMatch {
                device: &read.devices[0],
                rule: MatchRule::SerialNumber,
            },
        );
        let inventory = InventoryOutcome {
            candidates,
            matches,
            device_count: 1,
            described_device_count: 1,
        };
        let read_by = ReadBy {
            project_id: pid,
            connection_id: conn_id,
            name: "HQ Meraki",
            read_at: chrono::Utc::now(),
        };
        let outcome = record_topology(&pool, read_by, &read, &inventory).await?;
        assert_eq!(outcome.linked_device_count, 1);
        assert_eq!(outcome.placed_client_count, 2);
        Ok(())
    }
}
