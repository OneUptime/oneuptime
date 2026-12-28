export interface NavLink {
  // Stable English title — also used as a translation key.
  title: string;
  url: string;
  /*
   * A guide: a page written to be followed from its first line to its last
   * to get one job done (the Quickstart, the Self-Hosting Guide, and the
   * guides of #6821). Docs search ranks a guide above a reference page for
   * the same words (Utils/DocsSearch.ts).
   */
  isGuide?: boolean | undefined;
}

export interface NavGroup {
  // Stable English title — also used as a translation key.
  title: string;
  /*
   * The sidebar section the group is listed under, by its stable English
   * title (a translation key under navSections). Groups of one section are
   * kept together, in the order the sections are listed in DocsNavSections.
   */
  section: string;
  links: NavLink[];
}

// Localized variants used at render time.
export interface LocalizedNavLink {
  title: string;
  url: string;
}

export interface LocalizedNavGroup {
  // Canonical English title, preserved for icon lookup across languages.
  key: string;
  title: string;
  links: LocalizedNavLink[];
  // Canonical English title of the group's section, and its translation.
  sectionKey?: string | undefined;
  sectionTitle?: string | undefined;
  // The group's icon: the inner markup of a 24x24 outline SVG.
  icon?: string | undefined;
}

/*
 * The sidebar's sections, in order. They follow what a reader comes to do:
 * get started, watch their systems, respond when something breaks, look
 * into their telemetry, automate, connect other tools, build on the API,
 * administer a project, and run OneUptime themselves.
 */
export const DocsNavSections: Array<string> = [
  "Get Started",
  "Monitoring",
  "Incident Response",
  "Observability",
  "Automation & AI",
  "Integrations",
  "Developers",
  "Administration",
  "Self-Hosting",
];

/*
 * The canonical navigation tree. Titles here are English and double as
 * translation keys (see Utils/I18n.ts). URLs never change when a page moves
 * to another group or section: the dashboard, the website and search engines
 * link to them.
 */
const DocsNav: NavGroup[] = [
  {
    title: "Introduction",
    section: "Get Started",
    links: [
      {
        title: "Getting Started",
        url: "/docs/introduction/getting-started",
      },
      {
        title: "Quickstart",
        url: "/docs/introduction/quickstart",
        isGuide: true,
      },
      {
        title: "Core Concepts",
        url: "/docs/introduction/core-concepts",
      },
      {
        title: "Glossary",
        url: "/docs/introduction/glossary",
      },
      {
        title: "Which One Do I Use?",
        url: "/docs/introduction/which-one",
      },
      {
        title: "Home Page & Shortcuts",
        url: "/docs/introduction/home",
      },
      {
        title: "Your Account",
        url: "/docs/introduction/your-account",
      },
    ],
  },
  /*
   * One page per job people come to OneUptime with (#6821), each followed
   * from its first line to its last: what you will have, what you need,
   * the steps (walking the product's guided setup where there is one),
   * how to check it worked, what can go wrong and what to do next.
   * Getting Started's "What do you want to do?" opens them, and the
   * reference pages they replace for a newcomer point to them first.
   */
  {
    title: "Guides",
    section: "Get Started",
    links: [
      {
        title: "Know When Your Website or API Is Down",
        url: "/docs/guides/website-down",
        isGuide: true,
      },
      {
        title: "Get Paged by Phone, SMS or Push",
        url: "/docs/guides/paging",
        isGuide: true,
      },
      {
        title: "Publish a Status Page",
        url: "/docs/guides/status-page",
        isGuide: true,
      },
    ],
  },
  /*
   * One page per tool that Project Settings > Advanced > Import from
   * another tool brings a team, monitors or status pages over from
   * (Common/Types/ToolImport/ToolImportCatalog's docsPath).
   */
  {
    title: "Moving to OneUptime",
    section: "Get Started",
    links: [
      {
        title: "Moving from Opsgenie",
        url: "/docs/moving-to-oneuptime/opsgenie",
      },
      {
        title: "Moving from PagerDuty",
        url: "/docs/moving-to-oneuptime/pagerduty",
      },
      {
        title: "Moving from incident.io",
        url: "/docs/moving-to-oneuptime/incident-io",
      },
      {
        title: "Moving from Splunk On-Call",
        url: "/docs/moving-to-oneuptime/splunk-on-call",
      },
      {
        title: "Moving from Grafana OnCall",
        url: "/docs/moving-to-oneuptime/grafana-oncall",
      },
      {
        title: "Moving from UptimeRobot",
        url: "/docs/moving-to-oneuptime/uptimerobot",
      },
      {
        title: "Moving from Atlassian Statuspage",
        url: "/docs/moving-to-oneuptime/atlassian-statuspage",
      },
      {
        title: "Moving from Better Stack",
        url: "/docs/moving-to-oneuptime/better-stack",
      },
      {
        title: "Moving from Pingdom",
        url: "/docs/moving-to-oneuptime/pingdom",
      },
      {
        title: "Moving from StatusCake",
        url: "/docs/moving-to-oneuptime/statuscake",
      },
      {
        title: "Moving from Uptime Kuma",
        url: "/docs/moving-to-oneuptime/uptime-kuma",
      },
    ],
  },
  {
    title: "Monitor",
    section: "Monitoring",
    links: [
      {
        title: "Creating a Monitor",
        url: "/docs/monitor/create-monitor",
      },
      {
        title: "Monitor Templates",
        url: "/docs/monitor/monitor-templates",
      },
      {
        title: "Criteria & Statuses",
        url: "/docs/monitor/criteria-and-statuses",
      },
      {
        title: "Monitor Groups",
        url: "/docs/monitor/monitor-groups",
      },
      {
        title: "Website Monitor",
        url: "/docs/monitor/website-monitor",
      },
      {
        title: "API Monitor",
        url: "/docs/monitor/api-monitor",
      },
      {
        title: "Ping Monitor",
        url: "/docs/monitor/ping-monitor",
      },
      {
        title: "IP Monitor",
        url: "/docs/monitor/ip-monitor",
      },
      {
        title: "Port Monitor",
        url: "/docs/monitor/port-monitor",
      },
      {
        title: "DNS Monitor",
        url: "/docs/monitor/dns-monitor",
      },
      {
        title: "DNSSEC Monitor",
        url: "/docs/monitor/dnssec-monitor",
      },
      {
        title: "NTP Monitor",
        url: "/docs/monitor/ntp-monitor",
      },
      {
        title: "SSL Certificate Monitor",
        url: "/docs/monitor/ssl-certificate-monitor",
      },
      {
        title: "Domain Monitor",
        url: "/docs/monitor/domain-monitor",
      },
      {
        title: "Custom Code Monitor",
        url: "/docs/monitor/custom-code-monitor",
      },
      {
        title: "SQL Query Monitor",
        url: "/docs/monitor/sql-monitor",
      },
      {
        title: "Database Health Monitor",
        url: "/docs/monitor/database-health-monitor",
      },
      {
        title: "Synthetic Monitor",
        url: "/docs/monitor/synthetic-monitor",
      },
      {
        title: "Incoming Request Monitor",
        url: "/docs/monitor/incoming-request-monitor",
      },
      {
        title: "Incoming Email Monitor",
        url: "/docs/monitor/incoming-email-monitor",
      },
      {
        title: "External Status Page Monitor",
        url: "/docs/monitor/external-status-page-monitor",
      },
      {
        title: "Manual Monitor",
        url: "/docs/monitor/manual-monitor",
      },
      {
        title: "Probe Status Monitor",
        url: "/docs/monitor/probe-status-monitor",
      },
      {
        title: "JavaScript Expressions",
        url: "/docs/monitor/javascript-expression",
      },
      {
        title: "Incident & Alert Templating",
        url: "/docs/monitor/incident-alert-templating",
      },
      {
        title: "Monitor Secrets",
        url: "/docs/monitor/monitor-secrets",
      },
      {
        title: "When OneUptime Is Not Receiving Data",
        url: "/docs/monitor/when-oneuptime-is-not-receiving",
      },
    ],
  },
  /*
   * Monitors for the infrastructure an agent or a probe reports on. Each
   * page describes the monitor type - what it watches and its criteria; the
   * agent that feeds it is installed from the Infrastructure Agents pages.
   */
  {
    title: "Infrastructure Monitors",
    section: "Monitoring",
    links: [
      {
        title: "Server / VM Monitor",
        url: "/docs/monitor/server-monitor",
      },
      {
        title: "Network Device Monitor",
        url: "/docs/monitor/network-device-monitor",
      },
      {
        title: "Network Sites (Health Rollup & Uptime)",
        url: "/docs/monitor/network-sites",
      },
      {
        title: "Network Vendor Guides (Sophos, Extreme, Cambium)",
        url: "/docs/monitor/network-vendor-guides",
      },
      {
        title: "Network Traffic (NetFlow, IPFIX, sFlow)",
        url: "/docs/monitor/network-traffic",
      },
      {
        title: "Network Events (Syslog and SNMP Traps)",
        url: "/docs/monitor/network-events",
      },
      {
        title: "Kubernetes Monitor",
        url: "/docs/monitor/kubernetes-monitor",
      },
      {
        title: "Kubernetes Agent (Helm install)",
        url: "/docs/monitor/kubernetes-agent",
      },
      {
        title: "Docker Monitor",
        url: "/docs/monitor/docker-monitor",
      },
      {
        title: "Host Monitor",
        url: "/docs/monitor/host-monitor",
      },
      {
        title: "Podman Monitor",
        url: "/docs/monitor/podman-monitor",
      },
      {
        title: "Proxmox Monitor",
        url: "/docs/monitor/proxmox-monitor",
      },
      {
        title: "XCP-ng Monitor",
        url: "/docs/monitor/xcp-ng-monitor",
      },
      {
        title: "Docker Swarm Monitor",
        url: "/docs/monitor/docker-swarm-monitor",
      },
      {
        title: "Ceph Monitor",
        url: "/docs/monitor/ceph-monitor",
      },
      {
        title: "Storage Array Monitor",
        url: "/docs/monitor/storage-array-monitor",
      },
      {
        title: "IoT Device Monitor",
        url: "/docs/monitor/iot-device-monitor",
      },
      {
        title: "VMware Monitor",
        url: "/docs/monitor/vmware-monitor",
      },
      {
        title: "OpenStack Monitor",
        url: "/docs/monitor/openstack-monitor",
      },
    ],
  },
  // Monitors whose criteria run over the telemetry OneUptime ingests.
  {
    title: "Telemetry Monitors",
    section: "Monitoring",
    links: [
      {
        title: "Logs Monitor",
        url: "/docs/monitor/logs-monitor",
      },
      {
        title: "Metrics Monitor",
        url: "/docs/monitor/metrics-monitor",
      },
      {
        title: "Traces Monitor",
        url: "/docs/monitor/traces-monitor",
      },
      {
        title: "Exceptions Monitor",
        url: "/docs/monitor/exceptions-monitor",
      },
      {
        title: "Profiles Monitor",
        url: "/docs/monitor/profiles-monitor",
      },
    ],
  },
  {
    title: "SLOs",
    section: "Monitoring",
    links: [
      {
        title: "SLOs Overview",
        url: "/docs/slo/introduction",
      },
      {
        title: "Monitors and Monitor Rules",
        url: "/docs/slo/monitor-rules",
      },
      {
        title: "Request and Latency SLOs",
        url: "/docs/slo/request-slos",
      },
      {
        title: "Error Budgets",
        url: "/docs/slo/error-budget",
      },
      {
        title: "Burn Rate Alerts and Incidents",
        url: "/docs/slo/burn-rate-alerts",
      },
      {
        title: "Error Budget Policy",
        url: "/docs/slo/error-budget-policy",
      },
      {
        title: "Release Checks",
        url: "/docs/slo/release-checks",
      },
      {
        title: "SLO Metrics and Dashboards",
        url: "/docs/slo/metrics",
      },
      {
        title: "SLO Feed and Audit Logs",
        url: "/docs/slo/feed-and-audit-logs",
      },
      {
        title: "Label and Owner Rules",
        url: "/docs/slo/label-and-owner-rules",
      },
    ],
  },
  {
    title: "Probe",
    section: "Monitoring",
    links: [
      {
        title: "Custom Probes",
        url: "/docs/probe/custom-probe",
      },
      {
        title: "Incoming Request Ingress",
        url: "/docs/probe/incoming-request-ingress",
      },
      {
        title: "Packet Capture",
        url: "/docs/probe/packet-capture",
      },
    ],
  },
  {
    title: "Incidents",
    section: "Incident Response",
    links: [
      {
        title: "Incidents Overview",
        url: "/docs/incidents/index",
      },
      {
        title: "Declaring an Incident",
        url: "/docs/incidents/declaring-incidents",
      },
      {
        title: "Incident States & Severities",
        url: "/docs/incidents/states-and-severities",
      },
      {
        title: "Incident Notes, Owners & Feed",
        url: "/docs/incidents/notes-owners-and-feed",
      },
      {
        title: "Linked Alerts",
        url: "/docs/incidents/linked-alerts",
      },
      {
        title: "Episodes",
        url: "/docs/incidents/episodes",
      },
      {
        title: "Postmortems",
        url: "/docs/incidents/postmortems",
      },
      {
        title: "Incident Settings & Automation",
        url: "/docs/incidents/settings",
      },
    ],
  },
  {
    title: "Alerts",
    section: "Incident Response",
    links: [
      {
        title: "Alerts Overview",
        url: "/docs/alerts/index",
      },
      {
        title: "Alert States & Severities",
        url: "/docs/alerts/states-and-severities",
      },
      {
        title: "Alert Episodes & Grouping Rules",
        url: "/docs/alerts/episodes",
      },
      {
        title: "Alert Rules & Settings",
        url: "/docs/alerts/settings",
      },
    ],
  },
  {
    title: "On-Call",
    section: "Incident Response",
    links: [
      {
        title: "On-Call Overview",
        url: "/docs/on-call/index",
      },
      {
        title: "On-Call Policies",
        url: "/docs/on-call/policies",
      },
      {
        title: "Escalation Rules",
        url: "/docs/on-call/escalation-rules",
      },
      {
        title: "On-Call Schedules",
        url: "/docs/on-call/schedules",
      },
      {
        title: "Schedule Timeline",
        url: "/docs/on-call/schedule-timeline",
      },
      {
        title: "User Overrides",
        url: "/docs/on-call/user-overrides",
      },
      {
        title: "Calendar Feeds",
        url: "/docs/on-call/calendar-feeds",
      },
      {
        title: "Incoming Call Policy",
        url: "/docs/on-call/incoming-call-policy",
      },
      {
        title: "Phone Number Whitelist",
        url: "/docs/on-call/phone-number-whitelist",
      },
      {
        title: "Readiness & Reports",
        url: "/docs/on-call/readiness",
      },
    ],
  },
  {
    title: "Notifications",
    section: "Incident Response",
    links: [
      {
        title: "How OneUptime Reaches You",
        url: "/docs/notifications/index",
      },
      {
        title: "Notification Methods",
        url: "/docs/notifications/notification-methods",
      },
      {
        title: "How to Reach Me",
        url: "/docs/notifications/on-call-rules",
      },
      {
        title: "Notification Settings",
        url: "/docs/notifications/notification-settings",
      },
      {
        title: "Notification Logs",
        url: "/docs/notifications/notification-logs",
      },
    ],
  },
  {
    title: "Status Pages",
    section: "Incident Response",
    links: [
      {
        title: "Status Pages Overview",
        url: "/docs/status-pages/index",
      },
      {
        title: "Status Page Resources & Groups",
        url: "/docs/status-pages/resources-and-groups",
      },
      {
        title: "Status Page Branding & Domains",
        url: "/docs/status-pages/branding-and-domains",
      },
      {
        title: "Subscribers & Announcements",
        url: "/docs/status-pages/subscribers",
      },
      {
        title: "One Status Page per Audience",
        url: "/docs/status-pages/one-status-page-per-audience",
      },
      {
        title: "Public API",
        url: "/docs/status-pages/public-api",
      },
    ],
  },
  /*
   * Planned work, announced on the status pages above: the overview first,
   * so /docs/scheduled-maintenance opens it.
   */
  {
    title: "Scheduled Maintenance",
    section: "Incident Response",
    links: [
      {
        title: "Scheduled Maintenance Overview",
        url: "/docs/scheduled-maintenance/index",
      },
      {
        title: "Creating Maintenance Events",
        url: "/docs/scheduled-maintenance/creating-events",
      },
      {
        title: "Maintenance States",
        url: "/docs/scheduled-maintenance/states",
      },
      {
        title: "Templates & Recurring Events",
        url: "/docs/scheduled-maintenance/templates",
      },
      {
        title: "Maintenance Rules & Settings",
        url: "/docs/scheduled-maintenance/settings",
      },
      {
        title: "Maintenance Calendar",
        url: "/docs/scheduled-maintenance/calendar",
      },
    ],
  },
  {
    title: "Workspace Connections",
    section: "Incident Response",
    links: [
      {
        title: "Slack",
        url: "/docs/workspace-connections/slack",
      },
      {
        title: "Microsoft Teams",
        url: "/docs/workspace-connections/microsoft-teams",
      },
      {
        title: "Mattermost",
        url: "/docs/workspace-connections/mattermost",
      },
      {
        title: "Matrix",
        url: "/docs/workspace-connections/matrix",
      },
      {
        title: "Video Calls",
        url: "/docs/workspace-connections/video-calls",
      },
    ],
  },
  {
    title: "Telemetry",
    section: "Observability",
    links: [
      {
        title: "OpenTelemetry",
        url: "/docs/telemetry/open-telemetry",
      },
      // The key every sender needs, right after the guide that creates one.
      {
        title: "Ingestion Keys",
        url: "/docs/telemetry/ingestion-keys",
      },
      /*
       * Where the telemetry goes once it arrives: the services it belongs
       * to, then the explorers a reader works in and the map of how it all
       * connects, before the reference pages (search syntax, zooming) those
       * explorers share.
       */
      {
        title: "Services",
        url: "/docs/telemetry/services",
      },
      {
        title: "Logs Explorer",
        url: "/docs/telemetry/logs-explorer",
      },
      {
        title: "Traces Explorer",
        url: "/docs/telemetry/traces-explorer",
      },
      {
        title: "Metrics Explorer",
        url: "/docs/telemetry/metrics-explorer",
      },
      {
        title: "Exceptions",
        url: "/docs/telemetry/exceptions",
      },
      {
        title: "Topology",
        url: "/docs/telemetry/topology",
      },
      {
        title: "Search Syntax",
        url: "/docs/telemetry/search-syntax",
      },
      {
        title: "Zooming Into a Time Range",
        url: "/docs/telemetry/charts-and-time-ranges",
      },
      // Querying metrics with PromQL, and reading them from Grafana (#6796).
      {
        title: "PromQL",
        url: "/docs/telemetry/promql",
      },
      // Querying logs with LogQL, and reading them from Grafana (#7700).
      {
        title: "LogQL",
        url: "/docs/telemetry/logql",
      },
      {
        title: "Deploys and Changes",
        url: "/docs/telemetry/change-events",
      },
      {
        title: "Log Pipelines",
        url: "/docs/telemetry/log-pipelines",
      },
      /*
       * What happens to telemetry before and after it is stored: what is
       * dropped or masked as it arrives, then how long the rest is kept.
       */
      {
        title: "Drop Filters & Scrub Rules",
        url: "/docs/telemetry/drop-filters-and-scrub-rules",
      },
      {
        title: "Data Retention",
        url: "/docs/telemetry/data-retention",
      },
      // How much of it each project and service sends, on every install.
      {
        title: "Telemetry Usage",
        url: "/docs/telemetry/usage",
      },
      // How much of it each project and ingestion key may send in a day.
      {
        title: "Ingestion Budgets",
        url: "/docs/telemetry/ingestion-budgets",
      },
      {
        title: "Profiles",
        url: "/docs/telemetry/profiles",
      },
      {
        title: "Source Maps",
        url: "/docs/telemetry/source-maps",
      },
      /*
       * The agents and SDKs a team moving from another tool already runs,
       * sending unchanged (#6797), before the log shippers OneUptime sets up.
       */
      {
        title: "Prometheus, Loki, Splunk, Datadog & Sentry",
        url: "/docs/telemetry/compatible-endpoints",
      },
      {
        title: "Serilog (.NET)",
        url: "/docs/telemetry/serilog",
      },
      {
        title: "Fluent Bit",
        url: "/docs/telemetry/fluentbit",
      },
      {
        title: "Fluentd",
        url: "/docs/telemetry/fluentd",
      },
      {
        title: "Syslog",
        url: "/docs/telemetry/syslog",
      },
      {
        title: "Log Recording Rules",
        url: "/docs/telemetry/log-recording-rules",
      },
    ],
  },
  /*
   * Installing the agents and collectors that send a platform's telemetry.
   * The pages keep their /docs/telemetry/ URLs.
   */
  {
    title: "Infrastructure Agents",
    section: "Observability",
    links: [
      // Adding a host in one command, and the configs OneUptime sends it.
      {
        title: "Hosts",
        url: "/docs/telemetry/hosts",
      },
      {
        title: "Hosts Without an Agent",
        url: "/docs/telemetry/hosts-agentless",
      },
      {
        title: "Host OpenTelemetry Collector",
        url: "/docs/telemetry/host-otel-collector",
      },
      {
        title: "Active Directory",
        url: "/docs/telemetry/active-directory",
        isGuide: true,
      },
      {
        title: "Kubernetes Agent",
        url: "/docs/telemetry/kubernetes-agent",
      },
      {
        title: "Kubernetes Cost Observability",
        url: "/docs/telemetry/kubernetes-cost",
      },
      {
        title: "Docker Agent",
        url: "/docs/telemetry/docker-host",
      },
      {
        title: "IoT Devices",
        url: "/docs/telemetry/iot-devices",
      },
      // Kiosks, POS terminals and other Android devices an organization owns.
      {
        title: "Android Agent",
        url: "/docs/telemetry/android-agent",
      },
      {
        title: "Podman Agent",
        url: "/docs/telemetry/podman-host",
      },
      {
        title: "Proxmox Agent",
        url: "/docs/telemetry/proxmox",
      },
      {
        title: "XCP-ng Agent",
        url: "/docs/telemetry/xcp-ng",
      },
      {
        title: "XCP-ng Without an Agent",
        url: "/docs/telemetry/xcp-ng-agentless",
      },
      {
        title: "Ceph Agent",
        url: "/docs/telemetry/ceph",
      },
      {
        title: "Storage Array Agent",
        url: "/docs/telemetry/storage-arrays",
      },
      {
        title: "Docker Swarm Agent",
        url: "/docs/telemetry/docker-swarm",
      },
      {
        title: "VMware Agent",
        url: "/docs/telemetry/vmware",
      },
      {
        title: "VMware Without an Agent",
        url: "/docs/telemetry/vmware-agentless",
      },
      {
        title: "Databases",
        url: "/docs/telemetry/databases",
      },
      {
        title: "Queues",
        url: "/docs/telemetry/queues",
      },
      {
        title: "Serverless Functions",
        url: "/docs/telemetry/serverless-functions",
      },
      {
        title: "OpenStack Agent",
        url: "/docs/telemetry/openstack",
      },
      {
        title: "OpenStack Without an Agent",
        url: "/docs/telemetry/openstack-agentless",
      },
      {
        title: "OpenStack by Deployment Tool",
        url: "/docs/telemetry/openstack-deployment-tools",
      },
      {
        title: "Very Large OpenStack Clouds",
        url: "/docs/telemetry/openstack-very-large-clouds",
      },
    ],
  },
  /*
   * The two products the Dashboard has for the clouds, as its products menu
   * has them. App Platforms: the apps a managed app or container platform
   * runs, one page per platform right under the hub, so the sidebar mirrors
   * the platform picker on the in-app guide - the three container platforms
   * with their own pages, then the rest, then the shared troubleshooting
   * page. Cloud: the AWS, Azure and Google Cloud accounts connected from the
   * dashboard (Cloud > Connect), and every IaaS and PaaS resource in them,
   * discovered from Azure Monitor, CloudWatch and Cloud Monitoring.
   */
  {
    title: "App Platforms",
    section: "Observability",
    links: [
      {
        title: "Cloud Environments",
        url: "/docs/telemetry/cloud-environments",
      },
      {
        title: "AWS ECS / Fargate",
        url: "/docs/telemetry/cloud-aws-ecs",
      },
      {
        title: "Google Cloud Run",
        url: "/docs/telemetry/cloud-gcp-cloud-run",
      },
      {
        title: "Azure Container Apps",
        url: "/docs/telemetry/cloud-azure-container-apps",
      },
      {
        title: "Other Cloud Platforms",
        url: "/docs/telemetry/cloud-other-platforms",
      },
      {
        title: "Cloud Troubleshooting",
        url: "/docs/telemetry/cloud-troubleshooting",
      },
    ],
  },
  {
    title: "Cloud",
    section: "Observability",
    links: [
      {
        title: "Connect a Cloud Account",
        url: "/docs/telemetry/cloud-accounts",
      },
      {
        title: "Cloud Resources (IaaS & PaaS)",
        url: "/docs/telemetry/cloud-resources",
      },
      {
        title: "Cloud Costs and Savings",
        url: "/docs/telemetry/cloud-costs",
      },
      {
        title: "Cloud Cost Allocation",
        url: "/docs/telemetry/cloud-cost-allocation",
      },
      {
        title: "Stream CloudWatch Metrics and Logs",
        url: "/docs/telemetry/cloud-streaming",
      },
      {
        title: "Stream Azure Monitor Metrics and Logs",
        url: "/docs/telemetry/cloud-streaming-azure",
      },
      {
        title: "Stream Google Cloud Logs",
        url: "/docs/telemetry/cloud-streaming-google-cloud",
      },
      {
        title: "Block Addresses in AWS WAF",
        url: "/docs/telemetry/cloud-aws-waf-blocklist",
      },
      {
        title: "Block Addresses in Azure WAF",
        url: "/docs/telemetry/cloud-azure-waf-blocklist",
      },
      {
        title: "Block Addresses in Cloud Armor",
        url: "/docs/telemetry/cloud-armor-blocklist",
      },
    ],
  },
  {
    title: "AI Observability",
    section: "Observability",
    links: [
      {
        title: "AI / LLM Observability",
        url: "/docs/telemetry/ai-llm-observability",
      },
      {
        title: "AI Provider Accounts",
        url: "/docs/telemetry/ai-provider-accounts",
      },
      {
        title: "Company AI Tools",
        url: "/docs/telemetry/ai-company-tools",
      },
      {
        title: "AI Coding Assistants",
        url: "/docs/telemetry/ai-coding-assistants",
      },
      {
        title: "Claude Code",
        url: "/docs/telemetry/claude-code",
      },
      {
        title: "Cursor",
        url: "/docs/telemetry/cursor",
      },
      {
        title: "OpenAI Codex",
        url: "/docs/telemetry/openai-codex",
      },
      {
        title: "Gemini CLI & GitHub Copilot",
        url: "/docs/telemetry/gemini-cli-and-copilot",
      },
      {
        title: "AI Gateways (LiteLLM, Portkey)",
        url: "/docs/telemetry/ai-gateways",
      },
      {
        title: "AI Agent Circuit Breakers",
        url: "/docs/telemetry/ai-agent-circuit-breaker",
      },
    ],
  },
  {
    title: "Security",
    section: "Observability",
    links: [
      {
        title: "Get Started with Security",
        url: "/docs/telemetry/security-getting-started",
      },
      {
        title: "Security Events (SIEM)",
        url: "/docs/telemetry/security-events",
      },
      {
        title: "Security Cases and Playbooks (SOAR)",
        url: "/docs/telemetry/security-cases",
      },
      {
        title: "Automatic Response",
        url: "/docs/telemetry/security-automatic-response",
      },
      {
        title: "Blocklist Feeds for Firewalls and Proxies",
        url: "/docs/telemetry/blocklist-feeds",
      },
      {
        title: "Entity Risk (Risk-Based Alerting)",
        url: "/docs/telemetry/security-entity-risk",
      },
      {
        title: "Connected Signals",
        url: "/docs/telemetry/security-connected-signals",
      },
      {
        title: "Threat Intelligence (STIX/TAXII)",
        url: "/docs/telemetry/threat-intelligence",
      },
      {
        title: "OneUptime AI in Security",
        url: "/docs/telemetry/security-ai",
      },
    ],
  },
  /*
   * Data Security (DSPM) is its own product beside Security Operations: the
   * sensitive data a project keeps in its buckets, databases and telemetry,
   * what is wrong with how it is kept, and the frameworks it is held to. The
   * Dashboard's Data Security pages link to its overview.
   */
  {
    title: "Data Security",
    section: "Observability",
    links: [
      {
        title: "Data Security Overview",
        url: "/docs/data-security/index",
      },
      {
        title: "Set Up Data Security",
        url: "/docs/data-security/setup",
      },
      {
        title: "Sensitive Data Types",
        url: "/docs/data-security/data-types",
      },
      {
        title: "Data Security Checks & Issues",
        url: "/docs/data-security/checks-and-issues",
      },
      {
        title: "Sensitive Data in Telemetry",
        url: "/docs/data-security/telemetry",
      },
      {
        title: "Data Flows, Access & Residency",
        url: "/docs/data-security/flows-access-residency",
      },
      {
        title: "Data Security Compliance",
        url: "/docs/data-security/compliance",
      },
      {
        title: "Data Security Integrations",
        url: "/docs/data-security/integrations",
      },
      {
        title: "OneUptime AI in Data Security",
        url: "/docs/data-security/ai",
      },
    ],
  },
  /*
   * Data Observability is its own product beside Data Security: whether the
   * data in a project's databases and warehouses is fresh, right and
   * whole, where it comes from, and who relies on it. The Dashboard's Data
   * Observability pages link to its overview.
   */
  {
    title: "Data Observability",
    section: "Observability",
    links: [
      {
        title: "Data Observability Overview",
        url: "/docs/data-observability/index",
      },
      {
        title: "Connect a Database",
        url: "/docs/data-observability/connect",
      },
      {
        title: "Table Health",
        url: "/docs/data-observability/table-health",
      },
      {
        title: "Checks and Reconciliations",
        url: "/docs/data-observability/checks",
      },
      {
        title: "Lineage and Pipelines",
        url: "/docs/data-observability/lineage-and-pipelines",
      },
      {
        title: "Data Products",
        url: "/docs/data-observability/data-products",
      },
      {
        title: "OneUptime AI and the API",
        url: "/docs/data-observability/ai-and-api",
      },
    ],
  },
  /*
   * RUM is its own product surface in the dashboard (Resources → Real User
   * Monitoring) with applications, rules, clients and session replay — not
   * just one more "how to send telemetry from X" recipe — so it gets its own
   * group rather than a single entry inside Telemetry. Session Replay keeps
   * its /docs/telemetry/session-replay URL; only its position in the nav
   * moved, so inbound links are unaffected.
   */
  {
    title: "Real User Monitoring",
    section: "Observability",
    links: [
      {
        title: "RUM Overview",
        url: "/docs/rum/index",
      },
      {
        title: "Browser Setup",
        url: "/docs/rum/browser-setup",
      },
      {
        title: "Mobile Setup",
        url: "/docs/rum/mobile-setup",
      },
      {
        title: "Android Setup",
        url: "/docs/rum/android-setup",
      },
      {
        title: "Core Web Vitals",
        url: "/docs/rum/web-vitals",
      },
      {
        title: "Product Analytics",
        url: "/docs/rum/product-analytics",
      },
      {
        title: "Managing Applications",
        url: "/docs/rum/applications",
      },
      {
        title: "Session Replay",
        url: "/docs/telemetry/session-replay",
      },
      {
        title: "Session Replay Troubleshooting",
        url: "/docs/rum/session-replay-troubleshooting",
      },
      {
        title: "RUM Troubleshooting",
        url: "/docs/rum/troubleshooting",
      },
    ],
  },
  {
    title: "Dashboards",
    section: "Observability",
    links: [
      {
        title: "Dashboards Overview",
        url: "/docs/dashboards/index",
      },
      {
        title: "Authoring a Dashboard",
        url: "/docs/dashboards/authoring",
      },
      {
        title: "Dashboard Widgets",
        url: "/docs/dashboards/widgets",
      },
      {
        title: "Dashboard Variables & Filters",
        url: "/docs/dashboards/variables",
      },
      {
        title: "External Data Sources",
        url: "/docs/dashboards/data-sources",
      },
      {
        title: "Import from Grafana and Datadog",
        url: "/docs/dashboards/import",
      },
      {
        title: "Sharing & Public Dashboards",
        url: "/docs/dashboards/sharing",
      },
      {
        title: "Dashboard Playlists",
        url: "/docs/dashboards/playlists",
      },
      {
        title: "Dashboard Configuration & Permissions",
        url: "/docs/dashboards/configuration",
      },
    ],
  },
  {
    title: "Inventory",
    section: "Observability",
    links: [
      {
        title: "Inventory Overview",
        url: "/docs/inventory/overview",
      },
      {
        title: "Inventory Custom Fields",
        url: "/docs/inventory/custom-fields",
      },
      {
        title: "Exporting to a CMDB",
        url: "/docs/inventory/cmdb-sync",
      },
    ],
  },
  {
    title: "Runbooks",
    section: "Automation & AI",
    links: [
      {
        title: "Runbooks Overview",
        url: "/docs/runbooks/index",
      },
      {
        title: "Authoring a Runbook",
        url: "/docs/runbooks/authoring",
      },
      {
        title: "Runbook Rules",
        url: "/docs/runbooks/rules",
      },
      {
        title: "Running a Runbook",
        url: "/docs/runbooks/running",
      },
      {
        title: "Runbook Triggers",
        url: "/docs/runbooks/triggers",
      },
      {
        title: "Runbook Variables",
        url: "/docs/runbooks/variables",
      },
      {
        title: "Runners",
        url: "/docs/runbooks/agents",
      },
      {
        title: "Runbook Configuration & Safety",
        url: "/docs/runbooks/configuration",
      },
    ],
  },
  {
    title: "Forms",
    section: "Automation & AI",
    links: [
      {
        title: "Forms Overview",
        url: "/docs/forms/index",
      },
      {
        title: "Building a Form",
        url: "/docs/forms/building",
      },
      {
        title: "What a Submission Creates",
        url: "/docs/forms/on-submit",
      },
      {
        title: "Following Up on a Submission",
        url: "/docs/forms/follow-ups",
      },
      {
        title: "Sharing & Security",
        url: "/docs/forms/sharing-and-security",
      },
    ],
  },
  {
    title: "Workflows",
    section: "Automation & AI",
    links: [
      {
        title: "Workflows Overview",
        url: "/docs/workflows/index",
      },
      {
        title: "Authoring a Workflow",
        url: "/docs/workflows/authoring",
      },
      {
        title: "Workflow Triggers",
        url: "/docs/workflows/triggers",
      },
      {
        title: "Workflow Components",
        url: "/docs/workflows/components",
      },
      {
        title: "Workflow Variables",
        url: "/docs/workflows/variables",
      },
      {
        // The Dashboard menu item is Logs → Runs; the page keeps its URL.
        title: "Workflow Runs",
        url: "/docs/workflows/runs-and-logs",
      },
      {
        title: "Workflow Configuration & Safety",
        url: "/docs/workflows/configuration",
      },
    ],
  },
  {
    title: "AI",
    section: "Automation & AI",
    links: [
      {
        title: "Ask AI",
        url: "/docs/ai/ask-ai",
      },
      {
        title: "AI SRE",
        url: "/docs/ai/ai-sre",
      },
      {
        title: "Infrastructure AI Agents",
        url: "/docs/ai/infrastructure-ai-agents",
      },
      {
        title: "Code",
        url: "/docs/ai/ai-agent",
      },
      {
        title: "GitHub App",
        url: "/docs/ai/github-app",
      },
      {
        title: "LLM Providers",
        url: "/docs/ai/llm-provider",
      },
      {
        title: "Microsoft Foundry",
        url: "/docs/ai/microsoft-foundry",
      },
      {
        title: "AI Context",
        url: "/docs/ai/ai-context",
      },
      {
        title: "External MCP Servers",
        url: "/docs/ai/external-mcp-servers",
      },
      {
        title: "MCP Server",
        url: "/docs/ai/mcp-server",
      },
    ],
  },
  {
    title: "Integrations",
    section: "Integrations",
    links: [
      {
        title: "Integrations Overview",
        url: "/docs/integrations/index",
      },
      {
        title: "Zabbix",
        url: "/docs/integrations/zabbix",
      },
      {
        title: "Jira",
        url: "/docs/integrations/jira",
      },
      {
        title: "PagerDuty",
        url: "/docs/integrations/pagerduty",
      },
      {
        title: "Opsgenie",
        url: "/docs/integrations/opsgenie",
      },
      {
        title: "ServiceNow",
        url: "/docs/integrations/servicenow",
      },
      {
        title: "Microsoft Dynamics 365",
        url: "/docs/integrations/microsoft-dynamics-365",
      },
      {
        title: "Prometheus Alertmanager",
        url: "/docs/integrations/prometheus-alertmanager",
      },
      {
        title: "Grafana",
        url: "/docs/integrations/grafana",
      },
      {
        title: "Datadog",
        url: "/docs/integrations/datadog",
      },
      {
        title: "New Relic",
        url: "/docs/integrations/new-relic",
      },
      {
        title: "Huntress",
        url: "/docs/integrations/huntress",
      },
      {
        title: "Google SecOps",
        url: "/docs/integrations/google-secops",
      },
      {
        title: "Microsoft Sentinel",
        url: "/docs/integrations/microsoft-sentinel",
      },
      {
        title: "Microsoft Defender XDR",
        url: "/docs/integrations/microsoft-defender-xdr",
      },
      {
        title: "CrowdStrike Falcon",
        url: "/docs/integrations/crowdstrike-falcon",
      },
      {
        title: "Splunk Enterprise Security",
        url: "/docs/integrations/splunk",
      },
      {
        title: "Elastic Security",
        url: "/docs/integrations/elastic-security",
      },
      {
        title: "AWS Security Hub",
        url: "/docs/integrations/aws-security-hub",
      },
      {
        title: "Okta System Log",
        url: "/docs/integrations/okta",
      },
      {
        title: "Microsoft Entra ID",
        url: "/docs/integrations/microsoft-entra-id",
      },
      {
        title: "Google Workspace",
        url: "/docs/integrations/google-workspace",
      },
      {
        title: "Cloudflare",
        url: "/docs/integrations/cloudflare",
      },
      {
        title: "CrowdSec",
        url: "/docs/integrations/crowdsec",
      },
      {
        title: "NeuVector",
        url: "/docs/integrations/neuvector",
      },
      {
        title: "GitHub",
        url: "/docs/integrations/github",
      },
      {
        title: "GitLab",
        url: "/docs/integrations/gitlab",
      },
      {
        title: "Discord",
        url: "/docs/integrations/discord",
      },
      {
        title: "Telegram",
        url: "/docs/integrations/telegram",
      },
      {
        title: "IRC",
        url: "/docs/integrations/irc",
      },
      {
        title: "Vercel",
        url: "/docs/integrations/vercel",
      },
    ],
  },
  {
    title: "API Reference",
    section: "Developers",
    links: [
      {
        title: "OneUptime API Reference",
        url: "/docs/api-reference/api-reference",
      },
    ],
  },
  {
    title: "CLI",
    section: "Developers",
    links: [
      {
        title: "CLI Overview",
        url: "/docs/cli/index",
      },
      {
        title: "Authentication",
        url: "/docs/cli/authentication",
      },
      {
        title: "Resource Operations",
        url: "/docs/cli/resource-operations",
      },
      {
        title: "Output Formats",
        url: "/docs/cli/output-formats",
      },
      {
        title: "Scripting & CI/CD",
        url: "/docs/cli/scripting",
      },
      {
        title: "CLI for AI Agents",
        url: "/docs/cli/ai-agents",
      },
      {
        title: "Command Reference",
        url: "/docs/cli/command-reference",
      },
    ],
  },
  {
    title: "Terraform Provider",
    section: "Developers",
    links: [
      {
        title: "Terraform Overview",
        url: "/docs/terraform/index",
      },
      {
        title: "Quick Start",
        url: "/docs/terraform/quick-start",
      },
      {
        title: "Complete Guide",
        url: "/docs/terraform/complete-guide",
      },
      {
        title: "Monitor Steps",
        url: "/docs/terraform/monitor-steps",
      },
      {
        title: "People and Teams",
        url: "/docs/terraform/people-and-teams",
      },
      {
        title: "Examples",
        url: "/docs/terraform/examples",
      },
      {
        title: "Importing Resources",
        url: "/docs/terraform/importing-resources",
      },
      {
        title: "Troubleshooting",
        url: "/docs/terraform/troubleshooting",
      },
      {
        title: "Self-Hosted Setup",
        url: "/docs/terraform/self-hosted",
      },
      {
        title: "Registry Usage",
        url: "/docs/terraform/registry",
      },
      {
        title: "OpenTofu",
        url: "/docs/terraform/opentofu",
      },
    ],
  },
  {
    title: "Crossplane Provider",
    section: "Developers",
    links: [
      {
        title: "Crossplane Overview",
        url: "/docs/crossplane/index",
      },
      {
        title: "Managing Resources",
        url: "/docs/crossplane/managing-resources",
      },
    ],
  },
  {
    title: "Users & Permissions",
    section: "Administration",
    links: [
      {
        title: "Users, Teams & Permissions",
        url: "/docs/permissions/index",
      },
      {
        title: "Inviting People",
        url: "/docs/permissions/inviting-people",
      },
      {
        title: "Permission Reference",
        url: "/docs/permissions/reference",
      },
    ],
  },
  {
    title: "Identity",
    section: "Administration",
    links: [
      {
        title: "SSO",
        url: "/docs/identity/sso",
      },
      {
        title: "Global SSO",
        url: "/docs/identity/global-sso",
      },
      {
        title: "SCIM",
        url: "/docs/identity/scim",
      },
    ],
  },
  {
    title: "Configuration",
    section: "Administration",
    links: [
      {
        title: "Project Settings",
        url: "/docs/configuration/project-settings",
      },
      {
        title: "Billing & Usage",
        url: "/docs/configuration/billing",
      },
      {
        title: "Audit Logs",
        url: "/docs/configuration/audit-logs",
      },
      {
        title: "Audit Log Export",
        url: "/docs/configuration/audit-log-export",
      },
      {
        title: "IP Addresses",
        url: "/docs/configuration/ip-addresses",
      },
      {
        title: "Label and Owner Rules",
        url: "/docs/configuration/label-and-owner-rules",
      },
      {
        title: "Import and Export Label Rules",
        url: "/docs/configuration/label-rule-import-export",
      },
      {
        title: "Run Rules on Existing Resources",
        url: "/docs/configuration/run-rules-now",
      },
    ],
  },
  {
    title: "Emails",
    section: "Administration",
    links: [
      {
        title: "SMTP",
        url: "/docs/emails/smtp",
      },
      {
        title: "Email Providers",
        url: "/docs/emails/email-providers",
      },
      {
        title: "Notification Rollup",
        url: "/docs/emails/notification-rollup",
      },
    ],
  },
  {
    title: "Mobile & Desktop Apps",
    section: "Administration",
    links: [
      {
        title: "Apps Overview",
        url: "/docs/mobile-desktop-apps/index",
      },
      {
        title: "Android Installation",
        url: "/docs/mobile-desktop-apps/android-installation",
      },
      {
        title: "iOS Installation",
        url: "/docs/mobile-desktop-apps/ios-installation",
      },
      {
        title: "Windows Installation",
        url: "/docs/mobile-desktop-apps/windows-installation",
      },
      {
        title: "macOS Installation",
        url: "/docs/mobile-desktop-apps/macos-installation",
      },
      {
        title: "Linux Installation",
        url: "/docs/mobile-desktop-apps/linux-installation",
      },
      {
        title: "FAQ & Troubleshooting",
        url: "/docs/mobile-desktop-apps/faq-troubleshooting",
      },
    ],
  },
  {
    title: "Installation",
    section: "Self-Hosting",
    links: [
      /*
       * The Self-Hosting Guide first: /docs/installation opens a category's
       * first page, and people who type it want to install OneUptime. It
       * goes from an empty server to one that has sent a test email and can
       * page, and leads to Docker Compose and the chart's docs for detail.
       * Running OneUptime from source, to work on it, comes last.
       */
      {
        title: "Self-Hosting Guide",
        url: "/docs/installation/self-hosting-guide",
        isGuide: true,
      },
      {
        title: "Docker Compose",
        url: "/docs/installation/docker-compose",
      },
      {
        title: "Upgrading",
        url: "/docs/installation/upgrading",
      },
      // The Enterprise Edition's backups of PostgreSQL and ClickHouse, set up in the Admin Dashboard.
      {
        title: "Backups",
        url: "/docs/installation/backups",
      },
      /*
       * The server's own page for a Kubernetes install: the chart, and how
       * to back up its data (#9438), which Server Setup opens on Kubernetes.
       * It links the chart's own docs on Artifact Hub, where this link went.
       */
      {
        title: "Kubernetes and Helm",
        url: "/docs/installation/kubernetes",
      },
      // An installation to a new server, from Docker Compose to the chart, to a new cluster, or onto a managed PostgreSQL (#12898).
      {
        title: "Move OneUptime",
        url: "/docs/installation/move",
      },
      // What losing each volume costs, how much each backup can lose, and how to rehearse a restore (#12906).
      {
        title: "Disaster Recovery",
        url: "/docs/installation/disaster-recovery",
      },
      // A cluster with no route to the internet: a release's images and signed chart, carried across.
      {
        title: "Air-Gapped Installation",
        url: "/docs/installation/air-gapped",
      },
      {
        title: "Cloud Marketplaces",
        url: "/docs/installation/cloud-marketplaces",
      },
      {
        title: "Sizing & Capacity Planning",
        url: "/docs/installation/sizing",
      },
      {
        title: "Local Development",
        url: "/docs/installation/local-development",
      },
    ],
  },
  {
    title: "Self Hosted",
    section: "Self-Hosting",
    links: [
      {
        title: "Slack Integration",
        url: "/docs/self-hosted/slack-integration",
      },
      {
        title: "Microsoft Teams Integration",
        url: "/docs/self-hosted/microsoft-teams-integration",
      },
      {
        title: "Twilio Integration",
        url: "/docs/self-hosted/twilio-integration",
      },
      {
        title: "SMS and Call Providers",
        url: "/docs/self-hosted/sms-and-call-providers",
      },
      {
        title: "Air-Gapped SMS and Calls",
        url: "/docs/self-hosted/air-gapped-sms-and-calls",
      },
      {
        title: "SMS and Call Gateway",
        url: "/docs/self-hosted/sms-and-call-gateway",
      },
      {
        title: "Telegram Integration",
        url: "/docs/self-hosted/telegram-integration",
      },
      {
        title: "WhatsApp Integration",
        url: "/docs/self-hosted/whatsapp-integration",
      },
      {
        title: "GitHub Integration",
        url: "/docs/self-hosted/github-integration",
      },
      {
        title: "Push Notifications",
        url: "/docs/self-hosted/push-notifications",
      },
      {
        title: "Custom Notification Channels",
        url: "/docs/self-hosted/custom-notification-channels",
      },
      // What OneUptime records about the notifications it sends, and the SLOs to set on it.
      {
        title: "Notification Delivery Metrics",
        url: "/docs/self-hosted/notification-delivery-metrics",
      },
      // OneUptime's own telemetry: turning it on, where to send it, what to alert on, and every metric (#12832).
      {
        title: "Monitor OneUptime",
        url: "/docs/self-hosted/monitor-oneuptime",
      },
      {
        title: "SendGrid Inbound Email",
        url: "/docs/self-hosted/sendgrid-inbound-email",
      },
      {
        title: "Private Network Access",
        url: "/docs/self-hosted/private-network-access",
      },
      {
        title: "Behind a VPN or Firewall",
        url: "/docs/self-hosted/behind-a-firewall",
      },
      // How long a sign-in lasts (Enterprise Edition).
      {
        title: "Session Length",
        url: "/docs/self-hosted/session-length",
      },
      // Where the server sends its people for help, and what it hides (#10864-#10866).
      {
        title: "Help and Support",
        url: "/docs/self-hosted/help-and-support",
      },
      // ClickHouse's disk: what master admins are told as it fills, and pruning (#12783).
      {
        title: "ClickHouse Disk",
        url: "/docs/self-hosted/clickhouse-disk",
      },
      // What the daily update and security advisory check sends, and how to turn it off.
      {
        title: "Update and Security Checks",
        url: "/docs/self-hosted/update-checks",
      },
      // Every setting OneUptime reads, made from Scripts/Settings/Config/Settings/ (#12879).
      {
        title: "Settings Reference",
        url: "/docs/self-hosted/settings-reference",
      },
      {
        title: "Architecture",
        url: "/docs/self-hosted/architecture",
      },
      // Each finding of OneUptime Health: how to confirm and fix it, on Docker Compose and Kubernetes (#12794).
      {
        title: "OneUptime Health",
        url: "/docs/self-hosted/oneuptime-health",
      },
      {
        title: "Enterprise Edition",
        url: "/docs/self-hosted/enterprise",
      },
      // Verifying the images and the chart: signatures, SBOMs, provenance and vulnerability reports.
      {
        title: "Supply Chain Security",
        url: "/docs/self-hosted/supply-chain-security",
      },
      // Least privilege, network, identity, audit and FIPS 140, for regulated networks.
      {
        title: "Hardening Guide",
        url: "/docs/self-hosted/hardening",
      },
      // ENCRYPTION_SECRET: what it protects, and what to do when it does not match the database.
      {
        title: "Secrets",
        url: "/docs/self-hosted/secrets",
      },
      {
        title: "NIST SP 800-53 Mapping",
        url: "/docs/self-hosted/nist-800-53",
      },
    ],
  },
];

export default DocsNav;
