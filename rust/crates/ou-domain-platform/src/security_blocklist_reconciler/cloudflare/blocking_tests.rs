//! Comprehensive unit tests for `security_blocklist_reconciler::cloudflare::blocking` (#16472).

use super::*;
use crate::security_blocklist_reconciler::types::{BlockEntry, HeldItem};
use crate::security_data_hooks::security_block_rules::{Action, IndicatorType};
use async_trait::async_trait;
use chrono::Utc;
use http::Method as HttpMethod;
use ou_security_connectors::transport::{
    ConnectorTransport, HttpRequest, HttpResponse, TransportError,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use uuid::Uuid;

type ReplyFn = Box<dyn Fn(&HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync>;

struct ScriptedTransport {
    handler: Mutex<ReplyFn>,
    requests: Mutex<Vec<(HttpMethod, String)>>,
}

impl std::fmt::Debug for ScriptedTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedTransport").finish_non_exhaustive()
    }
}

impl ScriptedTransport {
    fn from_fn<F>(f: F) -> Arc<Self>
    where
        F: Fn(&HttpRequest) -> Result<HttpResponse, TransportError> + Send + Sync + 'static,
    {
        Arc::new(Self {
            handler: Mutex::new(Box::new(f)),
            requests: Mutex::new(Vec::new()),
        })
    }

    fn from_queue(replies: Vec<HttpResponse>) -> Arc<Self> {
        let queue = Arc::new(Mutex::new(VecDeque::from(replies)));
        Self::from_fn(move |_req| {
            queue
                .lock()
                .pop_front()
                .ok_or_else(|| TransportError::new("exhausted scripted replies"))
        })
    }
}

#[async_trait]
impl ConnectorTransport for ScriptedTransport {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests
            .lock()
            .push((request.method.clone(), request.url.clone()));
        let f = self.handler.lock();
        f(&request)
    }
}

fn ok_json(result: Value) -> HttpResponse {
    HttpResponse::new(
        200,
        json!({ "success": true, "result": result }).to_string(),
        BTreeMap::new(),
    )
}

fn err_json(status: u16, msg: &str) -> HttpResponse {
    HttpResponse::new(
        status,
        json!({ "success": false, "errors": [{ "code": 1000, "message": msg }] }).to_string(),
        BTreeMap::new(),
    )
}

fn make_blocking(transport: Arc<dyn ConnectorTransport>, project_id: Uuid) -> CloudflareBlocking {
    CloudflareBlocking {
        client: CloudflareBlockingClient::new("tok".to_string(), transport),
        project_id,
        account_id: "acct-1".to_string(),
        read_zone_ids: Vec::new(),
        block_zone_ids: Vec::new(),
        now: Utc::now(),
        fast_polling: true,
    }
}

fn sample_zone(id: &str, name: &str, plan: &str) -> CfZone {
    CfZone {
        id: id.to_string(),
        name: name.to_string(),
        status: "active".to_string(),
        plan_legacy_id: plan.to_string(),
    }
}

fn sample_rule(id: &str, action: Action, enabled: bool) -> CfRule {
    CfRule {
        id: id.to_string(),
        r#ref: block_rule_ref(action).to_string(),
        action: block_rule_action(action).to_string(),
        expression: block_rule_expression(action).to_string(),
        enabled,
    }
}

fn sample_entry(value: &str, action: Action) -> BlockEntry {
    BlockEntry {
        security_block_id: Uuid::new_v4(),
        indicator_type: if value.starts_with("AS") {
            IndicatorType::Asn
        } else {
            IndicatorType::IpAddress
        },
        value: value.to_string(),
        action,
        comment: "OneUptime".to_string(),
        expires_at: None,
    }
}

#[test]
fn rule_state_choose_mechanisms_read_zone_and_describe_cover_all_variants() {
    let project_id = Uuid::new_v4();
    let transport = ScriptedTransport::from_queue(Vec::new());
    let blocking = make_blocking(transport, project_id);
    assert!(format!("{blocking:?}").contains("acct-1"));

    // rule_state: NotSetUp, Deleted, TurnedOff, Changed (expr), Changed (action), Enforcing
    assert_eq!(
        rule_state(Action::Block, None, false),
        CloudflareRuleState::NotSetUp
    );
    assert_eq!(
        rule_state(Action::Block, None, true),
        CloudflareRuleState::Deleted
    );
    let off = sample_rule("r1", Action::Block, false);
    assert_eq!(
        rule_state(Action::Block, Some(&off), true),
        CloudflareRuleState::TurnedOff
    );
    let mut bad_expr = sample_rule("r2", Action::Block, true);
    bad_expr.expression = "ip.src eq 1.2.3.4".to_string();
    assert_eq!(
        rule_state(Action::Block, Some(&bad_expr), true),
        CloudflareRuleState::Changed
    );
    let mut bad_act = sample_rule("r3", Action::Block, true);
    bad_act.action = "log".to_string();
    assert_eq!(
        rule_state(Action::Block, Some(&bad_act), true),
        CloudflareRuleState::Changed
    );
    let good = sample_rule("r4", Action::Challenge, true);
    assert_eq!(
        rule_state(Action::Challenge, Some(&good), false),
        CloudflareRuleState::Enforcing
    );
    assert_eq!(
        to_address_action(Action::BlockAndQuarantine),
        AddressAction::Block
    );

    // read_zone extracts OneUptime rules + enabled skip addresses (deduped)
    let rs = CfRuleset {
        id: "rs-1".to_string(),
        rules: vec![
            sample_rule("r-block", Action::Block, true),
            CfRule {
                id: "r-skip-on".to_string(),
                r#ref: "cust-skip".to_string(),
                action: "skip".to_string(),
                expression: "ip.src in {203.0.113.10 203.0.113.10}".to_string(),
                enabled: true,
            },
            CfRule {
                id: "r-skip-off".to_string(),
                r#ref: "cust-skip-off".to_string(),
                action: "skip".to_string(),
                expression: "ip.src eq 203.0.113.99".to_string(),
                enabled: false,
            },
        ],
    };
    let zr = blocking.read_zone(sample_zone("z1", "example.com", "free"), Some(rs));
    assert!(zr.oneuptime_rules.contains_key(Action::Block.as_str()));
    assert_eq!(zr.skip_addresses, vec!["203.0.113.10"]);

    // choose_mechanisms: NoListLeft on Free plan with customer list filling quota (limit = 1)
    let reading_no_list = AccountReading {
        plan: CloudflarePlan::Free,
        zones: vec![zr],
        lists: HashMap::new(),
        foreign_list_names: Vec::new(),
        customer_list_count: 5,
        customer_list_items: 10,
    };
    let choices_no_list = choose_mechanisms(&reading_no_list, None, "acct-1");
    assert_eq!(
        choices_no_list
            .get(Action::Block.as_str())
            .and_then(|c| c.reason),
        Some(AccessRulesReason::NoListLeft)
    );
    assert_eq!(
        choices_no_list
            .get(Action::Block.as_str())
            .and_then(|c| c.plan),
        Some(CloudflarePlan::Free)
    );

    // describe when only AccessRules are used -> limit = CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT
    let access_status = blocking.describe(&reading_no_list, &choices_no_list, None, None);
    assert_eq!(
        access_status.usage.limit,
        Some(CLOUDFLARE_ACCESS_RULES_PER_ACCOUNT)
    );

    // choose_mechanisms: NoRuleLeft when zone already at free plan custom-rule limit (5)
    let full_rules: Vec<CfRule> = (0..5)
        .map(|i| CfRule {
            id: format!("c-{i}"),
            r#ref: format!("c-ref-{i}"),
            action: "block".to_string(),
            expression: "true".to_string(),
            enabled: true,
        })
        .collect();
    let zr_full = blocking.read_zone(
        sample_zone("z-full", "full.example.com", "free"),
        Some(CfRuleset {
            id: "rs-full".to_string(),
            rules: full_rules,
        }),
    );
    let reading_no_rule = AccountReading {
        plan: CloudflarePlan::Pro,
        zones: vec![zr_full],
        lists: HashMap::new(),
        foreign_list_names: Vec::new(),
        customer_list_count: 0,
        customer_list_items: 0,
    };
    let choices_no_rule = choose_mechanisms(&reading_no_rule, None, "acct-1");
    assert_eq!(
        choices_no_rule
            .get(Action::Block.as_str())
            .and_then(|c| c.reason),
        Some(AccessRulesReason::NoRuleLeft)
    );

    // choose_mechanisms stickiness preserves previous choice for same account_id
    let sticky = choose_mechanisms(&reading_no_rule, Some(&access_status), "acct-1");
    assert_eq!(
        sticky.get(Action::Block.as_str()).map(|c| c.mechanism),
        Some(CloudflareMechanism::AccessRules)
    );

    // describe mixed (List + AccessRules) -> usage.limit = None, and List-only -> plan limit - customer items
    let mut mixed = HashMap::new();
    mixed.insert(
        Action::Block.as_str().to_string(),
        MechanismChoice {
            mechanism: CloudflareMechanism::List,
            reason: None,
            plan: None,
            lists: None,
            zone_name: None,
            rules_used: None,
            rules_limit: None,
        },
    );
    mixed.insert(
        Action::Challenge.as_str().to_string(),
        MechanismChoice {
            mechanism: CloudflareMechanism::AccessRules,
            reason: Some(AccessRulesReason::NoListLeft),
            plan: Some(CloudflarePlan::Pro),
            lists: Some(1),
            zone_name: None,
            rules_used: None,
            rules_limit: None,
        },
    );
    let mixed_status = blocking.describe(&reading_no_rule, &mixed, Some(&access_status), None);
    assert_eq!(mixed_status.usage.limit, None);

    let mut list_only = HashMap::new();
    for action in ADDRESS_ACTIONS {
        list_only.insert(
            action.as_str().to_string(),
            MechanismChoice {
                mechanism: CloudflareMechanism::List,
                reason: None,
                plan: None,
                lists: None,
                zone_name: None,
                rules_used: None,
                rules_limit: None,
            },
        );
    }
    let list_status = blocking.describe(
        &reading_no_list,
        &list_only,
        None,
        Some("2026-01-01T00:00:00Z".to_string()),
    );
    assert_eq!(
        list_status.usage.limit,
        Some(CloudflarePlan::Free.list_items_limit().saturating_sub(10))
    );
}

#[tokio::test]
async fn read_account_set_up_zone_take_rules_set_up_and_check_cover_errors_and_paths(
) -> Result<(), String> {
    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();

    // 1. read_account: zone filters, foreign list detection, customer list counting, permission errors
    let transport = ScriptedTransport::from_fn(move |req| {
        if req.url.contains("/zones?") {
            return Ok(ok_json(json!([
                { "id": "z1", "name": "a.example.com", "status": "active", "plan": { "legacy_id": "pro" } },
                { "id": "z2", "name": "b.example.com", "status": "pending", "plan": { "legacy_id": "free" } },
                { "id": "z3", "name": "c.example.com", "status": "active", "plan": { "legacy_id": "free" } }
            ])));
        }
        if req.url.ends_with("/rules/lists") {
            return Ok(ok_json(json!([
                {
                    "id": "list-ours",
                    "name": block_list_name(Action::Block),
                    "kind": "ip",
                    "description": list_description(project_id),
                    "num_items": 3
                },
                {
                    "id": "list-foreign",
                    "name": block_list_name(Action::Challenge),
                    "kind": "ip",
                    "description": list_description(other_project_id),
                    "num_items": 2
                },
                {
                    "id": "list-customer",
                    "name": "my_office_ips",
                    "kind": "ip",
                    "description": "customer",
                    "num_items": 7
                }
            ])));
        }
        if req.url.contains("/entrypoint") {
            return Ok(err_json(404, "not found"));
        }
        Ok(ok_json(json!({})))
    });
    let mut blocking = make_blocking(transport, project_id);
    blocking.read_zone_ids = vec!["z1".to_string(), "z3".to_string()];
    blocking.block_zone_ids = vec!["z1".to_string()];

    let reading = blocking.read_account().await.map_err(|e| e.message)?;
    assert_eq!(reading.plan, CloudflarePlan::Pro);
    assert_eq!(reading.zones.len(), 1);
    assert_eq!(reading.zones[0].zone.id, "z1");
    assert!(reading.lists.contains_key(Action::Block.as_str()));
    assert_eq!(
        reading.foreign_list_names,
        vec![block_list_name(Action::Challenge)]
    );
    assert_eq!(reading.customer_list_count, 2);
    assert_eq!(reading.customer_list_items, 9);

    // set_up refuses foreign list names
    let foreign_err = blocking.set_up(None, None, None).await;
    assert!(foreign_err.is_err());

    // read_account MissingPermission on list_lists and on entrypoint
    let perm_list_t =
        ScriptedTransport::from_queue(vec![ok_json(json!([])), err_json(403, "forbidden")]);
    let perm_err = make_blocking(perm_list_t, project_id).read_account().await;
    assert!(perm_err
        .err()
        .is_some_and(|e| e.message.contains(LIST_EDIT_PERMISSION)));

    let perm_zone_t = ScriptedTransport::from_queue(vec![
        ok_json(
            json!([{ "id": "z1", "name": "a.example.com", "status": "active", "plan": { "legacy_id": "free" } }]),
        ),
        ok_json(json!([])),
        err_json(403, "forbidden"),
    ]);
    let perm_zone_err = make_blocking(perm_zone_t, project_id).read_account().await;
    assert!(perm_zone_err
        .err()
        .is_some_and(|e| e.message.contains(WAF_EDIT_PERMISSION)));

    // 2. set_up_zone: empty actions no-op, create entrypoint errors (LimitReached, MissingPermission, Other),
    //    existing ruleset with Enforcing skip + update_custom_rule + add_custom_rule
    let mut zr = ZoneReading {
        zone: sample_zone("z1", "a.example.com", "pro"),
        plan: CloudflarePlan::Pro,
        ruleset: None,
        oneuptime_rules: HashMap::new(),
        skip_addresses: Vec::new(),
    };
    let empty_mechs = HashMap::new();
    blocking
        .set_up_zone(&mut zr, &empty_mechs)
        .await
        .map_err(|e| e.message)?;

    let mut list_mechs = HashMap::new();
    for action in ADDRESS_ACTIONS {
        list_mechs.insert(
            action.as_str().to_string(),
            MechanismChoice {
                mechanism: CloudflareMechanism::List,
                reason: None,
                plan: None,
                lists: None,
                zone_name: None,
                rules_used: None,
                rules_limit: None,
            },
        );
    }

    for (status, msg, expected_sub) in [
        (400, "exceeded maximum rules limit", "no custom rule left"),
        (403, "forbidden", WAF_EDIT_PERMISSION),
        (500, "boom", "boom"),
    ] {
        let t = ScriptedTransport::from_queue(vec![err_json(status, msg)]);
        let b = make_blocking(t, project_id);
        let err = b.set_up_zone(&mut zr, &list_mechs).await;
        assert!(err.err().is_some_and(|e| e.message.contains(expected_sub)));
    }

    // Create entrypoint succeeds, then update disabled rule + add missing rule
    let created_rs = json!({
        "id": "rs-1",
        "rules": [{
            "id": "r-block",
            "ref": block_rule_ref(Action::Block),
            "action": block_rule_action(Action::Block),
            "expression": block_rule_expression(Action::Block),
            "enabled": false,
            "description": "OneUptime"
        }]
    });
    let updated_rs = json!({
        "id": "rs-1",
        "rules": [{
            "id": "r-block",
            "ref": block_rule_ref(Action::Block),
            "action": block_rule_action(Action::Block),
            "expression": block_rule_expression(Action::Block),
            "enabled": true,
            "description": "OneUptime"
        }]
    });
    let added_rs = json!({
        "id": "rs-1",
        "rules": [
            {
                "id": "r-block",
                "ref": block_rule_ref(Action::Block),
                "action": block_rule_action(Action::Block),
                "expression": block_rule_expression(Action::Block),
                "enabled": true,
                "description": "OneUptime"
            },
            {
                "id": "r-chal",
                "ref": block_rule_ref(Action::Challenge),
                "action": block_rule_action(Action::Challenge),
                "expression": block_rule_expression(Action::Challenge),
                "enabled": true,
                "description": "OneUptime"
            }
        ]
    });
    let t_setup = ScriptedTransport::from_queue(vec![
        ok_json(created_rs),
        ok_json(updated_rs),
        ok_json(added_rs),
    ]);
    let b_setup = make_blocking(t_setup, project_id);
    b_setup
        .set_up_zone(&mut zr, &list_mechs)
        .await
        .map_err(|e| e.message)?;
    assert!(zr.ruleset.is_some());
    // Now second call updates disabled Block rule and adds missing Challenge rule
    b_setup
        .set_up_zone(&mut zr, &list_mechs)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(zr.oneuptime_rules.len(), 2);
    // Third call sees both Enforcing -> no transport calls!
    b_setup
        .set_up_zone(&mut zr, &list_mechs)
        .await
        .map_err(|e| e.message)?;

    // 3. take_rules_out_of_zone: None ruleset, 404 tolerated, 500 propagated
    let t_take_none = ScriptedTransport::from_queue(vec![err_json(404, "no entrypoint")]);
    make_blocking(t_take_none, project_id)
        .take_rules_out_of_zone("z1")
        .await
        .map_err(|e| e.message)?;

    let t_take_404 = ScriptedTransport::from_queue(vec![
        ok_json(json!({
            "id": "rs-1",
            "rules": [{
                "id": "r-1",
                "ref": block_rule_ref(Action::Block),
                "action": "block",
                "expression": "true",
                "enabled": true,
                "description": "OneUptime"
            }]
        })),
        err_json(404, "gone"),
    ]);
    make_blocking(t_take_404, project_id)
        .take_rules_out_of_zone("z1")
        .await
        .map_err(|e| e.message)?;

    let t_take_500 = ScriptedTransport::from_queue(vec![
        ok_json(json!({
            "id": "rs-1",
            "rules": [{
                "id": "r-1",
                "ref": block_rule_ref(Action::Block),
                "action": "block",
                "expression": "true",
                "enabled": true,
                "description": "OneUptime"
            }]
        })),
        err_json(500, "delete err"),
    ]);
    assert!(make_blocking(t_take_500, project_id)
        .take_rules_out_of_zone("z1")
        .await
        .is_err());

    // 4. set_up: creates lists, sets up filtered zone, takes rules out of removed previous zone;
    //    plus create_list LimitReached error
    let t_limit = ScriptedTransport::from_queue(vec![
        ok_json(
            json!([{ "id": "z1", "name": "a.example.com", "status": "active", "plan": { "legacy_id": "pro" } }]),
        ),
        ok_json(json!([])),
        err_json(404, "no entrypoint"),
        err_json(400, "maximum lists limit reached"),
    ]);
    let limit_err = make_blocking(t_limit, project_id)
        .set_up(None, None, None)
        .await;
    assert!(limit_err
        .err()
        .is_some_and(|e| e.message.contains("has no list left")));

    let t_full_setup = ScriptedTransport::from_fn(move |req| {
        if req.url.contains("/zones?") {
            return Ok(ok_json(json!([
                { "id": "z1", "name": "a.example.com", "status": "active", "plan": { "legacy_id": "pro" } },
                { "id": "z2", "name": "b.example.com", "status": "active", "plan": { "legacy_id": "pro" } }
            ])));
        }
        if req.method == HttpMethod::GET && req.url.ends_with("/rules/lists") {
            return Ok(ok_json(json!([])));
        }
        if req.method == HttpMethod::POST && req.url.ends_with("/rules/lists") {
            return Ok(ok_json(json!({
                "id": "list-new",
                "name": block_list_name(Action::Block),
                "kind": "ip",
                "description": list_description(project_id),
                "num_items": 0
            })));
        }
        if req.method == HttpMethod::GET && req.url.contains("/zones/z-old/") {
            return Ok(ok_json(json!({
                "id": "rs-old",
                "rules": [{
                    "id": "r-old",
                    "ref": block_rule_ref(Action::Block),
                    "action": "block",
                    "expression": "true",
                    "enabled": true,
                    "description": "OneUptime"
                }]
            })));
        }
        if req.method == HttpMethod::DELETE {
            return Ok(ok_json(json!({})));
        }
        if req.method == HttpMethod::GET && req.url.contains("/entrypoint") {
            return Ok(err_json(404, "no entrypoint"));
        }
        if (req.method == HttpMethod::POST
            || req.method == HttpMethod::PUT
            || req.method == HttpMethod::PATCH)
            && req.url.contains("/rulesets")
        {
            return Ok(ok_json(json!({ "id": "rs-new", "rules": [] })));
        }
        Ok(ok_json(json!({})))
    });
    let prev_with_old_zone = BlockingStatus {
        checked_at: "2026-01-01T00:00:00Z".to_string(),
        account_id: "acct-1".to_string(),
        plan: CloudflarePlan::Pro,
        actions: Vec::new(),
        zones: vec![ZoneStatus {
            id: "z-old".to_string(),
            name: "old.example.com".to_string(),
            plan: CloudflarePlan::Pro,
            rules_used: 1,
            rules_limit: 20,
            rules: Vec::new(),
            skip_addresses: None,
        }],
        usage: UsageStatus {
            items: 0,
            limit: None,
        },
        setup_done_for: None,
        removal_done_for: None,
        removal_left: None,
        error: None,
        error_at: None,
    };
    let status = make_blocking(t_full_setup, project_id)
        .set_up(
            Some(&prev_with_old_zone),
            Some(&["z1".to_string()]),
            Some("2026-01-02T00:00:00Z"),
        )
        .await
        .map_err(|e| e.message)?;
    assert_eq!(
        status.setup_done_for.as_deref(),
        Some("2026-01-02T00:00:00Z")
    );

    // 5. check: sets up new zone (not in previous.zones), records error in status.error on failure
    let t_check = ScriptedTransport::from_queue(vec![
        ok_json(
            json!([{ "id": "z-new", "name": "new.example.com", "status": "active", "plan": { "legacy_id": "pro" } }]),
        ),
        ok_json(json!([])),
        err_json(404, "no entrypoint"),
        err_json(403, "no waf write"),
    ]);
    let checked = make_blocking(t_check, project_id)
        .check(Some(&prev_with_old_zone))
        .await
        .map_err(|e| e.message)?;
    assert!(checked
        .error
        .as_deref()
        .is_some_and(|m| m.contains(WAF_EDIT_PERMISSION)));
    assert!(checked.error_at.is_some());

    Ok(())
}

#[tokio::test]
async fn bulk_ops_read_held_add_remove_and_tear_down_cover_all_branches() -> Result<(), String> {
    let project_id = Uuid::new_v4();

    // 1. run_bulk_op: busy retry -> success, polling pending -> completed, busy timeout, MissingPermission, Other
    let t_poll = ScriptedTransport::from_queue(vec![
        ok_json(json!({ "id": "op-1", "status": "pending" })),
        ok_json(json!({ "id": "op-1", "status": "completed" })),
    ]);
    let b_poll = make_blocking(t_poll, project_id);
    let attempts = Arc::new(Mutex::new(0usize));
    let attempts_cl = Arc::clone(&attempts);
    let op = b_poll
        .run_bulk_op(|| {
            let attempts_cl = Arc::clone(&attempts_cl);
            async move {
                let mut n = attempts_cl.lock();
                *n += 1;
                if *n == 1 {
                    Err(CfApiError {
                        kind: CfErrorKind::Busy,
                        message: "busy".to_string(),
                    })
                } else {
                    Ok("op-1".to_string())
                }
            }
        })
        .await
        .map_err(|e| e.message)?;
    assert_eq!(op.status, "completed");

    // Busy exhaustion
    let busy_err = b_poll
        .run_bulk_op(|| async {
            Err(CfApiError {
                kind: CfErrorKind::Busy,
                message: "still busy".to_string(),
            })
        })
        .await;
    assert!(busy_err
        .err()
        .is_some_and(|e| e.message.contains("still running")));

    // MissingPermission & Other
    let perm_err = b_poll
        .run_bulk_op(|| async {
            Err(CfApiError {
                kind: CfErrorKind::MissingPermission,
                message: "nope".to_string(),
            })
        })
        .await;
    assert!(perm_err
        .err()
        .is_some_and(|e| e.message.contains(LIST_EDIT_PERMISSION)));

    let other_err = b_poll
        .run_bulk_op(|| async {
            Err(CfApiError {
                kind: CfErrorKind::Other,
                message: "other fail".to_string(),
            })
        })
        .await;
    assert!(other_err
        .err()
        .is_some_and(|e| e.message.contains("other fail")));

    // 2. read_oneuptime_asn_access_rules (MissingPermission -> Ok empty, Other -> Err)
    let t_asn_perm = ScriptedTransport::from_queue(vec![err_json(403, "no access rules")]);
    assert!(make_blocking(t_asn_perm, project_id)
        .read_oneuptime_asn_access_rules(Action::Block)
        .await
        .map_err(|e| e.message)?
        .is_empty());

    let t_asn_err = ScriptedTransport::from_queue(vec![err_json(500, "cf down")]);
    assert!(make_blocking(t_asn_err, project_id)
        .read_oneuptime_asn_access_rules(Action::Block)
        .await
        .is_err());

    // 3. read_held: Block via List (with ASN rule + list items incl. non-OneUptime filtered),
    //    Challenge via AccessRules
    let list_and_access_status = BlockingStatus {
        checked_at: "2026-01-01T00:00:00Z".to_string(),
        account_id: "acct-1".to_string(),
        plan: CloudflarePlan::Pro,
        actions: vec![
            ActionStatus {
                action: Action::Block.as_str().to_string(),
                choice: MechanismChoice {
                    mechanism: CloudflareMechanism::List,
                    reason: None,
                    plan: None,
                    lists: None,
                    zone_name: None,
                    rules_used: None,
                    rules_limit: None,
                },
                list_id: Some("list-block".to_string()),
                is_in_place: true,
            },
            ActionStatus {
                action: Action::Challenge.as_str().to_string(),
                choice: MechanismChoice {
                    mechanism: CloudflareMechanism::AccessRules,
                    reason: Some(AccessRulesReason::NoListLeft),
                    plan: Some(CloudflarePlan::Pro),
                    lists: Some(1),
                    zone_name: None,
                    rules_used: None,
                    rules_limit: None,
                },
                list_id: None,
                is_in_place: true,
            },
        ],
        zones: Vec::new(),
        usage: UsageStatus {
            items: 0,
            limit: None,
        },
        setup_done_for: None,
        removal_done_for: None,
        removal_left: None,
        error: None,
        error_at: None,
    };
    let t_held = ScriptedTransport::from_fn(|req| {
        if req.url.contains("firewall/access_rules/rules") && req.url.contains("mode=block") {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [{
                        "id": "ar-asn",
                        "mode": "block",
                        "notes": "OneUptime blocklist: asn",
                        "configuration": { "target": "asn", "value": "AS64512" }
                    }],
                    "result_info": { "total_pages": 1 }
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if req.url.contains("/rules/lists/list-block/items") {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [
                        { "id": "li-1", "ip": "203.0.113.10", "comment": "OneUptime blocklist: ip" },
                        { "id": "li-2", "ip": "203.0.113.11", "comment": "manual admin entry" }
                    ],
                    "result_info": {}
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if req.url.contains("firewall/access_rules/rules")
            && req.url.contains("mode=managed_challenge")
        {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [{
                        "id": "ar-chal",
                        "mode": "managed_challenge",
                        "notes": "OneUptime blocklist: challenge",
                        "configuration": { "target": "ip", "value": "203.0.113.20" }
                    }],
                    "result_info": { "total_pages": 1 }
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(ok_json(json!([])))
    });
    let held = make_blocking(t_held, project_id)
        .read_held(&list_and_access_status)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(held.len(), 3);

    // 4. add_to_list failed (limit/full vs generic vs empty error)
    for (op_err, expect_sub) in [
        ("maximum items exceeded", "is full"),
        ("internal failure", "internal failure"),
        ("", "the operation failed"),
    ] {
        let t = ScriptedTransport::from_queue(vec![
            ok_json(json!({ "operation_id": "op-fail" })),
            ok_json(json!({ "id": "op-fail", "status": "failed", "error": op_err })),
        ]);
        let entry = sample_entry("203.0.113.1", Action::Block);
        let res = make_blocking(t, project_id)
            .add_to_list("list-1", Action::Block, &[&entry])
            .await
            .map_err(|e| e.message)?;
        assert_eq!(res.len(), 1);
        assert!(!res[0].is_done);
        assert!(res[0]
            .error
            .as_deref()
            .is_some_and(|m| m.contains(expect_sub)));
    }

    // 5. add_access_rules: invalid config, success, LimitReached, BadRequest, MissingPermission (per-item vs fatal), Other
    let invalid_entry = sample_entry("not-an-ip-or-asn", Action::Block);
    let ip_entry = sample_entry("203.0.113.5", Action::Block);
    let t_ar = ScriptedTransport::from_queue(vec![
        ok_json(
            json!({ "id": "ar-1", "mode": "block", "notes": "OneUptime", "configuration": { "target": "ip", "value": "203.0.113.5" } }),
        ),
        err_json(400, "maximum rules limit reached"),
        err_json(400, "duplicate rule"),
        err_json(403, "no permission"),
    ]);
    let ar_res = make_blocking(t_ar, project_id)
        .add_access_rules(
            Action::Block,
            &[&invalid_entry, &ip_entry, &ip_entry, &ip_entry, &ip_entry],
            true,
        )
        .await
        .map_err(|e| e.message)?;
    assert_eq!(ar_res.len(), 5);
    assert!(!ar_res[0].is_done);
    assert!(ar_res[1].is_done);
    assert!(ar_res[2]
        .error
        .as_deref()
        .is_some_and(|m| m.contains("are full")));
    assert!(ar_res[3]
        .error
        .as_deref()
        .is_some_and(|m| m.contains("duplicate")));
    assert!(ar_res[4]
        .error
        .as_deref()
        .is_some_and(|m| m.contains(ACCESS_RULES_EDIT_PERMISSION)));

    let t_ar_fatal = ScriptedTransport::from_queue(vec![err_json(403, "forbidden")]);
    assert!(make_blocking(t_ar_fatal, project_id)
        .add_access_rules(Action::Block, &[&ip_entry], false)
        .await
        .is_err());

    let t_ar_other = ScriptedTransport::from_queue(vec![err_json(500, "err")]);
    assert!(make_blocking(t_ar_other, project_id)
        .add_access_rules(Action::Block, &[&ip_entry], true)
        .await
        .is_err());

    // 6. add: ASN + address when not set up, and ASN + address when set up (List + AccessRules)
    let empty_status = BlockingStatus {
        checked_at: "2026-01-01T00:00:00Z".to_string(),
        account_id: "acct-1".to_string(),
        plan: CloudflarePlan::Free,
        actions: Vec::new(),
        zones: Vec::new(),
        usage: UsageStatus {
            items: 0,
            limit: None,
        },
        setup_done_for: None,
        removal_done_for: None,
        removal_left: None,
        error: None,
        error_at: None,
    };
    let asn_entry = sample_entry("AS64512", Action::Block);
    let not_ready = make_blocking(ScriptedTransport::from_queue(Vec::new()), project_id)
        .add(&[asn_entry.clone(), ip_entry.clone()], &empty_status)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(not_ready.len(), 2);
    assert!(not_ready.iter().all(|r| !r.is_done));

    let chal_entry = sample_entry("203.0.113.6", Action::Challenge);
    let t_add_ok = ScriptedTransport::from_queue(vec![
        ok_json(
            json!({ "id": "ar-asn-1", "mode": "block", "notes": "OneUptime", "configuration": { "target": "asn", "value": "AS64512" } }),
        ),
        ok_json(json!({ "operation_id": "op-add" })),
        ok_json(json!({ "id": "op-add", "status": "completed" })),
        ok_json(
            json!({ "id": "ar-chal-1", "mode": "managed_challenge", "notes": "OneUptime", "configuration": { "target": "ip", "value": "203.0.113.6" } }),
        ),
    ]);
    let added = make_blocking(t_add_ok, project_id)
        .add(&[asn_entry, ip_entry, chal_entry], &list_and_access_status)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(added.len(), 3);
    assert!(added.iter().all(|r| r.is_done));

    // 7. remove & remove_access_rule: missing provider_ref, ASN delete (404 ok), List bulk delete failed, AccessRule delete
    let held_items = vec![
        HeldItem {
            value: "AS64512".to_string(),
            action: Action::Block.as_str().to_string(),
            provider_ref: Some("ar-asn".to_string()),
            confirmed_at: None,
            is_propagating: false,
            expires_at: None,
            not_in_force_reason: None,
            not_in_force_sentence: None,
        },
        HeldItem {
            value: "AS64513".to_string(),
            action: Action::Block.as_str().to_string(),
            provider_ref: None,
            confirmed_at: None,
            is_propagating: false,
            expires_at: None,
            not_in_force_reason: None,
            not_in_force_sentence: None,
        },
        HeldItem {
            value: "203.0.113.1".to_string(),
            action: Action::Block.as_str().to_string(),
            provider_ref: None,
            confirmed_at: None,
            is_propagating: false,
            expires_at: None,
            not_in_force_reason: None,
            not_in_force_sentence: None,
        },
        HeldItem {
            value: "203.0.113.2".to_string(),
            action: Action::Block.as_str().to_string(),
            provider_ref: Some("li-2".to_string()),
            confirmed_at: None,
            is_propagating: false,
            expires_at: None,
            not_in_force_reason: None,
            not_in_force_sentence: None,
        },
        HeldItem {
            value: "203.0.113.3".to_string(),
            action: Action::Challenge.as_str().to_string(),
            provider_ref: Some("ar-chal".to_string()),
            confirmed_at: None,
            is_propagating: false,
            expires_at: None,
            not_in_force_reason: None,
            not_in_force_sentence: None,
        },
    ];
    let t_rm = ScriptedTransport::from_queue(vec![
        err_json(404, "already gone"),
        ok_json(json!({ "operation_id": "op-del" })),
        ok_json(json!({ "id": "op-del", "status": "failed", "error": "" })),
        ok_json(json!({ "id": "ar-chal" })),
    ]);
    let removed = make_blocking(t_rm, project_id)
        .remove(&held_items, &list_and_access_status)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(removed.len(), 5);
    assert!(removed[0].is_done);
    assert!(!removed[1].is_done);
    assert!(!removed[2].is_done);
    assert!(!removed[3].is_done);
    assert!(removed[4].is_done);

    // 8. tear_down: foreign-item list preserved, own empty list deleted, access-rule budget exhaustion & rate limit
    let t_teardown = ScriptedTransport::from_fn(move |req| {
        if req.url.contains("/zones?") {
            return Ok(ok_json(json!([])));
        }
        if req.method == HttpMethod::GET && req.url.ends_with("/rules/lists") {
            return Ok(ok_json(json!([
                {
                    "id": "list-block",
                    "name": block_list_name(Action::Block),
                    "kind": "ip",
                    "description": list_description(project_id),
                    "num_items": 2
                },
                {
                    "id": "list-chal",
                    "name": block_list_name(Action::Challenge),
                    "kind": "ip",
                    "description": list_description(project_id),
                    "num_items": 0
                }
            ])));
        }
        if req.method == HttpMethod::GET && req.url.contains("/rules/lists/list-block/items") {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [
                        { "id": "li-ours", "ip": "203.0.113.1", "comment": "OneUptime blocklist: ours" },
                        { "id": "li-foreign", "ip": "203.0.113.2", "comment": "manual entry" }
                    ],
                    "result_info": {}
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if req.method == HttpMethod::GET && req.url.contains("/rules/lists/list-chal/items") {
            return Ok(HttpResponse::new(
                200,
                json!({ "success": true, "result": [], "result_info": {} }).to_string(),
                BTreeMap::new(),
            ));
        }
        if req.method == HttpMethod::DELETE && req.url.contains("/rules/lists/list-block/items") {
            return Ok(ok_json(json!({ "operation_id": "op-td" })));
        }
        if req.url.contains("/bulk_operations/op-td") {
            return Ok(ok_json(json!({ "id": "op-td", "status": "completed" })));
        }
        if req.method == HttpMethod::DELETE && req.url.ends_with("/rules/lists/list-chal") {
            return Ok(err_json(404, "already deleted"));
        }
        if req.method == HttpMethod::GET
            && req.url.contains("firewall/access_rules/rules")
            && req.url.contains("mode=block")
        {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [
                        { "id": "ar-1", "mode": "block", "notes": "OneUptime blocklist: 1", "configuration": { "target": "ip", "value": "203.0.113.1" } },
                        { "id": "ar-2", "mode": "block", "notes": "OneUptime blocklist: 2", "configuration": { "target": "ip", "value": "203.0.113.2" } }
                    ],
                    "result_info": { "total_pages": 1 }
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if req.method == HttpMethod::GET
            && req.url.contains("firewall/access_rules/rules")
            && req.url.contains("mode=managed_challenge")
        {
            return Ok(err_json(403, "no permission"));
        }
        if req.method == HttpMethod::DELETE && req.url.ends_with("/ar-1") {
            return Ok(err_json(404, "gone"));
        }
        if req.method == HttpMethod::DELETE && req.url.ends_with("/ar-2") {
            return Ok(err_json(429, "rate limited"));
        }
        Ok(ok_json(json!({})))
    });
    let (done, left, kept_lists) = make_blocking(t_teardown, project_id)
        .tear_down(None, 30_000)
        .await
        .map_err(|e| e.message)?;
    assert!(!done);
    assert_eq!(left, 1);
    assert_eq!(kept_lists, vec![block_list_name(Action::Block)]);

    // tear_down budget exhaustion (budget_ms = 0) skips deleting remaining access rules
    let t_budget = ScriptedTransport::from_fn(|req| {
        if req.url.contains("/zones?") || req.url.ends_with("/rules/lists") {
            return Ok(ok_json(json!([])));
        }
        if req.url.contains("mode=block") {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [{ "id": "ar-b", "mode": "block", "notes": "OneUptime blocklist: b", "configuration": { "target": "ip", "value": "203.0.113.9" } }],
                    "result_info": { "total_pages": 1 }
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        Ok(HttpResponse::new(
            200,
            json!({ "success": true, "result": [], "result_info": { "total_pages": 1 } })
                .to_string(),
            BTreeMap::new(),
        ))
    });
    let (budget_done, budget_left, _) = make_blocking(t_budget, project_id)
        .tear_down(None, 0)
        .await
        .map_err(|e| e.message)?;
    assert!(!budget_done);
    assert_eq!(budget_left, 1);

    // tear_down list bulk op failed returns Err; non-completed returns early Ok((false, ...))
    let t_td_fail = ScriptedTransport::from_fn(move |req| {
        if req.url.contains("/zones?") {
            return Ok(ok_json(json!([])));
        }
        if req.method == HttpMethod::GET && req.url.ends_with("/rules/lists") {
            return Ok(ok_json(json!([{
                "id": "list-block",
                "name": block_list_name(Action::Block),
                "kind": "ip",
                "description": list_description(project_id),
                "num_items": 1
            }])));
        }
        if req.method == HttpMethod::GET && req.url.contains("/items") {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [{ "id": "li-1", "ip": "203.0.113.1", "comment": "OneUptime blocklist: 1" }],
                    "result_info": {}
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if req.method == HttpMethod::DELETE && req.url.contains("/items") {
            return Ok(ok_json(json!({ "operation_id": "op-bad" })));
        }
        if req.url.contains("/bulk_operations/op-bad") {
            return Ok(ok_json(
                json!({ "id": "op-bad", "status": "failed", "error": "" }),
            ));
        }
        Ok(ok_json(json!({})))
    });
    assert!(make_blocking(t_td_fail, project_id)
        .tear_down(None, 30_000)
        .await
        .is_err());

    let t_td_pending = ScriptedTransport::from_fn(move |req| {
        if req.url.contains("/zones?") {
            return Ok(ok_json(json!([])));
        }
        if req.method == HttpMethod::GET && req.url.ends_with("/rules/lists") {
            return Ok(ok_json(json!([{
                "id": "list-block",
                "name": block_list_name(Action::Block),
                "kind": "ip",
                "description": list_description(project_id),
                "num_items": 1
            }])));
        }
        if req.method == HttpMethod::GET && req.url.contains("/items") {
            return Ok(HttpResponse::new(
                200,
                json!({
                    "success": true,
                    "result": [{ "id": "li-1", "ip": "203.0.113.1", "comment": "OneUptime blocklist: 1" }],
                    "result_info": {}
                })
                .to_string(),
                BTreeMap::new(),
            ));
        }
        if req.method == HttpMethod::DELETE && req.url.contains("/items") {
            return Ok(ok_json(json!({ "operation_id": "op-pend" })));
        }
        if req.url.contains("/bulk_operations/op-pend") {
            return Ok(ok_json(json!({ "id": "op-pend", "status": "running" })));
        }
        Ok(ok_json(json!({})))
    });
    let (pend_done, pend_left, _) = make_blocking(t_td_pending, project_id)
        .tear_down(None, 30_000)
        .await
        .map_err(|e| e.message)?;
    assert!(!pend_done);
    assert_eq!(pend_left, 1);

    Ok(())
}
