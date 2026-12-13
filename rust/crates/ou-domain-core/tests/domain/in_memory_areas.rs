//! The areas whose PostgreSQL store is still to come, kept in memory on
//! both runs.

use super::twin::TwinStore;
use ou_domain_core::*;
use serde_json::Value;

#[async_trait::async_trait]
impl ChannelStore for TwinStore {
    async fn get_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<Option<NotificationChannelRecord>, DomainError> {
        self.memory().get_notification_channel(kind, id).await
    }

    async fn list_notification_channels_for_user(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Vec<NotificationChannelRecord>, DomainError> {
        self.memory()
            .list_notification_channels_for_user(project_id, user_id)
            .await
    }

    async fn upsert_notification_channel(
        &self,
        record: NotificationChannelRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_notification_channel(record).await
    }

    async fn delete_notification_channel(
        &self,
        kind: VerificationChannelKind,
        id: &str,
    ) -> Result<bool, DomainError> {
        self.memory().delete_notification_channel(kind, id).await
    }

    async fn atomic_record_failed_verification_attempt(
        &self,
        kind: VerificationChannelKind,
        id: &str,
        max_attempts: u32,
    ) -> Result<FailedAttemptIncrement, DomainError> {
        self.memory()
            .atomic_record_failed_verification_attempt(kind, id, max_attempts)
            .await
    }

    async fn get_telegram_channel(
        &self,
        id: &str,
    ) -> Result<Option<TelegramChannelRecord>, DomainError> {
        self.memory().get_telegram_channel(id).await
    }

    async fn upsert_telegram_channel(
        &self,
        record: TelegramChannelRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_telegram_channel(record).await
    }

    async fn get_testable_channel(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<TestableChannelRecord>, DomainError> {
        self.memory().get_testable_channel(kind, id).await
    }

    async fn get_push_device(&self, id: &str) -> Result<Option<PushDeviceRecord>, DomainError> {
        self.memory().get_push_device(id).await
    }

    async fn list_push_devices_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PushDeviceRecord>, DomainError> {
        self.memory().list_push_devices_for_user(user_id).await
    }

    async fn upsert_push_device(&self, device: PushDeviceRecord) -> Result<(), DomainError> {
        self.memory().upsert_push_device(device).await
    }

    async fn delete_push_device(&self, id: &str) -> Result<bool, DomainError> {
        self.memory().delete_push_device(id).await
    }

    async fn list_custom_notification_channels(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<CustomNotificationChannelRecord>, DomainError> {
        self.memory()
            .list_custom_notification_channels(project_id)
            .await
    }
}

#[async_trait::async_trait]
impl SettingsStore for TwinStore {
    async fn get_file_by_id(&self, id: &str) -> Result<Option<StoredFileRecord>, DomainError> {
        self.memory().get_file_by_id(id).await
    }

    async fn get_file_by_access_token(
        &self,
        token: &str,
    ) -> Result<Option<StoredFileRecord>, DomainError> {
        self.memory().get_file_by_access_token(token).await
    }

    async fn get_custom_field_record(
        &self,
        project_id: &str,
        record_kind: &str,
        record_id: &str,
    ) -> Result<Option<CustomFieldRecordEntry>, DomainError> {
        self.memory()
            .get_custom_field_record(project_id, record_kind, record_id)
            .await
    }

    async fn get_custom_field_definition(
        &self,
        table_path: &str,
        field_id: &str,
    ) -> Result<Option<CustomFieldDefinitionEntry>, DomainError> {
        self.memory()
            .get_custom_field_definition(table_path, field_id)
            .await
    }

    async fn get_custom_domain(
        &self,
        kind: CustomDomainKind,
        id: &str,
    ) -> Result<Option<CustomDomainRecord>, DomainError> {
        self.memory().get_custom_domain(kind, id).await
    }

    async fn list_custom_domains_for_parent(
        &self,
        kind: CustomDomainKind,
        parent_id: &str,
    ) -> Result<Vec<CustomDomainRecord>, DomainError> {
        self.memory()
            .list_custom_domains_for_parent(kind, parent_id)
            .await
    }

    async fn upsert_custom_domain(&self, domain: CustomDomainRecord) -> Result<(), DomainError> {
        self.memory().upsert_custom_domain(domain).await
    }

    async fn get_domain(&self, id: &str) -> Result<Option<DomainRecord>, DomainError> {
        self.memory().get_domain(id).await
    }

    async fn upsert_domain(&self, domain: DomainRecord) -> Result<(), DomainError> {
        self.memory().upsert_domain(domain).await
    }

    async fn get_acme_challenge(
        &self,
        token: &str,
    ) -> Result<Option<AcmeChallengeRecord>, DomainError> {
        self.memory().get_acme_challenge(token).await
    }

    async fn record_github_webhook(
        &self,
        event_name: &str,
        payload: Value,
    ) -> Result<(), DomainError> {
        self.memory()
            .record_github_webhook(event_name, payload)
            .await
    }

    async fn save_github_connect_state(
        &self,
        state_hash: &str,
        record: GitHubConnectStateRecord,
    ) -> Result<(), DomainError> {
        self.memory()
            .save_github_connect_state(state_hash, record)
            .await
    }

    async fn take_github_connect_state(
        &self,
        state_hash: &str,
    ) -> Result<Option<GitHubConnectStateRecord>, DomainError> {
        self.memory().take_github_connect_state(state_hash).await
    }
}

#[async_trait::async_trait]
impl MonitorStore for TwinStore {
    async fn get_monitor(&self, id: &str) -> Result<Option<MonitorRecord>, DomainError> {
        self.memory().get_monitor(id).await
    }

    async fn list_monitors_in_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorRecord>, DomainError> {
        self.memory().list_monitors_in_project(project_id).await
    }

    async fn list_all_monitors(&self) -> Result<Vec<MonitorRecord>, DomainError> {
        self.memory().list_all_monitors().await
    }

    async fn upsert_monitor(&self, monitor: MonitorRecord) -> Result<(), DomainError> {
        self.memory().upsert_monitor(monitor).await
    }

    async fn list_monitor_timeline(
        &self,
        monitor_id: &str,
    ) -> Result<Vec<MonitorStatusTimelineRow>, DomainError> {
        self.memory().list_monitor_timeline(monitor_id).await
    }

    async fn save_monitor_timeline(
        &self,
        monitor_id: &str,
        rows: Vec<MonitorStatusTimelineRow>,
    ) -> Result<(), DomainError> {
        self.memory().save_monitor_timeline(monitor_id, rows).await
    }

    async fn get_monitor_template(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateRecord>, DomainError> {
        self.memory().get_monitor_template(id).await
    }

    async fn upsert_monitor_template(
        &self,
        template: MonitorTemplateRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_monitor_template(template).await
    }

    async fn get_monitor_template_change(
        &self,
        id: &str,
    ) -> Result<Option<MonitorTemplateChangeRecord>, DomainError> {
        self.memory().get_monitor_template_change(id).await
    }

    async fn list_monitor_template_changes(
        &self,
        project_id: &str,
    ) -> Result<Vec<MonitorTemplateChangeRecord>, DomainError> {
        self.memory()
            .list_monitor_template_changes(project_id)
            .await
    }

    async fn upsert_monitor_template_change(
        &self,
        change: MonitorTemplateChangeRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_monitor_template_change(change).await
    }

    async fn get_monitor_group(&self, id: &str) -> Result<Option<MonitorGroupRecord>, DomainError> {
        self.memory().get_monitor_group(id).await
    }

    async fn get_probe(&self, id: &str) -> Result<Option<ProbeRecord>, DomainError> {
        self.memory().get_probe(id).await
    }

    async fn list_probes(&self) -> Result<Vec<ProbeRecord>, DomainError> {
        self.memory().list_probes().await
    }

    async fn get_packet_capture(
        &self,
        project_id: &str,
        capture_id: &str,
    ) -> Result<Option<PacketCaptureRecord>, DomainError> {
        self.memory()
            .get_packet_capture(project_id, capture_id)
            .await
    }

    async fn upsert_packet_capture(&self, capture: PacketCaptureRecord) -> Result<(), DomainError> {
        self.memory().upsert_packet_capture(capture).await
    }

    async fn record_audit_log(&self, entry: AuditLogEntry) -> Result<u64, DomainError> {
        self.memory().record_audit_log(entry).await
    }

    async fn list_audit_logs(&self) -> Result<Vec<AuditLogEntry>, DomainError> {
        self.memory().list_audit_logs().await
    }
}

#[async_trait::async_trait]
impl NetworkInventoryStore for TwinStore {
    async fn list_network_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDeviceRecord>, DomainError> {
        self.memory().list_network_devices(project_id).await
    }

    async fn get_network_device(
        &self,
        project_id: &str,
        device_id: &str,
    ) -> Result<Option<NetworkDeviceRecord>, DomainError> {
        self.memory()
            .get_network_device(project_id, device_id)
            .await
    }

    async fn upsert_network_device(&self, device: NetworkDeviceRecord) -> Result<(), DomainError> {
        self.memory().upsert_network_device(device).await
    }

    async fn list_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkSiteRecord>, DomainError> {
        self.memory().list_network_sites(project_id).await
    }

    async fn delete_network_site(
        &self,
        project_id: &str,
        site_id: &str,
    ) -> Result<bool, DomainError> {
        self.memory().delete_network_site(project_id, site_id).await
    }

    async fn list_discovered_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveredDeviceRecord>, DomainError> {
        self.memory().list_discovered_devices(project_id).await
    }

    async fn upsert_discovered_device(
        &self,
        device: NetworkDiscoveredDeviceRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_discovered_device(device).await
    }

    async fn get_discovery_import(
        &self,
        import_id: &str,
    ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError> {
        self.memory().get_discovery_import(import_id).await
    }

    async fn list_discovery_imports(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError> {
        self.memory().list_discovery_imports(project_id).await
    }

    async fn upsert_discovery_import(
        &self,
        job: NetworkDiscoveryImportRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_discovery_import(job).await
    }

    async fn list_linked_appliances(&self, project_id: &str) -> Result<Vec<Value>, DomainError> {
        self.memory().list_linked_appliances(project_id).await
    }

    async fn set_linked_appliance(
        &self,
        project_id: &str,
        appliance_id: &str,
        device_id: Option<String>,
    ) -> Result<(), DomainError> {
        self.memory()
            .set_linked_appliance(project_id, appliance_id, device_id)
            .await
    }

    async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError> {
        self.memory().list_hosts(project_id).await
    }

    async fn get_host(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<HostRecord>, DomainError> {
        self.memory().get_host(project_id, host_id).await
    }

    async fn get_host_log_session(
        &self,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<HostLogSessionRecord>, DomainError> {
        self.memory()
            .get_host_log_session(project_id, session_id)
            .await
    }

    async fn get_openstack_notice(
        &self,
        project_id: &str,
        notice_id: &str,
    ) -> Result<Option<OpenStackNoticeRecord>, DomainError> {
        self.memory()
            .get_openstack_notice(project_id, notice_id)
            .await
    }

    async fn upsert_openstack_notice(
        &self,
        notice: OpenStackNoticeRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_openstack_notice(notice).await
    }

    async fn get_cloud_connection(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        self.memory()
            .get_cloud_connection(project_id, connection_id)
            .await
    }

    async fn upsert_cloud_connection(
        &self,
        conn: CloudConnectionRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_cloud_connection(conn).await
    }

    async fn get_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        self.memory()
            .get_cloud_resource_metrics(project_id, resource_id)
            .await
    }

    async fn set_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
        metrics: Vec<String>,
    ) -> Result<(), DomainError> {
        self.memory()
            .set_cloud_resource_metrics(project_id, resource_id, metrics)
            .await
    }

    async fn get_resource_ai_agent(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceAiAgentRecord>, DomainError> {
        self.memory()
            .get_resource_ai_agent(project_id, resource_type, resource_id)
            .await
    }

    async fn upsert_resource_ai_agent(
        &self,
        record: ResourceAiAgentRecord,
    ) -> Result<(), DomainError> {
        self.memory().upsert_resource_ai_agent(record).await
    }
}

impl TwinStore {
    pub fn insert_notification_channel(&self, record: NotificationChannelRecord) {
        self.memory().insert_notification_channel(record)
    }

    pub fn insert_telegram_channel(&self, record: TelegramChannelRecord) {
        self.memory().insert_telegram_channel(record)
    }

    pub fn insert_testable_channel(&self, record: TestableChannelRecord) {
        self.memory().insert_testable_channel(record)
    }

    pub fn insert_custom_notification_channel(&self, record: CustomNotificationChannelRecord) {
        self.memory().insert_custom_notification_channel(record)
    }

    pub fn insert_file(&self, file: StoredFileRecord) {
        self.memory().insert_file(file)
    }

    pub fn insert_custom_field_record(&self, entry: CustomFieldRecordEntry) {
        self.memory().insert_custom_field_record(entry)
    }

    pub fn insert_custom_field_definition(&self, entry: CustomFieldDefinitionEntry) {
        self.memory().insert_custom_field_definition(entry)
    }

    pub fn insert_custom_domain(&self, domain: CustomDomainRecord) {
        self.memory().insert_custom_domain(domain)
    }

    pub fn insert_domain(&self, domain: DomainRecord) {
        self.memory().insert_domain(domain)
    }

    pub fn insert_acme_challenge(&self, challenge: AcmeChallengeRecord) {
        self.memory().insert_acme_challenge(challenge)
    }

    pub fn insert_monitor(&self, monitor: MonitorRecord) {
        self.memory().insert_monitor(monitor)
    }

    pub fn insert_monitor_template(&self, template: MonitorTemplateRecord) {
        self.memory().insert_monitor_template(template)
    }

    pub fn insert_monitor_group(&self, group: MonitorGroupRecord) {
        self.memory().insert_monitor_group(group)
    }

    pub fn insert_probe(&self, probe: ProbeRecord) {
        self.memory().insert_probe(probe)
    }

    pub fn insert_packet_capture(&self, capture: PacketCaptureRecord) {
        self.memory().insert_packet_capture(capture)
    }

    pub fn insert_network_device(&self, device: NetworkDeviceRecord) {
        self.memory().insert_network_device(device)
    }

    pub fn insert_network_site(&self, site: NetworkSiteRecord) {
        self.memory().insert_network_site(site)
    }

    pub fn insert_discovered_device(&self, device: NetworkDiscoveredDeviceRecord) {
        self.memory().insert_discovered_device(device)
    }

    pub fn insert_host(&self, host: HostRecord) {
        self.memory().insert_host(host)
    }

    pub fn insert_host_log_session(&self, session: HostLogSessionRecord) {
        self.memory().insert_host_log_session(session)
    }

    pub fn insert_openstack_notice(&self, notice: OpenStackNoticeRecord) {
        self.memory().insert_openstack_notice(notice)
    }

    pub fn insert_cloud_connection(&self, conn: CloudConnectionRecord) {
        self.memory().insert_cloud_connection(conn)
    }

    pub fn insert_resource_ai_agent(&self, agent: ResourceAiAgentRecord) {
        self.memory().insert_resource_ai_agent(agent)
    }

    pub fn github_webhooks(&self) -> Vec<(String, Value)> {
        self.memory().github_webhooks()
    }
}
