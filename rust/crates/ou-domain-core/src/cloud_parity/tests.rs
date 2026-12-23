use super::*;

#[test]
fn stream_key_generation_and_rotation_preserve_24h_previous_keys() {
    let conn_id = "cc000000-0000-4000-8000-000000000001";
    let (k1, h1) = generate_cloud_stream_key(conn_id);
    assert!(k1.starts_with("oucs_cc000000-0000-4000-8000-000000000001_"));
    assert_eq!(k1.len(), "oucs_".len() + 36 + 1 + 64);
    assert_eq!(h1, sha256_hex(&k1));
    assert_eq!(h1.len(), 64);

    let t1 = 1_767_571_200_000_i64;
    let (hashes1, out1) = rotate_cloud_stream_key_hashes(None, &h1, t1, None);
    assert_eq!(out1.previous_key_works_until, None);
    assert_eq!(hashes1["current"]["hash"], h1);

    let (_, h2) = generate_cloud_stream_key(conn_id);
    let t2 = t1 + 60_000;
    let (hashes2, out2) = rotate_cloud_stream_key_hashes(
        Some(&hashes1),
        &h2,
        t2,
        Some("oneuptime-push-cc000000@my-gcp-proj.iam.gserviceaccount.com"),
    );
    assert_eq!(hashes2["current"]["hash"], h2);
    assert_eq!(hashes2["previous"][0]["hash"], h1);
    assert_eq!(
        out2.previous_key_works_until,
        Some(iso_millis(t2 + CLOUD_STREAM_PREVIOUS_KEY_GRACE_MS))
    );
    assert_eq!(
        hashes2["pushServiceAccount"],
        "oneuptime-push-cc000000@my-gcp-proj.iam.gserviceaccount.com"
    );
}

#[test]
fn gcp_push_service_account_handles_standard_and_domain_scoped_projects() {
    let conn = "a1b2c3d4-1111-4222-8333-444455556666";
    assert_eq!(
        get_cloud_stream_push_service_account_email(conn, "my-prod-123"),
        Some("oneuptime-push-a1b2c3d4@my-prod-123.iam.gserviceaccount.com".to_string())
    );
    assert_eq!(
        get_cloud_stream_push_service_account_email(conn, "example.com:my-prod-123"),
        Some("oneuptime-push-a1b2c3d4@my-prod-123.example.com.iam.gserviceaccount.com".to_string())
    );
    assert_eq!(
        get_cloud_stream_push_service_account_email(conn, "bad"),
        None
    );
}

#[test]
fn azure_stream_state_preserves_offsets_for_same_subscription() -> Result<(), DomainError> {
    let sub1 = "11111111-1111-4111-8111-111111111111";
    let sub2 = "22222222-2222-4222-8222-222222222222";
    let existing = json!({
        "hostSubscriptionId": sub1,
        "offsets": { "hub-logs/0": "42" }
    });
    let kept = build_azure_stream_state(Some(&existing), &sub1.to_uppercase())?;
    assert_eq!(kept["hostSubscriptionId"], sub1);
    assert_eq!(kept["offsets"]["hub-logs/0"], "42");

    let reset = build_azure_stream_state(Some(&existing), sub2)?;
    assert_eq!(reset["hostSubscriptionId"], sub2);
    assert_eq!(reset["offsets"], json!({}));

    assert!(build_azure_stream_state(None, "not-a-uuid").is_err());
    Ok(())
}

#[test]
fn added_metrics_enforce_caps_type_promotion_and_keep_for() -> Result<(), DomainError> {
    let r1 = "c4000000-0000-4000-8000-000000000001";
    let r2 = "c4000000-0000-4000-8000-000000000002";
    let ctx = CloudResourceMetricsContext {
        resource_id: r1.to_string(),
        project_id: "11111111-1111-4111-8111-111111111111".to_string(),
        name: "web-1".to_string(),
        provider: "aws".to_string(),
        resource_type: "AWS::EC2::Instance".to_string(),
        account_id: Some("123456789012".to_string()),
        region: Some("us-east-1".to_string()),
        provider_resource_id: Some("arn:aws:ec2:us-east-1:123456789012:instance/i-1".to_string()),
        telemetry_attributes: None,
        connection_id: Some("cc000000-0000-4000-8000-000000000001".to_string()),
        read_interval_in_minutes: 5,
        added_metrics: Vec::new(),
        sibling_resources: vec![
            CloudResourceSibling {
                id: r1.to_string(),
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                provider_resource_id: Some(
                    "arn:aws:ec2:us-east-1:123456789012:instance/i-1".to_string(),
                ),
                telemetry_attributes: None,
            },
            CloudResourceSibling {
                id: r2.to_string(),
                account_id: Some("123456789012".to_string()),
                region: Some("us-east-1".to_string()),
                provider_resource_id: Some(
                    "arn:aws:ec2:us-east-1:123456789012:instance/i-2".to_string(),
                ),
                telemetry_attributes: None,
            },
        ],
    };
    let siblings = vec![r1.to_string(), r2.to_string()];

    // Add resource-scoped CPUUtilization, then promote to type-wide -> replaces resource-scoped.
    let m_res = build_cloud_added_metric_from_context(
        &ctx,
        AddCloudMetricInput {
            name: "CPUUtilization".to_string(),
            scope: "resource".to_string(),
            namespace: Some("AWS/EC2".to_string()),
            aggregation: Some("Average".to_string()),
            split_by: None,
            grain: None,
            unit: None,
            user_id: None,
            now_ms: 1_767_571_200_000,
        },
    )?;
    let (_, list1) = add_cloud_added_metric(&[], m_res, &siblings)?;
    assert_eq!(list1.len(), 1);
    assert_eq!(
        list1[0].key,
        format!("resource|aws::ec2::instance|{r1}|aws/ec2|cpuutilization")
    );

    let m_type = build_cloud_added_metric_from_context(
        &ctx,
        AddCloudMetricInput {
            name: "CPUUtilization".to_string(),
            scope: "type".to_string(),
            namespace: Some("AWS/EC2".to_string()),
            aggregation: Some("Average".to_string()),
            split_by: None,
            grain: None,
            unit: None,
            user_id: None,
            now_ms: 1_767_571_200_000,
        },
    )?;
    let (added_type, list2) = add_cloud_added_metric(&list1, m_type, &siblings)?;
    assert_eq!(list2.len(), 1);
    assert_eq!(added_type.scope, "type");
    assert_eq!(
        added_type.key,
        "type|aws::ec2::instance||aws/ec2|cpuutilization"
    );

    // keep-for converts type-wide entry to resource-scoped entry for r1 alone.
    let list3 = keep_cloud_added_metric_for(
        &list2,
        &added_type.key,
        &[r1.to_string()],
        &ctx.sibling_resources,
    )?;
    assert_eq!(list3.len(), 1);
    assert_eq!(list3[0].scope, "resource");
    assert_eq!(list3[0].cloud_resource_id.as_deref(), Some(r1));

    // 10-per-resource cap enforced.
    let mut cur = list3;
    for idx in 1..10 {
        let m = build_cloud_added_metric_from_context(
            &ctx,
            AddCloudMetricInput {
                name: format!("CustomMetric{idx}"),
                scope: "resource".to_string(),
                namespace: Some("AWS/EC2".to_string()),
                aggregation: Some("Average".to_string()),
                split_by: None,
                grain: None,
                unit: None,
                user_id: None,
                now_ms: 1_767_571_200_000,
            },
        )?;
        let (_, next) = add_cloud_added_metric(&cur, m, &siblings)?;
        cur = next;
    }
    assert_eq!(cur.len(), 10);
    let overflow = build_cloud_added_metric_from_context(
        &ctx,
        AddCloudMetricInput {
            name: "Metric11".to_string(),
            scope: "resource".to_string(),
            namespace: Some("AWS/EC2".to_string()),
            aggregation: Some("Average".to_string()),
            split_by: None,
            grain: None,
            unit: None,
            user_id: None,
            now_ms: 1_767_571_200_000,
        },
    )?;
    let err = add_cloud_added_metric(&cur, overflow, &siblings);
    assert!(matches!(err, Err(DomainError::BadData(m)) if m == ADDED_METRIC_RESOURCE_FULL));
    Ok(())
}

#[test]
    fn json_secret_merging_ssrf_and_cloud_validation_cover_all_branches() {
        // parse_json_object
        assert!(parse_json_object(None, "cfg").is_ok());
        assert!(parse_json_object(Some(&json!(null)), "cfg").is_ok());
        assert!(parse_json_object(Some(&json!("")), "cfg").is_ok());
        assert_eq!(
            parse_json_object(Some(&json!("{\"a\":1}")), "cfg")
                .ok()
                .and_then(|m| m.get("a").cloned()),
            Some(json!(1))
        );
        assert!(parse_json_object(Some(&json!("null")), "cfg").is_ok());
        assert!(parse_json_object(Some(&json!("not-json")), "cfg").is_err());
        assert!(parse_json_object(Some(&json!("[1,2]")), "cfg").is_err());
        assert!(parse_json_object(Some(&json!(42)), "cfg").is_err());

        // merge_secrets_json & merge_flat_provider_secrets & merge_settings_json
        let stored: Map<String, Value> = json!({"token": "old-tok", "apiKey": "old-key"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let provided: Map<String, Value> = json!({
            "token": "   ",
            "apiKey": null,
            "newKey": "fresh",
            "__proto__": "evil",
            "constructor": "evil"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let merged = merge_secrets_json(&stored, &provided, Some(&["apiKey", "token"]), "Test")
            .ok()
            .unwrap_or_default();
        assert_eq!(merged.get("token"), Some(&json!("old-tok")));
        assert!(!merged.contains_key("apiKey"));
        assert_eq!(merged.get("newKey"), Some(&json!("fresh")));
        assert!(!merged.contains_key("__proto__"));
        // Removing unknown key with known_keys refused
        let bad_remove: Map<String, Value> = json!({"unknownKey": null})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(merge_secrets_json(&stored, &bad_remove, Some(&["token"]), "Test").is_err());
        assert!(merge_flat_provider_secrets(&stored, &provided).is_ok());
        let merged_cfg = merge_settings_json(&stored, &provided);
        assert!(!merged_cfg.contains_key("__proto__"));
        assert_eq!(merged_cfg.get("newKey"), Some(&json!("fresh")));

        // validate_outbound_http_url & validate_config_urls
        assert!(validate_outbound_http_url("https://api.example.com/v1", "url", false).is_ok());
        assert!(validate_outbound_http_url("", "url", false).is_err());
        assert!(validate_outbound_http_url("not a url", "url", false).is_err());
        assert!(validate_outbound_http_url("ftp://api.example.com", "url", false).is_err());
        assert!(validate_outbound_http_url("http://127.0.0.1/admin", "url", false).is_err());
        assert!(validate_outbound_http_url("http://169.254.169.254/latest", "url", true).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.5/api", "url", false).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.5/api", "url", true).is_ok());
        assert!(validate_outbound_http_url("http://localhost/x", "url", false).is_err());
        let ok_cfg: Map<String, Value> =
            json!({"endpointUrl": "https://api.example.com", "other": "val"})
                .as_object()
                .cloned()
                .unwrap_or_default();
        assert!(validate_config_urls(&ok_cfg, false).is_ok());
        let bad_cfg: Map<String, Value> = json!({"apiEndpoint": "http://127.0.0.1:8080"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(validate_config_urls(&bad_cfg, false).is_err());

        // single_query_uuid, extract_uuid_value, is_valid_role_arn_str, waf helpers
        let id = Uuid::new_v4();
        let q1: Map<String, Value> = json!({"_id": id.to_string()})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let q2: Map<String, Value> = json!({"_id": {"value": id.to_string()}})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(single_query_uuid(&q1, "conn").ok(), Some(id));
        assert_eq!(single_query_uuid(&q2, "conn").ok(), Some(id));
        assert!(single_query_uuid(&Map::new(), "conn").is_err());
        assert_eq!(
            extract_uuid_value(Some(&json!({"_id": id.to_string()}))),
            Some(id)
        );
        assert!(is_valid_role_arn_str(
            "arn:aws:iam::123456789012:role/ReadOnly"
        ));
        assert!(is_valid_role_arn_str(
            "arn:aws-us-gov:iam::123456789012:role/ReadOnly"
        ));
        assert!(!is_valid_role_arn_str("arn:aws:iam::123:role/Bad"));
        assert!(is_waf_blocklist_on(Some(&json!("rule"))));
        assert!(is_waf_blocklist_on(Some(&json!("code"))));
        assert!(!is_waf_blocklist_on(Some(&json!("off"))));
        assert!(does_waf_blocklist_add_rule(Some(&json!("rule"))));
        assert_eq!(
            waf_blocklist_setting_title("azure"),
            "Block addresses in Azure WAF"
        );
        assert_eq!(
            waf_blocklist_setting_title("gcp"),
            "Block addresses in Cloud Armor"
        );
        assert_eq!(
            waf_blocklist_setting_title("aws"),
            "Block addresses in AWS WAF"
        );
        assert_eq!(random_hex_secret_32().len(), 64);

        // validate_and_derive_cloud: aws role + access key, azure, gcp, errors
        let mut aws_role_cfg = json!({"roleArn": "arn:aws:iam::123456789012:role/OneUptime"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_role_cfg, &Map::new())
                .ok()
                .as_deref(),
            Some("AWS 123456789012")
        );
        assert_eq!(aws_role_cfg.get("authMethod"), Some(&json!("aws-role")));
        let mut aws_key_cfg = Map::new();
        let aws_key_sec = json!({"accessKeyId": "AKIA123", "secretAccessKey": "sec123"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_key_cfg, &aws_key_sec)
                .ok()
                .as_deref(),
            Some("AWS")
        );
        assert!(validate_and_derive_cloud("aws", &mut Map::new(), &Map::new()).is_err());

        let mut az_cfg = json!({"tenantId": "contoso.onmicrosoft.com", "clientId": id.to_string()})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let az_sec = json!({"clientSecret": "s3cr3t"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("azure", &mut az_cfg, &az_sec)
                .ok()
                .as_deref(),
            Some("Azure")
        );
        assert!(validate_and_derive_cloud("azure", &mut Map::new(), &az_sec).is_err());

        let mut gcp_cfg = Map::new();
        let gcp_sec = json!({
            "serviceAccountJson": json!({
                "client_email": "sa@demo.iam.gserviceaccount.com",
                "private_key": "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
                "project_id": "demo-proj"
            })
            .to_string()
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("gcp", &mut gcp_cfg, &gcp_sec)
                .ok()
                .as_deref(),
            Some("Google Cloud demo-proj")
        );
        assert!(validate_and_derive_cloud("gcp", &mut Map::new(), &Map::new()).is_err());
        assert!(validate_and_derive_cloud("unknown", &mut Map::new(), &Map::new()).is_err());
    }

    #[test]
    fn connection_hooks_coverage_push_mdm_meraki_and_secret_merging() {
        // 1. validate_mdm_config_and_secrets: all 4 providers + errors
        assert!(validate_mdm_config_and_secrets("esper", &mut Map::new(), &Map::new()).is_err());
        let mut bad_iv = Map::from_iter([
            ("tenant".into(), json!("acme")),
            ("readIntervalInMinutes".into(), json!(7)),
        ]);
        assert!(validate_mdm_config_and_secrets("esper", &mut bad_iv, &Map::new()).is_err());

        let mut esper_cfg = Map::from_iter([("tenant".into(), json!("acme-esper"))]);
        assert!(validate_mdm_config_and_secrets("esper", &mut esper_cfg, &Map::new()).is_err());
        let esper_sec = Map::from_iter([("apiKey".into(), json!("k1"))]);
        assert_eq!(
            validate_mdm_config_and_secrets("esper", &mut esper_cfg, &esper_sec)
                .ok()
                .as_deref(),
            Some("acme-esper")
        );

        let mut intune_cfg = Map::from_iter([("tenant".into(), json!("acme.onmicrosoft.com"))]);
        assert!(validate_mdm_config_and_secrets("intune", &mut intune_cfg, &Map::new()).is_err());
        intune_cfg.insert("clientId".into(), json!("cid"));
        let intune_sec = Map::from_iter([("clientSecret".into(), json!("csec"))]);
        assert!(validate_mdm_config_and_secrets("intune", &mut intune_cfg, &intune_sec).is_ok());

        let mut ws1_basic = Map::from_iter([
            ("tenant".into(), json!("ws1.example.com")),
            ("authMethod".into(), json!("basic")),
        ]);
        assert!(
            validate_mdm_config_and_secrets("workspaceone", &mut ws1_basic, &Map::new()).is_err()
        );
        ws1_basic.insert("username".into(), json!("admin"));
        let ws1_bsec = Map::from_iter([
            ("apiKey".into(), json!("k")),
            ("password".into(), json!("p")),
        ]);
        assert!(validate_mdm_config_and_secrets("workspaceone", &mut ws1_basic, &ws1_bsec).is_ok());

        let mut ws1_oauth = Map::from_iter([("tenant".into(), json!("ws1.example.com"))]);
        assert!(
            validate_mdm_config_and_secrets("workspace-one", &mut ws1_oauth, &Map::new()).is_err()
        );
        ws1_oauth.insert("clientId".into(), json!("c"));
        assert!(
            validate_mdm_config_and_secrets("workspace-one", &mut ws1_oauth, &intune_sec).is_ok()
        );

        let mut soti_cfg = Map::from_iter([("tenant".into(), json!("soti.example.com"))]);
        assert!(validate_mdm_config_and_secrets("soti", &mut soti_cfg, &Map::new()).is_err());
        soti_cfg.insert("clientId".into(), json!("c"));
        soti_cfg.insert("username".into(), json!("u"));
        let soti_sec = Map::from_iter([
            ("clientSecret".into(), json!("cs")),
            ("password".into(), json!("pw")),
        ]);
        assert!(validate_mdm_config_and_secrets("soti", &mut soti_cfg, &soti_sec).is_ok());
        assert!(validate_mdm_config_and_secrets("bogus", &mut soti_cfg, &soti_sec).is_err());

        // 2. validate_meraki_config_and_secrets edge cases
        let mut m_cfg = Map::from_iter([("region".into(), json!("mars"))]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg, &Map::new()).is_err());
        let mut m_cfg2 = Map::from_iter([
            ("region".into(), json!("global")),
            ("organizationId".into(), json!("org-1")),
            ("readIntervalInMinutes".into(), json!(99)),
        ]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg2, &Map::new()).is_err());
        let mut m_cfg3 = Map::from_iter([
            ("region".into(), json!("global")),
            ("organizationId".into(), json!("org-1")),
            ("readIntervalInMinutes".into(), json!(15)),
        ]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg3, &Map::new()).is_err());
        let m_sec = Map::from_iter([("apiKey".into(), json!("meraki-key"))]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg3, &m_sec).is_ok());

        // 3. parse_json_object, merge_secrets_json, merge_settings_json
        assert!(parse_json_object(Some(&json!("not-json")), "cfg").is_err());
        assert!(parse_json_object(Some(&json!(42)), "cfg").is_err());
        assert_eq!(
            parse_json_object(Some(&json!(r#"{"a":1}"#)), "cfg")
                .ok()
                .map(|m| m.len()),
            Some(1)
        );
        let stored_s = Map::from_iter([("apiKey".into(), json!("old-key"))]);
        let inc_s = Map::from_iter([("apiKey".into(), json!(""))]);
        assert_eq!(
            merge_secrets_json(&stored_s, &inc_s, Some(&["apiKey"]), "Meraki")
                .ok()
                .and_then(|m| m.get("apiKey").and_then(Value::as_str).map(str::to_string))
                .as_deref(),
            Some("old-key")
        );
        assert!(merge_secrets_json(
            &stored_s,
            &Map::from_iter([("evil".into(), Value::Null)]),
            Some(&["apiKey"]),
            "Meraki"
        )
        .is_err());
        let merged_cfg = merge_settings_json(
            &Map::from_iter([("a".into(), json!(1)), ("b".into(), json!(2))]),
            &Map::from_iter([("b".into(), Value::Null), ("c".into(), json!(3))]),
        );
        assert_eq!(merged_cfg.get("b"), Some(&Value::Null));
        assert_eq!(merged_cfg.get("c"), Some(&json!(3)));

        // 4. validate_outbound_http_url & validate_config_urls
        assert!(validate_outbound_http_url("not-a-url", "u", false).is_err());
        assert!(validate_outbound_http_url("ftp://example.com", "u", false).is_err());
        assert!(validate_outbound_http_url("http://localhost/x", "u", true).is_err());
        assert!(validate_outbound_http_url("http://127.0.0.1/x", "u", true).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.1/x", "u", false).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.1/x", "u", true).is_ok());
        assert!(validate_outbound_http_url("http://svc.cluster.local/x", "u", false).is_err());
        assert!(validate_outbound_http_url("https://api.example.com/v1", "u", false).is_ok());
        let cfg_urls = Map::from_iter([
            ("apiUrl".into(), json!("https://api.example.com")),
            ("customEndpoint".into(), json!("http://127.0.0.1/bad")),
        ]);
        assert!(validate_config_urls(&cfg_urls, false).is_err());
        assert!(validate_config_urls(
            &Map::from_iter([("apiUrl".into(), json!("https://api.example.com"))]),
            false
        )
        .is_ok());

        // 5. single_query_uuid, extract_uuid_value, is_valid_role_arn_str, random_hex_secret_32, WAF helpers
        let u = Uuid::new_v4();
        assert_eq!(
            single_query_uuid(
                &Map::from_iter([("_id".into(), json!(u.to_string()))]),
                "conn"
            )
            .ok(),
            Some(u)
        );
        assert_eq!(
            single_query_uuid(
                &Map::from_iter([("_id".into(), json!({"value": u.to_string()}))]),
                "conn"
            )
            .ok(),
            Some(u)
        );
        assert!(single_query_uuid(&Map::new(), "conn").is_err());
        assert!(
            single_query_uuid(&Map::from_iter([("_id".into(), json!("bad"))]), "conn").is_err()
        );
        assert_eq!(
            extract_uuid_value(Some(&json!({"_id": u.to_string()}))),
            Some(u)
        );
        assert_eq!(extract_uuid_value(Some(&json!(42))), None);
        assert_eq!(random_hex_secret_32().len(), 64);
        assert!(is_valid_role_arn_str(
            "arn:aws:iam::123456789012:role/ReadOnly"
        ));
        assert!(!is_valid_role_arn_str("arn:aws:iam::short:role/ReadOnly"));
        assert!(is_waf_blocklist_on(Some(&json!("rule"))));
        assert!(is_waf_blocklist_on(Some(&json!("code"))));
        assert!(!is_waf_blocklist_on(Some(&json!("off"))));
        assert!(does_waf_blocklist_add_rule(Some(&json!("rule"))));
        assert!(!does_waf_blocklist_add_rule(Some(&json!("code"))));
        assert_eq!(
            waf_blocklist_setting_title("azure"),
            "Block addresses in Azure WAF"
        );
        assert_eq!(
            waf_blocklist_setting_title("gcp"),
            "Block addresses in Cloud Armor"
        );
        assert_eq!(
            waf_blocklist_setting_title("aws"),
            "Block addresses in AWS WAF"
        );

        // 6. validate_and_derive_cloud (AWS role/keys/missing, Azure, GCP, unknown)
        let mut aws_role = Map::from_iter([(
            "roleArn".into(),
            json!("arn:aws:iam::123456789012:role/ReadOnly"),
        )]);
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_role, &Map::new())
                .ok()
                .as_deref(),
            Some("AWS 123456789012")
        );
        let mut aws_bad_role = Map::from_iter([("roleArn".into(), json!("bad-arn"))]);
        assert!(validate_and_derive_cloud("aws", &mut aws_bad_role, &Map::new()).is_err());
        let mut aws_ak = Map::new();
        let aws_sec = Map::from_iter([
            ("accessKeyId".into(), json!("AKIA123")),
            ("secretAccessKey".into(), json!("sec")),
        ]);
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_ak, &aws_sec)
                .ok()
                .as_deref(),
            Some("AWS")
        );
        assert!(validate_and_derive_cloud("aws", &mut Map::new(), &Map::new()).is_err());

        let mut az_cfg = Map::new();
        assert!(validate_and_derive_cloud("azure", &mut az_cfg, &Map::new()).is_err());
        az_cfg.insert("tenantId".into(), json!("t1"));
        az_cfg.insert("clientId".into(), json!("not-a-uuid"));
        assert!(validate_and_derive_cloud("azure", &mut az_cfg, &Map::new()).is_err());
        az_cfg.insert("clientId".into(), json!(u.to_string()));
        assert!(validate_and_derive_cloud("azure", &mut az_cfg, &Map::new()).is_err());
        assert_eq!(
            validate_and_derive_cloud(
                "azure",
                &mut az_cfg,
                &Map::from_iter([("clientSecret".into(), json!("s"))])
            )
            .ok()
            .as_deref(),
            Some("Azure")
        );

        let mut gcp_cfg = Map::new();
        assert!(validate_and_derive_cloud("gcp", &mut gcp_cfg, &Map::new()).is_err());
        assert!(validate_and_derive_cloud(
            "gcp",
            &mut gcp_cfg,
            &Map::from_iter([("serviceAccountKey".into(), json!("{bad"))])
        )
        .is_err());
        assert!(validate_and_derive_cloud(
            "gcp",
            &mut gcp_cfg,
            &Map::from_iter([(
                "serviceAccountJson".into(),
                json!(r#"{"client_email":"a"}"#)
            )])
        )
        .is_err());
        let gcp_sa_with_proj = json!({
            "client_email": "sa@p.iam.gserviceaccount.com",
            "private_key": "KEY",
            "project_id": "proj-1"
        })
        .to_string();
        assert_eq!(
            validate_and_derive_cloud(
                "gcp",
                &mut gcp_cfg,
                &Map::from_iter([("serviceAccountJson".into(), json!(gcp_sa_with_proj))])
            )
            .ok()
            .as_deref(),
            Some("Google Cloud proj-1")
        );
        let gcp_sa_no_proj = json!({
            "client_email": "sa@p.iam.gserviceaccount.com",
            "private_key": "KEY"
        })
        .to_string();
        assert_eq!(
            validate_and_derive_cloud(
                "gcp",
                &mut Map::new(),
                &Map::from_iter([("serviceAccountJson".into(), json!(gcp_sa_no_proj))])
            )
            .ok()
            .as_deref(),
            Some("Google Cloud")
        );
        assert!(validate_and_derive_cloud("other", &mut Map::new(), &Map::new()).is_err());
    }
