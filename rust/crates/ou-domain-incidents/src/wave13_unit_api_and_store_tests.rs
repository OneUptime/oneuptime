//! Wave 13 fast unit + in-memory HTTP API + store + escalation + schedule + fire_drill +
//! link_pages + paging_feed::run_text sweep for `#16204`.

use crate::escalation::{
    DirectPageAbout, DirectPageAsk, DirectPageRequest, DirectPageTargets, EscalationEngine,
    ExecutionLogRecord, ExecutionLogTimelineRecord, NotDeliveredLevel, OnCallDutyPolicyStatus,
    RunPlace, TriggeredRecordKind, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
    RUN_WENT_THROUGH_EVERY_RULE_MESSAGE,
};
use crate::fire_drill::{build_who_is_told_from_monitor, MonitorWhoIsToldContext};
use crate::link_pages::handle_acknowledge_post;
use crate::maintenance_schedule::MaintenanceTemplateSchedule;
use crate::page_links::{sign_page_link_token, PAGE_LINK_TOKEN_PARAM};
use crate::paging_feed::run_text::{
    direct_page_status_markdown, DirectPageStatusFeedTextInput, RUN_COMPLETED,
    RUN_COMPLETED_NO_ONE_NOTIFIED, RUN_ERROR, RUN_EVERYBODY_PASSED_ON_MESSAGE, RUN_EXECUTING,
    RUN_SCHEDULED, RUN_STARTED,
};
use crate::paging_feed::text::DirectPagePager;
use crate::policy_runs::in_flight::{keep_level_in_flight, LevelInFlight};
use crate::schedule_math::{
    DailyRestriction, LayerConfig, LayerInput, RestrictionTimes, RestrictionType, RotationInterval,
    RotationUnit, ScheduleLayersState, ScheduleResolution, UserOverrideRecord, WallClockTime,
};
use crate::setup_health::schedule::{coverage_state, CoverageStatus, Shift};
use crate::state::{
    AiActivityStoreExtras, DomainClock, DomainError, EscalationRuleRecord, FireDrillRecord,
    HolidayCalendarRecord, InMemoryIncidentsStore, InMemoryOnCallStore, IncidentRecord,
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock, MonitorSummary,
    NotificationDispatcher, OnCallPolicyRecord, OnCallRuleKind, OnCallRuleRecord,
    OnCallScheduleRecord, OnCallStore, OnCallTimeLogRecord, PagingLadderStep, PrivacyScope,
    ProjectReadinessSettings, ReadinessMethodRecord, RecordingNotificationDispatcher,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, StoredScheduleLayer,
    StoredScheduleLayerUser, StoredUserOverride, TeamRecord, UserReadinessProfile, WhoWasToldEntry,
};
use async_trait::async_trait;
use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, Request, StatusCode};
use chrono::{DateTime, Duration, TimeZone, Utc};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "wave13-unit-secret-0123456789abcdef";

fn enable_tracing() {
    ou_testkit::trace_everything();
}

/// Minimal delegating `OnCallStore` that inherits the default `OnCallStore::resolve_user_profiles`
/// trait method (exercising `state/oncall_store.rs:436-448`!).
#[derive(Debug)]
struct DefaultProfilesStore {
    inner: Arc<InMemoryOnCallStore>,
    fail_upsert_user_log: AtomicBool,
}

#[async_trait]
impl OnCallStore for DefaultProfilesStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        self.inner.get_policy(policy_id).await
    }
    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        self.inner.list_policies(project_id).await
    }
    async fn upsert_policy(&self, policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        self.inner.upsert_policy(policy).await
    }
    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        self.inner.list_escalation_rules(policy_id).await
    }
    async fn upsert_escalation_rule(&self, rule: EscalationRuleRecord) -> Result<(), DomainError> {
        self.inner.upsert_escalation_rule(rule).await
    }
    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        self.inner.delete_escalation_rule(policy_id, rule_id).await
    }
    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        self.inner.get_schedule(schedule_id).await
    }
    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        self.inner.list_schedules(project_id).await
    }
    async fn upsert_schedule(&self, schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        self.inner.upsert_schedule(schedule).await
    }
    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        self.inner
            .compare_and_save_schedule_layers(schedule_id, expected_version, new_layers)
            .await
    }
    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        self.inner.list_overrides(project_id).await
    }
    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        self.inner.get_override(override_id).await
    }
    async fn upsert_override(&self, ov: StoredUserOverride) -> Result<(), DomainError> {
        self.inner.upsert_override(ov).await
    }
    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        self.inner
            .find_project_member_ids(project_id, user_ids)
            .await
    }
    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        self.inner.list_time_logs(project_id).await
    }
    async fn upsert_time_log(&self, log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_time_log(log).await
    }
    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        self.inner.get_team(team_id).await
    }
    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        self.inner.list_teams(project_id).await
    }
    async fn upsert_team(&self, team: TeamRecord) -> Result<(), DomainError> {
        self.inner.upsert_team(team).await
    }
    async fn get_project_readiness_settings(
        &self,
        project_id: &str,
    ) -> Result<ProjectReadinessSettings, DomainError> {
        self.inner.get_project_readiness_settings(project_id).await
    }
    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        self.inner.list_user_readiness(project_id).await
    }
    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        self.inner.get_user_readiness(project_id, user_id).await
    }
    async fn upsert_user_readiness(
        &self,
        profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        self.inner.upsert_user_readiness(profile).await
    }
    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        self.inner.get_default_paging_ladder(project_id).await
    }
    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.inner
            .set_default_paging_ladder(project_id, steps)
            .await
    }
    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        self.inner.get_user_paging_ladder(project_id, user_id).await
    }
    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.inner
            .set_user_paging_ladder(project_id, user_id, steps)
            .await
    }
    async fn upsert_on_call_rule(&self, rule: OnCallRuleRecord) -> Result<(), DomainError> {
        self.inner.upsert_on_call_rule(rule).await
    }
    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        self.inner.list_on_call_rules(project_id, kind).await
    }
    async fn list_on_call_rules_for_policy(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
        policy_id: &str,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        self.inner
            .list_on_call_rules_for_policy(project_id, kind, policy_id)
            .await
    }
    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        self.inner.get_holiday_calendar(calendar_id).await
    }
    async fn upsert_holiday_calendar(
        &self,
        calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        self.inner.upsert_holiday_calendar(calendar).await
    }
    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        self.inner.get_last_fire_drill(project_id, monitor_id).await
    }
    async fn add_fire_drill(&self, drill: FireDrillRecord) -> Result<(), DomainError> {
        self.inner.add_fire_drill(drill).await
    }
    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<ExecutionLogRecord>, DomainError> {
        self.inner.get_execution_log(execution_log_id).await
    }
    async fn list_execution_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<ExecutionLogRecord>, DomainError> {
        self.inner.list_execution_logs(project_id).await
    }
    async fn upsert_execution_log(&self, log: ExecutionLogRecord) -> Result<(), DomainError> {
        self.inner.upsert_execution_log(log).await
    }
    async fn claim_waiting_execution(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.inner
            .claim_waiting_execution(execution_log_id, now, status_message)
            .await
    }
    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        self.inner
            .claim_escalation_advance(
                execution_log_id,
                expected_last_executed_at,
                new_last_executed_at,
            )
            .await
    }
    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        self.inner
            .give_back_escalation_advance(execution_log_id, claimed_at, previous_last_executed_at)
            .await
    }
    async fn write_run_progress(
        &self,
        log: &ExecutionLogRecord,
        from: &RunPlace,
    ) -> Result<bool, DomainError> {
        self.inner.write_run_progress(log, from).await
    }
    async fn add_execution_log_timeline(
        &self,
        row: ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.inner.add_execution_log_timeline(row).await
    }
    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<ExecutionLogTimelineRecord>, DomainError> {
        self.inner
            .list_execution_log_timelines(execution_log_id)
            .await
    }
    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        self.inner
            .set_execution_log_timeline_status(id, status, status_message)
            .await
    }
    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogRecord>, DomainError> {
        self.inner.get_user_on_call_log(id).await
    }
    async fn list_user_on_call_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserOnCallLogRecord>, DomainError> {
        self.inner.list_user_on_call_logs(project_id).await
    }
    async fn upsert_user_on_call_log(&self, log: UserOnCallLogRecord) -> Result<(), DomainError> {
        if self.fail_upsert_user_log.load(Ordering::SeqCst) {
            return Err(DomainError::ServiceUnavailable(
                "forced user log store error".to_string(),
            ));
        }
        self.inner.upsert_user_on_call_log(log).await
    }
    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<UserOnCallLogTimelineRecord>, DomainError> {
        self.inner.get_user_on_call_log_timeline(id).await
    }
    async fn list_user_on_call_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<UserOnCallLogTimelineRecord>, DomainError> {
        self.inner
            .list_user_on_call_log_timelines(execution_log_id)
            .await
    }
    async fn upsert_user_on_call_log_timeline(
        &self,
        row: UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        self.inner.upsert_user_on_call_log_timeline(row).await
    }
    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        self.inner
            .claim_user_on_call_log_timeline_acknowledge(
                id,
                from_statuses,
                acknowledged_at,
                status_message,
            )
            .await
    }
    async fn list_user_projects_with_on_call_policies(
        &self,
        user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        self.inner
            .list_user_projects_with_on_call_policies(user_id)
            .await
    }
    async fn resolve_user_display_names(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        self.inner
            .resolve_user_display_names(project_id, user_ids)
            .await
    }
}

fn make_rule(
    id: String,
    project_id: String,
    policy_id: String,
    name: &str,
    order: i32,
    user_ids: Vec<String>,
    schedule_ids: Vec<String>,
) -> EscalationRuleRecord {
    EscalationRuleRecord {
        id,
        project_id,
        on_call_duty_policy_id: policy_id,
        name: name.to_string(),
        order,
        escalate_after_in_minutes: 5,
        user_ids,
        team_ids: Vec::new(),
        schedule_ids,
        next_in_rotation_schedule_ids: Vec::new(),
    }
}

fn make_exec_log(
    id: String,
    project_id: String,
    policy_id: String,
    status: OnCallDutyPolicyStatus,
    now: DateTime<Utc>,
) -> ExecutionLogRecord {
    ExecutionLogRecord {
        id,
        project_id,
        on_call_duty_policy_id: policy_id,
        record_kind: TriggeredRecordKind::Incident,
        record_id: Uuid::new_v4().to_string(),
        trigger_title: "Outage".to_string(),
        status,
        status_message: "Init".to_string(),
        last_executed_escalation_rule_order: 0,
        last_executed_escalation_rule_id: None,
        last_escalation_rule_executed_at: None,
        execute_next_escalation_rule_in_minutes: 0,
        executed_policy_repeats: 0,
        user_notification_event_count: 0,
        wait_until: None,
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
    }
}

#[tokio::test]
async fn wave13_escalation_direct_page_default_store_and_pure_helpers() -> TestResult {
    enable_tracing();
    let now = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("now")?;
    let project_id = Uuid::new_v4().to_string();
    let policy_id = Uuid::new_v4().to_string();
    let rule1_id = Uuid::new_v4().to_string();
    let rule2_id = Uuid::new_v4().to_string();
    let u1 = Uuid::new_v4().to_string();

    let oc_store = Arc::new(InMemoryOnCallStore::default());
    oc_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: u1.clone(),
            project_id: project_id.clone(),
            user_name: "Alice".to_string(),
            user_email: "alice@example.test".to_string(),
            ..UserReadinessProfile::default()
        })
        .await?;
    oc_store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.clone(),
            project_id: project_id.clone(),
            name: "Primary".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    oc_store
        .upsert_escalation_rule(make_rule(
            rule1_id.clone(),
            project_id.clone(),
            policy_id.clone(),
            "L1",
            1,
            vec![u1.clone()],
            Vec::new(),
        ))
        .await?;
    oc_store
        .upsert_escalation_rule(make_rule(
            rule2_id.clone(),
            project_id.clone(),
            policy_id.clone(),
            "L2 Empty",
            2,
            Vec::new(),
            Vec::new(),
        ))
        .await?;

    // 1. Default OnCallStore::resolve_user_profiles trait method (state/oncall_store.rs:436-448)
    let default_store = Arc::new(DefaultProfilesStore {
        inner: Arc::clone(&oc_store),
        fail_upsert_user_log: AtomicBool::new(false),
    });
    let profiles = default_store
        .resolve_user_profiles(&project_id, std::slice::from_ref(&u1))
        .await?;
    assert_eq!(
        profiles.get(&u1).and_then(|p| p.name.as_deref()),
        Some("Alice")
    );

    // 2. EscalationEngine: L1 fails delivery -> advances past empty L2 -> end-of-pass not_delivered (L1166-1181)!
    let disp = Arc::new(RecordingNotificationDispatcher::default());
    disp.set_user_undeliverable(&u1, true);
    let clock: Arc<dyn DomainClock> = Arc::new(ManualClock::new(now));
    let engine = EscalationEngine::new(
        Arc::clone(&default_store) as Arc<dyn OnCallStore>,
        Arc::clone(&disp) as Arc<dyn NotificationDispatcher>,
        Arc::clone(&clock),
    );
    let cache = LocalCacheBackend::new(1024);
    let run = make_exec_log(
        Uuid::new_v4().to_string(),
        project_id.clone(),
        policy_id.clone(),
        OnCallDutyPolicyStatus::Scheduled,
        now,
    );
    oc_store.upsert_execution_log(run.clone()).await?;
    let adv = engine
        .advance_execution_with_cache(&run.id, None, true, Some(&cache))
        .await?;
    assert_eq!(adv.executed_rule_id, None);

    // 2b. EscalationEngine::advance_from_undelivered past empty L2 -> end-of-pass not_delivered (L1166-1181)!
    let mut undel_run = make_exec_log(
        Uuid::new_v4().to_string(),
        project_id.clone(),
        policy_id.clone(),
        OnCallDutyPolicyStatus::Executing,
        now,
    );
    undel_run.last_executed_escalation_rule_id = Some(rule1_id.clone());
    undel_run.last_executed_escalation_rule_order = 1;
    undel_run.last_escalation_rule_executed_at = Some(now - Duration::minutes(1));
    undel_run.execute_next_escalation_rule_in_minutes = 10;
    oc_store.upsert_execution_log(undel_run.clone()).await?;
    let undel_adv = engine
        .advance_from_undelivered(
            &undel_run.id,
            &NotDeliveredLevel {
                rule_id: rule1_id.clone(),
                wait_ends_at: now + Duration::minutes(9),
            },
        )
        .await?;
    assert!(undel_adv.claimed);
    assert_eq!(undel_adv.executed_rule_id, None);

    // 2c. resume_level on missing execution log -> NotFound + forget_level_in_flight (L575-580)!
    let missing_id = Uuid::new_v4().to_string();
    let missing_lvl = LevelInFlight {
        rule_id: rule1_id.clone(),
        started_at: now,
        heartbeat_at: now,
        stopped: false,
        first_user_ids: Vec::new(),
        page_again: None,
        page_start: None,
        scheduled_send: None,
    };
    keep_level_in_flight(&cache, &missing_id, &missing_lvl).await;
    assert!(engine
        .resume_level(&missing_id, &missing_lvl, Some(&cache))
        .await
        .is_err());

    // 3. EscalationEngine::resume_level error path (L689-694) + empty-responder path (L703-720)!
    default_store
        .fail_upsert_user_log
        .store(true, Ordering::SeqCst);
    let mut err_run = make_exec_log(
        Uuid::new_v4().to_string(),
        project_id.clone(),
        policy_id.clone(),
        OnCallDutyPolicyStatus::Executing,
        now,
    );
    err_run.last_executed_escalation_rule_id = Some(rule1_id.clone());
    err_run.last_executed_escalation_rule_order = 1;
    oc_store.upsert_execution_log(err_run.clone()).await?;
    let level_err = LevelInFlight {
        rule_id: rule1_id.clone(),
        started_at: now - Duration::minutes(1),
        heartbeat_at: now - Duration::minutes(1),
        stopped: false,
        first_user_ids: Vec::new(),
        page_again: None,
        page_start: None,
        scheduled_send: None,
    };
    keep_level_in_flight(&cache, &err_run.id, &level_err).await;
    assert!(engine
        .resume_level(&err_run.id, &level_err, Some(&cache))
        .await
        .is_err());
    default_store
        .fail_upsert_user_log
        .store(false, Ordering::SeqCst);

    // Now resume_level on rule2 (empty responders -> LEVEL_HAS_NO_RESPONDERS_MESSAGE -> advance)!
    let mut empty_run = make_exec_log(
        Uuid::new_v4().to_string(),
        project_id.clone(),
        policy_id.clone(),
        OnCallDutyPolicyStatus::Executing,
        now,
    );
    empty_run.is_test_page = true;
    empty_run.last_executed_escalation_rule_id = Some(rule2_id.clone());
    empty_run.last_executed_escalation_rule_order = 2;
    oc_store.upsert_execution_log(empty_run.clone()).await?;
    let level_empty = LevelInFlight {
        rule_id: rule2_id.clone(),
        started_at: now - Duration::minutes(1),
        heartbeat_at: now - Duration::minutes(1),
        stopped: false,
        first_user_ids: Vec::new(),
        page_again: None,
        page_start: None,
        scheduled_send: None,
    };
    keep_level_in_flight(&cache, &empty_run.id, &level_empty).await;
    let _ = engine
        .resume_level(&empty_run.id, &level_empty, Some(&cache))
        .await?;

    // 4. A direct page to a team that is not there pages nobody!
    let dp_res = engine
        .start_direct_page(DirectPageRequest {
            project_id: project_id.clone(),
            about: DirectPageAbout::Incident {
                id: Uuid::new_v4().to_string(),
            },
            title: "Nobody target".to_string(),
            targets: DirectPageTargets {
                user_ids: Vec::new(),
                team_ids: vec![Uuid::new_v4().to_string()],
                schedule_ids: Vec::new(),
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await?;
    assert!(dp_res.outcome.paged.is_empty());

    // Also direct page where dispatcher errors -> run marked Error (direct_page.rs:402-415)!
    disp.set_user_dispatch_error(&u1, Some("direct error".to_string()));
    let _ = engine
        .start_direct_page(DirectPageRequest {
            project_id: project_id.clone(),
            about: DirectPageAbout::Incident {
                id: Uuid::new_v4().to_string(),
            },
            title: "Error target".to_string(),
            targets: DirectPageTargets {
                user_ids: vec![u1.clone()],
                team_ids: Vec::new(),
                schedule_ids: Vec::new(),
            },
            asked: DirectPageAsk::default(),
            workflow: None,
            is_observer_page: false,
        })
        .await;
    disp.set_user_dispatch_error(&u1, None);

    // 5. maintenance_schedule.rs:157-170 — America/New_York spring-forward DST gap + fall-back ambiguous!
    let spring_gap_sched = MaintenanceTemplateSchedule::from_fields(
        Utc.with_ymd_and_hms(2026, 3, 7, 6, 30, 0).single().ok_or("s")?,
        Utc.with_ymd_and_hms(2026, 3, 7, 7, 30, 0).single().ok_or("st")?,
        Utc.with_ymd_and_hms(2026, 3, 7, 8, 30, 0).single().ok_or("en")?,
        Some(&json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}})),
        Some("America/New_York"),
    )
    .ok_or("spring schedule")?;
    let ev1 = spring_gap_sched.event_at(1);
    assert!(ev1.ends_at > ev1.starts_at);

    let fall_sched = MaintenanceTemplateSchedule::from_fields(
        Utc.with_ymd_and_hms(2026, 10, 31, 4, 30, 0).single().ok_or("f")?,
        Utc.with_ymd_and_hms(2026, 10, 31, 5, 30, 0).single().ok_or("fst")?,
        Utc.with_ymd_and_hms(2026, 10, 31, 6, 30, 0).single().ok_or("fen")?,
        Some(&json!({"_type": "Recurring", "value": {"intervalType": "Day", "intervalCount": {"_type": "PositiveNumber", "value": 1}}})),
        Some("America/New_York"),
    )
    .ok_or("fall schedule")?;
    let ev_fall = fall_sched.event_at(1);
    assert!(ev_fall.ends_at > ev_fall.starts_at);

    // 6. schedule_math/resolution.rs:765-773 — roster_snapshot off-hours when next_shift is outside 90d window!
    let far_start = now + Duration::days(100);
    let far_layer = LayerInput {
        layer_id: "far-l".to_string(),
        priority: 1,
        config: LayerConfig {
            start_date_time_of_layer: far_start,
            hand_off_time: far_start,
            rotation: RotationInterval::new(RotationUnit::Day, 1),
            restriction_times: RestrictionTimes {
                restriction_type: RestrictionType::Daily,
                day_restriction_times: Some(DailyRestriction {
                    start_time: WallClockTime {
                        hour: 9,
                        minute: 0,
                        second: 0,
                    },
                    end_time: WallClockTime {
                        hour: 17,
                        minute: 0,
                        second: 0,
                    },
                }),
                weekly_restriction_times: Vec::new(),
            },
            timezone: Some("UTC".to_string()),
        },
        users: vec![u1.clone()],
        holidays: Vec::new(),
    };
    let snap = ScheduleResolution::roster_snapshot(&[far_layer], &[], None, true, now);
    assert!(snap.current_user_id.is_none());

    // 6b. InMemoryIncidentsStore::set_ai_activity_extras (state/incidents_store.rs:291-295)!
    let tmp_inc = InMemoryIncidentsStore::default();
    tmp_inc.set_ai_activity_extras(&project_id, AiActivityStoreExtras::default());

    // 7. fire_drill.rs:663-671 — monitor alert step with NO alertSeverityId and NO default_alert_severity_id!
    let mon = MonitorSummary {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.clone(),
        name: "API Mon".to_string(),
        monitor_type: "Website".to_string(),
        status_page_ids: Vec::new(),
        on_call_policy_ids: Vec::new(),
        default_severity_id: None,
        monitor_group_ids: Vec::new(),
        monitor_steps: Some(json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [{
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": "crit-a",
                                        "name": "Alert Crit",
                                        "isEnabled": true,
                                        "createAlerts": true,
                                        "alerts": [{
                                            "id": "a1",
                                            "title": "",
                                            "onCallPolicyIds": []
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }]
            }
        })),
    };
    let inc_sev_id = Uuid::new_v4().to_string();
    let mut alert_sev_names = HashMap::new();
    alert_sev_names.insert(inc_sev_id.clone(), "Fallback Sev".to_string());
    let empty_names = HashMap::new();
    let empty_rules = Vec::new();
    let ctx = MonitorWhoIsToldContext {
        incident_severity_names: &empty_names,
        alert_severity_names: &alert_sev_names,
        default_incident_severity_id: Some(&inc_sev_id),
        default_alert_severity_id: None,
        policy_names: &empty_names,
        can_read_policies: true,
        incident_on_call_rules: &empty_rules,
        alert_on_call_rules: &empty_rules,
    };
    let res = build_who_is_told_from_monitor(&mon, &ctx);
    assert!(!res.criteria.is_empty());

    // 8. paging_feed/run_text.rs:479-485 — direct_page_status_markdown with exact RUN_EVERYBODY_PASSED_ON_MESSAGE!
    let alice_md = FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text("Alice")]);
    for (status, msg) in [
        (RUN_SCHEDULED, ""),
        (RUN_STARTED, ""),
        (RUN_EXECUTING, "paging now"),
        (RUN_COMPLETED, RUN_WENT_THROUGH_EVERY_RULE_MESSAGE),
        (RUN_COMPLETED, RUN_EVERYBODY_PASSED_ON_MESSAGE),
        (
            RUN_COMPLETED,
            "Execution completed because the incident was resolved.",
        ),
        (RUN_COMPLETED, "Custom stop reason"),
        (RUN_COMPLETED_NO_ONE_NOTIFIED, "nobody reachable"),
        (RUN_ERROR, "boom"),
    ] {
        let out = direct_page_status_markdown(&DirectPageStatusFeedTextInput {
            pager: DirectPagePager {
                started_by_user: Some(alice_md.clone()),
                workflow_name: None,
            },
            status: status.to_string(),
            status_message: Some(msg.to_string()),
        });
        assert!(!out.is_empty() || status == RUN_COMPLETED_NO_ONE_NOTIFIED);
    }

    Ok(())
}

#[tokio::test]
async fn wave13_oncall_and_incidents_api_routes_and_link_pages() -> TestResult {
    enable_tracing();
    let now = Utc::now();
    let project_id = Uuid::new_v4().to_string();
    let u1 = Uuid::new_v4().to_string();
    let u2 = Uuid::new_v4().to_string();
    let outsider = Uuid::new_v4().to_string();
    let policy_id = Uuid::new_v4().to_string();
    let rule_id = Uuid::new_v4().to_string();
    let sched_id = Uuid::new_v4().to_string();

    let inc_store = Arc::new(InMemoryIncidentsStore::default());
    let oc_store = Arc::new(InMemoryOnCallStore::default());
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));

    oc_store.add_project_member(&project_id, &u1);
    oc_store.add_project_member(&project_id, &u2);
    oc_store.set_accepted_project_members(&project_id, &[&u1, &u2]);
    oc_store
        .upsert_policy(OnCallPolicyRecord {
            id: policy_id.clone(),
            project_id: project_id.clone(),
            name: "Override Pol".to_string(),
            repeat_policy_if_no_one_acknowledges: false,
            repeat_policy_if_no_one_acknowledges_no_of_times: 0,
            owner_team_ids: Vec::new(),
        })
        .await?;
    oc_store
        .upsert_schedule(OnCallScheduleRecord {
            id: sched_id.clone(),
            project_id: project_id.clone(),
            name: "Main Sched".to_string(),
            timezone: Some("UTC".to_string()),
            layers: vec![StoredScheduleLayer {
                id: Uuid::new_v4().to_string(),
                name: "L1".to_string(),
                order: 1,
                config: LayerConfig {
                    start_date_time_of_layer: now - Duration::days(2),
                    hand_off_time: now - Duration::days(2),
                    rotation: RotationInterval::new(RotationUnit::Day, 7),
                    restriction_times: RestrictionTimes::default(),
                    timezone: Some("UTC".to_string()),
                },
                layer_users: vec![StoredScheduleLayerUser {
                    id: Uuid::new_v4().to_string(),
                    user_id: u2.clone(),
                    order: 1,
                }],
                holiday_calendar_id: None,
            }],
            ..OnCallScheduleRecord::default()
        })
        .await?;
    oc_store
        .upsert_escalation_rule(make_rule(
            rule_id.clone(),
            project_id.clone(),
            policy_id.clone(),
            "Sched Rule",
            1,
            Vec::new(),
            vec![sched_id.clone()],
        ))
        .await?;
    // Policy-scoped override putting u1 on duty in place of u2 -> hits oncall_api/mod.rs:555-569!
    oc_store
        .upsert_override(StoredUserOverride {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            record: UserOverrideRecord {
                override_user_id: u2.clone(),
                route_alerts_to_user_id: Some(u1.clone()),
                on_call_duty_policy_id: Some(policy_id.clone()),
                starts_at: now - Duration::hours(1),
                ends_at: now + Duration::hours(4),
            },
        })
        .await?;

    oc_store
        .upsert_user_readiness(UserReadinessProfile {
            user_id: u1.clone(),
            project_id: project_id.clone(),
            user_name: "Alice".to_string(),
            user_email: "alice@example.test".to_string(),
            methods: vec![ReadinessMethodRecord {
                method_id: Uuid::new_v4().to_string(),
                method_type: "Email".to_string(),
                is_verified: false,
                masked_identifier: "a***@example.test".to_string(),
                is_added_by_admin: false,
                is_usable_unverified: false,
                is_undelivered: false,
            }],
            ..UserReadinessProfile::default()
        })
        .await?;

    // Seed Incident + failed WhoWasToldEntry for unpaged user -> incidents_api/who_was_told.rs:543-556!
    let inc_id = Uuid::new_v4().to_string();
    inc_store
        .upsert_incident(IncidentRecord {
            id: inc_id.clone(),
            project_id: project_id.clone(),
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
            monitor_ids: Vec::new(),
            label_ids: Vec::new(),
            service_ids: Vec::new(),
            status_page_ids: Vec::new(),
            status_pages_notified_on_creation: Vec::new(),
            privacy: PrivacyScope::default(),
            is_visible_on_status_page: true,
        })
        .await?;
    inc_store
        .add_who_was_told(WhoWasToldEntry {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            record_kind: "incident".to_string(),
            record_id: inc_id.clone(),
            channel: "Email".to_string(),
            recipient_label: "outsider@example.test".to_string(),
            status: "Error".to_string(),
            sent_at: now,
            restricted: false,
            user_id: Some(outsider.clone()),
            user_name: None,
            status_message: Some("bounced".to_string()),
            error_code: None,
            workspace_type: None,
            channel_id: None,
            channel_name: None,
            address: None,
            is_on_call_page: false,
        })
        .await?;

    // Test page execution log -> hits oncall_api/test_page.rs:1187-1193 AND link_pages.rs:994-1012!
    let ack_exec_id = Uuid::new_v4().to_string();
    let mut ack_log = make_exec_log(
        ack_exec_id.clone(),
        project_id.clone(),
        policy_id.clone(),
        OnCallDutyPolicyStatus::ExecutionCompleted,
        now - Duration::seconds(30),
    );
    ack_log.is_test_page = true;
    ack_log.acknowledged_by_user_id = Some(u1.clone());
    ack_log.acknowledged_at = Some(now);
    oc_store.upsert_execution_log(ack_log).await?;

    let test_open_exec_id = Uuid::new_v4().to_string();
    let mut test_open_log = make_exec_log(
        test_open_exec_id.clone(),
        project_id.clone(),
        policy_id.clone(),
        OnCallDutyPolicyStatus::Executing,
        now - Duration::seconds(10),
    );
    test_open_log.is_test_page = true;
    oc_store.upsert_execution_log(test_open_log).await?;

    let tl_open_test_id = Uuid::new_v4().to_string();
    oc_store
        .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
            id: tl_open_test_id.clone(),
            project_id: project_id.clone(),
            execution_log_id: test_open_exec_id.clone(),
            user_on_call_log_id: Uuid::new_v4().to_string(),
            user_id: u1.clone(),
            channel: "Email".to_string(),
            status: "Sent".to_string(),
            status_message: "Sent".to_string(),
            is_observer: false,
            acknowledged_at: None,
            created_at: now,
        })
        .await?;
    let tl_missing_exec_id = Uuid::new_v4().to_string();
    oc_store
        .upsert_user_on_call_log_timeline(UserOnCallLogTimelineRecord {
            id: tl_missing_exec_id.clone(),
            project_id: project_id.clone(),
            execution_log_id: Uuid::new_v4().to_string(),
            user_on_call_log_id: Uuid::new_v4().to_string(),
            user_id: u1.clone(),
            channel: "Email".to_string(),
            status: "Acknowledged".to_string(),
            status_message: "Acked".to_string(),
            is_observer: false,
            acknowledged_at: Some(now),
            created_at: now,
        })
        .await?;

    auth.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        is_blocked: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        u1.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        u1.clone(),
        project_id.clone(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("ProjectOwner"),
                UserPermission::allow("ProjectUser"),
                UserPermission::allow("OnCallAdmin"),
                UserPermission::allow("IncidentAdmin"),
                UserPermission::allow("ReadIncident"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let u1_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: u1.clone(),
        session_id: None,
        is_master_admin: false,
        exp: Some((now + Duration::hours(1)).timestamp()),
    })?;
    let admin_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: u2.clone(),
        session_id: None,
        is_master_admin: true,
        exp: Some((now + Duration::hours(1)).timestamp()),
    })?;

    let disp = Arc::new(RecordingNotificationDispatcher::default());
    disp.set_reminder_failure(&u1, true);
    let state = IncidentsDomainState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&inc_store) as Arc<dyn IncidentsStore>,
        Arc::clone(&oc_store) as Arc<dyn OnCallStore>,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        disp,
        SECRET,
        Arc::new(ManualClock::new(now)),
        IncidentsSharedParts::in_process(),
    );
    let app = crate::build_router(Arc::clone(&state));

    // 1. current-on-duty-escalation-policies for u1 (policy-scoped schedule override -> oncall_api/mod.rs:555-569)!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/on-call-duty-policy/current-on-duty-escalation-policies")
                .header(HEADER_PROJECT_ID, &project_id)
                .header("authorization", format!("Bearer {u1_tok}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert!(
        !body
            .get("escalationRulesBySchedule")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty),
        "body={body}"
    );

    // 2. current-on-duty-escalation-policies multi-tenant as master admin with empty permissions (oncall_api/mod.rs:428-435)!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/on-call-duty-policy/current-on-duty-escalation-policies")
                .header("is-multi-tenant-query", "true")
                .header("authorization", format!("Bearer {admin_tok}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    oc_store
        .set_default_paging_ladder(
            &project_id,
            vec![PagingLadderStep {
                start_after_minutes: 0,
                method_type: "Email".to_string(),
                method_id: None,
            }],
        )
        .await?;

    // 3. paging-ladder/apply-default for [u1, outsider] (outsider not in project_members -> keypad_ladder_holidays.rs:292-301)!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/paging-ladder/apply-default")
                .header(HEADER_PROJECT_ID, &project_id)
                .header("authorization", format!("Bearer {u1_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "userIds": [u1, outsider]
                    })
                    .to_string(),
                ))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let ladder_body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert_eq!(
        ladder_body["results"][1]["outcome"].as_str(),
        Some("Failed")
    );

    // 4. send-setup-reminder with failing reminder -> pass_on_readiness.rs:674-680!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/on-call-readiness/send-setup-reminder")
                .header(HEADER_PROJECT_ID, &project_id)
                .header("authorization", format!("Bearer {u1_tok}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "userIds": [u1] }).to_string()))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let rem_body: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert_eq!(rem_body["failedCount"].as_u64(), Some(1));

    // 5. on-call-test-page/result/{ack_exec_id} -> test_page.rs:1187-1193!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/on-call-test-page/result/{ack_exec_id}"))
                .header(HEADER_PROJECT_ID, &project_id)
                .header("authorization", format!("Bearer {u1_tok}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 6. incidents_api/who_was_told.rs:543-556 (unpaged user with failed notification)!
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/who-was-told/incident/{inc_id}"))
                .header(HEADER_PROJECT_ID, &project_id)
                .header("authorization", format!("Bearer {u1_tok}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let wwt: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 65536).await?)?;
    assert!(!wwt["people"].as_array().is_none_or(Vec::is_empty));

    // 7. link_pages::handle_acknowledge_post:
    //    (a) first press on open test page -> claimed=true + is_test_page=true -> notify_test_page_acknowledged!
    //    (b) second press -> claimed=false + Some(existing) -> L1002-1007!
    //    (c) press on already-acked item with missing execution log -> L1008-1012!
    let ack_tok = sign_page_link_token(SECRET, &tl_open_test_id, now).ok_or("ack tok")?;
    let mut form = HashMap::new();
    form.insert(PAGE_LINK_TOKEN_PARAM.to_string(), ack_tok);
    let mut headers = HeaderMap::new();
    headers.insert("accept", "application/json".parse()?);
    let ack_resp1 = handle_acknowledge_post(&state, &tl_open_test_id, &headers, &form).await?;
    assert_eq!(ack_resp1.status(), StatusCode::OK);
    let ack_resp2 = handle_acknowledge_post(&state, &tl_open_test_id, &headers, &form).await?;
    assert_eq!(ack_resp2.status(), StatusCode::OK);

    let miss_tok = sign_page_link_token(SECRET, &tl_missing_exec_id, now).ok_or("miss tok")?;
    let mut form2 = HashMap::new();
    form2.insert(PAGE_LINK_TOKEN_PARAM.to_string(), miss_tok);
    let _ = handle_acknowledge_post(&state, &tl_missing_exec_id, &headers, &form2).await;

    // 8. incidents_api/mod.rs:394-401 — owner-rule preview without PG pool & with invalid tenant UUID!
    for tid in ["not-a-uuid", project_id.as_str()] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/incident-owner-rule/preview")
                    .header(HEADER_PROJECT_ID, tid)
                    .header("authorization", format!("Bearer {u1_tok}"))
                    .header("content-type", "application/json")
                    .body(Body::from(json!({}).to_string()))?,
            )
            .await?;
        assert!(resp.status().is_client_error() || resp.status().is_server_error());
    }

    Ok(())
}

#[test]
fn wave16_setup_health_overlapping_on_call_hours_join_windows_unit() {
    enable_tracing();
    let base = Utc
        .with_ymd_and_hms(2026, 6, 15, 8, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let hours = vec![
        (base, base + Duration::hours(2)),
        // Overlapping window that extends past the first -> hits join_windows extension
        (base + Duration::hours(1), base + Duration::hours(4)),
        // Nested window completely inside -> hits join_windows continue without extending
        (base + Duration::hours(2), base + Duration::hours(3)),
        // Separate later window
        (base + Duration::hours(6), base + Duration::hours(8)),
    ];
    let shifts = vec![
        Shift {
            user_id: Uuid::new_v4().to_string(),
            start: base,
            end: base + Duration::hours(3),
        },
        Shift {
            user_id: Uuid::new_v4().to_string(),
            start: base + Duration::hours(7),
            end: base + Duration::hours(8),
        },
    ];
    let (status, gaps) = coverage_state(
        1,
        1,
        &shifts,
        base + Duration::minutes(30),
        base + Duration::hours(9),
        Some(&hours),
    );
    assert_eq!(status, CoverageStatus::Covered);
    assert!(!gaps.is_empty());
}
