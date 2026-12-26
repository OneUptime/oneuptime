//! Which of a project's resources a batch of telemetry is of (Node's `autoDiscover*` rules
//! in `OtelIngestBaseService`): the database, the host, the cluster, the function, the cloud
//! environment its resource attributes name, what finds each one's row, what the attributes
//! say of it beyond that, and whether the batch says the resource itself is alive.
//!
//! Pure: [`crate::service_resolution`] finds or creates the rows and keeps them.

pub mod cloud_account_reads;
pub mod cloud_app_resource;
pub mod cloud_apps;
pub mod cloud_catalog;
pub mod cloud_monitored;
pub mod cloud_platform;
pub mod probe_read;

use crate::host_readings::normalize_host_ip_addresses;
use crate::inventory::snapshot::text_label;
use crate::inventory::xcp_ng;
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::service_resolution::{
    not_a_host_reason, rum_client_kind_of_resource, NonServiceResourceKind, RumClientKind,
    TelemetryPillar,
};
use cloud_platform::{is_faas_platform, managed_platform, platform_of, CloudEnvironment};
use ou_databases::endpoint::DatabaseEndpoint;
use ou_databases::resolver::{
    resolve_resource, shown_name, ResolvedDatabase, DATABASE_AGENT_ATTRIBUTE,
    DATABASE_SERVER_ID_ATTRIBUTE, SYSTEM_ATTRIBUTES,
};
use ou_databases::system::{is_known, receiver_hint};
use ou_databases::text::Attributes;
use ou_kubernetes::cluster_provider::{
    get_kubernetes_cluster_provider, KUBERNETES_DISTRIBUTION_ATTRIBUTE,
};

/// A batch of telemetry, besides its resource's attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Batch {
    /// What it holds.
    pub signal: TelemetryPillar,
    /// It carries a machine's own metrics (`system.*`), so a resource that names a host and
    /// no operating system is a host's all the same.
    pub has_host_metrics: bool,
    /// The engine of the first collector database receiver among its scopes
    /// (`getDatabaseReceiverSystemHintFromScopes`): a receiver names itself in its scope
    /// (`.../receiver/postgresqlreceiver`), which tells its batch from an application's
    /// when the resource names no engine.
    pub receiver_system: Option<&'static str>,
}

impl Batch {
    /// A batch of `signal`, with no machine's metrics and no database receiver's scope.
    pub fn of(signal: TelemetryPillar) -> Self {
        Self {
            signal,
            has_host_metrics: false,
            receiver_system: None,
        }
    }

    /// The same, from scopes called `scope_names`: the engine the first database receiver
    /// among them reads (`getDatabaseReceiverSystemHint`).
    pub fn with_scopes<'a>(mut self, scope_names: impl IntoIterator<Item = &'a str>) -> Self {
        self.receiver_system = receiver_hint(scope_names);
        self
    }
}

/// What a batch says of whether its resource is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heartbeat {
    /// The resource reports: seen now, its collector connected.
    Resource,
    /// Only its agent was heard, or its AI agent registered. An agent that cannot read the
    /// cluster's API keeps sending its own metrics, so the cluster is seen when its inventory
    /// is read, not here (#7439).
    Agent,
    /// Nothing: what a probe checked from outside, or what the AI agent read from a log,
    /// does not say that the collector still runs.
    None,
}

/// A row a batch of telemetry is of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredResource {
    /// Its kind.
    pub kind: NonServiceResourceKind,
    /// What finds its row; for a database, what its row is remembered by
    /// ([`DatabaseReport::cache_identity`]).
    pub identifier: String,
    /// What a new row is called, when not by its identifier; what a database's telemetry is
    /// shown as.
    pub name: Option<String>,
    /// The columns the attributes fill, on a new row and with each heartbeat.
    pub facts: Vec<(&'static str, String)>,
    /// The columns only a new row is given.
    pub on_create: Vec<(&'static str, String)>,
    /// What the batch says of it being alive.
    pub heartbeat: Heartbeat,
    /// Whether it may own the batch when no service does: not an IoT fleet, whose pages find
    /// its readings by its name, nor a database a machine's own agent reads beside it.
    pub owns_batch: bool,
    /// What a database's own telemetry says of it, which finds its row.
    pub database: Option<Box<DatabaseReport>>,
}

impl DiscoveredResource {
    /// A resource found by `identifier`, which reports.
    pub fn new(kind: NonServiceResourceKind, identifier: impl Into<String>) -> Self {
        Self {
            kind,
            identifier: identifier.into(),
            name: None,
            facts: Vec::new(),
            on_create: Vec::new(),
            heartbeat: Heartbeat::Resource,
            owns_batch: true,
            database: None,
        }
    }

    fn with_facts(mut self, attributes: &[KeyValue], facts: &[(&'static str, &[&str])]) -> Self {
        self.facts.extend(facts_of(attributes, facts));
        self
    }
}

/// The columns of `facts` the attributes fill, each from the first of its attributes that
/// says it.
fn facts_of(
    attributes: &[KeyValue],
    facts: &[(&'static str, &[&str])],
) -> Vec<(&'static str, String)> {
    facts
        .iter()
        .filter_map(|(column, keys)| {
            let value = keys.iter().find_map(|key| text_label(attributes, key))?;
            Some((*column, value.to_string()))
        })
        .collect()
}

/// What a database's own telemetry - a collector's database receiver, or the OneUptime
/// Database Agent - says of the database (`DatabaseServerResourceResolution`, and what
/// `autoDiscoverDatabaseServer` reads beside it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseReport {
    /// Which database it is, as the resolver read it.
    pub resolved: ResolvedDatabase,
    /// The agent's version (`oneuptime.agent.version`).
    pub agent_version: Option<String>,
    /// Whether the OneUptime Database Agent sent it (`oneuptime.database.agent`).
    pub by_database_agent: bool,
    /// Whether the batch describes the database: it carries no machine's own metrics, which
    /// would make it a host agent's that also reads a database.
    pub describes_batch: bool,
}

impl DatabaseReport {
    /// What the row found for it is remembered by: the linked id with the endpoint observed
    /// beside it (`<id>:<endpoint>`, `-` for none), so another address of one id is claimed
    /// on its own first batch; else the endpoint.
    pub fn cache_identity(&self) -> String {
        let endpoint = self.endpoint().map(DatabaseEndpoint::format);
        match &self.resolved.linked_server_id {
            Some(id) => format!("id:{id}:{}", endpoint.as_deref().unwrap_or("-")),
            None => endpoint.unwrap_or_default(),
        }
    }

    /// Where it is reached, as its telemetry says.
    pub fn endpoint(&self) -> Option<&DatabaseEndpoint> {
        self.resolved.endpoint.as_ref()
    }
}

/// `resolveDatabaseServerResource`: whether a batch is a database's own telemetry, and which
/// database's. A batch with no database receiver's scope, no
/// `oneuptime.database.server.id` and no engine attribute (`db.system.name`, or the
/// `db.system` some receivers stamp) is refused before its attributes are read: an
/// application's batch is never a database, whatever else it says. Pure.
pub fn database_report(attributes: &[KeyValue], batch: Batch) -> Option<DatabaseReport> {
    if !is_told_by(NonServiceResourceKind::DatabaseServer, batch.signal) {
        return None;
    }
    let has_key = |key: &str| attributes.iter().any(|attribute| attribute.key == key);
    let is_receiver_s = batch.receiver_system.is_some_and(is_known);
    if !is_receiver_s
        && !has_key(DATABASE_SERVER_ID_ATTRIBUTE)
        && !SYSTEM_ATTRIBUTES.iter().any(|key| has_key(key))
    {
        return None;
    }
    let flattened: Attributes = attributes
        .iter()
        .map(|attribute| (attribute.key.clone(), attribute.value.to_attr_string()))
        .collect();
    let resolved = resolve_resource(&flattened, batch.receiver_system)?;
    Some(DatabaseReport {
        resolved,
        agent_version: text_label(attributes, "oneuptime.agent.version").map(str::to_string),
        by_database_agent: has_key(DATABASE_AGENT_ATTRIBUTE),
        describes_batch: !batch.has_host_metrics,
    })
}

/// The database a batch's report is of, as a resource to find or make: shown by its
/// endpoint or engine, with the versions it reports (`recordCollectorHeartbeat`'s
/// `agentVersion` and `dbVersion`).
fn database_resource(report: DatabaseReport) -> DiscoveredResource {
    let mut database = DiscoveredResource::new(
        NonServiceResourceKind::DatabaseServer,
        report.cache_identity(),
    );
    database.name = shown_name(&report.resolved);
    database.facts = [
        ("agentVersion", report.agent_version.as_deref()),
        ("dbVersion", report.resolved.version.as_deref()),
    ]
    .into_iter()
    .filter_map(|(column, value)| Some((column, value?.trim().to_string())))
    .filter(|(_, value)| !value.is_empty())
    .collect();
    database.owns_batch = report.describes_batch;
    database.database = Some(Box::new(report));
    database
}

const AGENT_VERSION: (&str, &[&str]) = ("agentVersion", &["oneuptime.agent.version"]);
const OS_TYPE: (&str, &[&str]) = ("osType", &["os.type"]);
const OS_VERSION: (&str, &[&str]) = ("osVersion", &["os.description", "os.version"]);
const DEPLOYMENT_ENVIRONMENT: (&str, &[&str]) = (
    "deploymentEnvironment",
    &["deployment.environment.name", "deployment.environment"],
);
const CLOUD_PROVIDER: (&str, &[&str]) = ("cloudProvider", &["cloud.provider"]);
const CLOUD_PLATFORM: (&str, &[&str]) = ("cloudPlatform", &["cloud.platform"]);
const CLOUD_REGION: (&str, &[&str]) = ("cloudRegion", &["cloud.region"]);
const CLOUD_ACCOUNT: (&str, &[&str]) = ("cloudAccountId", &["cloud.account.id"]);
const RUNTIME_NAME: (&str, &[&str]) = ("runtimeName", &["process.runtime.name"]);
const RUNTIME_VERSION: (&str, &[&str]) = ("runtimeVersion", &["process.runtime.version"]);

/// Whether a resource names `runtime` as its `container.runtime`, exactly as sent
/// (`isDockerRuntime` / `isPodmanRuntime`).
pub fn is_container_runtime(attributes: &[KeyValue], runtime: &str) -> bool {
    has_text(attributes, "container.runtime", runtime)
}

fn has_text(attributes: &[KeyValue], key: &str, text: &str) -> bool {
    attributes.iter().any(|attribute| {
        attribute.key == key && matches!(&attribute.value, AnyValue::String(value) if value == text)
    })
}

/// The name a Docker or Podman host is known by: its `host.name`, else its
/// `k8s.node.name` (`getHostNameFromAttributes`).
pub fn container_host_name(attributes: &[KeyValue]) -> Option<&str> {
    text_label(attributes, "host.name").or_else(|| text_label(attributes, "k8s.node.name"))
}

/// `resolveServerlessFunctionIdentity`: the function a resource is of - by its `faas.name`,
/// on any platform; else, on a platform that runs functions, by its `service.name`, as
/// Azure Functions names a Function App. Whether the name is the service's comes with it.
pub fn serverless_function(attributes: &[KeyValue]) -> Option<(&str, bool)> {
    if let Some(name) = text_label(attributes, "faas.name") {
        return Some((name, false));
    }
    platform_of(attributes).filter(|platform| is_faas_platform(platform))?;
    Some((text_label(attributes, "service.name")?, true))
}

/// `getIoTFleetNameFromAttributes`.
pub fn iot_fleet_name(attributes: &[KeyValue]) -> Option<&str> {
    text_label(attributes, "iot.fleet.name")
        .or_else(|| text_label(attributes, "resource.iot.fleet.name"))
}

/// `getDiscoverableHostName`: a machine's own telemetry - not a container's, a pod's, an
/// application's, a managed platform's nor a browser's that happens to name a host - which
/// says its operating system, or carries a machine's metrics.
fn host_name(attributes: &[KeyValue], batch: Batch) -> Option<&str> {
    if rum_client_kind_of_resource(attributes).is_some() {
        return None;
    }
    let name = text_label(attributes, "host.name")?;
    if not_a_host_reason(attributes).is_some() {
        return None;
    }
    if platform_of(attributes)
        .is_some_and(|platform| is_faas_platform(platform) || managed_platform(platform).is_some())
    {
        return None;
    }
    (batch.has_host_metrics || text_label(attributes, "os.type").is_some()).then_some(name)
}

/// Whether a signal's telemetry tells of a kind of resource. What runs workloads is told of
/// by every signal; what only agents and collectors read, by their metrics and logs; an IoT
/// fleet, by its devices' metrics.
fn is_told_by(kind: NonServiceResourceKind, signal: TelemetryPillar) -> bool {
    use NonServiceResourceKind as Kind;
    match kind {
        Kind::Host
        | Kind::DockerHost
        | Kind::PodmanHost
        | Kind::KubernetesCluster
        | Kind::RumApplication
        | Kind::ServerlessFunction
        | Kind::CloudResource => true,
        Kind::IoTFleet => signal == TelemetryPillar::Metrics,
        Kind::ProxmoxCluster
        | Kind::OpenStackCloud
        | Kind::VMwareVCenter
        | Kind::CephCluster
        | Kind::StorageArray
        | Kind::XcpNgPool
        | Kind::DockerSwarmCluster
        | Kind::DatabaseServer => {
            matches!(signal, TelemetryPillar::Metrics | TelemetryPillar::Logs)
        }
    }
}

/// Every resource the attributes name, in the order Node picked the one that owns a batch
/// no service owns (`selectPrimaryEntity`): a database, a host, a container host, a
/// cluster, then the platforms - but a machine's own metrics are the machine's, also when
/// the collector that reads them names the database it runs, which then owns nothing. A
/// host after a database that describes the batch is kept only when that database is found
/// in no row (`getDiscoverableHostName`): the host its collector runs on is not what the
/// batch describes. An IoT fleet, the last, owns none: its pages find its readings by the
/// fleet's name.
pub fn discover(attributes: &[KeyValue], batch: Batch) -> Vec<DiscoveredResource> {
    use NonServiceResourceKind as Kind;
    let mut found = Vec::new();
    let named = |kind: Kind, key: &str| {
        text_label(attributes, key).map(|name| {
            DiscoveredResource::new(kind, name).with_facts(attributes, &[AGENT_VERSION])
        })
    };

    let mut of_the_machine = None;
    if let Some(database) = database_report(attributes, batch).map(database_resource) {
        if database.owns_batch {
            found.push(database);
        } else {
            of_the_machine = Some(database);
        }
    }

    if let Some(name) = host_name(attributes, batch) {
        let mut host = DiscoveredResource::new(Kind::Host, name).with_facts(
            attributes,
            &[
                OS_TYPE,
                OS_VERSION,
                ("hostId", &["host.id"]),
                ("hostArch", &["host.arch"]),
                ("hostType", &["host.type"]),
                AGENT_VERSION,
                DEPLOYMENT_ENVIRONMENT,
                RUNTIME_NAME,
                RUNTIME_VERSION,
                CLOUD_PROVIDER,
                CLOUD_PLATFORM,
                CLOUD_REGION,
                CLOUD_ACCOUNT,
            ],
        );
        if let Some(addresses) = normalize_host_ip_addresses(attributes) {
            host.facts.push(("hostIpAddresses", addresses));
        }
        // An Android device names its kernel in `os.type` and Android in `os.name`: the host
        // keeps `android` (`HostOperatingSystem.getOsType`), as its metrics batch writes it.
        let is_android = text_label(attributes, "os.name")
            .is_some_and(|name| name.trim().eq_ignore_ascii_case("android"));
        if is_android {
            host.facts.retain(|(column, _)| *column != "osType");
            host.facts.insert(0, ("osType", "android".to_string()));
        }
        found.push(host);
    }

    if let Some(name) = container_host_name(attributes) {
        for (runtime, kind) in [("docker", Kind::DockerHost), ("podman", Kind::PodmanHost)] {
            if is_container_runtime(attributes, runtime) {
                found.push(
                    DiscoveredResource::new(kind, name)
                        .with_facts(attributes, &[OS_TYPE, OS_VERSION, AGENT_VERSION]),
                );
            }
        }
    }

    if let Some(mut cluster) = named(Kind::KubernetesCluster, "k8s.cluster.name") {
        if let Some(provider) = get_kubernetes_cluster_provider(
            text_label(attributes, KUBERNETES_DISTRIBUTION_ATTRIBUTE),
            text_label(attributes, "cloud.platform"),
        ) {
            cluster.facts.push(("provider", provider.to_string()));
        }
        found.push(cluster);
    }
    if let Some(mut cluster) = named(Kind::ProxmoxCluster, "proxmox.cluster.name") {
        // What the AI agent read from the task log says nothing of the collector.
        cluster.heartbeat = if has_text(attributes, "proxmox.report.source", "task-log") {
            Heartbeat::None
        } else {
            Heartbeat::Agent
        };
        found.push(cluster);
    }
    if let Some(mut cloud) = named(Kind::OpenStackCloud, "openstack.cloud.name") {
        if has_text(attributes, "openstack.check.source", "probe") {
            cloud.heartbeat = Heartbeat::None;
        }
        found.push(cloud);
    }
    if let Some(cluster) = named(Kind::CephCluster, "ceph.cluster.name") {
        found.push(cluster.with_facts(attributes, &[("fsid", &["ceph.cluster.fsid"])]));
    }
    found.extend(named(Kind::StorageArray, "storage.array.name"));
    found.extend(named(Kind::DockerSwarmCluster, "docker.swarm.cluster.name"));
    found.extend(named(Kind::VMwareVCenter, "vmware.vcenter.name"));
    if let Some(identifier) = xcp_ng::pool_identifier(attributes) {
        let names = xcp_ng::ReportedNames::of(attributes);
        let mut pool = DiscoveredResource::new(Kind::XcpNgPool, identifier.clone())
            .with_facts(attributes, &[AGENT_VERSION]);
        pool.name = Some(xcp_ng::default_pool_name(
            names.pool.as_deref(),
            &identifier,
        ));
        pool.heartbeat = Heartbeat::Agent;
        found.push(pool);
    }

    if let Some((name, _)) = serverless_function(attributes) {
        let mut function = DiscoveredResource::new(Kind::ServerlessFunction, name).with_facts(
            attributes,
            &[
                AGENT_VERSION,
                CLOUD_PROVIDER,
                CLOUD_REGION,
                CLOUD_ACCOUNT,
                ("functionVersion", &["faas.version"]),
                RUNTIME_NAME,
                RUNTIME_VERSION,
            ],
        );
        if let Some(platform) = platform_of(attributes) {
            function.facts.push(("cloudPlatform", platform.to_string()));
        }
        found.push(function);
    }
    if let Some(environment) = CloudEnvironment::of(attributes) {
        let mut resource = DiscoveredResource::new(Kind::CloudResource, environment.key());
        resource.name = Some(environment.name());
        resource.facts = [
            (
                "cloudPlatform",
                Some(environment.platform.platform.to_string()),
            ),
            ("cloudProvider", Some(environment.provider)),
            ("cloudRegion", environment.region),
            ("cloudAccountId", environment.account_id),
        ]
        .into_iter()
        .filter_map(|(column, value)| Some((column, value?)))
        .collect();
        found.push(resource);
    }
    found.extend(of_the_machine);
    if let Some(name) = iot_fleet_name(attributes) {
        let mut fleet =
            DiscoveredResource::new(Kind::IoTFleet, name).with_facts(attributes, &[AGENT_VERSION]);
        fleet.owns_batch = false;
        found.push(fleet);
    }
    found.retain(|resource| is_told_by(resource.kind, batch.signal));
    found
}

/// What a service's resource says of it beside its name: columns of its row
/// (`buildServiceMetadataFromAttributes`).
pub fn service_facts(attributes: &[KeyValue]) -> Vec<(&'static str, String)> {
    let mut facts = facts_of(
        attributes,
        &[
            ("serviceVersion", &["service.version"]),
            DEPLOYMENT_ENVIRONMENT,
            ("serviceNamespace", &["service.namespace"]),
            RUNTIME_NAME,
            RUNTIME_VERSION,
            CLOUD_PROVIDER,
            CLOUD_PLATFORM,
            CLOUD_REGION,
            CLOUD_ACCOUNT,
        ],
    );
    // The language's icon and its golden metrics are looked up by its lower-case name.
    if let Some(language) = text_label(attributes, "telemetry.sdk.language") {
        facts.push(("telemetrySdkLanguage", language.to_lowercase()));
    }
    facts
}

/// The web or mobile app a browser's or a device's telemetry is of (`autoDiscoverRum`).
pub fn rum_application(
    app_identifier: &str,
    client: RumClientKind,
    attributes: &[KeyValue],
) -> DiscoveredResource {
    let mut application =
        DiscoveredResource::new(NonServiceResourceKind::RumApplication, app_identifier).with_facts(
            attributes,
            &[
                (
                    "agentVersion",
                    &["telemetry.sdk.version", "oneuptime.agent.version"],
                ),
                ("sdkLanguage", &["telemetry.sdk.language"]),
            ],
        );
    application
        .facts
        .push(("clientType", client.as_str().to_string()));
    application
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attributes(pairs: &[(&str, &str)]) -> Vec<KeyValue> {
        pairs
            .iter()
            .map(|(key, value)| KeyValue {
                key: (*key).to_string(),
                value: AnyValue::String((*value).to_string()),
            })
            .collect()
    }

    /// What is found: each kind, with what finds its row.
    fn found(pairs: &[(&str, &str)]) -> Vec<(NonServiceResourceKind, String)> {
        discover(&attributes(pairs), Batch::of(TelemetryPillar::Metrics))
            .into_iter()
            .map(|resource| (resource.kind, resource.identifier))
            .collect()
    }

    use NonServiceResourceKind as Kind;

    #[test]
    fn a_host_is_a_machines_own_telemetry() {
        assert_eq!(
            found(&[("host.name", "web-1"), ("os.type", "linux")]),
            [(Kind::Host, "web-1".to_string())]
        );
        // A host that is only named, by what need not run on it, is none - unless the batch
        // carries the machine's own metrics.
        let named = [("host.name", "web-1"), ("host.id", "i-0abc")];
        assert_eq!(found(&named), []);
        let by_metrics = discover(
            &attributes(&named),
            Batch {
                has_host_metrics: true,
                ..Batch::of(TelemetryPillar::Metrics)
            },
        );
        assert_eq!(by_metrics.len(), 1);
        for other in [
            ("k8s.pod.name", "web-7d9f"),
            ("container.id", "8f5e2c4d"),
            ("telemetry.sdk.language", "java"),
            ("cloud.platform", "aws_ecs"),
            ("cloud.platform", "azure.container_apps"),
            ("cloud.platform", "aws_lambda"),
            ("browser.platform", "macOS"),
        ] {
            assert!(
                !found(&[("host.name", "web-1"), ("os.type", "linux"), other])
                    .iter()
                    .any(|(kind, _)| *kind == Kind::Host),
                "{other:?}"
            );
        }
        // A machine in a cloud is a host.
        assert_eq!(
            found(&[
                ("host.name", "web-1"),
                ("os.type", "linux"),
                ("cloud.platform", "aws_ec2"),
            ]),
            [(Kind::Host, "web-1".to_string())]
        );
    }

    #[test]
    fn a_host_says_what_it_is() -> Result<(), String> {
        let mut resource = attributes(&[
            ("host.name", "web-1"),
            ("os.type", "linux"),
            ("os.description", "Ubuntu 24.04.1 LTS"),
            ("os.version", "24.04"),
            ("host.arch", "amd64"),
            ("deployment.environment", "production"),
            ("cloud.provider", "aws"),
            ("cloud.region", "eu-west-1"),
            ("oneuptime.agent.version", "18.8.0"),
        ]);
        resource.push(KeyValue {
            key: "host.ip".to_string(),
            value: AnyValue::Array(vec![
                AnyValue::String("127.0.0.1".to_string()),
                AnyValue::String("10.0.0.4".to_string()),
            ]),
        });
        let host = discover(&resource, Batch::of(TelemetryPillar::Metrics))
            .into_iter()
            .next()
            .ok_or("the host")?;
        assert_eq!(
            host.facts,
            [
                ("osType", "linux"),
                ("osVersion", "Ubuntu 24.04.1 LTS"),
                ("hostArch", "amd64"),
                ("agentVersion", "18.8.0"),
                ("deploymentEnvironment", "production"),
                ("cloudProvider", "aws"),
                ("cloudRegion", "eu-west-1"),
                ("hostIpAddresses", "10.0.0.4"),
            ]
            .map(|(column, value)| (column, value.to_string()))
        );
        Ok(())
    }

    #[test]
    fn a_service_says_what_it_is() {
        let mut resource = attributes(&[
            ("service.name", "checkout"),
            ("service.version", " 1.4.2 "),
            ("deployment.environment", "production"),
            ("deployment.environment.name", "prod"),
            ("telemetry.sdk.language", "NodeJS"),
            ("cloud.region", " "),
        ]);
        resource.push(KeyValue {
            key: "service.namespace".to_string(),
            value: AnyValue::Int(7),
        });
        assert_eq!(
            service_facts(&resource),
            [
                ("serviceVersion", "1.4.2"),
                ("deploymentEnvironment", "prod"),
                ("telemetrySdkLanguage", "nodejs"),
            ]
            .map(|(column, value)| (column, value.to_string()))
        );
        assert_eq!(
            service_facts(&attributes(&[("service.name", "checkout")])),
            []
        );
    }

    #[test]
    fn an_android_device_is_kept_as_android() -> Result<(), String> {
        let resource = attributes(&[
            ("host.name", "kiosk-7"),
            ("os.type", "linux"),
            ("os.name", "Android"),
        ]);
        let host = discover(&resource, Batch::of(TelemetryPillar::Metrics))
            .into_iter()
            .next()
            .ok_or("the host")?;
        assert_eq!(host.facts, [("osType", "android".to_string())]);
        Ok(())
    }

    #[test]
    fn a_cluster_whose_agent_is_heard_is_not_thereby_read() {
        let heartbeat = |pairs: &[(&str, &str)]| {
            discover(&attributes(pairs), Batch::of(TelemetryPillar::Metrics))
                .first()
                .map(|resource| resource.heartbeat)
        };
        let proxmox = ("proxmox.cluster.name", "pve-prod");
        assert_eq!(heartbeat(&[proxmox]), Some(Heartbeat::Agent));
        assert_eq!(
            heartbeat(&[proxmox, ("proxmox.report.source", "task-log")]),
            Some(Heartbeat::None)
        );
        assert_eq!(
            heartbeat(&[("xcp_ng.pool.id", "6D4F3C2B-1111-2222-3333-444455556666")]),
            Some(Heartbeat::Agent)
        );
        let openstack = ("openstack.cloud.name", "cloud-1");
        assert_eq!(heartbeat(&[openstack]), Some(Heartbeat::Resource));
        assert_eq!(
            heartbeat(&[openstack, ("openstack.check.source", "probe")]),
            Some(Heartbeat::None)
        );
    }

    #[test]
    fn an_xcp_ng_pool_is_found_by_its_uuid_and_called_by_its_name() {
        let uuid = ("xcp_ng.pool.id", " 6D4F3C2B-1111-2222-3333-444455556666 ");
        let pool = |pairs: &[(&str, &str)]| {
            discover(&attributes(pairs), Batch::of(TelemetryPillar::Metrics))
                .into_iter()
                .map(|resource| (resource.identifier, resource.name))
                .collect::<Vec<_>>()
        };
        let identifier = "6d4f3c2b-1111-2222-3333-444455556666".to_string();
        assert_eq!(
            pool(&[uuid, ("xcp_ng.pool.name", "Lab")]),
            [(identifier.clone(), Some("Lab".to_string()))]
        );
        assert_eq!(
            pool(&[uuid]),
            [(identifier, Some("Pool 6d4f3c2b".to_string()))]
        );
    }

    #[test]
    fn a_function_is_found_by_its_name_or_its_function_apps() -> Result<(), String> {
        assert_eq!(
            found(&[
                ("faas.name", "checkout-handler"),
                ("cloud.platform", "aws_lambda"),
                ("service.name", "checkout"),
            ]),
            [(Kind::ServerlessFunction, "checkout-handler".to_string())]
        );
        // Azure Functions names a Function App by service.name alone.
        let function_app = attributes(&[
            ("service.name", "orders-functions"),
            ("cloud.platform", "azure.functions"),
            ("cloud.region", "westeurope"),
        ]);
        assert_eq!(
            serverless_function(&function_app),
            Some(("orders-functions", true))
        );
        let function = discover(&function_app, Batch::of(TelemetryPillar::Metrics))
            .into_iter()
            .next()
            .ok_or("the Function App")?;
        assert_eq!(function.kind, Kind::ServerlessFunction);
        assert_eq!(
            function.facts,
            [
                ("cloudRegion", "westeurope"),
                ("cloudPlatform", "azure_functions"),
            ]
            .map(|(column, value)| (column, value.to_string()))
        );
        assert_eq!(
            found(&[("service.name", "checkout"), ("cloud.platform", "aws_ec2")]),
            []
        );
        Ok(())
    }

    #[test]
    fn a_cloud_environment_is_not_the_resource_that_ran_in_it() -> Result<(), String> {
        let task = attributes(&[
            ("cloud.platform", "aws_ecs"),
            ("cloud.account.id", "123456789012"),
            ("cloud.region", "us-east-1"),
            (
                "cloud.resource_id",
                "arn:aws:ecs:us-east-1:123456789012:task/production/0f1e2d3c",
            ),
            ("service.name", "checkout"),
        ]);
        let environment = discover(&task, Batch::of(TelemetryPillar::Metrics))
            .into_iter()
            .next()
            .ok_or("the environment")?;
        assert_eq!(environment.identifier, "aws_ecs|123456789012|us-east-1");
        assert_eq!(
            environment.name.as_deref(),
            Some("AWS ECS · us-east-1 · 123456789012")
        );
        // A machine's own resource ID makes no environment.
        assert_eq!(
            found(&[(
                "cloud.resource_id",
                "/subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/vm",
            )]),
            []
        );
        Ok(())
    }

    #[test]
    fn the_owner_of_a_batch_is_the_most_particular_resource() {
        assert_eq!(
            found(&[
                ("docker.swarm.cluster.name", "swarm"),
                ("container.runtime", "docker"),
                ("host.name", "node-1"),
                ("os.type", "linux"),
                ("k8s.cluster.name", "prod"),
            ])
            .into_iter()
            .map(|(kind, _)| kind)
            .collect::<Vec<_>>(),
            [
                Kind::DockerHost,
                Kind::KubernetesCluster,
                Kind::DockerSwarmCluster
            ]
        );
        assert_eq!(
            found(&[("resource.iot.fleet.name", "Warehouse")]),
            [(Kind::IoTFleet, "Warehouse".to_string())]
        );
    }

    const DATABASE_ID: &str = "66666666-6666-4666-8666-666666666666";
    const POSTGRES_RECEIVER_SCOPE: &str =
        "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/postgresqlreceiver";

    /// A metrics batch whose scopes are a database receiver's for `receiver`.
    fn receiver_batch(receiver: Option<&'static str>) -> Batch {
        Batch {
            receiver_system: receiver,
            ..Batch::of(TelemetryPillar::Metrics)
        }
    }

    fn report(pairs: &[(&str, &str)], receiver: Option<&'static str>) -> Option<DatabaseReport> {
        database_report(&attributes(pairs), receiver_batch(receiver))
    }

    /// The Database Agent's resource: engine and address stamped, its own mark.
    const AGENT: [(&str, &str); 5] = [
        ("db.system.name", "postgresql"),
        ("server.address", "orders-db.example.com"),
        ("server.port", "5432"),
        ("oneuptime.database.agent", "true"),
        ("oneuptime.agent.version", "0.161.0"),
    ];

    #[test]
    fn a_batch_is_a_database_s_only_by_its_receiver_its_engine_or_its_link() {
        for (label, pairs, receiver) in [
            ("no attributes at all", vec![], None),
            (
                "an application resource",
                vec![
                    ("service.name", "checkout"),
                    ("host.name", "app-vm-1"),
                    ("os.type", "linux"),
                    ("server.address", "orders-db.example.com"),
                ],
                None,
            ),
            (
                "an address with no engine and no receiver",
                vec![
                    ("server.address", "orders-db.example.com"),
                    ("server.port", "5432"),
                ],
                None,
            ),
            (
                "an engine with no address and no link",
                vec![("db.system.name", "postgresql")],
                None,
            ),
            (
                "a receiver that reads no database",
                vec![("server.address", "orders-db.example.com")],
                Some("hostmetrics"),
            ),
            (
                "a receiver's batch that names no server",
                vec![("host.name", "collector-vm-1"), ("os.type", "linux")],
                Some("postgresql"),
            ),
            (
                "a link that is no UUID, with no endpoint",
                vec![
                    ("oneuptime.database.server.id", "orders-db"),
                    ("db.system.name", "mysql"),
                ],
                None,
            ),
        ] {
            assert_eq!(report(&pairs, receiver), None, "{label}");
        }
        for address in [
            "unknown",
            "unknown_service:java",
            "localhost.localdomain",
            "0123456789ab",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            assert_eq!(
                report(&[("server.address", address)], Some("postgresql")),
                None,
                "{address}"
            );
        }
        // The collector pod's own name is no database's.
        assert_eq!(
            report(
                &[
                    ("server.address", "otel-collector-5f7c9"),
                    ("k8s.pod.name", "otel-collector-5f7c9"),
                    ("k8s.namespace.name", "monitoring"),
                ],
                Some("postgresql"),
            ),
            None
        );
        // An SDK's instance id is never an endpoint.
        assert_eq!(
            report(
                &[(
                    "service.instance.id",
                    "0b7d5c0e-6c1a-4c55-9d4c-6b0c2f5c1a11"
                )],
                Some("postgresql"),
            ),
            None
        );
        // What a trace or a profile tells is never a database's own telemetry.
        assert_eq!(
            database_report(&attributes(&AGENT), Batch::of(TelemetryPillar::Traces)),
            None
        );
    }

    #[test]
    fn a_receiver_s_batch_is_its_database_s_by_the_address_it_reads() -> Result<(), String> {
        let batch = Batch::of(TelemetryPillar::Metrics).with_scopes([POSTGRES_RECEIVER_SCOPE]);
        assert_eq!(batch.receiver_system, Some("postgresql"));
        let found = discover(
            &attributes(&[
                ("server.address", "orders-db.example.com"),
                ("server.port", "5432"),
                ("host.name", "collector-vm-1"),
                ("os.type", "linux"),
            ]),
            batch,
        );
        let database = found.first().ok_or("the database")?;
        assert_eq!(database.kind, Kind::DatabaseServer);
        assert_eq!(database.identifier, "orders-db.example.com:5432");
        assert_eq!(
            database.name.as_deref(),
            Some("PostgreSQL orders-db.example.com:5432")
        );
        assert!(database.owns_batch);
        let report = database.database.as_deref().ok_or("its report")?;
        assert!(report.resolved.allow_create);
        assert_eq!(report.agent_version, None);
        assert!(!report.by_database_agent);
        // The collector's machine is found too: it is kept only where the database is in no
        // row.
        assert_eq!(
            found
                .iter()
                .map(|resource| resource.kind)
                .collect::<Vec<_>>(),
            [Kind::DatabaseServer, Kind::Host]
        );
        Ok(())
    }

    #[test]
    fn the_database_agent_s_batch_says_its_versions_and_trusts_its_address() -> Result<(), String> {
        let mut pairs = AGENT.to_vec();
        pairs.push(("db.system.version", "16.2"));
        let found = discover(&attributes(&pairs), Batch::of(TelemetryPillar::Metrics));
        let database = found.first().ok_or("the database")?;
        assert_eq!(
            database.facts,
            [("agentVersion", "0.161.0"), ("dbVersion", "16.2")]
                .map(|(column, value)| (column, value.to_string()))
        );
        assert!(database
            .database
            .as_ref()
            .is_some_and(|r| r.by_database_agent));

        // A container id is no address a receiver's batch is trusted with, but the agent's
        // own stamp is.
        let mut container = AGENT.to_vec();
        container[1] = ("server.address", "0123456789ab");
        let report = report(&container, None).ok_or("the agent's database")?;
        assert_eq!(
            report.endpoint().map(|endpoint| endpoint.host.as_str()),
            Some("0123456789ab")
        );
        Ok(())
    }

    #[test]
    fn an_engine_s_version_or_a_legacy_stamp_names_it_as_node_did() -> Result<(), String> {
        let refined = report(
            &[
                ("mysql.instance.endpoint", "billing-db.example.com:3306"),
                (
                    "db.system.version",
                    "10.11.7-MariaDB-1:10.11.7+maria~ubu2204",
                ),
            ],
            Some("mysql"),
        )
        .ok_or("a MariaDB")?;
        assert_eq!(refined.resolved.system, "mariadb");
        assert_eq!(
            refined.resolved.display_name.as_deref(),
            Some("MariaDB billing-db.example.com:3306")
        );
        let legacy = report(
            &[
                ("db.system", "mysql"),
                ("server.address", "billing-db.example.com"),
            ],
            None,
        )
        .ok_or("a MySQL")?;
        assert_eq!(legacy.cache_identity(), "billing-db.example.com:3306");
        let hana = report(
            &[
                ("db.system", "saphana"),
                ("saphana.host", "hana.example.com"),
            ],
            Some("sap.hana"),
        )
        .ok_or("a SAP HANA")?;
        assert_eq!(hana.resolved.system, "sap.hana");
        assert_eq!(hana.cache_identity(), "hana.example.com:30015");
        Ok(())
    }

    #[test]
    fn a_linked_database_is_remembered_by_its_id_and_the_address_beside_it() -> Result<(), String> {
        let upper = DATABASE_ID.to_uppercase();
        let linked = report(
            &[
                ("oneuptime.database.server.id", upper.as_str()),
                ("server.address", "orders-db.example.com"),
                ("server.port", "5432"),
            ],
            Some("postgresql"),
        )
        .ok_or("the linked database")?;
        assert_eq!(
            linked.cache_identity(),
            format!("id:{DATABASE_ID}:orders-db.example.com:5432")
        );
        let bare = report(&[("oneuptime.database.server.id", DATABASE_ID)], None)
            .ok_or("the bare link")?;
        assert_eq!(bare.cache_identity(), format!("id:{DATABASE_ID}:-"));
        // Shown by nothing it names: its telemetry is called `Database`.
        let found = discover(
            &attributes(&[("oneuptime.database.server.id", DATABASE_ID)]),
            Batch::of(TelemetryPillar::Logs),
        );
        assert_eq!(
            found.first().and_then(|resource| resource.name.clone()),
            None
        );
        Ok(())
    }

    #[test]
    fn a_host_agent_that_reads_a_database_too_stays_the_host_s() -> Result<(), String> {
        let found = discover(
            &attributes(&[
                ("db.system.name", "postgresql"),
                ("server.address", "orders-db.example.com"),
                ("host.name", "db-vm-1"),
            ]),
            Batch {
                has_host_metrics: true,
                ..Batch::of(TelemetryPillar::Metrics)
            },
        );
        assert_eq!(
            found
                .iter()
                .map(|resource| (resource.kind, resource.owns_batch))
                .collect::<Vec<_>>(),
            [(Kind::Host, true), (Kind::DatabaseServer, false)]
        );
        let database = found.last().ok_or("the database")?;
        assert!(database
            .database
            .as_ref()
            .is_some_and(|report| !report.describes_batch));
        Ok(())
    }

    #[test]
    fn what_only_an_agent_reads_is_not_told_of_by_a_trace() {
        let resource = attributes(&[
            ("ceph.cluster.name", "ceph"),
            ("iot.fleet.name", "Warehouse"),
            ("k8s.cluster.name", "prod"),
        ]);
        let kinds = |signal| {
            discover(&resource, Batch::of(signal))
                .into_iter()
                .map(|resource| resource.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(kinds(TelemetryPillar::Traces), [Kind::KubernetesCluster]);
        assert_eq!(
            kinds(TelemetryPillar::Logs),
            [Kind::KubernetesCluster, Kind::CephCluster]
        );
        assert_eq!(
            kinds(TelemetryPillar::Metrics),
            [Kind::KubernetesCluster, Kind::CephCluster, Kind::IoTFleet]
        );
    }
}
