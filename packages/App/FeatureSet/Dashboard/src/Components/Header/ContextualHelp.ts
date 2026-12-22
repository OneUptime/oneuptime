export const HELP_CONTEXTUAL_DOCS_ID: string = "contextual-docs";

export interface ContextualHelpDoc {
  // Product title key already translated across all Dashboard locale files.
  productTitle: string;
  // Relative docs path under DOCS_URL (verified against Docs/Utils/Nav.ts).
  docsPage: string;
}

/*
 * Maps top-level Dashboard route segments (`/dashboard/<projectId>/<segment>`)
 * to the matching documentation page under DOCS_URL so the Help menu surfaces
 * a direct "Docs: <Product>" link for the page the user is currently viewing.
 * Home and non-product routes return null so Help keeps its default list there.
 */
export const CONTEXTUAL_HELP_DOCS_BY_ROUTE: Readonly<
  Record<string, ContextualHelpDoc>
> = {
  monitors: {
    productTitle: "Monitors",
    docsPage: "monitor/create-monitor",
  },
  "monitor-groups": {
    productTitle: "Monitors",
    docsPage: "monitor/monitor-groups",
  },
  incidents: {
    productTitle: "Incidents",
    docsPage: "incidents/index",
  },
  alerts: {
    productTitle: "Alerts",
    docsPage: "alerts/index",
  },
  "on-call-duty": {
    productTitle: "On-Call",
    docsPage: "on-call/index",
  },
  "status-pages": {
    productTitle: "Status Pages",
    docsPage: "status-pages/index",
  },
  "scheduled-maintenance-events": {
    productTitle: "Scheduled Maintenance",
    docsPage: "scheduled-maintenance/index",
  },
  slos: {
    productTitle: "SLOs",
    docsPage: "slo/introduction",
  },
  logs: {
    productTitle: "Logs",
    docsPage: "telemetry/logs-explorer",
  },
  metrics: {
    productTitle: "Metrics",
    docsPage: "telemetry/metrics-explorer",
  },
  traces: {
    productTitle: "Traces",
    docsPage: "telemetry/traces-explorer",
  },
  exceptions: {
    productTitle: "Exceptions",
    docsPage: "telemetry/exceptions",
  },
  "error-tracker": {
    productTitle: "Exceptions",
    docsPage: "telemetry/exceptions",
  },
  profiles: {
    productTitle: "Profiles",
    docsPage: "telemetry/profiles",
  },
  dashboards: {
    productTitle: "Dashboards",
    docsPage: "dashboards/index",
  },
  workflows: {
    productTitle: "Workflows",
    docsPage: "workflows/index",
  },
  runbooks: {
    productTitle: "Runbooks",
    docsPage: "runbooks/index",
  },
  forms: {
    productTitle: "Forms",
    docsPage: "forms/index",
  },
  kubernetes: {
    productTitle: "Kubernetes",
    docsPage: "telemetry/kubernetes-agent",
  },
  host: {
    productTitle: "Hosts",
    docsPage: "telemetry/hosts",
  },
  docker: {
    productTitle: "Docker",
    docsPage: "telemetry/docker-host",
  },
  "docker-swarm": {
    productTitle: "Docker Swarm",
    docsPage: "telemetry/docker-swarm",
  },
  podman: {
    productTitle: "Podman",
    docsPage: "telemetry/podman-host",
  },
  proxmox: {
    productTitle: "Proxmox",
    docsPage: "telemetry/proxmox",
  },
  openstack: {
    productTitle: "OpenStack",
    docsPage: "telemetry/openstack",
  },
  vmware: {
    productTitle: "VMware",
    docsPage: "telemetry/vmware",
  },
  "xcp-ng": {
    productTitle: "XCP-ng",
    docsPage: "telemetry/xcp-ng",
  },
  ceph: {
    productTitle: "Ceph",
    docsPage: "telemetry/ceph",
  },
  "storage-arrays": {
    productTitle: "Storage Arrays",
    docsPage: "telemetry/storage-arrays",
  },
  "network-devices": {
    productTitle: "Network",
    docsPage: "monitor/network-device-monitor",
  },
  "network-sites": {
    productTitle: "Network",
    docsPage: "monitor/network-sites",
  },
  iot: {
    productTitle: "IoT",
    docsPage: "telemetry/iot-devices",
  },
  databases: {
    productTitle: "Databases",
    docsPage: "telemetry/databases",
  },
  queues: {
    productTitle: "Queues",
    docsPage: "telemetry/queues",
  },
  rum: {
    productTitle: "Real User Monitoring",
    docsPage: "rum/index",
  },
  llm: {
    productTitle: "LLM Observability",
    docsPage: "telemetry/ai-llm-observability",
  },
  "security-events": {
    productTitle: "Security Events",
    docsPage: "telemetry/security-events",
  },
  "data-security": {
    productTitle: "Data Security",
    docsPage: "data-security/index",
  },
  "data-observability": {
    productTitle: "Data Observability",
    docsPage: "data-observability/index",
  },
  service: {
    productTitle: "Services",
    docsPage: "telemetry/services",
  },
  inventory: {
    productTitle: "Inventory",
    docsPage: "inventory/overview",
  },
  cloud: {
    productTitle: "Cloud",
    docsPage: "telemetry/cloud-accounts",
  },
  "app-platforms": {
    productTitle: "App Platforms",
    docsPage: "telemetry/cloud-environments",
  },
  serverless: {
    productTitle: "Serverless",
    docsPage: "telemetry/serverless-functions",
  },
  topology: {
    productTitle: "Topology",
    docsPage: "telemetry/topology",
  },
  code: {
    productTitle: "Code",
    docsPage: "ai/ai-agent",
  },
  ai: {
    productTitle: "AI Insights",
    docsPage: "ai/ai-sre",
  },
};

export function getContextualHelpDoc(
  pathname: string,
): ContextualHelpDoc | null {
  if (!pathname) {
    return null;
  }

  const cleanPath: string = pathname.split("?")[0]?.split("#")[0] || "";
  const segments: Array<string> = cleanPath
    .split("/")
    .filter((segment: string): boolean => {
      return segment.length > 0;
    });

  if (segments.length < 3 || segments[0] !== "dashboard") {
    return null;
  }

  const section: string | undefined = segments[2]?.toLowerCase();

  if (!section) {
    return null;
  }

  return CONTEXTUAL_HELP_DOCS_BY_ROUTE[section] || null;
}
