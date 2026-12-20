use super::*;

#[test]
fn appliance_serial_validation_and_likeness_ranking() {
    assert_eq!(
        validate_appliance_serial(" q2hp-1234-abcd ")
            .ok()
            .as_deref(),
        Some("Q2HP-1234-ABCD")
    );
    assert!(validate_appliance_serial("").is_err());
    assert!(validate_appliance_serial("bad serial!").is_err());

    let device = NetworkDeviceRecord {
        id: "d1".to_string(),
        project_id: "p1".to_string(),
        name: "Chicago-Store-402".to_string(),
        ip_address: "10.0.0.1".to_string(),
        site_id: None,
        status: "Up".to_string(),
        latency_ms: 0.0,
        neighbor_device_ids: Vec::new(),
        serial_number: None,
    };
    let rows = vec![
        TrafficUsageApplianceRow {
            serial: "Q2HP-0001".to_string(),
            name: "Chicago Store 402".to_string(),
            controller_network_id: "N_1".to_string(),
            controller_network_name: "Chicago".to_string(),
            connection_id: None,
            connection_name: "Meraki Corp".to_string(),
            last_seen_at: "2026-04-01T00:00:00.000Z".to_string(),
            octets: 1000,
        },
        TrafficUsageApplianceRow {
            serial: "Q2HP-0002".to_string(),
            name: "Austin Router".to_string(),
            controller_network_id: "N_2".to_string(),
            controller_network_name: "Austin".to_string(),
            connection_id: None,
            connection_name: "Meraki Corp".to_string(),
            last_seen_at: "2026-04-01T00:00:00.000Z".to_string(),
            octets: 9999,
        },
    ];
    let ranked =
        rank_and_filter_usage_appliances(rows, std::slice::from_ref(&device), Some(&device), None);
    assert_eq!(ranked["total"], 2);
    assert_eq!(ranked["matching"], 2);
    assert_eq!(ranked["appliances"][0]["serial"], "Q2HP-0001");
    assert_eq!(ranked["appliances"][0]["isLikely"], true);
    assert_eq!(ranked["appliances"][0]["likenessReason"], "name");
    assert_eq!(ranked["appliances"][1]["isLikely"], false);
}
