//! The first block of a reason: what the monitor watches, and what of it was compared.

use super::links::single_value;
use super::list::{code_line, joined, line, text_line};
use super::metric::lateness;
use super::names::{metric_name, storage_system};
use super::Platform;
use crate::criteria_types::compared::{stored_text, ComparedMetric};
use crate::criteria_types::monitor_type;
use crate::infra_scoping::{non_empty_str, ResolvedInfraScope};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{Map, Value};

/// A setting, and what it is called in the text.
type Setting = (&'static str, &'static str);

const NO_FILTERS: (&str, &[Setting]) = ("resourceFilters", &[]);
const OF_CONTAINERS: (&str, &[Setting]) = (
    "containerFilters",
    &[
        ("containerName", "Container Name Filter"),
        ("containerImage", "Container Image Filter"),
    ],
);

/// The texts of a type of monitor.
struct Block {
    heading: &'static str,
    /// What the monitor is told to watch, and what is said when it watches all there are.
    watched: Setting,
    all: &'static str,
    /// The labels that say which one a series is of, when it watches all.
    labels: &'static [&'static str],
    filters: (&'static str, &'static [Setting]),
}

fn block_of(monitor_type: &str) -> Option<Block> {
    let platform = |heading, watched, filters: &'static [Setting]| Block {
        heading,
        watched,
        all: "Unknown",
        labels: &[],
        filters: ("resourceFilters", filters),
    };
    Some(match monitor_type {
        monitor_type::KUBERNETES => Block {
            all: "All clusters",
            labels: &["resource.k8s.cluster.name", "k8s.cluster.name"],
            ..platform(
                "Kubernetes Cluster Details",
                ("clusterIdentifier", "Cluster"),
                &[("namespace", "Namespace")],
            )
        },
        monitor_type::PROXMOX => platform(
            "Proxmox Cluster Details",
            ("clusterIdentifier", "Cluster"),
            &[
                ("scope", "Scope Filter"),
                ("pveId", "Resource ID Filter"),
                ("nodeName", "Node Filter"),
                ("guestId", "Guest ID Filter"),
            ],
        ),
        monitor_type::OPENSTACK => platform(
            "OpenStack Cloud Details",
            ("cloudIdentifier", "Cloud"),
            &[
                ("regionName", "Region Filter"),
                ("availabilityZone", "Availability Zone Filter"),
                ("hypervisorName", "Hypervisor Filter"),
                ("serviceName", "Service Filter"),
                ("projectId", "Project Filter"),
            ],
        ),
        monitor_type::VMWARE => platform(
            "vCenter Details",
            ("vcenterIdentifier", "vCenter"),
            &[
                ("datacenterName", "Datacenter Filter"),
                ("clusterName", "Cluster Filter"),
                ("hostName", "Host Filter"),
                ("vmName", "Virtual Machine Filter"),
                ("datastoreName", "Datastore Filter"),
                ("resourcePoolPath", "Resource Pool Filter"),
            ],
        ),
        monitor_type::DOCKER_SWARM => platform(
            "Docker Swarm Cluster Details",
            ("clusterIdentifier", "Cluster"),
            &[
                ("serviceName", "Service Filter"),
                ("nodeName", "Node Filter"),
                ("containerName", "Container Name Filter"),
                ("containerImage", "Container Image Filter"),
            ],
        ),
        monitor_type::CEPH => platform(
            "Ceph Cluster Details",
            ("clusterIdentifier", "Cluster"),
            &[("osdId", "OSD Filter"), ("poolId", "Pool ID Filter")],
        ),
        monitor_type::STORAGE_ARRAY => platform(
            "Storage Array Details",
            ("arrayIdentifier", "Storage Array"),
            &[
                ("volumeName", "Volume Filter"),
                ("hostName", "Host Filter"),
                ("podName", "Pod Filter"),
                ("componentName", "Component Filter"),
                ("fileSystemName", "File System Filter"),
                ("bucketName", "Bucket Filter"),
            ],
        ),
        monitor_type::XCP_NG => platform(
            "XCP-ng Pool Details",
            ("poolIdentifier", "Pool"),
            &[
                ("scope", "Scope Filter"),
                ("xcpNgId", "Object Filter"),
                ("hostName", "Host Filter"),
            ],
        ),
        monitor_type::HOST => Block {
            heading: "Host Details",
            watched: ("hostIdentifier", "Host"),
            all: "All hosts",
            labels: &["resource.host.name", "host.name", "oneuptime.host.name"],
            filters: NO_FILTERS,
        },
        monitor_type::DOCKER => Block {
            heading: "Docker Host Details",
            watched: ("hostIdentifier", "Host"),
            all: "All Docker hosts",
            labels: &[
                "oneuptime.docker.host.name",
                "resource.host.name",
                "host.name",
            ],
            filters: OF_CONTAINERS,
        },
        monitor_type::PODMAN => Block {
            heading: "Podman Host Details",
            watched: ("hostIdentifier", "Host"),
            all: "All Podman hosts",
            labels: &[
                "oneuptime.podman.host.name",
                "resource.host.name",
                "host.name",
            ],
            filters: OF_CONTAINERS,
        },
        monitor_type::IOT_DEVICE => platform(
            "IoT Device Details",
            ("fleetIdentifier", "Fleet"),
            &[
                ("deviceId", "Device ID Filter"),
                ("deviceType", "Device Type Filter"),
                ("scope", "Scope Filter"),
            ],
        ),
        _ => return None,
    })
}

/// What a monitor watches.
pub(super) struct Watched<'a> {
    pub(super) monitor_type: &'a str,
    /// The settings of its step.
    pub(super) settings: Option<&'a Map<String, Value>>,
    /// What these narrowed its queries to.
    pub(super) scope: &'a ResolvedInfraScope,
    /// The labels of the series that the reason is about.
    pub(super) labels: Option<&'a Map<String, Value>>,
    /// The metric of its first query.
    pub(super) first_metric: Option<&'a str>,
}

impl Watched<'_> {
    /// The cluster, pool or host, when it is a single one. What has been renamed since the monitor
    /// was saved goes by its new name.
    pub(super) fn known_name(&self) -> Option<String> {
        let block = block_of(self.monitor_type)?;
        let saved = non_empty_str(self.settings.and_then(|own| own.get(block.watched.0)));
        let now = self.scope.primary_identifier.as_deref();
        let renamed = now.filter(|now| saved.is_none_or(|saved| !saved.eq_ignore_ascii_case(now)));
        if let Some(name) = renamed.or(saved) {
            return Some(name.to_string());
        }
        let mut labels = block.labels.iter();
        labels.find_map(|label| stored_text(self.labels?.get(*label)?))
    }

    pub(super) fn name(&self) -> String {
        let all = block_of(self.monitor_type).map_or("Unknown", |block| block.all);
        self.known_name().unwrap_or_else(|| all.to_string())
    }

    /// The block, for a type of monitor that has one.
    pub(super) fn details(&self, compared: Option<&ComparedMetric>) -> Option<MarkdownText> {
        let block = block_of(self.monitor_type)?;
        let settings = self.settings?;
        let labelled = |label: &str, value: &str| text_line(&format!("- {label}: "), value);
        let (kept_in, filters) = block.filters;
        let kept = settings.get(kept_in);
        let filters = filters.iter().filter_map(|(setting, label)| {
            let filter = kept.and_then(|kept| non_empty_str(kept.get(*setting)));
            let filter = filter.map(ToString::to_string);
            let filter = filter.or_else(|| self.own_namespace(setting, compared))?;
            Some(labelled(label, &filter))
        });
        let mut lines = vec![labelled(block.watched.1, &self.name())];
        match Platform::of(self.monitor_type) {
            Some(platform) => {
                let system = self.scope.storage_system.as_deref();
                let system = system.or_else(|| non_empty_str(settings.get("storageSystem")));
                let is_array = platform == Platform::StorageArray;
                let system = system.filter(|_| is_array).map(storage_system);
                lines.extend(system.map(|system| labelled("Platform", system)));
                lines.extend(self.metric_lines(platform, compared));
                lines.extend(filters);
                lines.extend(compared.and_then(lateness));
            }
            None => {
                let is_device = self.monitor_type == monitor_type::IOT_DEVICE;
                let device = self.labels.and_then(|labels| labels.get("device.id"));
                let device = device.filter(|_| is_device).and_then(stored_text);
                lines.extend(device.map(|device| code_line("- Device: ", &device)));
                lines.extend(filters);
                lines.extend(self.metric_line(compared));
            }
        }
        let lines = joined(&lines, "\n");
        let parts = [
            MarkdownArg::Text(block.heading),
            MarkdownArg::Markdown(&lines),
        ];
        Some(FeedMarkdown::template(&["**", "**\n", ""], &parts))
    }

    /// The namespace a query of a Kubernetes monitor filters by itself.
    fn own_namespace(&self, setting: &str, compared: Option<&ComparedMetric>) -> Option<String> {
        let is_asked = setting == "namespace";
        let attributes = compared.filter(|_| is_asked).map(|of| &of.attributes)?;
        let mut names = ["resource.k8s.namespace.name", "k8s.namespace.name"].into_iter();
        names.find_map(|name| single_value(attributes.get(name)?))
    }

    /// What the criteria compared (`describeCriteriaMetric`). A formula is what its threshold was
    /// written for; its metrics are what people look for.
    fn metric_lines(
        &self,
        platform: Platform,
        compared: Option<&ComparedMetric>,
    ) -> Vec<MarkdownText> {
        let Some(compared) = compared else {
            let metric = self
                .first_metric
                .map(|metric| code_line("- Metric: ", metric));
            return metric.into_iter().collect();
        };
        if !compared.is_formula {
            let metric = known_as(platform, &compared.name, &compared.attributes);
            return vec![line("- Metric: ", &metric)];
        }
        let mut lines = vec![match &compared.title {
            Some(title) => text_line("- Metric: ", title),
            None => code_line("- Metric: ", &compared.alias),
        }];
        let formula = compared.formula.as_deref();
        lines.extend(formula.map(|formula| code_line("- Formula: ", formula)));
        let metrics = compared.parts.iter().filter(|part| !part.is_formula);
        lines.extend(metrics.map(|part| {
            let alias = FeedMarkdown::code(&part.alias);
            let metric = known_as(platform, &part.name, &part.attributes);
            let parts = [&alias, &metric].map(MarkdownArg::Markdown);
            FeedMarkdown::template(&["  - ", " = ", ""], &parts)
        }));
        lines
    }

    /// The same in one line, where the metric's details follow (`describeCriteriaMetricLine`).
    fn metric_line(&self, compared: Option<&ComparedMetric>) -> Option<MarkdownText> {
        let Some(compared) = compared else {
            let metric = self.first_metric?;
            return Some(code_line("- Metric: ", metric));
        };
        Some(match &compared.title {
            _ if !compared.is_formula => code_line("- Metric: ", &compared.name),
            Some(title) => text_line("- Metric: ", title),
            None => {
                let alias = FeedMarkdown::code(&compared.alias);
                let alias = [MarkdownArg::Markdown(&alias)];
                FeedMarkdown::template(&["- Metric: ", " (formula)"], &alias)
            }
        })
    }
}

/// A metric by the name people know it by, and as its source writes it.
fn known_as(platform: Platform, metric: &str, filters: &Map<String, Value>) -> MarkdownText {
    let code = FeedMarkdown::code(metric);
    let name = metric_name(platform, metric, Some(filters)).filter(|name| *name != metric);
    match name {
        Some(name) => {
            let parts = [MarkdownArg::Text(name), MarkdownArg::Markdown(&code)];
            FeedMarkdown::template(&["", " (", ")"], &parts)
        }
        None => code,
    }
}
