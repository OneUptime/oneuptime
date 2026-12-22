import {
  AccountsRoute,
  AdminDashboardRoute,
  ApiReferenceRoute,
  AppApiRoute,
  DashboardRoute,
  DocsRoute,
  FileRoute,
  HomeRoute,
  IdentityRoute,
  ProbeIngestRoute,
  IntegrationRoute,
  NotificationRoute,
  PublicDashboardRoute,
  RealtimeRoute,
  StatusPageApiRoute,
  StatusPageRoute,
  WorkflowRoute,
  RunbookRoute,
  TelemetryRoute,
} from "../ServiceRoute";
import Hostname from "../Types/API/Hostname";
import Protocol from "../Types/API/Protocol";
import URL from "../Types/API/URL";
import Route from "../Types/API/Route";
import SubscriptionPlan from "../Types/Billing/SubscriptionPlan";
import { cnameRecordTargetOf } from "../Types/CustomDomain/CnameRecordTarget";
import { JSONObject } from "../Types/JSON";
import VersionUtil from "../Utils/VersionUtil";
import getBrowserTelemetryConfig, {
  BrowserTelemetryConfig,
} from "./Utils/Telemetry/BrowserTelemetryConfig";

type GetAllEnvVarsFunction = () => JSONObject;

/*
 * The settings a page reads: in a browser, the ones its server writes into
 * /env.js (window.process.env, Server/Utils/FrontendEnvironment); in Node -
 * a test, a script or a server that imports this module - the process's
 * own. Each global is looked up with typeof: optional chaining guards a
 * value that is null or undefined, not a name that was never declared, so
 * `window?.process` threw "window is not defined" in Node, and
 * `process?.env` would in a browser that has no process. This runs as the
 * module loads (HTTP_PROTOCOL and the rest, below), so that throw kept
 * every module importing this one from loading in Node at all.
 */
export const getAllEnvVars: GetAllEnvVarsFunction = (): JSONObject => {
  const browserEnv: JSONObject | undefined =
    typeof window !== "undefined" ? window.process?.env : undefined;
  const processEnv: JSONObject | undefined =
    typeof process !== "undefined" ? process.env : undefined;

  return browserEnv || processEnv || {};
};

type GetEnvFunction = (key: string) => string;

export const env: GetEnvFunction = (key: string): string => {
  const allEnv: JSONObject = getAllEnvVars();
  return (allEnv[key] as string) || "";
};

export const HTTP_PROTOCOL: Protocol =
  env("HTTP_PROTOCOL") === "https" ? Protocol.HTTPS : Protocol.HTTP;

export const HOST: string = env("HOST") || "";

export const BILLING_ENABLED: boolean = env("BILLING_ENABLED") === "true";
export const IS_ENTERPRISE_EDITION: boolean =
  env("IS_ENTERPRISE_EDITION") === "true";
export const BILLING_PUBLIC_KEY: string = env("BILLING_PUBLIC_KEY") || "";

/*
 * Whether global Runners keep GitLab, Forgejo, Gitea and Git repositories
 * off themselves (Common/Types/Runner/GlobalRunnerRepositoryTokens): on
 * OneUptime Cloud (billing on), where every customer shares the same global
 * Runners, and on a self-hosted multi-tenant install that turns the rule on
 * with GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY=true. The Dashboard's Runner
 * picker draws its amber line by this.
 */
export const GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY: boolean =
  env("GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY") === "true";

export const GLOBAL_RUNNERS_KEEP_CONNECTION_TOKENS_OFF: boolean =
  BILLING_ENABLED || GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY;

export const CAPTCHA_ENABLED: boolean = env("CAPTCHA_ENABLED") === "true";
export const CAPTCHA_SITE_KEY: string = env("CAPTCHA_SITE_KEY") || "";

/*
 * The daily check-in with oneuptime.com turned off: a self-hosted sign-up
 * form then offers no release emails from it (Accounts' Register page). The
 * server reads the same setting as Server/EnvironmentConfig's
 * DisableInstanceCheckIn, which a page does not import: that module is the
 * server's whole configuration.
 */
export const DISABLE_INSTANCE_CHECK_IN: boolean =
  env("DISABLE_INSTANCE_CHECK_IN") === "true";

// VAPID Configuration for Push Notifications
export const VAPID_PUBLIC_KEY: string = env("VAPID_PUBLIC_KEY") || "";

/*
 * THE ONEUPTIME RELEASE THIS SERVER RUNS ("14.3.0"), as a page says it: Give
 * Feedback, the Developer pages' CLI and Terraform versions (issue #8893).
 *
 * Every image is built with APP_VERSION (packages/App/Dockerfile.tpl's build
 * argument, from the root VERSION file), the server reports it at
 * /api/version, and env.js hands it to the page (the server's
 * FRONTEND_ENV_ALLOW_LIST). The page read VERSION instead: a name no image,
 * Compose file or Helm chart sets, so every page said "1.0.0", a version
 * that never existed. VERSION is still read, after APP_VERSION, for an
 * install that sets it by hand.
 *
 * "" when neither is a version - a development build - so nothing names a
 * version that is not the server's. Never throws: a page that cannot read
 * its version still loads.
 */
export const getProductVersion: (read: GetEnvFunction) => string = (
  read: GetEnvFunction,
): string => {
  for (const name of ["APP_VERSION", "VERSION"]) {
    const version: string = VersionUtil.normalize(read(name));

    if (VersionUtil.isValid(version)) {
      return version;
    }
  }

  return "";
};

export const VERSION: string = getProductVersion(env);

export const APP_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const IDENTITY_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const NOTIFICATION_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const DASHBOARD_HOSTNAME: Hostname = Hostname.fromString(HOST);

// realtime
export const REALTIME_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const INTEGRATION_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const STATUS_PAGE_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const WORKFLOW_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const TELEMETRY_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const HELM_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const API_DOCS_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const ADMIN_DASHBOARD_HOSTNAME: Hostname = Hostname.fromString(HOST);
export const ACCOUNTS_HOSTNAME: Hostname = Hostname.fromString(HOST);
export const HOME_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const FILE_HOSTNAME: Hostname = Hostname.fromString(HOST);

export const APP_API_URL: URL = new URL(
  HTTP_PROTOCOL,
  APP_HOSTNAME,
  new Route(AppApiRoute.toString()),
);

export const REALTIME_URL: URL = new URL(
  HTTP_PROTOCOL,
  REALTIME_HOSTNAME,
  new Route(RealtimeRoute.toString()),
);

export const DOCS_URL: URL = new URL(
  HTTP_PROTOCOL,
  REALTIME_HOSTNAME,
  new Route(DocsRoute.toString()),
);

export const STATUS_PAGE_API_URL: URL = new URL(
  HTTP_PROTOCOL,
  STATUS_PAGE_HOSTNAME,
  new Route(StatusPageApiRoute.toString()),
);

export const TELEMETRY_URL: URL = new URL(
  HTTP_PROTOCOL,
  TELEMETRY_HOSTNAME,
  new Route(TelemetryRoute.toString()),
);

export const IDENTITY_URL: URL = new URL(
  HTTP_PROTOCOL,
  IDENTITY_HOSTNAME,
  new Route(IdentityRoute.toString()),
);

export const NOTIFICATION_URL: URL = new URL(
  HTTP_PROTOCOL,
  NOTIFICATION_HOSTNAME,
  new Route(NotificationRoute.toString()),
);

export const WORKFLOW_URL: URL = new URL(
  HTTP_PROTOCOL,
  WORKFLOW_HOSTNAME,
  new Route(WorkflowRoute.toString()),
);

export const RUNBOOK_URL: URL = new URL(
  HTTP_PROTOCOL,
  APP_HOSTNAME,
  new Route(RunbookRoute.toString()),
);

export const PROBE_INGEST_URL: URL = new URL(
  HTTP_PROTOCOL,
  TELEMETRY_HOSTNAME,
  new Route(ProbeIngestRoute.toString()),
);

export const STATUS_PAGE_URL: URL = new URL(
  HTTP_PROTOCOL,
  STATUS_PAGE_HOSTNAME,
  new Route(StatusPageRoute.toString()),
);

export const FILE_URL: URL = new URL(
  HTTP_PROTOCOL,
  FILE_HOSTNAME,
  new Route(FileRoute.toString()),
);

export const DASHBOARD_URL: URL = new URL(
  HTTP_PROTOCOL,
  DASHBOARD_HOSTNAME,
  new Route(DashboardRoute.toString()),
);

export const PUBLIC_DASHBOARD_URL: URL = new URL(
  HTTP_PROTOCOL,
  DASHBOARD_HOSTNAME,
  new Route(PublicDashboardRoute.toString()),
);

export const INTEGRATION_URL: URL = new URL(
  HTTP_PROTOCOL,
  INTEGRATION_HOSTNAME,
  new Route(IntegrationRoute.toString()),
);

export const API_DOCS_URL: URL = new URL(
  HTTP_PROTOCOL,
  API_DOCS_HOSTNAME,
  new Route(ApiReferenceRoute.toString()),
);

export const ADMIN_DASHBOARD_URL: URL = new URL(
  HTTP_PROTOCOL,
  ADMIN_DASHBOARD_HOSTNAME,
  new Route(AdminDashboardRoute.toString()),
);
export const ACCOUNTS_URL: URL = new URL(
  HTTP_PROTOCOL,
  ACCOUNTS_HOSTNAME,
  new Route(AccountsRoute.toString()),
);
export const HOME_URL: URL = new URL(
  HTTP_PROTOCOL,
  HOME_HOSTNAME,
  new Route(HomeRoute.toString()),
);

export const SubscriptionPlans: Array<SubscriptionPlan> =
  SubscriptionPlan.getSubscriptionPlans(getAllEnvVars());

/*
 * HOST's name in place of the placeholder config.example.env ships, as the
 * server reads it (Server/EnvironmentConfig StatusPageCNameRecord, #12849).
 */
export const StatusPageCNameRecord: string = cnameRecordTargetOf(
  env("STATUS_PAGE_CNAME_RECORD"),
  HOST,
);

export const DashboardCNameRecord: string = cnameRecordTargetOf(
  env("DASHBOARD_CNAME_RECORD"),
  HOST,
);

/*
 * What a form's own domain points its CNAME record to: FORM_CNAME_RECORD,
 * else the status page CNAME record, as the server reads it
 * (Server/EnvironmentConfig FormCNameRecord). Empty where forms are not
 * served on custom domains.
 */
export const FormCNameRecord: string =
  env("FORM_CNAME_RECORD") || StatusPageCNameRecord;

/*
 * Whether this installation issues free (Let's Encrypt) certificates for
 * custom domains - only with a Let's Encrypt account key, which the server
 * derives this from (Server/EnvironmentConfig). Without one, a verified
 * custom domain is served with whatever HTTPS the installation's own proxy
 * gives it, or with a certificate its owner uploads. A server too old to say
 * is taken to issue them, as every installation was taken to before.
 */
export const CUSTOM_DOMAIN_FREE_CERTIFICATES: boolean =
  env("CUSTOM_DOMAIN_FREE_CERTIFICATES") !== "false";

export const AnalyticsKey: string = env("ANALYTICS_KEY") || "";
export const AnalyticsHost: string = env("ANALYTICS_HOST");

export const GitSha: string = env("GIT_SHA") || "";
export const AppVersion: string = env("APP_VERSION") || "";

const BrowserTelemetryEnvironmentConfig: BrowserTelemetryConfig =
  getBrowserTelemetryConfig(env);

export const BrowserOpenTelemetryExporterOtlpEndpoint: URL | null =
  BrowserTelemetryEnvironmentConfig.endpoint;

/*
 * This value is intentionally public: it is injected into env.js. It must be
 * a OneUptime Browser ingestion key, whose origin/surface/rate restrictions
 * are enforced at ingest. Generic backend exporter headers are never read by
 * browser code.
 */
export const BrowserOpenTelemetryExporterOtlpIngestionKey: string =
  BrowserTelemetryEnvironmentConfig.browserIngestionKey;

export const DisableTelemetry: boolean = env("DISABLE_TELEMETRY") === "true";

export const SlackAppClientId: string | null =
  env("SLACK_APP_CLIENT_ID") || null;

export const MicrosoftTeamsAppClientId: string | null =
  env("MICROSOFT_TEAMS_APP_CLIENT_ID") || null;

/*
 * The Microsoft cloud this server's Microsoft Teams runs in
 * (MICROSOFT_TEAMS_CLOUD; Common/Types/Workspace/MicrosoftTeamsCloud.ts):
 * unset for the commercial cloud. Links to Teams go to that cloud's Teams.
 */
export const MicrosoftTeamsCloudSetting: string | null =
  env("MICROSOFT_TEAMS_CLOUD") || null;

/*
 * The apps behind the one-click Connect of a video call provider. A
 * provider whose app this server has is connected by signing in; without
 * one, a project connects its own app with the connection form.
 */
export const ZoomAppClientId: string | null = env("ZOOM_APP_CLIENT_ID") || null;

export const GoogleMeetAppClientId: string | null =
  env("GOOGLE_MEET_APP_CLIENT_ID") || null;

export const MicrosoftTeamsMeetingsAppClientId: string | null =
  env("MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_ID") || null;

export const GitHubAppClientId: string | null =
  env("GITHUB_APP_CLIENT_ID") || null;

export const GitHubAppName: string | null = env("GITHUB_APP_NAME") || null;

// Set when this server offers Sign in with Microsoft; the sign-in pages show the button.
export const MicrosoftSignInClientId: string | null =
  env("MICROSOFT_SIGN_IN_CLIENT_ID") || null;

// Set when this server offers Continue with Google; the sign-in pages show the button.
export const GoogleSignInClientId: string | null =
  env("GOOGLE_SIGN_IN_CLIENT_ID") || null;

export const INBOUND_EMAIL_DOMAIN: string | undefined =
  env("INBOUND_EMAIL_DOMAIN") || undefined;
