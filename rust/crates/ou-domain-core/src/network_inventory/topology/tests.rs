//! The map, its rules and its roles, held to the TypeScript the Dashboard's pages about a device
//! share with it: `network_topology.json` holds the cases of that code's own tests with its
//! answers (`RustNetworkTopologyGuard.test.ts` holds the file to it).

use super::graph::{build, Device, Endpoint, Sources, MAX_ENDPOINT_NODES};
use super::identity::{cisco_phone_mac, meraki_name};
use super::link_rules::{resolve, LabelledDevice, Rule, LISTED_SITES};
use super::roles::{role_given_or_seen, role_of_device, role_of_endpoint, Signals};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cases {
    build_topology: Vec<Case<MapOf>>,
    resolve_rule: Vec<Case<RuleOf>>,
    classify_device_role: Vec<Case<Known>>,
    resolve_device_role: Vec<Case<RoleOf>>,
    classify_endpoint_role: Vec<Case<Seen>>,
    parse_meraki_advertised_name: Vec<Case<Option<String>>>,
    get_cisco_phone_mac: Vec<Case<Option<String>>>,
}

#[derive(Deserialize)]
struct Case<Given> {
    name: String,
    given: Given,
    answer: Value,
}

#[derive(Deserialize)]
struct MapOf {
    now: DateTime<Utc>,
    #[serde(flatten)]
    sources: Sources,
}

#[derive(Deserialize)]
struct RuleOf {
    rule: Rule,
    devices: Vec<LabelledDevice>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Known {
    sys_descr: Option<String>,
    sys_object_id: Option<String>,
    vendor: Option<String>,
    device_model: Option<String>,
    platform: Option<String>,
    name: Option<String>,
    sys_name: Option<String>,
}

impl Known {
    fn signals(&self) -> Signals<'_> {
        Signals {
            sys_descr: self.sys_descr.as_deref(),
            sys_object_id: self.sys_object_id.as_deref(),
            vendor: self.vendor.as_deref(),
            device_model: self.device_model.as_deref(),
            platform: self.platform.as_deref(),
            name: self.name.as_deref(),
            sys_name: self.sys_name.as_deref(),
        }
    }
}

#[derive(Deserialize)]
struct RoleOf {
    role: Option<String>,
    signals: Known,
}

#[derive(Deserialize)]
struct Seen {
    classification: Option<String>,
    vendor: Option<String>,
    #[serde(default)]
    name: String,
}

fn cases() -> serde_json::Result<Cases> {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/network_topology.json"
    ))
}

#[track_caller]
fn assert_answers<Given>(cases: &[Case<Given>], answer: impl Fn(&Given) -> Value) {
    assert!(!cases.is_empty());
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|case| {
            let here = answer(&case.given);
            let is_right = here == case.answer;
            (!is_right).then(|| format!("{}\n  here:  {here}\n  there: {}", case.name, case.answer))
        })
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of {} cases:\n{}",
        wrong.len(),
        cases.len(),
        wrong.join("\n")
    );
}

#[test]
fn a_map_is_drawn_as_the_dashboards_code_draws_it() -> TestResult {
    let cases = cases()?;
    assert_answers(&cases.build_topology, |map| {
        json!(build(&map.sources, map.now))
    });
    Ok(())
}

#[test]
fn a_rule_draws_and_warns_as_the_dashboards_code_does() -> TestResult {
    let cases = cases()?;
    assert_answers(&cases.resolve_rule, |of| {
        let (links, warning) = resolve(&of.rule, &of.devices);
        let links: Vec<Value> = links
            .iter()
            .map(|link| json!({ "fromDeviceId": link.child, "toDeviceId": link.parent }))
            .collect();
        json!({ "links": links, "warning": warning })
    });
    Ok(())
}

#[test]
fn roles_and_names_are_read_as_the_dashboards_code_reads_them() -> TestResult {
    let cases = cases()?;
    assert_answers(&cases.classify_device_role, |known| {
        json!(role_of_device(known.signals()))
    });
    assert_answers(&cases.resolve_device_role, |of| {
        json!(role_given_or_seen(of.role.as_deref(), of.signals.signals()))
    });
    assert_answers(&cases.classify_endpoint_role, |seen| {
        json!(role_of_endpoint(
            seen.classification.as_deref(),
            seen.vendor.as_deref(),
            &seen.name
        ))
    });
    assert_answers(&cases.parse_meraki_advertised_name, |advertised| {
        let known = advertised.as_deref().and_then(meraki_name);
        json!(known.map(|known| json!({ "name": known.name, "model": known.model })))
    });
    assert_answers(&cases.get_cisco_phone_mac, |name| {
        json!(name.as_deref().and_then(cisco_phone_mac))
    });
    Ok(())
}

/// More than somebody can look at: those with the lowest MACs are drawn, the same at each look.
#[test]
fn a_map_draws_so_many_discovered_devices_and_no_more() {
    let now = DateTime::<Utc>::UNIX_EPOCH;
    let endpoint = |number: usize| Endpoint {
        id: number.to_string(),
        mac_address: format!("00:00:00:00:{:02x}:{:02x}", number / 256, number % 256),
        attached_network_device_id: Some("switch".to_string()),
        last_seen_at: Some(now),
        ..Endpoint::default()
    };
    let sources = Sources {
        devices: vec![Device {
            id: "switch".to_string(),
            ..Device::default()
        }],
        endpoints: (0..=MAX_ENDPOINT_NODES).rev().map(endpoint).collect(),
        ..Sources::default()
    };
    let map = build(&sources, now);
    assert!(map.endpoints_truncated);
    assert_eq!(map.nodes.len(), 1 + MAX_ENDPOINT_NODES);
    let last = format!("endpoint:{MAX_ENDPOINT_NODES}");
    assert!(map.nodes.iter().all(|node| node.id != last));
}

#[test]
fn a_warning_lists_so_many_sites_and_counts_them_all() {
    let device = |site: usize| LabelledDevice {
        id: site.to_string(),
        label_ids: ["camera".to_string()].into(),
        site_id: Some(site.to_string()),
        site_name: Some(format!("Site {site}")),
    };
    let rule = Rule {
        child_label_ids: vec!["camera".to_string()],
        parent_label_ids: vec!["core".to_string()],
        scope: Some("Site".to_string()),
        ..Rule::default()
    };
    let devices: Vec<LabelledDevice> = (0..=LISTED_SITES).map(device).collect();
    let (links, warning) = resolve(&rule, &devices);
    assert!(links.is_empty());
    let warned =
        warning.map(|warning| (warning.sites.map(|sites| sites.len()), warning.site_count));
    assert_eq!(warned, Some((Some(LISTED_SITES), Some(LISTED_SITES + 1))));
}

/// Issue #17787: probes used to write a name in hex when it is not plain ASCII, and the ID of a
/// port is still written so, because it can be an address. A device and a port are found by either,
/// and a neighbour that is no device of the project keeps the ID that people pinned it under.
#[test]
fn a_name_in_hex_is_the_name_it_stands_for() -> TestResult {
    let now = "2026-12-25T12:00:00Z";
    let map_of = |neighbor: Value, others: Value| -> serde_json::Result<Value> {
        let mut edge = json!({ "id": "edge", "name": "Edge", "lastSeenAt": now });
        if let (Some(edge), Value::Object(neighbor)) = (edge.as_object_mut(), neighbor) {
            edge.extend(neighbor);
        }
        let mut devices = vec![edge];
        devices.extend(others.as_array().cloned().unwrap_or_default());
        let sources: Sources = serde_json::from_value(json!({
            "devices": devices,
            "interfaces": [
                { "networkDeviceId": "office", "interfaceIndex": 6, "name": "Pü2" },
                { "networkDeviceId": "office", "interfaceIndex": 7, "name": "Pü1" },
            ],
        }))?;
        serde_json::to_value(build(&sources, serde_json::from_value(json!(now))?))
    };
    let (name, in_hex) = ("Büro-Switch", "42:c3:bc:72:6f:2d:53:77:69:74:63:68");
    let over_lldp = |name: &str| {
        let seen = json!({ "remoteSysName": name, "remotePortId": "50:c3:bc:31" });
        json!({ "lldpNeighbors": [seen] })
    };
    for (called, known_as) in [(name, in_hex), (in_hex, name)] {
        let office = json!([{ "id": "office", "name": "Office", "sysName": called }]);
        let map = map_of(over_lldp(known_as), office)?;
        assert_eq!(map["nodes"].as_array().map(Vec::len), Some(2), "{map}");
        assert_eq!(map["edges"][0]["toNodeId"], "office", "{map}");
        let port = &map["edges"][0]["toInterface"]["interfaceIndex"];
        assert_eq!(port, 7, "{map}");
    }

    let from_controller = json!({
        "controllerProvider": "meraki",
        "controllerLinks": [{ "peerName": name, "protocols": ["lldp"] }],
    });
    for (neighbor, id) in [
        (over_lldp(in_hex), format!("unmanaged:{in_hex}")),
        (over_lldp(name), format!("unmanaged:{in_hex}")),
        (from_controller, "unmanaged:büro-switch".to_string()),
    ] {
        let map = map_of(neighbor, json!([]))?;
        assert_eq!(map["nodes"][1]["id"], json!(id), "{map}");
    }
    Ok(())
}
