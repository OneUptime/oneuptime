use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

use super::{
    build_resource_scope, extract_member_entity_keys, find_resource_kind, parse_attribute_filter,
    parse_group_by, EntityScope, ResolvedResourceScope, ResourceRecord, Signal,
    MAX_ATTRIBUTE_FILTERS, MAX_ATTRIBUTE_KEY_LENGTH, MAX_ATTRIBUTE_VALUE_LENGTH, MAX_GROUP_BY_KEYS,
};

#[test]
fn extract_member_entity_keys_handles_objects_arrays_objects_with_key_and_other() {
    let valid_a = "0123456789ABCDEF";
    let valid_b = "fedcba9876543210";
    let from_obj = extract_member_entity_keys(&json!({
        valid_a: true,
        "too-short": true
    }));
    assert_eq!(from_obj, vec![valid_a.to_lowercase()]);

    let from_arr = extract_member_entity_keys(&json!([
        valid_a,
        { "key": valid_b },
        { "key": "bad" },
        123
    ]));
    assert_eq!(from_arr, vec![valid_a.to_lowercase(), valid_b.to_string()]);

    assert!(extract_member_entity_keys(&json!("not-a-collection")).is_empty());
}

#[test]
fn where_clauses_and_build_resource_scope_cover_empty_cloud_and_device_paths(
) -> Result<(), Box<dyn std::error::Error>> {
    // Empty entity_scope fails closed
    let empty_entity = ResolvedResourceScope {
        entity_scope: Some(EntityScope {
            entity_ids: Vec::new(),
            entity_keys: Vec::new(),
            attribute_key: None,
            attribute_values: Vec::new(),
        }),
        attributes: BTreeMap::new(),
        note: String::new(),
    };
    assert!(empty_entity.where_clauses(None).is_err());

    // No entity_scope and empty attributes fails closed
    let completely_empty = ResolvedResourceScope {
        entity_scope: None,
        attributes: BTreeMap::new(),
        note: String::new(),
    };
    assert!(completely_empty.where_clauses(None).is_err());

    // Cloud resource missing attributes fails; cloud environment missing platform fails; valid succeeds
    let cloud_kind = find_resource_kind("CloudResource").ok_or("CloudResource kind missing")?;
    let empty_cloud_res = ResourceRecord {
        cloud_resource_kind: Some("resource".to_string()),
        ..ResourceRecord::default()
    };
    assert!(build_resource_scope(
        "proj-1",
        cloud_kind,
        "res-1",
        &empty_cloud_res,
        Signal::Metrics,
        Vec::new(),
    )
    .is_err());

    let missing_platform = ResourceRecord {
        cloud_resource_kind: Some("account".to_string()),
        ..ResourceRecord::default()
    };
    assert!(build_resource_scope(
        "proj-1",
        cloud_kind,
        "res-1",
        &missing_platform,
        Signal::Metrics,
        Vec::new(),
    )
    .is_err());

    let valid_cloud_env = ResourceRecord {
        cloud_resource_kind: Some("account".to_string()),
        cloud_platform: Some("aws".to_string()),
        cloud_account_id: Some("123456789012".to_string()),
        cloud_region: Some("us-east-1".to_string()),
        ..ResourceRecord::default()
    };
    let scoped = build_resource_scope(
        "proj-1",
        cloud_kind,
        "res-1",
        &valid_cloud_env,
        Signal::Metrics,
        Vec::new(),
    )?;
    assert_eq!(
        scoped
            .attributes
            .get("resource.cloud.platform")
            .map(String::as_str),
        Some("aws")
    );
    assert_eq!(
        scoped
            .attributes
            .get("resource.cloud.region")
            .map(String::as_str),
        Some("us-east-1")
    );

    // Network device logs scope
    let device_kind = find_resource_kind("NetworkDevice").ok_or("NetworkDevice kind missing")?;
    let dev_logs = build_resource_scope(
        "proj-1",
        device_kind,
        "dev-1",
        &ResourceRecord::default(),
        Signal::Logs,
        Vec::new(),
    )?;
    assert_eq!(
        dev_logs
            .attributes
            .get("networkDevice.id")
            .map(String::as_str),
        Some("dev-1")
    );
    Ok(())
}

#[test]
fn parse_attribute_filter_and_parse_group_by_reject_invalid_shapes_and_limits() {
    let mut bad_type = Map::new();
    bad_type.insert("attributes".to_string(), json!("not-an-object"));
    assert!(parse_attribute_filter(&bad_type).is_err());

    let mut long_key = Map::new();
    long_key.insert(
        "attributes".to_string(),
        json!({ "k".repeat(MAX_ATTRIBUTE_KEY_LENGTH + 5): "v" }),
    );
    assert!(parse_attribute_filter(&long_key).is_err());

    let mut bad_val_type = Map::new();
    bad_val_type.insert("attributes".to_string(), json!({ "k": [1, 2] }));
    assert!(parse_attribute_filter(&bad_val_type).is_err());

    let mut long_val = Map::new();
    long_val.insert(
        "attributes".to_string(),
        json!({ "k": "v".repeat(MAX_ATTRIBUTE_VALUE_LENGTH + 5) }),
    );
    assert!(parse_attribute_filter(&long_val).is_err());

    let mut too_many_map = Map::new();
    for i in 0..=MAX_ATTRIBUTE_FILTERS {
        too_many_map.insert(format!("k{i}"), json!(i));
    }
    let mut too_many = Map::new();
    too_many.insert("attributes".to_string(), Value::Object(too_many_map));
    assert!(parse_attribute_filter(&too_many).is_err());

    let mut valid_attrs = Map::new();
    valid_attrs.insert(
        "attributes".to_string(),
        json!({ " ": "skip", "flag": true, "num": 7, "str": "ok" }),
    );
    let parsed = parse_attribute_filter(&valid_attrs);
    assert!(parsed.is_ok());

    // groupBy errors
    let mut gb_bad = Map::new();
    gb_bad.insert("groupBy".to_string(), json!([123]));
    assert!(parse_group_by(&gb_bad).is_err());

    let mut gb_long = Map::new();
    gb_long.insert(
        "groupBy".to_string(),
        json!(["g".repeat(MAX_ATTRIBUTE_KEY_LENGTH + 5)]),
    );
    assert!(parse_group_by(&gb_long).is_err());

    let mut gb_many = Map::new();
    let many_keys: Vec<String> = (0..=MAX_GROUP_BY_KEYS).map(|i| format!("g{i}")).collect();
    gb_many.insert("groupBy".to_string(), json!(many_keys));
    assert!(parse_group_by(&gb_many).is_err());

    let mut gb_single = Map::new();
    gb_single.insert("groupBy".to_string(), json!("state"));
    assert_eq!(parse_group_by(&gb_single), Ok(vec!["state".to_string()]));
}
