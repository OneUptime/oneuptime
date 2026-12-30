//! Unit tests for `response_plan/{extractors.rs, builder.rs, mod.rs}` covering every
//! extractor function, all phases/entities/states in `build_response_plan`, and step rendering.

use super::{dt, prev_check, sample_detection};
use crate::security_case_context::matches::{
    DetectionRuleResponseStepJson, SecurityCaseMatchRuleJson, SecurityCaseMatchesJson,
    SecurityCaseUnvouchedAddressJson, UnvouchedProxyReason,
};
use crate::security_case_ingest::{SOURCE_CONNECTED_PRODUCT, SOURCE_DETECTION_RULE};
use crate::security_case_step_checks::response_plan::{
    build_response_plan, extract_report_next_steps, find_playbook_doing,
    get_case_claimed_client_address, get_case_claimed_only_addresses,
    get_case_hidden_client_address, get_case_hidden_user, get_contain_entities,
    get_detection_entity_json, get_detection_exception_entity,
    get_detection_rule_response_step_key, get_requested_route, get_response_step_key,
    get_rule_response_steps, is_security_case_ai_response_active, is_security_case_taken,
    is_security_case_triage_decision_line, plan_words, read_ai_suggested_steps, read_playbook_runs,
    to_plain_step_text, ResponseActionKind, ResponsePhase, ResponsePlanAiInput, ResponsePlanInput,
    ResponsePlaybook, ResponsePlaybookRunState, ResponseStepCompletion, ResponseTask, ResponseText,
    SecurityCaseStage, RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{SecurityCaseStepCheckState, SentenceTemplate};
use crate::security_connections::crowdsec_own_address::CROWDSEC_OWN_ADDRESS_RULE_NAME;
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_DOMAIN, ENTITY_FILE_HASH, ENTITY_HOST, ENTITY_IP_ADDRESS,
    ENTITY_PROCESS, ENTITY_USER,
};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_security_connectors::containment::ContainmentAction;
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

#[test]
fn response_plan_extractors_cover_ai_triage_hidden_claimed_links_and_entities(
) -> Result<(), &'static str> {
    let t0 = dt(2026, 4, 10, 12, 0, 0)?;

    // AI active & taken
    assert!(is_security_case_ai_response_active(Some("Working")));
    assert!(is_security_case_ai_response_active(Some(
        "WaitingForPeople"
    )));
    assert!(!is_security_case_ai_response_active(Some("Done")));
    assert!(!is_security_case_ai_response_active(None));
    assert!(is_security_case_taken(Some(Uuid::new_v4()), None, None));
    assert!(!is_security_case_taken(None, Some(t0), None));
    assert!(is_security_case_taken(None, Some(t0), Some("Working")));
    assert!(!is_security_case_taken(None, None, Some("Working")));
    assert!(!is_security_case_taken(None, Some(t0), Some("Done")));

    // Stage parsing & long key truncation & rule step key
    assert_eq!(
        SecurityCaseStage::from_name("Acknowledged"),
        SecurityCaseStage::Acknowledged
    );
    assert_eq!(
        SecurityCaseStage::from_name("Contained"),
        SecurityCaseStage::Contained
    );
    assert_eq!(
        SecurityCaseStage::from_name("Closed"),
        SecurityCaseStage::Closed
    );
    assert_eq!(
        SecurityCaseStage::from_name("Other"),
        SecurityCaseStage::New
    );
    let long_val = "a".repeat(120);
    let long_key = get_response_step_key("contain:user", Some(&long_val));
    assert!(long_key.starts_with("contain:user:#"));
    assert_eq!(
        get_detection_rule_response_step_key("step-1"),
        "rule:step-1"
    );

    // ResponseText plural, numbers, lists rendering
    let mut rtext = ResponseText {
        template: SentenceTemplate::plural(
            "One {{count}} ({{n}}) [{{items}}]",
            "Many {{count}} ({{n}}) [{{items}}]",
        ),
        values: BTreeMap::new(),
        numbers: BTreeMap::from([("n".to_string(), 1200.0)]),
        count: Some(1),
        lists: BTreeMap::from([("items".to_string(), vec!["a".to_string(), "b".to_string()])]),
    };
    assert_eq!(rtext.render_english(), "One 1 (1,200) [a, b]");
    rtext.count = Some(3);
    assert_eq!(rtext.render_english(), "Many 3 (1,200) [a, b]");

    // get_detection_entity_json & get_detection_exception_entity
    let mut det = sample_detection(Vec::new(), BTreeMap::new());
    det.group_value = "alice@acme.com".to_string();
    det.rule = Some(SecurityCaseMatchRuleJson {
        id: "r1".to_string(),
        name: "Rule".to_string(),
        description: String::new(),
        is_enabled: true,
        is_real_time: false,
        is_correlation: false,
        threshold: 1,
        group_by_field: "principalUser".to_string(),
        distinct_count_field: String::new(),
        window_in_minutes: 5,
        sigma_rule_yaml: String::new(),
        false_positives: Vec::new(),
        references: Vec::new(),
        look_for: Vec::new(),
        response_steps: vec![
            DetectionRuleResponseStepJson {
                id: "s1".to_string(),
                phase: "Confirm".to_string(),
                text: "Verify ticket".to_string(),
            },
            DetectionRuleResponseStepJson {
                id: "s2".to_string(),
                phase: "Contain".to_string(),
                text: "Revoke token".to_string(),
            },
            DetectionRuleResponseStepJson {
                id: "s3".to_string(),
                phase: "Fix".to_string(),
                text: "Patch handler".to_string(),
            },
        ],
    });
    assert_eq!(
        get_detection_entity_json(&det).map(|e| e.entity_type),
        Some(ENTITY_USER.to_string())
    );
    let case_ents = vec![SecurityEntity::new(ENTITY_USER, "alice@acme.com")];
    assert!(get_detection_exception_entity("alice@acme.com", &case_ents).is_some());
    assert!(get_detection_exception_entity("", &case_ents).is_some());
    assert!(get_detection_exception_entity(
        "",
        &[SecurityEntity::new(ENTITY_DOMAIN, "evil.example")]
    )
    .is_none());
    let matches_with_rule = SecurityCaseMatchesJson {
        detections: vec![det.clone()],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    assert_eq!(get_rule_response_steps(Some(&matches_with_rule)).len(), 3);
    assert_eq!(get_rule_response_steps(None).len(), 0);

    // Claimed-only addresses, hidden client address (with & without rule), hidden user
    let hidden_events = vec![json!({
        "principalIp": "",
        "principalUser": "",
        "traceId": "trace-1",
        "time": "2026-04-10T10:00:00Z",
        "attributes": {
            "oneuptime.request.client_address_hidden": "scrub-rule",
            "oneuptime.request.client_address_scrubbed": "[REDACTED]",
            "oneuptime.request.client_address_scrubbed_in": "log-body",
            "oneuptime.request.client_address_scrub_rule_id": "rule-eu",
            "oneuptime.request.client_address_scrub_rule": "Hide EU IPs",
            "oneuptime.principal_user_hidden": "scrub-rule",
            "oneuptime.principal_user_scrubbed": "[REDACTED]",
            "oneuptime.principal_user_scrubbed_in": "log-body",
            "oneuptime.request.claimed_client_address": "198.51.100.9",
            "oneuptime.request.claimed_client_address_from": "x-forwarded-for",
            "http.route": "/api/login"
        }
    })];
    let mut det_hidden = sample_detection(hidden_events.clone(), BTreeMap::new());
    det_hidden.window_start = Some("2026-04-10T09:50:00Z".to_string());
    det_hidden.window_end = Some("2026-04-10T10:10:00Z".to_string());
    let matches_hidden = SecurityCaseMatchesJson {
        detections: vec![det_hidden.clone()],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: Some(vec![SecurityCaseUnvouchedAddressJson {
            address: "198.51.100.9".to_string(),
            proxy: "10.0.0.1".to_string(),
            reason: UnvouchedProxyReason::NotTrusted,
        }]),
    };

    assert_eq!(
        get_case_claimed_only_addresses(Some(&matches_hidden)),
        HashSet::from(["198.51.100.9".to_string()])
    );
    assert!(get_case_claimed_client_address(Some(&matches_hidden)).is_some());
    let hidden_addr = get_case_hidden_client_address(Some(&matches_hidden));
    assert!(hidden_addr.is_some());
    assert!(get_case_hidden_user(Some(&matches_hidden)).is_some());
    assert_eq!(get_requested_route(&hidden_events), "/api/login");

    // AI triage report step extraction & plain text cleanup
    assert!(is_security_case_triage_decision_line(
        "Verdict: True Positive"
    ));
    assert!(!is_security_case_triage_decision_line("Rotate API keys"));
    assert_eq!(
        to_plain_step_text("- **Rotate** `secret` via [Docs](https://example.com)"),
        "Rotate secret via Docs"
    );
    let report = "# Summary\nBad stuff.\n## Suggested Next Steps\n- Verdict: True Positive\n- Rotate the **admin** token\n- Review `IAM` policies\n## Other\nIgnore me\n";
    let extracted = extract_report_next_steps(report);
    assert!(extracted.as_deref().is_some_and(|s| s.contains("Rotate")));
    let ai_steps = read_ai_suggested_steps(Some(report));
    assert_eq!(ai_steps.len(), 2);

    // Playbook matching & run states (Waiting / Running / Failed / Succeeded)
    let pbs = vec![ResponsePlaybook {
        id: "pb1".to_string(),
        name: "Contain User".to_string(),
        actions: vec![ContainmentAction::SuspendOktaUser.as_str().to_string()],
    }];
    assert!(
        find_playbook_doing(&pbs, &[ContainmentAction::SuspendOktaUser.as_str()], None).is_some()
    );
    assert!(find_playbook_doing(&pbs, &["Nonexistent"], None).is_none());

    let (ran, states) = read_playbook_runs(&[
        ("pb-run".to_string(), "Running".to_string()),
        ("pb-fail".to_string(), "Failed".to_string()),
        ("pb-wait".to_string(), "Waiting for Approval".to_string()),
        ("pb-ok".to_string(), "Succeeded".to_string()),
        ("".to_string(), "Failed".to_string()),
    ]);
    assert_eq!(ran, vec!["pb-ok".to_string()]);
    assert_eq!(
        states.get("pb-run"),
        Some(&ResponsePlaybookRunState::Running)
    );
    assert_eq!(
        states.get("pb-fail"),
        Some(&ResponsePlaybookRunState::Failed)
    );
    assert_eq!(
        states.get("pb-wait"),
        Some(&ResponsePlaybookRunState::Waiting)
    );

    // Contain entities capped at RESPONSE_MAX_CONTAIN_ENTITIES (4); Process skipped.
    let contain_ents = get_contain_entities(
        Some(&det),
        &[
            SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.7"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "10.0.0.5"),
            SecurityEntity::new(ENTITY_USER, "alice@acme.com"),
            SecurityEntity::new(ENTITY_HOST, "web-01"),
            SecurityEntity::new(ENTITY_DOMAIN, "evil.example"),
            SecurityEntity::new(ENTITY_FILE_HASH, "deadbeef1234567890abcdef12345678"),
            SecurityEntity::new(ENTITY_PROCESS, "curl"),
        ],
    );
    assert_eq!(contain_ents.len(), 4);
    Ok(())
}

#[test]
fn build_response_plan_covers_all_phases_outcomes_playbooks_crowdsec_and_fix_rules(
) -> Result<(), &'static str> {
    let t0 = dt(2026, 4, 10, 12, 0, 0)?;
    let rule_id = Uuid::new_v4().to_string();

    // Detection with rule-authored Confirm/Contain/Fix steps + ReachedApp outcome + traceId
    let mut det = sample_detection(
        vec![json!({
            "traceId": "trace-got-through",
            "attributes": {
                "http.route": "/api/checkout",
                "oneuptime.client_address.hidden": "scrub-rule",
                "oneuptime.principal_user.hidden": "scrub-rule"
            }
        })],
        BTreeMap::from([
            (
                SecurityEventRequestOutcome::ReachedApp.as_str().to_string(),
                2,
            ),
            (
                SecurityEventRequestOutcome::Rejected.as_str().to_string(),
                1,
            ),
        ]),
    );
    det.source = SOURCE_DETECTION_RULE.to_string();
    det.group_value = "198.51.100.7".to_string();
    det.rule = Some(SecurityCaseMatchRuleJson {
        id: rule_id.clone(),
        name: "Web Exploit".to_string(),
        description: String::new(),
        is_enabled: true,
        is_real_time: false,
        is_correlation: false,
        threshold: 1,
        group_by_field: "principalIp".to_string(),
        distinct_count_field: String::new(),
        window_in_minutes: 5,
        sigma_rule_yaml: String::new(),
        false_positives: vec!["Synthetic tests".to_string()],
        references: Vec::new(),
        look_for: Vec::new(),
        response_steps: vec![
            DetectionRuleResponseStepJson {
                id: "c1".to_string(),
                phase: "Confirm".to_string(),
                text: "Check WAF logs".to_string(),
            },
            DetectionRuleResponseStepJson {
                id: "k1".to_string(),
                phase: "Contain".to_string(),
                text: "Rotate ingress cert".to_string(),
            },
        ],
    });

    // CrowdSec own-address ban detection
    let mut cs_det = sample_detection(Vec::new(), BTreeMap::new());
    cs_det.is_opening = false;
    cs_det.source = SOURCE_CONNECTED_PRODUCT.to_string();
    cs_det.rule_name = CROWDSEC_OWN_ADDRESS_RULE_NAME.to_string();
    cs_det.group_value = "203.0.113.99".to_string();

    let matches = SecurityCaseMatchesJson {
        detections: vec![det, cs_det],
        detection_count: 2,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: Some(vec![SecurityCaseUnvouchedAddressJson {
            address: "198.51.100.7".to_string(),
            proxy: "10.0.0.5".to_string(),
            reason: UnvouchedProxyReason::NotTrusted,
        }]),
    };

    let input = ResponsePlanInput {
        entities: vec![
            SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.7"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.99"),
            SecurityEntity::new(ENTITY_IP_ADDRESS, "10.0.0.42"),
            SecurityEntity::new(ENTITY_DOMAIN, "c2.evil.example"),
            SecurityEntity::new(ENTITY_FILE_HASH, &"a".repeat(64)),
        ],
        mitre_tactics: vec!["TA0001".to_string(), "TA0011".to_string()],
        mitre_techniques: vec!["T1190".to_string()],
        is_assigned: false,
        has_incident: false,
        stage: SecurityCaseStage::New,
        has_contained_status: true,
        matches: Some(matches),
        playbooks: vec![ResponsePlaybook {
            id: "pb-ai".to_string(),
            name: "AI Suggested Playbook".to_string(),
            actions: vec!["Notify Slack".to_string()],
        }],
        ran_playbook_ids: Vec::new(),
        playbook_run_states: HashMap::from([(
            "pb-ai".to_string(),
            ResponsePlaybookRunState::Failed,
        )]),
        tasks: vec![ResponseTask {
            id: "task-1".to_string(),
            response_step_key: "contain:find-ip:10.0.0.42".to_string(),
            is_done: true,
            done_at: Some(t0),
            done_by_name: Some("Alice".to_string()),
        }],
        ai: Some(ResponsePlanAiInput {
            suggested_playbook_id: Some("pb-ai".to_string()),
            report: Some("## Next Steps\n- Patch the checkout endpoint\n".to_string()),
        }),
        checks: vec![prev_check(
            "contain:block-ip:198.51.100.7",
            SecurityCaseStepCheckState::Regressed,
            t0,
            BTreeMap::new(),
        )],
    };

    let plan = build_response_plan(&input);
    // Confirm phase: take (unassigned), requests (got through -> traces link), rule step, false-positive
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.take && !s.is_done));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.requests
            && s.detail
                .as_ref()
                .is_some_and(|d| d.render_english().contains("got past"))));
    assert!(plan.steps.iter().any(|s| s.key == "rule:c1"));

    // Contain phase: public IP with unvouched forwarding, private IP done by task, C2 IP everywhere,
    // domain, hash, CrowdSec lift ban, AI suggested playbook (Failed detail), rule step, incident, mark-contained
    let pub_ip = plan
        .steps
        .iter()
        .find(|s| s.key == "contain:block-ip:198.51.100.7")
        .ok_or("missing public ip step")?;
    assert!(pub_ip.unvouched_forwarding.is_some());
    assert!(plan.regressed_step_keys.contains(&pub_ip.key));

    let priv_ip = plan
        .steps
        .iter()
        .find(|s| s.key == "contain:find-ip:10.0.0.42")
        .ok_or("missing private ip step")?;
    assert!(priv_ip.is_done);
    assert_eq!(priv_ip.completion, ResponseStepCompletion::ByTask);

    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == "contain:block-ip-everywhere:198.51.100.7"));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == "contain:block-domain:c2.evil.example"));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == "contain:lift-crowdsec-ban:203.0.113.99"));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == "playbook:pb-ai" && s.is_detail_warning));
    assert!(plan.steps.iter().any(|s| s.key == "rule:k1"));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.incident));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.mark_contained));

    // File hash quarantine step (within RESPONSE_MAX_CONTAIN_ENTITIES = 4)
    let mut hash_input = input.clone();
    hash_input.entities = vec![SecurityEntity::new(ENTITY_FILE_HASH, &"a".repeat(64))];
    let hash_plan = build_response_plan(&hash_input);
    assert!(hash_plan
        .steps
        .iter()
        .any(|s| s.key.starts_with("contain:quarantine-file:")));

    // Fix phase: CrowdSec allowlist, fix:public-app with route, AI suggested step
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == "fix:crowdsec-allowlist:203.0.113.99"));
    let fix_app = plan
        .steps
        .iter()
        .find(|s| s.key == RESPONSE_STEP_KINDS.fix_public_app)
        .ok_or("missing fix:public-app")?;
    assert!(fix_app.english_title().contains("/api/checkout"));
    let ai_step = plan
        .steps
        .iter()
        .find(|s| s.key.starts_with("ai:"))
        .ok_or("missing ai step")?;
    assert_eq!(ai_step.english_title(), "Patch the checkout endpoint");

    // Close phase
    let close_step = plan
        .steps
        .iter()
        .find(|s| s.key == RESPONSE_STEP_KINDS.close)
        .ok_or("missing close step")?;
    assert_eq!(
        close_step.action.as_ref().map(|a| a.kind),
        Some(ResponseActionKind::CloseCase)
    );

    // Second plan: no tactics/techniques, all requests turned away, hidden address & user, closed stage -> general fix + hidden steps
    let mut hidden_det = sample_detection(
        vec![json!({
            "attributes": {
                "oneuptime.request.client_address_hidden": "scrub-rule",
                "oneuptime.request.client_address_scrubbed": "[REDACTED]",
                "oneuptime.request.client_address_scrubbed_in": "log-body",
                "oneuptime.request.client_address_scrub_rule_id": "scrub-1",
                "oneuptime.request.client_address_scrub_rule": "PII Scrub",
                "oneuptime.principal_user_hidden": "scrub-rule",
                "oneuptime.principal_user_scrubbed": "[REDACTED]",
                "oneuptime.principal_user_scrubbed_in": "log-body"
            }
        })],
        BTreeMap::from([(
            SecurityEventRequestOutcome::Rejected.as_str().to_string(),
            3,
        )]),
    );
    hidden_det.group_value = String::new();
    let hidden_matches = SecurityCaseMatchesJson {
        detections: vec![hidden_det],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let hidden_open_plan = build_response_plan(&ResponsePlanInput {
        entities: Vec::new(),
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        is_assigned: true,
        has_incident: true,
        stage: SecurityCaseStage::New,
        has_contained_status: true,
        matches: Some(hidden_matches.clone()),
        playbooks: Vec::new(),
        ran_playbook_ids: Vec::new(),
        playbook_run_states: HashMap::new(),
        tasks: Vec::new(),
        ai: None,
        checks: Vec::new(),
    });
    assert!(hidden_open_plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.hidden_address
            && s.action
                .as_ref()
                .is_some_and(|a| a.kind == ResponseActionKind::OpenRoute)));
    assert!(hidden_open_plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.hidden_user));

    let closed_plan = build_response_plan(&ResponsePlanInput {
        entities: Vec::new(),
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        is_assigned: true,
        has_incident: true,
        stage: SecurityCaseStage::Closed,
        has_contained_status: true,
        matches: Some(hidden_matches),
        playbooks: Vec::new(),
        ran_playbook_ids: Vec::new(),
        playbook_run_states: HashMap::new(),
        tasks: Vec::new(),
        ai: None,
        checks: Vec::new(),
    });
    assert!(closed_plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.hidden_address && s.action.is_none()));
    assert!(closed_plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.hidden_user));
    assert!(closed_plan
        .steps
        .iter()
        .any(|s| s.key == "fix:general" && s.english_title() == plan_words::STEP_FIX_GENERAL));
    assert!(closed_plan
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.close && s.is_done));
    assert!(plan.steps.iter().any(|s| s.phase == ResponsePhase::Confirm
        && s.key == format!("{}:{rule_id}", RESPONSE_STEP_KINDS.false_positive)));
    Ok(())
}

#[test]
fn response_plan_extractors_and_builder_cover_links_citations_claimed_and_run_states(
) -> Result<(), &'static str> {
    // 1. Report next-steps extraction: bold heading with inline body, numbered list (1. & 2)),
    //    continuation line, citation stripping [C1, C2], unbalanced [, >300-char truncation,
    //    **Root cause** / --- terminators, and a block of code within a step.
    let long_step = format!("1. Investigate {} [C1, C12] .", "endpoint ".repeat(45));
    let bold_report = format!(
        "**Suggested next steps**: Audit IAM keys\n{long_step}\n   continued on next line\n2) Check [Docs](https://docs.example) and [unclosed bracket\n```bash\necho stop\n```\n- Tell the owner\n"
    );
    let extracted_bold =
        extract_report_next_steps(&bold_report).ok_or("expected bold next steps")?;
    assert!(extracted_bold.contains("Audit IAM keys"));
    assert!(extracted_bold.contains("Tell the owner"));
    let steps = read_ai_suggested_steps(Some(&bold_report));
    assert!(steps.iter().any(|s| s.ends_with('…')));
    assert_eq!(
        steps[1..],
        [
            "Check Docs and [unclosed bracket echo stop",
            "Tell the owner"
        ]
    );
    assert!(!steps.iter().any(|s| s.contains("[C1")));

    let root_cause_report = "## Next Steps:\n* Rotate creds [C3] .\n**Root cause**\n- ignored\n";
    let rc_steps = read_ai_suggested_steps(Some(root_cause_report));
    assert_eq!(rc_steps, vec!["Rotate creds.".to_string()]);
    assert!(extract_report_next_steps("## Next Steps\n---\n- ignored\n").is_none());
    assert!(read_ai_suggested_steps(None).is_empty());
    assert!(read_ai_suggested_steps(Some("   ")).is_empty());

    // 2. Request traces link (>20 traces capped at RESPONSE_LINK_MAX_TRACES), AllTurnedAway
    //    OpenEvents link, and unknown-outcome traces link (STEP_REQUESTS_UNKNOWN).
    let many_events: Vec<serde_json::Value> = (0..25)
        .map(|i| {
            json!({
                "traceId": format!("tr-{i}"),
                "requestOutcome": SecurityEventRequestOutcome::ReachedApp.as_str(),
            })
        })
        .collect();
    let mut det_many = sample_detection(
        many_events,
        BTreeMap::from([(
            SecurityEventRequestOutcome::ReachedApp.as_str().to_string(),
            25,
        )]),
    );
    det_many.window_start = Some("2026-04-10T10:00:00Z".to_string());
    det_many.window_end = Some("2026-04-10T10:05:00Z".to_string());

    let plan_many = build_response_plan(&ResponsePlanInput {
        entities: vec![
            SecurityEntity::new(ENTITY_USER, "bob@acme.com"),
            SecurityEntity::new(ENTITY_HOST, "app-01"),
        ],
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        is_assigned: false,
        has_incident: false,
        stage: SecurityCaseStage::New,
        has_contained_status: true,
        matches: Some(SecurityCaseMatchesJson {
            detections: vec![det_many],
            detection_count: 1,
            unreadable_sources: Vec::new(),
            failed_sources: Vec::new(),
            unvouched_addresses: None,
        }),
        playbooks: vec![
            ResponsePlaybook {
                id: "pb-run".to_string(),
                name: "Suspend User".to_string(),
                actions: vec![ContainmentAction::SuspendOktaUser.as_str().to_string()],
            },
            ResponsePlaybook {
                id: "pb-wait".to_string(),
                name: "Isolate Host".to_string(),
                actions: vec![ContainmentAction::ContainCrowdStrikeHost
                    .as_str()
                    .to_string()],
            },
        ],
        ran_playbook_ids: Vec::new(),
        playbook_run_states: HashMap::from([
            ("pb-run".to_string(), ResponsePlaybookRunState::Running),
            ("pb-wait".to_string(), ResponsePlaybookRunState::Waiting),
        ]),
        tasks: Vec::new(),
        ai: None,
        checks: Vec::new(),
    });
    assert!(plan_many
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.requests
            && s.action
                .as_ref()
                .is_some_and(|a| a.kind == ResponseActionKind::OpenRoute)));
    assert!(plan_many
        .steps
        .iter()
        .any(|s| s.key == "contain:user:bob@acme.com"
            && s.detail
                .as_ref()
                .is_some_and(|d| d.render_english() == plan_words::STEP_RUN_RUNNING)));
    assert!(plan_many
        .steps
        .iter()
        .any(|s| s.key == "contain:host:app-01"
            && s.detail
                .as_ref()
                .is_some_and(|d| d.render_english() == plan_words::STEP_RUN_WAITING)));

    // 3. AllTurnedAway with non-empty group_value -> OpenEvents action link
    let mut det_turned = sample_detection(
        vec![json!({
            "principalIp": "",
            "attributes": {
                "oneuptime.request.claimed_client_address": "198.51.100.77",
                "oneuptime.request.claimed_client_address_from": "x-forwarded-for",
                "oneuptime.principal_user_hidden": "scrub-rule",
                "oneuptime.principal_user_scrubbed": "[REDACTED]",
                "oneuptime.principal_user_scrubbed_in": "log-body"
            }
        })],
        BTreeMap::from([(
            SecurityEventRequestOutcome::Rejected.as_str().to_string(),
            4,
        )]),
    );
    det_turned.group_value = "198.51.100.77".to_string();
    det_turned.window_start = Some("2026-04-10T10:00:00Z".to_string());
    det_turned.window_end = Some("2026-04-10T10:05:00Z".to_string());
    let plan_turned = build_response_plan(&ResponsePlanInput {
        entities: Vec::new(),
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        is_assigned: true,
        has_incident: false,
        stage: SecurityCaseStage::New,
        has_contained_status: true,
        matches: Some(SecurityCaseMatchesJson {
            detections: vec![det_turned.clone()],
            detection_count: 1,
            unreadable_sources: Vec::new(),
            failed_sources: Vec::new(),
            unvouched_addresses: None,
        }),
        playbooks: Vec::new(),
        ran_playbook_ids: Vec::new(),
        playbook_run_states: HashMap::new(),
        tasks: Vec::new(),
        ai: None,
        checks: Vec::new(),
    });
    assert!(plan_turned
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.requests
            && s.action
                .as_ref()
                .is_some_and(|a| a.kind == ResponseActionKind::OpenRoute)));

    // 4. Unknown outcomes with traces -> STEP_REQUESTS_UNKNOWN + claimed_address + hidden_user with OpenScrubRules
    let mut det_unknown = det_turned;
    det_unknown.group_value = String::new();
    det_unknown.outcomes = BTreeMap::new();
    det_unknown.events = vec![json!({
        "traceId": "tr-unk-1",
        "principalIp": "",
        "attributes": {
            "oneuptime.request.claimed_client_address": "198.51.100.77",
            "oneuptime.request.claimed_client_address_from": "x-forwarded-for",
            "oneuptime.principal_user_hidden": "scrub-rule",
            "oneuptime.principal_user_scrubbed": "[REDACTED]",
            "oneuptime.principal_user_scrubbed_in": "log"
        }
    })];
    let plan_unknown = build_response_plan(&ResponsePlanInput {
        entities: Vec::new(),
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        is_assigned: true,
        has_incident: false,
        stage: SecurityCaseStage::New,
        has_contained_status: true,
        matches: Some(SecurityCaseMatchesJson {
            detections: vec![det_unknown],
            detection_count: 1,
            unreadable_sources: Vec::new(),
            failed_sources: Vec::new(),
            unvouched_addresses: None,
        }),
        playbooks: Vec::new(),
        ran_playbook_ids: Vec::new(),
        playbook_run_states: HashMap::new(),
        tasks: Vec::new(),
        ai: None,
        checks: Vec::new(),
    });
    assert!(plan_unknown
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.requests));
    assert!(plan_unknown
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.claimed_address));
    assert!(plan_unknown
        .steps
        .iter()
        .any(|s| s.key == RESPONSE_STEP_KINDS.hidden_user
            && s.action
                .as_ref()
                .is_some_and(|a| a.kind == ResponseActionKind::OpenRoute)));
    Ok(())
}

#[test]
fn the_steps_a_triage_suggests_are_read_in_the_language_it_is_written_in() {
    for (report, steps) in [
        (
            "**摘要**\n一个访问令牌被盗用 [C1]。\n\n**建议的后续步骤**\n1. 撤销 **ci-deploy** 的令牌 [C1]。\n2. 检查 `prod` 的审计日志。\n\n**证据**\n- 新的国家 [C1]",
            ["撤销 ci-deploy 的令牌。", "检查 prod 的审计日志。"],
        ),
        (
            "## Zusammenfassung\nEin Zugriffstoken wurde missbraucht [C1].\n\n## Vorgeschlagene nächste Schritte\n- Das Token von **ci-deploy** widerrufen [C1].\n- Das Audit-Log von `prod` prüfen.\n\n## Belege\n- Ein neues Land [C1]",
            [
                "Das Token von ci-deploy widerrufen.",
                "Das Audit-Log von prod prüfen.",
            ],
        ),
        (
            "**الملخص**\nأسيء استخدام رمز وصول [C1].\n\n**الخطوات التالية المقترحة**\n1. أبطل رمز **ci-deploy** [C1].\n2. راجع سجل التدقيق.\n\n**الأدلة**\n- بلد جديد [C1]",
            ["أبطل رمز ci-deploy.", "راجع سجل التدقيق."],
        ),
    ] {
        assert_eq!(read_ai_suggested_steps(Some(report)), steps, "{report}");
    }
}

#[test]
fn a_block_of_code_goes_on_with_the_step_above_it() {
    let report = "**Suggested next steps**\n1. Restart the API:\n   ```bash\n   systemctl restart api\n   - --now\n   ```\n2. Tell the owner.\n---\n3. Not a step.";
    assert_eq!(
        read_ai_suggested_steps(Some(report)),
        [
            "Restart the API: systemctl restart api - --now",
            "Tell the owner."
        ]
    );
}

#[test]
fn a_step_is_read_once_from_start_to_end() {
    for (step, plain) in [
        (
            "Block it [C1], then [C12, C3] rotate.",
            "Block it, then rotate.",
        ),
        (
            "Read [C1234] and [ C4 ] [C5,x] [] [C",
            "Read [C1234] and [C5,x] [] [C",
        ),
        (
            "- See [the docs [C2]](https://example.com) [C",
            "See the docs [C",
        ),
    ] {
        assert_eq!(to_plain_step_text(step), plain);
    }
    for piece in ["[", "[C1,"] {
        let step = to_plain_step_text(&piece.repeat(4 << 20));
        assert_eq!(step.chars().count(), 300, "{piece}");
        assert!(step.starts_with(piece) && step.ends_with('…'), "{step}");
    }
}
