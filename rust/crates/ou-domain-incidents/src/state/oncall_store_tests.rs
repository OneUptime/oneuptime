use super::*;
use crate::escalation::{
    ExecutionLogRecord, ExecutionLogTimelineRecord, OnCallDutyPolicyStatus, TriggeredRecordKind,
    UserNotificationExecutionStatus, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use crate::schedule_math::{
    LayerConfig, RestrictionTimes, RotationInterval, RotationUnit, ScheduleLayersSaveUtil,
    ScheduleLayersState, UserOverrideRecord,
};
use chrono::{Duration, Utc};
use uuid::Uuid;

#[tokio::test]
async fn in_memory_oncall_store_exercises_all_crud_cas_and_query_methods() {
    ou_testkit::trace_everything();
    let store = InMemoryOnCallStore::default();
    let now = Utc::now();
    let proj = Uuid::new_v4().to_string();
    let pol_id = Uuid::new_v4().to_string();
    let rule_id = Uuid::new_v4().to_string();
    let sched_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let cal_id = Uuid::new_v4().to_string();
    let mon_id = Uuid::new_v4().to_string();
    let exec_id = Uuid::new_v4().to_string();
    let tl_id = Uuid::new_v4().to_string();
    let ulog_id = Uuid::new_v4().to_string();
    let utl_id = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();

    // Policy & escalation rules (upsert, list, delete)
    assert!(store
        .upsert_policy(OnCallPolicyRecord {
            id: pol_id.clone(),
            project_id: proj.clone(),
            name: "P1".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await
        .is_ok());
    assert!(store.list_policies(&proj).await.is_ok_and(|v| v.len() == 1));
    assert!(store
        .upsert_escalation_rule(EscalationRuleRecord {
            id: rule_id.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            name: "L1".to_string(),
            order: 1,
            escalate_after_in_minutes: 5,
            user_ids: vec![user_id.clone()],
            team_ids: Vec::new(),
            schedule_ids: Vec::new(),
            next_in_rotation_schedule_ids: Vec::new(),
        })
        .await
        .is_ok());
    assert!(store
        .delete_escalation_rule(&pol_id, &rule_id)
        .await
        .is_ok_and(|b| b));
    assert!(store
        .delete_escalation_rule(&pol_id, &rule_id)
        .await
        .is_ok_and(|b| !b));

    // Schedule & compare_and_save_schedule_layers (conflict vs success) + refresh_schedule_roster_and_bump_version
    assert!(store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_id.clone(),
            project_id: proj.clone(),
            name: "S1".to_string(),
            timezone: Some("UTC".to_string()),
            ..OnCallScheduleRecord::default()
        })
        .await
        .is_ok());
    assert!(store
        .list_schedules(&proj)
        .await
        .is_ok_and(|v| v.len() == 1));
    assert!(store
        .compare_and_save_schedule_layers(&sched_id, "wrong-ver", Vec::new())
        .await
        .is_err());
    let empty_version = ScheduleLayersSaveUtil::get_version(&ScheduleLayersState {
        layers: Vec::new(),
        layer_users: Vec::new(),
    });
    let new_layer = StoredScheduleLayer {
        id: Uuid::new_v4().to_string(),
        name: "Layer 1".to_string(),
        order: 1,
        config: LayerConfig {
            start_date_time_of_layer: now,
            hand_off_time: now,
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        layer_users: vec![StoredScheduleLayerUser {
            id: Uuid::new_v4().to_string(),
            user_id: user_id.clone(),
            order: 1,
        }],
        holiday_calendar_id: None,
    };
    assert!(store
        .compare_and_save_schedule_layers(&sched_id, &empty_version, vec![new_layer])
        .await
        .is_ok());
    assert!(store
        .refresh_schedule_roster_and_bump_version(
            &sched_id,
            Some(user_id.clone()),
            None,
            Some(now),
            None,
            None,
        )
        .await
        .is_ok());

    // Teams, members, overrides, time logs, calendars, fire drills
    assert!(store
        .upsert_team(TeamRecord {
            id: team_id.clone(),
            project_id: proj.clone(),
            name: "T1".to_string(),
            member_user_ids: vec![user_id.clone()],
            created_at: now,
        })
        .await
        .is_ok());
    assert!(store.list_teams(&proj).await.is_ok_and(|v| v.len() == 1));
    store.add_project_member(&proj, &user_id);
    assert!(store
        .find_project_member_ids(&proj, std::slice::from_ref(&user_id))
        .await
        .is_ok_and(|s| s.contains(&user_id.to_lowercase())));
    store.set_accepted_project_members(&proj, &[&user_id]);
    assert!(store
        .find_accepted_project_member_ids(&proj, std::slice::from_ref(&user_id))
        .await
        .is_ok_and(|s| s.is_some_and(|set| set.contains(&user_id.to_lowercase()))));
    store.set_user_profile(UserProfileSummary {
        id: user_id.clone(),
        name: Some("Alice".to_string()),
        email: Some("alice@example.com".to_string()),
        profile_picture_id: None,
    });
    assert!(store
        .get_first_paged_at(TriggeredRecordKind::Incident, &inc_id)
        .is_none());
    let ov_id = Uuid::new_v4().to_string();
    assert!(store
        .upsert_override(StoredUserOverride {
            id: ov_id.clone(),
            project_id: proj.clone(),
            record: UserOverrideRecord {
                on_call_duty_policy_id: None,
                on_call_duty_policy_schedule_id: None,
                override_user_id: user_id.clone(),
                route_alerts_to_user_id: None,
                starts_at: now,
                ends_at: now + Duration::hours(1),
                cover_is_no_member: false,
            },
        })
        .await
        .is_ok());
    assert!(store.get_override(&ov_id).await.is_ok_and(|o| o.is_some()));

    assert!(store
        .upsert_time_log(OnCallTimeLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            user_id: user_id.clone(),
            on_call_duty_policy_id: Some(pol_id.clone()),
            starts_at: now - Duration::hours(1),
            ends_at: Some(now),
        })
        .await
        .is_ok());
    assert!(store
        .list_time_logs(&proj)
        .await
        .is_ok_and(|v| v.len() == 1));

    assert!(store
        .upsert_holiday_calendar(HolidayCalendarRecord {
            id: cal_id.clone(),
            project_id: proj.clone(),
            name: "Cal".to_string(),
            calendar_url: None,
            calendar_host: None,
            holidays: Vec::new(),
            last_read_at: None,
            last_read_attempt_at: None,
            last_read_error: None,
            last_read_http_status: None,
            next_read_at: None,
        })
        .await
        .is_ok());
    assert!(store
        .get_holiday_calendar(&cal_id)
        .await
        .is_ok_and(|c| c.is_some()));

    assert!(store
        .add_fire_drill(FireDrillRecord {
            id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            monitor_id: mon_id.clone(),
            event_key: "ev".to_string(),
            criteria_name: "Is offline".to_string(),
            declared_after_minutes: Some(5),
            started_by_user_id: user_id.clone(),
            started_at: now,
            execution_log_ids: vec![exec_id.clone()],
        })
        .await
        .is_ok());
    assert!(store
        .get_last_fire_drill(&proj, &mon_id)
        .await
        .is_ok_and(|d| d.is_some()));

    // Execution logs + CAS claims + timelines + user logs + ack/transition CAS + default methods
    assert!(store
        .upsert_execution_log(ExecutionLogRecord {
            id: exec_id.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: inc_id.clone(),
            trigger_title: "Inc".to_string(),
            status: OnCallDutyPolicyStatus::Waiting,
            status_message: "Waiting".to_string(),
            last_executed_escalation_rule_order: 0,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: None,
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 0,
            wait_until: Some(now - Duration::seconds(5)),
            acknowledged_by_user_id: None,
            acknowledged_at: None,
            created_at: now,
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: false,
            is_observer_page: false,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
        })
        .await
        .is_ok());
    assert!(store
        .claim_waiting_execution(&exec_id, now, "Woke")
        .await
        .is_ok_and(|b| b));
    assert!(store
        .claim_waiting_execution(&exec_id, now, "Woke")
        .await
        .is_ok_and(|b| !b));
    assert!(store
        .claim_escalation_advance(&exec_id, None, now)
        .await
        .is_ok_and(|b| b));
    assert!(store
        .claim_escalation_advance(&exec_id, None, now)
        .await
        .is_ok_and(|b| !b));
    assert!(store
        .give_back_escalation_advance(&exec_id, now, None)
        .await
        .is_ok_and(|b| b));
    assert!(store
        .give_back_escalation_advance(&exec_id, now, None)
        .await
        .is_ok_and(|b| !b));

    assert!(store
        .add_execution_log_timeline(ExecutionLogTimelineRecord {
            id: tl_id.clone(),
            execution_log_id: exec_id.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            escalation_rule_id: None,
            escalation_rule_order: Some(1),
            alerted_user_id: Some(user_id.clone()),
            team_id: None,
            schedule_id: None,
            is_next_in_rotation: false,
            overrided_by_user_id: None,
            status: "Started".to_string(),
            status_message: "Paging".to_string(),
            is_skipped: false,
            created_at: now,
        })
        .await
        .is_ok());
    assert!(store
        .set_execution_log_timeline_status(&tl_id, "Notification Sent", "Done")
        .await
        .is_ok());
    // A line that says what became of its page keeps it.
    assert!(store
        .set_execution_log_timeline_status(&tl_id, "Error", "Too late")
        .await
        .is_ok());
    let lines = store
        .list_execution_log_timelines(&exec_id)
        .await
        .unwrap_or_default();
    assert_eq!(
        lines.last().map(|line| line.status.as_str()),
        Some("Notification Sent")
    );
    let page = UserOnCallLogRecord {
        id: ulog_id.clone(),
        project_id: proj.clone(),
        execution_log_id: exec_id.clone(),
        escalation_rule_id: None,
        user_id: user_id.clone(),
        record_kind: TriggeredRecordKind::Incident,
        record_id: inc_id.clone(),
        status: UserNotificationExecutionStatus::Executing,
        status_message: None,
        merged_into_user_on_call_log_id: None,
        acknowledged_at: None,
        seen_at: None,
        created_at: now,
        updated_at: now,
    };
    assert!(store.upsert_user_on_call_log(page.clone()).await.is_ok());
    assert!(store
        .get_user_on_call_log(&ulog_id)
        .await
        .is_ok_and(|l| l.is_some()));
    assert!(store
        .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
            id: utl_id.clone(),
            project_id: proj.clone(),
            execution_log_id: exec_id.clone(),
            user_on_call_log_id: ulog_id.clone(),
            user_id: user_id.clone(),
            channel: "SMS".to_string(),
            status: "Sent".to_string(),
            status_message: "Sent".to_string(),
            is_observer: false,
            acknowledged_at: None,
            created_at: now,
        })
        .await
        .is_ok());
    assert!(store
        .get_user_on_call_log_timeline(&utl_id)
        .await
        .is_ok_and(|t| t.is_some()));
    // Passed on, and then answered all the same: the answer stands.
    for (is_answered, status) in [
        (false, "Passed On"),
        (true, "Successfully Acknowledged"),
        (false, "Successfully Acknowledged"),
    ] {
        let written = if is_answered {
            store.answer_line_of_page(&ulog_id, "Answered", now).await
        } else {
            store
                .pass_pages_on(vec![page.clone()], Some(&utl_id), now)
                .await
        };
        assert!(written.is_ok());
        let lines = store
            .list_execution_log_timelines(&exec_id)
            .await
            .unwrap_or_default();
        assert_eq!(lines.last().map(|line| line.status.as_str()), Some(status));
    }
    assert!(store
        .get_user_on_call_log(&ulog_id)
        .await
        .is_ok_and(|page| page
            .is_some_and(|page| page.status == UserNotificationExecutionStatus::PassedOn)));
    assert!(store
        .claim_user_on_call_log_timeline_acknowledge(&utl_id, &["Passed On"], now, "Acked")
        .await
        .is_ok_and(|b| b));
    assert!(store
        .claim_user_on_call_log_timeline_acknowledge(&utl_id, &["Passed On"], now, "Acked")
        .await
        .is_ok_and(|b| !b));

    store
        .tell_run_feed(&exec_id, crate::paging_feed::RunFeedNews::Created)
        .await;
    store
        .recover_started_feed_entry_for_escalation(&exec_id)
        .await;
    assert!(store
        .resolve_user_display_names(&proj, std::slice::from_ref(&user_id))
        .await
        .is_ok());
    assert!(store
        .resolve_user_profiles(&proj, std::slice::from_ref(&user_id))
        .await
        .is_ok());

    // Exercise email-only fallback profile, user_names fallback, ack_timeout_started_at & get_acknowledged_record!
    let u2 = Uuid::new_v4().to_string();
    let u3 = Uuid::new_v4().to_string();
    let u_outsider = Uuid::new_v4().to_string();
    store.set_accepted_project_members(&proj, &[&user_id, &u2, &u3]);
    store.set_user_profile(UserProfileSummary {
        id: u2.clone(),
        name: None,
        email: Some("bob@example.com".to_string()),
        profile_picture_id: None,
    });
    store.set_user_profile(UserProfileSummary {
        id: u3.clone(),
        name: Some("Charlie".to_string()),
        email: None,
        profile_picture_id: None,
    });
    store.set_user_profile(UserProfileSummary {
        id: u_outsider.clone(),
        name: Some("Outsider".to_string()),
        email: Some("outsider@other.example".to_string()),
        profile_picture_id: None,
    });
    let names = store
        .resolve_user_display_names(&proj, &[u2.clone(), u3.clone(), u_outsider.clone()])
        .await;
    assert!(
        names.is_ok_and(|m| m.get(&u2.to_lowercase()).map(String::as_str)
            == Some("bob@example.com")
            && m.get(&u3.to_lowercase()).map(String::as_str) == Some("Charlie")
            && !m.contains_key(&u_outsider.to_lowercase()))
    );
    let profs = store
        .resolve_user_profiles(&proj, &[u2, u3, u_outsider])
        .await;
    assert!(profs.is_ok_and(|m| m.len() == 2));

    let _ = store
        .start_ack_timeout_on_page_acknowledged(&exec_id, now)
        .await;
    assert_eq!(store.get_ack_timeout_started_at(&exec_id), Some(now));
    let _ = store
        .acknowledge_triggered_record(&proj, TriggeredRecordKind::Incident, &inc_id, &user_id)
        .await;
    assert!(store
        .get_acknowledged_record(TriggeredRecordKind::Incident, &inc_id)
        .is_some());
}

/// Only where a test says who the members are does an override have a cover who is none.
#[tokio::test]
async fn an_override_is_read_with_whether_its_cover_is_a_member() -> Result<(), DomainError> {
    let store = InMemoryOnCallStore::default();
    let away = |id: &str, cover: Option<&str>| StoredUserOverride {
        id: id.to_string(),
        project_id: "Shop".to_string(),
        record: UserOverrideRecord {
            override_user_id: "ana".to_string(),
            route_alerts_to_user_id: cover.map(str::to_string),
            on_call_duty_policy_id: None,
            on_call_duty_policy_schedule_id: None,
            starts_at: Utc::now(),
            ends_at: Utc::now() + Duration::hours(1),
            cover_is_no_member: false,
        },
    };
    let overrides = [("a", Some("BEN")), ("b", Some("Ivy")), ("c", None)];
    for (id, cover) in overrides {
        store.upsert_override(away(id, cover)).await?;
    }
    for (members, covers_no_member) in [
        (None, [false; 3]),
        (Some(["ana", "ben"]), [false, true, false]),
    ] {
        if let Some(members) = members {
            store.set_accepted_project_members("SHOP", &members);
        }
        for ((id, _), is_no_member) in overrides.into_iter().zip(covers_no_member) {
            let one = store.get_override(id).await?;
            let read = one.map(|it| it.record.cover_is_no_member);
            assert_eq!(read, Some(is_no_member), "{id}");
        }
        let listed = store.list_overrides("shop").await?;
        let listed = listed.iter().filter(|it| it.record.cover_is_no_member);
        let expected = covers_no_member.into_iter().filter(|it| *it).count();
        assert_eq!(listed.count(), expected);
    }
    Ok(())
}
