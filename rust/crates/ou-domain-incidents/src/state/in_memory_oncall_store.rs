//! In-memory test implementation of [`OnCallStore`].

use super::*;
use crate::escalation::{
    ExecutionLogRecord, UserNotificationExecutionStatus, UserOnCallLogRecord,
    PASSED_ON_FROM_MESSAGE, PASSED_ON_STATUS_MESSAGE, PASS_ON_MOVES_ON_FROM,
};
use crate::paging_feed::text::{STEP_ACKNOWLEDGED, STEP_ERROR, STEP_PASSED_ON, STEP_SKIPPED};
use parking_lot::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The words of a page's status, as Node writes it in `status` (and in `statusMessage`
/// where the page has none of its own).
fn page_status_text(status: UserNotificationExecutionStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|text| text.as_str().map(str::to_string))
        .unwrap_or_default()
}

impl UserOnCallLogRecord {
    /// Whether it is a page of `user_id` in `run`, or in any run about the record `run` pages
    /// about.
    fn is_of_person_in(&self, run: &ExecutionLogRecord, user_id: &str) -> bool {
        self.user_id.eq_ignore_ascii_case(user_id)
            && (self.execution_log_id.eq_ignore_ascii_case(&run.id)
                || (!run.is_test_page
                    && self.record_kind == run.record_kind
                    && self.record_id.eq_ignore_ascii_case(&run.record_id)))
    }
}

/// Who acknowledged each record by answering a page about it.
type AcknowledgedRecordMap = HashMap<(crate::escalation::TriggeredRecordKind, String), String>;

/// Thread-safe in-memory test implementation of `OnCallStore` (production servers use
/// PostgreSQL stores).
#[derive(Debug, Default)]
pub struct InMemoryOnCallStore {
    policies: RwLock<HashMap<String, OnCallPolicyRecord>>,
    rules: RwLock<HashMap<String, Vec<EscalationRuleRecord>>>,
    schedules: RwLock<HashMap<String, OnCallScheduleRecord>>,
    /// Overrides by id, each with its place in the order they were added - the
    /// `createdAt` Node lists them by - which a change to one keeps.
    overrides: RwLock<HashMap<String, (usize, StoredUserOverride)>>,
    time_logs: RwLock<HashMap<String, OnCallTimeLogRecord>>,
    teams: RwLock<HashMap<String, TeamRecord>>,
    readiness: RwLock<HashMap<(String, String), UserReadinessProfile>>,
    default_ladders: RwLock<HashMap<String, Vec<PagingLadderStep>>>,
    user_ladders: RwLock<HashMap<(String, String), Vec<PagingLadderStep>>>,
    holiday_calendars: RwLock<HashMap<String, HolidayCalendarRecord>>,
    on_call_rules: RwLock<HashMap<(OnCallRuleKind, String), OnCallRuleRecord>>,
    fire_drills: RwLock<Vec<FireDrillRecord>>,
    execution_logs: RwLock<HashMap<String, crate::escalation::ExecutionLogRecord>>,
    execution_timelines: RwLock<Vec<crate::escalation::ExecutionLogTimelineRecord>>,
    user_on_call_logs: RwLock<HashMap<String, crate::escalation::UserOnCallLogRecord>>,
    user_on_call_timelines: RwLock<HashMap<String, crate::escalation::UserOnCallLogTimelineRecord>>,
    /// The members of each project, by project id.
    project_members: RwLock<HashMap<String, HashSet<String>>>,
    /// Accepted project members (when explicitly configured in tests to enforce `#14414` Finding 4).
    accepted_project_members: RwLock<HashMap<String, HashSet<String>>>,
    /// User profiles keyed by lowercased user UUID (for `#14397` / `#14416`).
    user_profiles: RwLock<HashMap<String, UserProfileSummary>>,
    /// Records whose `firstPagedAt` was recorded (for `#14414` Finding 4 tests).
    first_paged_at:
        RwLock<HashMap<(crate::escalation::TriggeredRecordKind, String), DateTime<Utc>>>,
    mutation_epoch: AtomicU64,
    /// Execution logs whose ack timeout clock was started (for `#14414` Finding 6 tests).
    ack_timeout_started_at: RwLock<HashMap<String, DateTime<Utc>>>,
    /// Triggered records acknowledged via page acknowledgement (for `#14415` Finding 6 tests).
    acknowledged_records: RwLock<AcknowledgedRecordMap>,
}

impl InMemoryOnCallStore {
    /// Creates an empty in-memory on-call store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every run it holds, the last started first: for a test that asks whether any started.
    pub fn runs(&self) -> Vec<crate::escalation::ExecutionLogRecord> {
        let mut runs: Vec<_> = self.execution_logs.read().values().cloned().collect();
        runs.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        runs
    }

    /// The pages `is_meant` finds, the first written first.
    fn pages(
        &self,
        is_meant: impl Fn(&crate::escalation::UserOnCallLogRecord) -> bool,
    ) -> Vec<crate::escalation::UserOnCallLogRecord> {
        let mut pages: Vec<_> = self
            .user_on_call_logs
            .read()
            .values()
            .filter(|page| is_meant(page))
            .cloned()
            .collect();
        pages.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        pages
    }

    /// Makes `user_id` a member of `project_id`, as a membership of one of its teams does.
    pub fn add_project_member(&self, project_id: &str, user_id: &str) {
        self.project_members
            .write()
            .entry(project_id.to_lowercase())
            .or_default()
            .insert(user_id.to_lowercase());
    }

    /// Configures the exact accepted project members for `project_id` in tests.
    pub fn set_accepted_project_members(&self, project_id: &str, user_ids: &[&str]) {
        let set: HashSet<String> = user_ids.iter().map(|u| u.to_lowercase()).collect();
        self.accepted_project_members
            .write()
            .insert(project_id.to_lowercase(), set);
    }

    /// `stored` as it is read: with whether its cover is no member of the project, where the
    /// project's members are set ([`Self::set_accepted_project_members`]).
    fn as_read(&self, mut stored: StoredUserOverride) -> StoredUserOverride {
        let members = self.accepted_project_members.read();
        let cover = stored.record.route_alerts_to_user_id.as_deref();
        stored.record.cover_is_no_member = members
            .get(&stored.project_id)
            .zip(cover)
            .is_some_and(|(members, cover)| !members.contains(cover));
        stored
    }

    /// Registers a user's profile (`name`, `email`, `profilePictureId`) in tests.
    pub fn set_user_profile(&self, profile: UserProfileSummary) {
        self.user_profiles
            .write()
            .insert(profile.id.to_lowercase(), profile);
    }

    /// Returns recorded `firstPagedAt` for `(kind, record_id)` in tests.
    pub fn get_first_paged_at(
        &self,
        kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Option<DateTime<Utc>> {
        self.first_paged_at
            .read()
            .get(&(kind, record_id.to_lowercase()))
            .copied()
    }

    /// Returns recorded `acknowledgementTimeoutStartedAt` for `execution_log_id` in tests.
    pub fn get_ack_timeout_started_at(&self, execution_log_id: &str) -> Option<DateTime<Utc>> {
        self.ack_timeout_started_at
            .read()
            .get(&execution_log_id.to_lowercase())
            .copied()
    }

    /// Who acknowledged `(kind, record_id)` by answering a page, if anybody did.
    pub fn get_acknowledged_record(
        &self,
        kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Option<String> {
        self.acknowledged_records
            .read()
            .get(&(kind, record_id.to_lowercase()))
            .cloned()
    }

    /// Writes on the line of its run that paged somebody with `page` how they answered it.
    fn write_answer_on_line(
        &self,
        page: &crate::escalation::UserOnCallLogRecord,
        status: &str,
        status_message: &str,
    ) {
        let run_id = page.execution_log_id.to_lowercase();
        let person = page.user_id.to_lowercase();
        let of = |id: &Option<String>| id.as_deref().map(str::to_lowercase);
        // The page names no line here: it is the last that paged them on the page's level.
        let mut lines = self.execution_timelines.write();
        let line = lines.iter_mut().rev().find(|line| {
            line.execution_log_id == run_id
                && line.status != STEP_SKIPPED
                && of(&line.alerted_user_id).as_deref() == Some(person.as_str())
                && of(&line.escalation_rule_id) == of(&page.escalation_rule_id)
        });
        let is_escalated = status == STEP_PASSED_ON;
        let Some(line) = line.filter(|line| {
            !(is_escalated && matches!(line.status.as_str(), STEP_ERROR | STEP_ACKNOWLEDGED))
        }) else {
            return;
        };
        line.status = status.to_string();
        line.status_message = status_message.to_string();
        drop(lines);
        // Who passed a page of a run on is read from its lines, as PostgreSQL's store reads it.
        if let Some(run) = self.execution_logs.write().get_mut(&run_id) {
            run.passed_on_user_ids.retain(|user| *user != person);
            if is_escalated {
                run.passed_on_user_ids.push(person);
            }
        }
    }
}

#[async_trait]
impl OnCallStore for InMemoryOnCallStore {
    async fn get_policy(&self, policy_id: &str) -> Result<Option<OnCallPolicyRecord>, DomainError> {
        Ok(self.policies.read().get(&policy_id.to_lowercase()).cloned())
    }

    async fn list_policies(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallPolicyRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallPolicyRecord> = self
            .policies
            .read()
            .values()
            .filter(|p| p.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_policy(&self, mut policy: OnCallPolicyRecord) -> Result<(), DomainError> {
        policy.id = policy.id.to_lowercase();
        policy.project_id = policy.project_id.to_lowercase();
        self.policies.write().insert(policy.id.clone(), policy);
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch.load(Ordering::Relaxed)
    }

    async fn list_escalation_rules(
        &self,
        policy_id: &str,
    ) -> Result<Vec<EscalationRuleRecord>, DomainError> {
        let mut rules = self
            .rules
            .read()
            .get(&policy_id.to_lowercase())
            .cloned()
            .unwrap_or_default();
        rules.sort_by(|a, b| a.order.cmp(&b.order).then(a.id.cmp(&b.id)));
        Ok(rules)
    }

    async fn upsert_escalation_rule(
        &self,
        mut rule: EscalationRuleRecord,
    ) -> Result<(), DomainError> {
        rule.id = rule.id.to_lowercase();
        rule.project_id = rule.project_id.to_lowercase();
        rule.on_call_duty_policy_id = rule.on_call_duty_policy_id.to_lowercase();
        let mut guard = self.rules.write();
        let list = guard
            .entry(rule.on_call_duty_policy_id.clone())
            .or_default();
        if let Some(existing) = list.iter_mut().find(|r| r.id == rule.id) {
            *existing = rule;
        } else {
            list.push(rule);
        }
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn delete_escalation_rule(
        &self,
        policy_id: &str,
        rule_id: &str,
    ) -> Result<bool, DomainError> {
        let mut guard = self.rules.write();
        let Some(list) = guard.get_mut(&policy_id.to_lowercase()) else {
            return Ok(false);
        };
        let target = rule_id.to_lowercase();
        let before = list.len();
        list.retain(|r| r.id != target);
        let removed = list.len() < before;
        drop(guard);
        if removed {
            // Mirror Postgres's `ON DELETE SET NULL` foreign key on
            // `OnCallDutyPolicyExecutionLog.lastExecutedEscalationRuleId`.
            let mut logs = self.execution_logs.write();
            for log in logs.values_mut() {
                if log
                    .last_executed_escalation_rule_id
                    .as_deref()
                    .is_some_and(|id| id.eq_ignore_ascii_case(&target))
                {
                    log.last_executed_escalation_rule_id = None;
                }
            }
            self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        }
        Ok(removed)
    }

    async fn get_schedule(
        &self,
        schedule_id: &str,
    ) -> Result<Option<OnCallScheduleRecord>, DomainError> {
        Ok(self
            .schedules
            .read()
            .get(&schedule_id.to_lowercase())
            .cloned())
    }

    async fn list_schedules(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallScheduleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallScheduleRecord> = self
            .schedules
            .read()
            .values()
            .filter(|s| s.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn upsert_schedule(&self, mut schedule: OnCallScheduleRecord) -> Result<(), DomainError> {
        schedule.id = schedule.id.to_lowercase();
        schedule.project_id = schedule.project_id.to_lowercase();
        self.schedules.write().insert(schedule.id.clone(), schedule);
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn compare_and_save_schedule_layers(
        &self,
        schedule_id: &str,
        expected_version: &str,
        new_layers: Vec<StoredScheduleLayer>,
    ) -> Result<ScheduleLayersState, DomainError> {
        let mut schedules = self.schedules.write();
        let sched = schedules
            .get_mut(&schedule_id.to_lowercase())
            .ok_or_else(|| DomainError::NotFound("On-call schedule not found.".to_string()))?;
        let current_state = schedule_layers_state_of(sched);
        let current_version =
            crate::schedule_math::ScheduleLayersSaveUtil::get_version(&current_state);
        if current_version != expected_version {
            return Err(DomainError::Conflict(
                SCHEDULE_LAYERS_CONFLICT_MESSAGE.to_string(),
            ));
        }
        sched.layers = new_layers;
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(schedule_layers_state_of(sched))
    }

    async fn refresh_schedule_roster_and_bump_version(
        &self,
        schedule_id: &str,
        current_user_id: Option<String>,
        next_user_id: Option<String>,
        _roster_start_at: Option<DateTime<Utc>>,
        _roster_handoff_at: Option<DateTime<Utc>>,
        roster_off_hours_until: Option<DateTime<Utc>>,
    ) -> Result<(), DomainError> {
        if let Some(sched) = self.schedules.write().get_mut(&schedule_id.to_lowercase()) {
            sched.current_user_id_on_roster = current_user_id.map(|s| s.to_lowercase());
            sched.next_user_id_on_roster = next_user_id.map(|s| s.to_lowercase());
            sched.roster_off_hours_until = roster_off_hours_until;
            sched.shift_config_version += 1;
        }
        Ok(())
    }

    async fn find_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashSet<String>, DomainError> {
        let members = self.project_members.read();
        let project = members.get(&project_id.to_lowercase());
        Ok(user_ids
            .iter()
            .map(|user_id| user_id.to_lowercase())
            .filter(|user_id| project.is_some_and(|members| members.contains(user_id)))
            .collect())
    }

    async fn list_overrides(
        &self,
        project_id: &str,
    ) -> Result<Vec<StoredUserOverride>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<(usize, StoredUserOverride)> = self
            .overrides
            .read()
            .values()
            .filter(|(_, o)| o.project_id == pid)
            .cloned()
            .collect();
        // As loadOverridesForProjects sorts them: by start, then the one added first.
        out.sort_by(|(a_added, a), (b_added, b)| {
            a.record
                .starts_at
                .cmp(&b.record.starts_at)
                .then(a_added.cmp(b_added))
        });
        Ok(out.into_iter().map(|(_, o)| self.as_read(o)).collect())
    }

    async fn get_override(
        &self,
        override_id: &str,
    ) -> Result<Option<StoredUserOverride>, DomainError> {
        Ok(self
            .overrides
            .read()
            .get(&override_id.to_lowercase())
            .map(|(_, o)| self.as_read(o.clone())))
    }

    async fn upsert_override(&self, mut ov: StoredUserOverride) -> Result<(), DomainError> {
        ov.id = ov.id.to_lowercase();
        ov.project_id = ov.project_id.to_lowercase();
        ov.record.override_user_id = ov.record.override_user_id.to_lowercase();
        ov.record.route_alerts_to_user_id = ov
            .record
            .route_alerts_to_user_id
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty());
        ov.record.on_call_duty_policy_id = ov
            .record
            .on_call_duty_policy_id
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty());
        ov.record.on_call_duty_policy_schedule_id = ov
            .record
            .on_call_duty_policy_schedule_id
            .map(|s| s.to_lowercase())
            .filter(|s| !s.is_empty());
        let mut guard = self.overrides.write();
        let added = guard.get(&ov.id).map_or(guard.len(), |(added, _)| *added);
        guard.insert(ov.id.clone(), (added, ov));
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn list_time_logs(
        &self,
        project_id: &str,
    ) -> Result<Vec<OnCallTimeLogRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .time_logs
            .read()
            .values()
            .filter(|l| l.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_time_log(&self, mut log: OnCallTimeLogRecord) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        log.user_id = log.user_id.to_lowercase();
        self.time_logs.write().insert(log.id.clone(), log);
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        Ok(self.teams.read().get(&team_id.to_lowercase()).cloned())
    }

    async fn list_teams(&self, project_id: &str) -> Result<Vec<TeamRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .teams
            .read()
            .values()
            .filter(|t| t.project_id == pid)
            .cloned()
            .collect())
    }

    async fn upsert_team(&self, mut team: TeamRecord) -> Result<(), DomainError> {
        team.id = team.id.to_lowercase();
        team.project_id = team.project_id.to_lowercase();
        team.member_user_ids = team
            .member_user_ids
            .into_iter()
            .map(|u| u.to_lowercase())
            .collect();
        self.teams.write().insert(team.id.clone(), team);
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn get_user_readiness(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        Ok(self
            .readiness
            .read()
            .get(&(project_id.to_lowercase(), user_id.to_lowercase()))
            .cloned())
    }

    async fn list_user_readiness(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        let pid = project_id.to_lowercase();
        Ok(self
            .readiness
            .read()
            .iter()
            .filter(|((p, _), _)| *p == pid)
            .map(|(_, v)| v.clone())
            .collect())
    }

    async fn upsert_user_readiness(
        &self,
        mut profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        profile.project_id = profile.project_id.to_lowercase();
        profile.user_id = profile.user_id.to_lowercase();
        self.readiness.write().insert(
            (profile.project_id.clone(), profile.user_id.clone()),
            profile,
        );
        Ok(())
    }

    async fn get_default_paging_ladder(
        &self,
        project_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        Ok(self
            .default_ladders
            .read()
            .get(&project_id.to_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn set_default_paging_ladder(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.default_ladders
            .write()
            .insert(project_id.to_lowercase(), steps);
        Ok(())
    }

    async fn get_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<PagingLadderStep>, DomainError> {
        Ok(self
            .user_ladders
            .read()
            .get(&(project_id.to_lowercase(), user_id.to_lowercase()))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_user_paging_ladder(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        self.user_ladders
            .write()
            .insert((project_id.to_lowercase(), user_id.to_lowercase()), steps);
        Ok(())
    }

    async fn upsert_on_call_rule(&self, mut rule: OnCallRuleRecord) -> Result<(), DomainError> {
        rule.id = rule.id.to_lowercase();
        rule.project_id = rule.project_id.to_lowercase();
        rule.working_hours_holiday_calendar_id = rule
            .working_hours_holiday_calendar_id
            .map(|id| id.to_lowercase());
        rule.on_call_duty_policy_ids = rule
            .on_call_duty_policy_ids
            .into_iter()
            .map(|id| id.to_lowercase())
            .collect();
        self.on_call_rules
            .write()
            .insert((rule.kind, rule.id.clone()), rule);
        Ok(())
    }

    async fn list_on_call_rules(
        &self,
        project_id: &str,
        kind: OnCallRuleKind,
    ) -> Result<Vec<OnCallRuleRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mut out: Vec<OnCallRuleRecord> = self
            .on_call_rules
            .read()
            .values()
            .filter(|r| r.kind == kind && r.project_id == pid)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    async fn get_holiday_calendar(
        &self,
        calendar_id: &str,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        Ok(self
            .holiday_calendars
            .read()
            .get(&calendar_id.to_lowercase())
            .cloned())
    }

    async fn upsert_holiday_calendar(
        &self,
        mut calendar: HolidayCalendarRecord,
    ) -> Result<(), DomainError> {
        calendar.id = calendar.id.to_lowercase();
        calendar.project_id = calendar.project_id.to_lowercase();
        self.holiday_calendars
            .write()
            .insert(calendar.id.clone(), calendar);
        self.mutation_epoch.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn claim_holiday_calendar(
        &self,
        calendar_id: &str,
        at: DateTime<Utc>,
    ) -> Result<Option<HolidayCalendarRecord>, DomainError> {
        let mut calendars = self.holiday_calendars.write();
        let calendar = calendars.get_mut(&calendar_id.to_lowercase());
        Ok(calendar.and_then(|calendar| calendar.claim(at)))
    }

    async fn keep_holiday_calendar_read(
        &self,
        calendar: &HolidayCalendarRecord,
        read: HolidayCalendarRead,
    ) -> Result<bool, DomainError> {
        let mut calendars = self.holiday_calendars.write();
        let stored = calendars.get_mut(&calendar.id.to_lowercase());
        Ok(stored.is_some_and(|stored| stored.keep_read(calendar, read)))
    }

    async fn get_last_fire_drill(
        &self,
        project_id: &str,
        monitor_id: &str,
    ) -> Result<Option<FireDrillRecord>, DomainError> {
        let pid = project_id.to_lowercase();
        let mid = monitor_id.to_lowercase();
        Ok(self
            .fire_drills
            .read()
            .iter()
            .filter(|d| d.project_id == pid && d.monitor_id == mid)
            .max_by_key(|d| d.started_at)
            .cloned())
    }

    async fn add_fire_drill(&self, mut drill: FireDrillRecord) -> Result<(), DomainError> {
        drill.id = drill.id.to_lowercase();
        drill.project_id = drill.project_id.to_lowercase();
        drill.monitor_id = drill.monitor_id.to_lowercase();
        self.fire_drills.write().push(drill);
        Ok(())
    }

    async fn get_execution_log(
        &self,
        execution_log_id: &str,
    ) -> Result<Option<crate::escalation::ExecutionLogRecord>, DomainError> {
        Ok(self
            .execution_logs
            .read()
            .get(&execution_log_id.to_lowercase())
            .cloned())
    }

    async fn upsert_execution_log(
        &self,
        mut log: crate::escalation::ExecutionLogRecord,
    ) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        let mut guard = self.execution_logs.write();
        if let Some(existing) = guard.get(&log.id) {
            if existing.acknowledged_at.is_some() {
                log.status = existing.status;
                log.status_message = existing.status_message.clone();
                log.acknowledged_at = existing.acknowledged_at;
                log.acknowledged_by_user_id = existing.acknowledged_by_user_id.clone();
            }
        }
        guard.insert(log.id.clone(), log);
        Ok(())
    }

    async fn claim_waiting_execution(
        &self,
        execution_log_id: &str,
        now: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.status != crate::escalation::OnCallDutyPolicyStatus::Waiting
            || log.acknowledged_at.is_some()
            || log.wait_until.is_some_and(|until| now < until)
        {
            return Ok(false);
        }
        log.status = crate::escalation::OnCallDutyPolicyStatus::Executing;
        log.wait_until = Some(now);
        log.status_message = status_message.to_string();
        Ok(true)
    }

    async fn claim_escalation_advance(
        &self,
        execution_log_id: &str,
        expected_last_executed_at: Option<DateTime<Utc>>,
        new_last_executed_at: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.status != crate::escalation::OnCallDutyPolicyStatus::Executing {
            return Ok(false);
        }
        if log.last_escalation_rule_executed_at != expected_last_executed_at {
            return Ok(false);
        }
        log.last_escalation_rule_executed_at = Some(new_last_executed_at);
        Ok(true)
    }

    async fn give_back_escalation_advance(
        &self,
        execution_log_id: &str,
        claimed_at: DateTime<Utc>,
        previous_last_executed_at: Option<DateTime<Utc>>,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(log) = logs.get_mut(&execution_log_id.to_lowercase()) else {
            return Ok(false);
        };
        if log.last_escalation_rule_executed_at != Some(claimed_at) {
            return Ok(false);
        }
        log.last_escalation_rule_executed_at = previous_last_executed_at;
        Ok(true)
    }

    async fn write_run_progress(
        &self,
        log: &crate::escalation::ExecutionLogRecord,
        from: &crate::escalation::RunPlace,
    ) -> Result<bool, DomainError> {
        let mut logs = self.execution_logs.write();
        let Some(stored) = logs
            .get_mut(&log.id.to_lowercase())
            .filter(|stored| stored.place() == *from)
        else {
            return Ok(false);
        };
        stored.status = log.status;
        stored.status_message = log.status_message.clone();
        stored.last_executed_escalation_rule_order = log.last_executed_escalation_rule_order;
        stored.last_executed_escalation_rule_id = log.last_executed_escalation_rule_id.clone();
        stored.last_escalation_rule_executed_at = log.last_escalation_rule_executed_at;
        stored.execute_next_escalation_rule_in_minutes =
            log.execute_next_escalation_rule_in_minutes;
        stored.executed_policy_repeats = log.executed_policy_repeats;
        stored.wait_until = log.wait_until;
        Ok(true)
    }

    async fn add_execution_log_timeline(
        &self,
        mut row: crate::escalation::ExecutionLogTimelineRecord,
    ) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.execution_log_id = row.execution_log_id.to_lowercase();
        // Who passed a page of a run on is read from its lines, as PostgreSQL's store reads it.
        if let (Some(person), "Passed On") = (&row.alerted_user_id, row.status.as_str()) {
            if let Some(log) = self.execution_logs.write().get_mut(&row.execution_log_id) {
                let person = person.to_lowercase();
                if !log.passed_on_user_ids.contains(&person) {
                    log.passed_on_user_ids.push(person);
                }
            }
        }
        self.execution_timelines.write().push(row);
        Ok(())
    }

    async fn set_execution_log_timeline_status(
        &self,
        id: &str,
        status: &str,
        status_message: &str,
    ) -> Result<(), DomainError> {
        let id = id.to_lowercase();
        for row in
            self.execution_timelines.write().iter_mut().filter(|row| {
                row.id == id && matches!(row.status.as_str(), "Started" | "Executing")
            })
        {
            row.status = status.to_string();
            row.status_message = status_message.to_string();
        }
        Ok(())
    }

    async fn answer_line_of_page(
        &self,
        user_on_call_log_id: &str,
        status_message: &str,
        _answered_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let page_id = user_on_call_log_id.to_lowercase();
        let page = self.user_on_call_logs.read().get(&page_id).cloned();
        if let Some(page) = page {
            self.write_answer_on_line(&page, STEP_ACKNOWLEDGED, status_message);
        }
        Ok(())
    }

    async fn list_execution_log_timelines(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::ExecutionLogTimelineRecord>, DomainError> {
        let eid = execution_log_id.to_lowercase();
        Ok(self
            .execution_timelines
            .read()
            .iter()
            .filter(|t| t.execution_log_id == eid)
            .cloned()
            .collect())
    }

    async fn get_user_on_call_log(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self
            .user_on_call_logs
            .read()
            .get(&id.to_lowercase())
            .cloned())
    }

    async fn list_pages_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self.pages(|page| page.execution_log_id.eq_ignore_ascii_case(execution_log_id)))
    }

    async fn list_pages_of_person(
        &self,
        run: &crate::escalation::ExecutionLogRecord,
        user_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self.pages(|page| page.is_of_person_in(run, user_id)))
    }

    async fn list_pages_of_person_about(
        &self,
        project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogRecord>, DomainError> {
        Ok(self.pages(|page| {
            page.project_id.eq_ignore_ascii_case(project_id)
                && page.record_kind == record_kind
                && page.record_id.eq_ignore_ascii_case(record_id)
                && page.user_id.eq_ignore_ascii_case(user_id)
        }))
    }

    async fn upsert_user_on_call_log(
        &self,
        mut log: crate::escalation::UserOnCallLogRecord,
    ) -> Result<(), DomainError> {
        log.id = log.id.to_lowercase();
        log.project_id = log.project_id.to_lowercase();
        log.user_id = log.user_id.to_lowercase();
        log.execution_log_id = log.execution_log_id.to_lowercase();
        // Stored as PostgreSQL keeps it: a page with no words of its own says its status.
        log.status_message = Some(
            log.status_message
                .unwrap_or_else(|| page_status_text(log.status)),
        );
        self.user_on_call_logs.write().insert(log.id.clone(), log);
        Ok(())
    }

    async fn get_user_on_call_log_timeline(
        &self,
        id: &str,
    ) -> Result<Option<crate::escalation::UserOnCallLogTimelineRecord>, DomainError> {
        Ok(self
            .user_on_call_timelines
            .read()
            .get(&id.to_lowercase())
            .cloned())
    }

    async fn list_notifications_of_run(
        &self,
        execution_log_id: &str,
    ) -> Result<Vec<crate::escalation::UserOnCallLogTimelineRecord>, DomainError> {
        Ok(self
            .user_on_call_timelines
            .read()
            .values()
            .filter(|sent| sent.execution_log_id.eq_ignore_ascii_case(execution_log_id))
            .cloned()
            .collect())
    }

    async fn upsert_user_on_call_log_timeline(
        &self,
        mut row: crate::escalation::UserOnCallLogTimelineRecord,
    ) -> Result<(), DomainError> {
        row.id = row.id.to_lowercase();
        row.project_id = row.project_id.to_lowercase();
        row.user_id = row.user_id.to_lowercase();
        row.execution_log_id = row.execution_log_id.to_lowercase();
        self.user_on_call_timelines
            .write()
            .insert(row.id.clone(), row);
        Ok(())
    }

    async fn claim_user_on_call_log_timeline_acknowledge(
        &self,
        id: &str,
        from_statuses: &[&str],
        acknowledged_at: DateTime<Utc>,
        status_message: &str,
    ) -> Result<bool, DomainError> {
        let mut timelines = self.user_on_call_timelines.write();
        let Some(row) = timelines.get_mut(&id.to_lowercase()) else {
            return Ok(false);
        };
        if !from_statuses.contains(&row.status.as_str()) {
            return Ok(false);
        }
        row.status = "Acknowledged".to_string();
        row.status_message = status_message.to_string();
        row.acknowledged_at = Some(acknowledged_at);
        Ok(true)
    }

    async fn pass_pages_on(
        &self,
        pages: Vec<crate::escalation::UserOnCallLogRecord>,
        from: Option<&str>,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        if let Some(from) = from.map(str::to_lowercase) {
            if let Some(notification) = self
                .user_on_call_timelines
                .write()
                .get_mut(&from)
                .filter(|row| PASS_ON_MOVES_ON_FROM.contains(&row.status.as_str()))
            {
                notification.status = STEP_PASSED_ON.to_string();
                notification.status_message = PASSED_ON_FROM_MESSAGE.to_string();
            }
        }
        for page in pages {
            self.write_answer_on_line(&page, STEP_PASSED_ON, PASSED_ON_STATUS_MESSAGE);
            self.upsert_user_on_call_log(crate::escalation::UserOnCallLogRecord {
                status: crate::escalation::UserNotificationExecutionStatus::PassedOn,
                status_message: Some(PASSED_ON_STATUS_MESSAGE.to_string()),
                updated_at: at,
                ..page
            })
            .await?;
        }
        Ok(())
    }

    async fn resolve_user_display_names(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, String>, DomainError> {
        let pid = project_id.to_lowercase();
        let accepted = self.accepted_project_members.read();
        let project_members = accepted.get(&pid);
        let readiness = self.readiness.read();
        let profiles = self.user_profiles.read();
        let mut out = HashMap::new();
        for uid in user_ids {
            let key = uid.to_lowercase();
            if let Some(members) = project_members {
                if !members.contains(&key) {
                    continue;
                }
            }
            if let Some(prof) = profiles.get(&key) {
                let display = prof
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        prof.email
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    });
                if let Some(d) = display {
                    out.insert(key, d.to_string());
                    continue;
                }
            }
            if let Some(prof) = readiness.get(&(pid.clone(), key.clone())) {
                let name = prof.user_name.trim();
                let display = if !name.is_empty() {
                    name
                } else {
                    prof.user_email.trim()
                };
                if !display.is_empty() {
                    out.insert(key, display.to_string());
                }
            }
        }
        Ok(out)
    }

    async fn read_people(
        &self,
        user_ids: &[String],
    ) -> Result<HashMap<String, PersonInWords>, DomainError> {
        let profiles = self.user_profiles.read();
        let readiness = self.readiness.read();
        let first_filled = |texts: [&str; 2]| {
            let mut filled = texts.into_iter().map(str::trim).filter(|t| !t.is_empty());
            filled.next().map(str::to_string)
        };
        let name_and_email_of = |id: &str| match profiles.get(id) {
            Some(profile) => [
                profile.name.clone().unwrap_or_default(),
                profile.email.clone().unwrap_or_default(),
            ],
            None => readiness
                .iter()
                .find(|((_, user_id), _)| user_id == id)
                .map(|(_, person)| [person.user_name.clone(), person.user_email.clone()])
                .unwrap_or_default(),
        };
        Ok(user_ids
            .iter()
            .map(|id| {
                let id = id.to_lowercase();
                let [name, email] = name_and_email_of(&id);
                let person = PersonInWords {
                    name: first_filled([&name, &email]),
                    email: first_filled([&email, ""]),
                    timezone: None,
                    clock_format: None,
                };
                (id, person)
            })
            .collect())
    }

    async fn resolve_user_profiles(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<HashMap<String, UserProfileSummary>, DomainError> {
        let pid = project_id.to_lowercase();
        let accepted = self.accepted_project_members.read();
        let project_members = accepted.get(&pid);
        let profiles = self.user_profiles.read();
        let readiness = self.readiness.read();
        let mut out = HashMap::new();
        for uid in user_ids {
            let key = uid.to_lowercase();
            if let Some(members) = project_members {
                if !members.contains(&key) {
                    continue;
                }
            }
            if let Some(prof) = profiles.get(&key) {
                out.insert(key, prof.clone());
                continue;
            }
            if let Some(r) = readiness.get(&(pid.clone(), key.clone())) {
                out.insert(
                    key.clone(),
                    UserProfileSummary {
                        id: key,
                        name: (!r.user_name.trim().is_empty()).then(|| r.user_name.clone()),
                        email: (!r.user_email.trim().is_empty()).then(|| r.user_email.clone()),
                        profile_picture_id: r.user_profile_picture_id.clone(),
                    },
                );
            }
        }
        Ok(out)
    }

    async fn find_accepted_project_member_ids(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Option<HashSet<String>>, DomainError> {
        let accepted = self.accepted_project_members.read();
        let Some(members) = accepted.get(&project_id.to_lowercase()) else {
            return Ok(None);
        };
        let filtered: HashSet<String> = user_ids
            .iter()
            .map(|u| u.to_lowercase())
            .filter(|u| members.contains(u))
            .collect();
        Ok(Some(filtered))
    }

    async fn acknowledge_triggered_record(
        &self,
        _project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        let mut acked = self.acknowledged_records.write();
        let key = (record_kind, record_id.to_lowercase());
        if acked.contains_key(&key) {
            return Ok(false);
        }
        acked.insert(key, user_id.to_lowercase());
        Ok(true)
    }

    async fn read_triggered_record_state(
        &self,
        _project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Result<RecordLifecycleState, DomainError> {
        let key = (record_kind, record_id.to_lowercase());
        Ok(if self.acknowledged_records.read().contains_key(&key) {
            RecordLifecycleState::Acknowledged
        } else {
            RecordLifecycleState::Open
        })
    }

    async fn was_triggered_record_taken_since(
        &self,
        project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        _since: DateTime<Utc>,
    ) -> Result<bool, DomainError> {
        let state = self.read_triggered_record_state(project_id, record_kind, record_id);
        Ok(state.await? != RecordLifecycleState::Open)
    }

    async fn read_acknowledger(
        &self,
        _project_id: &str,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
    ) -> Result<Option<String>, DomainError> {
        Ok(self.get_acknowledged_record(record_kind, record_id))
    }

    async fn start_ack_timeout_on_page_acknowledged(
        &self,
        execution_log_id: &str,
        acknowledged_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.ack_timeout_started_at
            .write()
            .insert(execution_log_id.to_lowercase(), acknowledged_at);
        Ok(())
    }

    async fn record_first_paged_at(
        &self,
        record_kind: crate::escalation::TriggeredRecordKind,
        record_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        self.first_paged_at
            .write()
            .entry((record_kind, record_id.to_lowercase()))
            .or_insert(at);
        Ok(())
    }

    async fn list_user_projects_with_on_call_policies(
        &self,
        user_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let uid = user_id.to_lowercase();
        let mut projects: HashSet<String> = HashSet::new();
        for (pid, members) in self.project_members.read().iter() {
            if members.contains(&uid) {
                projects.insert(pid.clone());
            }
        }
        for (pid, members) in self.accepted_project_members.read().iter() {
            if members.contains(&uid) {
                projects.insert(pid.clone());
            }
        }
        // Fallback: include any project that has policies referencing this user directly or via team/schedule.
        if projects.is_empty() {
            for pol in self.policies.read().values() {
                projects.insert(pol.project_id.clone());
            }
        }
        let mut out: Vec<String> = projects.into_iter().collect();
        out.sort();
        Ok(out)
    }
}
