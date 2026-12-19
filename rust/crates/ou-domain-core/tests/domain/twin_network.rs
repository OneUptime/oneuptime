//! Network devices, sites, endpoints, discovery imports, linked appliances,
//! hosts, host log sessions, OpenStack notices, cloud connections, cloud
//! resource metrics, and resource AI agents on PostgreSQL through `PgCoreStore`
//! (see `twin.rs`).

use super::{key, sql, Seed, TwinStore};
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{InteractionProps, PgService};
use ou_domain_core::cloud_parity::{
    CloudAddedMetric, CloudResourceMetricsContext, StreamKeyRotationOutcome,
};
use ou_domain_core::cloud_reads::added_metric_readers::CloudAddedMetricReaders;
use ou_domain_core::cloud_reads::collection::CollectionTarget;
use ou_domain_core::cloud_reads::unreported::UnreportedTarget;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{
    CloudConnectionRecord, DomainError, HostLogSessionRecord, HostRecord, InMemoryCoreStore,
    NetworkDeviceRecord, NetworkDiscoveredDeviceRecord, NetworkDiscoveryImportRecord,
    NetworkInventoryStore, NetworkSiteRecord, OpenStackNoticeRecord, ResourceAiAgentRecord,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// A network-inventory record written before the store was next read.
pub(super) enum NetworkSeed {
    Site(NetworkSiteRecord),
    Device(NetworkDeviceRecord),
    DeviceLinks(NetworkDeviceRecord),
    Discovered(NetworkDiscoveredDeviceRecord),
    Host(HostRecord),
    HostLogSession(HostLogSessionRecord),
    OpenStackNotice(OpenStackNoticeRecord),
    CloudConnection(CloudConnectionRecord),
    ResourceAiAgent(ResourceAiAgentRecord),
}

/// Fields Node keeps in no table (or in auxiliary telemetry/ClickHouse tables
/// tests do not seed), laid over what PostgreSQL answers.
#[derive(Default)]
pub(super) struct NetworkWritten {
    devices: HashMap<String, NetworkDeviceRecord>,
    discovered: HashMap<String, NetworkDiscoveredDeviceRecord>,
    imports: HashMap<String, NetworkDiscoveryImportRecord>,
    hosts: HashMap<String, HostRecord>,
    host_log_sessions: HashMap<String, HostLogSessionRecord>,
    cloud_connections: HashMap<String, CloudConnectionRecord>,
    ai_agents: HashMap<(String, String, String), ResourceAiAgentRecord>,
}

impl NetworkSeed {
    /// After projects: root sites, then child sites, then devices/hosts/clouds,
    /// then device links, endpoints, log sessions, and AI agents.
    pub(super) const fn rank(&self) -> u8 {
        match self {
            Self::Site(site) if site.parent_site_id.is_none() => 3,
            Self::Site(_) => 4,
            Self::Device(_)
            | Self::Host(_)
            | Self::OpenStackNotice(_)
            | Self::CloudConnection(_) => 5,
            Self::DeviceLinks(_)
            | Self::Discovered(_)
            | Self::HostLogSession(_)
            | Self::ResourceAiAgent(_) => 6,
        }
    }

    pub(super) fn note(&self, written: &mut NetworkWritten) {
        match self {
            Self::Device(dev) | Self::DeviceLinks(dev) => {
                written.devices.insert(key(&dev.id), dev.clone());
            }
            Self::Discovered(ep) => {
                written.discovered.insert(key(&ep.id), ep.clone());
            }
            Self::Host(host) => {
                written.hosts.insert(key(&host.id), host.clone());
            }
            Self::HostLogSession(session) => {
                written
                    .host_log_sessions
                    .insert(key(&session.id), session.clone());
            }
            Self::CloudConnection(conn) => {
                written
                    .cloud_connections
                    .insert(key(&conn.id), conn.clone());
            }
            Self::ResourceAiAgent(agent) => {
                written.ai_agents.insert(
                    (
                        key(&agent.project_id),
                        key(&agent.resource_type),
                        key(&agent.resource_id),
                    ),
                    agent.clone(),
                );
            }
            Self::Site(_) | Self::OpenStackNotice(_) => {}
        }
    }

    pub(super) fn into_memory(self, memory: &InMemoryCoreStore) {
        match self {
            Self::Site(site) => memory.insert_network_site(site),
            Self::Device(dev) => memory.insert_network_device(dev),
            Self::DeviceLinks(_) => {}
            Self::Discovered(ep) => memory.insert_discovered_device(ep),
            Self::Host(host) => memory.insert_host(host),
            Self::HostLogSession(session) => memory.insert_host_log_session(session),
            Self::OpenStackNotice(notice) => memory.insert_openstack_notice(notice),
            Self::CloudConnection(conn) => memory.insert_cloud_connection(conn),
            Self::ResourceAiAgent(agent) => memory.insert_resource_ai_agent(agent),
        }
    }

    pub(super) async fn into_postgres(self, store: &PgCoreStore) -> Result<(), DomainError> {
        let pool = store.pool();
        match self {
            Self::Site(site) => seed_site(pool, &site).await,
            Self::Device(mut dev) => {
                // Insert device without neighbor links first; links are added at rank 6.
                dev.neighbor_device_ids.clear();
                store.upsert_network_device(dev).await
            }
            Self::DeviceLinks(dev) => {
                if dev.neighbor_device_ids.is_empty() {
                    Ok(())
                } else {
                    store.upsert_network_device(dev).await
                }
            }
            Self::Discovered(ep) => seed_discovered(store, &ep).await,
            Self::Host(host) => seed_host(pool, &host).await,
            Self::HostLogSession(session) => seed_host_log_session(pool, &session).await,
            Self::OpenStackNotice(notice) => seed_openstack_notice(pool, &notice).await,
            Self::CloudConnection(conn) => seed_cloud_connection(pool, &conn).await,
            Self::ResourceAiAgent(agent) => seed_resource_ai_agent(store, agent).await,
        }
    }
}

fn uuid(id: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(id.trim()).map_err(|e| DomainError::BadData(e.to_string()))
}

fn deterministic_uuid(namespace: &Uuid, label: &str) -> Uuid {
    let mut hasher = Sha256::new();
    hasher.update(namespace.as_bytes());
    hasher.update(label.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

async fn seed_site(pool: &PgPool, site: &NetworkSiteRecord) -> Result<(), DomainError> {
    let id = uuid(&site.id)?;
    let project_id = uuid(&site.project_id)?;
    let parent_id = site.parent_site_id.as_deref().map(uuid).transpose()?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "parentSiteId",
           "latitude", "longitude", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, $7, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
             "name" = EXCLUDED."name",
             "parentSiteId" = EXCLUDED."parentSiteId",
             "latitude" = EXCLUDED."latitude",
             "longitude" = EXCLUDED."longitude",
             "deletedAt" = NULL,
             "updatedAt" = now()"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&site.name)
    .bind(format!("site-{}", id.simple()))
    .bind(parent_id)
    .bind(site.latitude)
    .bind(site.longitude)
    .execute(pool)
    .await
    .map_err(sql)?;

    if site.active_maintenance_windows > 0 {
        let state_id = deterministic_uuid(&project_id, "twin-maint-state");
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug",
               "color", "order", "isOngoingState", "version")
               VALUES ($1, $2, 'Ongoing', $3, '#f1c40f', 1, true, 1)
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(state_id)
        .bind(project_id)
        .bind(format!("ongoing-{}", state_id.simple()))
        .execute(pool)
        .await
        .map_err(sql)?;

        for idx in 0..site.active_maintenance_windows {
            let maint_id = deterministic_uuid(&id, &format!("twin-maint-{idx}"));
            let ends_at = Utc::now() + Duration::hours(24);
            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug",
                   "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version")
                   VALUES ($1, $2, 'Maintenance', $3, $4, now() - interval '1 hour', $5, 1)
                   ON CONFLICT ("_id") DO NOTHING"#,
            )
            .bind(maint_id)
            .bind(project_id)
            .bind(format!("maint-{}", maint_id.simple()))
            .bind(state_id)
            .bind(ends_at)
            .execute(pool)
            .await
            .map_err(sql)?;

            sqlx::query(
                r#"INSERT INTO "ScheduledMaintenanceNetworkSite" ("scheduledMaintenanceId", "networkSiteId")
                   VALUES ($1, $2)
                   ON CONFLICT DO NOTHING"#,
            )
            .bind(maint_id)
            .bind(id)
            .execute(pool)
            .await
            .map_err(sql)?;
        }
    }
    Ok(())
}

/// Ensures a soft-deleted anchor `NetworkDevice` exists in `project_id` so
/// `NetworkEndpoint.attachedNetworkDeviceId` satisfies its FK without showing up
/// in `list_network_devices` or occupying any `NetworkSite`.
async fn ensure_endpoint_anchor_device(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Uuid, DomainError> {
    let anchor = deterministic_uuid(&project_id, "twin-endpoint-anchor-device");
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug",
           "version", "createdByActorType", "createdAt", "updatedAt", "deletedAt")
           VALUES ($1, $2, 'anchor', 'anchor.lan', $3, 1, 'System', now(), now(), now())
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(anchor)
    .bind(project_id)
    .bind(format!("anchor-{}", anchor.simple()))
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(anchor)
}

async fn seed_discovered(
    store: &PgCoreStore,
    ep: &NetworkDiscoveredDeviceRecord,
) -> Result<(), DomainError> {
    let pool = store.pool();
    let id = uuid(&ep.id)?;
    let project_id = uuid(&ep.project_id)?;
    let anchor = ensure_endpoint_anchor_device(pool, project_id).await?;
    let bytes = id.as_bytes();
    let mac = format!(
        "02:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    );
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "projectId", "attachedNetworkDeviceId",
           "macAddress", "hostname", "ipAddress", "lastSeenAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, $6, now(), 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
             "hostname" = EXCLUDED."hostname",
             "ipAddress" = EXCLUDED."ipAddress",
             "deletedAt" = NULL,
             "updatedAt" = now()"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(anchor)
    .bind(mac)
    .bind(&ep.hostname)
    .bind(&ep.ip_address)
    .execute(pool)
    .await
    .map_err(sql)?;

    if ep.hidden_from_map {
        store.upsert_discovered_device(ep.clone()).await?;
    }
    Ok(())
}

async fn ensure_discovery_scan(
    pool: &PgPool,
    project_id: Uuid,
    scan_id: Uuid,
) -> Result<(), DomainError> {
    let probe_id = deterministic_uuid(&project_id, "twin-scan-probe");
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "connectionStatus", "version")
           VALUES ($1, $2, 'Twin Probe', $3, '1.0.0', $4, false, 'connected', 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(probe_id)
    .bind(format!("probe-key-{}", probe_id.simple()))
    .bind(format!("probe-{}", probe_id.simple()))
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(sql)?;

    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "projectId", "probeId", "cidr", "version")
           VALUES ($1, $2, $3, '10.0.0.0/24', 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(scan_id)
    .bind(project_id)
    .bind(probe_id)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

async fn seed_host(pool: &PgPool, host: &HostRecord) -> Result<(), DomainError> {
    let id = uuid(&host.id)?;
    let project_id = uuid(&host.project_id)?;
    let collector_status = if host.needs_attention {
        "disconnected"
    } else {
        "connected"
    };
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier",
           "otelCollectorStatus", "lastSeenAt", "isCollectorHealthy", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $3, $5, now(), $6, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
             "name" = EXCLUDED."name",
             "hostIdentifier" = EXCLUDED."hostIdentifier",
             "otelCollectorStatus" = EXCLUDED."otelCollectorStatus",
             "isCollectorHealthy" = EXCLUDED."isCollectorHealthy",
             "deletedAt" = NULL,
             "updatedAt" = now()"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&host.hostname)
    .bind(format!("host-{}", id.simple()))
    .bind(collector_status)
    .bind(!host.needs_attention)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

async fn seed_host_log_session(
    pool: &PgPool,
    session: &HostLogSessionRecord,
) -> Result<(), DomainError> {
    let id = uuid(&session.id)?;
    let project_id = uuid(&session.project_id)?;
    let host_id = uuid(&session.host_id)?;
    let started_at = session
        .started_at_ms
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    let ended_at = session
        .ended_at_ms
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    sqlx::query(
        r#"INSERT INTO "HostLogSession" ("_id", "projectId", "hostId", "status",
           "startedAt", "endedAt", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Ended', $4, $5, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
             "startedAt" = EXCLUDED."startedAt",
             "endedAt" = EXCLUDED."endedAt",
             "deletedAt" = NULL,
             "updatedAt" = now()"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(host_id)
    .bind(started_at)
    .bind(ended_at)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

async fn seed_openstack_notice(
    pool: &PgPool,
    notice: &OpenStackNoticeRecord,
) -> Result<(), DomainError> {
    let id = uuid(&notice.id)?;
    let project_id = uuid(&notice.project_id)?;
    let cloud_id = uuid(&notice.cloud_id)?;
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'OpenStack Cloud', $3, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(cloud_id)
    .bind(project_id)
    .bind(format!("os-cloud-{}", cloud_id.simple()))
    .execute(pool)
    .await
    .map_err(sql)?;

    sqlx::query(
        r#"INSERT INTO "OpenStackProjectNotice" ("_id", "projectId", "openStackCloudId",
           "openStackProjectId", "isEnabled", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
             "openStackProjectId" = EXCLUDED."openStackProjectId",
             "isEnabled" = EXCLUDED."isEnabled",
             "deletedAt" = NULL,
             "updatedAt" = now()"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(cloud_id)
    .bind(&notice.title)
    .bind(notice.enabled)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

async fn seed_cloud_connection(
    pool: &PgPool,
    conn: &CloudConnectionRecord,
) -> Result<(), DomainError> {
    let id = uuid(&conn.id)?;
    let project_id = uuid(&conn.project_id)?;
    let created_at = if let Some(ref iso) = conn.stream_key_created_at {
        DateTime::parse_from_rfc3339(iso)
            .ok()
            .map(|d| d.with_timezone(&Utc))
    } else if conn.is_streaming {
        Some(Utc::now())
    } else {
        None
    };
    let hashes = conn.stream_key_hashes.clone().or_else(|| {
        conn.stream_key_hash.as_ref().map(|h| {
            json!({
                "current": { "hash": h, "createdAt": Utc::now().to_rfc3339() }
            })
        })
    });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "config",
           "secrets", "isEnabled", "streamKeyHashes", "streamKeyCreatedAt", "streamState",
           "addedMetrics", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, $5, '{}', true, $6, $7, $8, $9, 1, now(), now())
           ON CONFLICT ("_id") DO UPDATE SET
             "provider" = EXCLUDED."provider",
             "config" = EXCLUDED."config",
             "streamKeyHashes" = EXCLUDED."streamKeyHashes",
             "streamKeyCreatedAt" = EXCLUDED."streamKeyCreatedAt",
             "streamState" = EXCLUDED."streamState",
             "addedMetrics" = EXCLUDED."addedMetrics",
             "deletedAt" = NULL,
             "updatedAt" = now()"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("Cloud {}", id.simple()))
    .bind(&conn.provider)
    .bind(conn.config.clone())
    .bind(hashes)
    .bind(created_at)
    .bind(conn.stream_state.clone())
    .bind(conn.added_metrics.clone())
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

async fn ensure_cloud_resource_and_connection(
    pool: &PgPool,
    project_id: Uuid,
    resource_id: Uuid,
) -> Result<(), DomainError> {
    let conn_id = deterministic_uuid(&project_id, "twin-default-cloud-connection");
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "isEnabled", "version")
           VALUES ($1, $2, 'Twin AWS', 'aws', '{}', true, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .execute(pool)
    .await
    .map_err(sql)?;

    let arn = format!("arn:aws:ec2:us-east-1:123456789012:instance/{resource_id}");
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug",
           "resourceIdentifier", "cloudProvider", "cloudResourceType",
           "cloudAccountId", "cloudRegion", "providerResourceId",
           "cloudConnectionId", "version")
           VALUES ($1, $2, 'twin-vm', $3, $4, 'aws', 'AWS::EC2::Instance',
           '123456789012', 'us-east-1', $4, $5, 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(resource_id)
    .bind(project_id)
    .bind(format!("cr-{}", resource_id.simple()))
    .bind(arn)
    .bind(conn_id)
    .execute(pool)
    .await
    .map_err(sql)?;
    Ok(())
}

async fn seed_resource_ai_agent(
    store: &PgCoreStore,
    agent: ResourceAiAgentRecord,
) -> Result<(), DomainError> {
    if agent
        .resource_type
        .eq_ignore_ascii_case("kubernetes-cluster")
    {
        let project_id = uuid(&agent.project_id)?;
        let cluster_id = uuid(&agent.resource_id)?;
        sqlx::query(
            r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug",
               "clusterIdentifier", "version")
               VALUES ($1, $2, 'twin-cluster', $3, $3, 1)
               ON CONFLICT ("_id") DO NOTHING"#,
        )
        .bind(cluster_id)
        .bind(project_id)
        .bind(format!("k8s-{}", cluster_id.simple()))
        .execute(store.pool())
        .await
        .map_err(sql)?;
    }
    store.upsert_resource_ai_agent(agent).await
}

impl TwinStore {
    pub fn insert_network_device(&self, device: NetworkDeviceRecord) {
        let has_links = !device.neighbor_device_ids.is_empty();
        if has_links {
            self.seed(Seed::Network(NetworkSeed::DeviceLinks(device.clone())));
        }
        self.seed(Seed::Network(NetworkSeed::Device(device)));
    }

    pub fn insert_network_site(&self, site: NetworkSiteRecord) {
        self.seed(Seed::Network(NetworkSeed::Site(site)));
    }

    pub fn insert_discovered_device(&self, device: NetworkDiscoveredDeviceRecord) {
        self.seed(Seed::Network(NetworkSeed::Discovered(device)));
    }

    pub fn insert_host(&self, host: HostRecord) {
        self.seed(Seed::Network(NetworkSeed::Host(host)));
    }

    pub fn insert_host_log_session(&self, session: HostLogSessionRecord) {
        self.seed(Seed::Network(NetworkSeed::HostLogSession(session)));
    }

    pub fn insert_openstack_notice(&self, notice: OpenStackNoticeRecord) {
        self.seed(Seed::Network(NetworkSeed::OpenStackNotice(notice)));
    }

    pub fn insert_cloud_connection(&self, conn: CloudConnectionRecord) {
        self.seed(Seed::Network(NetworkSeed::CloudConnection(conn)));
    }

    pub fn insert_resource_ai_agent(&self, agent: ResourceAiAgentRecord) {
        self.seed(Seed::Network(NetworkSeed::ResourceAiAgent(agent)));
    }

    fn overlay_device(&self, mut device: NetworkDeviceRecord) -> NetworkDeviceRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.network.devices.get(&key(&device.id)).cloned())
        {
            device.latency_ms = seeded.latency_ms;
            if device.status == "Unknown" && seeded.status != "Unknown" {
                device.status = seeded.status;
            }
        }
        device
    }

    fn overlay_discovered(
        &self,
        mut ep: NetworkDiscoveredDeviceRecord,
    ) -> NetworkDiscoveredDeviceRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.network.discovered.get(&key(&ep.id)).cloned())
        {
            if ep.scan_id.is_empty() {
                ep.scan_id = seeded.scan_id;
            }
        }
        ep
    }

    fn overlay_import(
        &self,
        mut job: NetworkDiscoveryImportRecord,
    ) -> NetworkDiscoveryImportRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.network.imports.get(&key(&job.id)).cloned())
        {
            job.is_of_devices = seeded.is_of_devices;
            if job.retry_count == 0 {
                job.retry_count = seeded.retry_count;
            }
        }
        job
    }

    fn overlay_host(&self, mut host: HostRecord) -> HostRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.network.hosts.get(&key(&host.id)).cloned())
        {
            host.cloud_resource_id = seeded.cloud_resource_id;
            host.needs_attention = seeded.needs_attention;
            host.attention_reason = seeded.attention_reason;
        }
        host
    }

    fn overlay_host_log_session(&self, mut session: HostLogSessionRecord) -> HostLogSessionRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.network.host_log_sessions.get(&key(&session.id)).cloned())
        {
            if session.lines.is_empty() {
                session.lines = seeded.lines;
            }
        }
        session
    }

    fn overlay_cloud_connection(&self, mut conn: CloudConnectionRecord) -> CloudConnectionRecord {
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.network.cloud_connections.get(&key(&conn.id)).cloned())
        {
            if conn.stream_key_hint.is_none() {
                conn.stream_key_hint = seeded.stream_key_hint;
            }
        }
        conn
    }

    fn overlay_ai_agent(&self, mut agent: ResourceAiAgentRecord) -> ResourceAiAgentRecord {
        let lookup = (
            key(&agent.project_id),
            key(&agent.resource_type),
            key(&agent.resource_id),
        );
        if let Some(seeded) = self
            .written()
            .and_then(|w| w.network.ai_agents.get(&lookup).cloned())
        {
            agent.agent_key_hint = seeded.agent_key_hint;
            agent.reset_count = seeded.reset_count;
        }
        agent
    }
}

#[async_trait::async_trait]
impl NetworkInventoryStore for TwinStore {
    async fn list_network_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDeviceRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_network_devices(project_id).await;
        };
        Ok(pg
            .list_network_devices(project_id)
            .await?
            .into_iter()
            .map(|d| self.overlay_device(d))
            .collect())
    }

    async fn get_network_device(
        &self,
        project_id: &str,
        device_id: &str,
    ) -> Result<Option<NetworkDeviceRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_network_device(project_id, device_id)
                .await;
        };
        Ok(pg
            .get_network_device(project_id, device_id)
            .await?
            .map(|d| self.overlay_device(d)))
    }

    async fn upsert_network_device(&self, device: NetworkDeviceRecord) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_network_device(device).await;
        };
        if let Some(mut w) = self.written() {
            w.network.devices.insert(key(&device.id), device.clone());
        }
        pg.upsert_network_device(device).await
    }

    async fn list_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkSiteRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_network_sites(project_id).await;
        };
        pg.list_network_sites(project_id).await
    }

    async fn delete_network_site(
        &self,
        project_id: &str,
        site_id: &str,
    ) -> Result<bool, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().delete_network_site(project_id, site_id).await;
        };
        pg.delete_network_site(project_id, site_id).await
    }

    async fn list_empty_network_sites(
        &self,
        project_id: &str,
    ) -> Result<Vec<(String, String)>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_empty_network_sites(project_id).await;
        };
        pg.list_empty_network_sites(project_id).await
    }

    async fn delete_empty_network_sites(
        &self,
        project_id: &str,
        site_ids: &[String],
    ) -> Result<usize, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .delete_empty_network_sites(project_id, site_ids)
                .await;
        };
        pg.delete_empty_network_sites(project_id, site_ids).await
    }

    async fn get_network_latency_matrix(&self, project_id: &str) -> Result<Value, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_network_latency_matrix(project_id).await;
        };
        let res = pg.get_network_latency_matrix(project_id).await?;
        let has_pg_monitors = res
            .get("monitors")
            .and_then(Value::as_array)
            .is_some_and(|m| !m.is_empty());
        if has_pg_monitors {
            return Ok(res);
        }
        // Fallback for route tests that seed NetworkDevice.latency_ms without MonitorProbe rows.
        let devices = self.list_network_devices(project_id).await?;
        let monitors: Vec<Value> = devices
            .iter()
            .map(|d| json!({ "id": d.id, "name": d.name, "latencyMs": d.latency_ms }))
            .collect();
        Ok(json!({ "monitors": monitors, "probes": [], "cells": [] }))
    }

    async fn list_controller_connection_names(
        &self,
        project_id: &str,
    ) -> Result<HashMap<String, String>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .list_controller_connection_names(project_id)
                .await;
        };
        pg.list_controller_connection_names(project_id).await
    }

    async fn get_host_cloud_machine(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_host_cloud_machine(project_id, host_id)
                .await;
        };
        if let Some(found) = pg.get_host_cloud_machine(project_id, host_id).await? {
            return Ok(Some(found));
        }
        // Fallback for route tests that seed HostRecord.cloud_resource_id without CloudResource rows.
        Ok(self
            .get_host(project_id, host_id)
            .await?
            .and_then(|h| h.cloud_resource_id)
            .map(|cr| json!({ "cloudResourceId": cr })))
    }

    async fn get_host_of_cloud_resource(
        &self,
        project_id: &str,
        cloud_resource_id: &str,
    ) -> Result<Option<Value>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_host_of_cloud_resource(project_id, cloud_resource_id)
                .await;
        };
        if let Some(found) = pg
            .get_host_of_cloud_resource(project_id, cloud_resource_id)
            .await?
        {
            return Ok(Some(found));
        }
        let hosts = self.list_hosts(project_id).await?;
        Ok(hosts
            .into_iter()
            .find(|h| {
                h.cloud_resource_id
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(cloud_resource_id))
            })
            .map(|h| {
                json!({
                    "hostId": h.id,
                    "name": h.hostname,
                    "hostIdentifier": h.hostname,
                })
            }))
    }

    async fn list_hosts_needing_attention(
        &self,
        project_id: &str,
    ) -> Result<(Vec<Value>, bool), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_hosts_needing_attention(project_id).await;
        };
        let (mut rows, truncated) = pg.list_hosts_needing_attention(project_id).await?;
        let hosts = self.list_hosts(project_id).await?;
        let reasons_by_id: HashMap<String, Option<String>> = hosts
            .into_iter()
            .map(|h| (key(&h.id), h.attention_reason))
            .collect();
        for item in &mut rows {
            if let Some(obj) = item.as_object_mut() {
                if let Some(id) = obj.get("id").and_then(Value::as_str).map(key) {
                    if let Some(Some(custom_reason)) = reasons_by_id.get(&id) {
                        let hostname = obj
                            .get("hostname")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        *obj = serde_json::Map::from_iter([
                            ("id".to_string(), Value::String(id)),
                            ("hostname".to_string(), Value::String(hostname)),
                            ("reason".to_string(), Value::String(custom_reason.clone())),
                        ]);
                    }
                }
            }
        }
        Ok((rows, truncated))
    }

    async fn list_discovered_devices(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveredDeviceRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_discovered_devices(project_id).await;
        };
        Ok(pg
            .list_discovered_devices(project_id)
            .await?
            .into_iter()
            .map(|ep| self.overlay_discovered(ep))
            .collect())
    }

    async fn upsert_discovered_device(
        &self,
        device: NetworkDiscoveredDeviceRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_discovered_device(device).await;
        };
        if let Some(mut w) = self.written() {
            w.network.discovered.insert(key(&device.id), device.clone());
        }
        pg.upsert_discovered_device(device).await
    }

    async fn get_discovery_import(
        &self,
        import_id: &str,
    ) -> Result<Option<NetworkDiscoveryImportRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_discovery_import(import_id).await;
        };
        Ok(pg
            .get_discovery_import(import_id)
            .await?
            .map(|j| self.overlay_import(j)))
    }

    async fn list_discovery_imports(
        &self,
        project_id: &str,
    ) -> Result<Vec<NetworkDiscoveryImportRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_discovery_imports(project_id).await;
        };
        Ok(pg
            .list_discovery_imports(project_id)
            .await?
            .into_iter()
            .map(|j| self.overlay_import(j))
            .collect())
    }

    async fn upsert_discovery_import(
        &self,
        job: NetworkDiscoveryImportRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_discovery_import(job).await;
        };
        if let (Some(scan_raw), Ok(pid)) = (job.scan_id.as_deref(), uuid(&job.project_id)) {
            if let Ok(sid) = uuid(scan_raw) {
                ensure_discovery_scan(pg.pool(), pid, sid).await?;
            }
        }
        if let Some(mut w) = self.written() {
            w.network.imports.insert(key(&job.id), job.clone());
        }
        pg.upsert_discovery_import(job).await
    }

    async fn list_linked_appliances(&self, project_id: &str) -> Result<Vec<Value>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_linked_appliances(project_id).await;
        };
        pg.list_linked_appliances(project_id).await
    }

    async fn set_linked_appliance(
        &self,
        project_id: &str,
        appliance_id: &str,
        device_id: Option<String>,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .set_linked_appliance(project_id, appliance_id, device_id)
                .await;
        };
        pg.set_linked_appliance(project_id, appliance_id, device_id)
            .await
    }

    async fn list_hosts(&self, project_id: &str) -> Result<Vec<HostRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().list_hosts(project_id).await;
        };
        Ok(pg
            .list_hosts(project_id)
            .await?
            .into_iter()
            .map(|h| self.overlay_host(h))
            .collect())
    }

    async fn get_host(
        &self,
        project_id: &str,
        host_id: &str,
    ) -> Result<Option<HostRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().get_host(project_id, host_id).await;
        };
        Ok(pg
            .get_host(project_id, host_id)
            .await?
            .map(|h| self.overlay_host(h)))
    }

    async fn get_host_log_session(
        &self,
        project_id: &str,
        session_id: &str,
    ) -> Result<Option<HostLogSessionRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_host_log_session(project_id, session_id)
                .await;
        };
        Ok(pg
            .get_host_log_session(project_id, session_id)
            .await?
            .map(|s| self.overlay_host_log_session(s)))
    }

    async fn get_openstack_notice(
        &self,
        project_id: &str,
        notice_id: &str,
    ) -> Result<Option<OpenStackNoticeRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_openstack_notice(project_id, notice_id)
                .await;
        };
        pg.get_openstack_notice(project_id, notice_id).await
    }

    async fn upsert_openstack_notice(
        &self,
        notice: OpenStackNoticeRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_openstack_notice(notice).await;
        };
        pg.upsert_openstack_notice(notice).await
    }

    async fn get_cloud_connection(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_cloud_connection(project_id, connection_id)
                .await;
        };
        Ok(pg
            .get_cloud_connection(project_id, connection_id)
            .await?
            .map(|c| self.overlay_cloud_connection(c)))
    }

    async fn upsert_cloud_connection(
        &self,
        conn: CloudConnectionRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_cloud_connection(conn).await;
        };
        if let Some(mut w) = self.written() {
            w.network
                .cloud_connections
                .insert(key(&conn.id), conn.clone());
        }
        pg.upsert_cloud_connection(conn).await
    }

    async fn get_cloud_connection_as_caller(
        &self,
        project_id: &str,
        connection_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<CloudConnectionRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_cloud_connection_as_caller(project_id, connection_id, props)
                .await;
        };
        Ok(pg
            .get_cloud_connection_as_caller(project_id, connection_id, props)
            .await?
            .map(|c| self.overlay_cloud_connection(c)))
    }

    async fn rotate_cloud_stream_key(
        &self,
        project_id: &str,
        connection_id: &str,
        new_hash: &str,
        now_ms: i64,
        push_service_account: Option<&str>,
    ) -> Result<StreamKeyRotationOutcome, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .rotate_cloud_stream_key(
                    project_id,
                    connection_id,
                    new_hash,
                    now_ms,
                    push_service_account,
                )
                .await;
        };
        pg.rotate_cloud_stream_key(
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
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .start_azure_cloud_streaming(
                    project_id,
                    connection_id,
                    host_subscription_id,
                    now_ms,
                )
                .await;
        };
        pg.start_azure_cloud_streaming(project_id, connection_id, host_subscription_id, now_ms)
            .await
    }

    async fn stop_cloud_streaming(
        &self,
        project_id: &str,
        connection_id: &str,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .stop_cloud_streaming(project_id, connection_id)
                .await;
        };
        pg.stop_cloud_streaming(project_id, connection_id).await
    }

    async fn get_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Vec<String>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_cloud_resource_metrics(project_id, resource_id)
                .await;
        };
        pg.get_cloud_resource_metrics(project_id, resource_id).await
    }

    async fn set_cloud_resource_metrics(
        &self,
        project_id: &str,
        resource_id: &str,
        metrics: Vec<String>,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .set_cloud_resource_metrics(project_id, resource_id, metrics)
                .await;
        };
        let pid = uuid(project_id)?;
        let rid = uuid(resource_id)?;
        ensure_cloud_resource_and_connection(pg.pool(), pid, rid).await?;
        pg.set_cloud_resource_metrics(project_id, resource_id, metrics)
            .await
    }

    async fn get_cloud_resource_metrics_context_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<CloudResourceMetricsContext>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_cloud_resource_metrics_context_as_caller(project_id, resource_id, props)
                .await;
        };
        pg.get_cloud_resource_metrics_context_as_caller(project_id, resource_id, props)
            .await
    }

    async fn get_cloud_resource_collection_target(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Option<CollectionTarget>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_cloud_resource_collection_target(project_id, resource_id)
                .await;
        };
        pg.get_cloud_resource_collection_target(project_id, resource_id)
            .await
    }

    async fn get_cloud_resource_unreported_target(
        &self,
        project_id: &str,
        resource_id: &str,
    ) -> Result<Option<UnreportedTarget>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_cloud_resource_unreported_target(project_id, resource_id)
                .await;
        };
        pg.get_cloud_resource_unreported_target(project_id, resource_id)
            .await
    }

    async fn find_cloud_added_metric_readers_as_caller(
        &self,
        project_id: &str,
        resource_id: &str,
        key: &str,
        props: &InteractionProps,
        records: Option<Arc<PgService>>,
        billing_enabled: bool,
    ) -> Result<CloudAddedMetricReaders, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .find_cloud_added_metric_readers_as_caller(
                    project_id,
                    resource_id,
                    key,
                    props,
                    records,
                    billing_enabled,
                )
                .await;
        };
        pg.find_cloud_added_metric_readers_as_caller(
            project_id,
            resource_id,
            key,
            props,
            records,
            billing_enabled,
        )
        .await
    }

    async fn save_cloud_connection_added_metrics(
        &self,
        project_id: &str,
        connection_id: Option<&str>,
        resource_id: &str,
        metrics: Vec<CloudAddedMetric>,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .save_cloud_connection_added_metrics(
                    project_id,
                    connection_id,
                    resource_id,
                    metrics,
                )
                .await;
        };
        pg.save_cloud_connection_added_metrics(project_id, connection_id, resource_id, metrics)
            .await
    }

    async fn get_resource_ai_agent(
        &self,
        project_id: &str,
        resource_type: &str,
        resource_id: &str,
    ) -> Result<Option<ResourceAiAgentRecord>, DomainError> {
        let Some(pg) = self.pg().await? else {
            return self
                .memory()
                .get_resource_ai_agent(project_id, resource_type, resource_id)
                .await;
        };
        Ok(pg
            .get_resource_ai_agent(project_id, resource_type, resource_id)
            .await?
            .map(|a| self.overlay_ai_agent(a)))
    }

    async fn upsert_resource_ai_agent(
        &self,
        record: ResourceAiAgentRecord,
    ) -> Result<(), DomainError> {
        let Some(pg) = self.pg().await? else {
            return self.memory().upsert_resource_ai_agent(record).await;
        };
        if let Some(mut w) = self.written() {
            w.network.ai_agents.insert(
                (
                    key(&record.project_id),
                    key(&record.resource_type),
                    key(&record.resource_id),
                ),
                record.clone(),
            );
        }
        seed_resource_ai_agent(pg, record).await
    }
}
