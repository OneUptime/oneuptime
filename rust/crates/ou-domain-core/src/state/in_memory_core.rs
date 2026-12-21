//! In-memory `CoreStore` struct, test helpers, and Wave 1 store implementations.

use super::*;

#[derive(Debug, Default)]
pub(super) struct InMemoryData {
    pub(super) projects: HashMap<String, ProjectRecord>,
    pub(super) project_plan_limits: HashMap<String, ProjectPlanLimits>,
    pub(super) onboarding: HashMap<(String, String), MemberOnboardingState>,
    pub(super) teams: HashMap<String, TeamRecord>,
    pub(super) team_members: HashMap<String, TeamMemberRecord>,
    pub(super) users: HashMap<String, UserRecord>,
    pub(super) revoked_sessions: HashSet<String>,
    pub(super) api_keys: HashMap<String, ApiKeyRecord>,
    pub(super) api_key_allow_rows: HashMap<String, Vec<(String, Vec<String>)>>,
    pub(super) notification_channels:
        HashMap<(VerificationChannelKind, String), NotificationChannelRecord>,
    pub(super) telegram_channels: HashMap<String, TelegramChannelRecord>,
    pub(super) testable_channels: HashMap<(String, String), TestableChannelRecord>,
    pub(super) push_devices: HashMap<String, PushDeviceRecord>,
    pub(super) custom_notification_channels: Vec<CustomNotificationChannelRecord>,
    pub(super) files: HashMap<String, StoredFileRecord>,
    pub(super) custom_field_records: HashMap<(String, String, String), CustomFieldRecordEntry>,
    pub(super) custom_field_definitions: HashMap<(String, String), CustomFieldDefinitionEntry>,
    pub(super) global_config: GlobalConfigState,
    pub(super) domains: HashMap<String, DomainRecord>,
    pub(super) acme_challenges: HashMap<String, AcmeChallengeRecord>,
    pub(super) github_webhooks: Vec<(String, Value)>,
    pub(super) github_connect_states: HashMap<String, GitHubConnectStateRecord>,
    pub(super) github_code_repositories: Vec<GitHubCodeRepositoryRecord>,
    /// Registration tokens written by `save_registration_token` (`token -> (user_id, email, expires_at_ms)`).
    pub(super) registration_tokens: HashMap<String, (String, String, i64)>,
    /// Per-project routine email reductions (`(project_id, user_id)`).
    pub(super) reduced_routine_emails: HashSet<(String, String)>,
    /// Revoked all-session counts recorded per user (`user_id -> Vec<reason>`).
    pub(super) revoked_all_sessions: HashMap<String, Vec<String>>,
    pub(super) monitors: HashMap<String, MonitorRecord>,
    pub(super) monitor_timelines: HashMap<String, Vec<MonitorStatusTimelineRow>>,
    pub(super) monitor_statuses: HashMap<String, MonitorStatusRecord>,
    pub(super) monitor_templates: HashMap<String, MonitorTemplateRecord>,
    pub(super) monitor_template_changes: HashMap<String, MonitorTemplateChangeRecord>,
    pub(super) monitor_groups: HashMap<String, MonitorGroupRecord>,
    pub(super) auto_import_rules: HashMap<String, AutoImportRuleRecord>,
    pub(super) template_blocking_alert_policies: HashMap<String, Vec<String>>,
    pub(super) series_open_records: HashMap<(String, String), Vec<SeriesOpenRecord>>,
    pub(super) monitor_probe_telemetry: HashMap<String, MonitorProbeTelemetry>,
    pub(super) cloud_endpoint_suggestions: HashMap<String, Vec<CloudEndpointSuggestion>>,
    pub(super) probes: HashMap<String, ProbeRecord>,
    pub(super) global_runners: HashMap<String, GlobalRunnerRecord>,
    pub(super) welcome_checklist_goals: HashMap<String, Value>,
    pub(super) welcome_checklist_states: HashMap<String, Value>,
    pub(super) project_milestones: HashMap<String, Vec<String>>,
    pub(super) legacy_checklist_counts: HashMap<String, LegacyChecklistCounts>,
    pub(super) finished_tool_imports: HashSet<String>,
    pub(super) policies_paging_someone: HashSet<String>,
    pub(super) user_phone_or_app_reachable: HashMap<(String, String), bool>,
    pub(super) packet_captures: HashMap<String, PacketCaptureRecord>,
    pub(super) audit_logs: Vec<AuditLogEntry>,
    pub(super) audit_seq: u64,
    pub(super) network_devices: HashMap<String, NetworkDeviceRecord>,
    pub(super) network_sites: HashMap<String, NetworkSiteRecord>,
    pub(super) discovered_devices: HashMap<String, NetworkDiscoveredDeviceRecord>,
    pub(super) discovery_imports: HashMap<String, NetworkDiscoveryImportRecord>,
    pub(super) linked_appliances: HashMap<(String, String), String>,
    pub(super) hosts: HashMap<String, HostRecord>,
    pub(super) host_log_sessions: HashMap<String, HostLogSessionRecord>,
    pub(super) openstack_notices: HashMap<String, OpenStackNoticeRecord>,
    pub(super) cloud_connections: HashMap<String, CloudConnectionRecord>,
    pub(super) cloud_resource_metrics: HashMap<(String, String), Vec<String>>,
    pub(super) cloud_added_metrics: HashMap<String, Vec<CloudAddedMetric>>,
    pub(super) resource_ai_agents: HashMap<(String, String, String), ResourceAiAgentRecord>,
}

/// Thread-safe in-memory test implementation of `CoreStore` (production servers use
/// [`crate::pg_store::PgCoreStore`]).
#[derive(Debug, Default)]
pub struct InMemoryCoreStore {
    pub(super) inner: RwLock<InMemoryData>,
}

impl InMemoryCoreStore {
    /// Creates an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Seeds a project synchronously (convenient for test setup).
    pub fn insert_project(&self, project: ProjectRecord) {
        self.inner
            .write()
            .projects
            .insert(project.id.to_ascii_lowercase(), project);
    }

    /// Sets what the project `project_id`'s plan holds it to.
    pub fn set_project_plan_limits(&self, project_id: &str, limits: ProjectPlanLimits) {
        self.inner
            .write()
            .project_plan_limits
            .insert(project_id.to_ascii_lowercase(), limits);
    }

    /// Seeds a team synchronously.
    pub fn insert_team(&self, team: TeamRecord) {
        self.inner
            .write()
            .teams
            .insert(team.id.to_ascii_lowercase(), team);
    }

    /// Seeds a team member synchronously.
    pub fn insert_team_member(&self, member: TeamMemberRecord) {
        self.inner
            .write()
            .team_members
            .insert(member.id.to_ascii_lowercase(), member);
    }

    /// Seeds a user synchronously.
    pub fn insert_user(&self, user: UserRecord) {
        self.inner
            .write()
            .users
            .insert(user.id.to_ascii_lowercase(), user);
    }

    /// Whether the session `session_id` was ended.
    pub fn is_session_revoked(&self, session_id: &str) -> bool {
        self.inner
            .read()
            .revoked_sessions
            .contains(&session_id.to_ascii_lowercase())
    }

    /// Returns stored registration token entry `(user_id, email, expires_at_ms)` if present.
    pub fn registration_token(&self, token: &str) -> Option<(String, String, i64)> {
        self.inner.read().registration_tokens.get(token).cloned()
    }

    /// Returns whether routine emails were reduced for `(project_id, user_id)`.
    pub fn has_reduced_routine_emails(&self, project_id: &str, user_id: &str) -> bool {
        self.inner.read().reduced_routine_emails.contains(&(
            project_id.to_ascii_lowercase(),
            user_id.to_ascii_lowercase(),
        ))
    }

    /// Returns recorded `revoke_all_user_sessions` reasons for `user_id`.
    pub fn revoked_all_sessions_reasons(&self, user_id: &str) -> Vec<String> {
        self.inner
            .read()
            .revoked_all_sessions
            .get(&user_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default()
    }

    /// Seeds the server's settings synchronously.
    pub fn insert_global_config(&self, config: GlobalConfigState) {
        self.inner.write().global_config = config;
    }

    /// Seeds an API key synchronously.
    pub fn insert_api_key(&self, key: ApiKeyRecord) {
        self.inner
            .write()
            .api_keys
            .insert(key.id.to_ascii_lowercase(), key);
    }

    /// Gives the API key `api_key_id` an allow of `permission` at `labels` (none: the whole
    /// project), as its own permission or a custom role's copy would.
    pub fn insert_api_key_allow(&self, api_key_id: &str, permission: &str, labels: &[&str]) {
        self.inner
            .write()
            .api_key_allow_rows
            .entry(api_key_id.to_ascii_lowercase())
            .or_default()
            .push((
                permission.to_string(),
                labels
                    .iter()
                    .map(|label| label.to_ascii_lowercase())
                    .collect(),
            ));
    }

    /// Seeds a verifiable notification channel synchronously.
    pub fn insert_notification_channel(&self, record: NotificationChannelRecord) {
        self.inner
            .write()
            .notification_channels
            .insert((record.kind, record.id.to_ascii_lowercase()), record);
    }

    /// Seeds a Telegram channel synchronously.
    pub fn insert_telegram_channel(&self, record: TelegramChannelRecord) {
        self.inner
            .write()
            .telegram_channels
            .insert(record.id.to_ascii_lowercase(), record);
    }

    /// Seeds a testable channel (`slack`, `microsoft-teams`, `mattermost`, `webhook`) synchronously.
    pub fn insert_testable_channel(&self, record: TestableChannelRecord) {
        self.inner.write().testable_channels.insert(
            (
                record.kind.to_ascii_lowercase(),
                record.id.to_ascii_lowercase(),
            ),
            record,
        );
    }

    /// Seeds a custom notification channel synchronously.
    pub fn insert_custom_notification_channel(&self, record: CustomNotificationChannelRecord) {
        self.inner.write().custom_notification_channels.push(record);
    }

    /// Seeds a stored file synchronously.
    pub fn insert_file(&self, file: StoredFileRecord) {
        self.inner
            .write()
            .files
            .insert(file.id.to_ascii_lowercase(), file);
    }

    /// Seeds a custom field record synchronously.
    pub fn insert_custom_field_record(&self, entry: CustomFieldRecordEntry) {
        self.inner.write().custom_field_records.insert(
            (
                entry.project_id.to_ascii_lowercase(),
                entry.record_kind.to_ascii_lowercase(),
                entry.record_id.to_ascii_lowercase(),
            ),
            entry,
        );
    }

    /// Seeds a custom field definition synchronously.
    pub fn insert_custom_field_definition(&self, entry: CustomFieldDefinitionEntry) {
        self.inner.write().custom_field_definitions.insert(
            (
                entry.table_path.to_ascii_lowercase(),
                entry.id.to_ascii_lowercase(),
            ),
            entry,
        );
    }

    /// Seeds an apex domain synchronously.
    pub fn insert_domain(&self, domain: DomainRecord) {
        self.inner
            .write()
            .domains
            .insert(domain.id.to_ascii_lowercase(), domain);
    }

    /// Seeds an ACME challenge synchronously.
    pub fn insert_acme_challenge(&self, challenge: AcmeChallengeRecord) {
        self.inner
            .write()
            .acme_challenges
            .insert(challenge.token.clone(), challenge);
    }

    /// Seeds a monitor status synchronously.
    pub fn insert_monitor_status(&self, status: MonitorStatusRecord) {
        self.inner
            .write()
            .monitor_statuses
            .insert(status.id.to_ascii_lowercase(), status);
    }

    /// Seeds a monitor synchronously.
    pub fn insert_monitor(&self, monitor: MonitorRecord) {
        self.inner
            .write()
            .monitors
            .insert(monitor.id.to_ascii_lowercase(), monitor);
    }

    /// Seeds a monitor template synchronously.
    pub fn insert_monitor_template(&self, template: MonitorTemplateRecord) {
        self.inner
            .write()
            .monitor_templates
            .insert(template.id.to_ascii_lowercase(), template);
    }

    /// Seeds a monitor group synchronously.
    pub fn insert_monitor_group(&self, group: MonitorGroupRecord) {
        self.inner
            .write()
            .monitor_groups
            .insert(group.id.to_ascii_lowercase(), group);
    }

    /// Seeds a network device auto-import rule synchronously.
    pub fn insert_auto_import_rule(&self, rule: AutoImportRuleRecord) {
        self.inner
            .write()
            .auto_import_rules
            .insert(rule.id.to_ascii_lowercase(), rule);
    }

    /// Seeds alert policy names referencing a monitor template synchronously.
    pub fn set_template_blocking_alert_policies(&self, template_id: &str, names: Vec<String>) {
        self.inner
            .write()
            .template_blocking_alert_policies
            .insert(template_id.to_ascii_lowercase(), names);
    }

    /// Seeds open series records (`Incident` or `Alert`) for a monitor synchronously.
    pub fn set_series_open_records(
        &self,
        monitor_id: &str,
        kind: &str,
        records: Vec<SeriesOpenRecord>,
    ) {
        self.inner
            .write()
            .series_open_records
            .insert((monitor_id.to_ascii_lowercase(), kind.to_string()), records);
    }

    /// Seeds probe telemetry for a monitor synchronously.
    pub fn set_monitor_probe_telemetry(&self, telemetry: MonitorProbeTelemetry) {
        self.inner
            .write()
            .monitor_probe_telemetry
            .insert(telemetry.monitor_id.to_ascii_lowercase(), telemetry);
    }

    /// Seeds a global runner synchronously (for unit/integration tests).
    pub fn insert_global_runner(&self, runner: GlobalRunnerRecord) {
        self.inner
            .write()
            .global_runners
            .insert(runner.id.to_ascii_lowercase(), runner);
    }

    /// Seeds a project's raw `goals` and `welcomeChecklistState` JSONB values synchronously.
    pub fn set_project_welcome_checklist(
        &self,
        project_id: &str,
        goals: Option<Value>,
        state: Option<Value>,
    ) {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if let Some(g) = goals {
            inner.welcome_checklist_goals.insert(key.clone(), g);
        } else {
            inner.welcome_checklist_goals.remove(&key);
        }
        if let Some(s) = state {
            inner.welcome_checklist_states.insert(key, s);
        } else {
            inner.welcome_checklist_states.remove(&key);
        }
    }

    /// Seeds reached activation milestones for `project_id` synchronously.
    pub fn set_project_milestones(&self, project_id: &str, milestones: Vec<String>) {
        self.inner
            .write()
            .project_milestones
            .insert(project_id.to_ascii_lowercase(), milestones);
    }

    /// Seeds legacy checklist counts for `project_id` synchronously.
    pub fn set_legacy_checklist_counts(&self, project_id: &str, counts: LegacyChecklistCounts) {
        self.inner
            .write()
            .legacy_checklist_counts
            .insert(project_id.to_ascii_lowercase(), counts);
    }

    /// Marks whether `project_id` has a completed tool import run synchronously.
    pub fn set_finished_tool_import(&self, project_id: &str, finished: bool) {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if finished {
            inner.finished_tool_imports.insert(key);
        } else {
            inner.finished_tool_imports.remove(&key);
        }
    }

    /// Marks whether `project_id` has an in-service policy paging someone synchronously.
    pub fn set_policy_pages_someone(&self, project_id: &str, pages_someone: bool) {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if pages_someone {
            inner.policies_paging_someone.insert(key);
        } else {
            inner.policies_paging_someone.remove(&key);
        }
    }

    /// Seeds whether `user_id` can be paged by phone or app in `project_id` synchronously.
    pub fn set_user_phone_or_app_reachable(
        &self,
        project_id: &str,
        user_id: &str,
        reachable: bool,
    ) {
        self.inner.write().user_phone_or_app_reachable.insert(
            (
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ),
            reachable,
        );
    }

    /// Seeds cloud endpoint suggestions for a monitor synchronously.
    pub fn set_cloud_endpoint_suggestions(
        &self,
        monitor_id: &str,
        suggestions: Vec<CloudEndpointSuggestion>,
    ) {
        self.inner
            .write()
            .cloud_endpoint_suggestions
            .insert(monitor_id.to_ascii_lowercase(), suggestions);
    }

    /// Seeds a probe synchronously.
    pub fn insert_probe(&self, probe: ProbeRecord) {
        self.inner
            .write()
            .probes
            .insert(probe.id.to_ascii_lowercase(), probe);
    }

    /// Seeds a packet capture synchronously.
    pub fn insert_packet_capture(&self, capture: PacketCaptureRecord) {
        self.inner
            .write()
            .packet_captures
            .insert(capture.id.to_ascii_lowercase(), capture);
    }

    /// Seeds a network device synchronously.
    pub fn insert_network_device(&self, device: NetworkDeviceRecord) {
        self.inner
            .write()
            .network_devices
            .insert(device.id.to_ascii_lowercase(), device);
    }

    /// Seeds a network site synchronously.
    pub fn insert_network_site(&self, site: NetworkSiteRecord) {
        self.inner
            .write()
            .network_sites
            .insert(site.id.to_ascii_lowercase(), site);
    }

    /// Seeds a discovered network device synchronously.
    pub fn insert_discovered_device(&self, device: NetworkDiscoveredDeviceRecord) {
        self.inner
            .write()
            .discovered_devices
            .insert(device.id.to_ascii_lowercase(), device);
    }

    /// Seeds a host synchronously.
    pub fn insert_host(&self, host: HostRecord) {
        self.inner
            .write()
            .hosts
            .insert(host.id.to_ascii_lowercase(), host);
    }

    /// Seeds a host log session synchronously.
    pub fn insert_host_log_session(&self, session: HostLogSessionRecord) {
        self.inner
            .write()
            .host_log_sessions
            .insert(session.id.to_ascii_lowercase(), session);
    }

    /// Seeds an OpenStack notice synchronously.
    pub fn insert_openstack_notice(&self, notice: OpenStackNoticeRecord) {
        self.inner
            .write()
            .openstack_notices
            .insert(notice.id.to_ascii_lowercase(), notice);
    }

    /// Seeds a cloud connection synchronously.
    pub fn insert_cloud_connection(&self, conn: CloudConnectionRecord) {
        self.inner
            .write()
            .cloud_connections
            .insert(conn.id.to_ascii_lowercase(), conn);
    }

    /// Seeds a Resource AI Agent synchronously.
    pub fn insert_resource_ai_agent(&self, agent: ResourceAiAgentRecord) {
        self.inner.write().resource_ai_agents.insert(
            (
                agent.project_id.to_ascii_lowercase(),
                agent.resource_type.to_ascii_lowercase(),
                agent.resource_id.to_ascii_lowercase(),
            ),
            agent,
        );
    }

    /// Returns recorded GitHub webhook events.
    pub fn github_webhooks(&self) -> Vec<(String, Value)> {
        self.inner.read().github_webhooks.clone()
    }
}

#[async_trait]
impl ProjectStore for InMemoryCoreStore {
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .get(&project_id.to_ascii_lowercase())
            .filter(|p| !p.is_deleted)
            .cloned())
    }

    async fn get_project_plan_limits(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlanLimits>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let data = self.inner.read();
        Ok(data.projects.get(&key).filter(|p| !p.is_deleted).map(|_| {
            data.project_plan_limits
                .get(&key)
                .cloned()
                .unwrap_or_default()
        }))
    }

    async fn upsert_project(&self, project: ProjectRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .projects
            .insert(project.id.to_ascii_lowercase(), project);
        Ok(())
    }

    async fn list_projects(&self) -> Result<Vec<ProjectRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .values()
            .filter(|p| !p.is_deleted)
            .cloned()
            .collect())
    }

    async fn get_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<MemberOnboardingState, DomainError> {
        Ok(self
            .inner
            .read()
            .onboarding
            .get(&(
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ))
            .cloned()
            .unwrap_or_default())
    }

    async fn set_member_onboarding(
        &self,
        project_id: &str,
        user_id: &str,
        state: MemberOnboardingState,
    ) -> Result<(), DomainError> {
        self.inner.write().onboarding.insert(
            (
                project_id.to_ascii_lowercase(),
                user_id.to_ascii_lowercase(),
            ),
            state,
        );
        Ok(())
    }

    async fn get_team(&self, team_id: &str) -> Result<Option<TeamRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .teams
            .get(&team_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_teams_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamRecord>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .teams
            .values()
            .filter(|t| t.project_id.eq_ignore_ascii_case(&pid))
            .cloned()
            .collect())
    }

    async fn get_team_member(&self, id: &str) -> Result<Option<TeamMemberRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .team_members
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_team_members_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&pid))
            .cloned()
            .collect())
    }

    async fn list_team_members_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<TeamMemberRecord>, DomainError> {
        let uid = user_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .filter(|m| {
                m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
            })
            .cloned()
            .collect())
    }

    async fn list_all_team_members(&self) -> Result<Vec<TeamMemberRecord>, DomainError> {
        Ok(self.inner.read().team_members.values().cloned().collect())
    }

    async fn upsert_team_member(&self, member: TeamMemberRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .team_members
            .insert(member.id.to_ascii_lowercase(), member);
        Ok(())
    }

    async fn delete_team_member(&self, id: &str) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .team_members
            .remove(&id.to_ascii_lowercase())
            .is_some())
    }

    async fn is_active_project_member(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<bool, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let uid = user_id.to_ascii_lowercase();
        Ok(self.inner.read().team_members.values().any(|m| {
            m.project_id.eq_ignore_ascii_case(&pid)
                && m.has_accepted_invitation
                && m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
        }))
    }

    async fn update_billing_invoice_status(
        &self,
        project_id: &str,
        payment_provider_invoice_id: &str,
        status: &str,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        if let Some(project) = inner.projects.get_mut(&project_id.to_ascii_lowercase()) {
            for inv in &mut project.invoices {
                if inv.id == payment_provider_invoice_id {
                    inv.status = status.to_string();
                }
            }
        }
        Ok(())
    }

    async fn get_project_welcome_checklist(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectWelcomeChecklistRow>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let inner = self.inner.read();
        let Some(project) = inner.projects.get(&key).filter(|p| !p.is_deleted) else {
            return Ok(None);
        };
        Ok(Some(ProjectWelcomeChecklistRow {
            goals: inner.welcome_checklist_goals.get(&key).cloned(),
            welcome_checklist_state: inner.welcome_checklist_states.get(&key).cloned(),
            plan_name: Some(project.plan.as_str().to_string()),
            payment_provider_plan_id: project.payment_provider_plan_id.clone(),
        }))
    }

    async fn mutate_project_welcome_checklist(
        &self,
        project_id: &str,
        mutation: WelcomeChecklistMutation,
    ) -> Result<Value, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        if !inner.projects.get(&key).is_some_and(|p| !p.is_deleted) {
            return Err(DomainError::NotFound("Project not found.".to_string()));
        }
        let current = inner.welcome_checklist_states.get(&key);
        let (next_state, next_goals, changed) =
            apply_welcome_checklist_mutation(current, &mutation);
        if let Some(goals) = next_goals {
            inner.welcome_checklist_goals.insert(key.clone(), goals);
            inner
                .welcome_checklist_states
                .insert(key, next_state.clone());
        } else if changed {
            inner
                .welcome_checklist_states
                .insert(key, next_state.clone());
        }
        Ok(next_state)
    }

    async fn list_project_milestones(&self, project_id: &str) -> Result<Vec<String>, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .project_milestones
            .get(&key)
            .cloned()
            .unwrap_or_default())
    }

    async fn read_legacy_checklist_counts(
        &self,
        project_id: &str,
    ) -> Result<LegacyChecklistCounts, DomainError> {
        let key = project_id.to_ascii_lowercase();
        let inner = self.inner.read();
        if let Some(counts) = inner.legacy_checklist_counts.get(&key) {
            return Ok(*counts);
        }
        let monitors = inner
            .monitors
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&key))
            .count() as u64;
        let team_members = inner
            .team_members
            .values()
            .filter(|m| m.project_id.eq_ignore_ascii_case(&key))
            .count() as u64;
        Ok(LegacyChecklistCounts {
            monitors,
            status_pages: 0,
            team_members,
            on_call_policies: 0,
        })
    }

    async fn has_finished_tool_import(&self, project_id: &str) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self.inner.read().finished_tool_imports.contains(&key))
    }

    async fn has_policy_that_pages_someone(
        &self,
        project_id: &str,
        _custom_channels_are_active: bool,
    ) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self.inner.read().policies_paging_someone.contains(&key))
    }

    async fn has_pending_project_invitation(&self, project_id: &str) -> Result<bool, DomainError> {
        let key = project_id.to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .team_members
            .values()
            .any(|m| m.project_id.eq_ignore_ascii_case(&key) && !m.has_accepted_invitation))
    }

    async fn can_user_be_paged_by_phone_or_app(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<bool>, DomainError> {
        let pid = project_id.to_ascii_lowercase();
        let uid = user_id.to_ascii_lowercase();
        let inner = self.inner.read();
        let is_member = inner.team_members.values().any(|m| {
            m.project_id.eq_ignore_ascii_case(&pid)
                && m.has_accepted_invitation
                && m.user_id
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&uid))
        });
        if !is_member {
            return Ok(None);
        }
        if let Some(&explicit) = inner
            .user_phone_or_app_reachable
            .get(&(pid.clone(), uid.clone()))
        {
            return Ok(Some(explicit));
        }
        let has_phone = inner.notification_channels.values().any(|ch| {
            ch.project_id.eq_ignore_ascii_case(&pid)
                && ch.user_id.eq_ignore_ascii_case(&uid)
                && ch.is_verified
                && matches!(
                    ch.kind,
                    VerificationChannelKind::Sms
                        | VerificationChannelKind::Call
                        | VerificationChannelKind::WhatsApp
                )
        });
        let has_push = inner.push_devices.values().any(|dev| {
            dev.project_id.eq_ignore_ascii_case(&pid)
                && dev.user_id.eq_ignore_ascii_case(&uid)
                && dev.is_verified
        });
        Ok(Some(has_phone || has_push))
    }
}

#[async_trait]
impl UserStore for InMemoryCoreStore {
    async fn get_user(&self, user_id: &str) -> Result<Option<UserRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .users
            .get(&user_id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_users(&self) -> Result<Vec<UserRecord>, DomainError> {
        Ok(self.inner.read().users.values().cloned().collect())
    }

    async fn upsert_user(&self, user: UserRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .users
            .insert(user.id.to_ascii_lowercase(), user);
        Ok(())
    }

    async fn find_totp_authenticator(
        &self,
        authenticator_id: &str,
    ) -> Result<Option<(UserRecord, UserTotpAuthenticator)>, DomainError> {
        let inner = self.inner.read();
        let found = inner.users.values().find_map(|user| {
            let mut apps = user.totp_authenticators.iter();
            let app = apps.find(|app| app.id.eq_ignore_ascii_case(authenticator_id))?;
            Some((user.clone(), app.clone()))
        });
        Ok(found)
    }

    async fn consume_backup_code(
        &self,
        user_id: &str,
        code_hash: &str,
    ) -> Result<bool, DomainError> {
        let mut inner = self.inner.write();
        let Some(user) = inner.users.get_mut(&user_id.to_ascii_lowercase()) else {
            return Ok(false);
        };
        let before = user.backup_code_hashes.len();
        user.backup_code_hashes.retain(|hash| hash != code_hash);
        Ok(user.backup_code_hashes.len() < before)
    }

    async fn set_webauthn_counter(
        &self,
        user_id: &str,
        credential_id: &str,
        counter: u32,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        let keys = inner
            .users
            .get_mut(&user_id.to_ascii_lowercase())
            .map(|user| user.webauthn_credentials.iter_mut());
        for key in keys.into_iter().flatten() {
            if key.id == credential_id {
                key.counter = counter;
            }
        }
        Ok(())
    }

    async fn revoke_live_session(
        &self,
        _user_id: &str,
        session_id: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .revoked_sessions
            .insert(session_id.to_ascii_lowercase()))
    }

    async fn count_people_with_sessions_without_sso(&self) -> Result<usize, DomainError> {
        Ok(self
            .inner
            .read()
            .users
            .values()
            .filter(|u| !u.is_master_admin && u.sessions_without_sso > 0)
            .count())
    }

    async fn end_sessions_without_sso(&self) -> Result<u32, DomainError> {
        let mut inner = self.inner.write();
        let mut ended = 0u32;
        for user in inner.users.values_mut() {
            if !user.is_master_admin && user.sessions_without_sso > 0 {
                ended = ended.saturating_add(user.sessions_without_sso);
                user.sessions_without_sso = 0;
            }
        }
        Ok(ended)
    }

    async fn end_user_sessions_without_sso(&self, user_id: &str) -> Result<u32, DomainError> {
        let mut inner = self.inner.write();
        let Some(user) = inner.users.get_mut(&user_id.trim().to_ascii_lowercase()) else {
            return Ok(0);
        };
        let ended = user.sessions_without_sso;
        user.sessions_without_sso = 0;
        Ok(ended)
    }

    async fn count_people_with_saved_sign_in_settings(&self) -> Result<usize, DomainError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        Ok(self
            .inner
            .read()
            .users
            .values()
            .filter(|u| {
                !u.is_master_admin && crate::sign_in_clearing::has_anything_saved(u, now_ms)
            })
            .count())
    }

    async fn list_user_ids_with_saved_sign_in_settings(&self) -> Result<Vec<String>, DomainError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut ids: Vec<String> = self
            .inner
            .read()
            .users
            .values()
            .filter(|u| {
                !u.is_master_admin && crate::sign_in_clearing::has_anything_saved(u, now_ms)
            })
            .map(|u| u.id.clone())
            .collect();
        ids.sort();
        Ok(ids)
    }

    async fn rehash_password(
        &self,
        user_id: &str,
        rehash: PasswordRehash<'_>,
    ) -> Result<(), DomainError> {
        let mut inner = self.inner.write();
        let user = inner.users.get_mut(&user_id.to_ascii_lowercase());
        let as_read = user.filter(|user| {
            user.password_hash.as_deref() == Some(rehash.read_hash)
                && user.password_salt.as_deref() == rehash.read_salt
        });
        if let Some(user) = as_read {
            user.password_hash = Some(rehash.hash.to_string());
            user.password_salt = Some(rehash.salt.to_string());
            user.is_password_generated = false;
        }
        Ok(())
    }

    /// No rotation is kept here: there is no list to take a password off.
    async fn mark_password_presented(&self, _user_id: &str) {}

    async fn get_api_key(&self, id: &str) -> Result<Option<ApiKeyRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .api_keys
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_api_key(&self, key: ApiKeyRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .api_keys
            .insert(key.id.to_ascii_lowercase(), key);
        Ok(())
    }

    async fn api_key_allow_rows(
        &self,
        api_key_id: &str,
        project_id: &str,
    ) -> Result<Vec<(String, Vec<String>)>, DomainError> {
        let inner = self.inner.read();
        let of_project = inner
            .api_keys
            .get(&api_key_id.to_ascii_lowercase())
            .is_some_and(|key| key.project_id.eq_ignore_ascii_case(project_id));
        if !of_project {
            return Ok(Vec::new());
        }
        Ok(inner
            .api_key_allow_rows
            .get(&api_key_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<UserRecord>, DomainError> {
        let needle = email.trim().to_ascii_lowercase();
        Ok(self
            .inner
            .read()
            .users
            .values()
            .find(|u| u.email.trim().to_ascii_lowercase() == needle)
            .cloned())
    }

    async fn revoke_all_user_sessions(
        &self,
        user_id: &str,
        reason: &str,
    ) -> Result<u32, DomainError> {
        let key = user_id.to_ascii_lowercase();
        let mut inner = self.inner.write();
        inner
            .revoked_all_sessions
            .entry(key.clone())
            .or_default()
            .push(reason.to_string());
        let ended = if let Some(user) = inner.users.get_mut(&key) {
            let prev = user.sessions_without_sso;
            user.sessions_without_sso = 0;
            prev
        } else {
            0
        };
        Ok(ended)
    }

    async fn save_registration_token(
        &self,
        user_id: &str,
        email: &str,
        token: &str,
        expires_at_ms: i64,
    ) -> Result<(), DomainError> {
        self.inner.write().registration_tokens.insert(
            token.to_string(),
            (
                user_id.to_ascii_lowercase(),
                email.trim().to_ascii_lowercase(),
                expires_at_ms,
            ),
        );
        Ok(())
    }

    async fn reduce_routine_emails_for_project(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<usize, DomainError> {
        let mut inner = self.inner.write();
        inner.reduced_routine_emails.insert((
            project_id.to_ascii_lowercase(),
            user_id.to_ascii_lowercase(),
        ));
        if let Some(user) = inner.users.get_mut(&user_id.to_ascii_lowercase()) {
            user.reduce_routine_emails = true;
        }
        Ok(33)
    }
}

#[async_trait]
impl ChannelStore for InMemoryCoreStore {
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .notification_channels
            .get(&(kind, id.to_ascii_lowercase()))
            .cloned())
    }

    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .notification_channels
            .values()
            .filter(|c| {
                c.project_id.eq_ignore_ascii_case(project_id)
                    && c.user_id.eq_ignore_ascii_case(user_id)
            })
            .cloned()
            .collect())
    }

    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .notification_channels
            .insert((record.kind, record.id.to_ascii_lowercase()), record);
        Ok(())
    }

    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .notification_channels
            .remove(&(kind, id.to_ascii_lowercase()))
            .is_some())
    }

    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError> {
        let mut guard = self.inner.write();
        let entry = guard
            .notification_channels
            .get_mut(&(kind, id.to_ascii_lowercase()))
            .ok_or_else(|| DomainError::NotFound("Channel not found.".to_string()))?;
        entry.verification_failed_attempts = entry.verification_failed_attempts.saturating_add(1);
        let burned = entry.verification_failed_attempts >= max_attempts;
        if burned {
            entry.verification_code_digest = None;
            entry.verification_code_expires_at_ms = None;
        }
        Ok(FailedAttemptIncrement {
            failed_attempts: entry.verification_failed_attempts,
            challenge_burned: burned,
        })
    }

    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .telegram_channels
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_telegram_channel(
        &self,
        record: TelegramChannelRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .telegram_channels
            .insert(record.id.to_ascii_lowercase(), record);
        Ok(())
    }

    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .testable_channels
            .get(&(kind.to_ascii_lowercase(), id.to_ascii_lowercase()))
            .cloned())
    }

    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .push_devices
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .push_devices
            .values()
            .filter(|d| d.user_id.eq_ignore_ascii_case(user_id))
            .cloned()
            .collect())
    }

    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .push_devices
            .insert(device.id.to_ascii_lowercase(), device);
        Ok(())
    }

    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError> {
        Ok(self
            .inner
            .write()
            .push_devices
            .remove(&id.to_ascii_lowercase())
            .is_some())
    }

    async fn list_custom_notification_channels(
        &self,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError> {
        Ok(self.inner.read().custom_notification_channels.clone())
    }

    async fn create_default_notification_rules_for_channel(
        &self,
        _project_id: &str,
        _user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError> {
        if kind == VerificationChannelKind::IncomingCallNumber {
            return Ok(0);
        }
        // Shift rules (on-call + off-call) plus at least one severity rule per ladder step
        // (or 1 immediate step when no custom ladder is configured).
        let channel_name = match kind {
            VerificationChannelKind::Email => "Email",
            VerificationChannelKind::Sms => "SMS",
            VerificationChannelKind::Call => "Call",
            VerificationChannelKind::WhatsApp => "WhatsApp",
            VerificationChannelKind::IncomingCallNumber => return Ok(0),
        };
        let steps =
            ou_notifications::user_notification_rule_defaults::default_ladder_steps_for_channel(
                default_paging_ladder,
                channel_name,
            )
            .map_or(1u32, |steps| u32::try_from(steps.len()).unwrap_or(u32::MAX));
        let added = steps.saturating_add(2);
        let mut guard = self.inner.write();
        if let Some(ch) = guard
            .notification_channels
            .get_mut(&(kind, channel_id.to_ascii_lowercase()))
        {
            if ch.referenced_by_rules_count == 0 {
                ch.referenced_by_rules_count = added;
            }
        }
        Ok(added)
    }

    async fn verify_matching_call_numbers_for_sms(
        &self,
        project_id: &str,
        user_id: &str,
        phone: &str,
        default_paging_ladder: Option<&Value>,
    ) -> Result<u32, DomainError> {
        let target_digits: String = phone.chars().filter(char::is_ascii_digit).collect();
        if target_digits.is_empty() {
            return Ok(0);
        }
        let matching_ids: Vec<String> = {
            let mut guard = self.inner.write();
            let mut verified_ids = Vec::new();
            for ((kind, _), ch) in guard.notification_channels.iter_mut() {
                if *kind != VerificationChannelKind::Call
                    || ch.is_verified
                    || ch.is_added_by_admin
                    || !ch.project_id.eq_ignore_ascii_case(project_id)
                    || !ch.user_id.eq_ignore_ascii_case(user_id)
                {
                    continue;
                }
                let digits: String = ch.address.chars().filter(char::is_ascii_digit).collect();
                if digits == target_digits {
                    ch.is_verified = true;
                    ch.verification_code_digest = None;
                    ch.verification_code_expires_at_ms = None;
                    ch.verification_failed_attempts = 0;
                    verified_ids.push(ch.id.clone());
                }
            }
            verified_ids
        };
        for id in &matching_ids {
            let _ = self
                .create_default_notification_rules_for_channel(
                    project_id,
                    user_id,
                    VerificationChannelKind::Call,
                    id,
                    default_paging_ladder,
                )
                .await?;
        }
        Ok(u32::try_from(matching_ids.len()).unwrap_or(u32::MAX))
    }

    async fn get_notification_method_deletion_impact(
        &self,
        project_id: &str,
        user_id: &str,
        kind: VerificationChannelKind,
        channel_id: &str,
    ) -> Result<NotificationDeletionImpact, DomainError> {
        let guard = self.inner.read();
        let target = guard
            .notification_channels
            .get(&(kind, channel_id.to_ascii_lowercase()))
            .filter(|c| {
                c.project_id.eq_ignore_ascii_case(project_id)
                    && c.user_id.eq_ignore_ascii_case(user_id)
            })
            .ok_or_else(|| DomainError::NotFound("Notification method not found.".to_string()))?;
        let rules_deleted_count = target.referenced_by_rules_count;
        let mut remaining_verified = 0u32;
        let mut remaining_free_verified = false;
        for ((k, _), ch) in &guard.notification_channels {
            if *k == VerificationChannelKind::IncomingCallNumber
                || (*k == kind && ch.id.eq_ignore_ascii_case(channel_id))
                || !ch.project_id.eq_ignore_ascii_case(project_id)
                || !ch.user_id.eq_ignore_ascii_case(user_id)
            {
                continue;
            }
            if ch.is_verified {
                remaining_verified = remaining_verified.saturating_add(1);
                if *k == VerificationChannelKind::Email {
                    remaining_free_verified = true;
                }
            }
        }
        for dev in guard.push_devices.values() {
            if dev.project_id.eq_ignore_ascii_case(project_id)
                && dev.user_id.eq_ignore_ascii_case(user_id)
                && dev.is_verified
            {
                remaining_verified = remaining_verified.saturating_add(1);
                remaining_free_verified = true;
            }
        }
        let reachability = if remaining_verified == 0 {
            "NotReachable"
        } else if remaining_free_verified {
            "Reachable"
        } else {
            "DependsOnProjectSettings"
        };
        let coverage_lost_count = if remaining_verified == 0 && rules_deleted_count > 0 {
            1
        } else {
            0
        };
        Ok(NotificationDeletionImpact {
            rules_deleted_count,
            coverage_lost_count,
            verified_method_count_after_deletion: remaining_verified,
            reachability: reachability.to_string(),
            is_fallback_enabled: true,
            is_truncated: false,
        })
    }
}

#[async_trait]
impl GlobalConfigStore for InMemoryCoreStore {
    async fn get_global_config(&self) -> Result<GlobalConfigState, DomainError> {
        Ok(self.inner.read().global_config.clone())
    }

    async fn set_global_config(&self, cfg: GlobalConfigState) -> Result<(), DomainError> {
        self.inner.write().global_config = cfg;
        Ok(())
    }

    async fn list_server_email_logs(
        &self,
        failed_only: bool,
        skip: u32,
        limit: u32,
    ) -> Result<(Vec<ServerEmailLogEntry>, bool), DomainError> {
        let guard = self.inner.read();
        let all: Vec<ServerEmailLogEntry> = guard
            .global_config
            .email_logs
            .iter()
            .enumerate()
            .filter_map(|(idx, raw)| {
                let obj = raw.as_object()?;
                let raw_status = obj.get("status").and_then(Value::as_str).unwrap_or("sent");
                let status = if raw_status.eq_ignore_ascii_case("failed")
                    || raw_status.eq_ignore_ascii_case("error")
                {
                    "failed"
                } else {
                    "sent"
                };
                if failed_only && status != "failed" {
                    return None;
                }
                let to_email = obj
                    .get("toEmail")
                    .or_else(|| obj.get("to"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let project_id = obj
                    .get("projectId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let project_name = obj
                    .get("projectName")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| {
                        project_id.as_deref().and_then(|pid| {
                            guard
                                .projects
                                .get(&pid.to_ascii_lowercase())
                                .map(|p| p.name.clone())
                        })
                    });
                Some(ServerEmailLogEntry {
                    id: obj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("00000000-0000-4000-8000-{idx:012}")),
                    at: obj
                        .get("at")
                        .and_then(Value::as_str)
                        .unwrap_or("2026-01-01T00:00:00.000Z")
                        .to_string(),
                    to_email,
                    subject: obj
                        .get("subject")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    template_name: obj
                        .get("templateName")
                        .or_else(|| obj.get("templateType"))
                        .and_then(Value::as_str)
                        .map(|t| t.strip_suffix(".hbs").unwrap_or(t).to_string()),
                    status: status.to_string(),
                    status_message: obj
                        .get("statusMessage")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    project_id,
                    project_name,
                })
            })
            .collect();
        let start = usize::try_from(skip).unwrap_or(usize::MAX);
        let take = usize::try_from(limit).unwrap_or(25);
        if start >= all.len() {
            return Ok((Vec::new(), false));
        }
        let slice = &all[start..];
        let has_more = slice.len() > take;
        Ok((slice.iter().take(take).cloned().collect(), has_more))
    }
}

#[async_trait]
impl SettingsStore for InMemoryCoreStore {
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .files
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .files
            .values()
            .find(|f| f.image_access_token.as_deref() == Some(token))
            .cloned())
    }

    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_field_records
            .get(&(
                project_id.to_ascii_lowercase(),
                record_kind.to_ascii_lowercase(),
                record_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError> {
        Ok(self
            .inner
            .read()
            .custom_field_definitions
            .get(&(
                table_path.to_ascii_lowercase(),
                field_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError> {
        Ok(self
            .inner
            .read()
            .domains
            .get(&id.to_ascii_lowercase())
            .cloned())
    }

    async fn upsert_domain(&self, domain: DomainRecord) -> Result<(), DomainError> {
        self.inner
            .write()
            .domains
            .insert(domain.id.to_ascii_lowercase(), domain);
        Ok(())
    }

    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError> {
        Ok(self.inner.read().acme_challenges.get(token).cloned())
    }

    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError> {
        let mut guard = self.inner.write();
        if event_name == "installation"
            && payload.get("action").and_then(Value::as_str) == Some("deleted")
        {
            let inst_id = payload
                .get("installation")
                .and_then(|i| i.get("id"))
                .and_then(|v| match v {
                    Value::Number(n) => Some(n.to_string()),
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
                    _ => None,
                });
            if let Some(inst_id) = inst_id {
                for project in guard.projects.values_mut() {
                    if project.github_app_installation_id.as_deref() == Some(inst_id.as_str()) {
                        project.github_app_installation_id = None;
                    }
                }
                for repo in &mut guard.github_code_repositories {
                    if repo.git_hub_app_installation_id.as_deref() == Some(inst_id.as_str()) {
                        repo.git_hub_app_installation_id = None;
                    }
                }
            }
        }
        guard
            .github_webhooks
            .push((event_name.to_string(), payload));
        Ok(())
    }

    async fn save_github_connect_state(
        &self,
        state_hash: &str,
        record: GitHubConnectStateRecord,
    ) -> Result<(), DomainError> {
        self.inner
            .write()
            .github_connect_states
            .insert(state_hash.to_string(), record);
        Ok(())
    }

    async fn take_github_connect_state(
        &self,
        state_hash: &str,
    ) -> Result<Option<GitHubConnectStateRecord>, DomainError> {
        Ok(self.inner.write().github_connect_states.remove(state_hash))
    }

    async fn bind_project_github_installation(
        &self,
        project_id: &str,
        installation_id: &str,
    ) -> Result<(), DomainError> {
        let mut guard = self.inner.write();
        if let Some(project) = guard.projects.get_mut(&project_id.to_ascii_lowercase()) {
            project.github_app_installation_id = Some(installation_id.to_string());
        }
        Ok(())
    }

    async fn list_project_ids_for_github_installation(
        &self,
        installation_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        Ok(self
            .inner
            .read()
            .projects
            .values()
            .filter(|p| p.github_app_installation_id.as_deref() == Some(installation_id))
            .map(|p| p.id.clone())
            .collect())
    }

    async fn import_github_repositories_for_project(
        &self,
        project_id: &str,
        installation_id: &str,
        repos: &[GitHubInstallationRepository],
    ) -> Result<(u64, u64, u64), DomainError> {
        let mut guard = self.inner.write();
        let (mut imported, mut reconnected, mut skipped) = (0u64, 0u64, 0u64);
        for repo in repos {
            if let Some(existing) = guard.github_code_repositories.iter_mut().find(|r| {
                r.project_id.eq_ignore_ascii_case(project_id)
                    && r.organization_name
                        .eq_ignore_ascii_case(&repo.organization_name)
                    && r.repository_name
                        .eq_ignore_ascii_case(&repo.repository_name)
            }) {
                if existing.git_hub_app_installation_id.as_deref() == Some(installation_id) {
                    skipped += 1;
                } else {
                    existing.git_hub_app_installation_id = Some(installation_id.to_string());
                    reconnected += 1;
                }
                continue;
            }
            guard
                .github_code_repositories
                .push(GitHubCodeRepositoryRecord {
                    id: uuid::Uuid::new_v4().to_string(),
                    project_id: project_id.to_string(),
                    name: repo.full_name.clone(),
                    organization_name: repo.organization_name.clone(),
                    repository_name: repo.repository_name.clone(),
                    main_branch_name: if repo.default_branch.trim().is_empty() {
                        "main".to_string()
                    } else {
                        repo.default_branch.clone()
                    },
                    git_hub_app_installation_id: Some(installation_id.to_string()),
                });
            imported += 1;
        }
        Ok((imported, reconnected, skipped))
    }

    async fn remove_github_repositories_for_installation(
        &self,
        installation_id: &str,
        full_names: &[String],
    ) -> Result<u64, DomainError> {
        let mut guard = self.inner.write();
        let before = guard.github_code_repositories.len();
        guard.github_code_repositories.retain(|r| {
            if r.git_hub_app_installation_id.as_deref() != Some(installation_id) {
                return true;
            }
            !full_names.iter().any(|full| {
                full.split_once('/').is_some_and(|(org, name)| {
                    r.organization_name.eq_ignore_ascii_case(org)
                        && r.repository_name.eq_ignore_ascii_case(name)
                })
            })
        });
        Ok(u64::try_from(before - guard.github_code_repositories.len()).unwrap_or(0))
    }

    async fn find_connected_github_repository(
        &self,
        installation_id: &str,
        org: &str,
        repo: &str,
    ) -> Result<Option<GitHubCodeRepositoryRecord>, DomainError> {
        let guard = self.inner.read();
        Ok(guard
            .github_code_repositories
            .iter()
            .find(|r| {
                r.git_hub_app_installation_id.as_deref() == Some(installation_id)
                    && r.organization_name.eq_ignore_ascii_case(org)
                    && r.repository_name.eq_ignore_ascii_case(repo)
                    && guard
                        .projects
                        .get(&r.project_id.to_ascii_lowercase())
                        .is_some_and(|p| {
                            p.github_app_installation_id.as_deref() == Some(installation_id)
                        })
            })
            .cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn in_memory_core_store_helpers_and_github_welcome_channel_paths_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = InMemoryCoreStore::new();
        let pid = "proj-1";
        let uid = "user-1";

        // Session / registration / routine email / revoke helpers
        assert!(!store.is_session_revoked("sess-1"));
        assert!(store.registration_token("tok-1").is_none());
        assert!(!store.has_reduced_routine_emails(pid, uid));
        assert!(store.revoked_all_sessions_reasons(uid).is_empty());

        store.insert_project(ProjectRecord::new(pid, "Acme"));
        store.insert_team_member(TeamMemberRecord {
            id: "tm-1".to_string(),
            project_id: pid.to_string(),
            team_id: "t-1".to_string(),
            user_id: Some(uid.to_string()),
            email: "u1@example.com".to_string(),
            name: "User 1".to_string(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: "tok-1".to_string(),
        });
        store.insert_team_member(TeamMemberRecord {
            id: "tm-2".to_string(),
            project_id: pid.to_string(),
            team_id: "t-1".to_string(),
            user_id: Some("user-2".to_string()),
            email: "u2@example.com".to_string(),
            name: "User 2".to_string(),
            has_accepted_invitation: false,
            has_signed_up: false,
            invitation_email_sent: true,
            invitation_token: "tok-2".to_string(),
        });

        // Welcome checklist helpers
        store.set_project_welcome_checklist(
            pid,
            Some(json!(["uptime"])),
            Some(json!({"startedWithOutcomes": true})),
        );
        store.set_project_welcome_checklist(pid, None, None);
        store.set_project_milestones(pid, vec!["first_monitor_created".to_string()]);
        assert_eq!(store.list_project_milestones(pid).await?.len(), 1);
        assert_eq!(
            store.read_legacy_checklist_counts(pid).await?.team_members,
            2
        );
        store.set_legacy_checklist_counts(
            pid,
            LegacyChecklistCounts {
                monitors: 5,
                status_pages: 1,
                team_members: 3,
                on_call_policies: 2,
            },
        );
        assert_eq!(store.read_legacy_checklist_counts(pid).await?.monitors, 5);
        store.set_finished_tool_import(pid, true);
        assert!(store.has_finished_tool_import(pid).await?);
        store.set_finished_tool_import(pid, false);
        assert!(!store.has_finished_tool_import(pid).await?);
        store.set_policy_pages_someone(pid, true);
        assert!(store.has_policy_that_pages_someone(pid, false).await?);
        store.set_policy_pages_someone(pid, false);
        assert!(!store.has_policy_that_pages_someone(pid, false).await?);
        assert!(store.has_pending_project_invitation(pid).await?);

        // Phone / app reachability (non-member, explicit flag, verified SMS channel)
        assert_eq!(
            store
                .can_user_be_paged_by_phone_or_app(pid, "stranger")
                .await?,
            None
        );
        store.set_user_phone_or_app_reachable(pid, uid, true);
        assert_eq!(
            store.can_user_be_paged_by_phone_or_app(pid, uid).await?,
            Some(true)
        );
        let uid3 = "user-3";
        store.insert_team_member(TeamMemberRecord {
            id: "tm-3".to_string(),
            project_id: pid.to_string(),
            team_id: "t-1".to_string(),
            user_id: Some(uid3.to_string()),
            email: "u3@example.com".to_string(),
            name: "User 3".to_string(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: "tok-3".to_string(),
        });
        store.insert_notification_channel(NotificationChannelRecord {
            id: "ch-sms".to_string(),
            project_id: pid.to_string(),
            user_id: uid3.to_string(),
            kind: VerificationChannelKind::Sms,
            address: "+15551234567".to_string(),
            is_verified: true,
            is_added_by_admin: false,
            verification_code_digest: None,
            verification_code_expires_at_ms: None,
            verification_failed_attempts: 0,
            verification_code_sent_at_ms: None,
            last_send_error: None,
            referenced_by_rules_count: 0,
        });
        assert_eq!(
            store.can_user_be_paged_by_phone_or_app(pid, uid3).await?,
            Some(true)
        );

        // GitHub installation binding, repo import/reconnect/skip/find/remove, installation deleted webhook
        store
            .bind_project_github_installation(pid, "inst-42")
            .await?;
        assert_eq!(
            store
                .list_project_ids_for_github_installation("inst-42")
                .await?,
            vec![pid.to_string()]
        );
        let repos = vec![GitHubInstallationRepository {
            full_name: "acme/app".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "app".to_string(),
            default_branch: String::new(),
            html_url: "https://github.com/acme/app".to_string(),
        }];
        assert_eq!(
            store
                .import_github_repositories_for_project(pid, "inst-42", &repos)
                .await?,
            (1, 0, 0)
        );
        assert_eq!(
            store
                .import_github_repositories_for_project(pid, "inst-42", &repos)
                .await?,
            (0, 0, 1)
        );
        assert!(store
            .find_connected_github_repository("inst-42", "acme", "app")
            .await?
            .is_some());
        assert_eq!(
            store
                .import_github_repositories_for_project(pid, "inst-99", &repos)
                .await?,
            (0, 1, 0)
        );
        assert_eq!(
            store
                .remove_github_repositories_for_installation("inst-99", &["acme/app".to_string()])
                .await?,
            1
        );
        store
            .record_github_webhook(
                "installation",
                json!({"action": "deleted", "installation": {"id": 42}}),
            )
            .await?;
        assert!(store
            .list_project_ids_for_github_installation("42")
            .await?
            .is_empty());

        // Email logs filtering & pagination
        store.insert_global_config(GlobalConfigState {
            email_logs: vec![
                json!({"status": "sent", "to": "a@example.com", "projectId": pid, "subject": "Hi"}),
                json!({"status": "error", "toEmail": "b@example.com", "subject": "Fail"}),
            ],
            ..GlobalConfigState::default()
        });
        let (failed_logs, _) = store.list_server_email_logs(true, 0, 10).await?;
        assert_eq!(failed_logs.len(), 1);
        assert_eq!(failed_logs[0].to_email, "b@example.com");

        // Channel verification & deletion impact
        store.insert_notification_channel(NotificationChannelRecord {
            id: "ch-call".to_string(),
            project_id: pid.to_string(),
            user_id: uid3.to_string(),
            kind: VerificationChannelKind::Call,
            address: "+1 (555) 123-4567".to_string(),
            is_verified: false,
            is_added_by_admin: false,
            verification_code_digest: None,
            verification_code_expires_at_ms: None,
            verification_failed_attempts: 0,
            verification_code_sent_at_ms: None,
            last_send_error: None,
            referenced_by_rules_count: 0,
        });
        let matched = store
            .verify_matching_call_numbers_for_sms(pid, uid3, "+15551234567", None)
            .await?;
        assert_eq!(matched, 1);
        let impact = store
            .get_notification_method_deletion_impact(
                pid,
                uid3,
                VerificationChannelKind::Sms,
                "ch-sms",
            )
            .await?;
        assert_eq!(impact.verified_method_count_after_deletion, 1);
        assert_eq!(impact.reachability, "DependsOnProjectSettings");

        // Misc seeders (monitor telemetry, cloud endpoint suggestions, blocking alert policies, series open records, global runner, auto-import rule)
        store.insert_api_key_allow("ak-1", "ReadMonitor", &["lbl-1"]);
        store.insert_auto_import_rule(AutoImportRuleRecord {
            id: "air-1".to_string(),
            project_id: pid.to_string(),
            name: "Rule".to_string(),
            monitor_template_id: None,
            ..AutoImportRuleRecord::default()
        });
        store.set_template_blocking_alert_policies("tpl-1", vec!["Pol 1".to_string()]);
        store.set_series_open_records("mon-1", "Incident", Vec::new());
        store.set_monitor_probe_telemetry(MonitorProbeTelemetry {
            monitor_id: "mon-1".to_string(),
            last_checked_at_ms: Some(1_000),
            response_time_in_ms: Some(25.0),
        });
        store.set_cloud_endpoint_suggestions("mon-1", Vec::new());
        store.insert_global_runner(GlobalRunnerRecord {
            id: "gr-1".to_string(),
            name: "Runner".to_string(),
            ..GlobalRunnerRecord::default()
        });
        Ok(())
    }
}
