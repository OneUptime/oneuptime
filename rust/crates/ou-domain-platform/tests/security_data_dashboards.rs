//! Comprehensive HTTP & unit tests for Wave 6 Security Cases, Playbooks (two-person
//! rule, target narrowing, atomic CAS, per-target undo), Blocklist Feeds (constant
//! fallback, 24h rotation grace, MD5/ETag/304), Data Observability, Data Security,
//! Data Sources (100k query cap & <=100 narrowing), Dashboards/PublicDashboard,
//! Mattermost, VideoCall OAuth, and Topology.

mod common;

use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use common::{api_key_headers, send, send_json, user_headers, TestResult};
use ou_domain_platform::security_data::{
    hash_blocklist_secret, md5_hex, BLOCKLIST_FEED_CHALLENGE, BLOCKLIST_FEED_NOT_FOUND_MESSAGE,
    BLOCKLIST_FEED_REALM, DATA_SOURCE_MAX_QUERY_LENGTH, SELF_APPROVAL_REFUSED_MESSAGE,
};
use ou_domain_platform::state::{
    BlocklistFeedEntry, CalendarFeedKind, CalendarFeedRecord, CalendarShiftEvent, DashboardRecord,
    DataSourceRecord, FormFollowUpRecord, FormRecord, InMemoryDataSourceExecutor,
    InMemoryHealthProbe, InMemoryImporterClient, InMemoryOAuthProvider, InMemoryPlatformStore,
    PlatformConfig, PlatformDomainState, PlatformStore, PlaybookRunStatus, PlaybookStepResult,
    PlaybookStepTarget, ScheduledMaintenanceRecord, SecurityBlocklistFeedRecord,
    SecurityCaseRecord, SecurityPlaybookRunRecord, ShortLinkRecord, SloBurnRateRuleRecord,
    SloErrorBudgetPolicyTierRecord, SloRecord, StatusPageRecord, StatusPageSubscriberRecord,
    ToolImportRunRecord,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;
use uuid::Uuid;

#[tokio::test]
async fn security_playbook_two_person_rule_target_narrowing_cas_and_undo() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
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

    state.store.upsert_playbook_run(make_run(&run_id)).await;
    state
        .store
        .upsert_playbook_run(make_run(&reject_run_id))
        .await;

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

    // Verify narrowed/approved state and undo a contained target
    let stored = state
        .store
        .get_playbook_run(&project_id, &run_id)
        .await
        .ok_or("run missing")?;
    assert_eq!(stored.status, PlaybookRunStatus::Queued);
    // Nothing is undone while the engine has the run; it ran and stopped.
    state
        .store
        .upsert_playbook_run(SecurityPlaybookRunRecord {
            status: PlaybookRunStatus::Completed,
            ..stored
        })
        .await;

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

    // 6. One-step block-address & block-campaign
    let one_step = send_json(
        &router,
        Method::POST,
        "/api/security-playbook-run/block-address",
        &alice,
        &json!({ "address": "203.0.113.55" }),
    )
    .await?;
    assert_eq!(one_step.status, StatusCode::OK);
    assert_eq!(one_step.json()?["needsApproval"], true);

    let camp = send_json(
        &router,
        Method::POST,
        "/api/security-playbook-run/block-campaign",
        &alice,
        &json!({ "addresses": ["203.0.113.55", "203.0.113.56"] }),
    )
    .await?;
    assert_eq!(camp.status, StatusCode::OK);

    Ok(())
}

#[tokio::test]
async fn security_blocklist_feed_formats_constant_fallback_protection_and_24h_rotation_grace(
) -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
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
            secret_hash: Some(hash_blocklist_secret(initial_secret)),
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
        .await;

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
        .await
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
            .await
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
        .await
        .ok_or("feed missing")?;
    feed_unavail.protection_check_unavailable = true;
    state.store.upsert_blocklist_feed(feed_unavail).await;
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
    let state = Arc::new(PlatformDomainState::in_memory());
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
        .await;

    state
        .store
        .upsert_data_source(DataSourceRecord {
            id: ds_id.clone(),
            project_id: project_id.clone(),
            name: "Prom Main".to_string(),
            data_source_type: "Prometheus".to_string(),
            endpoint: "https://prom.internal".to_string(),
        })
        .await;

    let mut dash_assets = BTreeMap::new();
    dash_assets.insert("favicon".to_string(), b"ICO".to_vec());
    dash_assets.insert("logo".to_string(), b"LOGO".to_vec());
    dash_assets.insert("dark-theme-logo".to_string(), b"DARK".to_vec());
    let mut stored_q = BTreeMap::new();
    stored_q.insert("w-1".to_string(), "up{job=\"api\"}".to_string());

    state
        .store
        .upsert_dashboard(DashboardRecord {
            id: pub_dash_id.clone(),
            project_id: project_id.clone(),
            name: "Public SLO Board".to_string(),
            description: "Shared reliability metrics".to_string(),
            custom_domain: Some("dash.acme.test".to_string()),
            is_public: true,
            is_archived: false,
            master_password: Some("dash-pass".to_string()),
            stored_promql_queries: stored_q,
            view_config: json!({ "widgets": ["w-1"] }),
            assets: dash_assets,
        })
        .await;

    state
        .store
        .upsert_dashboard(DashboardRecord {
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
        })
        .await;

    let router = common::router(Arc::clone(&state));
    let auth = user_headers("user-1", &project_id);
    let apikey = api_key_headers(&project_id);

    // Detection rules, Security cases, AI triage/response, evidence, watchlists, campaigns, blocks
    for uri in [
        "/api/detection-rule/draft-with-ai",
        "/api/detection-rule/retrohunt",
        "/api/detection-rule/late-arrivals",
        "/api/detection-rule/uncounted",
        "/api/detection-rule/retention",
        "/api/security-case/overview",
        "/api/security-case/entity-activity",
        "/api/security-case/connections",
        "/api/security-case/connections/telemetry",
        "/api/security-case/resource-security",
        "/api/security-case/resource-security-scope",
        "/api/security-case/incident-security",
        "/api/security-case/setup/status",
        "/api/security-case/setup/turn-on-recommended",
        "/api/security-case/setup/test",
        &format!("/api/security-case/{case_id}/declare-incident"),
        &format!("/api/security-case/{case_id}/ai-triage"),
        &format!("/api/security-case/{case_id}/ai-triage/start"),
        &format!("/api/security-case/{case_id}/ai-triage/evidence"),
        &format!("/api/security-case/{case_id}/ai-response"),
        &format!("/api/security-case/{case_id}/ai-response/start"),
        &format!("/api/security-case/{case_id}/ai-response/take-over"),
        &format!("/api/security-case/{case_id}/ai-response/page-now"),
        &format!("/api/security-case/{case_id}/ai-response/actions/act-1/approve"),
        &format!("/api/security-case/{case_id}/ai-response/actions/act-2/decline"),
        "/api/security-case-context/story",
        "/api/security-case-context/impact",
        "/api/security-case-context/matches",
        "/api/security-watchlist/import",
        "/api/security-watchlist/readers",
        "/api/security-watchlist/read-now",
        "/api/security-event/attack-campaigns",
        "/api/security-event/attack-campaigns/block-check",
        "/api/security-event/attack-campaigns/block",
        "/api/security-event/attack-campaigns/network-check",
        "/api/security-event/attack-campaigns/network-challenge",
        "/api/security-event/attack-campaigns/of-case-address",
        "/api/security-automatic-response-policy/overview",
        "/api/security-block/check",
        "/api/security-block/destinations",
        "/api/security-block/for-values",
        "/api/security-block/repeat-offenders",
        "/api/security-block-cloud-waf/candidates",
        "/api/security-block-cloud-waf/check-access",
        "/api/security-block-cloud-waf/waf-1/remove",
        "/api/security-event-connection/test",
        "/api/security-event-connection/field-choices",
        "/api/security-event-connection/conn-1/run",
        "/api/security-event-connection/conn-1/crowdsec/lift-ban",
        "/api/security-event-connection/conn-1/blocking/enable",
        "/api/security-event-destination/test",
        "/api/security-protected-entity/automatic",
        "/api/security-trusted-proxies/automatic",
        "/api/security-log-lines/check",
        "/api/security-user-erasure-request/progress",
    ] {
        let r = send(&router, Method::POST, uri, &auth, None).await?;
        assert_eq!(r.status, StatusCode::OK, "POST {uri} failed");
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
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/security-case-evidence/add-events",
            &auth,
            &json!({ "securityCaseId": case_id, "events": [{"id":"e1"}] })
        )
        .await?
        .status,
        StatusCode::OK
    );

    // DataObservability badge + POST routes
    assert_eq!(
        send(
            &router,
            Method::GET,
            "/api/data-observability/data-products/dp-1/badge?token=abc",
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
            "/api/data-observability/data-products/dp-1/badge",
            &[],
            None
        )
        .await?
        .status,
        StatusCode::NOT_FOUND
    );
    for uri in [
        "/api/data-observability/overview",
        "/api/data-observability/attention/count",
        "/api/data-observability/stores/connect",
        "/api/data-observability/stores/s1/collect-now",
        "/api/data-observability/alerts/a1/explanation",
        "/api/data-observability/checks/health",
        "/api/data-observability/checks/c1/run-now",
        "/api/data-observability/data-products/dp-1/sync",
        "/api/data-observability/data-products/dp-1/badge/reset",
        "/api/data-observability/reconciliations/r1/run-now",
        "/api/data-observability/bi-connections",
        "/api/data-observability/bi-connections/b1/sync",
        "/api/data-observability/tables/freshness",
        "/api/data-observability/tables/lineage/answer",
        "/api/data-observability/pipelines/lineage",
        "/api/data-observability/pipelines/p1/circuit-breaker",
        "/api/data-observability/lineage/expand",
        "/api/data-observability/storage-paths",
        "/api/data-observability/storage-paths/sp-1",
        "/api/data-observability/spend/summary",
        // DataSecurity
        "/api/data-security/overview",
        "/api/data-security/audit-evidence/draft",
        "/api/data-store/ds1/scan-now",
        "/api/data-store/ds1/impact-assessment/draft",
        "/api/data-store-finding/f1/scrub",
        "/api/data-security-issue/i1/fix-plan",
        "/api/data-security-issue-group/g1/fix",
        "/api/data-security-ai-proposal/p1/approve",
        &format!("/api/security-case/{case_id}/exposure-assessment"),
        &format!("/api/security-case/{case_id}/exposure-assessment/assess"),
        "/api/data-security-actions/run",
        "/api/data-security-custom-data-type/draft-with-ai",
    ] {
        let r = send(&router, Method::POST, uri, &auth, None).await?;
        assert_eq!(r.status, StatusCode::OK, "POST {uri} failed");
    }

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

    // API key rejected on /data-source/query (human member only)
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            "/api/data-source/query",
            &apikey,
            &json!({ "query": "up" })
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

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
            "/api/dashboard/import/convert-query-with-ai",
            &auth,
            &json!({ "query": "up" })
        )
        .await?
        .status,
        StatusCode::OK
    );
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
    for uri in [
        format!("/api/dashboard/metadata/{pub_dash_id}"),
        format!("/api/dashboard/view-config/{pub_dash_id}"),
        format!("/api/dashboard/attribute-values/{pub_dash_id}"),
        format!("/api/dashboard/metric-types/{pub_dash_id}"),
        format!("/api/dashboard/metrics-aggregate/{pub_dash_id}"),
        format!("/api/dashboard/slo-history-aggregate/{pub_dash_id}"),
        format!("/api/dashboard/resource-list/{pub_dash_id}/monitor"),
    ] {
        assert_eq!(
            send(&router, Method::POST, &uri, &[], None).await?.status,
            StatusCode::OK
        );
    }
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
        .status,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/master-password/{pub_dash_id}"),
            &[],
            &json!({ "password": "nope" })
        )
        .await?
        .status,
        StatusCode::UNAUTHORIZED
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

    // Mattermost routes
    for uri in [
        "/api/mattermost/teams",
        "/api/mattermost/connect",
        "/api/mattermost/channels/test",
        "/api/mattermost/sign-in-link",
        "/api/mattermost/interactive",
        "/api/mattermost/dialog",
    ] {
        assert_eq!(
            send(&router, Method::POST, uri, &auth, None).await?.status,
            StatusCode::OK
        );
    }
    for uri in [
        "/api/mattermost/connected-teams",
        "/api/mattermost/channels",
        "/api/mattermost/account-suggestion",
        "/api/mattermost/auth/user",
    ] {
        assert_eq!(
            send(&router, Method::GET, uri, &auth, None).await?.status,
            StatusCode::OK
        );
    }
    assert_eq!(
        send(
            &router,
            Method::PUT,
            "/api/mattermost/default-team",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );

    // VideoCallConnection & VideoCallOAuth (Zoom, Google Meet, Microsoft Teams + Zoom webhook)
    assert_eq!(
        send(
            &router,
            Method::POST,
            "/api/video-call-connection/test",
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
            Method::GET,
            "/api/video-call-connection/zoom-transcript-reconnect",
            &auth,
            None
        )
        .await?
        .status,
        StatusCode::OK
    );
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

    // Topology & Telemetry dependency/status/receiving-gaps/rule-run
    for uri in [
        "/api/telemetry/topology/service-map",
        "/api/telemetry/topology/infrastructure",
        "/api/telemetry/topology/infrastructure/collection",
        "/api/telemetry/topology/infrastructure/collection-search",
        "/api/telemetry/topology/entity",
        "/api/telemetry/topology/entity/connections",
        "/api/telemetry/topology/entity/all-time",
        "/api/telemetry/topology/entity/all-time/connections",
        "/api/telemetry/message-queues/topology",
        "/api/telemetry/service-dependency-timeseries",
        "/api/telemetry/service-operational-status",
        "/api/receiving-gaps",
        "/api/rule-run/owner/rule-1/run",
    ] {
        assert_eq!(
            send(&router, Method::POST, uri, &auth, None).await?.status,
            StatusCode::OK
        );
    }

    Ok(())
}

#[tokio::test]
async fn security_data_and_dashboard_edge_and_error_branches() -> TestResult {
    let executor = Arc::new(ou_domain_platform::state::InMemoryDataSourceExecutor::default());
    let state = Arc::new(PlatformDomainState::with_components(
        ou_domain_platform::state::PlatformConfig::default(),
        Arc::new(ou_domain_platform::state::InMemoryPlatformStore::new()),
        Arc::clone(&executor) as Arc<dyn ou_domain_platform::state::DataSourceExecutor>,
        Arc::new(ou_domain_platform::state::InMemoryOAuthProvider),
        Arc::new(ou_domain_platform::state::InMemoryHealthProbe::default()),
        Arc::new(ou_domain_platform::state::InMemoryImporterClient::default()),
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
        .await;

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
        .await;

    state
        .store
        .upsert_data_source(DataSourceRecord {
            id: ds_id.clone(),
            project_id: project_id.clone(),
            name: "DS".to_string(),
            data_source_type: "Prometheus".to_string(),
            endpoint: "".to_string(),
        })
        .await;

    state
        .store
        .upsert_dashboard(DashboardRecord {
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
        })
        .await;

    state
        .store
        .upsert_dashboard(DashboardRecord {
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
        })
        .await;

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
        StatusCode::NOT_FOUND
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
        StatusCode::NOT_FOUND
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
        StatusCode::NOT_FOUND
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
        StatusCode::NOT_FOUND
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
        StatusCode::OK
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
        .status,
        StatusCode::NOT_FOUND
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
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        send_json(
            &router,
            Method::POST,
            &format!("/api/dashboard/master-password/{dash_priv_id}"),
            &auth,
            &json!({ "password": "x" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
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
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let run_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();

    state
        .store
        .upsert_form(ou_domain_platform::state::FormRecord {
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
        })
        .await;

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
        .await;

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
    }
}

/// A dashboard no one can see answers PUBLIC_DASHBOARD_NOT_FOUND_MESSAGE,
/// "Dashboard not found", on every route that looks one up.
#[tokio::test]
async fn a_missing_dashboard_is_not_found_in_nodes_words() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let mut archived = dashboard(&project_id, "");
    archived.is_archived = true;
    let archived_id = archived.id.clone();
    state.store.upsert_dashboard(archived).await;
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
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let bare = dashboard(&project_id, "   ");
    let bare_id = bare.id.clone();
    state.store.upsert_dashboard(bare).await;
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

/// Mattermost's authed routes and the topology routes are stubs that echo
/// what they were sent (follow-ups: MattermostAPI, TopologyAPI).
#[tokio::test]
async fn the_mattermost_and_topology_stubs_echo_their_request() -> TestResult {
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(state);
    let headers = api_key_headers(&project_id);

    let connect = send_json(
        &router,
        Method::POST,
        "/api/mattermost/connect",
        &headers,
        &json!({ "teamId": "team-1" }),
    )
    .await?;
    assert_eq!(connect.status, StatusCode::OK);
    assert_eq!(
        connect.json()?,
        json!({ "ok": true, "projectId": project_id, "payload": { "teamId": "team-1" } })
    );

    let map = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/service-map",
        &headers,
        &json!({ "window": "1h" }),
    )
    .await?;
    assert_eq!(map.status, StatusCode::OK);
    assert_eq!(
        map.json()?,
        json!({ "projectId": project_id, "nodes": [], "edges": [], "request": { "window": "1h" } })
    );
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
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let approved = run_waiting(&project_id);
    let approved_id = approved.id.clone();
    let rejected = run_waiting(&project_id);
    let rejected_id = rejected.id.clone();
    state.store.upsert_playbook_run(approved).await;
    state.store.upsert_playbook_run(rejected).await;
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
        .await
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
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let mut run = run_waiting(&project_id);
    run.current_step_index = 1;
    let run_id = run.id.clone();
    state.store.upsert_playbook_run(run).await;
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

/// A store whose playbook-run reads can be scripted: each read takes the
/// next scripted answer before it reads the store, so a test can hand a
/// handler a copy that is already out of date - what a decision or an undo
/// that loses a race to another one reads.
#[derive(Debug, Default)]
struct ScriptedRunReads {
    inner: InMemoryPlatformStore,
    reads: parking_lot::Mutex<VecDeque<Option<SecurityPlaybookRunRecord>>>,
}

impl ScriptedRunReads {
    fn script(&self, reads: impl IntoIterator<Item = Option<SecurityPlaybookRunRecord>>) {
        self.reads.lock().extend(reads);
    }
}

#[async_trait]
impl PlatformStore for ScriptedRunReads {
    async fn get_slo(&self, project_id: &str, slo_id: &str) -> Option<SloRecord> {
        self.inner.get_slo(project_id, slo_id).await
    }

    async fn list_slos(&self, project_id: &str) -> Vec<SloRecord> {
        self.inner.list_slos(project_id).await
    }

    async fn upsert_slo(&self, slo: SloRecord) {
        self.inner.upsert_slo(slo).await
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> Vec<SloBurnRateRuleRecord> {
        self.inner.list_burn_rate_rules(slo_id).await
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) {
        self.inner.add_burn_rate_rules(rules).await
    }

    async fn list_policy_tiers(&self, slo_id: &str) -> Vec<SloErrorBudgetPolicyTierRecord> {
        self.inner.list_policy_tiers(slo_id).await
    }

    async fn add_policy_tiers(&self, tiers: Vec<SloErrorBudgetPolicyTierRecord>) {
        self.inner.add_policy_tiers(tiers).await
    }

    async fn find_status_page(&self, id_or_domain: &str) -> Option<StatusPageRecord> {
        self.inner.find_status_page(id_or_domain).await
    }

    async fn upsert_status_page(&self, page: StatusPageRecord) {
        self.inner.upsert_status_page(page).await
    }

    async fn get_subscriber(&self, subscriber_id: &str) -> Option<StatusPageSubscriberRecord> {
        self.inner.get_subscriber(subscriber_id).await
    }

    async fn list_subscribers(&self, status_page_id: &str) -> Vec<StatusPageSubscriberRecord> {
        self.inner.list_subscribers(status_page_id).await
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) {
        self.inner.upsert_subscriber(subscriber).await
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> Option<ScheduledMaintenanceRecord> {
        self.inner.get_scheduled_maintenance(project_id, id).await
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> Vec<ScheduledMaintenanceRecord> {
        self.inner.list_scheduled_maintenances(project_id).await
    }

    async fn upsert_scheduled_maintenance(&self, record: ScheduledMaintenanceRecord) {
        self.inner.upsert_scheduled_maintenance(record).await
    }

    async fn set_monitors_paused(&self, monitor_ids: &[String], paused: bool) {
        self.inner.set_monitors_paused(monitor_ids, paused).await
    }

    async fn paused_monitors(&self) -> HashSet<String> {
        self.inner.paused_monitors().await
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> Option<FormRecord> {
        self.inner.find_form_by_share_key(share_key).await
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> Option<FormRecord> {
        self.inner.find_form_by_custom_domain(domain).await
    }

    async fn get_form(&self, form_id: &str) -> Option<FormRecord> {
        self.inner.get_form(form_id).await
    }

    async fn upsert_form(&self, form: FormRecord) {
        self.inner.upsert_form(form).await
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> Option<FormFollowUpRecord> {
        self.inner.get_follow_up(record_type, record_id).await
    }

    async fn list_follow_ups_for_email(
        &self,
        form_id: &str,
        email: &str,
    ) -> Vec<FormFollowUpRecord> {
        self.inner.list_follow_ups_for_email(form_id, email).await
    }

    async fn upsert_follow_up(&self, record: FormFollowUpRecord) {
        self.inner.upsert_follow_up(record).await
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> Option<SecurityCaseRecord> {
        self.inner.get_security_case(project_id, case_id).await
    }

    async fn list_security_cases(&self, project_id: &str) -> Vec<SecurityCaseRecord> {
        self.inner.list_security_cases(project_id).await
    }

    async fn upsert_security_case(&self, record: SecurityCaseRecord) {
        self.inner.upsert_security_case(record).await
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> Option<SecurityPlaybookRunRecord> {
        let scripted = self.reads.lock().pop_front();
        match scripted {
            Some(read) => read,
            None => self.inner.get_playbook_run(project_id, run_id).await,
        }
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> bool {
        self.inner
            .cas_playbook_run(expected_version, expected_status, updated)
            .await
    }

    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) {
        self.inner.upsert_playbook_run(record).await
    }

    async fn get_blocklist_feed(&self, feed_id: &str) -> Option<SecurityBlocklistFeedRecord> {
        self.inner.get_blocklist_feed(feed_id).await
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) {
        self.inner.upsert_blocklist_feed(record).await
    }

    async fn record_blocklist_feed_fetch(&self, feed_id: &str, fetched_at: DateTime<Utc>) {
        self.inner
            .record_blocklist_feed_fetch(feed_id, fetched_at)
            .await
    }

    async fn get_data_source(&self, project_id: &str, id: &str) -> Option<DataSourceRecord> {
        self.inner.get_data_source(project_id, id).await
    }

    async fn upsert_data_source(&self, record: DataSourceRecord) {
        self.inner.upsert_data_source(record).await
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> Option<DashboardRecord> {
        self.inner.find_dashboard(id_or_domain).await
    }

    async fn upsert_dashboard(&self, record: DashboardRecord) {
        self.inner.upsert_dashboard(record).await
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> Option<(CalendarFeedRecord, bool)> {
        self.inner
            .find_calendar_feed_by_token_hash(kind, token_hash)
            .await
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> Option<CalendarFeedRecord> {
        self.inner
            .find_calendar_feed_by_scope(kind, project_id, user_id, schedule_id)
            .await
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) {
        self.inner.upsert_calendar_feed(feed).await
    }

    async fn list_calendar_shifts(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> Vec<CalendarShiftEvent> {
        self.inner
            .list_calendar_shifts(project_id, user_id, schedule_id)
            .await
    }

    async fn set_calendar_shifts(&self, project_id: &str, shifts: Vec<CalendarShiftEvent>) {
        self.inner.set_calendar_shifts(project_id, shifts).await
    }

    async fn find_short_link(&self, short_id: &str) -> Option<ShortLinkRecord> {
        self.inner.find_short_link(short_id).await
    }

    async fn upsert_short_link(&self, record: ShortLinkRecord) {
        self.inner.upsert_short_link(record).await
    }

    async fn delete_short_link(&self, short_id: &str) {
        self.inner.delete_short_link(short_id).await
    }

    async fn list_tool_import_runs(
        &self,
        project_id: &str,
        limit: usize,
    ) -> Vec<ToolImportRunRecord> {
        self.inner.list_tool_import_runs(project_id, limit).await
    }

    async fn get_tool_import_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> Option<ToolImportRunRecord> {
        self.inner.get_tool_import_run(project_id, run_id).await
    }

    async fn upsert_tool_import_run(&self, record: ToolImportRunRecord) {
        self.inner.upsert_tool_import_run(record).await
    }
}

fn state_over(store: Arc<ScriptedRunReads>) -> Arc<PlatformDomainState> {
    Arc::new(PlatformDomainState::with_components(
        PlatformConfig::default(),
        store,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
        Arc::new(InMemoryImporterClient::default()),
    ))
}

/// A decision that loses its compare-and-set to another decides nothing
/// and is answered as decide() answers it: 400, "Somebody decided on this
/// step a moment ago. Refresh to see what they chose."
#[tokio::test]
async fn a_decision_that_loses_the_race_is_refused_in_nodes_words() -> TestResult {
    let store = Arc::new(ScriptedRunReads::default());
    let state = state_over(Arc::clone(&store));
    let project_id = Uuid::new_v4().to_string();
    let run = run_waiting(&project_id);
    let run_id = run.id.clone();
    let mut stale = run.clone();
    stale.version = 0;
    state.store.upsert_playbook_run(run).await;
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
        .await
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
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let stopped = run_stopped(&project_id);
    let stopped_id = stopped.id.clone();
    let mut queued = run_stopped(&project_id);
    queued.status = PlaybookRunStatus::Queued;
    let queued_id = queued.id.clone();
    state.store.upsert_playbook_run(stopped).await;
    state.store.upsert_playbook_run(queued).await;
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
        .await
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
    let store = Arc::new(ScriptedRunReads::default());
    let state = state_over(Arc::clone(&store));
    let project_id = Uuid::new_v4().to_string();
    let router = common::router(Arc::clone(&state));
    let body = json!({ "stepId": "step-block", "value": "Host-A" });
    let gave_up = "Host-A was released in the product, but the run changed while it was: refresh to see the run, and check the product.";

    // Out of date once, then written on the fresh read.
    let run = run_stopped(&project_id);
    let run_id = run.id.clone();
    let mut stale = run.clone();
    stale.version = 0;
    state.store.upsert_playbook_run(run).await;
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
    state.store.upsert_playbook_run(run).await;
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
        .await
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
    let state = Arc::new(PlatformDomainState::in_memory());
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
        .await;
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
    let state = Arc::new(PlatformDomainState::in_memory());
    let project_id = Uuid::new_v4().to_string();
    let feed_id = Uuid::new_v4().to_string();
    let secret = "uncommented-feed-secret-token-value";
    state
        .store
        .upsert_blocklist_feed(SecurityBlocklistFeedRecord {
            id: feed_id.clone(),
            project_id: project_id.clone(),
            name: "Edge".to_string(),
            secret_hash: Some(hash_blocklist_secret(secret)),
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
        .await;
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

/// Detection-rule actions, a case's side routes and the generic security
/// routes are stubs that echo the JSON they were sent (follow-ups:
/// DetectionRuleAPI, SecurityCaseAPI, SecurityAutomaticResponsePolicyAPI).
#[tokio::test]
async fn the_security_stubs_echo_their_request() -> TestResult {
    let router = common::router(Arc::new(PlatformDomainState::in_memory()));
    let project_id = Uuid::new_v4().to_string();
    let headers = api_key_headers(&project_id);
    let sent = json!({ "query": "failed logins" });
    for (uri, key) in [
        ("/api/detection-rule/draft-with-ai", "input"),
        ("/api/security-case/entity-activity", "payload"),
        (
            "/api/security-automatic-response-policy/overview",
            "payload",
        ),
    ] {
        let echoed = send_json(&router, Method::POST, uri, &headers, &sent).await?;
        assert_eq!(echoed.status, StatusCode::OK, "{uri}");
        assert_eq!(echoed.json()?[key], sent, "{uri}");
    }
    Ok(())
}
