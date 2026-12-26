//! Rust ports of the two dashboard JSONB repair data migrations from
//! `18.0.0`..`18.7.0`:
//!
//! - `ScopeTemplateDashboardVariablesToTheirResources` (`#11258`)
//! - `GroupHostsDashboardChartsByHost`

use crate::error_text;
use crate::migrated_version::parse_version_parts;
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

const PAGE_SIZE: i64 = 1000;
const LEGACY_HOST_GROUP_BY_KEY: &str = "host.name";
const HOST_GROUP_BY_KEY: &str = "resource.host.name";
const VARIABLE_TYPE_TELEMETRY_ATTRIBUTE: &str = "Telemetry Attribute";
const COMPONENT_TYPE_TEXT: &str = "Text";
const COMPONENT_TYPE_CHART: &str = "Chart";
const TITLE_ARGUMENTS: &[&str] = &["title", "chartTitle", "gaugeTitle", "tableTitle"];
/// The first release of this server. Those before are the Node release's.
const FIRST_RELEASE: [u64; 3] = [18, 8, 0];

#[derive(Debug, Clone, Copy)]
struct ScopedVariableSig {
    name: &'static str,
    attribute_key: &'static str,
    resource_scope: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct WidgetSig {
    component_type: &'static str,
    title: &'static str,
    metric_name: Option<&'static str>,
}

#[derive(Debug, Clone, Copy)]
struct ScopedTemplate {
    variables: &'static [ScopedVariableSig],
    widgets: &'static [WidgetSig],
}

/// The 10 infrastructure dashboard templates whose variables carry a
/// `resourceScope` in OneUptime `18.7.6` (`TemplateVariableResourceScopeRepair`).
const SCOPED_TEMPLATES: &[ScopedTemplate] = &[
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "cluster",
            attribute_key: "resource.k8s.cluster.name",
            resource_scope: "KubernetesCluster",
        }],
        widgets: &[
            WidgetSig {
                component_type: "Value",
                title: "Pod CPU (cores, avg)",
                metric_name: Some("k8s.pod.cpu.usage"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Pod Memory (avg)",
                metric_name: Some("k8s.pod.memory.usage"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Node CPU (cores, avg)",
                metric_name: Some("k8s.node.cpu.usage"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Node Memory (avg)",
                metric_name: Some("k8s.node.memory.usage"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Pod CPU Cores Over Time",
                metric_name: Some("k8s.pod.cpu.usage"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Memory Usage Over Time",
                metric_name: Some("k8s.pod.memory.usage"),
            },
            WidgetSig {
                component_type: "KubernetesPodList",
                title: "Pods",
                metric_name: None,
            },
            WidgetSig {
                component_type: "KubernetesNodeList",
                title: "Nodes",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Value",
                title: "Busiest Node CPU (cores, peak)",
                metric_name: Some("k8s.node.cpu.usage"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Network I/O",
                metric_name: Some("k8s.pod.network.io"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Container Restarts Over Time",
                metric_name: Some("k8s.container.restarts.increase"),
            },
            WidgetSig {
                component_type: "Table",
                title: "Deployment Replicas",
                metric_name: Some("k8s.deployment.available"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "Cluster Logs",
                metric_name: None,
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "cluster",
            attribute_key: "resource.k8s.cluster.name",
            resource_scope: "KubernetesCluster",
        }],
        widgets: &[
            WidgetSig {
                component_type: "Value",
                title: "Node Cost $/hr (avg per node)",
                metric_name: Some("node_total_hourly_cost"),
            },
            WidgetSig {
                component_type: "Value",
                title: "CPU Cost $/core-hr (avg)",
                metric_name: Some("node_cpu_hourly_cost"),
            },
            WidgetSig {
                component_type: "Value",
                title: "RAM Cost $/GiB-hr (avg)",
                metric_name: Some("node_ram_hourly_cost"),
            },
            WidgetSig {
                component_type: "Value",
                title: "PV Cost $/hr (avg per volume)",
                metric_name: Some("pv_hourly_cost"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Node Hourly Cost ($/hr, stacked by node)",
                metric_name: Some("node_total_hourly_cost"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "CPU Cost per Core Hour by Node",
                metric_name: Some("node_cpu_hourly_cost"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "RAM Cost per GiB Hour by Node",
                metric_name: Some("node_ram_hourly_cost"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Persistent Volume Hourly Cost (stacked by volume)",
                metric_name: Some("pv_hourly_cost"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Load Balancer Hourly Cost (stacked by service)",
                metric_name: Some("kubecost_load_balancer_cost"),
            },
            WidgetSig {
                component_type: "Table",
                title: "Cost by Node ($/hr)",
                metric_name: Some("node_total_hourly_cost"),
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "host",
            attribute_key: "resource.host.name",
            resource_scope: "Host",
        }],
        widgets: &[
            WidgetSig {
                component_type: "Value",
                title: "Avg CPU",
                metric_name: Some("system.cpu.utilization"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Avg Memory",
                metric_name: Some("system.memory.usage"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Disk I/O",
                metric_name: Some("system.disk.io"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Network I/O",
                metric_name: Some("system.network.io"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "CPU Utilization by Host",
                metric_name: Some("system.cpu.utilization"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Memory Usage by Host",
                metric_name: Some("system.memory.usage"),
            },
            WidgetSig {
                component_type: "HostList",
                title: "All Hosts",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Gauge",
                title: "Avg CPU Utilization",
                metric_name: Some("system.cpu.utilization"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Filesystem Usage by Host",
                metric_name: Some("system.filesystem.usage"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Disk I/O by Host",
                metric_name: Some("system.disk.io"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Network I/O by Host",
                metric_name: Some("system.network.io"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Process Count by Host",
                metric_name: Some("system.processes.count"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "Recent Logs",
                metric_name: None,
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "cluster",
            attribute_key: "resource.proxmox.cluster.name",
            resource_scope: "ProxmoxCluster",
        }],
        widgets: &[
            WidgetSig {
                component_type: "ProxmoxNodeList",
                title: "Nodes",
                metric_name: None,
            },
            WidgetSig {
                component_type: "ProxmoxGuestList",
                title: "Guests",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Chart",
                title: "CPU Usage Ratio (avg across nodes & guests)",
                metric_name: Some("pve_cpu_usage_ratio"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Memory Usage (avg across nodes & guests)",
                metric_name: Some("pve_memory_usage_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Network Receive Throughput",
                metric_name: Some("pve_network_receive_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Network Transmit Throughput",
                metric_name: Some("pve_network_transmit_bytes"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "Cluster Logs",
                metric_name: None,
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "vcenter",
            attribute_key: "resource.vmware.vcenter.name",
            resource_scope: "VMwareVCenter",
        }],
        widgets: &[
            WidgetSig {
                component_type: "VMwareHostList",
                title: "Hosts",
                metric_name: None,
            },
            WidgetSig {
                component_type: "VMwareVirtualMachineList",
                title: "Virtual Machines",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Value",
                title: "Host CPU (avg %)",
                metric_name: Some("vcenter.host.cpu.utilization"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Host Memory (avg %)",
                metric_name: Some("vcenter.host.memory.utilization"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Datastore Used (avg %)",
                metric_name: Some("vcenter.datastore.disk.utilization"),
            },
            WidgetSig {
                component_type: "Value",
                title: "VM CPU Ready (avg %)",
                metric_name: Some("vcenter.vm.cpu.readiness"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Host CPU Utilization",
                metric_name: Some("vcenter.host.cpu.utilization"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Host Memory Utilization",
                metric_name: Some("vcenter.host.memory.utilization"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Datastore Utilization",
                metric_name: Some("vcenter.datastore.disk.utilization"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "VM CPU Ready (avg across VMs)",
                metric_name: Some("vcenter.vm.cpu.readiness"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "VM Memory Ballooned (max per VM)",
                metric_name: Some("vcenter.vm.memory.ballooned"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Host Network Throughput (avg per host)",
                metric_name: Some("vcenter.host.network.throughput"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "vCenter Logs",
                metric_name: None,
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "pool",
            attribute_key: "resource.xcp_ng.pool.name",
            resource_scope: "XcpNgPool",
        }],
        widgets: &[
            WidgetSig {
                component_type: "XcpNgHostList",
                title: "Hosts",
                metric_name: None,
            },
            WidgetSig {
                component_type: "XcpNgVmList",
                title: "VMs",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Chart",
                title: "Host CPU Usage",
                metric_name: Some("xcp_host_cpu_average"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Host Memory Free",
                metric_name: Some("xcp_host_memory_free_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "VM CPU Usage (avg across VMs)",
                metric_name: Some("xcp_vm_cpu_usage"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Storage Repository Used",
                metric_name: Some("xcp_sr_physical_usage_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Host Network Receive (avg per interface)",
                metric_name: Some("xcp_host_network_receive_bytes_total"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Host Network Transmit (avg per interface)",
                metric_name: Some("xcp_host_network_transmit_bytes_total"),
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "cloud",
            attribute_key: "resource.openstack.cloud.name",
            resource_scope: "OpenStackCloud",
        }],
        widgets: &[
            WidgetSig {
                component_type: "Value",
                title: "Identity API",
                metric_name: Some("openstack_identity_up"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Compute API",
                metric_name: Some("openstack_nova_up"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Placement API",
                metric_name: Some("openstack_placement_up"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Network API",
                metric_name: Some("openstack_neutron_up"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Block Storage API",
                metric_name: Some("openstack_cinder_up"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Image API",
                metric_name: Some("openstack_glance_up"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Nova Services (lowest per binary)",
                metric_name: Some("openstack_nova_agent_state"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Neutron Agents (lowest per binary)",
                metric_name: Some("openstack_neutron_agent_state"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Cinder Services (lowest per binary)",
                metric_name: Some("openstack_cinder_agent_state"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Collection Time (longest per service)",
                metric_name: Some("scrape_duration_seconds"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "vCPUs Allocated (per hypervisor)",
                metric_name: Some("openstack_placement_resource_usage"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Memory Allocated (per hypervisor)",
                metric_name: Some("openstack_placement_resource_usage"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Storage Pool Free (per pool)",
                metric_name: Some("openstack_cinder_pool_capacity_free_gb"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Running Instances (per hypervisor)",
                metric_name: Some("openstack_nova_running_vms"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "OpenStack Logs",
                metric_name: None,
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "cluster",
            attribute_key: "resource.ceph.cluster.name",
            resource_scope: "CephCluster",
        }],
        widgets: &[
            WidgetSig {
                component_type: "CephOsdList",
                title: "OSDs",
                metric_name: None,
            },
            WidgetSig {
                component_type: "CephPoolList",
                title: "Pools",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Value",
                title: "Health (0 OK / 1 WARN / 2 ERR)",
                metric_name: Some("ceph_health_status"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Capacity Used",
                metric_name: Some("ceph_cluster_total_used_bytes"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Capacity Total",
                metric_name: Some("ceph_cluster_total_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Capacity Used Over Time",
                metric_name: Some("ceph_cluster_total_used_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Degraded PGs",
                metric_name: Some("ceph_pg_degraded"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Client Read Throughput",
                metric_name: Some("ceph_pool_rd_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Client Write Throughput",
                metric_name: Some("ceph_pool_wr_bytes"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "Cluster Logs",
                metric_name: None,
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "array",
            attribute_key: "resource.storage.array.name",
            resource_scope: "StorageArray",
        }],
        widgets: &[
            WidgetSig {
                component_type: "StorageArrayVolumeList",
                title: "Volumes",
                metric_name: None,
            },
            WidgetSig {
                component_type: "StorageArrayHardwareList",
                title: "Hardware",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Value",
                title: "Capacity Used (%)",
                metric_name: Some("purefa_array_space_utilization"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Data Reduction Ratio",
                metric_name: Some("purefa_array_space_data_reduction_ratio"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Usable Capacity",
                metric_name: Some("purefa_array_space_bytes"),
            },
            WidgetSig {
                component_type: "Value",
                title: "Free Capacity",
                metric_name: Some("purefa_array_space_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Capacity Used Over Time",
                metric_name: Some("purefa_array_space_utilization"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Data Reduction Over Time",
                metric_name: Some("purefa_array_space_data_reduction_ratio"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Read & Write Latency",
                metric_name: Some("purefa_array_performance_latency_usec"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Read & Write IOPS",
                metric_name: Some("purefa_array_performance_throughput_iops"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Read & Write Bandwidth",
                metric_name: Some("purefa_array_performance_bandwidth_bytes"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Open Alerts",
                metric_name: Some("purefa_alerts_open"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "Array Logs",
                metric_name: None,
            },
        ],
    },
    ScopedTemplate {
        variables: &[ScopedVariableSig {
            name: "cluster",
            attribute_key: "resource.docker.swarm.cluster.name",
            resource_scope: "DockerSwarmCluster",
        }],
        widgets: &[
            WidgetSig {
                component_type: "DockerSwarmNodeList",
                title: "Nodes",
                metric_name: None,
            },
            WidgetSig {
                component_type: "DockerSwarmServiceList",
                title: "Services",
                metric_name: None,
            },
            WidgetSig {
                component_type: "Chart",
                title: "CPU Utilization (avg across containers)",
                metric_name: Some("container.cpu.utilization"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Memory Usage (avg across containers)",
                metric_name: Some("container.memory.usage.total"),
            },
            WidgetSig {
                component_type: "Chart",
                title: "Process Count (sum across containers)",
                metric_name: Some("container.pids.count"),
            },
            WidgetSig {
                component_type: "LogStream",
                title: "Cluster Logs",
                metric_name: None,
            },
        ],
    },
];

/// The 6 charts of the Hosts Dashboard template that group by
/// `resource.host.name` (`HostsDashboardChartGroupingRepair`).
const HOST_TEMPLATE_CHARTS: &[(&str, &str)] = &[
    ("CPU Utilization by Host", "system.cpu.utilization"),
    ("Memory Usage by Host", "system.memory.usage"),
    ("Filesystem Usage by Host", "system.filesystem.usage"),
    ("Disk I/O by Host", "system.disk.io"),
    ("Network I/O by Host", "system.network.io"),
    ("Process Count by Host", "system.processes.count"),
];

fn read_widget_title(arguments: &Map<String, Value>) -> Option<&str> {
    for key in TITLE_ARGUMENTS {
        if let Some(val) = arguments.get(*key).and_then(Value::as_str) {
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn read_widget_metric_name(arguments: &Map<String, Value>) -> Option<&str> {
    arguments
        .get("metricQueryConfig")
        .and_then(Value::as_object)
        .and_then(|c| c.get("metricQueryData"))
        .and_then(Value::as_object)
        .and_then(|d| d.get("filterData"))
        .and_then(Value::as_object)
        .and_then(|f| f.get("metricName"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn component_matches_widget(component: &Value, template_widget: &WidgetSig) -> bool {
    let Some(obj) = component.as_object() else {
        return false;
    };
    let Some(component_type) = obj.get("componentType").and_then(Value::as_str) else {
        return false;
    };
    if component_type == COMPONENT_TYPE_TEXT || component_type != template_widget.component_type {
        return false;
    }
    let Some(args) = obj.get("arguments").and_then(Value::as_object) else {
        return false;
    };
    let Some(title) = read_widget_title(args) else {
        return false;
    };
    if title != template_widget.title {
        return false;
    }
    match template_widget.metric_name {
        None => true,
        Some(expected) => read_widget_metric_name(args) == Some(expected),
    }
}

fn holds_template_widget(components: &[Value], template: &ScopedTemplate) -> bool {
    components.iter().any(|component| {
        template
            .widgets
            .iter()
            .any(|widget| component_matches_widget(component, widget))
    })
}

fn matches_template_variable(variable: &Map<String, Value>, sig: &ScopedVariableSig) -> bool {
    variable.get("type").and_then(Value::as_str) == Some(VARIABLE_TYPE_TELEMETRY_ATTRIBUTE)
        && variable.get("name").and_then(Value::as_str) == Some(sig.name)
        && variable.get("attributeKey").and_then(Value::as_str) == Some(sig.attribute_key)
}

/// Pure port of `TemplateVariableResourceScopeRepair.repair`. Returns `Some`
/// with the repaired config when at least one variable gets a `resourceScope`.
pub(super) fn repair_template_variable_scopes(config: &Value) -> Option<Value> {
    let obj = config.as_object()?;
    let components = obj.get("components").and_then(Value::as_array)?;
    let variables = obj.get("variables").and_then(Value::as_array)?;

    let mut scopes: BTreeMap<usize, &'static str> = BTreeMap::new();
    for template in SCOPED_TEMPLATES {
        if !holds_template_widget(components, template) {
            continue;
        }
        for (index, variable) in variables.iter().enumerate() {
            let Some(var_obj) = variable.as_object() else {
                continue;
            };
            if var_obj.contains_key("resourceScope") || scopes.contains_key(&index) {
                continue;
            }
            for sig in template.variables {
                if matches_template_variable(var_obj, sig) {
                    scopes.insert(index, sig.resource_scope);
                    break;
                }
            }
        }
    }

    if scopes.is_empty() {
        return None;
    }

    let mut next = config.clone();
    if let Some(vars) = next.get_mut("variables").and_then(Value::as_array_mut) {
        for (index, scope) in scopes {
            if let Some(var_obj) = vars.get_mut(index).and_then(Value::as_object_mut) {
                var_obj.insert(
                    "resourceScope".to_string(),
                    Value::String(scope.to_string()),
                );
            }
        }
    }
    Some(next)
}

/// Pure port of `HostsDashboardChartGroupingRepair.repair`. Returns `Some`
/// with the repaired config when at least one host chart is regrouped.
pub(super) fn repair_hosts_dashboard_charts(config: &Value) -> Option<Value> {
    let obj = config.as_object()?;
    let components = obj.get("components").and_then(Value::as_array)?;

    let mut indexes: Vec<usize> = Vec::new();
    for (index, component) in components.iter().enumerate() {
        let Some(comp_obj) = component.as_object() else {
            continue;
        };
        if comp_obj.get("componentType").and_then(Value::as_str) != Some(COMPONENT_TYPE_CHART) {
            continue;
        }
        let Some(args) = comp_obj.get("arguments").and_then(Value::as_object) else {
            continue;
        };
        let Some(title) = args.get("chartTitle").and_then(Value::as_str) else {
            continue;
        };
        let Some(mqd) = args
            .get("metricQueryConfig")
            .and_then(Value::as_object)
            .and_then(|c| c.get("metricQueryData"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let Some(metric_name) = mqd
            .get("filterData")
            .and_then(Value::as_object)
            .and_then(|f| f.get("metricName"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let is_legacy_group = mqd
            .get("groupByAttributeKeys")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.len() == 1 && arr[0].as_str() == Some(LEGACY_HOST_GROUP_BY_KEY));
        if is_legacy_group
            && HOST_TEMPLATE_CHARTS
                .iter()
                .any(|(t, m)| *t == title && *m == metric_name)
        {
            indexes.push(index);
        }
    }

    if indexes.is_empty() {
        return None;
    }

    let mut next = config.clone();
    if let Some(comps) = next.get_mut("components").and_then(Value::as_array_mut) {
        for index in indexes {
            if let Some(mqd) = comps
                .get_mut(index)
                .and_then(Value::as_object_mut)
                .and_then(|c| c.get_mut("arguments"))
                .and_then(Value::as_object_mut)
                .and_then(|a| a.get_mut("metricQueryConfig"))
                .and_then(Value::as_object_mut)
                .and_then(|c| c.get_mut("metricQueryData"))
                .and_then(Value::as_object_mut)
            {
                mqd.insert(
                    "groupByAttributeKeys".to_string(),
                    json!([HOST_GROUP_BY_KEY]),
                );
            }
        }
    }
    Some(next)
}

async fn collect_dashboards_containing(
    pool: &PgPool,
    containment: &Value,
    made_before: Option<DateTime<Utc>>,
    out: &mut BTreeSet<Uuid>,
) -> Result<(), String> {
    let mut cursor: Option<Uuid> = None;
    loop {
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id"
               FROM "Dashboard"
               WHERE "deletedAt" IS NULL
                 AND "dashboardViewConfig" @> $1::jsonb
                 AND ($3::uuid IS NULL OR "_id" > $3::uuid)
                 AND ($4::timestamptz IS NULL OR "createdAt" < $4::timestamptz)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(containment)
        .bind(PAGE_SIZE)
        .bind(cursor)
        .bind(made_before)
        .fetch_all(pool)
        .await
        .map_err(error_text)?;

        let page_len = ids.len();
        for id in &ids {
            out.insert(*id);
        }
        if (page_len as i64) < PAGE_SIZE {
            break;
        }
        cursor = ids.last().copied();
    }
    Ok(())
}

/// Puts the dashboards right that hold one of `signs`, of those made before `made_before` if there
/// is one. A dashboard that fails is logged and stays as it is. Answers how many were put right.
async fn repair_dashboards(
    pool: &PgPool,
    migration: &str,
    signs: &[Value],
    made_before: Option<DateTime<Utc>>,
    repair: fn(&Value) -> Option<Value>,
) -> Result<usize, String> {
    let mut candidate_ids: BTreeSet<Uuid> = BTreeSet::new();
    for sign in signs {
        collect_dashboards_containing(pool, sign, made_before, &mut candidate_ids).await?;
    }
    let mut repaired_count: usize = 0;
    for dashboard_id in candidate_ids {
        match repair_dashboard(pool, dashboard_id, repair).await {
            Ok(true) => repaired_count += 1,
            Ok(false) => {}
            Err(err) => {
                tracing::error!("{migration}: failed on dashboard {dashboard_id}: {err}");
            }
        }
    }
    Ok(repaired_count)
}

/// Stores what `repair` makes of one dashboard, unless somebody has saved it meanwhile. Whether it
/// has.
async fn repair_dashboard(
    pool: &PgPool,
    dashboard_id: Uuid,
    repair: fn(&Value) -> Option<Value>,
) -> Result<bool, sqlx::Error> {
    let stored: Option<Value> = sqlx::query_scalar(
        r#"SELECT "dashboardViewConfig" FROM "Dashboard" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(dashboard_id)
    .fetch_optional(pool)
    .await?
    .flatten();

    let Some(stored) = stored else {
        return Ok(false);
    };
    let Some(repaired) = repair(&stored) else {
        return Ok(false);
    };

    let done = sqlx::query(
        r#"UPDATE "Dashboard"
           SET "dashboardViewConfig" = $1::jsonb, "updatedAt" = now()
           WHERE "_id" = $2 AND "deletedAt" IS NULL AND "dashboardViewConfig" = $3::jsonb"#,
    )
    .bind(&repaired)
    .bind(dashboard_id)
    .bind(&stored)
    .execute(pool)
    .await?;

    Ok(done.rows_affected() > 0)
}

/// `ScopeTemplateDashboardVariablesToTheirResources` (`#11258`).
pub(super) async fn scope_template_dashboard_variables_to_their_resources(
    pool: &PgPool,
) -> Result<(), String> {
    scope_template_variables(pool, None).await
}

/// The same once more, on a server whose first build passed over every dashboard (#20430): those
/// that were there when it ran get their Resource Type. One without it that was made since, or
/// that the Node release went through, has none because somebody chose that.
pub async fn scope_template_variables_passed_over(pool: &PgPool) -> Result<(), String> {
    match scoped_by_this_server_at(pool).await.map_err(error_text)? {
        Some(ran_at) => scope_template_variables(pool, Some(ran_at)).await,
        None => Ok(()),
    }
}

/// When `ScopeTemplateDashboardVariablesToTheirResources` ran, if this server ran it and not the
/// Node release. Each release records its version before the first migrations that it runs; those
/// of Node before 18.5 did not.
async fn scoped_by_this_server_at(pool: &PgPool) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    let ran: Option<(DateTime<Utc>, Option<String>)> = sqlx::query_as(
        r#"SELECT ran."executedAt",
                  (SELECT release."name" FROM "DataMigrations" release
                   WHERE release."name" LIKE 'MigratedBy:%'
                     AND release."executedAt" <= ran."executedAt"
                   ORDER BY release."executedAt" DESC LIMIT 1)
           FROM "DataMigrations" ran
           WHERE ran."name" = 'ScopeTemplateDashboardVariablesToTheirResources'
             AND ran."executed"
           ORDER BY ran."executedAt" LIMIT 1"#,
    )
    .fetch_optional(pool)
    .await?;
    Ok(ran.and_then(|(ran_at, release)| {
        // `MigratedBy:<its newest schema migration>:<version>`
        let version = parse_version_parts(release?.splitn(3, ':').nth(2))?;
        (version >= FIRST_RELEASE).then_some(ran_at)
    }))
}

async fn scope_template_variables(
    pool: &PgPool,
    made_before: Option<DateTime<Utc>>,
) -> Result<(), String> {
    let mut seen_sigs: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
    let mut signs: Vec<Value> = Vec::new();
    for template in SCOPED_TEMPLATES {
        for sig in template.variables {
            if !seen_sigs.insert((sig.name, sig.attribute_key, sig.resource_scope)) {
                continue;
            }
            signs.push(json!({
                "variables": [{
                    "type": VARIABLE_TYPE_TELEMETRY_ATTRIBUTE,
                    "name": sig.name,
                    "attributeKey": sig.attribute_key,
                }]
            }));
        }
    }

    let repaired_count = repair_dashboards(
        pool,
        "ScopeTemplateDashboardVariablesToTheirResources",
        &signs,
        made_before,
        repair_template_variable_scopes,
    )
    .await?;
    if repaired_count > 0 {
        tracing::info!(
            "ScopeTemplateDashboardVariablesToTheirResources: named the resource kind of the template variable on {repaired_count} dashboard(s)."
        );
    }
    Ok(())
}

/// `GroupHostsDashboardChartsByHost`.
pub(super) async fn group_hosts_dashboard_charts_by_host(pool: &PgPool) -> Result<(), String> {
    let sign = json!({
        "components": [{
            "componentType": COMPONENT_TYPE_CHART,
            "arguments": {
                "metricQueryConfig": {
                    "metricQueryData": {
                        "groupByAttributeKeys": [LEGACY_HOST_GROUP_BY_KEY],
                    }
                }
            }
        }]
    });

    let repaired_count = repair_dashboards(
        pool,
        "GroupHostsDashboardChartsByHost",
        &[sign],
        None,
        repair_hosts_dashboard_charts,
    )
    .await?;
    if repaired_count > 0 {
        tracing::info!(
            "GroupHostsDashboardChartsByHost: grouped the Hosts Dashboard's charts by host on {repaired_count} dashboard(s)."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migrations_18x::migrations_18x_tests::dashboards_of_older_releases;
    use crate::test_support::TestResult;

    #[test]
    fn a_dashboard_of_an_older_template_becomes_what_the_template_makes_now() -> TestResult {
        for (template, older, now) in dashboards_of_older_releases()? {
            let scoped = repair_template_variable_scopes(&older).ok_or(template)?;
            let repaired = repair_hosts_dashboard_charts(&scoped).unwrap_or(scoped);
            assert_eq!(repaired, now, "{template}");
            assert_eq!(repair_template_variable_scopes(&now), None, "{template}");

            // Somebody's own dashboard has such a variable too, and no widget of the template.
            let mut own = older;
            for widget in own["components"].as_array_mut().ok_or(template)? {
                widget["arguments"] = json!({ "chartTitle": "My own chart" });
            }
            assert_eq!(repair_template_variable_scopes(&own), None, "{template}");
        }
        Ok(())
    }

    #[test]
    fn host_charts_regroup_only_template_charts_on_legacy_host_name() {
        let board = json!({
            "components": [
                {
                    "componentType": "Chart",
                    "arguments": {
                        "chartTitle": "CPU Utilization by Host",
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": { "metricName": "system.cpu.utilization" },
                                "groupByAttributeKeys": ["host.name"]
                            }
                        }
                    }
                },
                {
                    "componentType": "Chart",
                    "arguments": {
                        "chartTitle": "Custom App Metric",
                        "metricQueryConfig": {
                            "metricQueryData": {
                                "filterData": { "metricName": "app.requests" },
                                "groupByAttributeKeys": ["host.name"]
                            }
                        }
                    }
                }
            ]
        });

        let repaired = repair_hosts_dashboard_charts(&board);
        assert_eq!(
            repaired.as_ref().map(|c| {
                (
                    &c["components"][0]["arguments"]["metricQueryConfig"]["metricQueryData"]
                        ["groupByAttributeKeys"],
                    &c["components"][1]["arguments"]["metricQueryConfig"]["metricQueryData"]
                        ["groupByAttributeKeys"],
                )
            }),
            Some((&json!(["resource.host.name"]), &json!(["host.name"])))
        );
        if let Some(ref updated) = repaired {
            assert_eq!(repair_hosts_dashboard_charts(updated), None);
        }
    }
}
