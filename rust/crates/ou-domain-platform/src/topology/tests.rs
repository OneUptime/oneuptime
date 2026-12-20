use super::*;
use chrono::Duration;

fn utc(iso: &str) -> Result<DateTime<Utc>, String> {
    parse_iso_datetime_strict(iso).map_err(str::to_string)
}

#[test]
fn parse_iso_datetime_accepts_minute_and_offset_variants() -> Result<(), String> {
    let a = parse_iso_datetime_strict("2026-05-01T12:34Z")?;
    let b = parse_iso_datetime_strict("2026-05-01T12:34:00.000Z")?;
    let c = parse_iso_datetime_strict("2026-05-01T14:34:00+0200")?;
    assert_eq!(a, b);
    assert_eq!(a, c);
    assert!(parse_iso_datetime_strict("2026-05-01").is_err());
    assert!(parse_iso_datetime_strict("2026-02-31T00:00:00Z").is_err());
    assert!(parse_iso_datetime_strict("not-a-date").is_err());
    Ok(())
}

#[test]
fn map_request_floors_and_clamps_range_start() -> Result<(), String> {
    let now = utc("2026-06-01T10:15:42.500Z")?;
    let parsed = parse_map_request(
        &json!({ "rangeStart": "2026-06-01T09:15:59.999Z", "fresh": true }),
        now,
    )?;
    assert_eq!(iso_ms(parsed.range_start), "2026-06-01T09:15:00.000Z");
    assert!(parsed.fresh);

    // Older than 400 days is clamped to the minute ceiling of now - 400d.
    let clamped = parse_map_request(&json!({ "rangeStart": "2020-01-01T00:00:00.000Z" }), now)?;
    let expected_min = now - Duration::days(MAX_MAP_RANGE_START_AGE_DAYS);
    assert!(clamped.range_start >= expected_min);
    assert_eq!(clamped.range_start.timestamp_millis() % 60_000, 0);

    // Future beyond 5 minutes is rejected.
    assert!(parse_map_request(&json!({ "rangeStart": "2026-06-01T10:30:00.000Z" }), now).is_err());
    // Pre-1970 is rejected.
    assert!(parse_map_request(&json!({ "rangeStart": "1969-12-31T23:59:59.000Z" }), now).is_err());
    // Non-boolean fresh is rejected.
    assert!(parse_map_request(
        &json!({ "rangeStart": "2026-06-01T09:00:00.000Z", "fresh": "yes" }),
        now
    )
    .is_err());
    Ok(())
}

#[test]
fn type_classification_matches_topology_type_rules() {
    assert!(!is_topology_infrastructure_type("service"));
    assert!(!is_topology_infrastructure_type("database"));
    assert!(!is_topology_infrastructure_type("process"));
    assert!(is_structural_infrastructure_type("k8s.pod"));
    assert!(is_structural_infrastructure_type("host"));
    assert!(is_structural_infrastructure_type("vmware.vcenter"));
    assert!(!is_flat_infrastructure_type("k8s.pod"));
    assert!(is_flat_infrastructure_type("network.device"));
    assert!(is_flat_infrastructure_type("cloud.resource"));
    assert!(is_flat_infrastructure_type("custom.appliance"));
}

#[test]
fn collection_request_rejects_structural_and_duplicate_search_types() -> Result<(), String> {
    let now = utc("2026-06-01T10:00:00.000Z")?;
    assert!(parse_collection_request(
        &json!({
            "rangeStart": "2026-06-01T09:00:00.000Z",
            "entityType": "k8s.pod",
            "includeInactive": false
        }),
        now
    )
    .is_err());

    let ok = parse_collection_request(
        &json!({
            "rangeStart": "2026-06-01T09:00:00.000Z",
            "entityType": "network.device",
            "includeInactive": true,
            "nameTerms": [" Core ", "SWITCH"]
        }),
        now,
    )?;
    assert_eq!(ok.name_terms, vec!["core", "switch"]);
    assert_eq!(ok.limit, COLLECTION_PAGE_SIZE_DEFAULT);

    assert!(parse_collection_search_request(
        &json!({
            "rangeStart": "2026-06-01T09:00:00.000Z",
            "includeInactive": false,
            "types": [
                { "entityType": "network.device", "nameTerms": ["a"] },
                { "entityType": "network.device", "nameTerms": ["b"] }
            ]
        }),
        now
    )
    .is_err());
    Ok(())
}

#[test]
fn escape_like_term_escapes_wildcards_and_backslash() {
    assert_eq!(escape_like_term(r"a\b%c_d"), r"a\\b\%c\_d");
}
