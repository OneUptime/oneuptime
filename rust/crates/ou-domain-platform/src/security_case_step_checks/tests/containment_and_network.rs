//! Unit tests for `checks/containment_and_incident.rs` and `checks/address_and_network.rs`
//! covering every decision branch and async `StepCheck::check` implementation.

use super::{dt, empty_target, prev_check, sample_detection, MockEvidence};
use crate::security_case_context::matches::{SecurityCaseMatchesJson, SecurityCaseMatchesSource};
use crate::security_case_step_checks::checks::{
    decide_block_address, decide_contain, decide_false_positive, decide_incident,
    decide_indicator_block, decide_requests, get_step_check, get_step_checks, BlockAddressInput,
    BlockAddressStepCheck, ContainTarget, FalsePositiveStepCheck, IncidentStepCheck,
    RequestsStepCheck, BLOCK_APPLYING_RECHECK_MINUTES,
};
use crate::security_case_step_checks::response_plan::{
    ResponsePlan, ResponseTask, RESPONSE_STEP_KINDS,
};
use crate::security_case_step_checks::types::{
    plain_sentence, words, AddressBlockEvidence, AddressCoverage, AddressCoverageReading,
    AddressFactsReading, AddressRequestsReading, ContainmentProductAnswer, ContainmentStateReading,
    EvidenceReadError, IndicatorBlock, IndicatorBlockDestination, IndicatorBlockNotHolding,
    IndicatorBlockReading, MonitorOutage, MonitorSummary, MonitorsDownReading, ProductContainment,
    ProductContainmentHow, ProductContainmentReading, ResponseLink, SecurityCaseStepCheckState,
    StepCheck, StepCheckCase, StepCheckContext,
};
use crate::security_signals::entities::{SecurityEntity, ENTITY_IP_ADDRESS};
use chrono::{DateTime, Duration, Utc};
use ou_security::log_parsers::request_outcome::SecurityEventRequestOutcome;
use serde_json::json;
use std::collections::BTreeMap;
use uuid::Uuid;

fn make_case(
    opened: DateTime<Utc>,
    entities: Vec<SecurityEntity>,
    matches: Option<SecurityCaseMatchesJson>,
    has_incident: bool,
) -> StepCheckCase {
    StepCheckCase {
        project_id: Uuid::new_v4(),
        security_case_id: Uuid::new_v4(),
        created_at: opened,
        first_detected_at: Some(opened),
        last_detected_at: Some(opened + Duration::minutes(5)),
        entities,
        matches,
        plan: ResponsePlan {
            steps: Vec::new(),
            done: 0,
            total: 0,
            checked: 0,
            is_ready_to_mark_contained: false,
            is_containment_verified: false,
            regressed_step_keys: Vec::new(),
        },
        has_incident,
    }
}

#[test]
fn decide_contain_covers_user_and_host_disabled_pending_regressed_failed_not_found_and_multi_provider(
) -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(40);
    let user_target = empty_target("contain:user:alice@acme.com", "alice@acme.com");
    let host_target = empty_target("contain:host:web-01", "web-01");

    // 1. No connections (User & Host)
    assert_eq!(
        decide_contain(
            ContainTarget::User,
            "alice@acme.com",
            now,
            opened,
            &user_target,
            &ContainmentStateReading::default(),
        )
        .evidence
        .sentence
        .template,
        words::CHECK_USER_NO_CONNECTION.into()
    );
    assert_eq!(
        decide_contain(
            ContainTarget::Host,
            "web-01",
            now,
            opened,
            &host_target,
            &ContainmentStateReading::default(),
        )
        .evidence
        .sentence
        .template,
        words::CHECK_HOST_NO_CONNECTION.into()
    );

    // 2. Disabled user with sessions ended AFTER open -> Verified; BEFORE open -> NotDone
    let disabled_signed_out = ContainmentStateReading {
        answers: vec![ContainmentProductAnswer {
            provider: "Microsoft Entra ID".to_string(),
            reading: Some(ProductContainmentReading {
                provider: "Microsoft Entra ID".to_string(),
                containment: ProductContainment::Contained,
                how: Some(ProductContainmentHow::Disabled),
                since: None,
                sessions_ended_at: Some(opened + Duration::minutes(10)),
                url: Some("https://entra.microsoft.com/u/1".to_string()),
            }),
            error: None,
        }],
    };
    let ver_dis = decide_contain(
        ContainTarget::User,
        "alice@acme.com",
        now,
        opened,
        &user_target,
        &disabled_signed_out,
    );
    assert_eq!(ver_dis.state, SecurityCaseStepCheckState::Verified);
    assert_eq!(
        ver_dis.evidence.sentence.template,
        words::CHECK_USER_DISABLED_SIGNED_OUT.into()
    );

    let disabled_not_signed_out = ContainmentStateReading {
        answers: vec![ContainmentProductAnswer {
            provider: "Microsoft Entra ID".to_string(),
            reading: Some(ProductContainmentReading {
                provider: "Microsoft Entra ID".to_string(),
                containment: ProductContainment::Contained,
                how: Some(ProductContainmentHow::Disabled),
                since: None,
                sessions_ended_at: Some(opened - Duration::minutes(10)),
                url: None,
            }),
            error: None,
        }],
    };
    let not_signed_out = decide_contain(
        ContainTarget::User,
        "alice@acme.com",
        now,
        opened,
        &user_target,
        &disabled_not_signed_out,
    );
    assert_eq!(not_signed_out.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        not_signed_out.evidence.sentence.template,
        words::CHECK_USER_DISABLED_NOT_SIGNED_OUT.into()
    );

    // 3. Host Pending, Isolated, NotContained, Regressed (new & still), Failed, NotFound
    let host_pending = ContainmentStateReading {
        answers: vec![ContainmentProductAnswer {
            provider: "CrowdStrike Falcon".to_string(),
            reading: Some(ProductContainmentReading {
                provider: "CrowdStrike Falcon".to_string(),
                containment: ProductContainment::Pending,
                how: None,
                since: None,
                sessions_ended_at: None,
                url: None,
            }),
            error: None,
        }],
    };
    let pend_res = decide_contain(
        ContainTarget::Host,
        "web-01",
        now,
        opened,
        &host_target,
        &host_pending,
    );
    assert_eq!(pend_res.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        pend_res.evidence.sentence.template,
        words::CHECK_HOST_PENDING.into()
    );

    let host_isolated = ContainmentStateReading {
        answers: vec![
            ContainmentProductAnswer {
                provider: "Microsoft Defender".to_string(),
                reading: Some(ProductContainmentReading {
                    provider: "Microsoft Defender".to_string(),
                    containment: ProductContainment::Contained,
                    how: Some(ProductContainmentHow::Isolated),
                    since: None,
                    sessions_ended_at: None,
                    url: Some("https://security.microsoft.com/machines/1".to_string()),
                }),
                error: None,
            },
            ContainmentProductAnswer {
                provider: "CrowdStrike Falcon".to_string(),
                reading: Some(ProductContainmentReading {
                    provider: "CrowdStrike Falcon".to_string(),
                    containment: ProductContainment::Contained,
                    how: Some(ProductContainmentHow::NetworkContained),
                    since: None,
                    sessions_ended_at: None,
                    url: None,
                }),
                error: None,
            },
        ],
    };
    let iso_res = decide_contain(
        ContainTarget::Host,
        "web-01",
        now,
        opened,
        &host_target,
        &host_isolated,
    );
    assert_eq!(iso_res.state, SecurityCaseStepCheckState::Verified);
    assert_eq!(
        iso_res.evidence.sentence.template,
        words::CHECK_HOST_ISOLATED.into()
    );
    assert_eq!(iso_res.evidence.facts.len(), 1);

    // Host NotContained -> NotDone, then Regressed when previously Verified
    let host_active = ContainmentStateReading {
        answers: vec![ContainmentProductAnswer {
            provider: "CrowdStrike Falcon".to_string(),
            reading: Some(ProductContainmentReading {
                provider: "CrowdStrike Falcon".to_string(),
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
            ContainTarget::Host,
            "web-01",
            now,
            opened,
            &host_target,
            &host_active
        )
        .state,
        SecurityCaseStepCheckState::NotDone
    );
    let mut host_reg_target = host_target.clone();
    host_reg_target.previous = Some(prev_check(
        &host_target.step.key,
        SecurityCaseStepCheckState::Regressed,
        opened + Duration::minutes(20),
        BTreeMap::from([(
            "regressedAt".to_string(),
            json!((opened + Duration::minutes(20)).to_rfc3339()),
        )]),
    ));
    let host_reg = decide_contain(
        ContainTarget::Host,
        "web-01",
        now,
        opened,
        &host_reg_target,
        &host_active,
    );
    assert_eq!(host_reg.state, SecurityCaseStepCheckState::Regressed);
    assert_eq!(
        host_reg.evidence.sentence.template,
        words::CHECK_HOST_RELEASED_AGAIN.into()
    );

    // Failed read & NotFound
    let failed = decide_contain(
        ContainTarget::Host,
        "web-01",
        now,
        opened,
        &host_target,
        &ContainmentStateReading {
            answers: vec![ContainmentProductAnswer {
                provider: "CrowdStrike Falcon".to_string(),
                reading: None,
                error: Some("401 invalid token".to_string()),
            }],
        },
    );
    assert_eq!(failed.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(failed.evidence.data.get("readFailed"), Some(&json!(true)));

    let not_found = decide_contain(
        ContainTarget::User,
        "alice@acme.com",
        now,
        opened,
        &user_target,
        &ContainmentStateReading {
            answers: vec![ContainmentProductAnswer {
                provider: "Okta".to_string(),
                reading: Some(ProductContainmentReading {
                    provider: "Okta".to_string(),
                    containment: ProductContainment::NotFound,
                    how: None,
                    since: None,
                    sessions_ended_at: None,
                    url: None,
                }),
                error: None,
            }],
        },
    );
    assert_eq!(not_found.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        not_found.evidence.sentence.template,
        words::CHECK_USER_NOT_FOUND.into()
    );
    Ok(())
}

#[test]
fn decide_indicator_block_and_incident_cover_every_branch() -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(40);
    let target = empty_target("contain:block-domain:evil.example", "evil.example");

    // 1. Expiring indicator block across 2 destinations -> Verified with facts
    let exp_reading = IndicatorBlockReading {
        blocks: vec![IndicatorBlock {
            id: "b1".to_string(),
            reach: "Everywhere".to_string(),
            action: "Block".to_string(),
            created_at: opened + Duration::minutes(5),
            expires_at: Some(now + Duration::hours(24)),
            holding: vec![
                IndicatorBlockDestination {
                    destination: "Defender".to_string(),
                    provider: "MicrosoftDefender".to_string(),
                    applied_at: Some(opened + Duration::minutes(6)),
                },
                IndicatorBlockDestination {
                    destination: "CrowdStrike".to_string(),
                    provider: "CrowdStrike".to_string(),
                    applied_at: Some(opened + Duration::minutes(7)),
                },
            ],
            not_holding: Vec::new(),
        }],
        last_ended_at: None,
    };
    let ver = decide_indicator_block("evil.example", now, &target, &exp_reading)
        .ok_or("expected verified")?;
    assert_eq!(ver.state, SecurityCaseStepCheckState::Verified);
    assert_eq!(
        ver.evidence.sentence.template,
        words::CHECK_BLOCKED_EVERYWHERE.into()
    );
    assert_eq!(ver.evidence.facts.len(), 1);

    // 2. Active block not held anywhere yet -> NotDone (or Regressed if previously holding)
    let not_held_reading = IndicatorBlockReading {
        blocks: vec![IndicatorBlock {
            id: "b2".to_string(),
            reach: "Everywhere".to_string(),
            action: "Block".to_string(),
            created_at: opened + Duration::minutes(5),
            expires_at: None,
            holding: Vec::new(),
            not_holding: vec![IndicatorBlockNotHolding {
                destination: "Defender".to_string(),
                provider: "MicrosoftDefender".to_string(),
                reason: Some("API quota exceeded".to_string()),
            }],
        }],
        last_ended_at: None,
    };
    let nh = decide_indicator_block("evil.example", now, &target, &not_held_reading)
        .ok_or("expected not_held")?;
    assert_eq!(nh.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(nh.evidence.facts.len(), 1);

    let mut reg_target = target.clone();
    reg_target.previous = Some(prev_check(
        &target.step.key,
        SecurityCaseStepCheckState::Verified,
        opened + Duration::minutes(10),
        BTreeMap::new(),
    ));
    let reg_nh = decide_indicator_block("evil.example", now, &reg_target, &not_held_reading)
        .ok_or("expected regressed not_held")?;
    assert_eq!(reg_nh.state, SecurityCaseStepCheckState::Regressed);

    // 3. Previously holding, block lifted/expired -> Regressed with CHECK_BLOCK_ENDED
    let ended_reading = IndicatorBlockReading {
        blocks: Vec::new(),
        last_ended_at: Some(now - Duration::minutes(5)),
    };
    let reg_end = decide_indicator_block("evil.example", now, &reg_target, &ended_reading)
        .ok_or("expected regressed ended")?;
    assert_eq!(reg_end.state, SecurityCaseStepCheckState::Regressed);
    assert_eq!(
        reg_end.evidence.sentence.template,
        words::CHECK_BLOCK_ENDED.into()
    );

    // 4. Done manually by human task with no block -> returns None!
    let mut done_task_target = target.clone();
    done_task_target.task = Some(ResponseTask {
        id: "t1".to_string(),
        response_step_key: target.step.key.clone(),
        is_done: true,
        done_at: Some(opened + Duration::minutes(20)),
        done_by_name: None,
    });
    assert!(decide_indicator_block(
        "evil.example",
        now,
        &done_task_target,
        &IndicatorBlockReading::default()
    )
    .is_none());

    // 5. Never blocked, not ticked -> NotDone CHECK_BLOCK_NONE
    let none_res = decide_indicator_block(
        "evil.example",
        now,
        &target,
        &IndicatorBlockReading::default(),
    )
    .ok_or("expected CHECK_BLOCK_NONE")?;
    assert_eq!(none_res.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        none_res.evidence.sentence.template,
        words::CHECK_BLOCK_NONE.into()
    );

    // 6. Incident: None matches, failed_sources, NotFollowed, RequestsThrough, multi monitors down, NotNeeded no monitors
    assert_eq!(
        decide_incident(None, None).evidence.data.get("readFailed"),
        Some(&json!(true))
    );
    let failed_matches = SecurityCaseMatchesJson {
        detections: Vec::new(),
        detection_count: 0,
        unreadable_sources: Vec::new(),
        failed_sources: vec![SecurityCaseMatchesSource::Events],
        unvouched_addresses: None,
    };
    assert_eq!(
        decide_incident(Some(&failed_matches), None)
            .evidence
            .data
            .get("readFailed"),
        Some(&json!(true))
    );

    let not_followed = SecurityCaseMatchesJson {
        detections: vec![sample_detection(Vec::new(), BTreeMap::new())],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let nf = decide_incident(Some(&not_followed), None);
    assert_eq!(nf.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(
        nf.evidence.sentence.template,
        words::CHECK_INCIDENT_NOT_FOLLOWED.into()
    );

    let got_through = SecurityCaseMatchesJson {
        detections: vec![sample_detection(
            Vec::new(),
            BTreeMap::from([(
                SecurityEventRequestOutcome::ReachedApp.as_str().to_string(),
                2,
            )]),
        )],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let gt = decide_incident(Some(&got_through), Some(&MonitorsDownReading::default()));
    assert_eq!(gt.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        gt.evidence.sentence.template,
        words::CHECK_INCIDENT_REQUESTS_THROUGH.into()
    );

    let all_rejected = SecurityCaseMatchesJson {
        detections: vec![sample_detection(
            Vec::new(),
            BTreeMap::from([(
                SecurityEventRequestOutcome::Rejected.as_str().to_string(),
                4,
            )]),
        )],
        detection_count: 1,
        unreadable_sources: Vec::new(),
        failed_sources: Vec::new(),
        unvouched_addresses: None,
    };
    let nn_no_mon = decide_incident(Some(&all_rejected), Some(&MonitorsDownReading::default()));
    assert_eq!(nn_no_mon.state, SecurityCaseStepCheckState::NotNeeded);
    assert_eq!(
        nn_no_mon.evidence.sentence.template,
        words::CHECK_INCIDENT_NOT_NEEDED_NO_MONITORS.into()
    );

    let two_down = MonitorsDownReading {
        monitors: vec![
            MonitorSummary {
                id: "m1".to_string(),
                name: "API".to_string(),
            },
            MonitorSummary {
                id: "m2".to_string(),
                name: "Auth".to_string(),
            },
        ],
        down: vec![
            MonitorOutage {
                id: "m1".to_string(),
                name: "API".to_string(),
                since: Some(opened + Duration::minutes(1)),
            },
            MonitorOutage {
                id: "m2".to_string(),
                name: "Auth".to_string(),
                since: Some(opened + Duration::minutes(2)),
            },
        ],
    };
    let td = decide_incident(Some(&all_rejected), Some(&two_down));
    assert_eq!(td.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(td.evidence.facts.len(), 1);
    Ok(())
}

#[test]
fn decide_block_address_requests_and_false_positive_cover_edge_branches() -> Result<(), &'static str>
{
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(90);
    let target = empty_target("contain:block-ip:198.51.100.7", "198.51.100.7");

    // 1. Block on blocklist but still applying (is_not_enforced = true, is_applying = true)
    let applying_block = vec![AddressBlockEvidence {
        destination: String::new(),
        applied_at: now - Duration::minutes(2),
        sentence: plain_sentence(words::CHECK_BLOCK_NOT_ENFORCED, [("value", "198.51.100.7")]),
        link: Some(ResponseLink::OpenBlocklist {
            value: "198.51.100.7".to_string(),
        }),
        facts: Vec::new(),
        is_not_enforced: true,
        is_applying: true,
    }];
    let active_reading = AddressRequestsReading {
        address: "198.51.100.7".to_string(),
        window_start: opened,
        window_end: now,
        since: None,
        total: 10,
        first_seen_at: Some(opened),
        last_seen_at: Some(now - Duration::minutes(1)),
        after_since: 0,
        first_after_since: None,
        rejected: 8,
        through: 2,
        unknown: 0,
        through_after_since: 0,
        first_through_after_since: None,
        recent: 5,
        through_trace_ids: vec!["tr-1".to_string()],
    };
    let still_reach = decide_block_address(&BlockAddressInput {
        address: "198.51.100.7",
        now,
        target: &target,
        blocks: &applying_block,
        reading: Some(&active_reading),
        coverage: None,
        hour_before: None,
    });
    assert_eq!(still_reach.state, SecurityCaseStepCheckState::NotDone);
    assert_eq!(
        still_reach.recheck_in_minutes,
        Some(BLOCK_APPLYING_RECHECK_MINUTES)
    );
    assert!(still_reach
        .evidence
        .facts
        .iter()
        .any(|f| f.template == words::CHECK_BLOCK_NOT_ENFORCED.into()));

    // 2. Quiet without hour_before -> CHECK_BLOCK_QUIET_SINCE
    let quiet_no_hb = AddressRequestsReading {
        last_seen_at: Some(now - Duration::minutes(45)),
        recent: 0,
        ..active_reading.clone()
    };
    let q_res = decide_block_address(&BlockAddressInput {
        address: "198.51.100.7",
        now,
        target: &target,
        blocks: &[],
        reading: Some(&quiet_no_hb),
        coverage: None,
        hour_before: Some(0),
    });
    assert_eq!(q_res.state, SecurityCaseStepCheckState::LooksDone);
    assert_eq!(
        q_res.evidence.sentence.template,
        words::CHECK_BLOCK_QUIET_SINCE.into()
    );

    // 3. No traffic -> CannotTell with coverage
    let empty_reading = AddressRequestsReading {
        total: 0,
        first_seen_at: None,
        last_seen_at: None,
        rejected: 0,
        through: 0,
        recent: 0,
        through_trace_ids: Vec::new(),
        ..active_reading.clone()
    };
    let no_traffic = decide_block_address(&BlockAddressInput {
        address: "198.51.100.7",
        now,
        target: &target,
        blocks: &[],
        reading: Some(&empty_reading),
        coverage: Some(&AddressCoverageReading {
            coverage: Some(AddressCoverage::NoTelemetry),
            top_addresses: Vec::new(),
            address_count: 0,
        }),
        hour_before: None,
    });
    assert_eq!(no_traffic.state, SecurityCaseStepCheckState::CannotTell);

    // 4. Requests: proxy, no traffic, some unread (LooksDone), regressed
    let req_target = empty_target("confirm:requests:198.51.100.7", "198.51.100.7");
    assert_eq!(
        decide_requests("104.16.1.1", now, &req_target, None, None).state,
        SecurityCaseStepCheckState::CannotTell
    );
    assert_eq!(
        decide_requests("198.51.100.7", now, &req_target, Some(&empty_reading), None).state,
        SecurityCaseStepCheckState::CannotTell
    );
    let unread_reading = AddressRequestsReading {
        total: 5,
        rejected: 3,
        through: 0,
        unknown: 2,
        ..active_reading.clone()
    };
    let unread = decide_requests(
        "198.51.100.7",
        now,
        &req_target,
        Some(&unread_reading),
        None,
    );
    assert_eq!(unread.state, SecurityCaseStepCheckState::LooksDone);
    assert_eq!(
        unread.evidence.sentence.template,
        words::CHECK_REQUESTS_SOME_UNREAD.into()
    );

    let mut req_reg_target = req_target;
    req_reg_target.previous = Some(prev_check(
        "confirm:requests:198.51.100.7",
        SecurityCaseStepCheckState::Verified,
        opened + Duration::minutes(10),
        BTreeMap::new(),
    ));
    let reg_req = decide_requests(
        "198.51.100.7",
        now,
        &req_reg_target,
        Some(&AddressRequestsReading {
            address: "198.51.100.7".to_string(),
            window_start: opened,
            window_end: now,
            since: Some(opened + Duration::minutes(10)),
            total: 10,
            first_seen_at: Some(opened),
            last_seen_at: Some(now - Duration::minutes(1)),
            after_since: 2,
            first_after_since: Some(now - Duration::minutes(2)),
            rejected: 8,
            through: 2,
            unknown: 0,
            through_after_since: 1,
            first_through_after_since: Some(now - Duration::minutes(2)),
            recent: 2,
            through_trace_ids: vec!["tr-reg".to_string()],
        }),
        None,
    );
    assert_eq!(reg_req.state, SecurityCaseStepCheckState::Regressed);

    // 5. FalsePositive: None facts + signed-in users present
    let fp_none = decide_false_positive(None);
    assert_eq!(fp_none.state, SecurityCaseStepCheckState::CannotTell);
    assert!(fp_none.evidence.facts.is_empty());

    let fp_users = decide_false_positive(Some(&AddressFactsReading {
        record_name: String::new(),
        threat_intel_feeds: 0,
        signed_in_users: 3,
        signed_in_user: "alice@acme.com".to_string(),
    }));
    assert!(fp_users
        .evidence
        .facts
        .iter()
        .any(|f| f.template == words::CHECK_FACT_SIGNED_IN_USERS.into()));
    Ok(())
}

#[tokio::test]
async fn containment_incident_and_network_step_checks_execute_via_mock_evidence(
) -> Result<(), &'static str> {
    let opened = dt(2026, 4, 10, 10, 0, 0)?;
    let now = opened + Duration::minutes(60);
    let case_ip = make_case(
        opened,
        vec![SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.7")],
        None,
        false,
    );
    let mut mock = MockEvidence::default();

    let all_checks = get_step_checks();
    // ContainStepCheck (User & Host) empty -> None, read error -> read_failed
    let cu = get_step_check(RESPONSE_STEP_KINDS.user, &all_checks).ok_or("missing user check")?;
    assert_eq!(cu.kind(), RESPONSE_STEP_KINDS.user);
    assert!(cu.interval_in_minutes() > 0);
    assert!(cu
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:user", ""),
            now,
            evidence: &mock,
        })
        .await
        .is_none());
    mock.user_state = Err(EvidenceReadError::Failed("okta err".to_string()));
    let cu_err = cu
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:user:a", "a"),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected cu err")?;
    assert_eq!(cu_err.evidence.data.get("readFailed"), Some(&json!(true)));

    let ch = get_step_check(RESPONSE_STEP_KINDS.host, &all_checks).ok_or("missing host check")?;
    assert_eq!(ch.kind(), RESPONSE_STEP_KINDS.host);
    mock.host_state = Err(EvidenceReadError::Failed("cs err".to_string()));
    let ch_err = ch
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:host:h1", "h1"),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected ch err")?;
    assert_eq!(ch_err.evidence.data.get("readFailed"), Some(&json!(true)));

    // IndicatorBlockStepCheck
    let ind = get_step_check(RESPONSE_STEP_KINDS.block_domain, &all_checks)
        .ok_or("missing block_domain check")?;
    assert_eq!(ind.kind(), RESPONSE_STEP_KINDS.block_domain);
    assert!(ind.interval_in_minutes() > 0);
    assert!(ind
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:block-domain", ""),
            now,
            evidence: &mock,
        })
        .await
        .is_none());
    mock.indicator_blocks = Err(EvidenceReadError::Failed("pg err".to_string()));
    let ind_err = ind
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:block-domain:evil.example", "evil.example"),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected ind err")?;
    assert_eq!(ind_err.evidence.data.get("readFailed"), Some(&json!(true)));

    // IncidentStepCheck: has_incident == true -> None; monitors error -> still runs with None monitors
    let inc = IncidentStepCheck;
    assert_eq!(inc.kind(), RESPONSE_STEP_KINDS.incident);
    assert!(inc.interval_in_minutes() > 0);
    let case_has_inc = make_case(opened, Vec::new(), None, true);
    assert!(inc
        .check(&StepCheckContext {
            security_case: &case_has_inc,
            target: &empty_target(RESPONSE_STEP_KINDS.incident, ""),
            now,
            evidence: &mock,
        })
        .await
        .is_none());
    let inc_res = inc
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target(RESPONSE_STEP_KINDS.incident, ""),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected incident result")?;
    assert_eq!(inc_res.state, SecurityCaseStepCheckState::CannotTell);

    // BlockAddressStepCheck, RequestsStepCheck, FalsePositiveStepCheck
    let ba = BlockAddressStepCheck;
    assert_eq!(ba.kind(), RESPONSE_STEP_KINDS.block_ip);
    assert!(ba.interval_in_minutes() > 0);
    assert!(ba
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:block-ip", ""),
            now,
            evidence: &mock,
        })
        .await
        .is_none());
    let ba_proxy = ba
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:block-ip:104.16.1.1", "104.16.1.1"),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected proxy")?;
    assert_eq!(ba_proxy.state, SecurityCaseStepCheckState::CannotTell);

    mock.address_blocks = Err(EvidenceReadError::Failed("pg err".to_string()));
    mock.address_requests = Err(EvidenceReadError::Failed("ch err".to_string()));
    let ba_err = ba
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("contain:block-ip:198.51.100.7", "198.51.100.7"),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected ba err")?;
    assert_eq!(ba_err.evidence.data.get("readFailed"), Some(&json!(true)));

    let rq = RequestsStepCheck;
    assert_eq!(rq.kind(), RESPONSE_STEP_KINDS.requests);
    assert!(rq.interval_in_minutes() > 0);
    let rq_err = rq
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("confirm:requests:198.51.100.7", "198.51.100.7"),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected rq err")?;
    assert_eq!(rq_err.evidence.data.get("readFailed"), Some(&json!(true)));

    let fp = FalsePositiveStepCheck;
    assert_eq!(fp.kind(), RESPONSE_STEP_KINDS.false_positive);
    assert!(fp.interval_in_minutes() > 0);
    assert!(fp
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("confirm:false-positive", ""),
            now,
            evidence: &mock,
        })
        .await
        .is_none());
    mock.address_facts = Err(EvidenceReadError::Failed("ti err".to_string()));
    let fp_err = fp
        .check(&StepCheckContext {
            security_case: &case_ip,
            target: &empty_target("confirm:false-positive:198.51.100.7", "198.51.100.7"),
            now,
            evidence: &mock,
        })
        .await
        .ok_or("expected fp err")?;
    assert_eq!(fp_err.state, SecurityCaseStepCheckState::CannotTell);
    assert_eq!(fp_err.evidence.data.get("readFailed"), Some(&json!(true)));
    Ok(())
}
