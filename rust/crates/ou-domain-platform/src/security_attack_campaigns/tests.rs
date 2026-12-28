use super::*;

fn dt(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

#[test]
fn campaign_window_defaults_clamps_and_rejects_inverted() {
    let now = dt("2026-10-20T12:00:00Z");
    let (start, end) = read_campaign_window(&json!({}), now).unwrap_or((now, now));
    assert_eq!(end, now);
    assert_eq!(start, now - Duration::days(7));

    // Start older than 31 days is clamped to 31 days before end.
    let (clamped_start, clamped_end) = read_campaign_window(
        &json!({
            "startTime": "2026-08-01T00:00:00Z",
            "endTime": "2026-10-20T00:00:00Z",
        }),
        now,
    )
    .unwrap_or((now, now));
    assert_eq!(clamped_end, dt("2026-10-20T00:00:00Z"));
    assert_eq!(clamped_start, clamped_end - Duration::days(31));

    // Inverted window is refused.
    assert!(read_campaign_window(
        &json!({
            "startTime": "2026-10-20T10:00:00Z",
            "endTime": "2026-10-19T10:00:00Z",
        }),
        now,
    )
    .is_err());
}

#[test]
fn campaign_duration_allows_expiring_only() {
    assert_eq!(
        read_campaign_duration(None).ok(),
        Some(BlockDuration::OneDay)
    );
    assert_eq!(
        read_campaign_duration(Some(&json!("OneHour"))).ok(),
        Some(BlockDuration::OneHour)
    );
    assert_eq!(
        read_campaign_duration(Some(&json!("ThirtyDays"))).ok(),
        Some(BlockDuration::ThirtyDays)
    );
    assert!(read_campaign_duration(Some(&json!("UntilLifted"))).is_err());
}

#[test]
fn group_by_network_merges_asns_and_ranges_and_orders_worst_first() {
    let campaigns = vec![
        AttackCampaign {
            source_ip: "203.0.113.10".to_string(),
            asn: Some("AS14061".to_string()),
            asn_name: Some("DIGITALOCEAN-ASN".to_string()),
            request_count: 10,
            rejected_count: 10,
            worst_outcome: "Rejected".to_string(),
            attack_kinds: vec!["sql-injection".to_string()],
            target_count: 3,
            first_seen: "2026-10-20T09:00:00.000Z".to_string(),
            last_seen: "2026-10-20T10:00:00.000Z".to_string(),
            ..AttackCampaign::default()
        },
        AttackCampaign {
            source_ip: "203.0.113.11".to_string(),
            asn: Some("AS14061".to_string()),
            asn_name: Some("DIGITALOCEAN-ASN".to_string()),
            request_count: 5,
            reached_database_count: 1,
            worst_outcome: "Reached Database".to_string(),
            attack_kinds: vec!["path-traversal".to_string()],
            target_count: 7,
            first_seen: "2026-10-20T08:00:00.000Z".to_string(),
            last_seen: "2026-10-20T11:00:00.000Z".to_string(),
            ..AttackCampaign::default()
        },
        AttackCampaign {
            source_ip: "198.51.100.5".to_string(),
            request_count: 50,
            rejected_count: 50,
            worst_outcome: "Rejected".to_string(),
            first_seen: "2026-10-20T10:00:00.000Z".to_string(),
            last_seen: "2026-10-20T10:30:00.000Z".to_string(),
            ..AttackCampaign::default()
        },
        AttackCampaign {
            source_ip: String::new(),
            request_count: 100,
            rejected_count: 100,
            worst_outcome: "Rejected".to_string(),
            hidden_address_count: Some(100),
            ..AttackCampaign::default()
        },
    ];

    let networks = group_attack_campaigns_by_network(&campaigns);
    assert_eq!(networks.len(), 3);
    // Reached Database ASN sorts first.
    assert_eq!(networks[0].network, "AS14061");
    assert_eq!(networks[0].kind, "Asn");
    assert_eq!(networks[0].asn_name.as_deref(), Some("DIGITALOCEAN-ASN"));
    assert_eq!(networks[0].address_count, 2);
    assert_eq!(networks[0].request_count, 15);
    assert_eq!(networks[0].target_count, 7);
    assert_eq!(networks[0].ranges.len(), 1);
    assert_eq!(networks[0].ranges[0].range, "203.0.113.0/24");
    assert_eq!(networks[0].first_seen, "2026-10-20T08:00:00.000Z");
    assert_eq!(networks[0].last_seen, "2026-10-20T11:00:00.000Z");

    // Hidden-address row has 100 requests vs 50 for 198.51.100.0/24 (both Rejected).
    assert_eq!(networks[1].network, "");
    assert_eq!(networks[1].hidden_address_count, Some(100));
    assert_eq!(networks[2].network, "198.51.100.0/24");
    assert_eq!(networks[2].kind, "Range");
}

#[test]
fn find_campaign_row_block_matches_range_and_asn_fallback() {
    let blocks = vec![
        ActiveBlockRow {
            value: "203.0.113.0/24".to_string(),
            action: "Block".to_string(),
            reach: Some("Edge".to_string()),
            expires_at: None,
        },
        ActiveBlockRow {
            value: "AS14061".to_string(),
            action: "Challenge".to_string(),
            reach: Some("Edge".to_string()),
            expires_at: Some("2026-10-21T00:00:00.000Z".to_string()),
        },
    ];
    let by_range = find_campaign_row_block("203.0.113.42", Some("AS14061"), &blocks);
    assert_eq!(
        by_range.as_ref().map(|b| (b.value.as_str(), b.action)),
        Some(("203.0.113.0/24", "Block"))
    );
    let by_asn = find_campaign_row_block("198.51.100.9", Some("AS14061"), &blocks);
    assert_eq!(
        by_asn.as_ref().map(|b| (b.value.as_str(), b.action)),
        Some(("AS14061", "Challenge"))
    );
}
