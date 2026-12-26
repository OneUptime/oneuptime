//! Canonical OpenTelemetry Entity Keys & Row-Level Entity Extractors
//! (`correlation.rs`).
//!
//! Matches `Common/Utils/Telemetry/EntityKey.ts`, `DatabaseCallEntityKeys.ts`,
//! `MessagingEntityKeys.ts` and `OpenStackTraceEntityKeys.ts` byte-for-byte.

use crate::otlp_codec::{MetricItemV3, SpanItemV3};
use ou_config::js::trim as js_trim;
use ou_databases::endpoint::{instance_name as database_instance_name, CallerContext};
use ou_databases::resolver::{
    call_target as database_call_target, ADDRESS_ATTRIBUTES as DATABASE_ADDRESS_ATTRIBUTES,
    PORT_ATTRIBUTES as DATABASE_PORT_ATTRIBUTES, SYSTEM_ATTRIBUTES as DATABASE_SYSTEM_ATTRIBUTES,
};
use ou_message_queues::identity::{build_message_queue_identifier, to_message_queue_identity};
use ou_message_queues::metric_catalog::{
    message_queue_metric_descriptors_by_name, MESSAGING_CLIENT_METRIC_NAMES,
};
use ou_message_queues::resolver::{
    has_messaging_trigger, messaging_resolver_input_attributes, resolve_messaging_metric_datapoint,
    resolve_messaging_span, ResolvedMessagingDestination, MESSAGING_SYSTEM_ATTRIBUTE,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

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

/// `canonicalizeEntityValue`: a value as an entity is known by it, without outer white space (as
/// JavaScript reads it) and in lower case.
pub fn canonicalize_entity_value(value: &str) -> String {
    js_trim(value).to_lowercase()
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

/// `keyForDatabaseServerRow`: the key that makes a row a database's telemetry, whatever
/// endpoint it reported, or none.
pub fn key_for_database_server_row(project_id: &str, database_server_id: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert(
        "oneuptime.database.server.id".to_string(),
        database_server_id.to_string(),
    );
    entity_key(project_id, EntityType::DatabaseServer, &attrs)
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
    if let Some(c) = k8s_cluster.map(js_trim).filter(|s| !s.is_empty()) {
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
    if let Some(scope) = broker_scope.map(js_trim).filter(|s| !s.is_empty()) {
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

/// `MessagingEntityKeyResolver` (`MessagingEntityKeys.ts`): the `message.queue` key of the
/// queue a non-`SERVER` messaging span or a broker or client datapoint names, through the
/// resolvers queue discovery runs on the same rows (`ou_message_queues`), so the key a row
/// carries is the key of the identity its queue's row is found by. Memoized per request on
/// what the resolver reads.
#[derive(Debug)]
pub struct MessagingEntityKeys {
    project_id: String,
    memo: HashMap<MessagingMemoKey, Option<String>>,
}

/// What a row's key was resolved from: whether it is a metric, its kind or metric name, and
/// the attributes the resolver read.
type MessagingMemoKey = (bool, String, Vec<Option<String>>);

impl MessagingEntityKeys {
    /// `MESSAGING_ENTITY_KEY_MAX_MEMO_ENTRIES`.
    const MAX_MEMO: usize = 10_000;

    /// Creates a new messaging resolver for `project_id`.
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            memo: HashMap::new(),
        }
    }

    /// `isMessagingSpan`: not a `SERVER` span, and some messaging trigger attribute present.
    pub fn is_messaging_span(attrs: &BTreeMap<String, String>, kind: Option<&str>) -> bool {
        if kind == Some("SPAN_KIND_SERVER") {
            return false;
        }
        let get = |key: &str| attrs.get(key).cloned();
        has_messaging_trigger(&get)
    }

    /// `isMessagingMetricName`: a curated broker metric or a messaging client metric, once
    /// trimmed and lowercased.
    pub fn is_messaging_metric_name(metric_name: &str) -> bool {
        let name = metric_name.trim_matches(is_js_space).to_lowercase();
        !name.is_empty()
            && (MESSAGING_CLIENT_METRIC_NAMES.contains(&name.as_str())
                || !message_queue_metric_descriptors_by_name(&name).is_empty())
    }

    /// `isMessagingMetric`: a messaging metric's name, or a `messaging.system` that is not
    /// empty.
    pub fn is_messaging_metric(metric_name: &str, attrs: &BTreeMap<String, String>) -> bool {
        Self::is_messaging_metric_name(metric_name)
            || attrs
                .get(MESSAGING_SYSTEM_ATTRIBUTE)
                .is_some_and(|system| !system.is_empty())
    }

    /// `getSpanEntityKey`.
    pub fn span_key(
        &mut self,
        attrs: &BTreeMap<String, String>,
        kind: Option<&str>,
    ) -> Option<String> {
        if !Self::is_messaging_span(attrs, kind) {
            return None;
        }
        let read: Vec<Option<String>> = messaging_resolver_input_attributes()
            .iter()
            .map(|key| attrs.get(*key).cloned())
            .collect();
        let memo_key = (false, kind.unwrap_or_default().to_string(), read);
        if let Some(cached) = self.memo.get(&memo_key) {
            return cached.clone();
        }
        let get = |key: &str| attrs.get(key).cloned();
        let key = self.to_entity_key(resolve_messaging_span(&get, kind));
        self.remember(memo_key, key.clone());
        key
    }

    /// `getMetricEntityKey`.
    pub fn metric_key(
        &mut self,
        metric_name: &str,
        attrs: &BTreeMap<String, String>,
    ) -> Option<String> {
        if !Self::is_messaging_metric(metric_name, attrs) {
            return None;
        }
        let name = metric_name.trim_matches(is_js_space).to_lowercase();
        let read: Vec<Option<String>> = attrs
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .map(Some)
            .collect();
        let memo_key = (true, name.clone(), read);
        if let Some(cached) = self.memo.get(&memo_key) {
            return cached.clone();
        }
        let get = |key: &str| attrs.get(key).cloned();
        let key = self.to_entity_key(resolve_messaging_metric_datapoint(&name, &get));
        self.remember(memo_key, key.clone());
        key
    }

    fn remember(&mut self, memo_key: MessagingMemoKey, key: Option<String>) {
        if self.memo.len() < Self::MAX_MEMO {
            self.memo.insert(memo_key, key);
        }
    }

    /// `toEntityKey`: the key of the canonical identity, only when that identity builds an
    /// identifier - so no row carries a key no queue's row can have.
    fn to_entity_key(&self, resolved: Option<ResolvedMessagingDestination>) -> Option<String> {
        let resolved = resolved?;
        let identity = to_message_queue_identity(
            &resolved.system,
            Some(&resolved.broker_scope),
            &resolved.destination,
        )?;
        build_message_queue_identifier(&identity)?;
        Some(key_for_message_queue(
            &self.project_id,
            &identity.system,
            &identity.destination,
            Some(identity.broker_scope.as_str()),
        ))
    }

    /// `appendToSpanRow`.
    pub fn append_to_span(&mut self, span: &mut SpanItemV3) -> bool {
        let Some(key) = self.span_key(&span.attributes, span.kind.as_deref()) else {
            return false;
        };
        if span.entity_keys.contains(&key) {
            return false;
        }
        span.entity_keys.push(key);
        true
    }

    /// `appendToMetricRow`.
    pub fn append_to_metric(&mut self, metric: &mut MetricItemV3) -> bool {
        let Some(key) = self.metric_key(&metric.name, &metric.attributes) else {
            return false;
        };
        if metric.entity_keys.contains(&key) {
            return false;
        }
        metric.entity_keys.push(key);
        true
    }
}

/// JavaScript's white space (`String.prototype.trim`).
fn is_js_space(character: char) -> bool {
    ou_config::js::is_whitespace(character)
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

fn non_empty_attr<'a>(attrs: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    let text = js_trim(attrs.get(key)?);
    (!text.is_empty()).then_some(text)
}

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
