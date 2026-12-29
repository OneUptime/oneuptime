import DashboardViewConfig from "./DashboardViewConfig";
import { ObjectType } from "../JSON";
import DashboardSize from "./DashboardSize";
import DashboardComponentType from "./DashboardComponentType";
import { getWidgetMinimumSize } from "./DashboardWidgetMinimumSize";
import DashboardChartType from "./Chart/ChartType";
import ObjectID from "../ObjectID";
import GreaterThanOrEqual from "../BaseDatabase/GreaterThanOrEqual";
import Wildcard from "../BaseDatabase/Wildcard";
import DashboardBaseComponent from "./DashboardComponents/DashboardBaseComponent";
import DashboardVariable, { DashboardVariableType } from "./DashboardVariable";
import { DashboardResourceScope } from "./DashboardResourceScope";
import IconProp from "../Icon/IconProp";
import MetricsAggregationType from "../Metrics/MetricsAggregationType";
import IncidentMetricType from "../Incident/IncidentMetricType";
import AlertMetricType from "../Alerts/AlertMetricType";
import MonitorMetricType from "../Monitor/MonitorMetricType";
import MonitorType from "../Monitor/MonitorType";
import MetricDashboardMetricType from "../Metrics/MetricDashboardMetricType";
import { DashboardValueTrendDirection } from "./DashboardComponents/DashboardValueComponent";
import DashboardTableComponent, {
  TableColumnKind,
  TableThresholdDirection,
} from "./DashboardComponents/DashboardTableComponent";
import {
  SloWidgetDisplayType,
  SloWidgetMetric,
} from "./DashboardComponents/DashboardSloComponent";
import SloMetricType from "../ServiceLevelObjective/SloMetricType";
import SloMetricTypeUtil, {
  SLO_METRIC_SLO_ID_ATTRIBUTE,
  SLO_METRIC_SLO_NAME_ATTRIBUTE,
} from "../../Utils/Slo/SloMetricType";
import { SLO_LIST_DEFAULT_MAX_ROWS } from "../../Utils/Slo/SloListWidgetFormat";
import {
  getStorageArrayMetricById,
  StorageArrayMetricDefinition,
} from "../Monitor/StorageArrayMetricCatalog";
import { MetricQueryFallbackHint } from "../Metrics/MetricQueryFallback";
import { KUBERNETES_RESTARTS_FALLBACK_HINT } from "./DashboardTemplateFallbackHints";
import LogSeverity from "../Log/LogSeverity";

/*
 * Logs / Traces / Exceptions templates below query real log and trace
 * endpoints directly (LogChart, LogStream, TraceChart, TraceTable, TraceList,
 * IncidentList, AlertList) rather than unemitted metric catalogs, so every
 * widget renders live telemetry out of the box.
 */
export enum DashboardTemplateType {
  Blank = "Blank",
  Monitor = "Monitor",
  Incident = "Incident",
  Alert = "Alert",
  Kubernetes = "Kubernetes",
  KubernetesCost = "KubernetesCost",
  Host = "Host",
  ActiveDirectory = "ActiveDirectory",
  Proxmox = "Proxmox",
  VMware = "VMware",
  XcpNg = "XcpNg",
  OpenStack = "OpenStack",
  Ceph = "Ceph",
  StorageArray = "StorageArray",
  DockerSwarm = "DockerSwarm",
  Metrics = "Metrics",
  // OneUptime's own metrics, as it sends them to the project that watches it (#12833).
  OneUptime = "OneUptime",
  Logs = "Logs",
  Traces = "Traces",
  Exceptions = "Exceptions",
  Rum = "Rum",
  Network = "Network",
  Slo = "Slo",
}

/*
 * Templates are grouped into categories: the category select of Create a
 * dashboard lists them, and All templates groups its rows under them. The
 * enum values double as their names, and DashboardTemplateCategories below
 * fixes the display order. Get Started holds only Blank, which the picker
 * draws as its Start from scratch card rather than as a template.
 */
export enum DashboardTemplateCategory {
  GetStarted = "Get Started",
  Monitoring = "Monitoring & APM",
  IncidentResponse = "Incident Response",
  Infrastructure = "Infrastructure",
}

export const DashboardTemplateCategories: Array<DashboardTemplateCategory> = [
  DashboardTemplateCategory.GetStarted,
  DashboardTemplateCategory.Monitoring,
  DashboardTemplateCategory.IncidentResponse,
  DashboardTemplateCategory.Infrastructure,
];

export interface DashboardTemplate {
  type: DashboardTemplateType;
  name: string;
  description: string;
  icon: IconProp;
  category: DashboardTemplateCategory;
  /*
   * Words people search for this template by that its name and description
   * do not say: "k8s" for Kubernetes, "servers" for Hosts. Searched, never
   * shown.
   */
  keywords?: Array<string> | undefined;
}

export const DashboardTemplates: Array<DashboardTemplate> = [
  {
    type: DashboardTemplateType.Blank,
    name: "Blank Dashboard",
    description: "Start from scratch with an empty dashboard.",
    icon: IconProp.Add,
    category: DashboardTemplateCategory.GetStarted,
  },
  {
    type: DashboardTemplateType.Monitor,
    name: "Monitor Dashboard",
    description:
      "Response time, uptime, status codes, CPU/memory health gauges, and breakdown table for synthetic and server monitors.",
    icon: IconProp.Heartbeat,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["website", "api", "probes", "checks"],
  },
  {
    type: DashboardTemplateType.Metrics,
    name: "Metrics Dashboard",
    description:
      "HTTP request rate, latency, error rate, CPU utilization gauge, memory usage, disk and network I/O, and runtime metrics.",
    icon: IconProp.ChartBar,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["opentelemetry", "otel", "services"],
  },
  {
    type: DashboardTemplateType.OneUptime,
    name: "OneUptime Dashboard",
    description:
      "OneUptime's own requests and server errors by route, queues and jobs, scheduled jobs, databases, ingestion, event loop, memory and notifications.",
    icon: IconProp.Activity,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["self-hosted", "instance", "health"],
  },
  {
    type: DashboardTemplateType.Logs,
    name: "Logs Overview Dashboard",
    description:
      "Log volume by severity, error and warning trends, recent error logs, and a live log stream scoped by service and environment.",
    icon: IconProp.Logs,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["stdout", "syslog", "search", "tail"],
  },
  {
    type: DashboardTemplateType.Traces,
    name: "APM & Traces Dashboard",
    description:
      "Request throughput, error trends, P95 and P99 latency percentiles, top endpoints and services tables, and recent traces.",
    icon: IconProp.RectangleStack,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["spans", "distributed", "bottlenecks", "slow"],
  },
  {
    type: DashboardTemplateType.Exceptions,
    name: "Exceptions & Errors Dashboard",
    description:
      "Failed spans and error log spikes, failing endpoints and services breakdown, recent error traces and logs, plus active incidents and alerts.",
    icon: IconProp.Bug,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["crashes", "stacktrace", "5xx", "bugs"],
  },
  {
    type: DashboardTemplateType.Rum,
    name: "Real User Monitoring Dashboard",
    description:
      "Core Web Vitals gauges and trends (LCP, INP, CLS, FCP, TTFB), page-load volume and duration, browser errors, and breakdowns by application, route and platform.",
    icon: IconProp.Globe,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["rum", "frontend"],
  },
  {
    type: DashboardTemplateType.Slo,
    name: "SLO Dashboard",
    description:
      "Every SLO's status, SLI, error budget and burn rate in one list, fleet-wide budget and burn-rate trends, and live tiles and history for the SLO you pick in the toolbar.",
    icon: IconProp.Percent,
    category: DashboardTemplateCategory.Monitoring,
    keywords: ["service", "level", "objectives", "reliability"],
  },
  {
    type: DashboardTemplateType.Incident,
    name: "Incident Dashboard",
    description:
      "Incident count, MTTR/MTTA gauges, duration trends, severity breakdown, time-in-state, and longest-incident tables.",
    icon: IconProp.Alert,
    category: DashboardTemplateCategory.IncidentResponse,
    keywords: ["outages", "postmortems"],
  },
  {
    type: DashboardTemplateType.Alert,
    name: "Alert Dashboard",
    description:
      "Alert count, MTTR/MTTA gauges, duration trends, alert volume over time, and longest-alert / acknowledgement tables.",
    icon: IconProp.Bell,
    category: DashboardTemplateCategory.IncidentResponse,
  },
  {
    type: DashboardTemplateType.Kubernetes,
    name: "Kubernetes Dashboard",
    description:
      "Pod/node CPU and memory averages, utilization gauges, live pod and node lists, network I/O, restarts, and cluster logs.",
    icon: IconProp.Kubernetes,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["k8s", "containers", "workloads"],
  },
  {
    type: DashboardTemplateType.KubernetesCost,
    name: "Kubernetes Cost Dashboard",
    description:
      "Node hourly cost trends, CPU/RAM unit costs, persistent volume and load balancer spend from your in-cluster cost engine (OpenCost / Kubecost).",
    icon: IconProp.Billing,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["k8s", "finops", "billing"],
  },
  {
    type: DashboardTemplateType.Host,
    name: "Hosts Dashboard",
    description:
      "Per-host CPU, memory, disk and network charts, a live host inventory, CPU utilization gauge, process counts, and recent logs.",
    icon: IconProp.Server,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["servers", "machines"],
  },
  {
    type: DashboardTemplateType.ActiveDirectory,
    name: "Active Directory Dashboard",
    description:
      "Your domain controllers side by side: LDAP sessions, binds and searches, pending replication, the state of their services, the errors they log, and the latest changes to accounts, groups and policies.",
    icon: IconProp.Identification,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["ntds", "kerberos", "sysvol", "windows"],
  },
  {
    type: DashboardTemplateType.Proxmox,
    name: "Proxmox Dashboard",
    description:
      "Live node and guest inventories with status, CPU/memory trends, network throughput, and cluster logs.",
    icon: IconProp.ServerStack,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["pve", "virtualization", "vms"],
  },
  {
    type: DashboardTemplateType.VMware,
    name: "VMware Dashboard",
    description:
      "Live ESXi host and virtual machine inventories, host CPU/memory utilization, datastore capacity, CPU ready and memory ballooning trends, and vCenter logs.",
    icon: IconProp.VMware,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["vsphere", "virtualization", "vms"],
  },
  {
    type: DashboardTemplateType.XcpNg,
    name: "XCP-ng Dashboard",
    description:
      "Live host and VM inventories with status, host and VM CPU, host memory, storage repository usage and host network throughput, read from Xen Orchestra.",
    icon: IconProp.XcpNg,
    category: DashboardTemplateCategory.Infrastructure,
    // Words its name and description do not say ("xen" and "vm" they do).
    keywords: ["xenserver", "hypervisor", "virtualization"],
  },
  {
    type: DashboardTemplateType.OpenStack,
    name: "OpenStack Dashboard",
    description:
      "Each service's API and workers, what Placement has allocated on each hypervisor, storage pool capacity, how long collecting each service takes, and cloud logs.",
    icon: IconProp.Cloud,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["nova", "neutron", "cinder", "keystone", "glance", "iaas"],
  },
  {
    type: DashboardTemplateType.Ceph,
    name: "Ceph Dashboard",
    description:
      "OSD wall and pool capacity lists, health and capacity stats, degraded-PG trends, client throughput, and cluster logs.",
    icon: IconProp.Database,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["storage", "rados"],
  },
  {
    type: DashboardTemplateType.StorageArray,
    name: "Storage Array Dashboard",
    description:
      "Volume and hardware inventories, capacity used and data reduction, read and write latency, IOPS and bandwidth, open alerts, and array logs for Pure Storage FlashArray.",
    icon: IconProp.StorageArray,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["san"],
  },
  {
    type: DashboardTemplateType.DockerSwarm,
    name: "Docker Swarm Dashboard",
    description:
      "Live node and service inventories with role/status, container CPU and memory trends, PID counts, and cluster logs.",
    icon: IconProp.Cube,
    category: DashboardTemplateCategory.Infrastructure,
  },
  {
    type: DashboardTemplateType.Network,
    name: "Network Dashboard",
    description:
      "Your sites on the world map, SNMP interface throughput, utilization and errors, device reachability and round-trip latency, and the monitors watching them.",
    icon: IconProp.Map,
    category: DashboardTemplateCategory.Infrastructure,
    keywords: ["switches", "routers", "bandwidth"],
  },
];

/*
 * The handful Create a dashboard opens on, in the order it lists them.
 * Fifteen templates as equally large cards, each with three or four lines
 * of description, was a wall to read before choosing; the dialog now starts
 * on these, as Create a workflow does, and leaves the rest to its category
 * select and its search. First the ones that show what every project
 * already has - its monitors, incidents and alerts - then the
 * infrastructure and telemetry most projects send: Kubernetes, hosts and
 * OpenTelemetry metrics.
 */
export const RECOMMENDED_DASHBOARD_TEMPLATE_TYPES: ReadonlyArray<DashboardTemplateType> =
  [
    DashboardTemplateType.Monitor,
    DashboardTemplateType.Incident,
    DashboardTemplateType.Alert,
    DashboardTemplateType.Kubernetes,
    DashboardTemplateType.Host,
    DashboardTemplateType.Metrics,
  ];

/*
 * Templates for a category in their declared order. The modal uses this
 * to render one labelled section per category.
 */
export function getDashboardTemplatesByCategory(
  category: DashboardTemplateCategory,
): Array<DashboardTemplate> {
  return DashboardTemplates.filter((template: DashboardTemplate): boolean => {
    return template.category === category;
  });
}

/*
 * Where a create request names the template a new dashboard starts from:
 * the key of the request's miscDataProps that DashboardService reads, with
 * a DashboardTemplateType value. Left out (or Blank), the dashboard starts
 * empty.
 */
export const DASHBOARD_TEMPLATE_MISC_DATA_KEY: string = "dashboardTemplateType";

/*
 * The recommended templates, as their catalog entries, in the order Create
 * a dashboard lists them.
 */
export function getRecommendedDashboardTemplates(): Array<DashboardTemplate> {
  return RECOMMENDED_DASHBOARD_TEMPLATE_TYPES.map(
    (type: DashboardTemplateType): DashboardTemplate | undefined => {
      return getDashboardTemplate(type);
    },
  ).filter(
    (
      template: DashboardTemplate | undefined,
    ): template is DashboardTemplate => {
      return Boolean(template);
    },
  );
}

// The catalog entry of a template type (every type has one).
export function getDashboardTemplate(
  type: DashboardTemplateType,
): DashboardTemplate | undefined {
  return DashboardTemplates.find((template: DashboardTemplate): boolean => {
    return template.type === type;
  });
}

/*
 * The name a dashboard made from a template starts with: the template's
 * own, as its card says it ("Kubernetes Dashboard"). None for Blank: an
 * empty dashboard is named by whoever knows what it is going to show, and
 * "Blank Dashboard" would only describe how it started.
 */
export function getDashboardTemplateStartingName(
  type: DashboardTemplateType,
): string {
  if (type === DashboardTemplateType.Blank) {
    return "";
  }

  return getDashboardTemplate(type)?.name || "";
}

// -- Metric query config helpers --

interface MetricConfig {
  metricName: string;
  aggregationType: MetricsAggregationType;
  legend?: string;
  legendUnit?: string;
  /*
   * OpenTelemetry attribute keys to fan the query out across (e.g.
   * ["host.name"] for one series per host). When set, the chart renders
   * one series per unique value combination.
   */
  groupByAttributeKeys?: Array<string>;
  /*
   * Plot the per-second rate of change instead of the raw cumulative
   * counter. Required for OTel cumulative counters such as
   * `system.disk.io` and `system.network.io` so the chart shows I/O rate
   * rather than bytes-since-boot. The Count of a histogram becomes how many
   * there were in a second. Chart and Value widgets convert.
   */
  transformAsRate?: boolean;
  /*
   * Datapoint attribute filters that make the series mean what the widget
   * title says. Pure Storage puts read, write and queue latency (and read
   * and write IOPS / bandwidth) on ONE metric name, told apart only by the
   * `dimension` label, so a storage array widget pins one dimension rather
   * than averaging a 200µs read with a 4ms queue figure. Left out, the
   * query matches every series of the metric, as before.
   */
  attributes?: Record<string, string | GreaterThanOrEqual<number>>;
  /*
   * Chart widgets only: the query drawn instead when this one has no data
   * in the window, with the hint the chart shows while it does
   * (Types/Metrics/MetricQueryFallback). For a metric only newer agents
   * send: the chart reads it once the agent sends it, and the older metric
   * until then. Its legend says which one is drawn.
   */
  fallback?: MetricConfigFallback;
}

interface MetricConfigFallback {
  metricConfig: MetricConfig;
  hint?: MetricQueryFallbackHint;
}

/*
 * The metric variable of each query on a multi-query chart: "a" for the
 * primary query, then "b", "c", ... for the additional ones, as the metric
 * explorer names them.
 */
function getMetricVariable(queryIndex: number): string {
  return String.fromCharCode("a".charCodeAt(0) + queryIndex);
}

function buildMetricFilterData(config: MetricConfig): Record<string, unknown> {
  return {
    metricName: config.metricName,
    aggegationType: config.aggregationType,
    ...(config.attributes ? { attributes: { ...config.attributes } } : {}),
  };
}

function buildMetricQueryConfig(
  config: MetricConfig,
  metricVariable: string = getMetricVariable(0),
): Record<string, unknown> {
  return {
    metricAliasData: {
      metricVariable: metricVariable,
      title: undefined,
      description: undefined,
      legend: config.legend ?? undefined,
      legendUnit: config.legendUnit ?? undefined,
    },
    metricQueryData: {
      filterData: buildMetricFilterData(config),
      /*
       * groupByAttributeKeys alone drives per-series grouping — the
       * fetch layer compiles it to `GROUP BY attributes['<key>']`.
       * Baking a whole-map `groupBy: { attributes: true }` alongside
       * it (the old approach) fragmented results into one series per
       * unique attribute combination; older stored configs that still
       * carry it are stripped at fetch time (MetricUtil.fetchResults).
       */
      groupBy: undefined,
      groupByAttributeKeys: config.groupByAttributeKeys,
    },
    transformAsRate: config.transformAsRate,
    ...(config.fallback
      ? {
          fallback: {
            // Drawn in this query's slot, so under its variable.
            queryConfig: buildMetricQueryConfig(
              config.fallback.metricConfig,
              metricVariable,
            ),
            ...(config.fallback.hint
              ? { hint: { ...config.fallback.hint } }
              : {}),
          },
        }
      : {}),
  };
}

/*
 * The query of a widget that draws no legend. Its unit is the metric's own,
 * unless the number is a rate: how many requests there were in a second has
 * another unit than how long they took.
 */
function buildMetricQueryData(config: MetricConfig): Record<string, unknown> {
  return {
    ...(config.transformAsRate
      ? {
          metricAliasData: {
            metricVariable: getMetricVariable(0),
            legendUnit: config.legendUnit,
          },
        }
      : {}),
    metricQueryData: {
      filterData: buildMetricFilterData(config),
      groupBy: undefined,
    },
    ...(config.transformAsRate ? { transformAsRate: true } : {}),
  };
}

// -- Component factory helpers --

function createTextComponent(data: {
  text: string;
  top: number;
  left: number;
  width: number;
  height: number;
  isBold?: boolean;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.Text,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.Text),
    arguments: {
      text: data.text,
      isBold: data.isBold ?? false,
      isItalic: false,
      isUnderline: false,
      isMarkdown: false,
    },
  };
}

function createValueComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  metricConfig?: MetricConfig;
  /*
   * Per-widget override for the trend-arrow colour. Leave `undefined` to
   * let the renderer apply its metric-name heuristic (incident counts,
   * error rates, latency, CPU/memory usage flip the colour); set
   * explicitly when the heuristic would guess wrong.
   */
  trendDirection?: DashboardValueTrendDirection;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.Value,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: 1,
    ...getWidgetMinimumSize(DashboardComponentType.Value),
    arguments: {
      title: data.title,
      metricQueryConfig: data.metricConfig
        ? buildMetricQueryData(data.metricConfig)
        : {
            metricQueryData: {
              filterData: {},
              groupBy: undefined,
            },
          },
      trendDirection: data.trendDirection,
    },
  };
}

function createChartComponent(data: {
  title: string;
  chartType: DashboardChartType;
  top: number;
  left: number;
  width: number;
  height: number;
  metricConfig?: MetricConfig;
  /*
   * Further series drawn on the same chart (queries "b", "c", ...), for a
   * chart that compares two sides of one measure — read against write
   * latency — on one set of axes.
   */
  additionalMetricConfigs?: Array<MetricConfig>;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.Chart,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.Chart),
    arguments: {
      chartTitle: data.title,
      chartType: data.chartType,
      metricQueryConfig: data.metricConfig
        ? buildMetricQueryConfig(data.metricConfig)
        : {
            metricAliasData: {
              metricVariable: "a",
              title: undefined,
              description: undefined,
              legend: undefined,
              legendUnit: undefined,
            },
            metricQueryData: {
              filterData: {},
              groupBy: undefined,
            },
          },
      ...(data.additionalMetricConfigs &&
      data.additionalMetricConfigs.length > 0
        ? {
            metricQueryConfigs: data.additionalMetricConfigs.map(
              (
                config: MetricConfig,
                index: number,
              ): Record<string, unknown> => {
                return buildMetricQueryConfig(
                  config,
                  getMetricVariable(index + 1),
                );
              },
            ),
          }
        : {}),
    },
  };
}

function createLogStreamComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  severityFilter?: LogSeverity | undefined;
  // The attributes a line must have, as the logs explorer's search writes them.
  attributeFilterQuery?: string | undefined;
  maxRows?: number | undefined;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.LogStream,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.LogStream),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 50,
      ...(data.severityFilter ? { severityFilter: data.severityFilter } : {}),
      ...(data.attributeFilterQuery
        ? { attributeFilterQuery: data.attributeFilterQuery }
        : {}),
    },
  };
}

function createLogChartComponent(data: {
  title: string;
  chartType: DashboardChartType;
  top: number;
  left: number;
  width: number;
  height: number;
  severityFilters?: Array<LogSeverity> | undefined;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.LogChart,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.LogChart),
    arguments: {
      title: data.title,
      chartType: data.chartType,
      ...(data.severityFilters && data.severityFilters.length > 0
        ? { severityFilters: data.severityFilters }
        : {}),
    },
  };
}

function createTraceListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  statusFilter?: string | undefined;
  maxRows?: number | undefined;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.TraceList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.TraceList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 50,
      ...(data.statusFilter ? { statusFilter: data.statusFilter } : {}),
    },
  };
}

function createIncidentListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number | undefined;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.IncidentList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.IncidentList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 25,
    },
  };
}

function createAlertListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number | undefined;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.AlertList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.AlertList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 25,
    },
  };
}

function createGaugeComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  minValue?: number;
  maxValue?: number;
  warningThreshold?: number;
  criticalThreshold?: number;
  metricConfig?: MetricConfig;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.Gauge,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.Gauge),
    arguments: {
      gaugeTitle: data.title,
      minValue: data.minValue ?? 0,
      maxValue: data.maxValue ?? 100,
      warningThreshold: data.warningThreshold,
      criticalThreshold: data.criticalThreshold,
      metricQueryConfig: data.metricConfig
        ? buildMetricQueryData(data.metricConfig)
        : {
            metricQueryData: {
              filterData: {},
              groupBy: undefined,
            },
          },
    },
  };
}

function createTableComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  metricConfig?: MetricConfig;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.Table,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.Table),
    arguments: {
      tableTitle: data.title,
      maxRows: data.maxRows ?? 20,
      metricQueryConfig: data.metricConfig
        ? buildMetricQueryData(data.metricConfig)
        : {
            metricQueryData: {
              filterData: {},
              groupBy: undefined,
            },
          },
    },
  };
}

/*
 * A table with a row for each combination of the attributes it groups by,
 * in the shape its settings store: the columns, what they group by and what
 * narrows them.
 */
function createGroupedTableComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows: number;
  sort: string;
  columns: DashboardTableComponent["arguments"]["columns"];
  groupByAttributes: DashboardTableComponent["arguments"]["groupByAttributes"];
  attributeFilters: DashboardTableComponent["arguments"]["attributeFilters"];
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.Table,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.Table),
    arguments: {
      tableTitle: data.title,
      maxRows: data.maxRows,
      sort: data.sort,
      columns: data.columns,
      groupByAttributes: data.groupByAttributes,
      attributeFilters: data.attributeFilters,
    },
  };
}

function createSecurityEventsListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  // OCSF's names of the event classes it lists.
  classNames: Array<string>;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.SecurityEventsList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.SecurityEventsList),
    arguments: {
      title: data.title,
      classNameFilters: data.classNames,
      limit: 25,
    },
  };
}

/*
 * Trace analytics widgets query POST /telemetry/traces/analytics rather
 * than the metric store, so they work off raw spans.
 *
 * `groupByAttribute` is what scopes them. A resource dimension key such
 * as `rumApplicationId` compiles to `primaryEntityType = 'RealUserMonitor'`
 * server-side (TraceAggregationService.appendGroupByDimensionFilters), so
 * grouping by it both splits the series per RUM application AND excludes
 * backend spans. A plain attribute key compiles to
 * `mapContains(attributes, '<key>')`, which excludes any span that does
 * not carry it — that is how the route / browser breakdowns below stay
 * browser-only without a hand-written filter.
 */
function createTraceChartComponent(data: {
  title: string;
  metric: string;
  top: number;
  left: number;
  width: number;
  height: number;
  groupByAttribute?: string;
  topLimit?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.TraceChart,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.TraceChart),
    arguments: {
      title: data.title,
      metric: data.metric,
      groupByAttribute: data.groupByAttribute,
      topLimit: data.topLimit ?? 10,
    },
  };
}

function createTraceTableComponent(data: {
  title: string;
  groupByAttribute: string;
  top: number;
  left: number;
  width: number;
  height: number;
  topLimit?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.TraceTable,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.TraceTable),
    arguments: {
      title: data.title,
      groupByAttribute: data.groupByAttribute,
      topLimit: data.topLimit ?? 10,
    },
  };
}

/*
 * The sort a template's list ships with (issue #5082): what a wall screen
 * wants on top - the rows that need someone, worst first. A widget the
 * template adds without one lists in its built-in order (by name).
 */
const WORST_STATUS_FIRST: string = "status:desc";

function createKubernetesPodListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  podPhases?: Array<string>;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.KubernetesPodList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.KubernetesPodList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      podPhases: data.podPhases,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

function createKubernetesNodeListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  readinessFilter?: string;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.KubernetesNodeList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.KubernetesNodeList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      readinessFilter: data.readinessFilter,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

/*
 * Template variables are pre-built TelemetryAttribute variables that
 * ship with the template — the toolbar renders a "Cluster" /
 * "Namespace" / "Host" picker without the user having to open the
 * Variables modal. Resource attributes from the OTel collector are
 * stored in ClickHouse under the `resource.` prefix (see the comment
 * in MonitorAlert.ts), so the binding keys here mirror what the
 * Kubernetes / Host detail pages already filter on.
 *
 * An infrastructure template's own variable - its Cluster, Host, vCenter
 * or pool - names the kind of resource it picks among (`resourceScope`,
 * issue #11258): every widget on the board reads only that kind's
 * telemetry, "All" meaning all of them, and the picker lists only their
 * names. Without it, "All" read the whole project: a Docker Swarm board
 * drew the Docker Agent's containers and every log, and the Hosts tiles
 * averaged in Kubernetes nodes. A variable that narrows within the kind
 * (a namespace, a region) names none.
 */
function createTelemetryAttributeVariable(data: {
  name: string;
  label: string;
  attributeKey: string;
  isMultiSelect?: boolean;
  resourceScope?: DashboardResourceScope;
}): DashboardVariable {
  return {
    id: ObjectID.generate().toString(),
    name: data.name,
    label: data.label,
    type: DashboardVariableType.TelemetryAttribute,
    attributeKey: data.attributeKey,
    isMultiSelect: data.isMultiSelect ?? false,
    ...(data.resourceScope ? { resourceScope: data.resourceScope } : {}),
  };
}

function createHostListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  statusFilter?: string;
  osTypeFilter?: string;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.HostList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.HostList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 25,
      statusFilter: data.statusFilter,
      osTypeFilter: data.osTypeFilter,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

function createProxmoxNodeListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  statusFilter?: string;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.ProxmoxNodeList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.ProxmoxNodeList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      statusFilter: data.statusFilter,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

function createProxmoxGuestListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  guestTypeFilter?: string;
  statusFilter?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.ProxmoxGuestList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.ProxmoxGuestList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      guestTypeFilter: data.guestTypeFilter,
      statusFilter: data.statusFilter,
    },
  };
}

function createVMwareHostListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.VMwareHostList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.VMwareHostList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
    },
  };
}

function createVMwareVirtualMachineListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  powerStateFilter?: string;
  templateFilter?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.VMwareVirtualMachineList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.VMwareVirtualMachineList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      powerStateFilter: data.powerStateFilter,
      templateFilter: data.templateFilter,
    },
  };
}

function createXcpNgHostListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.XcpNgHostList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.XcpNgHostList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

function createXcpNgVmListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.XcpNgVmList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.XcpNgVmList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
    },
  };
}

function createDockerSwarmNodeListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  roleFilter?: string;
  statusFilter?: string;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.DockerSwarmNodeList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.DockerSwarmNodeList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      roleFilter: data.roleFilter,
      statusFilter: data.statusFilter,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

function createDockerSwarmServiceListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  serviceModeFilter?: string;
  statusFilter?: string;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.DockerSwarmServiceList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.DockerSwarmServiceList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
      serviceModeFilter: data.serviceModeFilter,
      statusFilter: data.statusFilter,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

function createCephOsdListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  viewMode?: string;
  stateFilter?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.CephOsdList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.CephOsdList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 50,
      // The OSD wall — honeycomb is the view operators expect.
      viewMode: data.viewMode ?? "honeycomb",
      stateFilter: data.stateFilter,
    },
  };
}

function createCephPoolListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.CephPoolList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.CephPoolList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
    },
  };
}

function createStorageArrayVolumeListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.StorageArrayVolumeList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.StorageArrayVolumeList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 20,
    },
  };
}

function createStorageArrayHardwareListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  viewMode?: string;
  kindFilter?: string;
  statusFilter?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.StorageArrayHardwareList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.StorageArrayHardwareList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 50,
      // The hardware wall — honeycomb is the view operators scan.
      viewMode: data.viewMode ?? "honeycomb",
      kindFilter: data.kindFilter,
      statusFilter: data.statusFilter,
    },
  };
}

function createNetworkMapComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxSites?: number;
  statusFilter?: string;
  showLabels?: boolean;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.NetworkMap,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    /*
     * A map needs room in BOTH axes — the world is roughly 2:1, so a short
     * tile letterboxes it into a strip. Same floor the widget's own default
     * declares (Common/Utils/Dashboard/Components/DashboardNetworkMapComponent).
     */
    ...getWidgetMinimumSize(DashboardComponentType.NetworkMap),
    arguments: {
      title: data.title,
      maxSites: data.maxSites ?? 250,
      viewMode: "map",
      showLabels: data.showLabels ?? true,
      statusFilter: data.statusFilter,
    },
  };
}

/*
 * An SLO widget shows exactly ONE ServiceLevelObjective. A template cannot
 * know a project's SLO ids, so it never pins one: a baked-in id would point
 * at nothing in every project but the one it was copied from, and on a
 * public dashboard a stored id IS the authorization decision
 * (PublicDashboardSloWidget). Instead every SLO widget a template ships
 * follows the template's own SLO toolbar variable through
 * `followVariableId`, so it shows whichever objective the reader picks and
 * says "Choose an SLO in the toolbar" until one is picked
 * (DashboardSloComponent, Common/Utils/Dashboard/SloWidgetSource).
 *
 * `widgetTitle` is always set. Before a pick the placeholder shows it, so the
 * reader can tell the burn-rate tile from the SLI; after a pick the renderer
 * leads it with the objective's name ("Checkout API · SLI").
 */
function createSloComponent(data: {
  title: string;
  sloMetric: SloWidgetMetric;
  displayType: SloWidgetDisplayType;
  followVariableId: string;
  top: number;
  left: number;
  width: number;
  height: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.Slo,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    // Same floor the widget's own default declares (DashboardSloComponentUtil).
    ...getWidgetMinimumSize(DashboardComponentType.Slo),
    arguments: {
      widgetTitle: data.title,
      sloMetric: data.sloMetric,
      displayType: data.displayType,
      serviceLevelObjectiveVariableId: data.followVariableId,
    },
  };
}

/*
 * What the SLO template's fleet charts fan out by: one line per OBJECTIVE.
 *
 * `sloName` alone is not an objective. Names are not unique within a project
 * (only the slug is), so two SLOs sharing a name would be one line — the Avg
 * of both budgets, the Max of both burn rates — under a single legend entry.
 * `sloId` splits them; `sloName` leads so the legend reads by name and stays
 * the key the toolbar variable binds to. SloMetricUtil stamps both on every
 * row it writes, which SloTemplateMetricEmitterContract pins.
 *
 * Renaming an SLO does start a new line under the new name, because the
 * old rows keep the old one; grouping by id alone would avoid that but would
 * label every line with a UUID.
 */
export const SLO_TEMPLATE_CHART_GROUP_BY_KEYS: ReadonlyArray<string> = [
  SLO_METRIC_SLO_NAME_ATTRIBUTE,
  SLO_METRIC_SLO_ID_ATTRIBUTE,
];

/*
 * Every active SLO with its status, SLI against target, error budget and
 * burn rate, least budget first (DashboardSloListComponent). Same floors the
 * widget's own default declares (DashboardSloListComponentUtil).
 */
function createSloListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.SloList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.SloList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? SLO_LIST_DEFAULT_MAX_ROWS,
      viewMode: "list",
    },
  };
}

function createMonitorListComponent(data: {
  title: string;
  top: number;
  left: number;
  width: number;
  height: number;
  maxRows?: number;
  monitorTypes?: Array<string>;
  statusFilter?: string;
  sort?: string;
}): DashboardBaseComponent {
  return {
    _type: ObjectType.DashboardComponent,
    componentType: DashboardComponentType.MonitorList,
    componentId: ObjectID.generate(),
    topInDashboardUnits: data.top,
    leftInDashboardUnits: data.left,
    widthInDashboardUnits: data.width,
    heightInDashboardUnits: data.height,
    ...getWidgetMinimumSize(DashboardComponentType.MonitorList),
    arguments: {
      title: data.title,
      maxRows: data.maxRows ?? 25,
      viewMode: "list",
      monitorTypes: data.monitorTypes,
      statusFilter: data.statusFilter,
      ...(data.sort ? { sort: data.sort } : {}),
    },
  };
}

// -- Dashboard configs --

function createMonitorDashboardConfig(): DashboardViewConfig {
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Monitor Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: Key metric values
    createValueComponent({
      title: "Response Time",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: MonitorMetricType.ResponseTime,
        aggregationType: MetricsAggregationType.Avg,
        legendUnit: "ms",
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    /*
     * IsOnline is emitted as 0/1 with unit "" by MonitorMetricUtil, so
     * `Avg` gives the uptime ratio in [0, 1] rather than a percent. We
     * label the widget "Uptime (avg)" instead of "%" so the fractional
     * display isn't misleading; flipping the storage to 0/100 + unit
     * "%" would change criteria evaluation elsewhere in the codebase.
     */
    createValueComponent({
      title: "Uptime (avg)",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: MonitorMetricType.IsOnline,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    /*
     * ResponseStatusCode is the literal HTTP status code (200, 404,
     * 503, …). `Count` over it returns the total number of checks the
     * monitor ran, not the error rate — the original "Error Rate" label
     * was misleading. Filtering to status >= 400 would require attribute
     * filters that the template helper doesn't expose, so we relabel.
     */
    createValueComponent({
      title: "Total Checks",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: MonitorMetricType.ResponseStatusCode,
        aggregationType: MetricsAggregationType.Count,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Execution Time",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: MonitorMetricType.ExecutionTime,
        aggregationType: MetricsAggregationType.Avg,
        legendUnit: "ms",
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2-4: Charts
    createChartComponent({
      title: "Response Time Over Time",
      chartType: DashboardChartType.Line,
      top: 2,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MonitorMetricType.ResponseTime,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Avg Response Time",
        legendUnit: "ms",
      },
    }),
    createChartComponent({
      title: "Uptime Over Time",
      chartType: DashboardChartType.Area,
      top: 2,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MonitorMetricType.IsOnline,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Uptime Ratio",
      },
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Health & Errors",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 6-8: Gauges and error chart
    createGaugeComponent({
      title: "CPU Usage",
      top: 6,
      left: 0,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 100,
      warningThreshold: 70,
      criticalThreshold: 90,
      metricConfig: {
        metricName: MonitorMetricType.CPUUsagePercent,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createGaugeComponent({
      title: "Memory Usage",
      top: 6,
      left: 3,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 100,
      warningThreshold: 70,
      criticalThreshold: 90,
      metricConfig: {
        metricName: MonitorMetricType.MemoryUsagePercent,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createChartComponent({
      title: "Status Code Over Time",
      chartType: DashboardChartType.Bar,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MonitorMetricType.ResponseStatusCode,
        aggregationType: MetricsAggregationType.Count,
        legend: "Status Codes",
      },
    }),

    // Row 9: Section header
    createTextComponent({
      text: "Details",
      top: 9,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 10-12: the response time table, the whole row. A "Recent Logs"
     * stream sat beside it, but monitors write no logs (their checks are
     * Monitor Logs, a table of their own), so it drew every log in the
     * project until a monitor was picked and none after, as no log names
     * a monitor (issue #11258).
     */
    createTableComponent({
      title: "Response Time Breakdown",
      top: 10,
      left: 0,
      width: 12,
      height: 3,
      metricConfig: {
        metricName: MonitorMetricType.ResponseTime,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
  ];

  /*
   * Monitor metrics are stored with bare attribute keys (`monitorName`,
   * `probeName`) rather than the OTel `resource.*` prefix — see
   * MonitorMetricUtil.buildAttributes — so the variable binds to the
   * bare key. Multi-select lets users pin a small group of monitors.
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "monitor",
      label: "Monitor",
      attributeKey: "monitorName",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 13),
  };
}

function createIncidentDashboardConfig(): DashboardViewConfig {
  /*
   * Incident metrics (TimeToResolve, TimeToAcknowledge, IncidentDuration,
   * TimeInState, PostmortemCompletionTime) are emitted with unit
   * "seconds" by IncidentService. Templates previously passed
   * `legendUnit: "min"` to relabel the chart legend, but that bypassed
   * ValueFormatter's scale-aware formatting and rendered raw seconds
   * with a "Minutes" suffix (e.g. a 1-hour incident showed as
   * "3600 Minutes"). Gauges were authored against an implicit minute
   * scale (maxValue 120, threshold 60/90) and compared bytes-of-seconds
   * against minutes, so any incident over ~2 minutes pinned the gauge.
   *
   * We now drop the legendUnit overrides — ValueFormatter scales
   * `seconds` to sec/min/hr/days based on magnitude — and reauthor the
   * gauge ranges in seconds so the 0-100% sweep is meaningful.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Incident Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: Key incident metrics — every one is "higher = worse".
    createValueComponent({
      title: "Incident Count",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: IncidentMetricType.IncidentCount,
        aggregationType: MetricsAggregationType.Sum,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "MTTR",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: IncidentMetricType.TimeToResolve,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "MTTA",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: IncidentMetricType.TimeToAcknowledge,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Avg Duration",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: IncidentMetricType.IncidentDuration,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2-4: Incident trends
    createChartComponent({
      title: "Incidents Over Time",
      chartType: DashboardChartType.Bar,
      top: 2,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: IncidentMetricType.IncidentCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Incidents",
      },
    }),
    createChartComponent({
      title: "Incident Duration Over Time",
      chartType: DashboardChartType.Line,
      top: 2,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: IncidentMetricType.IncidentDuration,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Avg Duration",
      },
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Response Performance",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 6-8: MTTR/MTTA gauges. Ranges and thresholds are now in
     * seconds (matching the stored metric unit). Targets: MTTR full
     * scale 2 hours (warn at 1 hour, critical at 1.5 hours); MTTA full
     * scale 1 hour (warn at 15 min, critical at 30 min).
     */
    createGaugeComponent({
      title: "MTTR",
      top: 6,
      left: 0,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 7200,
      warningThreshold: 3600,
      criticalThreshold: 5400,
      metricConfig: {
        metricName: IncidentMetricType.TimeToResolve,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createGaugeComponent({
      title: "MTTA",
      top: 6,
      left: 3,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 3600,
      warningThreshold: 900,
      criticalThreshold: 1800,
      metricConfig: {
        metricName: IncidentMetricType.TimeToAcknowledge,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createChartComponent({
      title: "MTTR and MTTA Over Time",
      chartType: DashboardChartType.Area,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: IncidentMetricType.TimeToResolve,
        aggregationType: MetricsAggregationType.Avg,
        legend: "MTTR",
      },
      // The title promises both: MTTA is drawn on the same axes.
      additionalMetricConfigs: [
        {
          metricName: IncidentMetricType.TimeToAcknowledge,
          aggregationType: MetricsAggregationType.Avg,
          legend: "MTTA",
        },
      ],
    }),

    // Row 9: Section header
    createTextComponent({
      text: "Breakdown & Analysis",
      top: 9,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 10-12: Severity breakdown and time in state
    createChartComponent({
      title: "Severity Changes Over Time",
      chartType: DashboardChartType.Pie,
      top: 10,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: IncidentMetricType.SeverityChange,
        aggregationType: MetricsAggregationType.Count,
        legend: "Severity Changes",
      },
    }),
    createChartComponent({
      title: "Time in State",
      chartType: DashboardChartType.StackedArea,
      top: 10,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: IncidentMetricType.TimeInState,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Time in State",
      },
    }),

    // Row 13: Section header
    createTextComponent({
      text: "Incident Details",
      top: 13,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 14-16: Operational tables. Logs / traces were removed from the
     * Incident template because incident records are not log/trace
     * sources — they're rows in Postgres. Surfacing unrelated cluster
     * logs and trace lists alongside MTTR/MTTA was a UX miss; if a user
     * wants those views they live on dedicated Trace / Log pages.
     */
    createTableComponent({
      title: "Incidents by Duration",
      top: 14,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: IncidentMetricType.IncidentDuration,
        aggregationType: MetricsAggregationType.Max,
      },
    }),
    createTableComponent({
      title: "Postmortem Completion Time",
      top: 14,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: IncidentMetricType.PostmortemCompletionTime,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 17),
  };
}

function createAlertDashboardConfig(): DashboardViewConfig {
  /*
   * Alert metrics (TimeToResolve, TimeToAcknowledge, AlertDuration) are
   * emitted with unit "seconds" by AlertService, and AlertCount is a
   * unitless "1 per alert" counter — the same shape as the Incident
   * metrics. As with the Incident template we drop legendUnit overrides
   * (ValueFormatter scales `seconds` to sec/min/hr based on magnitude)
   * and author the MTTR/MTTA gauge ranges in seconds so the 0-100% sweep
   * is meaningful.
   *
   * Alerts have a leaner metric catalog than incidents: there are no
   * severity-change, time-in-state, or postmortem metrics, so this
   * template trades those widgets for the four alert metrics that are
   * actually emitted.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Alert Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: Key alert metrics — every one is "higher = worse".
    createValueComponent({
      title: "Alert Count",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: AlertMetricType.AlertCount,
        aggregationType: MetricsAggregationType.Sum,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "MTTR",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: AlertMetricType.TimeToResolve,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "MTTA",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: AlertMetricType.TimeToAcknowledge,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Avg Duration",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: AlertMetricType.AlertDuration,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2-4: Alert trends
    createChartComponent({
      title: "Alerts Over Time",
      chartType: DashboardChartType.Bar,
      top: 2,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: AlertMetricType.AlertCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Alerts",
      },
    }),
    createChartComponent({
      title: "Alert Duration Over Time",
      chartType: DashboardChartType.Line,
      top: 2,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: AlertMetricType.AlertDuration,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Avg Duration",
      },
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Response Performance",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 6-8: MTTR/MTTA gauges. Ranges and thresholds are in seconds
     * (matching the stored metric unit) and mirror the Incident
     * template: MTTR full scale 2 hours (warn 1 hour, critical 1.5
     * hours); MTTA full scale 1 hour (warn 15 min, critical 30 min).
     */
    createGaugeComponent({
      title: "MTTR",
      top: 6,
      left: 0,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 7200,
      warningThreshold: 3600,
      criticalThreshold: 5400,
      metricConfig: {
        metricName: AlertMetricType.TimeToResolve,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createGaugeComponent({
      title: "MTTA",
      top: 6,
      left: 3,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 3600,
      warningThreshold: 900,
      criticalThreshold: 1800,
      metricConfig: {
        metricName: AlertMetricType.TimeToAcknowledge,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createChartComponent({
      title: "MTTR and MTTA Over Time",
      chartType: DashboardChartType.Area,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: AlertMetricType.TimeToResolve,
        aggregationType: MetricsAggregationType.Avg,
        legend: "MTTR",
      },
      // The title promises both: MTTA is drawn on the same axes.
      additionalMetricConfigs: [
        {
          metricName: AlertMetricType.TimeToAcknowledge,
          aggregationType: MetricsAggregationType.Avg,
          legend: "MTTA",
        },
      ],
    }),

    // Row 9: Section header
    createTextComponent({
      text: "Alert Details",
      top: 9,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 10-12: Operational tables. Like the Incident template, logs /
     * traces are intentionally absent — alert records are rows in
     * Postgres, not log/trace sources.
     */
    createTableComponent({
      title: "Alerts by Duration",
      top: 10,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: AlertMetricType.AlertDuration,
        aggregationType: MetricsAggregationType.Max,
      },
    }),
    createTableComponent({
      title: "Time to Acknowledge",
      top: 10,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: AlertMetricType.TimeToAcknowledge,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 13),
  };
}

function createKubernetesDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - "Pod Count" / "Node Ready" used to be Value widgets over k8s.pod.phase
   *   / k8s.node.condition_ready with `Sum` aggregation. Those metrics are
   *   per-resource gauges that re-emit `1` on every scrape, so summing
   *   across the dashboard window multiplied (pods * scrapes) and produced
   *   numbers in the hundreds for tiny clusters. The user-visible fix is
   *   to use the dedicated KubernetesPodList / KubernetesNodeList widgets
   *   below — they read the per-cluster snapshot in Postgres and show
   *   accurate counts in the widget header plus a live list of rows.
   *
   * - "Memory Utilization" used to be a 0-100 gauge over k8s.node.memory.usage,
   *   which is reported in bytes. A node with 8 GB of RAM produced a value
   *   in the 10^9 range against a 0-100 scale, so the gauge always pinned
   *   at the critical end with a meaningless absolute number. Without a
   *   first-class percent metric we replace it with a Value widget that
   *   renders the absolute usage via ValueFormatter (e.g. "8.3 GB").
   *
   * - CPU widgets show cores, not a percent. OTel's k8s.*.cpu.utilization
   *   is a misnamed cores gauge (cores in use, NOT a [0, 1] ratio), and
   *   this templated dashboard's renderer can't divide by per-node
   *   allocatable CPU to form a true percentage. So we use the `.usage`
   *   metrics and label them in cores ("2.3 cores"). The Kubernetes
   *   cluster overview page — which fetches `k8s.node.allocatable_cpu` —
   *   is where CPU is shown as a real "% of capacity".
   *
   * - "Cluster CPU (cores in use)" used to be a Value widget over
   *   k8s.node.cpu.usage with `Sum` — the same trap as Pod Count. The
   *   server sums every node's reading in each bucket and the Value widget
   *   then sums the buckets, so a one-hour window of minute buckets and
   *   30s kubelet scrapes read 540 for three nodes on 1.5 cores each,
   *   instead of 4.5. A Value widget can't express "sum across nodes at one
   *   instant", so the tile is now the busiest node's peak (`Max`), which
   *   is honest at any window and complements the per-node average in
   *   row 1. Cluster-wide CPU against capacity lives on the cluster
   *   overview page. Dashboards already created from this template are
   *   repaired by the RepairKubernetesDashboardClusterCpuTile migration.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Kubernetes Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 1: Key cluster metrics — averages render with proper units via
     * ValueFormatter (CPU usage → cores, memory.usage → "MB"/"GB").
     * All four are "higher = worse" (closer to capacity = bad).
     */
    createValueComponent({
      title: "Pod CPU (cores, avg)",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: "k8s.pod.cpu.usage",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Pod Memory (avg)",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: "k8s.pod.memory.usage",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Node CPU (cores, avg)",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: "k8s.node.cpu.usage",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Node Memory (avg)",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: "k8s.node.memory.usage",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2-4: Resource usage charts
    createChartComponent({
      title: "Pod CPU Cores Over Time",
      chartType: DashboardChartType.Line,
      top: 2,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "k8s.pod.cpu.usage",
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU Cores",
      },
    }),
    createChartComponent({
      title: "Memory Usage Over Time",
      chartType: DashboardChartType.Area,
      top: 2,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "k8s.pod.memory.usage",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Memory Usage",
      },
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Cluster Resources",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 6-9: Pod and node lists query the Postgres snapshot, so the
     * header shows the true current count and the body shows live rows
     * (replacing the broken Sum-of-gauge Value widgets).
     */
    createKubernetesPodListComponent({
      title: "Pods",
      top: 6,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 25,
      // Failed, unknown and pending pods on top.
      sort: "phase:desc",
    }),
    createKubernetesNodeListComponent({
      title: "Nodes",
      top: 6,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 25,
      // Not-ready nodes on top.
      sort: WORST_STATUS_FIRST,
    }),

    // Row 10: Section header
    createTextComponent({
      text: "Resource Health",
      top: 10,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 11-13: busiest-node CPU tile and the network throughput chart.
     * This was a 0-100 CPU gauge, but the cores-valued
     * `k8s.node.cpu.utilization` pinned it to nonsense (e.g. 711%) and
     * the templated renderer can't divide by allocatable CPU to make a
     * real percentage. It then became a `Sum` of cores, which multiplied
     * by the scrape count — see top-of-function comment. `Max` is the
     * highest reading any single node reported in the window. The old
     * "Memory Utilization" gauge over raw bytes is gone too.
     */
    createValueComponent({
      title: "Busiest Node CPU (cores, peak)",
      top: 11,
      left: 0,
      width: 4,
      metricConfig: {
        metricName: "k8s.node.cpu.usage",
        aggregationType: MetricsAggregationType.Max,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createChartComponent({
      title: "Network I/O",
      chartType: DashboardChartType.Area,
      top: 11,
      left: 4,
      width: 8,
      height: 3,
      metricConfig: {
        metricName: "k8s.pod.network.io",
        aggregationType: MetricsAggregationType.Sum,
        legend: "Network I/O",
      },
    }),

    // Row 14: Section header
    createTextComponent({
      text: "Workload Activity",
      top: 14,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 15-17: Restarts and replicas.
     *
     * Restarts per interval: the agent sends, with every sample, the
     * restarts since its previous sample of the container
     * (k8s.container.restarts.increase, kubernetes-agent chart 0.7.1 and
     * later), so their Sum is the restarts in each bar. An older agent sends
     * only the running count (k8s.container.restarts), a line that only
     * ever steps up; the chart falls back to it, says so in its legend and
     * links the upgrade, until the agent sends the increase.
     */
    createChartComponent({
      title: "Container Restarts Over Time",
      chartType: DashboardChartType.Bar,
      top: 15,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "k8s.container.restarts.increase",
        aggregationType: MetricsAggregationType.Sum,
        legend: "Restarts per interval",
        fallback: {
          metricConfig: {
            metricName: "k8s.container.restarts",
            aggregationType: MetricsAggregationType.Max,
            legend:
              "Restart count (older agent: upgrade it for restarts per interval)",
          },
          hint: KUBERNETES_RESTARTS_FALLBACK_HINT,
        },
      },
    }),
    createTableComponent({
      title: "Deployment Replicas",
      top: 15,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        // The k8s_cluster receiver's name — there is no `_replicas` suffix.
        metricName: "k8s.deployment.available",
        aggregationType: MetricsAggregationType.Min,
      },
    }),

    // Row 18-20: Logs
    createLogStreamComponent({
      title: "Cluster Logs",
      top: 18,
      left: 0,
      width: 12,
      height: 3,
    }),
  ];

  /*
   * Pre-built variables let the user scope every widget on the dashboard
   * to a single cluster / namespace from the toolbar. Multi-select is on
   * for namespace so users can pick a couple of namespaces at once;
   * cluster stays single-select since the typical "compare two clusters"
   * workflow lives on the Compare page.
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "cluster",
      label: "Cluster",
      attributeKey: "resource.k8s.cluster.name",
      resourceScope: DashboardResourceScope.KubernetesCluster,
    }),
    createTelemetryAttributeVariable({
      name: "namespace",
      label: "Namespace",
      attributeKey: "resource.k8s.namespace.name",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 21),
  };
}

function createKubernetesCostDashboardConfig(): DashboardViewConfig {
  /*
   * Built on the cost metrics the kubernetes-agent chart scrapes from an
   * in-cluster cost engine (OpenCost / Kubecost cost-model) when
   * `cost.metrics` is enabled — node_total_hourly_cost,
   * node_cpu_hourly_cost, node_ram_hourly_cost, pv_hourly_cost,
   * kubecost_load_balancer_cost. Per-workload allocation (namespace /
   * controller spend, idle, efficiency) is NOT charted here — those come
   * from the Allocation API poller and live on the cluster's Costs page.
   *
   * Layout notes:
   *
   * - Every cost metric here is a per-resource gauge (one series per
   *   node / volume / load balancer) re-emitted on every scrape, so a
   *   `Sum` aggregation would multiply by the scrape count over the
   *   window — the same trap the Kubernetes template documents for
   *   k8s.pod.phase. All widgets therefore use `Avg`, and the charts fan
   *   out per resource via groupByAttributeKeys so a stacked area still
   *   reads as the cluster total per bucket.
   *
   * - The engine's metric labels are plain Prometheus labels ("node",
   *   "persistentvolume", "service_name"), not OTel resource attributes,
   *   so group keys have no `resource.` prefix.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Kubernetes Cost Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: Unit-cost stat tiles. Rising cost is "worse" for all four.
    createValueComponent({
      title: "Node Cost $/hr (avg per node)",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: "node_total_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "CPU Cost $/core-hr (avg)",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: "node_cpu_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "RAM Cost $/GiB-hr (avg)",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: "node_ram_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "PV Cost $/hr (avg per volume)",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: "pv_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    /*
     * Row 2-5: Hourly cost per node, stacked — the stack height is the
     * cluster's total node $/hr per bucket.
     */
    createChartComponent({
      title: "Node Hourly Cost ($/hr, stacked by node)",
      chartType: DashboardChartType.StackedArea,
      top: 2,
      left: 0,
      width: 12,
      height: 3,
      metricConfig: {
        metricName: "node_total_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Node",
        legendUnit: "$/hr",
        groupByAttributeKeys: ["node"],
      },
    }),

    // Row 5-8: Unit-cost trends per node — catches spot/instance-type churn.
    createChartComponent({
      title: "CPU Cost per Core Hour by Node",
      chartType: DashboardChartType.Line,
      top: 5,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "node_cpu_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Node",
        legendUnit: "$/core-hr",
        groupByAttributeKeys: ["node"],
      },
    }),
    createChartComponent({
      title: "RAM Cost per GiB Hour by Node",
      chartType: DashboardChartType.Line,
      top: 5,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "node_ram_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Node",
        legendUnit: "$/GiB-hr",
        groupByAttributeKeys: ["node"],
      },
    }),

    // Row 8-11: Storage and load balancer spend.
    createChartComponent({
      title: "Persistent Volume Hourly Cost (stacked by volume)",
      chartType: DashboardChartType.StackedArea,
      top: 8,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "pv_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Volume",
        legendUnit: "$/hr",
        groupByAttributeKeys: ["persistentvolume"],
      },
    }),
    createChartComponent({
      title: "Load Balancer Hourly Cost (stacked by service)",
      chartType: DashboardChartType.StackedArea,
      top: 8,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "kubecost_load_balancer_cost",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Service",
        legendUnit: "$/hr",
        groupByAttributeKeys: ["service_name"],
      },
    }),

    // Row 11-14: Per-node cost table for quick ranking.
    createTableComponent({
      title: "Cost by Node ($/hr)",
      top: 11,
      left: 0,
      width: 12,
      height: 3,
      maxRows: 20,
      metricConfig: {
        metricName: "node_total_hourly_cost",
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: ["node"],
      },
    }),
  ];

  /*
   * Cluster picker so multi-cluster projects can scope every widget from
   * the toolbar. The deployment collector stamps k8s.cluster.name on the
   * scraped cost metrics, so the binding key matches the other
   * Kubernetes dashboards.
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "cluster",
      label: "Cluster",
      attributeKey: "resource.k8s.cluster.name",
      resourceScope: DashboardResourceScope.KubernetesCluster,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 14),
  };
}

function createMetricsDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - `system.cpu.utilization` and `process.cpu.utilization` are OTel
   *   ratio metrics with unit "1" reported in [0, 1]. DashboardValueComponent
   *   / DashboardGaugeComponent scale these to a percent at render time
   *   (see splitFormattedValue / isFractionScale), so the 0-100 gauge sweep
   *   and the percent display work without any special template config.
   *
   * - `system.memory.usage` is reported in bytes. A previous "Memory Usage"
   *   gauge compared bytes (10⁹ range) against a 0-100 sweep and pinned
   *   critical for any sane workload. We swapped it for a Value widget that
   *   renders the absolute usage via ValueFormatter (e.g. "8.3 GB"), since
   *   there is no first-class memory-utilization percent metric in OTel's
   *   default system instrumentation.
   *
   * - We also dropped explicit `legendUnit: "bytes"/"%"/"ms"` overrides
   *   where they duplicated the stored MetricType unit — ValueFormatter
   *   already auto-scales bytes/seconds/ms and renders ratio metrics as
   *   percent. Keeping overrides only when they add useful aliasing.
   *
   * - OpenTelemetry has no metric of its own for how many requests there
   *   were, nor for how many failed: both are the Count of the histogram
   *   `http.server.request.duration`, of all requests and of those answered
   *   with a status of 500 or more. Failures are drawn as bars, since a step
   *   without any has no reading, which a line would be drawn across.
   */
  const failedRequests: Record<string, GreaterThanOrEqual<number>> = {
    "http.response.status_code": new GreaterThanOrEqual<number>(500),
  };

  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Metrics Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 1: Key HTTP metrics. Request volume rising is generally a
     * sign of activity (good); latency, errors, and active in-flight
     * requests rising signal saturation or trouble (bad).
     */
    createValueComponent({
      title: "Request Rate",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpRequestDuration,
        aggregationType: MetricsAggregationType.Count,
        legendUnit: "req/s",
        transformAsRate: true,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Avg Latency",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpRequestDuration,
        aggregationType: MetricsAggregationType.Avg,
        legendUnit: "ms",
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Error Rate",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpRequestDuration,
        aggregationType: MetricsAggregationType.Count,
        attributes: failedRequests,
        legendUnit: "req/s",
        transformAsRate: true,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Active Requests",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpActiveRequests,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2-4: HTTP request charts
    createChartComponent({
      title: "Request Rate Over Time",
      chartType: DashboardChartType.Bar,
      top: 2,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpRequestDuration,
        aggregationType: MetricsAggregationType.Count,
        legend: "Requests",
        legendUnit: "req/s",
        transformAsRate: true,
      },
    }),
    createChartComponent({
      title: "Request Latency Over Time",
      chartType: DashboardChartType.Line,
      top: 2,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpRequestDuration,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Avg Latency",
        legendUnit: "ms",
      },
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Error Analysis",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 6-8: Error charts and response sizes
    createChartComponent({
      title: "Error Rate Over Time",
      chartType: DashboardChartType.Bar,
      top: 6,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpRequestDuration,
        aggregationType: MetricsAggregationType.Count,
        attributes: failedRequests,
        legend: "Error Rate",
        legendUnit: "req/s",
        transformAsRate: true,
      },
    }),
    createChartComponent({
      title: "Response Size Over Time",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpResponseSize,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Response Size",
        legendUnit: "bytes",
      },
    }),

    // Row 9: Section header
    createTextComponent({
      text: "System Resources",
      top: 9,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 10-12: System resource health. CPU has a percent gauge (auto-
     * scaled from [0, 1] ratio at render time); Memory has a Value widget
     * since `system.memory.usage` is bytes (auto-formatted to MB/GB) and
     * we don't have a first-class memory-utilization percent metric.
     */
    createGaugeComponent({
      title: "CPU Utilization",
      top: 10,
      left: 0,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 100,
      warningThreshold: 70,
      criticalThreshold: 90,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemCpuUtilization,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createValueComponent({
      title: "Memory Usage",
      top: 10,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemMemoryUsage,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createChartComponent({
      title: "CPU Usage Over Time",
      chartType: DashboardChartType.Area,
      top: 10,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemCpuUtilization,
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU",
      },
    }),

    // Row 13: Section header
    createTextComponent({
      text: "I/O & Network",
      top: 13,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 14-16: Disk and network I/O
    createChartComponent({
      title: "Disk I/O Over Time",
      chartType: DashboardChartType.StackedArea,
      top: 14,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemDiskIo,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Disk I/O",
        legendUnit: "bytes",
      },
    }),
    createChartComponent({
      title: "Network I/O Over Time",
      chartType: DashboardChartType.StackedArea,
      top: 14,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemNetworkIo,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Network I/O",
        legendUnit: "bytes",
      },
    }),

    // Row 17: Section header
    createTextComponent({
      text: "Runtime & Application",
      top: 17,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 18-20: Runtime metrics
    createChartComponent({
      title: "Process CPU Over Time",
      chartType: DashboardChartType.Line,
      top: 18,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.ProcessCpuUtilization,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Process CPU",
        legendUnit: "%",
      },
    }),
    createChartComponent({
      title: "GC Duration Over Time",
      chartType: DashboardChartType.Bar,
      top: 18,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.GcDuration,
        aggregationType: MetricsAggregationType.Avg,
        legend: "GC Duration",
        legendUnit: "ms",
      },
    }),

    // Row 21-23: Table and logs
    createTableComponent({
      title: "Top Metrics by Value",
      top: 21,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.HttpRequestDuration,
        aggregationType: MetricsAggregationType.Max,
      },
    }),
    createLogStreamComponent({
      title: "Recent Logs",
      top: 21,
      left: 6,
      width: 6,
      height: 3,
    }),
  ];

  /*
   * Most HTTP / runtime metrics on this dashboard carry the standard
   * OTel `resource.service.name` attribute, so scoping by service is
   * the most useful default. Multi-select keeps the cross-service view
   * available — e.g. compare API and worker on one chart.
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "service",
      label: "Service",
      attributeKey: "resource.service.name",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 24),
  };
}

/*
 * The metrics OneUptime records about itself that the OneUptime template
 * reads, by the names it stores them under (docs: self-hosted/
 * monitor-oneuptime, The metrics). Tests/Types/Dashboard/
 * OneUptimeDashboardTemplate holds each to an instrument OneUptime's code
 * makes, so a metric renamed there fails with the widget that reads it.
 */
enum OneUptimeDashboardMetric {
  HttpRequestCount = "http.server.request.count",
  HttpRequestDuration = "http.server.request.duration",
  HttpActiveRequests = "http.server.active_requests",
  QueueSize = "queue.size",
  WorkerJobCount = "worker.job.count",
  WorkerJobWaitDuration = "worker.job.wait.duration",
  CronRunCount = "oneuptime.cron.run.count",
  DbConnectionCount = "db.client.connection.count",
  DbSlowQueryCount = "db.client.slow_query.count",
  IngestRequestCount = "telemetry.ingest.request.count",
  IngestRejectedCount = "telemetry.ingest.rejected.count",
  EventLoopLag = "process.runtime.nodejs.eventloop.lag",
  MemoryRss = "process.runtime.nodejs.memory.rss",
  NotificationSendCount = "notification.send.count",
}

/*
 * OneUptime's own dashboard (#12833): what the project that watches this
 * OneUptime is made with, for the telemetry its services send about
 * themselves - and for any project they send it to (OPENTELEMETRY_EXPORTER_
 * OTLP_ENDPOINT). The same measures the Helm chart's Grafana dashboard and
 * the alerts to start from read: requests and 5xx answers by route, the
 * jobs waiting in each queue and how jobs and scheduled jobs end, the
 * database's connections and slow queries, what ingestion took and refused,
 * and each service's event loop and memory, then the notifications sent.
 *
 * Counters are sent as deltas, so a Sum is what happened in each step.
 */
function createOneUptimeDashboardConfig(): DashboardViewConfig {
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "OneUptime Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: the four numbers to read first.
    createValueComponent({
      title: "Requests",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.HttpRequestCount,
        aggregationType: MetricsAggregationType.Sum,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Server Errors",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.HttpRequestCount,
        aggregationType: MetricsAggregationType.Sum,
        attributes: { status_class: "5xx" },
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Jobs Waiting",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.QueueSize,
        aggregationType: MetricsAggregationType.Max,
        attributes: { state: "waiting" },
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Event Loop Lag (p99)",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.EventLoopLag,
        aggregationType: MetricsAggregationType.Max,
        attributes: { quantile: "p99" },
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2: Section header
    createTextComponent({
      text: "Requests",
      top: 2,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 3-5: requests and how long they took, by route.
    createChartComponent({
      title: "Requests by Route",
      chartType: DashboardChartType.Bar,
      top: 3,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.HttpRequestCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Requests",
        groupByAttributeKeys: ["http.route"],
      },
    }),
    createChartComponent({
      title: "Request Duration (p95) by Route",
      chartType: DashboardChartType.Line,
      top: 3,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.HttpRequestDuration,
        aggregationType: MetricsAggregationType.P95,
        legend: "p95",
        groupByAttributeKeys: ["http.route"],
      },
    }),

    // Row 6-8: the 5xx answers, and the requests being answered now.
    createChartComponent({
      title: "Server Errors by Route",
      chartType: DashboardChartType.Bar,
      top: 6,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.HttpRequestCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "5xx",
        attributes: { status_class: "5xx" },
        groupByAttributeKeys: ["http.route"],
      },
    }),
    createChartComponent({
      title: "Requests Being Answered",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.HttpActiveRequests,
        aggregationType: MetricsAggregationType.Max,
        legend: "Active",
        groupByAttributeKeys: ["resource.service.name"],
      },
    }),

    // Row 9: Section header
    createTextComponent({
      text: "Queues and Jobs",
      top: 9,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 10-12: the backlog of each queue, and how jobs end.
    createChartComponent({
      title: "Jobs Waiting by Queue",
      chartType: DashboardChartType.Line,
      top: 10,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.QueueSize,
        aggregationType: MetricsAggregationType.Max,
        legend: "Waiting",
        attributes: { state: "waiting" },
        groupByAttributeKeys: ["messaging.destination.name"],
      },
    }),
    createChartComponent({
      title: "Jobs Run by Outcome",
      chartType: DashboardChartType.StackedArea,
      top: 10,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.WorkerJobCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Jobs",
        groupByAttributeKeys: ["outcome"],
      },
    }),

    // Row 13-15: scheduled jobs that failed, and how long jobs wait to start.
    createChartComponent({
      title: "Failed Scheduled Runs by Job",
      chartType: DashboardChartType.Bar,
      top: 13,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.CronRunCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Errors",
        attributes: { outcome: "error" },
        groupByAttributeKeys: ["cron.job"],
      },
    }),
    createChartComponent({
      title: "Wait Before a Job Starts (p95)",
      chartType: DashboardChartType.Line,
      top: 13,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.WorkerJobWaitDuration,
        aggregationType: MetricsAggregationType.P95,
        legend: "p95",
        groupByAttributeKeys: ["messaging.destination.name"],
      },
    }),

    // Row 16: Section header
    createTextComponent({
      text: "Databases",
      top: 16,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 17-19: the connection pool, and the slow queries.
    createChartComponent({
      title: "Database Connections by State",
      chartType: DashboardChartType.StackedArea,
      top: 17,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.DbConnectionCount,
        aggregationType: MetricsAggregationType.Max,
        legend: "Connections",
        groupByAttributeKeys: ["state"],
      },
    }),
    createChartComponent({
      title: "Slow Queries by Cause",
      chartType: DashboardChartType.Bar,
      top: 17,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.DbSlowQueryCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Slow queries",
        groupByAttributeKeys: ["cause"],
      },
    }),

    // Row 20: Section header
    createTextComponent({
      text: "Telemetry Ingestion",
      top: 20,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 21-23: what ingestion took, and what it refused or dropped.
    createChartComponent({
      title: "Ingestion Requests by Outcome",
      chartType: DashboardChartType.StackedArea,
      top: 21,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.IngestRequestCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Requests",
        groupByAttributeKeys: ["outcome"],
      },
    }),
    createChartComponent({
      title: "Refused or Dropped by Reason",
      chartType: DashboardChartType.Bar,
      top: 21,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.IngestRejectedCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Refused",
        groupByAttributeKeys: ["reason"],
      },
    }),

    // Row 24: Section header
    createTextComponent({
      text: "Processes",
      top: 24,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 25-27: each service's event loop and memory.
    createChartComponent({
      title: "Event Loop Lag (p99) by Service",
      chartType: DashboardChartType.Line,
      top: 25,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.EventLoopLag,
        aggregationType: MetricsAggregationType.Max,
        legend: "Lag",
        attributes: { quantile: "p99" },
        groupByAttributeKeys: ["resource.service.name"],
      },
    }),
    createChartComponent({
      title: "Memory by Service",
      chartType: DashboardChartType.Line,
      top: 25,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.MemoryRss,
        aggregationType: MetricsAggregationType.Max,
        legend: "Memory",
        groupByAttributeKeys: ["resource.service.name"],
      },
    }),

    // Row 28: Section header
    createTextComponent({
      text: "Notifications",
      top: 28,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 29-31: notifications handed to a provider, and those that failed.
    createChartComponent({
      title: "Notifications Sent by Channel",
      chartType: DashboardChartType.StackedArea,
      top: 29,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.NotificationSendCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Sent",
        attributes: { outcome: "success" },
        groupByAttributeKeys: ["notification.channel"],
      },
    }),
    createChartComponent({
      title: "Failed Notifications by Channel",
      chartType: DashboardChartType.Bar,
      top: 29,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: OneUptimeDashboardMetric.NotificationSendCount,
        aggregationType: MetricsAggregationType.Sum,
        legend: "Failed",
        attributes: { outcome: "failure" },
        groupByAttributeKeys: ["notification.channel"],
      },
    }),

    // Row 32-34: what OneUptime logged as errors.
    createLogStreamComponent({
      title: "Recent Errors",
      top: 32,
      left: 0,
      width: 12,
      height: 3,
      severityFilter: LogSeverity.Error,
    }),
  ];

  /*
   * Each OneUptime service sends under its own service.name (api, probe,
   * and the rest), so the board can be read for one of them.
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "service",
      label: "Service",
      attributeKey: "resource.service.name",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 35),
  };
}

/*
 * Canonical Core Web Vital metric names. OneUptime probes several
 * community spellings per vital when it reads them (see WEB_VITAL_DEFS in
 * the RUM overview page and the /docs/rum/web-vitals table), but a widget
 * can only query one name, so the template uses the `web_vital.*` names —
 * the ones the docs tell new instrumentation to emit, and the ones the
 * RUM alert templates in RumAlertTemplates.ts already alert on.
 */
enum RumWebVitalMetric {
  Lcp = "web_vital.lcp",
  Inp = "web_vital.inp",
  Cls = "web_vital.cls",
  Fcp = "web_vital.fcp",
  Ttfb = "web_vital.ttfb",
}

function createRumDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - The value tiles and gauges aggregate with Avg so they read exactly
   *   like the Core Web Vitals card on a RUM application's overview, and
   *   so the gauge thresholds below can be Google's published good /
   *   needs-improvement / poor boundaries unchanged (2500/4000 ms LCP,
   *   200/500 ms INP, 0.1/0.25 CLS, 1800/3000 ms FCP). An average is a
   *   trend indicator, not the p75 Google's field tooling reports — the
   *   per-route chart uses P95 for exactly that reason.
   *
   * - CLS is emitted with unit "1" but is NOT an OTel ratio metric, and
   *   `isFractionMetric` keys off the metric NAME (`.utilization`,
   *   `.ratio`, `.fraction`, `.percent`), so `web_vital.cls` renders raw
   *   rather than being multiplied to a percent. The 0-0.5 gauge sweep is
   *   therefore in the vital's own units.
   *
   * - Every trace widget is scoped by its group-by dimension rather than
   *   by a filter — see the comment on createTraceChartComponent. That is
   *   also why there is no TraceList widget here: it has no group-by, so
   *   it would list every span in the project, backend included.
   *
   * - `legendUnit` is set on the charts only. Value tiles and gauges go
   *   through buildMetricQueryData, which drops metricAliasData (the only
   *   carrier of legendUnit), and take their unit from the stored
   *   MetricType instead — so setting it there would be inert config that
   *   reads as if it were doing something.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Real User Monitoring Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: Headline vitals. Every one of these is worse when it rises.
    createValueComponent({
      title: "Avg LCP",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Lcp,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Avg INP",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Inp,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Avg CLS",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Cls,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Avg TTFB",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Ttfb,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2-4: The same vitals against their rating boundaries.
    createGaugeComponent({
      title: "Largest Contentful Paint",
      top: 2,
      left: 0,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 6000,
      warningThreshold: 2500,
      criticalThreshold: 4000,
      metricConfig: {
        metricName: RumWebVitalMetric.Lcp,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createGaugeComponent({
      title: "Interaction to Next Paint",
      top: 2,
      left: 3,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 1000,
      warningThreshold: 200,
      criticalThreshold: 500,
      metricConfig: {
        metricName: RumWebVitalMetric.Inp,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createGaugeComponent({
      title: "Cumulative Layout Shift",
      top: 2,
      left: 6,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 0.5,
      warningThreshold: 0.1,
      criticalThreshold: 0.25,
      metricConfig: {
        metricName: RumWebVitalMetric.Cls,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createGaugeComponent({
      title: "First Contentful Paint",
      top: 2,
      left: 9,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 5000,
      warningThreshold: 1800,
      criticalThreshold: 3000,
      metricConfig: {
        metricName: RumWebVitalMetric.Fcp,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Core Web Vital Trends",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 6-14: One trend per vital, plus the per-route P95 breakdown.
    createChartComponent({
      title: "Largest Contentful Paint Over Time",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Lcp,
        aggregationType: MetricsAggregationType.Avg,
        legend: "LCP",
        legendUnit: "ms",
      },
    }),
    createChartComponent({
      title: "Interaction to Next Paint Over Time",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Inp,
        aggregationType: MetricsAggregationType.Avg,
        legend: "INP",
        legendUnit: "ms",
      },
    }),
    createChartComponent({
      title: "Cumulative Layout Shift Over Time",
      chartType: DashboardChartType.Line,
      top: 9,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Cls,
        aggregationType: MetricsAggregationType.Avg,
        legend: "CLS",
      },
    }),
    createChartComponent({
      title: "First Contentful Paint Over Time",
      chartType: DashboardChartType.Line,
      top: 9,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Fcp,
        aggregationType: MetricsAggregationType.Avg,
        legend: "FCP",
        legendUnit: "ms",
      },
    }),
    createChartComponent({
      title: "Time to First Byte Over Time",
      chartType: DashboardChartType.Line,
      top: 12,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Ttfb,
        aggregationType: MetricsAggregationType.Avg,
        legend: "TTFB",
        legendUnit: "ms",
      },
    }),
    /*
     * `app.route` is the low-cardinality route PATTERN the web-vitals doc
     * tells you to record alongside each vital. A metric group-by does NOT
     * emit a presence predicate — a missing map key reads back as "" — so
     * until you record it this renders a single `app.route=(unset)` series
     * carrying the ungrouped P95, not an empty chart. That series is
     * labelled, so it reads as "no route attribution" rather than as a
     * one-route site.
     */
    createChartComponent({
      title: "Largest Contentful Paint by Route (P95)",
      chartType: DashboardChartType.Bar,
      top: 12,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: RumWebVitalMetric.Lcp,
        aggregationType: MetricsAggregationType.P95,
        legend: "P95 LCP",
        legendUnit: "ms",
        groupByAttributeKeys: ["app.route"],
      },
    }),

    /*
     * Row 15: Section header. It says "span-based" because these widgets
     * query the trace analytics endpoint, which does not read dashboard
     * variables — the toolbar pickers above narrow the metric widgets and
     * the log stream but not this section, and a header that does not say
     * so invites reading the two halves as one filtered view.
     */
    createTextComponent({
      text: "Page Loads & Browser Errors (span-based — not narrowed by the filters above)",
      top: 15,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 16-21: root browser spans. "Root" is the trace-explorer default
     * and is what excludes documentLoad's documentFetch / resourceFetch
     * children — but a fetch or XHR started outside an active span is
     * itself a root, and the documented setup installs both fetch and XHR
     * instrumentation. So the population here is document loads PLUS AJAX
     * calls PLUS any manual route-change spans, which is why these are
     * titled "requests" rather than "page loads".
     */
    createTraceChartComponent({
      title: "Page Loads & Requests",
      metric: "count",
      top: 16,
      left: 0,
      width: 6,
      height: 3,
      groupByAttribute: "rumApplicationId",
    }),
    createTraceChartComponent({
      title: "Browser Errors Over Time",
      metric: "errorCount",
      top: 16,
      left: 6,
      width: 6,
      height: 3,
      groupByAttribute: "rumApplicationId",
    }),
    createTraceChartComponent({
      title: "Page Load & Request Time (P95)",
      metric: "p95Duration",
      top: 19,
      left: 0,
      width: 6,
      height: 3,
      groupByAttribute: "rumApplicationId",
    }),
    /*
     * Only route-change spans carry `app.route` (the SPA snippet in
     * /docs/rum/browser-setup sets it on the span it creates), and a plain
     * attribute group-by compiles to `mapContains(attributes, key)` — so
     * this measures route changes, never document loads. Titled as such,
     * and empty on a site that does not emit them.
     */
    createTraceChartComponent({
      title: "Route Change Duration (Avg)",
      metric: "avgDuration",
      top: 19,
      left: 6,
      width: 6,
      height: 3,
      groupByAttribute: "app.route",
    }),

    // Row 22: Section header
    createTextComponent({
      text: "Breakdowns",
      top: 22,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 23-28: each table returns count / errorCount / p50 / p95 per
     * row, so one query answers "how much traffic, how broken, how slow"
     * per application, route, and platform. The `rumApplicationId` column
     * holds internal ids; TraceAggregationService resolves them to
     * application names before the rows leave the server.
     */
    createTraceTableComponent({
      title: "Applications",
      groupByAttribute: "rumApplicationId",
      top: 23,
      left: 0,
      width: 6,
      height: 3,
    }),
    // Route-change spans only, for the same reason as the chart above.
    createTraceTableComponent({
      title: "Top Route Changes",
      groupByAttribute: "app.route",
      top: 23,
      left: 6,
      width: 6,
      height: 3,
    }),
    /*
     * `browser.platform` is a RESOURCE attribute, stored on spans under
     * the `resource.` prefix at ingest. It is Chromium-only unless the app
     * sets it explicitly — see "Setting browser.* without the detector"
     * in /docs/rum/browser-setup.
     */
    createTraceTableComponent({
      title: "Browsers & Platforms",
      groupByAttribute: "resource.browser.platform",
      top: 26,
      left: 0,
      width: 6,
      height: 3,
    }),
    createLogStreamComponent({
      title: "Recent Browser Logs",
      top: 26,
      left: 6,
      width: 6,
      height: 3,
    }),
  ];

  /*
   * These narrow the metric widgets and the log stream; the trace widgets
   * do not read variables and carry their own group-by scoping instead
   * (the section header above says so).
   *
   * Both keys are RESOURCE attributes, which is deliberate: resource
   * attributes are stamped onto metrics, logs AND spans from the same
   * OTel Resource, so a selection means the same thing on every widget
   * that reads it. `app.route` is NOT offered here even though the metric
   * charts group by it — it is recorded on metrics and spans but never on
   * logs, so selecting a route would empty "Recent Browser Logs" and read
   * as "this route produced no logs".
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "application",
      label: "Application",
      attributeKey: "resource.service.name",
      isMultiSelect: true,
    }),
    createTelemetryAttributeVariable({
      name: "platform",
      label: "Platform",
      attributeKey: "resource.browser.platform",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 29),
  };
}

function createSloDashboardConfig(): DashboardViewConfig {
  /*
   * How this template is built, and why:
   *
   * - It opens on the FLEET, so it is useful the moment it is created.
   *   Everything above the "Selected SLO" header queries immediately with no
   *   configuration: the SLO List reads every active objective's current
   *   state from Postgres, and the Error Budget & Burn Rate band reads the
   *   `oneuptime.slo.*` series the evaluation worker posts for every SLO
   *   (SloMetricUtil), fanned out one line per objective by the bare
   *   `sloName` attribute those series carry. SLOs at risk or out of budget
   *   are counted in the list's own status strip, because a metric
   *   aggregation can total a series but cannot count objectives by state.
   *
   * - ONE toolbar variable scopes the whole board. "SLO" is a Telemetry
   *   Attribute variable on that same bare `sloName` key (no `resource.`
   *   prefix — the worker, not an OTel collector, writes it). Left on "All"
   *   the dashboard is the fleet. Pick an objective and:
   *     - the metric widgets narrow to its series
   *       (DashboardVariableInterpolation),
   *     - the SLO List narrows to its row, because `sloName` maps to the
   *       SLO's `name` column (SLO_LIST_ATTRIBUTE_TO_COLUMN), and
   *     - the Selected SLO widgets resolve it by name
   *       (serviceLevelObjectiveVariableId, Common/Utils/Dashboard/SloWidgetSource).
   *   It is single-select because those widgets can show only ONE objective:
   *   a multi-select pick of several would leave six widgets asking for a
   *   single pick while the charts above compared. It ships no default,
   *   because a template cannot know a project's SLO names.
   *
   * - The picker's options are the `sloName` values posted in the last day,
   *   not a read of the SLO table. That is the trade-off of using a Telemetry
   *   Attribute variable, and it is deliberate: it is the one variable type
   *   that scopes metric widgets, the SLO List and the Selected SLO widgets
   *   alike, and that the public dashboard route resolves for anonymous
   *   viewers. So every SLO the worker evaluates must post a point, including
   *   the ones it can only guard — Paused, Misconfigured and not yet measured
   *   (SloMetricUtil.saveSloGuardMetrics writes their target) — or they would
   *   be listed below and unpickable here. What still leaves the picker is
   *   what the worker does not evaluate at all: a disabled or archived SLO
   *   drops out about a day after its last point, and a brand-new SLO appears
   *   after its first evaluation tick.
   *
   * - The picker offers NAMES, because a list of ids would be unreadable, and
   *   names are not unique. The fleet charts therefore group by name AND id
   *   (SLO_TEMPLATE_CHART_GROUP_BY_KEYS), so two same-named objectives stay
   *   two lines. Picking a shared name narrows the charts to both lines, the
   *   SLO List to both rows and the tiles to the worse of the two, while the
   *   Selected SLO widgets refuse to guess and say the name is ambiguous.
   *
   * - The Selected SLO widgets are the only ones that wait for a pick, and
   *   they ask for it in terms of the toolbar ("Choose an SLO in the toolbar
   *   to see it here") — the one control that works in the view mode a new
   *   dashboard opens in — so no SLO id is baked in and no instruction row
   *   is needed. They carry what the metric series cannot:
   *     - the objective's CURRENT state with its status pill and target
   *       (the tiles read the SLO row, not an aggregate over the window), and
   *     - SloHistory's 400-day series with the SLI target drawn as a
   *       reference line, where `oneuptime.slo.*` keeps only the monitor
   *       metric retention (30 days by default).
   *   The tiles therefore do NOT follow the dashboard time picker; the
   *   history charts and the whole Error Budget & Burn Rate band do.
   *
   * - The budget and burn-rate tiles aggregate with Min and Max rather than each
   *   series' own Avg (SloMetricTypeUtil.getAggregationType), because they
   *   must read truthfully in BOTH states of the toolbar. Across the fleet an
   *   average of several objectives' budgets is nobody's budget, while the
   *   LOWEST budget and the PEAK burn rate are the numbers someone acts on;
   *   with one SLO picked they become that objective's low point and peak
   *   over the window. The charts keep each series' own aggregation.
   *
   * - The SLI is not charted fleet-wide. Objectives run at different targets
   *   (a 95% and a 99.99% objective on one axis read as a flat line and a
   *   dot), so the SLI is shown per objective, against its own target, in
   *   the Selected SLO section. Budget remaining and burn rate are already
   *   normalised to each objective, which is what makes them comparable.
   *
   * - Deliberately NOT here: project-wide incident, alert and monitor lists,
   *   and monitor uptime / latency series. None of them can be narrowed to an
   *   objective — the lists have no SLO filter and ignore telemetry
   *   variables, and monitor series carry `monitorName`, never `sloName` — so
   *   beside an SLO they read as that SLO's incidents and monitors while
   *   showing the whole project's. The SLO's own Incidents, Alerts and
   *   Monitors pages are the scoped views of those.
   *
   * - Archived SLOs appear nowhere. They are not evaluated, so they post no
   *   new `oneuptime.slo.*` points (and leave the SLO picker as their last
   *   points age out); the SLO List excludes them; and a Selected SLO widget
   *   will not resolve a name to one.
   *
   * - Disabled SLOs are not evaluated either, but they are still the
   *   project's objectives, so the SLO List keeps them: marked Disabled
   *   rather than showing the status they were frozen at, counted apart in
   *   its status strip, and ordered after every enabled objective so a frozen
   *   overspent budget never tops the list (SloListWidgetFormat). Like
   *   archived ones, they leave the picker as their last points age out.
   */
  const sloVariable: DashboardVariable = createTelemetryAttributeVariable({
    name: "slo",
    label: "SLO",
    attributeKey: SLO_METRIC_SLO_NAME_ATTRIBUTE,
    isMultiSelect: false,
  });

  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "SLO Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 1-5: every active objective — status, SLI against its target, an
     * error-budget bar and the burn rate — enabled first, least budget first,
     * so the objectives in trouble lead and a capped list drops disabled ones
     * and then the healthiest.
     * Full width because each row carries five columns and the budget bar
     * has to read as a bar.
     *
     * No section heading above it: like the Monitor and Kubernetes templates,
     * the board opens on its headline band directly under the title. The
     * list card already carries its own title, so a heading here would stack
     * three titles on one card.
     */
    createSloListComponent({
      title: "Service Level Objectives",
      top: 1,
      left: 0,
      width: 12,
      height: 5,
      maxRows: SLO_LIST_DEFAULT_MAX_ROWS,
    }),

    /*
     * Row 6: Section header. Named for both halves of the band — burn rate is
     * how fast the budget is being spent, but a heading that said only
     * "Error Budget" would sit over two burn-rate widgets.
     */
    createTextComponent({
      text: "Error Budget & Burn Rate",
      top: 6,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 7: the worst case across whatever the toolbar selects — the least
     * budget left, as a share and as time, and the fastest it is being spent.
     * Units come from each series' MetricType row (%, seconds scaled to
     * minutes/hours, x), so the titles carry none. Trend colours are set
     * explicitly: the name heuristic cannot know that more budget is good.
     */
    createValueComponent({
      title: "Lowest Error Budget Remaining",
      top: 7,
      left: 0,
      width: 4,
      metricConfig: {
        metricName: SloMetricType.ErrorBudgetRemainingPercent,
        aggregationType: MetricsAggregationType.Min,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Least Error Budget Time Left",
      top: 7,
      left: 4,
      width: 4,
      metricConfig: {
        metricName: SloMetricType.ErrorBudgetRemainingSeconds,
        aggregationType: MetricsAggregationType.Min,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Peak Burn Rate",
      top: 7,
      left: 8,
      width: 4,
      metricConfig: {
        metricName: SloMetricType.BurnRate,
        aggregationType: MetricsAggregationType.Max,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    /*
     * Rows 8-11: the same two normalised numbers over the dashboard's time
     * range, one line per objective. Grouped by `sloName` AND `sloId`
     * (SLO_TEMPLATE_CHART_GROUP_BY_KEYS): names are not unique within a
     * project, and grouped by name alone two objectives sharing one would be
     * drawn as a single line — the average of both budgets, the peak of both
     * burn rates — under one legend entry, hiding the one in trouble. The name
     * leads, so the legend still reads by name, and it is the same key the
     * toolbar variable binds to, so a pick leaves that objective's line (or
     * both same-named lines, told apart by id). Aggregation, legend and unit
     * all come from SloMetricTypeUtil — the table the worker registers each
     * series' MetricType row from — so the chart cannot label a series
     * differently from the catalog.
     */
    createChartComponent({
      title: "Error Budget Remaining by SLO",
      chartType: DashboardChartType.Line,
      top: 8,
      left: 0,
      width: 6,
      height: 4,
      metricConfig: {
        metricName: SloMetricType.ErrorBudgetRemainingPercent,
        aggregationType: SloMetricTypeUtil.getAggregationType(
          SloMetricType.ErrorBudgetRemainingPercent,
        ),
        legend: SloMetricTypeUtil.getLegend(
          SloMetricType.ErrorBudgetRemainingPercent,
        ),
        legendUnit: SloMetricTypeUtil.getLegendUnit(
          SloMetricType.ErrorBudgetRemainingPercent,
        ),
        groupByAttributeKeys: [...SLO_TEMPLATE_CHART_GROUP_BY_KEYS],
      },
    }),
    createChartComponent({
      title: "Burn Rate by SLO",
      chartType: DashboardChartType.Line,
      top: 8,
      left: 6,
      width: 6,
      height: 4,
      metricConfig: {
        metricName: SloMetricType.BurnRate,
        aggregationType: SloMetricTypeUtil.getAggregationType(
          SloMetricType.BurnRate,
        ),
        legend: SloMetricTypeUtil.getLegend(SloMetricType.BurnRate),
        legendUnit: SloMetricTypeUtil.getLegendUnit(SloMetricType.BurnRate),
        groupByAttributeKeys: [...SLO_TEMPLATE_CHART_GROUP_BY_KEYS],
      },
    }),

    // Row 12: Section header
    createTextComponent({
      text: "Selected SLO",
      top: 12,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 13-15: the picked objective's CURRENT numbers, in the order an SLO
     * review reads them — where the service is (SLI, with its target), how
     * much room is left (budget, with time remaining or over budget), and
     * how fast the room is disappearing (burn rate). Each tile carries the
     * objective's status pill.
     */
    createSloComponent({
      title: "SLI",
      sloMetric: SloWidgetMetric.Sli,
      displayType: SloWidgetDisplayType.Tile,
      followVariableId: sloVariable.id,
      top: 13,
      left: 0,
      width: 4,
      height: 3,
    }),
    createSloComponent({
      title: "Error Budget Remaining",
      sloMetric: SloWidgetMetric.ErrorBudgetRemaining,
      displayType: SloWidgetDisplayType.Tile,
      followVariableId: sloVariable.id,
      top: 13,
      left: 4,
      width: 4,
      height: 3,
    }),
    createSloComponent({
      title: "Burn Rate",
      sloMetric: SloWidgetMetric.BurnRate,
      displayType: SloWidgetDisplayType.Tile,
      followVariableId: sloVariable.id,
      top: 13,
      left: 8,
      width: 4,
      height: 3,
    }),

    /*
     * Rows 16-19: each tile's history directly beneath it, from SloHistory
     * (400 days), so a column reads as "now, and how it got here". The SLI
     * chart draws the objective's target as a reference line. Titled
     * "History" rather than "Over Time" because the renderer leads a picked
     * objective's title with its name, and a four-unit column has no room for
     * both.
     */
    createSloComponent({
      title: "SLI History",
      sloMetric: SloWidgetMetric.Sli,
      displayType: SloWidgetDisplayType.Chart,
      followVariableId: sloVariable.id,
      top: 16,
      left: 0,
      width: 4,
      height: 4,
    }),
    createSloComponent({
      title: "Error Budget History",
      sloMetric: SloWidgetMetric.ErrorBudgetRemaining,
      displayType: SloWidgetDisplayType.Chart,
      followVariableId: sloVariable.id,
      top: 16,
      left: 4,
      width: 4,
      height: 4,
    }),
    createSloComponent({
      title: "Burn Rate History",
      sloMetric: SloWidgetMetric.BurnRate,
      displayType: SloWidgetDisplayType.Chart,
      followVariableId: sloVariable.id,
      top: 16,
      left: 8,
      width: 4,
      height: 4,
    }),
  ];

  const variables: Array<DashboardVariable> = [sloVariable];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 20),
  };
}

function createHostDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - Per-host charts fan out via
   *   `groupByAttributeKeys: ["resource.host.name"]` so a single chart
   *   renders one series per host: a resource attribute is stored under
   *   its `resource.` key, and grouping by a bare `host.name`, which no
   *   row carries, drew every host as one line. The OTel host
   *   receiver emits `system.cpu.utilization` as a [0, 1] ratio, which
   *   Value/Gauge widgets auto-scale to percent at render time (see
   *   splitFormattedValue / isFractionScale).
   *
   * - The Value widget for "Avg Memory" uses `system.memory.usage`
   *   (bytes) and is auto-formatted to MB/GB by ValueFormatter, since
   *   `system.memory.utilization` is not always emitted by default OTel
   *   host metrics.
   *
   * - Disk and Network I/O charts set `transformAsRate: true` so the
   *   cumulative byte counters render as per-second rates rather than
   *   bytes-since-boot. The matching Value tiles in row 1 keep the
   *   unrated Sum so users see an absolute byte figure over the window.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Hosts Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: Key host metrics
    createValueComponent({
      title: "Avg CPU",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemCpuUtilization,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Avg Memory",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemMemoryUsage,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Disk I/O",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemDiskIo,
        aggregationType: MetricsAggregationType.Sum,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Network I/O",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemNetworkIo,
        aggregationType: MetricsAggregationType.Sum,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),

    // Row 2-4: Per-host CPU and Memory charts
    createChartComponent({
      title: "CPU Utilization by Host",
      chartType: DashboardChartType.Line,
      top: 2,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemCpuUtilization,
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: ["resource.host.name"],
      },
    }),
    createChartComponent({
      title: "Memory Usage by Host",
      chartType: DashboardChartType.Line,
      top: 2,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemMemoryUsage,
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: ["resource.host.name"],
      },
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Hosts",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 6-9: Live host inventory. The widget reads the Postgres host
     * snapshot, so the header shows the true current count and rows
     * link to per-host detail pages.
     */
    createHostListComponent({
      title: "All Hosts",
      top: 6,
      left: 0,
      width: 12,
      height: 4,
      maxRows: 25,
      // Disconnected hosts on top.
      sort: WORST_STATUS_FIRST,
    }),

    // Row 10: Section header
    createTextComponent({
      text: "Resource Health",
      top: 10,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 11-13: CPU gauge (auto-scaled from [0,1] ratio to percent),
     * alongside the filesystem-usage chart so capacity pressure is
     * visible per host.
     */
    createGaugeComponent({
      title: "Avg CPU Utilization",
      top: 11,
      left: 0,
      width: 4,
      height: 3,
      minValue: 0,
      maxValue: 100,
      warningThreshold: 70,
      criticalThreshold: 90,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemCpuUtilization,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createChartComponent({
      title: "Filesystem Usage by Host",
      chartType: DashboardChartType.Line,
      top: 11,
      left: 4,
      width: 8,
      height: 3,
      metricConfig: {
        metricName: "system.filesystem.usage",
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: ["resource.host.name"],
      },
    }),

    // Row 14: Section header
    createTextComponent({
      text: "I/O Activity",
      top: 14,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 15-17: Disk and network I/O rates per host
    createChartComponent({
      title: "Disk I/O by Host",
      chartType: DashboardChartType.Line,
      top: 15,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemDiskIo,
        aggregationType: MetricsAggregationType.Sum,
        groupByAttributeKeys: ["resource.host.name"],
        transformAsRate: true,
      },
    }),
    createChartComponent({
      title: "Network I/O by Host",
      chartType: DashboardChartType.Line,
      top: 15,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MetricDashboardMetricType.SystemNetworkIo,
        aggregationType: MetricsAggregationType.Sum,
        groupByAttributeKeys: ["resource.host.name"],
        transformAsRate: true,
      },
    }),

    // Row 18: Section header
    createTextComponent({
      text: "Processes & Logs",
      top: 18,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 19-21: Process count chart and recent logs
    createChartComponent({
      title: "Process Count by Host",
      chartType: DashboardChartType.Line,
      top: 19,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "system.processes.count",
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: ["resource.host.name"],
      },
    }),
    createLogStreamComponent({
      title: "Recent Logs",
      top: 19,
      left: 6,
      width: 6,
      height: 3,
    }),
  ];

  /*
   * Per-host scoping: the variable defaults to multi-select because the
   * dashboard's by-host charts already split rendering per host; the
   * selector lets users narrow to a subset (e.g. just two prod hosts)
   * without losing the per-host breakdown.
   *
   * It names its kind (DashboardResourceScope.Host): every widget reads a
   * host's own telemetry only, picked or not - never a Kubernetes node's
   * system.* metrics, which the tiles used to average in, nor a Docker
   * host's or a pod's - and the picker offers hosts' names only (issues
   * #11257, #11258).
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "host",
      label: "Host",
      attributeKey: "resource.host.name",
      isMultiSelect: true,
      resourceScope: DashboardResourceScope.Host,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 22),
  };
}

/*
 * The services a domain controller cannot do without that only it runs, or a
 * server with the DNS or DFS role: the directory, its DNS, the copying of
 * SYSVOL, Kerberos and the web services that PowerShell asks. Netlogon and
 * W32Time matter as much but run on every Windows host, so a table of them
 * would list the whole fleet: Windows Service Stopped tells of those.
 */
const DOMAIN_CONTROLLER_SERVICES: Array<string> = [
  "NTDS",
  "DNS",
  "DFSR",
  "Kdc",
  "ADWS",
];

function createActiveDirectoryDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - The numbers are those that the default collector config of a Windows
   *   host reads from the counters of its directory service
   *   (WINDOWS_DIRECTORY_COUNTERS): a host without a directory has none, so
   *   the board shows domain controllers alone without asking which hosts
   *   are.
   *
   * - A service's state is Windows' own number: 4 is running and 1 is
   *   stopped, so what is not running stands on top, in red.
   *
   * - The log lines are those of the three logs that only the directory, the
   *   copying of SYSVOL and the DNS server write, which the default sends
   *   from warnings up.
   *
   * - A security event is of the project, not of a host: the Host variable
   *   does not narrow the last list.
   */
  const byController: Array<string> = ["resource.host.name"];

  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Active Directory Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: The directory at a glance
    createValueComponent({
      title: "Avg LDAP Sessions",
      top: 1,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: "active_directory.ds.ldap.client.session.count",
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createValueComponent({
      title: "Avg LDAP Binds",
      top: 1,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: "active_directory.ds.ldap.bind.rate",
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createValueComponent({
      title: "Avg LDAP Searches",
      top: 1,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: "active_directory.ds.ldap.search.rate",
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createValueComponent({
      title: "Max Pending Replication",
      top: 1,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: "active_directory.ds.replication.operation.pending",
        aggregationType: MetricsAggregationType.Max,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Row 2: Section header
    createTextComponent({
      text: "Services & Replication",
      top: 2,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 3-6: The state of each service, and what waits to be copied
    createGroupedTableComponent({
      title: "Domain Controller Services",
      top: 3,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 100,
      sort: "col:state:asc",
      columns: [
        {
          id: "state",
          variable: "a",
          header: "State (4 is running)",
          kind: TableColumnKind.Metric,
          metricName: "windows.service.status",
          aggregation: MetricsAggregationType.Max,
          decimals: 0,
          thresholds: {
            critical: 3,
            direction: TableThresholdDirection.LowerIsWorse,
          },
        },
      ],
      groupByAttributes: [
        { key: "resource.host.name", header: "Host" },
        { key: "name", header: "Service" },
      ],
      // Patterns, as Windows does not tell cases apart in a service's name.
      attributeFilters: { name: new Wildcard(DOMAIN_CONTROLLER_SERVICES) },
    }),
    createChartComponent({
      title: "Pending Replication Operations by Host",
      chartType: DashboardChartType.Line,
      top: 3,
      left: 6,
      width: 6,
      height: 4,
      metricConfig: {
        metricName: "active_directory.ds.replication.operation.pending",
        aggregationType: MetricsAggregationType.Max,
        groupByAttributeKeys: byController,
      },
    }),

    // Row 7: Section header
    createTextComponent({
      text: "LDAP",
      top: 7,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 8-10: Who is connected, and how long a sign-in takes
    createChartComponent({
      title: "LDAP Sessions by Host",
      chartType: DashboardChartType.Line,
      top: 8,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "active_directory.ds.ldap.client.session.count",
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: byController,
      },
    }),
    createChartComponent({
      title: "LDAP Bind Time by Host",
      chartType: DashboardChartType.Line,
      top: 8,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "active_directory.ds.ldap.bind.last_successful.time",
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: byController,
      },
    }),

    // Row 11-13: What the directory is asked
    createChartComponent({
      title: "LDAP Binds by Host",
      chartType: DashboardChartType.Line,
      top: 11,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "active_directory.ds.ldap.bind.rate",
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: byController,
      },
    }),
    createChartComponent({
      title: "LDAP Searches by Host",
      chartType: DashboardChartType.Line,
      top: 11,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "active_directory.ds.ldap.search.rate",
        aggregationType: MetricsAggregationType.Avg,
        groupByAttributeKeys: byController,
      },
    }),

    // Row 14: Section header
    createTextComponent({
      text: "Logs & Security Events",
      top: 14,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 15-18: What the controllers report, and who changed what
    createLogStreamComponent({
      title: "Directory, Replication and DNS Warnings and Errors",
      top: 15,
      left: 0,
      width: 6,
      height: 4,
      attributeFilterQuery:
        '@winlog.channel:("Directory Service" OR "DFS Replication" OR "DNS Server")',
    }),
    createSecurityEventsListComponent({
      title: "Account, Group and Policy Changes",
      top: 15,
      left: 6,
      width: 6,
      height: 4,
      classNames: ["Account Change", "Group Management", "Entity Management"],
    }),
  ];

  // Hosts' own telemetry alone, as on the Hosts template.
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "host",
      label: "Host",
      attributeKey: "resource.host.name",
      isMultiSelect: true,
      resourceScope: DashboardResourceScope.Host,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 19),
  };
}

function createProxmoxDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - Node / guest counts come from the Postgres inventory list widgets,
   *   never from Sum-of-gauge Value widgets — pve_up re-emits 1 on every
   *   scrape, so summing it across the dashboard window multiplies
   *   (resources x scrapes), the exact failure the Kubernetes template
   *   documents. The list-widget headers show the true current counts.
   *
   * - Template metric widgets cannot filter on datapoint attributes, so
   *   the CPU / memory charts average across every PVE object that
   *   reports the metric (nodes AND guests — pve-exporter emits
   *   pve_cpu_usage_ratio / pve_memory_usage_bytes for both scopes).
   *   That is a useful temperature signal for a wall dashboard; the
   *   per-scope, capacity-weighted versions live on the cluster
   *   Overview page.
   *
   * - pve_network_*_bytes are cumulative counters, so the throughput
   *   charts use transformAsRate.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Proxmox Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Live inventory from the Postgres snapshot
    createProxmoxNodeListComponent({
      title: "Nodes",
      top: 1,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 25,
      // Offline nodes on top.
      sort: WORST_STATUS_FIRST,
    }),
    createProxmoxGuestListComponent({
      title: "Guests",
      top: 1,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 25,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Resource Usage",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 6-8: CPU and memory trends
    createChartComponent({
      title: "CPU Usage Ratio (avg across nodes & guests)",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "pve_cpu_usage_ratio",
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU ratio",
      },
    }),
    createChartComponent({
      title: "Memory Usage (avg across nodes & guests)",
      chartType: DashboardChartType.Area,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "pve_memory_usage_bytes",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Memory used",
      },
    }),

    // Rows 9-11: Network throughput (cumulative counters -> rate)
    createChartComponent({
      title: "Network Receive Throughput",
      chartType: DashboardChartType.Area,
      top: 9,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "pve_network_receive_bytes",
        aggregationType: MetricsAggregationType.Sum,
        legend: "RX bytes/sec",
        transformAsRate: true,
      },
    }),
    createChartComponent({
      title: "Network Transmit Throughput",
      chartType: DashboardChartType.Area,
      top: 9,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "pve_network_transmit_bytes",
        aggregationType: MetricsAggregationType.Sum,
        legend: "TX bytes/sec",
        transformAsRate: true,
      },
    }),

    // Rows 12-14: Logs
    createLogStreamComponent({
      title: "Cluster Logs",
      top: 12,
      left: 0,
      width: 12,
      height: 3,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "cluster",
      label: "Cluster",
      attributeKey: "resource.proxmox.cluster.name",
      resourceScope: DashboardResourceScope.ProxmoxCluster,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 15),
  };
}

function createOpenStackDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - What OpenStack's own lists say, as the Overview reads it: each service's API, then
   *   its workers, then what has been promised. Nova and Placement report what is
   *   promised to instances, so a chart here says "allocated" and never CPU or usage.
   *
   * - Nothing is a Sum. The exporter repeats every gauge on every scrape, so a sum across
   *   the window multiplies by how many scrapes it held, the failure the audit found in
   *   other templates. An API or a worker reads its Min, because one down in a window is
   *   the signal and an average would hide it; what can run out reads its Max, or its Min
   *   for what is left.
   *
   * - openstack-exporter's identity is in DATAPOINT labels (hostname, service, name), so
   *   these group by them directly. Only the cloud is a resource attribute. The region is
   *   stamped by the agent as a datapoint label too.
   */
  const apiTile: (data: {
    title: string;
    left: number;
    metricName: string;
  }) => DashboardBaseComponent = (data: {
    title: string;
    left: number;
    metricName: string;
  }): DashboardBaseComponent => {
    return createValueComponent({
      title: data.title,
      top: 2,
      left: data.left,
      width: 2,
      metricConfig: {
        metricName: data.metricName,
        aggregationType: MetricsAggregationType.Min,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    });
  };

  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "OpenStack Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 1: Section header
    createTextComponent({
      text: "Control plane (1 means up)",
      top: 1,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 2: Each API, in the order Keystone's catalog reads
    apiTile({
      title: "Identity API",
      left: 0,
      metricName: "openstack_identity_up",
    }),
    apiTile({
      title: "Compute API",
      left: 2,
      metricName: "openstack_nova_up",
    }),
    apiTile({
      title: "Placement API",
      left: 4,
      metricName: "openstack_placement_up",
    }),
    apiTile({
      title: "Network API",
      left: 6,
      metricName: "openstack_neutron_up",
    }),
    apiTile({
      title: "Block Storage API",
      left: 8,
      metricName: "openstack_cinder_up",
    }),
    apiTile({
      title: "Image API",
      left: 10,
      metricName: "openstack_glance_up",
    }),

    // Rows 3-5: Each kind of worker, down if any one of its kind is
    createChartComponent({
      title: "Nova Services (lowest per binary)",
      chartType: DashboardChartType.Line,
      top: 3,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "openstack_nova_agent_state",
        aggregationType: MetricsAggregationType.Min,
        legend: "Up",
        groupByAttributeKeys: ["service"],
      },
    }),
    createChartComponent({
      title: "Neutron Agents (lowest per binary)",
      chartType: DashboardChartType.Line,
      top: 3,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "openstack_neutron_agent_state",
        aggregationType: MetricsAggregationType.Min,
        legend: "Up",
        groupByAttributeKeys: ["service"],
      },
    }),

    // Rows 6-8: Cinder's workers, and what collecting each service costs
    createChartComponent({
      title: "Cinder Services (lowest per binary)",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "openstack_cinder_agent_state",
        aggregationType: MetricsAggregationType.Min,
        legend: "Up",
        groupByAttributeKeys: ["service"],
      },
    }),
    createChartComponent({
      title: "Collection Time (longest per service)",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "scrape_duration_seconds",
        aggregationType: MetricsAggregationType.Max,
        legend: "Seconds",
        legendUnit: "s",
        groupByAttributeKeys: ["openstack_service"],
      },
    }),

    // Row 9: Section header
    createTextComponent({
      text: "Capacity (what is promised, not how busy it is)",
      top: 9,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 10-12: What Placement has promised out of each hypervisor
    createChartComponent({
      title: "vCPUs Allocated (per hypervisor)",
      chartType: DashboardChartType.Line,
      top: 10,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "openstack_placement_resource_usage",
        aggregationType: MetricsAggregationType.Max,
        attributes: { resourcetype: "VCPU" },
        legend: "vCPUs",
        groupByAttributeKeys: ["hostname"],
      },
    }),
    createChartComponent({
      title: "Memory Allocated (per hypervisor)",
      chartType: DashboardChartType.Line,
      top: 10,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "openstack_placement_resource_usage",
        aggregationType: MetricsAggregationType.Max,
        attributes: { resourcetype: "MEMORY_MB" },
        legend: "Memory",
        legendUnit: "MiB",
        groupByAttributeKeys: ["hostname"],
      },
    }),

    // Rows 13-15: What is left in each pool, and how many instances each host holds
    createChartComponent({
      title: "Storage Pool Free (per pool)",
      chartType: DashboardChartType.Area,
      top: 13,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "openstack_cinder_pool_capacity_free_gb",
        aggregationType: MetricsAggregationType.Min,
        legend: "Free",
        legendUnit: "GiB",
        groupByAttributeKeys: ["name"],
      },
    }),
    createChartComponent({
      title: "Running Instances (per hypervisor)",
      chartType: DashboardChartType.Line,
      top: 13,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "openstack_nova_running_vms",
        aggregationType: MetricsAggregationType.Max,
        legend: "Instances",
        groupByAttributeKeys: ["hostname"],
      },
    }),

    // Rows 16-18: Logs
    createLogStreamComponent({
      title: "OpenStack Logs",
      top: 16,
      left: 0,
      width: 12,
      height: 3,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "cloud",
      label: "Cloud",
      attributeKey: "resource.openstack.cloud.name",
      resourceScope: DashboardResourceScope.OpenStackCloud,
    }),
    createTelemetryAttributeVariable({
      name: "region",
      label: "Region",
      attributeKey: "openstack.region.name",
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 19),
  };
}

function createVMwareDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - Host / VM counts come from the Postgres inventory list widgets
   *   (VMwareResource), never from Sum-of-gauge Value widgets. The
   *   vcenter receiver's count metrics (vcenter.datacenter.host.count,
   *   vcenter.cluster.vm.count, ...) fan out over status x power_state
   *   attributes and re-emit every scrape, so summing them across the
   *   dashboard window multiplies (buckets x scrapes) — the same failure
   *   the Kubernetes / Proxmox templates document — and template metric
   *   widgets cannot filter on datapoint attributes to pick one bucket.
   *   The list-widget headers show the true current counts; the VM list
   *   hides templates so its header counts real virtual machines.
   *
   * - Every metric here is a per-object gauge the receiver already
   *   reports in its final unit (utilization in %, readiness in %,
   *   throughput in KiBy/s, ballooned memory in MiBy), so Avg is the
   *   right aggregation for the temperature tiles and trend charts and
   *   nothing needs transformAsRate.
   *
   * - Ballooned memory is charted with Max rather than Avg: one VM under
   *   balloon pressure is the signal, and averaging it across a fleet of
   *   healthy VMs would hide it.
   *
   * - Host charts fan out via groupByAttributeKeys on the resource's own
   *   identity attribute so one line per ESXi host is drawn; identity for
   *   vcenter metrics lives in RESOURCE attributes, hence the `resource.`
   *   prefix (same convention as the vCenter variable below).
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "VMware Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Live inventory from the Postgres snapshot
    createVMwareHostListComponent({
      title: "Hosts",
      top: 1,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 25,
    }),
    createVMwareVirtualMachineListComponent({
      title: "Virtual Machines",
      top: 1,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 25,
      templateFilter: "exclude",
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Utilization",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Row 6: Fleet-wide temperature tiles. All four are percentages the
     * receiver reports directly, and all are "higher = worse".
     */
    createValueComponent({
      title: "Host CPU (avg %)",
      top: 6,
      left: 0,
      width: 3,
      metricConfig: {
        metricName: "vcenter.host.cpu.utilization",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Host Memory (avg %)",
      top: 6,
      left: 3,
      width: 3,
      metricConfig: {
        metricName: "vcenter.host.memory.utilization",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Datastore Used (avg %)",
      top: 6,
      left: 6,
      width: 3,
      metricConfig: {
        metricName: "vcenter.datastore.disk.utilization",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "VM CPU Ready (avg %)",
      top: 6,
      left: 9,
      width: 3,
      metricConfig: {
        metricName: "vcenter.vm.cpu.readiness",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),

    // Rows 7-9: Per-host CPU and memory trends
    createChartComponent({
      title: "Host CPU Utilization",
      chartType: DashboardChartType.Line,
      top: 7,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "vcenter.host.cpu.utilization",
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU %",
        legendUnit: "%",
        groupByAttributeKeys: ["resource.vcenter.host.name"],
      },
    }),
    createChartComponent({
      title: "Host Memory Utilization",
      chartType: DashboardChartType.Line,
      top: 7,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "vcenter.host.memory.utilization",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Memory %",
        legendUnit: "%",
        groupByAttributeKeys: ["resource.vcenter.host.name"],
      },
    }),

    // Row 10: Section header
    createTextComponent({
      text: "Capacity & Contention",
      top: 10,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 11-13: Datastore capacity and VM CPU contention
    createChartComponent({
      title: "Datastore Utilization",
      chartType: DashboardChartType.Line,
      top: 11,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "vcenter.datastore.disk.utilization",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Used %",
        legendUnit: "%",
        groupByAttributeKeys: ["resource.vcenter.datastore.name"],
      },
    }),
    createChartComponent({
      title: "VM CPU Ready (avg across VMs)",
      chartType: DashboardChartType.Line,
      top: 11,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "vcenter.vm.cpu.readiness",
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU ready %",
        legendUnit: "%",
      },
    }),

    // Rows 14-16: Memory pressure and host network throughput
    createChartComponent({
      title: "VM Memory Ballooned (max per VM)",
      chartType: DashboardChartType.Area,
      top: 14,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "vcenter.vm.memory.ballooned",
        aggregationType: MetricsAggregationType.Max,
        legend: "Ballooned MiB",
        legendUnit: "MiB",
      },
    }),
    createChartComponent({
      title: "Host Network Throughput (avg per host)",
      chartType: DashboardChartType.Area,
      top: 14,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "vcenter.host.network.throughput",
        aggregationType: MetricsAggregationType.Avg,
        legend: "KiB/s",
        legendUnit: "KiB/s",
        groupByAttributeKeys: ["resource.vcenter.host.name"],
      },
    }),

    // Rows 17-19: Logs (ESXi syslog forwarded through the agent's syslog receiver)
    createLogStreamComponent({
      title: "vCenter Logs",
      top: 17,
      left: 0,
      width: 12,
      height: 3,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "vcenter",
      label: "vCenter",
      attributeKey: "resource.vmware.vcenter.name",
      resourceScope: DashboardResourceScope.VMwareVCenter,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 20),
  };
}

function createXcpNgDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - Host / VM counts come from the Postgres inventory list widgets
   *   (XcpNgResource), never from Sum-of-gauge Value widgets: Xen
   *   Orchestra's status series (xcp_host_status, xcp_vm_status) re-emit 1
   *   on every scrape, so summing them across the dashboard window
   *   multiplies (objects x scrapes), the failure the Kubernetes / Proxmox
   *   templates document. The list-widget headers show the true current
   *   counts; the VM list leaves the control domains (dom0) out.
   *
   * - Xen Orchestra already turns XAPI's readings into their final unit:
   *   CPU as a 0 to 1 ratio, memory and storage in bytes, and network in
   *   bytes per second. The network series are typed counters but carry
   *   per-second rates (XCP_NG_RATE_TYPED_AS_COUNTER_SERIES), which the
   *   agent stores as gauges, so nothing here needs transformAsRate - a
   *   rate taken of a rate would chart nonsense.
   *
   * - Host charts fan out per host on Xen Orchestra's `host_name` label,
   *   and the storage chart per storage repository on `sr_name`, both
   *   datapoint attributes. The network charts average each interface
   *   (PIF): a sum would add up every scrape in an interval too.
   *
   * - The XCP-ng Agent reads metrics only, so there is no logs widget.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "XCP-ng Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Live inventory from the Postgres snapshot
    createXcpNgHostListComponent({
      title: "Hosts",
      top: 1,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 25,
      // Hosts that are not running, then disabled ones, on top.
      sort: WORST_STATUS_FIRST,
    }),
    createXcpNgVmListComponent({
      title: "VMs",
      top: 1,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 25,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Resource Usage",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 6-8: Host CPU and memory, one line per host
    createChartComponent({
      title: "Host CPU Usage",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "xcp_host_cpu_average",
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU ratio",
        groupByAttributeKeys: ["host_name"],
      },
    }),
    createChartComponent({
      title: "Host Memory Free",
      chartType: DashboardChartType.Area,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "xcp_host_memory_free_bytes",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Free memory",
        legendUnit: "bytes",
        groupByAttributeKeys: ["host_name"],
      },
    }),

    // Rows 9-11: VM CPU and storage repository usage
    createChartComponent({
      title: "VM CPU Usage (avg across VMs)",
      chartType: DashboardChartType.Line,
      top: 9,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "xcp_vm_cpu_usage",
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU ratio",
      },
    }),
    createChartComponent({
      title: "Storage Repository Used",
      chartType: DashboardChartType.Line,
      top: 9,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "xcp_sr_physical_usage_bytes",
        aggregationType: MetricsAggregationType.Max,
        legend: "Used",
        legendUnit: "bytes",
        groupByAttributeKeys: ["sr_name"],
      },
    }),

    // Rows 12-14: Host network throughput (rates already, per interface)
    createChartComponent({
      title: "Host Network Receive (avg per interface)",
      chartType: DashboardChartType.Area,
      top: 12,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "xcp_host_network_receive_bytes_total",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Received",
        legendUnit: "bytes/s",
      },
    }),
    createChartComponent({
      title: "Host Network Transmit (avg per interface)",
      chartType: DashboardChartType.Area,
      top: 12,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "xcp_host_network_transmit_bytes_total",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Sent",
        legendUnit: "bytes/s",
      },
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "pool",
      label: "XCP-ng Pool",
      attributeKey: "resource.xcp_ng.pool.name",
      resourceScope: DashboardResourceScope.XcpNgPool,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 15),
  };
}

function createDockerSwarmDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - Node / service counts come from the Postgres inventory list widgets
   *   (DockerSwarmResource), never from Sum-of-gauge Value widgets — the
   *   same multiply-by-scrapes failure the Kubernetes/Proxmox templates
   *   document. The list-widget headers show the true current counts.
   *
   * - The only metrics that actually arrive are the docker_stats
   *   receiver's per-container metrics (container.cpu.utilization,
   *   container.memory.usage.total, container.pids.count, …). There are
   *   NO docker_swarm_* / pve_* metrics, so the charts average those
   *   per-container metrics across every task that reports them — a
   *   useful temperature signal for a wall dashboard. container.cpu
   *   .utilization is a percent of one core (100% is one full core, the
   *   CPU used over each 30-second interval) recorded with the unit "%",
   *   so the chart draws it as stored.
   *
   * - The cluster variable scopes telemetry by the only resource
   *   attribute the agent stamps: resource.docker.swarm.cluster.name. It
   *   names its kind (DashboardResourceScope.DockerSwarmCluster), so with
   *   no cluster picked the board still reads swarm telemetry only: the
   *   Docker Agent sends the same container.* metrics, and they and every
   *   other log used to fill this board in a project with no swarm at all
   *   (issue #11258).
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Docker Swarm Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Live inventory from the Postgres snapshot
    createDockerSwarmNodeListComponent({
      title: "Nodes",
      top: 1,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 25,
      // Nodes that are not ready on top.
      sort: WORST_STATUS_FIRST,
    }),
    createDockerSwarmServiceListComponent({
      title: "Services",
      top: 1,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 25,
      // Services short of their replicas on top.
      sort: WORST_STATUS_FIRST,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Container Resource Usage",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 6-8: CPU and memory trends (docker_stats per-container metrics)
    createChartComponent({
      title: "CPU Utilization (avg across containers)",
      chartType: DashboardChartType.Line,
      top: 6,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "container.cpu.utilization",
        aggregationType: MetricsAggregationType.Avg,
        legend: "CPU utilization",
      },
    }),
    createChartComponent({
      title: "Memory Usage (avg across containers)",
      chartType: DashboardChartType.Area,
      top: 6,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "container.memory.usage.total",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Memory used",
      },
    }),

    // Rows 9-11: PID counts + logs
    createChartComponent({
      title: "Process Count (sum across containers)",
      chartType: DashboardChartType.Line,
      top: 9,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "container.pids.count",
        aggregationType: MetricsAggregationType.Sum,
        legend: "PIDs",
      },
    }),
    createLogStreamComponent({
      title: "Cluster Logs",
      top: 9,
      left: 6,
      width: 6,
      height: 3,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "cluster",
      label: "Cluster",
      attributeKey: "resource.docker.swarm.cluster.name",
      resourceScope: DashboardResourceScope.DockerSwarmCluster,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 12),
  };
}

function createCephDashboardConfig(): DashboardViewConfig {
  /*
   * Layout notes:
   *
   * - The OSD wall (honeycomb) and pool capacity list read the Postgres
   *   inventory, so their headers show true current counts — same
   *   Sum-of-gauge reasoning as the Kubernetes / Proxmox templates.
   *
   * - ceph_health_status is a single per-cluster gauge (0 OK / 1 WARN /
   *   2 ERR), so a Max Value widget renders it correctly.
   *
   * - ceph_pool_rd_bytes / ceph_pool_wr_bytes are cumulative counters,
   *   so the client-throughput charts use transformAsRate.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Ceph Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Live inventory from the Postgres snapshot
    createCephOsdListComponent({
      title: "OSDs",
      top: 1,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 100,
    }),
    createCephPoolListComponent({
      title: "Pools",
      top: 1,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 25,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Health & Capacity",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 6: Health and capacity stats
    createValueComponent({
      title: "Health (0 OK / 1 WARN / 2 ERR)",
      top: 6,
      left: 0,
      width: 4,
      metricConfig: {
        metricName: "ceph_health_status",
        aggregationType: MetricsAggregationType.Max,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Capacity Used",
      top: 6,
      left: 4,
      width: 4,
      metricConfig: {
        metricName: "ceph_cluster_total_used_bytes",
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Capacity Total",
      top: 6,
      left: 8,
      width: 4,
      metricConfig: {
        metricName: "ceph_cluster_total_bytes",
        aggregationType: MetricsAggregationType.Avg,
      },
    }),

    // Rows 7-9: Capacity growth and PG health
    createChartComponent({
      title: "Capacity Used Over Time",
      chartType: DashboardChartType.Area,
      top: 7,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "ceph_cluster_total_used_bytes",
        aggregationType: MetricsAggregationType.Avg,
        legend: "Used bytes",
      },
    }),
    createChartComponent({
      title: "Degraded PGs",
      chartType: DashboardChartType.Line,
      top: 7,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "ceph_pg_degraded",
        aggregationType: MetricsAggregationType.Max,
        legend: "Degraded PGs",
      },
    }),

    // Rows 10-12: Client throughput (cumulative counters -> rate)
    createChartComponent({
      title: "Client Read Throughput",
      chartType: DashboardChartType.Area,
      top: 10,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "ceph_pool_rd_bytes",
        aggregationType: MetricsAggregationType.Sum,
        legend: "Read bytes/sec",
        transformAsRate: true,
      },
    }),
    createChartComponent({
      title: "Client Write Throughput",
      chartType: DashboardChartType.Area,
      top: 10,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: "ceph_pool_wr_bytes",
        aggregationType: MetricsAggregationType.Sum,
        legend: "Write bytes/sec",
        transformAsRate: true,
      },
    }),

    // Rows 13-15: Logs (the agent's filelog receiver ships ceph.log)
    createLogStreamComponent({
      title: "Cluster Logs",
      top: 13,
      left: 0,
      width: 12,
      height: 3,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "cluster",
      label: "Cluster",
      attributeKey: "resource.ceph.cluster.name",
      resourceScope: DashboardResourceScope.CephCluster,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 16),
  };
}

/*
 * A metric widget's query, taken from the Storage Array metric catalog by id
 * so the template reads exactly the series — metric name, dimension filter
 * and aggregation — that the monitor picker and the alert templates read.
 * An unknown id throws: a renamed catalog entry must fail the template's
 * tests rather than ship a widget that silently queries nothing.
 */
function storageArrayMetricConfig(
  catalogId: string,
  overrides?: Partial<MetricConfig>,
): MetricConfig {
  const definition: StorageArrayMetricDefinition | undefined =
    getStorageArrayMetricById(catalogId);

  if (!definition) {
    throw new Error(`Unknown storage array metric: ${catalogId}`);
  }

  return {
    metricName: definition.metricName,
    aggregationType: definition.defaultAggregation,
    ...(definition.attributes
      ? { attributes: { ...definition.attributes } }
      : {}),
    ...overrides,
  };
}

function createStorageArrayDashboardConfig(): DashboardViewConfig {
  /*
   * Layout and metric notes:
   *
   * - The volume list and the hardware wall read the Postgres inventory
   *   (StorageArrayResource), so their headers show true current counts —
   *   the same reasoning the Ceph / Kubernetes templates use for their
   *   inventory widgets.
   *
   * - Every metric widget reads a FlashArray series built by
   *   storageArrayMetricConfig from the catalog, by its catalog id. Pure puts read, write and
   *   queue figures on ONE metric name, told apart only by the `dimension`
   *   label, so every query pins its dimension, and read and write share a
   *   chart as two queries rather than being two charts of one series.
   *
   * - Every series is a gauge the array computes itself — latency in µs per
   *   operation, IOPS and bandwidth per second, capacity in bytes — so
   *   nothing is transformAsRate'd (unlike the Ceph template's cumulative
   *   ceph_pool_*_bytes counters) and nothing Sums a gauge.
   *
   * - The open alerts series is one series per open alert, valued 1, so a Sum
   *   would count each alert once per scrape in the bucket. The alerts
   *   chart takes the Max per severity instead: 1 while at least one alert
   *   of that severity is open — the reading the critical and warning alert
   *   templates fire on.
   *
   * - The array's space utilization is already a percent (0-100), not a
   *   [0, 1] fraction, and the data reduction ratio is the N of "N:1".
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Storage Array Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Live inventory from the Postgres snapshot
    createStorageArrayVolumeListComponent({
      title: "Volumes",
      top: 1,
      left: 0,
      width: 6,
      height: 4,
      maxRows: 25,
    }),
    createStorageArrayHardwareListComponent({
      title: "Hardware",
      top: 1,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 100,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Capacity",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Row 6: Capacity stats
    createValueComponent({
      title: "Capacity Used (%)",
      top: 6,
      left: 0,
      width: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-space-utilization"),
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Data Reduction Ratio",
      top: 6,
      left: 3,
      width: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-data-reduction"),
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Usable Capacity",
      top: 6,
      left: 6,
      width: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-space-capacity"),
    }),
    createValueComponent({
      title: "Free Capacity",
      top: 6,
      left: 9,
      width: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-space-empty"),
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),

    // Rows 7-9: Capacity trends
    createChartComponent({
      title: "Capacity Used Over Time",
      chartType: DashboardChartType.Area,
      top: 7,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-space-utilization", {
        legend: "Capacity used",
        legendUnit: "%",
      }),
    }),
    createChartComponent({
      title: "Data Reduction Over Time",
      chartType: DashboardChartType.Line,
      top: 7,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-data-reduction", {
        legend: "Data reduction",
      }),
    }),

    // Row 10: Section header
    createTextComponent({
      text: "Performance & Alerts",
      top: 10,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 11-16: Read against write, then the array's own open alerts
    createChartComponent({
      title: "Read & Write Latency",
      chartType: DashboardChartType.Line,
      top: 11,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-read-latency", {
        legend: "Read",
        legendUnit: "µs",
      }),
      additionalMetricConfigs: [
        storageArrayMetricConfig("purefa-array-write-latency", {
          legend: "Write",
          legendUnit: "µs",
        }),
      ],
    }),
    createChartComponent({
      title: "Read & Write IOPS",
      chartType: DashboardChartType.Area,
      top: 11,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-read-iops", {
        legend: "Read",
        legendUnit: "ops/s",
      }),
      additionalMetricConfigs: [
        storageArrayMetricConfig("purefa-array-write-iops", {
          legend: "Write",
          legendUnit: "ops/s",
        }),
      ],
    }),
    createChartComponent({
      title: "Read & Write Bandwidth",
      chartType: DashboardChartType.Area,
      top: 14,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: storageArrayMetricConfig("purefa-array-read-bandwidth", {
        legend: "Read",
        legendUnit: "bytes/s",
      }),
      additionalMetricConfigs: [
        storageArrayMetricConfig("purefa-array-write-bandwidth", {
          legend: "Write",
          legendUnit: "bytes/s",
        }),
      ],
    }),
    createChartComponent({
      title: "Open Alerts",
      chartType: DashboardChartType.Line,
      top: 14,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: storageArrayMetricConfig("purefa-alerts-open", {
        attributes: { severity: "critical" },
        legend: "Critical",
      }),
      additionalMetricConfigs: [
        storageArrayMetricConfig("purefa-alerts-open", {
          attributes: { severity: "warning" },
          legend: "Warning",
        }),
      ],
    }),

    // Rows 17-19: Logs (arrays forward syslog to the agent)
    createLogStreamComponent({
      title: "Array Logs",
      top: 17,
      left: 0,
      width: 12,
      height: 3,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "array",
      label: "Storage Array",
      attributeKey: "resource.storage.array.name",
      resourceScope: DashboardResourceScope.StorageArray,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 20),
  };
}

function createNetworkDashboardConfig(): DashboardViewConfig {
  /*
   * Layout and metric notes:
   *
   * - The map reads the Postgres NetworkSite inventory rather than a metric
   *   series, so its markers are true right now — the same reasoning the
   *   Kubernetes / Ceph templates use for their inventory widgets.
   *
   * - EVERY metric widget here queries an `oneuptime.monitor.snmp.*` series,
   *   and those are emitted by exactly one code path:
   *   NetworkDeviceMetricUtil.saveWalkMetrics, off a network device walk.
   *   That is deliberate and it is the constraint the rest of this template
   *   is built around.
   *
   *   The obvious tiles to reach for — uptime, round-trip time, packet loss,
   *   jitter — do NOT belong here, however much a network dashboard wants
   *   them. `oneuptime.monitor.online` and `oneuptime.monitor.response.time`
   *   are emitted by MonitorMetricUtil for EVERY probeable monitor in the
   *   project, and packet loss and jitter come from Ping/IP monitors. A tile
   *   titled "Round-trip Time" on a network dashboard that silently averages
   *   every website check in the project is worse than no tile: it is a
   *   number a reader will act on. Device reachability is on this dashboard
   *   as the Network Device monitor list, which IS correctly scoped.
   *
   * - Because every series here comes from the device walk, every series
   *   carries `deviceName`, and the per-interface ones also carry
   *   `interfaceName` — so both template variables bind to something real on
   *   every widget. Those keys are BARE, not `resource.`-prefixed; see
   *   NetworkDeviceMetricUtil.buildDeviceMetricRow.
   *
   * - No widget aggregates with Sum. The interface series are already
   *   per-second RATES, and the Value tile reduces across time buckets — so
   *   a summed rate grows with the dashboard's time range rather than
   *   describing the network. Max answers "how bad did it get", Avg answers
   *   "what is normal"; both are range-independent.
   *
   * - For the same reason the in/out bit-rate charts are NOT
   *   transformAsRate'd the way the Ceph template's cumulative
   *   ceph_pool_*_bytes counters are. They are already rates; rate-of-a-rate
   *   plots noise around zero.
   */
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Title
    createTextComponent({
      text: "Network Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 1-5: where the network IS, next to how it is doing. The map is
     * the subject and takes two thirds of the width; the column beside it
     * is the numbers a reader checks without leaving the picture.
     */
    createNetworkMapComponent({
      title: "Sites",
      top: 1,
      left: 0,
      width: 8,
      height: 5,
      maxSites: 250,
    }),
    /*
     * SnmpInterfaceOperStatus is emitted as 0/1 per interface, so Avg is the
     * FRACTION of interfaces currently up — in [0, 1], not a percent.
     * Labelled "(avg)" for the same reason the Monitor template labels its
     * uptime tile that way rather than printing a misleading "%".
     */
    createValueComponent({
      title: "Interfaces Up (avg)",
      top: 1,
      left: 8,
      width: 4,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceOperStatus,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsBetter,
    }),
    createValueComponent({
      title: "Avg Interface Utilization",
      top: 2,
      left: 8,
      width: 4,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceUtilizationPercent,
        aggregationType: MetricsAggregationType.Avg,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    /*
     * Max, not Sum: this is "how bad did the worst port get", which is what
     * an operator acts on. Summing a per-second error rate across every
     * interface and every time bucket produces a number that doubles when
     * you widen the time picker.
     */
    createValueComponent({
      title: "Worst Interface Errors/sec",
      top: 3,
      left: 8,
      width: 4,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceErrorsPerSecond,
        aggregationType: MetricsAggregationType.Max,
      },
      trendDirection: DashboardValueTrendDirection.HigherIsWorse,
    }),
    createValueComponent({
      title: "Peak Inbound",
      top: 4,
      left: 8,
      width: 4,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceInBitsPerSecond,
        aggregationType: MetricsAggregationType.Max,
      },
    }),
    createValueComponent({
      title: "Peak Outbound",
      top: 5,
      left: 8,
      width: 4,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceOutBitsPerSecond,
        aggregationType: MetricsAggregationType.Max,
      },
    }),

    // Row 6: Section header
    createTextComponent({
      text: "Interface Throughput",
      top: 6,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 7-9: throughput, split per interface. Grouping by
     * `interfaceName` is what turns one flat line into one line per uplink,
     * which is the only form in which "is a link saturated" is answerable —
     * an ungrouped chart averages a saturated uplink with nine idle access
     * ports and reports that everything is fine.
     */
    createChartComponent({
      title: "Inbound by Interface",
      chartType: DashboardChartType.Area,
      top: 7,
      left: 0,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceInBitsPerSecond,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Inbound",
        legendUnit: "bps",
        groupByAttributeKeys: ["interfaceName"],
      },
    }),
    createChartComponent({
      title: "Outbound by Interface",
      chartType: DashboardChartType.Area,
      top: 7,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceOutBitsPerSecond,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Outbound",
        legendUnit: "bps",
        groupByAttributeKeys: ["interfaceName"],
      },
    }),

    // Row 10: Section header
    createTextComponent({
      text: "Utilization & Errors",
      top: 10,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 11-13: the gauge an operator watches during an incident, the
     * error-rate gauge that leads it, and the per-interface error breakdown
     * that says WHICH port to look at.
     */
    createGaugeComponent({
      title: "Peak Interface Utilization",
      top: 11,
      left: 0,
      width: 3,
      height: 3,
      minValue: 0,
      maxValue: 100,
      warningThreshold: 70,
      criticalThreshold: 90,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceUtilizationPercent,
        aggregationType: MetricsAggregationType.Max,
      },
    }),
    createGaugeComponent({
      title: "Interface Error Rate",
      top: 11,
      left: 3,
      width: 3,
      height: 3,
      /*
       * A healthy Ethernet port errors essentially never, so the scale is
       * deliberately tight: a sustained one error per second is already a
       * cable, duplex or optic problem worth a ticket, and five is a link
       * on its way out. A 0-100 scale like the utilization gauge next to it
       * would render every real fault as a flat line on the floor.
       */
      minValue: 0,
      maxValue: 10,
      warningThreshold: 1,
      criticalThreshold: 5,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceErrorsPerSecond,
        aggregationType: MetricsAggregationType.Avg,
      },
    }),
    createChartComponent({
      title: "Interface Errors by Interface",
      chartType: DashboardChartType.Bar,
      top: 11,
      left: 6,
      width: 6,
      height: 3,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceErrorsPerSecond,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Errors/sec",
        groupByAttributeKeys: ["interfaceName"],
      },
    }),

    // Row 14: Section header
    createTextComponent({
      text: "Devices & Monitors",
      top: 14,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    /*
     * Rows 15-18: utilization per interface, beside the monitors that page
     * somebody when a device stops answering. The list is pinned to Network
     * Device monitors — an unfiltered monitor list on a network dashboard is
     * just the Monitors page with fewer columns — and it is also this
     * dashboard's reachability view, correctly scoped in a way a shared
     * uptime metric could never be.
     */
    createChartComponent({
      title: "Utilization by Interface",
      chartType: DashboardChartType.Line,
      top: 15,
      left: 0,
      width: 6,
      height: 4,
      metricConfig: {
        metricName: MonitorMetricType.SnmpInterfaceUtilizationPercent,
        aggregationType: MetricsAggregationType.Avg,
        legend: "Utilization",
        legendUnit: "%",
        groupByAttributeKeys: ["interfaceName"],
      },
    }),
    createMonitorListComponent({
      title: "Network Device Monitors",
      top: 15,
      left: 6,
      width: 6,
      height: 4,
      maxRows: 25,
      monitorTypes: [MonitorType.NetworkDevice],
      // Devices that are down on top.
      sort: WORST_STATUS_FIRST,
    }),
  ];

  /*
   * Network device metrics are stored with BARE attribute keys
   * (`deviceName`, `interfaceName`) rather than the OTel `resource.` prefix
   * — see NetworkDeviceMetricUtil.buildDeviceMetricRow — so the variables
   * bind to the bare keys. Both are multi-select: comparing two uplinks, or
   * two branch routers, is the normal use rather than the exception.
   */
  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "device",
      label: "Device",
      attributeKey: "deviceName",
      isMultiSelect: true,
    }),
    createTelemetryAttributeVariable({
      name: "interface",
      label: "Interface",
      attributeKey: "interfaceName",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 19),
  };
}

function createLogsOverviewDashboardConfig(): DashboardViewConfig {
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Opening title (matches catalog name)
    createTextComponent({
      text: "Logs Overview Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Overall log volume + error/fatal trend
    createLogChartComponent({
      title: "Log Volume by Severity",
      chartType: DashboardChartType.Bar,
      top: 1,
      left: 0,
      width: 6,
      height: 4,
    }),
    createLogChartComponent({
      title: "Error & Fatal Logs Over Time",
      chartType: DashboardChartType.Area,
      severityFilters: [LogSeverity.Error, LogSeverity.Fatal],
      top: 1,
      left: 6,
      width: 6,
      height: 4,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Warnings & Recent Error Logs",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 6-9: Warning trend + recent error logs
    createLogChartComponent({
      title: "Warning Logs Over Time",
      chartType: DashboardChartType.Line,
      severityFilters: [LogSeverity.Warning],
      top: 6,
      left: 0,
      width: 6,
      height: 4,
    }),
    createLogStreamComponent({
      title: "Recent Error Logs",
      severityFilter: LogSeverity.Error,
      maxRows: 50,
      top: 6,
      left: 6,
      width: 6,
      height: 4,
    }),

    // Row 10: Section header
    createTextComponent({
      text: "Live Log Stream",
      top: 10,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 11-15: Full-width live stream
    createLogStreamComponent({
      title: "All Project Logs",
      maxRows: 100,
      top: 11,
      left: 0,
      width: 12,
      height: 5,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "service",
      label: "Service",
      attributeKey: "service.name",
      isMultiSelect: true,
    }),
    createTelemetryAttributeVariable({
      name: "environment",
      label: "Environment",
      attributeKey: "deployment.environment",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 16),
  };
}

function createTracesApmDashboardConfig(): DashboardViewConfig {
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Opening title (matches catalog name)
    createTextComponent({
      text: "APM & Traces Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Throughput & errors
    createTraceChartComponent({
      title: "Requests by Endpoint",
      metric: "count",
      groupByAttribute: "name",
      topLimit: 10,
      top: 1,
      left: 0,
      width: 6,
      height: 4,
    }),
    createTraceChartComponent({
      title: "Errors by Span Status",
      metric: "errorCount",
      groupByAttribute: "statusCode",
      topLimit: 10,
      top: 1,
      left: 6,
      width: 6,
      height: 4,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Latency Percentiles",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 6-9: P95 and P99 latency
    createTraceChartComponent({
      title: "P95 Latency by Endpoint",
      metric: "p95Duration",
      groupByAttribute: "name",
      topLimit: 10,
      top: 6,
      left: 0,
      width: 6,
      height: 4,
    }),
    createTraceChartComponent({
      title: "P99 Latency by Endpoint",
      metric: "p99Duration",
      groupByAttribute: "name",
      topLimit: 10,
      top: 6,
      left: 6,
      width: 6,
      height: 4,
    }),

    // Row 10: Section header
    createTextComponent({
      text: "Endpoint & Service Breakdown",
      top: 10,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 11-15: Top endpoints & services tables
    createTraceTableComponent({
      title: "Top Endpoints",
      groupByAttribute: "name",
      topLimit: 15,
      top: 11,
      left: 0,
      width: 6,
      height: 5,
    }),
    createTraceTableComponent({
      title: "Services Overview",
      groupByAttribute: "primaryEntityId",
      topLimit: 15,
      top: 11,
      left: 6,
      width: 6,
      height: 5,
    }),

    // Rows 16-20: Error traces & recent traces
    createTraceListComponent({
      title: "Recent Error Traces",
      statusFilter: "2",
      maxRows: 50,
      top: 16,
      left: 0,
      width: 6,
      height: 5,
    }),
    createTraceListComponent({
      title: "Recent Traces",
      maxRows: 50,
      top: 16,
      left: 6,
      width: 6,
      height: 5,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "service",
      label: "Service",
      attributeKey: "service.name",
      isMultiSelect: true,
    }),
    createTelemetryAttributeVariable({
      name: "environment",
      label: "Environment",
      attributeKey: "deployment.environment",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 21),
  };
}

function createExceptionsDashboardConfig(): DashboardViewConfig {
  const components: Array<DashboardBaseComponent> = [
    // Row 0: Opening title (matches catalog name)
    createTextComponent({
      text: "Exceptions & Errors Dashboard",
      top: 0,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 1-4: Failed spans + error log spikes
    createTraceChartComponent({
      title: "Failed Spans by Operation",
      metric: "errorCount",
      groupByAttribute: "name",
      topLimit: 10,
      top: 1,
      left: 0,
      width: 6,
      height: 4,
    }),
    createLogChartComponent({
      title: "Error & Fatal Log Spikes",
      chartType: DashboardChartType.Bar,
      severityFilters: [LogSeverity.Error, LogSeverity.Fatal],
      top: 1,
      left: 6,
      width: 6,
      height: 4,
    }),

    // Row 5: Section header
    createTextComponent({
      text: "Failing Operations & Services",
      top: 5,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 6-10: Breakdown tables
    createTraceTableComponent({
      title: "Errors by Operation",
      groupByAttribute: "name",
      topLimit: 15,
      top: 6,
      left: 0,
      width: 6,
      height: 5,
    }),
    createTraceTableComponent({
      title: "Errors by Service",
      groupByAttribute: "primaryEntityId",
      topLimit: 15,
      top: 6,
      left: 6,
      width: 6,
      height: 5,
    }),

    // Row 11: Section header
    createTextComponent({
      text: "Recent Failures & Response",
      top: 11,
      left: 0,
      width: 12,
      height: 1,
      isBold: true,
    }),

    // Rows 12-16: Error traces & error logs
    createTraceListComponent({
      title: "Recent Error Spans",
      statusFilter: "2",
      maxRows: 50,
      top: 12,
      left: 0,
      width: 6,
      height: 5,
    }),
    createLogStreamComponent({
      title: "Recent Error Logs",
      severityFilter: LogSeverity.Error,
      maxRows: 50,
      top: 12,
      left: 6,
      width: 6,
      height: 5,
    }),

    // Rows 17-20: Active incidents & alerts
    createIncidentListComponent({
      title: "Active Incidents",
      maxRows: 20,
      top: 17,
      left: 0,
      width: 6,
      height: 4,
    }),
    createAlertListComponent({
      title: "Active Alerts",
      maxRows: 20,
      top: 17,
      left: 6,
      width: 6,
      height: 4,
    }),
  ];

  const variables: Array<DashboardVariable> = [
    createTelemetryAttributeVariable({
      name: "service",
      label: "Service",
      attributeKey: "service.name",
      isMultiSelect: true,
    }),
    createTelemetryAttributeVariable({
      name: "environment",
      label: "Environment",
      attributeKey: "deployment.environment",
      isMultiSelect: true,
    }),
  ];

  return {
    _type: ObjectType.DashboardViewConfig,
    components,
    variables,
    heightInDashboardUnits: Math.max(DashboardSize.heightInDashboardUnits, 21),
  };
}

export function getTemplateConfig(
  type: DashboardTemplateType,
): DashboardViewConfig | null {
  switch (type) {
    case DashboardTemplateType.Monitor:
      return createMonitorDashboardConfig();
    case DashboardTemplateType.Incident:
      return createIncidentDashboardConfig();
    case DashboardTemplateType.Alert:
      return createAlertDashboardConfig();
    case DashboardTemplateType.Kubernetes:
      return createKubernetesDashboardConfig();
    case DashboardTemplateType.KubernetesCost:
      return createKubernetesCostDashboardConfig();
    case DashboardTemplateType.Host:
      return createHostDashboardConfig();
    case DashboardTemplateType.ActiveDirectory:
      return createActiveDirectoryDashboardConfig();
    case DashboardTemplateType.Proxmox:
      return createProxmoxDashboardConfig();
    case DashboardTemplateType.VMware:
      return createVMwareDashboardConfig();
    case DashboardTemplateType.XcpNg:
      return createXcpNgDashboardConfig();
    case DashboardTemplateType.OpenStack:
      return createOpenStackDashboardConfig();
    case DashboardTemplateType.Ceph:
      return createCephDashboardConfig();
    case DashboardTemplateType.StorageArray:
      return createStorageArrayDashboardConfig();
    case DashboardTemplateType.DockerSwarm:
      return createDockerSwarmDashboardConfig();
    case DashboardTemplateType.Metrics:
      return createMetricsDashboardConfig();
    case DashboardTemplateType.OneUptime:
      return createOneUptimeDashboardConfig();
    case DashboardTemplateType.Logs:
      return createLogsOverviewDashboardConfig();
    case DashboardTemplateType.Traces:
      return createTracesApmDashboardConfig();
    case DashboardTemplateType.Exceptions:
      return createExceptionsDashboardConfig();
    case DashboardTemplateType.Rum:
      return createRumDashboardConfig();
    case DashboardTemplateType.Slo:
      return createSloDashboardConfig();
    case DashboardTemplateType.Network:
      return createNetworkDashboardConfig();
    case DashboardTemplateType.Blank:
      return null;
  }
}
