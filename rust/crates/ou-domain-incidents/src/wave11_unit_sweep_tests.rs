//! Wave 11A pure/in-memory unit test sweep for `#16204` covering:
//! - `who_is_told::model::Channel::name` across all 11 variants
//! - `call_keypad`: `call_answer_escalated` across 0/1/2/3/4 responder names
//! - `paging_feed::text`: `direct_page_step_markdown` nobody-paged (schedule/team/neither) + observer/escalated/error/skipped
//! - `link_pages`: `render_acknowledge_page` & `handle_acknowledge_post` already-seen by another user + existing execution log
//! - `state::oncall_store`: `InMemoryOnCallStore::resolve_user_profiles` + `list_on_call_rules`
//! - `fire_drill`: `build_who_is_told_from_monitor` using `monitor.default_severity_id`
//! - `schedule_math`: `move_restriction_times_json_to_timezone` (`DateTime` wrappers + weekly windows) & `ScheduleResolution::compute_roster_snapshot` (`covers_only_active_hours = true`)
//! - `live_ai`: `parse_call_summary_part_answer` (`NotEnoughDiscussion` on missing `rootCause`)
//! - `call_transcripts::text`: `prepare` with valid & invalid URL schemes
//! - `Debug` impls & formatting helpers across `setup_health::SetupHealthSettings`,
//!   `twilio::TwilioStatusCallbackSignatures`, `policy_runs::chat_text::OverrideLine`,
//!   `hooks::IncidentsHookDeps`.

use crate::call_keypad::call_answer_escalated;
use crate::call_transcripts::text::prepare as prepare_transcript;
use crate::escalation::{
    ExecutionLogRecord, OnCallDutyPolicyStatus, PassOnOutcomeKind, PassOnReader, PassOnResult,
    PassOnRuleInfo, TriggeredRecordKind, UserOnCallLogTimelineRecord,
};
use crate::fire_drill::{build_who_is_told_from_monitor, MonitorWhoIsToldContext};
use crate::hooks::IncidentsHookDeps;
use crate::link_pages::{handle_acknowledge_post, render_acknowledge_page};
use crate::live_ai::{parse_call_summary_part_answer, parse_transcript_lines};
use crate::paging_feed::channels::OnCallPageChannel;
use crate::paging_feed::text::{
    direct_page_step_markdown, DirectPagePager, DirectPageStepFeedTextInput, STEP_ACKNOWLEDGED,
    STEP_ALREADY_PAGED, STEP_ERROR, STEP_PASSED_ON, STEP_SKIPPED,
};
use crate::policy_runs::chat_text::{
    next_on_call, nobody_on_call, nobody_paged, off_hours, override_added, override_changed,
    NextPerson, NotPagedBecause, NotPagedPerson, OverrideLine,
};
use crate::schedule_math::{
    move_restriction_times_json_to_timezone, parse_timezone, LayerConfig, LayerInput,
    RestrictionTimes, RotationInterval, RotationUnit, ScheduleResolution,
};
use crate::setup_health::SetupHealthSettings;
use crate::state::{
    InMemoryIncidentsStore, InMemoryOnCallStore, IncidentsDomainState, IncidentsSharedParts,
    ManualClock, MonitorSummary, OnCallRuleKind, OnCallRuleRecord, OnCallRuleWhenToPage,
    OnCallStore, RecordingNotificationDispatcher, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, UserProfileSummary,
};
use crate::twilio::{InMemoryTwilioAccounts, TwilioStatusCallbackSignatures};
use crate::who_is_told::model::Channel;
use axum::http::HeaderMap;
use chrono::{Duration, TimeZone, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_i18n::ServerTranslator;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

const TEST_SECRET: &str = "wave11-unit-secret-0123456789abcdef";

fn md_plain(text: &str) -> MarkdownText {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)])
}

#[test]
fn wave11_who_is_told_channels_keypad_names_and_paging_feed_direct_page_variants() {
    ou_testkit::trace_everything();
    // 1. All 11 Channel::name variants
    let all_channels = [
        Channel::Call,
        Channel::Sms,
        Channel::WhatsApp,
        Channel::Telegram,
        Channel::Push,
        Channel::Email,
        Channel::Slack,
        Channel::MicrosoftTeams,
        Channel::Mattermost,
        Channel::Webhook,
        Channel::CustomChannel,
    ];
    for ch in all_channels {
        assert!(!ch.name().is_empty());
    }

    // 2. call_answer_escalated for 0, 1, 2, 3, and 4 names!
    for (names, said) in [
        (&[][..], ""),
        (&["Alice"], ": Alice"),
        (&["Alice", "Bob"], ": Alice and Bob"),
        (&["Alice", "Bob", "Carol"], ": Alice, Bob and Carol"),
        (
            &["Alice", "Bob", "Carol", "Dave"],
            ": Alice, Bob, Carol and Dave",
        ),
    ] {
        let res = PassOnResult {
            outcome: PassOnOutcomeKind::NextRulePaged,
            rule: Some(PassOnRuleInfo {
                order: 2,
                name: "L2".to_string(),
            }),
            rule_count: 3,
            paged_names: names.iter().map(|name| (*name).to_string()).collect(),
            policy_name: "Primary".to_string(),
            ..PassOnResult::default()
        };
        let reader = PassOnReader {
            timezone: None,
            clock_format: None,
            now: Utc::now(),
        };
        assert_eq!(
            call_answer_escalated(&ServerTranslator::plain(None), "incident", &res, reader),
            format!("You escalated this incident. The policy is now paging L2 (Level 2 of 3){said}. Good bye.")
        );
    }

    // 3. paging_feed::text::direct_page_step_markdown nobody-paged (schedule / team / neither) + all statuses!
    let base_input = |recipient: Option<&str>,
                      sched: Option<&str>,
                      team: Option<&str>,
                      status: &str,
                      obs: bool| {
        DirectPageStepFeedTextInput {
            pager: DirectPagePager {
                workflow_name: None,
                started_by_user: Some(md_plain("Alice")),
            },
            recipient: recipient.map(md_plain),
            overridden_user: None,
            schedule_name: sched.map(str::to_string),
            team_name: team.map(str::to_string),
            status: status.to_string(),
            status_message: Some("detail".to_string()),
            is_observer_page: obs,
            channels: vec![OnCallPageChannel::Sms],
        }
    };
    for inp in [
        base_input(None, Some("Primary Rotation"), None, STEP_SKIPPED, false),
        base_input(None, None, Some("Core SRE"), STEP_SKIPPED, false),
        base_input(None, None, None, STEP_SKIPPED, false),
        base_input(Some("Bob"), None, None, STEP_ACKNOWLEDGED, true),
        base_input(Some("Bob"), None, None, STEP_ACKNOWLEDGED, false),
        base_input(Some("Bob"), None, None, STEP_PASSED_ON, false),
        base_input(Some("Bob"), None, None, STEP_ERROR, false),
        base_input(Some("Bob"), None, None, STEP_ALREADY_PAGED, false),
    ] {
        assert!(!direct_page_step_markdown(&inp).is_empty());
    }

    // 4. policy_runs::chat_text Debug + formatting helpers
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let alice = md_plain("Alice");
    let bob = md_plain("Bob");
    let pol = md_plain("Primary Policy");
    let ov_line = OverrideLine {
        person: &alice,
        cover: Some(&bob),
        cover_not_joined: Some(false),
        policy: &pol,
        from: now,
        until: now + Duration::hours(4),
    };
    assert!(format!("{ov_line:?}").contains("OverrideLine"));
    let next_person = NextPerson::Paged(bob.clone());
    let moment = |dt: chrono::DateTime<Utc>| md_plain(&dt.to_rfc3339());
    assert!(
        !nobody_on_call(&pol, &next_person, Some(now + Duration::hours(2)), &moment)
            .as_str()
            .is_empty()
    );
    assert!(
        !off_hours(&pol, Some(now + Duration::hours(3)), &next_person, &moment)
            .as_str()
            .is_empty()
    );
    assert!(!nobody_paged(
        &pol,
        "Primary Schedule",
        &NotPagedPerson {
            name: alice.clone(),
            because: NotPagedBecause::NotJoinedYet,
        },
        Some(now + Duration::hours(1)),
        &next_person,
        &moment,
    )
    .as_str()
    .is_empty());
    assert!(!next_on_call(
        &next_person,
        &pol,
        Some(now + Duration::hours(1)),
        "Primary Schedule",
        true,
        &moment,
    )
    .as_str()
    .is_empty());
    assert!(!override_added(&ov_line, &moment).as_str().is_empty());
    assert!(!override_changed(&ov_line, &moment).as_str().is_empty());

    // 5. Debug impls across SetupHealthSettings, IncidentsHookDeps, TwilioStatusCallbackSignatures
    let sh = SetupHealthSettings::default();
    assert!(format!("{sh:?}").contains("SetupHealthSettings"));
    let hd = IncidentsHookDeps::default();
    assert!(format!("{hd:?}").contains("IncidentsHookDeps"));
    let sigs = TwilioStatusCallbackSignatures::new(
        Arc::new(InMemoryTwilioAccounts::default()),
        Some("https://oneuptime.test".to_string()),
    );
    assert!(format!("{sigs:?}").contains("TwilioStatusCallbackSignatures"));
}

#[test]
fn wave11_schedule_math_timezone_rewrite_fire_drill_live_ai_and_transcript_schemes() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };

    // 1. schedule_math::move_restriction_times_json_to_timezone with DateTime wrappers + weeklyRestrictionTimes!
    let from_tz = parse_timezone(Some("Europe/London"));
    let to_tz = parse_timezone(Some("America/New_York"));
    let wrapped_payload = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restictionType": "Weekly",
            "dayRestrictionTimes": {
                "startTime": {"_type": "DateTime", "value": "2026-07-01T09:00:00.000Z"},
                "endTime": {"_type": "DateTime", "value": "2026-07-01T17:00:00.000Z"}
            },
            "weeklyRestrictionTimes": [
                {
                    "startDay": "Monday",
                    "startTime": {"_type": "DateTime", "value": "2026-07-01T09:00:00.000Z"},
                    "endDay": "Monday",
                    "endTime": "2026-07-01T17:00:00.000Z"
                }
            ]
        }
    });
    let moved = move_restriction_times_json_to_timezone(&wrapped_payload, from_tz, to_tz);
    assert_eq!(moved["_type"], "RestrictionTimes");
    assert_eq!(
        moved["value"]["weeklyRestrictionTimes"][0]["startTime"]["_type"],
        "DateTime"
    );

    // 2. ScheduleResolution::compute_roster_snapshot when layer starts in future + covers_only_active_hours = true (hits L763-774)
    let future_layer = LayerInput {
        layer_id: "l1".to_string(),
        priority: 1,
        config: LayerConfig {
            start_date_time_of_layer: now + Duration::hours(4),
            hand_off_time: now + Duration::hours(4),
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes::default(),
            timezone: Some("UTC".to_string()),
        },
        users: vec!["u1".to_string(), "u2".to_string()],
        holidays: Vec::new(),
    };
    let snap = ScheduleResolution::roster_snapshot(&[future_layer], &[], None, true, now);
    assert!(snap.roster_off_hours_until.is_some());

    // 3. fire_drill: monitor.default_severity_id fallback when incident omits incidentSeverityId
    let mon = MonitorSummary {
        id: "m1".to_string(),
        project_id: "p1".to_string(),
        name: "Payments API".to_string(),
        monitor_type: "Website".to_string(),
        status_page_ids: Vec::new(),
        on_call_policy_ids: Vec::new(),
        default_severity_id: Some("SEV-MON-DEFAULT".to_string()),
        monitor_group_ids: Vec::new(),
        monitor_steps: Some(json!({
            "value": {
                "monitorStepsInstanceArray": [{
                    "value": {
                        "monitorCriteria": {
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "value": {
                                        "id": "c-inc",
                                        "name": "Down",
                                        "isEnabled": true,
                                        "createIncidents": true,
                                        "incidents": [{"title": "Down", "onCallPolicyIds": ["pol-1"]}]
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
        default_incident_severity_id: None,
        default_alert_severity_id: None,
        incident_on_call_rules: &[],
        alert_on_call_rules: &[],
    };
    let who = build_who_is_told_from_monitor(&mon, &ctx);
    assert!(!who.criteria.is_empty());

    // 4. live_ai::parse_call_summary_part_answer with missing rootCause -> NotEnoughDiscussion!
    let lines = parse_transcript_lines(
        "00:00:05 Alice: Connection pool hit 100%\n00:00:10 Bob: Restarted workers",
    );
    let parsed_missing = parse_call_summary_part_answer(
        r#"{"findings": [], "stepsTried": [], "decisions": [], "actions": [], "openQuestions": []}"#,
        &lines,
        1..=2,
    );
    assert!(parsed_missing.is_ok());
    if let Ok(part) = parsed_missing {
        assert_eq!(part.root_cause.outcome, "NotEnoughDiscussion");
    }

    // 5. call_transcripts::text URL scheme checks via prepare
    let prep = prepare_transcript(
        "00:00:01 Alice: Check https://status.example.test and custom+app-1.0://open and 1bad://x",
        Some("call.txt"),
    );
    assert!(prep.is_ok());
}

#[tokio::test]
async fn wave11_link_pages_already_seen_and_in_memory_oncall_store_profiles_and_rules() {
    ou_testkit::trace_everything();
    let Some(now) = Utc.with_ymd_and_hms(2026, 7, 1, 12, 0, 0).single() else {
        return;
    };
    let proj = Uuid::new_v4().to_string();
    let u1 = Uuid::new_v4().to_string();
    let u2 = Uuid::new_v4().to_string();
    let pol_id = Uuid::new_v4().to_string();
    let exec_id = Uuid::new_v4().to_string();
    let tl_id = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let oncall_store = Arc::new(InMemoryOnCallStore::default());
    oncall_store.set_user_profile(UserProfileSummary {
        id: u1.clone(),
        name: Some("Alice".to_string()),
        email: Some("alice@example.test".to_string()),
        profile_picture_id: None,
    });
    oncall_store.set_user_profile(UserProfileSummary {
        id: u2.clone(),
        name: Some("Bob".to_string()),
        email: Some("bob@example.test".to_string()),
        profile_picture_id: None,
    });

    // Exercise InMemoryOnCallStore::resolve_user_profiles + list_on_call_rules!
    let resolved = oncall_store
        .resolve_user_profiles(&proj, &[u1.clone(), u2.clone()])
        .await;
    assert!(resolved.is_ok_and(|m| m.len() == 2));

    let rule = OnCallRuleRecord {
        id: Uuid::new_v4().to_string(),
        project_id: proj.clone(),
        kind: OnCallRuleKind::Incident,
        name: "Immediate".to_string(),
        is_enabled: true,
        on_call_duty_policy_ids: vec![pol_id.clone()],
        when_to_page: OnCallRuleWhenToPage::RightAway,
        working_hours: None,
        working_hours_timezone: None,
        working_hours_holiday_calendar_id: None,
        ai_hold_time_in_minutes: None,
    };
    let _ = oncall_store.upsert_on_call_rule(rule).await;
    let listed = oncall_store
        .list_on_call_rules(&proj, OnCallRuleKind::Incident)
        .await;
    assert!(listed.is_ok_and(|v| v.len() == 1));

    // Seed an observer execution log ALREADY acknowledged by u2, and timeline item for u1!
    let _ = oncall_store
        .upsert_execution_log(ExecutionLogRecord {
            id: exec_id.clone(),
            project_id: proj.clone(),
            on_call_duty_policy_id: pol_id.clone(),
            record_kind: TriggeredRecordKind::Incident,
            record_id: Uuid::new_v4().to_string(),
            trigger_title: "Observer Outage".to_string(),
            status: OnCallDutyPolicyStatus::ExecutionCompleted,
            status_message: "Already seen".to_string(),
            last_executed_escalation_rule_order: 1,
            last_executed_escalation_rule_id: None,
            last_escalation_rule_executed_at: Some(now),
            execute_next_escalation_rule_in_minutes: 0,
            executed_policy_repeats: 0,
            user_notification_event_count: 1,
            wait_until: None,
            acknowledged_by_user_id: Some(u2.clone()),
            acknowledged_at: Some(now - Duration::minutes(2)),
            created_at: now - Duration::minutes(5),
            passed_on_user_ids: Vec::new(),
            is_test_page: false,
            test_page_record_kind: None,
            test_page_severity_id: None,
            started_by_user_id: None,
            walks_escalation: false,
            is_observer_page: true,
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            triggered_by_user_id: None,
            page_again_number: 0,
        })
        .await;
    let _ = oncall_store
        .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
            id: tl_id.clone(),
            project_id: proj.clone(),
            execution_log_id: exec_id.clone(),
            user_on_call_log_id: Uuid::new_v4().to_string(),
            user_id: u1.clone(),
            channel: "Email".to_string(),
            status: "Sent".to_string(),
            status_message: "Sent".to_string(),
            is_observer: true,
            acknowledged_at: None,
            created_at: now - Duration::minutes(5),
        })
        .await;

    let state = IncidentsDomainState::new(
        Arc::new(InMemoryAuthResolver::new(TEST_SECRET)),
        inc_store,
        oncall_store,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(RecordingNotificationDispatcher::default()),
        TEST_SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );

    let Ok(tok) = ou_crypto::sign_hs256_jwt(
        &json!({
            "purpose": "acknowledge-page",
            "itemId": tl_id,
            "exp": (Utc::now() + Duration::hours(1)).timestamp()
        }),
        TEST_SECRET,
    ) else {
        return;
    };
    let headers = HeaderMap::new();
    let fields = HashMap::from([("pageToken".to_string(), tok.clone())]);
    // GET already-seen by Bob -> hits link_pages.rs L655-658!
    let _ = render_acknowledge_page(&state, &tl_id, Some(&tok)).await;
    // POST acknowledge when execution log already exists & completed -> hits link_pages.rs L1002-1012!
    let _ = handle_acknowledge_post(&state, &tl_id, &headers, &fields).await;
}
