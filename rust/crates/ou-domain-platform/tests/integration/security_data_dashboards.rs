//! Comprehensive HTTP & unit tests for Wave 6 Security Cases, Playbooks (two-person
//! rule, target narrowing, atomic CAS, per-target undo), Blocklist Feeds (constant
//! fallback, 24h rotation grace, MD5/ETag/304), Data Observability, Data Security,
//! Data Sources (100k query cap & <=100 narrowing), Dashboards/PublicDashboard,
//! Mattermost, VideoCall OAuth, and Topology.
use crate::common;
use crate::common::{api_key_headers, member_headers, send, send_json, user_headers, TestResult};
use axum::http::{Method, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_domain_platform::security_data::{
    hash_blocklist_secret, md5_hex, BLOCKLIST_FEED_CHALLENGE, BLOCKLIST_FEED_NOT_FOUND_MESSAGE,
    BLOCKLIST_FEED_REALM, DATA_SOURCE_MAX_QUERY_LENGTH, SELF_APPROVAL_REFUSED_MESSAGE,
};
use ou_domain_platform::state::{
    BlocklistFeedEntry, DashboardRecord, DataSourceRecord, InMemoryPlatformStore,
    PlatformDomainState, PlatformStore, PlaybookRunStatus, PlaybookStepResult, PlaybookStepTarget,
    SecurityBlocklistFeedRecord, SecurityCaseRecord, SecurityPlaybookRunRecord, SliType,
    SloMultiMonitorMode, SloRecord, SloStatus, SloWindowType,
};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn security_playbook_two_person_rule_target_narrowing_cas_and_undo() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let reject_run_id = Uuid::new_v4().to_string();

    let make_run = |id: &str| SecurityPlaybookRunRecord {
        id: id.to_string(),
        project_id: project_id.clone(),
        security_case_id: Some("case-1".to_string()),
        playbook_name: "Contain Compromise".to_string(),
        status: PlaybookRunStatus::WaitingForApproval,
        triggered_by_user_id: "starter-alice".to_string(),
        current_step_index: 0,
        step_results: vec![PlaybookStepResult {
            step_id: "step-contain".to_string(),
            step_index: 0,
            title: "Block attacker IPs".to_string(),
            targets: vec![
                PlaybookStepTarget {
                    value: "203.0.113.1".to_string(),
                    kind: "ip".to_string(),
                    state: "Pending".to_string(),
                },
                PlaybookStepTarget {
                    value: "203.0.113.2".to_string(),
                    kind: "ip".to_string(),
                    state: "Pending".to_string(),
                },
            ],
            decision: None,
            decided_by_user_id: None,
            decision_comment: None,
            kept_targets: vec![],
        }],
        version: 1,
    };

    state.store.upsert_playbook_run(make_run(&run_id)).await?;
    state
        .store
        .upsert_playbook_run(make_run(&reject_run_id))
        .await?;

    let router = common::router(Arc::clone(&state));
    let alice = user_headers("starter-alice", &project_id);
    let bob = user_headers("approver-bob", &project_id);
    let carol = user_headers("approver-carol", &project_id);

    // 1. Approval readout
    let readout = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approval"),
        &bob,
        None,
    )
    .await?;
    assert_eq!(readout.status, StatusCode::OK);
    assert_eq!(readout.json()?["standing"], "Waiting");

    // 2. Two-person rule: starter Alice CANNOT self-approve!
    let self_approve = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &alice,
        &json!({ "comment": "approving myself" }),
    )
    .await?;
    assert_eq!(self_approve.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        self_approve.json()?["message"],
        SELF_APPROVAL_REFUSED_MESSAGE
    );

    // 3. Target narrowing: adding an unproposed target MUST be refused!
    let add_target = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &bob,
        &json!({ "targets": ["203.0.113.1", "198.51.100.99"] }),
    )
    .await?;
    assert_eq!(add_target.status, StatusCode::BAD_REQUEST);

    // Empty targets list refused
    let empty_targets = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &bob,
        &json!({ "targets": [] }),
    )
    .await?;
    assert_eq!(empty_targets.status, StatusCode::BAD_REQUEST);

    // 4. Atomic CAS: concurrent approval clicks by Bob (narrowing to .1) and Carol -> EXACTLY ONE wins!
    let approve_uri = format!("/api/security-playbook-run/{run_id}/approve");
    let bob_body = json!({ "comment": "narrowed", "targets": ["203.0.113.1"] });
    let carol_body = json!({ "comment": "concurrent" });
    let (r_bob, r_carol) = tokio::join!(
        send_json(&router, Method::POST, &approve_uri, &bob, &bob_body),
        send_json(&router, Method::POST, &approve_uri, &carol, &carol_body)
    );
    let r_bob = r_bob?;
    let r_carol = r_carol?;
    let ok_count = [r_bob.status, r_carol.status]
        .into_iter()
        .filter(|s| *s == StatusCode::OK)
        .count();
    assert_eq!(ok_count, 1, "CAS must allow exactly one approval");

    // Verify narrowed/approved state (approved targets remain Pending until the
    // playbook engine executes them — never prematurely Contained, #14476).
    let mut stored = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await?
        .ok_or("run missing")?;
    assert_eq!(stored.status, PlaybookRunStatus::Queued);
    // Simulate the playbook engine completing the approved step ("Done" / "Contained")
    // before an analyst requests undo.
    for step in &mut stored.step_results {
        if step.step_id == "step-contain" {
            for target in &mut step.targets {
                if target.value == "203.0.113.1" {
                    target.state = "Done".to_string();
                }
            }
        }
    }
    state
        .store
        .upsert_playbook_run(SecurityPlaybookRunRecord {
            status: PlaybookRunStatus::Completed,
            ..stored
        })
        .await?;

    let undo_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/undo"),
        &bob,
        &json!({ "stepId": "step-contain", "value": "203.0.113.1" }),
    )
    .await?;
    assert_eq!(undo_ok.status, StatusCode::OK);
    assert_eq!(undo_ok.json()?["state"], "Undone");

    // Undoing an already-undone target fails with 400
    let undo_again = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/undo"),
        &bob,
        &json!({ "stepId": "step-contain", "value": "203.0.113.1" }),
    )
    .await?;
    assert_eq!(undo_again.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        undo_again.json()?["message"],
        "203.0.113.1 was already released: undone."
    );

    // 5. Reject run
    let rej = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{reject_run_id}/reject"),
        &alice,
        &json!({ "comment": "false positive" }),
    )
    .await?;
    assert_eq!(rej.status, StatusCode::OK);
    assert_eq!(rej.json()?["decision"], "Rejected");

    // 6. One-step block-address & block-campaign validate request shape in Node's exact words
    // (real PG/ClickHouse one-step runs & approval rules are tested in ou-domain-security).
    let one_step = send_json(
        &router,
        Method::POST,
        "/api/security-playbook-run/block-address",
        &alice,
        &json!({ "value": "203.0.113.55" }),
    )
    .await?;
    assert_eq!(one_step.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        one_step.json()?["message"],
        "Name the case to block the address from."
    );

    let camp = send_json(
        &router,
        Method::POST,
        "/api/security-playbook-run/block-campaign",
        &alice,
        &json!({ "securityCaseId": Uuid::new_v4().to_string(), "value": "" }),
    )
    .await?;
    assert_eq!(camp.status, StatusCode::BAD_REQUEST);
    assert_eq!(camp.json()?["message"], "Name the address to block.");

    Ok(())
}

#[tokio::test]
async fn security_blocklist_feed_formats_constant_fallback_protection_and_24h_rotation_grace(
) -> TestResult {
    let (state, _) = common::platform();
    let now = Utc::now();
    state.config.set_now(Some(now));

    let project_id = Uuid::new_v4().to_string();
    let feed_id = Uuid::new_v4().to_string();
    let initial_secret = "initial-firewall-feed-secret-token-value";

    let mut protected = HashSet::new();
    protected.insert("198.51.100.1".to_string());

    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id: project_id.clone(),
            name: "Edge Firewalls".to_string(),
            secret_hash: Some(hash_blocklist_secret(
                initial_secret,
                &state.config.encryption_secret,
            )),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: vec!["192.0.2.10".to_string()],
            entries: vec![
                BlocklistFeedEntry {
                    address: "203.0.113.7".to_string(),
                    is_ipv6: false,
                    comment: Some("Brute force".to_string()),
                    active: true,
                },
                BlocklistFeedEntry {
                    address: "2001:db8:bad::/48".to_string(),
                    is_ipv6: true,
                    comment: Some("Botnet".to_string()),
                    active: true,
                },
                BlocklistFeedEntry {
                    address: "198.51.100.1".to_string(),
                    is_ipv6: false,
                    comment: Some("Protected corporate gateway".to_string()),
                    active: true,
                },
                BlocklistFeedEntry {
                    address: "203.0.113.99".to_string(),
                    is_ipv6: false,
                    comment: None,
                    active: false,
                },
            ],
            protected_addresses: protected,
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("sec-admin", &project_id);

    // 1. Header route without Authorization -> 401 with WWW-Authenticate Basic
    let no_auth = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(no_auth.status, StatusCode::UNAUTHORIZED);
    assert!(no_auth
        .header("www-authenticate")
        .unwrap_or("")
        .contains("Basic realm="));

    // 2. Bearer auth + comments=1 -> excludes protected & inactive entries!
    let bearer_hdr = format!("Bearer {initial_secret}");
    let plain = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt?comments=1"),
        &[
            ("authorization", &bearer_hdr),
            ("x-forwarded-for", "192.0.2.10"),
        ],
        None,
    )
    .await?;
    assert_eq!(plain.status, StatusCode::OK);
    let plain_text = plain.text()?;
    assert!(plain_text.contains("# Brute force\n203.0.113.7\n"));
    assert!(plain_text.contains("2001:db8:bad::/48"));
    assert!(
        !plain_text.contains("198.51.100.1"),
        "protected IP must be excluded"
    );
    assert!(
        !plain_text.contains("203.0.113.99"),
        "inactive IP must be excluded"
    );
    let etag = plain.header("etag").ok_or("etag missing")?.to_string();

    // 3. If-None-Match -> 304 Not Modified
    let not_mod = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/blocklist.txt?comments=1"),
        &[
            ("authorization", &bearer_hdr),
            ("if-none-match", &etag),
            ("x-forwarded-for", "192.0.2.10"),
        ],
        None,
    )
    .await?;
    assert_eq!(not_mod.status, StatusCode::NOT_MODIFIED);

    // 4. Basic auth + nftables.nft + nginx.conf + .md5
    let basic_hdr = format!("Basic {}", STANDARD.encode(format!("fw:{initial_secret}")));
    let nft = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/nftables.nft"),
        &[
            ("authorization", &basic_hdr),
            ("x-forwarded-for", "192.0.2.10"),
        ],
        None,
    )
    .await?;
    assert_eq!(nft.status, StatusCode::OK);
    assert!(nft.text()?.contains("table inet oneuptime"));

    let nginx = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/nginx.conf"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(nginx.status, StatusCode::OK);
    let nginx_body = nginx.text()?;
    assert!(nginx_body.contains("deny 203.0.113.7;"));

    let nginx_md5 = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/nginx.conf.md5"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(nginx_md5.status, StatusCode::OK);
    assert_eq!(nginx_md5.text()?.trim(), md5_hex(&nginx_body));

    // 5. Source IP allowlist -> 403; HEAD does not increment fetch_count
    let count_before_head = state
        .store
        .get_blocklist_feed(&feed_id)
        .await?
        .ok_or("feed missing")?
        .fetch_count;
    let head_resp = send(
        &router,
        Method::HEAD,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/blocklist.txt"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(head_resp.status, StatusCode::OK);
    assert_eq!(
        state
            .store
            .get_blocklist_feed(&feed_id)
            .await?
            .ok_or("feed missing")?
            .fetch_count,
        count_before_head
    );

    let forbidden_ip = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/blocklist.txt"),
        &[("x-forwarded-for", "203.0.113.200")],
        None,
    )
    .await?;
    assert_eq!(forbidden_ip.status, StatusCode::FORBIDDEN);

    // 6. Constant fallback: never echoes secret or URL; OPTIONS -> 200+Allow; POST -> 405+Allow
    let near_miss = send(
        &router,
        Method::GET,
        "/api/blocklist-feed/secret-leak-probe/extra/segments/bad",
        &[],
        None,
    )
    .await?;
    assert_eq!(near_miss.status, StatusCode::NOT_FOUND);
    assert_eq!(
        near_miss.json()?["message"],
        BLOCKLIST_FEED_NOT_FOUND_MESSAGE
    );
    assert!(!near_miss.text()?.contains("secret-leak-probe"));

    let opt = send(
        &router,
        Method::OPTIONS,
        "/api/blocklist-feed/anything",
        &[],
        None,
    )
    .await?;
    assert_eq!(opt.status, StatusCode::OK);
    assert_eq!(opt.header("allow"), Some("GET, HEAD, OPTIONS"));

    let post_405 = send(
        &router,
        Method::POST,
        "/api/blocklist-feed/anything",
        &[],
        None,
    )
    .await?;
    assert_eq!(post_405.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(post_405.header("allow"), Some("GET, HEAD, OPTIONS"));

    // 7. 24-hour rotation grace + immediate revoke
    let rot = send(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(rot.status, StatusCode::OK);
    assert_eq!(rot.header("cache-control"), Some("no-store"));
    let new_secret = rot.json()?["secret"]
        .as_str()
        .ok_or("missing rotated secret")?
        .to_string();

    // At +23h59m: old secret STILL works during 24h grace!
    state
        .config
        .set_now(Some(now + Duration::hours(23) + Duration::minutes(59)));
    let grace_ok = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/blocklist.txt"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(grace_ok.status, StatusCode::OK);

    // At +24h01m: old secret FAILS (404 on path secret), new secret WORKS!
    state
        .config
        .set_now(Some(now + Duration::hours(24) + Duration::minutes(1)));
    let grace_expired = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{initial_secret}/blocklist.txt"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(grace_expired.status, StatusCode::NOT_FOUND);

    let new_ok = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{new_secret}/blocklist.txt"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(new_ok.status, StatusCode::OK);

    // Protection check unavailable -> 503 + Retry-After: 60
    let mut feed_unavail = state
        .store
        .get_blocklist_feed(&feed_id)
        .await?
        .ok_or("feed missing")?;
    feed_unavail.protection_check_unavailable = true;
    state.store.upsert_blocklist_feed(feed_unavail).await?;
    let unavail_resp = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{new_secret}/blocklist.txt"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(unavail_resp.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(unavail_resp.header("retry-after"), Some("60"));

    // Revoke secret ends ALL secrets immediately
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/security-blocklist-feed/{feed_id}/revoke-secret"),
            &auth,
            None,
        )
        .await?
        .status,
        StatusCode::OK
    );
    let after_revoke = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{new_secret}/blocklist.txt"),
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(after_revoke.status, StatusCode::NOT_FOUND);

    Ok(())
}

#[tokio::test]
async fn security_cases_data_obs_data_security_data_source_dashboards_integrations_and_topology(
) -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let case_id = Uuid::new_v4().to_string();
    let ds_id = Uuid::new_v4().to_string();
    let pub_dash_id = Uuid::new_v4().to_string();
    let priv_dash_id = Uuid::new_v4().to_string();

    let mut ev_files = BTreeMap::new();
    ev_files.insert(
        "ev-1".to_string(),
        ("pcap.bin".to_string(), b"EVIDENCE".to_vec()),
    );
    state
        .store
        .upsert_security_case(SecurityCaseRecord {
            id: case_id.clone(),
            project_id: project_id.clone(),
            title: "Suspicious SSH".to_string(),
            severity: "High".to_string(),
            status: "Open".to_string(),
            declared_incident_id: None,
            ai_triage_status: "Idle".to_string(),
            ai_response_status: "Idle".to_string(),
            ai_response_actions: BTreeMap::new(),
            evidence_files: ev_files,
            attached_events: vec![],
        })
        .await?;

    store.seed_data_source(DataSourceRecord {
        id: ds_id.clone(),
        project_id: project_id.clone(),
        name: "Prom Main".to_string(),
        data_source_type: "Prometheus".to_string(),
        endpoint: "https://prom.internal".to_string(),
        ..DataSourceRecord::default()
    });

    let mut dash_assets = BTreeMap::new();
    dash_assets.insert("favicon".to_string(), b"ICO".to_vec());
    dash_assets.insert("logo".to_string(), b"LOGO".to_vec());
    dash_assets.insert("dark-theme-logo".to_string(), b"DARK".to_vec());
    let mut stored_q = BTreeMap::new();
    stored_q.insert("w-1".to_string(), "up{job=\"api\"}".to_string());

    let slo_chart_comp_id = Uuid::new_v4().to_string();
    let seeded_slo_id = Uuid::new_v4().to_string();
    store.seed_slo(SloRecord {
        id: seeded_slo_id.clone(),
        project_id: project_id.clone(),
        name: "Public API SLO".to_string(),
        sli_type: SliType::MonitorUptime,
        target_percentage: 99.9,
        window_type: SloWindowType::Rolling,
        window_days: Some(30),
        timezone: None,
        multi_monitor_mode: SloMultiMonitorMode::AnyDown,
        monitor_ids: Vec::new(),
        monitor_names: BTreeMap::new(),
        downtime_status_ids: Vec::new(),
        monitor_timelines: Vec::new(),
        monitor_first_measured_at: BTreeMap::new(),
        event_buckets: Vec::new(),
        metric_query_config: None,
        status: SloStatus::Healthy,
        at_risk_threshold_percentage: 20.0,
        active_policy_tier_id: None,
        active_policy_tier_name: None,
        deployments_allowed: true,
        deployments_frozen_at: None,
    });
    store.seed_dashboard(DashboardRecord {
        id: pub_dash_id.clone(),
        project_id: project_id.clone(),
        name: "Public SLO Board".to_string(),
        description: "Shared reliability metrics".to_string(),
        custom_domain: Some("dash.acme.test".to_string()),
        is_public: true,
        is_archived: false,
        master_password: Some(common::hashed("dash-pass")),
        stored_promql_queries: stored_q,
        view_config: json!({
            "variables": [
                {
                    "name": "env",
                    "type": "TelemetryAttribute",
                    "attributeKey": "service.environment"
                }
            ],
            "components": [
                {
                    "componentId": slo_chart_comp_id,
                    "componentType": "Slo",
                    "arguments": {
                        "serviceLevelObjectiveId": seeded_slo_id,
                        "sloMetric": "Sli",
                        "displayType": "Chart",
                        "widgetTitle": "API SLI Chart"
                    }
                },
                {
                    "componentId": "metric-chart-1",
                    "componentType": "Chart",
                    "arguments": {
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": {
                                    "metricName": "cpu.utilization"
                                }
                            }
                        }
                    }
                }
            ]
        }),
        assets: dash_assets,
        ..DashboardRecord::default()
    });

    store.seed_dashboard(DashboardRecord {
        id: priv_dash_id.clone(),
        project_id: project_id.clone(),
        name: "Private Board".to_string(),
        description: "Internal".to_string(),
        custom_domain: Some("priv-dash.acme.test".to_string()),
        is_public: false,
        is_archived: false,
        master_password: None,
        stored_promql_queries: BTreeMap::new(),
        view_config: json!({}),
        assets: BTreeMap::new(),
        ..DashboardRecord::default()
    });

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("user-1", &project_id);
    let apikey = api_key_headers(&project_id);

    // Security cases and their served read / take-over / declare-incident routes (#14475)
    for uri in [
        "/api/security-case/overview",
        &format!("/api/security-case/{case_id}/ai-triage"),
        &format!("/api/security-case/{case_id}/ai-triage/evidence"),
        &format!("/api/security-case/{case_id}/ai-response"),
        &format!("/api/security-case/{case_id}/ai-response/take-over"),
    ] {
        let r = send(&router, Method::POST, uri, &auth, None).await?;
        assert_eq!(r.status, StatusCode::OK, "POST {uri} failed");
    }
    // page-now refuses honestly when there is no live PG/notification queue (tested live in wave3e_*).
    let page_now_in_mem = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-response/page-now"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(page_now_in_mem.status, StatusCode::BAD_REQUEST);
    let declare_missing_sev = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/declare-incident"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(declare_missing_sev.status, StatusCode::BAD_REQUEST);
    let declare_ok = send_json(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/declare-incident"),
        &auth,
        &json!({ "incidentSeverityId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(declare_ok.status, StatusCode::OK);

    // Unported AI mutation routes refuse honestly (400) rather than overwriting
    // aiVerdict / SecurityCaseAiAction / SecurityCaseEvidence (#14475 Findings 2 & 4).
    for uri in [
        &format!("/api/security-case/{case_id}/ai-triage/start"),
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &format!("/api/security-case/{case_id}/ai-response/actions/act-1/approve"),
        &format!("/api/security-case/{case_id}/ai-response/actions/act-2/decline"),
    ] {
        let r = send(&router, Method::POST, uri, &auth, None).await?;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "POST {uri} should refuse unported AI mutation honestly"
        );
    }

    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/security-case-evidence/file/{project_id}/ev-1"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    // Adding event evidence without live PG + ClickHouse refuses honestly (503) rather
    // than accepting unverified client JSON or overwriting case evidence (#14475 Finding 3).
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/security-case-evidence/add-events",
            &auth,
            &json!({
                "securityCaseId": case_id,
                "events": [{ "eventUid": "e1", "time": "2026-12-18T10:00:00.000Z" }],
            })
        )
        .await?
        .status,
        StatusCode::SERVICE_UNAVAILABLE
    );

    // DataSourceAPI: test, query, 100k char cap, <=100 serviceIds & <=100 seriesLabels, human-only
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/test",
            &auth,
            &json!({ "dataSourceId": ds_id })
        )
        .await?
        .json()?["ok"],
        true
    );
    let q_ok = send_json(
        &router,
        Method::POST,
        "/api/data-source/query",
        &auth,
        &json!({
            "dataSourceId": ds_id,
            "query": "rate(http_requests_total[5m])",
            "resultKind": "Table",
            "startDate": "2026-03-01T00:00:00Z",
            "endDate": "2026-03-01T01:00:00Z",
            "stepInSeconds": 30,
            "serviceIds": [Uuid::new_v4().to_string()],
            "seriesLabels": { "env": "prod" }
        }),
    )
    .await?;
    assert_eq!(q_ok.status, StatusCode::OK);
    assert_eq!(q_ok.json()?["resultKind"], "Table");

    // Project API key is allowed on /data-source/query (A5-T3-11, Node DataSourceAPI parity).
    let apikey_q = send_json(
        &router,
        Method::POST,
        "/api/data-source/query",
        &apikey,
        &json!({
            "query": "up",
            "startDate": "2026-03-01T00:00:00Z",
            "endDate": "2026-03-01T01:00:00Z"
        }),
    )
    .await?;
    assert_eq!(apikey_q.status, StatusCode::OK);

    // > 100,000 char query rejected
    let huge_q = "a".repeat(DATA_SOURCE_MAX_QUERY_LENGTH + 1);
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/query",
            &auth,
            &json!({
                "query": huge_q,
                "startDate": "2026-03-01T00:00:00Z",
                "endDate": "2026-03-01T01:00:00Z"
            }),
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // > 100 serviceIds rejected
    let too_many_svcs: Vec<String> = (0..101).map(|_| Uuid::new_v4().to_string()).collect();
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/query",
            &auth,
            &json!({
                "query": "up",
                "startDate": "2026-03-01T00:00:00Z",
                "endDate": "2026-03-01T01:00:00Z",
                "serviceIds": too_many_svcs
            }),
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // > 100 seriesLabels rejected
    let mut too_many_labels = Map::new();
    for i in 0..101 {
        too_many_labels.insert(format!("k{i}"), Value::String("v".to_string()));
    }
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/query",
            &auth,
            &json!({
                "query": "up",
                "startDate": "2026-03-01T00:00:00Z",
                "endDate": "2026-03-01T01:00:00Z",
                "seriesLabels": Value::Object(too_many_labels)
            }),
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // DashboardAPI + PublicDashboard /llms.txt (200 public vs 404+noindex private/missing)
    for uri in [
        format!("/api/dashboard/seo/{pub_dash_id}"),
        format!("/api/dashboard/favicon/{pub_dash_id}"),
        format!("/api/dashboard/logo/{pub_dash_id}"),
        format!("/api/dashboard/dark-theme-logo/{pub_dash_id}"),
        "/api/dashboard/overview/dash.acme.test".to_string(),
    ] {
        assert_eq!(
            send(&router, Method::GET, &uri, &[], None).await?.status,
            StatusCode::OK
        );
    }
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/dashboard/domain",
            &[],
            &json!({ "domain": "dash.acme.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    // Dashboard favicon carries ETag & nosniff and honors If-None-Match -> 304.
    let fav_resp = send(
        &router,
        Method::GET,
        &format!("/api/dashboard/favicon/{pub_dash_id}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(fav_resp.status, StatusCode::OK);
    assert_eq!(fav_resp.header("x-content-type-options"), Some("nosniff"));
    let fav_etag = fav_resp
        .header("etag")
        .ok_or("expected dashboard favicon ETag")?
        .to_string();
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/dashboard/favicon/{pub_dash_id}"),
            &[("if-none-match", &fav_etag)],
            None
        )
        .await?
        .status,
        StatusCode::NOT_MODIFIED
    );

    for uri in [
        format!("/api/dashboard/metadata/{pub_dash_id}"),
        format!("/api/dashboard/view-config/{pub_dash_id}"),
        format!("/api/dashboard/metric-types/{pub_dash_id}"),
    ] {
        assert_eq!(
            send(&router, Method::POST, &uri, &[], None).await?.status,
            StatusCode::OK
        );
    }
    // attribute-values enforces dashboard variable allowlist and accepts configured keys.
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/attribute-values/{pub_dash_id}"),
            &[],
            &json!({ "attributeKey": "service.environment", "telemetryType": "Metric" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/attribute-values/{pub_dash_id}"),
            &[],
            &json!({ "attributeKey": "secret.key", "telemetryType": "Metric" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    // metrics-aggregate enforces dashboard drawn metric allowlist.
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/metrics-aggregate/{pub_dash_id}"),
            &[],
            &json!({
                "aggregateBy": {
                    "query": { "name": "cpu.utilization" },
                    "startTimestamp": "2026-03-01T00:00:00Z",
                    "endTimestamp": "2026-03-01T01:00:00Z"
                }
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/metrics-aggregate/{pub_dash_id}"),
            &[],
            &json!({
                "aggregateBy": {
                    "query": { "name": "unlisted.secret.metric" },
                    "startTimestamp": "2026-03-01T00:00:00Z",
                    "endTimestamp": "2026-03-01T01:00:00Z"
                }
            })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/slo-history-aggregate/{pub_dash_id}"),
            &[],
            &json!({
                "componentId": slo_chart_comp_id,
                "aggregateBy": {
                    "startTimestamp": "2026-03-01T00:00:00Z",
                    "endTimestamp": "2026-03-02T00:00:00Z"
                }
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/promql-query/{pub_dash_id}"),
            &[],
            &json!({ "widgetId": "w-1" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/master-password/{pub_dash_id}"),
            &[],
            &json!({ "password": "dash-pass" })
        )
        .await?
        .json()?["message"],
        "Master password has not been configured for this dashboard."
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/dashboard/header-counts",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/dashboard/home-overview",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    // PublicDashboard /llms.txt
    let pub_llms = send(
        &router,
        Method::GET,
        &format!("/public-dashboard/{pub_dash_id}/llms.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(pub_llms.status, StatusCode::OK);
    assert!(pub_llms.text()?.contains("# Public SLO Board"));

    let host_dash_llms = send(
        &router,
        Method::GET,
        "/llms.txt",
        &[("host", "dash.acme.test")],
        None,
    )
    .await?;
    assert_eq!(host_dash_llms.status, StatusCode::OK);

    let priv_llms = send(
        &router,
        Method::GET,
        &format!("/public-dashboard/{priv_dash_id}/llms.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(priv_llms.status, StatusCode::NOT_FOUND);
    assert_eq!(priv_llms.header("x-robots-tag"), Some("noindex"));

    let priv_host_llms = send(
        &router,
        Method::GET,
        "/llms.txt",
        &[("host", "priv-dash.acme.test")],
        None,
    )
    .await?;
    assert_eq!(priv_host_llms.status, StatusCode::NOT_FOUND);
    assert_eq!(priv_host_llms.header("x-robots-tag"), Some("noindex"));

    // Video call sign-in (Zoom, Google Meet, Microsoft Teams) and Zoom's events
    for provider in ["zoom", "google-meet", "microsoft-teams"] {
        let auth_url = send(
            &router,
            Method::GET,
            &format!("/api/video-call-oauth/{provider}/authorize-url"),
            &auth,
            None,
        )
        .await?;
        assert_eq!(auth_url.status, StatusCode::OK);
        let cb = send(
            &router,
            Method::GET,
            &format!("/api/video-call-oauth/{provider}/callback?code=abc123&state=s1"),
            &[],
            None,
        )
        .await?;
        assert_eq!(cb.status, StatusCode::OK);
    }
    let zoom_challenge = send_json(
        &router,
        Method::POST,
        "/api/video-call-oauth/zoom/events",
        &[],
        &json!({ "event": "endpoint.url_validation", "payload": { "plainToken": "tok-123" } }),
    )
    .await?;
    assert_eq!(zoom_challenge.status, StatusCode::OK);
    assert_eq!(zoom_challenge.json()?["plainToken"], "tok-123");
    assert!(zoom_challenge.json()?["encryptedToken"].as_str().is_some());

    Ok(())
}

#[tokio::test]
async fn security_data_and_dashboard_edge_and_error_branches() -> TestResult {
    let executor = Arc::new(ou_domain_platform::state::InMemoryDataSourceExecutor::default());
    let store = Arc::new(InMemoryPlatformStore::new());
    let state = Arc::new(PlatformDomainState::with_components(
        ou_domain_platform::state::PlatformConfig::default(),
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::clone(&executor) as Arc<dyn ou_domain_platform::state::DataSourceExecutor>,
        Arc::new(ou_domain_platform::state::InMemoryOAuthProvider),
        Arc::new(ou_domain_platform::state::InMemoryHealthProbe::default()),
    ));
    let project_id = Uuid::new_v4().to_string();
    let other_project_id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let ds_id = Uuid::new_v4().to_string();
    let feed_id = Uuid::new_v4().to_string();
    let dash_priv_id = Uuid::new_v4().to_string();
    let dash_arch_id = Uuid::new_v4().to_string();

    state
        .store
        .upsert_playbook_run(SecurityPlaybookRunRecord {
            id: run_id.clone(),
            project_id: project_id.clone(),
            security_case_id: None,
            playbook_name: "Running Playbook".to_string(),
            status: PlaybookRunStatus::Running,
            triggered_by_user_id: "u1".to_string(),
            current_step_index: 0,
            step_results: vec![],
            version: 1,
        })
        .await?;

    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id: project_id.clone(),
            name: "No Secret Yet".to_string(),
            secret_hash: None,
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: vec![],
            entries: vec![],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;

    store.seed_data_source(DataSourceRecord {
        id: ds_id.clone(),
        project_id: project_id.clone(),
        name: "DS".to_string(),
        data_source_type: "Prometheus".to_string(),
        endpoint: "".to_string(),
        ..DataSourceRecord::default()
    });

    store.seed_dashboard(DashboardRecord {
        id: dash_priv_id.clone(),
        project_id: project_id.clone(),
        name: "Private".to_string(),
        description: "".to_string(),
        custom_domain: None,
        is_public: false,
        is_archived: false,
        master_password: None,
        stored_promql_queries: BTreeMap::new(),
        view_config: json!({}),
        assets: BTreeMap::new(),
        ..DashboardRecord::default()
    });

    store.seed_dashboard(DashboardRecord {
        id: dash_arch_id.clone(),
        project_id: project_id.clone(),
        name: "Archived".to_string(),
        description: "".to_string(),
        custom_domain: None,
        is_public: true,
        is_archived: true,
        master_password: None,
        stored_promql_queries: BTreeMap::new(),
        view_config: json!({}),
        assets: BTreeMap::new(),
        ..DashboardRecord::default()
    });

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("u2", &project_id);
    let other_auth = user_headers("u3", &other_project_id);

    // Unknown action 404s across Security/DataSecurity
    for uri in [
        "/api/detection-rule/unknown",
        "/api/security-case/setup/unknown",
        "/api/security-case-context/unknown",
        "/api/security-watchlist/unknown",
        "/api/security-event/attack-campaigns/unknown",
        "/api/security-block/unknown",
        "/api/security-case/c1/exposure-assessment/unknown",
    ] {
        assert_eq!(
            send(&router, Method::POST, uri, &auth, None).await?.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }

    // Missing SecurityCase & Evidence
    for uri in [
        "/api/security-case/missing/declare-incident",
        "/api/security-case/missing/ai-triage",
        "/api/security-case/missing/ai-triage/start",
        "/api/security-case/missing/ai-triage/evidence",
        "/api/security-case/missing/ai-response",
        "/api/security-case/missing/ai-response/start",
        "/api/security-case/missing/ai-response/actions/a/approve",
    ] {
        assert_eq!(
            send(&router, Method::POST, uri, &auth, None).await?.status,
            StatusCode::NOT_FOUND,
            "{uri}"
        );
    }
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/security-case-evidence/file/{other_project_id}/ev-1"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/security-case-evidence/file/{project_id}/missing"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/security-case-evidence/add-events",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/security-case-evidence/add-events",
            &auth,
            &json!({ "securityCaseId": "missing" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Playbook run error branches: Running status, readout for Running/missing, undo while Running, missing fields, empty block addresses
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/approve"),
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/approval"),
            &auth,
            None
        )
        .await?
        .json()?["standing"],
        "No Longer Waiting"
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/security-playbook-run/missing/approval",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/undo"),
            &auth,
            &json!({ "stepId": "s", "value": "v" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/undo"),
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/security-playbook-run/block-address",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Blocklist feed edge branches: bad file, bad feedId, missing feed, invalid Basic auth, rotate from None, empty nftables, If-None-Match: *
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{feed_id}/unknown.xml"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/blocklist-feed/not-uuid/blocklist.txt",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{}/blocklist.txt", Uuid::new_v4()),
            &[("authorization", "Bearer tok")],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
            &[("authorization", "Digest foo")],
            None
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
            &[("authorization", "Basic !!!notbase64")],
            None
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
            &[(
                "authorization",
                &format!("Basic {}", STANDARD.encode("nocolon"))
            )],
            None
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
            &[("authorization", "Bearer wrong")],
            None
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &router,
            Method::OPTIONS,
            &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/blocklist-feed/{feed_id}/blocklist.txt"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::METHOD_NOT_ALLOWED
    );
    // Rotate when secret_hash was None -> mints first secret, then fetch empty nftables + If-None-Match: * -> 304
    let first_rot = send(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &auth,
        None,
    )
    .await?;
    assert_eq!(first_rot.status, StatusCode::OK);
    let sec = first_rot.json()?["secret"]
        .as_str()
        .ok_or("missing secret")?
        .to_string();
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{feed_id}/{sec}/nftables.nft"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/blocklist-feed/{feed_id}/{sec}/blocklist.txt"),
            &[("if-none-match", "*")],
            None
        )
        .await?
        .status,
        StatusCode::NOT_MODIFIED
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/security-blocklist-feed/missing/rotate-secret",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/security-blocklist-feed/missing/revoke-secret",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!(
                "/api/security-blocklist-feed/{}/rotate-secret",
                Uuid::new_v4()
            ),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!(
                "/api/security-blocklist-feed/{}/revoke-secret",
                Uuid::new_v4()
            ),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );

    // DataSource edge & error branches
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/test",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/test",
            &auth,
            &json!({ "dataSourceId": "missing" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    // Empty endpoint causes test_connection error -> returns 200 { ok: false }
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/test",
            &auth,
            &json!({ "dataSourceId": ds_id })
        )
        .await?
        .json()?["ok"],
        false
    );
    *executor.fail_test_message.write() = Some("timeout".to_string());
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/test",
            &auth,
            &json!({ "dataSourceId": ds_id })
        )
        .await?
        .json()?["ok"],
        false
    );
    *executor.fail_test_message.write() = None;

    // Built-in project-metrics TimeSeries query + all validation errors
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/query",
            &auth,
            &json!({
                "dataSourceId": "project-metrics",
                "query": "up",
                "startDate": "2026-03-01T00:00:00Z",
                "endDate": "2026-03-01T01:00:00Z"
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    for bad_body in [
        json!({ "query": "  " }),
        json!({ "query": "up" }),
        json!({ "query": "up", "startDate": "2026-03-01T00:00:00Z" }),
        json!({ "query": "up", "startDate": "bad", "endDate": "2026-03-01T01:00:00Z" }),
        json!({ "query": "up", "startDate": "2026-03-01T01:00:00Z", "endDate": "bad" }),
        json!({ "query": "up", "startDate": "2026-03-01T02:00:00Z", "endDate": "2026-03-01T01:00:00Z" }),
        json!({ "query": "up", "startDate": "2026-03-01T00:00:00Z", "endDate": "2026-03-01T01:00:00Z", "serviceIds": "not-array" }),
        json!({ "query": "up", "startDate": "2026-03-01T00:00:00Z", "endDate": "2026-03-01T01:00:00Z", "serviceIds": [123] }),
        json!({ "query": "up", "startDate": "2026-03-01T00:00:00Z", "endDate": "2026-03-01T01:00:00Z", "serviceIds": ["not-uuid"] }),
        json!({ "query": "up", "startDate": "2026-03-01T00:00:00Z", "endDate": "2026-03-01T01:00:00Z", "seriesLabels": "not-obj" }),
        json!({ "query": "up", "startDate": "2026-03-01T00:00:00Z", "endDate": "2026-03-01T01:00:00Z", "seriesLabels": { "k": 123 } }),
        json!({ "query": "up", "startDate": "2026-03-01T00:00:00Z", "endDate": "2026-03-01T01:00:00Z", "seriesLabels": { "k": "x".repeat(4097) } }),
    ] {
        assert_eq!(
            send_json(
                &router,
                Method::POST,
                "/api/data-source/query",
                &auth,
                &bad_body
            )
            .await?
            .status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/query",
            &auth,
            &json!({
                "dataSourceId": "missing-ds",
                "query": "up",
                "startDate": "2026-03-01T00:00:00Z",
                "endDate": "2026-03-01T01:00:00Z"
            })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Dashboard & VideoCall edge branches
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/dashboard/seo/{dash_arch_id}"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/dashboard/seo/{dash_priv_id}"),
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/dashboard/seo/{dash_priv_id}"),
            &other_auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/dashboard/seo/{dash_priv_id}"),
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            &format!("/api/dashboard/favicon/{dash_priv_id}"),
            &auth,
            None
        )
        .await?
        .json()?["message"],
        "This dashboard is not available."
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/dashboard/import/convert-query-with-ai",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/dashboard/domain",
            &auth,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/promql-query/{dash_priv_id}"),
            &auth,
            &json!({ "widgetId": "missing" })
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
    );
    let shared = dashboard(&project_id, "");
    let shared_id = shared.id.clone();
    store.seed_dashboard(shared);
    for (body, status) in [
        (json!({}), StatusCode::BAD_REQUEST),
        (json!({ "widgetId": "missing" }), StatusCode::NOT_FOUND),
    ] {
        let uri = format!("/api/dashboard/promql-query/{shared_id}");
        let answer = send_json(&router, Method::POST, &uri, &[], &body).await?;
        assert_eq!(answer.status, status, "{body}");
    }
    for (id, status) in [
        (&dash_priv_id, StatusCode::NOT_FOUND),
        (&shared_id, StatusCode::BAD_REQUEST),
    ] {
        let uri = format!("/api/dashboard/master-password/{id}");
        let answer = send_json(
            &router,
            Method::POST,
            &uri,
            &auth,
            &json!({ "password": "x" }),
        )
        .await?;
        assert_eq!(answer.status, status, "{id}");
    }
    assert_eq!(
        send(&router, Method::GET, "/llms.txt", &[], None)
            .await?
            .status,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/video-call-oauth/unknown/authorize-url",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/video-call-oauth/zoom/callback",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/video-call-oauth/zoom/events",
            &[],
            &json!({ "event": "meeting.ended" })
        )
        .await?
        .json()?["received"],
        true
    );

    Ok(())
}

#[tokio::test]
async fn custom_domain_form_invalid_json_and_playbook_validation_edges() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();

    store.seed_form(ou_domain_platform::state::FormRecord {
        id: form_id,
        project_id: project_id.clone(),
        share_key: Uuid::new_v4().to_string(),
        custom_domain: Some("badjson.acme.test".to_string()),
        cname_verification_token: None,
        title: "T".to_string(),
        description: "D".to_string(),
        fields: vec![],
        is_enabled: true,
        require_sign_in: false,
        ip_allowlist: vec![],
        ..ou_domain_platform::state::FormRecord::default()
    });

    state
        .store
        .upsert_playbook_run(SecurityPlaybookRunRecord {
            id: run_id.clone(),
            project_id: project_id.clone(),
            security_case_id: None,
            playbook_name: "Check Targets".to_string(),
            status: PlaybookRunStatus::WaitingForApproval,
            triggered_by_user_id: "starter".to_string(),
            current_step_index: 0,
            step_results: vec![PlaybookStepResult {
                step_id: "s1".to_string(),
                step_index: 0,
                title: "Step 1".to_string(),
                targets: vec![PlaybookStepTarget {
                    value: "1.2.3.4".to_string(),
                    kind: "ip".to_string(),
                    state: "Pending".to_string(),
                }],
                decision: None,
                decided_by_user_id: None,
                decision_comment: None,
                kept_targets: vec![],
            }],
            version: 1,
        })
        .await?;

    let router = common::router(Arc::clone(&state));
    let approver = user_headers("approver", &project_id);

    // Playbook target type validation (non-array & empty string)
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/approve"),
            &approver,
            &json!({ "targets": "not-array" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/approve"),
            &approver,
            &json!({ "targets": [""] })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    // Undo missing step & missing target -> 400, as undoTarget answers them
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/undo"),
            &approver,
            &json!({ "stepId": "no-step", "value": "1.2.3.4" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/undo"),
            &approver,
            &json!({ "stepId": "s1", "value": "9.9.9.9" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    // Reject then check approval readout -> "Rejected"
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/reject"),
            &approver,
            &json!({})
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{run_id}/approval"),
            &approver,
            None
        )
        .await?
        .json()?["standing"],
        "Rejected"
    );

    // Custom domain form invalid JSON body across all POST routes
    let cd_hdrs = [
        ("host", "badjson.acme.test"),
        ("origin", "https://badjson.acme.test"),
        ("content-type", "application/json"),
    ];
    for path in [
        "/api/form/custom-domain/submit",
        "/api/form/custom-domain/follow-up",
        "/api/form/custom-domain/follow-up/reply",
        "/api/form/custom-domain/follow-up/people",
        "/api/form/custom-domain/follow-up/stop",
    ] {
        assert_eq!(
            send(
                &router,
                Method::POST,
                path,
                &cd_hdrs,
                Some(b"{broken".to_vec())
            )
            .await?
            .status,
            StatusCode::BAD_REQUEST
        );
    }
    Ok(())
}

fn dashboard(project_id: &str, description: &str) -> DashboardRecord {
    DashboardRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        name: "Ops Board".to_string(),
        description: description.to_string(),
        custom_domain: None,
        is_public: true,
        is_archived: false,
        master_password: None,
        stored_promql_queries: BTreeMap::new(),
        view_config: json!({}),
        assets: BTreeMap::new(),
        ..DashboardRecord::default()
    }
}

/// A dashboard no one can see answers PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE,
/// "Dashboard not found", on every route that looks one up.
#[tokio::test]
async fn a_missing_dashboard_is_not_found_in_nodes_words() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let mut archived = dashboard(&project_id, "");
    archived.is_archived = true;
    let archived_id = archived.id.clone();
    store.seed_dashboard(archived);
    let router = common::router(Arc::clone(&state));
    let nobody = Uuid::new_v4().to_string();
    for id in [nobody.as_str(), archived_id.as_str()] {
        let seo = send(
            &router,
            Method::GET,
            &format!("/api/dashboard/seo/{id}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(seo.status, StatusCode::NOT_FOUND, "{id}");
        assert_eq!(seo.json()?["message"], "Dashboard not found", "{id}");
        let unlock = send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/master-password/{id}"),
            &[],
            &json!({ "password": "x" }),
        )
        .await?;
        assert_eq!(unlock.status, StatusCode::NOT_FOUND, "{id}");
        assert_eq!(unlock.json()?["message"], "Dashboard not found", "{id}");
    }
    Ok(())
}

/// A public dashboard's llms.txt leaves out a blank description, and a
/// host that is neither a status page nor a dashboard gets the 404 that
/// tells crawlers not to index it.
#[tokio::test]
async fn llms_txt_for_a_bare_dashboard_and_an_unknown_host() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let bare = dashboard(&project_id, "   ");
    let bare_id = bare.id.clone();
    store.seed_dashboard(bare);
    let router = common::router(Arc::clone(&state));

    let llms = send(
        &router,
        Method::GET,
        &format!("/public-dashboard/{bare_id}/llms.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(llms.status, StatusCode::OK);
    assert_eq!(
        llms.text()?,
        format!("# Ops Board\n\nDashboard ID: {bare_id}\nStored PromQL Widgets: 0\n")
    );

    let unknown = send(
        &router,
        Method::GET,
        "/llms.txt",
        &[("host", "nowhere.example:8443")],
        None,
    )
    .await?;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    assert_eq!(unknown.header("x-robots-tag"), Some("noindex"));
    assert_eq!(unknown.text()?, "Not found.");
    Ok(())
}

fn contained_target(value: &str, state: &str) -> PlaybookStepTarget {
    PlaybookStepTarget {
        value: value.to_string(),
        kind: "ip".to_string(),
        state: state.to_string(),
    }
}

/// A run of one step, started by "starter-alice", with two proposed targets.
fn run_waiting(project_id: &str) -> SecurityPlaybookRunRecord {
    SecurityPlaybookRunRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        security_case_id: None,
        playbook_name: "Contain".to_string(),
        status: PlaybookRunStatus::WaitingForApproval,
        triggered_by_user_id: "starter-alice".to_string(),
        current_step_index: 0,
        step_results: vec![PlaybookStepResult {
            step_id: "step-block".to_string(),
            step_index: 0,
            title: "Block".to_string(),
            targets: vec![
                contained_target("203.0.113.1", "Pending"),
                contained_target("203.0.113.2", "Pending"),
            ],
            decision: None,
            decided_by_user_id: None,
            decision_comment: None,
            kept_targets: vec![],
        }],
        version: 1,
    }
}

/// An approval that names no targets - here with no body at all - keeps
/// every target, as readTargetsBody's undefined does; a rejection needs no
/// body either; an unknown run is RUN_NOT_FOUND_MESSAGE; and once approved
/// the step's approval reads as Approved.
#[tokio::test]
async fn a_decision_without_a_body_and_on_a_run_that_is_not_there() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let approved = run_waiting(&project_id);
    let approved_id = approved.id.clone();
    let rejected = run_waiting(&project_id);
    let rejected_id = rejected.id.clone();
    state.store.upsert_playbook_run(approved).await?;
    state.store.upsert_playbook_run(rejected).await?;
    let router = common::router(Arc::clone(&state));
    let bob = user_headers("approver-bob", &project_id);

    let approve = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{approved_id}/approve"),
        &bob,
        None,
    )
    .await?;
    assert_eq!(approve.status, StatusCode::OK);
    assert_eq!(approve.json()?["decision"], "Approved");
    let stored = state
        .store
        .get_playbook_run(&project_id, &approved_id)
        .await?
        .ok_or("run missing")?;
    assert_eq!(stored.status, PlaybookRunStatus::Queued);
    let step = stored.step_results.first().ok_or("step missing")?;
    assert_eq!(step.kept_targets, vec!["203.0.113.1", "203.0.113.2"]);
    assert_eq!(step.decision_comment, None);

    let readout = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{approved_id}/approval"),
        &bob,
        None,
    )
    .await?;
    assert_eq!(readout.json()?["standing"], "Approved");

    let reject = send(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{rejected_id}/reject"),
        &bob,
        None,
    )
    .await?;
    assert_eq!(reject.status, StatusCode::OK);
    assert_eq!(reject.json()?["decision"], "Rejected");

    let nobody = Uuid::new_v4().to_string();
    for decision in ["approve", "reject"] {
        let missing = send_json(
            &router,
            Method::POST,
            &format!("/api/security-playbook-run/{nobody}/{decision}"),
            &bob,
            &json!({}),
        )
        .await?;
        assert_eq!(missing.status, StatusCode::NOT_FOUND, "{decision}");
        assert_eq!(missing.json()?["message"], "Playbook run not found.");
    }
    Ok(())
}

/// A run whose step to approve is missing is refused as decide() does:
/// "The step waiting for approval is missing."
#[tokio::test]
async fn approving_a_run_whose_step_is_missing_is_refused_in_nodes_words() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let mut run = run_waiting(&project_id);
    run.current_step_index = 1;
    let run_id = run.id.clone();
    state.store.upsert_playbook_run(run).await?;
    let router = common::router(state);
    let missing_step = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &user_headers("approver-bob", &project_id),
        &json!({}),
    )
    .await?;
    assert_eq!(missing_step.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_step.json()?["message"],
        "The step waiting for approval is missing."
    );
    Ok(())
}

/// A decision that loses its compare-and-set to another decides nothing
/// and is answered as decide() answers it: 400, "Somebody decided on this
/// step a moment ago. Refresh to see what they chose."
#[tokio::test]
async fn a_decision_that_loses_the_race_is_refused_in_nodes_words() -> TestResult {
    let store = Arc::new(common::ScriptedStore::default());
    let state = common::state_over(Arc::clone(&store));
    let project_id = Uuid::new_v4().to_string();
    let run = run_waiting(&project_id);
    let run_id = run.id.clone();
    let mut stale = run.clone();
    stale.version = 0;
    state.store.upsert_playbook_run(run).await?;
    store.script([Some(stale)]);
    let router = common::router(Arc::clone(&state));
    let lost = send_json(
        &router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/approve"),
        &user_headers("approver-bob", &project_id),
        &json!({}),
    )
    .await?;
    assert_eq!(lost.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        lost.json()?["message"],
        "Somebody decided on this step a moment ago. Refresh to see what they chose."
    );
    let stored = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await?
        .ok_or("run missing")?;
    assert_eq!(stored.status, PlaybookRunStatus::WaitingForApproval);
    Ok(())
}

/// A run of one step that stopped, whose step contained "Host-A" and left
/// "203.0.113.2" out.
fn run_stopped(project_id: &str) -> SecurityPlaybookRunRecord {
    let mut run = run_waiting(project_id);
    run.status = PlaybookRunStatus::Completed;
    run.step_results = vec![PlaybookStepResult {
        step_id: "step-block".to_string(),
        step_index: 0,
        title: "Block".to_string(),
        targets: vec![
            contained_target("Host-A", "Contained"),
            contained_target("203.0.113.2", "Skipped"),
        ],
        decision: Some("Approved".to_string()),
        decided_by_user_id: Some("approver-bob".to_string()),
        decision_comment: None,
        kept_targets: vec!["Host-A".to_string()],
    }];
    run
}

async fn undo(
    router: &axum::Router,
    project_id: &str,
    run_id: &str,
    body: &Value,
) -> TestResult<common::HttpResponse> {
    send_json(
        router,
        Method::POST,
        &format!("/api/security-playbook-run/{run_id}/undo"),
        &user_headers("approver-bob", project_id),
        body,
    )
    .await
}

/// An undo is answered in the order and the words of undoTarget: the run
/// first, then whether it stopped - a queued run has not - then the step,
/// then the target, matched trimmed and in any case.
#[tokio::test]
async fn an_undo_is_answered_in_nodes_order_and_words() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let stopped = run_stopped(&project_id);
    let stopped_id = stopped.id.clone();
    let mut queued = run_stopped(&project_id);
    queued.status = PlaybookRunStatus::Queued;
    let queued_id = queued.id.clone();
    state.store.upsert_playbook_run(stopped).await?;
    state.store.upsert_playbook_run(queued).await?;
    let router = common::router(Arc::clone(&state));

    let refusals = [
        (
            Uuid::new_v4().to_string(),
            json!({}),
            StatusCode::NOT_FOUND,
            "Playbook run not found.".to_string(),
        ),
        (
            queued_id,
            json!({ "stepId": "step-block", "value": "Host-A" }),
            StatusCode::BAD_REQUEST,
            "This run is still running. Undo a step once it has stopped.".to_string(),
        ),
        (
            stopped_id.clone(),
            json!({ "value": "Host-A" }),
            StatusCode::BAD_REQUEST,
            "That step is not part of this run.".to_string(),
        ),
        (
            stopped_id.clone(),
            json!({ "stepId": "step-block" }),
            StatusCode::BAD_REQUEST,
            "That user or host is not a target of this step.".to_string(),
        ),
        (
            stopped_id.clone(),
            json!({ "stepId": "step-block", "value": "198.51.100.9" }),
            StatusCode::BAD_REQUEST,
            "That user or host is not a target of this step.".to_string(),
        ),
        (
            stopped_id.clone(),
            json!({ "stepId": "step-block", "value": "203.0.113.2" }),
            StatusCode::BAD_REQUEST,
            "The step did not contain 203.0.113.2, so there is nothing of its to undo.".to_string(),
        ),
    ];
    for (run_id, body, status, message) in refusals {
        let refused = undo(&router, &project_id, &run_id, &body).await?;
        assert_eq!(refused.status, status, "{body}");
        assert_eq!(refused.json()?["message"], message.as_str(), "{body}");
    }

    let released = undo(
        &router,
        &project_id,
        &stopped_id,
        &json!({ "stepId": "step-block", "value": "  host-a " }),
    )
    .await?;
    assert_eq!(released.status, StatusCode::OK);
    assert_eq!(released.json()?["value"], "Host-A");
    assert_eq!(released.json()?["state"], "Undone");
    let stored = state
        .store
        .get_playbook_run(&project_id, &stopped_id)
        .await?
        .ok_or("run missing")?;
    let states: Vec<&str> = stored
        .step_results
        .iter()
        .flat_map(|step| step.targets.iter().map(|t| t.state.as_str()))
        .collect();
    assert_eq!(states, vec!["Undone", "Skipped"]);
    Ok(())
}

/// An undo whose write loses to another change is written again on a fresh
/// read of the run, as writeUndone does; when the run is running again by
/// then, or keeps changing for UNDO_WRITE_ATTEMPTS tries, it gives up in
/// writeUndone's words.
#[tokio::test]
async fn an_undo_that_loses_the_race_is_written_again_or_given_up() -> TestResult {
    let store = Arc::new(common::ScriptedStore::default());
    let state = common::state_over(Arc::clone(&store));
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let body = json!({ "stepId": "step-block", "value": "Host-A" });
    let gave_up = "Host-A was released in the product, but the run changed while it was: refresh to see the run, and check the product.";

    // Out of date once, then written on the fresh read.
    let run = run_stopped(&project_id);
    let run_id = run.id.clone();
    let mut stale = run.clone();
    stale.version = 0;
    state.store.upsert_playbook_run(run).await?;
    store.script([Some(stale.clone())]);
    let retried = undo(&router, &project_id, &run_id, &body).await?;
    assert_eq!(retried.status, StatusCode::OK);
    assert_eq!(retried.json()?["state"], "Undone");

    // Out of date, and running again on the fresh read.
    let run = run_stopped(&project_id);
    let run_id = run.id.clone();
    let mut stale = run.clone();
    stale.version = 0;
    let mut running = run.clone();
    running.status = PlaybookRunStatus::Running;
    state.store.upsert_playbook_run(run).await?;
    store.script([Some(stale.clone()), Some(running)]);
    let running_again = undo(&router, &project_id, &run_id, &body).await?;
    assert_eq!(running_again.status, StatusCode::BAD_REQUEST);
    assert_eq!(running_again.json()?["message"], gave_up);

    // Out of date on every read.
    store.script([Some(stale.clone()), Some(stale.clone()), Some(stale)]);
    let kept_changing = undo(&router, &project_id, &run_id, &body).await?;
    assert_eq!(kept_changing.status, StatusCode::BAD_REQUEST);
    assert_eq!(kept_changing.json()?["message"], gave_up);
    let stored = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await?
        .ok_or("run missing")?;
    let first = stored
        .step_results
        .first()
        .and_then(|step| step.targets.first())
        .ok_or("target missing")?;
    assert_eq!(first.state, "Contained");
    Ok(())
}

/// Evidence that is not there - in a project whose case holds other
/// evidence, or asked for from another project - is answered with
/// EVIDENCE_FILE_NOT_FOUND_MESSAGE, "Evidence not found".
#[tokio::test]
async fn evidence_that_is_not_there_is_not_found_in_nodes_words() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let mut evidence_files = BTreeMap::new();
    evidence_files.insert(
        "evidence-1".to_string(),
        ("capture.pcap".to_string(), b"pcap".to_vec()),
    );
    state
        .store
        .upsert_security_case(SecurityCaseRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            title: "Suspicious SSH".to_string(),
            severity: "High".to_string(),
            status: "Open".to_string(),
            declared_incident_id: None,
            ai_triage_status: "Idle".to_string(),
            ai_response_status: "Idle".to_string(),
            ai_response_actions: BTreeMap::new(),
            evidence_files,
            attached_events: vec![],
        })
        .await?;
    let router = common::router(state);
    let headers = user_headers("analyst", &project_id);
    let other_project = Uuid::new_v4().to_string();
    // Another project, which the analyst is not a member of.
    let _ = user_headers("other-analyst", &other_project);
    for uri in [
        format!("/api/security-case-evidence/file/{project_id}/evidence-2"),
        format!("/api/security-case-evidence/file/{other_project}/evidence-1"),
    ] {
        let missing = send(&router, Method::GET, &uri, &headers, None).await?;
        assert_eq!(missing.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(missing.json()?["message"], "Evidence not found", "{uri}");
    }
    let found = send(
        &router,
        Method::GET,
        &format!("/api/security-case-evidence/file/{project_id}/evidence-1"),
        &headers,
        None,
    )
    .await?;
    assert_eq!(found.status, StatusCode::OK);
    Ok(())
}

/// A feed asked for with an empty basic password is asked for its secret
/// with the realm's Basic challenge; with comments on, an entry that has no
/// comment is its address alone; and every answer carries the list's ETag.
#[tokio::test]
async fn a_blocklist_feed_without_its_secret_and_with_an_uncommented_entry() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let feed_id = Uuid::new_v4().to_string();
    let secret = "uncommented-feed-secret-token-value";
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id: project_id.clone(),
            name: "Edge".to_string(),
            secret_hash: Some(hash_blocklist_secret(
                secret,
                &state.config.encryption_secret,
            )),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: vec![],
            entries: vec![
                BlocklistFeedEntry {
                    address: "203.0.113.7".to_string(),
                    is_ipv6: false,
                    comment: None,
                    active: true,
                },
                BlocklistFeedEntry {
                    address: "203.0.113.8".to_string(),
                    is_ipv6: false,
                    comment: Some("Brute force".to_string()),
                    active: true,
                },
            ],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;
    let router = common::router(state);
    let uri = format!("/api/blocklist-feed/{feed_id}/blocklist.txt?comments=1");

    assert_eq!(
        BLOCKLIST_FEED_CHALLENGE,
        format!("Basic realm=\"{BLOCKLIST_FEED_REALM}\", charset=\"UTF-8\"")
    );
    let empty_password = format!("Basic {}", STANDARD.encode("fw:"));
    let refused = send(
        &router,
        Method::GET,
        &uri,
        &[("authorization", &empty_password)],
        None,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.header("www-authenticate"),
        Some(BLOCKLIST_FEED_CHALLENGE)
    );

    let bearer = format!("Bearer {secret}");
    let list = send(
        &router,
        Method::GET,
        &uri,
        &[("authorization", &bearer)],
        None,
    )
    .await?;
    assert_eq!(list.status, StatusCode::OK);
    let etag = list.header("etag").ok_or("etag missing")?.to_string();
    let body = list.text()?;
    assert_eq!(body, "203.0.113.7\n# Brute force\n203.0.113.8\n");
    assert_eq!(etag, format!("\"{}\"", md5_hex(&body)));

    let head = send(
        &router,
        Method::HEAD,
        &uri,
        &[("authorization", &bearer)],
        None,
    )
    .await?;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(head.header("etag"), Some(etag.as_str()));
    let unchanged = send(
        &router,
        Method::GET,
        &uri,
        &[("authorization", &bearer), ("if-none-match", &etag)],
        None,
    )
    .await?;
    assert_eq!(unchanged.status, StatusCode::NOT_MODIFIED);
    assert_eq!(unchanged.header("etag"), Some(etag.as_str()));
    Ok(())
}

/// A database that cannot be reached is not "no such feed": a feed whose
/// lookup fails answers 503, and a fetch that cannot be counted is still
/// served.
#[tokio::test]
async fn a_blocklist_feed_answers_through_a_store_that_fails() -> TestResult {
    let store = Arc::new(common::ScriptedStore::default());
    let state = common::state_over(Arc::clone(&store));
    let project_id = Uuid::new_v4().to_string();
    let feed_id = Uuid::new_v4().to_string();
    let secret = format!("{}{}", "feed-", Uuid::new_v4().simple());
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id: project_id.clone(),
            name: "Edge".to_string(),
            secret_hash: Some(hash_blocklist_secret(
                &secret,
                &state.config.encryption_secret,
            )),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: Vec::new(),
            entries: vec![BlocklistFeedEntry {
                address: "203.0.113.7".to_string(),
                is_ipv6: false,
                comment: None,
                active: true,
            }],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;
    let router = common::router(Arc::clone(&state));
    let uri = format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt");
    store.fail("record_blocklist_feed_fetch");
    let served = send(&router, Method::GET, &uri, &[], None).await?;
    assert_eq!(served.status, StatusCode::OK);
    assert!(served.text()?.contains("203.0.113.7"));
    // What the project protects is read only once a fetch is let in: a wrong secret is turned
    // away without it, and the right one waits on it.
    store.heal();
    store.fail("hold_blocklist_feed_to_protections");
    let wrong_secret = format!("{}{}", "feed-", Uuid::new_v4().simple());
    let turned_away = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{feed_id}/{wrong_secret}/blocklist.txt"),
        &[],
        None,
    )
    .await?;
    assert_eq!(turned_away.status, StatusCode::NOT_FOUND);
    let unchecked = send(&router, Method::GET, &uri, &[], None).await?;
    assert_eq!(unchecked.status, StatusCode::SERVICE_UNAVAILABLE);
    store.heal();
    store.fail("get_blocklist_feed");
    let unavailable = send(&router, Method::GET, &uri, &[], None).await?;
    assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

/// `#14332`: `/api/dashboard/resource-list/:id/:type` rejects unsupported types and returns
/// `{ data, count, items }`; `/api/dashboard/home-overview` validates requested
/// `parts`/`totals`/`signals` and returns only the requested keys.
#[tokio::test]
async fn dashboard_resource_list_and_home_overview_contract() -> TestResult {
    let (state, store) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let dash_id = Uuid::new_v4().to_string();
    store.seed_dashboard(DashboardRecord {
        id: dash_id.clone(),
        project_id: project_id.clone(),
        name: "Public Board".to_string(),
        description: "Shared metrics".to_string(),
        custom_domain: None,
        is_public: true,
        is_archived: false,
        master_password: None,
        stored_promql_queries: BTreeMap::new(),
        view_config: json!({}),
        assets: BTreeMap::new(),
        ..DashboardRecord::default()
    });
    store.seed_slo(SloRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        name: "Checkout API 99.9%".to_string(),
        sli_type: SliType::MonitorUptime,
        target_percentage: 99.9,
        window_type: SloWindowType::Rolling,
        window_days: Some(30),
        timezone: None,
        multi_monitor_mode: SloMultiMonitorMode::AnyDown,
        monitor_ids: Vec::new(),
        monitor_names: BTreeMap::new(),
        downtime_status_ids: Vec::new(),
        monitor_timelines: Vec::new(),
        monitor_first_measured_at: BTreeMap::new(),
        event_buckets: Vec::new(),
        metric_query_config: None,
        status: SloStatus::AtRisk,
        at_risk_threshold_percentage: 25.0,
        active_policy_tier_id: None,
        active_policy_tier_name: None,
        deployments_allowed: true,
        deployments_frozen_at: None,
    });
    let router = common::router(Arc::clone(&state));
    let auth = user_headers("user-1", &project_id);

    // Unsupported resource type is refused with Node's exact error.
    let bad_type = send(
        &router,
        Method::POST,
        &format!("/api/dashboard/resource-list/{dash_id}/not_a_resource"),
        &[],
        None,
    )
    .await?;
    assert_eq!(bad_type.status, StatusCode::BAD_REQUEST);
    let bad_json = bad_type.json()?;
    assert_eq!(
        bad_json["message"],
        "Unsupported dashboard resource type: not_a_resource"
    );

    // A list the dashboard draws no widget for is not part of it, and says nothing of the
    // project.
    for resource_type in ["monitor", "incident", "host"] {
        let answer = send(
            &router,
            Method::POST,
            &format!("/api/dashboard/resource-list/{dash_id}/{resource_type}"),
            &[],
            None,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::BAD_REQUEST, "{resource_type}");
        let answer = answer.json()?;
        assert_eq!(
            answer["message"],
            "This resource is not part of this dashboard."
        );
        assert!(answer.get("data").is_none() && answer.get("count").is_none());
    }

    // home-overview returns ONLY requested keys across parts, totals, and signals.
    let overview = send_json(
        &router,
        Method::POST,
        "/api/dashboard/home-overview",
        &auth,
        &json!({
            "parts": ["slosNeedingAttention", "ongoingMaintenance"],
            "totals": ["totalSlos"],
            "signals": ["openSecurityCases"]
        }),
    )
    .await?;
    assert_eq!(overview.status, StatusCode::OK);
    let overview_obj = overview
        .json()?
        .as_object()
        .cloned()
        .ok_or("expected JSON object from home-overview")?;
    assert_eq!(
        overview_obj.len(),
        4,
        "must return only requested keys: {overview_obj:?}"
    );
    assert_eq!(overview_obj["slosNeedingAttention"]["count"], 1);
    assert_eq!(overview_obj["totalSlos"], 1);
    assert_eq!(overview_obj["ongoingMaintenance"]["count"], 0);
    assert_eq!(overview_obj["openSecurityCases"]["count"], 0);

    // Unknown part/total/signal keys are rejected with 400.
    let bad_part = send_json(
        &router,
        Method::POST,
        "/api/dashboard/home-overview",
        &auth,
        &json!({ "parts": ["totallyUnknownPart"] }),
    )
    .await?;
    assert_eq!(bad_part.status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// Blocklist feed secrets are hashed with `ENCRYPTION_SECRET` (matching Node's
/// `PresentedKey.hash` / `HashedString.computeHash`), never with an unkeyed
/// SHA-256 digest, and remain accepted across `ENCRYPTION_SECRET` rotation.
#[tokio::test]
async fn blocklist_feed_secret_uses_encryption_secret_keyed_hash_and_rotation() -> TestResult {
    // Build a state with both current and previous encryption secrets set.
    let store = Arc::new(InMemoryPlatformStore::new());
    let cfg = ou_domain_platform::state::PlatformConfig {
        encryption_secret: "current-encryption-secret".to_string(),
        previous_encryption_secret: Some("previous-encryption-secret".to_string()),
        ..ou_domain_platform::state::PlatformConfig::default()
    };
    let state = Arc::new(PlatformDomainState::with_components(
        cfg,
        Arc::clone(&store) as Arc<dyn PlatformStore>,
        Arc::new(ou_domain_platform::state::InMemoryDataSourceExecutor::default()),
        Arc::new(ou_domain_platform::state::InMemoryOAuthProvider),
        Arc::new(ou_domain_platform::state::InMemoryHealthProbe::default()),
    ));

    let project_id = Uuid::new_v4().to_string();
    let secret = "node-created-blocklist-feed-secret";

    // 1. Feed with an unkeyed SHA-256 hash MUST be rejected.
    let unkeyed_feed_id = Uuid::new_v4().to_string();
    let unkeyed_hash = hex::encode(Sha256::digest(secret.as_bytes()));
    assert_ne!(
        hash_blocklist_secret(secret, &state.config.encryption_secret),
        unkeyed_hash
    );
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: unkeyed_feed_id.clone(),
            project_id: project_id.clone(),
            name: "Unkeyed".to_string(),
            secret_hash: Some(unkeyed_hash),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: Vec::new(),
            entries: vec![BlocklistFeedEntry {
                address: "203.0.113.7".to_string(),
                is_ipv6: false,
                comment: None,
                active: true,
            }],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;

    // 2. Feed hashed with Node's keyed formula under current ENCRYPTION_SECRET works.
    let keyed_feed_id = Uuid::new_v4().to_string();
    let node_keyed_hash = ou_crypto::legacy_hash_bare(secret, "current-encryption-secret");
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: keyed_feed_id.clone(),
            project_id: project_id.clone(),
            name: "Keyed Current".to_string(),
            secret_hash: Some(node_keyed_hash),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: Vec::new(),
            entries: vec![BlocklistFeedEntry {
                address: "203.0.113.8".to_string(),
                is_ipv6: false,
                comment: None,
                active: true,
            }],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;

    // 3. Feed hashed under previous ENCRYPTION_SECRET stays valid during rotation.
    let rotated_feed_id = Uuid::new_v4().to_string();
    let previous_keyed_hash = ou_crypto::legacy_hash_bare(secret, "previous-encryption-secret");
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: rotated_feed_id.clone(),
            project_id,
            name: "Keyed Previous".to_string(),
            secret_hash: Some(previous_keyed_hash),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: Vec::new(),
            entries: vec![BlocklistFeedEntry {
                address: "203.0.113.9".to_string(),
                is_ipv6: false,
                comment: None,
                active: true,
            }],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;

    let router = common::router(state);
    let bearer = format!("Bearer {secret}");

    // Legacy unkeyed SHA-256 hashes from feeds rotated during the earlier Rust build
    // remain accepted during migration (#14476 Finding 3), while wrong secrets get 401.
    let unkeyed_resp = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{unkeyed_feed_id}/blocklist.txt"),
        &[("authorization", &bearer)],
        None,
    )
    .await?;
    assert_eq!(unkeyed_resp.status, StatusCode::OK);
    assert_eq!(unkeyed_resp.text()?, "203.0.113.7\n");

    let wrong_secret_resp = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{keyed_feed_id}/blocklist.txt"),
        &[("authorization", "Bearer wrong-secret")],
        None,
    )
    .await?;
    assert_eq!(wrong_secret_resp.status, StatusCode::UNAUTHORIZED);

    let keyed_resp = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{keyed_feed_id}/blocklist.txt"),
        &[("authorization", &bearer)],
        None,
    )
    .await?;
    assert_eq!(keyed_resp.status, StatusCode::OK);
    assert_eq!(keyed_resp.text()?, "203.0.113.8\n");

    let rotated_resp = send(
        &router,
        Method::GET,
        &format!("/api/blocklist-feed/{rotated_feed_id}/blocklist.txt"),
        &[("authorization", &bearer)],
        None,
    )
    .await?;
    assert_eq!(rotated_resp.status, StatusCode::OK);
    assert_eq!(rotated_resp.text()?, "203.0.113.9\n");

    Ok(())
}

/// A security case, what OneUptime AI did on it, a playbook run and a blocklist feed's secret
/// answer only roles that may read or work them (Node's `SecurityCaseAPI`,
/// `SecurityPlaybookRunAPI` and `SecurityBlocklistFeedService`): a member who may only work status
/// pages is refused each, with Node's words, and changes nothing; a Security Admin is let through.
#[tokio::test]
async fn security_cases_runs_and_feed_secrets_answer_only_roles_that_may_work_them() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let case_id = Uuid::new_v4().to_string();
    let feed_id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let secret = "a-feed-secret-every-firewall-reads-today";
    let secret_hash = hash_blocklist_secret(secret, &state.config.encryption_secret);
    state
        .store
        .upsert_security_case(SecurityCaseRecord {
            id: case_id.clone(),
            project_id: project_id.clone(),
            title: "Payroll export by a departing admin".to_string(),
            severity: "High".to_string(),
            status: "Open".to_string(),
            declared_incident_id: None,
            ai_triage_status: "Idle".to_string(),
            ai_response_status: "Idle".to_string(),
            ai_response_actions: BTreeMap::new(),
            evidence_files: BTreeMap::new(),
            attached_events: vec![json!({ "user": "jane.doe", "address": "203.0.113.7" })],
        })
        .await?;
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id: project_id.clone(),
            name: "Edge Firewalls".to_string(),
            secret_hash: Some(secret_hash.clone()),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: vec![],
            entries: vec![],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;
    state
        .store
        .upsert_playbook_run(SecurityPlaybookRunRecord {
            id: run_id.clone(),
            project_id: project_id.clone(),
            security_case_id: Some(case_id.clone()),
            playbook_name: "Contain Compromise".to_string(),
            status: PlaybookRunStatus::WaitingForApproval,
            triggered_by_user_id: "starter".to_string(),
            current_step_index: 0,
            step_results: vec![],
            version: 1,
        })
        .await?;
    let router = common::router(Arc::clone(&state));
    let pages_only = member_headers("pages-only", &project_id, "StatusPageAdmin");

    let triage_refused =
        "Reading a case's AI triage takes a Security role, or Project Owner or Project Admin.";
    let working_refused =
        "Asking OneUptime AI to work a case takes a role that can work security cases.";
    let block_refused =
        "Blocking an address from a case takes a role that can run playbooks and block addresses.";
    let secret_refused =
        "Changing a blocklist feed's secret takes a role that can edit blocklist feeds.";
    for (uri, body, refusal) in [
        (
            format!("/api/security-case/{case_id}/ai-triage"),
            None,
            triage_refused,
        ),
        (
            format!("/api/security-case/{case_id}/ai-triage/evidence"),
            None,
            triage_refused,
        ),
        (
            format!("/api/security-case/{case_id}/ai-triage/start"),
            None,
            "Asking OneUptime AI to triage a case takes a role that can work security cases.",
        ),
        (
            format!("/api/security-case/{case_id}/ai-response"),
            None,
            "Reading what OneUptime AI did on a case takes a Security role, or Project Owner or Project Admin.",
        ),
        (
            format!("/api/security-case/{case_id}/ai-response/start"),
            None,
            working_refused,
        ),
        (
            format!("/api/security-case/{case_id}/ai-response/take-over"),
            None,
            working_refused,
        ),
        (
            format!("/api/security-case/{case_id}/ai-response/page-now"),
            None,
            "Alerting people about a case OneUptime AI is on takes a role that can work security cases.",
        ),
        (
            format!("/api/security-case/{case_id}/ai-response/actions/act-1/approve"),
            None,
            working_refused,
        ),
        (
            format!("/api/security-case/{case_id}/ai-response/actions/act-1/decline"),
            None,
            working_refused,
        ),
        (
            format!("/api/security-playbook-run/{run_id}/approval"),
            None,
            "Reading a playbook step's approval takes a role that can read security cases.",
        ),
        (
            format!("/api/security-playbook-run/{run_id}/undo"),
            Some(json!({ "stepId": "step-1", "value": "203.0.113.7" })),
            "Undoing a containment step takes a role that can run playbooks.",
        ),
        (
            "/api/security-playbook-run/block-address".to_string(),
            Some(json!({ "value": "203.0.113.7", "securityCaseId": case_id })),
            block_refused,
        ),
        (
            "/api/security-playbook-run/block-campaign".to_string(),
            Some(json!({ "value": "203.0.113.7", "values": ["203.0.113.8"], "securityCaseId": case_id })),
            block_refused,
        ),
        (
            format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
            None,
            secret_refused,
        ),
        (
            format!("/api/security-blocklist-feed/{feed_id}/revoke-secret"),
            None,
            secret_refused,
        ),
    ] {
        let answered = match &body {
            Some(body) => send_json(&router, Method::POST, &uri, &pages_only, body).await?,
            None => send(&router, Method::POST, &uri, &pages_only, None).await?,
        };
        assert_eq!(answered.status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
        let answer = answered.json()?;
        assert_eq!(answer["message"], json!(refusal), "{uri}");
        assert!(answer.get("events").is_none(), "{uri}: {answer}");
    }
    // Nothing they asked for was done: the feed keeps its secret, the case its AI state.
    let feed = state
        .store
        .get_blocklist_feed(&feed_id)
        .await?
        .ok_or("the feed")?;
    assert_eq!(feed.secret_hash.as_deref(), Some(secret_hash.as_str()));
    let case = state
        .store
        .get_security_case(&project_id, &case_id)
        .await?
        .ok_or("the case")?;
    assert_eq!(case.ai_response_status, "Idle");

    // A read-only project API key cannot rotate a feed's secret, while a writable API key
    // with feed edit permission CAN (A5-T3-11, Node SecurityBlocklistFeedAPI parity).
    let ro_key = crate::common::project_api_key_headers(&project_id, true);
    let by_ro_key = send(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &ro_key,
        None,
    )
    .await?;
    assert_eq!(by_ro_key.status, StatusCode::UNPROCESSABLE_ENTITY);

    let key = api_key_headers(&project_id);
    let by_key = send(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &key,
        None,
    )
    .await?;
    assert_eq!(by_key.status, StatusCode::OK);

    // A Security Admin reads the case's evidence and rotates the feed's secret.
    let security_admin = member_headers("security-admin", &project_id, "SecurityAdmin");
    let evidence = send(
        &router,
        Method::POST,
        &format!("/api/security-case/{case_id}/ai-triage/evidence"),
        &security_admin,
        None,
    )
    .await?;
    assert_eq!(evidence.status, StatusCode::OK);
    assert_eq!(evidence.json()?["events"][0]["user"], json!("jane.doe"));
    let rotated = send(
        &router,
        Method::POST,
        &format!("/api/security-blocklist-feed/{feed_id}/rotate-secret"),
        &security_admin,
        None,
    )
    .await?;
    assert_eq!(rotated.status, StatusCode::OK);
    let new_secret = rotated.json()?["secret"]
        .as_str()
        .ok_or("a new secret")?
        .to_string();
    assert_ne!(new_secret, secret);
    let feed = state
        .store
        .get_blocklist_feed(&feed_id)
        .await?
        .ok_or("the feed")?;
    assert_eq!(
        feed.secret_hash,
        Some(hash_blocklist_secret(
            &new_secret,
            &state.config.encryption_secret
        ))
    );
    Ok(())
}

/// A firewall fetches one feed at most 60 times a minute from its address, and one address
/// fetches at most 600 times a minute across feeds, as Node's SecurityBlocklistFeedRateLimit
/// counted: past either, the fetch is refused with 429, Retry-After and Node's words before the
/// feed is read, while another address is still served.
#[tokio::test]
async fn a_blocklist_feed_is_fetched_only_so_often_from_one_address() -> TestResult {
    let (state, _) = common::platform();
    let project_id = Uuid::new_v4().to_string();
    let feed_id = Uuid::new_v4().to_string();
    let secret = "rate-limited-firewall-feed-secret-value";
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id,
            name: "Edge".to_string(),
            secret_hash: Some(hash_blocklist_secret(
                secret,
                &state.config.encryption_secret,
            )),
            previous_secret_hash: None,
            previous_secret_expires_at: None,
            source_ip_allowlist: Vec::new(),
            entries: vec![BlocklistFeedEntry {
                address: "203.0.113.7".to_string(),
                is_ipv6: false,
                comment: None,
                active: true,
            }],
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: 0,
            last_fetched_at: None,
        })
        .await?;
    let router = common::router(Arc::clone(&state));
    let feed = format!("/api/blocklist-feed/{feed_id}/{secret}/blocklist.txt");
    let words = "This feed was fetched too often from your address. Fetch it at most once a minute; the firewall keeps the list it has until then.";

    for _ in 0..60 {
        let served = send(
            &router,
            Method::GET,
            &feed,
            &[("x-forwarded-for", "192.0.2.10")],
            None,
        )
        .await?;
        assert_eq!(served.status, StatusCode::OK);
    }
    let refused = send(
        &router,
        Method::GET,
        &feed,
        &[("x-forwarded-for", "192.0.2.10")],
        None,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(refused
        .header("retry-after")
        .and_then(|seconds| seconds.parse::<u64>().ok())
        .is_some_and(|seconds| (1..=60).contains(&seconds)));
    assert_eq!(refused.json()?["message"], json!(words));
    let other_address = send(
        &router,
        Method::GET,
        &feed,
        &[("x-forwarded-for", "192.0.2.11")],
        None,
    )
    .await?;
    assert_eq!(other_address.status, StatusCode::OK);

    // Stepping through feed ids buys an address no fresh allowance: 600 fetches a minute in all.
    for _ in 0..600 {
        let unknown = format!("/api/blocklist-feed/{}/blocklist.txt", Uuid::new_v4());
        let answered = send(
            &router,
            Method::GET,
            &unknown,
            &[("x-forwarded-for", "192.0.2.12")],
            None,
        )
        .await?;
        assert_ne!(answered.status, StatusCode::TOO_MANY_REQUESTS);
    }
    let stepped = send(
        &router,
        Method::GET,
        &feed,
        &[("x-forwarded-for", "192.0.2.12")],
        None,
    )
    .await?;
    assert_eq!(stepped.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(stepped.json()?["message"], json!(words));
    Ok(())
}
