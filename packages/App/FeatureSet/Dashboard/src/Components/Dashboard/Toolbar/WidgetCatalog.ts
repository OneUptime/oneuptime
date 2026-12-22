import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import IconProp from "Common/Types/Icon/IconProp";
import { Translator, translationKey } from "Common/Types/Translator";

/*
 * The widget picker groups every dashboard widget twice: into a narrow
 * category (what the widget shows) and into a broader group (why you would
 * reach for that category). The group is what the picker renders as a section
 * heading in its left rail, so a project with a dozen integrations still has a
 * short, scannable list to navigate.
 */
export enum WidgetCategoryGroup {
  General = "General",
  Observability = "Observability",
  Infrastructure = "Infrastructure",
}

export const WIDGET_CATEGORY_GROUP_ORDER: ReadonlyArray<WidgetCategoryGroup> = [
  WidgetCategoryGroup.General,
  WidgetCategoryGroup.Observability,
  WidgetCategoryGroup.Infrastructure,
];

/*
 * Each group's heading in the picker's rail, as a key the extractor sees
 * (it reads no enum's values): looked up where the rail draws it.
 */
export const WIDGET_CATEGORY_GROUP_LABELS: Readonly<
  Record<WidgetCategoryGroup, string>
> = {
  [WidgetCategoryGroup.General]: translationKey("General"),
  [WidgetCategoryGroup.Observability]: translationKey("Observability"),
  [WidgetCategoryGroup.Infrastructure]: translationKey("Infrastructure"),
};

export interface WidgetCatalogItem {
  type: DashboardComponentType;
  // Its name in its category of the picker: "Hosts" under Docker.
  label: string;
  /*
   * Its name away from its category - in its settings' badge and on the
   * board while it is edited (getWidgetTypeName) - where the label alone is
   * another widget's too or says too little there: Docker's "Hosts" is
   * "Docker Hosts", External Data Sources' "Chart" is "Data Source Chart",
   * as the product names them elsewhere (the inventory, the side menus).
   * Left out where the label says it alone ("Log Stream", "Funnel").
   */
  name?: string;
  icon: IconProp;
  description: string;
  /*
   * Extra search terms that are not in the label or description. These let
   * someone find the SLO widget by typing "error budget", or the HTML widget
   * by typing "iframe", without stuffing the visible copy with synonyms.
   */
  keywords: ReadonlyArray<string>;
}

export interface WidgetCatalogCategory {
  name: string;
  group: WidgetCategoryGroup;
  description: string;
  icon: IconProp;
  items: ReadonlyArray<WidgetCatalogItem>;
}

export const WIDGET_CATALOG: ReadonlyArray<WidgetCatalogCategory> = [
  {
    // A key the extractor sees: the picker looks each category's name up.
    name: translationKey("Essentials"),
    group: WidgetCategoryGroup.General,
    icon: IconProp.Sparkles,
    description:
      "Layout and presentation widgets that do not need a data source.",
    items: [
      {
        type: DashboardComponentType.Text,
        label: "Text",
        icon: IconProp.Text,
        description: "Free-form Markdown text for headers and notes.",
        keywords: ["markdown", "note", "heading", "title", "label", "comment"],
      },
      {
        type: DashboardComponentType.Clock,
        label: "Clock",
        icon: IconProp.Clock,
        description:
          "Current time in any timezone — digital or analog. Add one per office so you can see who is awake.",
        keywords: ["time", "timezone", "world", "analog", "digital", "utc"],
      },
      {
        type: DashboardComponentType.Html,
        label: "HTML",
        icon: IconProp.Code,
        description:
          "Your own HTML, CSS, and JavaScript, rendered in a sandbox.",
        keywords: ["embed", "iframe", "custom", "css", "javascript", "script"],
      },
    ],
  },
  {
    name: "Metrics",
    group: WidgetCategoryGroup.General,
    icon: IconProp.ChartBar,
    description: "Charts, numbers, and tables built from a metrics query.",
    items: [
      {
        type: DashboardComponentType.Chart,
        label: "Chart",
        icon: IconProp.ChartBar,
        description: "Time-series chart from a metrics query.",
        keywords: ["graph", "line", "area", "bar", "timeseries", "metric"],
      },
      {
        type: DashboardComponentType.Value,
        label: "Value",
        icon: IconProp.Hashtag,
        description: "Single big-number stat, ideal for KPIs.",
        keywords: ["number", "stat", "kpi", "single", "counter", "metric"],
      },
      {
        type: DashboardComponentType.Gauge,
        label: "Gauge",
        icon: IconProp.Gauge,
        description: "Radial gauge for a percent or threshold.",
        keywords: ["dial", "radial", "percent", "threshold", "meter", "metric"],
      },
      {
        type: DashboardComponentType.Table,
        label: "Table",
        icon: IconProp.TableCells,
        description:
          "Tabular metric values — set a Group By (e.g. host.name) for one row per entity, or none for time-bucketed rows. Add formulas for derived columns like availability %.",
        /*
         * Its columns color values past a warning or critical threshold
         * (issue #5231): a search for those finds it beside the Value and
         * the Gauge.
         */
        keywords: [
          "grid",
          "rows",
          "columns",
          "group by",
          "formula",
          "metric",
          "threshold",
          "color",
        ],
      },
    ],
  },
  {
    name: translationKey("External Data Sources"),
    group: WidgetCategoryGroup.General,
    icon: IconProp.Database,
    description:
      "The same visualizations, driven by a query in its own language: PromQL over this project's metrics, or a system OneUptime does not own — Prometheus, PostgreSQL, MySQL, SQL Server, ClickHouse, Loki, Elasticsearch, or any REST API, connected under Dashboards → Settings → Data Sources. Not available on public dashboards.",
    items: [
      {
        type: DashboardComponentType.DataSourceChart,
        label: "Chart",
        name: translationKey("Data Source Chart"),
        icon: IconProp.ChartBar,
        description:
          "Time-series chart from one or more external queries, overlaid on the same axes.",
        keywords: [
          "external",
          "data source",
          "prometheus",
          "promql",
          "sql",
          "clickhouse",
          "loki",
          "logql",
          "elasticsearch",
          "rest",
          "api",
          "graph",
        ],
      },
      {
        type: DashboardComponentType.DataSourceValue,
        label: "Value",
        name: translationKey("Data Source Value"),
        icon: IconProp.Hashtag,
        description:
          "Single big-number stat reduced from an external query's result.",
        keywords: [
          "external",
          "data source",
          "prometheus",
          "promql",
          "sql",
          "clickhouse",
          "loki",
          "elasticsearch",
          "rest",
          "api",
          "stat",
          "kpi",
        ],
      },
      {
        type: DashboardComponentType.DataSourceGauge,
        label: "Gauge",
        name: translationKey("Data Source Gauge"),
        icon: IconProp.Gauge,
        description:
          "Radial gauge for a percent or threshold, reduced from an external query.",
        keywords: [
          "external",
          "data source",
          "prometheus",
          "promql",
          "sql",
          "clickhouse",
          "loki",
          "elasticsearch",
          "rest",
          "api",
          "dial",
          "threshold",
        ],
      },
      {
        type: DashboardComponentType.DataSourceTable,
        label: "Table",
        name: translationKey("Data Source Table"),
        icon: IconProp.TableCells,
        description:
          "Rows straight from an external query — columns come from the result, so any read-only query works.",
        keywords: [
          "external",
          "data source",
          "prometheus",
          "sql",
          "clickhouse",
          "loki",
          "elasticsearch",
          "rest",
          "api",
          "rows",
          "grid",
        ],
      },
    ],
  },
  {
    name: "Logs",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.Logs,
    description: "Live and aggregated views of your log records.",
    items: [
      {
        type: DashboardComponentType.LogStream,
        label: "Log Stream",
        icon: IconProp.Logs,
        description: "Tail recent log records matching a filter.",
        keywords: ["tail", "live", "records", "severity", "search"],
      },
      {
        type: DashboardComponentType.LogChart,
        label: "Log Chart",
        icon: IconProp.ChartBar,
        description:
          "Log volume over time by severity, with bar, line, or area visualization and friendly attribute filters.",
        keywords: ["volume", "histogram", "severity", "error rate", "count"],
      },
    ],
  },
  {
    name: "Security",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.ShieldExclamation,
    description: "SIEM signals stored beside your observability data.",
    items: [
      {
        type: DashboardComponentType.SecurityEventsList,
        label: "Security Events",
        icon: IconProp.ShieldExclamation,
        description:
          "Most recent security events matching a filter, with severity, event class, and acting host.",
        keywords: [
          "siem",
          "detection",
          "threat",
          "events",
          "ocsf",
          "severity",
          "finding",
        ],
      },
      {
        type: DashboardComponentType.SecurityEventsFlow,
        label: "Security Events Flow",
        icon: IconProp.ChartBar,
        description:
          "Sankey flow of security events — from source, through OCSF event class, to severity.",
        keywords: [
          "siem",
          "detection",
          "threat",
          "sankey",
          "flow",
          "events",
          "diagram",
        ],
      },
    ],
  },
  {
    name: "Traces",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.Waterfall,
    description: "Distributed traces, spans, and response-time breakdowns.",
    items: [
      {
        type: DashboardComponentType.TraceList,
        label: "Trace List",
        icon: IconProp.Waterfall,
        description: "Most recent traces for a service or operation.",
        keywords: ["span", "request", "service", "operation", "apm"],
      },
      {
        type: DashboardComponentType.TraceChart,
        label: "Trace Chart",
        icon: IconProp.ChartBar,
        description:
          "Span counts or response-time percentiles over time, optionally split by an attribute (e.g. per tenant).",
        keywords: [
          "latency",
          "percentile",
          "p95",
          "p99",
          "throughput",
          "duration",
        ],
      },
      {
        type: DashboardComponentType.TraceTable,
        label: "Trace Table",
        icon: IconProp.TableCells,
        description:
          "Top dimensions by request count — requests, median, avg, min, and max response time per span name, status, or attribute.",
        keywords: ["top", "slowest", "endpoint", "latency", "dimension"],
      },
    ],
  },
  {
    name: "Incidents",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.Alert,
    description: "Incidents raised for your services, with state and severity.",
    items: [
      {
        type: DashboardComponentType.IncidentList,
        label: "Incident List",
        icon: IconProp.Alert,
        description: "Filtered list of incidents with state and severity.",
        keywords: ["outage", "postmortem", "severity", "on call", "downtime"],
      },
    ],
  },
  {
    name: "Alerts",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.Bell,
    description: "Alerts your monitors and telemetry rules have fired.",
    items: [
      {
        type: DashboardComponentType.AlertList,
        label: "Alert List",
        icon: IconProp.Bell,
        description: "Recent alerts with state and severity.",
        keywords: ["notification", "trigger", "severity", "paging", "warning"],
      },
    ],
  },
  {
    name: "Monitors",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.AltGlobe,
    description: "Uptime and current status of everything you monitor.",
    items: [
      {
        type: DashboardComponentType.MonitorList,
        label: "Monitor List",
        icon: IconProp.AltGlobe,
        description: "Monitors with current operational status.",
        keywords: [
          "uptime",
          "probe",
          "ping",
          "status",
          "health",
          "availability",
        ],
      },
    ],
  },
  {
    name: "SLOs",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.Percent,
    description: "Service level objectives, error budgets, and burn rate.",
    items: [
      {
        type: DashboardComponentType.Slo,
        label: "SLO",
        icon: IconProp.Percent,
        description:
          "SLI, error budget remaining, or burn rate for one SLO — as a big number or a trend chart.",
        keywords: [
          "sli",
          "service level",
          "error budget",
          "burn rate",
          "reliability",
        ],
      },
      {
        type: DashboardComponentType.SloList,
        label: "SLO List",
        icon: IconProp.List,
        description:
          "Every SLO with its status, SLI, error budget and burn rate — least budget first.",
        keywords: ["slos", "objectives", "fleet", "at risk", "breach"],
      },
    ],
  },
  {
    name: "Product Analytics",
    group: WidgetCategoryGroup.Observability,
    icon: IconProp.PresentationChartLine,
    /*
     * Said before the widget is added, as External Data Sources says it: a
     * public dashboard draws neither widget's numbers, which count the
     * application's end users (issue #6717).
     */
    description:
      "Funnels and retention tables saved on a RUM application's product analytics pages. Not available on public dashboards.",
    items: [
      {
        type: DashboardComponentType.ProductAnalyticsFunnel,
        label: "Funnel",
        icon: IconProp.Funnel,
        // Within a card's two lines, as its neighbours' are.
        description:
          "A saved funnel: how many people went on from each step to the next.",
        keywords: [
          "conversion",
          "drop off",
          "steps",
          "rum",
          "product analytics",
          "saved funnel",
        ],
      },
      {
        type: DashboardComponentType.ProductAnalyticsRetention,
        // As its page is named: "Retention" alone reads as data retention.
        label: "User Retention",
        icon: IconProp.TableCells,
        description:
          "A saved retention table: how many came back, period by period.",
        keywords: [
          "cohort",
          "user retention",
          "came back",
          "churn",
          "rum",
          "product analytics",
        ],
      },
    ],
  },
  {
    name: "Hosts",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.Server,
    description:
      "Hosts auto-discovered from the host.name OTel resource attribute.",
    items: [
      {
        type: DashboardComponentType.HostList,
        label: "Hosts",
        icon: IconProp.Server,
        description:
          "Hosts with connection status, OS, CPU/memory, and last-seen.",
        keywords: ["server", "machine", "vm", "cpu", "memory", "agent"],
      },
    ],
  },
  {
    name: "Kubernetes",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.SquareStack3D,
    description:
      "Live inventory from any connected Kubernetes cluster — populated by the OneUptime Kubernetes Agent.",
    items: [
      {
        type: DashboardComponentType.KubernetesPodList,
        label: "Pods",
        name: translationKey("Kubernetes Pods"),
        icon: IconProp.Cube,
        description: "Pods with phase, namespace, and cluster.",
        keywords: ["k8s", "kubernetes", "pod", "workload", "container"],
      },
      {
        type: DashboardComponentType.KubernetesNodeList,
        label: "Nodes",
        name: translationKey("Kubernetes Nodes"),
        icon: IconProp.Server,
        description: "Nodes with readiness and pressure conditions.",
        keywords: ["k8s", "kubernetes", "node", "kubelet", "capacity"],
      },
      {
        type: DashboardComponentType.KubernetesNamespaceList,
        label: "Namespaces",
        name: translationKey("Kubernetes Namespaces"),
        icon: IconProp.Folder,
        description: "All namespaces across selected clusters.",
        keywords: ["k8s", "kubernetes", "namespace", "tenant"],
      },
      {
        type: DashboardComponentType.KubernetesDeploymentList,
        label: "Deployments",
        name: translationKey("Kubernetes Deployments"),
        icon: IconProp.ServerStack,
        description: "Deployments in selected clusters or namespaces.",
        keywords: ["k8s", "kubernetes", "deployment", "replicaset", "rollout"],
      },
      {
        type: DashboardComponentType.KubernetesStatefulSetList,
        label: "StatefulSets",
        name: translationKey("Kubernetes StatefulSets"),
        icon: IconProp.ServerStack,
        description: "StatefulSets in selected clusters or namespaces.",
        keywords: ["k8s", "kubernetes", "statefulset", "stateful", "database"],
      },
      {
        type: DashboardComponentType.KubernetesDaemonSetList,
        label: "DaemonSets",
        name: translationKey("Kubernetes DaemonSets"),
        icon: IconProp.ServerStack,
        description: "DaemonSets in selected clusters or namespaces.",
        keywords: ["k8s", "kubernetes", "daemonset", "agent", "node"],
      },
      {
        type: DashboardComponentType.KubernetesJobList,
        label: "Jobs",
        name: translationKey("Kubernetes Jobs"),
        icon: IconProp.Clock,
        description: "Jobs in selected clusters or namespaces.",
        keywords: ["k8s", "kubernetes", "job", "batch", "task"],
      },
      {
        type: DashboardComponentType.KubernetesCronJobList,
        label: "CronJobs",
        name: translationKey("Kubernetes CronJobs"),
        icon: IconProp.Clock,
        description: "CronJobs in selected clusters or namespaces.",
        keywords: ["k8s", "kubernetes", "cronjob", "schedule", "batch"],
      },
    ],
  },
  {
    name: "Docker",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.Cube,
    description:
      "Live inventory from any connected Docker host — populated by the OneUptime Docker Agent.",
    items: [
      {
        type: DashboardComponentType.DockerHostList,
        label: "Hosts",
        name: translationKey("Docker Hosts"),
        icon: IconProp.Server,
        description:
          "Docker hosts with connection status and container counts.",
        keywords: ["docker", "daemon", "engine", "host"],
      },
      {
        type: DashboardComponentType.DockerContainerList,
        label: "Containers",
        name: translationKey("Docker Containers"),
        icon: IconProp.Cube,
        description: "Containers with state, image, and CPU/memory.",
        keywords: ["docker", "container", "running", "exited", "cpu"],
      },
      {
        type: DashboardComponentType.DockerImageList,
        label: "Images",
        name: translationKey("Docker Images"),
        icon: IconProp.Cube,
        description: "Images present on selected hosts.",
        keywords: ["docker", "image", "tag", "registry", "layer"],
      },
      {
        type: DashboardComponentType.DockerNetworkList,
        label: "Networks",
        name: translationKey("Docker Networks"),
        icon: IconProp.Globe,
        description: "Networks defined on selected hosts.",
        keywords: ["docker", "network", "bridge", "overlay"],
      },
      {
        type: DashboardComponentType.DockerVolumeList,
        label: "Volumes",
        name: translationKey("Docker Volumes"),
        icon: IconProp.Database,
        description: "Volumes defined on selected hosts.",
        keywords: ["docker", "volume", "storage", "mount"],
      },
    ],
  },
  {
    name: "Docker Swarm",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.ServerStack,
    description:
      "Live inventory from any connected Docker Swarm cluster — populated by the OneUptime Docker Swarm Agent.",
    items: [
      {
        type: DashboardComponentType.DockerSwarmNodeList,
        label: "Nodes",
        name: translationKey("Swarm Nodes"),
        icon: IconProp.ServerStack,
        description:
          "Swarm nodes with manager/worker role, ready state, and CPU/memory.",
        keywords: ["swarm", "docker", "manager", "worker", "node"],
      },
      {
        type: DashboardComponentType.DockerSwarmServiceList,
        label: "Services",
        name: translationKey("Swarm Services"),
        icon: IconProp.Cube,
        description:
          "Replicated and global services with replicas, image, and converge state.",
        keywords: ["swarm", "docker", "service", "replica", "global"],
      },
    ],
  },
  {
    name: "Podman",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.TransparentCube,
    description:
      "Live inventory from any connected Podman host — populated by the OneUptime Podman Agent.",
    items: [
      {
        type: DashboardComponentType.PodmanHostList,
        label: "Hosts",
        name: translationKey("Podman Hosts"),
        icon: IconProp.Server,
        description:
          "Podman hosts with connection status and container counts.",
        keywords: ["podman", "rootless", "host", "daemonless"],
      },
      {
        type: DashboardComponentType.PodmanContainerList,
        label: "Containers",
        name: translationKey("Podman Containers"),
        icon: IconProp.Cube,
        description: "Containers with state, image, and CPU/memory.",
        keywords: ["podman", "container", "running", "exited", "cpu"],
      },
      {
        type: DashboardComponentType.PodmanImageList,
        label: "Images",
        name: translationKey("Podman Images"),
        icon: IconProp.Cube,
        description: "Images present on selected hosts.",
        keywords: ["podman", "image", "tag", "registry", "layer"],
      },
      {
        type: DashboardComponentType.PodmanNetworkList,
        label: "Networks",
        name: translationKey("Podman Networks"),
        icon: IconProp.Globe,
        description: "Networks defined on selected hosts.",
        keywords: ["podman", "network", "bridge", "cni"],
      },
      {
        type: DashboardComponentType.PodmanVolumeList,
        label: "Volumes",
        name: translationKey("Podman Volumes"),
        icon: IconProp.Database,
        description: "Volumes defined on selected hosts.",
        keywords: ["podman", "volume", "storage", "mount"],
      },
    ],
  },
  {
    name: "Proxmox",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.SquareStack,
    description:
      "Live inventory from any connected Proxmox VE cluster — populated by the OneUptime Proxmox Agent.",
    items: [
      {
        type: DashboardComponentType.ProxmoxNodeList,
        label: "Nodes",
        name: translationKey("Proxmox Nodes"),
        icon: IconProp.ServerStack,
        description: "PVE nodes with online status and CPU/memory.",
        keywords: ["proxmox", "pve", "node", "hypervisor", "cluster"],
      },
      {
        type: DashboardComponentType.ProxmoxGuestList,
        label: "Guests",
        name: translationKey("Proxmox Guests"),
        icon: IconProp.Cube,
        description:
          "QEMU VMs and LXC containers with run state, HA state, and node.",
        keywords: ["proxmox", "qemu", "lxc", "vm", "guest", "virtual machine"],
      },
    ],
  },
  {
    name: "VMware",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.VMware,
    description:
      "Live inventory from any connected vCenter Server or standalone ESXi host — populated by the OneUptime VMware Agent's OpenTelemetry Collector vcenter receiver.",
    items: [
      {
        type: DashboardComponentType.VMwareHostList,
        label: "Hosts",
        name: translationKey("ESXi Hosts"),
        icon: IconProp.ServerStack,
        description:
          "ESXi hosts with CPU/memory utilization, cluster, and vCenter.",
        keywords: [
          "vmware",
          "vsphere",
          "vcenter",
          "esxi",
          "host",
          "hypervisor",
          "cluster",
        ],
      },
      {
        type: DashboardComponentType.VMwareVirtualMachineList,
        label: "Virtual Machines",
        name: translationKey("VMware Virtual Machines"),
        icon: IconProp.Cube,
        description:
          "Virtual machines and templates with power state, CPU/memory, and ESXi host.",
        keywords: [
          "vmware",
          "vsphere",
          "vcenter",
          "vm",
          "virtual machine",
          "template",
          "power state",
        ],
      },
    ],
  },
  {
    name: "XCP-ng",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.XcpNg,
    description:
      "Live inventory from every XCP-ng pool Xen Orchestra manages — read by the OneUptime XCP-ng Agent.",
    items: [
      {
        type: DashboardComponentType.XcpNgHostList,
        label: "Hosts",
        name: translationKey("XCP-ng Hosts"),
        icon: IconProp.ServerStack,
        description:
          "Hosts with their power state, maintenance mode and CPU/memory.",
        keywords: [
          "xcp-ng",
          "xen",
          "xenserver",
          "xen orchestra",
          "xo",
          "host",
          "hypervisor",
          "pool",
        ],
      },
      {
        type: DashboardComponentType.XcpNgVmList,
        label: "VMs",
        name: translationKey("XCP-ng VMs"),
        icon: IconProp.Cube,
        description: "VMs with their power state, CPU/memory and host.",
        keywords: [
          "xcp-ng",
          "xen",
          "xenserver",
          "xen orchestra",
          "xo",
          "vm",
          "virtual machine",
          "power state",
        ],
      },
    ],
  },
  {
    name: "Ceph",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.Database,
    description:
      "Live inventory from any connected Ceph cluster — populated by the OneUptime Ceph Agent.",
    items: [
      {
        type: DashboardComponentType.CephOsdList,
        label: "OSDs",
        name: translationKey("Ceph OSDs"),
        icon: IconProp.SquareStack,
        description:
          "The OSD wall — a honeycomb of OSDs colored by up/in state.",
        keywords: ["ceph", "osd", "disk", "storage", "up", "in"],
      },
      {
        type: DashboardComponentType.CephPoolList,
        label: "Pools",
        name: translationKey("Ceph Pools"),
        icon: IconProp.Database,
        description:
          "Pools with stored bytes, capacity-used bars, and object counts.",
        keywords: ["ceph", "pool", "capacity", "storage", "objects"],
      },
    ],
  },
  {
    name: "Storage Arrays",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.StorageArray,
    description:
      "Live inventory from any connected storage array, such as a Pure Storage FlashArray or FlashBlade — populated by the OneUptime Storage Array Agent.",
    items: [
      {
        type: DashboardComponentType.StorageArrayVolumeList,
        label: "Volumes",
        name: translationKey("Storage Array Volumes"),
        icon: IconProp.Database,
        description:
          "Volumes with used and provisioned capacity, read/write latency, and IOPS.",
        keywords: [
          "storage array",
          "pure storage",
          "flasharray",
          "volume",
          "lun",
          "latency",
          "iops",
          "capacity",
        ],
      },
      {
        type: DashboardComponentType.StorageArrayHardwareList,
        label: "Hardware",
        name: translationKey("Storage Array Hardware"),
        icon: IconProp.CPUChip,
        description:
          "The hardware wall — components, drives, and controllers colored by status.",
        keywords: [
          "storage array",
          "pure storage",
          "flasharray",
          "flashblade",
          "hardware",
          "drive",
          "controller",
          "health",
        ],
      },
    ],
  },
  {
    name: "Network",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.Map,
    description:
      "The network estate itself — the sites you model on the Network Map page.",
    items: [
      {
        type: DashboardComponentType.NetworkMap,
        label: "Network Map",
        icon: IconProp.Map,
        description:
          "Your network sites on the world map, each pinned at its coordinates and colored by its rolled-up status.",
        keywords: [
          "map",
          "site",
          "geo",
          "location",
          "world",
          "branch",
          "store",
          "franchise",
          "wan",
        ],
      },
    ],
  },
  {
    name: "Cloud Costs",
    group: WidgetCategoryGroup.Infrastructure,
    icon: IconProp.Billing,
    /*
     * Said before the widget is added: its figures are read as the viewer
     * may read the project's cloud costs, so a public dashboard draws none
     * of them (#11009).
     */
    description:
      "What your clouds cost, beside the services that spend it. Not available on public dashboards.",
    items: [
      {
        type: DashboardComponentType.CloudCost,
        label: "Cloud Cost",
        icon: IconProp.Billing,
        description:
          "A total, a breakdown or each day's spend, for any account, cost group or cost view.",
        keywords: [
          "cloud cost",
          "spend",
          "finops",
          "cost group",
          "showback",
          "aws cost",
          "azure cost",
          "gcp cost",
        ],
      },
    ],
  },
];

// Every widget's catalog entry, by its type.
const CATALOG_ITEM_BY_TYPE: ReadonlyMap<string, WidgetCatalogItem> = new Map<
  string,
  WidgetCatalogItem
>(
  WIDGET_CATALOG.flatMap(
    (category: WidgetCatalogCategory): Array<[string, WidgetCatalogItem]> => {
      return category.items.map(
        (item: WidgetCatalogItem): [string, WidgetCatalogItem] => {
          return [item.type, item];
        },
      );
    },
  ),
);

/*
 * What a widget of this type is called on its own (issue #6720), in
 * English: its catalog name, or its label where that says it alone - never
 * its stored type, an identifier ("ProductAnalyticsFunnel", "LogStream").
 * Every type has one, and no two types share one. Null for a type the
 * catalog does not know: a removed widget, a newer version's, a misspelt
 * one, or none at all.
 */
export function getWidgetTypeName(componentType: unknown): string | null {
  if (typeof componentType !== "string") {
    return null;
  }

  const item: WidgetCatalogItem | undefined =
    CATALOG_ITEM_BY_TYPE.get(componentType);

  return item ? item.name || item.label : null;
}

/*
 * The type a widget's settings badge and its edit-mode badge show, in the
 * reader's language: its name (getWidgetTypeName), translated - or, for a
 * type the catalog does not know, the type as stored, which is what its
 * settings then say OneUptime has no widget of; "" when it names none.
 */
export function getWidgetTypeBadgeText(
  componentType: unknown,
  translator: Translator,
): string {
  const name: string | null = getWidgetTypeName(componentType);

  if (name) {
    return translator.translateText(name) || name;
  }

  return typeof componentType === "string" ? componentType.trim() : "";
}

export interface WidgetCategoryGroupSection {
  group: WidgetCategoryGroup;
  categories: ReadonlyArray<WidgetCatalogCategory>;
}

/**
 * Buckets categories by their group, preserving WIDGET_CATEGORY_GROUP_ORDER and
 * dropping groups that have no categories left (which happens once a search has
 * filtered the catalog down).
 */
export function groupWidgetCategories(
  categories: ReadonlyArray<WidgetCatalogCategory>,
): Array<WidgetCategoryGroupSection> {
  const sections: Array<WidgetCategoryGroupSection> = [];

  for (const group of WIDGET_CATEGORY_GROUP_ORDER) {
    const categoriesInGroup: Array<WidgetCatalogCategory> = categories.filter(
      (category: WidgetCatalogCategory) => {
        return category.group === group;
      },
    );

    if (categoriesInGroup.length > 0) {
      sections.push({ group: group, categories: categoriesInGroup });
    }
  }

  return sections;
}

/**
 * Everything a single widget can be matched against, lower-cased once so the
 * search does not rebuild it per keystroke token.
 */
function getSearchHaystack(
  category: WidgetCatalogCategory,
  item: WidgetCatalogItem,
): string {
  return [
    item.label,
    item.description,
    ...item.keywords,
    category.name,
    category.description,
    category.group,
  ]
    .join(" ")
    .toLowerCase();
}

/**
 * Splits the raw search box value into lower-cased tokens. Every token has to
 * match for a widget to be kept, so "docker volume" finds the Docker Volumes
 * widget even though no single field contains that exact phrase.
 */
export function tokenizeSearchTerm(searchTerm: string): Array<string> {
  return searchTerm
    .trim()
    .toLowerCase()
    .split(/\s+/)
    .filter((token: string) => {
      return token.length > 0;
    });
}

/**
 * Filters the catalog down to the widgets matching every search token. Returns
 * the catalog untouched for an empty search, and drops categories that end up
 * with no matching widgets.
 */
export function searchWidgetCatalog(
  searchTerm: string,
  catalog: ReadonlyArray<WidgetCatalogCategory> = WIDGET_CATALOG,
): Array<WidgetCatalogCategory> {
  const tokens: Array<string> = tokenizeSearchTerm(searchTerm);

  if (tokens.length === 0) {
    return [...catalog];
  }

  const matches: Array<WidgetCatalogCategory> = [];

  for (const category of catalog) {
    const items: Array<WidgetCatalogItem> = category.items.filter(
      (item: WidgetCatalogItem) => {
        const haystack: string = getSearchHaystack(category, item);

        return tokens.every((token: string) => {
          return haystack.includes(token);
        });
      },
    );

    if (items.length > 0) {
      matches.push({ ...category, items: items });
    }
  }

  return matches;
}

/**
 * Total number of widgets across the given categories — used for the result
 * count and to decide whether to show the empty state.
 */
export function countWidgets(
  categories: ReadonlyArray<WidgetCatalogCategory>,
): number {
  return categories.reduce((total: number, category: WidgetCatalogCategory) => {
    return total + category.items.length;
  }, 0);
}

/**
 * First widget in the given categories, in catalog order. The picker adds this
 * one when the search box is submitted with Enter.
 */
export function getFirstWidget(
  categories: ReadonlyArray<WidgetCatalogCategory>,
): WidgetCatalogItem | null {
  for (const category of categories) {
    const first: WidgetCatalogItem | undefined = category.items[0];

    if (first) {
      return first;
    }
  }

  return null;
}

/**
 * Looks a category up by name. Returns null when the name is not in the given
 * list, which is how the picker detects that its selected category has been
 * filtered away by the current search.
 */
export function findCategoryByName(
  categories: ReadonlyArray<WidgetCatalogCategory>,
  name: string | null,
): WidgetCatalogCategory | null {
  if (!name) {
    return null;
  }

  return (
    categories.find((category: WidgetCatalogCategory) => {
      return category.name === name;
    }) || null
  );
}

/*
 * Single-resource infrastructure inventory tables (Kubernetes pods/nodes/...,
 * Docker/Podman containers/images/..., hypervisors, storage arrays) share a
 * repetitive tabular pattern. Grouping them visually under a dedicated
 * Infrastructure Resource Tables section keeps the picker scannable while
 * leaving every category and widget type intact.
 */
const NON_RESOURCE_TABLE_INFRA_CATEGORIES: ReadonlySet<string> = new Set([
  "Cloud Costs",
  "Network",
]);

export function isInfrastructureResourceTableCategory(
  category: WidgetCatalogCategory,
): boolean {
  return (
    category.group === WidgetCategoryGroup.Infrastructure &&
    !NON_RESOURCE_TABLE_INFRA_CATEGORIES.has(category.name)
  );
}
