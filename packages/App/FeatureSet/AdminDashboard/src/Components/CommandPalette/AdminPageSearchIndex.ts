import {
  EnterpriseSettingsPage,
  getEnterpriseSettingsPageRoute,
} from "../../Enterprise/EnterprisePlugins";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import { PaletteCommand } from "Common/UI/Components/CommandPalette/Types";
import { BILLING_ENABLED } from "Common/UI/Config";

export interface AdminPageIndexEntry {
  id: string;
  page?: PageMap | undefined;
  route?: Route | undefined;
  title: string;
  category: string;
  breadcrumb?: Array<string> | undefined;
  icon: IconProp;
  iconColor?: string | undefined;
  keywords: Array<string>;
}

const ADMIN_CORE_PAGES: ReadonlyArray<AdminPageIndexEntry> = [
  // Overview & Operations
  {
    id: "admin-page-home",
    page: PageMap.HOME,
    title: "Home",
    category: "Admin Dashboard",
    icon: IconProp.Home,
    iconColor: "indigo",
    keywords: ["admin", "overview", "dashboard", "home"],
  },
  {
    id: "admin-page-server-setup",
    page: PageMap.SERVER_SETUP,
    title: "Server Setup",
    category: "Admin Dashboard",
    icon: IconProp.ClipboardDocumentCheck,
    iconColor: "indigo",
    keywords: ["setup", "checklist", "getting started", "configure server"],
  },
  {
    id: "admin-page-users",
    page: PageMap.USERS,
    title: "Users",
    category: "Admin Dashboard",
    icon: IconProp.User,
    iconColor: "blue",
    keywords: ["accounts", "people", "master admin", "members", "users"],
  },
  {
    id: "admin-page-projects",
    page: PageMap.PROJECTS,
    title: "Projects",
    category: "Admin Dashboard",
    icon: IconProp.Folder,
    iconColor: "blue",
    keywords: ["tenants", "workspaces", "plans", "subscriptions", "projects"],
  },
  {
    id: "admin-page-telemetry-usage",
    page: PageMap.TELEMETRY_USAGE,
    title: "Telemetry Usage",
    category: "Admin Dashboard",
    icon: IconProp.ChartBar,
    iconColor: "purple",
    keywords: ["ingest", "data volume", "logs", "metrics", "traces", "usage"],
  },
  {
    id: "admin-page-send-email",
    page: PageMap.MORE_EMAIL,
    title: "Send Email",
    category: "Admin Dashboard",
    icon: IconProp.SendMessage,
    iconColor: "sky",
    keywords: ["test email", "broadcast", "smtp test", "email users"],
  },
  {
    id: "admin-page-feedback",
    page: PageMap.FEEDBACK,
    title: "Feedback",
    category: "Admin Dashboard",
    icon: IconProp.Chat,
    iconColor: "emerald",
    keywords: ["product feedback", "survey", "responses"],
  },
  {
    id: "admin-page-enterprise-licenses",
    page: PageMap.ENTERPRISE_LICENSES,
    title: "Enterprise Licenses",
    category: "Admin Dashboard",
    icon: IconProp.Key,
    iconColor: "amber",
    keywords: ["licenses", "seats", "enterprise", "license server"],
  },

  // OneUptime Health
  {
    id: "admin-health-overview",
    page: PageMap.HEALTH,
    title: "Instance Overview",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Activity,
    iconColor: "emerald",
    keywords: [
      "health",
      "oneuptime health",
      "status",
      "diagnostics",
      "system health",
    ],
  },
  {
    id: "admin-health-history",
    page: PageMap.HEALTH_HISTORY,
    title: "History",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Timeline,
    iconColor: "emerald",
    keywords: [
      "history",
      "timeline",
      "findings",
      "what needed attention",
      "health score",
      "incidents overnight",
    ],
  },
  {
    id: "admin-health-capacity",
    page: PageMap.HEALTH_CAPACITY,
    title: "Capacity",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Gauge,
    iconColor: "emerald",
    keywords: [
      "capacity",
      "limits",
      "running out",
      "scaling",
      "valkey memory",
      "postgres connections",
      "queue backlog",
      "probe backlog",
    ],
  },
  {
    id: "admin-health-queues",
    page: PageMap.HEALTH_QUEUES,
    title: "Background Queues",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.InboxStack,
    iconColor: "emerald",
    keywords: ["bullmq", "workers", "jobs", "queues"],
  },
  {
    id: "admin-health-processes",
    page: PageMap.HEALTH_PROCESSES,
    title: "Processes",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.CPUChip,
    iconColor: "emerald",
    keywords: [
      "processes",
      "restarts",
      "crash loop",
      "out of memory",
      "oom",
      "heap",
      "event loop",
      "pods",
      "containers",
    ],
  },
  {
    id: "admin-health-versions",
    page: PageMap.HEALTH_VERSIONS,
    title: "Versions",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Layers,
    iconColor: "emerald",
    keywords: [
      "versions",
      "releases",
      "upgrade",
      "mixed versions",
      "global probes",
      "global runners",
      "datastores",
    ],
  },
  {
    id: "admin-health-scheduled-jobs",
    page: PageMap.HEALTH_SCHEDULED_JOBS,
    title: "Scheduled Jobs",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Clock,
    iconColor: "emerald",
    keywords: [
      "cron",
      "scheduled jobs",
      "last run",
      "failing jobs",
      "retention",
      "escalations",
    ],
  },
  {
    id: "admin-health-delivery",
    page: PageMap.HEALTH_DELIVERY,
    title: "Delivery",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Notification,
    iconColor: "emerald",
    keywords: [
      "notification delivery",
      "failed pages",
      "on-call pages",
      "sms",
      "email",
      "twilio errors",
      "success rate",
    ],
  },
  {
    id: "admin-health-instance-logs",
    page: PageMap.HEALTH_INSTANCE_LOGS,
    // Found by its old name too (#12795).
    title: "Health log",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    // A record of what was notified and pruned, not log lines (#12830).
    icon: IconProp.ClipboardDocumentList,
    iconColor: "emerald",
    keywords: ["instance logs", "capacity notifications", "pruning"],
  },
  {
    id: "admin-health-postgres",
    page: PageMap.HEALTH_POSTGRES,
    title: "PostgreSQL",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Database,
    iconColor: "emerald",
    keywords: ["postgresql", "database", "sql", "postgres"],
  },
  {
    id: "admin-health-clickhouse",
    page: PageMap.HEALTH_CLICKHOUSE,
    title: "ClickHouse",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.ChartBarSquare,
    iconColor: "emerald",
    keywords: ["clickhouse", "analytics", "telemetry database"],
  },
  {
    id: "admin-health-redis",
    page: PageMap.HEALTH_REDIS,
    title: "Valkey",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Bolt,
    iconColor: "emerald",
    keywords: ["valkey", "redis", "cache", "pubsub"],
  },
  {
    id: "admin-health-query",
    page: PageMap.HEALTH_QUERY,
    title: "Query Console",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Terminal,
    iconColor: "emerald",
    keywords: ["sql", "query console", "database query"],
  },
  {
    id: "admin-health-logs",
    page: PageMap.HEALTH_LOGS,
    title: "Diagnostic Logs",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    // The one Health page with the logs icon, as in the side menu (#12830).
    icon: IconProp.Logs,
    iconColor: "emerald",
    // The log lines themselves, on every edition (#12830).
    keywords: [
      "service logs",
      "server logs",
      "application logs",
      "stdout",
      "stderr",
      "diagnostics",
      "health logs",
      "logs",
      "log level",
      "debug",
    ],
  },
  {
    id: "admin-health-telemetry",
    page: PageMap.HEALTH_TELEMETRY,
    title: "Telemetry",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.ChartBar,
    iconColor: "emerald",
    keywords: ["otel", "spans", "metrics", "health telemetry"],
  },
  {
    id: "admin-health-probes",
    page: PageMap.HEALTH_PROBES,
    title: "Global Probes",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Signal,
    iconColor: "emerald",
    keywords: ["probe health", "global probes", "probes", "monitoring"],
  },
  {
    id: "admin-health-fleet",
    page: PageMap.HEALTH_FLEET,
    title: "Fleet",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.ServerStack,
    iconColor: "emerald",
    keywords: [
      "fleet",
      "global probes",
      "global runners",
      "replicas",
      "probe load",
      "autoscaler",
    ],
  },
  {
    id: "admin-health-network",
    page: PageMap.HEALTH_NETWORK,
    title: "Network & domains",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Globe,
    iconColor: "emerald",
    keywords: [
      "network",
      "domains",
      "custom domains",
      "proxy",
      "websocket",
      "firewall",
      "outbound",
      "egress",
      "dns",
      "certificates",
    ],
  },
  {
    id: "admin-health-migrations",
    page: PageMap.HEALTH_MIGRATIONS,
    title: "Migrations",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.WrenchScrewdriver,
    iconColor: "emerald",
    keywords: ["schema", "database migrations", "typeorm"],
  },
  {
    id: "admin-health-support-bundle",
    page: PageMap.HEALTH_SUPPORT_BUNDLE,
    title: "Support Bundle",
    category: "Health",
    breadcrumb: ["OneUptime Health"],
    icon: IconProp.Archive,
    iconColor: "emerald",
    keywords: ["diagnostics", "support bundle", "export logs"],
  },

  // Settings — Basic
  {
    id: "admin-settings-authentication",
    page: PageMap.SETTINGS_AUTHENTICATION,
    title: "Authentication",
    category: "Settings",
    breadcrumb: ["Settings", "Basic"],
    icon: IconProp.Lock,
    iconColor: "slate",
    keywords: [
      "sign up",
      "login",
      "password",
      "registration",
      "disable signup",
      "authentication",
      // Requiring it of every master admin (#13125).
      "two-factor",
      "2fa",
      "mfa",
    ],
  },
  {
    id: "admin-settings-sso",
    page: PageMap.SETTINGS_SSO,
    title: "Single Sign-On",
    category: "Settings",
    breadcrumb: ["Settings", "Basic"],
    icon: IconProp.ShieldCheck,
    iconColor: "slate",
    keywords: [
      "sso",
      "saml",
      "oidc",
      "okta",
      "entra",
      "google workspace",
      "require sso",
    ],
  },
  {
    id: "admin-settings-products",
    page: PageMap.SETTINGS_PRODUCTS,
    title: "Products",
    category: "Settings",
    breadcrumb: ["Settings", "Basic"],
    icon: IconProp.Squares,
    iconColor: "slate",
    keywords: [
      "enable products",
      "hide products",
      "server products",
      "modules",
    ],
  },

  // Settings — Notifications
  {
    id: "admin-settings-smtp",
    page: PageMap.SETTINGS_SMTP,
    title: "Emails",
    category: "Settings",
    breadcrumb: ["Settings", "Notifications"],
    icon: IconProp.Email,
    iconColor: "slate",
    keywords: [
      "smtp",
      "mail server",
      "email settings",
      "sendgrid",
      "global smtp",
      "bounces",
      "spam complaints",
    ],
  },
  {
    id: "admin-settings-call-and-sms",
    page: PageMap.SETTINGS_CALL_AND_SMS,
    title: "Call and SMS",
    category: "Settings",
    breadcrumb: ["Settings", "Notifications"],
    icon: IconProp.Call,
    iconColor: "slate",
    keywords: ["twilio", "voice", "sms", "phone", "gateway", "call"],
  },
  {
    id: "admin-settings-whatsapp",
    page: PageMap.SETTINGS_WHATSAPP,
    title: "WhatsApp",
    category: "Settings",
    breadcrumb: ["Settings", "Notifications"],
    icon: IconProp.WhatsApp,
    iconColor: "slate",
    keywords: ["meta", "whatsapp", "messaging"],
  },
  {
    id: "admin-settings-telegram",
    page: PageMap.SETTINGS_TELEGRAM,
    title: "Telegram",
    category: "Settings",
    breadcrumb: ["Settings", "Notifications"],
    icon: IconProp.Telegram,
    iconColor: "slate",
    keywords: ["bot", "telegram", "messaging"],
  },
  {
    id: "admin-settings-push-notifications",
    page: PageMap.SETTINGS_PUSH_NOTIFICATIONS,
    title: "Push Notifications",
    category: "Settings",
    breadcrumb: ["Settings", "Notifications"],
    icon: IconProp.Notification,
    iconColor: "slate",
    keywords: ["vapid", "web push", "mobile push", "disable push"],
  },

  // Settings — Shared with All Projects
  {
    id: "admin-settings-probes",
    page: PageMap.SETTINGS_PROBES,
    title: "Global Probes",
    category: "Settings",
    breadcrumb: ["Settings", "Shared with All Projects"],
    icon: IconProp.Signal,
    iconColor: "slate",
    keywords: ["probes", "uptime monitoring", "global probes"],
  },
  {
    id: "admin-settings-global-runners",
    page: PageMap.SETTINGS_GLOBAL_RUNNERS,
    title: "Global Runners",
    category: "Settings",
    breadcrumb: ["Settings", "Shared with All Projects"],
    icon: IconProp.Terminal,
    iconColor: "slate",
    keywords: ["runners", "runbooks", "ai fixes", "global runners"],
  },
  {
    id: "admin-settings-llm-providers",
    page: PageMap.SETTINGS_LLM_PROVIDERS,
    title: "Global LLM Providers",
    category: "Settings",
    breadcrumb: ["Settings", "Shared with All Projects"],
    icon: IconProp.Brain,
    iconColor: "slate",
    keywords: [
      "ai",
      "llm",
      "openai",
      "anthropic",
      "claude",
      "gemini",
      "ollama",
      "models",
    ],
  },

  // Settings — Server
  {
    id: "admin-settings-data-retention",
    page: PageMap.SETTINGS_DATA_RETENTION,
    title: "Data Retention",
    category: "Settings",
    breadcrumb: ["Settings", "Server"],
    icon: IconProp.Archive,
    iconColor: "slate",
    keywords: ["retention", "cleanup", "resolved incidents", "resolved alerts"],
  },
  {
    id: "admin-settings-ingestion-budgets",
    page: PageMap.SETTINGS_INGESTION_BUDGETS,
    title: "Ingestion Budgets",
    category: "Settings",
    breadcrumb: ["Settings", "Server"],
    icon: IconProp.Gauge,
    iconColor: "slate",
    keywords: ["rate limits", "daily budget", "telemetry quota", "ingestion"],
  },
  {
    id: "admin-settings-api-key",
    page: PageMap.SETTINGS_API_KEY,
    title: "API Key",
    category: "Settings",
    breadcrumb: ["Settings", "Server"],
    icon: IconProp.Key,
    iconColor: "slate",
    keywords: ["master api key", "admin api", "token", "api key"],
  },
  // Every setting the server runs with, and the line that changes it (#12880).
  {
    id: "admin-settings-configuration",
    page: PageMap.SETTINGS_CONFIGURATION,
    title: "Configuration",
    category: "Settings",
    breadcrumb: ["Settings", "Server"],
    icon: IconProp.Settings,
    iconColor: "slate",
    keywords: ["config.env", "values.yaml", "environment", "setting"],
  },
  {
    id: "admin-settings-self-monitoring",
    page: PageMap.SETTINGS_SELF_MONITORING,
    title: "Monitor This OneUptime",
    category: "Settings",
    breadcrumb: ["Settings", "Server"],
    icon: IconProp.Heartbeat,
    iconColor: "slate",
    keywords: [
      "self monitoring",
      "own telemetry",
      "opentelemetry",
      "otlp",
      "watch oneuptime",
    ],
  },
];

function formatFallbackEnterpriseTitle(pagePath: string): string {
  return pagePath
    .split("-")
    .filter((segment: string): boolean => {
      return Boolean(segment);
    })
    .map((segment: string): string => {
      return segment.charAt(0).toUpperCase() + segment.slice(1);
    })
    .join(" ");
}

export function getAdminPageIndexEntries(
  enterpriseSettingsPages: ReadonlyArray<EnterpriseSettingsPage> = [],
  options?: {
    isBillingEnabled?: boolean | undefined;
  },
): Array<AdminPageIndexEntry> {
  const isBillingEnabled: boolean =
    options?.isBillingEnabled ?? BILLING_ENABLED;

  /*
   * Match NavBar visibility: Enterprise Licenses is OneUptime Cloud's license
   * server only (billing on), and Server Setup is for self-hosted servers only
   * (billing off).
   */
  const entries: Array<AdminPageIndexEntry> = ADMIN_CORE_PAGES.filter(
    (entry: AdminPageIndexEntry): boolean => {
      if (entry.page === PageMap.ENTERPRISE_LICENSES) {
        return isBillingEnabled;
      }

      if (entry.page === PageMap.SERVER_SETUP) {
        return !isBillingEnabled;
      }

      return true;
    },
  );

  for (const eePage of enterpriseSettingsPages) {
    if (eePage.isAvailable && !eePage.isAvailable()) {
      continue;
    }

    entries.push({
      id: `admin-ee-settings-${eePage.path}`,
      route: getEnterpriseSettingsPageRoute(eePage.path),
      title: eePage.title || formatFallbackEnterpriseTitle(eePage.path),
      category: "Settings",
      breadcrumb: ["Settings", eePage.section || "Basic"],
      icon: eePage.icon || IconProp.Settings,
      iconColor: "slate",
      keywords: eePage.keywords
        ? [...eePage.keywords, eePage.path]
        : [eePage.path, "settings"],
    });
  }

  return entries;
}

export function buildAdminPageCommands(data: {
  navigate: (route: Route) => void;
  enterpriseSettingsPages?: ReadonlyArray<EnterpriseSettingsPage> | undefined;
  isBillingEnabled?: boolean | undefined;
}): Array<PaletteCommand> {
  const entries: Array<AdminPageIndexEntry> = getAdminPageIndexEntries(
    data.enterpriseSettingsPages || [],
    {
      isBillingEnabled: data.isBillingEnabled,
    },
  );

  return entries.map((entry: AdminPageIndexEntry): PaletteCommand => {
    const targetRoute: Route =
      entry.route ||
      RouteUtil.populateRouteParams(RouteMap[entry.page!] as Route);

    return {
      id: entry.id,
      title: entry.title,
      category: entry.category,
      breadcrumb: entry.breadcrumb,
      icon: entry.icon,
      iconColor: entry.iconColor,
      keywords: entry.keywords,
      searchPriority: 10,
      onSelect: (): void => {
        data.navigate(targetRoute);
      },
    };
  });
}
