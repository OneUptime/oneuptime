//! Which of a project's resources a batch of telemetry is of (Node's `autoDiscover*` rules
//! in `OtelIngestBaseService`): the host, the cluster, the function, the cloud environment
//! its resource attributes name, what finds each one's row, what the attributes say of it
//! beyond that, and whether the batch says the resource itself is alive.
//!
//! Pure: [`crate::service_resolution`] finds or creates the rows and keeps them.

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
}

impl Batch {
    /// A batch of `signal`, with no machine's metrics.
    pub fn of(signal: TelemetryPillar) -> Self {
        Self {
            signal,
            has_host_metrics: false,
        }
    }
}

/// What a batch says of whether its resource is alive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heartbeat {
    /// The resource reports: seen now, its collector connected.
    Resource,
    /// Only its agent was heard. An agent that cannot read the cluster's API keeps sending
    /// its own metrics, so the cluster is seen when its inventory is read, not here
    /// (#7439).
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
    /// What finds its row.
    pub identifier: String,
    /// What a new row is called, when not by its identifier.
    pub name: Option<String>,
    /// The columns the attributes fill, on a new row and with each heartbeat.
    pub facts: Vec<(&'static str, String)>,
    /// The columns only a new row is given.
    pub on_create: Vec<(&'static str, String)>,
    /// What the batch says of it being alive.
    pub heartbeat: Heartbeat,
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
        }
    }

    /// The columns of `facts`, each from the first of its attributes that says it.
    fn with_facts(mut self, attributes: &[KeyValue], facts: &[(&'static str, &[&str])]) -> Self {
        for (column, keys) in facts {
            if let Some(value) = keys.iter().find_map(|key| text_label(attributes, key)) {
                self.facts.push((column, value.to_string()));
            }
        }
        self
    }
}

const AGENT_VERSION: (&str, &[&str]) = ("agentVersion", &["oneuptime.agent.version"]);
const OS_TYPE: (&str, &[&str]) = ("osType", &["os.type"]);
const OS_VERSION: (&str, &[&str]) = ("osVersion", &["os.description", "os.version"]);
const CLOUD_PROVIDER: (&str, &[&str]) = ("cloudProvider", &["cloud.provider"]);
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
/// the collector that reads them names the database it runs. An IoT fleet, the last, owns
/// none: its pages find its readings by the fleet's name.
pub fn discover(attributes: &[KeyValue], batch: Batch) -> Vec<DiscoveredResource> {
    use NonServiceResourceKind as Kind;
    let mut found = Vec::new();
    let named = |kind: Kind, key: &str| {
        text_label(attributes, key).map(|name| {
            DiscoveredResource::new(kind, name).with_facts(attributes, &[AGENT_VERSION])
        })
    };

    let mut of_the_machine = None;
    if let Some(id) = text_label(attributes, "oneuptime.database.server.id")
        .or_else(|| text_label(attributes, "database.server.id"))
        .filter(|_| is_told_by(Kind::DatabaseServer, batch.signal))
    {
        let mut database = DiscoveredResource::new(Kind::DatabaseServer, id)
            .with_facts(attributes, &[AGENT_VERSION]);
        database.on_create = vec![
            (
                "dbSystem",
                text_label(attributes, "db.system.name")
                    .or_else(|| text_label(attributes, "db.system"))
                    .unwrap_or("other")
                    .to_string(),
            ),
            ("discoverySource", "collector".to_string()),
        ];
        if batch.has_host_metrics {
            of_the_machine = Some(database);
        } else {
            found.push(database);
        }
    }

    if found.is_empty() {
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
                    (
                        "deploymentEnvironment",
                        &["deployment.environment.name", "deployment.environment"],
                    ),
                    RUNTIME_NAME,
                    RUNTIME_VERSION,
                    CLOUD_PROVIDER,
                    ("cloudPlatform", &["cloud.platform"]),
                    CLOUD_REGION,
                    CLOUD_ACCOUNT,
                ],
            );
            if let Some(addresses) = normalize_host_ip_addresses(attributes) {
                host.facts.push(("hostIpAddresses", addresses));
            }
            found.push(host);
        }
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
        found.push(
            DiscoveredResource::new(Kind::IoTFleet, name).with_facts(attributes, &[AGENT_VERSION]),
        );
    }
    found.retain(|resource| is_told_by(resource.kind, batch.signal));
    found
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
    application.facts.push((
        "clientType",
        match client {
            RumClientKind::Mobile => "mobile",
            RumClientKind::Browser => "browser",
        }
        .to_string(),
    ));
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
                signal: TelemetryPillar::Metrics,
                has_host_metrics: true,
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
