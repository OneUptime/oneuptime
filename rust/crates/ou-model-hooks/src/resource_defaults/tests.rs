use super::*;

#[test]
fn test_domain_detection_matches_rfc_reserved_names() {
    assert!(is_test_domain("acme.test"));
    assert!(is_test_domain("sub.example.com"));
    assert!(is_test_domain("example.org."));
    assert!(is_test_domain("foo.localhost"));
    assert!(!is_test_domain("oneuptime.com"));
    assert!(!is_test_domain("notexample.com"));
}

#[test]
fn custom_field_variable_key_generation_and_deduplication() {
    assert_eq!(
        make_custom_field_variable_key("Terraform E2E Incident Field"),
        "terraform_e2e_incident_field"
    );
    assert_eq!(
        make_custom_field_variable_key("  ---Expected / Resolution!  "),
        "expected_resolution"
    );
    assert_eq!(make_custom_field_variable_key("!!!"), "field");

    let mut existing = HashSet::new();
    existing.insert("severity_note".to_string());
    existing.insert("severity_note_2".to_string());
    assert_eq!(
        make_unique_variable_key("severity_note", &existing),
        "severity_note_3"
    );
}

#[test]
fn format_number_with_prefix_handles_custom_and_default_prefixes() {
    assert_eq!(format_number_with_prefix(None, 7), "#7");
    assert_eq!(format_number_with_prefix(Some("  "), 7), "#7");
    assert_eq!(format_number_with_prefix(Some("MAINT-"), 7), "MAINT-7");
}

#[test]
fn custom_domain_subdomain_normalization_and_validation() {
    assert_eq!(
        normalize_and_validate_subdomain(Some("  Status "), CustomDomainTableKind::StatusPage)
            .ok()
            .as_deref(),
        Some("status")
    );
    assert_eq!(
        normalize_and_validate_subdomain(Some("@"), CustomDomainTableKind::StatusPage)
            .ok()
            .as_deref(),
        Some("")
    );
    assert_eq!(
        normalize_and_validate_subdomain(None, CustomDomainTableKind::Dashboard)
            .ok()
            .as_deref(),
        Some("")
    );
    assert_eq!(
        normalize_and_validate_subdomain(Some("sub.status-1"), CustomDomainTableKind::StatusPage)
            .ok()
            .as_deref(),
        Some("sub.status-1")
    );
    assert!(normalize_and_validate_subdomain(
        Some("169.254.169.254/latest/meta-data/#"),
        CustomDomainTableKind::StatusPage
    )
    .is_err());
    assert!(
        normalize_and_validate_subdomain(Some("-bad"), CustomDomainTableKind::StatusPage).is_err()
    );
}

#[test]
fn selected_probe_ids_from_misc_data_handles_shapes_and_empty_array() {
    let empty_map = Map::new();
    assert_eq!(selected_probe_ids_from_misc_data(&empty_map), None);

    let mut non_array = Map::new();
    non_array.insert("probes".to_string(), json!("p1"));
    assert_eq!(selected_probe_ids_from_misc_data(&non_array), None);

    let mut explicit_empty = Map::new();
    explicit_empty.insert("probes".to_string(), json!([]));
    assert_eq!(
        selected_probe_ids_from_misc_data(&explicit_empty),
        Some(Vec::new())
    );

    let mut mixed = Map::new();
    mixed.insert(
        "probes".to_string(),
        json!([
            "  p1  ",
            { "value": "p2" },
            { "_type": "ObjectID", "value": "P1" },
            { "_id": "p3" },
            "",
            null,
            "p2"
        ]),
    );
    assert_eq!(
        selected_probe_ids_from_misc_data(&mixed),
        Some(vec!["p1".to_string(), "p2".to_string(), "p3".to_string()])
    );
}

#[test]
fn gone_global_probe_requires_disconnected_and_over_24h_stale() {
    let now = Utc::now();
    let stale = (now - ChronoDuration::hours(25)).to_rfc3339();
    let recent = (now - ChronoDuration::hours(23)).to_rfc3339();

    let make = |status: &str, last_alive: Option<String>| {
        let mut row = PgRow::new();
        row.insert("connectionStatus".to_string(), json!(status));
        if let Some(ts) = last_alive {
            row.insert("lastAlive".to_string(), json!(ts));
        }
        row
    };

    assert!(is_gone_global_probe(
        &make("disconnected", Some(stale.clone())),
        now
    ));
    assert!(is_gone_global_probe(
        &make("Disconnected", Some(stale.clone())),
        now
    ));
    assert!(!is_gone_global_probe(
        &make("disconnected", Some(recent)),
        now
    ));
    assert!(!is_gone_global_probe(&make("disconnected", None), now));
    assert!(!is_gone_global_probe(&make("connected", Some(stale)), now));
}

#[test]
fn slo_recommended_burn_rate_rules_match_sre_workbook_for_windows() {
    let thirty_day = compute_slo_recommended_burn_rate_rules(Some("Rolling"), Some(30.0));
    assert_eq!(thirty_day[0].name, "Fast burn");
    assert_eq!(thirty_day[0].burn_rate_threshold, 14.4);
    assert_eq!(thirty_day[0].long_window_in_minutes, 60);
    assert_eq!(thirty_day[0].short_window_in_minutes, 5);
    assert_eq!(thirty_day[0].refire_suppression_minutes, None);
    assert!(!thirty_day[0].is_least_severe);

    assert_eq!(thirty_day[1].name, "Slow burn");
    assert_eq!(thirty_day[1].burn_rate_threshold, 6.0);
    assert_eq!(thirty_day[1].long_window_in_minutes, 360);
    assert_eq!(thirty_day[1].short_window_in_minutes, 30);
    assert_eq!(thirty_day[1].refire_suppression_minutes, None);
    assert!(!thirty_day[1].is_least_severe);

    assert_eq!(thirty_day[2].name, "Slow leak");
    assert_eq!(thirty_day[2].burn_rate_threshold, 1.0);
    assert_eq!(thirty_day[2].long_window_in_minutes, 4320);
    assert_eq!(thirty_day[2].short_window_in_minutes, 360);
    assert_eq!(thirty_day[2].refire_suppression_minutes, Some(1440));
    assert!(thirty_day[2].is_least_severe);

    let seven_day = compute_slo_recommended_burn_rate_rules(Some("Rolling"), Some(7.0));
    assert_eq!(seven_day[2].burn_rate_threshold, 1.0);
    assert_eq!(seven_day[2].long_window_in_minutes, 1008);
    assert_eq!(seven_day[2].short_window_in_minutes, 84);
    assert_eq!(seven_day[2].refire_suppression_minutes, Some(1008));

    let ninety_day = compute_slo_recommended_burn_rate_rules(Some("Rolling"), Some(90.0));
    assert_eq!(ninety_day[2].burn_rate_threshold, 3.0);
    assert_eq!(ninety_day[2].long_window_in_minutes, 4320);
    assert_eq!(ninety_day[2].short_window_in_minutes, 360);
    assert_eq!(ninety_day[2].refire_suppression_minutes, Some(1440));

    let cal = compute_slo_recommended_burn_rate_rules(Some("Calendar Month"), Some(7.0));
    assert_eq!(cal, thirty_day);
    let cal_compact = compute_slo_recommended_burn_rate_rules(Some("CalendarMonth"), Some(7.0));
    assert_eq!(cal_compact, thirty_day);
}

#[test]
fn pick_recommended_alert_severities_selects_most_and_least_severe() {
    let make = |id: &str, order: Option<i64>| {
        let mut row = PgRow::new();
        row.insert("_id".to_string(), json!(id));
        if let Some(o) = order {
            row.insert("order".to_string(), json!(o));
        }
        row
    };

    assert_eq!(pick_recommended_alert_severities(&[]), (None, None));
    assert_eq!(
        pick_recommended_alert_severities(&[
            make("s3", Some(3)),
            make("s1", Some(1)),
            make("s2", Some(2)),
        ]),
        (Some("s1".to_string()), Some("s3".to_string()))
    );
    assert_eq!(
        pick_recommended_alert_severities(&[make("s-unord", None), make("s1", Some(1))]),
        (Some("s1".to_string()), Some("s1".to_string()))
    );
    assert_eq!(
        pick_recommended_alert_severities(&[make("u1", None), make("u2", None)]),
        (Some("u1".to_string()), Some("u1".to_string()))
    );
}

#[test]
fn slo_numeric_coercion_and_bounds() {
    assert_eq!(
        validate_slo_target_percentage(Some(&json!(" 99.95 "))).ok(),
        Some(json!(99.95))
    );
    assert!(validate_slo_target_percentage(Some(&json!(100))).is_err());
    assert!(validate_slo_target_percentage(Some(&json!(0))).is_err());
    assert!(validate_slo_target_percentage(None).is_err());

    assert_eq!(validate_slo_window_days(&json!("30")).ok(), Some(30));
    assert!(validate_slo_window_days(&json!(30.5)).is_err());
    assert!(validate_slo_window_days(&json!(367)).is_err());

    assert_eq!(validate_slo_at_risk_threshold(&json!("25")).ok(), Some(25));
    assert!(validate_slo_at_risk_threshold(&json!(-1)).is_err());
    assert!(validate_slo_at_risk_threshold(&json!(101)).is_err());

    assert_eq!(
        validate_slo_latency_threshold(&json!("250")).ok(),
        Some(250)
    );
    assert!(validate_slo_latency_threshold(&json!(0)).is_err());
    assert!(validate_slo_latency_threshold(&json!(3_600_001)).is_err());
}

#[test]
fn monitor_secret_access_create_and_update_clear_unused_lists() {
    let mut create_default = PgRow::new();
    create_default.insert("monitors".to_string(), json!(["m1"]));
    create_default.insert("labels".to_string(), json!(["l1"]));
    assert!(apply_monitor_access_create(&mut create_default).is_ok());
    assert_eq!(create_default["monitorAccess"], json!("Specific Monitors"));
    assert!(create_default.contains_key("monitors"));
    assert!(!create_default.contains_key("labels"));

    let mut create_all = PgRow::new();
    create_all.insert("monitorAccess".to_string(), json!("All Monitors"));
    create_all.insert("monitors".to_string(), json!(["m1"]));
    create_all.insert("labels".to_string(), json!(["l1"]));
    assert!(apply_monitor_access_create(&mut create_all).is_ok());
    assert!(!create_all.contains_key("monitors"));
    assert!(!create_all.contains_key("labels"));

    let mut bad = PgRow::new();
    bad.insert("monitorAccess".to_string(), json!("Invalid"));
    assert_eq!(
        apply_monitor_access_create(&mut bad),
        Err(DbError::BadData(INVALID_MONITOR_ACCESS_MESSAGE.to_string()))
    );

    let mut upd_labels = PgRow::new();
    upd_labels.insert("monitorAccess".to_string(), json!("Monitors With Labels"));
    assert!(apply_monitor_access_update(&mut upd_labels).is_ok());
    assert_eq!(upd_labels.get("monitors"), Some(&json!([])));
    assert!(!upd_labels.contains_key("labels"));

    let mut upd_without_access = PgRow::new();
    upd_without_access.insert("name".to_string(), json!("Renamed"));
    assert!(apply_monitor_access_update(&mut upd_without_access).is_ok());
    assert!(!upd_without_access.contains_key("monitors"));
    assert!(!upd_without_access.contains_key("labels"));
}

#[test]
fn telemetry_ingestion_key_validators_match_node_rules() {
    assert_eq!(
        resolve_ingestion_key_type_for_create(None).ok(),
        Some("Server")
    );
    assert_eq!(
        resolve_ingestion_key_type_for_create(Some(&json!("Mobile"))).ok(),
        Some("Mobile")
    );
    assert!(resolve_ingestion_key_type_for_create(Some(&json!("Desktop"))).is_err());

    assert_eq!(
        validate_allowed_origins(Some(&json!([
            " HTTPS://App.Example.COM/ ",
            "https://app.example.com",
            "https://*.example.com:8443",
            "app://com.example.checkout",
            "   "
        ])))
        .ok(),
        Some(vec![
            "https://app.example.com".to_string(),
            "https://*.example.com:8443".to_string(),
            "app://com.example.checkout".to_string(),
        ])
    );
    for bad_origin in [
        "app.example.com",
        "ftp://example.com",
        "https://example.com/path",
        "https://*",
        "https://a.*.example.com",
        "https://example.com:0",
        "https://example.com:70000",
        "app://*.example.com",
        "app://singlelabel",
    ] {
        assert!(
            validate_origin_pattern(bad_origin).is_err(),
            "expected error for {bad_origin}"
        );
    }

    assert_eq!(
        validate_pinned_service_name(Some(&json!("  checkout-ios  "))).ok(),
        Some(Some("checkout-ios".to_string()))
    );
    assert_eq!(
        validate_pinned_service_name(Some(&json!("   "))).ok(),
        Some(None)
    );
    assert!(validate_pinned_service_name(Some(&json!("a".repeat(101)))).is_err());

    assert_eq!(
        validate_requests_per_minute_limit(Some(&json!(""))).ok(),
        Some(None)
    );
    assert_eq!(
        validate_requests_per_minute_limit(Some(&json!("500"))).ok(),
        Some(Some(500))
    );
    assert!(validate_requests_per_minute_limit(Some(&json!(0))).is_err());
    assert!(validate_requests_per_minute_limit(Some(&json!(12.5))).is_err());

    assert_eq!(validate_expires_at(Some(&json!(""))).ok(), Some(None));
    assert!(validate_expires_at(Some(&json!("not-a-date"))).is_err());
    assert!(validate_expires_at(Some(&json!("2020-01-01T00:00:00Z"))).is_err());
    let future = (Utc::now() + ChronoDuration::hours(24)).to_rfc3339();
    assert!(validate_expires_at(Some(&json!(future))).is_ok());
}

#[test]
fn custom_role_delete_workflows_message_matches_node_grammar() {
    let single = custom_role_delete_workflows_message(
        &["Deployer".to_string()],
        &["Nightly Release".to_string()],
        1,
    );
    assert!(
        single.starts_with(
            "The workflow \"Nightly Release\" runs as the custom role \"Deployer\". Deleting the role would stop it until someone changes what it runs as,"
        ),
        "unexpected single message: {single}"
    );

    let pair = custom_role_delete_workflows_message(
        &["Deployer".to_string()],
        &["First".to_string(), "Second".to_string()],
        2,
    );
    assert!(
        pair.starts_with(
            "The workflows \"First\" and \"Second\" run as the custom role \"Deployer\". Deleting the role would stop them"
        ),
        "unexpected pair message: {pair}"
    );

    let truncated = custom_role_delete_workflows_message(
        &["Role A".to_string(), "Role B".to_string()],
        &[
            "W1".to_string(),
            "W2".to_string(),
            "W3".to_string(),
            "W4".to_string(),
            "W5".to_string(),
            "W6".to_string(),
        ],
        6,
    );
    assert!(
        truncated.starts_with(
            "The workflows \"W1\", \"W2\", \"W3\", \"W4\", \"W5\" and 1 more run as the custom roles being deleted. Deleting them would stop them"
        ),
        "unexpected truncated message: {truncated}"
    );

    let unnamed_one = custom_role_delete_workflows_message(&[], &[], 1);
    assert!(unnamed_one.starts_with("A workflow runs as this custom role."));

    let unnamed_many = custom_role_delete_workflows_message(&[], &[], 3);
    assert!(unnamed_many.starts_with("3 workflows run as this custom role."));
}

#[test]
fn status_page_write_validation_checks_session_theme_visual_and_domains() {
    let mut ok_row = PgRow::new();
    ok_row.insert("privateUserSessionLengthInHours".to_string(), json!(24));
    ok_row.insert("theme".to_string(), json!("Dark"));
    ok_row.insert("visualTheme".to_string(), json!("Compact"));
    ok_row.insert(
        "allowedSubscriberEmailDomains".to_string(),
        json!("@Acme.COM\n sub.example.org , acme.com \n"),
    );
    assert!(validate_status_page_write(&mut ok_row).is_ok());
    assert_eq!(
        ok_row["allowedSubscriberEmailDomains"],
        json!("acme.com\nsub.example.org")
    );

    let mut blank_domains = PgRow::new();
    blank_domains.insert("allowedSubscriberEmailDomains".to_string(), json!("  \n "));
    assert!(validate_status_page_write(&mut blank_domains).is_ok());
    assert_eq!(blank_domains["allowedSubscriberEmailDomains"], Value::Null);

    for bad_session in [json!(0), json!(8761), json!("24"), json!(12.5), json!(true)] {
        let mut row = PgRow::new();
        row.insert("privateUserSessionLengthInHours".to_string(), bad_session);
        assert!(validate_status_page_write(&mut row).is_err());
    }

    let mut bad_theme = PgRow::new();
    bad_theme.insert("theme".to_string(), json!("Sepia"));
    assert!(validate_status_page_write(&mut bad_theme).is_err());

    let mut bad_visual = PgRow::new();
    bad_visual.insert("visualTheme".to_string(), json!("Classic"));
    assert!(validate_status_page_write(&mut bad_visual).is_err());

    let mut bad_domain = PgRow::new();
    bad_domain.insert(
        "allowedSubscriberEmailDomains".to_string(),
        json!("not-a-domain"),
    );
    assert!(validate_status_page_write(&mut bad_domain).is_err());
}

#[test]
fn status_page_resource_target_validation_enforces_exclusive_target() {
    let mut neither = PgRow::new();
    assert_eq!(
        validate_status_page_resource_targets_on_create(&mut neither),
        Err(DbError::BadData(
            STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE.to_string()
        ))
    );

    let mut both = PgRow::new();
    both.insert("monitorId".to_string(), json!("m-1"));
    both.insert("monitorGroupId".to_string(), json!("mg-1"));
    assert_eq!(
        validate_status_page_resource_targets_on_create(&mut both),
        Err(DbError::BadData(
            STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE.to_string()
        ))
    );

    let mut rel_only = PgRow::new();
    rel_only.insert("monitor".to_string(), json!({ "_id": "m-2" }));
    assert_eq!(
        validate_status_page_resource_targets_on_create(&mut rel_only),
        Ok((Some("m-2".to_string()), None))
    );
    assert_eq!(rel_only["monitorId"], json!("m-2"));

    let mut mismatch = PgRow::new();
    mismatch.insert("monitorId".to_string(), json!("m-1"));
    mismatch.insert("monitor".to_string(), json!({ "_id": "m-2" }));
    assert!(validate_status_page_resource_targets_on_create(&mut mismatch).is_err());
}

#[test]
fn status_page_group_aggregation_cycle_and_depth_validation() {
    let mut valid = PgRow::new();
    valid.insert("statusAggregation".to_string(), json!("Threshold"));
    valid.insert("offlineThresholdPercent".to_string(), json!(50));
    assert!(validate_status_page_group_aggregation(&valid).is_ok());

    let mut bad_agg = PgRow::new();
    bad_agg.insert("statusAggregation".to_string(), json!("Median"));
    assert!(validate_status_page_group_aggregation(&bad_agg).is_err());

    for bad_thresh in [json!(0), json!(101), json!(50.5), json!(true), json!("")] {
        let mut row = PgRow::new();
        row.insert("offlineThresholdPercent".to_string(), bad_thresh);
        assert!(validate_status_page_group_aggregation(&row).is_err());
    }

    // Self-parent refused.
    let pairs = vec![
        ("g1".to_string(), None),
        ("g2".to_string(), Some("g1".to_string())),
        ("g3".to_string(), Some("g2".to_string())),
    ];
    assert!(validate_group_parent_chain(Some("g1"), "g1", &pairs).is_err());
    // Moving g1 under its own descendant g3 creates a cycle and is refused.
    assert!(validate_group_parent_chain(Some("g1"), "g3", &pairs).is_err());
    // Valid nesting under g3 for a new group is allowed.
    assert!(validate_group_parent_chain(None, "g3", &pairs).is_ok());

    // Depth limit: chain of 9 levels (g0..g8) + placing new child under g8 = depth 9 < 10 ok,
    // chain of 10 levels (g0..g9) + placing new child under g9 = depth 10 >= 10 refused.
    let deep_chain: Vec<(String, Option<String>)> = (0..10)
        .map(|i| {
            (
                format!("g{i}"),
                if i == 0 {
                    None
                } else {
                    Some(format!("g{}", i - 1))
                },
            )
        })
        .collect();
    assert!(validate_group_parent_chain(None, "g8", &deep_chain).is_ok());
    assert!(validate_group_parent_chain(None, "g9", &deep_chain).is_err());
    // Moving a 2-node subtree (x -> y) under g8 exceeds max depth (9 + 1 >= 10).
    let mut with_subtree = deep_chain;
    with_subtree.push(("x".to_string(), None));
    with_subtree.push(("y".to_string(), Some("x".to_string())));
    assert!(validate_group_parent_chain(Some("x"), "g8", &with_subtree).is_err());
}

#[test]
fn private_user_email_normalization_and_password_rule() {
    let mut row = PgRow::new();
    row.insert(
        "email".to_string(),
        json!({ "_type": "Email", "value": "  Alice.Admin@Example.COM  " }),
    );
    assert_eq!(
        normalize_private_user_email(&mut row),
        Ok(Some("alice.admin@example.com".to_string()))
    );
    assert_eq!(row["email"], json!("alice.admin@example.com"));

    let mut bad_email = PgRow::new();
    bad_email.insert("email".to_string(), json!("not-an-email"));
    assert!(normalize_private_user_email(&mut bad_email).is_err());

    // NewPasswordRule checks:
    assert!(validate_new_password(Some(&json!("short"))).is_err());
    assert!(validate_new_password(Some(&json!("               "))).is_err());
    assert!(validate_new_password(Some(&json!("aaaaaaaaaaaaaaaa"))).is_err());
    assert!(validate_new_password(Some(&json!("abcdefghijklmnop"))).is_err());
    assert!(validate_new_password(Some(&json!("correct-horse-battery-staple"))).is_ok());
    // Already-hashed passwords pass untouched.
    assert!(validate_new_password(Some(&json!("scrypt$N=16384,r=8,p=1$abcd"))).is_ok());
    assert!(validate_new_password(Some(&json!({ "isHashed": true, "value": "abc" }))).is_ok());
}

#[test]
fn subscriber_hook_language_matches_node_18_reader_languages() {
    for (input, expected) in [
        ("en-US", Some("en")),
        ("de-AT", Some("de")),
        ("da", Some("da")),
        ("nb-NO", Some("no")),
        ("nn", Some("no")),
        ("fa-IR", Some("fa")),
        ("zh", Some("zh-CN")),
        ("zh-Hans-CN", Some("zh-CN")),
        ("zh-TW", Some("zh-TW")),
        ("zh-Hant-HK", Some("zh-TW")),
        ("   ", None),
    ] {
        assert_eq!(
            normalize_subscriber_hook_language(Some(&json!(input))).ok(),
            Some(expected.map(str::to_string)),
            "input={input}"
        );
    }
    for bad in ["pl", "tr", "vi", "xx"] {
        assert!(
            normalize_subscriber_hook_language(Some(&json!(bad))).is_err(),
            "expected refusal for {bad}"
        );
    }
}

#[test]
fn status_page_send_next_report_by_computes_future_schedule() {
    let now = DateTime::parse_from_rfc3339("2026-06-15T10:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|_| Utc::now());
    // Future start time is kept directly.
    let future_start = DateTime::parse_from_rfc3339("2026-06-20T08:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .ok();
    let next_future = compute_status_page_send_next_report_by(
        future_start,
        Some(&json!({ "intervalType": "Week", "intervalCount": 1 })),
        Some("UTC"),
        now,
    );
    assert_eq!(Some(next_future), future_start);

    // Past start time advances by calendar interval strictly past `now`.
    let past_start = DateTime::parse_from_rfc3339("2026-06-01T08:00:00Z")
        .map(|d| d.with_timezone(&Utc))
        .ok();
    let next_weekly = compute_status_page_send_next_report_by(
        past_start,
        Some(&json!({ "intervalType": "Week", "intervalCount": 1 })),
        Some("UTC"),
        now,
    );
    assert_eq!(
        next_weekly.to_rfc3339_opts(SecondsFormat::Secs, true),
        "2026-06-22T08:00:00Z"
    );
}

#[tokio::test]
async fn live_pg_subscriber_notification_and_status_page_report_hooks(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let mut registry = PgHookRegistry::new();
    registry.register("StatusPage", Arc::new(StatusPageHooks::new(false)))?;
    register_subscriber_notification_hooks(&mut registry)?;

    let cfg = ou_db_pg::PgServiceConfig {
        hooks: registry,
        ..ou_db_pg::PgServiceConfig::default()
    };
    let svc = ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    );

    let project_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'ModelHooks SubNotif', $2)"#,
    )
    .bind(project_id)
    .bind(format!("mh-sub-{}", project_id.simple()))
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version")
           VALUES ($1, $2, 'Investigating', 'investigating', '#ef4444', 1, true, 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, $2, 'Major', 'major', '#ef4444', 1, 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    drop(conn);

    // 1. Incident postmortem publication transition + renotify + resend-to-all-pages
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId",
               "isVisibleOnStatusPage", "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated",
               "subscriberNotificationStatusOnIncidentCreated", "statusPagesNotifiedOnCreation",
               "showPostmortemOnStatusPage", "subscriberNotificationStatusOnPostmortemPublished",
               "version"
           ) VALUES (
               $1, $2, 'DB Outage', $3, $4, $5,
               false, true,
               'Skipped', '["sp-1"]'::jsonb,
               false, 'Skipped',
               1
           )"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;

    let inc_table = find_table("Incident").ok_or("Incident table")?;
    let mut inc_q = Map::new();
    inc_q.insert("_id".to_string(), json!(incident_id.to_string()));

    // Publish postmortem (showPostmortemOnStatusPage: true + postmortemNote) -> Pending
    let mut pm_data = Map::new();
    pm_data.insert("showPostmortemOnStatusPage".to_string(), json!(true));
    pm_data.insert(
        "postmortemNote".to_string(),
        json!("Root cause: expired cert."),
    );
    svc.update_by(
        inc_table,
        UpdateBy::new(inc_q.clone(), pm_data, root_props()),
    )
    .await?;
    let pm_status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnPostmortemPublished" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pm_status, "Pending");

    // Hidden -> shown with miscDataProps.notifySubscribersOfIncidentCreatedOnPublish -> Pending
    let mut show_data = Map::new();
    show_data.insert("isVisibleOnStatusPage".to_string(), json!(true));
    let mut show_upd = UpdateBy::new(inc_q.clone(), show_data, root_props());
    show_upd
        .misc_data_props
        .insert(INCIDENT_RENOTIFY_ON_PUBLISH_KEY.to_string(), json!(true));
    svc.update_by(inc_table, show_upd).await?;
    let created_status: String = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnIncidentCreated" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_status, "Pending");

    // Resend to all pages while InProgress -> refused!
    sqlx::query(
        r#"UPDATE "Incident" SET "subscriberNotificationStatusOnIncidentCreated" = 'InProgress' WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let mut resend_blocked = UpdateBy::new(inc_q.clone(), Map::new(), root_props());
    resend_blocked
        .misc_data_props
        .insert(INCIDENT_RESEND_TO_ALL_PAGES_KEY.to_string(), json!(true));
    let err = svc.update_by(inc_table, resend_blocked).await;
    assert!(err.is_err(), "resend while InProgress must be refused");

    // Resend to all pages after Success -> Pending + clears statusPagesNotifiedOnCreation to []
    sqlx::query(
        r#"UPDATE "Incident" SET "subscriberNotificationStatusOnIncidentCreated" = 'Success', "statusPagesNotifiedOnCreation" = '["sp-1"]'::jsonb WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let mut resend_ok = UpdateBy::new(inc_q, Map::new(), root_props());
    resend_ok
        .misc_data_props
        .insert(INCIDENT_RESEND_TO_ALL_PAGES_KEY.to_string(), json!(true));
    svc.update_by(inc_table, resend_ok).await?;
    let (st_after, pages_after): (String, Option<Value>) = sqlx::query_as(
        r#"SELECT "subscriberNotificationStatusOnIncidentCreated", "statusPagesNotifiedOnCreation" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(st_after, "Pending");
    assert_eq!(pages_after, Some(json!([])));

    // 2. StatusPageAnnouncement & IncidentPublicNote update -> sets subscriberNotificationStatusOn*Updated = Pending
    let ann_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" ("_id", "projectId", "title", "description", "showAnnouncementAt", "version")
           VALUES ($1, $2, 'Maintenance', 'Initial', NOW(), 1)"#,
    )
    .bind(ann_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let ann_table = find_table("StatusPageAnnouncement").ok_or("StatusPageAnnouncement table")?;
    let mut ann_q = Map::new();
    ann_q.insert("_id".to_string(), json!(ann_id.to_string()));
    let mut ann_d = Map::new();
    ann_d.insert("description".to_string(), json!("Updated description"));
    let mut ann_upd = UpdateBy::new(ann_q, ann_d, root_props());
    ann_upd
        .misc_data_props
        .insert(SUBSCRIBER_UPDATE_NOTIFY_KEY.to_string(), json!(true));
    svc.update_by(ann_table, ann_upd).await?;
    let ann_upd_st: Option<String> = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnAnnouncementUpdated" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
    )
    .bind(ann_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ann_upd_st.as_deref(), Some("Pending"));

    let note_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentPublicNote" ("_id", "projectId", "incidentId", "note", "version")
           VALUES ($1, $2, $3, 'Initial note', 1)"#,
    )
    .bind(note_id)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    let note_table = find_table("IncidentPublicNote").ok_or("IncidentPublicNote table")?;
    let mut note_q = Map::new();
    note_q.insert("_id".to_string(), json!(note_id.to_string()));
    let mut note_d = Map::new();
    note_d.insert("note".to_string(), json!("Corrected ETA"));
    note_d.insert(
        SHOULD_SEND_SUBSCRIBER_NOTIFICATION_KEY.to_string(),
        json!(true),
    );
    svc.update_by(note_table, UpdateBy::new(note_q, note_d, root_props()))
        .await?;
    let note_upd_st: Option<String> = sqlx::query_scalar(
        r#"SELECT "subscriberNotificationStatusOnNoteUpdated" FROM "IncidentPublicNote" WHERE "_id" = $1"#,
    )
    .bind(note_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(note_upd_st.as_deref(), Some("Pending"));

    // 3. StatusPage create & update compute sendNextReportBy and clear when disabled
    let sp_table = find_table("StatusPage").ok_or("StatusPage table")?;
    let mut sp_data = Map::new();
    sp_data.insert("projectId".to_string(), json!(project_id.to_string()));
    sp_data.insert("name".to_string(), json!("Public Status"));
    sp_data.insert("isReportEnabled".to_string(), json!(true));
    sp_data.insert(
        "reportStartDateTime".to_string(),
        json!("2030-01-15T09:00:00.000Z"),
    );
    sp_data.insert(
        "reportRecurringInterval".to_string(),
        json!({ "intervalType": "Week", "intervalCount": 1 }),
    );
    let created_sp = svc
        .create_with(sp_table, CreateBy::new(sp_data, root_props()))
        .await?
        .record;
    let sp_id = created_sp
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("created status page _id")?;
    let sp_next: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1::uuid"#)
            .bind(&sp_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        sp_next.map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true)),
        Some("2030-01-15T09:00:00Z".to_string())
    );

    // Disable reports -> clears sendNextReportBy to NULL
    let mut sp_q = Map::new();
    sp_q.insert("_id".to_string(), json!(sp_id));
    let mut sp_off = Map::new();
    sp_off.insert("isReportEnabled".to_string(), json!(false));
    svc.update_by(sp_table, UpdateBy::new(sp_q, sp_off, root_props()))
        .await?;
    let sp_next_off: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1::uuid"#)
            .bind(&sp_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sp_next_off, None);

    Ok(())
}
/// What the subscriber and report hooks keep between their stages is theirs alone: a write
/// whose own misc data carries their keys changes what its data names, and nothing else.
#[tokio::test]
async fn live_pg_hook_state_keys_are_written_by_the_hooks_never_the_request(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut registry = PgHookRegistry::new();
    registry.register("StatusPage", Arc::new(StatusPageHooks::new(false)))?;
    register_subscriber_notification_hooks(&mut registry)?;
    let svc = ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig {
            hooks: registry,
            ..ou_db_pg::PgServiceConfig::default()
        },
    );
    let (project_id, state_id, severity_id, incident_id, ann_id) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
           VALUES ($1, NOW(), NOW(), 1, 'ModelHooks State Keys', $2)"#,
    )
    .bind(project_id)
    .bind(format!("mh-keys-{}", project_id.simple()))
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "version")
           VALUES ($1, $2, 'Investigating', 'investigating', '#ef4444', 1, true, 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version")
           VALUES ($1, $2, 'Major', 'major', '#ef4444', 1, 1)"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    drop(conn);
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId",
               "subscriberNotificationStatusOnIncidentCreated", "version"
           ) VALUES ($1, $2, 'DB Outage', $3, $4, $5, 'Skipped', 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageAnnouncement" ("_id", "projectId", "title", "description", "showAnnouncementAt", "version")
           VALUES ($1, $2, 'Maintenance', 'Initial', NOW(), 1)"#,
    )
    .bind(ann_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let by_id = |id: String| {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(id));
        query
    };
    let only = |key: &str, value: Value| {
        let mut map = Map::new();
        map.insert(key.to_string(), value);
        map
    };

    // An incident's title changed, with the subscriber hook's key in the write's misc data.
    let inc_table = find_table("Incident").ok_or("Incident table")?;
    let mut renamed = UpdateBy::new(
        by_id(incident_id.to_string()),
        only("title", json!("DB Outage (EU)")),
        root_props(),
    );
    renamed.misc_data_props = only(
        INCIDENT_SUBSCRIBER_UPDATE_CARRY_KEY,
        json!({"description": "Planted", "subscriberNotificationStatusOnIncidentCreated": "Pending"}),
    );
    assert_eq!(svc.update_by(inc_table, renamed).await?, 1);
    let (title, description, status): (String, Option<String>, Option<String>) =
        sqlx::query_as(
            r#"SELECT "title", "description", "subscriberNotificationStatusOnIncidentCreated" FROM "Incident" WHERE "_id" = $1"#,
        )
        .bind(incident_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        (title.as_str(), description, status.as_deref()),
        ("DB Outage (EU)", None, Some("Skipped"))
    );

    // An announcement's description changed, with the update notification's key.
    let ann_table = find_table("StatusPageAnnouncement").ok_or("StatusPageAnnouncement table")?;
    let mut described = UpdateBy::new(
        by_id(ann_id.to_string()),
        only("description", json!("Updated")),
        root_props(),
    );
    described.misc_data_props = only(
        SUBSCRIBER_UPDATE_CARRY_KEY,
        json!({"title": "Planted", "subscriberNotificationStatusOnAnnouncementUpdated": "Pending"}),
    );
    assert_eq!(svc.update_by(ann_table, described).await?, 1);
    let (ann_title, ann_description, ann_status): (String, String, Option<String>) =
        sqlx::query_as(
            r#"SELECT "title", "description", "subscriberNotificationStatusOnAnnouncementUpdated" FROM "StatusPageAnnouncement" WHERE "_id" = $1"#,
        )
        .bind(ann_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        (ann_title.as_str(), ann_description.as_str(), ann_status),
        ("Maintenance", "Updated", None)
    );

    // A status page without reports, made and renamed with the report hook's key.
    let sp_table = find_table("StatusPage").ok_or("StatusPage table")?;
    let planted_report = only(
        STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY,
        json!("2001-01-01T00:00:00.000Z"),
    );
    let mut sp_data = only("projectId", json!(project_id.to_string()));
    sp_data.insert("name".to_string(), json!("Public Status"));
    let mut made = CreateBy::new(sp_data, root_props());
    made.misc_data_props = planted_report.clone();
    let sp_id = svc
        .create_with(sp_table, made)
        .await?
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("created status page _id")?;
    let mut sp_renamed = UpdateBy::new(
        by_id(sp_id.clone()),
        only("name", json!("Status")),
        root_props(),
    );
    sp_renamed.misc_data_props = planted_report;
    assert_eq!(svc.update_by(sp_table, sp_renamed).await?, 1);
    let (sp_name, sp_next): (String, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "name", "sendNextReportBy" FROM "StatusPage" WHERE "_id" = $1::uuid"#,
    )
    .bind(&sp_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!((sp_name.as_str(), sp_next), ("Status", None));
    Ok(())
}
