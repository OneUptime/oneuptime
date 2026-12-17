//! Canonical OpenTelemetry Entity Keys & Row-Level Entity Extractors
//! (`correlation.rs`).
//!
//! Matches `Common/Utils/Telemetry/EntityKey.ts`, `DatabaseCallEntityKeys.ts`,
//! `MessagingEntityKeys.ts`, `OpenStackTraceEntityKeys.ts`, and
//! `CloudMonitoredResources.ts` byte-for-byte.

use crate::otlp_codec::{MetricItemV3, ScalarEntityKeys, SpanItemV3};
use ou_databases::endpoint::{instance_name as database_instance_name, CallerContext};
use ou_databases::resolver::{
    call_target as database_call_target, ADDRESS_ATTRIBUTES as DATABASE_ADDRESS_ATTRIBUTES,
    PORT_ATTRIBUTES as DATABASE_PORT_ATTRIBUTES, SYSTEM_ATTRIBUTES as DATABASE_SYSTEM_ATTRIBUTES,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Canonical OTel-aligned entity type vocabulary matching `Common/Types/Telemetry/EntityType.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EntityType {
    /// `service`
    Service,
    /// `host`
    Host,
    /// `container`
    Container,
    /// `k8s.cluster`
    KubernetesCluster,
    /// `k8s.namespace`
    KubernetesNamespace,
    /// `k8s.node`
    KubernetesNode,
    /// `k8s.pod`
    KubernetesPod,
    /// `k8s.deployment`
    KubernetesDeployment,
    /// `ceph.cluster`
    CephCluster,
    /// `proxmox.cluster`
    ProxmoxCluster,
    /// `proxmox.node`
    ProxmoxNode,
    /// `proxmox.guest`
    ProxmoxGuest,
    /// `vmware.vcenter`
    VMwareVCenter,
    /// `vmware.cluster`
    VMwareCluster,
    /// `vmware.host`
    VMwareHost,
    /// `vmware.vm`
    VMwareVirtualMachine,
    /// `vmware.datastore`
    VMwareDatastore,
    /// `docker.swarm.cluster`
    DockerSwarmCluster,
    /// `docker.swarm.node`
    DockerSwarmNode,
    /// `docker.swarm.service`
    DockerSwarmService,
    /// `storage.array`
    StorageArray,
    /// `xcp_ng.pool`
    XcpNgPool,
    /// `database.server`
    DatabaseServer,
    /// `message.queue`
    MessageQueue,
    /// `openstack.cloud`
    OpenStackCloud,
    /// `openstack.hypervisor`
    OpenStackHypervisor,
    /// `openstack.instance`
    OpenStackInstance,
    /// `openstack.resource`
    OpenStackResource,
    /// `cloud.resource`
    CloudResource,
}

impl EntityType {
    /// Exact dotted wire string hashed into entity key preimages.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Service => "service",
            Self::Host => "host",
            Self::Container => "container",
            Self::KubernetesCluster => "k8s.cluster",
            Self::KubernetesNamespace => "k8s.namespace",
            Self::KubernetesNode => "k8s.node",
            Self::KubernetesPod => "k8s.pod",
            Self::KubernetesDeployment => "k8s.deployment",
            Self::CephCluster => "ceph.cluster",
            Self::ProxmoxCluster => "proxmox.cluster",
            Self::ProxmoxNode => "proxmox.node",
            Self::ProxmoxGuest => "proxmox.guest",
            Self::VMwareVCenter => "vmware.vcenter",
            Self::VMwareCluster => "vmware.cluster",
            Self::VMwareHost => "vmware.host",
            Self::VMwareVirtualMachine => "vmware.vm",
            Self::VMwareDatastore => "vmware.datastore",
            Self::DockerSwarmCluster => "docker.swarm.cluster",
            Self::DockerSwarmNode => "docker.swarm.node",
            Self::DockerSwarmService => "docker.swarm.service",
            Self::StorageArray => "storage.array",
            Self::XcpNgPool => "xcp_ng.pool",
            Self::DatabaseServer => "database.server",
            Self::MessageQueue => "message.queue",
            Self::OpenStackCloud => "openstack.cloud",
            Self::OpenStackHypervisor => "openstack.hypervisor",
            Self::OpenStackInstance => "openstack.instance",
            Self::OpenStackResource => "openstack.resource",
            Self::CloudResource => "cloud.resource",
        }
    }
}

/// Canonicalizes an entity identifying attribute value: trimmed and lowercased.
pub fn canonicalize_entity_value(value: &str) -> String {
    value.trim().to_lowercase()
}

/// Escapes `\`, `|`, and `=` with a leading `\` so key preimages are injective.
pub fn escape_identity_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        if matches!(ch, '\\' | '|' | '=') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Computes the exact 16-lowercase-hex-char SHA-256 canonical entity key matching
/// `Common/Utils/Telemetry/EntityKey.ts::computeEntityKey`.
///
/// Preimage: `<project_id>|<entity_type>|<sorted escaped k=escaped(canonical(v)) joined by |>`.
pub fn entity_key(
    project_id: &str,
    entity_type: EntityType,
    attrs: &BTreeMap<String, String>,
) -> String {
    let mut preimage = String::with_capacity(project_id.len() + 64);
    preimage.push_str(project_id);
    preimage.push('|');
    preimage.push_str(entity_type.as_str());
    preimage.push('|');

    for (idx, (k, v)) in attrs.iter().enumerate() {
        if idx > 0 {
            preimage.push('|');
        }
        preimage.push_str(&escape_identity_token(k));
        preimage.push('=');
        preimage.push_str(&escape_identity_token(&canonicalize_entity_value(v)));
    }

    let digest = Sha256::digest(preimage.as_bytes());
    hex::encode(&digest[..8])
}

fn non_empty_attr<'a>(attrs: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    attrs
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Extracts resource-level entity keys and the 6 scalar entity key columns from
/// raw (unprefixed) resource attributes.
pub fn extract_resource_entity_keys(
    project_id: &str,
    resource_attrs: &BTreeMap<String, String>,
) -> (Vec<String>, ScalarEntityKeys) {
    let mut entity_keys = Vec::new();
    let mut scalar = ScalarEntityKeys::default();

    let mut push_key = |k: String| entity_keys.push(k);

    if let Some(svc_name) = non_empty_attr(resource_attrs, "service.name") {
        let mut id = BTreeMap::new();
        id.insert("service.name".to_string(), svc_name.to_string());
        if let Some(ns) = non_empty_attr(resource_attrs, "service.namespace") {
            id.insert("service.namespace".to_string(), ns.to_string());
        }
        let k = entity_key(project_id, EntityType::Service, &id);
        scalar.service_entity_key = k.clone();
        push_key(k);
    }

    if let Some(host_name) = non_empty_attr(resource_attrs, "host.name") {
        let mut id = BTreeMap::new();
        id.insert("host.name".to_string(), host_name.to_string());
        let k = entity_key(project_id, EntityType::Host, &id);
        scalar.host_entity_key = k.clone();
        push_key(k);
    }

    let k8s_cluster = non_empty_attr(resource_attrs, "k8s.cluster.name");
    let k8s_ns = non_empty_attr(resource_attrs, "k8s.namespace.name");

    if let Some(cluster) = k8s_cluster {
        let mut id = BTreeMap::new();
        id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        let k = entity_key(project_id, EntityType::KubernetesCluster, &id);
        scalar.k8s_cluster_entity_key = k.clone();
        push_key(k);
    }

    if let Some(node) = non_empty_attr(resource_attrs, "k8s.node.name") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("k8s.node.name".to_string(), node.to_string());
        let k = entity_key(project_id, EntityType::KubernetesNode, &id);
        scalar.k8s_node_entity_key = k.clone();
        push_key(k);
    }

    if let Some(pod) = non_empty_attr(resource_attrs, "k8s.pod.name") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        if let Some(ns) = k8s_ns {
            id.insert("k8s.namespace.name".to_string(), ns.to_string());
        }
        id.insert("k8s.pod.name".to_string(), pod.to_string());
        let k = entity_key(project_id, EntityType::KubernetesPod, &id);
        scalar.k8s_pod_entity_key = k.clone();
        push_key(k);
    }

    if let Some(ns) = k8s_ns {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("k8s.namespace.name".to_string(), ns.to_string());
        push_key(entity_key(project_id, EntityType::KubernetesNamespace, &id));
    }

    if let Some(deployment) = non_empty_attr(resource_attrs, "k8s.deployment.name") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        if let Some(ns) = k8s_ns {
            id.insert("k8s.namespace.name".to_string(), ns.to_string());
        }
        id.insert("k8s.deployment.name".to_string(), deployment.to_string());
        push_key(entity_key(
            project_id,
            EntityType::KubernetesDeployment,
            &id,
        ));
    }

    if let Some(container_id) = non_empty_attr(resource_attrs, "container.id") {
        let mut id = BTreeMap::new();
        id.insert("container.id".to_string(), container_id.to_string());
        let k = entity_key(project_id, EntityType::Container, &id);
        scalar.container_entity_key = k.clone();
        push_key(k);
    }

    // Ceph cluster (`ceph.cluster.name`, matches `EntityKey.keyForCephCluster`).
    if let Some(ceph_cluster) = non_empty_attr(resource_attrs, "ceph.cluster.name") {
        let mut id = BTreeMap::new();
        id.insert("ceph.cluster.name".to_string(), ceph_cluster.to_string());
        push_key(entity_key(project_id, EntityType::CephCluster, &id));
    }

    // Proxmox VE cluster / node / guest (`proxmox.cluster.name`, matches `EntityKey.keyForProxmoxCluster`).
    let proxmox_cluster = non_empty_attr(resource_attrs, "proxmox.cluster.name");
    if let Some(cluster) = proxmox_cluster {
        let mut id = BTreeMap::new();
        id.insert("proxmox.cluster.name".to_string(), cluster.to_string());
        push_key(entity_key(project_id, EntityType::ProxmoxCluster, &id));
    }
    let proxmox_node = non_empty_attr(resource_attrs, "proxmox.node.name");
    if let Some(node) = proxmox_node {
        let mut id = BTreeMap::new();
        if let Some(cluster) = proxmox_cluster {
            id.insert("proxmox.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("proxmox.node.name".to_string(), node.to_string());
        push_key(entity_key(project_id, EntityType::ProxmoxNode, &id));
    }
    if let Some(vmid) = non_empty_attr(resource_attrs, "proxmox.guest.vmid") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = proxmox_cluster {
            id.insert("proxmox.cluster.name".to_string(), cluster.to_string());
        }
        if let Some(node) = proxmox_node {
            id.insert("proxmox.node.name".to_string(), node.to_string());
        }
        id.insert("proxmox.guest.vmid".to_string(), vmid.to_string());
        push_key(entity_key(project_id, EntityType::ProxmoxGuest, &id));
    }

    // VMware vSphere (`vmware.vcenter.name` + children, matches `EntityKey.keyForVMwareVCenter`).
    let vmware_vcenter = non_empty_attr(resource_attrs, "vmware.vcenter.name");
    if let Some(vcenter) = vmware_vcenter {
        let mut id = BTreeMap::new();
        id.insert("vmware.vcenter.name".to_string(), vcenter.to_string());
        push_key(entity_key(project_id, EntityType::VMwareVCenter, &id));
    }
    if let Some(vc_cluster) = non_empty_attr(resource_attrs, "vcenter.cluster.name") {
        let mut id = BTreeMap::new();
        if let Some(vcenter) = vmware_vcenter {
            id.insert("vmware.vcenter.name".to_string(), vcenter.to_string());
        }
        id.insert("vcenter.cluster.name".to_string(), vc_cluster.to_string());
        push_key(entity_key(project_id, EntityType::VMwareCluster, &id));
    }
    if let Some(vc_host) = non_empty_attr(resource_attrs, "vcenter.host.name") {
        let mut id = BTreeMap::new();
        if let Some(vcenter) = vmware_vcenter {
            id.insert("vmware.vcenter.name".to_string(), vcenter.to_string());
        }
        id.insert("vcenter.host.name".to_string(), vc_host.to_string());
        push_key(entity_key(project_id, EntityType::VMwareHost, &id));
    }
    if let Some(vc_vm) = non_empty_attr(resource_attrs, "vcenter.vm.id")
        .or_else(|| non_empty_attr(resource_attrs, "vcenter.vm_template.id"))
    {
        let mut id = BTreeMap::new();
        if let Some(vcenter) = vmware_vcenter {
            id.insert("vmware.vcenter.name".to_string(), vcenter.to_string());
        }
        id.insert("vcenter.vm.id".to_string(), vc_vm.to_string());
        push_key(entity_key(
            project_id,
            EntityType::VMwareVirtualMachine,
            &id,
        ));
    }
    if let Some(vc_ds) = non_empty_attr(resource_attrs, "vcenter.datastore.name") {
        let mut id = BTreeMap::new();
        if let Some(vcenter) = vmware_vcenter {
            id.insert("vmware.vcenter.name".to_string(), vcenter.to_string());
        }
        id.insert("vcenter.datastore.name".to_string(), vc_ds.to_string());
        push_key(entity_key(project_id, EntityType::VMwareDatastore, &id));
    }

    // Docker Swarm (`docker.swarm.cluster.name` + children, matches `EntityKey.keyForDockerSwarmCluster`).
    let swarm_cluster = non_empty_attr(resource_attrs, "docker.swarm.cluster.name");
    if let Some(cluster) = swarm_cluster {
        let mut id = BTreeMap::new();
        id.insert("docker.swarm.cluster.name".to_string(), cluster.to_string());
        push_key(entity_key(project_id, EntityType::DockerSwarmCluster, &id));
    }
    if let Some(swarm_node) = non_empty_attr(resource_attrs, "docker.swarm.node.id") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = swarm_cluster {
            id.insert("docker.swarm.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("docker.swarm.node.id".to_string(), swarm_node.to_string());
        push_key(entity_key(project_id, EntityType::DockerSwarmNode, &id));
    }
    if let Some(swarm_svc) = non_empty_attr(resource_attrs, "docker.swarm.service.id") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = swarm_cluster {
            id.insert("docker.swarm.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("docker.swarm.service.id".to_string(), swarm_svc.to_string());
        push_key(entity_key(project_id, EntityType::DockerSwarmService, &id));
    }

    // Storage Array (`storage.array.name`, matches `EntityKey.keyForStorageArray`).
    if let Some(arr_name) = non_empty_attr(resource_attrs, "storage.array.name") {
        let mut id = BTreeMap::new();
        id.insert("storage.array.name".to_string(), arr_name.to_string());
        push_key(entity_key(project_id, EntityType::StorageArray, &id));
    }

    // XCP-ng Pool (`xcp_ng.pool.id`, matches `EntityKey.keyForXcpNgPool`).
    if let Some(pool_id) = non_empty_attr(resource_attrs, "xcp_ng.pool.id") {
        let mut id = BTreeMap::new();
        id.insert("xcp_ng.pool.id".to_string(), pool_id.to_string());
        push_key(entity_key(project_id, EntityType::XcpNgPool, &id));
    }

    // OpenStack Cloud / Hypervisor / Instance.
    let os_cloud = non_empty_attr(resource_attrs, "openstack.cloud.name");
    if let Some(cloud) = os_cloud {
        let mut id = BTreeMap::new();
        id.insert("openstack.cloud.name".to_string(), cloud.to_string());
        push_key(entity_key(project_id, EntityType::OpenStackCloud, &id));
    }
    if let Some(hv) = non_empty_attr(resource_attrs, "openstack.hypervisor.hostname") {
        let mut id = BTreeMap::new();
        if let Some(cloud) = os_cloud {
            id.insert("openstack.cloud.name".to_string(), cloud.to_string());
        }
        id.insert("openstack.hypervisor.hostname".to_string(), hv.to_string());
        push_key(entity_key(project_id, EntityType::OpenStackHypervisor, &id));
    }
    if let Some(inst) = non_empty_attr(resource_attrs, "openstack.instance.id") {
        let mut id = BTreeMap::new();
        if let Some(cloud) = os_cloud {
            id.insert("openstack.cloud.name".to_string(), cloud.to_string());
        }
        id.insert("openstack.instance.id".to_string(), inst.to_string());
        push_key(entity_key(project_id, EntityType::OpenStackInstance, &id));
    }

    // DatabaseServer row key (`oneuptime.database.server.id`, matches `EntityKey.keyForDatabaseServerRow`).
    if let Some(db_row_id) = non_empty_attr(resource_attrs, "oneuptime.database.server.id") {
        let mut id = BTreeMap::new();
        id.insert(
            "oneuptime.database.server.id".to_string(),
            db_row_id.to_string(),
        );
        push_key(entity_key(project_id, EntityType::DatabaseServer, &id));
    }

    // Keys of different entity types differ unless their hashes collide; the
    // first of any such pair is kept.
    let mut seen = HashSet::new();
    entity_keys.retain(|k| seen.insert(k.clone()));
    (entity_keys, scalar)
}

/// Computes `database.server` endpoint key (engine-agnostic).
pub fn key_for_database_endpoint(
    project_id: &str,
    host: &str,
    port: Option<u16>,
    k8s_cluster: Option<&str>,
) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("server.address".to_string(), host.to_string());
    if let Some(p) = port {
        attrs.insert("server.port".to_string(), p.to_string());
    }
    if let Some(c) = k8s_cluster.map(str::trim).filter(|s| !s.is_empty()) {
        attrs.insert("k8s.cluster.name".to_string(), c.to_string());
    }
    entity_key(project_id, EntityType::DatabaseServer, &attrs)
}

/// Computes `message.queue` key (`messaging.system` + `messaging.destination.name` + optional broker scope).
pub fn key_for_message_queue(
    project_id: &str,
    system: &str,
    destination: &str,
    broker_scope: Option<&str>,
) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("messaging.system".to_string(), system.to_string());
    attrs.insert(
        "messaging.destination.name".to_string(),
        destination.to_string(),
    );
    if let Some(scope) = broker_scope.map(str::trim).filter(|s| !s.is_empty()) {
        attrs.insert(
            "oneuptime.messaging.broker.scope".to_string(),
            scope.to_string(),
        );
    }
    entity_key(project_id, EntityType::MessageQueue, &attrs)
}

/// Computes `openstack.resource` key.
pub fn key_for_openstack_resource(
    project_id: &str,
    cloud_name: &str,
    kind: &str,
    id: &str,
) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("openstack.cloud.name".to_string(), cloud_name.to_string());
    attrs.insert("openstack.resource.kind".to_string(), kind.to_string());
    attrs.insert("openstack.resource.id".to_string(), id.to_string());
    entity_key(project_id, EntityType::OpenStackResource, &attrs)
}

fn is_scrubbed_or_loopback(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.contains("[redacted]")
        || lower.contains("[hashed:")
        || lower.contains("***")
        || matches!(
            lower.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "0.0.0.0"
        )
}

// ============================================================================
// 1. DatabaseCallEntityKeys
// ============================================================================

/// The resource a row was sent with, as its `resource.` attributes hold it
/// (`DatabaseCallerSource`): who calls the database.
fn database_caller(attrs: &BTreeMap<String, String>) -> CallerContext {
    let resource: BTreeMap<String, String> = attrs
        .iter()
        .filter_map(|(key, value)| {
            Some((key.strip_prefix("resource.")?.to_string(), value.clone()))
        })
        .collect();
    CallerContext::of(&resource)
}

/// `buildMemoKey`: every input the resolver reads, so two calls that could reach two
/// databases never share an answer. The SQL Server instance is the one it works out, and
/// only for SQL Server (`readMemoInstanceName`).
fn database_memo_key(
    attrs: &BTreeMap<String, String>,
    caller: &CallerContext,
) -> Vec<Option<String>> {
    let attribute = |key: &str| attrs.get(key).cloned();
    let instance = DATABASE_SYSTEM_ATTRIBUTES
        .iter()
        .filter_map(|key| attrs.get(*key))
        .find_map(|system| database_instance_name(system, &attribute));
    [
        caller.kubernetes_namespace.clone(),
        caller.kubernetes_cluster_name.clone(),
        caller.host_name.clone(),
        Some(caller.is_ephemeral.to_string()),
        Some(caller.runs_in_kubernetes.to_string()),
    ]
    .into_iter()
    .chain(
        DATABASE_SYSTEM_ATTRIBUTES
            .iter()
            .chain(DATABASE_ADDRESS_ATTRIBUTES.iter())
            .chain(DATABASE_PORT_ATTRIBUTES.iter())
            .map(|key| attrs.get(*key).cloned()),
    )
    .chain([instance])
    .collect()
}

/// The keys of the databases rows call (`DatabaseCallEntityKeys.ts`): each `CLIENT` span
/// with `db.system.name` or `db.system`, and each `db.client.*` reading, gets the key of the
/// database it reaches, worked out by Node's resolver (`resolveDatabaseCallTarget`) from the
/// row's attributes and the resource that sent it. A database's page finds the calls made
/// to it by that key. One per request: the answers are remembered, since a request's rows
/// usually call a handful of databases.
#[derive(Debug)]
pub struct DatabaseCallEntityKeys {
    project_id: String,
    memo: HashMap<Vec<Option<String>>, Option<String>>,
}

impl DatabaseCallEntityKeys {
    const MAX_MEMO: usize = 10_000;

    /// Creates a per-request resolver for `project_id`.
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            memo: HashMap::new(),
        }
    }

    /// `getEntityKey`: the key of the database a row's attributes say it calls; none for a
    /// row that names no engine, or no address that is one database (a loopback name, a
    /// scrubbed value, a name only the caller's own machine resolves).
    pub fn resolve_key(&mut self, attrs: &BTreeMap<String, String>) -> Option<String> {
        // `hasDatabaseSystem`: nothing else is read of a row that names no engine.
        if !DATABASE_SYSTEM_ATTRIBUTES
            .iter()
            .any(|key| attrs.get(*key).is_some_and(|value| !value.is_empty()))
        {
            return None;
        }
        let caller = database_caller(attrs);
        let memo_key = database_memo_key(attrs, &caller);
        if let Some(cached) = self.memo.get(&memo_key) {
            return cached.clone();
        }
        let attribute = |key: &str| attrs.get(key).cloned();
        let key = database_call_target(&attribute, &caller).map(|target| {
            key_for_database_endpoint(
                &self.project_id,
                &target.endpoint.host,
                target.endpoint.port,
                target.endpoint.kubernetes_cluster_name.as_deref(),
            )
        });
        if self.memo.len() < Self::MAX_MEMO {
            self.memo.insert(memo_key, key.clone());
        }
        key
    }

    /// `appendToClientSpanRow`: a `CLIENT` span's database key, added once.
    pub fn append_to_span(&mut self, span: &mut SpanItemV3) -> bool {
        if span.kind.as_deref() != Some("SPAN_KIND_CLIENT") {
            return false;
        }
        let Some(key) = self.resolve_key(&span.attributes) else {
            return false;
        };
        if span.entity_keys.contains(&key) {
            return false;
        }
        span.entity_keys.push(key);
        true
    }

    /// `appendToDatabaseClientMetricRow`: a `db.client.*` reading's database key, added
    /// once.
    pub fn append_to_metric(&mut self, metric: &mut MetricItemV3) -> bool {
        if !metric.name.starts_with("db.client.") {
            return false;
        }
        let Some(key) = self.resolve_key(&metric.attributes) else {
            return false;
        };
        if metric.entity_keys.contains(&key) {
            return false;
        }
        metric.entity_keys.push(key);
        true
    }
}

// ============================================================================
// 2. MessagingEntityKeys
// ============================================================================

/// Curated messaging broker & client metric prefixes / names.
const CURATED_MESSAGING_METRIC_PREFIXES: &[&str] = &[
    "messaging.",
    "kafka.",
    "rabbitmq.",
    "aws.sqs.",
    "aws.sns.",
    "gcp.pubsub.",
    "azure.servicebus.",
    "azure.eventhub.",
    "pulsar.",
    "rocketmq.",
];

/// A messaging system's name as Node's `normalizeMessagingSystem`
/// (`MessagingSystem.ts`) gives it: an alias maps to its descriptor's system,
/// and a name no descriptor knows is kept, lowercased.
fn normalize_messaging_system(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let system = match lower.as_str() {
        "aws.sqs" | "amazonsqs" | "sqs" => "aws_sqs",
        "aws_sns" | "amazonsns" | "sns" => "aws.sns",
        "gcp.pubsub" | "pubsub" | "google_pubsub" => "gcp_pubsub",
        "azure_servicebus" | "azure.servicebus" | "microsoft.servicebus" => "servicebus",
        "azure_eventhubs" | "azure.eventhubs" | "microsoft.eventhub" => "eventhubs",
        "azure_eventgrid" | "azure.eventgrid" | "microsoft.eventgrid" => "eventgrid",
        "artemis" | "activemq_artemis" => "activemq",
        "apache_pulsar" => "pulsar",
        "jetstream" => "nats",
        _ => return lower,
    };
    system.to_string()
}

/// Per-request memoized message queue entity key resolver for non-`SERVER`
/// messaging spans and curated/attribute messaging metrics.
#[derive(Debug)]
pub struct MessagingEntityKeys {
    project_id: String,
    memo: HashMap<(String, String, String), Option<String>>,
}

impl MessagingEntityKeys {
    const MAX_MEMO: usize = 10_000;

    /// Creates a new messaging resolver for `project_id`.
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            memo: HashMap::new(),
        }
    }

    /// Returns `true` if the metric name is a curated messaging metric or carries `messaging.system`.
    pub fn is_messaging_metric(metric_name: &str, attrs: &BTreeMap<String, String>) -> bool {
        let lower = metric_name.trim().to_ascii_lowercase();
        CURATED_MESSAGING_METRIC_PREFIXES
            .iter()
            .any(|p| lower.starts_with(p))
            || non_empty_attr(attrs, "messaging.system").is_some()
    }

    /// Resolves a `message.queue` entity key from span or metric attributes.
    pub fn resolve_key(
        &mut self,
        metric_name: Option<&str>,
        attrs: &BTreeMap<String, String>,
    ) -> Option<String> {
        let raw_system = non_empty_attr(attrs, "messaging.system")
            .or_else(|| {
                non_empty_attr(attrs, "az.namespace").filter(|ns| {
                    ns.eq_ignore_ascii_case("Microsoft.ServiceBus")
                        || ns.eq_ignore_ascii_case("Microsoft.EventHub")
                })
            })
            .or_else(|| {
                let mn = metric_name?.trim().to_ascii_lowercase();
                if mn.starts_with("kafka.") {
                    Some("kafka")
                } else if mn.starts_with("rabbitmq.") {
                    Some("rabbitmq")
                } else if mn.starts_with("aws.sqs.") {
                    Some("aws_sqs")
                } else if mn.starts_with("gcp.pubsub.") {
                    Some("gcp_pubsub")
                } else if mn.starts_with("azure.servicebus.")
                    || mn.starts_with("messaging.servicebus.")
                {
                    Some("servicebus")
                } else if mn.starts_with("azure.eventhub.") {
                    Some("eventhubs")
                } else {
                    None
                }
            })?;

        if non_empty_attr(attrs, "messaging.destination.temporary")
            .is_some_and(|v| v.eq_ignore_ascii_case("true"))
        {
            return None;
        }

        let destination = non_empty_attr(attrs, "messaging.destination.name")
            .or_else(|| non_empty_attr(attrs, "messaging.destination"))
            .or_else(|| non_empty_attr(attrs, "messaging.kafka.destination.topic"))
            .or_else(|| non_empty_attr(attrs, "topic"))
            .or_else(|| non_empty_attr(attrs, "queue"))
            .or_else(|| {
                non_empty_attr(attrs, "url")
                    .and_then(|u| u.trim_end_matches('/').rsplit('/').next())
                    .filter(|seg| !seg.is_empty())
            })?;

        if is_scrubbed_or_loopback(destination) || destination.len() > 255 {
            return None;
        }

        let system = normalize_messaging_system(raw_system);
        let broker_scope = if matches!(system.as_str(), "servicebus" | "eventhubs") {
            non_empty_attr(attrs, "server.address")
                .or_else(|| non_empty_attr(attrs, "messaging.azure.namespace"))
                .or_else(|| non_empty_attr(attrs, "azure.servicebus.namespace"))
                .filter(|s| !is_scrubbed_or_loopback(s))
        } else {
            None
        };

        let memo_key = (
            system.clone(),
            destination.to_ascii_lowercase(),
            broker_scope.unwrap_or("").to_ascii_lowercase(),
        );
        if let Some(cached) = self.memo.get(&memo_key) {
            return cached.clone();
        }

        let key = Some(key_for_message_queue(
            &self.project_id,
            &system,
            destination,
            broker_scope,
        ));
        if self.memo.len() < Self::MAX_MEMO {
            self.memo.insert(memo_key, key.clone());
        }
        key
    }

    /// Appends `message.queue` entity key to non-`SERVER` messaging spans.
    pub fn append_to_span(&mut self, span: &mut SpanItemV3) -> bool {
        if span.kind.as_deref() == Some("SPAN_KIND_SERVER") {
            return false;
        }
        let Some(key) = self.resolve_key(None, &span.attributes) else {
            return false;
        };
        if span.entity_keys.contains(&key) {
            return false;
        }
        span.entity_keys.push(key);
        true
    }

    /// Appends `message.queue` entity key to messaging metric datapoints.
    pub fn append_to_metric(&mut self, metric: &mut MetricItemV3) -> bool {
        if !Self::is_messaging_metric(&metric.name, &metric.attributes) {
            return false;
        }
        let Some(key) = self.resolve_key(Some(&metric.name), &metric.attributes) else {
            return false;
        };
        if metric.entity_keys.contains(&key) {
            return false;
        }
        metric.entity_keys.push(key);
        true
    }
}

// ============================================================================
// 3. OpenStackTraceEntityKeys
// ============================================================================

/// Mapping of OpenStack OSProfiler span attribute keys to resource kind slugs.
const OPENSTACK_RESOURCE_ATTRS: &[(&str, &str)] = &[
    ("openstack.instance.id", "instance"),
    ("openstack.volume.id", "volume"),
    ("openstack.network.id", "network"),
    ("openstack.router.id", "router"),
    ("openstack.port.id", "port"),
    ("openstack.image.id", "image"),
    ("openstack.snapshot.id", "snapshot"),
    ("openstack.subnet.id", "subnet"),
];

/// Per-request OpenStack trace entity key extractor for spans carrying
/// `openstack.cloud.name` (or `resource.openstack.cloud.name`).
#[derive(Debug)]
pub struct OpenStackTraceEntityKeys {
    project_id: String,
    memo: HashMap<(String, String, String), String>,
}

impl OpenStackTraceEntityKeys {
    const MAX_MEMO: usize = 10_000;

    /// Creates a new OpenStack span extractor for `project_id`.
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            memo: HashMap::new(),
        }
    }

    /// Appends `openstack.resource` keys to a span row; returns count of keys added.
    pub fn append_to_span(&mut self, span: &mut SpanItemV3) -> usize {
        let Some(cloud_name) = non_empty_attr(&span.attributes, "openstack.cloud.name")
            .or_else(|| non_empty_attr(&span.attributes, "resource.openstack.cloud.name"))
            .map(ToString::to_string)
        else {
            return 0;
        };

        let mut to_add = Vec::new();
        for &(attr_key, kind) in OPENSTACK_RESOURCE_ATTRS {
            if let Some(id) = non_empty_attr(&span.attributes, attr_key) {
                if !is_scrubbed_or_loopback(id) {
                    let memo_key = (cloud_name.clone(), kind.to_string(), id.to_string());
                    let key = if let Some(cached) = self.memo.get(&memo_key) {
                        cached.clone()
                    } else {
                        let computed =
                            key_for_openstack_resource(&self.project_id, &cloud_name, kind, id);
                        if self.memo.len() < Self::MAX_MEMO {
                            self.memo.insert(memo_key, computed.clone());
                        }
                        computed
                    };
                    if !span.entity_keys.contains(&key) && !to_add.contains(&key) {
                        to_add.push(key);
                    }
                }
            }
        }

        let added = to_add.len();
        span.entity_keys.extend(to_add);
        added
    }
}

// ============================================================================
// 4. CloudMonitoredResources (AWS CloudWatch, Azure Monitor, GCP Cloud Monitoring)
// ============================================================================

/// Cloud monitoring telemetry provider source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CloudMonitoringSource {
    /// AWS CloudWatch metric streams / receivers.
    AwsCloudWatch,
    /// Azure Monitor receiver.
    AzureMonitor,
    /// GCP Cloud Monitoring receiver.
    GoogleCloudMonitoring,
}

/// Discovered cloud resource extracted from a cloud-monitoring metric datapoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudMonitoredResource {
    /// Cloud monitoring source.
    pub source: CloudMonitoringSource,
    /// Stable dedup identity key.
    pub identity_key: String,
    /// Resource provider (`"aws"`, `"azure"`, `"gcp"`).
    pub provider: String,
    /// Resource type (e.g. `"AWS/EC2"`, `"microsoft.compute/virtualmachines"`, `"gce_instance"`).
    pub resource_type: String,
    /// Cloud resource identifier (instance ID, Azure ARM resource ID, GCP instance ID, etc.).
    pub resource_id: String,
    /// Optional cloud account / subscription / project ID.
    pub account_id: Option<String>,
    /// Optional cloud region / location.
    pub region: Option<String>,
}

/// Bounded per-request cloud monitored resource discovery collector.
#[derive(Debug, Default)]
pub struct CloudMonitoredResources {
    resources: BTreeMap<String, CloudMonitoredResource>,
}

impl CloudMonitoredResources {
    /// Maximum distinct resources collected per ingest request.
    pub const MAX_RESOURCES_PER_REQUEST: usize = 5_000;

    /// Creates an empty collector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inspects a FINAL metric row (post-drop/scrub/pipeline) and records any
    /// discovered AWS CloudWatch, Azure Monitor, or GCP Cloud Monitoring resource.
    pub fn observe_metric(&mut self, metric: &MetricItemV3) -> bool {
        let Some(res) = resolve_cloud_monitored_resource(&metric.name, &metric.attributes) else {
            return false;
        };
        if !self.resources.contains_key(&res.identity_key)
            && self.resources.len() < Self::MAX_RESOURCES_PER_REQUEST
        {
            self.resources.insert(res.identity_key.clone(), res);
        }
        true
    }

    /// Returns all distinct cloud resources discovered in this request.
    pub fn resources(&self) -> Vec<CloudMonitoredResource> {
        self.resources.values().cloned().collect()
    }
}

/// Pure cloud-resource resolver for AWS CloudWatch, Azure Monitor, and GCP Cloud Monitoring.
pub fn resolve_cloud_monitored_resource(
    metric_name: &str,
    attrs: &BTreeMap<String, String>,
) -> Option<CloudMonitoredResource> {
    // 1. Azure Monitor (`azure.resource_id` or `resource_id` starting with `/subscriptions/`)
    if let Some(arm_id) = non_empty_attr(attrs, "azure.resource_id")
        .or_else(|| non_empty_attr(attrs, "resource_id"))
        .filter(|id| id.to_ascii_lowercase().starts_with("/subscriptions/"))
    {
        if is_scrubbed_or_loopback(arm_id) {
            return None;
        }
        let lower = arm_id.to_ascii_lowercase();
        let parts: Vec<&str> = lower.split('/').collect();
        let sub_id = parts.get(2).map(|s| (*s).to_string());
        let resource_type = parts
            .iter()
            .position(|&p| p == "providers")
            .and_then(|idx| {
                let ns = parts.get(idx + 1)?;
                let typ = parts.get(idx + 2)?;
                Some(format!("{ns}/{typ}"))
            })
            .unwrap_or_else(|| "azure.resource".to_string());
        return Some(CloudMonitoredResource {
            source: CloudMonitoringSource::AzureMonitor,
            identity_key: format!("azure|{lower}"),
            provider: "azure".to_string(),
            resource_type,
            resource_id: arm_id.to_string(),
            account_id: non_empty_attr(attrs, "azure.subscription_id")
                .map(ToString::to_string)
                .or(sub_id),
            region: non_empty_attr(attrs, "location")
                .or_else(|| non_empty_attr(attrs, "resource.cloud.region"))
                .map(ToString::to_string),
        });
    }

    // 2. AWS CloudWatch (`aws.cloudwatch.namespace` or `resource.service.namespace` starting with `AWS/`)
    if let Some(ns) = non_empty_attr(attrs, "aws.cloudwatch.namespace").or_else(|| {
        non_empty_attr(attrs, "resource.service.namespace").filter(|s| s.starts_with("AWS/"))
    }) {
        let mut dims: Vec<(String, String)> = Vec::new();
        for (k, v) in attrs {
            if let Some(dim) = k.strip_prefix("aws.cloudwatch.dimension.") {
                if !v.trim().is_empty() && !is_scrubbed_or_loopback(v) {
                    dims.push((dim.to_string(), v.trim().to_string()));
                }
            }
        }
        if dims.is_empty() {
            for candidate in [
                "InstanceId",
                "DBInstanceIdentifier",
                "FunctionName",
                "LoadBalancer",
                "ClusterName",
                "QueueName",
                "BucketName",
            ] {
                if let Some(v) = non_empty_attr(attrs, candidate) {
                    if !is_scrubbed_or_loopback(v) {
                        dims.push((candidate.to_string(), v.to_string()));
                    }
                }
            }
        }
        if dims.is_empty() {
            return None;
        }
        dims.sort_by(|a, b| a.0.cmp(&b.0));
        let resource_id = dims
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(",");
        let account_id = non_empty_attr(attrs, "resource.cloud.account.id")
            .or_else(|| non_empty_attr(attrs, "cloud.account.id"))
            .map(ToString::to_string);
        let region = non_empty_attr(attrs, "resource.cloud.region")
            .or_else(|| non_empty_attr(attrs, "cloud.region"))
            .map(ToString::to_string);
        let identity_key = format!(
            "aws|{}|{}|{}|{}",
            account_id.as_deref().unwrap_or(""),
            region.as_deref().unwrap_or(""),
            ns.to_ascii_lowercase(),
            resource_id.to_ascii_lowercase()
        );
        return Some(CloudMonitoredResource {
            source: CloudMonitoringSource::AwsCloudWatch,
            identity_key,
            provider: "aws".to_string(),
            resource_type: ns.to_string(),
            resource_id,
            account_id,
            region,
        });
    }

    // 3. GCP Cloud Monitoring (`resource.gcp.resource_type` or `resource.cloud.provider == gcp`)
    let is_gcp = non_empty_attr(attrs, "resource.cloud.provider")
        .is_some_and(|p| p.eq_ignore_ascii_case("gcp"))
        || non_empty_attr(attrs, "resource.gcp.resource_type").is_some()
        || metric_name.starts_with("gcp.");
    if is_gcp {
        let resource_type = non_empty_attr(attrs, "resource.gcp.resource_type")
            .or_else(|| non_empty_attr(attrs, "gcp.resource_type"))
            .unwrap_or("gcp.resource");
        let resource_id = non_empty_attr(attrs, "resource.host.id")
            .or_else(|| non_empty_attr(attrs, "resource.gcp.gce.instance.id"))
            .or_else(|| non_empty_attr(attrs, "resource.cloud.resource_id"))
            .or_else(|| non_empty_attr(attrs, "resource.faas.name"))?;
        if is_scrubbed_or_loopback(resource_id) {
            return None;
        }
        let account_id = non_empty_attr(attrs, "resource.cloud.account.id")
            .or_else(|| non_empty_attr(attrs, "resource.gcp.project_id"))
            .map(ToString::to_string);
        let region = non_empty_attr(attrs, "resource.cloud.region")
            .or_else(|| non_empty_attr(attrs, "resource.cloud.availability_zone"))
            .map(ToString::to_string);
        let identity_key = format!(
            "gcp|{}|{}|{}",
            account_id.as_deref().unwrap_or(""),
            resource_type.to_ascii_lowercase(),
            resource_id.to_ascii_lowercase()
        );
        return Some(CloudMonitoredResource {
            source: CloudMonitoringSource::GoogleCloudMonitoring,
            identity_key,
            provider: "gcp".to_string(),
            resource_type: resource_type.to_string(),
            resource_id: resource_id.to_string(),
            account_id,
            region,
        });
    }

    None
}
