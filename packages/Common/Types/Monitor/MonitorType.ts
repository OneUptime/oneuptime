import BadDataException from "../Exception/BadDataException";
import IconProp from "../Icon/IconProp";

enum MonitorType {
  Manual = "Manual",
  Website = "Website",
  API = "API",
  Ping = "Ping",
  Kubernetes = "Kubernetes",
  Docker = "Docker",
  Host = "Host",
  Podman = "Podman",
  DockerSwarm = "Docker Swarm",
  Proxmox = "Proxmox",
  OpenStack = "OpenStack",
  VMware = "VMware",
  /*
   * XCP-ng pools, read from Xen Orchestra (the XCP-ng Agent scrapes its
   * OpenMetrics plugin). The value is stored on monitors; never rename it.
   */
  XcpNg = "XCP-ng",
  Ceph = "Ceph",
  StorageArray = "Storage Array",
  IoTDevice = "IoT Device",
  IP = "IP",
  IncomingRequest = "Incoming Request",
  // A scheduled job that pings OneUptime when it starts, succeeds or fails.
  CronJob = "Cron Job",
  IncomingEmail = "Incoming Email",
  Port = "Port",
  Server = "Server",
  SSLCertificate = "SSL Certificate",

  // Database monitoring — runs a read-only SQL query on a schedule from a probe.
  SQLQuery = "SQL Query",

  /*
   * Database health monitoring. Where SQLQuery runs the query the user
   * wrote, this runs the queries we wrote: a probe connects to the engine
   * and reads its own catalog views (pg_stat_*, performance_schema,
   * sys.dm_*) to produce connection, throughput, lock, cache, storage and
   * replication series without the user knowing a single system table.
   * The two are deliberately separate types - a health check has no user
   * query, needs different grants, and runs a different number of
   * statements per interval.
   */
  Database = "Database",

  // These two monitor types are same but we are keeping them separate for now - this is for marketing purposes
  SyntheticMonitor = "Synthetic Monitor",
  CustomJavaScriptCode = "Custom JavaScript Code",

  // Telemetry monitor types
  Logs = "Logs",
  Metrics = "Metrics",
  Traces = "Traces",
  Exceptions = "Exceptions",
  Profiles = "Profiles",
  SecurityEvents = "Security Events",

  /*
   * AI / LLM answers: counts the answers the project's AI gave in a window
   * and how many were bad - failed, refused, cut off, empty, flagged by an
   * evaluation, or slower than a limit (MonitorStepLlmMonitor). The value
   * is stored on monitors; never rename it.
   */
  Llm = "AI / LLM",

  /*
   * Network device monitoring (SNMP-based). Replaced the retired SNMP
   * monitor type. The referenced NetworkDevice resource owns everything
   * about data collection — credentials, polling schedule, interface
   * walks, endpoint discovery, and health OIDs. The monitor is purely the
   * alerting layer: it picks a device and evaluates criteria against the
   * device's walk results and traps, server-side.
   */
  NetworkDevice = "Network Device",

  // DNS monitoring
  DNS = "DNS",

  // DNSSEC validation monitoring
  DNSSEC = "DNSSEC",

  /*
   * Time server monitoring. A probe sends an SNTP client request (RFC 4330 /
   * RFC 5905, mode 3) to the server's UDP port, 123 unless the step names
   * another, and reads the reply: whether it answered, its stratum and leap
   * indicator, and how far its clock is from the probe's.
   */
  NTP = "NTP",

  // Domain registration monitoring
  Domain = "Domain",

  // External status page monitoring
  ExternalStatusPage = "External Status Page",

  /*
   * Watches OneUptime's own probes. The monitor goes offline while a probe
   * it watches is Disconnected - nothing heard from it for three minutes,
   * never counting OneUptime's own downtime - so a probe outage opens one
   * incident and pages on-call once, instead of every monitor on the probe
   * going quiet (issues #2733 and #2486). Evaluated server-side every minute
   * from the probes' connection status; no probe runs it. The value is
   * stored on monitors; never rename it.
   */
  ProbeStatus = "Probe Status",
}

export default MonitorType;

/*
 * The monitor types evaluated as metric series ("metric-backed"): see
 * MonitorTypeHelper.getMetricBackedMonitorTypes. Kept as constants so the
 * checks below answer from a set instead of building a list on every call;
 * the getters hand out copies.
 */
const METRIC_BACKED_MONITOR_TYPES: ReadonlyArray<MonitorType> = [
  MonitorType.Metrics,
  MonitorType.Kubernetes,
  MonitorType.Docker,
  MonitorType.Host,
  MonitorType.Podman,
  MonitorType.DockerSwarm,
  MonitorType.Proxmox,
  MonitorType.OpenStack,
  MonitorType.VMware,
  MonitorType.XcpNg,
  MonitorType.Ceph,
  MonitorType.StorageArray,
  MonitorType.IoTDevice,
];

const METRIC_BACKED_MONITOR_TYPE_SET: ReadonlySet<MonitorType> =
  new Set<MonitorType>(METRIC_BACKED_MONITOR_TYPES);

// The telemetry signals with evaluators of their own, then every metric-backed type.
const TELEMETRY_MONITOR_TYPES: ReadonlyArray<MonitorType> = [
  MonitorType.Logs,
  MonitorType.Traces,
  MonitorType.Exceptions,
  MonitorType.Profiles,
  MonitorType.SecurityEvents,
  MonitorType.Llm,
  ...METRIC_BACKED_MONITOR_TYPES,
];

const TELEMETRY_MONITOR_TYPE_SET: ReadonlySet<MonitorType> =
  new Set<MonitorType>(TELEMETRY_MONITOR_TYPES);

export interface MonitorTypeProps {
  monitorType: MonitorType;
  description: string;
  title: string;
  icon: IconProp;
  /*
   * Words a user is likely to type that do not appear in the title or the
   * description - product names, protocols and synonyms ("k8s", "postgres",
   * "heartbeat", "tls"). The type picker searches these alongside the visible
   * copy, so someone who knows their own vocabulary does not have to learn
   * ours to find the right monitor.
   */
  keywords: Array<string>;
}

export interface MonitorTypeCategory {
  label: string;
  monitorTypes: Array<MonitorType>;
}

export class MonitorTypeHelper {
  /*
   * The monitor types most people create, in the order Create Monitor lists
   * them before anything else. Every other type the picker offers is one
   * search, or one "More monitor types" press, away (the picker leaves its
   * categories folded behind that button). Kept short on purpose: six
   * compact rows a new user can read at a glance, where the whole catalog
   * used to be a wall of headings and counts.
   *
   * Website and API are the uptime checks nearly every project starts with;
   * Ping, Port and SSL Certificate are the next things people watch on a
   * host; Incoming Request covers heartbeats from cron jobs and webhooks.
   */
  public static getCommonMonitorTypes(): Array<MonitorType> {
    return [
      MonitorType.Website,
      MonitorType.API,
      MonitorType.Ping,
      MonitorType.Port,
      MonitorType.SSLCertificate,
      MonitorType.IncomingRequest,
    ];
  }

  public static getMonitorTypeCategories(): Array<MonitorTypeCategory> {
    return [
      {
        label: "Basic Monitoring",
        monitorTypes: [
          MonitorType.Website,
          MonitorType.API,
          MonitorType.Ping,
          MonitorType.IP,
          MonitorType.Port,
          MonitorType.SSLCertificate,
          MonitorType.Domain,
          MonitorType.ExternalStatusPage,
        ],
      },
      {
        label: "DNS Monitoring",
        monitorTypes: [MonitorType.DNS, MonitorType.DNSSEC],
      },
      {
        label: "Database Monitoring",
        monitorTypes: [MonitorType.Database, MonitorType.SQLQuery],
      },
      {
        label: "Synthetic Monitoring",
        monitorTypes: [
          MonitorType.SyntheticMonitor,
          MonitorType.CustomJavaScriptCode,
        ],
      },
      {
        label: "Inbound Monitoring",
        monitorTypes: [
          MonitorType.IncomingRequest,
          MonitorType.CronJob,
          MonitorType.IncomingEmail,
        ],
      },
      {
        label: "Network",
        /*
         * NTP sits with the network gear rather than under Basic Monitoring:
         * the people who run time servers are the people who run the
         * switches and routers, and look for both in one place.
         */
        monitorTypes: [MonitorType.NetworkDevice, MonitorType.NTP],
      },
      {
        label: "Infrastructure",
        monitorTypes: [
          MonitorType.Host,
          MonitorType.Kubernetes,
          MonitorType.Docker,
          MonitorType.Podman,
          MonitorType.DockerSwarm,
          MonitorType.Proxmox,
          MonitorType.OpenStack,
          MonitorType.VMware,
          MonitorType.XcpNg,
          MonitorType.Ceph,
          MonitorType.StorageArray,
          MonitorType.IoTDevice,
          /*
           * Legacy lightweight server monitor (Infrastructure Agent). Kept in
           * Infrastructure so existing setups and monitor templates can still
           * locate it instead of leaving MonitorType.Server uncategorized.
           */
          MonitorType.Server,
        ],
      },
      {
        label: "Telemetry",
        monitorTypes: [
          MonitorType.Logs,
          MonitorType.Metrics,
          MonitorType.Traces,
          MonitorType.Exceptions,
          MonitorType.SecurityEvents,
          MonitorType.Llm,
          /*
           * Alerts on continuous profiles: profiling stopping (Profile
           * Count), or a function's share of the time jumping (Function
           * Share). ProfileMonitorStepForm sets its filters.
           */
          MonitorType.Profiles,
        ],
      },
      {
        label: "Other",
        monitorTypes: [MonitorType.Manual, MonitorType.ProbeStatus],
      },
    ];
  }

  /*
   * The monitor types evaluated as metric series ("metric-backed"). The
   * telemetry worker answers each of them with a MetricMonitorResponse
   * (MonitorTelemetryMonitor), MonitorCriteriaEvaluator hands their criteria
   * to MetricMonitorCriteria, their criteria default to the metric value
   * (MonitorCriteriaInstance), their incident and alert templates get
   * {{metricName}} and, when grouped, the series labels (MonitorTemplateUtil),
   * the variables list under the template editor offers both
   * (TemplateVariablesCatalog), and their monitor page charts the metric
   * view.
   *
   * This is the one list every one of those reads, including the Dashboard's
   * CriteriaFilterUtil.isMetricOnlyMonitorType. They used to keep copies,
   * and two of them left IoT Device out: its incidents kept {{metricName}}
   * as written, and the editor never offered {{device.id}}. A type added
   * here gets all of the above at once. MetricBackedMonitorTypes.test.ts
   * refuses a new copy anywhere in the code.
   */
  public static getMetricBackedMonitorTypes(): Array<MonitorType> {
    return [...METRIC_BACKED_MONITOR_TYPES];
  }

  public static isMetricBackedMonitor(
    monitorType: MonitorType | undefined,
  ): boolean {
    if (!monitorType) {
      return false;
    }

    return METRIC_BACKED_MONITOR_TYPE_SET.has(monitorType);
  }

  /*
   * The metric-backed types that watch one resource an agent reports on -
   * Host, Kubernetes, Docker, Podman, Docker Swarm, Proxmox, OpenStack, VMware,
   * XCP-ng, Ceph, Storage Array, IoT Device: every metric-backed type but
   * Metrics.
   *
   * Their data is scraped on a schedule, so a window with no data at all
   * means the agent (or the resource) stopped sending, never "all is
   * well", and a value of 0 - no restarts, an idle CPU - is still data.
   * Their out-of-the-box criteria say whether data arrives
   * (MonitorCriteriaInstance), and silence leaves their status and open
   * incidents as they were (MonitorResourceUtil.isSilentInfrastructureWindow).
   * A Metrics monitor's metric can be one an app sends only when something
   * happens, so its silence keeps its old meaning.
   */
  public static isInfrastructureMonitor(
    monitorType: MonitorType | undefined,
  ): boolean {
    return (
      this.isMetricBackedMonitor(monitorType) &&
      monitorType !== MonitorType.Metrics
    );
  }

  /*
   * The monitor types the telemetry worker evaluates on its own schedule:
   * the telemetry signals with evaluators of their own, and every
   * metric-backed type.
   */
  public static getTelemetryMonitorTypes(): Array<MonitorType> {
    return [...TELEMETRY_MONITOR_TYPES];
  }

  public static isTelemetryMonitor(monitorType: MonitorType): boolean {
    return TELEMETRY_MONITOR_TYPE_SET.has(monitorType);
  }

  public static isManualMonitor(monitorType: MonitorType): boolean {
    return monitorType === MonitorType.Manual;
  }

  /*
   * Whether a monitor of this type has a Monitoring Logs page: every type
   * but Manual. Each check of any other type is evaluated by
   * MonitorResourceUtil.monitorResource, which writes one MonitorLog row
   * for it - a probe's result, an incoming request or email, a server's
   * report, a Probe Status evaluation, and the telemetry worker's check of
   * a Logs, Metrics, Kubernetes or any other telemetry monitor alike. A
   * Manual monitor checks nothing, so it has nothing to log.
   */
  public static hasMonitoringLogs(monitorType: MonitorType): boolean {
    return !this.isManualMonitor(monitorType);
  }

  /*
   * Whether a monitor of this type adds to the project's Active Monitoring
   * bill. Mirrors what the server actually meters -
   * ActiveMonitoringMeteredPlan counts every monitor whose type is not
   * Manual - so the dashboard can warn a Free plan user about a charge using
   * the same rule that produces it. Manual monitors are free and unlimited.
   */
  public static isBilledAsActiveMonitor(monitorType: MonitorType): boolean {
    return !this.isManualMonitor(monitorType);
  }

  public static getAllMonitorTypeProps(): Array<MonitorTypeProps> {
    const monitorTypeProps: Array<MonitorTypeProps> = [
      {
        monitorType: MonitorType.API,
        title: "API",
        description:
          "Call any HTTP endpoint - GET, POST, PUT, DELETE - and alert on the response.",
        icon: IconProp.Code,
        keywords: [
          "rest",
          "endpoint",
          "http",
          "https",
          "json",
          "graphql",
          "get",
          "post",
          "put",
          "delete",
          "service",
        ],
      },
      {
        monitorType: MonitorType.Manual,
        title: "Manual",
        description:
          "No automatic checks. You set the status yourself, or from an external tool.",
        icon: IconProp.EmptyCircle,
        keywords: [
          "static",
          "external",
          "integration",
          "placeholder",
          "no check",
          "third party",
        ],
      },
      {
        monitorType: MonitorType.Website,
        title: "Website",
        description:
          "Check a page loads and responds - status code, page content, and response time.",
        icon: IconProp.Globe,
        keywords: [
          "url",
          "http",
          "https",
          "web",
          "webpage",
          "site",
          "landing page",
          "home page",
          "uptime",
        ],
      },
      {
        monitorType: MonitorType.Ping,
        title: "Ping",
        description: "ICMP reachability and round trip time for a host.",
        icon: IconProp.Signal,
        keywords: [
          "icmp",
          "echo",
          "reachable",
          "reachability",
          "latency",
          "rtt",
          "packet loss",
        ],
      },
      {
        monitorType: MonitorType.Kubernetes,
        title: "Kubernetes",
        description: "Cluster, node, workload, and pod health.",
        icon: IconProp.Cube,
        keywords: [
          "k8s",
          "cluster",
          "pod",
          "node",
          "workload",
          "deployment",
          "namespace",
          "container",
          "eks",
          "gke",
          "aks",
          "openshift",
        ],
      },
      {
        monitorType: MonitorType.Docker,
        title: "Docker Container",
        description:
          "Container CPU, memory, network, restarts, and lifecycle events.",
        icon: IconProp.Cube,
        keywords: [
          "container",
          "dockerd",
          "image",
          "restart",
          "compose",
          "oci",
        ],
      },
      {
        monitorType: MonitorType.Host,
        title: "Host",
        description:
          "CPU, memory, disk, network, and load for hosts running the OpenTelemetry Collector.",
        icon: IconProp.Server,
        keywords: [
          "server",
          "vm",
          "machine",
          "cpu",
          "memory",
          "ram",
          "disk",
          "load average",
          "otel",
          "opentelemetry",
          "agent",
          "linux",
          "infrastructure",
        ],
      },
      {
        monitorType: MonitorType.Podman,
        title: "Podman Container",
        description:
          "Container CPU, memory, network, restarts, and lifecycle events.",
        icon: IconProp.Podman,
        keywords: [
          "container",
          "rootless",
          "redhat",
          "oci",
          "quadlet",
          "buildah",
        ],
      },
      {
        monitorType: MonitorType.DockerSwarm,
        title: "Docker Swarm",
        description:
          "Per task container health across the cluster's services and nodes.",
        icon: IconProp.DockerSwarm,
        keywords: [
          "swarm",
          "cluster",
          "service",
          "task",
          "orchestration",
          "stack",
          "docker",
        ],
      },
      {
        monitorType: MonitorType.Proxmox,
        title: "Proxmox",
        description:
          "Node availability, VM and container guests, storage, and HA state.",
        icon: IconProp.Proxmox,
        keywords: [
          "pve",
          "hypervisor",
          "vm",
          "virtual machine",
          "lxc",
          "guest",
          "virtualization",
          "ha",
          "cluster",
        ],
      },
      {
        monitorType: MonitorType.OpenStack,
        title: "OpenStack",
        description:
          "API, worker, hypervisor, network and storage health across a cloud's regions.",
        icon: IconProp.Cloud,
        keywords: [
          "keystone",
          "nova",
          "neutron",
          "cinder",
          "glance",
          "placement",
          "hypervisor",
          "instance",
          "region",
          "project",
          "tenant",
          "private cloud",
          "iaas",
        ],
      },
      {
        monitorType: MonitorType.VMware,
        title: "VMware",
        description:
          "ESXi host, virtual machine, datastore and cluster health from vCenter.",
        icon: IconProp.VMware,
        keywords: [
          "vsphere",
          "vcenter",
          "esxi",
          "vm",
          "virtual machine",
          "hypervisor",
          "datastore",
          "vsan",
          "virtualization",
          "cluster",
          "resource pool",
        ],
      },
      {
        monitorType: MonitorType.XcpNg,
        title: "XCP-ng",
        description:
          "Pool, host, VM and storage repository health, read from Xen Orchestra.",
        icon: IconProp.XcpNg,
        keywords: [
          "xen",
          "xenserver",
          "xen orchestra",
          "xo",
          "xoa",
          "xcp",
          "xapi",
          "vates",
          "pool",
          "hypervisor",
          "vm",
          "virtual machine",
          "virtualization",
          "storage repository",
          "sr",
        ],
      },
      {
        monitorType: MonitorType.Ceph,
        title: "Ceph",
        description:
          "Cluster health, monitor quorum, OSD availability, and pool capacity.",
        icon: IconProp.Ceph,
        keywords: [
          "storage",
          "osd",
          "placement group",
          "pool",
          "quorum",
          "rados",
          "cluster",
          "object storage",
        ],
      },
      {
        monitorType: MonitorType.StorageArray,
        title: "Storage Array",
        description:
          "Array health, alerts, capacity, latency and hardware of Pure Storage FlashArray and FlashBlade.",
        icon: IconProp.StorageArray,
        keywords: [
          "storage",
          "storage array",
          "san",
          "nas",
          "pure storage",
          "everpure",
          "flasharray",
          "flashblade",
          "volume",
          "capacity",
          "latency",
          "replication",
        ],
      },
      {
        monitorType: MonitorType.IoTDevice,
        title: "IoT Device",
        description:
          "Device fleet availability, battery, connectivity, and signal strength.",
        icon: IconProp.IoT,
        keywords: [
          "iot",
          "device",
          "fleet",
          "sensor",
          "battery",
          "gateway",
          "embedded",
          "signal",
        ],
      },
      {
        monitorType: MonitorType.IP,
        title: "IP",
        description: "Reachability of any IPv4 or IPv6 address.",
        icon: IconProp.AltGlobe,
        keywords: ["ipv4", "ipv6", "address", "reachability", "host"],
      },
      {
        monitorType: MonitorType.IncomingRequest,
        title: "Incoming Request",
        description:
          "Have something call OneUptime - heartbeats, cron jobs, and webhooks.",
        icon: IconProp.Webhook,
        keywords: [
          "webhook",
          "heartbeat",
          "push",
          "cron",
          "inbound",
          "dead man switch",
          "alertmanager",
          "curl",
        ],
      },
      {
        monitorType: MonitorType.CronJob,
        title: "Cron Job",
        description:
          "Alert when a scheduled job is late, fails, or runs too long.",
        icon: IconProp.Clock,
        keywords: [
          "cron",
          "crontab",
          "scheduled job",
          "scheduled task",
          "batch",
          "backup",
          "heartbeat",
          "dead man switch",
        ],
      },
      {
        monitorType: MonitorType.IncomingEmail,
        title: "Incoming Email",
        description:
          "Alert when email arrives at a unique address and matches your criteria.",
        icon: IconProp.Email,
        keywords: ["email", "mail", "inbox", "smtp", "imap", "mailbox"],
      },
      {
        monitorType: MonitorType.Port,
        title: "Port",
        description: "Whether a TCP or UDP port accepts connections.",
        icon: IconProp.Terminal,
        keywords: ["tcp", "udp", "socket", "telnet", "open port", "connection"],
      },
      {
        monitorType: MonitorType.Server,
        title: "Server / VM",
        description:
          "Legacy server monitor via Infrastructure Agent. Use Hosts and Host monitors for new servers.",
        icon: IconProp.Cube,
        keywords: [
          "vm",
          "machine",
          "agent",
          "linux",
          "windows",
          "cpu",
          "memory",
          "disk",
        ],
      },
      {
        monitorType: MonitorType.ProbeStatus,
        title: "Probe Status",
        description:
          "Alert when a probe disconnects or falls behind - resolved by itself once it is back.",
        icon: IconProp.SignalSlash,
        keywords: [
          "offline",
          "disconnected",
          "custom probe",
          "global probe",
          "private location",
          "probe down",
          "probe behind",
        ],
      },
      {
        monitorType: MonitorType.SSLCertificate,
        title: "SSL Certificate",
        description: "Certificate validity and expiry for a domain.",
        icon: IconProp.ShieldCheck,
        keywords: [
          "tls",
          "ssl",
          "cert",
          "certificate",
          "https",
          "expiry",
          "expiration",
          "x509",
          "chain",
          "handshake",
        ],
      },
      {
        monitorType: MonitorType.SQLQuery,
        title: "SQL Query",
        description:
          "Run a read only query on a schedule and alert on rows, values, or errors.",
        icon: IconProp.Database,
        keywords: [
          "database",
          "db",
          "postgres",
          "postgresql",
          "mysql",
          "mariadb",
          "mssql",
          "sql server",
          "query",
          "row count",
        ],
      },
      {
        monitorType: MonitorType.Database,
        title: "Database Health",
        description:
          "Connections, locks, replication and cache health for PostgreSQL, MySQL and SQL Server.",
        icon: IconProp.Database,
        keywords: [
          "database",
          "db",
          "health",
          "performance",
          "postgres",
          "postgresql",
          "mysql",
          "mariadb",
          "mssql",
          "sql server",
          "connections",
          "replication",
          "replica",
          "lag",
          "locks",
          "deadlock",
          "vacuum",
          "bloat",
          "buffer",
          "cache hit",
          "slow query",
          "wraparound",
        ],
      },
      {
        monitorType: MonitorType.SyntheticMonitor,
        title: "Synthetic Monitor",
        description:
          "Run a Playwright script in a real browser (Chromium or Firefox) and alert when a user journey fails.",
        icon: IconProp.Window,
        keywords: [
          "browser",
          "real browser",
          "chromium",
          "firefox",
          "playwright",
          "e2e",
          "user journey",
          "ui",
          "click",
          "flow",
          "transaction",
          "headless",
        ],
      },
      {
        monitorType: MonitorType.CustomJavaScriptCode,
        title: "Custom JavaScript Code",
        description:
          "Run lightweight server-side JavaScript without a browser on a schedule and alert on what it returns.",
        icon: IconProp.Code,
        keywords: [
          "js",
          "javascript",
          "script",
          "code",
          "custom",
          "node",
          "no browser",
          "server-side",
          "axios",
          "programmatic",
        ],
      },
      {
        monitorType: MonitorType.Logs,
        title: "Logs",
        // What its recipes answer (TelemetryRuleRecipes), in their words.
        description:
          "Alert when errors pile up, a message appears, or logs stop.",
        icon: IconProp.Logs,
        keywords: [
          "log",
          "otel",
          "opentelemetry",
          "log query",
          "error log",
          "search logs",
        ],
      },
      {
        monitorType: MonitorType.SecurityEvents,
        title: "Security Events",
        description:
          "Alert on SIEM signal volume or matching security events from any source.",
        icon: IconProp.ShieldExclamation,
        keywords: [
          "security",
          "siem",
          "secops",
          "chronicle",
          "ocsf",
          "detection",
          "threat",
        ],
      },
      {
        monitorType: MonitorType.Llm,
        title: "AI / LLM",
        description:
          "Alert when your AI answers badly: failed, refused, cut-off, empty, flagged or slow answers.",
        icon: IconProp.Sparkles,
        keywords: [
          "ai",
          "llm",
          "genai",
          "gen ai",
          "chatbot",
          "agent",
          "openai",
          "anthropic",
          "claude",
          "gpt",
          "gemini",
          "hallucination",
          "refusal",
          "answer quality",
        ],
      },
      {
        monitorType: MonitorType.Exceptions,
        title: "Exceptions",
        description: "Alert when an exception happens, comes back, or spikes.",
        icon: IconProp.Bug,
        keywords: [
          "exception",
          "error",
          "crash",
          "stack trace",
          "bug",
          "error group",
        ],
      },
      {
        monitorType: MonitorType.Traces,
        title: "Traces",
        /*
         * A Traces monitor counts the spans that match its filters (its one
         * criteria is Span Count): it cannot read a span's duration, so its
         * card promises no latency. Latency is alerted on through a Metrics
         * monitor on a request duration metric, which answers "latency".
         */
        description: "Alert when requests fail, or stop arriving.",
        icon: IconProp.Waterfall,
        keywords: [
          "trace",
          "span",
          "otel",
          "opentelemetry",
          "distributed tracing",
          "apm",
          "span count",
          "failed requests",
          "error spans",
        ],
      },
      {
        monitorType: MonitorType.Metrics,
        title: "Metrics",
        description:
          "Alert when a metric goes above or below a value, or looks unusual.",
        icon: IconProp.Heartbeat,
        keywords: [
          "metric",
          "otel",
          "opentelemetry",
          "gauge",
          "counter",
          "histogram",
          "timeseries",
          "prometheus",
          "latency",
          "request duration",
        ],
      },
      {
        monitorType: MonitorType.Profiles,
        title: "Profiles",
        description:
          "Alert when a function's share of CPU or memory jumps, or profiles stop arriving.",
        icon: IconProp.Fire,
        keywords: [
          "profiling",
          "cpu profile",
          "flamegraph",
          "pprof",
          "continuous profiling",
          "function",
          "hotspot",
          "performance regression",
        ],
      },
      {
        monitorType: MonitorType.NetworkDevice,
        title: "Network Device",
        description:
          "Alert on a registered switch, router, firewall, or access point.",
        icon: IconProp.Signal,
        keywords: [
          "snmp",
          "switch",
          "router",
          "firewall",
          "access point",
          "interface",
          "oid",
          "trap",
          "bandwidth",
        ],
      },
      {
        monitorType: MonitorType.DNS,
        title: "DNS",
        description: "Resolution and record values for your domains.",
        icon: IconProp.GlobeAlt,
        keywords: [
          "resolution",
          "resolve",
          "record",
          "cname",
          "mx",
          "txt",
          "ns",
          "srv",
          "resolver",
          "nslookup",
          "dig",
        ],
      },
      {
        monitorType: MonitorType.NTP,
        title: "NTP",
        description:
          "Whether a time server answers, its stratum, and how far its clock is off.",
        icon: IconProp.Clock,
        keywords: [
          "time",
          "time server",
          "clock",
          "clock offset",
          "time sync",
          "sntp",
          "stratum",
          "udp 123",
          "chrony",
          "ntpd",
          "w32time",
        ],
      },
      {
        monitorType: MonitorType.DNSSEC,
        title: "DNSSEC",
        description:
          "Full DNSSEC validation - DNSKEY, DS, RRSIG, and resolver behaviour.",
        icon: IconProp.Key,
        keywords: [
          "dnskey",
          "ds record",
          "rrsig",
          "signing",
          "validation",
          "secure dns",
          "chain of trust",
        ],
      },
      {
        monitorType: MonitorType.Domain,
        title: "Domain",
        description:
          "Registration health - expiry, registrar, nameservers, and WHOIS status.",
        icon: IconProp.Globe,
        keywords: [
          "whois",
          "registrar",
          "registration",
          "expiry",
          "expiration",
          "nameserver",
          "delegation",
          "tld",
        ],
      },
      {
        monitorType: MonitorType.ExternalStatusPage,
        title: "External Status Page",
        description:
          "Watch a third party status page - AWS, GCP, Azure, GitHub, Cloudflare.",
        icon: IconProp.ExternalLink,
        keywords: [
          "third party",
          "vendor",
          "upstream",
          "dependency",
          "aws",
          "gcp",
          "azure",
          "github",
          "cloudflare",
          "statuspage",
        ],
      },
    ];

    return monitorTypeProps;
  }

  public static getDescription(monitorType: MonitorType): string {
    const monitorTypeProps: Array<MonitorTypeProps> =
      this.getAllMonitorTypeProps().filter((item: MonitorTypeProps) => {
        return item.monitorType === monitorType;
      });

    if (!monitorTypeProps[0]) {
      throw new BadDataException(
        `${monitorType} does not have monitorType props`,
      );
    }

    return monitorTypeProps[0].description;
  }

  public static getTitle(monitorType: MonitorType): string {
    const monitorTypeProps: Array<MonitorTypeProps> =
      this.getAllMonitorTypeProps().filter((item: MonitorTypeProps) => {
        return item.monitorType === monitorType;
      });

    if (!monitorTypeProps[0]) {
      throw new BadDataException(
        `${monitorType} does not have monitorType props`,
      );
    }

    return monitorTypeProps[0].title;
  }

  public static getKeywords(monitorType: MonitorType): Array<string> {
    const monitorTypeProps: Array<MonitorTypeProps> =
      this.getAllMonitorTypeProps().filter((item: MonitorTypeProps) => {
        return item.monitorType === monitorType;
      });

    if (!monitorTypeProps[0]) {
      throw new BadDataException(
        `${monitorType} does not have monitorType props`,
      );
    }

    return monitorTypeProps[0].keywords;
  }

  /*
   * Monitor types the probe executes on a schedule via MonitorProbe rows.
   *
   * NetworkDevice is deliberately NOT probeable: the NetworkDevice resource
   * owns its own polling (the device's assigned probe walks it on the
   * device's schedule), and Network Device monitors are evaluated
   * server-side against each walk result and incoming trap — like
   * IncomingRequest monitors, they never appear in a probe's work list.
   */
  public static isProbableMonitor(monitorType: MonitorType): boolean {
    const isProbeableMonitor: boolean =
      monitorType === MonitorType.API ||
      monitorType === MonitorType.Website ||
      monitorType === MonitorType.IP ||
      monitorType === MonitorType.Ping ||
      monitorType === MonitorType.Port ||
      monitorType === MonitorType.SSLCertificate ||
      monitorType === MonitorType.SyntheticMonitor ||
      monitorType === MonitorType.CustomJavaScriptCode ||
      monitorType === MonitorType.DNS ||
      monitorType === MonitorType.DNSSEC ||
      monitorType === MonitorType.NTP ||
      monitorType === MonitorType.Domain ||
      monitorType === MonitorType.SQLQuery ||
      monitorType === MonitorType.Database ||
      monitorType === MonitorType.ExternalStatusPage;
    return isProbeableMonitor;
  }

  public static getActiveMonitorTypes(): Array<MonitorType> {
    return [
      MonitorType.API,
      MonitorType.Website,
      MonitorType.IP,
      MonitorType.Ping,
      MonitorType.Port,
      MonitorType.SSLCertificate,
      MonitorType.SyntheticMonitor,
      MonitorType.CustomJavaScriptCode,
      MonitorType.IncomingRequest,
      MonitorType.CronJob,
      MonitorType.IncomingEmail,
      MonitorType.Server,
      MonitorType.Logs,
      MonitorType.Metrics,
      MonitorType.Traces,
      MonitorType.Exceptions,
      MonitorType.Profiles,
      MonitorType.SecurityEvents,
      MonitorType.Llm,
      MonitorType.NetworkDevice,
      MonitorType.DNS,
      MonitorType.DNSSEC,
      MonitorType.NTP,
      MonitorType.Domain,
      MonitorType.SQLQuery,
      MonitorType.Database,
      MonitorType.ExternalStatusPage,
      MonitorType.Kubernetes,
      MonitorType.Docker,
      MonitorType.Host,
      MonitorType.Podman,
      MonitorType.DockerSwarm,
      MonitorType.Proxmox,
      MonitorType.OpenStack,
      MonitorType.VMware,
      MonitorType.XcpNg,
      MonitorType.Ceph,
      MonitorType.StorageArray,
      MonitorType.IoTDevice,
      MonitorType.ProbeStatus,
    ];
  }

  public static doesMonitorTypeHaveDocumentation(
    monitorType: MonitorType,
  ): boolean {
    return (
      monitorType === MonitorType.IncomingRequest ||
      monitorType === MonitorType.CronJob ||
      monitorType === MonitorType.IncomingEmail ||
      monitorType === MonitorType.Server ||
      monitorType === MonitorType.NetworkDevice
    );
  }

  /*
   * The monitor types sent to a heartbeat URL (/heartbeat/<key>), whose key
   * is the monitor's incomingRequestSecretKey: a Cron Job pings the same URL
   * an Incoming Request monitor is sent to.
   */
  public static getIncomingRequestKeyMonitorTypes(): Array<MonitorType> {
    return [MonitorType.IncomingRequest, MonitorType.CronJob];
  }

  public static doesMonitorTypeHaveInterval(monitorType: MonitorType): boolean {
    return this.isProbableMonitor(monitorType);
  }

  public static doesMonitorTypeHaveCriteria(monitorType: MonitorType): boolean {
    return monitorType !== MonitorType.Manual;
  }

  public static doesMonitorTypeHaveGraphs(monitorType: MonitorType): boolean {
    if (
      monitorType === MonitorType.Website ||
      monitorType === MonitorType.API ||
      monitorType === MonitorType.IP ||
      monitorType === MonitorType.Ping ||
      monitorType === MonitorType.Port ||
      monitorType === MonitorType.Server ||
      monitorType === MonitorType.SSLCertificate ||
      monitorType === MonitorType.SyntheticMonitor ||
      monitorType === MonitorType.CustomJavaScriptCode ||
      monitorType === MonitorType.NetworkDevice ||
      monitorType === MonitorType.DNS ||
      monitorType === MonitorType.DNSSEC ||
      monitorType === MonitorType.NTP ||
      monitorType === MonitorType.Domain ||
      monitorType === MonitorType.SQLQuery ||
      monitorType === MonitorType.Database ||
      monitorType === MonitorType.ExternalStatusPage
    ) {
      return true;
    }

    return false;
  }
}
