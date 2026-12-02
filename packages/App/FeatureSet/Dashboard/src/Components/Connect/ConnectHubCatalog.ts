import PageMap from "../../Utils/PageMap";
import IconProp from "Common/Types/Icon/IconProp";
import ProductKey from "Common/Types/Product/ProductKey";
import { ProductUsage } from "Common/Types/Product/ProductUsage";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * UNIFIED "CONNECT / DATA SOURCES" HUB CATALOG (#11670).
 *
 * Answers "What do you want to connect?" grouped by real operational job, so
 * newcomers and operators never have to hunt across 20+ product pages to find
 * an install command, cloud connector, or integration.
 *
 * Pure and React-free so unit tests verify every category, route, product
 * gate, and search filter directly.
 */

export enum ConnectCategoryId {
  WebsitesAndApis = "websites-apis",
  ServersAndVms = "servers-vms",
  Kubernetes = "kubernetes",
  CloudAccounts = "cloud-accounts",
  Containers = "containers",
  Virtualization = "virtualization",
  DatabasesAndQueues = "databases-queues",
  NetworkAndStorage = "network-storage",
  ApplicationTelemetry = "application-telemetry",
  DataAndSecurity = "data-security",
  ChatAndIntegrations = "chat-integrations",
}

export interface ConnectSourceItem {
  id: string;
  category: ConnectCategoryId;
  title: string;
  description: string;
  icon: IconProp;
  iconBackgroundClassName: string;
  iconColorClassName: string;
  pageMap: PageMap;
  /*
   * Products required for this source. If `anyProductSuffices` is true, the
   * item stays visible while at least one product is enabled on the server;
   * otherwise all listed products must be enabled. Empty means always enabled.
   */
  products: ReadonlyArray<ProductKey>;
  anyProductSuffices?: boolean | undefined;
  isGuidedSetup?: boolean | undefined;
  // Search keywords (English product/protocol names, matched alongside title/description).
  keywords: ReadonlyArray<string>;
}

export interface ConnectCategoryDefinition {
  id: ConnectCategoryId;
  title: string;
  description: string;
  icon: IconProp;
}

export const CONNECT_HUB_COPY: Readonly<{
  pageTitle: string;
  pageDescription: string;
  heading: string;
  subheading: string;
  searchPlaceholder: string;
  searchLabel: string;
  allCategories: string;
  viewFleetButton: string;
  guidedSetupBadge: string;
  connectedBadge: string;
  emptyTitle: string;
  emptyDescription: string;
  clearSearch: string;
}> = {
  pageTitle: translationKey("Connect Data Sources"),
  pageDescription: translationKey(
    "Pick what you want to monitor or integrate and follow its setup guide.",
  ),
  heading: translationKey("What do you want to connect?"),
  subheading: translationKey(
    "Choose a system, cloud account, telemetry source, or integration to start sending data to OneUptime.",
  ),
  searchPlaceholder: translationKey(
    "Search servers, Kubernetes, AWS, Docker, databases, Slack…",
  ),
  searchLabel: translationKey("Search data sources"),
  allCategories: translationKey("All"),
  viewFleetButton: translationKey("View Connected Fleet"),
  guidedSetupBadge: translationKey("Guided setup"),
  connectedBadge: translationKey("In use"),
  emptyTitle: translationKey("No matching data sources"),
  emptyDescription: translationKey(
    "Try another keyword or clear your search to see every available connection.",
  ),
  clearSearch: translationKey("Clear search"),
};

export const CONNECT_CATEGORIES: ReadonlyArray<ConnectCategoryDefinition> = [
  {
    id: ConnectCategoryId.WebsitesAndApis,
    title: translationKey("Websites & APIs"),
    description: translationKey(
      "Synthetic uptime checks, API assertions, and private monitoring probes.",
    ),
    icon: IconProp.AltGlobe,
  },
  {
    id: ConnectCategoryId.ServersAndVms,
    title: translationKey("Servers & VMs"),
    description: translationKey(
      "Linux, Windows, and macOS hosts, infrastructure setup, and managed devices.",
    ),
    icon: IconProp.ServerStack,
  },
  {
    id: ConnectCategoryId.Kubernetes,
    title: translationKey("Kubernetes"),
    description: translationKey(
      "Helm agent for clusters, workloads, nodes, and project runners.",
    ),
    icon: IconProp.Kubernetes,
  },
  {
    id: ConnectCategoryId.CloudAccounts,
    title: translationKey("AWS, Azure & GCP"),
    description: translationKey(
      "Connect cloud accounts, serverless functions, and managed app platforms.",
    ),
    icon: IconProp.Cloud,
  },
  {
    id: ConnectCategoryId.Containers,
    title: translationKey("Containers"),
    description: translationKey(
      "Docker hosts, Docker Swarm clusters, and Podman hosts.",
    ),
    icon: IconProp.Docker,
  },
  {
    id: ConnectCategoryId.Virtualization,
    title: translationKey("Virtualization"),
    description: translationKey(
      "VMware vCenter, Proxmox VE, XCP-ng, and OpenStack clouds.",
    ),
    icon: IconProp.Cube,
  },
  {
    id: ConnectCategoryId.DatabasesAndQueues,
    title: translationKey("Databases & Message Queues"),
    description: translationKey(
      "PostgreSQL, MySQL, MongoDB, Redis, Kafka, RabbitMQ, and more.",
    ),
    icon: IconProp.Database,
  },
  {
    id: ConnectCategoryId.NetworkAndStorage,
    title: translationKey("Network & Storage"),
    description: translationKey(
      "SNMP devices, network discovery, Ceph clusters, storage arrays, and IoT.",
    ),
    icon: IconProp.Signal,
  },
  {
    id: ConnectCategoryId.ApplicationTelemetry,
    title: translationKey("Application Telemetry"),
    description: translationKey(
      "OpenTelemetry logs, metrics, traces, RUM, mobile apps, and LLM usage.",
    ),
    icon: IconProp.Logs,
  },
  {
    id: ConnectCategoryId.DataAndSecurity,
    title: translationKey("Data Warehouses & Security"),
    description: translationKey(
      "Data observability, data security posture, and SIEM event connectors.",
    ),
    icon: IconProp.ShieldCheck,
  },
  {
    id: ConnectCategoryId.ChatAndIntegrations,
    title: translationKey("Chat & Integrations"),
    description: translationKey(
      "Slack, Microsoft Teams, Mattermost, Git repositories, and tool imports.",
    ),
    icon: IconProp.ChatBubbleLeftRight,
  },
];

export const CONNECT_SOURCES: ReadonlyArray<ConnectSourceItem> = [
  // Websites & APIs
  {
    id: "website-api-monitor",
    category: ConnectCategoryId.WebsitesAndApis,
    title: translationKey("Website & API Monitor"),
    description: translationKey(
      "Check a URL or API around the clock and page the right person if it fails.",
    ),
    icon: IconProp.AltGlobe,
    iconBackgroundClassName: "bg-indigo-50 ring-1 ring-inset ring-indigo-200",
    iconColorClassName: "text-indigo-600",
    pageMap: PageMap.MONITOR_GUIDED_SETUP,
    products: [ProductKey.Monitors],
    isGuidedSetup: true,
    keywords: [
      "website",
      "api",
      "http",
      "https",
      "ssl",
      "ping",
      "uptime",
      "synthetic",
      "monitor",
    ],
  },
  {
    id: "custom-probe",
    category: ConnectCategoryId.WebsitesAndApis,
    title: translationKey("Custom Monitoring Probe"),
    description: translationKey(
      "Run a private probe inside your VPC or office network for internal endpoints.",
    ),
    icon: IconProp.Signal,
    iconBackgroundClassName: "bg-blue-50 ring-1 ring-inset ring-blue-200",
    iconColorClassName: "text-blue-600",
    pageMap: PageMap.MONITORS_SETTINGS_PROBES,
    products: [ProductKey.Monitors],
    keywords: ["probe", "private", "internal", "vpc", "synthetic"],
  },

  // Servers & VMs
  {
    id: "infrastructure-guided-setup",
    category: ConnectCategoryId.ServersAndVms,
    title: translationKey("Infrastructure Guided Setup"),
    description: translationKey(
      "Step-by-step setup for a server, Kubernetes cluster, cloud account, or Docker host.",
    ),
    icon: IconProp.RocketLaunch,
    iconBackgroundClassName: "bg-cyan-50 ring-1 ring-inset ring-cyan-200",
    iconColorClassName: "text-cyan-600",
    pageMap: PageMap.INFRASTRUCTURE_GUIDED_SETUP,
    products: [
      ProductKey.Hosts,
      ProductKey.Kubernetes,
      ProductKey.Cloud,
      ProductKey.Docker,
    ],
    anyProductSuffices: true,
    isGuidedSetup: true,
    keywords: [
      "infrastructure",
      "guided setup",
      "server",
      "host",
      "kubernetes",
      "cloud",
      "docker",
    ],
  },
  {
    id: "hosts-server-vm",
    category: ConnectCategoryId.ServersAndVms,
    title: translationKey("Servers & VMs (Linux, Windows, macOS)"),
    description: translationKey(
      "Install the OpenTelemetry host collector with one command for CPU, memory, disk, and logs.",
    ),
    icon: IconProp.ServerStack,
    iconBackgroundClassName: "bg-cyan-50 ring-1 ring-inset ring-cyan-200",
    iconColorClassName: "text-cyan-600",
    pageMap: PageMap.HOST_DOCUMENTATION,
    products: [ProductKey.Hosts],
    keywords: [
      "host",
      "server",
      "vm",
      "linux",
      "windows",
      "macos",
      "opamp",
      "systemd",
      "collector",
    ],
  },
  {
    id: "managed-devices",
    category: ConnectCategoryId.ServersAndVms,
    title: translationKey("Managed Devices & MDM"),
    description: translationKey(
      "Sync enrolled Android, kiosk, and fleet devices from device management platforms.",
    ),
    icon: IconProp.DevicePhoneMobile,
    iconBackgroundClassName: "bg-slate-50 ring-1 ring-inset ring-slate-200",
    iconColorClassName: "text-slate-600",
    pageMap: PageMap.INVENTORY_MANAGED_DEVICES,
    products: [ProductKey.Inventory],
    keywords: ["mdm", "esper", "android", "device", "inventory", "fleet"],
  },

  // Kubernetes
  {
    id: "kubernetes-cluster",
    category: ConnectCategoryId.Kubernetes,
    title: translationKey("Kubernetes Cluster"),
    description: translationKey(
      "Deploy the OneUptime Kubernetes agent with Helm for nodes, pods, events, and logs.",
    ),
    icon: IconProp.Kubernetes,
    iconBackgroundClassName: "bg-blue-50 ring-1 ring-inset ring-blue-200",
    iconColorClassName: "text-blue-600",
    pageMap: PageMap.KUBERNETES_DOCUMENTATION,
    products: [ProductKey.Kubernetes],
    keywords: ["k8s", "kubernetes", "helm", "eks", "gke", "aks", "openshift"],
  },
  {
    id: "project-runner",
    category: ConnectCategoryId.Kubernetes,
    title: translationKey("Project Runner"),
    description: translationKey(
      "Run automated runbooks, SSH/Bash scripts, and Kubernetes actions inside your network.",
    ),
    icon: IconProp.Terminal,
    iconBackgroundClassName: "bg-indigo-50 ring-1 ring-inset ring-indigo-200",
    iconColorClassName: "text-indigo-600",
    pageMap: PageMap.RUNBOOKS_RUNNERS,
    products: [ProductKey.Runbooks],
    keywords: ["runner", "runbook", "automation", "bash", "ssh", "kubectl"],
  },

  // AWS, Azure & GCP
  {
    id: "cloud-accounts",
    category: ConnectCategoryId.CloudAccounts,
    title: translationKey("AWS, Azure & Google Cloud Accounts"),
    description: translationKey(
      "Connect cloud accounts with read-only roles to discover resources, metrics, and costs.",
    ),
    icon: IconProp.Cloud,
    iconBackgroundClassName: "bg-sky-50 ring-1 ring-inset ring-sky-200",
    iconColorClassName: "text-sky-600",
    pageMap: PageMap.CLOUD_CONNECT,
    products: [ProductKey.Cloud],
    keywords: ["aws", "azure", "gcp", "google cloud", "iam", "cloudwatch"],
  },
  {
    id: "serverless-functions",
    category: ConnectCategoryId.CloudAccounts,
    title: translationKey("Serverless Functions"),
    description: translationKey(
      "Monitor AWS Lambda, Azure Functions, and Google Cloud Functions with OpenTelemetry.",
    ),
    icon: IconProp.Bolt,
    iconBackgroundClassName: "bg-amber-50 ring-1 ring-inset ring-amber-200",
    iconColorClassName: "text-amber-600",
    pageMap: PageMap.SERVERLESS_FUNCTIONS,
    products: [ProductKey.Serverless],
    keywords: ["serverless", "lambda", "cloud functions", "azure functions"],
  },
  {
    id: "app-platforms",
    category: ConnectCategoryId.CloudAccounts,
    title: translationKey("Managed App Platforms"),
    description: translationKey(
      "Track apps on ECS, Cloud Run, App Service, Fly.io, Render, and Heroku.",
    ),
    icon: IconProp.Layers,
    iconBackgroundClassName: "bg-teal-50 ring-1 ring-inset ring-teal-200",
    iconColorClassName: "text-teal-600",
    pageMap: PageMap.APP_PLATFORMS_OVERVIEW,
    products: [ProductKey.AppPlatforms],
    keywords: [
      "ecs",
      "cloud run",
      "app service",
      "vercel",
      "heroku",
      "paas",
      "platform",
    ],
  },

  // Containers
  {
    id: "docker-host",
    category: ConnectCategoryId.Containers,
    title: translationKey("Docker Host"),
    description: translationKey(
      "Run the OneUptime Docker agent to collect container metrics, status, and logs.",
    ),
    icon: IconProp.Docker,
    iconBackgroundClassName: "bg-sky-50 ring-1 ring-inset ring-sky-200",
    iconColorClassName: "text-sky-600",
    pageMap: PageMap.DOCKER_DOCUMENTATION,
    products: [ProductKey.Docker],
    keywords: ["docker", "container", "compose"],
  },
  {
    id: "docker-swarm",
    category: ConnectCategoryId.Containers,
    title: translationKey("Docker Swarm Cluster"),
    description: translationKey(
      "Collect Swarm nodes, services, tasks, volumes, and container logs.",
    ),
    icon: IconProp.DockerSwarm,
    iconBackgroundClassName: "bg-blue-50 ring-1 ring-inset ring-blue-200",
    iconColorClassName: "text-blue-600",
    pageMap: PageMap.DOCKER_SWARM_DOCUMENTATION,
    products: [ProductKey.DockerSwarm],
    keywords: ["docker swarm", "swarm", "containers"],
  },
  {
    id: "podman-host",
    category: ConnectCategoryId.Containers,
    title: translationKey("Podman Host"),
    description: translationKey(
      "Connect rootful or rootless Podman hosts for container telemetry and logs.",
    ),
    icon: IconProp.Cube,
    iconBackgroundClassName: "bg-purple-50 ring-1 ring-inset ring-purple-200",
    iconColorClassName: "text-purple-600",
    pageMap: PageMap.PODMAN_DOCUMENTATION,
    products: [ProductKey.Podman],
    keywords: ["podman", "containers", "systemd"],
  },

  // Virtualization
  {
    id: "vmware-vcenter",
    category: ConnectCategoryId.Virtualization,
    title: translationKey("VMware vCenter"),
    description: translationKey(
      "Monitor vCenter clusters, ESXi hosts, virtual machines, and datastores.",
    ),
    icon: IconProp.Server,
    iconBackgroundClassName: "bg-indigo-50 ring-1 ring-inset ring-indigo-200",
    iconColorClassName: "text-indigo-600",
    pageMap: PageMap.VMWARE_DOCUMENTATION,
    products: [ProductKey.VMware],
    keywords: ["vmware", "vcenter", "vsphere", "esxi", "vm"],
  },
  {
    id: "proxmox-cluster",
    category: ConnectCategoryId.Virtualization,
    title: translationKey("Proxmox VE Cluster"),
    description: translationKey(
      "Monitor Proxmox nodes, QEMU VMs, LXC containers, and storage pools.",
    ),
    icon: IconProp.ServerStack,
    iconBackgroundClassName: "bg-orange-50 ring-1 ring-inset ring-orange-200",
    iconColorClassName: "text-orange-600",
    pageMap: PageMap.PROXMOX_DOCUMENTATION,
    products: [ProductKey.Proxmox],
    keywords: ["proxmox", "pve", "qemu", "lxc", "hypervisor"],
  },
  {
    id: "xcpng-pool",
    category: ConnectCategoryId.Virtualization,
    title: translationKey("XCP-ng & Xen Orchestra"),
    description: translationKey(
      "Connect XCP-ng pools directly or through Xen Orchestra for host and VM health.",
    ),
    icon: IconProp.Cube,
    iconBackgroundClassName: "bg-emerald-50 ring-1 ring-inset ring-emerald-200",
    iconColorClassName: "text-emerald-600",
    pageMap: PageMap.XCP_NG_CONNECTIONS,
    products: [ProductKey.XcpNg],
    keywords: ["xcp-ng", "xen", "xen orchestra", "xapi", "hypervisor"],
  },
  {
    id: "openstack-cloud",
    category: ConnectCategoryId.Virtualization,
    title: translationKey("OpenStack Cloud"),
    description: translationKey(
      "Collect Nova compute, Neutron networking, Cinder storage, and Keystone health.",
    ),
    icon: IconProp.Cloud,
    iconBackgroundClassName: "bg-rose-50 ring-1 ring-inset ring-rose-200",
    iconColorClassName: "text-rose-600",
    pageMap: PageMap.OPENSTACK_DOCUMENTATION,
    products: [ProductKey.OpenStack],
    keywords: ["openstack", "nova", "neutron", "cinder", "private cloud"],
  },

  // Databases & Message Queues
  {
    id: "database-server",
    category: ConnectCategoryId.DatabasesAndQueues,
    title: translationKey("Database Server"),
    description: translationKey(
      "Monitor PostgreSQL, MySQL, MariaDB, MongoDB, SQL Server, Oracle, and Redis.",
    ),
    icon: IconProp.Database,
    iconBackgroundClassName: "bg-emerald-50 ring-1 ring-inset ring-emerald-200",
    iconColorClassName: "text-emerald-600",
    pageMap: PageMap.DATABASE_DOCUMENTATION,
    products: [ProductKey.Databases],
    keywords: [
      "database",
      "postgres",
      "postgresql",
      "mysql",
      "mariadb",
      "mongodb",
      "redis",
      "mssql",
      "oracle",
    ],
  },
  {
    id: "message-queues",
    category: ConnectCategoryId.DatabasesAndQueues,
    title: translationKey("Message Queues & Brokers"),
    description: translationKey(
      "Track Kafka, RabbitMQ, NATS, SQS, and ActiveMQ consumer lag and depth.",
    ),
    icon: IconProp.Layers,
    iconBackgroundClassName: "bg-amber-50 ring-1 ring-inset ring-amber-200",
    iconColorClassName: "text-amber-600",
    pageMap: PageMap.MESSAGE_QUEUES,
    products: [ProductKey.Queues],
    keywords: [
      "queue",
      "kafka",
      "rabbitmq",
      "nats",
      "sqs",
      "activemq",
      "broker",
    ],
  },

  // Network & Storage
  {
    id: "network-devices",
    category: ConnectCategoryId.NetworkAndStorage,
    title: translationKey("Network Devices (SNMP & Discovery)"),
    description: translationKey(
      "Discover switches, routers, firewalls, and access points over SNMP or controllers.",
    ),
    icon: IconProp.Wifi,
    iconBackgroundClassName: "bg-blue-50 ring-1 ring-inset ring-blue-200",
    iconColorClassName: "text-blue-600",
    pageMap: PageMap.NETWORK_DEVICE_DISCOVERY,
    products: [ProductKey.Network],
    keywords: [
      "network",
      "snmp",
      "switch",
      "router",
      "firewall",
      "cisco",
      "ubiquiti",
      "meraki",
    ],
  },
  {
    id: "ceph-cluster",
    category: ConnectCategoryId.NetworkAndStorage,
    title: translationKey("Ceph Storage Cluster"),
    description: translationKey(
      "Monitor Ceph OSDs, placement groups, pools, RBD, and RGW throughput.",
    ),
    icon: IconProp.Database,
    iconBackgroundClassName: "bg-rose-50 ring-1 ring-inset ring-rose-200",
    iconColorClassName: "text-rose-600",
    pageMap: PageMap.CEPH_DOCUMENTATION,
    products: [ProductKey.Ceph],
    keywords: ["ceph", "osd", "storage", "rbd", "rgw"],
  },
  {
    id: "storage-arrays",
    category: ConnectCategoryId.NetworkAndStorage,
    title: translationKey("Storage Arrays (SAN / NAS)"),
    description: translationKey(
      "Connect Pure Storage, NetApp ONTAP, Dell PowerStore, and PowerScale arrays.",
    ),
    icon: IconProp.ServerStack,
    iconBackgroundClassName: "bg-slate-50 ring-1 ring-inset ring-slate-200",
    iconColorClassName: "text-slate-600",
    pageMap: PageMap.STORAGE_ARRAYS_CONNECTIONS,
    products: [ProductKey.StorageArrays],
    keywords: [
      "storage",
      "san",
      "nas",
      "netapp",
      "pure storage",
      "powerstore",
      "powerscale",
    ],
  },
  {
    id: "iot-fleets",
    category: ConnectCategoryId.NetworkAndStorage,
    title: translationKey("IoT Fleets & Edge Gateways"),
    description: translationKey(
      "Ingest OpenTelemetry and MQTT telemetry from edge gateways and IoT fleets.",
    ),
    icon: IconProp.Signal,
    iconBackgroundClassName: "bg-teal-50 ring-1 ring-inset ring-teal-200",
    iconColorClassName: "text-teal-600",
    pageMap: PageMap.IOT_FLEETS,
    products: [ProductKey.IoT],
    keywords: ["iot", "mqtt", "edge", "gateway", "sensor"],
  },

  // Application Telemetry
  {
    id: "opentelemetry-app",
    category: ConnectCategoryId.ApplicationTelemetry,
    title: translationKey("Logs, Metrics & Traces (OpenTelemetry)"),
    description: translationKey(
      "Point your app's OpenTelemetry SDK at OneUptime and add recommended alerts.",
    ),
    icon: IconProp.Logs,
    iconBackgroundClassName: "bg-violet-50 ring-1 ring-inset ring-violet-200",
    iconColorClassName: "text-violet-600",
    pageMap: PageMap.SERVICES_GUIDED_SETUP,
    products: [
      ProductKey.Services,
      ProductKey.Logs,
      ProductKey.Metrics,
      ProductKey.Traces,
    ],
    isGuidedSetup: true,
    keywords: [
      "otel",
      "opentelemetry",
      "logs",
      "metrics",
      "traces",
      "apm",
      "exceptions",
      "profiles",
      "fluentbit",
      "syslog",
    ],
  },
  {
    id: "rum-web-mobile",
    category: ConnectCategoryId.ApplicationTelemetry,
    title: translationKey("Browser & Mobile RUM"),
    description: translationKey(
      "Capture web Core Web Vitals, session replay, and iOS/Android mobile telemetry.",
    ),
    icon: IconProp.DevicePhoneMobile,
    iconBackgroundClassName: "bg-pink-50 ring-1 ring-inset ring-pink-200",
    iconColorClassName: "text-pink-600",
    pageMap: PageMap.RUM_APPLICATIONS,
    products: [ProductKey.Rum],
    keywords: [
      "rum",
      "real user monitoring",
      "browser",
      "mobile",
      "ios",
      "android",
      "session replay",
    ],
  },
  {
    id: "llm-observability",
    category: ConnectCategoryId.ApplicationTelemetry,
    title: translationKey("AI & LLM Observability"),
    description: translationKey(
      "Track LLM latency, token cost, prompts, and errors across AI providers.",
    ),
    icon: IconProp.Sparkles,
    iconBackgroundClassName: "bg-purple-50 ring-1 ring-inset ring-purple-200",
    iconColorClassName: "text-purple-600",
    pageMap: PageMap.LLM_CONNECT,
    products: [ProductKey.Llm],
    keywords: ["llm", "ai", "openai", "anthropic", "gemini", "tokens"],
  },

  // Data Warehouses & Security
  {
    id: "data-observability",
    category: ConnectCategoryId.DataAndSecurity,
    title: translationKey("Data Warehouses & BI Tools"),
    description: translationKey(
      "Monitor Snowflake, BigQuery, Databricks, dbt pipelines, and BI dashboards.",
    ),
    icon: IconProp.ChartBar,
    iconBackgroundClassName: "bg-emerald-50 ring-1 ring-inset ring-emerald-200",
    iconColorClassName: "text-emerald-600",
    pageMap: PageMap.DATA_OBSERVABILITY_DOCUMENTATION,
    products: [ProductKey.DataObservability],
    keywords: [
      "snowflake",
      "bigquery",
      "databricks",
      "redshift",
      "dbt",
      "looker",
      "tableau",
      "warehouse",
    ],
  },
  {
    id: "data-security",
    category: ConnectCategoryId.DataAndSecurity,
    title: translationKey("Data Security & Sensitive Data Stores"),
    description: translationKey(
      "Scan object storage and data warehouses for sensitive data and access risks.",
    ),
    icon: IconProp.Lock,
    iconBackgroundClassName: "bg-amber-50 ring-1 ring-inset ring-amber-200",
    iconColorClassName: "text-amber-600",
    pageMap: PageMap.DATA_SECURITY_DOCUMENTATION,
    products: [ProductKey.DataSecurity],
    keywords: ["dspm", "pii", "data security", "s3", "gcs", "compliance"],
  },
  {
    id: "security-events",
    category: ConnectCategoryId.DataAndSecurity,
    title: translationKey("Security Event Connectors (SIEM)"),
    description: translationKey(
      "Pull security alerts and audit logs from cloud, identity, and endpoint tools.",
    ),
    icon: IconProp.ShieldCheck,
    iconBackgroundClassName: "bg-rose-50 ring-1 ring-inset ring-rose-200",
    iconColorClassName: "text-rose-600",
    pageMap: PageMap.SECURITY_EVENTS_CONNECTIONS,
    products: [ProductKey.SecurityEvents],
    keywords: [
      "siem",
      "security",
      "cloudtrail",
      "okta",
      "crowdstrike",
      "entra",
      "guardduty",
    ],
  },

  // Chat & Integrations
  {
    id: "slack",
    category: ConnectCategoryId.ChatAndIntegrations,
    title: translationKey("Slack"),
    description: translationKey(
      "Send incident and alert notifications to Slack channels and respond in-thread.",
    ),
    icon: IconProp.Slack,
    iconBackgroundClassName: "bg-purple-50 ring-1 ring-inset ring-purple-200",
    iconColorClassName: "text-purple-600",
    pageMap: PageMap.SETTINGS_SLACK_INTEGRATION,
    products: [],
    keywords: ["slack", "chat", "notifications", "workspace"],
  },
  {
    id: "microsoft-teams",
    category: ConnectCategoryId.ChatAndIntegrations,
    title: translationKey("Microsoft Teams"),
    description: translationKey(
      "Post incidents, alerts, and status updates to Microsoft Teams channels.",
    ),
    icon: IconProp.MicrosoftTeams,
    iconBackgroundClassName: "bg-indigo-50 ring-1 ring-inset ring-indigo-200",
    iconColorClassName: "text-indigo-600",
    pageMap: PageMap.SETTINGS_MICROSOFT_TEAMS_INTEGRATION,
    products: [],
    keywords: [
      "microsoft teams",
      "teams",
      "chat",
      "notifications",
      "workspace",
    ],
  },
  {
    id: "mattermost",
    category: ConnectCategoryId.ChatAndIntegrations,
    title: translationKey("Mattermost"),
    description: translationKey(
      "Connect self-hosted Mattermost channels for incident updates and commands.",
    ),
    icon: IconProp.Mattermost,
    iconBackgroundClassName: "bg-blue-50 ring-1 ring-inset ring-blue-200",
    iconColorClassName: "text-blue-600",
    pageMap: PageMap.SETTINGS_MATTERMOST_INTEGRATION,
    products: [],
    keywords: ["mattermost", "chat", "notifications", "workspace"],
  },
  {
    id: "code-repositories",
    category: ConnectCategoryId.ChatAndIntegrations,
    title: translationKey("GitHub & Code Repositories"),
    description: translationKey(
      "Connect GitHub or GitLab repositories to link stack traces and automate fixes.",
    ),
    icon: IconProp.Code,
    iconBackgroundClassName: "bg-slate-50 ring-1 ring-inset ring-slate-200",
    iconColorClassName: "text-slate-600",
    pageMap: PageMap.CODE_REPOSITORIES,
    products: [ProductKey.Code],
    keywords: ["github", "gitlab", "git", "code", "repository", "pr"],
  },
  {
    id: "import-from-tool",
    category: ConnectCategoryId.ChatAndIntegrations,
    title: translationKey("Import from Another Tool"),
    description: translationKey(
      "Bring monitors, schedules, and escalation policies over from your existing tool.",
    ),
    icon: IconProp.InboxArrowDown,
    iconBackgroundClassName: "bg-sky-50 ring-1 ring-inset ring-sky-200",
    iconColorClassName: "text-sky-600",
    pageMap: PageMap.SETTINGS_IMPORT_FROM_TOOL,
    products: [],
    keywords: [
      "import",
      "migrate",
      "pagerduty",
      "opsgenie",
      "datadog",
      "pingdom",
      "uptimerobot",
    ],
  },
];

// Whether a Connect source is enabled on this server.
export function isConnectSourceEnabled(
  item: ConnectSourceItem,
  offProducts: ReadonlyArray<ProductKey>,
): boolean {
  if (item.products.length === 0) {
    return true;
  }

  if (item.anyProductSuffices) {
    return item.products.some((product: ProductKey): boolean => {
      return !offProducts.includes(product);
    });
  }

  return item.products.every((product: ProductKey): boolean => {
    return !offProducts.includes(product);
  });
}

// Whether a Connect source's product is already in use in this project.
export function isConnectSourceInUse(
  item: ConnectSourceItem,
  usage: Partial<Record<ProductKey, ProductUsage>>,
): boolean {
  if (item.products.length === 0) {
    return false;
  }

  return item.products.some((product: ProductKey): boolean => {
    return usage[product] === ProductUsage.InUse;
  });
}

export interface ConnectCategoryGroup {
  category: ConnectCategoryDefinition;
  items: Array<ConnectSourceItem>;
}

// Visible Connect sources grouped by category, filtered by server products, category, and search.
export function getFilteredConnectGroups(data: {
  offProducts: ReadonlyArray<ProductKey>;
  selectedCategory: ConnectCategoryId | null;
  searchQuery: string;
  translate?: ((text: string) => string) | undefined;
}): Array<ConnectCategoryGroup> {
  const query: string = data.searchQuery.trim().toLowerCase();
  const translate: (text: string) => string =
    data.translate ||
    ((text: string): string => {
      return text;
    });

  const groups: Array<ConnectCategoryGroup> = [];

  for (const category of CONNECT_CATEGORIES) {
    if (data.selectedCategory && category.id !== data.selectedCategory) {
      continue;
    }

    const categoryTitleLower: string = translate(category.title).toLowerCase();

    const items: Array<ConnectSourceItem> = CONNECT_SOURCES.filter(
      (item: ConnectSourceItem): boolean => {
        if (item.category !== category.id) {
          return false;
        }

        if (!isConnectSourceEnabled(item, data.offProducts)) {
          return false;
        }

        if (!query) {
          return true;
        }

        const titleLower: string = translate(item.title).toLowerCase();
        const descLower: string = translate(item.description).toLowerCase();

        return (
          titleLower.includes(query) ||
          descLower.includes(query) ||
          categoryTitleLower.includes(query) ||
          item.title.toLowerCase().includes(query) ||
          item.keywords.some((keyword: string): boolean => {
            return keyword.toLowerCase().includes(query);
          })
        );
      },
    );

    if (items.length > 0) {
      groups.push({ category, items });
    }
  }

  return groups;
}
