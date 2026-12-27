use super::direct_page::{
    direct_page_paging_message, has_direct_page_waited_for_acknowledgement, DirectPageAbout,
    DirectPageAsk, DirectPageNotPagedReason, DirectPageRequest, DirectPageTargets,
    DirectPageWorkflow, DIRECT_PAGE_ACKNOWLEDGE_WAIT_MINUTES, MAX_DIRECT_PAGE_TARGETS,
};
use super::*;
use crate::policy_runs::in_flight::{LevelInFlight, PageAgainInFlight};
use crate::schedule_math::{
    DayOfWeek, HolidayDates, LayerConfig, RestrictionTimes, RestrictionType, RotationInterval,
    RotationUnit, WallClockTime, WeeklyRestriction,
};
use crate::state::{
    HolidayCalendarRecord, InMemoryOnCallStore, ManualClock, RecordingNotificationDispatcher,
    StoredScheduleLayer, StoredScheduleLayerUser, StoredUserOverride, TeamRecord,
    UndeliveredNotificationDispatcher,
};
use chrono::{Duration, TimeZone, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

fn make_layer(user_ids: Vec<String>, starts_at: DateTime<Utc>) -> StoredScheduleLayer {
    StoredScheduleLayer {
        id: Uuid::new_v4().to_string(),
        name: "L1".to_string(),
        order: 1,
        config: LayerConfig {
            start_date_time_of_layer: starts_at,
            hand_off_time: starts_at,
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        layer_users: user_ids
            .into_iter()
            .enumerate()
            .map(|(i, user_id)| StoredScheduleLayerUser {
                id: Uuid::new_v4().to_string(),
                user_id,
                order: (i + 1) as i32,
            })
            .collect(),
        holiday_calendar_id: None,
    }
}

#[tokio::test]
async fn direct_page_covers_validation_teams_schedules_overrides_merges_and_undelivered() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
        return;
    };
    assert_eq!(direct_page_paging_message(1), "1 person was paged.");
    assert_eq!(direct_page_paging_message(3), "3 people were paged.");
    assert!(!has_direct_page_waited_for_acknowledgement(
        now,
        now + Duration::minutes(DIRECT_PAGE_ACKNOWLEDGE_WAIT_MINUTES - 1)
    ));
    assert!(has_direct_page_waited_for_acknowledgement(
        now,
        now + Duration::minutes(DIRECT_PAGE_ACKNOWLEDGE_WAIT_MINUTES)
    ));

    let project_id = Uuid::new_v4().to_string();
    let u_member = Uuid::new_v4().to_string();
    let u_away_skip = Uuid::new_v4().to_string();
    let u_covered = Uuid::new_v4().to_string();
    let u_cover_left = Uuid::new_v4().to_string();
    let u_non_member = Uuid::new_v4().to_string();
    let u_sched = Uuid::new_v4().to_string();
    let team_ok = Uuid::new_v4().to_string();
    let team_empty = Uuid::new_v4().to_string();
    let sched_active = Uuid::new_v4().to_string();
    let sched_gap = Uuid::new_v4().to_string();

    let store = Arc::new(InMemoryOnCallStore::default());
    store.set_accepted_project_members(
        &project_id,
        &[&u_member, &u_away_skip, &u_covered, &u_sched],
    );
    let _ = store
        .upsert_team(TeamRecord {
            id: team_ok.clone(),
            project_id: project_id.clone(),
            name: "Core".to_string(),
            member_user_ids: vec![u_member.clone()],
            created_at: now,
        })
        .await;
    let _ = store
        .upsert_team(TeamRecord {
            id: team_empty.clone(),
            project_id: project_id.clone(),
            name: "Empty".to_string(),
            member_user_ids: Vec::new(),
            created_at: now,
        })
        .await;
    let _ = store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_active.clone(),
            project_id: project_id.clone(),
            name: "Active".to_string(),
            timezone: Some("UTC".to_string()),
            layers: vec![make_layer(vec![u_sched.clone()], now - Duration::days(1))],
            ..OnCallScheduleRecord::default()
        })
        .await;
    let _ = store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_gap.clone(),
            project_id: project_id.clone(),
            name: "Gap".to_string(),
            timezone: Some("UTC".to_string()),
            ..OnCallScheduleRecord::default()
        })
        .await;
    // Skip override for u_away_skip, and cover override u_covered -> u_cover_left (who left project, falling back to u_covered!)
    let _ = store
        .upsert_override(StoredUserOverride {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            record: UserOverrideRecord {
                on_call_duty_policy_id: None,
                override_user_id: u_away_skip.clone(),
                route_alerts_to_user_id: None,
                starts_at: now - Duration::hours(1),
                ends_at: now + Duration::hours(2),
            },
        })
        .await;
    let _ = store
        .upsert_override(StoredUserOverride {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            record: UserOverrideRecord {
                on_call_duty_policy_id: None,
                override_user_id: u_covered.clone(),
                route_alerts_to_user_id: Some(u_cover_left.clone()),
                starts_at: now - Duration::hours(1),
                ends_at: now + Duration::hours(2),
            },
        })
        .await;

    let clock = Arc::new(ManualClock::new(now));
    let engine = EscalationEngine::new(
        Arc::clone(&store) as Arc<dyn OnCallStore>,
        Arc::new(RecordingNotificationDispatcher::default()),
        clock.clone(),
    );

    // 0 targets & >100 targets -> BadData
    let zero_res = engine
        .start_direct_page(DirectPageRequest {
            project_id: project_id.clone(),
            about: DirectPageAbout::Incident {
                id: Uuid::new_v4().to_string(),
            },
            title: "Empty".to_string(),
            targets: DirectPageTargets::default(),
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await;
    assert!(matches!(zero_res, Err(DomainError::BadData(_))));
    let too_many_res = engine
        .start_direct_page(DirectPageRequest {
            project_id: project_id.clone(),
            about: DirectPageAbout::Alert {
                id: Uuid::new_v4().to_string(),
            },
            title: "Too many".to_string(),
            targets: DirectPageTargets {
                user_ids: (0..=MAX_DIRECT_PAGE_TARGETS)
                    .map(|_| Uuid::new_v4().to_string())
                    .collect(),
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await;
    assert!(matches!(too_many_res, Err(DomainError::BadData(_))));

    // Full rich direct page exercising every Target arm, fallback from non-member cover, duplicate skip, and workflow metadata
    let inc_id = Uuid::new_v4().to_string();
    let run = engine
        .start_direct_page(DirectPageRequest {
            project_id: project_id.clone(),
            about: DirectPageAbout::Incident { id: inc_id.clone() },
            title: "Direct incident page".to_string(),
            targets: DirectPageTargets {
                team_ids: vec![team_ok.clone(), team_empty.clone()],
                user_ids: vec![
                    u_member.clone(), // duplicate of team_ok -> ALREADY_PAGED_TIMELINE_MESSAGE
                    u_away_skip.clone(),
                    u_covered.clone(),
                    u_non_member.clone(),
                ],
                schedule_ids: vec![sched_active.clone(), sched_gap.clone()],
            },
            asked: DirectPageAsk::default(),
            workflow: Some(DirectPageWorkflow {
                id: Uuid::new_v4().to_string(),
                name: "Auto Triage".to_string(),
            }),
            is_observer_page: false,
        })
        .await;
    assert!(run.is_ok());
    if let Ok(r) = run {
        assert!(r.outcome.had_schedule_gap);
        assert_eq!(r.outcome.paged.len(), 3); // u_member, u_covered (fallback), u_sched
        let reasons: Vec<DirectPageNotPagedReason> =
            r.outcome.not_paged.iter().map(|n| n.reason).collect();
        assert!(reasons.contains(&DirectPageNotPagedReason::EmptyTeam));
        assert!(reasons.contains(&DirectPageNotPagedReason::Away));
        assert!(reasons.contains(&DirectPageNotPagedReason::NotAProjectMember));
        assert!(reasons.contains(&DirectPageNotPagedReason::NobodyOnCall));
    }

    // Second direct page on same incident merges u_member into open page!
    let merged = engine
        .start_direct_page(DirectPageRequest {
            project_id: project_id.clone(),
            about: DirectPageAbout::Incident { id: inc_id },
            title: "Second page".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![u_member.clone()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await;
    assert!(merged.is_ok_and(|r| r.outcome.paged.len() == 1
        && r.outcome.paged[0]
            .already_paged_by_execution_log_id
            .is_some()));

    // Undelivered dispatcher -> PageNotSent -> ExecutionCompletedNoOneNotified
    let undelivered_engine = EscalationEngine::new(
        Arc::clone(&store) as Arc<dyn OnCallStore>,
        Arc::new(UndeliveredNotificationDispatcher),
        clock,
    );
    let undel = undelivered_engine
        .start_direct_page(DirectPageRequest {
            project_id: project_id.clone(),
            about: DirectPageAbout::Alert {
                id: Uuid::new_v4().to_string(),
            },
            title: "Observer alert".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![u_member],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: true,
        })
        .await;
    assert!(undel.is_ok_and(|r| r.outcome.paged.is_empty()
        && r.outcome
            .not_paged
            .iter()
            .any(|n| n.reason == DirectPageNotPagedReason::PageNotSent)));
}

#[tokio::test]
async fn can_page_again_checks_record_state_overrides_and_recent_errors() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).single() else {
        return;
    };
    let project_id = Uuid::new_v4().to_string();
    let alert_id = Uuid::new_v4().to_string();
    let owner = Uuid::new_v4().to_string();
    let store = Arc::new(InMemoryOnCallStore::default());
    store.set_accepted_project_members(&project_id, &[&owner]);
    let clock = Arc::new(ManualClock::new(now));
    let request = DirectPageRequest {
        project_id: project_id.clone(),
        about: DirectPageAbout::Alert {
            id: alert_id.clone(),
        },
        title: "Limit alert".to_string(),
        targets: DirectPageTargets {
            user_ids: vec![owner.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
        },
        asked: DirectPageAsk::default(),
        workflow: None,
        is_observer_page: false,
    };

    // While the only target is away with nobody covering, paging again would reach nobody.
    let away = StoredUserOverride {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        record: UserOverrideRecord {
            on_call_duty_policy_id: None,
            override_user_id: owner.clone(),
            route_alerts_to_user_id: None,
            starts_at: now - Duration::minutes(10),
            ends_at: now + Duration::minutes(10),
        },
    };
    let _ = store.upsert_override(away).await;
    let engine = EscalationEngine::new(
        Arc::clone(&store) as Arc<dyn OnCallStore>,
        Arc::new(UndeliveredNotificationDispatcher),
        clock.clone(),
    );
    assert_eq!(engine.can_page_again(&request).await.ok(), Some(false));

    // Once the override ends, paging again could reach them.
    clock.advance(Duration::minutes(11));
    assert_eq!(engine.can_page_again(&request).await.ok(), Some(true));

    // After a page could not go out, another one is held off for five minutes, then allowed again.
    let failed = engine.start_direct_page(request.clone()).await;
    assert!(failed.is_ok_and(|run| run.outcome.paged.is_empty()));
    assert_eq!(engine.can_page_again(&request).await.ok(), Some(false));
    clock.advance(Duration::minutes(6));
    assert_eq!(engine.can_page_again(&request).await.ok(), Some(true));

    // Once somebody acknowledged the alert, nobody is paged about it again.
    let _ = store
        .acknowledge_triggered_record(&project_id, TriggeredRecordKind::Alert, &alert_id, &owner)
        .await;
    assert_eq!(engine.can_page_again(&request).await.ok(), Some(false));
}

#[tokio::test]
async fn execution_engine_covers_working_hours_holds_schedule_wake_resume_and_page_again() {
    ou_testkit::trace_everything();
    // 2026-06-15 is Monday 03:00 UTC (outside Tuesday 09:00..17:00 working hours)
    let Some(now) = Utc.with_ymd_and_hms(2026, 6, 15, 3, 0, 0).single() else {
        return;
    };
    let project_id = Uuid::new_v4().to_string();
    let policy_id = Uuid::new_v4().to_string();
    let rule1_id = Uuid::new_v4().to_string();
    let rule2_id = Uuid::new_v4().to_string();
    let user1 = Uuid::new_v4().to_string();
    let user2 = Uuid::new_v4().to_string();
    let ack_user = Uuid::new_v4().to_string();
    let cal_id = Uuid::new_v4().to_string();
    let sched_off = Uuid::new_v4().to_string();
    let sched_next = Uuid::new_v4().to_string();

    let store = Arc::new(InMemoryOnCallStore::default());
    store.set_accepted_project_members(&project_id, &[&user1, &user2, &ack_user]);
    let _ = store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.clone(),
            project_id: project_id.clone(),
            name: "Main Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: true,
            repeat_policy_if_no_one_acknowledges_no_of_times: 1,
            owner_team_ids: Vec::new(),
        })
        .await;
    let tuesday_wh = RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: vec![WeeklyRestriction {
            start_day: DayOfWeek::Tuesday,
            start_time: WallClockTime::new(9, 0, 0),
            end_day: DayOfWeek::Tuesday,
            end_time: WallClockTime::new(17, 0, 0),
        }],
    };
    let mut off_layer = make_layer(vec![user1.clone()], now - Duration::days(3));
    off_layer.config.restriction_times = tuesday_wh.clone();
    let _ = store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_off.clone(),
            project_id: project_id.clone(),
            name: "OffHours".to_string(),
            timezone: Some("UTC".to_string()),
            covers_only_active_hours: true,
            layers: vec![off_layer],
            ..OnCallScheduleRecord::default()
        })
        .await;
    let _ = store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_next.clone(),
            project_id: project_id.clone(),
            name: "NextRot".to_string(),
            timezone: Some("UTC".to_string()),
            layers: vec![make_layer(
                vec![user1.clone(), user2.clone()],
                now - Duration::days(1),
            )],
            ..OnCallScheduleRecord::default()
        })
        .await;
    let _ = store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule1_id.clone(),
            project_id: project_id.clone(),
            on_call_duty_policy_id: policy_id.clone(),
            name: "Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: vec![sched_off.clone()],
            next_in_rotation_schedule_ids: vec![sched_next.clone()],
        })
        .await;
    let _ = store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule2_id.clone(),
            project_id: project_id.clone(),
            on_call_duty_policy_id: policy_id.clone(),
            name: "Level 2".to_string(),
            order: 2,
            escalate_after_in_minutes: 5,
            user_ids: vec![user2.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    let _ = store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: cal_id.clone(),
            project_id: project_id.clone(),
            name: "US Holidays".to_string(),
            calendar_url: None,
            calendar_host: None,
            holidays: vec![HolidayDates {
                name: Some("Juneteenth".to_string()),
                starts_on: "2026-06-15".to_string(),
                ends_on: "2026-06-15".to_string(),
            }],
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await;

    let wh_rule = OnCallRuleRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        kind: OnCallRuleKind::Incident,
        name: "Biz hours".to_string(),
        is_enabled: true,
        on_call_duty_policy_ids: vec![policy_id.clone()],
        when_to_page: OnCallRuleWhenToPage::WorkingHours,
        working_hours: Some(tuesday_wh),
        working_hours_timezone: Some("UTC".to_string()),
        working_hours_holiday_calendar_id: Some(cal_id.clone()),
        ai_hold_time_in_minutes: None,
    };
    let _ = store.upsert_on_call_rule(wh_rule.clone()).await;

    let clock = Arc::new(ManualClock::new(now));
    let engine = EscalationEngine::new(
        Arc::clone(&store) as Arc<dyn OnCallStore>,
        Arc::new(RecordingNotificationDispatcher::default()),
        clock.clone(),
    );

    // 1. compute_rule_paging_hold: with working hours + holiday, missing working hours, empty restriction
    let hold = engine.compute_rule_paging_hold(&wh_rule, now).await;
    assert!(hold.is_ok_and(|h| h.is_some()));
    let mut no_wh = wh_rule.clone();
    no_wh.working_hours = None;
    assert!(engine
        .compute_rule_paging_hold(&no_wh, now)
        .await
        .is_ok_and(|h| h.is_none()));
    let mut never_wh = wh_rule.clone();
    never_wh.working_hours = Some(RestrictionTimes::default());
    assert!(engine
        .compute_rule_paging_hold(&never_wh, now)
        .await
        .is_ok_and(|h| h.is_none()));

    // compute_policy_rule_paging_hold: held -> TestPage ignored
    assert!(engine
        .compute_policy_rule_paging_hold(
            &project_id,
            TriggeredRecordKind::Incident,
            &policy_id,
            now
        )
        .await
        .is_ok_and(|h| h.is_some()));
    assert!(engine
        .compute_policy_rule_paging_hold(
            &project_id,
            TriggeredRecordKind::TestPage,
            &policy_id,
            now
        )
        .await
        .is_ok_and(|h| h.is_none()));

    // 2. schedule_execution holds in Waiting; wake_waiting_execution before due returns unclaimed, then after due claims & advances!
    let sched_log = engine
        .schedule_execution(StartExecutionRequest {
            project_id: project_id.clone(),
            on_call_duty_policy_id: policy_id.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: Uuid::new_v4().to_string(),
            trigger_title: "Held inc".to_string(),
            is_test_page: false,
        })
        .await;
    assert!(sched_log.is_ok());
    if let Ok(log) = sched_log {
        assert_eq!(log.status, OnCallDutyPolicyStatus::Waiting);
        let early = engine.wake_waiting_execution(&log.id).await;
        assert!(early.is_ok_and(|o| !o.claimed));
        if let Some(until) = log.wait_until {
            clock.set(until + Duration::seconds(1));
        }
        let woken = engine.wake_waiting_execution(&log.id).await;
        assert!(woken.is_ok_and(|o| o.claimed));
    }

    // 3. start_test_execution_with_options ignores working-hours hold & sets walks_escalation + severity
    let test_exec = engine
        .start_test_execution_with_options(
            StartExecutionRequest {
                project_id: project_id.clone(),
                on_call_duty_policy_id: policy_id.clone(),
                record_kind: TriggeredRecordKind::TestPage,
                record_id: Uuid::new_v4().to_string(),
                trigger_title: "Fire drill".to_string(),
                is_test_page: true,
            },
            true,
            TestRun {
                kind: TestedKind::Alert,
                severity_id: Some(Uuid::new_v4().to_string()),
                sent_by_user_id: Some(ack_user.clone()),
            },
        )
        .await;
    assert!(test_exec.is_ok());
    if let Ok((log, outcome)) = test_exec {
        assert!(log.walks_escalation);
        assert_eq!(log.test_page_record_kind.as_deref(), Some("Alert"));
        assert_eq!(log.started_by_user_id.as_ref(), Some(&ack_user));
        assert!(outcome.claimed);

        // 4. resume_level with LocalCacheBackend & first_user_ids + missing rule fallback
        let cache = LocalCacheBackend::new(100);
        let page_again = PageAgainInFlight {
            start_at_rule_id: Some(rule2_id.clone()),
            acknowledged_by_user_id: Some(ack_user.clone()),
            minutes: 15.0,
        };
        let level = LevelInFlight {
            rule_id: rule1_id.clone(),
            started_at: clock.now() - Duration::seconds(5),
            heartbeat_at: clock.now(),
            stopped: false,
            first_user_ids: vec![ack_user.clone()],
            page_again: Some(page_again.clone()),
            page_start: None,
            scheduled_send: None,
        };
        let resumed = engine
            .resume_level(&log.id, &level, Some(&cache as &dyn CacheBackend))
            .await;
        assert!(resumed.is_ok());

        // Missing rule branch in resume_level
        let mut bad_level = level.clone();
        bad_level.rule_id = Uuid::new_v4().to_string();
        let mut stale_log = log.clone();
        stale_log.last_executed_escalation_rule_id = Some(bad_level.rule_id.clone());
        let _ = store.upsert_execution_log(stale_log).await;
        let missing_res = engine
            .resume_level(&log.id, &bad_level, Some(&cache as &dyn CacheBackend))
            .await;
        assert!(missing_res.is_ok_and(|o| o.claimed));

        // 5. start_page_again pages whoever acknowledged first
        let mut pa_log = log.clone();
        pa_log.id = Uuid::new_v4().to_string();
        pa_log.status = OnCallDutyPolicyStatus::Executing;
        pa_log.last_executed_escalation_rule_id = None;
        pa_log.last_executed_escalation_rule_order = 0;
        let _ = store.upsert_execution_log(pa_log.clone()).await;
        let handed = engine
            .start_page_again(&pa_log.id, &page_again, Some(&cache as &dyn CacheBackend))
            .await;
        assert!(handed.is_ok_and(|outcome| outcome.paged_user_ids.first() == Some(&ack_user)));

        // 6. advance_execution_with_cache
        let adv = engine
            .advance_execution_with_cache(&pa_log.id, None, true, Some(&cache as &dyn CacheBackend))
            .await;
        assert!(adv.is_ok());
    }

    // 7. resolve_rule_targets says when the on-call hours of a schedule in its off hours begin
    if let Ok(Some(policy)) = store.get_policy(&policy_id).await {
        let rules = store
            .list_escalation_rules(&policy_id)
            .await
            .unwrap_or_default();
        if let Some(r1) = rules.first() {
            let res = engine
                .resolve_rule_targets(&policy, r1, &[], &HashSet::new(), now)
                .await;
            let tuesday_at_nine = now + Duration::hours(30);
            assert!(res.is_ok_and(|(_, off)| off == Some(tuesday_at_nine)));
        }
    }
}

#[tokio::test]
async fn execution_engine_covers_undelivered_level_fallback_empty_level_and_give_back_move() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let pol = Uuid::new_v4().to_string();
    let r1 = Uuid::new_v4().to_string();
    let r2 = Uuid::new_v4().to_string();
    let u1 = Uuid::new_v4().to_string();
    let inc = Uuid::new_v4().to_string();

    let store = Arc::new(InMemoryOnCallStore::default());
    store.set_accepted_project_members(&proj, &[&u1]);
    let _ = store
        .upsert_policy(OnCallPolicyRecord {
            id: pol.clone(),
            project_id: proj.clone(),
            name: "Undelivered Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await;
    // Level 1 has u1 (whose page is NOT delivered by UndeliveredNotificationDispatcher)
    let _ = store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: r1.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol.clone(),
            name: "L1".to_string(),
            order: 1,
            escalate_after_in_minutes: 10,
            user_ids: vec![u1.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    // Level 2 has NO responders -> exercises LEVEL_HAS_NO_RESPONDERS_MESSAGE + NOBODY_LATER_PAGED_MESSAGE!
    let _ = store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: r2.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol.clone(),
            name: "L2 Empty".to_string(),
            order: 2,
            escalate_after_in_minutes: 5,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;

    let clock = Arc::new(ManualClock::new(now));
    let engine = EscalationEngine::new(
        Arc::clone(&store) as Arc<dyn OnCallStore>,
        Arc::new(UndeliveredNotificationDispatcher),
        Arc::clone(&clock) as Arc<dyn crate::state::DomainClock>,
    );
    let cache = LocalCacheBackend::new(1024);

    // Start execution: L1 undelivered -> falls through L2 empty -> waits on L1's own timer!
    let started = engine
        .start_execution(StartExecutionRequest {
            project_id: proj.clone(),
            on_call_duty_policy_id: pol.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc.clone(),
            trigger_title: "Undelivered Inc".to_string(),
            is_test_page: false,
        })
        .await;
    assert!(started.is_ok());
    if let Ok((log, _)) = started {
        // Test advance_from_undelivered from L1 when L1's pages weren't delivered -> NOBODY_LATER_PAGED_MESSAGE!
        let _ = engine
            .advance_from_undelivered(
                &log.id,
                &NotDeliveredLevel {
                    place: log.place(),
                    is_escalated: false,
                },
                None,
            )
            .await;
        let _ = cache;

        // Exercise give_back_move_from when execution log was moved forward
        let mut before = log.clone();
        before.last_executed_escalation_rule_id = Some(r1.clone());
        before.last_escalation_rule_executed_at = Some(now - Duration::minutes(1));
        engine.give_back_move_from(&before).await;
    }

    // Wave 10C: advance_execution_with_cache & start_test_execution_with_options (test-page 2m cap + nobody named + cache cleanup!)
    let pol2 = Uuid::new_v4().to_string();
    let r_empty = Uuid::new_v4().to_string();
    let r_second = Uuid::new_v4().to_string();
    let _ = store
        .upsert_policy(OnCallPolicyRecord {
            id: pol2.clone(),
            project_id: proj.clone(),
            name: "Test Page Policy".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await;
    let _ = store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: r_empty.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol2.clone(),
            name: "Empty Level 1".to_string(),
            order: 1,
            escalate_after_in_minutes: 15,
            user_ids: Vec::new(),
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    let _ = store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: r_second.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol2.clone(),
            name: "Level 2".to_string(),
            order: 2,
            escalate_after_in_minutes: 10,
            user_ids: vec![u1.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await;
    let engine_ok = EscalationEngine::new(
        Arc::clone(&store) as Arc<dyn OnCallStore>,
        Arc::new(RecordingNotificationDispatcher::default()),
        Arc::clone(&clock) as Arc<dyn crate::state::DomainClock>,
    );
    let started_test = engine_ok
        .start_test_execution_with_options(
            StartExecutionRequest {
                project_id: proj.clone(),
                on_call_duty_policy_id: pol2.clone(),
                record_kind: TriggeredRecordKind::TestPage,
                record_id: String::new(),
                trigger_title: "Test Page Walk".to_string(),
                is_test_page: true,
            },
            true,
            TestRun {
                kind: TestedKind::Incident,
                severity_id: None,
                sent_by_user_id: None,
            },
        )
        .await;
    assert!(started_test.is_ok());
    if let Ok((tlog, _)) = started_test {
        let _ = engine_ok
            .advance_execution_with_cache(&tlog.id, None, true, Some(&cache))
            .await;
        clock.advance(Duration::minutes(3));
        let _ = engine_ok
            .advance_execution_with_cache(&tlog.id, None, false, Some(&cache))
            .await;
    }

    // Exercise advance_execution_with_cache on a Scheduled policy with empty first level -> hits LEVEL_HAS_NOBODY_MESSAGE + cache cleanup!
    let sched_run = engine_ok
        .schedule_execution(StartExecutionRequest {
            project_id: proj.clone(),
            on_call_duty_policy_id: pol2.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc.clone(),
            trigger_title: "Scheduled Walk".to_string(),
            is_test_page: false,
        })
        .await;
    assert!(sched_run.is_ok());
    if let Ok(slog) = sched_run {
        let _ = engine_ok
            .advance_execution_with_cache(&slog.id, None, true, Some(&cache))
            .await;
        let _ = engine_ok
            .resume_level(
                &slog.id,
                &crate::policy_runs::in_flight::LevelInFlight {
                    rule_id: r_second.clone(),
                    started_at: clock.now(),
                    heartbeat_at: clock.now(),
                    stopped: false,
                    first_user_ids: Vec::new(),
                    page_again: None,
                    page_start: None,
                    scheduled_send: None,
                },
                Some(&cache),
            )
            .await;
    }
}
