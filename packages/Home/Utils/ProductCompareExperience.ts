import MonitorType, {
  MonitorTypeCategory,
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import {
  ToolImportCatalog,
  ToolImportSourceDefinition,
} from "Common/Types/ToolImport/ToolImportCatalog";
import ToolImportSource from "Common/Types/ToolImport/ToolImportSource";
import {
  CapabilityScorecardItem,
  Category,
  CompareGroupKey,
  Item,
  Product,
  ScorecardStatus,
} from "./ProductCompareTypes";

/*
 * Everything on a /compare/<tool> page that is not the tool's own profile
 * (ProductCompare*.ts): the outage tour, the stack the tool usually needs
 * around it, how a team moves over, the parity / gains summary of the
 * feature matrix and OneUptime's monitor catalog.
 *
 * What it says about OneUptime comes from the product itself, so it cannot
 * drift: the monitor types are read from MonitorTypeHelper, the import
 * routes from ToolImportCatalog, and every docs address is checked against
 * the docs by Tests/DocsLinks.test.ts. What it says about the other tool is
 * derived from that tool's profile (its scorecard and feature matrix), so a
 * correction there corrects this page too.
 */

export interface CompareTourStep {
  id: string;
  num: string;
  label: string;
  url: string;
  title: string;
  copy: string;
  // Why this step is different from the other tool, with its name filled in.
  contrast: string;
  // What OneUptime includes at this step, as a checklist.
  included: Array<string>;
  mock: string;
  href: string;
  cta: string;
}

export interface CompareStackExample {
  name: string;
  // The comparison page of the example tool.
  slug: string;
}

export interface CompareStackLayer {
  // The job, written the same on every page ("Status pages").
  job: string;
  // What the other tool does here, from its scorecard.
  status: ScorecardStatus;
  competitorLabel: string;
  oneuptimeLabel: string;
  // Tools teams pair the other tool with when it does not do this job.
  examples: Array<CompareStackExample>;
}

export interface CompareStack {
  layers: Array<CompareStackLayer>;
  // Jobs the other tool leaves to a second tool entirely.
  companionCount: number;
  // The other tool plus a tool for each job it leaves out.
  toolCount: number;
}

export type CompareSwitchRouteKind =
  | "importer"
  | "agent"
  | "dashboards"
  | "opentelemetry"
  | "alerts"
  | "code"
  | "monitors"
  | "branding";

export interface CompareSwitchRoute {
  kind: CompareSwitchRouteKind;
  title: string;
  description: string;
  href: string;
}

export interface CompareImportMapping {
  from: string;
  to: string;
  how: string;
}

export interface CompareImportPreviewRow {
  label: string;
  count: number;
  note: string;
}

export interface CompareImporter {
  toolName: string;
  source: ToolImportSource;
  docsHref: string;
  region: string;
  preview: Array<CompareImportPreviewRow>;
  mappings: Array<CompareImportMapping>;
}

export interface CompareSnippet {
  fileName: string;
  caption: string;
  code: string;
  href: string;
}

export interface CompareSwitchStep {
  title: string;
  description: string;
}

export interface CompareSwitchPlan {
  // One line for the hero: the fastest way over from this tool.
  heroChip: string;
  headline: string;
  intro: string;
  importer?: CompareImporter | undefined;
  snippet?: CompareSnippet | undefined;
  routes: Array<CompareSwitchRoute>;
  steps: Array<CompareSwitchStep>;
}

export interface CompareMatrixSummary {
  // Capabilities both tools have: what a team keeps when it moves.
  parity: Array<string>;
  // Capabilities OneUptime has that the other tool does not, or only partly.
  gains: Array<string>;
}

export interface CompareMonitorTypeGroup {
  label: string;
  types: Array<string>;
}

export interface CompareExperience {
  tour: Array<CompareTourStep>;
  // The tour step a visitor from this kind of tool sees first.
  initialTourStep: string;
  stack: CompareStack;
  switchPlan: CompareSwitchPlan;
  matrixSummary: CompareMatrixSummary;
  monitorTypeGroups: Array<CompareMonitorTypeGroup>;
  monitorTypeCount: number;
}

/*
 * ---------------------------------------------------------------------------
 * The outage tour: one incident, from the first failed check to the
 * customer update, as five screens of the product.
 * ---------------------------------------------------------------------------
 */

type TourStepId = "detect" | "oncall" | "respond" | "diagnose" | "communicate";

interface TourStepBase {
  id: TourStepId;
  num: string;
  label: string;
  url: string;
  title: string;
  copy: string;
  included: Array<string>;
  mock: string;
  href: string;
  cta: string;
}

const TOUR_STEPS: Array<TourStepBase> = [
  {
    id: "detect",
    num: "01",
    label: "Detect",
    url: "app.oneuptime.com/acme-commerce/monitors/checkout-api",
    title: "Catch failures across global and private probes before users do",
    copy: "Run uptime, API, SSL, DNS and multi-step Playwright checks from global locations and from probes inside your own network. A failed check opens the incident with the failing result attached.",
    included: [
      "Website, API, ping, IP, port, SSL certificate and domain checks",
      "DNS and DNSSEC monitors, plus NTP for time servers",
      "Playwright synthetic journeys and custom JavaScript checks",
      "Heartbeat and inbound email monitors for cron jobs and pipelines",
      "Kubernetes, hosts, containers, VMware, Proxmox and network devices",
      "Alerts on logs, metrics, traces, exceptions and profiles",
      "Global probes, plus private probes inside your own network",
    ],
    mock: "mock-detect",
    href: "/product/monitoring",
    cta: "Explore Monitoring",
  },
  {
    id: "oncall",
    num: "02",
    label: "On-Call",
    url: "app.oneuptime.com/acme-commerce/on-call/schedules",
    title: "Page the right person, level by level, until someone answers",
    copy: "Schedules, escalation rules and overrides decide who is paged, and each person is reached the way they chose. Paging stops the moment someone acknowledges.",
    included: [
      "Schedules with layers, hand-offs and working-hour restrictions",
      "Multi-level escalation rules that repeat until someone acknowledges",
      "User overrides for vacations, swaps and sick days",
      "Paging by phone call, SMS, WhatsApp, Telegram, email and push",
      "Slack, Microsoft Teams and Mattermost, with acknowledge and resolve in chat",
      "OneUptime On-Call app for iOS and Android that can ring through Do Not Disturb",
      "A phone number that rings whoever is on call",
      "Calendar feeds, and a readiness check of who can be reached",
    ],
    mock: "mock-oncall",
    href: "/product/on-call",
    cta: "Explore On-Call",
  },
  {
    id: "respond",
    num: "03",
    label: "Respond",
    url: "app.oneuptime.com/acme-commerce/incidents/1042",
    title: "Run the response in Slack, Teams or one shared timeline",
    copy: "Responders work the incident where they already talk: its own channel, a call one click away, runbooks to follow, and a timeline that records every step for the postmortem.",
    included: [
      "Custom incident states, severities, roles and custom fields",
      "A channel of its own in Slack, Microsoft Teams or Mattermost",
      "A video call per incident: Zoom, Google Meet, Teams or a Slack huddle",
      "Runbooks with automated steps and approvals",
      "Episodes that group related incidents into one response",
      "Postmortems from your own template or an AI draft",
      "Incident templates, owners, notes and a complete timeline",
    ],
    mock: "mock-respond",
    href: "/product/incident-management",
    cta: "Explore Incident Management",
  },
  {
    id: "diagnose",
    num: "04",
    label: "Diagnose",
    url: "app.oneuptime.com/acme-commerce/traces/4bf92f350e4736",
    title: "Jump from the alert straight to the slow span",
    copy: "Traces, logs, metrics, exceptions and profiles share one data model with the incident, so the evidence is one click from the page, not a different product away.",
    included: [
      "Distributed traces with waterfalls and service maps",
      "Log search, saved views and log pipelines",
      "Metrics with PromQL, dashboards and SLOs with burn-rate alerts",
      "Exceptions grouped with their stack traces",
      "Continuous profiling with flame graphs",
      "Real user monitoring with session replay",
      "OpenTelemetry-native, and it accepts the Datadog Agent, Sentry SDKs, Prometheus and Loki",
    ],
    mock: "mock-diagnose",
    href: "/product/observability",
    cta: "Explore Observability",
  },
  {
    id: "communicate",
    num: "05",
    label: "Inform",
    url: "status.acme-commerce.example",
    title: "Keep customers and executives updated automatically",
    copy: "Status pages show what your monitors see. Incidents, maintenance and announcements reach every subscriber on the channel they picked, with nobody copying updates between tools.",
    included: [
      "Public, private (SSO or password) and IP-restricted pages",
      "Your own domain, with SSL issued and renewed for you",
      "Subscribers by email, SMS, Slack, Microsoft Teams and webhook, plus RSS",
      "Components that change status with your monitors",
      "Scheduled maintenance and announcements",
      "Uptime history bars, an embeddable badge and custom branding",
      "Postmortems published as the incident's closing update",
    ],
    mock: "mock-communicate",
    href: "/product/status-page",
    cta: "Explore Status Pages",
  },
];

// Why each step differs, by the kind of tool on the page. {name} is the tool.
const TOUR_CONTRASTS: Record<CompareGroupKey, Record<TourStepId, string>> = {
  "incident-response": {
    detect:
      "{name} acts on the signals your monitoring tools send it. In OneUptime the checks are part of the platform, so the failing result is on the incident the moment it opens.",
    oncall:
      "The schedules, escalations and overrides you rely on in {name}, with the monitor and the telemetry behind every page one click away.",
    respond:
      "The incident channel, the call, the runbooks and the evidence live on one timeline, so nobody copies notes between tools while production is down.",
    diagnose:
      "No hop to a separate APM or log tool: traces, logs, metrics and exceptions sit on the same incident your responders are paged about.",
    communicate:
      "Status pages update from the same monitors and incidents, so customers hear about it as soon as your responders do.",
  },
  observability: {
    detect:
      "Uptime checks, synthetic journeys and telemetry monitors share one data model with your traces and logs.",
    oncall:
      "Schedules, escalations and paging sit next to the telemetry that fired the page, in the same product and the same permissions.",
    respond:
      "Incidents, runbooks and postmortems run on the same timeline as the traces and logs that explain them.",
    diagnose:
      "OpenTelemetry-native, and it also accepts the Datadog Agent, Sentry SDKs, Prometheus remote write, Loki and Splunk HEC, so trying it next to {name} is a change of URL.",
    communicate:
      "Status pages are built in and update from your monitors and incidents, with no separate status page vendor to keep in sync.",
  },
  "uptime-monitoring": {
    detect:
      "Up or down is only the start: every monitor type, from Playwright journeys to Kubernetes, opens the same incidents with the evidence attached.",
    oncall:
      "A failed check pages a real rotation, level by level, until someone acknowledges, with phone, SMS, push and chat in one place.",
    respond:
      "The incident opens with the failing check on it, and the response happens right there: owners, notes, runbooks and the postmortem.",
    diagnose:
      "When a check fails, the slow trace, the exception and the log line behind it are on the same screen, not in another product.",
    communicate:
      "Public and private status pages update from the same monitors, with subscribers by email, SMS, Slack, Teams and webhook.",
  },
  "status-pages": {
    detect:
      "Components change status from your own monitors, so the page is right before anyone edits it by hand.",
    oncall:
      "The people who fix the outage are paged from the same platform that runs the page.",
    respond:
      "The updates your responders post on the incident become the updates your subscribers read, with no copy and paste between tools.",
    diagnose:
      "Behind the page sits full telemetry, so your team can find the cause, not only announce the outage.",
    communicate:
      "Everything {name} is for, with public, private and IP-restricted pages, your own domain and subscribers on every channel.",
  },
};

// The step a visitor from each kind of tool cares about first.
const INITIAL_TOUR_STEP: Record<CompareGroupKey, TourStepId> = {
  "incident-response": "oncall",
  observability: "diagnose",
  "uptime-monitoring": "detect",
  "status-pages": "communicate",
};

const fillName: (text: string, name: string) => string = (
  text: string,
  name: string,
): string => {
  return text.split("{name}").join(name);
};

export const getCompareTour: (product: Product) => Array<CompareTourStep> = (
  product: Product,
): Array<CompareTourStep> => {
  const contrasts: Record<TourStepId, string> = TOUR_CONTRASTS[product.group];

  return TOUR_STEPS.map((step: TourStepBase): CompareTourStep => {
    return {
      ...step,
      included: [...step.included],
      contrast: fillName(contrasts[step.id], product.productName),
    };
  });
};

/*
 * ---------------------------------------------------------------------------
 * The stack: the jobs a reliability stack does, what the other tool does of
 * each (its own scorecard), and what teams pair it with for the rest.
 * ---------------------------------------------------------------------------
 */

interface StackJob {
  job: string;
  examples: Array<CompareStackExample>;
}

/*
 * The first four pillars of every scorecard, in the order every profile
 * writes them (Tests/ProductCompareExperience.test.ts holds the order): the tools a
 * team runs. The last two - AI and open source - are qualities, not tools.
 */
const STACK_JOBS: Array<StackJob> = [
  {
    job: "Uptime & synthetic monitoring",
    examples: [
      { name: "Pingdom", slug: "pingdom" },
      { name: "UptimeRobot", slug: "uptime-robot" },
      { name: "Checkly", slug: "checkly" },
    ],
  },
  {
    job: "On-call & incident response",
    examples: [
      { name: "PagerDuty", slug: "pagerduty" },
      { name: "Opsgenie", slug: "opsgenie" },
      { name: "incident.io", slug: "incident.io" },
    ],
  },
  {
    job: "Status pages",
    examples: [
      { name: "Atlassian Statuspage", slug: "statuspage.io" },
      { name: "Instatus", slug: "instatus" },
    ],
  },
  {
    job: "Logs, metrics, traces & APM",
    examples: [
      { name: "Datadog", slug: "datadog" },
      { name: "New Relic", slug: "newrelic" },
      { name: "Grafana", slug: "grafana" },
    ],
  },
];

export const STACK_JOB_COUNT: number = STACK_JOBS.length;

export const getCompareStack: (
  product: Product,
  slug: string,
) => CompareStack = (product: Product, slug: string): CompareStack => {
  const layers: Array<CompareStackLayer> = STACK_JOBS.map(
    (job: StackJob, index: number): CompareStackLayer => {
      const pillar: CapabilityScorecardItem | undefined =
        product.scorecard[index];

      return {
        job: job.job,
        status: pillar ? pillar.competitorStatus : "missing",
        competitorLabel: pillar ? pillar.competitorLabel : "Not included",
        oneuptimeLabel: pillar ? pillar.oneuptimeLabel : "Built in",
        // Never suggest the tool itself, or the page's own tool, as an example.
        examples: job.examples.filter((example: CompareStackExample) => {
          return example.slug !== slug;
        }),
      };
    },
  );

  const companionCount: number = layers.filter((layer: CompareStackLayer) => {
    return layer.status === "missing";
  }).length;

  return {
    layers,
    companionCount,
    toolCount: 1 + companionCount,
  };
};

/*
 * ---------------------------------------------------------------------------
 * Switching: how a team moves from the tool, fastest route first. The
 * importers and the compatible endpoints are OneUptime features; their
 * mappings say what the docs say (Docs/Content/en/moving-to-oneuptime and
 * telemetry/compatible-endpoints).
 * ---------------------------------------------------------------------------
 */

const IMPORT_HOW_TO: string =
  "Project Settings → Advanced → Import from another tool";

const importerOf: (
  source: ToolImportSource,
  preview: Array<CompareImportPreviewRow>,
  mappings: Array<CompareImportMapping>,
) => CompareImporter = (
  source: ToolImportSource,
  preview: Array<CompareImportPreviewRow>,
  mappings: Array<CompareImportMapping>,
): CompareImporter => {
  const definition: ToolImportSourceDefinition = ToolImportCatalog[source];

  return {
    toolName: definition.title,
    source,
    docsHref: definition.docsPath,
    // Where the import reads from, as the import page names it.
    region:
      definition.regions[0]?.title ||
      definition.hosts[0] ||
      definition.apiUrlExample ||
      "",
    preview,
    mappings,
  };
};

const importerRoute: (importer: CompareImporter) => CompareSwitchRoute = (
  importer: CompareImporter,
): CompareSwitchRoute => {
  return {
    kind: "importer",
    title: `Import from ${importer.toolName}`,
    description: `Paste an API key under ${IMPORT_HOW_TO}. You see what each record becomes before anything is created, and running it again never creates anything twice.`,
    href: importer.docsHref,
  };
};

const OPEN_TELEMETRY_ROUTE: CompareSwitchRoute = {
  kind: "opentelemetry",
  title: "Send OpenTelemetry",
  description:
    "Point any OpenTelemetry SDK or collector at OneUptime's OTLP endpoint. Add it as a second exporter and run both side by side while you compare.",
  href: "/docs/telemetry/open-telemetry",
};

const ALERT_SOURCES_ROUTE: CompareSwitchRoute = {
  kind: "alerts",
  title: "Point alert sources at OneUptime",
  description:
    "An incoming request monitor gives any tool that can call a URL a place to raise an alert, so the systems you keep can page through OneUptime.",
  href: "/docs/monitor/incoming-request-monitor",
};

const AS_CODE_ROUTE: CompareSwitchRoute = {
  kind: "code",
  title: "Recreate it as code",
  description:
    "Schedules, policies, monitors and status pages are all in the Terraform provider and the REST API, so a team's setup can be reviewed and rebuilt in one change.",
  href: "/docs/terraform/quick-start",
};

const HEARTBEAT_ROUTE: CompareSwitchRoute = {
  kind: "monitors",
  title: "Move your heartbeats",
  description:
    "Each incoming request monitor gives your cron job or pipeline a URL to call. If the call stops arriving, OneUptime opens an incident and pages on-call.",
  href: "/docs/monitor/incoming-request-monitor",
};

const SYNTHETIC_ROUTE: CompareSwitchRoute = {
  kind: "monitors",
  title: "Port your Playwright journeys",
  description:
    "Synthetic monitors run a Playwright script you write on a schedule, in the browsers and screen sizes you pick, from global or private probes.",
  href: "/docs/monitor/synthetic-monitor",
};

const DASHBOARDS_ROUTE: CompareSwitchRoute = {
  kind: "dashboards",
  title: "Import dashboards and alert rules",
  description:
    "Paste a Grafana or Datadog dashboard, Prometheus rule files, Grafana alert rules or Datadog monitors. The preview says what each panel and rule becomes before anything is created.",
  href: "/docs/dashboards/import",
};

const HOST_AGENT_ROUTE: CompareSwitchRoute = {
  kind: "agent",
  title: "Install the host collector",
  description:
    "One command on each Linux, macOS or Windows host sends its metrics and logs, and the host appears in OneUptime ready to monitor.",
  href: "/docs/telemetry/hosts",
};

const NETWORK_ROUTE: CompareSwitchRoute = {
  kind: "monitors",
  title: "Monitor network devices over SNMP",
  description:
    "Add switches, routers and firewalls by address, checked by a probe that can reach them, with interfaces and traffic on the device's own page.",
  href: "/docs/monitor/network-device-monitor",
};

const OTEL_COLLECTOR_SNIPPET: CompareSnippet = {
  fileName: "otel-collector-config.yaml",
  caption:
    "Add OneUptime as an exporter next to the one you have, and both receive the same data.",
  code: [
    "exporters:",
    "  otlphttp/oneuptime:",
    "    endpoint: https://oneuptime.com/otlp",
    "    headers:",
    "      x-oneuptime-token: YOUR_ONEUPTIME_INGESTION_KEY",
    "",
    "service:",
    "  pipelines:",
    "    traces:",
    "      exporters: [otlphttp/oneuptime]",
    "    metrics:",
    "      exporters: [otlphttp/oneuptime]",
    "    logs:",
    "      exporters: [otlphttp/oneuptime]",
  ].join("\n"),
  href: "/docs/telemetry/open-telemetry",
};

const ON_CALL_STEPS: (
  name: string,
  hasImporter: boolean,
) => Array<CompareSwitchStep> = (
  name: string,
  hasImporter: boolean,
): Array<CompareSwitchStep> => {
  return [
    hasImporter
      ? {
          title: `Import your ${name} account`,
          description:
            "Paste an API key, tick what to bring over and start the import. It runs in the background and ends with a report that links every record it created.",
        }
      : {
          title: "Rebuild schedules and policies",
          description:
            "Create schedules, escalation rules and teams in the UI, or as code with Terraform, team by team rather than all at once.",
        },
    {
      title: "Check who can be reached",
      description:
        "On-Call → Readiness lists everyone your policies can page as ready, needing setup or unreachable, with what is missing.",
    },
    {
      title: "Send a test page",
      description:
        "Page a policy once without an incident. Every message says TEST, so you see each person reached without waking anyone up for nothing.",
    },
    {
      title: "Move your alert sources, then switch off the old paging",
      description: `Point monitors and alert sources at OneUptime and run both for a while. Once OneUptime pages the right people, turn off paging in ${name} so nobody is paged twice.`,
    },
  ];
};

const MONITORING_STEPS: (
  name: string,
  hasImporter: boolean,
) => Array<CompareSwitchStep> = (
  name: string,
  hasImporter: boolean,
): Array<CompareSwitchStep> => {
  return [
    hasImporter
      ? {
          title: `Import your ${name} checks`,
          description:
            "Paste an API key. Each check becomes a monitor of the same kind, with the same address and interval, checked by your project's probes.",
        }
      : {
          title: "Recreate your checks",
          description:
            "Add monitors in the UI, from a template, or as code with Terraform. Most teams start with their most important endpoints and work outwards.",
        },
    {
      title: "Run both side by side",
      description: `Keep ${name} running while OneUptime checks the same endpoints, and compare what each one catches before you rely on either.`,
    },
    {
      title: "Wire up on-call and a status page",
      description:
        "Point each monitor at an on-call policy and put it on a status page, so a failed check pages someone and tells your customers.",
    },
    {
      title: "Turn off the old checks",
      description: `When OneUptime has caught what ${name} catches, switch the old checks off and keep one source of truth.`,
    },
  ];
};

const TELEMETRY_STEPS: (
  name: string,
  firstStep: CompareSwitchStep,
) => Array<CompareSwitchStep> = (
  name: string,
  firstStep: CompareSwitchStep,
): Array<CompareSwitchStep> => {
  return [
    firstStep,
    {
      title: "Compare on real data",
      description: `Run OneUptime next to ${name} on the same traffic. Build the dashboards and monitors your team looks at most, and check they agree.`,
    },
    {
      title: "Add what you had to bolt on",
      description:
        "Turn on on-call, incidents and status pages for the same services, so one platform runs the whole loop from alert to customer update.",
    },
    {
      title: "Switch off the old pipeline",
      description: `When the team works from OneUptime day to day, stop sending to ${name}. Your instrumentation stays as it is.`,
    },
  ];
};

const STATUS_PAGE_STEPS: (
  name: string,
  hasImporter: boolean,
) => Array<CompareSwitchStep> = (
  name: string,
  hasImporter: boolean,
): Array<CompareSwitchStep> => {
  return [
    hasImporter
      ? {
          title: `Import your ${name} pages`,
          description:
            "Paste an API key. Pages, their component groups and confirmed email subscribers come over, and nobody is emailed during the move.",
        }
      : {
          title: "Recreate the page",
          description:
            "Create the status page, add its groups and resources, and set its branding. The page has a preview link from the first minute.",
        },
    {
      title: "Connect real monitors",
      description:
        "Attach monitors to the page's resources, so status changes on its own when a check fails instead of waiting for someone to edit it.",
    },
    {
      title: "Bring your domain",
      description:
        "Point a CNAME at OneUptime. The SSL certificate is issued and renewed for you, so the page stays on the address your customers know.",
    },
    {
      title: "Page the people who fix it",
      description:
        "Add on-call policies to the same monitors, so the team hears about an outage at the same moment the page shows it.",
    },
  ];
};

const PEOPLE_AND_TEAMS: Array<CompareImportPreviewRow> = [
  {
    label: "People",
    count: 64,
    note: "Matched by email address; new people are invited",
  },
  { label: "Teams", count: 7, note: "Created with their members" },
];

const SERVICES_ROW: CompareImportPreviewRow = {
  label: "Services",
  count: 38,
  note: "Created in the service catalog, owned by their team",
};

const MONITOR_IMPORT_PREVIEW: Array<CompareImportPreviewRow> = [
  {
    label: "Monitors",
    count: 86,
    note: "Same kind, address, interval and timeout",
  },
];

const PEOPLE_MAPPING: CompareImportMapping = {
  from: "Users",
  to: "Project members",
  how: "Matched by email address. Anyone not in the project yet is invited to the team you pick.",
};

const TEAMS_MAPPING: CompareImportMapping = {
  from: "Teams",
  to: "Teams",
  how: "Created with their members. A team the project already has is used as it is.",
};

type SwitchPlanFactory = (product: Product) => CompareSwitchPlan;

const SWITCH_PLANS: Record<string, SwitchPlanFactory> = {
  pagerduty: (): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.PagerDuty,
      [
        ...PEOPLE_AND_TEAMS,
        {
          label: "On-Call Schedules",
          count: 11,
          note: "Each layer keeps its people, turns and restrictions",
        },
        {
          label: "On-Call Policies",
          count: 14,
          note: "Each rule pages the same people after the same delay",
        },
        SERVICES_ROW,
      ],
      [
        PEOPLE_MAPPING,
        TEAMS_MAPPING,
        {
          from: "Schedules",
          to: "On-call schedules",
          how: "Each layer keeps its people, start, turn length and restrictions, in the schedule's time zone, and the layers keep their order.",
        },
        {
          from: "Escalation policies",
          to: "On-call policies",
          how: "Each escalation rule pages the same schedules and users after the same delay, and the policy's repeats come over too.",
        },
        {
          from: "Services",
          to: "Services",
          how: "Created in the service catalog, owned by their team. A service turned off in PagerDuty starts unticked.",
        },
      ],
    );
    return {
      heroChip:
        "Import your PagerDuty schedules, escalation policies, teams and services in minutes",
      headline: "Bring your PagerDuty setup over in minutes.",
      intro:
        "Paste a read-only PagerDuty API key. OneUptime reads your users, teams, schedules, escalation policies and services, shows you what each becomes, and creates only what you tick. Nothing in PagerDuty changes.",
      importer,
      routes: [
        importerRoute(importer),
        ALERT_SOURCES_ROUTE,
        OPEN_TELEMETRY_ROUTE,
      ],
      steps: ON_CALL_STEPS("PagerDuty", true),
    };
  },
  opsgenie: (): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.OpsGenie,
      [
        ...PEOPLE_AND_TEAMS,
        {
          label: "On-Call Schedules",
          count: 9,
          note: "Each rotation becomes a layer with the same people",
        },
        {
          label: "On-Call Policies",
          count: 12,
          note: "Each escalation rule pages the same schedule, user or team",
        },
        SERVICES_ROW,
      ],
      [
        {
          ...PEOPLE_MAPPING,
          how: `${PEOPLE_MAPPING.how} Blocked users are not brought over.`,
        },
        TEAMS_MAPPING,
        {
          from: "Schedules",
          to: "On-call schedules",
          how: "Each rotation becomes a layer with the same people, start, turn length and time restriction, in the schedule's time zone.",
        },
        {
          from: "Escalations",
          to: "On-call policies",
          how: "Each rule becomes an escalation rule that pages the same schedule, user or team, and the escalation's repeats come over.",
        },
        {
          from: "Services",
          to: "Services",
          how: "Created in the service catalog, owned by their team.",
        },
      ],
    );
    return {
      heroChip:
        "Atlassian is retiring Opsgenie: import your schedules, escalations, teams and services in minutes",
      headline:
        "Atlassian is retiring Opsgenie. Move your on-call this afternoon.",
      intro:
        "Atlassian stopped selling Opsgenie in June 2025 and ends support in April 2027. Paste a read-only Opsgenie API key, from the US or EU region: OneUptime reads your users, teams, schedules, escalations and services, shows you what each becomes, and creates only what you tick. Nothing in Opsgenie changes.",
      importer,
      routes: [
        importerRoute(importer),
        ALERT_SOURCES_ROUTE,
        OPEN_TELEMETRY_ROUTE,
      ],
      steps: ON_CALL_STEPS("Opsgenie", true),
    };
  },
  "incident.io": (): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.IncidentIo,
      [
        ...PEOPLE_AND_TEAMS,
        {
          label: "On-Call Schedules",
          count: 9,
          note: "The version of each rotation in effect now",
        },
        {
          label: "On-Call Policies",
          count: 12,
          note: "Each level pages the same people after the same wait",
        },
        {
          label: "Incident Severities",
          count: 4,
          note: "In their incident.io order, most severe first",
        },
        {
          label: "Incident Roles",
          count: 3,
          note: "The lead role becomes the Incident Commander",
        },
      ],
      [
        {
          ...PEOPLE_MAPPING,
          how: `${PEOPLE_MAPPING.how} Deactivated users are not brought over.`,
        },
        TEAMS_MAPPING,
        {
          from: "Schedules",
          to: "On-call schedules",
          how: "Each rotation becomes a layer with the same people, start, turn length and working hours, in the schedule's time zone.",
        },
        {
          from: "Escalation paths",
          to: "On-call policies",
          how: "Each level becomes an escalation rule that pages the same schedules, users and teams, after the same wait.",
        },
        {
          from: "Catalog services",
          to: "Services",
          how: "The entries of your catalog types in the service category, created in the service catalog.",
        },
        {
          from: "Severities, statuses and roles",
          to: "Incident severities, states and roles",
          how: "Severities keep their order, live statuses become states between Acknowledged and Resolved, and the lead role matches the Incident Commander.",
        },
        {
          from: "Custom fields",
          to: "Incident custom fields",
          how: "Single- and multi-select fields become dropdowns, text and link fields text, and numeric fields numbers, with their options.",
        },
      ],
    );
    return {
      heroChip:
        "Import your incident.io schedules, escalation paths, severities, roles and custom fields",
      headline: "Bring your incident.io setup over, severities and all.",
      intro:
        "Paste a read-only incident.io API key. OneUptime reads your people, teams, schedules, escalation paths, catalog services, severities, statuses, roles and custom fields, and creates only what you tick. Nothing in incident.io changes.",
      importer,
      routes: [
        importerRoute(importer),
        ALERT_SOURCES_ROUTE,
        OPEN_TELEMETRY_ROUTE,
      ],
      steps: ON_CALL_STEPS("incident.io", true),
    };
  },
  "statuspage.io": (): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.AtlassianStatuspage,
      [
        {
          label: "Status Pages",
          count: 3,
          note: "With their component groups, uptime and history",
        },
        {
          label: "Monitors",
          count: 24,
          note: "Each component becomes a monitor the page shows",
        },
        {
          label: "Subscribers",
          count: 1840,
          note: "Confirmed email subscribers; nobody is emailed",
        },
      ],
      [
        {
          from: "Components",
          to: "Manual monitors",
          how: "Each component becomes a monitor the status page shows. Set its status by hand as before, or attach a real check later. A component group becomes a group on the page.",
        },
        {
          from: "Pages",
          to: "Status pages",
          how: "Each page comes over with its name, description, components in their groups, and uptime and history. A page only some people may see comes over private.",
        },
        {
          from: "Email subscribers",
          to: "Status page subscribers",
          how: "Confirmed subscribers come over once you confirm you may move them, following the same components. Nobody is emailed during the move.",
        },
      ],
    );
    return {
      heroChip:
        "Import your Statuspage pages, components and email subscribers in minutes",
      headline: "Move your status page without losing a subscriber.",
      intro:
        "Paste a Statuspage API key. OneUptime reads your pages, components and confirmed email subscribers, shows you what each becomes, and creates only what you tick. Nobody is emailed during the move.",
      importer,
      routes: [
        importerRoute(importer),
        {
          kind: "monitors",
          title: "Let monitors set the status",
          description:
            "Attach a website, API or synthetic monitor to each component, and the page changes status on its own when a check fails.",
          href: "/docs/status-pages/resources-and-groups",
        },
        AS_CODE_ROUTE,
      ],
      steps: STATUS_PAGE_STEPS("Statuspage", true),
    };
  },
  instatus: (product: Product): CompareSwitchPlan => {
    return {
      heroChip:
        "Recreate your Instatus page on monitors that keep it up to date for you",
      headline: `Rebuild your ${product.productName} page on live monitors.`,
      intro:
        "A OneUptime status page starts with a name and a preview link. Add your groups and resources, attach monitors that set each one's status, and bring your domain when it looks right.",
      routes: [
        {
          kind: "monitors",
          title: "Let monitors set the status",
          description:
            "Attach a website, API or synthetic monitor to each resource, and the page changes status on its own when a check fails.",
          href: "/docs/status-pages/resources-and-groups",
        },
        {
          kind: "branding",
          title: "Branding and your domain",
          description:
            "Set the logo, colours, favicon and your own CSS, then point a CNAME at OneUptime. The SSL certificate is issued and renewed for you.",
          href: "/docs/status-pages/branding-and-domains",
        },
        AS_CODE_ROUTE,
      ],
      steps: STATUS_PAGE_STEPS(product.productName, false),
    };
  },
  pingdom: (): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.Pingdom,
      MONITOR_IMPORT_PREVIEW.map((row: CompareImportPreviewRow) => {
        return {
          ...row,
          note: "Same kind, address, interval and expected text",
        };
      }),
      [
        {
          from: "Uptime checks",
          to: "Monitors",
          how: "Each check becomes a monitor of the same kind, with the same address, interval and the text a page should, or should not, contain.",
        },
      ],
    );
    return {
      heroChip:
        "Import your Pingdom uptime checks as OneUptime monitors in minutes",
      headline: "Bring your Pingdom checks over in minutes.",
      intro:
        "Paste a read-only Pingdom API token. Each uptime check becomes a monitor of the same kind, with the same address and interval, checked by your project's probes. Nothing in Pingdom changes.",
      importer,
      routes: [importerRoute(importer), SYNTHETIC_ROUTE, AS_CODE_ROUTE],
      steps: MONITORING_STEPS("Pingdom", true),
    };
  },
  "better-uptime": (): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.BetterStack,
      [
        {
          label: "Monitors",
          count: 86,
          note: "Monitors and heartbeats, with the same interval",
        },
        {
          label: "Status Pages",
          count: 2,
          note: "Sections become groups on the page",
        },
        {
          label: "Subscribers",
          count: 920,
          note: "Confirmed email subscribers; nobody is emailed",
        },
      ],
      [
        {
          from: "Monitors and heartbeats",
          to: "Monitors",
          how: "Each monitor becomes a monitor of the same kind, with the same address, interval and timeout. Each heartbeat becomes an incoming request monitor.",
        },
        {
          from: "Status pages",
          to: "Status pages",
          how: "Each page comes over with its sections as groups and the monitors it shows. A page with a password or an IP allowlist comes over private.",
        },
        {
          from: "Email subscribers",
          to: "Status page subscribers",
          how: "Confirmed subscribers come over once you confirm you may move them. Nobody is emailed during the move.",
        },
      ],
    );
    return {
      heroChip:
        "Import your Better Stack monitors, heartbeats, status pages and subscribers",
      headline: "Bring your Better Stack monitors and pages over in minutes.",
      intro:
        "Paste a Better Stack Uptime API token. Monitors, heartbeats, status pages and confirmed email subscribers come over as their OneUptime equivalents, and you tick what to bring. Nothing in Better Stack changes.",
      importer,
      routes: [importerRoute(importer), OPEN_TELEMETRY_ROUTE, AS_CODE_ROUTE],
      steps: MONITORING_STEPS("Better Stack", true),
    };
  },
  "uptime-robot": (): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.UptimeRobot,
      [
        {
          label: "Monitors",
          count: 86,
          note: "Same kind, address, interval and timeout",
        },
        {
          label: "Status Pages",
          count: 2,
          note: "Showing the same monitors, uptime and history",
        },
      ],
      [
        {
          from: "Monitors",
          to: "Monitors",
          how: "Each monitor becomes a monitor of the same kind, with the same address, interval and timeout, and the same status codes that count as up.",
        },
        {
          from: "Public status pages",
          to: "Status pages",
          how: "Each page shows the same monitors, with uptime and history bars as it showed them. A page with a password comes over private.",
        },
      ],
    );
    return {
      heroChip: "Import your UptimeRobot monitors and status pages in minutes",
      headline: "Bring your UptimeRobot monitors over in minutes.",
      intro:
        "Paste a read-only UptimeRobot API key. Each monitor becomes a OneUptime monitor of the same kind, and each public status page comes over showing the same monitors. Nothing in UptimeRobot changes.",
      importer,
      routes: [importerRoute(importer), SYNTHETIC_ROUTE, AS_CODE_ROUTE],
      steps: MONITORING_STEPS("UptimeRobot", true),
    };
  },
  checkly: (product: Product): CompareSwitchPlan => {
    return {
      heroChip:
        "Port your Playwright journeys to OneUptime synthetic monitors, and keep them in code",
      headline: `Move from ${product.productName} without rewriting your mindset.`,
      intro:
        "OneUptime's synthetic monitors run Playwright scripts on a schedule, from global probes or from private probes inside your network, and every failure opens an incident with on-call and a status page attached.",
      routes: [SYNTHETIC_ROUTE, AS_CODE_ROUTE, OPEN_TELEMETRY_ROUTE],
      steps: MONITORING_STEPS(product.productName, false),
    };
  },
  cronitor: (product: Product): CompareSwitchPlan => {
    return {
      heroChip:
        "Point your cron jobs at OneUptime heartbeat monitors and get on-call with them",
      headline: `Move your ${product.productName} heartbeats in minutes.`,
      intro:
        "Each incoming request monitor gives a cron job, a backup or a pipeline a URL to call. When the call stops arriving, OneUptime opens an incident, pages on-call and updates your status page.",
      routes: [HEARTBEAT_ROUTE, SYNTHETIC_ROUTE, AS_CODE_ROUTE],
      steps: MONITORING_STEPS(product.productName, false),
    };
  },
  "healthchecks-io": (product: Product): CompareSwitchPlan => {
    return {
      heroChip:
        "Point your cron jobs at OneUptime heartbeat monitors and get on-call with them",
      headline: `Move your ${product.productName} checks in minutes.`,
      intro:
        "Each incoming request monitor gives a cron job, a backup or a pipeline a URL to call. When the call stops arriving, OneUptime opens an incident, pages on-call and updates your status page.",
      routes: [HEARTBEAT_ROUTE, HOST_AGENT_ROUTE, AS_CODE_ROUTE],
      steps: MONITORING_STEPS(product.productName, false),
    };
  },
  datadog: (product: Product): CompareSwitchPlan => {
    return {
      heroChip:
        "Keep the Datadog Agent: point it at OneUptime, and import your dashboards and monitors",
      headline: "Keep the Datadog Agent. Change where it sends.",
      intro:
        "OneUptime accepts what the Datadog Agent sends, metrics, logs and APM traces, at the paths the Agent already uses. Bring your dashboards and monitors with the importer, and move to OpenTelemetry whenever it suits you.",
      snippet: {
        fileName: "datadog.yaml",
        caption:
          "Your telemetry ingestion key goes where the Datadog API key was. Restart the Agent, and its data appears in OneUptime.",
        code: [
          "api_key: YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS",
          "dd_url: https://oneuptime.com/telemetry/datadog",
          "logs_enabled: true",
          "logs_config:",
          "  use_http: true",
          "  logs_dd_url: oneuptime.com:443",
          "apm_config:",
          "  enabled: true",
          "  apm_dd_url: https://oneuptime.com/telemetry/datadog",
        ].join("\n"),
        href: "/docs/telemetry/compatible-endpoints#datadog-agent",
      },
      routes: [
        {
          kind: "agent",
          title: "Keep the Datadog Agent",
          description:
            "Metrics keep their names, logs keep their fields, APM traces appear in Traces and errors in Exceptions.",
          href: "/docs/telemetry/compatible-endpoints#datadog-agent",
        },
        DASHBOARDS_ROUTE,
        OPEN_TELEMETRY_ROUTE,
      ],
      steps: TELEMETRY_STEPS(product.productName, {
        title: "Point the Agent at OneUptime",
        description:
          "Change the Agent's URLs and key, or run a second Agent, and metrics, logs and traces start arriving with the names they have today.",
      }),
    };
  },
  grafana: (product: Product): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.GrafanaOnCall,
      [
        ...PEOPLE_AND_TEAMS,
        {
          label: "On-Call Schedules",
          count: 9,
          note: "Rotations keep their layers and on-call hours",
        },
        {
          label: "On-Call Policies",
          count: 12,
          note: "Each notify step becomes an escalation rule",
        },
      ],
      [
        PEOPLE_MAPPING,
        TEAMS_MAPPING,
        {
          from: "Schedules",
          to: "On-call schedules",
          how: "Each rotation becomes a layer with the same people, start, hand-off and on-call hours, and a higher layer still takes over from the ones below it.",
        },
        {
          from: "Escalation chains",
          to: "On-call policies",
          how: "Steps that notify people, a team or a schedule become escalation rules, and a wait step becomes the wait before the next rule.",
        },
      ],
    );
    return {
      heroChip:
        "Import your Grafana dashboards, alert rules and OnCall schedules, and keep Prometheus and Loki clients",
      headline: "Bring your dashboards, alerts and on-call over from Grafana.",
      intro:
        "Paste a Grafana dashboard's JSON model or your alert rules and see what each panel and rule becomes. Keep Prometheus and your Loki clients, and point them at OneUptime. Grafana OnCall schedules and escalation chains come over with the importer.",
      importer,
      snippet: {
        fileName: "prometheus.yml",
        caption:
          "Prometheus keeps scraping as it does now, and sends a copy of every sample to OneUptime.",
        code: [
          "remote_write:",
          "  - url: https://oneuptime.com/telemetry/prometheus/api/v1/write",
          "    authorization:",
          "      credentials: YOUR_TELEMETRY_KEY",
          "    send_exemplars: true",
        ].join("\n"),
        href: "/docs/telemetry/compatible-endpoints#prometheus-remote-write",
      },
      routes: [
        DASHBOARDS_ROUTE,
        {
          kind: "agent",
          title: "Keep Prometheus and Loki clients",
          description:
            "Prometheus remote write and Loki's push API land in OneUptime as they are, from Prometheus, Grafana Alloy, Promtail, Fluent Bit or Vector.",
          href: "/docs/telemetry/compatible-endpoints#loki",
        },
        importerRoute(importer),
      ],
      steps: TELEMETRY_STEPS(product.productName, {
        title: "Send a copy of your data",
        description:
          "Add OneUptime as a remote write target and a Loki push target. Nothing else in your pipeline changes.",
      }),
    };
  },
  prometheus: (product: Product): CompareSwitchPlan => {
    return {
      heroChip:
        "Keep Prometheus scraping: add OneUptime as a remote-write target and import your alert rules",
      headline: "Keep Prometheus. Add the rest of the platform.",
      intro:
        "Add OneUptime as a remote write target and every sample arrives with the names it has today, ready for PromQL. Paste your rule files to turn alerting rules into monitors that page on-call and update status pages.",
      snippet: {
        fileName: "prometheus.yml",
        caption:
          "Prometheus keeps scraping as it does now, and sends a copy of every sample to OneUptime.",
        code: [
          "remote_write:",
          "  - url: https://oneuptime.com/telemetry/prometheus/api/v1/write",
          "    authorization:",
          "      credentials: YOUR_TELEMETRY_KEY",
          "    send_exemplars: true",
        ].join("\n"),
        href: "/docs/telemetry/compatible-endpoints#prometheus-remote-write",
      },
      routes: [
        {
          kind: "agent",
          title: "Prometheus remote write",
          description:
            "From Prometheus, Grafana Alloy or any remote write sender. Query it with PromQL on the Metrics page and in dashboards.",
          href: "/docs/telemetry/compatible-endpoints#prometheus-remote-write",
        },
        DASHBOARDS_ROUTE,
        OPEN_TELEMETRY_ROUTE,
      ],
      steps: TELEMETRY_STEPS(product.productName, {
        title: "Add a remote write target",
        description:
          "Prometheus keeps scraping exactly as it does, and sends a copy of every sample to OneUptime.",
      }),
    };
  },
  sentry: (product: Product): CompareSwitchPlan => {
    return {
      heroChip:
        "Keep your Sentry SDKs: change the DSN and errors, traces and profiles flow into OneUptime",
      headline: "Keep your Sentry SDKs. Change one line.",
      intro:
        "Replace the DSN where you set up Sentry, and the rest of your code stays as it is. Errors, transactions, logs, cron check-ins, user feedback and profiles arrive in OneUptime, next to your monitors, on-call and status pages.",
      snippet: {
        fileName: "sentry.js",
        caption:
          "Only the DSN changes. Errors land in Exceptions, transactions in Traces, and profiles in Profiles.",
        code: [
          "Sentry.init({",
          '  dsn: "https://YOUR_TELEMETRY_KEY_WITHOUT_HYPHENS@oneuptime.com/telemetry/sentry/1",',
          '  release: "checkout@1.4.2",',
          '  environment: "production",',
          "});",
        ].join("\n"),
        href: "/docs/telemetry/compatible-endpoints#sentry-sdks",
      },
      routes: [
        {
          kind: "agent",
          title: "Keep your Sentry SDKs",
          description:
            "Errors are grouped with their stack traces, transactions become traces, and cron check-ins become logs you can monitor.",
          href: "/docs/telemetry/compatible-endpoints#sentry-sdks",
        },
        OPEN_TELEMETRY_ROUTE,
        ALERT_SOURCES_ROUTE,
      ],
      steps: TELEMETRY_STEPS(product.productName, {
        title: "Change the DSN",
        description:
          "Point one service's DSN at OneUptime first, compare, then roll the change out service by service.",
      }),
    };
  },
  splunk: (product: Product): CompareSwitchPlan => {
    const importer: CompareImporter = importerOf(
      ToolImportSource.SplunkOnCall,
      [
        ...PEOPLE_AND_TEAMS,
        {
          label: "On-Call Schedules",
          count: 9,
          note: "Each rotation becomes a schedule owned by its team",
        },
        {
          label: "On-Call Policies",
          count: 12,
          note: "Each step pages the same rotations and users",
        },
      ],
      [
        PEOPLE_MAPPING,
        TEAMS_MAPPING,
        {
          from: "Rotations",
          to: "On-call schedules",
          how: "Each rotation becomes a schedule owned by its team, and each shift a layer with the same people, start, hand-off and on-call hours.",
        },
        {
          from: "Escalation policies",
          to: "On-call policies",
          how: "Each step becomes an escalation rule that pages the same rotations and users, and a step's timeout becomes the wait before it.",
        },
      ],
    );
    return {
      heroChip:
        "Keep your Splunk HEC clients, and import your Splunk On-Call rotations and escalation policies",
      headline: "Keep your HEC clients. Bring your on-call with you.",
      intro:
        "Use OneUptime as the HTTP Event Collector, with your ingestion key as the HEC token, and logs and metric events arrive as they are. Splunk On-Call rotations and escalation policies come over with the importer.",
      importer,
      snippet: {
        fileName: "send-an-event.sh",
        caption:
          "Any HEC client posts to the same paths it uses today, with your OneUptime ingestion key as the token.",
        code: [
          "curl https://oneuptime.com/telemetry/services/collector/event \\",
          '  -H "Authorization: Splunk YOUR_TELEMETRY_KEY" \\',
          '  -d \'{"event": "Payment failed for order 42", "fields": {"service": "checkout"}}\'',
        ].join("\n"),
        href: "/docs/telemetry/compatible-endpoints#splunk-http-event-collector",
      },
      routes: [
        {
          kind: "agent",
          title: "Keep your HEC clients",
          description:
            "Events become logs with their metadata kept, and metric events become metrics, from the Docker logging driver or any HEC client.",
          href: "/docs/telemetry/compatible-endpoints#splunk-http-event-collector",
        },
        importerRoute(importer),
        OPEN_TELEMETRY_ROUTE,
      ],
      steps: TELEMETRY_STEPS(product.productName, {
        title: "Point a HEC client at OneUptime",
        description:
          "Start with one service's logs, with your ingestion key as the token, and compare what you can find in each.",
      }),
    };
  },
  zabbix: (product: Product): CompareSwitchPlan => {
    return infrastructurePlan(product);
  },
  nagios: (product: Product): CompareSwitchPlan => {
    return infrastructurePlan(product);
  },
};

const infrastructurePlan: SwitchPlanFactory = (
  product: Product,
): CompareSwitchPlan => {
  return {
    heroChip:
      "Replace hand-written checks with one host collector, SNMP device monitors and ready-made monitors",
    headline: `Move from ${product.productName} host by host.`,
    intro:
      "Install the host collector with one command, add network devices by address, and recreate service checks as monitors, while your existing checks keep running until you are ready to switch them off.",
    snippet: {
      fileName: "install.sh",
      caption:
        "One command per host. It appears in OneUptime with its metrics and logs, ready to monitor.",
      code: "curl -fsSL https://oneuptime.com/docs/static/scripts/host-collector/install.sh | sudo sh -s -- --url https://oneuptime.com --key YOUR_INGESTION_KEY",
      href: "/docs/telemetry/hosts",
    },
    routes: [HOST_AGENT_ROUTE, NETWORK_ROUTE, AS_CODE_ROUTE],
    steps: TELEMETRY_STEPS(product.productName, {
      title: "Install the host collector",
      description:
        "Start with a handful of hosts and a few network devices, and let OneUptime check them next to your existing setup.",
    }),
  };
};

const defaultSwitchPlan: SwitchPlanFactory = (
  product: Product,
): CompareSwitchPlan => {
  const name: string = product.productName;

  if (product.group === "incident-response") {
    return {
      heroChip: `Run OneUptime next to ${name} and move one team at a time`,
      headline: `Switch from ${name} one team at a time.`,
      intro: `Rebuild schedules and escalation rules in the UI or with Terraform, point your alert sources at OneUptime, and run both until every team is paged from OneUptime.`,
      routes: [AS_CODE_ROUTE, ALERT_SOURCES_ROUTE, OPEN_TELEMETRY_ROUTE],
      steps: ON_CALL_STEPS(name, false),
    };
  }

  if (product.group === "uptime-monitoring") {
    return {
      heroChip: `Recreate your ${name} checks in minutes, from templates or Terraform`,
      headline: `Switch from ${name} without a gap in coverage.`,
      intro:
        "Recreate your checks in the UI, from templates or as code, and run them next to the ones you have until you trust them. Then add the on-call and status pages your checks were always missing.",
      routes: [SYNTHETIC_ROUTE, HEARTBEAT_ROUTE, AS_CODE_ROUTE],
      steps: MONITORING_STEPS(name, false),
    };
  }

  if (product.group === "status-pages") {
    return SWITCH_PLANS["instatus"]!(product);
  }

  return {
    heroChip: `Send OpenTelemetry to OneUptime next to ${name}, and compare on real data`,
    headline: `Run OneUptime next to ${name}. Switch when you are sure.`,
    intro: `Add OneUptime as a second OpenTelemetry exporter and both receive the same data. Compare on your own traffic, then move one service at a time with no change to your instrumentation.`,
    snippet: OTEL_COLLECTOR_SNIPPET,
    routes: [OPEN_TELEMETRY_ROUTE, DASHBOARDS_ROUTE, ALERT_SOURCES_ROUTE],
    steps: TELEMETRY_STEPS(name, {
      title: "Add a second exporter",
      description:
        "Send the same OpenTelemetry data to OneUptime from your collector or SDKs. Nothing in your code changes.",
    }),
  };
};

export const getCompareSwitchPlan: (
  slug: string,
  product: Product,
) => CompareSwitchPlan = (
  slug: string,
  product: Product,
): CompareSwitchPlan => {
  const factory: SwitchPlanFactory | undefined =
    Object.prototype.hasOwnProperty.call(SWITCH_PLANS, slug)
      ? SWITCH_PLANS[slug]
      : undefined;

  return (factory || defaultSwitchPlan)(product);
};

/*
 * ---------------------------------------------------------------------------
 * The feature matrix, summed up: what a team keeps, and what it gains.
 * ---------------------------------------------------------------------------
 */

export const getCompareMatrixSummary: (
  product: Product,
) => CompareMatrixSummary = (product: Product): CompareMatrixSummary => {
  const parity: Array<string> = [];
  const gains: Array<string> = [];

  for (const category of product.items as Array<Category>) {
    for (const row of category.data as Array<Item>) {
      if (row.oneuptimeColumn.trim().length === 0) {
        continue;
      }

      if (row.productColumn === "tick") {
        parity.push(row.title);
      } else {
        gains.push(row.title);
      }
    }
  }

  return { parity, gains };
};

/*
 * ---------------------------------------------------------------------------
 * The monitor catalog, as the product's own monitor picker groups it.
 * ---------------------------------------------------------------------------
 */

/*
 * "Other" holds the manual monitor and the probe's own health, and Server is
 * the legacy agent kept for old setups: none of them is a thing a team
 * comparing tools would look for.
 */
const MONITOR_CATEGORIES_LEFT_OUT: Array<string> = ["Other"];
const MONITOR_TYPES_LEFT_OUT: Array<MonitorType> = [MonitorType.Server];

export const getCompareMonitorTypeGroups: () => Array<CompareMonitorTypeGroup> =
  (): Array<CompareMonitorTypeGroup> => {
    return MonitorTypeHelper.getMonitorTypeCategories()
      .filter((category: MonitorTypeCategory) => {
        return !MONITOR_CATEGORIES_LEFT_OUT.includes(category.label);
      })
      .map((category: MonitorTypeCategory): CompareMonitorTypeGroup => {
        return {
          label: category.label,
          types: category.monitorTypes
            .filter((monitorType: MonitorType) => {
              return !MONITOR_TYPES_LEFT_OUT.includes(monitorType);
            })
            .map((monitorType: MonitorType): string => {
              return MonitorTypeHelper.getTitle(monitorType);
            }),
        };
      })
      .filter((group: CompareMonitorTypeGroup) => {
        return group.types.length > 0;
      });
  };

export const getCompareExperience: (
  slug: string,
  product: Product,
) => CompareExperience = (
  slug: string,
  product: Product,
): CompareExperience => {
  const monitorTypeGroups: Array<CompareMonitorTypeGroup> =
    getCompareMonitorTypeGroups();

  return {
    tour: getCompareTour(product),
    initialTourStep: INITIAL_TOUR_STEP[product.group],
    stack: getCompareStack(product, slug),
    switchPlan: getCompareSwitchPlan(slug, product),
    matrixSummary: getCompareMatrixSummary(product),
    monitorTypeGroups,
    monitorTypeCount: monitorTypeGroups.reduce(
      (total: number, group: CompareMonitorTypeGroup) => {
        return total + group.types.length;
      },
      0,
    ),
  };
};
