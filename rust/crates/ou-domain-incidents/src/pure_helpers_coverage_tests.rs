use crate::call_keypad::{
    ask_again_twiml, call_answer_escalated, call_answer_not_acknowledged,
    call_answer_not_escalated, call_answer_wrong_key_sentence, key_answer, keypad_refusal_line,
    read_call_keypad_prompt, read_keypad_token, read_wrong_key_count, say_twiml,
    should_ask_again_after_wrong_key, sign_keypad_token, spoken_call_voice, to_spoken_text,
    CallKeypadPrompt, KeypadTokenRefusal,
};
use crate::draft_prompts::{
    describe_transcript_info, format_calls_for_prompt, format_channel_messages, format_offset,
    formatted_date, parse_clock, prompt_author, read_call_summary, read_transcript_info,
    readable_line, transcript_info_of, video_call_label, with_project_ai_context, DraftCall,
    DraftChannelMessage, DraftTranscriptLine,
};
use crate::escalation::{
    PassOnOutcomeKind, PassOnReader, PassOnRefusal, PassOnResult, PassOnRuleInfo, PassOnWords,
};
use crate::fire_drill::{
    build_who_is_told_from_monitor, fire_drill_policy_too_soon_message, MonitorWhoIsToldContext,
};
use crate::grouping::{
    EpisodeGroupingEngine, EpisodeGroupingKey, GroupableRecord, GroupingOutcome, GroupingRule,
};
use crate::maintenance_schedule::{
    next_subscriber_notification_before_event, parse_timezone, MaintenanceTemplateSchedule,
    RecurrenceIntervalUnit, RecurringInterval,
};
use crate::paging_feed::channels::{
    CallOutcomeLine, OnCallPageChannel, OnCallPageNotificationEvent, OnCallPageNotificationNews,
};
use crate::paging_feed::run_text::{
    describe_acknowledgement_timeout, get_on_call_policy_run_started_early_reason,
    is_run_status_feed_news, page_again_place_with_last, run_ended_while_waiting_message,
    run_paged_again_markdown, run_record_handled_message, run_record_resolved_message,
    run_started_markdown, run_status_markdown, run_waiting_markdown, RunPagedAgainFeedTextInput,
    RunStartedFeedTextInput, RunStatusFeedTextInput, RunWaitingFeedTextInput, RUN_COMPLETED,
    RUN_COMPLETED_NO_ONE_NOTIFIED, RUN_ERROR, RUN_EVERYBODY_PASSED_ON_MESSAGE, RUN_EXECUTING,
    RUN_SCHEDULED, RUN_STARTED, RUN_WAITING,
};
use crate::paging_feed::text::{
    direct_page_step_markdown, direct_page_step_notification_markdown, step_markdown,
    step_notification_markdown, DirectPagePager, DirectPageStepFeedTextInput, StepFeedTextInput,
    ALREADY_PAGED_TIMELINE_MESSAGE, STEP_ACKNOWLEDGED, STEP_ALREADY_PAGED, STEP_ERROR,
    STEP_NOTIFICATION_SENT, STEP_PASSED_ON, STEP_SKIPPED,
};
use crate::policy_runs::chat_text::{
    next_on_call, nobody_on_call, nobody_paged, off_hours, override_added, override_changed,
    policy as chat_policy, NextPerson, NotPagedBecause, NotPagedPerson, OverrideLine,
};
use crate::policy_runs::in_flight::{
    forget_page_again_claim, keep_page_again_claim, pages_again_in_flight, LevelInFlight,
    MoveOnInFlight, PageAgainClaim,
};
use crate::readiness::{assess, ReadinessFacts};
use crate::schedule_math::{
    is_within_working_hours, DailyRestriction, DayOfWeek, HolidayDates, RestrictionTimes,
    RestrictionType, WallClockTime, WeeklyRestriction,
};
use crate::setup_health::model::{
    counts, Answer, Check, Dismissal, DismissedFinding, Finding, Fix, Level, Record, RecordKind,
    Values,
};
use crate::setup_health::tool::{fix_page, tool_data};
use crate::state::{
    EpisodeKind, InMemoryIncidentsStore, InMemoryOnCallStore, IncidentRecord, IncidentsDomainState,
    IncidentsSharedParts, IncidentsStore, ManualClock, MonitorSummary, OnCallRuleKind,
    OnCallRuleRecord, OnCallRuleWhenToPage, OnCallTestPageEventsObserver, PrivacyScope,
    ProjectReadinessSettings, ProjectRecord, ReadinessMethodRecord,
    RecordingNotificationDispatcher, ReferenceAiDraftProvider, ReferenceTranscriptProvider,
    StateDefinition, StateTimelineRecordKind, StatusPageSummary, UserReadinessProfile,
};
use crate::state_timeline::StateTimelineEngine;
use crate::subscriber_audience::{
    build_subscriber_audience, parse_subscriber_audience_request, SubscriberAudienceRequest,
};
use crate::twilio::{TwilioCallbackHealth, TwilioCallbackKey};
use chrono::{Duration, TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::LocalCacheBackend;
use ou_db_pg::InteractionProps;
use ou_i18n::ServerTranslator;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

#[test]
fn setup_health_tool_covers_every_fix_page_and_tool_data_variants() {
    ou_testkit::trace_everything();
    for &fix in Fix::ALL {
        assert!(!fix_page(fix).is_empty());
    }
    let empty = Answer {
        counts: counts(&[]),
        findings: Vec::new(),
        dismissed: Vec::new(),
        monitor_count: 3,
        checked_at: "2026-07-01T00:00:00Z".to_string(),
    };
    let d_empty = tool_data(&empty, false);
    assert!(d_empty["summary"].as_str().is_some());

    let mk_finding = |fix: Fix| Finding {
        key: format!("k-{}", fix.as_str()),
        level: Level::PagesWillNotArrive,
        check: Check::PolicyReachesNobody,
        subject: String::new(),
        reason: String::new(),
        record: Record {
            kind: RecordKind::Project,
            id: "proj-1".to_string(),
            name: "Proj".to_string(),
        },
        related: Vec::new(),
        fix,
        fix_record_id: String::new(),
        words: "Issue",
        values: Values::default(),
        sentence: format!("Issue for {}", fix.as_str()),
        starts_at: None,
        balance_in_usd_cents: None,
        details: None,
    };
    let findings: Vec<Finding> = Fix::ALL.iter().copied().map(mk_finding).collect();
    let full = Answer {
        counts: counts(&findings),
        findings,
        dismissed: vec![DismissedFinding {
            finding: mk_finding(Fix::MonitorCriteria),
            dismissal: Dismissal {
                id: "d1".to_string(),
                recommendation_id: "r1".to_string(),
                resource_type: "Project".to_string(),
                resource_id: "proj-1".to_string(),
                reason: "Intentional".to_string(),
                dismissed_by_name: "Alice".to_string(),
                dismissed_at: Some("2026-07-01T00:00:00Z".to_string()),
            },
        }],
        monitor_count: 10,
        checked_at: "2026-07-01T00:00:00Z".to_string(),
    };
    let d_full = tool_data(&full, true);
    assert!(d_full["dismissed"].as_array().is_some_and(|a| a.len() == 1));
}

fn md_text(s: &str) -> MarkdownText {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(s)])
}

#[test]
fn policy_runs_chat_text_covers_all_roster_gap_off_hours_and_override_lines() {
    ou_testkit::trace_everything();
    let Some(t1) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let t2 = t1 + Duration::hours(8);
    let moment = |dt: chrono::DateTime<Utc>| md_text(&dt.format("%a %H:%M UTC").to_string());
    let pol = chat_policy("Payments", "https://oneuptime.test/pol/1", Some("Primary"));
    let pol_no_sched = chat_policy("", "https://oneuptime.test/pol/1", None);
    assert!(pol.as_str().contains("Payments"));
    assert!(pol_no_sched.as_str().contains("On-call policy"));

    let ana = md_text("@Ana");
    let bob = md_text("@Bob");
    let not_joined = NotPagedPerson {
        name: md_text("Ivy"),
        because: NotPagedBecause::NotJoinedYet,
    };
    let anon_not_member = NotPagedPerson {
        name: MarkdownText::default(),
        because: NotPagedBecause::NotAMember,
    };

    for next in [
        NextPerson::Paged(bob.clone()),
        NextPerson::NotPaged(not_joined.clone()),
        NextPerson::NotPaged(anon_not_member.clone()),
        NextPerson::Nobody,
    ] {
        for from in [Some(t1), None] {
            let _ = next_on_call(&next, &pol, from, "Primary", false, &moment);
            let _ = next_on_call(&next, &pol, from, "", true, &moment);
            let _ = nobody_on_call(&pol, &next, from, &moment);
            let _ = off_hours(&pol, from, &next, &moment);
            let _ = nobody_paged(&pol, "Primary", &not_joined, from, &next, &moment);
            let _ = nobody_paged(&pol, "", &anon_not_member, from, &next, &moment);
        }
    }

    for (cover, cover_not_joined) in [
        (None, None),
        (Some(&bob), None),
        (Some(&bob), Some(true)),
        (Some(&bob), Some(false)),
    ] {
        let line = OverrideLine {
            policy: &pol,
            person: &ana,
            cover,
            cover_not_joined,
            from: t1,
            until: t2,
        };
        let added = override_added(&line, &moment);
        let changed = override_changed(&line, &moment);
        assert!(added.as_str().contains("Added an override"));
        assert!(changed.as_str().contains("override"));
    }
}

#[test]
fn paging_feed_text_covers_direct_page_and_policy_steps_and_notifications() {
    ou_testkit::trace_everything();
    let user_link = md_text("Alice");
    let orig_link = md_text("Bob");
    let pol_link = md_text("Primary");

    let pagers = [
        DirectPagePager {
            workflow_name: Some("Auto Triage".to_string()),
            started_by_user: None,
        },
        DirectPagePager {
            workflow_name: None,
            started_by_user: Some(orig_link.clone()),
        },
        DirectPagePager::default(),
    ];
    for pager in &pagers {
        for (status, msg, obs) in [
            (STEP_NOTIFICATION_SENT, None, false),
            (STEP_NOTIFICATION_SENT, None, true),
            (STEP_ACKNOWLEDGED, None, false),
            (STEP_ACKNOWLEDGED, None, true),
            (STEP_PASSED_ON, Some("Escalated: could not take this page."), false),
            (STEP_ERROR, Some("Provider refused"), false),
            (STEP_SKIPPED, Some(ALREADY_PAGED_TIMELINE_MESSAGE), false),
            (
                STEP_SKIPPED,
                Some("Skipped because this user is away until 2026-07-01 12:00 UTC, and nobody is named to cover for them."),
                false,
            ),
            (
                STEP_ALREADY_PAGED,
                Some("Already paged about this by Core, so not paged again."),
                false,
            ),
        ] {
            let dp = DirectPageStepFeedTextInput {
                status: status.to_string(),
                pager: pager.clone(),
                schedule_name: Some("Sched".to_string()),
                team_name: Some("TeamA".to_string()),
                recipient: Some(user_link.clone()),
                overridden_user: Some(orig_link.clone()),
                status_message: msg.map(str::to_string),
                is_observer_page: obs,
                channels: vec![
                    OnCallPageChannel::Call,
                    OnCallPageChannel::Sms,
                    OnCallPageChannel::Email,
                ],
            };
            let _ = direct_page_step_markdown(&dp);
            let mut no_rcpt = dp.clone();
            no_rcpt.recipient = None;
            let _ = direct_page_step_markdown(&no_rcpt);

            for (ev, outcome) in [
                (OnCallPageNotificationEvent::SentLater, None),
                (OnCallPageNotificationEvent::Failed, None),
                (OnCallPageNotificationEvent::NotAnswered, Some(CallOutcomeLine::Busy)),
                (
                    OnCallPageNotificationEvent::NotAnswered,
                    Some(CallOutcomeLine::VoicemailMessageLeft),
                ),
                (
                    OnCallPageNotificationEvent::NotAnswered,
                    Some(CallOutcomeLine::VoicemailNoMessage),
                ),
                (OnCallPageNotificationEvent::NotAnswered, Some(CallOutcomeLine::Fax)),
                (OnCallPageNotificationEvent::NotAnswered, Some(CallOutcomeLine::RangOut)),
                (
                    OnCallPageNotificationEvent::NotAnswered,
                    Some(CallOutcomeLine::NotConnected),
                ),
            ] {
                let news = OnCallPageNotificationNews {
                    event: ev,
                    channels: vec![OnCallPageChannel::Call],
                    is_paged_before: true,
                    call_outcome: outcome,
                };
                let _ = direct_page_step_notification_markdown(&dp, &news);
            }
        }
    }

    let step = StepFeedTextInput {
        status: STEP_SKIPPED.to_string(),
        policy_link: pol_link,
        rule_name: Some("First Line".to_string()),
        rule_order: Some(1),
        rule_count: Some(3),
        schedule_name: Some("Primary".to_string()),
        is_next_in_rotation: true,
        team_name: None,
        recipient: Some(user_link),
        overridden_user: Some(orig_link),
        status_message: Some(
            "Skipped because this user is away until 2026-07-01 12:00 UTC.".to_string(),
        ),
        is_observer_page: false,
        channels: vec![OnCallPageChannel::Push, OnCallPageChannel::Slack],
    };
    let s1 = step_markdown(&step);
    assert!(!s1.is_empty());
    let news = OnCallPageNotificationNews {
        event: OnCallPageNotificationEvent::Failed,
        channels: vec![OnCallPageChannel::Email],
        is_paged_before: false,
        call_outcome: None,
    };
    assert!(!step_notification_markdown(&step, &news).is_empty());
}

#[test]
fn readiness_covers_why_none_is_verified_and_why_none_is_usable_combinations() {
    ou_testkit::trace_everything();
    let proj = Uuid::new_v4().to_string();
    let base = |methods: Vec<ReadinessMethodRecord>| ReadinessFacts {
        profile: UserReadinessProfile {
            user_id: Uuid::new_v4().to_string(),
            project_id: proj.clone(),
            user_name: "Alice".to_string(),
            user_email: "alice@example.com".to_string(),
            methods,
            ..UserReadinessProfile::default()
        },
        ..ReadinessFacts::default()
    };
    let mk_method = |ty: &str, verified: bool, undelivered: bool| ReadinessMethodRecord {
        method_id: Uuid::new_v4().to_string(),
        method_type: ty.to_string(),
        masked_identifier: "***".to_string(),
        is_verified: verified,
        is_added_by_admin: false,
        is_usable_unverified: false,
        is_undelivered: undelivered,
    };

    // 1. No methods at all
    let r_empty = assess(
        &base(Vec::new()),
        &ProjectReadinessSettings::default(),
        Vec::new(),
        Vec::new(),
    );
    assert!(!r_empty.reasons.is_empty());

    // 2. Unverified SMS + 1 dead Push + 2 dead Push
    let r_unver1 = assess(
        &base(vec![
            mk_method("SMS", false, false),
            mk_method("Push", false, false),
        ]),
        &ProjectReadinessSettings::default(),
        Vec::new(),
        Vec::new(),
    );
    assert!(r_unver1
        .reasons
        .iter()
        .any(|r| r.contains("never verified")));
    let r_unver2 = assess(
        &base(vec![
            mk_method("Push", false, false),
            mk_method("Push", false, false),
        ]),
        &ProjectReadinessSettings::default(),
        Vec::new(),
        Vec::new(),
    );
    assert!(r_unver2
        .reasons
        .iter()
        .any(|r| r.contains("2 push devices")));

    // 3. Verified methods all on switched-off channels: SMS only, Push only, SMS+Call+Push, and undelivered + channel off
    let off_sms = ProjectReadinessSettings {
        enable_sms_notifications: false,
        ..ProjectReadinessSettings::default()
    };
    let r_off_sms = assess(
        &base(vec![mk_method("SMS", true, false)]),
        &off_sms,
        Vec::new(),
        Vec::new(),
    );
    assert!(r_off_sms.reasons.iter().any(|r| r.contains("that channel")));

    let off_push = ProjectReadinessSettings {
        is_push_turned_off_on_server: true,
        ..ProjectReadinessSettings::default()
    };
    let r_off_push = assess(
        &base(vec![mk_method("Push", true, false)]),
        &off_push,
        Vec::new(),
        Vec::new(),
    );
    assert!(r_off_push.reasons.iter().any(|r| r.contains("Push")));

    let mut off_both = off_sms;
    off_both.enable_call_notifications = false;
    off_both.is_push_turned_off_on_server = true;
    let r_off_both = assess(
        &base(vec![
            mk_method("SMS", true, false),
            mk_method("Call", true, false),
            mk_method("Push", true, false),
        ]),
        &off_both,
        Vec::new(),
        Vec::new(),
    );
    assert!(r_off_both
        .reasons
        .iter()
        .any(|r| r.contains("switched off")));

    let m_undel = mk_method("Email", true, true);
    let mut facts_undel = base(vec![m_undel.clone(), mk_method("SMS", true, false)]);
    facts_undel
        .undelivered
        .insert(m_undel.method_id, vec!["Bounced".to_string()]);
    let r_undel = assess(&facts_undel, &off_sms, Vec::new(), Vec::new());
    assert!(r_undel
        .reasons
        .iter()
        .any(|r| r.contains("Every other method")));
}

#[tokio::test]
async fn twilio_callback_health_and_maintenance_schedule_and_fire_drill_cover_all_branches() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let health = TwilioCallbackHealth::new();
    let cache = LocalCacheBackend::new(128);
    health
        .record_refusal(
            TwilioCallbackKey::SmsStatus,
            "bad signature",
            now,
            Some(&cache),
            Some(&cache),
        )
        .await;
    health
        .record_accepted(TwilioCallbackKey::SmsStatus, now, Some(&cache))
        .await;
    // Second accept within 60s hits throttle branch
    health
        .record_accepted(
            TwilioCallbackKey::SmsStatus,
            now + Duration::seconds(10),
            Some(&cache),
        )
        .await;
    let snap_cached = health.snapshot(now, Some(&cache)).await;
    assert_eq!(
        snap_cached
            .get(&TwilioCallbackKey::SmsStatus)
            .map(|r| r.refused_count),
        Some(1)
    );
    let snap_mem = health.snapshot(now, None).await;
    assert_eq!(
        snap_mem
            .get(&TwilioCallbackKey::SmsStatus)
            .map(|r| r.refused_count),
        Some(1)
    );

    // MaintenanceSchedule: due_event exact match, future skip, and fallback lead offset + DST + from_json
    assert!(
        RecurringInterval::from_json(&json!({"intervalType": "Bogus", "intervalCount": 1}))
            .is_none()
    );
    let iv = RecurringInterval::from_json(&json!({
        "_type": "Recurring",
        "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}
    }));
    assert_eq!(
        iv,
        Some(RecurringInterval {
            unit: RecurrenceIntervalUnit::Day,
            count: 1,
        })
    );
    let sched = MaintenanceTemplateSchedule {
        first_event_scheduled_at: now - Duration::days(3),
        first_event_starts_at: now - Duration::days(3) + Duration::hours(1),
        first_event_ends_at: now - Duration::days(3) + Duration::hours(2),
        recurring_interval: RecurringInterval {
            unit: RecurrenceIntervalUnit::Day,
            count: 1,
        },
        timezone: parse_timezone(Some("America/New_York")),
    };
    let exact = sched.due_event(now, now);
    assert!(exact.event.is_some());
    let future_miss = sched.due_event(now + Duration::hours(16), now);
    assert!(future_miss.event.is_none());
    let past_offset = sched.due_event(now - Duration::hours(6), now);
    assert!(past_offset.event.is_some());
    let next_rem = next_subscriber_notification_before_event(
        now + Duration::hours(2),
        Some(&json!([{"intervalType": "Hour", "intervalCount": 1}])),
        now,
    );
    assert!(next_rem.is_some());

    // fire_drill::build_who_is_told_from_monitor with incident & alert criteria, disabled criteria, hidden & foreign policies
    assert!(fire_drill_policy_too_soon_message("", 90.0).contains("An on-call policy"));
    assert!(fire_drill_policy_too_soon_message("Payments", 45.0).contains("Payments"));

    let p1 = Uuid::new_v4().to_string();
    let p_foreign = Uuid::new_v4().to_string();
    let p_rule = Uuid::new_v4().to_string();
    let inc_sev = Uuid::new_v4().to_string();
    let alt_sev = Uuid::new_v4().to_string();
    let policy_names = HashMap::from([
        (p1.clone(), "Primary".to_string()),
        (p_rule.clone(), "RulePol".to_string()),
    ]);
    let inc_sev_names = HashMap::from([(inc_sev.clone(), "SEV1".to_string())]);
    let alt_sev_names = HashMap::from([(alt_sev.clone(), "Critical".to_string())]);
    let inc_rules = vec![OnCallRuleRecord {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        kind: OnCallRuleKind::Incident,
        name: "R1".to_string(),
        is_enabled: true,
        when_to_page: OnCallRuleWhenToPage::RightAway,
        working_hours: None,
        working_hours_timezone: None,
        working_hours_holiday_calendar_id: None,
        ai_hold_time_in_minutes: None,
        on_call_duty_policy_ids: vec![p_rule.clone()],
    }];
    let mon = MonitorSummary {
        id: Uuid::new_v4().to_string(),
        project_id: Uuid::new_v4().to_string(),
        name: "Checkout".to_string(),
        monitor_type: "Website".to_string(),
        status_page_ids: Vec::new(),
        on_call_policy_ids: vec![p1.clone()],
        default_severity_id: Some(inc_sev.clone()),
        monitor_group_ids: Vec::new(),
        monitor_steps: Some(json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "monitorCriteria": {
                            "value": {
                                "monitorCriteriaInstanceArray": [
                                    {
                                        "value": {
                                            "id": "c-disabled",
                                            "name": "Disabled",
                                            "isEnabled": false
                                        }
                                    },
                                    {
                                        "value": {
                                            "id": "c-down",
                                            "name": "Site Down",
                                            "isEnabled": true,
                                            "createIncidents": true,
                                            "incidents": [{
                                                "title": "Outage",
                                                "incidentSeverityId": {"_type": "ObjectID", "value": inc_sev},
                                                "onCallPolicyIds": [{"_type": "ObjectID", "value": p1}, p_foreign]
                                            }],
                                            "createAlerts": true,
                                            "alerts": [{
                                                "title": "High Latency",
                                                "alertSeverityId": alt_sev,
                                                "onCallPolicyIds": [p1]
                                            }]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }]
            }
        })),
    };
    let res = build_who_is_told_from_monitor(
        &mon,
        &MonitorWhoIsToldContext {
            policy_names: &policy_names,
            can_read_policies: true,
            incident_severity_names: &inc_sev_names,
            default_incident_severity_id: Some(&inc_sev),
            alert_severity_names: &alt_sev_names,
            default_alert_severity_id: Some(&alt_sev),
            incident_on_call_rules: &inc_rules,
            alert_on_call_rules: &[],
        },
    );
    assert_eq!(res.criteria.len(), 1);
    assert_eq!(res.criteria[0].events.len(), 2);

    // SubscriberAudience in-memory fallback!
    let proj_id = Uuid::new_v4().to_string();
    let mon_id = Uuid::new_v4().to_string();
    let sp1 = Uuid::new_v4().to_string();
    let sp2 = Uuid::new_v4().to_string();
    let sp3 = Uuid::new_v4().to_string();
    let inc_id = Uuid::new_v4().to_string();
    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let _ = inc_store
        .upsert_monitor(MonitorSummary {
            id: mon_id.clone(),
            project_id: proj_id.clone(),
            name: "API".to_string(),
            monitor_type: "API".to_string(),
            status_page_ids: vec![sp1.clone(), sp2.clone()],
            on_call_policy_ids: Vec::new(),
            default_severity_id: None,
            monitor_group_ids: Vec::new(),
            monitor_steps: None,
        })
        .await;
    let _ = inc_store
        .upsert_status_page(StatusPageSummary {
            id: sp1.clone(),
            project_id: proj_id.clone(),
            name: "Public".to_string(),
            email_subscriber_count: 5,
            sms_subscriber_count: 2,
            webhook_subscriber_count: 1,
            enable_notifications: true,
        })
        .await;
    let _ = inc_store
        .upsert_status_page(StatusPageSummary {
            id: sp2.clone(),
            project_id: proj_id.clone(),
            name: "Muted".to_string(),
            email_subscriber_count: 1,
            sms_subscriber_count: 0,
            webhook_subscriber_count: 0,
            enable_notifications: false,
        })
        .await;
    let _ = inc_store
        .upsert_status_page(StatusPageSummary {
            id: sp3.clone(),
            project_id: proj_id.clone(),
            name: "".to_string(),
            email_subscriber_count: 0,
            sms_subscriber_count: 0,
            webhook_subscriber_count: 0,
            enable_notifications: true,
        })
        .await;
    let _ = inc_store
        .upsert_incident(IncidentRecord {
            id: inc_id.clone(),
            project_id: proj_id.clone(),
            title: "Outage".to_string(),
            description: String::new(),
            current_incident_state_id: Uuid::new_v4().to_string(),
            incident_severity_id: None,
            incident_number: 1,
            incident_number_with_prefix: "INC-1".to_string(),
            declared_at: Some(now),
            created_at: now,
            root_cause: None,
            postmortem_note: String::new(),
            postmortem_attachment_ids: Vec::new(),
            monitor_ids: vec![mon_id],
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            status_page_ids: vec![sp1, sp2, sp3],
            status_pages_notified_on_creation: Vec::new(),
            privacy: PrivacyScope::default(),
            is_visible_on_status_page: true,
        })
        .await;
    let state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new("secret")),
        inc_store,
        Arc::new(InMemoryOnCallStore::default()),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        "secret-0123456789abcdef0123456789",
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let mem_aud = build_subscriber_audience(
        &state,
        &proj_id,
        &InteractionProps::root(),
        SubscriberAudienceRequest::Incident {
            incident_id: inc_id,
            exclude_status_pages_notified_on_creation: false,
        },
    )
    .await;
    assert!(mem_aud.is_ok_and(|a| a.status_pages.len() == 1
        && a.excluded_status_pages.len() == 1
        && a.selected_status_pages_not_listing_monitors.len() == 1));
}

#[tokio::test]
async fn grouping_engine_covers_title_description_templates_and_wait_key_parity() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    // Verify wait_key always fits VARCHAR(100) (64 hex chars) & matches Node SHA-256 format!
    let rule_id = Uuid::new_v4().to_string();
    let long_key = format!(
        "monitor:{}|severity:{}|title:{}",
        Uuid::new_v4(),
        Uuid::new_v4(),
        "x".repeat(300)
    );
    let wk = EpisodeGroupingKey::wait_key(&rule_id, &long_key);
    assert_eq!(wk.len(), 64);
    assert!(wk.chars().all(|c| c.is_ascii_hexdigit()));

    let proj = Uuid::new_v4().to_string();
    let mon = Uuid::new_v4().to_string();
    let sev = Uuid::new_v4().to_string();
    let st_open = Uuid::new_v4().to_string();
    let st_res = Uuid::new_v4().to_string();
    let store = Arc::new(InMemoryIncidentsStore::default());
    let _ = store.upsert_project(ProjectRecord::new(&proj, "Tpl")).await;
    for st in [
        StateDefinition {
            id: st_open,
            project_id: proj.clone(),
            name: "Open".to_string(),
            order: Some(1),
            is_created_state: true,
            is_acknowledged_state: false,
            is_resolved_state: false,
        },
        StateDefinition {
            id: st_res,
            project_id: proj.clone(),
            name: "Resolved".to_string(),
            order: Some(2),
            is_created_state: false,
            is_acknowledged_state: false,
            is_resolved_state: true,
        },
    ] {
        let _ = store
            .upsert_state(StateTimelineRecordKind::Incident, st)
            .await;
    }

    let clock = Arc::new(ManualClock::new(now));
    let timeline = Arc::new(StateTimelineEngine::new(
        Arc::clone(&store) as Arc<dyn IncidentsStore>,
        Arc::clone(&clock) as Arc<dyn crate::state::DomainClock>,
    ));
    let engine = EpisodeGroupingEngine::new(
        Arc::clone(&store) as Arc<dyn IncidentsStore>,
        timeline,
        "secret-0123456789abcdef".to_string(),
        clock,
    );
    let rule = GroupingRule {
        id: rule_id.clone(),
        project_id: proj.clone(),
        name: "Template Rule".to_string(),
        priority: 1,
        is_enabled: true,
        match_severity_ids: Vec::new(),
        match_monitor_ids: Vec::new(),
        group_by_monitor: true,
        group_by_severity: true,
        group_by_title: false,
        group_by_labels: false,
        group_by_services: false,
        group_by_affected_resource: false,
        group_by_series_fingerprint: false,
        time_window_minutes: Some(60),
        minimum_count: 1,
        reopen_window_minutes: None,
        inactivity_timeout_minutes: None,
        resolve_delay_minutes: None,
        flapping_reopen_threshold: None,
        flapping_window_minutes: None,
        episode_title_template: Some(
            "[{{incidentCount}}] {{monitorName}} - {{incidentTitle}}".to_string(),
        ),
        episode_description_template: Some(
            "Affected ({{incidentCount}}): {{incidentDescription}}".to_string(),
        ),
    };

    let rec1 = GroupableRecord {
        id: Uuid::new_v4().to_string(),
        project_id: proj.clone(),
        kind: EpisodeKind::Incident,
        title: "API 502 error".to_string(),
        description: Some("Gateway failed".to_string()),
        is_private: false,
        monitor_id: Some(mon.clone()),
        monitor_name: Some("Gateway".to_string()),
        severity_id: Some(sev.clone()),
        severity_name: Some("Critical".to_string()),
        label_ids: Vec::new(),
        service_ids: Vec::new(),
        affected_resource_id: None,
        series_fingerprint: None,
        created_at: now,
    };
    let o1 = engine
        .process_record(std::slice::from_ref(&rule), rec1.clone())
        .await;
    assert!(matches!(o1, Ok(GroupingOutcome::CreatedEpisode { .. })));

    let mut rec2 = rec1;
    rec2.id = Uuid::new_v4().to_string();
    rec2.title = "API 503 error".to_string();
    let o2 = engine
        .process_record(std::slice::from_ref(&rule), rec2)
        .await;
    assert!(matches!(
        o2,
        Ok(GroupingOutcome::AddedToExistingEpisode { .. })
    ));
}

#[test]
fn call_keypad_paging_run_text_and_subscriber_audience_parser_cover_all_branches() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let secret = "keypad-secret-0123456789abcdef";
    let notif_id = Uuid::new_v4().to_string();

    // 1. call_keypad pure helpers across every voice, token refusal, wrong key count, TwiML, PassOnResult & PassOnRefusal!
    let prompt = CallKeypadPrompt {
        say_message: "Press 1 to acknowledge.".to_string(),
        no_input_message: "Goodbye.".to_string(),
        timeout_in_seconds: 10,
    };
    for v in [
        None,
        Some(""),
        Some("Polly.Joanna"),
        Some("woman"),
        Some("man"),
        Some("alice"),
    ] {
        let voice = spoken_call_voice(v);
        assert!(!say_twiml("Hello <world> & friends", voice).is_empty());
        assert!(!ask_again_twiml(&prompt, voice, "https://oneuptime.test/cb?x=1&y=2").is_empty());
        let translator = ServerTranslator::plain(voice.map(|voice| voice.reader_language));
        assert!(!call_answer_wrong_key_sentence(&translator).is_empty());
        assert!(!call_answer_not_acknowledged(&translator).is_empty());
    }
    assert!(read_call_keypad_prompt(None).is_none());
    assert!(
        read_call_keypad_prompt(Some(&json!({"sayMessage": "Press 1", "numDigits": 1}))).is_some()
    );
    assert_eq!(read_wrong_key_count(&["0", "2", "bad"]), 2);
    assert!(should_ask_again_after_wrong_key(0));
    assert!(!should_ask_again_after_wrong_key(5));
    let mut answers = Map::new();
    answers.insert("1".to_string(), json!({"sayMessage": "Ack"}));
    answers.insert("default".to_string(), json!({"sayMessage": "Default"}));
    assert_eq!(key_answer(&answers, Some("1")), Some("Ack"));
    assert_eq!(key_answer(&answers, Some("9")), None);
    assert_eq!(key_answer(&answers, None), None);
    assert!(!to_spoken_text("`code` **bold** [link](https://example.com) # heading").is_empty());

    let tok = sign_keypad_token(
        secret,
        Some(&notif_id),
        &answers,
        Some(&prompt),
        Some("Polly.Joanna"),
        now,
    )
    .unwrap_or_default();
    assert!(!tok.is_empty());
    let mut claims = answers.clone();
    claims.insert("purpose".to_string(), json!("on-call-keypad"));
    claims.insert("notification".to_string(), json!(notif_id));
    assert!(read_keypad_token(&claims, &notif_id, None, Some(secret), now).is_ok());
    assert!(matches!(
        read_keypad_token(&claims, "other-id", None, Some(secret), now),
        Err(KeypadTokenRefusal::OtherNotification)
    ));
    let mut bad_claims = claims.clone();
    bad_claims.insert("purpose".to_string(), json!("wrong"));
    assert!(matches!(
        read_keypad_token(&bad_claims, &notif_id, None, Some(secret), now),
        Err(KeypadTokenRefusal::NotAKeypadToken)
    ));
    let mut earlier_claims = answers.clone();
    earlier_claims.insert("iat".to_string(), json!(now.timestamp()));
    earlier_claims.insert("exp".to_string(), json!(now.timestamp() + 3600));
    assert!(matches!(
        read_keypad_token(&earlier_claims, &notif_id, None, Some(secret), now),
        Err(KeypadTokenRefusal::EarlierCallWithoutPageToken)
    ));
    for refusal in [
        KeypadTokenRefusal::OtherNotification,
        KeypadTokenRefusal::NotAKeypadToken,
        KeypadTokenRefusal::EarlierCallWithoutPageToken,
    ] {
        assert!(!keypad_refusal_line(&notif_id, refusal).is_empty());
    }

    let tr = ServerTranslator::for_reader(None);
    let reader = PassOnReader {
        timezone: None,
        clock_format: None,
        now,
    };
    for result in [
        PassOnResult {
            outcome: PassOnOutcomeKind::NextRulePaged,
            rule: Some(PassOnRuleInfo {
                order: 2,
                name: "L2".to_string(),
            }),
            rule_count: 3,
            paged_names: vec!["Bob".to_string()],
            policy_name: "Primary".to_string(),
            ..PassOnResult::default()
        },
        PassOnResult {
            outcome: PassOnOutcomeKind::PolicyStartedAgain,
            policy_name: "Primary".to_string(),
            ..PassOnResult::default()
        },
        PassOnResult {
            outcome: PassOnOutcomeKind::PagingStopped,
            is_direct_page: false,
            policy_name: "Primary".to_string(),
            ..PassOnResult::default()
        },
        PassOnResult {
            outcome: PassOnOutcomeKind::PagingStopped,
            is_direct_page: true,
            ..PassOnResult::default()
        },
        PassOnResult {
            outcome: PassOnOutcomeKind::OthersStillPaged,
            still_paged_names: vec!["Alice".to_string()],
            next_rule: Some(PassOnRuleInfo {
                order: 2,
                name: "L2".to_string(),
            }),
            next_step_at: Some(now + Duration::minutes(10)),
            ..PassOnResult::default()
        },
        PassOnResult {
            outcome: PassOnOutcomeKind::AlreadyEscalated,
            ..PassOnResult::default()
        },
    ] {
        assert!(!PassOnWords::on_screen(reader).sentence(&result).is_empty());
        assert!(!call_answer_escalated(&tr, "incident", &result, reader).is_empty());
    }
    for r in [
        PassOnRefusal::RecordAcknowledged,
        PassOnRefusal::AlreadyPassedOn,
        PassOnRefusal::PageOver,
        PassOnRefusal::NotPaged,
        PassOnRefusal::LevelNotAvailable,
    ] {
        assert!(!call_answer_not_escalated(&tr, r, Some("Alice"), "incident").is_empty());
    }

    // 2. paging_feed/run_text.rs across every status, timeout, early reason & markdown builder!
    for mins in [1i64, 5, 60, 90, 1440] {
        assert!(!describe_acknowledgement_timeout(mins).is_empty());
    }
    for n in [1i64, 2, 3, 4, 5] {
        assert!(!page_again_place_with_last(n).is_empty());
    }
    assert!(!run_record_handled_message("incident").is_empty());
    assert!(!run_record_resolved_message("alert").is_empty());
    assert!(!run_ended_while_waiting_message("incident").is_empty());
    for status in [
        RUN_WAITING,
        RUN_SCHEDULED,
        RUN_STARTED,
        RUN_EXECUTING,
        RUN_COMPLETED,
        RUN_COMPLETED_NO_ONE_NOTIFIED,
        RUN_ERROR,
    ] {
        let _ = is_run_status_feed_news(Some(status));
    }
    let _ = get_on_call_policy_run_started_early_reason("incident", &[]);
    let _ = get_on_call_policy_run_started_early_reason(
        "alert",
        &["Rule A".to_string(), "Rule B".to_string()],
    );
    let pol_md = FeedMarkdown::template(&["Primary Policy"], &[]);
    let bob_md = FeedMarkdown::template(&["Bob"], &[]);
    assert!(!run_started_markdown(&RunStartedFeedTextInput {
        policy_link: pol_md.clone(),
        is_started_by_someone: true,
        started_by_workflow_name: Some("Auto Triage".to_string()),
        started_early_reason: Some("AI could not resolve".to_string()),
        is_observer_page: true,
    })
    .is_empty());
    assert!(!run_waiting_markdown(&RunWaitingFeedTextInput {
        policy_link: pol_md.clone(),
        is_started_by_someone: false,
        started_by_workflow_name: Some("Auto Triage".to_string()),
        waiting_message: Some("Waiting for AI".to_string()),
        is_observer_page: true,
    })
    .is_empty());
    assert!(!run_paged_again_markdown(&RunPagedAgainFeedTextInput {
        policy_link: pol_md.clone(),
        acknowledged_by: Some(bob_md),
        minutes: 15,
        page_again_number: 2,
        record_kind: "incident".to_string(),
    })
    .is_empty());
    for (st, msg) in [
        (RUN_COMPLETED, RUN_EVERYBODY_PASSED_ON_MESSAGE),
        (RUN_COMPLETED_NO_ONE_NOTIFIED, "Nobody notified"),
        (RUN_ERROR, "Policy deleted"),
    ] {
        assert!(!run_status_markdown(&RunStatusFeedTextInput {
            policy_link: pol_md.clone(),
            status: st.to_string(),
            status_message: Some(msg.to_string()),
        })
        .is_empty());
    }

    // 3. subscriber_audience::parse_subscriber_audience_request with ObjectID wrappers & invalid payloads!
    let mid = Uuid::new_v4().to_string();
    let spid = Uuid::new_v4().to_string();
    let m1 = Map::from_iter([
        (
            "monitorIds".to_string(),
            json!([{"_type": "ObjectID", "value": mid}]),
        ),
        ("statusPageIds".to_string(), json!([{"_id": spid}])),
    ]);
    let _ = parse_subscriber_audience_request(&m1);
    let m1_ok = Map::from_iter([
        (
            "monitorIds".to_string(),
            json!([{"_type": "ObjectID", "value": mid}]),
        ),
        ("statusPageIds".to_string(), json!([spid])),
    ]);
    assert!(parse_subscriber_audience_request(&m1_ok).is_ok());
    let m2 = Map::from_iter([
        (
            "incidentId".to_string(),
            json!({"_type": "ObjectID", "value": Uuid::new_v4().to_string()}),
        ),
        (
            "excludeStatusPagesNotifiedOnCreation".to_string(),
            json!(true),
        ),
    ]);
    assert!(parse_subscriber_audience_request(&m2).is_ok());
    let m_both = Map::from_iter([
        ("incidentId".to_string(), json!(Uuid::new_v4().to_string())),
        ("monitorIds".to_string(), json!([])),
    ]);
    assert!(parse_subscriber_audience_request(&m_both).is_err());
    assert!(parse_subscriber_audience_request(&Map::new()).is_err());
    let m3 = Map::from_iter([("monitorIds".to_string(), json!("not-an-array"))]);
    assert!(parse_subscriber_audience_request(&m3).is_err());
    let m4 = Map::from_iter([("statusPageIds".to_string(), json!(123))]);
    assert!(parse_subscriber_audience_request(&m4).is_err());
}

struct RecordingTestPageObserver;

impl OnCallTestPageEventsObserver for RecordingTestPageObserver {
    fn on_test_page_sent(
        &self,
        _project_id: &str,
        _execution_log_id: &str,
        _sent_by_user_id: &str,
        _kind: &str,
        _record_kind: &str,
    ) {
    }

    fn on_test_page_acknowledged(
        &self,
        _project_id: &str,
        _execution_log_id: &str,
        _acknowledged_by_user_id: &str,
        _channel: &str,
    ) {
    }
}

#[tokio::test]
async fn wave10_pure_helpers_schedule_math_maintenance_in_flight_prompts_and_state() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 14, 0, 0).single() else {
        return;
    };

    // 1. schedule_math::is_within_working_hours (weekly, daily, holiday exclusion)
    let wh = RestrictionTimes {
        restriction_type: RestrictionType::Weekly,
        day_restriction_times: None,
        weekly_restriction_times: vec![WeeklyRestriction {
            start_day: DayOfWeek::Wednesday,
            start_time: WallClockTime::new(9, 0, 0),
            end_day: DayOfWeek::Wednesday,
            end_time: WallClockTime::new(17, 0, 0),
        }],
    };
    assert!(is_within_working_hours(&wh, Some("UTC"), &[], now));
    assert!(!is_within_working_hours(
        &wh,
        Some("UTC"),
        &[HolidayDates {
            name: Some("Holiday".to_string()),
            starts_on: "2026-07-01".to_string(),
            ends_on: "2026-07-01".to_string(),
        }],
        now,
    ));
    let daily_wh = RestrictionTimes {
        restriction_type: RestrictionType::Daily,
        day_restriction_times: Some(DailyRestriction {
            start_time: WallClockTime::new(9, 0, 0),
            end_time: WallClockTime::new(17, 0, 0),
        }),
        weekly_restriction_times: Vec::new(),
    };
    assert!(is_within_working_hours(&daily_wh, Some("UTC"), &[], now));

    // 2. maintenance_schedule: DST spring-forward gap & fall-back overlap in America/New_York!
    let Some(dst_spring) = Utc.with_ymd_and_hms(2026, 3, 8, 6, 30, 0).single() else {
        return;
    };
    let sched_dst = MaintenanceTemplateSchedule {
        first_event_scheduled_at: dst_spring,
        first_event_starts_at: dst_spring + Duration::hours(1),
        first_event_ends_at: dst_spring + Duration::hours(2),
        recurring_interval: RecurringInterval {
            unit: RecurrenceIntervalUnit::Day,
            count: 1,
        },
        timezone: parse_timezone(Some("America/New_York")),
    };
    let _ = sched_dst.next_event_at(dst_spring - Duration::hours(2));
    let Some(dst_fall) = Utc.with_ymd_and_hms(2026, 11, 1, 5, 30, 0).single() else {
        return;
    };
    let sched_fall = MaintenanceTemplateSchedule {
        first_event_scheduled_at: dst_fall,
        first_event_starts_at: dst_fall + Duration::hours(1),
        first_event_ends_at: dst_fall + Duration::hours(2),
        recurring_interval: RecurringInterval {
            unit: RecurrenceIntervalUnit::Day,
            count: 1,
        },
        timezone: parse_timezone(Some("America/New_York")),
    };
    let _ = sched_fall.next_event_at(dst_fall - Duration::hours(2));

    // 3. policy_runs/in_flight: pages_again_in_flight map + float timestamp parsing in MoveOnInFlight / LevelInFlight!
    let cache = LocalCacheBackend::new(1024);
    let claim = PageAgainClaim {
        claimed_at: now,
        clock_started_at: now - Duration::minutes(15),
        page_again_number: 1.0,
        start_at_rule_id: None,
        acknowledged_by_user_id: None,
        minutes: 15.0,
        due_at: now,
        page_again_run_id: Some(Uuid::new_v4().to_string()),
    };
    keep_page_again_claim(&cache, "run-1", &claim).await;
    keep_page_again_claim(&cache, "run-2", &claim).await;
    let listed = pages_again_in_flight(&cache).await;
    assert_eq!(listed.len(), 2);
    forget_page_again_claim(&cache, "run-1").await;
    assert_eq!(pages_again_in_flight(&cache).await.len(), 1);
    let move_json = json!({
        "claimedAt": 1_780_000_000_000.0,
        "heartbeatAt": 1_780_000_005_000.0,
        "ruleId": "r1",
        "ruleOrder": 1
    })
    .to_string();
    let _ = MoveOnInFlight::from_cache_value(&move_json);
    let lvl_json = json!({
        "ruleId": "r1",
        "startedAt": 1_780_000_000_000.0,
        "heartbeatAt": 1_780_000_005_000.0,
        "stopped": false
    })
    .to_string();
    assert!(LevelInFlight::from_cache_value(&lvl_json).is_some());

    // 4. draft_prompts: UTF-16 truncation with emojis, format_calls_for_prompt, parse_clock, readable_line, transcript_info!
    let big_emoji = "🚨🔥".repeat(200);
    let msgs = vec![
        DraftChannelMessage {
            user_id: Some("u1".to_string()),
            username: Some("Alice".to_string()),
            timestamp: now,
            text: big_emoji,
        },
        DraftChannelMessage {
            user_id: Some("u2".to_string()),
            username: Some("Bob".to_string()),
            timestamp: now + Duration::seconds(30),
            text: "Checking logs now".to_string(),
        },
    ];
    let formatted = format_channel_messages(&msgs, 60);
    assert!(!formatted.is_empty());
    assert!(!formatted_date(now).is_empty());
    assert!(!prompt_author(Some(&json!({"authorName": "Carol"})), "fallback").is_empty());
    assert!(!with_project_ai_context("sys".to_string(), Some("Be terse")).is_empty());
    assert_eq!(parse_clock("01:02:03"), Some(3723.0));
    assert_eq!(parse_clock("02:30"), Some(150.0));
    assert!(parse_clock("invalid").is_none());
    assert!(!format_offset(3723.0).is_empty());
    assert!(!readable_line(Some(12.0), Some("Alice"), "Hello").is_empty());
    let lines = vec![DraftTranscriptLine {
        offset_in_seconds: Some(5.0),
        speaker: Some("Alice".to_string()),
        text: "Database CPU hit 100%".to_string(),
    }];
    let info = transcript_info_of(&lines);
    assert!(!describe_transcript_info(&info).is_empty());
    assert!(read_transcript_info(Some(&json!({"lineCount": 1, "wordCount": 4}))).is_some());
    assert!(!video_call_label(Some("Zoom"), Some("Bridge"), Some("Main")).is_empty());
    let parsed_summary = read_call_summary(Some(&json!({
        "rootCause": {
            "outcome": "Suggested",
            "summary": "Connection pool exhausted",
            "basis": "StatedOnCall",
            "citations": [{"speaker": "Alice", "quote": "pool hit 100%", "offsetInSeconds": 5.0}]
        },
        "findings": [{"text": "DB CPU 100%", "kind": "Confirmed", "citations": [{"quote": "CPU 100%"}]}],
        "stepsTried": [{"text": "Restarted pod"}],
        "decisions": [{"text": "Scale pool"}],
        "actions": [{"text": "Bump max_conns", "owner": "Alice"}],
        "openQuestions": [{"text": "Check replica lag"}]
    })));
    assert!(parsed_summary.is_some());
    let calls_txt = format_calls_for_prompt(&[DraftCall {
        call_label: "Zoom Bridge".to_string(),
        details: "5m, 2 speakers".to_string(),
        summary: parsed_summary,
        suggestion_status: Some("Accepted".to_string()),
        transcript_lines: lines,
    }]);
    assert!(calls_txt.contains("Zoom Bridge"));

    // 5. state/mod.rs: IncidentsSharedParts Debug + OnCallTestPageEventsObserver!
    let parts = IncidentsSharedParts::in_process();
    assert!(format!("{parts:?}").contains("IncidentsSharedParts"));
    let (state, ..) = IncidentsDomainState::in_memory(
        Arc::new(InMemoryAuthResolver::new(
            "secret-0123456789abcdef0123456789",
        )),
        "secret-0123456789abcdef0123456789",
    );
    state.set_test_page_events(Arc::new(RecordingTestPageObserver));
    state.notify_test_page_sent("p1", "e1", "u1", "Policy", "Incident");
    state.notify_test_page_acknowledged("p1", "e1", "u1", "Email");

    // 6. fire_drill: default_alert_severity_id fallback when alert severity omitted!
    let mon = MonitorSummary {
        id: "m1".to_string(),
        project_id: "p1".to_string(),
        name: "API".to_string(),
        monitor_type: "Website".to_string(),
        status_page_ids: Vec::new(),
        on_call_policy_ids: Vec::new(),
        default_severity_id: None,
        monitor_group_ids: Vec::new(),
        monitor_steps: Some(json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "monitorCriteria": {
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "value": {
                                        "id": "c-al",
                                        "name": "Alert Crit",
                                        "isEnabled": true,
                                        "createAlerts": true,
                                        "alerts": [{"title": "High Latency", "onCallPolicyIds": ["pol-1"]}]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        })),
    };
    let empty_names = HashMap::new();
    let ctx = MonitorWhoIsToldContext {
        policy_names: &empty_names,
        can_read_policies: true,
        incident_severity_names: &empty_names,
        alert_severity_names: &empty_names,
        default_incident_severity_id: Some("sev-inc"),
        default_alert_severity_id: Some("SEV-ALERT"),
        incident_on_call_rules: &[],
        alert_on_call_rules: &[],
    };
    let who = build_who_is_told_from_monitor(&mon, &ctx);
    assert!(!who.criteria.is_empty());
}
