//! Unit tests for Security Case Response Plan builder, step-check helpers,
//! settling/wording/bucketing logic, and all 13 `decide_*` functions.

mod account_changes_and_policy;
mod account_fixes;
mod aws_iam_unit;
mod containment_and_network;
mod fix_route;
mod response_plan;
mod types_and_buckets;

use crate::security_case_connections::match_rules::{
    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
use crate::security_case_context::matches::{
    SecurityCaseMatchBasis, SecurityCaseMatchRuleJson, SecurityCaseMatchedDetectionJson,
    SecurityCaseMatchesJson,
};
use crate::security_case_ingest::{SOURCE_CONNECTED_PRODUCT, SOURCE_DETECTION_RULE};
use crate::security_case_step_checks::checks::{
    decide_account_changes, decide_block_address, decide_contain, decide_credentials,
    decide_false_positive, decide_fix_route, decide_incident, decide_indicator_block, decide_mfa,
    decide_nothing_shipped, decide_requests, get_shipped_changes, get_step_check, get_step_checks,
    AccountMfaInput, BlockAddressInput, ContainTarget, FixRouteCriterion, ShippedChange,
};
use crate::security_case_step_checks::evidence::address_requests::{
    get_bucket_cache_key, merge_source_readings, read_bucket, write_bucket, AddressRequestsBucket,
    AddressRequestsSource, AddressRequestsSourceReading,
};
use crate::security_case_step_checks::evidence::aws_iam::{
    compare_inline_policy_document, read_recorded_policy_document,
};
use crate::security_case_step_checks::helpers::{
    get_attack_account_changes, get_aws_trusted_identity_providers,
    get_aws_trusted_outside_accounts, get_proxy_kind, get_proxy_of_addresses,
    get_route_attack_scope, get_route_match, is_path_on_route, is_same_aws_policy,
    read_aws_policy_document, AccountChange, AccountChangeKind, AccountChangeProvider,
    AccountChangeSubject, AwsIdentityProviderKind, AwsIdentityProviderReach, ProxyKind,
    RouteAttackScope, RouteMatch, RouteMatchKind,
};
use crate::security_case_step_checks::response_plan::{
    build_response_plan, get_crowdsec_own_address_bans, get_request_outcome_summary,
    get_step_value, hash_text, read_playbook_runs, RequestOutcomeSummaryKind, ResponseActionKind,
    ResponsePhase, ResponsePlanInput, ResponsePlaybook, ResponsePlaybookRunState, ResponseStep,
    ResponseStepCheck, ResponseStepCompletion, ResponseTask, ResponseText, SecurityCaseStage,
    HOST_CONTAINMENT_ACTIONS, RESPONSE_STEP_KINDS, USER_CONTAINMENT_ACTIONS,
};
use crate::security_case_step_checks::types::{
    evidence_of, get_case_next_step_check_at, is_still_regressed, plain_sentence, sentence,
    settle_step_check, word_step_check_sentence_english_utc, words, AccountChangeAnswer,
    AccountChangeFacts, AccountChangePolicyDocument, AccountChangeState, AccountChangesReading,
    AccountFixFacts, AccountFixReading, AccountProductAnswer, AddressBlockEvidence,
    AddressCoverage, AddressCoverageReading, AddressFactsReading, AddressRequestsReading,
    ContainmentProductAnswer, ContainmentStateReading, EvidenceBuilder, EvidenceReadError,
    FixChangesReading, FixPullRequest, IndicatorBlock, IndicatorBlockDestination,
    IndicatorBlockReading, MonitorOutage, MonitorSummary, MonitorsDownReading, ProductContainment,
    ProductContainmentHow, ProductContainmentReading, RouteAttackCounts, RouteAttacksReading,
    SecurityCaseStepCheckEvidence, SecurityCaseStepCheckState, SentenceExtras, StepCheckEvidence,
    StepCheckResult, StepCheckTarget,
};
use crate::security_connections::crowdsec_own_address::CROWDSEC_OWN_ADDRESS_RULE_NAME;
use crate::security_signals::entities::{
    SecurityEntity, ENTITY_HOST, ENTITY_IP_ADDRESS, ENTITY_USER,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_code_host::pull_request_state::PullRequestState;
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use ou_security_connectors::containment::ContainmentAction;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

pub(super) struct MockEvidence {
    pub(super) address_requests: Result<AddressRequestsReading, EvidenceReadError>,
    pub(super) address_count: Result<i64, EvidenceReadError>,
    pub(super) coverage: Result<AddressCoverageReading, EvidenceReadError>,
    pub(super) address_blocks: Result<Vec<AddressBlockEvidence>, EvidenceReadError>,
    pub(super) indicator_blocks: Result<IndicatorBlockReading, EvidenceReadError>,
    pub(super) user_state: Result<ContainmentStateReading, EvidenceReadError>,
    pub(super) host_state: Result<ContainmentStateReading, EvidenceReadError>,
    pub(super) monitors_down: Result<MonitorsDownReading, EvidenceReadError>,
    pub(super) address_facts: Result<AddressFactsReading, EvidenceReadError>,
    pub(super) route_attacks_queue: Mutex<Vec<Result<RouteAttacksReading, EvidenceReadError>>>,
    pub(super) fix_changes: Result<FixChangesReading, EvidenceReadError>,
    pub(super) account_credentials: Result<AccountFixReading, EvidenceReadError>,
    pub(super) account_mfa: Result<AccountFixReading, EvidenceReadError>,
    pub(super) kept_events: Result<Vec<Value>, EvidenceReadError>,
    pub(super) account_changes: Result<AccountChangesReading, EvidenceReadError>,
}

impl Default for MockEvidence {
    fn default() -> Self {
        let now = Utc::now();
        Self {
            address_requests: Ok(AddressRequestsReading {
                address: String::new(),
                window_start: now,
                window_end: now,
                since: None,
                total: 0,
                first_seen_at: None,
                last_seen_at: None,
                after_since: 0,
                first_after_since: None,
                rejected: 0,
                through: 0,
                unknown: 0,
                through_after_since: 0,
                first_through_after_since: None,
                recent: 0,
                through_trace_ids: Vec::new(),
            }),
            address_count: Ok(0),
            coverage: Ok(AddressCoverageReading::default()),
            address_blocks: Ok(Vec::new()),
            indicator_blocks: Ok(IndicatorBlockReading::default()),
            user_state: Ok(ContainmentStateReading {
                answers: Vec::new(),
            }),
            host_state: Ok(ContainmentStateReading {
                answers: Vec::new(),
            }),
            monitors_down: Ok(MonitorsDownReading::default()),
            address_facts: Ok(AddressFactsReading::default()),
            route_attacks_queue: Mutex::new(Vec::new()),
            fix_changes: Ok(FixChangesReading::default()),
            account_credentials: Ok(AccountFixReading::default()),
            account_mfa: Ok(AccountFixReading::default()),
            kept_events: Ok(Vec::new()),
            account_changes: Ok(AccountChangesReading::default()),
        }
    }
}

#[async_trait]
impl StepCheckEvidence for MockEvidence {
    async fn read_address_requests(
        &self,
        _address: &str,
        _start: DateTime<Utc>,
        _end: DateTime<Utc>,
        _since: Option<DateTime<Utc>>,
    ) -> Result<AddressRequestsReading, EvidenceReadError> {
        self.address_requests.clone()
    }

    async fn count_address_requests(
        &self,
        _address: &str,
        _start: DateTime<Utc>,
        _end: DateTime<Utc>,
    ) -> Result<i64, EvidenceReadError> {
        self.address_count.clone()
    }

    async fn read_address_coverage(&self) -> Result<AddressCoverageReading, EvidenceReadError> {
        self.coverage.clone()
    }

    async fn read_address_blocks(
        &self,
        _address: &str,
    ) -> Result<Vec<AddressBlockEvidence>, EvidenceReadError> {
        self.address_blocks.clone()
    }

    async fn read_indicator_blocks(
        &self,
        _value: &str,
    ) -> Result<IndicatorBlockReading, EvidenceReadError> {
        self.indicator_blocks.clone()
    }

    async fn read_user_state(
        &self,
        _user: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError> {
        self.user_state.clone()
    }

    async fn read_host_state(
        &self,
        _host: &str,
    ) -> Result<ContainmentStateReading, EvidenceReadError> {
        self.host_state.clone()
    }

    async fn read_monitors_down(&self) -> Result<MonitorsDownReading, EvidenceReadError> {
        self.monitors_down.clone()
    }

    async fn read_address_facts(
        &self,
        _address: &str,
    ) -> Result<AddressFactsReading, EvidenceReadError> {
        self.address_facts.clone()
    }

    async fn read_route_attacks(
        &self,
        scope: &RouteAttackScope,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        split_at: Option<DateTime<Utc>>,
        settled_at: Option<DateTime<Utc>>,
    ) -> Result<RouteAttacksReading, EvidenceReadError> {
        let mut queue = self.route_attacks_queue.lock();
        if !queue.is_empty() {
            return queue.remove(0);
        }
        Ok(RouteAttacksReading {
            scope: scope.clone(),
            window_start: start,
            window_end: end,
            split_at,
            settled_at,
            before: RouteAttackCounts::default(),
            after: RouteAttackCounts::default(),
            all: RouteAttackCounts::default(),
            last_through_at: None,
            last_harm_at: None,
            first_through_after_at: None,
            first_harm_after_at: None,
            through_after_trace_ids: Vec::new(),
            edge_stopped_after: 0,
        })
    }

    async fn read_fix_changes(
        &self,
        _service_ids: &[String],
        _since: DateTime<Utc>,
    ) -> Result<FixChangesReading, EvidenceReadError> {
        self.fix_changes.clone()
    }

    async fn read_account_credentials(
        &self,
        _user: &str,
        _since: DateTime<Utc>,
    ) -> Result<AccountFixReading, EvidenceReadError> {
        self.account_credentials.clone()
    }

    async fn read_account_mfa(&self, _user: &str) -> Result<AccountFixReading, EvidenceReadError> {
        self.account_mfa.clone()
    }

    async fn read_kept_events(&self) -> Result<Vec<Value>, EvidenceReadError> {
        self.kept_events.clone()
    }

    async fn read_account_changes(
        &self,
        _changes: &[AccountChange],
    ) -> Result<AccountChangesReading, EvidenceReadError> {
        self.account_changes.clone()
    }
}

pub(super) fn dt(
    y: i32,
    m: u32,
    d: u32,
    h: u32,
    min: u32,
    s: u32,
) -> Result<DateTime<Utc>, &'static str> {
    Utc.with_ymd_and_hms(y, m, d, h, min, s)
        .single()
        .ok_or("invalid test datetime")
}

pub(super) fn empty_target(key: &'static str, value: &str) -> StepCheckTarget {
    StepCheckTarget {
        step: ResponseStep {
            key: key.to_string(),
            phase: ResponsePhase::Contain,
            text: ResponseText::plain(key),
            ai_text: None,
            rule_text: None,
            detail: None,
            is_detail_warning: false,
            quotes: Vec::new(),
            is_outside_oneuptime: false,
            copy_value: None,
            unvouched_forwarding: None,
            action: None,
            completion: ResponseStepCompletion::ByTask,
            is_done: false,
            task_id: None,
            done_by_name: None,
            done_at: None,
            check: None,
            is_checked_by_oneuptime: false,
        },
        value: value.to_string(),
        previous: None,
        task: None,
    }
}

pub(super) fn prev_check(
    key: &str,
    state: SecurityCaseStepCheckState,
    state_since: DateTime<Utc>,
    data: BTreeMap<String, Value>,
) -> ResponseStepCheck {
    ResponseStepCheck {
        step_key: key.to_string(),
        state,
        evidence: SecurityCaseStepCheckEvidence {
            sentence: plain_sentence("prev", Vec::<(&str, &str)>::new()),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: None,
            data,
        },
        checked_at: Some(state_since),
        state_since: Some(state_since),
    }
}

pub(super) fn sample_detection(
    events: Vec<Value>,
    outcomes: BTreeMap<String, u64>,
) -> SecurityCaseMatchedDetectionJson {
    SecurityCaseMatchedDetectionJson {
        id: Uuid::new_v4().to_string(),
        source: SOURCE_DETECTION_RULE.to_string(),
        title: "SQL Injection".to_string(),
        severity: "High".to_string(),
        group_value: "198.51.100.7".to_string(),
        rule_name: "SQL Injection".to_string(),
        event_count: events.len() as i64,
        fire_count: 1,
        first_seen_at: Some("2026-04-10T10:00:00Z".to_string()),
        last_seen_at: Some("2026-04-10T10:05:00Z".to_string()),
        sample_message: "SQLi".to_string(),
        is_opening: true,
        rule: None,
        threat_intel_feed_id: String::new(),
        security_event_connection_id: String::new(),
        basis: SecurityCaseMatchBasis::RuleCondition,
        window_start: None,
        window_end: None,
        events,
        is_kept: true,
        kept_past_retention_count: 0,
        hidden_event_count: 0,
        matched_event_count: Some(5),
        outcomes,
    }
}

#[test]
fn all_13_step_checks_are_registered_and_resolvable() {
    let checks = get_step_checks();
    assert_eq!(checks.len(), 13);
    let expected_kinds = [
        RESPONSE_STEP_KINDS.block_ip,
        RESPONSE_STEP_KINDS.requests,
        RESPONSE_STEP_KINDS.false_positive,
        RESPONSE_STEP_KINDS.user,
        RESPONSE_STEP_KINDS.host,
        RESPONSE_STEP_KINDS.block_domain,
        RESPONSE_STEP_KINDS.quarantine_file,
        RESPONSE_STEP_KINDS.block_ip_everywhere,
        RESPONSE_STEP_KINDS.incident,
        RESPONSE_STEP_KINDS.fix_public_app,
        RESPONSE_STEP_KINDS.fix_credentials,
        RESPONSE_STEP_KINDS.fix_brute_force,
        RESPONSE_STEP_KINDS.fix_account_changes,
    ];
    for kind in expected_kinds {
        assert!(
            get_step_check(kind, &checks).is_some(),
            "missing step check for kind {kind}"
        );
    }
    assert!(get_step_check("unknown:kind", &checks).is_none());
}

#[test]
fn response_plan_builds_phases_hashes_and_containment_readiness() -> Result<(), &'static str> {
    let t0 = dt(2026, 4, 10, 12, 0, 0)?;
    assert_eq!(hash_text("hello"), "4f9f2cab");

    let mut input = ResponsePlanInput {
        entities: vec![
            SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.7"),
            SecurityEntity::new(ENTITY_USER, "alice@acme.com"),
            SecurityEntity::new(ENTITY_HOST, "web-01"),
        ],
        mitre_tactics: vec!["TA0006".to_string()],
        mitre_techniques: vec!["T1110".to_string()],
        is_assigned: true,
        has_incident: false,
        stage: SecurityCaseStage::New,
        has_contained_status: true,
        matches: None,
        playbooks: Vec::new(),
        ran_playbook_ids: Vec::new(),
        playbook_run_states: HashMap::new(),
        tasks: Vec::new(),
        ai: None,
        checks: Vec::new(),
    };

    let plan = build_response_plan(&input);
    assert!(plan.steps.iter().any(|s| s.phase == ResponsePhase::Confirm));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == "contain:block-ip:198.51.100.7"));
    assert!(plan
        .steps
        .iter()
        .any(|s| s.key == "contain:user:alice@acme.com"));
    assert!(plan.steps.iter().any(|s| s.key == "contain:host:web-01"));
    assert!(plan.steps.iter().any(|s| s.key == "fix:credentials"));
    assert!(plan.steps.iter().any(|s| s.key == "fix:brute-force"));

    let block_step = plan
        .steps
        .iter()
        .find(|s| s.key == "contain:block-ip:198.51.100.7")
        .ok_or("missing block step")?;
    assert_eq!(get_step_value(block_step), "198.51.100.7");
    assert!(!plan.is_containment_verified);
    assert!(!plan.is_ready_to_mark_contained);

    input.checks = vec![
        prev_check(
            "contain:block-ip:198.51.100.7",
            SecurityCaseStepCheckState::Verified,
            t0,
            BTreeMap::new(),
        ),
        prev_check(
            "contain:user:alice@acme.com",
            SecurityCaseStepCheckState::Verified,
            t0,
            BTreeMap::new(),
        ),
        prev_check(
            "contain:host:web-01",
            SecurityCaseStepCheckState::Verified,
            t0,
            BTreeMap::new(),
        ),
    ];
    let verified_plan = build_response_plan(&input);
    assert!(verified_plan.is_containment_verified);
    assert!(verified_plan.is_ready_to_mark_contained);
    Ok(())
}

#[test]
fn proxy_addresses_and_route_scope_match_node_rules() -> Result<(), &'static str> {
    assert_eq!(get_proxy_kind("104.16.1.1"), Some(ProxyKind::Cloudflare));
    assert_eq!(get_proxy_kind("10.0.0.5"), Some(ProxyKind::LoadBalancer));
    assert_eq!(get_proxy_kind("198.51.100.42"), None);
    assert_eq!(
        get_proxy_of_addresses(&["10.0.0.5".to_string(), "172.16.0.1".to_string()]),
        Some(ProxyKind::LoadBalancer)
    );

    let exact = get_route_match("/api/orders");
    assert_eq!(exact.kind, RouteMatchKind::Exact);
    assert!(is_path_on_route("/api/orders", &exact));
    assert!(is_path_on_route("/api/orders/", &exact));
    assert!(!is_path_on_route("/api/orders/42", &exact));

    let prefix = get_route_match("/admin/...");
    assert_eq!(prefix.kind, RouteMatchKind::Prefix);
    assert!(is_path_on_route("/admin/panel/users", &prefix));
    assert!(!is_path_on_route("/public/panel", &prefix));
    // A path keeps its place whatever its letters take in lower case.
    let prefix = get_route_match("/İÇİNDEKİLER/../etc");
    assert_eq!(prefix.kind, RouteMatchKind::Prefix);
    assert!(is_path_on_route("/İÇİNDEKİLER/1", &prefix));

    let svc_id = Uuid::new_v4().to_string();
    let matches = SecurityCaseMatchesJson {
        detections: vec![sample_detection(
            vec![json!({
                "attributes": {
                    "http.route": "/api/orders",
                    "web.attack.kind": "sqli",
                    SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE: "OpenTelemetry",
                    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE: svc_id.clone()
                }
            })],
            BTreeMap::from([(
                SecurityEventRequestOutcome::ReachedDatabase
                    .as_str()
                    .to_string(),
                2,
            )]),
        )],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let scope = get_route_attack_scope(Some(&matches), "/api/orders")
        .ok_or("expected route attack scope")?;
    assert_eq!(scope.route, "/api/orders");
    assert_eq!(scope.service_ids, vec![svc_id]);
    assert_eq!(scope.kinds, vec!["sqli".to_string()]);
    Ok(())
}

#[test]
fn aws_trust_policy_and_inline_policy_comparison() -> Result<(), &'static str> {
    let policy_a = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": [
                {
                    "Effect": "Allow",
                    "Action": ["s3:GetObject", "s3:PutObject"],
                    "Resource": "*"
                }
            ]
        }"#,
    ))
    .ok_or("parse policy_a")?;
    let policy_b = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": {
                "Resource": ["*"],
                "Action": ["s3:PutObject", "s3:GetObject"],
                "Effect": "Allow"
            }
        }"#,
    ))
    .ok_or("parse policy_b")?;
    assert!(is_same_aws_policy(&policy_a, &policy_b));

    let trust = read_aws_policy_document(Some(
        r#"{
            "Version": "2012-10-17",
            "Statement": [
                {
                    "Effect": "Allow",
                    "Principal": { "AWS": ["arn:aws:iam::111122223333:root", "arn:aws:iam::999988887777:role/Attacker"] },
                    "Action": "sts:AssumeRole"
                },
                {
                    "Effect": "Allow",
                    "Principal": { "Federated": "arn:aws:iam::111122223333:oidc-provider/token.actions.githubusercontent.com" },
                    "Action": "sts:AssumeRoleWithWebIdentity"
                }
            ]
        }"#,
    ))
    .ok_or("parse trust")?;
    let outside = get_aws_trusted_outside_accounts(&trust, "111122223333");
    assert_eq!(outside, vec!["999988887777".to_string()]);
    let providers = get_aws_trusted_identity_providers(&trust);
    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0].kind, AwsIdentityProviderKind::Oidc);
    assert_eq!(
        providers[0].reach,
        AwsIdentityProviderReach::AnyOrganization
    );

    let attack_doc =
        r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"*","Resource":"*"}]}"#;
    let earlier_doc = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:*","Resource":"*"}]}"#;
    let changed_doc = r#"{"Version":"2012-10-17","Statement":[{"Effect":"Allow","Action":"s3:GetObject","Resource":"*"}]}"#;
    assert_eq!(
        compare_inline_policy_document(
            attack_doc,
            &[earlier_doc.to_string(), attack_doc.to_string()]
        ),
        AccountChangePolicyDocument::Attack
    );
    assert_eq!(
        compare_inline_policy_document(
            earlier_doc,
            &[earlier_doc.to_string(), attack_doc.to_string()]
        ),
        AccountChangePolicyDocument::Earlier
    );
    assert_eq!(
        compare_inline_policy_document(
            changed_doc,
            &[earlier_doc.to_string(), attack_doc.to_string()]
        ),
        AccountChangePolicyDocument::Changed
    );
    assert_eq!(
        compare_inline_policy_document("not-json", &[attack_doc.to_string()]),
        AccountChangePolicyDocument::NotComparable
    );

    let record_val = json!({
        "eventID": "ct-1",
        "eventSource": "iam.amazonaws.com",
        "eventName": "PutUserPolicy",
        "recipientAccountId": "111122223333",
        "requestParameters": {
            "userName": "deploy-bot",
            "policyName": "backdoor",
            "policyDocument": attack_doc
        }
    });
    let record_map: &Map<String, Value> = record_val.as_object().ok_or("record object")?;
    let inline_change = AccountChange {
        provider: AccountChangeProvider::Aws,
        kind: AccountChangeKind::Policy,
        subject: AccountChangeSubject::Account,
        account: "deploy-bot".to_string(),
        account_id: String::new(),
        object_id: String::new(),
        object_name: "backdoor".to_string(),
        detail_id: String::new(),
        owner_type: String::new(),
        cloud_account_id: "111122223333".to_string(),
        cloud_connection_id: String::new(),
        policy_documents: Vec::new(),
        policy_document_events: Vec::new(),
        event_name: "PutUserPolicy".to_string(),
        event_uid: "ct-1".to_string(),
        time: "2026-04-10T10:00:00Z".to_string(),
    };
    assert_eq!(
        read_recorded_policy_document(record_map, &inline_change, "ct-1", &attack_doc[..20]),
        Some(attack_doc.to_string())
    );
    Ok(())
}

#[test]
fn attack_account_changes_extracts_okta_google_and_aws() {
    let kept = vec![
        json!({
            "time": "2026-04-10T10:01:00Z",
            "productName": "Okta System Log",
            "targetUser": "alice@acme.com",
            "attributes": {
                "eventType": "user.account.privilege.grant",
                "outcome.result": "SUCCESS",
                "debugContext.debugData.privilegeGranted": "SUPER_ADMIN"
            }
        }),
        json!({
            "time": "2026-04-10T10:02:00Z",
            "productName": "Google Workspace",
            "attributes": {
                "id.applicationName": "admin",
                "event.name": "ADD_GROUP_MEMBER",
                "parameters.USER_EMAIL": "carol@acme.com",
                "parameters.GROUP_EMAIL": "admins@acme.com"
            }
        }),
        json!({
            "time": "2026-04-10T10:03:00Z",
            "vendorName": "AWS",
            "attributes": {
                "eventSource": "iam.amazonaws.com",
                "eventName": "AttachUserPolicy",
                "recipientAccountId": "111122223333",
                "requestParameters.userName": "deploy-bot",
                "requestParameters.policyArn": "arn:aws:iam::aws:policy/AdministratorAccess"
            }
        }),
    ];
    let changes = get_attack_account_changes(None, &kept);
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[0].provider, AccountChangeProvider::Okta);
    assert_eq!(changes[0].kind, AccountChangeKind::AdminRole);
    assert_eq!(changes[1].provider, AccountChangeProvider::GoogleWorkspace);
    assert_eq!(changes[1].kind, AccountChangeKind::Group);
    assert_eq!(changes[2].provider, AccountChangeProvider::Aws);
    assert_eq!(changes[2].kind, AccountChangeKind::Policy);
    assert_eq!(changes[2].object_name, "AdministratorAccess");
}

#[test]
fn settle_step_check_backoff_regression_persistence_and_utc_wording() -> Result<(), &'static str> {
    let t0 = dt(2026, 4, 10, 12, 0, 0)?;
    let t1 = t0 + Duration::minutes(5);
    let t2 = t1 + Duration::minutes(5);

    let fail_raw = StepCheckResult {
        state: SecurityCaseStepCheckState::CannotTell,
        evidence: evidence_of(EvidenceBuilder {
            sentence: plain_sentence(words::CHECK_CANNOT_READ_FAILED, Vec::<(&str, &str)>::new()),
            facts: Vec::new(),
            links: Vec::new(),
            docs_path: None,
            data: BTreeMap::from([("readFailed".to_string(), json!(true))]),
        }),
        recheck_in_minutes: None,
    };
    let s1 = settle_step_check(None, fail_raw.clone(), t0, 5);
    assert_eq!(s1.evidence.data.get("readFailures"), Some(&json!(1)));
    assert_eq!(s1.next_check_at, t0 + Duration::minutes(5));
    // Second consecutive read failure doubles the backoff interval (5 * 2 = 10 min).
    let fail_prev = prev_check(
        "contain:block-ip:198.51.100.7",
        SecurityCaseStepCheckState::CannotTell,
        t0,
        s1.evidence.data.clone(),
    );
    let s1_second = settle_step_check(Some(&fail_prev), fail_raw.clone(), t1, 5);
    assert_eq!(s1_second.evidence.data.get("readFailures"), Some(&json!(2)));
    assert_eq!(s1_second.next_check_at, t1 + Duration::minutes(10));

    let regressed_prev = prev_check(
        "contain:block-ip:198.51.100.7",
        SecurityCaseStepCheckState::Regressed,
        t0,
        BTreeMap::from([("regressedAt".to_string(), json!(t0.to_rfc3339()))]),
    );
    let s2 = settle_step_check(Some(&regressed_prev), fail_raw, t1, 5);
    assert_eq!(s2.state, SecurityCaseStepCheckState::Regressed);
    assert!(!s2.is_new_regression);
    assert_eq!(s2.evidence.data.get("readFailures"), Some(&json!(1)));

    let mut target = empty_target("contain:block-ip:198.51.100.7", "198.51.100.7");
    target.previous = Some(regressed_prev);
    assert!(is_still_regressed(&target));
    target.task = Some(ResponseTask {
        id: Uuid::new_v4().to_string(),
        response_step_key: target.step.key.clone(),
        is_done: true,
        done_by_name: Some("Alice".to_string()),
        done_at: Some(t2),
    });
    assert!(!is_still_regressed(&target));

    assert_eq!(
        get_case_next_step_check_at(&[t0 + Duration::minutes(12), t0 + Duration::minutes(3)], t0),
        t0 + Duration::minutes(3)
    );
    assert_eq!(
        get_case_next_step_check_at(&[], t0),
        t0 + Duration::minutes(30)
    );

    let rendered = word_step_check_sentence_english_utc(&sentence(
        words::CHECK_BLOCK_QUIET,
        [("address", "198.51.100.7")],
        SentenceExtras {
            count: Some(30),
            times: BTreeMap::from([("since".to_string(), Some(t0))]),
            ..SentenceExtras::default()
        },
    ));
    assert!(rendered.contains("198.51.100.7"));
    assert!(rendered.contains("Apr 10, 2026"));
    assert!(rendered.contains("12:00 UTC"));
    Ok(())
}

#[test]
fn address_request_buckets_serialize_cache_key_and_merge() -> Result<(), &'static str> {
    let project_id = Uuid::new_v4();
    let start = dt(2026, 4, 10, 12, 0, 0)?;
    let key = get_bucket_cache_key(
        project_id,
        AddressRequestsSource::Spans,
        "198.51.100.7",
        start,
    );
    assert!(key.starts_with(&format!(
        "security-case-address-requests-v2-{project_id}-spans-"
    )));
    assert!(key.ends_with(&format!("-{}", start.timestamp_millis())));

    let bucket = AddressRequestsBucket {
        start,
        total: 5,
        first_seen_at: Some(start + Duration::seconds(10)),
        last_seen_at: Some(start + Duration::seconds(50)),
        rejected: 4,
        through: 1,
        unknown: 0,
        first_through_at: Some(start + Duration::seconds(20)),
        through_trace_ids: vec!["trace-abc".to_string()],
    };
    let raw = write_bucket(&bucket);
    let parsed = read_bucket(Some(&raw), start).ok_or("parse bucket")?;
    assert_eq!(parsed.total, 5);
    assert_eq!(parsed.through, 1);
    assert_eq!(parsed.through_trace_ids, vec!["trace-abc".to_string()]);

    let empty = AddressRequestsBucket::empty(start);
    assert_eq!(write_bucket(&empty), r#"{"t":0}"#);
    assert_eq!(
        read_bucket(Some(r#"{"t":0}"#), start).map(|b| b.total),
        Some(0)
    );

    let spans = AddressRequestsSourceReading {
        total: 3,
        first_seen_at: Some(start),
        last_seen_at: Some(start + Duration::seconds(30)),
        after_since: 2,
        first_after_since: Some(start + Duration::seconds(15)),
        rejected: 2,
        through: 1,
        unknown: 0,
        through_after_since: 1,
        first_through_after_since: Some(start + Duration::seconds(15)),
        recent: 2,
        through_trace_ids: vec!["t1".to_string()],
    };
    let logs = AddressRequestsSourceReading {
        total: 5,
        first_seen_at: Some(start + Duration::seconds(5)),
        last_seen_at: Some(start + Duration::seconds(45)),
        after_since: 4,
        first_after_since: Some(start + Duration::seconds(10)),
        rejected: 3,
        through: 2,
        unknown: 0,
        through_after_since: 2,
        first_through_after_since: Some(start + Duration::seconds(10)),
        recent: 3,
        through_trace_ids: vec!["t1".to_string(), "t2".to_string()],
    };
    let merged = merge_source_readings(&spans, &logs);
    assert_eq!(merged.total, 5);
    assert_eq!(merged.through, 2);
    assert_eq!(merged.first_seen_at, Some(start));
    assert_eq!(merged.last_seen_at, Some(start + Duration::seconds(45)));
    assert_eq!(
        merged.through_trace_ids,
        vec!["t1".to_string(), "t2".to_string()]
    );
    Ok(())
}

#[test]
fn decide_functions_cover_all_13_step_checks() -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = dt(2026, 4, 10, 12, 0, 0)?;

    // 1. BlockAddress
    let mut block_target = empty_target("contain:block-ip:198.51.100.7", "198.51.100.7");
    let proxy_res = decide_block_address(&BlockAddressInput {
        address: "104.16.1.1",
        now,
        target: &block_target,
        blocks: &[],
        reading: None,
        coverage: None,
        hour_before: None,
    });
    assert_eq!(proxy_res.state, SecurityCaseStepCheckState::CannotTell);

    let enforced = vec![AddressBlockEvidence {
        destination: "Cloudflare WAF".to_string(),
        applied_at: opened + Duration::minutes(5),
        sentence: plain_sentence(
            words::CHECK_BLOCK_ENFORCED_AT,
            [
                ("address", "198.51.100.7"),
                ("destination", "Cloudflare WAF"),
            ],
        ),
        link: None,
        facts: Vec::new(),
        is_not_enforced: false,
        is_applying: false,
    }];
    let quiet_reading = AddressRequestsReading {
        address: "198.51.100.7".to_string(),
        window_start: opened,
        window_end: now,
        since: Some(opened),
        total: 10,
        first_seen_at: Some(opened),
        last_seen_at: Some(now - Duration::minutes(45)),
        after_since: 0,
        first_after_since: None,
        rejected: 10,
        through: 0,
        unknown: 0,
        through_after_since: 0,
        first_through_after_since: None,
        recent: 0,
        through_trace_ids: Vec::new(),
    };
    let cov = AddressCoverageReading {
        coverage: Some(AddressCoverage::Sees),
        top_addresses: vec!["198.51.100.7".to_string()],
        address_count: 1,
    };
    assert_eq!(
        decide_block_address(&BlockAddressInput {
            address: "198.51.100.7",
            now,
            target: &block_target,
            blocks: &enforced,
            reading: Some(&quiet_reading),
            coverage: Some(&cov),
            hour_before: Some(10),
        })
        .state,
        SecurityCaseStepCheckState::Verified
    );
    assert_eq!(
        decide_block_address(&BlockAddressInput {
            address: "198.51.100.7",
            now,
            target: &block_target,
            blocks: &[],
            reading: Some(&quiet_reading),
            coverage: Some(&cov),
            hour_before: Some(10),
        })
        .state,
        SecurityCaseStepCheckState::LooksDone
    );

    block_target.previous = Some(prev_check(
        &block_target.step.key,
        SecurityCaseStepCheckState::Verified,
        opened + Duration::minutes(10),
        BTreeMap::from([(
            "doneSince".to_string(),
            json!((opened + Duration::minutes(10)).to_rfc3339()),
        )]),
    ));
    let resumed_reading = AddressRequestsReading {
        last_seen_at: Some(now - Duration::minutes(1)),
        after_since: 4,
        first_after_since: Some(now - Duration::minutes(3)),
        through_after_since: 2,
        first_through_after_since: Some(now - Duration::minutes(2)),
        recent: 4,
        ..quiet_reading.clone()
    };
    assert_eq!(
        decide_block_address(&BlockAddressInput {
            address: "198.51.100.7",
            now,
            target: &block_target,
            blocks: &[],
            reading: Some(&resumed_reading),
            coverage: Some(&cov),
            hour_before: Some(10),
        })
        .state,
        SecurityCaseStepCheckState::Regressed
    );

    // 2. Requests
    let req_target = empty_target("confirm:requests:198.51.100.7", "198.51.100.7");
    assert_eq!(
        decide_requests(
            "198.51.100.7",
            now,
            &req_target,
            Some(&quiet_reading),
            Some(&cov)
        )
        .state,
        SecurityCaseStepCheckState::Verified
    );
    let through_reading = AddressRequestsReading {
        through: 3,
        ..quiet_reading.clone()
    };
    assert_eq!(
        decide_requests(
            "198.51.100.7",
            now,
            &req_target,
            Some(&through_reading),
            Some(&cov)
        )
        .state,
        SecurityCaseStepCheckState::NotDone
    );

    // 3. FalsePositive (always CannotTell — human judgement — with structured facts)
    let fp_bad = decide_false_positive(Some(&AddressFactsReading {
        record_name: String::new(),
        threat_intel_feeds: 2,
        signed_in_users: 0,
        signed_in_user: String::new(),
    }));
    assert_eq!(fp_bad.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        fp_bad.evidence.data.get("threatIntelFeeds"),
        Some(&json!(2))
    );
    assert_eq!(
        fp_bad.evidence.data.get("isOwnAddress"),
        Some(&json!(false))
    );

    let fp_own = decide_false_positive(Some(&AddressFactsReading {
        record_name: "prod-gateway".to_string(),
        threat_intel_feeds: 0,
        signed_in_users: 0,
        signed_in_user: String::new(),
    }));
    assert_eq!(fp_own.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(fp_own.evidence.data.get("isOwnAddress"), Some(&json!(true)));

    // 4 & 5. ContainUser / ContainHost
    let mut user_target = empty_target("contain:user:alice@acme.com", "alice@acme.com");
    let suspended_reading = ContainmentStateReading {
        answers: vec![ContainmentProductAnswer {
            provider: "Okta".to_string(),
            reading: Some(ProductContainmentReading {
                provider: "Okta".to_string(),
                containment: ProductContainment::Contained,
                how: Some(ProductContainmentHow::Suspended),
                since: Some(opened + Duration::minutes(10)),
                sessions_ended_at: None,
                url: Some("https://acme-admin.okta.com/u/1".to_string()),
            }),
            error: None,
        }],
    };
    assert_eq!(
        decide_contain(
            ContainTarget::User,
            "alice@acme.com",
            now,
            opened,
            &user_target,
            &suspended_reading
        )
        .state,
        SecurityCaseStepCheckState::Verified
    );

    user_target.previous = Some(prev_check(
        &user_target.step.key,
        SecurityCaseStepCheckState::Verified,
        opened + Duration::minutes(10),
        BTreeMap::new(),
    ));
    let unsuspended_reading = ContainmentStateReading {
        answers: vec![ContainmentProductAnswer {
            provider: "Okta".to_string(),
            reading: Some(ProductContainmentReading {
                provider: "Okta".to_string(),
                containment: ProductContainment::NotContained,
                how: None,
                since: None,
                sessions_ended_at: None,
                url: None,
            }),
            error: None,
        }],
    };
    assert_eq!(
        decide_contain(
            ContainTarget::User,
            "alice@acme.com",
            now,
            opened,
            &user_target,
            &unsuspended_reading
        )
        .state,
        SecurityCaseStepCheckState::Regressed
    );

    let host_target = empty_target("contain:host:web-01", "web-01");
    let host_isolated = ContainmentStateReading {
        answers: vec![ContainmentProductAnswer {
            provider: "CrowdStrike Falcon".to_string(),
            reading: Some(ProductContainmentReading {
                provider: "CrowdStrike Falcon".to_string(),
                containment: ProductContainment::Contained,
                how: Some(ProductContainmentHow::NetworkContained),
                since: Some(opened + Duration::minutes(15)),
                sessions_ended_at: None,
                url: None,
            }),
            error: None,
        }],
    };
    assert_eq!(
        decide_contain(
            ContainTarget::Host,
            "web-01",
            now,
            opened,
            &host_target,
            &host_isolated
        )
        .state,
        SecurityCaseStepCheckState::Verified
    );

    // 6, 7, 8. IndicatorBlock
    let ind_target = empty_target("contain:block-domain:evil.example", "evil.example");
    let ind_reading = IndicatorBlockReading {
        blocks: vec![IndicatorBlock {
            id: Uuid::new_v4().to_string(),
            reach: "Everywhere".to_string(),
            action: "Block".to_string(),
            created_at: opened + Duration::minutes(5),
            expires_at: None,
            holding: vec![IndicatorBlockDestination {
                destination: "CrowdStrike".to_string(),
                provider: "CrowdStrike".to_string(),
                applied_at: Some(opened + Duration::minutes(6)),
            }],
            not_holding: Vec::new(),
        }],
        last_ended_at: None,
    };
    let ind_res = decide_indicator_block("evil.example", now, &ind_target, &ind_reading)
        .ok_or("expected indicator result")?;
    assert_eq!(ind_res.state, SecurityCaseStepCheckState::Verified);

    // 9. Incident
    let all_rejected_matches = SecurityCaseMatchesJson {
        detections: vec![sample_detection(
            Vec::new(),
            BTreeMap::from([("Rejected".to_string(), 5)]),
        )],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let down_monitors = MonitorsDownReading {
        monitors: vec![MonitorSummary {
            id: Uuid::new_v4().to_string(),
            name: "Checkout API".to_string(),
        }],
        down: vec![MonitorOutage {
            id: Uuid::new_v4().to_string(),
            name: "Checkout API".to_string(),
            since: Some(opened + Duration::minutes(5)),
        }],
    };
    assert_eq!(
        decide_incident(Some(&all_rejected_matches), Some(&down_monitors)).state,
        SecurityCaseStepCheckState::NotDone
    );
    let up_monitors = MonitorsDownReading {
        monitors: down_monitors.monitors.clone(),
        down: Vec::new(),
    };
    assert_eq!(
        decide_incident(Some(&all_rejected_matches), Some(&up_monitors)).state,
        SecurityCaseStepCheckState::NotNeeded
    );

    // 10. FixRoute
    let route_scope = RouteAttackScope {
        route: "/api/orders".to_string(),
        rule: RouteMatch {
            kind: RouteMatchKind::Exact,
            path: "/api/orders".to_string(),
        },
        kinds: vec!["sqli".to_string()],
        service_ids: vec!["svc-1".to_string()],
    };
    let shipped = ShippedChange {
        time: now - Duration::minutes(30),
        label: "v2.1.4".to_string(),
        pull_request: None,
    };
    let route_target = empty_target("fix:public-app", "");
    let before_counts = RouteAttackCounts {
        requests: 10,
        rejected: 2,
        reached_app: 3,
        errored: 0,
        reached_database: 5,
        unknown: 0,
        first_at: Some(opened),
        last_at: Some(now - Duration::minutes(40)),
    };
    let after_counts = RouteAttackCounts {
        requests: 5,
        rejected: 5,
        reached_app: 0,
        errored: 0,
        reached_database: 0,
        unknown: 0,
        first_at: Some(now - Duration::minutes(15)),
        last_at: Some(now - Duration::minutes(2)),
    };
    let route_reading = RouteAttacksReading {
        scope: route_scope.clone(),
        window_start: opened,
        window_end: now,
        split_at: Some(shipped.time),
        settled_at: Some(shipped.time + Duration::minutes(5)),
        before: before_counts,
        after: after_counts,
        all: RouteAttackCounts {
            requests: 15,
            rejected: 7,
            reached_app: 3,
            errored: 0,
            reached_database: 5,
            unknown: 0,
            first_at: Some(opened),
            last_at: Some(now - Duration::minutes(2)),
        },
        last_through_at: Some(now - Duration::minutes(40)),
        last_harm_at: Some(now - Duration::minutes(40)),
        first_through_after_at: None,
        first_harm_after_at: None,
        through_after_trace_ids: Vec::new(),
        edge_stopped_after: 0,
    };
    assert_eq!(
        decide_fix_route(
            &route_scope,
            now,
            &route_target,
            &shipped,
            false,
            FixRouteCriterion::KeptOutOfDatabase,
            &route_reading,
        )
        .state,
        SecurityCaseStepCheckState::Verified
    );

    // 11. FixCredentials
    let creds_ok = AccountFixReading {
        answers: vec![AccountProductAnswer {
            provider: "Okta".to_string(),
            facts: Some(AccountFixFacts {
                provider: "Okta".to_string(),
                can_tell_password: true,
                password_changed_at: Some(opened + Duration::minutes(20)),
                sessions_ended_at: Some(opened + Duration::minutes(21)),
                has_mfa: None,
                url: None,
            }),
            error: None,
        }],
    };
    assert_eq!(
        decide_credentials("alice@acme.com", opened, &creds_ok).state,
        SecurityCaseStepCheckState::Verified
    );

    // 12. FixMfa
    let mfa_target = empty_target("fix:brute-force", "");
    let mfa_ok = vec![AccountMfaInput {
        user: "alice@acme.com".to_string(),
        reading: Some(AccountFixReading {
            answers: vec![AccountProductAnswer {
                provider: "Okta".to_string(),
                facts: Some(AccountFixFacts {
                    provider: "Okta".to_string(),
                    can_tell_password: false,
                    password_changed_at: None,
                    sessions_ended_at: None,
                    has_mfa: Some(true),
                    url: None,
                }),
                error: None,
            }],
        }),
    }];
    assert_eq!(
        decide_mfa(&mfa_ok, now, &mfa_target).state,
        SecurityCaseStepCheckState::LooksDone
    );

    // 13. FixAccountChanges
    let acct_target = empty_target("fix:account-changes", "");
    let change = AccountChange {
        provider: AccountChangeProvider::Aws,
        kind: AccountChangeKind::Policy,
        subject: AccountChangeSubject::Account,
        account: "deploy-bot".to_string(),
        account_id: String::new(),
        object_id: "arn:aws:iam::aws:policy/AdministratorAccess".to_string(),
        object_name: "AdministratorAccess".to_string(),
        detail_id: String::new(),
        owner_type: String::new(),
        cloud_account_id: "111122223333".to_string(),
        cloud_connection_id: String::new(),
        policy_documents: Vec::new(),
        policy_document_events: Vec::new(),
        event_name: "AttachUserPolicy".to_string(),
        event_uid: "evt-1".to_string(),
        time: opened.to_rfc3339(),
    };
    let undone_reading = AccountChangesReading {
        answers: vec![AccountChangeAnswer {
            change: change.clone(),
            facts: Some(AccountChangeFacts {
                provider: "AWS".to_string(),
                state: AccountChangeState::Undone,
                reason: None,
                policy_document: None,
                is_account_gone: false,
                holding: Vec::new(),
                trusted: Vec::new(),
                providers: Vec::new(),
                url: None,
            }),
            error: None,
            has_connection: true,
            reader: None,
            connection_id: None,
        }],
    };
    assert_eq!(
        decide_account_changes(
            std::slice::from_ref(&change),
            &undone_reading,
            now,
            &acct_target
        )
        .state,
        SecurityCaseStepCheckState::LooksDone
    );
    let still_reading = AccountChangesReading {
        answers: vec![AccountChangeAnswer {
            change: change.clone(),
            facts: Some(AccountChangeFacts {
                provider: "AWS".to_string(),
                state: AccountChangeState::StillThere,
                reason: None,
                policy_document: None,
                is_account_gone: false,
                holding: Vec::new(),
                trusted: Vec::new(),
                providers: Vec::new(),
                url: None,
            }),
            error: None,
            has_connection: true,
            reader: None,
            connection_id: None,
        }],
    };
    assert_eq!(
        decide_account_changes(&[change], &still_reading, now, &acct_target).state,
        SecurityCaseStepCheckState::NotDone
    );
    Ok(())
}

#[test]
fn wire_enum_strings_match_canonical_values_and_reject_pascal_case_mismatches(
) -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let merged_at = opened + Duration::minutes(15);
    let deployed_at = opened + Duration::minutes(20);

    // 1. Request outcomes use space-separated canonical wire strings ("Reached App", "Reached Database").
    let db_summary = get_request_outcome_summary(&BTreeMap::from([(
        SecurityEventRequestOutcome::ReachedDatabase
            .as_str()
            .to_string(),
        2,
    )]));
    assert_eq!(db_summary.kind, RequestOutcomeSummaryKind::SomeGotThrough);
    assert_eq!((db_summary.followed, db_summary.through), (2, 2));

    let app_summary = get_request_outcome_summary(&BTreeMap::from([
        (
            SecurityEventRequestOutcome::ReachedApp.as_str().to_string(),
            3,
        ),
        (
            SecurityEventRequestOutcome::Rejected.as_str().to_string(),
            1,
        ),
    ]));
    assert_eq!(app_summary.kind, RequestOutcomeSummaryKind::SomeGotThrough);
    assert_eq!((app_summary.followed, app_summary.through), (4, 3));

    let wrong_outcome = get_request_outcome_summary(&BTreeMap::from([
        ("ReachedDatabase".to_string(), 5),
        ("ReachedApp".to_string(), 5),
    ]));
    assert_eq!(wrong_outcome.kind, RequestOutcomeSummaryKind::NotFollowed);

    // 2. Pull request states use lowercase canonical wire strings ("open", "merged").
    let scope = RouteAttackScope {
        route: "/api/orders".to_string(),
        rule: RouteMatch {
            kind: RouteMatchKind::Exact,
            path: "/api/orders".to_string(),
        },
        kinds: vec!["sqli".to_string()],
        service_ids: vec!["svc-1".to_string()],
    };
    let open_pr = FixPullRequest {
        id: Uuid::new_v4().to_string(),
        is_linked: true,
        number: Some(42),
        url: "https://github.com/acme/api/pull/42".to_string(),
        host: "GitHub".to_string(),
        state: PullRequestState::Open.as_str().to_string(),
        merged_at: None,
        deployed_at: None,
        deployed_version: String::new(),
        deployed_commit_sha: String::new(),
    };
    let open_res = decide_nothing_shipped(
        &scope,
        &FixChangesReading {
            pull_requests: vec![open_pr.clone()],
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::from([("svc-1".to_string(), "Orders API".to_string())]),
        },
    );
    assert_eq!(open_res.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        open_res.evidence.sentence.template,
        words::CHECK_FIX_LINKED_PULL_REQUEST_OPEN.into()
    );

    let merged_unshipped = FixPullRequest {
        state: PullRequestState::Merged.as_str().to_string(),
        merged_at: Some(merged_at),
        ..open_pr.clone()
    };
    let unshipped_res = decide_nothing_shipped(
        &scope,
        &FixChangesReading {
            pull_requests: vec![merged_unshipped.clone()],
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::from([("svc-1".to_string(), "Orders API".to_string())]),
        },
    );
    assert_eq!(unshipped_res.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        unshipped_res.evidence.sentence.template,
        words::CHECK_FIX_PULL_REQUEST_NOT_SHIPPED.into()
    );

    let merged_shipped = FixPullRequest {
        deployed_at: Some(deployed_at),
        deployed_version: "v2.0.1".to_string(),
        ..merged_unshipped
    };
    let shipped = get_shipped_changes(
        &FixChangesReading {
            pull_requests: vec![merged_shipped],
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::new(),
        },
        opened,
    );
    assert_eq!(shipped.len(), 1);
    assert_eq!(shipped[0].label, "v2.0.1");

    // PascalCase "Merged" must not match canonical lowercase "merged".
    let wrong_pr_shipped = get_shipped_changes(
        &FixChangesReading {
            pull_requests: vec![FixPullRequest {
                state: "Merged".to_string(),
                merged_at: Some(merged_at),
                deployed_at: Some(deployed_at),
                deployed_version: "v2.0.1".to_string(),
                ..open_pr
            }],
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::new(),
        },
        opened,
    );
    assert!(wrong_pr_shipped.is_empty());

    // 3. Containment playbook actions & playbook run waiting state ("Waiting for Approval").
    assert!(USER_CONTAINMENT_ACTIONS.contains(&ContainmentAction::SuspendOktaUser.as_str()));
    assert!(HOST_CONTAINMENT_ACTIONS.contains(&ContainmentAction::ContainCrowdStrikeHost.as_str()));
    assert!(!USER_CONTAINMENT_ACTIONS.contains(&"SuspendOktaUser"));
    assert!(!HOST_CONTAINMENT_ACTIONS.contains(&"ContainCrowdStrikeHost"));

    let (ran_ids, run_states) = read_playbook_runs(&[
        ("pb-wait".to_string(), "Waiting for Approval".to_string()),
        ("pb-wrong".to_string(), "WaitingForApproval".to_string()),
        ("pb-done".to_string(), "Succeeded".to_string()),
    ]);
    assert_eq!(ran_ids, vec!["pb-done".to_string()]);
    assert_eq!(
        run_states.get("pb-wait"),
        Some(&ResponsePlaybookRunState::Waiting)
    );
    assert!(!run_states.contains_key("pb-wrong"));

    // 4. Detection source "Detection Rule" emits false-positive rule exception step;
    //    containment playbooks with space-separated actions wire RunPlaybook / waiting state.
    let rule_id = Uuid::new_v4().to_string();
    let mut rule_det = sample_detection(Vec::new(), BTreeMap::new());
    rule_det.rule = Some(SecurityCaseMatchRuleJson {
        id: rule_id.clone(),
        name: "SQL Injection".to_string(),
        description: String::new(),
        is_enabled: true,
        is_real_time: false,
        is_correlation: false,
        threshold: 1,
        group_by_field: "principalIp".to_string(),
        distinct_count_field: String::new(),
        window_in_minutes: 5,
        sigma_rule_yaml: String::new(),
        false_positives: vec!["Vulnerability scanners".to_string()],
        references: Vec::new(),
        look_for: Vec::new(),
        response_steps: Vec::new(),
    });
    let plan = build_response_plan(&ResponsePlanInput {
        entities: vec![
            SecurityEntity::new(ENTITY_USER, "alice@acme.com"),
            SecurityEntity::new(ENTITY_HOST, "web-01"),
        ],
        mitre_tactics: Vec::new(),
        mitre_techniques: Vec::new(),
        is_assigned: true,
        has_incident: false,
        stage: SecurityCaseStage::New,
        has_contained_status: true,
        matches: Some(SecurityCaseMatchesJson {
            detections: vec![rule_det],
            detection_count: 1,
            unreadable_sources: Vec::new(),
            failed_sources: Vec::new(),
            unvouched_addresses: None,
        }),
        playbooks: vec![
            ResponsePlaybook {
                id: "pb-wait".to_string(),
                name: "Suspend in Okta".to_string(),
                actions: vec![ContainmentAction::SuspendOktaUser.as_str().to_string()],
            },
            ResponsePlaybook {
                id: "pb-host".to_string(),
                name: "Contain in CrowdStrike".to_string(),
                actions: vec![ContainmentAction::ContainCrowdStrikeHost
                    .as_str()
                    .to_string()],
            },
        ],
        ran_playbook_ids: Vec::new(),
        playbook_run_states: run_states,
        tasks: Vec::new(),
        ai: None,
        checks: Vec::new(),
    });
    let fp_step = plan
        .steps
        .iter()
        .find(|s| s.key == format!("confirm:false-positive:{rule_id}"))
        .ok_or("expected false-positive step for Detection Rule source")?;
    assert_eq!(
        fp_step.action.as_ref().map(|a| a.kind),
        Some(ResponseActionKind::AddRuleException)
    );
    let user_step = plan
        .steps
        .iter()
        .find(|s| s.key == "contain:user:alice@acme.com")
        .ok_or("expected user contain step")?;
    assert!(!user_step.is_outside_oneuptime);
    assert!(user_step.detail.is_some());
    assert!(
        user_step.action.is_none(),
        "waiting playbook run must suppress duplicate RunPlaybook button"
    );
    let host_step = plan
        .steps
        .iter()
        .find(|s| s.key == "contain:host:web-01")
        .ok_or("expected host contain step")?;
    assert_eq!(
        host_step.action.as_ref().map(|a| a.kind),
        Some(ResponseActionKind::RunPlaybook)
    );
    assert_eq!(
        host_step
            .action
            .as_ref()
            .and_then(|a| a.playbook_id.as_deref()),
        Some("pb-host")
    );

    // 5. Detection source "Connected Product" detects CrowdSec own-address bans.
    let mut cs_det = sample_detection(Vec::new(), BTreeMap::new());
    cs_det.source = SOURCE_CONNECTED_PRODUCT.to_string();
    cs_det.rule_name = CROWDSEC_OWN_ADDRESS_RULE_NAME.to_string();
    cs_det.group_value = "203.0.113.88".to_string();
    cs_det.security_event_connection_id = "conn-cs-1".to_string();
    let cs_matches = SecurityCaseMatchesJson {
        detections: vec![cs_det.clone()],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let bans = get_crowdsec_own_address_bans(Some(&cs_matches));
    assert_eq!(bans.len(), 1);
    assert_eq!(bans[0].value, "203.0.113.88");
    assert_eq!(bans[0].connection_id, "conn-cs-1");

    cs_det.source = "ConnectedProduct".to_string();
    let wrong_cs = SecurityCaseMatchesJson {
        detections: vec![cs_det],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    assert!(get_crowdsec_own_address_bans(Some(&wrong_cs)).is_empty());
    Ok(())
}
