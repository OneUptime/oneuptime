//! The area whose PostgreSQL store is still to come, kept in memory on
//! both runs: network inventory.

use super::twin::TwinStore;
use ou_domain_core::*;
use serde_json::Value;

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

    async fn list_empty_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String)>, DomainError> {
        self.memory().list_empty_network_sites(project_id).await
    }

    async fn delete_empty_network_sites(
        &self,
        project_id: &str,
        site_ids: &[String],
    ) -> Result<usize, DomainError> {
        self.memory()
            .delete_empty_network_sites(project_id, site_ids)
            .await
    }

    async fn get_network_latency_matrix(&self, project_id: &str) -> Result<Value, DomainError> {
        self.memory().get_network_latency_matrix(project_id).await
    }

    async fn list_controller_connection_names(
        &self,
        project_id: &str,
    ) -> Result<std::collections::HashMap<String, String>, DomainError> {
        self.memory()
            .list_controller_connection_names(project_id)
            .await
    }

    async fn get_host_cloud_machine(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        self.memory()
            .get_host_cloud_machine(project_id, host_id)
            .await
    }

    async fn get_host_of_cloud_resource(
        &self,
        project_id: &str,
        cloud_resource_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        self.memory()
            .get_host_of_cloud_resource(project_id, cloud_resource_id)
            .await
    }

    async fn list_hosts_needing_attention(
        &self,
        project_id: &str,
    ) -> Result<(Vec<Value>, bool), DomainError> {
        self.memory().list_hosts_needing_attention(project_id).await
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

    async fn get_cloud_connection_as_caller(
        &self,
        project_id: &str,
        connection_id: &str,
        props: &ou_db_pg::InteractionProps,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        self.memory()
            .get_cloud_connection_as_caller(project_id, connection_id, props)
            .await
    }

    async fn rotate_cloud_stream_key(
        &self,
        project_id: &str,
        connection_id: &str,
        new_hash: &str,
        now_ms: i64,
        push_service_account: Option<&str>,
    ) -> Result<ou_domain_core::cloud_parity::StreamKeyRotationOutcome, DomainError> {
        self.memory()
            .rotate_cloud_stream_key(
                project_id,
                connection_id,
                new_hash,
                now_ms,
                push_service_account,
            )
            .await
    }

    async fn start_azure_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
        host_subscription_id: &str,
        now_ms: i64,
    ) -> Result<String, DomainError> {
        self.memory()
            .start_azure_cloud_streaming(project_id, connection_id, host_subscription_id, now_ms)
            .await
    }

    async fn stop_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<(), DomainError> {
        self.memory()
            .stop_cloud_streaming(project_id, connection_id)
            .await
    }

    async fn get_cloud_resource_metrics_context_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        props: &ou_db_pg::InteractionProps,
    ) -> Result<Option<ou_domain_core::cloud_parity::CloudResourceMetricsContext>, DomainError>
    {
        self.memory()
            .get_cloud_resource_metrics_context_as_caller(project_id, resource_id, props)
            .await
    }

    async fn save_cloud_connection_added_metrics(
        &self,
        project_id: &str,
        connection_id: Option<&str>,
        resource_id: &str,
        metrics: Vec<ou_domain_core::cloud_parity::CloudAddedMetric>,
    ) -> Result<(), DomainError> {
        self.memory()
            .save_cloud_connection_added_metrics(project_id, connection_id, resource_id, metrics)
            .await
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
}
