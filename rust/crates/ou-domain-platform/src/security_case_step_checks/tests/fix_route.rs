//! Unit tests for `checks/fix_route.rs` (pure helpers, all verdict states, and
//! `FixRouteStepCheck::check` via mock `StepCheckEvidence`).

use super::{dt, empty_target, prev_check, sample_detection, MockEvidence};
use crate::security_case_connections::match_rules::{
    SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
use crate::security_case_context::matches::SecurityCaseMatchesJson;
use crate::security_case_step_checks::checks::{
    decide_fix_route, decide_nothing_shipped, get_fix_criterion, get_fix_route_window,
    get_needed_proof, get_pull_request_label, get_shipped_changes, pick_fixing_change,
    short_commit_sha, FixRouteCriterion, FixRouteStepCheck, ShippedChange, FIX_ROUTE_MAX_PROOF,
    FIX_ROUTE_MIN_PROOF, FIX_ROUTE_ROLLOUT_GRACE_MINUTES, FIX_ROUTE_WATCH_DAYS,
    FIX_ROUTE_WINDOW_MAX_DAYS,
};
use crate::security_case_step_checks::helpers::{RouteAttackScope, RouteMatch, RouteMatchKind};
use crate::security_case_step_checks::response_plan::{
    ResponsePlan, ResponseStep, ResponseText, RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{
    words, EvidenceReadError, FixChangesReading, FixPullRequest, ResponseLink, RouteAttackCounts,
    RouteAttacksReading, SecurityCaseStepCheckState, ServiceDeploy, StepCheck, StepCheckCase,
    StepCheckContext,
};
use chrono::{DateTime, Duration, Utc};
use ou_code_host::pull_request_state::PullRequestState;
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

fn make_scope(service_ids: Vec<String>) -> RouteAttackScope {
    RouteAttackScope {
        route: "/api/orders".to_string(),
        rule: RouteMatch {
            kind: RouteMatchKind::Exact,
            path: "/api/orders".to_string(),
        },
        kinds: vec!["sqli".to_string()],
        service_ids,
    }
}

fn make_pr(
    state: PullRequestState,
    is_linked: bool,
    number: Option<i64>,
    merged_at: Option<DateTime<Utc>>,
    deployed_at: Option<DateTime<Utc>>,
) -> FixPullRequest {
    FixPullRequest {
        id: Uuid::new_v4().to_string(),
        is_linked,
        number,
        url: "https://github.com/acme/api/pull/42".to_string(),
        host: "GitHub".to_string(),
        state: state.as_str().to_string(),
        merged_at,
        deployed_at,
        deployed_version: String::new(),
        deployed_commit_sha: String::new(),
    }
}

fn make_reading(
    scope: &RouteAttackScope,
    opened: DateTime<Utc>,
    now: DateTime<Utc>,
    shipped_at: DateTime<Utc>,
    before: RouteAttackCounts,
    after: RouteAttackCounts,
) -> RouteAttacksReading {
    let all = RouteAttackCounts {
        requests: before.requests + after.requests,
        rejected: before.rejected + after.rejected,
        reached_app: before.reached_app + after.reached_app,
        errored: before.errored + after.errored,
        reached_database: before.reached_database + after.reached_database,
        unknown: before.unknown + after.unknown,
        first_at: before.first_at.or(after.first_at),
        last_at: after.last_at.or(before.last_at),
    };
    RouteAttacksReading {
        scope: scope.clone(),
        window_start: opened,
        window_end: now,
        split_at: Some(shipped_at),
        settled_at: Some(shipped_at + Duration::minutes(FIX_ROUTE_ROLLOUT_GRACE_MINUTES)),
        before,
        after,
        all,
        last_through_at: None,
        last_harm_at: None,
        first_through_after_at: None,
        first_harm_after_at: None,
        through_after_trace_ids: Vec::new(),
        edge_stopped_after: 0,
    }
}

#[test]
fn fix_route_pure_helpers_labels_grouping_proof_and_window() -> Result<(), &'static str> {
    assert_eq!(short_commit_sha("  abcdef1234567890  "), "abcdef1");
    assert_eq!(short_commit_sha("abc"), "abc");

    let mut pr = make_pr(PullRequestState::Open, true, Some(77), None, None);
    assert_eq!(get_pull_request_label(&pr), "#77");
    pr.number = None;
    pr.url = "https://github.com/org/repo/pull/77".to_string();
    assert_eq!(
        get_pull_request_label(&pr),
        "https://github.com/org/repo/pull/77"
    );

    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let deploy1 = opened + Duration::minutes(20);
    let deploy2 = deploy1 + Duration::minutes(5); // within 10m group window
    let deploy3 = deploy1 + Duration::minutes(30); // new group

    let mut pr_with_ver = make_pr(
        PullRequestState::Merged,
        false,
        Some(10),
        Some(opened + Duration::minutes(15)),
        Some(deploy1 + Duration::minutes(2)),
    );
    pr_with_ver.deployed_version = "v3.1.0".to_string();

    let mut pr_with_sha = make_pr(
        PullRequestState::Merged,
        true,
        None,
        Some(opened + Duration::minutes(40)),
        Some(deploy3 + Duration::minutes(1)),
    );
    pr_with_sha.url = String::new();
    pr_with_sha.deployed_commit_sha = "1234567890abcdef".to_string();

    let pr_before_since = make_pr(
        PullRequestState::Merged,
        true,
        Some(5),
        Some(opened - Duration::minutes(30)),
        Some(opened - Duration::minutes(10)),
    );

    let mut pr_fallback_num = make_pr(
        PullRequestState::Merged,
        true,
        Some(99),
        Some(opened + Duration::minutes(80)),
        Some(opened + Duration::minutes(90)),
    );
    pr_fallback_num.deployed_version = String::new();

    let changes = FixChangesReading {
        pull_requests: vec![pr_with_ver, pr_with_sha, pr_before_since, pr_fallback_num],
        deploys: vec![
            ServiceDeploy {
                id: "d0".to_string(),
                time: opened - Duration::minutes(5), // pre-since -> ignored
                service_id: "svc-1".to_string(),
                label: "v0.9.0".to_string(),
            },
            ServiceDeploy {
                id: "d1".to_string(),
                time: deploy1,
                service_id: "svc-1".to_string(),
                label: "v3.0.9".to_string(),
            },
            ServiceDeploy {
                id: "d2".to_string(),
                time: deploy2,
                service_id: "svc-1".to_string(),
                label: "v3.1.0-rc".to_string(),
            },
            ServiceDeploy {
                id: "d3".to_string(),
                time: deploy3,
                service_id: "svc-1".to_string(),
                label: String::new(),
            },
        ],
        has_deploy_data: true,
        service_names: BTreeMap::new(),
    };

    let shipped = get_shipped_changes(&changes, opened);
    assert_eq!(shipped.len(), 3);
    // Grouped oldest-first: Group 0 uses PR's deployed_version ("v3.1.0"),
    // Group 1 uses short commit SHA ("1234567"), Group 2 uses PR number ("#99").
    assert_eq!(shipped[0].label, "v3.1.0");
    assert_eq!(shipped[0].time, deploy1);
    assert_eq!(shipped[1].label, "1234567");
    assert_eq!(shipped[2].label, "#99");

    // Needed proof math
    assert_eq!(get_needed_proof(0, 10), None);
    assert_eq!(get_needed_proof(5, 0), None);
    assert_eq!(get_needed_proof(5, 5), Some(FIX_ROUTE_MIN_PROOF)); // 100% rate -> FIX_ROUTE_MIN_PROOF (3)
    assert!(get_needed_proof(5, 10)
        .is_some_and(|n| (FIX_ROUTE_MIN_PROOF..=FIX_ROUTE_MAX_PROOF).contains(&n)));
    assert_eq!(get_needed_proof(1, 1000), None); // needs > 50 attempts -> None

    // pick_fixing_change (returns index of earliest change whose settled_at > last_harm_at)
    let chosen = pick_fixing_change(&shipped, Some(deploy3));
    assert_eq!(chosen.map(|i| shipped[i].label.as_str()), Some("1234567"));
    let chosen_none = pick_fixing_change(&shipped, Some(opened + Duration::minutes(200)));
    assert_eq!(chosen_none, None);

    // get_fix_criterion: before counts vs fallback to all
    let scope = make_scope(Vec::new());
    let db_reading = make_reading(
        &scope,
        opened,
        opened + Duration::minutes(60),
        deploy1,
        RouteAttackCounts {
            requests: 3,
            reached_database: 1,
            ..RouteAttackCounts::default()
        },
        RouteAttackCounts::default(),
    );
    assert_eq!(
        get_fix_criterion(&db_reading),
        FixRouteCriterion::KeptOutOfDatabase
    );
    let mut fallback_reading = make_reading(
        &scope,
        opened,
        opened + Duration::minutes(60),
        deploy1,
        RouteAttackCounts::default(),
        RouteAttackCounts::default(),
    );
    fallback_reading.all = RouteAttackCounts {
        requests: 4,
        reached_database: 1,
        ..RouteAttackCounts::default()
    };
    assert_eq!(
        get_fix_criterion(&fallback_reading),
        FixRouteCriterion::KeptOutOfDatabase
    );
    fallback_reading.all = RouteAttackCounts {
        requests: 4,
        reached_app: 2,
        ..RouteAttackCounts::default()
    };
    assert_eq!(
        get_fix_criterion(&fallback_reading),
        FixRouteCriterion::TurnedAway
    );

    // get_fix_route_window clamps to 30 days
    let old_opened = opened - Duration::days(60);
    let (win_start, win_end) = get_fix_route_window(Some(old_opened), opened, opened);
    assert_eq!(win_end, opened);
    assert_eq!(
        win_start,
        opened - Duration::days(FIX_ROUTE_WINDOW_MAX_DAYS)
    );
    Ok(())
}

#[test]
fn decide_nothing_shipped_covers_all_five_branches() -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;

    // 1. Open AI PR (is_linked = false)
    let ai_open = make_pr(PullRequestState::Open, false, Some(12), None, None);
    let res_ai_open = decide_nothing_shipped(
        &make_scope(vec!["svc-1".to_string()]),
        &FixChangesReading {
            pull_requests: vec![ai_open],
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::from([("svc-1".to_string(), "Orders API".to_string())]),
        },
    );
    assert_eq!(res_ai_open.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        res_ai_open.evidence.sentence.template,
        words::CHECK_FIX_PULL_REQUEST_OPEN.into()
    );
    assert!(matches!(
        res_ai_open.evidence.links.first(),
        Some(ResponseLink::OpenProvider { provider, .. }) if provider == "GitHub"
    ));

    // 2. Open linked PR (with empty URL -> no link)
    let mut linked_open = make_pr(PullRequestState::Open, true, Some(15), None, None);
    linked_open.url = String::new();
    let res_linked = decide_nothing_shipped(
        &make_scope(vec!["svc-1".to_string()]),
        &FixChangesReading {
            pull_requests: vec![linked_open],
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::new(),
        },
    );
    assert_eq!(res_linked.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        res_linked.evidence.sentence.template,
        words::CHECK_FIX_LINKED_PULL_REQUEST_OPEN.into()
    );
    assert!(res_linked.evidence.links.is_empty());

    // 3. Merged PR not shipped yet
    let merged_unshipped = make_pr(
        PullRequestState::Merged,
        false,
        Some(18),
        Some(opened + Duration::minutes(10)),
        None,
    );
    let res_merged = decide_nothing_shipped(
        &make_scope(vec!["svc-1".to_string()]),
        &FixChangesReading {
            pull_requests: vec![merged_unshipped],
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::new(),
        },
    );
    assert_eq!(res_merged.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        res_merged.evidence.sentence.template,
        words::CHECK_FIX_PULL_REQUEST_NOT_SHIPPED.into()
    );

    // 4. No service IDs -> CannotTell NoService
    let res_no_svc = decide_nothing_shipped(&make_scope(Vec::new()), &FixChangesReading::default());
    assert_eq!(res_no_svc.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        res_no_svc.evidence.sentence.template,
        words::CHECK_FIX_CANNOT_NO_SERVICE.into()
    );

    // 5. Service has no deploy data -> CannotTell NoDeployData (falls back to raw service ID when unnamed)
    let res_no_deploys = decide_nothing_shipped(
        &make_scope(vec!["svc-1".to_string()]),
        &FixChangesReading {
            pull_requests: Vec::new(),
            deploys: Vec::new(),
            has_deploy_data: false,
            service_names: BTreeMap::new(),
        },
    );
    assert_eq!(res_no_deploys.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        res_no_deploys.evidence.sentence.template,
        words::CHECK_FIX_CANNOT_NO_DEPLOYS.into()
    );
    assert_eq!(
        res_no_deploys
            .evidence
            .sentence
            .values
            .get("service")
            .map(String::as_str),
        Some("svc-1")
    );

    // 6. Deploy data exists, nothing shipped since case opened -> NotDone NothingShipped
    let res_nothing = decide_nothing_shipped(
        &make_scope(vec!["svc-1".to_string()]),
        &FixChangesReading {
            pull_requests: Vec::new(),
            deploys: Vec::new(),
            has_deploy_data: true,
            service_names: BTreeMap::from([("svc-1".to_string(), "Orders API".to_string())]),
        },
    );
    assert_eq!(res_nothing.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        res_nothing.evidence.sentence.template,
        words::CHECK_FIX_NOTHING_SHIPPED.into()
    );
    assert_eq!(
        res_nothing
            .evidence
            .sentence
            .values
            .get("service")
            .map(String::as_str),
        Some("Orders API")
    );
    Ok(())
}

#[test]
fn decide_fix_route_covers_regressed_not_done_verified_cannot_tell_and_looks_done(
) -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let shipped_at = opened + Duration::minutes(30);
    let now = shipped_at + Duration::minutes(60);
    let scope = make_scope(vec!["svc-1".to_string()]);
    let pr = make_pr(
        PullRequestState::Merged,
        false,
        Some(42),
        Some(shipped_at - Duration::minutes(5)),
        Some(shipped_at),
    );
    let change = ShippedChange {
        time: shipped_at,
        label: "v2.5.0".to_string(),
        pull_request: Some(pr),
    };

    let before_through = RouteAttackCounts {
        requests: 10,
        rejected: 0,
        reached_app: 10,
        errored: 0,
        reached_database: 0,
        unknown: 0,
        first_at: Some(opened),
        last_at: Some(shipped_at - Duration::minutes(1)),
    };

    // A. NotDone (TurnedAway) with traces + before fact + edge stopped + unfollowed
    let after_through = RouteAttackCounts {
        requests: 4,
        rejected: 1,
        reached_app: 2,
        unknown: 1,
        first_at: Some(now - Duration::minutes(10)),
        last_at: Some(now - Duration::minutes(2)),
        ..RouteAttackCounts::default()
    };
    let mut reading = make_reading(
        &scope,
        opened,
        now,
        shipped_at,
        before_through.clone(),
        after_through,
    );
    reading.first_through_after_at = Some(now - Duration::minutes(8));
    reading.through_after_trace_ids = vec!["tr-1".to_string()];
    reading.edge_stopped_after = 3;

    let target = empty_target(RESPONSE_STEP_KINDS.fix_public_app, "");
    let not_done = decide_fix_route(
        &scope,
        now,
        &target,
        &change,
        false,
        FixRouteCriterion::TurnedAway,
        &reading,
    );
    assert_eq!(not_done.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        not_done.evidence.sentence.template,
        words::CHECK_FIX_ROUTE_STILL_THROUGH.into()
    );
    assert!(not_done
        .evidence
        .links
        .iter()
        .any(|l| matches!(l, ResponseLink::OpenTraces { .. })));
    assert!(not_done
        .evidence
        .links
        .iter()
        .any(|l| matches!(l, ResponseLink::OpenProvider { .. })));

    // B. Regressed when previously holding (TurnedAway)
    reading.last_through_at = Some(now - Duration::minutes(5));
    let mut reg_target = target.clone();
    reg_target.previous = Some(prev_check(
        RESPONSE_STEP_KINDS.fix_public_app,
        SecurityCaseStepCheckState::Verified,
        shipped_at + Duration::minutes(20),
        BTreeMap::from([(
            "doneSince".to_string(),
            json!((shipped_at + Duration::minutes(10)).to_rfc3339()),
        )]),
    ));
    let regressed = decide_fix_route(
        &scope,
        now,
        &reg_target,
        &change,
        false,
        FixRouteCriterion::TurnedAway,
        &reading,
    );
    assert_eq!(regressed.state, SecurityCaseStepCheckState::Regressed);
    assert_eq!(
        regressed.evidence.sentence.template,
        words::CHECK_FIX_ROUTE_REGRESSED.into()
    );

    // C. Regressed (KeptOutOfDatabase) when still regressed from previous check
    let mut db_reading = reading.clone();
    db_reading.after.reached_database = 1;
    db_reading.first_harm_after_at = Some(now - Duration::minutes(6));
    reg_target.previous = Some(prev_check(
        RESPONSE_STEP_KINDS.fix_public_app,
        SecurityCaseStepCheckState::Regressed,
        now - Duration::minutes(15),
        BTreeMap::new(),
    ));
    let reg_db = decide_fix_route(
        &scope,
        now,
        &reg_target,
        &change,
        false,
        FixRouteCriterion::KeptOutOfDatabase,
        &db_reading,
    );
    assert_eq!(reg_db.state, SecurityCaseStepCheckState::Regressed);
    assert_eq!(
        reg_db.evidence.sentence.template,
        words::CHECK_FIX_ROUTE_REGRESSED_DATABASE.into()
    );

    // D. CannotTell when after requests exist but none followed (unknown > 0, followed == 0)
    let unfollowed_after = RouteAttackCounts {
        requests: 3,
        unknown: 3,
        ..RouteAttackCounts::default()
    };
    let unfollowed_reading = make_reading(
        &scope,
        opened,
        now,
        shipped_at,
        before_through.clone(),
        unfollowed_after,
    );
    let cannot_tell = decide_fix_route(
        &scope,
        now,
        &target,
        &change,
        false,
        FixRouteCriterion::TurnedAway,
        &unfollowed_reading,
    );
    assert_eq!(cannot_tell.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        cannot_tell.evidence.sentence.template,
        words::CHECK_FIX_CANNOT_NOT_FOLLOWED.into()
    );

    // E. Verified (TurnedAway) with enough rejected attempts after rollout
    let verified_after = RouteAttackCounts {
        requests: 7,
        rejected: 6,
        unknown: 1,
        ..RouteAttackCounts::default()
    };
    let mut ver_reading = make_reading(
        &scope,
        opened,
        now,
        shipped_at,
        before_through.clone(),
        verified_after,
    );
    ver_reading.edge_stopped_after = 2;
    let verified = decide_fix_route(
        &scope,
        now,
        &target,
        &change,
        false,
        FixRouteCriterion::TurnedAway,
        &ver_reading,
    );
    assert_eq!(verified.state, SecurityCaseStepCheckState::Verified);
    assert_eq!(
        verified.evidence.sentence.template,
        words::CHECK_FIX_ROUTE_TURNED_AWAY.into()
    );

    // F. LooksDone: 0 attempts after, watching still active (within FIX_ROUTE_WATCH_DAYS)
    let zero_after = RouteAttackCounts::default();
    let watch_reading = make_reading(
        &scope,
        opened,
        now,
        shipped_at,
        before_through.clone(),
        zero_after.clone(),
    );
    let watching = decide_fix_route(
        &scope,
        now,
        &target,
        &change,
        true, // is_latest -> adds watching fact
        FixRouteCriterion::TurnedAway,
        &watch_reading,
    );
    assert_eq!(watching.state, SecurityCaseStepCheckState::LooksDone);
    assert_eq!(
        watching.evidence.sentence.template,
        words::CHECK_FIX_ROUTE_NO_ATTEMPTS.into()
    );
    assert!(watching
        .evidence
        .facts
        .iter()
        .any(|f| f.template == words::CHECK_FIX_FACT_WATCHING.into()));

    // G. LooksDone: watch ended (> FIX_ROUTE_WATCH_DAYS after shipped_at) with 2 stopped attempts
    //    (reached_app > 0 under KeptOutOfDatabase uses CHECK_FIX_ROUTE_KEPT_OUT!)
    let after_watch = shipped_at + Duration::days(FIX_ROUTE_WATCH_DAYS + 1);
    let before_db = RouteAttackCounts {
        requests: 6,
        reached_database: 6,
        ..RouteAttackCounts::default()
    };
    let partial_after = RouteAttackCounts {
        requests: 2,
        reached_app: 2,
        ..RouteAttackCounts::default()
    };
    let ended_reading = make_reading(
        &scope,
        opened,
        after_watch,
        shipped_at,
        before_db,
        partial_after,
    );
    let ended = decide_fix_route(
        &scope,
        after_watch,
        &target,
        &change,
        true,
        FixRouteCriterion::KeptOutOfDatabase,
        &ended_reading,
    );
    assert_eq!(ended.state, SecurityCaseStepCheckState::LooksDone);
    assert_eq!(
        ended.evidence.sentence.template,
        words::CHECK_FIX_ROUTE_KEPT_OUT.into()
    );
    assert!(ended
        .evidence
        .facts
        .iter()
        .any(|f| f.template == words::CHECK_FIX_FACT_WATCH_ENDED.into()));

    // H. LooksDone: none-before (0 bad requests before) & too-few-before (needed_proof = None)
    let none_before_counts = RouteAttackCounts {
        requests: 5,
        rejected: 5,
        ..RouteAttackCounts::default()
    };
    let none_before_reading = make_reading(
        &scope,
        opened,
        now,
        shipped_at,
        none_before_counts,
        zero_after.clone(),
    );
    let none_before = decide_fix_route(
        &scope,
        now,
        &target,
        &change,
        true,
        FixRouteCriterion::TurnedAway,
        &none_before_reading,
    );
    assert!(none_before
        .evidence
        .facts
        .iter()
        .any(|f| f.template == words::CHECK_FIX_FACT_NONE_BEFORE.into()));

    let tiny_rate_before = RouteAttackCounts {
        requests: 1000,
        rejected: 999,
        reached_app: 1,
        ..RouteAttackCounts::default()
    };
    let tiny_reading = make_reading(
        &scope,
        opened,
        now,
        shipped_at,
        tiny_rate_before,
        zero_after,
    );
    let too_few = decide_fix_route(
        &scope,
        now,
        &target,
        &change,
        true,
        FixRouteCriterion::TurnedAway,
        &tiny_reading,
    );
    assert!(too_few
        .evidence
        .facts
        .iter()
        .any(|f| f.template == words::CHECK_FIX_FACT_TOO_FEW_BEFORE.into()));
    Ok(())
}

#[tokio::test]
async fn fix_route_step_check_handles_no_route_errors_and_multi_change_fallback(
) -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(90);
    let svc_id = Uuid::new_v4().to_string();
    let check = FixRouteStepCheck;
    assert_eq!(check.kind(), RESPONSE_STEP_KINDS.fix_public_app);
    assert!(check.interval_in_minutes() > 0);

    let step_with_route = |route: &str| {
        let mut target = empty_target(RESPONSE_STEP_KINDS.fix_public_app, "");
        target.step = ResponseStep {
            text: ResponseText::with_values("Fix {{route}}", [("route", route.to_string())]),
            ..target.step
        };
        target
    };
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
            BTreeMap::new(),
        )],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let base_case = StepCheckCase {
        project_id: Uuid::new_v4(),
        security_case_id: Uuid::new_v4(),
        created_at: opened,
        first_detected_at: Some(opened),
        last_detected_at: Some(opened + Duration::minutes(10)),
        entities: Vec::new(),
        matches: Some(matches),
        plan: ResponsePlan {
            steps: Vec::new(),
            done: 0,
            total: 0,
            checked: 0,
            is_ready_to_mark_contained: false,
            is_containment_verified: false,
            regressed_step_keys: Vec::new(),
        },
        has_incident: false,
    };

    // 1. No route -> None
    let no_route_target = empty_target(RESPONSE_STEP_KINDS.fix_public_app, "");
    let mock = MockEvidence::default();
    let res = check
        .check(&StepCheckContext {
            security_case: &base_case,
            target: &no_route_target,
            now,
            evidence: &mock,
        })
        .await;
    assert!(res.is_none());

    // 2. read_fix_changes fails -> CannotTell readFailed
    let target = step_with_route("/api/orders");
    let mock_err = MockEvidence {
        fix_changes: Err(EvidenceReadError::Failed("db down".to_string())),
        ..MockEvidence::default()
    };
    let res_err = check
        .check(&StepCheckContext {
            security_case: &base_case,
            target: &target,
            now,
            evidence: &mock_err,
        })
        .await
        .ok_or("expected read_failed result")?;
    assert_eq!(res_err.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(res_err.evidence.data.get("readFailed"), Some(&json!(true)));

    // 3. Two deploys shipped (sorted oldest-first: v1.1 then v1.2); first reading (v1.1) shows
    //    last_through_at AFTER v1.1 settled -> pick_fixing_change selects v1.2 (idx 1) and
    //    triggers second read_route_attacks call!
    let older_deploy = opened + Duration::minutes(20);
    let newer_deploy = opened + Duration::minutes(50);
    let scope = make_scope(Vec::new());
    let mut r_first = make_reading(
        &scope,
        opened,
        now,
        older_deploy,
        RouteAttackCounts {
            requests: 6,
            reached_app: 6,
            ..RouteAttackCounts::default()
        },
        RouteAttackCounts {
            requests: 2,
            reached_app: 2,
            ..RouteAttackCounts::default()
        },
    );
    r_first.last_through_at = Some(older_deploy + Duration::minutes(15));
    let r_second = make_reading(
        &scope,
        opened,
        now,
        newer_deploy,
        RouteAttackCounts {
            requests: 6,
            reached_app: 6,
            ..RouteAttackCounts::default()
        },
        RouteAttackCounts {
            requests: 6,
            rejected: 6,
            ..RouteAttackCounts::default()
        },
    );
    let mock_two = MockEvidence {
        fix_changes: Ok(FixChangesReading {
            pull_requests: Vec::new(),
            deploys: vec![
                ServiceDeploy {
                    id: "d1".to_string(),
                    time: older_deploy,
                    service_id: svc_id.clone(),
                    label: "v1.1".to_string(),
                },
                ServiceDeploy {
                    id: "d2".to_string(),
                    time: newer_deploy,
                    service_id: svc_id.clone(),
                    label: "v1.2".to_string(),
                },
            ],
            has_deploy_data: true,
            service_names: BTreeMap::from([(svc_id, "Orders API".to_string())]),
        }),
        route_attacks_queue: parking_lot::Mutex::new(vec![Ok(r_first), Ok(r_second)]),
        ..MockEvidence::default()
    };

    let res_newer = check
        .check(&StepCheckContext {
            security_case: &base_case,
            target: &target,
            now,
            evidence: &mock_two,
        })
        .await
        .ok_or("expected newer-deploy result")?;
    assert_eq!(res_newer.state, SecurityCaseStepCheckState::Verified);
    assert_eq!(res_newer.evidence.data.get("change"), Some(&json!("v1.2")));

    // 4. Route attacks read error -> read_failed
    let mock_ra_err = MockEvidence {
        fix_changes: mock_two.fix_changes.clone(),
        route_attacks_queue: parking_lot::Mutex::new(vec![Err(EvidenceReadError::Failed(
            "ch down".to_string(),
        ))]),
        ..MockEvidence::default()
    };
    let res_ra_err = check
        .check(&StepCheckContext {
            security_case: &base_case,
            target: &target,
            now,
            evidence: &mock_ra_err,
        })
        .await
        .ok_or("expected route_attacks read_failed")?;
    assert_eq!(res_ra_err.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        res_ra_err.evidence.data.get("readFailed"),
        Some(&json!(true))
    );
    Ok(())
}
