//! In-memory `CoreStore` struct and test helpers, with trait implementations split into
//! `project_store`, `user_store`, `channel_store`, and `config_settings_store`.

mod channel_store;
mod config_settings_store;
mod project_store;
#[cfg(test)]
mod tests;
mod user_store;

use super::*;

#[derive(Debug, Default)]
pub(in super::super) struct InMemoryData {
    pub(in super::super) projects: HashMap<String, ProjectRecord>,
    pub(in super::super) project_plan_limits: HashMap<String, ProjectPlanLimits>,
    pub(in super::super) onboarding: HashMap<(String, String), MemberOnboardingState>,
    pub(in super::super) teams: HashMap<String, TeamRecord>,
    pub(in super::super) team_members: HashMap<String, TeamMemberRecord>,
    pub(in super::super) users: HashMap<String, UserRecord>,
    pub(in super::super) revoked_sessions: HashSet<String>,
    pub(in super::super) api_keys: HashMap<String, ApiKeyRecord>,
    pub(in super::super) api_key_allow_rows: HashMap<String, Vec<(String, Vec<String>)>>,
    pub(in super::super) notification_channels:
        HashMap<(VerificationChannelKind, String), NotificationChannelRecord>,
    pub(in super::super) telegram_channels: HashMap<String, TelegramChannelRecord>,
    pub(in super::super) testable_channels: HashMap<(String, String), TestableChannelRecord>,
    pub(in super::super) push_devices: HashMap<String, PushDeviceRecord>,
    pub(in super::super) custom_notification_channels: Vec<CustomNotificationChannelRecord>,
    pub(in super::super) files: HashMap<String, StoredFileRecord>,
    pub(in super::super) custom_field_records:
        HashMap<(String, String, String), CustomFieldRecordEntry>,
    pub(in super::super) custom_field_definitions:
        HashMap<(String, String), CustomFieldDefinitionEntry>,
    pub(in super::super) global_config: GlobalConfigState,
    pub(in super::super) domains: HashMap<String, DomainRecord>,
    pub(in super::super) acme_challenges: HashMap<String, AcmeChallengeRecord>,
    pub(in super::super) github_webhooks: Vec<(String, Value)>,
    pub(in super::super) github_connect_states: HashMap<String, GitHubConnectStateRecord>,
    pub(in super::super) github_code_repositories: Vec<GitHubCodeRepositoryRecord>,
    /// Registration tokens written by `save_registration_token` (`token -> (user_id, email, expires_at_ms)`).
    pub(in super::super) registration_tokens: HashMap<String, (String, String, i64)>,
    /// Per-project routine email reductions (`(project_id, user_id)`).
    pub(in super::super) reduced_routine_emails: HashSet<(String, String)>,
    /// Revoked all-session counts recorded per user (`user_id -> Vec<reason>`).
    pub(in super::super) revoked_all_sessions: HashMap<String, Vec<String>>,
    pub(in super::super) monitors: HashMap<String, MonitorRecord>,
    pub(in super::super) monitor_timelines: HashMap<String, Vec<MonitorStatusTimelineRow>>,
    pub(in super::super) monitor_statuses: HashMap<String, MonitorStatusRecord>,
    pub(in super::super) monitor_templates: HashMap<String, MonitorTemplateRecord>,
    pub(in super::super) monitor_template_changes: HashMap<String, MonitorTemplateChangeRecord>,
    pub(in super::super) monitor_groups: HashMap<String, MonitorGroupRecord>,
    pub(in super::super) auto_import_rules: HashMap<String, AutoImportRuleRecord>,
    pub(in super::super) template_blocking_alert_policies: HashMap<String, Vec<String>>,
    pub(in super::super) series_open_records: HashMap<(String, String), Vec<SeriesOpenRecord>>,
    pub(in super::super) monitor_probe_telemetry: HashMap<String, MonitorProbeTelemetry>,
    pub(in super::super) cloud_endpoint_suggestions: HashMap<String, Vec<CloudEndpointSuggestion>>,
    pub(in super::super) probes: HashMap<String, ProbeRecord>,
    pub(in super::super) global_runners: HashMap<String, GlobalRunnerRecord>,
    pub(in super::super) welcome_checklist_goals: HashMap<String, Value>,
    pub(in super::super) welcome_checklist_states: HashMap<String, Value>,
    pub(in super::super) project_milestones: HashMap<String, Vec<String>>,
    pub(in super::super) legacy_checklist_counts: HashMap<String, LegacyChecklistCounts>,
    pub(in super::super) finished_tool_imports: HashSet<String>,
    pub(in super::super) policies_paging_someone: HashSet<String>,
    pub(in super::super) user_phone_or_app_reachable: HashMap<(String, String), bool>,
    pub(in super::super) packet_captures: HashMap<String, PacketCaptureRecord>,
    pub(in super::super) audit_logs: Vec<AuditLogEntry>,
    pub(in super::super) audit_seq: u64,
    pub(in super::super) network_devices: HashMap<String, NetworkDeviceRecord>,
    pub(in super::super) network_sites: HashMap<String, NetworkSiteRecord>,
    pub(in super::super) discovered_devices: HashMap<String, NetworkDiscoveredDeviceRecord>,
    pub(in super::super) discovery_imports: HashMap<String, NetworkDiscoveryImportRecord>,
    pub(in super::super) linked_appliances: HashMap<(String, String), String>,
    pub(in super::super) hosts: HashMap<String, HostRecord>,
    pub(in super::super) host_log_sessions: HashMap<String, HostLogSessionRecord>,
    pub(in super::super) openstack_notices: HashMap<String, OpenStackNoticeRecord>,
    pub(in super::super) cloud_connections: HashMap<String, CloudConnectionRecord>,
    pub(in super::super) cloud_resource_metrics: HashMap<(String, String), Vec<String>>,
    pub(in super::super) cloud_added_metrics: HashMap<String, Vec<CloudAddedMetric>>,
    pub(in super::super) resource_ai_agents:
        HashMap<(String, String, String), ResourceAiAgentRecord>,
}

/// Thread-safe in-memory test implementation of `CoreStore` (production servers use
/// [`crate::pg_store::PgCoreStore`]).
#[derive(Debug, Default)]
pub struct InMemoryCoreStore {
    pub(in super::super) inner: RwLock<InMemoryData>,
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
