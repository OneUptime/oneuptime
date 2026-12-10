import { DOCS_LANGUAGES, readPage } from "./DocsContentSupport";
import { boldSpans, escapeRegExp } from "./DocsTranslationChecks";
import CodeRepository from "Common/Models/DatabaseModels/CodeRepository";
import ProjectCallSMSConfig from "Common/Models/DatabaseModels/ProjectCallSMSConfig";
import WorkspaceProjectAuthToken from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import ServerTwilioEnvironment, {
  SERVER_TWILIO_CALL_VOICE_VARIABLE,
  SERVER_TWILIO_ENVIRONMENT_VARIABLES,
  SERVER_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE_VARIABLE,
  SERVER_TWILIO_USED_FOR_VALUES,
  ServerTwilioEnvironmentVariable,
} from "Common/Types/CallAndSMS/ServerTwilioEnvironment";
import TwilioConfig from "Common/Types/CallAndSMS/TwilioConfig";
import { CALL_VOICE_VALUES } from "Common/Types/Call/CallVoice";
import TwilioConfigDefaults, {
  TwilioConfigDefaultFlags,
} from "Common/Types/CallAndSMS/TwilioConfigDefaults";
import TwilioConfigUses, {
  DEFAULT_TWILIO_CONFIG_USE,
  PRIMARY_PHONE_NUMBER_TITLE,
  SMS_PHONE_NUMBERS_TITLE,
  TWILIO_CONFIG_USES,
  TwilioConfigUse,
} from "Common/Types/CallAndSMS/TwilioConfigUse";
import TwilioConfigWrite from "Common/Types/CallAndSMS/TwilioConfigWrite";
import SupportedVersionsUtil, {
  Datastore,
} from "Common/Types/Datastore/SupportedVersions";
import TwilioPhoneNumbers from "Common/Types/CallAndSMS/TwilioPhoneNumbers";
import Phone from "Common/Types/Phone";
import {
  TwilioMessageKind,
  getNoTwilioAccountMessage,
} from "Common/Utils/Project/TwilioAccount";
import { ExpressRequest, ExpressResponse } from "Common/Server/Utils/Express";
import logger from "Common/Server/Utils/Logger";
import ResponseUtil from "Common/Server/Utils/Response";
import { LEGACY_SLACK_COMMANDS } from "Common/Server/Utils/Workspace/Slack/SlackCommandParser";
import WorkspaceCommands from "Common/Server/Utils/Workspace/WorkspaceCommands";
import {
  RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY,
  retentionTtlRoundedUpToEventDay,
} from "Common/Types/AnalyticsDatabase/RetentionTtl";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import { getTableColumns } from "Common/Types/Database/TableColumn";
import Domain from "Common/Types/Domain";
import NotFoundException from "Common/Types/Exception/NotFoundException";
import Permission, { PermissionProps } from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import { HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS } from "Common/Types/Telemetry/TelemetryRetentionConfig";
import { SERVER_SETUP_BACKUP_SCRIPT_WORDS } from "Common/Types/ServerSetup/ServerSetupChecklist";
import WorkspaceType from "Common/Types/Workspace/WorkspaceType";
import MicrosoftTeamsCloudUtil, {
  MICROSOFT_TEAMS_CLOUD_HOSTS,
  MicrosoftTeamsCloud,
  MicrosoftTeamsCloudHosts,
} from "Common/Types/Workspace/MicrosoftTeamsCloud";
import {
  ConnectionShares,
  computeConnectionShares,
} from "Common/Server/Utils/Database/ConnectionShares";
import { aggregateProbeScheduling } from "Common/Server/Utils/Probe/ProbeSchedulingFleetMetrics";
import { describe, expect, it, jest } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  SMS_NUMBER_HINT,
  TWILIO_FROM_NUMBER_CANNOT_SEND_SMS_CODE,
} from "../../../FeatureSet/Notification/Utils/TwilioSendError";
import TwilioConfigDefaultCopy, {
  getSetDefaultTitle,
} from "../../../FeatureSet/Dashboard/src/Components/CallSMS/TwilioConfigDefaultCopy";
import TwilioConfigUseCopy, {
  TwilioConfigUseOption,
  getTwilioConfigUseOptions,
} from "../../../FeatureSet/Dashboard/src/Components/CallSMS/TwilioConfigUseCopy";

/*
 * Docs overhaul task 15: what the Local Development, Docker Compose, Sizing &
 * Capacity Planning, Slack, Microsoft Teams, Twilio and GitHub integration
 * pages say, held to the scripts, compose files, chart and code that do it.
 * The translations are held to these pages by
 * InstallIntegrationsDocsTranslations. What earlier suites hold stays with
 * them: the Teams app manifest, the messaging endpoint and install guidance
 * (Common's MicrosoftTeams* suites), what each connect callback answers
 * (ConnectCallbackDocs), who may connect GitHub (GitHubConnectDocs), the
 * Twilio configuration's default and its create button
 * (TwilioConfigDefaultDocs), test sends (TestSendDocs), phone verification
 * (PhoneNumberVerificationDocs) and the Valkey rename
 * (ValkeyRenameLocalization). This one holds the rest: the commands, ports,
 * images, settings and Helm values the pages name, the routes each
 * integration answers on, and the words each screen is drawn with.
 *
 * Markdown is not compiled and App tests read no React module, so the
 * screens' words are read from their source files, and the scripts, compose
 * files and chart from the repository.
 */

const REPO_DIR: string = path.resolve(__dirname, "../../../../..");

const LOCAL: string = "installation/local-development";
const COMPOSE: string = "installation/docker-compose";
const SIZING: string = "installation/sizing";
const SLACK: string = "self-hosted/slack-integration";
const TEAMS: string = "self-hosted/microsoft-teams-integration";
const TWILIO: string = "self-hosted/twilio-integration";
const GITHUB: string = "self-hosted/github-integration";

const PAGES: Array<string> = [
  LOCAL,
  COMPOSE,
  SIZING,
  SLACK,
  TEAMS,
  TWILIO,
  GITHUB,
];

const DASHBOARD: string = "packages/App/FeatureSet/Dashboard/src";
const ADMIN_DASHBOARD: string = "packages/App/FeatureSet/AdminDashboard/src";
const NOTIFICATION: string = "packages/App/FeatureSet/Notification";
const COMMON_SERVER: string = "packages/Common/Server";
const CHART: string = "HelmChart/Public/oneuptime";

const SOURCES: Record<string, string> = {
  rootPackage: "package.json",
  appPackage: "packages/App/package.json",
  configExample: "config.example.env",
  configure: "Scripts/Install/configure.sh",
  mergeEnvTemplate: "Scripts/Install/MergeEnvTemplate.js",
  installModules: "Scripts/Dev/install-node-modules.sh",
  lintByProject: "Scripts/Lint/LintByProject.js",
  devCompose: "Scripts/Dev/docker-compose.dev.yml",
  baseCompose: "docker-compose.base.yml",
  compose: "docker-compose.yml",
  appDevScript: "packages/App/scripts/dev.sh",
  appNodemon: "packages/App/nodemon.json",
  statusCheck: "Tests/Scripts/status-check.sh",
  endpointStatus: "Tests/Scripts/endpoint-status.sh",
  preflight: "Scripts/Install/Preflight.js",
  update: "Scripts/Install/Update.js",
  pullImages: "Scripts/Install/PullImages.js",
  homeInstaller: "packages/Home/Scripts/Install.sh",
  homeRoutes: "packages/Home/Routes.ts",
  homeConfig: "packages/Home/Utils/Config.ts",
  addressNotSetUp:
    "packages/App/FeatureSet/StatusPage/src/Utils/AddressNotSetUp.ts",
  backup: "backup.sh",
  backupDumps: "Scripts/Install/BackupDumps.sh",
  backupSchedule: "Scripts/Install/BackupSchedule.js",
  backupOffsite: "Scripts/Install/BackupOffsite.sh",
  backupOffsiteCheck: "Scripts/Install/BackupOffsiteCheck.js",
  doctor: "Scripts/Install/Doctor.js",
  restore: "restore.sh",
  rollback: "Scripts/Install/Rollback.js",
  ingressConfig: "packages/Nginx/default.conf.template",
  ingressTemplates: "packages/Nginx/envsubst-on-templates.sh",
  provisionPrimaryDomain:
    "packages/App/FeatureSet/Workers/Jobs/CoreSsl/ProvisionPrimaryDomain.ts",
  environmentConfig: `${COMMON_SERVER}/EnvironmentConfig.ts`,
  userService: `${COMMON_SERVER}/Services/UserService.ts`,
  firstAdminFromConfiguration: `${COMMON_SERVER}/Utils/FirstAdmin/FirstAdminFromConfiguration.ts`,
  globalConfigFromEnv:
    "packages/App/FeatureSet/Workers/DataMigrations/UpdateGlobalCongfigFromEnv.ts",
  startServer: `${COMMON_SERVER}/Utils/StartServer.ts`,
  // The status routes, mounted at / for every host name (#12985).
  statusApi: `${COMMON_SERVER}/API/StatusAPI.ts`,
  commonApi: `${COMMON_SERVER}/API/Index.ts`,
  serviceRoute: "packages/Common/ServiceRoute.ts",
  accountsApiPaths: "packages/App/FeatureSet/Accounts/src/Utils/ApiPaths.ts",
  postgresMigrations: `${COMMON_SERVER}/Infrastructure/Postgres/SchemaMigrations/Index.ts`,
  postgresMigrationList: `${COMMON_SERVER}/Infrastructure/Postgres/SchemaMigrationList.ts`,
  chartValues: `${CHART}/values.yaml`,
  chartHelpers: `${CHART}/charts/oneuptime-partials/templates/_helpers.tpl`,
  chartScaleProfiles: `${CHART}/charts/oneuptime-partials/templates/_scale-profiles.tpl`,
  chartValkeyConfig: `${CHART}/templates/valkey-configmap.yaml`,
  chartKedaScaledObjects: `${CHART}/templates/keda-scaledobjects.yaml`,
  kedaGuide: "HelmChart/Docs/Keda.md",
  chartApp: `${CHART}/templates/app.yaml`,
  chartAppHeadlessService: `${CHART}/templates/app-headless-service.yaml`,
  chartNginx: `${CHART}/templates/nginx.yaml`,
  chartIngress: `${CHART}/templates/ingress.yaml`,
  chartEdge: `${CHART}/charts/oneuptime-partials/templates/_edge.tpl`,
  chartProbe: `${CHART}/templates/probe.yaml`,
  chartManifest: `${CHART}/Chart.yaml`,
  cnpgScheduledBackup: `${CHART}/templates/postgresql-cnpg-scheduledbackup.yaml`,
  logModel: "packages/Common/Models/AnalyticsModels/Log.ts",
  metricModel: "packages/Common/Models/AnalyticsModels/Metric.ts",
  spanModel: "packages/Common/Models/AnalyticsModels/Span.ts",
  exceptionModel: "packages/Common/Models/AnalyticsModels/ExceptionInstance.ts",
  profileModel: "packages/Common/Models/AnalyticsModels/Profile.ts",
  profileSampleModel: "packages/Common/Models/AnalyticsModels/ProfileSample.ts",
  settingsSideMenu: `${DASHBOARD}/Pages/Settings/SideMenu.tsx`,
  settingsRoutes: `${DASHBOARD}/Routes/SettingsRoutes.tsx`,
  telemetrySettings: `${DASHBOARD}/Pages/Settings/TelemetrySettings.tsx`,
  userSettingsSideMenu: `${DASHBOARD}/Pages/UserSettings/SideMenu.tsx`,
  workspaceSideMenuSection: `${DASHBOARD}/Components/Workspace/WorkspaceSideMenuSection.ts`,
  connectCallbackMessage: `${DASHBOARD}/Utils/Workspace/ConnectCallbackMessage.ts`,
  workspaceOAuthState: `${COMMON_SERVER}/Utils/Workspace/WorkspaceOAuthState.ts`,
  slackApi: `${COMMON_SERVER}/API/SlackAPI.ts`,
  slackAuthorization: `${COMMON_SERVER}/Middleware/SlackAuthorization.ts`,
  slackManifest: `${COMMON_SERVER}/Utils/Workspace/Slack/app-manifest.json`,
  slackOrganization: `${COMMON_SERVER}/Utils/Workspace/Slack/SlackOrganization.ts`,
  slackIntegration: `${DASHBOARD}/Components/Slack/SlackIntegration.tsx`,
  slackDocumentation: `${DASHBOARD}/Components/Slack/SlackIntegrationDocumentation.tsx`,
  teamsApi: `${COMMON_SERVER}/API/MicrosoftTeamsAPI.ts`,
  teamsSignInAuthority: `${COMMON_SERVER}/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsSignInAuthority.ts`,
  teamsDocumentation: `${DASHBOARD}/Components/MicrosoftTeams/MicrosoftTeamsIntegrationDocumentation.tsx`,
  teamsHosts: `${COMMON_SERVER}/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsHosts.ts`,
  teamsUtil: `${COMMON_SERVER}/Utils/Workspace/MicrosoftTeams/MicrosoftTeams.ts`,
  teamsProjectChoice: `${COMMON_SERVER}/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsProjectChoice.ts`,
  projectChoiceStore: `${COMMON_SERVER}/Utils/Workspace/WorkspaceProjectChoiceStore.ts`,
  teamsServiceUrl: `${COMMON_SERVER}/Utils/Workspace/MicrosoftTeams/MicrosoftTeamsServiceUrl.ts`,
  teamsIntegration: `${DASHBOARD}/Components/MicrosoftTeams/MicrosoftTeamsIntegration.tsx`,
  teamsChatsCard: `${DASHBOARD}/Components/MicrosoftTeams/MicrosoftTeamsChatsCard.tsx`,
  twilioMigration:
    "packages/App/FeatureSet/Workers/DataMigrations/UpdateGlobalCongfigFromEnv.ts",
  twilioHttpClient: `${NOTIFICATION}/Utils/TwilioHttpClient.ts`,
  notificationIndex: `${NOTIFICATION}/Index.ts`,
  smsApi: `${NOTIFICATION}/API/SMS.ts`,
  callApi: `${NOTIFICATION}/API/Call.ts`,
  incomingCallApi: `${NOTIFICATION}/API/IncomingCall.ts`,
  callTimelineApi: `${COMMON_SERVER}/API/UserOnCallLogTimelineAPI.ts`,
  twilioWebhookSignature: `${COMMON_SERVER}/Utils/TwilioWebhookSignature.ts`,
  twilioCallbackRefusalLog: `${COMMON_SERVER}/Utils/TwilioCallbackRefusalLog.ts`,
  callTimelineModel:
    "packages/Common/Models/DatabaseModels/UserOnCallLogTimeline.ts",
  callSmsConfigTable: `${DASHBOARD}/Components/CallSMS/CallSMSConfigTable.tsx`,
  statusPageSubscriberSettings: `${DASHBOARD}/Pages/StatusPages/View/SubscriberSettings.tsx`,
  notificationSmsService: `${NOTIFICATION}/Services/SmsService.ts`,
  notificationCallService: `${NOTIFICATION}/Services/CallService.ts`,
  adminLocale: `${ADMIN_DASHBOARD}/Locales/en.json`,
  adminSettingsSideMenu: `${ADMIN_DASHBOARD}/Pages/Settings/SideMenu.tsx`,
  adminAuthentication: `${ADMIN_DASHBOARD}/Pages/Settings/Authentication/Index.tsx`,
  adminProbes: `${ADMIN_DASHBOARD}/Pages/Settings/Probes/Index.tsx`,
  adminGlobalProbeStatus: `${ADMIN_DASHBOARD}/Components/Probe/GlobalProbeStatus.tsx`,
  adminCallSms: `${ADMIN_DASHBOARD}/Pages/Settings/CallSMS/Index.tsx`,
  githubApi: `${COMMON_SERVER}/API/GitHubAPI.ts`,
  githubUtil: `${COMMON_SERVER}/Utils/CodeRepository/GitHub/GitHub.ts`,
  githubWebhookEvents: `${COMMON_SERVER}/Utils/CodeRepository/GitHub/GitHubWebhookEvents.ts`,
  githubWebhookHandler: `${COMMON_SERVER}/Utils/CodeRepository/GitHub/GitHubWebhookHandler.ts`,
  githubConversation: `${COMMON_SERVER}/Utils/CodeRepository/GitHub/GitHubConversation.ts`,
  gitHubConnect: `${DASHBOARD}/Components/Code/GitHubConnect.tsx`,
  navigationItems: `${DASHBOARD}/Utils/NavigationItems.tsx`,
  navBar: "packages/Common/UI/Components/Navbar/NavBar.tsx",
};

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const jsYaml: { load: (text: string) => unknown } = require(
  path.join(REPO_DIR, "packages", "Common", "node_modules", "js-yaml"),
);

// The pure half of the script `npm run update` merges config.env with.
const mergeEnvScript: {
  ENTERPRISE_TAG_PREFIX: string;
  mergeEnvTemplate: (
    templateContents: string,
    envContents: string,
  ) => { contents: string };
} = require(path.join(REPO_DIR, "Scripts", "Install", "MergeEnvTemplate.js"));

// The steps `npm start` runs before Compose starts anything.
const preflightScript: {
  SKIP_SETTING: string;
  DOCKER_MESSAGES: Record<string, string>;
  dockerFindings: unknown;
  resourceFindings: unknown;
  portFindings: unknown;
  hostFindings: unknown;
} = require(path.join(REPO_DIR, "Scripts", "Install", "Preflight.js"));
const databasePasswordScript: {
  SETTING: string;
  ENCRYPTION_SECRET_SETTING: string;
} = require(
  path.join(REPO_DIR, "Scripts", "Install", "GenerateDatabasePassword.js"),
);
const placeholderSecretsScript: {
  GENERATED_SECRETS: Array<string>;
  BUNDLED_DATASTORE_PASSWORDS: Array<{ passwordSettings: Array<string> }>;
  readSettings: (contents: string) => Map<string, string>;
} = require(
  path.join(REPO_DIR, "Scripts", "Install", "ReplacePlaceholderSecrets.js"),
);
const followIngressScript: {
  followIngressPort: (contents: string) => {
    contents: string;
    moved: Array<string>;
    url: string | null;
  };
  describeMoved: (moved: Array<string>, url: string) => string;
  ingressUrlOf: (value: string) => { url: string; port: number } | null;
  ingressRequestOf: (
    value: string,
  ) => { url: string; host: string; port: number } | null;
} = require(path.join(REPO_DIR, "Scripts", "Install", "FollowIngressPort.js"));
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

// A row of a Markdown table.
const TABLE_ROW: RegExp = /^\|.*\|$/;

// The row under a table's header.
const TABLE_SEPARATOR: RegExp = /^\|(?:\s*:?-+:?\s*\|)+$/;

// A Markdown heading: its marks and its text.
const HEADING: RegExp = /^(#{1,6}) /;

const INLINE_CODE: RegExp = /`([^`]+)`/g;

// "npm run <script>" anywhere on a page.
const NPM_RUN: RegExp = /npm run ([a-z][a-z0-9:-]*)/g;

// A "KEY=value" line of config.example.env.
const CONFIG_LINE: RegExp = /^([A-Z][A-Z0-9_]*)=(.*)$/;

const PLACEHOLDER_SECRET: string = "please-change-this-to-random-value";

// A host port, as the first cell of the Docker Compose ports table writes it.
const PORT_NUMBER: RegExp = /^\d+$/;

// A GitHub Actions workflow file.
const YAML_FILE: RegExp = /\.ya?ml$/;

// The spaces of an event's name, which GitHub writes as underscores.
const SPACES: RegExp = / /g;

// "  IssueComment = "issue_comment"," - a member of the webhook event enum.
const ENUM_MEMBER_VALUE: RegExp = /[=] "([a-z_]+)",/g;

// The same member, with its name: "IssueComment" and "issue_comment".
const ENUM_MEMBER_AND_VALUE: RegExp = /(\w+) [=] "([a-z_]+)",/g;

// "GitHubWebhookEvent.IssueComment" - a member of that enum the handler names.
const NAMED_WEBHOOK_EVENT: RegExp = /GitHubWebhookEvent\.(\w+)/g;

// A section of an object-literal side menu: its title and its links.
interface MenuSection {
  title: string;
  items: Array<string>;
}

// "{ title: "Workspace", items: [" - a section of a menu written as data.
const OBJECT_MENU_SECTION: RegExp =
  /title: "([^"]+)",\s*(?:defaultCollapsed: (?:true|false),\s*)?items: \[/g;

// "link: { title: "Slack"," - one of a section's links.
const OBJECT_MENU_ITEM: RegExp = /link: \{\s*title: "([^"]+)"/g;

// "<SideMenuSection title=...>" - a section of a menu written as JSX.
const JSX_MENU_SECTION: RegExp = /<SideMenuSection\b([^>]*)>/g;

// A JSX menu's titles: a key of the app's own locale.
const JSX_TITLE: RegExp = /title=\{t\("([^"]+)"\)\}/;

const JSX_ITEM: RegExp = /title: t\("([^"]+)"\)/g;

/*
 * A country's number range written into prose, such as "+65 3": a country
 * code, a space and the digit its numbers start with. Bounded, so linear.
 */
const COUNTRY_NUMBER_RANGE: RegExp = /\+\d{1,3} \d\b/g;

/*
 * A markdown link to an https address: "](https://...)". The address can
 * hold no bracket or space, so a match cannot run on past the next link.
 */
const MARKDOWN_HTTPS_LINK: RegExp = /\]\((https:\/\/[^()[\]\s]+)\)/g;

/*
 * Singapore in each docs language's own words: the country the Twilio page
 * once took its example from, before it explained the case for every
 * country.
 */
const SINGAPORE_BY_LANGUAGE: Readonly<Record<string, string>> = {
  en: "Singapore",
  de: "Singapur",
  fr: "Singapour",
  es: "Singapur",
  it: "Singapore",
  pt: "Singapura",
  nl: "Singapore",
  da: "Singapore",
  no: "Singapore",
  sv: "Singapore",
  ru: "Сингапур",
  ja: "シンガポール",
  ko: "싱가포르",
  "zh-CN": "新加坡",
  "zh-TW": "新加坡",
  hi: "सिंगापुर",
  fa: "سنگاپور",
};

const SINGAPORE_IN_EVERY_LANGUAGE: ReadonlyArray<string> = [
  ...new Set(Object.values(SINGAPORE_BY_LANGUAGE)),
];

// A page's links to Twilio's guidelines, as parsed addresses.
function twilioGuidelineLinks(markdown: string): Array<URL> {
  return [...markdown.matchAll(MARKDOWN_HTTPS_LINK)]
    .map((match: RegExpExecArray): URL => {
      return new URL(match[1] as string);
    })
    .filter((url: URL): boolean => {
      return (
        url.origin === "https://www.twilio.com" &&
        url.pathname.split("/").includes("guidelines")
      );
    });
}

function readSource(key: string): string {
  const relativePath: string | undefined = SOURCES[key];

  expect({ key, known: Boolean(relativePath) }).toEqual({ key, known: true });

  return fs.readFileSync(path.join(REPO_DIR, relativePath as string), "utf8");
}

// What an error answer sent: its status and its body, as the route handed them over.
interface SentAnswer {
  status: number | null;
  body: unknown;
}

/*
 * An error answered as the server's catch-all answers it
 * (Response.sendErrorResponse), drawn into a response that keeps what it
 * was sent. The log line it writes is left out of the test's output.
 */
function sendErrorAnswer(error: NotFoundException): SentAnswer {
  const answer: SentAnswer = { status: null, body: undefined };
  const response: ExpressResponse = {
    status: (code: number): ExpressResponse => {
      answer.status = code;
      return response;
    },
    send: (body: unknown): ExpressResponse => {
      answer.body = body;
      return response;
    },
  } as unknown as ExpressResponse;

  const logged: ReturnType<typeof jest.spyOn> = jest
    .spyOn(logger, "error")
    .mockImplementation((): void => {});

  try {
    ResponseUtil.sendErrorResponse(
      { headers: {}, socket: {} } as unknown as ExpressRequest,
      response,
      error,
    );
  } finally {
    logged.mockRestore();
  }

  return answer;
}

function sourceExists(relativePath: string): boolean {
  return fs.existsSync(path.join(REPO_DIR, relativePath));
}

function english(page: string): string {
  return readPage("en", page);
}

// A cell's text without the backticks or bold marks around it.
function unwrap(cell: string): string {
  if (cell.startsWith("**") && cell.endsWith("**")) {
    return cell.slice(2, -2);
  }

  if (cell.startsWith("`") && cell.endsWith("`")) {
    return cell.slice(1, -1);
  }

  return cell;
}

function inlineCodes(text: string): Array<string> {
  return [...text.matchAll(INLINE_CODE)].map(
    (match: RegExpExecArray): string => {
      return match[1] as string;
    },
  );
}

/*
 * The lines of a page outside its fenced code blocks, so a "#" comment in a
 * shell example is not read as a heading.
 */
function proseLines(markdown: string): Array<string | null> {
  let inFence: boolean = false;

  return markdown.split("\n").map((line: string): string | null => {
    if (line.trim().startsWith("```")) {
      inFence = !inFence;
      return null;
    }

    return inFence ? null : line;
  });
}

// From a heading to the next heading of the same or a higher level.
function sectionOf(markdown: string, heading: string): string {
  const lines: Array<string> = markdown.split("\n");
  const prose: Array<string | null> = proseLines(markdown);
  const start: number = prose.findIndex((line: string | null): boolean => {
    return line !== null && line.trim() === heading;
  });

  expect({ heading, found: start >= 0 }).toEqual({ heading, found: true });

  const level: number = (HEADING.exec(heading)?.[1] || "").length;
  let end: number = lines.length;

  for (let index: number = start + 1; index < lines.length; index++) {
    const marks: RegExpExecArray | null = HEADING.exec(prose[index] || "");

    if (marks && (marks[1] as string).length <= level) {
      end = index;
      break;
    }
  }

  return lines.slice(start, end).join("\n");
}

// The cells of every table row of a text, header rows included.
function tableRows(text: string): Array<Array<string>> {
  return proseLines(text)
    .map((line: string | null): string => {
      return (line || "").trim();
    })
    .filter((line: string): boolean => {
      return TABLE_ROW.test(line) && !TABLE_SEPARATOR.test(line);
    })
    .map((line: string): Array<string> => {
      return line
        .slice(1, -1)
        .split("|")
        .map((cell: string): string => {
          return cell.trim();
        });
    });
}

// The one table row of a text whose first cell is this text.
function rowOf(text: string, firstCell: string): Array<string> {
  const rows: Array<Array<string>> = tableRows(text).filter(
    (cells: Array<string>): boolean => {
      return cells[0] === firstCell;
    },
  );

  expect({ firstCell, rows: rows.length }).toEqual({ firstCell, rows: 1 });

  return rows[0] as Array<string>;
}

// The bodies of a page's fenced blocks with this info string.
function fencedBlocks(markdown: string, info: string): Array<string> {
  return [
    ...markdown.matchAll(
      new RegExp("^```" + escapeRegExp(info) + "\\n([\\s\\S]*?)\\n```", "gm"),
    ),
  ].map((match: RegExpExecArray): string => {
    return match[1] as string;
  });
}

// A block of a source file: from a marker to the next occurrence of an end marker.
function blockFrom(source: string, marker: string, end: string): string {
  const start: number = source.indexOf(marker);

  expect({ marker, found: start >= 0 }).toEqual({ marker, found: true });

  const stop: number = source.indexOf(end, start + marker.length);

  return source.slice(start, stop === -1 ? undefined : stop);
}

// Every block of a source that starts with this marker, in order.
function blocksFrom(
  source: string,
  marker: string,
  end: string,
): Array<string> {
  const blocks: Array<string> = [];
  let start: number = source.indexOf(marker);

  while (start >= 0) {
    const stop: number = source.indexOf(end, start + marker.length);

    blocks.push(source.slice(start, stop === -1 ? undefined : stop));
    start = source.indexOf(marker, start + marker.length);
  }

  return blocks;
}

/*
 * A Twilio form's fields for one column, as both forms write them: a field
 * whose help, fold or need follows what the config is used for is written
 * once for each answer that shows it.
 */
function twilioFormFields(
  source: string,
  column: string,
  title: string,
): Array<string> {
  return blocksFrom(
    source,
    `${column}: true,\n            },\n            title: "${title}",`,
    "\n          },",
  );
}

// The name a source gives a use: "CallsAndSms" for "Calls and SMS".
function useMemberName(use: TwilioConfigUse): string {
  const member: [string, string] | undefined = Object.entries(
    TwilioConfigUse,
  ).find(([, value]: [string, string]): boolean => {
    return value === use;
  });

  expect({ use, named: Boolean(member) }).toEqual({ use, named: true });

  return (member as [string, string])[0];
}

// A form field's showIf line: what follows "showIf: ", to the end of the line.
const SHOW_IF: RegExp = /showIf: ([^\n]+)/;

/*
 * Whether a form field is shown for this use: its showIf names the use -
 * isUsedForSmsOnly on the Dashboard, usedFor(TwilioConfigUse.SmsOnly) on the
 * Admin Dashboard.
 */
function isShownFor(field: string, use: TwilioConfigUse): boolean {
  const showIf: string = SHOW_IF.exec(field)?.[1] || "";

  return showIf.includes(useMemberName(use));
}

// Whether an Express router registers this method and path.
function registersRoute(
  source: string,
  method: "get" | "post",
  route: string,
): boolean {
  return new RegExp(`router\\.${method}\\(\\s*"${escapeRegExp(route)}"`).test(
    source,
  );
}

// config.example.env, as the settings it ships and their first values.
function configExample(): Map<string, string> {
  const values: Map<string, string> = new Map<string, string>();

  for (const line of readSource("configExample").split("\n")) {
    const match: RegExpExecArray | null = CONFIG_LINE.exec(line);

    if (match && !values.has(match[1] as string)) {
      values.set(match[1] as string, match[2] as string);
    }
  }

  return values;
}

function scriptsOf(key: "rootPackage" | "appPackage"): Record<string, string> {
  return (JSON.parse(readSource(key)) as { scripts: Record<string, string> })
    .scripts;
}

function yamlOf(key: string): Record<string, unknown> {
  return jsYaml.load(readSource(key)) as Record<string, unknown>;
}

interface StockResources {
  requests?: Record<string, unknown>;
  limits?: Record<string, unknown>;
}

/*
 * The requests and limits the chart gives a service whose resources are
 * empty, with no scale profile: the YAML of oneuptime.stockResources.
 */
function chartStockResources(): Record<string, StockResources> {
  const helpers: string = readSource("chartHelpers");
  const define: string = '{{- define "oneuptime.stockResources" -}}\n';
  const start: number = helpers.indexOf(define);

  expect(start).toBeGreaterThan(-1);

  const body: string = helpers.slice(
    start + define.length,
    helpers.indexOf("{{- end -}}", start),
  );

  return jsYaml.load(body) as Record<string, StockResources>;
}

/*
 * A named template of the chart's helpers, from its define to the comment or
 * the define after it: its own {{- end -}} lines cannot tell where it stops.
 */
function chartDefine(name: string): string {
  const helpers: string = readSource("chartHelpers");
  const start: number = helpers.indexOf(`{{- define "${name}" -}}`);

  expect({ name, defined: start > -1 }).toEqual({ name, defined: true });

  const ends: Array<number> = ["\n{{/*", "\n{{- define "]
    .map((next: string): number => {
      return helpers.indexOf(next, start);
    })
    .filter((end: number): boolean => {
      return end > -1;
    });

  return helpers.slice(start, Math.min(...ends));
}

/*
 * What each scale profile sets, as templates/_scale-profiles.tpl defines it
 * (#12870): a define of YAML for each profile, oneuptime.scale.profile.<name>,
 * which oneuptime.scale.config includes.
 */
function chartScaleProfiles(): Record<string, Record<string, unknown>> {
  const config: string = chartDefine("oneuptime.scale.config");
  const defines: Array<RegExpMatchArray> = Array.from(
    readSource("chartScaleProfiles").matchAll(
      /^\{\{- define "oneuptime\.scale\.profile\.([a-z]+)" -\}\}\n([\s\S]*?)^\{\{- end -\}\}$/gm,
    ),
  );
  const profiles: Record<string, Record<string, unknown>> = {};

  expect(config).toContain(
    '{{- include (printf "oneuptime.scale.profile.%s" $scale) . -}}',
  );

  for (const define of defines) {
    profiles[define[1] as string] = jsYaml.load(define[2] as string) as Record<
      string,
      unknown
    >;
  }

  return profiles;
}

// A Kubernetes CPU quantity, in cores: "500m" or 2.
function cpuCores(quantity: unknown): number {
  const text: string = String(quantity);

  return text.endsWith("m") ? Number(text.slice(0, -1)) / 1000 : Number(text);
}

const BINARY_MEMORY_QUANTITY: RegExp = /^(\d+)(Mi|Gi)$/;

// A Kubernetes memory quantity in binary units, in MiB: "512Mi" or "4Gi".
function mebibytes(quantity: unknown): number {
  const match: RegExpMatchArray | null = BINARY_MEMORY_QUANTITY.exec(
    String(quantity),
  );

  expect({ quantity, binary: Boolean(match) }).toEqual({
    quantity,
    binary: true,
  });

  return Number(match![1]) * (match![2] === "Gi" ? 1024 : 1);
}

type ComposeService = Record<string, unknown>;

function composeServices(key: string): Record<string, ComposeService> {
  return yamlOf(key)["services"] as Record<string, ComposeService>;
}

// A value of a parsed YAML or JSON document, by a dotted path.
function valueAt(root: unknown, dottedPath: string): unknown {
  let node: unknown = root;

  for (const part of dottedPath.split(".")) {
    if (!node || typeof node !== "object") {
      return undefined;
    }

    node = (node as Record<string, unknown>)[part];
  }

  return node;
}

// The dotted path of every value a parsed YAML document sets.
function leafPaths(node: unknown, prefix: string = ""): Array<string> {
  if (!node || typeof node !== "object" || Array.isArray(node)) {
    return prefix ? [prefix] : [];
  }

  return Object.entries(node as Record<string, unknown>).flatMap(
    ([key, child]: [string, unknown]): Array<string> => {
      return leafPaths(child, prefix ? `${prefix}.${key}` : key);
    },
  );
}

// A step of a GitHub Actions job, as far as the Node.js check reads it.
interface WorkflowStep {
  uses?: string;
  run?: string;
  with?: Record<string, unknown>;
}

// A step that runs the smoke test of a package npm publishes.
const PACKAGE_SMOKE_TEST: RegExp = /\bSmokeTest\w*Package\.js\b/;

function isNodeSetup(step: WorkflowStep): boolean {
  return (
    (step.uses || "").startsWith("actions/setup-node@") &&
    step.with?.["node-version"] !== undefined
  );
}

/*
 * How many times a workflow sets up each Node.js line only to install a
 * package npm publishes and use it, as a project on that line does: every
 * step from that setup-node to the next one runs the package's smoke test
 * (SmokeTestNpmPackage.js, for @oneuptime/common). Nothing of the repository
 * runs on such a line.
 */
function packageSmokeTestLines(workflow: unknown): Map<string, number> {
  const lines: Map<string, number> = new Map<string, number>();
  const jobs: Record<string, { steps?: Array<WorkflowStep> } | null> =
    (
      workflow as {
        jobs?: Record<string, { steps?: Array<WorkflowStep> } | null>;
      } | null
    )?.jobs || {};

  for (const job of Object.values(jobs)) {
    const steps: Array<WorkflowStep> = job?.steps || [];

    steps.forEach((step: WorkflowStep, index: number): void => {
      if (!isNodeSetup(step)) {
        return;
      }

      const next: number = steps.findIndex(
        (later: WorkflowStep, laterIndex: number): boolean => {
          return laterIndex > index && isNodeSetup(later);
        },
      );
      const onThisLine: Array<WorkflowStep> = steps.slice(
        index + 1,
        next === -1 ? steps.length : next,
      );

      if (
        onThisLine.length > 0 &&
        onThisLine.every((later: WorkflowStep): boolean => {
          return PACKAGE_SMOKE_TEST.test(later.run || "");
        })
      ) {
        const line: string = String(step.with?.["node-version"]);
        lines.set(line, (lines.get(line) || 0) + 1);
      }
    });
  }

  return lines;
}

// Unset, or set to nothing: what a chart default that sets no resources looks like.
function isEmptySetting(value: unknown): boolean {
  return (
    value === null ||
    value === undefined ||
    (typeof value === "object" &&
      Object.keys(value as Record<string, unknown>).length === 0)
  );
}

/*
 * The lines the chart's helpers give one environment variable: its value, or
 * the Secret key it is read from.
 */
function chartEnvBlock(name: string): string {
  const helpers: string = readSource("chartHelpers");
  const start: number = helpers.indexOf(`- name: ${name}\n`);

  expect({ name, found: start >= 0 }).toEqual({ name, found: true });

  const rest: string = helpers.slice(start + 1);
  const ends: Array<number> = ["\n- name: ", "\n{{- /*", "\n\n"].map(
    (marker: string): number => {
      const at: number = rest.indexOf(marker);
      return at === -1 ? rest.length : at;
    },
  );

  return rest.slice(0, Math.min(...ends));
}

// The text of a named template the chart's partials define (a library subchart, #13471).
function chartTemplateDefinition(name: string): string {
  const templates: string = path.join(
    REPO_DIR,
    CHART,
    "charts/oneuptime-partials/templates",
  );

  for (const file of fs.readdirSync(templates)) {
    if (!file.endsWith(".tpl")) {
      continue;
    }

    const text: string = fs.readFileSync(path.join(templates, file), "utf8");
    const start: number = text.indexOf(`{{- define "${name}" -}}`);

    if (start === -1) {
      continue;
    }

    const end: number = text.indexOf("{{- define ", start + 1);

    return text.slice(start, end === -1 ? text.length : end);
  }

  return "";
}

/*
 * Whether the chart sets a variable from a Helm value: in its env block, or
 * in a named template the block includes, as HTTP_PROTOCOL reads
 * httpProtocol where tls does not say (#12868).
 */
function chartSetsFrom(variable: string, helmValue: string): boolean {
  const block: string = chartEnvBlock(variable);

  if (block.includes(`$.Values.${helmValue}`)) {
    return true;
  }

  return [...block.matchAll(/include "([^"]+)"/g)].some(
    (included: RegExpMatchArray): boolean => {
      return chartTemplateDefinition(included[1] as string).includes(
        `.Values.${helmValue}`,
      );
    },
  );
}

// The sections of a side menu written as an array of objects.
function objectMenuSections(source: string): Array<MenuSection> {
  const heads: Array<RegExpExecArray> = [
    ...source.matchAll(OBJECT_MENU_SECTION),
  ];

  return heads.map((head: RegExpExecArray, index: number): MenuSection => {
    const end: number =
      index + 1 < heads.length ? heads[index + 1]!.index : source.length;

    return {
      title: head[1] as string,
      items: [...source.slice(head.index, end).matchAll(OBJECT_MENU_ITEM)].map(
        (item: RegExpExecArray): string => {
          return item[1] as string;
        },
      ),
    };
  });
}

// The sections of a JSX side menu, with the app's locale keys read as the words they draw.
function jsxMenuSections(
  source: string,
  words: (key: string) => string,
): Array<MenuSection> {
  return [...source.matchAll(JSX_MENU_SECTION)].map(
    (head: RegExpExecArray): MenuSection => {
      const close: number = source.indexOf("</SideMenuSection>", head.index);
      const body: string = source.slice(
        head.index + head[0].length,
        close === -1 ? source.length : close,
      );
      const title: RegExpExecArray | null = JSX_TITLE.exec(head[1] as string);

      return {
        title: title ? words(title[1] as string) : "",
        items: [...body.matchAll(JSX_ITEM)].map(
          (item: RegExpExecArray): string => {
            return words(item[1] as string);
          },
        ),
      };
    },
  );
}

function menuSection(sections: Array<MenuSection>, title: string): MenuSection {
  const section: MenuSection | undefined = sections.find(
    (candidate: MenuSection): boolean => {
      return candidate.title === title;
    },
  );

  expect({ title, found: Boolean(section) }).toEqual({ title, found: true });

  return section as MenuSection;
}

// A dotted key of the Admin Dashboard's nested locale, as its t() reads it.
function adminText(key: string): string {
  const text: unknown = valueAt(JSON.parse(readSource("adminLocale")), key);

  expect({ key, found: typeof text === "string" }).toEqual({
    key,
    found: true,
  });

  return text as string;
}

// Every string a JSON value holds, however deep.
function stringsIn(value: unknown): Array<string> {
  if (typeof value === "string") {
    return [value];
  }

  if (value && typeof value === "object") {
    return Object.values(value as Record<string, unknown>).flatMap(stringsIn);
  }

  return [];
}

// The TypeScript files of a folder of the repository, outside builds and tests.
function serverSourcesUnder(relativeDirectory: string): Array<string> {
  const files: Array<string> = [];
  const walk: (directory: string) => void = (directory: string): void => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      if (
        ["node_modules", "build", "dist", "Tests"].includes(entry.name) ||
        entry.name.startsWith(".")
      ) {
        continue;
      }

      const fullPath: string = path.join(directory, entry.name);

      if (entry.isDirectory()) {
        walk(fullPath);
      } else if (entry.name.endsWith(".ts")) {
        files.push(path.relative(REPO_DIR, fullPath));
      }
    }
  };

  walk(path.join(REPO_DIR, relativeDirectory));

  return files;
}

/*
 * A page's environment variable table: each Docker Compose variable is read
 * by the server, and the chart sets it from the Helm value in the same row.
 */
function expectEnvironmentTableHeld(page: string, heading: string): number {
  const environmentConfig: string = readSource("environmentConfig");
  const rows: Array<Array<string>> = tableRows(
    sectionOf(english(page), heading),
  ).slice(1);

  for (const row of rows) {
    const variable: string = unwrap(row[0] as string);
    const helmValue: string = unwrap(row[1] as string);

    expect({
      variable,
      // Read as it is, or by one of the shared parsers (#12876).
      readByServer:
        environmentConfig.includes(`process.env["${variable}"]`) ||
        new RegExp(`\\bparse[A-Za-z]+EnvVar\\(\\s*"${variable}"`).test(
          environmentConfig,
        ),
      setByChart: chartSetsFrom(variable, helmValue),
    }).toEqual({ variable, readByServer: true, setByChart: true });
  }

  return rows.length;
}

describe("the commands the pages run", () => {
  it("every npm script any of the seven pages runs is the repository's, or the App's", () => {
    const root: Record<string, string> = scriptsOf("rootPackage");
    const app: Record<string, string> = scriptsOf("appPackage");
    const named: Set<string> = new Set<string>();

    for (const page of PAGES) {
      for (const match of english(page).matchAll(NPM_RUN)) {
        named.add(match[1] as string);
      }
    }

    expect(named.size).toBeGreaterThan(15);

    for (const script of named) {
      expect({ script, known: script in root || script in app }).toEqual({
        script,
        known: true,
      });
    }
  });

  it("npm start and npm run start give Compose config.env's settings and recreate the containers, rather than restart them", () => {
    const start: string = scriptsOf("rootPackage")["start"] as string;

    expect(start).toContain(
      "sh ./Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d",
    );
    expect(start).not.toContain("restart");

    for (const page of [SLACK, TEAMS, GITHUB]) {
      expect({
        page,
        says: english(page).includes(
          "`docker compose restart` does not re-read",
        ),
      }).toEqual({ page, says: true });
    }
  });
});

describe("Local Development, against the scripts it runs", () => {
  const page: string = english(LOCAL);

  it("npm run dev switches config.env to development, prepares the checkout and starts the development compose file", () => {
    const scripts: Record<string, string> = scriptsOf("rootPackage");

    expect(scripts["dev"]).toContain("npm run config-to-dev");
    expect(scripts["dev"]).toContain("npm run prerun");
    expect(scripts["dev"]).toMatch(
      /-f Scripts\/Dev\/docker-compose\.dev\.yml up\s+--remove-orphans\s+-d/,
    );
    expect(scripts["config-to-dev"]).toContain(
      "ReplaceValueInConfig.js ENVIRONMENT development",
    );
    expect(scripts["prerun"]).toContain("bash ./Scripts/Install/configure.sh");

    expect(page).toContain(
      "starts the stack defined in `Scripts/Dev/docker-compose.dev.yml`",
    );
    expect(page).toContain("Sets `ENVIRONMENT=development` in `config.env`.");
  });

  it("the preparation asks for the sudo password before it installs anything", () => {
    const main: string = blockFrom(
      readSource("configure"),
      "main() {",
      "\n}\n",
    );
    const askedAt: number = main.indexOf('sudo echo ""');

    expect(askedAt).toBeGreaterThan(-1);
    expect(askedAt).toBeLessThan(main.indexOf("install_system_packages"));
    expect(page).toContain("| Prepare | Asks for your sudo password,");
    expect(page).toContain(
      "`npm run dev` asks for your password before it installs anything.",
    );
  });

  it("the preparation installs exactly the tools the page lists, and only those that are missing", () => {
    const configure: string = readSource("configure");
    const main: string = blockFrom(configure, "main() {", "\n}\n");

    expect(configure).toContain('REQUIRED_PACKAGES="git curl"');

    for (const step of [
      "setup_nodejs",
      "setup_docker",
      "setup_gomplate",
      "setup_tsnode",
    ]) {
      expect(main).toContain(step);
    }

    for (const check of [
      "if ! command_exists node || ! command_exists npm; then",
      "if ! command_exists docker; then",
      "if ! command_exists gomplate; then",
      "if ! command_exists ts-node; then",
    ]) {
      expect(configure).toContain(check);
    }

    expect(page).toContain(
      "installs tools that are missing (Git, curl, Node.js, Docker, gomplate, ts-node)",
    );
    expect(page).toContain("it skips every tool that is already installed");
  });

  it("the preparation pulls the current branch, merges new settings and renders every Dockerfile template", () => {
    const configure: string = readSource("configure");

    expect(configure).toMatch(/\n\s+git pull\n/);
    expect(configure).toContain("node ./Scripts/Install/MergeEnvTemplate.js");
    expect(configure).toContain('-name "Dockerfile.tpl"');
    expect(configure).toContain('| gomplate > "${dockerfile_template%.tpl}"');

    expect(page).toContain(
      "runs `git pull` on your current branch, adds new settings from `config.example.env` to `config.env`, and renders every `Dockerfile.tpl` into a `Dockerfile`",
    );
  });

  it("the App runs your checkout, restarts its API on a server change and rebuilds the dashboards", () => {
    const app: ComposeService = composeServices("devCompose")[
      "app"
    ] as ComposeService;
    const devScript: string = readSource("appDevScript");
    const nodemon: { watch: Array<string> } = JSON.parse(
      readSource("appNodemon"),
    ) as { watch: Array<string> };

    expect(app["volumes"]).toContain("./packages/App:/usr/src/app:cached");
    expect(devScript).toContain("npm run dev:api &");
    expect(devScript).toContain("npm run watch-frontend:dashboard &");
    expect(devScript).toContain("npm run watch-frontend:admin-dashboard &");
    expect(scriptsOf("appPackage")["dev:api"]).toBe("npx nodemon");
    expect(nodemon.watch).toEqual(
      expect.arrayContaining(["./", "../Common/Server"]),
    );

    expect(page).toContain(
      "The App restarts its API when a server file changes and rebuilds the dashboards as you edit them.",
    );
  });

  it("Node.js 26 is what the repository asks for and what CI runs", () => {
    const engines: { node: string } = (
      JSON.parse(readSource("rootPackage")) as { engines: { node: string } }
    ).engines;
    const workflows: string = path.join(REPO_DIR, ".github", "workflows");
    const versions: Set<string> = new Set<string>();
    /*
     * The older lines a package npm publishes is installed on and used, as a
     * project on that line does (Common Test's npm package job, on every
     * line @oneuptime/common supports - NpmPackageWiring holds which): no
     * step of the repository runs there.
     */
    const packageLines: Set<string> = new Set<string>();

    for (const file of fs.readdirSync(workflows)) {
      if (!YAML_FILE.test(file)) {
        continue;
      }

      const workflow: string = fs.readFileSync(
        path.join(workflows, file),
        "utf8",
      );
      const smokeTestLines: Map<string, number> = packageSmokeTestLines(
        jsYaml.load(workflow),
      );

      for (const match of workflow.matchAll(/node-version:\s*'?(\d+)'?/g)) {
        const line: string = match[1] as string;
        const smokeTests: number = smokeTestLines.get(line) || 0;

        if (line !== "26" && smokeTests > 0) {
          smokeTestLines.set(line, smokeTests - 1);
          packageLines.add(line);
          continue;
        }

        versions.add(line);
      }
    }

    expect(engines.node).toBe(">=26.0.0");
    expect([...versions]).toEqual(["26"]);
    for (const line of packageLines) {
      expect(Number(line)).toBeLessThan(26);
    }
    expect(page).toContain("| **Node.js 26 or later, and npm** |");
  });

  it("the datastores are published on the ports the page lists, with the users and databases config.example.env ships", () => {
    const dev: Record<string, ComposeService> = composeServices("devCompose");
    const config: Map<string, string> = configExample();
    const ports: string = sectionOf(page, "### Ports");

    // On this machine's loopback address only, which is what localhost reaches.
    expect(dev["postgres"]?.["ports"]).toContain(
      "127.0.0.1:${DATABASE_PUBLISHED_PORT:-5400}:5432",
    );
    expect(dev["clickhouse"]?.["ports"]).toEqual(
      expect.arrayContaining(["127.0.0.1:8189:8123", "127.0.0.1:9034:9000"]),
    );
    expect(dev["valkey"]?.["ports"]).toContain("127.0.0.1:6310:6379");
    expect(config.get("CLICKHOUSE_PORT")).toBe("8123");
    expect(config.get("DATABASE_USERNAME")).toBe("postgres");
    expect(config.get("DATABASE_NAME")).toBe("oneuptimedb");
    expect(config.get("CLICKHOUSE_USER")).toBe("default");
    expect(config.get("CLICKHOUSE_DATABASE")).toBe("oneuptime");

    for (const password of [
      "DATABASE_PASSWORD",
      "CLICKHOUSE_PASSWORD",
      "VALKEY_PASSWORD",
    ]) {
      expect(config.has(password)).toBe(true);
    }

    expect(rowOf(ports, "PostgreSQL")).toEqual([
      "PostgreSQL",
      "`localhost:5400`",
      "User `postgres`, database `oneuptimedb`, password `DATABASE_PASSWORD`",
    ]);
    expect(rowOf(ports, "ClickHouse")).toEqual([
      "ClickHouse",
      "`localhost:8189` (HTTP), `localhost:9034` (native)",
      "User `default`, database `oneuptime`, password `CLICKHOUSE_PASSWORD`",
    ]);
    expect(rowOf(ports, "Valkey")).toEqual([
      "Valkey",
      "`localhost:6310`",
      "Password `VALKEY_PASSWORD`",
    ]);
  });

  it("the stack serves OneUptime on ports 80 and 443, through the base ingress", () => {
    const ingress: ComposeService = composeServices("baseCompose")[
      "ingress"
    ] as ComposeService;
    const config: Map<string, string> = configExample();

    expect(
      (
        composeServices("devCompose")["ingress"]?.["extends"] as {
          service: string;
        }
      )["service"],
    ).toBe("ingress");
    /*
     * Ports 80 and 443 even where config.env leaves them empty (#10170);
     * OTLP over gRPC where ONEUPTIME_OTLP_GRPC_PORT says, closed when it is
     * empty (#12977); and this server's own requests on 127.0.0.1:7848
     * while INGRESS_PROXY_PROTOCOL is set (#12980).
     */
    expect(ingress["ports"]).toEqual([
      "${ONEUPTIME_HTTP_PORT:-80}:7849",
      "${STATUS_PAGE_HTTPS_PORT:-443}:7850",
      "${ONEUPTIME_OTLP_GRPC_PORT:-127.0.0.1:}:4317",
      "127.0.0.1:${INGRESS_PROXY_PROTOCOL:+7848}:7848",
    ]);
    expect(config.get("ONEUPTIME_HTTP_PORT")).toBe("80");
    expect(config.get("STATUS_PAGE_HTTPS_PORT")).toBe("443");
    expect(page).toContain(
      "The stack serves OneUptime on `http://localhost` (port 80), and HTTPS on port 443.",
    );
  });

  it("the rebuild commands build the development compose file, and force-build-dev skips the cache", () => {
    const scripts: Record<string, string> = scriptsOf("rootPackage");
    const commands: string = sectionOf(page, "### Commands");

    expect(scripts["build"]).toContain(
      "-f Scripts/Dev/docker-compose.dev.yml build",
    );
    expect(scripts["force-build-dev"]).toBe(
      "npm run config-to-dev && npm run force-build",
    );
    expect(scripts["force-build"]).toMatch(
      /docker-compose\.dev\.yml build\s+--no-cache/,
    );
    expect(
      rowOf(commands, "Rebuild the images, after a dependency change")[1],
    ).toBe("`npm run build`, then `npm run dev`");
    expect(rowOf(commands, "Rebuild the images from scratch")[1]).toBe(
      "`npm run force-build-dev`, then `npm run dev`",
    );
  });

  it("npm run down stops the stack without its volumes", () => {
    const scripts: Record<string, string> = scriptsOf("rootPackage");

    const stop: string = scripts["stop"] as string;

    expect(scripts["down"]).toBe("npm run stop");
    expect(stop).toContain("docker compose down --remove-orphans");
    expect(stop.slice(stop.indexOf("docker compose down"))).not.toMatch(
      /--volumes|\s-v\b/,
    );
    expect(page).toContain(
      "`npm run down` keeps your data: the PostgreSQL and ClickHouse volumes survive it.",
    );
  });

  it("install-modules deletes and reinstalls every package's node_modules", () => {
    const script: string = readSource("installModules");

    expect(scriptsOf("rootPackage")["install-modules"]).toBe(
      "bash ./Scripts/Dev/install-node-modules.sh",
    );
    expect(script).toContain("packages/*/");
    expect(script).toContain("rm -rf node_modules");
    expect(script).toContain("npm install --force");
    expect(page).toContain(
      "`npm run install-modules`, which deletes and reinstalls every package's `node_modules`",
    );
  });

  it("lint and fix-lint lint the whole repository, so the page lints the changed files instead", () => {
    const scripts: Record<string, string> = scriptsOf("rootPackage");

    for (const script of ["lint", "fix-lint"]) {
      expect(scripts[script]).toContain("node ./Scripts/Lint/LintByProject.js");
      expect(scripts[script]).not.toContain("--changed");
    }

    expect(page).toContain(
      "Avoid `npm run lint` and `npm run fix-lint`: they lint the whole repository.",
    );
  });

  it("fix-lint:changed lints and fixes what the branch changed since origin/main, one ESLint process per project, as the page says", () => {
    const scripts: Record<string, string> = scriptsOf("rootPackage");
    const lintByProject: string = readSource("lintByProject");

    // One `npx eslint` over several packages' files ran out of memory (#6848).
    expect(scripts["fix-lint:changed"]).toContain(
      "node ./Scripts/Lint/LintByProject.js --changed --fix",
    );
    expect(lintByProject).toContain('const DEFAULT_BASE = "origin/main";');
    expect(page).toContain("```bash\nnpm run fix-lint:changed\n```");
    expect(page).toContain(
      "It takes every file that differs from `origin/main`, committed or not, and runs ESLint once for each TypeScript project they belong to",
    );

    // Paths after --: the files of your choice, grouped the same way.
    expect(lintByProject).toContain(
      "node Scripts/Lint/LintByProject.js [eslint options...] -- <path>...",
    );
    expect(page).toContain(
      "```bash\nnode Scripts/Lint/LintByProject.js --fix -- packages/App/path/to/File.ts\n```",
    );
    expect(page).not.toContain("npx eslint --fix");
  });

  it("a PostgreSQL migration is generated into the folder the page names, and runs once Index.ts lists it", () => {
    const scripts: Record<string, string> = scriptsOf("rootPackage");

    expect(scripts["generate-postgres-migration"]).toContain(
      "migration:generate ./packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/",
    );
    expect(scripts["check-postgres-schema-drift"]).toBe(
      "bash ./Scripts/Postgres/CheckSchemaDrift.sh",
    );
    expect(readSource("postgresMigrations")).toContain("export default [");
    // What the migrate Job applies: Index.ts's list (SchemaMigrationList, #12145).
    expect(readSource("postgresMigrationList")).toContain(
      'await import("./SchemaMigrations/Index")',
    );
    expect(page).toContain(
      "Register the new file in `packages/Common/Server/Infrastructure/Postgres/SchemaMigrations/Index.ts`: it does not run until it is listed there.",
    );
  });

  it("ClickHouse data migrations are written by hand in the folder the page names", () => {
    expect(sourceExists("packages/App/FeatureSet/Workers/DataMigrations")).toBe(
      true,
    );
    expect(
      sourceExists("packages/App/FeatureSet/Workers/DataMigrations/Index.ts"),
    ).toBe(true);
    expect(page).toContain(
      "Write the migration by hand in `packages/App/FeatureSet/Workers/DataMigrations`",
    );
  });

  /*
   * #12837: the first account becomes the master admin, and only a sign-up
   * that holds the server's setup token creates it. The App writes the link
   * that holds it to its log while the server has no account, and npm start
   * prints it once OneUptime is up.
   */
  it("the first account becomes the master admin, only through the link that holds the setup token, and the Admin Dashboard is at /admin", () => {
    const userService: string = readSource("userService");

    expect(userService).toContain(
      "FirstAdminSetupToken.assertMatches(data.setupToken);",
    );
    expect(userService).toContain("data.user.isMasterAdmin = isFirstAccount;");
    expect(readSource("serviceRoute")).toContain(
      'export const AdminDashboardRoute: Route = new Route("/admin");',
    );
    expect(page).toContain(
      "The first account becomes the master admin, who can open the Admin Dashboard at `http://localhost/admin`.",
    );
    expect(page).toContain(
      "Open the sign-up link the App writes to its log as it starts, on the line that begins with `Create the admin account at`, and sign up.",
    );
    expect(readSource("firstAdminFromConfiguration")).toContain(
      "`Create the admin account at ${",
    );
    expect(english(COMPOSE)).toContain(
      "The first account on a new instance becomes its master admin, who can open the Admin Dashboard at `/admin`.",
    );
  });

  it("the App's container is named after the folder git clone makes", () => {
    for (const file of ["baseCompose", "compose", "devCompose"]) {
      expect({ file, name: yamlOf(file)["name"] }).toEqual({
        file,
        name: undefined,
      });
    }

    expect(composeServices("devCompose")["app"]).toBeDefined();
    expect(page).toContain(
      "git clone https://github.com/OneUptime/oneuptime.git\ncd oneuptime",
    );
    expect(page).toContain("`docker logs -f oneuptime-app-1`");
  });
});

describe("Docker Compose, against the compose files and scripts", () => {
  const page: string = english(COMPOSE);

  it("npm start prints the link that creates the admin account, and npm run status-check prints it again", () => {
    const statusCheck: string = readSource("statusCheck");

    expect(page).toContain(
      "Open the sign-up link `npm start` prints after **OneUptime is up!**, such as `http://localhost/accounts/register?setup=...`, and sign up.",
    );
    expect(page).toContain("`npm run status-check` prints the link again.");
    expect(scriptsOf("rootPackage")["status-check"]).toBe(
      "bash ./Tests/Scripts/status-check.sh",
    );
    expect(scriptsOf("rootPackage")["start"]).toContain("npm run status-check");
    expect(statusCheck).toContain(
      '/accounts/register?setup=$(url_encode "$SETUP_TOKEN")',
    );
    expect(statusCheck).toContain(
      "SETUP_TOKEN=$(read_setting ONEUPTIME_SETUP_TOKEN)",
    );
  });

  it("the admin account can be created without a browser, from config.env, as the installer asks", () => {
    const configExample: string = readSource("configExample");

    expect(page).toContain(
      "To create the account without a browser, set `ONEUPTIME_FIRST_ADMIN_EMAIL` and `ONEUPTIME_FIRST_ADMIN_PASSWORD` (15 to 100 characters) in `config.env` before the first start",
    );
    for (const setting of [
      "ONEUPTIME_FIRST_ADMIN_EMAIL=",
      "ONEUPTIME_FIRST_ADMIN_PASSWORD=",
      "DISABLE_SIGNUP=false",
    ]) {
      expect(configExample.split("\n")).toContain(setting);
    }
    expect(readSource("homeInstaller")).toContain(
      'set_config_literal "ONEUPTIME_FIRST_ADMIN_PASSWORD" "$password"',
    );
    expect(readSource("baseCompose")).toContain(
      "ONEUPTIME_FIRST_ADMIN_PASSWORD: ${ONEUPTIME_FIRST_ADMIN_PASSWORD:-}",
    );
  });

  it("DISABLE_SIGNUP turns sign-up off from the first start, and the Admin Dashboard's switch decides after", () => {
    expect(page).toContain(
      "To have sign-up off from the first start, set `DISABLE_SIGNUP=true` in `config.env` before it: OneUptime reads it once, while the server is new, and the switch decides from then on.",
    );
    expect(readSource("baseCompose")).toContain(
      "DISABLE_SIGNUP: ${DISABLE_SIGNUP:-false}",
    );
    // Read by the shared parser since #12876: true, in any case, turns sign-up off.
    expect(readSource("globalConfigFromEnv")).toContain(
      'disableSignup: parseBooleanEnvVar("DISABLE_SIGNUP", false),',
    );
  });

  it("each service in the table runs the image the table names", () => {
    const release: Record<string, ComposeService> = composeServices("compose");
    const base: Record<string, ComposeService> = composeServices("baseCompose");
    const rows: Array<Array<string>> = tableRows(
      sectionOf(page, "## How it works"),
    ).slice(1);

    expect(
      rows.map((row: Array<string>): string => {
        return unwrap(row[0] as string);
      }),
    ).toEqual([
      "ingress",
      "app",
      "probe-1",
      "global-runner",
      "postgres",
      "clickhouse",
      "valkey",
    ]);

    // Each image under the registry IMAGE_REGISTRY names, when it names one (#12978).
    const withoutRegistry: (image: unknown) => unknown = (
      image: unknown,
    ): unknown => {
      return typeof image === "string"
        ? image.split("${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}").join("")
        : image;
    };

    for (const row of rows) {
      const service: string = unwrap(row[0] as string);
      const releaseImage: string | undefined = withoutRegistry(
        release[service]?.["image"],
      ) as string | undefined;
      let image: unknown = withoutRegistry(base[service]?.["image"]);

      if (releaseImage) {
        expect(releaseImage.endsWith(":${APP_TAG}")).toBe(true);
        image = releaseImage.slice(0, releaseImage.lastIndexOf(":"));
      }

      /*
       * PostgreSQL's major version is POSTGRES_VERSION, which npm start sets
       * to the one a new install runs (#12893): the table names that one.
       */
      if (service === "postgres") {
        expect(image).toBe("postgres:${POSTGRES_VERSION:-15}");
        image = `postgres:${
          SupportedVersionsUtil.getSupport(Datastore.PostgreSQL).recommended
        }`;
      }

      expect({ service, image }).toEqual({
        service,
        image: unwrap(row[1] as string),
      });
    }
  });

  it("the probe uses the host's network, and npm start moves its URLs to the ingress the proxy steps publish; the global Runner calls the app directly", () => {
    const base: Record<string, ComposeService> = composeServices("baseCompose");
    const config: Map<string, string> = configExample();
    const proxyStep: string = blockFrom(
      page,
      "#### Move the ingress off ports 80 and 443",
      "#### Tell OneUptime it is behind a proxy",
    );
    const portLines: Array<string> = (
      fencedBlocks(proxyStep, 'ini title="config.env"')[0] as string
    ).split("\n");
    const start: string = scriptsOf("rootPackage")["start"] as string;
    // config.env with the step's lines, as an operator would edit it.
    const edited: string = readSource("configExample")
      .split("\n")
      .map((line: string): string => {
        const replacement: string | undefined = portLines.find(
          (portLine: string): boolean => {
            return line.startsWith(
              portLine.slice(0, portLine.indexOf("=") + 1),
            );
          },
        );

        return replacement || line;
      })
      .join("\n");
    const followed: {
      contents: string;
      moved: Array<string>;
      url: string | null;
    } = followIngressScript.followIngressPort(edited);
    const after: Map<string, string> = placeholderSecretsScript.readSettings(
      followed.contents,
    );

    /*
     * The step moves the ingress alone, OTLP over gRPC with it so that every
     * way in passes the proxy (#12977); npm start moves the rest, before
     * Compose starts.
     */
    expect(portLines).toEqual([
      "ONEUPTIME_HTTP_PORT=127.0.0.1:8080",
      "STATUS_PAGE_HTTPS_PORT=127.0.0.1:8443",
      "ONEUPTIME_OTLP_GRPC_PORT=127.0.0.1:4317",
    ]);
    expect(followed.moved).toEqual([
      "GLOBAL_PROBE_1_ONEUPTIME_URL",
      "GLOBAL_PROBE_2_ONEUPTIME_URL",
    ]);
    expect(after.get("GLOBAL_PROBE_1_ONEUPTIME_URL")).toBe(
      "http://localhost:8080",
    );
    expect(
      followIngressScript.describeMoved(followed.moved, followed.url as string),
    ).toContain("are now http://localhost:8080 in config.env.");
    expect(start).toContain("node ./Scripts/Install/FollowIngressPort.js");
    expect(start.indexOf("FollowIngressPort.js")).toBeLessThan(
      start.indexOf("docker compose up"),
    );
    expect(proxyStep).toContain(
      "`npm start` moves it to the ingress's new port, `http://localhost:8080`, and says so.",
    );
    expect(page).toContain(
      "`npm start` moves it to the ingress's port while it points at `localhost`.",
    );

    expect(base["probe-1"]?.["network_mode"]).toBe("host");
    expect(valueAt(base, "probe-1.environment.ONEUPTIME_URL")).toBe(
      "${GLOBAL_PROBE_1_ONEUPTIME_URL}",
    );
    expect(config.get("GLOBAL_PROBE_1_ONEUPTIME_URL")).toBe("http://localhost");

    // The global Runner calls the app on the oneuptime network: no URL to move.
    expect(base["global-runner"]?.["networks"]).toEqual(["oneuptime"]);
    expect(valueAt(base, "global-runner.environment.ONEUPTIME_URL")).toBe(
      "http://app:${APP_PORT}",
    );
    expect(base["runner"]).toBeUndefined();
    expect(config.has("ONEUPTIME_RUNNER_ONEUPTIME_URL")).toBe(false);

    expect(rowOf(sectionOf(page, "## How it works"), "`probe-1`")[2]).toContain(
      "It uses the host's network.",
    );
    expect(page).toContain(
      "It reaches OneUptime at `GLOBAL_PROBE_1_ONEUPTIME_URL`, which is `http://localhost` (port 80) by default.",
    );
    expect(page).not.toContain(
      "GLOBAL_PROBE_1_ONEUPTIME_URL=http://localhost:8080",
    );
  });

  it("probe-1 runs by default; probe-2 is only in the base file, for an override that adds it", () => {
    expect(composeServices("compose")["probe-1"]).toBeDefined();
    expect(composeServices("compose")["probe-2"]).toBeUndefined();
    expect(composeServices("baseCompose")["probe-2"]).toBeDefined();
    // run-probes named probe-2 too, which the stock compose file does not define (#6826).
    expect(scriptsOf("rootPackage")["run-probes"]).toMatch(/-d probe-1$/);
    expect(scriptsOf("rootPackage")["run-probes"]).toContain(
      "docker compose up --remove-orphans -d probe-1",
    );
    expect(page).toContain("(`probe-1` runs by default)");
  });

  it("PostgreSQL and ClickHouse keep their data in the volumes the page names, and Valkey writes to its own only with VALKEY_APPEND_ONLY=yes", () => {
    const base: Record<string, ComposeService> = composeServices("baseCompose");
    const command: string = base["valkey"]?.["command"] as string;

    // The postgres volume, or the one npm run upgrade-postgres moved the data to (#12893).
    expect(base["postgres"]?.["volumes"]).toContain(
      "${POSTGRES_VOLUME:-postgres}:/var/lib/postgresql/data",
    );
    expect(base["clickhouse"]?.["volumes"]).toContain(
      "clickhouse:/var/lib/clickhouse/",
    );

    /*
     * The append-only file goes to /data, the valkey volume, and only with
     * VALKEY_APPEND_ONLY=yes: unset, compose and config.example.env both say
     * no. RDB snapshots stay off either way. It holds what is queued: the
     * jobs waiting to run and the telemetry already accepted.
     */
    expect(base["valkey"]?.["volumes"]).toEqual(["valkey:/data"]);
    expect(command).toContain('--save ""');
    expect(command).toContain('--appendonly "$${VALKEY_APPEND_ONLY:-no}"');
    expect(command).toContain("--dir /data");
    expect(valueAt(base, "valkey.environment.VALKEY_APPEND_ONLY")).toBe(
      "${VALKEY_APPEND_ONLY:-no}",
    );
    expect(configExample().get("VALKEY_APPEND_ONLY")).toBe("no");
    expect(readSource("configExample")).toContain(
      "# yes keeps what Valkey holds across a restart of it, a reboot or an update:\n# the jobs waiting to run and the telemetry already accepted,",
    );
    expect(
      Object.keys(yamlOf("compose")["volumes"] as Record<string, unknown>),
    ).toEqual(expect.arrayContaining(["postgres", "clickhouse", "valkey"]));

    expect(page).toContain("Stored in the `postgres` volume.");
    expect(page).toContain("Stored in the `clickhouse` volume.");
    expect(page).toContain(
      "Cache and queues. It keeps nothing on disk unless you set `VALKEY_APPEND_ONLY=yes`, which keeps queued jobs and accepted telemetry in the `valkey` volume across a restart.",
    );
    expect(page).toContain(
      "Your data stays in the `oneuptime_postgres` and `oneuptime_clickhouse` volumes",
    );
    expect(page).toContain(
      "--branch release https://github.com/OneUptime/oneuptime.git\ncd oneuptime",
    );
  });

  it("each host port is the default of the setting in its row", () => {
    const base: Record<string, ComposeService> = composeServices("baseCompose");
    const config: Map<string, string> = configExample();
    const rows: Array<Array<string>> = tableRows(
      sectionOf(page, "## Requirements"),
    ).filter((row: Array<string>): boolean => {
      return PORT_NUMBER.test(row[0] as string);
    });

    expect(
      rows.map((row: Array<string>): string => {
        return row[0] as string;
      }),
    ).toEqual(["80", "443", "4317", "5400", "3874"]);

    for (const row of rows) {
      const settings: Array<string> = inlineCodes(row[2] as string);

      if (unwrap(row[1] as string) === "postgres") {
        /*
         * Published on the server's loopback address, as the row says, at
         * the setting's port: 5400 unless config.env moves it.
         */
        expect(
          composeServices("compose")[unwrap(row[1] as string)]?.["ports"],
        ).toContain(`127.0.0.1:\${${settings[0]}:-${row[0]}}:5432`);
        expect(inlineCodes(row[3] as string)).toContain("127.0.0.1");
      }

      if (
        unwrap(row[1] as string) === "ingress" &&
        settings[0] === "ONEUPTIME_OTLP_GRPC_PORT"
      ) {
        // The row's port from config.example.env; empty closes it, as the row says (#12977).
        expect(base["ingress"]?.["ports"]).toContain(
          `\${${settings[0]}:-127.0.0.1:}:${row[0]}`,
        );
        expect(row[3] as string).toContain(
          "Leave the setting empty to close it.",
        );
      } else if (unwrap(row[1] as string) === "ingress") {
        // The row's port even where config.env leaves the setting empty (#10170).
        expect(
          (base["ingress"]?.["ports"] as Array<string>).filter(
            (entry: string): boolean => {
              return entry.startsWith(`\${${settings[0]}:-${row[0]}}:`);
            },
          ),
        ).toHaveLength(1);
      }

      expect({
        port: row[0],
        setting: config.get(settings[0] as string),
      }).toEqual({ port: row[0], setting: row[0] });
    }

    // 7848 is this server's own, on 127.0.0.1 alone (#12980): no row of the table.
    expect(base["ingress"]?.["ports"]).toEqual([
      "${ONEUPTIME_HTTP_PORT:-80}:7849",
      "${STATUS_PAGE_HTTPS_PORT:-443}:7850",
      "${ONEUPTIME_OTLP_GRPC_PORT:-127.0.0.1:}:4317",
      "127.0.0.1:${INGRESS_PROXY_PROTOCOL:+7848}:7848",
    ]);
    expect(valueAt(base, "probe-1.environment.PORT")).toBe(
      "${GLOBAL_PROBE_1_PORT}",
    );
    // The global Runner publishes no host port (the shared Runner's 3876 went with it).
    expect(base["global-runner"]?.["ports"]).toBeUndefined();
    expect(config.has("ONEUPTIME_RUNNER_PORT")).toBe(false);
    expect(config.get("DATABASE_BACKUP_HOST")).toBe("localhost");
    // Empty: the scripts take the port PostgreSQL is published on.
    expect(config.get("DATABASE_BACKUP_PORT")).toBe("");
  });

  it("the secrets the page names are every placeholder config.example.env ships, and npm start gives each a value before Compose starts", () => {
    const shipped: Array<string> = [...configExample().entries()]
      .filter(([, value]: [string, string]): boolean => {
        return value.includes(PLACEHOLDER_SECRET);
      })
      .map(([key]: [string, string]): string => {
        return key;
      })
      .sort();
    const section: string = sectionOf(page, "### Generate random secrets");
    const named: Array<string> = tableRows(section)
      .slice(1)
      .flatMap((row: Array<string>): Array<string> => {
        return inlineCodes(row[0] as string);
      })
      .sort();
    // What GenerateDatabasePassword.js and ReplacePlaceholderSecrets.js set.
    const setByNpmStart: Array<string> = [
      databasePasswordScript.SETTING,
      databasePasswordScript.ENCRYPTION_SECRET_SETTING,
      ...placeholderSecretsScript.GENERATED_SECRETS,
      ...placeholderSecretsScript.BUNDLED_DATASTORE_PASSWORDS.map(
        (entry: { passwordSettings: Array<string> }): string => {
          return entry.passwordSettings[0] as string;
        },
      ),
    ].sort();
    const start: string = scriptsOf("rootPackage")["start"] as string;

    expect(shipped.length).toBe(10);
    expect(named).toEqual(shipped);
    expect(setByNpmStart).toEqual(shipped);
    for (const step of [
      "node ./Scripts/Install/GenerateDatabasePassword.js",
      "node ./Scripts/Install/ReplacePlaceholderSecrets.js",
    ]) {
      expect(start).toContain(step);
      expect(start.indexOf(step)).toBeLessThan(
        start.indexOf("docker compose up"),
      );
    }

    // No install step makes them by hand; the Docker CLI's loop is in the section.
    expect(
      sectionOf(page, "## Install OneUptime").indexOf(
        "### Generate random secrets",
      ),
    ).toBeGreaterThan(
      sectionOf(page, "## Install OneUptime").lastIndexOf(":::\n"),
    );
    expect(section).toContain(
      "`npm start` gives each one its own random value before it starts anything, and names the settings it filled in:",
    );
    expect(section).toContain(
      "That is why `npm start` sets `DATABASE_PASSWORD` and `ENCRYPTION_SECRET` only on a new install, before PostgreSQL creates its database.",
    );
    expect(section).toContain(
      `while grep -q "${PLACEHOLDER_SECRET}" config.env`,
    );
    expect(section).toContain('grep -c "please-change-this" config.env');
    expect(page).toContain(
      "Before the first start, replace the placeholder secrets yourself, as [Generate random secrets](#generate-random-secrets) shows: only `npm start` does that for you.",
    );
  });

  it("npm start checks the server before anything else, stops on what the page lists, and skips the checks when asked", () => {
    const start: string = scriptsOf("rootPackage")["start"] as string;
    const preflight: string = readSource("preflight");
    const entry: string = blockFrom(
      page,
      ":::details npm start stops before it starts OneUptime",
      "\n:::\n",
    );

    expect(start.startsWith("node ./Scripts/Install/Preflight.js && ")).toBe(
      true,
    );
    for (const check of [
      preflightScript.dockerFindings,
      preflightScript.resourceFindings,
      preflightScript.portFindings,
      preflightScript.hostFindings,
    ]) {
      expect(typeof check).toBe("function");
    }
    expect(preflight).toContain(
      "OneUptime did not start. Fix what is marked ✗, then run npm start again.",
    );
    expect(preflightScript.SKIP_SETTING).toBe("ONEUPTIME_SKIP_PREFLIGHT");
    expect(fencedBlocks(entry, "bash")).toEqual([
      `${preflightScript.SKIP_SETTING}=true npm start`,
    ]);
    expect(entry).toContain("Each line marked ✗ says what to change.");
    expect(page).toContain(
      "`npm start` checks the server first: Docker, memory, disk space, the ports OneUptime uses and `HOST`.",
    );

    // The permission entry shows the command the check's own line gives.
    expect(preflightScript.DOCKER_MESSAGES["permission"]).toContain(
      "sudo usermod -aG docker $USER",
    );
    expect(
      blockFrom(
        page,
        ':::details Docker says "permission denied" when you run npm start',
        "\n:::\n",
      ),
    ).toContain("sudo usermod -aG docker $USER");
  });

  it("the one command the page offers is the installer oneuptime.com serves, which runs the page's steps", () => {
    const command: string =
      "curl -fsSL https://oneuptime.com/install.sh | bash";
    const installer: string = readSource("homeInstaller");
    const install: string = sectionOf(page, "## Install OneUptime");

    expect(fencedBlocks(install, "bash")[0]).toBe(command);
    expect(install.indexOf(command)).toBeLessThan(install.indexOf(":::steps"));
    expect(installer).toContain(`#   ${command}`);
    expect(readSource("homeRoutes")).toContain('app.get("/install.sh"');
    expect(readSource("homeConfig")).toContain(
      'export const InstallScriptPath: string = "/usr/src/app/Scripts/Install.sh";',
    );

    // What the page says it does: the tools, the release branch into ./oneuptime, HOST, npm start.
    expect(installer).toContain('BRANCH="${ONEUPTIME_BRANCH:-release}"');
    expect(installer).toContain('INSTALL_DIR="${ONEUPTIME_DIR:-oneuptime}"');
    for (const step of [
      "ensure_git_and_curl",
      "ensure_node",
      "install_docker",
      "configure_host",
    ]) {
      expect(installer).toContain(`\n${step}() {`);
    }
    expect(installer).toContain('sg docker -c "npm start"');
    expect(install).toContain(
      "It installs Docker, Git and Node.js where they are missing, clones the release branch into a `oneuptime` folder, asks for the address people will use and runs `npm start`:",
    );

    // ...and has Docker start at every boot where systemd runs it (#12846).
    expect(install).toContain(
      "On a server with systemd, the installer also has Docker start at every boot (`systemctl enable docker`), so OneUptime comes back after a reboot.",
    );
    expect(installer).toContain("\nensure_docker_at_boot() {");
    expect(installer).toContain(
      "    ensure_docker\n    ensure_docker_at_boot\n",
    );
    expect(installer).toContain("as_root systemctl enable docker;");
  });

  // #12847: and ends with a checked server.
  it("the installer then runs npm run finish-setup, and takes every answer of the page's example from the environment", () => {
    const installer: string = readSource("homeInstaller");
    const install: string = sectionOf(page, "## Install OneUptime");
    const example: string = fencedBlocks(install, "bash")[1] as string;

    expect(install).toContain(
      "Once OneUptime is up, it runs `npm run finish-setup`. That checks the admin account, HTTPS, email, with a test email to the admin, the probe and backups,",
    );
    expect(scriptsOf("rootPackage")["finish-setup"]).toBe(
      "node ./Scripts/Install/FinishSetup.js",
    );
    expect(installer).toContain("    npm run finish-setup || true\n");
    expect(installer).toContain(
      '    sg docker -c "npm run finish-setup" || true\n',
    );
    expect(installer).toContain("    start_oneuptime\n    finish_setup\n}");

    // The example is the installer, with answers from the environment.
    expect(
      example.startsWith("curl -fsSL https://oneuptime.com/install.sh | \\\n"),
    ).toBe(true);
    expect(example.endsWith("\n  bash")).toBe(true);

    const names: Array<string> = [
      ...example.matchAll(/^ {2}(ONEUPTIME_[A-Z_]+)=/gm),
    ].map((match: RegExpMatchArray): string => {
      return match[1] as string;
    });

    expect(names.length).toBeGreaterThan(6);

    for (const name of names) {
      // Listed at the top of the installer, as the page says, and read by it.
      expect({
        name,
        listed: installer.includes(`\n#   ${name}=`),
        read: installer.includes(`\${${name}:-`),
      }).toEqual({ name, listed: true, read: true });
    }

    expect(example).toContain("ONEUPTIME_HTTPS_MODE=letsencrypt \\");
    expect(installer).toContain("        letsencrypt | built-in | ssl)");
    expect(example).toContain("ONEUPTIME_DISABLE_SIGNUP=true \\");
    expect(installer).toContain("        true | yes | 1)");
  });

  it("npm start runs the Docker CLI tab's command, then the status check", () => {
    const scripts: Record<string, string> = scriptsOf("rootPackage");

    expect(scripts["start"]).toContain(
      "sh ./Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d",
    );
    // Then the doctor's quiet run (#6826), and its full run when the check fails (#12806).
    expect(scripts["start"]).toMatch(
      /&& sh \.\/Scripts\/Install\/DoctorOnFailure\.sh npm run status-check && node \.\/Scripts\/Install\/Doctor\.js --after-start$/,
    );
    expect(scripts["status-check"]).toBe(
      "bash ./Tests/Scripts/status-check.sh",
    );
    // The same loader, without Node.js: a POSIX shell is all it needs.
    expect(page).toContain(
      "sh Scripts/Install/WithConfig.sh docker compose up --remove-orphans -d",
    );
    expect(page).not.toContain("config.env | xargs");
  });

  it("the status check checks the ingress config.env publishes unless it is given an address, and ends with the words the page quotes", () => {
    const check: string = readSource("statusCheck");

    expect(check).toContain('HOST_TO_CHECK="${1-}"');
    // Under localhost, at the address the ingress is published on (#10024).
    expect(check).toContain(
      'HOST_TO_CHECK=$(with_port localhost "$INGRESS_PORT")',
    );
    expect(check).toContain(
      'RESOLVE="localhost:${INGRESS_PORT}:${resolved_address}"',
    );
    // ONEUPTIME_HTTP_PORT, 80 when it names no port, as Compose publishes it.
    expect(check).toContain("read_published ONEUPTIME_HTTP_PORT 80");
    expect(check).toContain('echo "🚀 OneUptime is up! 🚀"');
    expect(readSource("endpointStatus")).toContain("Maximum retries reached");

    expect(page).toContain("ends with **OneUptime is up!**");
    expect(page).toContain(
      ':::details npm start ends with "Maximum retries reached"',
    );
    expect(page).toContain(
      "It checks the ingress where `ONEUPTIME_HTTP_PORT` publishes it, address and port, such as `127.0.0.1:8080`, with the host name `localhost`, as a browser on the server would.",
    );
    expect(page).toContain(
      "`npm start` checks OneUptime where the ingress now listens, `127.0.0.1:8080`, and ends with **OneUptime is up!**",
    );
    // The proxy steps restart with npm start; nobody runs the check by hand.
    expect(page).not.toContain("bash Tests/Scripts/status-check.sh");
  });

  // #10169: and HOST over HTTPS, where the ingress serves it itself.
  it("with PROVISION_SSL=true the status check also checks HOST over HTTPS where STATUS_PAGE_HTTPS_PORT publishes the ingress, as the page says", () => {
    const check: string = readSource("statusCheck");

    expect(page).toContain(
      "With `PROVISION_SSL=true` it also checks `HOST` over HTTPS, where `STATUS_PAGE_HTTPS_PORT` publishes the ingress.",
    );
    expect(check).toContain(
      'if [ "$(read_setting PROVISION_SSL)" = "true" ] && [ -n "$https_name" ]; then',
    );
    expect(check).toContain(
      'https_name=$(https_name_of "$(read_setting HOST)")',
    );
    expect(check).toContain("read_published STATUS_PAGE_HTTPS_PORT 443");
    expect(check).toContain(
      'HTTPS_URL="https://$(with_port "$https_name" "$PUBLISHED_PORT" 443)/status/ready"',
    );
    expect(check).toContain(
      'bash "$scriptDir/endpoint-status.sh" "App (HTTPS)" "$HTTPS_URL" "$HTTPS_RESOLVE" "$HTTPS_CHECKED_AT" STATUS_PAGE_HTTPS_PORT',
    );
  });

  /*
   * Behind a proxy of one's own, the ingress listens on 127.0.0.1 alone, and
   * routes by host name (#10024): the page says what each caller sends it,
   * and each sends that.
   */
  it("with the ingress on 127.0.0.1, each caller sends the host name the page says, one the ingress serves OneUptime under", () => {
    const restartStep: string = page.slice(
      page.indexOf("#### Restart OneUptime on the new ports"),
      page.indexOf("#### Configure the proxy"),
    );
    const check: string = readSource("statusCheck");

    expect(restartStep).toContain(
      "The ingress routes requests by host name: only `HOST` and `localhost` reach the whole application, and any other name, the address `127.0.0.1` included, is treated as a status page domain.",
    );
    expect(restartStep).toContain(
      "So your proxy passes on `HOST`, the name the browser asked for, the probe calls `http://localhost:8080`, and the check that ends `npm start`, like `npm run doctor`, connects to `127.0.0.1:8080` with the host name `localhost:8080`.",
    );

    // The ingress's primary server: localhost, ingress and HOST, nothing else.
    expect(readSource("ingressConfig")).toContain(
      "server_name localhost ingress ${HOST_SERVER_NAME};",
    );

    // The probe's URL, the doctor's request, and the check's.
    expect(followIngressScript.ingressUrlOf("127.0.0.1:8080")?.url).toBe(
      "http://localhost:8080",
    );
    expect(followIngressScript.ingressRequestOf("127.0.0.1:8080")).toEqual({
      url: "http://127.0.0.1:8080",
      host: "localhost:8080",
      port: 8080,
    });
    expect(check).toContain('CURL_TARGET=(--resolve "$RESOLVE")');
    expect(check).toContain(
      '"${CURL_TARGET[@]}" "$HOST_TO_CHECK/status/ready"',
    );
  });

  it("HTTPS settings ship as plain HTTP behind the ingress alone, and the proxy adds one hop", () => {
    const config: Map<string, string> = configExample();
    const environmentConfig: string = readSource("environmentConfig");

    expect(config.get("PROVISION_SSL")).toBe("false");
    expect(config.get("HTTP_PROTOCOL")).toBe("http");
    expect(config.get("TRUSTED_PROXY_HOPS")).toBe("1");
    /*
     * Read by the shared parsers since #12876: PROVISION_SSL and HTTP_PROTOCOL
     * exactly as written, as the ingress and the frontends read them, and
     * TRUSTED_PROXY_HOPS a whole number of 0 or more, else 1.
     */
    expect(environmentConfig).toContain(
      'parseBooleanEnvVar(\n  "PROVISION_SSL",\n  false,\n  {\n    isExact: true,\n  },\n);',
    );
    expect(environmentConfig).toContain(
      'parseEnumEnvVar("HTTP_PROTOCOL", ["http", "https"], "http", {\n    isExact: true,\n  }) === "https"',
    );
    expect(environmentConfig).toContain(
      'parseNumberEnvVar(\n  "TRUSTED_PROXY_HOPS",\n  1,\n  { min: 0, isInteger: true },\n);',
    );

    // Let OneUptime get a certificate, your own certificate (#12971), your own proxy.
    expect(page).toContain(
      "| **Settings** | `PROVISION_SSL=true`, `HTTP_PROTOCOL=https` | `SSL_CERTIFICATE_FILE`, `SSL_CERTIFICATE_KEY_FILE`, `HTTP_PROTOCOL=https` | `PROVISION_SSL=false`, `HTTP_PROTOCOL=https`, `TRUSTED_PROXY_HOPS=2` |",
    );
    expect(page).toContain(
      "`TRUSTED_PROXY_HOPS=2` counts your proxy and OneUptime's ingress",
    );
  });

  it("the certificate job checks every hour, renews under 30 days left, and needs a domain name", () => {
    const job: string = readSource("provisionPrimaryDomain");

    expect(job).toContain(
      'const JOB_NAME: string = "CoreSSL:EnsurePrimaryHostCertificate";',
    );
    expect(job).toContain(
      "schedule: IsDevelopment ? EVERY_FIFTEEN_MINUTE : EVERY_HOUR",
    );
    expect(job).toContain("runOnStartup: true");
    /*
     * 30 days of 24 hours, on a server in any zone (8876c082b44, #8473): the
     * same share of the life of a certificate that lives less than 90 days
     * (#12984).
     */
    expect(job).toMatch(
      /OneUptimeDate\.getCurrentDate\(\)\.getTime\(\)\s*\+\s*CertificateLifetime\.leadTimeInMs\(\{\s*leadTimeInMs: 30 \* 24 \* 60 \* 60 \* 1000,/,
    );
    expect(job).toContain("if (!ProvisionSsl) {");
    expect(job).toContain("if (!Domain.isValidDomain(hostnameOnly)) {");
    expect(job).toMatch(
      /logger\.error\(\s*`\$\{JOB_NAME\}: failed to provision SSL/,
    );
    expect(Domain.isValidDomain("localhost")).toBe(false);
    expect(Domain.isValidDomain("203.0.113.10")).toBe(false);
    expect(Domain.isValidDomain("oneuptime.example.com")).toBe(true);

    expect(page).toContain(
      "OneUptime orders the certificate when it starts and then checks it every hour, renewing it when fewer than 30 days are left.",
    );
    expect(page).toContain(
      "`HOST` has to be a domain name: OneUptime cannot get a certificate for an IP address or for `localhost`.",
    );
    expect(page).toContain(
      "the app logs an error that starts with `CoreSSL:EnsurePrimaryHostCertificate`",
    );
  });

  it("the ingress serves a temporary self-signed certificate until the first one arrives", () => {
    expect(readSource("ingressTemplates")).toContain(
      "Generating temporary self-signed certificate",
    );
    expect(page).toContain(
      "the ingress serves a temporary self-signed one and your browser warns you",
    );
  });

  it("the Nginx example keeps the limits of OneUptime's own ingress, and keeps MCP streams open", () => {
    const ingress: string = readSource("ingressConfig");
    const api: string = blockFrom(ingress, "location /api {", "\n    }\n");
    const aiApi: string = blockFrom(
      ingress,
      'location ~ "^/api/(ai-chat/',
      "\n    }\n",
    );
    const customDomainApi: string = blockFrom(
      ingress,
      'location ~ "^/api/(status-page-domain|',
      "\n    }\n",
    );
    const mcp: string = blockFrom(ingress, "location /mcp {", "\n    }\n");
    const example: string = fencedBlocks(
      page,
      'nginx title="/etc/nginx/conf.d/oneuptime.conf"',
    )[0] as string;

    expect({
      limit: "client_max_body_size 50M;",
      ingress: api.includes("client_max_body_size 50M;"),
    }).toEqual({
      limit: "client_max_body_size 50M;",
      ingress: true,
    });
    expect({
      limit: "client_max_body_size 50M;",
      example: example.includes("client_max_body_size 50M;"),
    }).toEqual({
      limit: "client_max_body_size 50M;",
      example: true,
    });

    for (const limit of [
      "proxy_read_timeout 300s;",
      "proxy_send_timeout 300s;",
    ]) {
      expect({
        limit,
        ingress: aiApi.includes(limit) && customDomainApi.includes(limit),
      }).toEqual({
        limit,
        ingress: true,
      });
      expect({ limit, example: example.includes(limit) }).toEqual({
        limit,
        example: true,
      });
    }

    for (const stream of [
      "proxy_buffering off;",
      "proxy_read_timeout 120s;",
      "proxy_send_timeout 120s;",
    ]) {
      expect(mcp).toContain(stream);
      expect(blockFrom(example, "location /mcp {", "}")).toContain(stream);
    }
  });

  /*
   * The recipes of Configure the proxy, one tab for each proxy (#12985):
   * each keeps the limits of OneUptime's own ingress it has a setting for,
   * and ends with the config.env lines of the steps above, its own hop
   * counted, and what npm run doctor -- --all then says.
   */
  it("each proxy recipe keeps the ingress's limits, and ends with config.env's lines and what the doctor then says", () => {
    const steps: string = page.slice(
      page.indexOf("### Use your own reverse proxy"),
      page.indexOf("### Custom domains behind your own proxy"),
    );
    const tabs: string = blockFrom(
      steps.slice(steps.indexOf("#### Configure the proxy")),
      ":::tabs\n",
      "\n:::\n",
    );
    const recipes: Map<string, string> = new Map<string, string>(
      tabs
        .split("\n@tab ")
        .slice(1)
        .map((recipe: string): [string, string] => {
          return [recipe.slice(0, recipe.indexOf("\n")), recipe];
        }),
    );
    const recipe: (title: string) => string = (title: string): string => {
      expect({ title, known: recipes.has(title) }).toEqual({
        title,
        known: true,
      });

      return recipes.get(title) as string;
    };

    expect([...recipes.keys()]).toEqual([
      "Caddy",
      "Nginx",
      "Traefik",
      "HAProxy",
      "Apache",
      "Cloudflare Tunnel",
      "AWS ALB",
    ]);

    // The settings each recipe ends with are those the steps above set.
    const ports: string = fencedBlocks(
      blockFrom(steps, "#### Move the ingress off ports 80 and 443", "#### "),
      'ini title="config.env"',
    )[0] as string;
    const behindProxy: Array<string> = (
      fencedBlocks(
        blockFrom(
          steps,
          "#### Tell OneUptime it is behind a proxy",
          "#### Restart",
        ),
        'ini title="config.env"',
      )[0] as string
    ).split("\n");

    expect(ports.split("\n")).toContain("ONEUPTIME_HTTP_PORT=127.0.0.1:8080");

    for (const line of [
      "HTTP_PROTOCOL=https",
      "PROVISION_SSL=false",
      "TRUSTED_PROXY_HOPS=2",
    ]) {
      expect(behindProxy).toContain(line);
    }

    /*
     * What the doctor says of a proxy that passes on the host name and
     * X-Forwarded-Proto (proxyFindings): a check that passed, which --all
     * prints.
     */
    const doctor: string = readSource("doctor");

    expect(doctor).toContain(
      '`Requests to ${publicUrl} reach OneUptime with their host name${publicUrl.indexOf("https:") === 0 ? " and as HTTPS" : ""}.`',
    );
    expect(doctor).toContain('const showAll = argv.indexOf("--all") !== -1;');
    expect(doctor).toContain('concat(showAll ? ofLevel("ok") : [])');

    const doctorSays: string =
      "`npm run doctor -- --all` then says `Requests to https://oneuptime.example.com reach OneUptime with their host name and as HTTPS.`";
    // Who TRUSTED_PROXY_HOPS=2 counts besides the ingress: the hop that adds the visitor.
    const counted: Record<string, string> = {
      Caddy: "Caddy",
      Nginx: "Nginx",
      Traefik: "Traefik",
      HAProxy: "HAProxy",
      Apache: "Apache",
      "Cloudflare Tunnel": "Cloudflare",
      "AWS ALB": "the load balancer",
    };

    for (const [title, text] of recipes) {
      expect({ title, ends: text.trimEnd().endsWith(doctorSays) }).toEqual({
        title,
        ends: true,
      });
      expect({
        title,
        settings: text.includes(
          `: \`HTTP_PROTOCOL=https\`, \`PROVISION_SSL=false\` and \`TRUSTED_PROXY_HOPS=2\`, which counts ${counted[title]} and the ingress`,
        ),
      }).toEqual({ title, settings: true });
    }

    // Those on this server send OneUptime's visitors where the first step publishes the ingress.
    for (const title of ["Traefik", "HAProxy", "Apache"]) {
      expect(recipe(title)).toContain("127.0.0.1:8080");
    }
    expect(recipe("Cloudflare Tunnel")).toContain(
      "service: http://localhost:8080",
    );
    // The load balancer, on another machine, skips that step.
    expect(recipe("AWS ALB")).toContain("skip the first step above");

    // The ingress's own limits: 50 MB of body, 300 seconds for its slowest answers.
    const ingress: string = readSource("ingressConfig");

    expect(blockFrom(ingress, "location /api {", "\n    }\n")).toContain(
      "client_max_body_size 50M;",
    );
    expect(
      blockFrom(ingress, 'location ~ "^/api/(ai-chat/', "\n    }\n"),
    ).toContain("proxy_read_timeout 300s;");

    expect(recipe("Traefik")).toContain("readTimeout: 300s");

    for (const line of [
      "option forwardfor",
      "http-request set-header X-Forwarded-Proto https",
      "timeout client  300s",
      "timeout server  300s",
      "timeout tunnel  1h",
    ]) {
      expect(recipe("HAProxy")).toContain(line);
    }

    for (const line of [
      "sudo a2enmod ssl proxy proxy_http proxy_wstunnel headers rewrite",
      "ProxyPreserveHost On",
      'RequestHeader set X-Forwarded-Proto "https"',
      "ProxyTimeout 300",
      `LimitRequestBody ${50 * 1024 * 1024}`,
      "RewriteCond %{HTTP:Upgrade} =websocket [NC]",
      "ProxyPass        /mcp http://127.0.0.1:8080/mcp flushpackets=on",
    ]) {
      expect(recipe("Apache")).toContain(line);
    }

    expect(recipe("Cloudflare Tunnel")).toContain(
      "It ends a request with error 524 when OneUptime takes more than 100 seconds to answer it, where OneUptime's own ingress waits 300 seconds.",
    );
    expect(recipe("AWS ALB")).toContain(
      "An idle timeout of 300 seconds in the load balancer's attributes, in place of 60",
    );

    // The load balancer's health check: the liveness route, mounted for every host name.
    expect(recipe("AWS ALB")).toContain(
      "health checks on the path `/status/live`, which OneUptime answers whatever the host name.",
    );
    expect(readSource("statusApi")).toContain('router.get("/status/live"');
    expect(readSource("commonApi")).toContain(
      'app.use([`/${data.appName}`, "/"], StatusAPI.init(data.statusOptions));',
    );
  });

  it("the ingress serves the whole application only on HOST and localhost", () => {
    const ingress: string = readSource("ingressConfig");

    /*
     * HOST without its port: nginx compares a server name with the Host minus
     * its port. Left out when HOST is localhost or ingress, named already.
     */
    expect(ingress).toContain(
      "server_name localhost ingress ${HOST_SERVER_NAME};",
    );
    expect(readSource("ingressTemplates")).toContain(
      '*) export HOST_WITHOUT_PORT="${HOST%:*}" ;;',
    );
    expect(readSource("ingressTemplates")).toContain(
      '*) export HOST_SERVER_NAME="${HOST_WITHOUT_PORT}" ;;',
    );
    expect(ingress).toContain("server_name  _; # All domains.");
    expect(page).toContain(
      "only `HOST` and `localhost` reach the whole application, and any other name, such as the server's IP address, is treated as a status page domain",
    );
  });

  it("under any name but HOST, sign-up and sign-in answer Page not found, and a proxy has to pass the browser's on", () => {
    const ingress: string = readSource("ingressConfig");
    const apiPaths: string = readSource("accountsApiPaths");
    const entry: string = blockFrom(
      page,
      ':::details Signing up or signing in fails with "Page not found"',
      "\n:::\n",
    );

    // The sign-up page signs up at /identity/signup and in at /identity/login...
    expect(readSource("serviceRoute")).toContain(
      'export const IdentityRoute: Route = new Route("/identity");',
    );
    expect(apiPaths).toMatch(
      /SIGNUP_API_URL: URL = URL\.fromURL\(IDENTITY_URL\)\.addRoute\(\s*new Route\("\/signup"\)/,
    );
    expect(apiPaths).toMatch(
      /LOGIN_API_URL: URL = URL\.fromURL\(IDENTITY_URL\)\.addRoute\(\s*new Route\("\/login"\)/,
    );

    // ...which only the primary server routes, onto the App's /api/identity...
    expect(ingress.split("location /identity {").length).toBe(2);
    expect(
      blockFrom(
        ingress,
        "server_name localhost ingress ${HOST_SERVER_NAME};",
        "\n}\n",
      ),
    ).toContain("rewrite ^/identity(.*)$ /api/identity$1 break;");

    // ...so under any other name the App's last route answers.
    expect(readSource("startServer")).toContain(
      "new NotFoundException(`Page not found - ${req.url}`)",
    );

    for (const quoted of [
      "`Page not found - /identity/signup`",
      "`Page not found - /identity/login`",
      "`oneuptime.example.com:8080`",
      "`proxy_set_header Host $host;`",
      "`ProxyPreserveHost On`",
      "[Use your own reverse proxy](#use-your-own-reverse-proxy)",
    ]) {
      expect(entry).toContain(quoted);
    }

    // The Nginx example passes the Host on, as the entry says a proxy must.
    expect(
      fencedBlocks(page, 'nginx title="/etc/nginx/conf.d/oneuptime.conf"')[0],
    ).toContain("proxy_set_header Host $host;");
  });

  it("the not-set-up entry quotes the status page's title as each language draws it, and says what the page shows", () => {
    const localesDirectory: string = path.join(
      REPO_DIR,
      "packages/App/FeatureSet/StatusPage/src/Locales",
    );
    const wordsOf: (language: string) => Record<string, string> = (
      language: string,
    ): Record<string, string> => {
      return JSON.parse(
        fs.readFileSync(
          path.join(localesDirectory, `${language}.json`),
          "utf8",
        ),
      ).errors.addressNotSetUp;
    };
    const englishWords: Record<string, string> = wordsOf("en");
    const entry: string = blockFrom(
      page,
      `:::details The browser says "${englishWords["title"]}"`,
      "\n:::\n",
    );

    expect(DOCS_LANGUAGES.length).toBe(17);

    for (const language of DOCS_LANGUAGES) {
      const title: string = wordsOf(language)["title"] as string;
      const details: Array<string> = readPage(language, COMPOSE)
        .split("\n")
        .filter((line: string): boolean => {
          return line.startsWith(":::details ");
        });

      expect({
        language,
        quoted: details.some((line: string): boolean => {
          return line.includes(`"${title}"`);
        }),
      }).toEqual({ language, quoted: true });
    }

    // The page draws the HOST line for the address opened, with a Copy button.
    expect(readSource("addressNotSetUp")).toContain(
      "hostLine: `HOST=${visitedHost}`,",
    );
    expect(englishWords["hostStep"]).toBe(
      "In config.env, set HOST to this address:",
    );
    expect(englishWords["copy"]).toBe("Copy");
    expect(englishWords["proxyTitle"]).toBe(
      "Your proxy did not pass this address on",
    );
    expect(entry).toContain(
      "The page shows the `HOST` line for the address you opened, with a button that copies it: put that line in `config.env`, then run `npm start`.",
    );
    expect(entry).toContain("the page says your proxy did not pass it on");
    for (const line of [
      "`proxy_set_header Host $host;`",
      "`ProxyPreserveHost On`",
    ]) {
      expect(entry).toContain(line);
    }
  });

  it("every container's log is capped at 50 MB with 3 rotated files", () => {
    const base: Record<string, ComposeService> = composeServices("baseCompose");

    expect(Object.keys(base).length).toBeGreaterThan(8);

    for (const [service, definition] of Object.entries(base)) {
      expect({
        service,
        cap: valueAt(definition, "logging.options.max-size"),
        maxFile: valueAt(definition, "logging.options.max-file"),
      }).toEqual({ service, cap: "50m", maxFile: "3" });
    }

    expect(page).toContain(
      "each container's log is capped at 50 MB (3 rotated files)",
    );
  });

  it("the backup reads config.env as text, runs docker without sudo, reuses DATABASE_PASSWORD when blank, names each dump for when it was made, and keeps BACKUP_KEEP_DAYS days of them", () => {
    const backup: string = readSource("backup");
    const config: Map<string, string> = configExample();

    expect(scriptsOf("rootPackage")["backup"]).toBe("bash backup.sh");
    expect(scriptsOf("rootPackage")["restore"]).toBe("bash ./restore.sh");
    // config.env read as text, value by value (Scripts/Install/WithConfig.sh).
    expect(backup).toContain(
      'exec sh ./Scripts/Install/WithConfig.sh bash "./${0##*/}" "$@"',
    );
    expect(backup).not.toContain("sudo docker run");
    expect(backup).toContain("docker run --net=host --rm");
    /*
     * One name a run, worked out once: a backup past midnight is reported
     * under the name it wrote. When it started, in UTC, and the version that
     * made it (#12903).
     */
    expect(backup).toContain(
      'BACKUP_FILE_NAME="$(backup_dump_name "$(backup_dump_now)" "$(backup_dumps_installed_version)")"',
    );
    expect(backup).toContain(
      '--file="/var/lib/postgresql/data/$BACKUP_PARTIAL_NAME"',
    );
    expect(readSource("backupDumps")).toContain(
      'printf \'%s-%sZ-v%s.backup\\n\' "${3:-db}" "$1" "${2:-unknown}"',
    );
    // After a good dump, BACKUP_KEEP_DAYS days of them; a run without room is refused.
    expect(backup).toContain('BACKUP_KEEP_DAYS="${BACKUP_KEEP_DAYS:-14}"');
    expect(backup).toContain(
      'backup_dumps_prune "$BACKUP_FOLDER" "$((10#$BACKUP_KEEP_DAYS))" "$BACKUP_FILE_NAME"',
    );
    expect(backup).toContain(
      'if ! BACKUP_ROOM="$(backup_dumps_have_room "$BACKUP_FOLDER" "$BACKUP_RESERVE" "$BACKUP_ESTIMATE")"; then',
    );
    expect(readSource("backupDumps")).toContain("needed=$((size + size / 5))");
    expect(config.get("BACKUP_KEEP_DAYS")).toBe("14");
    expect(config.get("DATABASE_BACKUP_DIRECTORY")).toBe("./Backups");
    expect(config.get("DATABASE_BACKUP_PASSWORD")).toBe("");

    expect(page).toContain(
      "Leave `DATABASE_BACKUP_PASSWORD` empty in `config.env` to reuse `DATABASE_PASSWORD` automatically",
    );
    expect(page).toContain(
      "It runs Docker directly without `sudo` and writes `Backups/db-<date>T<time>Z-v<version>.backup`, named for when it started, in UTC, and the OneUptime version that made it. After a good backup it deletes the ones made more than `BACKUP_KEEP_DAYS` days before it (14 by default; 0 keeps them all), and it refuses to start when the folder has less room than the last backup's size and a fifth more",
    );
  });

  /*
   * #7026: each run tells the server how it went, so Server Setup reads
   * the backups; a failed dump fails the command. The page says both, as
   * the script does them.
   */
  it("the backup tells OneUptime how it went, and a failed dump ends with an error", () => {
    const backup: string = readSource("backup");

    expect(backup).toContain(
      'node ./Scripts/Install/BackupScriptRun.js "$BACKUP_STATUS" "$BACKUP_FOLDER/$BACKUP_FILE_NAME" "${BACKUP_REPORT_OPTIONS[@]}" || true',
    );
    expect(backup).toContain(
      'BACKUP_REPORT_OPTIONS=(--clickhouse="$CLICKHOUSE_OUTCOME" --offsite="$OFFSITE_OUTCOME")',
    );
    expect(backup).toContain('exit "$BACKUP_EXIT"');
    expect(backup).toContain("BACKUP_EXIT=1");

    expect(page).toContain(
      "Each run tells OneUptime how it went, so Server Setup in the Admin Dashboard shows when the last backup finished, and says so when a backup failed or the last one is more than a week old. A run whose dump failed says so and ends with an error, so a cron job can tell.",
    );
  });

  /*
   * #12897: npm start schedules the nightly backup, where and when the page
   * says, and the page says how to move it, turn it off and see it.
   */
  it("npm start schedules the backup every night, where and when the page says, and how to change it", () => {
    const schedule: string = readSource("backupSchedule");
    const backup: string = readSource("backup");
    const config: Map<string, string> = configExample();

    // 03:00 by default, in config.example.env and in what npm start reads.
    expect(config.get("BACKUP_SCHEDULE")).toBe("daily");
    expect(config.get("BACKUP_AT")).toBe("03:00");
    expect(schedule).toContain('const DEFAULT_TIME = "03:00";');
    // Where it goes, in order: systemd as root, /etc/cron.d, the crontab.
    expect(schedule).toContain('const SCHEDULE_NAME = "oneuptime-backup";');
    expect(schedule).toContain('const CRON_DIRECTORY = "/etc/cron.d";');
    expect(schedule).toContain("Persistent=true");
    expect(schedule).toContain('"--scheduled"');
    // The log, and the room a scheduled run leaves.
    expect(backup).toContain('BACKUP_LOG="$BACKUP_FOLDER/backup.log"');
    expect(readSource("backupDumps")).toContain(
      "BACKUP_DUMPS_RESERVE_BYTES=2147483648",
    );
    expect(readSource("backupDumps")).toContain(
      'if [ $((disk / 10)) -lt "$BACKUP_DUMPS_RESERVE_BYTES" ]; then',
    );
    // Run from anywhere, as cron and systemd start it.
    expect(backup).toContain('cd "$(dirname "$0")"');

    expect(page).toContain(
      "`npm start` schedules `npm run backup` every day at 03:00, this server's time: with a systemd timer, `oneuptime-backup.timer`, when it runs as root, else in `/etc/cron.d/oneuptime-backup`, else in your crontab.",
    );
    expect(page).toContain(
      "Each scheduled run writes what it did to `Backups/backup.log`, and leaves 2 GB free on the disk besides its dump (a tenth of a disk smaller than 20 GB): when there is less room, it makes no dump, and Server Setup says the backup failed for lack of disk space.",
    );
    expect(page).toContain("systemctl list-timers oneuptime-backup.timer");
    expect(page).toContain("In a crontab, `crontab -l` shows it.");
    expect(page).toContain(
      "To back up at another time, set `BACKUP_AT` in `config.env` (such as `BACKUP_AT=01:30`) and run `npm start`. To turn the schedule off, set `BACKUP_SCHEDULE=off` and run `npm start`.",
    );
    expect(page).toContain(
      "`npm run doctor` says when the schedule is missing or out of date, and `npm run doctor -- --fix` puts it back.",
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.failedForRoom).toContain(
      "for lack of disk space",
    );
  });

  /*
   * #12910: a run asked to back up ClickHouse tells OneUptime how that part
   * went, and Server Setup calls a failed one failing, as the page says.
   */
  it("a run whose ClickHouse part failed ends with an error, and Server Setup says ClickHouse failed", () => {
    const backup: string = readSource("backup");

    expect(backup).toContain('CLICKHOUSE_OUTCOME="failed"');
    expect(backup).toContain('CLICKHOUSE_OUTCOME="ok"');
    expect(backup).toContain('CLICKHOUSE_OUTCOME="skipped"');
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseFailed).toContain(
      "PostgreSQL was backed up, but the ClickHouse backup failed.",
    );

    expect(page).toContain(
      "When the ClickHouse part of a run fails, the run ends with an error, and Server Setup shows the backup as failing: it says PostgreSQL was backed up but the ClickHouse backup failed.",
    );
  });

  /*
   * #12899: with BACKUP_OFFSITE_DESTINATION set, each backup is copied off
   * the server, to the places and in the way the page says; a failed copy
   * fails the run and Server Setup says so; and config.env goes too when
   * asked, encrypted, read back with the command the page shows.
   */
  it("each backup is copied off the server where BACKUP_OFFSITE_DESTINATION says, as the page says, and config.env reads back with the page's command", () => {
    const offsite: string = readSource("backupOffsite");
    const backup: string = readSource("backup");
    const config: Map<string, string> = configExample();

    // Empty as it ships, so nothing leaves the server; each named on the page.
    for (const name of [
      "BACKUP_OFFSITE_DESTINATION",
      "BACKUP_OFFSITE_ENDPOINT",
      "BACKUP_OFFSITE_REGION",
      "BACKUP_OFFSITE_ACCESS_KEY_ID",
      "BACKUP_OFFSITE_SECRET_ACCESS_KEY",
      "BACKUP_OFFSITE_SSH_KEY",
      "BACKUP_OFFSITE_PASSPHRASE",
    ]) {
      expect({ name, value: config.get(name) }).toEqual({ name, value: "" });
      expect({ name, named: page.includes(`\`${name}\``) }).toEqual({
        name,
        named: true,
      });
    }
    expect(config.get("BACKUP_OFFSITE_INCLUDE_CONFIG")).toBe("false");

    // After a good dump, in a pinned rclone image; a failed copy fails the run.
    expect(offsite).toMatch(
      /^BACKUP_OFFSITE_IMAGE="rclone\/rclone:\d+\.\d+\.\d+"$/m,
    );
    expect(backup).toContain(
      'if [ "$BACKUP_DUMPED" = "true" ] && [ -n "${BACKUP_OFFSITE_DESTINATION:-}" ]; then',
    );
    expect(backup).toContain(
      'if backup_offsite_copy "$BACKUP_FOLDER" "$BACKUP_FILE_NAME" "$BACKUP_KEEP_DAYS" "$OFFSITE_CLICKHOUSE"; then',
    );
    expect(blockFrom(backup, 'OFFSITE_OUTCOME="failed"', "fi")).toContain(
      "BACKUP_EXIT=1",
    );
    // The copy's size, and the copies kept there, by BACKUP_KEEP_DAYS, never the one just made.
    expect(offsite).toContain('if [ "$copied" != "$size" ]; then');
    expect(offsite).toContain('[ "$name" = "$kept" ]');
    // The four places, as the page lists them.
    expect(offsite).toContain('"RCLONE_CONFIG_OFFSITE_PROVIDER=AWS"');
    expect(offsite).toContain('"RCLONE_CONFIG_OFFSITE_ENDPOINT=$endpoint"');
    expect(offsite).toContain('"RCLONE_CONFIG_OFFSITE_ENV_AUTH=true"');
    expect(offsite).toContain(
      "for candidate in id_ed25519 id_ecdsa id_rsa; do",
    );
    expect(offsite).toContain('known_hosts="$home/.ssh/known_hosts"');
    expect(offsite).toContain('"--volume=$path:/offsite"');
    // Keys by name only, never on a command line.
    expect(offsite).toContain('names+=(-e "${assignment%%=*}")');
    expect(offsite).toContain("-pass env:BACKUP_OFFSITE_PASSPHRASE");

    // config.env, encrypted as the page's command decrypts it, beside its backup.
    const cipherLine: RegExp = /^BACKUP_OFFSITE_CIPHER=\((.+)\)$/m;
    const decryptLine: RegExp = /^BACKUP_OFFSITE_DECRYPT="(.+)"$/m;
    const cipher: string = cipherLine.exec(offsite)![1]!;
    const decrypt: string = decryptLine.exec(offsite)![1]!;

    expect(decrypt).toBe(`openssl enc -d ${cipher}`);
    expect(offsite).toContain(
      "printf 'config-%s.env.enc\\n' \"${stem%.backup}\"",
    );

    // npm run doctor tries it.
    expect(readSource("doctor")).toContain(
      'const { checkOffsite } = require("./BackupOffsiteCheck");',
    );
    expect(readSource("backupOffsiteCheck")).toContain(
      'return spawnSync("bash", [SCRIPT, "--test"], {',
    );
    for (const step of ["rcat", "cat", "lsf", "deletefile"]) {
      expect(blockFrom(offsite, "backup_offsite_test() {", "\n}\n")).toContain(
        `-- ${step} `,
      );
    }

    // Server Setup, in the words the page gives it.
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.failedCopy).toContain(
      "was not copied off the server.",
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.doneCopied).toContain(
      "copied off the server.",
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.doneHereOnly).toContain(
      "on this server only.",
    );

    expect(page).toContain(
      "Set `BACKUP_OFFSITE_DESTINATION` in `config.env`, and `npm run backup` copies each backup it makes there, checks that the copy is the backup's size, and deletes the copies there made more than `BACKUP_KEEP_DAYS` days before it, never the one it just made. It copies with rclone, in the `rclone/rclone` Docker image, so there is nothing to install. Left empty, as it ships, the backups stay on this server only.",
    );
    expect(page).toContain(
      "It signs in with the private key `BACKUP_OFFSITE_SSH_KEY` names, else `~/.ssh/id_ed25519`, `id_ecdsa` or `id_rsa`, and only to a server whose key is in `~/.ssh/known_hosts`",
    );
    expect(page).toContain(
      "`npm run doctor` does each of these with a test file, and says which failed",
    );
    expect(page).toContain(
      "When a copy fails, the backup stays in the `Backups` folder, the run says why and ends with an error, and Server Setup shows the backup as failing: it says the last backup was not copied off the server. Otherwise Server Setup says whether the last backup was copied off the server, or is on this server only.",
    );
    expect(page).toContain(
      "Beside each backup, `config.env` is copied encrypted with that passphrase, as `config-<date>T<time>Z-v<version>.env.enc`.",
    );
    expect(page).toContain(
      `${decrypt} -in config-<date>T<time>Z-v<version>.env.enc -out config.env`,
    );
  });

  /*
   * #13028: the ClickHouse export goes off the server with its dump, each
   * file checked and the folder deleted there with the dump; a copy of it
   * that is not whole is a failed copy; and a native backup to File(...),
   * which stays on this server, is said to, by the run, Server Setup and
   * the page.
   */
  it("the ClickHouse export is copied off the server with its dump, and a native backup to File(...) is said to stay on this server, as the page says", () => {
    const offsite: string = readSource("backupOffsite");
    const backup: string = readSource("backup");
    const copy: string = blockFrom(offsite, "backup_offsite_copy() {", "\n}\n");

    // With its dump, file by file; a copy of it that failed fails the copy, and nothing there is aged then.
    expect(backup).toContain(
      'OFFSITE_CLICKHOUSE="$(backup_dump_clickhouse_folder "$BACKUP_FILE_NAME")"',
    );
    expect(copy).toContain(
      'if [ -n "$clickhouse" ] && ! backup_offsite_copy_clickhouse "$folder" "$clickhouse"; then',
    );
    expect(copy).toContain('is_clickhouse_copied="false"');
    expect(copy).toContain(
      'backup_offsite_prune_clickhouse "$name" "$((10#$days))"',
    );
    expect(
      blockFrom(offsite, "backup_offsite_copy_clickhouse() {", "\n}\n"),
    ).toContain("backup_offsite_forget_clickhouse");

    // A native backup to File(...) stays on this server, and the run tells OneUptime so.
    expect(
      blockFrom(offsite, "backup_offsite_native_stays() {", "\n}\n"),
    ).toContain("File\\(*)");
    expect(backup).toContain('OFFSITE_OUTCOME="clickhouse-not-copied"');
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.doneCopiedClickhouseNotCopied).toBe(
      "Backed up with npm run backup, and copied off the server, except its ClickHouse part.",
    );
    expect(SERVER_SETUP_BACKUP_SCRIPT_WORDS.clickhouseNotCopied).toContain(
      "File(...) is ClickHouse's volume, on this server.",
    );

    expect(page).not.toContain("Only the PostgreSQL backup is copied");
    expect(page).toContain(
      "The ClickHouse export that `--with-clickhouse` writes, described below, is copied with its dump: each of its files is checked to be its size here, and it is deleted there with the dump. A native ClickHouse backup to `File(...)` is not copied: it stays in the `oneuptime_clickhouse` volume, on this server.",
    );
    expect(page).toContain(
      "A ClickHouse export not copied whole is a failed copy too, and what of it was copied is deleted there. When the ClickHouse part is a native backup to `File(...)`, Server Setup says the backup was copied off the server, except its ClickHouse part.",
    );
  });

  it("the restore asks first, restores the newest backup unless told which, into a new database that takes OneUptime's database's place once it is ready", () => {
    const restore: string = readSource("restore");
    const command: string = blockFrom(
      restore,
      "/usr/bin/pg_restore --no-owner",
      "\n",
    );
    const config: Map<string, string> = configExample();

    expect(restore).toContain(
      'read -r -p "Do you want to restore into $DATABASE_RESTORE_NAME? [y/N] " response',
    );
    // Into a new database, stopping at the first error, as the Enterprise restore does (#12896).
    expect(command).toContain("--exit-on-error");
    expect(command).toContain('/$RESTORED_DATABASE" ');
    expect(command).not.toContain("--clean");
    expect(restore).toContain(
      'RESTORED_DATABASE="$(restore_suffixed_name "$DATABASE_RESTORE_NAME" "_restore_$RESTORE_TIME")"',
    );
    expect(restore).toContain(
      'SET_ASIDE_DATABASE="$(restore_suffixed_name "$DATABASE_RESTORE_NAME" "_old_$RESTORE_TIME")"',
    );
    // Saved first, unless --no-safety-backup; brought up to this release; then switched.
    expect(restore).toContain(
      'SAFETY_NAME="$(backup_dump_name "$(backup_dump_now)" "$INSTALLED_VERSION" before-restore)"',
    );
    expect(restore).toContain('--no-safety-backup) SAFETY_BACKUP="false" ;;');
    expect(restore).toContain(
      'docker compose run --rm -T -e DATABASE_NAME="$RESTORED_DATABASE" app npm run migrate',
    );
    expect(restore).toContain(
      '"ALTER DATABASE \\"$live\\" RENAME TO \\"$aside\\"; ALTER DATABASE \\"$incoming\\" RENAME TO \\"$live\\""',
    );
    // The user may create databases (in the Enterprise restore's words) and rename this one, as the page says.
    expect(restore).toContain(
      "may not create databases, which a restore needs: it restores into a new database beside the current one. Run ALTER USER $DATABASE_RESTORE_USERNAME CREATEDB; and try again.",
    );
    expect(restore).toContain("pg_has_role(current_user, datdba, 'USAGE')");
    // Empty: the newest backup in the folder (#12903).
    expect(config.get("DATABASE_RESTORE_FILENAME")).toBe("");
    expect(restore).toContain(
      'DUMP_NAME="$(backup_dumps_newest "$RESTORE_FOLDER")"',
    );
    expect(restore).toContain(
      "backup_dumps_newest_first \"$RESTORE_FOLDER\" | awk 'NR <= 5'",
    );
    expect(config.get("DATABASE_RESTORE_PASSWORD")).toBe("");

    expect(page).toContain(
      "Then run `npm run restore` (or `bash restore.sh`): it restores the newest backup in the `Backups` folder, and before it asks, it shows when that backup was made, how old it is, its size and the version that made it, and lists the five newest. To restore another one, name it: `npm run restore -- db-2026-12-01T0215Z-v18.3.0.backup`, or set `DATABASE_RESTORE_FILENAME` to its name. Backups an older release named `db-<day of the month>.backup` restore the same way.",
    );
    expect(page).toContain(
      "The restore stops OneUptime itself, and starts it again at the end, so leave it running. Before it changes anything, it saves the database as it is to `Backups/before-restore-<date>T<time>Z-v<version>.backup` (`npm run restore -- --no-safety-backup` skips this). It restores the backup into a new database, brings that up to the version of OneUptime installed, and only then puts it in the place of OneUptime's database, which it keeps as `oneuptimedb_old_<time>`. If a step fails, it says which, and OneUptime's database stays as it was.",
    );
    /*
     * Going back on a backup an older version made is npm run rollback's
     * (#12887), which checks out that version and restores before it
     * starts it, not npm run update and a restore after (#13042).
     */
    expect(scriptsOf("rootPackage")["rollback"]).toContain(
      "node ./Scripts/Install/Rollback.js",
    );
    expect(readSource("rollback")).toContain("env.ONEUPTIME_ROLLBACK_RESTORE");
    expect(page).toContain(
      "A backup restores onto the version of OneUptime that made it, or a newer one. To go back to an older version on a backup it made, run `ONEUPTIME_ROLLBACK_RESTORE=<backup> npm run rollback`: it checks out that version and puts the backup in the database's place before it starts it, as [Going back on Docker Compose](/docs/installation/upgrading#going-back-on-docker-compose) describes. `npm run rollback` goes back as far as 14.0.94: for an older version, check out its tag and set `APP_TAG` to it, as that section says, then restore a backup that version made. With PostgreSQL of your own (`DATABASE_RESTORE_HOST`), its user needs the right to create databases (`ALTER USER <user> CREATEDB;`), and has to own OneUptime's database or be a superuser.",
    );
    expect(page).not.toContain("and run `npm run update` first, then restore");
    expect(page).toContain(
      "`restore.sh` replaces the whole database with the backup: whatever changed since the backup was made is gone from OneUptime. It asks before it starts; check the backup and the database name it shows.",
    );
    // It no longer drops the backup's objects from the database it restores into.
    expect(page).not.toContain("drops every object in the backup");
  });

  /*
   * #12874: the restore reads the backup's key check before it asks, so
   * before it stops OneUptime or restores anything, and stops when
   * ENCRYPTION_SECRET is not its key. The page says so, as the script does
   * it.
   */
  it("the restore checks ENCRYPTION_SECRET against the backup before it asks, and stops when it is not the backup's key", () => {
    const restore: string = readSource("restore");
    const check: number = restore.indexOf(
      "node ./Scripts/Install/EncryptionKeyCheck.js",
    );

    expect(check).toBeGreaterThan(0);
    expect(check).toBeLessThan(restore.indexOf("read -r -p "));
    expect(check).toBeLessThan(
      restore.indexOf("/usr/bin/pg_restore --no-owner"),
    );
    expect(restore).toContain('if [ "$KEY_CHECK_STATUS" -eq 3 ]; then');
    expect(restore).toContain("exit 3");

    expect(page).toContain(
      "Before it asks, it also checks that `ENCRYPTION_SECRET` is the key the backup was encrypted with, and stops when it is not: set `ENCRYPTION_SECRET` to the value it had on the installation that made the backup, then run it again.",
    );

    // A backup made during a rotation of ENCRYPTION_SECRET restores with both of its keys (#13025).
    expect(restore).toContain("--table=EncryptionSecretPendingRehash");
    expect(restore).toContain('elif [ "$KEY_CHECK_STATUS" -eq 4 ]; then');
    expect(page).toContain(
      "A backup made while `ENCRYPTION_SECRET` was being rotated needs both of that rotation's keys, as the installation that made it had them: the new one as `ENCRYPTION_SECRET`, and the one it replaced as `ENCRYPTION_SECRET_PREVIOUS`.",
    );
  });

  it("npm run update merges new settings, pulls the images and starts, keeping your own values and asking for no sudo password", () => {
    const update: string = scriptsOf("rootPackage")["update"] as string;
    const merged: string = mergeEnvScript.mergeEnvTemplate(
      "HOST=localhost\nNEW_SETTING=its-default\n",
      "HOST=oneuptime.example.com\n",
    ).contents;

    expect(update.startsWith("node ./Scripts/Install/Update.js && ")).toBe(
      true,
    );
    expect(readSource("update")).toContain("mergeEnvTemplate(");
    // Update.js pulls the images itself, last, and says where things stand when the pull fails (#13109).
    expect(update).not.toContain("docker compose pull");
    expect(readSource("update").indexOf("!pullImages({")).toBeGreaterThan(
      readSource("update").indexOf("!moveCheckout(plan, {"),
    );
    expect(readSource("pullImages")).toContain(
      '"docker",\n  "compose",\n  "pull",',
    );
    // npm start, then the images of the release it left go (#12845).
    expect(update).toMatch(
      /&& npm run start && node \.\/Scripts\/Install\/OldImages\.js --after-update$/,
    );
    // configure.sh, which asks for sudo and installs developer tools, is npm run dev's alone.
    expect(update).not.toContain("prerun");
    expect(update).not.toContain("sudo");
    expect(readSource("update")).not.toContain('"sudo"');
    expect(merged).toContain("HOST=oneuptime.example.com");
    expect(merged).not.toContain("HOST=localhost");
    expect(merged).toContain("NEW_SETTING=its-default");

    expect(page).toContain(
      "`npm run update` adds any new settings from `config.example.env` to your `config.env` (your own values stay), pulls the new images and restarts OneUptime.",
    );
    expect(sectionOf(page, "## Update OneUptime")).not.toContain("sudo");

    /*
     * What the pull needs, checked with npm start's own code before the
     * backup or anything else, and what a pull that fails leaves (#13109).
     */
    expect(sectionOf(page, "## Update OneUptime")).toContain(
      "`npm run update` also checks what the pull needs before it changes anything, as `npm start` does: it warns when this server sends through a proxy and the Docker daemon has none, and stops at an `IMAGE_REGISTRY` that Docker Compose refuses. `ONEUPTIME_SKIP_PREFLIGHT=true npm run update` skips these checks. When the pull fails, Docker says why, and `npm run update` says where that leaves you: the release that ran still runs, and this folder's files and `config.env` are the new release's. Once Docker can pull, run `npm run update` again.",
    );
    expect(readSource("update").indexOf("!checkBeforePull({")).toBeGreaterThan(
      -1,
    );
    expect(readSource("update").indexOf("!checkBeforePull({")).toBeLessThan(
      readSource("update").indexOf("await backUpBeforeUpdate("),
    );
    expect(readSource("pullImages")).toContain(
      '} = require("./OutboundProxyPreflight");',
    );
    expect(readSource("pullImages")).toContain(
      "}).concat(imageRegistryFindings(settings));",
    );
    expect(readSource("pullImages")).toContain(
      "if (isTruthy(env[SKIP_SETTING]) || isTruthy(settings.get(SKIP_SETTING))) {",
    );
    expect(readSource("pullImages")).toContain(
      'still runs as it was`\n      : "nothing was started or restarted";',
    );

    // npm run update fetches and moves the checkout itself, after its guard (#12882).
    expect(sectionOf(page, "## Update OneUptime")).toContain(
      "```bash\ngit checkout release\nnpm run update\n```",
    );
    expect(page).toContain(
      "To move to one release and stay on it, run `ONEUPTIME_UPDATE_TO=18.3.0 npm run update`: it checks out that release's files and sets `APP_TAG` to it, so the release's images run with its own files.",
    );
    expect(readSource("update")).toMatch(
      /updateTo: String\(environment\.ONEUPTIME_UPDATE_TO/,
    );
    expect(readSource("update")).toMatch(
      /"checkout",\s*"--quiet",\s*plan\.tag/,
    );
    expect(readSource("update")).toMatch(/setSetting\(before,\s*"APP_TAG"/);
  });

  it("APP_TAG picks the image, release by default, with enterprise- in front for the Enterprise Edition", () => {
    expect(configExample().get("APP_TAG")).toBe("release");
    expect(mergeEnvScript.ENTERPRISE_TAG_PREFIX).toBe("enterprise-");
    expect(composeServices("compose")["app"]?.["image"]).toBe(
      "${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}oneuptime/app:${APP_TAG}",
    );
    expect(page).toContain(
      "`APP_TAG=release` in `config.env` always pulls the latest release of the Community Edition.",
    );
    expect(page).toContain(
      "For the Enterprise Edition, the tags are `enterprise-release` and `enterprise-14.0.22`.",
    );
  });

  it("only the page's own delete command removes the volumes", () => {
    expect(scriptsOf("rootPackage")["stop"]).not.toContain("--volumes");
    expect(page).toContain(
      "sh Scripts/Install/WithConfig.sh docker compose down --volumes --remove-orphans",
    );
  });

  it("the Admin Dashboard paths the page walks are its menus, with the switch and the status it names", () => {
    const sections: Array<MenuSection> = jsxMenuSections(
      readSource("adminSettingsSideMenu"),
      adminText,
    );

    expect(adminText("navbar.settings")).toBe("Settings");
    expect(
      sections.some((section: MenuSection): boolean => {
        return section.items.includes("Authentication");
      }),
    ).toBe(true);
    expect(menuSection(sections, "Notifications").items).toContain("Emails");
    expect(menuSection(sections, "Shared with All Projects").items).toContain(
      "Global Probes",
    );
    expect(readSource("adminAuthentication")).toContain(
      't("pages.settings.authentication.signUpSwitchTitle")',
    );
    expect(adminText("pages.settings.authentication.signUpSwitchTitle")).toBe(
      "Let people sign up",
    );
    expect(readSource("adminAuthentication")).toContain(
      't("pages.settings.authentication.magicLinkSwitchTitle")',
    );
    expect(
      adminText("pages.settings.authentication.magicLinkSwitchTitle"),
    ).toBe("Let people sign in with an emailed link");
    // The Status column is GlobalProbeStatus's, as on OneUptime Health (#9488).
    expect(readSource("adminProbes")).toContain(
      "<GlobalProbeStatusElement probe={item} />",
    );
    expect(readSource("adminGlobalProbeStatus")).toContain(
      '[GlobalProbeStatus.Disconnected]: translationKey("Disconnected")',
    );
    expect(adminText("Disconnected")).toBe("Disconnected");

    for (const words of [
      "**Settings > Authentication**",
      "**Let people sign up**",
      "**Let people sign in with an emailed link**",
      "**Settings > Notifications > Emails**",
      "**Settings > Shared with All Projects > Global Probes**",
    ]) {
      expect({ words, onPage: page.includes(words) }).toEqual({
        words,
        onPage: true,
      });
    }

    expect(page).toContain(
      ":::details The bundled probe shows Disconnected after you moved the ingress port",
    );
  });
});

describe("Sizing & Capacity Planning, against the Helm chart", () => {
  const page: string = english(SIZING);
  const values: Record<string, unknown> = yamlOf("chartValues");

  /*
   * A service whose resources are empty, with no scale profile, gets the
   * requests and the memory limit of the chart's oneuptime.stockResources
   * (#12133). values.yaml keeps them empty, so that anything set there
   * replaces them whole.
   */
  it("the services the chart runs by default request little CPU and memory, the Node.js ones get the memory limits the page states, and PostgreSQL and ClickHouse get no limit and 25 Gi", () => {
    const stock: Record<string, StockResources> = chartStockResources();
    const runByDefault: Array<[string, string, string]> = [
      ["app", "app.resources", "app"],
      ["nginx", "nginx.resources", "nginx"],
      ["globalRunner", "globalRunner.resources", "globalRunner"],
      ["probes.one", "probes.one.resources", "probe"],
      ["postgresql", "postgresql.primary.resources", "postgresql"],
      ["clickhouse", "clickhouse.resources", "clickhouse"],
    ];

    expect(readSource("chartHelpers")).toContain(
      'include "oneuptime.stockResources" . | fromYaml',
    );

    for (const [service, resources, stockKey] of runByDefault) {
      expect({
        service,
        enabled: valueAt(values, `${service}.enabled`),
        noResources: isEmptySetting(valueAt(values, resources)),
        requested: Object.keys(stock[stockKey]?.requests || {}).sort(),
      }).toEqual({
        service,
        enabled: true,
        noResources: true,
        requested: ["cpu", "memory"],
      });
    }

    // The memory limits the compute paragraph states, and no CPU limit.
    const limits: Record<string, string> = {
      app: "4Gi",
      probe: "4Gi",
      worker: "3Gi",
      telemetryWriter: "3Gi",
      nginx: "2Gi",
    };

    for (const [key, limit] of Object.entries(limits)) {
      expect({ key, limit: stock[key]?.limits?.["memory"] }).toEqual({
        key,
        limit,
      });
    }

    for (const [key, resources] of Object.entries(stock)) {
      expect({ key, cpuLimit: resources.limits?.["cpu"] }).toEqual({
        key,
        cpuLimit: undefined,
      });
    }

    // The databases: requests, and no limit to stop them on upgrade.
    expect(stock["postgresql"]?.limits).toBeUndefined();
    expect(stock["clickhouse"]?.limits).toBeUndefined();

    /*
     * Valkey ships its resources since #11421: a limit its maxmemory is
     * derived from, and no CPU limit (the Valkey test below holds the cap).
     */
    expect(valueAt(values, "valkey.enabled")).toBe(true);
    expect(isEmptySetting(valueAt(values, "valkey.master.resources"))).toBe(
      false,
    );

    /*
     * About 2 CPUs and 4 GiB in all: what runs by default, Valkey and the
     * migration Job included.
     */
    const requested: Array<Record<string, unknown>> = [
      ...runByDefault.map(([, , stockKey]: [string, string, string]) => {
        return stock[stockKey]?.requests || {};
      }),
      stock["migrate"]?.requests || {},
      valueAt(values, "valkey.master.resources.requests") as Record<
        string,
        unknown
      >,
    ];
    const cores: number = requested.reduce(
      (total: number, requests: Record<string, unknown>): number => {
        return total + cpuCores(requests["cpu"]);
      },
      0,
    );
    const gibibytes: number = requested.reduce(
      (total: number, requests: Record<string, unknown>): number => {
        return total + mebibytes(requests["memory"]) / 1024;
      },
      0,
    );

    expect(cores).toBeGreaterThanOrEqual(1.75);
    expect(cores).toBeLessThanOrEqual(2.25);
    expect(gibibytes).toBeGreaterThanOrEqual(3.5);
    expect(gibibytes).toBeLessThanOrEqual(4.5);

    expect(valueAt(values, "postgresql.primary.persistence.size")).toBe("25Gi");
    expect(valueAt(values, "clickhouse.persistence.size")).toBe("25Gi");
    expect(page).toContain(
      "Without a `scale` profile, the services it runs request **little CPU and memory**, about 2 CPUs and 4 GiB in all, and PostgreSQL and ClickHouse get no memory limit and small **25 Gi** volumes",
    );
    expect(page).toContain(
      "Until you set their `resources`, each runs with **small requests and a memory limit**: 4 Gi for the app and each probe, 3 Gi for the workers and the telemetry writer, and 2 Gi for the ingress gateway, with no CPU limit. Anything you set in a workload's `resources` replaces all of these",
    );
  });

  it("each workload of the compute table is a values key with one replica, but the telemetry writer runs two", () => {
    const rows: Array<Array<string>> = tableRows(
      sectionOf(page, "## Application compute"),
    ).slice(1);
    const replicas: Record<string, string> = {
      app: "app.replicaCount",
      worker: "worker.replicaCount",
      probes: "probes.one.replicaCount",
      nginx: "nginx.replicaCount",
      telemetryWriter: "telemetryWriter.replicaCount",
    };

    expect(
      rows.map((row: Array<string>): string => {
        return unwrap(row[1] as string);
      }),
    ).toEqual(Object.keys(replicas));

    for (const [key, replicaPath] of Object.entries(replicas)) {
      expect({ key, replicas: valueAt(values, replicaPath) }).toEqual({
        key,
        replicas: key === "telemetryWriter" ? 2 : 1,
      });
    }

    expect(valueAt(values, "worker.enabled")).toBe(false);
    expect(valueAt(values, "telemetryWriter.enabled")).toBe(false);
    expect(isEmptySetting(valueAt(values, "worker.resources"))).toBe(true);
    expect(isEmptySetting(valueAt(values, "telemetryWriter.resources"))).toBe(
      true,
    );
    expect(page).toContain(
      "with one replica, except the telemetry writer, which runs two",
    );
  });

  it("each workload sizes its Node.js heap to its container's memory limit as its start script does, and NODE_OPTIONS in extraEnv still wins", () => {
    const start: string = scriptsOf("appPackage")["start"] as string;

    /*
     * The rule every image's start script opens with (Tests/Ops/
     * NodeImageHeapLimit runs it): 8096 MB without a limit, three quarters of
     * one, between 256 MB and 8096 MB.
     */
    expect(start).toMatch(/^heap=8096; /);
    expect(start).toContain("/sys/fs/cgroup/memory.max");
    expect(start).toContain("heap=$((limit / 1048576 * 3 / 4))");
    expect(start).toContain("[ $heap -ge 256 ] || heap=256");
    expect(start).toContain("[ $heap -le 8096 ] || heap=8096");
    // An operator's NODE_OPTIONS comes after the rule's heap: node takes the last.
    expect(start).toContain(
      'export NODE_OPTIONS="--max-old-space-size=$heap${NODE_OPTIONS:+ $NODE_OPTIONS}"',
    );
    // Each workload of the compute table takes extraEnv of its own.
    for (const key of [
      "app",
      "worker",
      "probes.one",
      "nginx",
      "telemetryWriter",
    ]) {
      expect({ key, extraEnv: valueAt(values, `${key}.extraEnv`) }).toEqual({
        key,
        extraEnv: [],
      });
    }
    expect(page).toContain(
      "sizes its heap to the memory limit of its container (`resources.limits.memory`): 75% of the limit, at least 256 MB and at most 8096 MB. Without a limit, the heap can grow to 8096 MB.",
    );
    expect(page).toContain(
      "set `NODE_OPTIONS` to `--max-old-space-size=` followed by a size in MB, in the service's `extraEnv`",
    );
  });

  it("each pod opens up to 50 connections, and the bundled PostgreSQL allows 500", () => {
    expect(valueAt(values, "postgresql.primary.configuration")).toMatch(
      /^max_connections = 500$/m,
    );
    expect(
      valueAt(values, "postgresOperator.cnpg.parameters.max_connections"),
    ).toBe("500");
    expect(readSource("environmentConfig")).toMatch(
      /parseIntEnvVar\(\s*"DATABASE_MAX_OPEN_CONNECTIONS",\s*50,/,
    );
    expect(valueAt(values, "pgbouncer.enabled")).toBe(false);
    expect(page).toContain(
      "Each pod opens up to 50 connections by default, and the bundled PostgreSQL allows 500.",
    );
    expect(page).toContain(
      "The chart includes an optional **PgBouncer** connection pooler (`pgbouncer.enabled`)",
    );
  });

  it("Valkey keeps nothing on disk by default, never evicts, and refuses writes at its cap", () => {
    /*
     * The chart writes these valkey.conf lines itself, from the values
     * (#11421); valkey.commonConfiguration only adds lines after them.
     */
    const valkeyConf: string = readSource("chartValkeyConfig");
    const persistence: string = valkeyConf.slice(
      valkeyConf.indexOf("{{- if (($valkey.master).persistence).enabled }}"),
      valkeyConf.indexOf("{{- with $valkey.commonConfiguration }}"),
    );

    // Off by default: no append-only file, and no RDB snapshot either way.
    const [withoutPersistence, afterPersistence] = (
      persistence.split("{{- else }}")[1] || ""
    ).split("{{- end }}");

    expect(valueAt(values, "valkey.master.persistence.enabled")).toBe(false);
    expect(withoutPersistence).toMatch(/^\s*appendonly no$/m);
    expect(afterPersistence).toMatch(/^\s*save ""$/m);
    expect(valkeyConf).toMatch(/^\s*maxmemory-policy noeviction$/m);
    expect(page).toContain("persistence is **off by default**");
    expect(page).toContain("Its eviction policy is `noeviction`");

    /*
     * The cap: valkey.maxmemory, or by default 75% of the memory limit (60%
     * with persistence on) - 3 GiB of the 4Gi the chart ships.
     */
    expect(valueAt(values, "valkey.master.resources.limits.memory")).toBe(
      "4Gi",
    );
    expect(valueAt(values, "valkey.master.resources.limits.cpu")).toBe(
      undefined,
    );
    expect(valueAt(values, "valkey.maxmemory")).toBe("");
    expect(valueAt(values, "valkey.maxmemoryPercentOfMemoryLimit")).toBe(null);
    expect(readSource("chartHelpers")).toContain(
      "{{- $percent = ternary 60 75 (not (not ((($valkey).master).persistence).enabled)) -}}",
    );
    expect(valkeyConf).toContain(
      '{{- with (include "oneuptime.valkey.maxmemory" .) }}\n    maxmemory {{ . }}',
    );
    expect(page).toContain(
      "The chart gives it a 4 Gi memory limit and caps its data at 75% of that, 3 GiB (`valkey.maxmemory`), where it refuses writes.",
    );
  });

  /*
   * valkey.queue (#12628): the queues and the payloads their jobs read, in a
   * Valkey of their own that the cache Valkey's templates render with
   * persistence on, as <release>-valkey-queue.
   */
  it("a new install from scale medium up runs a second Valkey for the queues, on a volume, with the cache's resources unless it has its own", () => {
    const profiles: Record<
      string,
      Record<string, unknown>
    > = chartScaleProfiles();

    expect(Object.keys(profiles)).toEqual([
      "small",
      "medium",
      "large",
      "petabyte",
    ]);
    expect(
      Object.keys(profiles).map((name: string): [string, unknown] => {
        return [name, profiles[name]?.["queueValkey"]];
      }),
    ).toEqual([
      ["small", false],
      ["medium", true],
      ["large", true],
      ["petabyte", true],
    ]);

    // Unset, the profile decides: for a new install, or one that runs it already.
    const queueValkey: string = chartDefine("oneuptime.valkeyQueue");

    expect(valueAt(values, "valkey.queue.enabled")).toBeNull();
    expect(queueValkey).toContain("{{- if $cfg.queueValkey -}}");
    expect(queueValkey).toContain(
      '{{- if or .Release.IsInstall (lookup "apps/v1" "StatefulSet" .Release.Namespace (printf "%s-valkey-queue" .Release.Name)) -}}',
    );

    // Persistence on: an append-only file on the volume mounted at /data.
    const valkeyConf: string = readSource("chartValkeyConfig");
    const withPersistence: string =
      valkeyConf
        .split("{{- if (($valkey.master).persistence).enabled }}")[1]
        ?.split("{{- else }}")[0] || "";

    expect(valueAt(values, "valkey.queue.master.persistence.enabled")).toBe(
      true,
    );
    expect(withPersistence).toMatch(/^\s*appendonly yes$/m);
    expect(withPersistence).toMatch(/^\s*dir \/data$/m);
    expect(valkeyConf).toContain(
      '"ValkeyBase" (printf "%s-valkey-queue" .Release.Name)',
    );

    // The cache Valkey's settings, its resources among them, under its own.
    expect(valueAt(values, "valkey.queue.master.resources")).toBeUndefined();
    expect(queueValkey).toContain(
      '{{- $base := omit (deepCopy $valkey) "queue" "enabled" "maxmemory" "maxmemoryPercentOfMemoryLimit" "legacyServiceAlias" "auth" "commonConfiguration" -}}',
    );
    expect(queueValkey).toContain(
      "{{- $merged := mergeOverwrite $base $queue -}}",
    );

    expect(page).toContain(
      "With a `scale` profile of `medium` or larger, a new install also runs a second Valkey just for the queues (`valkey.queue`), kept on a volume so that a restart keeps the queued work. It gets the same resources as the cache unless you set its own, and `valkey.queue.enabled` decides whether it runs.",
    );
  });

  it("the chart bundles KEDA, each service has its own switch, and under a scale profile keda.enabled alone puts its queue-driven tiers on KEDA", () => {
    const dependencies: Array<{ name: string; condition?: string }> = (
      yamlOf("chartManifest") as {
        dependencies: Array<{ name: string; condition?: string }>;
      }
    ).dependencies;
    const keda: { name: string; condition?: string } | undefined =
      dependencies.find((dependency: { name: string }): boolean => {
        return dependency.name === "keda";
      });

    expect(keda?.condition).toContain("keda.enabled");
    expect(valueAt(values, "keda.enabled")).toBe(false);

    // These scale on KEDA only once their own switch is on as well.
    for (const service of ["app", "probes.one", "globalRunner"]) {
      expect({
        service,
        keda: valueAt(values, `${service}.keda.enabled`),
      }).toEqual({ service, keda: false });
    }

    /*
     * These ship unset (#12628): their own true or false decides, and left
     * unset, oneuptime.keda.tierEnabled puts them on KEDA under a scale
     * profile once keda.enabled is on. Their ScaledObjects all ask it.
     */
    const tierEnabled: string = chartDefine("oneuptime.keda.tierEnabled");
    const scaledObjects: string = readSource("chartKedaScaledObjects");

    for (const service of [
      "worker",
      "criticalWorker",
      "telemetryWriter",
      "ingest",
    ]) {
      expect({
        service,
        keda: valueAt(values, `${service}.keda.enabled`),
      }).toEqual({ service, keda: null });
      expect(scaledObjects).toContain(
        `(include "oneuptime.keda.tierEnabled" (dict "Values" .Values "Tier" "${service}"))`,
      );
    }

    expect(tierEnabled).toContain(
      '{{- if not (or (kindIs "invalid" $flag) (eq (toString $flag) "")) -}}\n{{- if $flag -}}true{{- end -}}\n{{- else if $V.keda.enabled -}}',
    );
    expect(tierEnabled).toContain(
      '{{- if and $scale (has .Tier (list "worker" "criticalWorker" "telemetryWriter" "ingest")) -}}true{{- end -}}',
    );

    /*
     * One install brings KEDA and the ScaledObjects together: where the API
     * server does not serve KEDA's kinds yet, a post-install Job applies the
     * ScaledObjects once the KEDA that install brought serves them.
     */
    expect(scaledObjects).toContain(
      '{{- if eq (include "oneuptime.keda.applyAfterInstall" .) "true" }}\n{{- include "oneuptime.applyWhenServedJob"',
    );
    expect(chartDefine("oneuptime.keda.applyAfterInstall")).toContain(
      '(not (.Capabilities.APIVersions.Has "keda.sh/v1alpha1"))',
    );
    expect(readSource("kedaGuide")).toContain(
      "#### First install with the bundled operator: one pass",
    );

    expect(valueAt(values, "autoscaling.enabled")).toBe(false);
    expect(page).toContain(
      "Turn on `keda.enabled` together with each service's own `keda.enabled` (`app.keda.enabled`, for example).",
    );
    expect(page).toContain(
      "With a `scale` profile, `keda.enabled` alone is enough for the workers, the critical workers, the telemetry writer and the ingest tier the profile runs: their own `keda.enabled` ships unset, and `false` keeps one off KEDA.",
    );
    expect(page).toContain(
      "On a cluster that has no KEDA yet, the same install brings it: see the chart's [KEDA guide](https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/Keda.md).",
    );
    expect(page).not.toContain("extra pass");
  });

  /*
   * A page's live updates over HTTP long-polling, with more than one app pod
   * (#12595): engine.io answers them only on the pod that holds the page's
   * session. The gateway's /realtime pool keeps them on one by the cookie its
   * answers set, and reaches each pod by the headless Service the chart hands
   * it. That pool is one of the gateway's pools to the app, on unless
   * nginx.upstreamKeepalive.enabled is false. With nginx.enabled false, the
   * chart's Ingress sends requests to the app Service itself.
   */
  it("the gateway keeps a long-polling page on one app pod by the cookie the page names, through the pools the chart turns on", () => {
    const ingressConfig: string = readSource("ingressConfig");

    expect(ingressConfig).toContain("upstream backend_app_realtime {");
    expect(ingressConfig).toContain(
      "    sticky cookie oneuptime_realtime_route path=/realtime httponly samesite=lax;\n",
    );
    expect(ingressConfig).toContain(
      "proxy_pass ${BACKEND_APP_REALTIME_TARGET};",
    );
    expect(readSource("ingressTemplates")).toContain(
      'export BACKEND_APP_REALTIME_TARGET="http://\\$realtime_backend"',
    );

    expect(valueAt(values, "nginx.upstreamKeepalive.enabled")).toBe(true);
    expect(readSource("chartNginx")).toContain(
      "- name: SERVER_APP_REALTIME_HOSTNAME\n              value: {{ $.Release.Name }}-app-headless.{{ $.Release.Namespace }}.svc.{{ $.Values.global.clusterDomain }}\n",
    );
    expect(readSource("chartAppHeadlessService")).toContain(
      "  clusterIP: None\n",
    );
    // The Ingress's backend: the gateway, or the app with nginx.enabled false (oneuptime.ingress.backend).
    expect(readSource("chartIngress")).toContain(
      '{{- $backend := include "oneuptime.ingress.backend" . | fromYaml }}',
    );
    expect(readSource("chartEdge")).toContain(
      "{{- $name := $ingress.serviceName | default (ternary $gateway $app .Values.nginx.enabled) -}}",
    );

    expect(page).toContain(
      "its answer to the first sets the `oneuptime_realtime_route` cookie, which names the app pod that answered, and the page's later requests go to that pod for as long as it runs.",
    );
    expect(page).toContain(
      "It does so through its connection pools to the app: with `nginx.upstreamKeepalive.enabled: false`, it sends each request to any app pod, and long-polling works with one app replica only.",
    );
    expect(page).toContain(
      "If your own ingress controller sends requests to the app in the gateway's place (`nginx.enabled: false`), give `/realtime` cookie affinity there.",
    );
  });

  it("both operators are bundled, off unless highAvailability or their own key turns them on, start as single instances, and take the keys the page names", () => {
    const dependencies: Array<{ name: string; condition?: string }> = (
      yamlOf("chartManifest") as {
        dependencies: Array<{ name: string; condition?: string }>;
      }
    ).dependencies;
    const conditionOf: (name: string) => string | undefined = (
      name: string,
    ): string | undefined => {
      return dependencies.find((dependency: { name: string }): boolean => {
        return dependency.name === name;
      })?.condition;
    };

    /*
     * Each operator's own key decides when it is set, and values.yaml leaves
     * it unset, so the condition falls through to highAvailability, off by
     * default.
     */
    expect(conditionOf("cloudnative-pg")).toBe(
      "postgresOperator.cnpg.enabled,highAvailability",
    );
    expect(conditionOf("altinity-clickhouse-operator")).toBe(
      "clickhouseOperator.altinity.enabled,highAvailability",
    );
    expect(valueAt(values, "highAvailability")).toBe(false);
    expect(valueAt(values, "postgresOperator.cnpg.enabled")).toBeUndefined();
    expect(valueAt(values, "postgresOperator.cnpg.instances")).toBe(1);
    expect(
      valueAt(values, "clickhouseOperator.altinity.enabled"),
    ).toBeUndefined();
    expect(
      valueAt(values, "clickhouseOperator.altinity.cluster.replicasCount"),
    ).toBe(1);
    expect(
      valueAt(values, "clickhouseOperator.altinity.cluster.shardsCount"),
    ).toBe(1);
    expect(valueAt(values, "clickhouseOperator.altinity.keeper.replicas")).toBe(
      3,
    );
    expect(valueAt(values, "externalValkey.host")).toBeNull();

    for (const key of [
      "highAvailability: true",
      "postgresOperator.cnpg.enabled",
      "postgresOperator.cnpg.instances",
      "clickhouseOperator.altinity.enabled",
      "clickhouseOperator.altinity.cluster.replicasCount",
      "shardsCount",
      "externalValkey",
      "externalValkey.sentinel",
    ]) {
      expect({ key, onPage: page.includes(`\`${key}\``) }).toEqual({
        key,
        onPage: true,
      });
    }

    expect(page).toContain(
      "The chart's built-in datastores run as **single instances** by default, under every `scale` profile.",
    );
    // The cache Valkey stays one pod, highAvailability or not, and says so.
    expect(page).toContain(
      "the chart does not replicate Valkey: the cache stays a **single pod**.",
    );
    expect(page).not.toContain("OneUptime connects to a single host and port");
    expect(page).toContain(
      "Its bundled ClickHouse Keeper runs **3 nodes** for quorum.",
    );
  });

  it("the chart's own CloudNativePG backup takes volume snapshots", () => {
    expect(valueAt(values, "postgresOperator.cnpg.backup.enabled")).toBe(false);
    expect(readSource("cnpgScheduledBackup")).toContain(
      "method: volumeSnapshot",
    );
    expect(page).toContain(
      "The chart's own CloudNativePG backup (`postgresOperator.cnpg.backup`) takes volume snapshots and needs no object store.",
    );
  });

  it("the migration guides the warning links to are the chart's", () => {
    for (const guide of [
      "MigratePostgresStandaloneToOperator.md",
      "MigrateClickhouseStandaloneToOperator.md",
    ]) {
      expect({
        guide,
        exists: sourceExists(`HelmChart/Docs/${guide}`),
      }).toEqual({ guide, exists: true });
      expect(page).toContain(
        `https://github.com/OneUptime/oneuptime/blob/{{RELEASE_GIT_REF}}/HelmChart/Docs/${guide}`,
      );
    }
  });

  it("the project's default retention is 15 days, on Settings > Telemetry & APM > Data Retention", () => {
    const menu: Array<MenuSection> = objectMenuSections(
      readSource("settingsSideMenu"),
    );
    const routes: string = readSource("settingsRoutes");
    const settings: string = readSource("telemetrySettings");

    expect(HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS).toBe(15);
    expect(menuSection(menu, "Telemetry & APM").items).toContain(
      "Data Retention",
    );
    expect(routes).toContain(
      'import SettingsTelemetrySettings from "../Pages/Settings/TelemetrySettings";',
    );
    expect(routes).toMatch(
      /PageMap\.SETTINGS_TELEMETRY_SETTINGS,\s*\)\}\s*element=\{\s*<SettingsTelemetrySettings/,
    );
    expect(settings).toContain('title: "Default Retention (Days)",');
    expect(settings).toContain('placeholder: "15",');

    expect(page).toContain(
      "Every edition has the project's default, under **Project Settings > Telemetry & APM > Data Retention** (**Default Retention (Days)**); when nothing is set, it is 15 days.",
    );
  });

  it("logs, metrics, traces, exceptions and profiles expire at the first midnight after their retention ends", () => {
    expect(RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY).toMatch(
      /^toStartOfDay\(retentionDate/,
    );
    expect(RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY).toMatch(
      /\+ INTERVAL 1 DAY DELETE$/,
    );
    expect(retentionTtlRoundedUpToEventDay("startTime")).toMatch(
      /^toStartOfDay\(retentionDate.*\+ INTERVAL 1 DAY DELETE$/,
    );

    const roundedTtls: Record<string, string> = {
      logModel: "ttlExpression: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY",
      metricModel: "ttlExpression: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY",
      exceptionModel: "ttlExpression: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY",
      profileSampleModel:
        "ttlExpression: RETENTION_TTL_ROUNDED_UP_TO_EVENT_DAY",
      spanModel: 'ttlExpression: retentionTtlRoundedUpToEventDay("startTime")',
      profileModel:
        'ttlExpression: retentionTtlRoundedUpToEventDay("startTime")',
    };

    for (const [model, ttl] of Object.entries(roundedTtls)) {
      expect({
        model,
        roundedUp: readSource(model).includes(ttl),
        // A day's rows of one retention go together, not with the longest.
        dropsOnlyWholeParts: readSource(model).includes(
          '"ttl_only_drop_parts = 1',
        ),
      }).toEqual({ model, roundedUp: true, dropsOnlyWholeParts: false });
    }

    expect(page).toContain(
      "Logs, metrics, traces, exceptions and profiles are deleted a day at a time, at the first midnight (ClickHouse server time) after their retention ends",
    );
    expect(page).toContain(
      "Each retention goes on its own: errors kept for 90 days do not keep the rest of their day's traces on disk.",
    );
    expect(page).toContain(
      "size logs, metrics, traces, exceptions and profiles for **retention days + 1**",
    );
  });

  it("the Docker Compose sizing the page quotes is the Docker Compose page's recommendation", () => {
    const requirements: string = sectionOf(english(COMPOSE), "## Requirements");

    expect(rowOf(requirements, "**Memory**")[1]).toBe("16 GB");
    expect(rowOf(requirements, "**CPU**")[1]).toBe("8 cores");
    expect(rowOf(requirements, "**Disk**")[1]).toBe("400 GB");
    expect(page).toContain(
      "(16 GB of memory, 8 cores and 400 GB of disk recommended)",
    );
  });

  /*
   * Running many monitors (#10819): the settings it names are the chart's,
   * the defaults it moves from or keeps are the chart's and the app's, and
   * its table is what /metrics/probe-scheduling answers with.
   */
  it("for many monitors, names the chart's settings and defaults, and the fields /metrics/probe-scheduling answers with", () => {
    const section: string = sectionOf(page, "## Running many monitors");

    // The fetch limit it raises, and the workers it multiplies.
    expect(valueAt(values, "probes.one.monitorFetchLimit")).toBe(10);
    expect(valueAt(values, "probes.one.monitoringWorkers")).toBe(3);
    expect(readSource("chartProbe")).toMatch(
      /- name: PROBE_MONITOR_FETCH_LIMIT\s+value: \{\{ \$val\.monitorFetchLimit \| squote \}\}/,
    );
    expect(section).toContain(
      "(`monitorFetchLimit` in the Helm chart, `PROBE_MONITOR_FETCH_LIMIT` elsewhere) from 10 to 50",
    );
    expect(section).toContain("150 with 3 workers");

    // The limit it keeps: a fifth of a pod's pool of 50; the Test Monitor lane's 2.
    const shares: ConnectionShares = computeConnectionShares({
      poolSize: 50,
      receivesIngressTraffic: true,
    });

    expect(shares.probeSchedulingMaxConcurrentRequests).toBe(10);
    expect(shares.probeSchedulingMaxConcurrentMonitorTestRequests).toBe(2);
    expect(readSource("chartApp")).toMatch(
      /- name: PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS\s+value: \{\{ \$\.Values\.app\.probeSchedulingMaxConcurrentRequests \| squote \}\}/,
    );
    expect(section).toContain(
      "`PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS` (`app.probeSchedulingMaxConcurrentRequests`)",
    );
    expect(section).toContain("a fifth of its database pool, 10 of 50");
    expect(section).toContain("Test Monitor runs have 2 slots of their own");

    // Every value its YAML sets is one the chart has.
    const blocks: Array<string> = fencedBlocks(section, "yaml");

    expect(blocks).toHaveLength(2);

    for (const block of blocks) {
      for (const valuePath of leafPaths(jsYaml.load(block))) {
        expect({
          valuePath,
          inChart: valueAt(values, valuePath) !== undefined,
        }).toEqual({ valuePath, inChart: true });
      }
    }

    // Each field of its table is one the endpoint answers with.
    const answered: Array<string> = Object.keys(
      aggregateProbeScheduling([], true),
    );
    const fields: Array<string> = tableRows(section)
      .slice(1)
      .map((cells: Array<string>): string => {
        return unwrap(cells[0] as string);
      });

    expect(fields).toHaveLength(7);

    for (const field of fields) {
      expect({ field, answered: answered.includes(field) }).toEqual({
        field,
        answered: true,
      });
    }
  });
});

describe("Slack Integration, against the manifest and the server", () => {
  const page: string = english(SLACK);
  const manifest: Record<string, unknown> = JSON.parse(
    readSource("slackManifest"),
  ) as Record<string, unknown>;

  // The path of a manifest URL, after the server URL it is built on.
  const pathOf: (url: string) => string = (url: string): string => {
    expect(url.startsWith("{{SERVER_URL}}")).toBe(true);
    return url.slice("{{SERVER_URL}}".length);
  };

  it("the manifest calls exactly the four POST routes the page publishes, and redirects to /api/slack/auth", () => {
    const redirects: Array<string> = valueAt(
      manifest,
      "oauth_config.redirect_urls",
    ) as Array<string>;
    const callbacks: Array<string> = [
      ...new Set<string>(
        stringsIn(manifest)
          .filter((value: string): boolean => {
            return (
              value.startsWith("{{SERVER_URL}}") && !redirects.includes(value)
            );
          })
          .map(pathOf),
      ),
    ].sort();
    const published: Array<string> = tableRows(
      sectionOf(page, "### Traffic direction and endpoints"),
    )
      .map((row: Array<string>): string => {
        return unwrap(row[0] as string);
      })
      .filter((cell: string): boolean => {
        return cell.startsWith("POST /api/slack/");
      })
      .map((cell: string): string => {
        return cell.slice("POST ".length);
      })
      .sort();

    expect(callbacks).toEqual([
      "/api/slack/command",
      "/api/slack/events",
      "/api/slack/interactive",
      "/api/slack/options-load",
    ]);
    expect(published).toEqual(callbacks);
    expect(redirects.map(pathOf)).toEqual(["/api/slack/auth"]);
    expect(page).toContain(
      "The manifest registers `/api/slack/auth` as the redirect URL prefix",
    );
  });

  it("the server answers each callback through the signature check, and the browser on the auth paths", () => {
    const api: string = readSource("slackApi");

    for (const route of [
      "/slack/events",
      "/slack/interactive",
      "/slack/options-load",
      "/slack/command",
    ]) {
      expect({
        route,
        signed: new RegExp(
          `router\\.post\\(\\s*"${escapeRegExp(route)}",\\s*SlackAuthorization\\.isAuthorizedSlackRequest`,
        ).test(api),
      }).toEqual({ route, signed: true });
    }

    expect(registersRoute(api, "get", "/slack/app-manifest")).toBe(true);
    expect(registersRoute(api, "get", "/slack/auth/:projectId/:userId")).toBe(
      true,
    );
    expect(
      registersRoute(api, "get", "/slack/auth/:projectId/:userId/user"),
    ).toBe(true);
    expect(page).toContain(
      "OAuth redirects to `/api/slack/auth/:projectId/:userId` and `/api/slack/auth/:projectId/:userId/user`",
    );
    expect(page).toContain(
      "It is also served at `https://oneuptime.example.com/api/slack/app-manifest`.",
    );
  });

  it("the command and the shortcuts are the manifest's, on the routes the page gives them, and an older app's commands still reach the server", () => {
    const commands: Array<{ command: string; url: string }> = valueAt(
      manifest,
      "features.slash_commands",
    ) as Array<{ command: string; url: string }>;
    const shortcuts: Array<{ name: string; callback_id: string }> = valueAt(
      manifest,
      "features.shortcuts",
    ) as Array<{ name: string; callback_id: string }>;
    const features: string = sectionOf(page, "## What the app can do");
    const interactive: string = `\`POST ${pathOf(
      valueAt(manifest, "settings.interactivity.request_url") as string,
    )}\``;

    expect(
      commands.map((command: { command: string }): string => {
        return command.command;
      }),
    ).toEqual([WorkspaceCommands.SLACK_COMMAND]);

    for (const command of commands) {
      const row: Array<string> | undefined = tableRows(features).find(
        (cells: Array<string>): boolean => {
          return (cells[0] as string).startsWith(`\`${command.command}\``);
        },
      );

      expect({ command: command.command, route: row?.[2] }).toEqual({
        command: command.command,
        route: `\`POST ${pathOf(command.url)}\``,
      });
    }

    // A shortcut posts to the interactivity URL.
    for (const shortcut of shortcuts) {
      const row: Array<string> | undefined = tableRows(features).find(
        (cells: Array<string>): boolean => {
          return (cells[0] as string).includes(`**${shortcut.name}**`);
        },
      );

      expect({ shortcut: shortcut.name, route: row?.[2] }).toEqual({
        shortcut: shortcut.name,
        route: interactive,
      });
    }

    /*
     * An app made from an older manifest still has /incident and
     * /maintenance, which post to the interactivity URL: the page says how
     * to replace them, and forwards that route for them meanwhile.
     */
    const olderApps: string = sectionOf(
      page,
      "### Apps created from an older manifest",
    );
    const forwarded: Array<string> | undefined = tableRows(
      sectionOf(page, "### Traffic direction and endpoints"),
    ).find((cells: Array<string>): boolean => {
      return cells[0] === interactive;
    });

    for (const legacy of Object.keys(LEGACY_SLACK_COMMANDS)) {
      expect({ legacy, named: olderApps.includes(`\`${legacy}\``) }).toEqual({
        legacy,
        named: true,
      });
      expect({
        legacy,
        forwarded: Boolean(forwarded?.[1]?.includes(`\`${legacy}\``)),
      }).toEqual({ legacy, forwarded: true });
    }

    expect(olderApps).toContain("open the app's **App Manifest**");
  });

  it("images need files:write, which the manifest has, and Socket Mode is off", () => {
    expect(valueAt(manifest, "oauth_config.scopes.bot")).toContain(
      "files:write",
    );
    expect(valueAt(manifest, "settings.socket_mode_enabled")).toBe(false);
    expect(valueAt(manifest, "settings.interactivity.is_enabled")).toBe(true);
    expect(page).toContain(
      "which needs the `files:write` bot scope. The generated manifest includes it.",
    );
    expect(page).toContain(
      "OneUptime's manifest uses HTTP callbacks and disables Socket Mode",
    );
  });

  /*
   * The app's Home tab and its hello in a channel it is added to: the
   * manifest turns the tab on and subscribes to the two events, which the
   * scopes the app already asks for cover - so an older app is updated,
   * never connected again.
   */
  it("the Home tab and the channel hello are the manifest's, and ask for no scope it does not have", () => {
    const events: Array<string> = valueAt(
      manifest,
      "settings.event_subscriptions.bot_events",
    ) as Array<string>;
    const scopes: Array<string> = valueAt(
      manifest,
      "oauth_config.scopes.bot",
    ) as Array<string>;
    const eventsRoute: string = `\`POST ${pathOf(
      valueAt(manifest, "settings.event_subscriptions.request_url") as string,
    )}\``;
    const interactive: string = `\`POST ${pathOf(
      valueAt(manifest, "settings.interactivity.request_url") as string,
    )}\``;

    expect(valueAt(manifest, "features.app_home.home_tab_enabled")).toBe(true);
    expect(events).toContain("app_home_opened");
    expect(events).toContain("member_joined_channel");
    // Slack sends member_joined_channel with these; app_home_opened needs none.
    expect(scopes).toContain("channels:read");
    expect(scopes).toContain("groups:read");

    const rows: Array<Array<string>> = tableRows(
      sectionOf(page, "## What the app can do"),
    );
    const home: Array<string> | undefined = rows.find(
      (cells: Array<string>): boolean => {
        return cells[0] === "The app's **Home** tab";
      },
    );
    const hello: Array<string> | undefined = rows.find(
      (cells: Array<string>): boolean => {
        return cells[0] === "A hello in each channel the app is added to";
      },
    );

    // The tab is drawn on an event, and its buttons are presses.
    expect(home?.[2]).toBe(`${eventsRoute} and ${interactive}`);
    expect(hello?.[2]).toBe(eventsRoute);
    expect(
      sectionOf(page, "### Apps created from an older manifest"),
    ).toContain(
      "The update turns the tab on and subscribes the app to the `app_home_opened` and `member_joined_channel` events. It adds no scope, so nothing needs connecting again.",
    );
  });

  /*
   * #6748: an app installed for a whole Slack Enterprise organization hears
   * when an admin adds OneUptime to a workspace or removes it once its
   * manifest subscribes to the two events, and the events route reads the
   * workspaces again then. Until an app is updated, the list is read again
   * when it is older than the 10 minutes the page names, or on Refresh.
   */
  it("an organization's app hears its workspaces change once it is updated, and the page says what happens until then", () => {
    const events: Array<string> = valueAt(
      manifest,
      "settings.event_subscriptions.bot_events",
    ) as Array<string>;
    const route: string = readSource("slackApi");

    expect(events).toContain("team_access_granted");
    expect(events).toContain("team_access_revoked");
    expect(route).toContain('event["type"] === "team_access_granted"');
    expect(route).toContain('event["type"] === "team_access_revoked"');
    expect(route).toContain("SlackOrganization.refreshOrganization(");
    expect(readSource("slackOrganization")).toContain(
      "WORKSPACES_FRESH_FOR_SECONDS: number = 10 * 60;",
    );
    expect(
      sectionOf(page, "### Apps created from an older manifest"),
    ).toContain(
      "The update subscribes the app to the `team_access_granted` and `team_access_revoked` events, and OneUptime then reads the workspaces again at once. Until then, it reads them again when they are needed and were last read more than 10 minutes ago, or when someone clicks **Refresh** on the **Slack workspaces** card. It adds no scope, so nothing needs connecting again.",
    );
  });

  /*
   * #12939: the app hears that it was uninstalled, or its bot's token
   * revoked, once its manifest subscribes to the two events, and the
   * events route marks the projects' connections then. Until an app is
   * updated, the first post Slack refuses finds out.
   */
  it("an app hears that it was uninstalled once it is updated, and the page says what happens until then", () => {
    const events: Array<string> = valueAt(
      manifest,
      "settings.event_subscriptions.bot_events",
    ) as Array<string>;
    const route: string = readSource("slackApi");
    const eventsRoute: string = `\`POST ${pathOf(
      valueAt(manifest, "settings.event_subscriptions.request_url") as string,
    )}\``;

    expect(events).toContain("app_uninstalled");
    expect(events).toContain("tokens_revoked");
    expect(route).toContain('event["type"] === "app_uninstalled"');
    expect(route).toContain('event["type"] === "tokens_revoked"');
    expect(route).toContain("WorkspaceBrokenState.markConnectionsBroken(");

    const uninstalled: Array<string> | undefined = tableRows(
      sectionOf(page, "## What the app can do"),
    ).find((cells: Array<string>): boolean => {
      return cells[0] === "Hearing that the app was uninstalled";
    });

    expect(uninstalled?.[2]).toBe(eventsRoute);
    expect(
      sectionOf(page, "### Apps created from an older manifest"),
    ).toContain(
      "The update subscribes the app to the `app_uninstalled` and `tokens_revoked` events: when the app is uninstalled from a workspace, or its bot's token is revoked, the Slack card of each project connected to it says **Not working**, and the Project Owners and Project Admins are emailed. Until then, OneUptime finds out at the first post Slack refuses. It adds no scope, so nothing needs connecting again.",
    );
  });

  it("the manifest's URLs are built from HOST and HTTP_PROTOCOL", () => {
    const handler: string = blockFrom(
      readSource("slackApi"),
      '"/slack/app-manifest"',
      "router.get(",
    );

    expect(handler).toContain("new URL(HttpProtocol, Host)");
    expect(handler).toContain(
      ".replace(/{{SERVER_URL}}/g, ServerURL.toString())",
    );
    expect(page).toContain(
      "OneUptime builds the app manifest and every callback URL from `HOST` and `HTTP_PROTOCOL`.",
    );
  });

  it("a request is refused without the signing secret, or when it is more than five minutes old", () => {
    const authorization: string = readSource("slackAuthorization");

    expect(authorization).toContain(
      "const MAX_REQUEST_AGE_IN_SECONDS: number = 5 * 60;",
    );
    expect(authorization).toMatch(
      /if \(!SlackAppSigningSecret\) \{[\s\S]*?return Response\.sendErrorResponse/,
    );
    expect(authorization).toContain('req.headers["x-slack-signature"]');
    expect(authorization).toContain('req.headers["x-slack-request-timestamp"]');

    expect(page).toContain(
      "OneUptime rejects a request whose signature does not match or whose timestamp is more than five minutes old.",
    );
    expect(page).toContain(
      "OneUptime only answers Slack's challenge once the signing secret is set",
    );
    expect(page).toContain(
      "`Content-Type`, `X-Slack-Signature` and `X-Slack-Request-Timestamp`",
    );
  });

  it("the variables the table names are the server's, and the chart sets each from its Helm value", () => {
    expect(expectEnvironmentTableHeld(SLACK, "## Environment variables")).toBe(
      5,
    );
  });

  it("an existing Secret is read with the keys the page names", () => {
    const keys: Record<string, string> = {
      SLACK_APP_CLIENT_ID: "clientIdKey",
      SLACK_APP_CLIENT_SECRET: "clientSecretKey",
      SLACK_APP_SIGNING_SECRET: "signingSecretKey",
    };

    for (const [variable, key] of Object.entries(keys)) {
      const block: string = chartEnvBlock(variable);

      expect(block).toContain("$.Values.slackApp.existingSecret.name");
      expect(block).toContain(`$.Values.slackApp.existingSecret.${key}`);
    }

    expect(page).toContain(
      "set `slackApp.existingSecret` instead: its `name`, and the keys `clientIdKey`, `clientSecretKey` and `signingSecretKey`.",
    );
  });

  it("the Slack page shows the setup guide until there is a client ID, then Connect with Slack", () => {
    const integration: string = readSource("slackIntegration");

    expect(integration).toMatch(
      /if \(!SlackAppClientId\) \{[\s\S]{0,300}<SlackIntegrationDocumentation/,
    );
    expect(readSource("slackDocumentation")).toContain(
      "title={`Integrating Slack with your OneUptime Project`}",
    );
    expect(integration).toContain("cardTitle = `Connect with Slack`;");
    expect(integration).toContain(
      "getConnectWithSlackButton(`Connect my account with Slack`)",
    );
    expect(readSource("connectCallbackMessage")).toContain(
      'translationKey("Slack was not connected")',
    );

    expect(page).toContain(
      "the page shows **Integrating Slack with your OneUptime Project** with the manifest generated for your hostname",
    );
    expect(page).toContain(
      "Without it, the Slack page shows the setup guide instead of **Connect with Slack**.",
    );
    expect(page).toContain("selects **Connect my account with Slack**");
    expect(page).toContain("says **Slack was not connected**");
  });
});

describe("the workspace pages and their connect links", () => {
  it("Project Settings and User Settings each have a Workspace section with Slack and Microsoft Teams", () => {
    const settings: Array<MenuSection> = objectMenuSections(
      readSource("settingsSideMenu"),
    );
    const workspace: string = readSource("workspaceSideMenuSection");
    const userSettings: string = readSource("userSettingsSideMenu");

    expect(menuSection(settings, "Workspace").items).toEqual(
      expect.arrayContaining(["Slack", "Microsoft Teams"]),
    );
    expect(workspace).toContain(
      'export const WORKSPACE_SECTION_TITLE: string = "Workspace";',
    );
    expect(workspace).toContain('[WorkspaceMenuEntry.Slack]: "Slack",');
    expect(workspace).toContain(
      '[WorkspaceMenuEntry.MicrosoftTeams]: "Microsoft Teams",',
    );
    expect(userSettings).toContain(
      "slack: PageMap.USER_SETTINGS_SLACK_INTEGRATION,",
    );
    expect(userSettings).toContain(
      "microsoftTeams: PageMap.USER_SETTINGS_MICROSOFT_TEAMS_INTEGRATION,",
    );

    for (const [page, workspaceName] of [
      [SLACK, "Slack"],
      [TEAMS, "Microsoft Teams"],
    ] as Array<[string, string]>) {
      for (const where of ["Project Settings", "User Settings"]) {
        const words: string = `**${where} > Workspace > ${workspaceName}**`;

        expect({ page, words, onPage: english(page).includes(words) }).toEqual({
          page,
          words,
          onPage: true,
        });
      }
    }
  });

  it("the Notifications section holds the channels and logs the Teams and Twilio pages open", () => {
    const notifications: MenuSection = menuSection(
      objectMenuSections(readSource("settingsSideMenu")),
      "Notifications",
    );

    expect(notifications.items).toEqual(
      expect.arrayContaining(["Notification Channels", "Notification Logs"]),
    );
    expect(english(TEAMS)).toContain(
      "**Project Settings > Notifications > Notification Logs**",
    );
    expect(english(TWILIO)).toContain(
      "**Project Settings > Notifications > Notification Channels**",
    );
  });

  it("a connect link works once, for 15 minutes, in the browser that started it, and only these roles may start one", () => {
    const state: string = readSource("workspaceOAuthState");
    const roles: string = blockFrom(
      state,
      "MANAGE_CONNECTION_PERMISSIONS",
      "];",
    );

    expect(state).toContain(
      "public static readonly EXPIRES_IN_SECONDS: number = 15 * 60;",
    );
    expect(state).toContain("it is single-use");
    expect(state).toContain("it is bound to the browser that started the flow");
    expect(roles.match(/Permission\.\w+/g)).toEqual([
      "Permission.ProjectOwner",
      "Permission.ProjectAdmin",
      "Permission.ProjectMember",
    ]);

    for (const page of [SLACK, TEAMS]) {
      const text: string = english(page);

      expect({
        page,
        roles: text.includes(
          "the **Project Owner**, **Project Admin** or **Project Member** role in it",
        ),
        link: text.includes(
          "The link works once, for 15 minutes, in the browser that started it.",
        ),
      }).toEqual({ page, roles: true, link: true });
    }
  });
});

describe("Microsoft Teams Integration, against the server and the Teams card", () => {
  const page: string = english(TEAMS);
  const api: string = readSource("teamsApi");

  it("the sign-in redirects and the bot endpoint are the server's routes", () => {
    for (const route of [
      "/microsoft-teams/auth",
      "/microsoft-teams/admin-consent/callback",
      "/microsoft-teams/app-manifest-zip",
      "/microsoft-bot/test",
      "/microsoft-bot/messages",
    ]) {
      expect({ route, get: registersRoute(api, "get", route) }).toEqual({
        route,
        get: true,
      });
    }

    expect(registersRoute(api, "post", "/microsoft-bot/messages")).toBe(true);

    for (const url of [
      "https://your-oneuptime-domain.com/api/microsoft-teams/auth",
      "https://your-oneuptime-domain.com/api/microsoft-teams/admin-consent/callback",
      "https://your-oneuptime-domain.com/api/microsoft-bot/messages",
    ]) {
      expect({ url, onPage: page.includes(`\`${url}\``) }).toEqual({
        url,
        onPage: true,
      });
    }
  });

  it("a GET of the messaging endpoint is answered 405, with Allow: POST", () => {
    expect(api).toMatch(
      /router\.get\(\s*"\/microsoft-bot\/messages",[\s\S]*?res\.setHeader\("Allow", "POST"\);[\s\S]*?res\.status\(405\)/,
    );
    expect(page).toContain(
      "a GET is answered `405 Method Not Allowed`, with `Allow: POST` and a description of the endpoint",
    );
  });

  /*
   * The bytes are the answer's, so the answer is drawn here, by the
   * function the catch-all answers with, rather than read off its source:
   * the lines this case quoted moved into getErrorDetails (#10049) while
   * the body stayed byte for byte what it was, and a refactor that changed
   * the body (a field beside the message, the unexplained-error body) is
   * what this case must catch.
   */
  it("OneUptime's own 404 for that path is the 58-byte body the page quotes", () => {
    // An unmatched GET is answered through Response.sendErrorResponse.
    expect(readSource("startServer")).toMatch(
      /app\.get\("\*", \(req: ExpressRequest, res: ExpressResponse\) => \{\s*return Response\.sendErrorResponse\(\s*req,\s*res,\s*new NotFoundException\(`Page not found - \$\{req\.url\}`\),\s*\);/,
    );

    const answer: SentAnswer = sendErrorAnswer(
      new NotFoundException("Page not found - /api/microsoft-bot/messages"),
    );
    // Express sends an object as JSON.stringify writes it.
    const body: string = JSON.stringify(answer.body);

    expect(answer.status).toBe(404);
    expect(body).toBe(
      '{"message":"Page not found - /api/microsoft-bot/messages"}',
    );
    expect(Buffer.byteLength(body)).toBe(58);
    expect(page).toContain(`\`${body}\``);
    expect(page).toContain(
      '`"GET /api/microsoft-bot/messages HTTP/1.1" 404 58`',
    );
  });

  it("the configuration check reads the environment and nothing else", () => {
    const check: string = blockFrom(
      api,
      '"/microsoft-bot/test"',
      "router.get(",
    );

    expect(check).toContain("botId: MicrosoftTeamsAppClientId");
    expect(check).toContain("verified: [");
    expect(check).toContain("notVerified: [");
    expect(check).not.toContain("await ");
    expect(page).toContain(
      "curl -sS https://your-oneuptime-domain.com/api/microsoft-bot/test | jq",
    );
    expect(page).toContain("It reads environment variables and nothing else.");
  });

  it("the variables the table names are the server's, and the chart sets each from its Helm value", () => {
    expect(expectEnvironmentTableHeld(TEAMS, "## Environment variables")).toBe(
      6,
    );
  });

  /*
   * A GCC High or DoD tenant is unknown to the commercial cloud's hosts: the
   * section's table is the server's table of Microsoft's clouds
   * (Types/Workspace/MicrosoftTeamsCloud), row for row.
   */
  it("the US Government clouds table is the server's: each value it takes, and the hosts the bot and the sign-ins use for it", () => {
    const rows: Array<Array<string>> = tableRows(
      sectionOf(page, "## US Government clouds"),
    );

    /*
     * Four columns, so the table fits the article column on a desktop: with
     * a fifth (Azure or Azure Government) it scrolled sideways in every
     * language. Where the app and the Azure Bot are made is the sentence
     * under it.
     */
    expect(rows[0]).toEqual([
      "`MICROSOFT_TEAMS_CLOUD`",
      "Microsoft 365 cloud",
      "Sign-in",
      "Microsoft Graph",
    ]);
    expect(rows.slice(1)).toEqual(
      MICROSOFT_TEAMS_CLOUD_HOSTS.map(
        (hosts: MicrosoftTeamsCloudHosts): Array<string> => {
          return [
            hosts.cloud === MicrosoftTeamsCloud.Commercial
              ? "Unset"
              : `\`${hosts.cloud}\``,
            hosts.title,
            `\`${new URL(hosts.signInOrigin).host}\``,
            `\`${new URL(hosts.graphOrigin).host}\``,
          ];
        },
      ),
    );

    // The clouds whose bot is in Azure Government are the ones it names.
    expect(
      MICROSOFT_TEAMS_CLOUD_HOSTS.filter(
        (hosts: MicrosoftTeamsCloudHosts): boolean => {
          return Boolean(hosts.botChannelService);
        },
      ).map((hosts: MicrosoftTeamsCloudHosts): string => {
        return hosts.title;
      }),
    ).toEqual(["GCC High", "DoD"]);
    expect(sectionOf(page, "## US Government clouds")).toContain(
      "For GCC High and DoD, create the app registration and the Azure Bot in Azure Government",
    );

    // Each value it names is one the server reads as that cloud.
    for (const hosts of MICROSOFT_TEAMS_CLOUD_HOSTS) {
      expect(MicrosoftTeamsCloudUtil.read(hosts.cloud)).toBe(hosts.cloud);
    }

    expect(MicrosoftTeamsCloudUtil.read(undefined)).toBe(
      MicrosoftTeamsCloud.Commercial,
    );
  });

  it("the setting is the server's, the chart's and Compose's, and the Dashboard reads it for its links", () => {
    expect(readSource("environmentConfig")).toContain(
      'process.env["MICROSOFT_TEAMS_CLOUD"]',
    );
    // Not a secret: the Dashboard links to Teams in that cloud.
    expect(
      blockFrom(
        readSource("environmentConfig"),
        "const FRONTEND_ENV_ALLOW_LIST",
        "];",
      ),
    ).toContain('"MICROSOFT_TEAMS_CLOUD",');
    expect(chartEnvBlock("MICROSOFT_TEAMS_CLOUD")).toContain(
      "$.Values.microsoftTeamsApp.cloud",
    );
    expect(readSource("baseCompose")).toContain(
      "MICROSOFT_TEAMS_CLOUD: ${MICROSOFT_TEAMS_CLOUD:-}",
    );
    expect(configExample().has("MICROSOFT_TEAMS_CLOUD")).toBe(true);
  });

  it("a value that names no cloud stops every request with an error naming the setting, and the bot check names the cloud", () => {
    const hosts: string = readSource("teamsHosts");
    const check: string = blockFrom(
      api,
      '"/microsoft-bot/test"',
      "router.get(",
    );

    expect(hosts).toContain("throw new BadDataException(");
    expect(hosts).toContain(
      "export const MICROSOFT_TEAMS_CLOUD_SETTING_NAME: string",
    );
    expect(hosts).toContain('"MICROSOFT_TEAMS_CLOUD";');
    expect(page).toContain(
      "A value that names no cloud stops every Microsoft Teams request with an error that names `MICROSOFT_TEAMS_CLOUD`",
    );

    expect(check).toContain("MicrosoftTeamsHosts.getSettingProblem()");
    expect(check).toContain("cloud: cloud.title,");
    expect(page).toContain(
      "run `curl -sS https://your-oneuptime-domain.com/api/microsoft-bot/test`: it names the cloud and its hosts.",
    );

    // 21Vianet's cloud is not in the server's table.
    expect(page).toContain(
      "Microsoft Teams operated by 21Vianet, in China, is not supported.",
    );
    expect(
      MICROSOFT_TEAMS_CLOUD_HOSTS.some(
        (cloudHosts: MicrosoftTeamsCloudHosts): boolean => {
          return cloudHosts.graphOrigin.endsWith(".cn");
        },
      ),
    ).toBe(false);
  });

  it("the in-product setup guide sends a US Government cloud's admins to Azure Government's portal", () => {
    const guide: string = readSource("teamsDocumentation");

    expect(guide).toContain("[Azure Portal](${cloud.azurePortalOrigin})");
    expect(guide).toContain("MicrosoftTeamsCloudUtil.getHostsOrCommercial(");
    // Inside the guide's template literal, a code span's backticks are escaped.
    expect(guide).toContain("\\`MICROSOFT_TEAMS_CLOUD\\`");
  });

  /*
   * Issue #5202: the page registers the app for one organization, and
   * "Connect my account with Microsoft Teams" signed in at Microsoft's
   * common endpoint, which refuses such an app (AADSTS50194).
   */
  it("the app is registered for one organization here and in the product, and the account sign-in goes to the tenant - never common", () => {
    const signIn: string = blockFrom(
      api,
      '"/microsoft-teams/sign-in-url"',
      "router.get(",
    );
    const accountType: string =
      "**Supported account types:** Accounts in this organizational directory only (Single tenant)";

    expect(page).toContain(`- ${accountType}`);
    expect(readSource("teamsDocumentation")).toContain(`- ${accountType}`);
    expect(readSource("teamsDocumentation")).not.toContain("Multitenant)");

    // The project's tenant, else MICROSOFT_TEAMS_APP_TENANT_ID: where the note and the table say people sign in.
    expect(signIn).toContain(
      "projectTenantId: projectAuth?.workspaceProjectId,",
    );
    expect(signIn).toContain("appTenantId: MicrosoftTeamsAppTenantId,");
    expect(signIn).toContain(
      "MicrosoftTeamsSignInAuthorityUtil.getAuthorizeUrl(",
    );
    expect(api).not.toContain("/common/oauth2");
    expect(readSource("teamsSignInAuthority")).toContain(
      'export const MICROSOFT_ANY_ORGANIZATION: string = "organizations";',
    );
    /*
     * The note says why single tenant, in three sentences: everyone signs
     * in to the organization's tenant, guests as guests, and multitenant
     * works too. Which tenant before a project is connected is the
     * AADSTS50194 section's.
     */
    expect(
      page.split("\n").find((line: string): boolean => {
        return line.startsWith("> **Why single tenant:**");
      }),
    ).toBe(
      "> **Why single tenant:** a self-hosted OneUptime serves one organization, and signs everyone in to its tenant: admins granting consent, and each person who selects **Connect my account with Microsoft Teams**. Guests in your organization sign in with their guest account, the one Teams uses for them. A multitenant app works the same way, but single tenant keeps the app to your organization.",
    );
    expect(page).toContain(
      "The bot authenticates as a single-tenant app in this tenant, and people sign in to it to connect their Microsoft Teams account.",
    );
  });

  it("an AADSTS50194 says what older versions did, the way round it until an upgrade, and what to check after", () => {
    const section: string = blockFrom(
      page,
      "### Signing in fails with AADSTS50194",
      "## Next steps",
    );

    expect(section).toContain(
      "Older versions sent **Connect my account with Microsoft Teams** to `/common`",
    );
    expect(section).toContain(
      "set **Assignment required?** to Yes under **Properties**",
    );
    expect(section).toContain(
      "check that `MICROSOFT_TEAMS_APP_TENANT_ID` is set to the app's **Directory (tenant) ID**",
    );
    // Reached from the page's sentence for a connection Microsoft refused.
    expect(page).toContain(
      "If Microsoft answered `AADSTS50194`, see [Signing in fails with AADSTS50194](#signing-in-fails-with-aadsts50194).",
    );
    expect(readSource("teamsDocumentation")).toContain(
      "**Signing in fails with AADSTS50194**",
    );
  });

  it("the configuration check reads the tenant ID too, and says where people sign in", () => {
    const check: string = blockFrom(
      api,
      '"/microsoft-bot/test"',
      "router.get(",
    );

    expect(check).toContain("if (!MicrosoftTeamsAppTenantId) {");
    expect(check).toContain('"MICROSOFT_TEAMS_APP_TENANT_ID is set"');
    expect(check).toContain("accountSignIn:");
    expect(page).toContain(
      "whether `MICROSOFT_TEAMS_APP_CLIENT_ID`, `MICROSOFT_TEAMS_APP_CLIENT_SECRET` and `MICROSOFT_TEAMS_APP_TENANT_ID` are set, the tenant people sign in to when they connect their account,",
    );
  });

  it("an existing Secret is read with the keys the page names", () => {
    const keys: Record<string, string> = {
      MICROSOFT_TEAMS_APP_CLIENT_ID: "clientIdKey",
      MICROSOFT_TEAMS_APP_CLIENT_SECRET: "clientSecretKey",
      MICROSOFT_TEAMS_APP_TENANT_ID: "tenantIdKey",
    };

    for (const [variable, key] of Object.entries(keys)) {
      const block: string = chartEnvBlock(variable);

      expect(block).toContain("$.Values.microsoftTeamsApp.existingSecret.name");
      expect(block).toContain(
        `$.Values.microsoftTeamsApp.existingSecret.${key}`,
      );
    }

    expect(page).toContain(
      "set `microsoftTeamsApp.existingSecret` instead: its `name`, and the keys `clientIdKey`, `clientSecretKey` and `tenantIdKey`.",
    );
  });

  it("the Teams page shows the setup guide until there is a client ID, then the admin consent card", () => {
    const card: string = readSource("teamsIntegration");

    expect(card).toMatch(
      /if \(!MicrosoftTeamsAppClientId\) \{[\s\S]{0,300}<MicrosoftTeamsIntegrationDocumentation \/>/,
    );
    expect(card).toMatch(
      /\?\s*"Admin Consent Completed"\s*:\s*"Grant Admin Consent"/,
    );
    expect(card).toContain('title: "Grant Admin Consent",');
    expect(card).toContain(
      'translationKey("Connect my account with Microsoft Teams")',
    );

    expect(page).toContain(
      "shows the **Grant Admin Consent** card instead of the setup guide",
    );
    expect(page).toContain("the card reads **Admin Consent Completed**");
    expect(page).toContain(
      "Without the client ID, the Microsoft Teams page shows the setup guide instead of **Grant Admin Consent**.",
    );
    expect(page).toContain(
      "select **Connect my account with Microsoft Teams**",
    );
  });

  it("the manifest card downloads the zip the server builds, on a self-hosted install", () => {
    const card: string = readSource("teamsIntegration");

    expect(card).toMatch(
      /!BILLING_ENABLED && \(\s*<div className="mt-6">\s*<Card\s*title="Action Required: Install This Deployment's App on Microsoft Teams"/,
    );
    expect(card).toContain('title: "Download App Manifest Zip",');
    expect(card).toContain("api/microsoft-teams/app-manifest-zip");
    expect(page).toContain(
      "shows the **Action Required: Install This Deployment's App on Microsoft Teams** card. Select **Download App Manifest Zip**",
    );
  });

  it("the zip is refused for a client ID that is not a GUID", () => {
    const zip: string = blockFrom(
      api,
      '"/microsoft-teams/app-manifest-zip"',
      "router.get(",
    );

    expect(zip).toContain(
      "Microsoft Teams App Client ID must be a valid GUID.",
    );
    expect(page).toContain(
      "**Download App Manifest Zip** refuses to build a package when `MICROSOFT_TEAMS_APP_CLIENT_ID` is not a GUID",
    );
  });

  it("the chats card is Microsoft Teams Chats, refreshed with Refresh Chats", () => {
    const chats: string = readSource("teamsChatsCard");

    expect(chats).toContain('title="Microsoft Teams Chats"');
    expect(chats).toContain('title: "Refresh Chats",');
    expect(readSource("connectCallbackMessage")).toContain(
      '"Microsoft Teams was not connected"',
    );
    expect(page).toContain(
      "Clicking **Refresh Chats** re-reads OneUptime's stored chats, and re-reads the name of each stored group chat from Microsoft.",
    );
    expect(page).toContain("says **Microsoft Teams was not connected**");
  });

  it("each troubleshooting heading that quotes the server quotes it as the server words it", () => {
    const quotes: Array<{ heading: string; source: string }> = [
      {
        heading:
          "The OneUptime app is not installed in the Microsoft Teams team ...",
        source: "teamsUtil",
      },
      {
        heading:
          "Microsoft Teams refused the message ... because the OneUptime bot is not a member of that conversation",
        source: "teamsUtil",
      },
      {
        heading: "Sorry, I couldn't find your project configuration",
        source: "teamsUtil",
      },
      {
        heading:
          "This Microsoft 365 organization is connected to more than one OneUptime project",
        source: "teamsUtil",
      },
      {
        heading: "Microsoft Teams App Client ID must be a valid GUID",
        source: "teamsApi",
      },
    ];

    for (const quote of quotes) {
      const source: string = readSource(quote.source);
      let from: number = 0;

      expect(page).toContain(`### "${quote.heading}"`);

      for (const part of quote.heading
        .split("...")
        .map((piece: string): string => {
          return piece.trim();
        })
        .filter(Boolean)) {
        const at: number = source.indexOf(part, from);

        expect({ part, found: at >= 0 }).toEqual({ part, found: true });
        from = at + part.length;
      }
    }
  });

  /*
   * The bot asks which project a request is for, with a button for each
   * (MicrosoftTeamsProjectChoice), and answers with the troubleshooting
   * entry's sentence only when it cannot ask: more projects than a card
   * lists, a project it cannot name, or a request it cannot keep in Valkey
   * for the half hour its buttons work (WorkspaceProjectChoiceStore).
   */
  it("the ambiguous answer's entry says the bot asks first, and when it cannot, by the server's own limits", () => {
    const store: string = readSource("projectChoiceStore");
    const choice: string = readSource("teamsProjectChoice");
    const entry: string = page.substring(
      page.indexOf(
        '### "This Microsoft 365 organization is connected to more than one OneUptime project"',
      ),
    );
    const body: string = entry.split("\n")[2] || "";

    expect(store).toContain("public static readonly MAX_CHOICES: number = 25;");
    expect(store).toContain(
      "public static readonly EXPIRES_IN_SECONDS: number = 30 * 60;",
    );
    expect(store).toContain("await GlobalCache.setString(");
    expect(choice).toContain(
      "projectIds.length > WorkspaceProjectChoiceStore.MAX_CHOICES",
    );
    expect(choice).toContain("if (!choices) {");

    expect(body).toContain(
      "the bot asks the sender which project they mean, with a button for each one they're in.",
    );
    expect(body).toContain(
      "It answers with this sentence only when it cannot ask: the sender is in more than 25 of the projects, a project's name cannot be read, or Valkey, the cache that keeps the request for the half hour its buttons work, is unavailable.",
    );
    expect(body).toContain(
      "Send it again from a channel of the project you mean, such as one of its incident channels.",
    );
  });

  it("the tenant check logs the line the page searches for, and the query reads the token table", () => {
    const query: string = fencedBlocks(page, "sql")[0] as string;
    const token: WorkspaceProjectAuthToken = new WorkspaceProjectAuthToken();
    const columns: Array<string> = Object.keys(getTableColumns(token));

    expect(readSource("teamsUtil")).toContain(
      '"Project auth not found for tenant ID: "',
    );
    expect(page).toContain(
      'grep "Project auth not found for tenant ID" <your app logs>',
    );
    expect(query).toContain(`FROM "${token.tableName}"`);

    for (const column of ["projectId", "workspaceProjectId", "workspaceType"]) {
      expect(columns).toContain(column);
      expect(query).toContain(`"${column}"`);
    }

    expect(query).toContain(`'${WorkspaceType.MicrosoftTeams}'`);
  });

  it("the commercial cloud's fallback connector is the URL the page names", () => {
    // The fallback is the server's cloud's Teams service for bots.
    expect(readSource("teamsServiceUrl")).toContain(
      "return MicrosoftTeamsHosts.getDefaultServiceUrl();",
    );
    expect(
      MicrosoftTeamsCloudUtil.getHosts(MicrosoftTeamsCloud.Commercial)
        .defaultServiceUrl,
    ).toBe("https://smba.trafficmanager.net/teams/");
    expect(page).toContain(
      "The commercial-cloud fallback connector is `https://smba.trafficmanager.net/teams/`",
    );
  });
});

describe("Twilio Integration, against the notification server and the forms", () => {
  const page: string = english(TWILIO);

  it("only the legacy import reads the old variables, once", () => {
    const readers: Array<string> = [
      ...serverSourcesUnder("packages/App/FeatureSet"),
      ...serverSourcesUnder(COMMON_SERVER),
    ].filter((file: string): boolean => {
      return fs
        .readFileSync(path.join(REPO_DIR, file), "utf8")
        .includes('process.env["TWILIO_');
    });
    const migration: string = readSource("twilioMigration");

    /*
     * The one other reader is the HTTP client Twilio's SMS and calls go
     * through, past the outbound proxy (#10758), and only for
     * TWILIO_CA_BUNDLE: the Twilio library's own variable for a CA bundle,
     * which the library's client read itself before. No old credential is
     * read there.
     */
    expect(readers.sort()).toEqual(
      [SOURCES["twilioHttpClient"]!, SOURCES["twilioMigration"]!].sort(),
    );
    expect(
      Array.from(
        new Set(
          readSource("twilioHttpClient").match(
            /process\.env\["TWILIO_[A-Z_]+"\]/g,
          ),
        ),
      ),
    ).toEqual(['process.env["TWILIO_CA_BUNDLE"]']);

    for (const variable of [
      "TWILIO_ACCOUNT_SID",
      "TWILIO_AUTH_TOKEN",
      "TWILIO_PHONE_NUMBER",
    ]) {
      expect(migration).toContain(`process.env["${variable}"]`);
      expect(page).toContain(`\`${variable}\``);
    }

    // The old wording, from before the chart and Compose passed the account on.
    expect(page).not.toContain(
      "the Helm chart has no Twilio credential values",
    );
    expect(page).toContain(
      "changing those variables does not update an existing installation's credentials. The `GLOBAL_TWILIO_` variables below do.",
    );
  });

  /*
   * #7515: the installation-wide account from environment variables. The
   * page's table is the server's list of them, each set by the chart from
   * the Helm value its row names, passed on by Docker Compose and listed in
   * config.env, and every rule the page states is one the chart or the
   * server keeps.
   */
  describe("the installation-wide account from environment variables", () => {
    const section: string = sectionOf(
      page,
      "### Set the installation-wide account from environment variables",
    );
    const rows: Array<Array<string>> = tableRows(section).slice(1);

    it("the intro links to the section", () => {
      expect(page.split("\n")[2]).toContain(
        "[Set the installation-wide account from environment variables](#set-the-installation-wide-account-from-environment-variables)",
      );
    });

    /*
     * The account's, in their order, then the call voice's of its own
     * (#11064), then the switch's that lets projects choose theirs (#11462).
     */
    it("lists every variable the server reads, in its order, and no other", () => {
      expect(
        rows.map((row: Array<string>): string => {
          return unwrap(row[0] as string);
        }),
      ).toEqual([
        ...SERVER_TWILIO_ENVIRONMENT_VARIABLES,
        SERVER_TWILIO_CALL_VOICE_VARIABLE,
        SERVER_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE_VARIABLE,
      ]);
    });

    it("each variable is set by the chart from the Helm value its row names, which ships empty", () => {
      const values: unknown = yamlOf("chartValues")["twilio"];

      for (const row of rows) {
        const variable: string = unwrap(row[0] as string);
        const helmValue: string = inlineCodes(row[1] as string)[0] as string;
        const key: string = helmValue.replace(/^twilio\./, "");

        expect({
          variable,
          helmValue,
          setByChart: chartEnvBlock(variable).includes(`$twilio.${key}`),
          shipsEmpty: valueAt(values, key) === null,
        }).toEqual({ variable, helmValue, setByChart: true, shipsEmpty: true });
      }

      // The token from a Secret instead, under the key the values name.
      const token: Array<string> = rowOf(
        section,
        `\`${ServerTwilioEnvironmentVariable.AuthToken}\``,
      );

      expect(inlineCodes(token[1] as string)).toEqual([
        "twilio.authToken",
        "twilio.existingSecret.name",
      ]);
      expect(valueAt(values, "existingSecret.authTokenKey")).toBe("authToken");
      expect(
        chartEnvBlock(ServerTwilioEnvironmentVariable.AuthToken),
      ).toContain("secretKeyRef:");
      expect(readSource("chartHelpers")).toContain(
        "{{- $existing := $twilio.existingSecret | default dict }}",
      );
    });

    it("Docker Compose passes every one on, defaulted, and config.env lists each empty", () => {
      const compose: string = readSource("baseCompose");
      const settings: Map<string, string> = configExample();

      for (const variable of [
        ...SERVER_TWILIO_ENVIRONMENT_VARIABLES,
        SERVER_TWILIO_CALL_VOICE_VARIABLE,
        SERVER_TWILIO_LET_PROJECTS_CHOOSE_CALL_VOICE_VARIABLE,
      ]) {
        expect({
          variable,
          passedOn: compose.includes(`  ${variable}: \${${variable}:-}\n`),
          setting: settings.get(variable),
        }).toEqual({ variable, passedOn: true, setting: "" });
      }

      expect(section).toContain(
        "set the `GLOBAL_TWILIO_` settings in `config.env`, then run `npm run start` to recreate the containers.",
      );
    });

    it("names the uses the server reads, as the chart's schema allows them", () => {
      const uses: Array<string> = Object.values(SERVER_TWILIO_USED_FOR_VALUES);
      const schema: unknown = JSON.parse(
        fs.readFileSync(
          path.join(REPO_DIR, CHART, "values.schema.json"),
          "utf8",
        ),
      );

      expect(
        inlineCodes(
          rowOf(
            section,
            `\`${ServerTwilioEnvironmentVariable.UsedFor}\``,
          )[2] as string,
        ),
      ).toEqual(uses);
      expect(
        valueAt(schema, "properties.twilio.properties.usedFor.enum"),
      ).toEqual([null, "", ...uses]);

      for (const use of uses) {
        expect({
          use,
          read: ServerTwilioEnvironment.readUse(use) !== null,
        }).toEqual({ use, read: true });
      }

      // Empty is calls and SMS, as the row says.
      expect(ServerTwilioEnvironment.readUse("")).toBe(
        TwilioConfigUse.CallsAndSms,
      );
      expect(
        rowOf(section, `\`${ServerTwilioEnvironmentVariable.UsedFor}\``)[2],
      ).toContain("`calls-and-sms` (also when empty)");
    });

    it("the refusals it names are the chart's", () => {
      const helpers: string = readSource("chartHelpers");

      expect(section).toContain(
        "The chart also refuses other `twilio` values without `twilio.accountSid` (all but `twilio.callVoice` and `twilio.letProjectsChooseCallVoice`, which apply whoever sets the account), an Account SID without an auth token, an auth token given both in `twilio.authToken` and in a Secret, a `twilio.callVoice` that is not one of the voices, and a `twilio.letProjectsChooseCallVoice` that is not `true` or `false`.",
      );
      /*
       * Neither the voice (#11064) nor the switch (#11462) is counted among
       * the values nothing reads...
       */
      expect(helpers).toContain(
        '{{- range $key := list "authToken" "usedFor" "primaryPhoneNumber" "secondaryPhoneNumbers" "smsPhoneNumbers" }}',
      );
      // ...and the schema takes only true, false or nothing for the switch.
      expect(
        valueAt(
          JSON.parse(
            fs.readFileSync(
              path.join(REPO_DIR, CHART, "values.schema.json"),
              "utf8",
            ),
          ),
          "properties.twilio.properties.letProjectsChooseCallVoice.enum",
        ),
      ).toEqual([null, "", true, false, "true", "false"]);
      // ...and the schema takes only OneUptime's voices.
      expect(
        valueAt(
          JSON.parse(
            fs.readFileSync(
              path.join(REPO_DIR, CHART, "values.schema.json"),
              "utf8",
            ),
          ),
          "properties.twilio.properties.callVoice.enum",
        ),
      ).toEqual([null, "", ...CALL_VOICE_VALUES]);

      for (const refusal of [
        "twilio.accountSid is empty, so OneUptime reads none of the other twilio values",
        "twilio.accountSid is set, but twilio.authToken and twilio.existingSecret.name are empty",
        "twilio.authToken and twilio.existingSecret.name are both set.",
      ]) {
        expect(helpers).toContain(refusal);
      }

      // A phone number YAML reads as a number is refused by the schema's string type.
      expect(section).toContain(
        "unquoted, `+14155550100` is a number, which the chart refuses",
      );
      expect(readSource("chartValues")).toContain(
        "pass it with --set-string, not --set",
      );
    });

    it("the account SID is the switch, and an account with a problem sends nothing", () => {
      const sid: string = ServerTwilioEnvironmentVariable.AccountSid;
      const authToken: string = "twilio-auth-token-sentinel";
      const usable: Record<string, string> = {
        [sid]: "AC00000000000000000000000000000001",
        [ServerTwilioEnvironmentVariable.AuthToken]: authToken,
        [ServerTwilioEnvironmentVariable.PrimaryPhoneNumber]: "+14155550100",
      };

      expect(section).toContain(
        "Once `GLOBAL_TWILIO_ACCOUNT_SID` is set, the account is the one the variables describe.",
      );
      expect(ServerTwilioEnvironment.read({}).isSet).toBe(false);
      expect(
        ServerTwilioEnvironment.isUsable(ServerTwilioEnvironment.read(usable)),
      ).toBe(true);

      /*
       * The page's examples of a wrong value are ones the server refuses. A
       * number without its country code is not one of them: Phone takes
       * 4155550100, so the page must not say it stops the account.
       */
      expect(section).toContain(
        "such as a phone number OneUptime cannot read or a missing auth token, the account sends no SMS and makes no calls until it is fixed",
      );
      expect(section).not.toContain("without its country code");
      expect(
        ServerTwilioEnvironment.isUsable(
          ServerTwilioEnvironment.read({
            ...usable,
            [ServerTwilioEnvironmentVariable.PrimaryPhoneNumber]:
              "+1 415 555 CALL",
          }),
        ),
      ).toBe(false);
      expect(
        ServerTwilioEnvironment.isUsable(
          ServerTwilioEnvironment.read({
            ...usable,
            [ServerTwilioEnvironmentVariable.AuthToken]: "",
          }),
        ),
      ).toBe(false);

      // Never the token: the answer the Admin Dashboard reads has none.
      expect(section).toContain("The auth token is never shown.");
      expect(
        JSON.stringify(
          ServerTwilioEnvironment.toAnswer(
            ServerTwilioEnvironment.read(usable),
          ),
        ),
      ).not.toContain(authToken);
    });

    it("no server code reads the variables but through the one reader", () => {
      // process.env["GLOBAL_TWILIO_..."] or process.env.GLOBAL_TWILIO_...
      const DIRECT_READ: RegExp =
        /process\.env\[\s*["'`]GLOBAL_TWILIO_|process\.env\.GLOBAL_TWILIO_/;
      const readers: Array<string> = [
        ...serverSourcesUnder("packages/App"),
        ...serverSourcesUnder(COMMON_SERVER),
      ].filter((file: string): boolean => {
        return DIRECT_READ.test(
          fs.readFileSync(path.join(REPO_DIR, file), "utf8"),
        );
      });

      expect(readers).toEqual([]);
    });
  });

  it("each callback path is the notification server's route, behind the ingress's /notification prefix", () => {
    const index: string = readSource("notificationIndex");
    const incoming: string = readSource("incomingCallApi");
    const paths: Array<string> = tableRows(
      sectionOf(page, "## 3. Configure network access"),
    )
      .filter((row: Array<string>): boolean => {
        return row[0] === "POST";
      })
      .map((row: Array<string>): string => {
        return unwrap(row[1] as string);
      });

    expect(paths).toEqual([
      "/notification/sms/status-callback/:smsLogId/:token",
      "/notification/call/status-callback/:callLogId/:token",
      // Who answered an on-call call, a person or voicemail (#6594).
      "/notification/call/amd-callback/:callLogId/:token",
      "/api/user-notification-log-timeline/call/gather-input/:itemId?token=...",
      "/notification/incoming-call/voice",
      "/notification/incoming-call/dial-status/:callLogId/:callLogItemId",
    ]);
    expect(index).toContain('const APP_NAME: string = "api/notification";');
    expect(index).toContain('app.use([`/${APP_NAME}/sms`, "/sms"], SmsAPI);');
    expect(index).toContain(
      'app.use([`/${APP_NAME}/call`, "/call"], CallAPI);',
    );
    expect(index).toContain(
      'app.use([`/${APP_NAME}/incoming-call`, "/incoming-call"], IncomingCallAPI);',
    );
    expect(
      registersRoute(
        readSource("smsApi"),
        "post",
        "/status-callback/:smsLogId/:token",
      ),
    ).toBe(true);
    expect(
      registersRoute(
        readSource("callApi"),
        "post",
        "/status-callback/:callLogId/:token",
      ),
    ).toBe(true);
    expect(
      registersRoute(
        readSource("callApi"),
        "post",
        "/amd-callback/:callLogId/:token",
      ),
    ).toBe(true);
    expect(registersRoute(incoming, "post", "/voice")).toBe(true);
    expect(
      registersRoute(
        incoming,
        "post",
        "/dial-status/:callLogId/:callLogItemId",
      ),
    ).toBe(true);
    expect(readSource("ingressConfig")).toContain(
      "rewrite ^/notification(.*)$ /api/notification$1 break;",
    );
    expect(page).toContain(
      "Forward them through OneUptime's Nginx gateway, which maps the external `/notification` prefix to the application.",
    );
  });

  it("the keypad route keeps /api, under the call timeline's API path, and checks its signed token", () => {
    const timeline: string = readSource("callTimelineApi");

    expect(readSource("callTimelineModel")).toContain(
      '@CrudApiEndpoint(new Route("/user-notification-log-timeline"))',
    );
    expect(timeline).toContain("/call/gather-input/:itemId`");
    expect(timeline).toContain(
      "NotificationMiddleware.isValidCallNotificationRequest",
    );
    expect(page).toContain("Keep `/api` on the keypad route.");
    expect(page).toContain(
      "and keypad acknowledgement the signed token in its query",
    );
  });

  it("the SMS delivery, call outcome and voicemail callbacks check their URL token and Twilio's signature, as the page says (#6594, #9979)", () => {
    const smsApi: string = readSource("smsApi");
    const callApi: string = readSource("callApi");
    const signature: string = readSource("twilioWebhookSignature");

    expect(smsApi).toContain(
      "isStatusCallbackTokenValid(token, smsLog.statusCallbackToken)",
    );
    expect(callApi).toContain(
      "isStatusCallbackTokenValid(token, callLog.statusCallbackToken)",
    );
    // The SMS's status callback, and the call's status and voicemail callbacks.
    expect(smsApi.split("await findTwilioAccountThatSigned({").length - 1).toBe(
      1,
    );
    expect(
      callApi.split("await findTwilioAccountThatSigned({").length - 1,
    ).toBe(2);
    expect(signature).toContain(
      'export const TWILIO_SIGNATURE_HEADER: string = "x-twilio-signature";',
    );
    expect(signature).toContain(
      "return validateRequest(data.authToken, signature, url, parameters);",
    );
    expect(page).toContain(
      "The SMS delivery, call outcome and voicemail callbacks also check the token in their URL",
    );
    expect(page).toContain(
      "| POST | `/notification/call/amd-callback/:callLogId/:token` | Whether a person or voicemail answered an on-call call |",
    );
  });

  it("every callback in the table checks Twilio's signature, with the account that sent the SMS or placed the call (#9979)", () => {
    /*
     * The incoming-call handlers, with the config of the number called: each
     * reads the request's signature, Twilio's header first, and has that
     * config's provider check it (#13346).
     */
    const incoming: string = readSource("incomingCallApi");

    expect(
      blockFrom(incoming, "function extractWebhookSignature(", "\n}\n"),
    ).toContain('(req.headers["x-twilio-signature"] as string) ||');
    expect(
      (incoming.match(/[=] extractWebhookSignature\(req\);/g) || []).length,
    ).toBeGreaterThanOrEqual(2);
    expect(
      (incoming.match(/!provider\.validateWebhookSignature\(/g) || []).length,
    ).toBeGreaterThanOrEqual(2);
    // The keypad route, with the account that placed the call.
    expect(readSource("callTimelineApi")).toContain(
      "await findTwilioAccountThatSigned({",
    );
    // The project's own Twilio configs and the server's own account.
    const signature: string = readSource("twilioWebhookSignature");
    expect(signature).toContain("ProjectCallSMSConfigService.findBy({");
    expect(signature).toContain("toServerTwilioConfig(globalConfig)");

    expect(page).toContain(
      "Every callback in the table checks Twilio's signature, made with the auth token of the Twilio account that sent the SMS or placed the call: the project's Twilio configuration or the installation-wide account.",
    );
    expect(page).toContain("`X-Twilio-Signature` header through proxies");
  });

  it("a callback whose signature does not match is refused with a 403, changes nothing, and is logged as the page quotes it (#9979, #12762)", () => {
    const signature: string = readSource("twilioWebhookSignature");
    const refusalLog: string = readSource("twilioCallbackRefusalLog");

    for (const source of [
      readSource("smsApi"),
      readSource("callApi"),
      readSource("callTimelineApi"),
    ]) {
      // Refused before anything is written: right after the check.
      expect(source).toMatch(
        /if \(!signed\.account\) \{\s*TwilioCallbackRefusalLog\.record\(\{\s*kind: TwilioCallbackKind\.\w+,[\s\S]*?\}\);\s*res\.status\(403\)\.send\("Forbidden"\);\s*return;\s*\}/,
      );
    }

    expect(signature).toContain(
      'export const TWILIO_CALLBACK_REFUSED: string = "Twilio callback refused";',
    );
    // The line starts with it, is said at every LOG_LEVEL but OFF, and once a minute a kind.
    expect(refusalLog).toContain("getTwilioCallbackRefusedMessage({");
    expect(refusalLog).toContain("logger.warn(line, OPERATOR_NOTICE);");
    expect(refusalLog).toContain(
      "export const TWILIO_CALLBACK_REFUSAL_LOG_INTERVAL_MS: number = 60 * 1000;",
    );
    expect(page).toContain(
      "A callback whose signature does not match is refused with a 403 and changes nothing.",
    );
    expect(page).toContain(
      "the server's log has a line whose message starts with `Twilio callback refused` and says why, without the tokens or the auth token, at every log level unless logging is turned off. Each kind of callback gets at most one such line a minute, with how many of that kind were refused",
    );
    expect(page).toContain(
      "A 403 means OneUptime refused the callback: the server's log says why, in a line whose message starts with `Twilio callback refused`, at most once a minute for each kind of callback.",
    );
  });

  it("the signature is checked at the URL HOST and HTTP_PROTOCOL generate, and at the one the request's headers name, as the page says (#9979)", () => {
    const signature: string = readSource("twilioWebhookSignature");

    expect(signature).toContain('request.get?.("x-forwarded-proto")');
    expect(signature).toContain('request.get?.("x-forwarded-host")');
    expect(signature).toContain('request.get?.("host")');
    expect(signature).toContain("urls.push(`${HttpProtocol}${Host}${path}`);");
    expect(page).toContain(
      "OneUptime checks the signature against the URL that `HOST` and `HTTP_PROTOCOL` generate, and against the one that the request's `Host`, `X-Forwarded-Host` and `X-Forwarded-Proto` headers name",
    );
  });

  it("the Auth Token is read back by the roles the column names, and stored encrypted", () => {
    const row: Array<string> | undefined = tableRows(
      sectionOf(page, "## 2. Save the credentials in OneUptime"),
    ).find((cells: Array<string>): boolean => {
      return cells[0] === "Who can read its Auth Token";
    });
    const config: ProjectCallSMSConfig = new ProjectCallSMSConfig();
    const titleOf: (permission: Permission) => string = (
      permission: Permission,
    ): string => {
      return (
        PermissionHelper.getAllPermissionProps().find(
          (props: PermissionProps): boolean => {
            return props.permission === permission;
          },
        )?.title || permission
      );
    };
    const tokenReaders: Array<string> = (
      config.getColumnAccessControlFor("twilioAuthToken")?.read || []
    ).map(titleOf);

    expect(row).toBeDefined();
    // The roles the cell names are the column's read list, in its order.
    expect(boldSpans(row![1] as string)).toEqual(tokenReaders);
    expect(tokenReaders).toEqual([
      "Project Owner",
      "Project Admin",
      "Read Call and SMS",
    ]);
    expect(row![1]).toContain("the token is stored encrypted");
    expect(getTableColumns(config)["twilioAuthToken"]?.encrypted).toBe(true);

    // The rest of the configuration reads for every role that sees it.
    for (const column of [
      "name",
      "twilioAccountSID",
      "twilioPrimaryPhoneNumber",
      "twilioSecondaryPhoneNumbers",
      "twilioSmsPhoneNumbers",
      "isProjectDefault",
    ]) {
      expect({
        column,
        read: config.getColumnAccessControlFor(column)?.read,
      }).toEqual({ column, read: config.getReadPermissions() });
    }
    expect(row![1]).toContain(
      "Others who can see the configuration see the rest of it",
    );
  });

  it("the project form asks for the fields the steps name", () => {
    const table: string = readSource("callSmsConfigTable");

    for (const field of [
      "Twilio Account SID",
      "Twilio Auth Token",
      "Twilio Primary Phone Number",
      "Twilio Secondary Phone Numbers",
      "Twilio SMS Phone Numbers",
    ]) {
      expect({
        field,
        inForm: table.includes(`title: "${field}",`),
        onPage: page.includes(`**${field}**`),
      }).toEqual({ field, inForm: true, onPage: true });
    }
  });

  it("the installation-wide configuration is the Admin Dashboard's Call and SMS page", () => {
    const sections: Array<MenuSection> = jsxMenuSections(
      readSource("adminSettingsSideMenu"),
      adminText,
    );
    const callSms: string = readSource("adminCallSms");

    expect(menuSection(sections, "Notifications").items).toContain(
      "Call and SMS",
    );

    for (const field of [
      "twilioAccountSID",
      "twilioAuthToken",
      "twilioPrimaryPhoneNumber",
      "twilioSecondaryPhoneNumbers",
      "twilioSmsPhoneNumbers",
    ]) {
      expect(callSms).toContain(`${field}: true`);
    }

    expect(page).toContain("**Admin Dashboard > Settings > Call and SMS**");
  });

  /*
   * Separate numbers for calls and SMS: in some countries national numbers
   * are voice-only (Twilio lists Singapore's, for one), so a configuration -
   * a project's and the installation's - lists numbers for SMS. The
   * section's table and its sentences are held to the forms that draw the
   * fields and to the rule every sender picks a number by
   * (Types/CallAndSMS/TwilioPhoneNumbers). It explains the case without
   * naming a country, in every language: OneUptime is used worldwide, and
   * Twilio's guidelines say what each country allows.
   */
  describe("Separate numbers for calls and SMS", () => {
    const section: string = sectionOf(
      page,
      "### Separate numbers for calls and SMS",
    );
    const SG_NATIONAL: string = "+6561234567";
    const SG_MOBILE: string = "+6581234567";
    const UK_MOBILE: string = "+447700900123";

    function config(sms: Array<string>): TwilioConfig {
      const built: TwilioConfig = {
        accountSid: "AC00000000000000000000000000000001",
        authToken: "token",
        primaryPhoneNumber: new Phone(SG_NATIONAL),
        secondaryPhoneNumbers: [],
      };

      if (sms.length > 0) {
        built.smsPhoneNumbers = sms.map((number: string): Phone => {
          return new Phone(number);
        });
      }

      return built;
    }

    function from(
      twilioConfig: TwilioConfig,
      kind: TwilioMessageKind,
      to: string,
    ): string {
      return TwilioPhoneNumbers.pickSenderNumber({
        config: twilioConfig,
        kind: kind,
        to: to,
      }).toString();
    }

    it("its table names the three number fields, as the project form and the Admin form fold them", () => {
      const fields: Array<string> = tableRows(section)
        .slice(1)
        .map((cells: Array<string>): string => {
          return unwrap(cells[0] as string);
        });

      expect(fields).toEqual([
        "Twilio Primary Phone Number",
        "Twilio Secondary Phone Numbers",
        "Twilio SMS Phone Numbers",
      ]);

      const table: string = readSource("callSmsConfigTable");
      const admin: string = readSource("adminCallSms");

      /*
       * On a config used for calls and SMS, the SMS numbers are a folded,
       * one-line list on both forms. (Used for SMS only, they are the
       * numbers it needs: see "An account for SMS only, or calls only".)
       */
      for (const source of [table, admin]) {
        const fields: Array<string> = twilioFormFields(
          source,
          "twilioSmsPhoneNumbers",
          "Twilio SMS Phone Numbers",
        ).filter((field: string): boolean => {
          return isShownFor(field, TwilioConfigUse.CallsAndSms);
        });

        expect(fields).toHaveLength(1);

        const field: string = fields[0] as string;

        expect(field).toContain("FormFieldSchemaType.Text,");
        expect(field).toContain("collapsibleSection:");
        expect(field).toContain("required: false,");
      }

      expect(section).toContain("under **More fields**");
    });

    it("says when separate numbers are needed, and what to do, without naming a country", () => {
      expect(section).toContain(
        "in some countries no one number does both: national numbers can be voice-only, while SMS need a mobile number.",
      );
      expect(section).toContain(
        "If your number can only make calls, keep it as **Twilio Primary Phone Number** and enter a number that can send SMS, such as a mobile number, in **Twilio SMS Phone Numbers**.",
      );
      // The case the Notification service's refusal names, in the same words.
      expect(SMS_NUMBER_HINT).toContain("can only make calls");
      expect(SMS_NUMBER_HINT).toContain("a number that can send SMS");
    });

    it("says that some countries ask senders to register, without naming one", () => {
      expect(section).toContain(
        "Which numbers can send SMS, and whether a sender must be registered first, differs from country to country: where registration is required, an SMS from an unregistered number can be blocked or flagged as spam.",
      );
    });

    it("checks every docs language for the country's name in that language", () => {
      expect(Object.keys(SINGAPORE_BY_LANGUAGE).sort()).toEqual(
        [...DOCS_LANGUAGES].sort(),
      );
    });

    it.each(DOCS_LANGUAGES)(
      "names no one country's numbers or rules, in %s",
      (language: string) => {
        const translated: string = readPage(language, TWILIO);

        for (const word of [
          ...SINGAPORE_IN_EVERY_LANGUAGE,
          "SGNIC",
          "Likely-SCAM",
        ]) {
          expect({ language, word, named: translated.includes(word) }).toEqual({
            language,
            word,
            named: false,
          });
        }

        // No country's number ranges ("+65 3") anywhere on the page.
        expect({
          language,
          ranges: translated.match(COUNTRY_NUMBER_RANGE),
        }).toEqual({ language, ranges: null });

        // Twilio's guidelines for every country, not one country's page.
        expect({
          language,
          guidelines: twilioGuidelineLinks(translated).map(
            (url: URL): string => {
              return url.pathname;
            },
          ),
        }).toEqual({ language, guidelines: ["/en-us/guidelines/sms"] });
      },
    );

    it("the SMS row is the rule the senders pick by: the recipient's country, or else the first", () => {
      expect(rowOf(section, "**Twilio SMS Phone Numbers**")[1]).toBe(
        "Every SMS once listed: from the number in the recipient's country, or else from the first",
      );

      const listed: TwilioConfig = config([SG_MOBILE, UK_MOBILE]);

      expect(from(listed, TwilioMessageKind.SMS, "+447911123456")).toBe(
        UK_MOBILE,
      );
      expect(from(listed, TwilioMessageKind.SMS, "+33612345678")).toBe(
        SG_MOBILE,
      );
      // Calls keep the call numbers.
      expect(from(listed, TwilioMessageKind.Call, "+447911123456")).toBe(
        SG_NATIONAL,
      );
    });

    it("once listed, no SMS goes out from the other numbers; without any, SMS go out as calls do", () => {
      expect(section).toContain(
        "Once a configuration lists SMS numbers, no SMS goes out from its other numbers",
      );
      expect(rowOf(section, "**Twilio Primary Phone Number**")[1]).toBe(
        "Calls, and SMS while no SMS numbers are listed",
      );

      for (const recipient of ["+6590665484", "+447911123456"]) {
        expect(
          from(config([SG_MOBILE]), TwilioMessageKind.SMS, recipient),
        ).toBe(SG_MOBILE);
        expect(from(config([]), TwilioMessageKind.SMS, recipient)).toBe(
          SG_NATIONAL,
        );
      }

      expect(section).toContain(
        "A configuration without SMS numbers sends SMS from the same numbers as calls, as before.",
      );
    });

    it("error 21606 is the refusal the Notification service answers by naming the field", () => {
      expect(TWILIO_FROM_NUMBER_CANNOT_SEND_SMS_CODE).toBe(21606);
      expect(SMS_NUMBER_HINT).toContain("Twilio SMS Phone Numbers");
      expect(section).toContain(
        "If Twilio refuses an SMS with error 21606, the number cannot send SMS: add one that can to **Twilio SMS Phone Numbers**.",
      );
      expect(rowOf(page, "Twilio refuses SMS with error 21606")[1]).toContain(
        "Add one that can to **Twilio SMS Phone Numbers**",
      );
    });

    it("links Twilio's SMS guidelines, which cover every country, by their address", () => {
      const at: number = section.indexOf("](https://");

      expect(at).toBeGreaterThan(-1);

      const url: URL = new URL(section.slice(at + 2, section.indexOf(")", at)));

      expect(url.origin).toBe("https://www.twilio.com");
      expect(url.pathname).toBe("/en-us/guidelines/sms");
      expect(section).toContain("check [Twilio's SMS guidelines](");
      expect(section).toContain(") for each country you send to.");
    });
  });

  /*
   * An account for SMS only, or calls only: a customer's account sent only
   * SMS, and the form still made them type in a number to make calls from.
   * The form now asks first what the account sends
   * (Types/CallAndSMS/TwilioConfigUse), then only the numbers that choice
   * needs. The section's table is held to the forms' answers, to the rule
   * the server refuses a config by (TwilioConfigWrite), to the forms that
   * ask for the numbers and to the rule every sender sends by
   * (TwilioPhoneNumbers); its sentences to the code that does what they
   * say.
   */
  describe("An account for SMS only, or calls only", () => {
    const section: string = sectionOf(
      page,
      "### An account for SMS only, or calls only",
    );
    const rows: Array<Array<string>> = tableRows(section).slice(1);
    const table: string = readSource("callSmsConfigTable");
    const admin: string = readSource("adminCallSms");

    // The use a row of the table is about.
    function useOf(row: Array<string>): TwilioConfigUse {
      const choice: string = unwrap(row[0] as string);

      expect({ choice, isUse: TwilioConfigUses.isUse(choice) }).toEqual({
        choice,
        isUse: true,
      });

      return choice as TwilioConfigUse;
    }

    /*
     * Whether a config used for this, holding only this number field, is
     * one the server would save.
     */
    function isEnough(use: TwilioConfigUse, field: string): boolean {
      return (
        TwilioConfigWrite.getMissingNumberError({
          use: use,
          primaryPhoneNumber:
            field === PRIMARY_PHONE_NUMBER_TITLE ? "+15550000001" : undefined,
          smsPhoneNumbers:
            field === SMS_PHONE_NUMBERS_TITLE ? "+15550000002" : undefined,
        }) === null
      );
    }

    // A config used for this, with every number: what it sends is its use's doing.
    function configUsedFor(use: TwilioConfigUse): TwilioConfig {
      return {
        accountSid: "AC00000000000000000000000000000001",
        authToken: "token",
        use: use,
        primaryPhoneNumber: new Phone("+15550000001"),
        secondaryPhoneNumbers: [],
        smsPhoneNumbers: [new Phone("+15550000002")],
      };
    }

    it("its choices are the form's answers, in the form's order, on both forms", () => {
      const options: Array<TwilioConfigUseOption> = getTwilioConfigUseOptions();

      expect(rows.map(useOf)).toEqual([...TWILIO_CONFIG_USES]);
      expect(
        options.map((option: TwilioConfigUseOption): string => {
          return option.title;
        }),
      ).toEqual(rows.map(useOf));

      // The Admin Dashboard offers the same answers, in the same order.
      const radio: string = blockFrom(
        admin,
        'twilioUsedFor: true,\n            },\n            title: "Use This Account For",',
        "\n          },\n          {",
      );

      expect(
        [...radio.matchAll(/title: "([^"]+)",\n\s+description:/g)].map(
          (match: RegExpExecArray): string => {
            return match[1] as string;
          },
        ),
      ).toEqual(rows.map(useOf));
    });

    it("is asked first, in Use This Account For, on both forms", () => {
      expect(TwilioConfigUseCopy.fieldTitle).toBe("Use This Account For");
      expect(section).toContain(
        "Pick it in **Use This Account For**, and the form asks only for the numbers that choice needs:",
      );
      expect(page).toContain(
        "pick what the account sends in **Use This Account For**: **Calls and SMS**, **SMS only** or **Calls only**.",
      );

      // On the Dashboard, in the step before the Twilio account's.
      expect(
        blockFrom(
          table,
          "usedFor: true,\n            },\n            title: TwilioConfigUseCopy.fieldTitle,",
          "\n          },\n          {",
        ),
      ).toContain('stepId: "basic-info",');
      expect(table.indexOf('id: "basic-info"')).toBeLessThan(
        table.indexOf('id: "twilio-info"'),
      );

      // On the Admin Dashboard, before the account itself.
      expect(admin.indexOf("twilioUsedFor: true,")).toBeLessThan(
        admin.indexOf("twilioAccountSID: true,"),
      );
      expect(page).toContain(
        "**Admin Dashboard > Settings > Call and SMS**, pick what the account sends,",
      );
    });

    it("each choice needs the number the server refuses a config without, and both forms require it", () => {
      for (const row of rows) {
        const use: TwilioConfigUse = useOf(row);
        const needed: string = unwrap(row[1] as string);
        const other: string =
          needed === PRIMARY_PHONE_NUMBER_TITLE
            ? SMS_PHONE_NUMBERS_TITLE
            : PRIMARY_PHONE_NUMBER_TITLE;

        expect([PRIMARY_PHONE_NUMBER_TITLE, SMS_PHONE_NUMBERS_TITLE]).toContain(
          needed,
        );

        // The server saves a config with it, and refuses one with only the other.
        expect({ use, needed, enough: isEnough(use, needed) }).toEqual({
          use,
          needed,
          enough: true,
        });
        expect({ use, other, enough: isEnough(use, other) }).toEqual({
          use,
          other,
          enough: false,
        });

        // Each form asks for it, open and required, when the choice is picked.
        const column: Record<string, string> = {
          [PRIMARY_PHONE_NUMBER_TITLE]: "twilioPrimaryPhoneNumber",
          [SMS_PHONE_NUMBERS_TITLE]: "twilioSmsPhoneNumbers",
        };

        for (const [form, source] of [
          ["Dashboard", table],
          ["Admin Dashboard", admin],
        ] as Array<[string, string]>) {
          const asked: Array<string> = twilioFormFields(
            source,
            column[needed] as string,
            needed,
          ).filter((field: string): boolean => {
            return isShownFor(field, use);
          });

          expect({ form, use, needed, fields: asked.length }).toEqual({
            form,
            use,
            needed,
            fields: 1,
          });
          expect({
            form,
            use,
            needed,
            required: asked[0]!.includes("required: true,"),
            folded: asked[0]!.includes("collapsibleSection:"),
          }).toEqual({ form, use, needed, required: true, folded: false });

          // The other number, where the choice shows it at all, is optional.
          for (const field of twilioFormFields(
            source,
            column[other] as string,
            other,
          ).filter((otherField: string): boolean => {
            return isShownFor(otherField, use);
          })) {
            expect({
              form,
              use,
              other,
              optional: field.includes("required: false,"),
            }).toEqual({
              form,
              use,
              other,
              optional: true,
            });
          }
        }
      }
    });

    it("each choice never sends what the table says, as every sender decides", () => {
      for (const row of rows) {
        const use: TwilioConfigUse = useOf(row);
        const sendsSms: boolean = TwilioPhoneNumbers.canSend(
          configUsedFor(use),
          TwilioMessageKind.SMS,
        );
        const makesCalls: boolean = TwilioPhoneNumbers.canSend(
          configUsedFor(use),
          TwilioMessageKind.Call,
        );

        expect(sendsSms).toBe(TwilioConfigUses.sendsSms(use));
        expect(makesCalls).toBe(TwilioConfigUses.makesCalls(use));

        const never: string = !makesCalls
          ? "Calls"
          : !sendsSms
            ? "SMS"
            : "Nothing";

        expect({ use, never: row[2] }).toEqual({ use, never });
      }
    });

    /*
     * A project has a default for SMS and one for calls (#6574): a config
     * for SMS only and one for calls only are the default together, each
     * for what it sends, as the rule the server settles defaults by says.
     */
    it("a project has a default for SMS and one for calls, and the row menu sets each", () => {
      expect(section).toContain(
        "A project has a default for SMS and a default for calls, and a configuration is the default for what it sends.",
      );

      // A column for each, which the senders read for what they send.
      const columns: Record<string, unknown> = getTableColumns(
        new ProjectCallSMSConfig(),
      ) as Record<string, unknown>;

      for (const kind of [TwilioMessageKind.SMS, TwilioMessageKind.Call]) {
        const column: string = TwilioConfigDefaults.getDefaultColumn(kind);

        expect({ kind, column, defined: Boolean(columns[column]) }).toEqual({
          kind,
          column,
          defined: true,
        });
      }

      // The row menu's actions, in the words the section quotes.
      expect(TwilioConfigDefaultCopy.setSmsDefaultTitle).toBe(
        "Set as Project Default for SMS",
      );
      expect(TwilioConfigDefaultCopy.setCallsDefaultTitle).toBe(
        "Set as Project Default for Calls",
      );
      expect(table).toContain(
        "getSetDefaultAction(TwilioConfigDefaultCopy.setSmsDefaultTitle)",
      );
      expect(table).toContain(
        "getSetDefaultAction(TwilioConfigDefaultCopy.setCallsDefaultTitle)",
      );
      expect(section).toContain(
        "In a configuration's row menu, **Set as Project Default for SMS** or **Set as Project Default for Calls** makes it the default for what it sends and leaves the other default as it is, so an **SMS only** configuration and a **Calls only** configuration can both be the default.",
      );

      const only: (
        flags: Partial<TwilioConfigDefaultFlags>,
      ) => TwilioConfigDefaultFlags = (
        flags: Partial<TwilioConfigDefaultFlags>,
      ): TwilioConfigDefaultFlags => {
        return {
          isProjectDefault: false,
          isProjectDefaultForSms: false,
          isProjectDefaultForCalls: false,
          ...flags,
        };
      };

      // An SMS only config made the default leaves the calls where they are.
      const smsMadeDefault: Map<string, TwilioConfigDefaultFlags> =
        TwilioConfigDefaults.getProjectDefaults({
          configs: [
            {
              id: "calls",
              use: TwilioConfigUse.CallsOnly,
              isProjectDefault: true,
              isProjectDefaultForCalls: true,
            },
            { id: "sms", use: TwilioConfigUse.SmsOnly, isProjectDefault: true },
          ],
          madeDefaultIds: ["sms"],
        });

      expect(smsMadeDefault.get("calls")).toEqual(
        only({ isProjectDefault: true, isProjectDefaultForCalls: true }),
      );
      expect(smsMadeDefault.get("sms")).toEqual(
        only({ isProjectDefault: true, isProjectDefaultForSms: true }),
      );
      expect(getSetDefaultTitle({ usedFor: TwilioConfigUse.SmsOnly })).toBe(
        TwilioConfigDefaultCopy.setSmsDefaultTitle,
      );
      expect(getSetDefaultTitle({ usedFor: TwilioConfigUse.CallsOnly })).toBe(
        TwilioConfigDefaultCopy.setCallsDefaultTitle,
      );

      // One for calls and SMS takes both, from the two that had them.
      expect(section).toContain(
        "A configuration used for **Calls and SMS** takes both.",
      );

      const bothMadeDefault: Map<string, TwilioConfigDefaultFlags> =
        TwilioConfigDefaults.getProjectDefaults({
          configs: [
            {
              id: "calls",
              use: TwilioConfigUse.CallsOnly,
              isProjectDefault: true,
              isProjectDefaultForCalls: true,
            },
            {
              id: "sms",
              use: TwilioConfigUse.SmsOnly,
              isProjectDefault: true,
              isProjectDefaultForSms: true,
            },
            {
              id: "both",
              use: TwilioConfigUse.CallsAndSms,
              isProjectDefault: true,
            },
          ],
          madeDefaultIds: ["both"],
        });

      expect(bothMadeDefault.get("both")).toEqual(
        only({
          isProjectDefault: true,
          isProjectDefaultForSms: true,
          isProjectDefaultForCalls: true,
        }),
      );
      expect(bothMadeDefault.get("calls")).toEqual(only({}));
      expect(bothMadeDefault.get("sms")).toEqual(only({}));

      // The column that says what each is the default for, and the way out.
      expect(TwilioConfigDefaultCopy.stopDefaultTitle).toBe(
        "Stop Using as Project Default",
      );
      expect(table).toContain('title: "Project Default"');
      expect(table).toContain("getProjectDefaultPillText(item)");
      expect(table).toContain(
        "title: TwilioConfigDefaultCopy.stopDefaultTitle",
      );
      expect(section).toContain(
        "The **Project Default** column says what each configuration is the default for, and **Stop Using as Project Default** in the row menu ends that.",
      );
    });

    it("what no default sends goes as without a config, and the log says why and who can change that", () => {
      expect(section).toContain(
        "What no default sends goes as it would without a configuration: while the only default is used for **SMS only**, calls to the project's members go through the installation-wide configuration.",
      );

      /*
       * The Notification service passes over a config that does not send
       * the kind, and sends through the server's own account instead.
       */
      for (const [member, key] of [
        ["SMS", "notificationSmsService"],
        ["Call", "notificationCallService"],
      ] as Array<[string, string]>) {
        const sender: string = readSource(key).replace(/\s+/g, " ");

        expect({
          member,
          // The Twilio config handed over, or the project's Twilio provider's (#13346).
          takesHandedOver: sender.includes(
            "const resolvedCustomTwilioInput: TwilioConfig | undefined = options.customProviderConfig?.providerType === CallAndSmsProviderType.Twilio ? options.customProviderConfig.twilioConfig : options.customTwilioConfig;",
          ),
          passesOver: new RegExp(
            `TwilioPhoneNumbers\\.canSend\\(\\s*resolvedCustomTwilioInput,\\s*TwilioMessageKind\\.${member},\\s*\\)`,
          ).test(sender),
          fallsBack: sender.includes(
            `customTwilioConfig || (await getTwilioConfig(TwilioMessageKind.${member}))`,
          ),
        }).toEqual({
          member,
          takesHandedOver: true,
          passesOver: true,
          fallsBack: true,
        });
      }

      // When no account can send it, the log says the project's config is not used for it, and who can change that.
      expect(section).toContain(
        "If no configuration can send a message, the message's log says that the project's configuration is not used for it, and who can change that.",
      );

      const call: string = getNoTwilioAccountMessage(TwilioMessageKind.Call, {
        projectConfigUse: TwilioConfigUse.SmsOnly,
      });
      const sms: string = getNoTwilioAccountMessage(TwilioMessageKind.SMS, {
        projectConfigUse: TwilioConfigUse.CallsOnly,
      });

      // Only the project's default for the message was read (#6603).
      expect(call).toContain(
        "This project's default Twilio config is used for SMS only",
      );
      expect(sms).toContain(
        "This project's default Twilio config is used for calls only",
      );

      // A config for that kind only made the default for it, in the table's words - or this one used for both.
      expect(call).toContain(
        `make a config used for calls only the project default for calls (${TwilioConfigDefaultCopy.setCallsDefaultTitle} in its row's menu)`,
      );
      expect(sms).toContain(
        `make a config used for SMS only the project default for SMS (${TwilioConfigDefaultCopy.setSmsDefaultTitle} in its row's menu)`,
      );

      for (const message of [call, sms]) {
        expect(message).toContain("or use this config for calls and SMS");
      }
    });

    it("status pages list only the configs that send SMS, and each test is offered only for what a config sends", () => {
      const picker: string = blockFrom(
        readSource("statusPageSubscriberSettings"),
        "dropdownModal: {\n                type: ProjectCallSMSConfig,",
        "required: false,",
      );
      const listed: Array<TwilioConfigUse> = TWILIO_CONFIG_USES.filter(
        (use: TwilioConfigUse): boolean => {
          return picker.includes(`TwilioConfigUse.${useMemberName(use)},`);
        },
      );

      expect(picker).toContain("usedFor: new Includes([");
      expect(listed).toEqual(
        TWILIO_CONFIG_USES.filter((use: TwilioConfigUse): boolean => {
          return TwilioConfigUses.sendsSms(use);
        }),
      );
      expect(section).toContain(
        "Status pages offer only the configurations that send SMS",
      );

      // What a config is used for, and what its provider can send (#13346).
      expect(
        blockFrom(table, 'title: "Send Test SMS",', "onClick:").replace(
          /\s+/g,
          " ",
        ),
      ).toContain(
        "return ( TwilioConfigUses.sendsSms(item.usedFor) && CallAndSmsProviderTypes.supportsSms( CallAndSmsProviderTypes.toProviderType(item.providerType), ) );",
      );
      expect(
        blockFrom(table, 'title: "Send Test Call",', "onClick:").replace(
          /\s+/g,
          " ",
        ),
      ).toContain(
        "return ( TwilioConfigUses.makesCalls(item.usedFor) && CallAndSmsProviderTypes.supportsCall( CallAndSmsProviderTypes.toProviderType(item.providerType), ) );",
      );
      expect(section).toContain(
        "**Send Test SMS** and **Send Test Call** appear only for what a configuration sends.",
      );
    });

    it("every existing configuration is used for Calls and SMS, and the API's usedFor field takes the same rule", () => {
      const migrations: string = path.join(
        REPO_DIR,
        COMMON_SERVER,
        "Infrastructure/Postgres/SchemaMigrations",
      );
      const migration: string | undefined = fs
        .readdirSync(migrations)
        .find((file: string): boolean => {
          return file.endsWith("-AddTwilioConfigUsedFor.ts");
        });

      expect(migration).toBeDefined();

      const up: string = fs.readFileSync(
        path.join(migrations, migration as string),
        "utf8",
      );

      expect(DEFAULT_TWILIO_CONFIG_USE).toBe(TwilioConfigUse.CallsAndSms);

      for (const [tableName, column] of [
        ["ProjectCallSMSConfig", "usedFor"],
        ["GlobalConfig", "twilioUsedFor"],
      ] as Array<[string, string]>) {
        expect(up).toContain(
          `ALTER TABLE "${tableName}" ADD "${column}" character varying(100) NOT NULL DEFAULT '${DEFAULT_TWILIO_CONFIG_USE}'`,
        );
      }

      expect(section).toContain(
        "Every existing configuration is used for **Calls and SMS**, as before.",
      );

      // The API and Terraform write the column the form does.
      const usedFor:
        | { defaultValue?: unknown; required?: boolean }
        | undefined = getTableColumns(new ProjectCallSMSConfig())["usedFor"];

      expect(usedFor?.defaultValue).toBe(DEFAULT_TWILIO_CONFIG_USE);
      expect(usedFor?.required).toBe(true);
      expect(section).toContain(
        "Through the API and Terraform, the choice is the `usedFor` field, and a configuration without the numbers its choice needs is refused.",
      );
      expect(
        TwilioConfigWrite.getMissingNumberError({
          use: TwilioConfigUse.SmsOnly,
          primaryPhoneNumber: "+15550000001",
        }),
      ).toContain(SMS_PHONE_NUMBERS_TITLE);
    });

    it("the troubleshooting table sends the reader here when calls or SMS go through another account", () => {
      expect(
        rowOf(
          page,
          "Calls or SMS go through another account than the project's",
        )[1],
      ).toBe(
        "No configuration is the project default for them: the **Project Default** column says what each configuration is the default for. See [An account for SMS only, or calls only](#an-account-for-sms-only-or-calls-only).",
      );
    });
  });
});

describe("GitHub Integration, against the server and Code Repositories", () => {
  const page: string = english(GITHUB);
  const api: string = readSource("githubApi");

  it("the callback and the webhook are the server's routes", () => {
    expect(registersRoute(api, "get", "/github/auth/callback")).toBe(true);
    expect(registersRoute(api, "post", "/github/webhook")).toBe(true);
    expect(page).toContain(
      "`https://your-oneuptime-domain.com/api/github/auth/callback`",
    );
    expect(page).toContain(
      "`https://your-oneuptime-domain.com/api/github/webhook`",
    );
  });

  it("webhooks are checked against X-Hub-Signature-256, and refused while the secret is unset", () => {
    expect(api).toContain('"x-hub-signature-256"');
    expect(api).toContain('new BadDataException("Invalid webhook signature")');
    expect(readSource("githubUtil")).toMatch(
      /if \(!GitHubAppWebhookSecret\) \{[\s\S]*?return false;/,
    );
    expect(page).toContain(
      "`X-Hub-Signature-256`, `X-GitHub-Event`, and `X-GitHub-Delivery`",
    );
    expect(page).toContain(
      ':::details GitHub\'s Recent Deliveries show "Invalid webhook signature"',
    );
    expect(page).toContain(
      "Webhooks are refused while `GITHUB_APP_WEBHOOK_SECRET` is unset.",
    );
  });

  it("the events the page subscribes are the ones the webhook handler knows", () => {
    const known: Array<string> = [
      ...blockFrom(
        readSource("githubWebhookEvents"),
        "export enum GitHubWebhookEvent {",
        "}",
      ).matchAll(ENUM_MEMBER_VALUE),
    ]
      .map((match: RegExpExecArray): string => {
        return match[1] as string;
      })
      .sort();
    const interactive: Array<string> = tableRows(
      sectionOf(page, "### Subscribe to webhook events"),
    )
      .slice(1)
      .map((row: Array<string>): string => {
        return unwrap(row[0] as string);
      });

    expect(known).toEqual([
      "check_run",
      "check_suite",
      "deployment_status",
      "installation",
      "installation_repositories",
      "issue_comment",
      "issues",
      "pull_request",
      "pull_request_review",
      "pull_request_review_comment",
      "release",
      "workflow_run",
    ]);
    expect(interactive).toEqual([
      "Check run",
      "Check suite",
      "Deployment status",
      "Issue comment",
      "Issues",
      "Pull request",
      "Pull request review",
      "Pull request review comment",
      "Release",
      "Workflow run",
    ]);

    /*
     * Each event the page subscribes is one the handler acts on: a failed
     * CI check or workflow run of a fix pull request is repaired (#13283),
     * and a deployment that ends and a published release are recorded as
     * changes (#13306).
     */
    const memberOf: Map<string, string> = new Map<string, string>(
      [
        ...blockFrom(
          readSource("githubWebhookEvents"),
          "export enum GitHubWebhookEvent {",
          "}",
        ).matchAll(ENUM_MEMBER_AND_VALUE),
      ].map((match: RegExpExecArray): [string, string] => {
        return [match[2] as string, match[1] as string];
      }),
    );
    const acted: Array<string> = [
      ...blockFrom(
        readSource("githubWebhookHandler"),
        "public static isInteractiveEvent(",
        "\n  }\n",
      ).matchAll(NAMED_WEBHOOK_EVENT),
    ].map((match: RegExpExecArray): string => {
      return match[1] as string;
    });

    for (const event of interactive) {
      const value: string = event.toLowerCase().replace(SPACES, "_");

      expect(known).toContain(value);
      expect({
        event,
        acted: acted.includes(memberOf.get(value) as string),
      }).toEqual({ event, acted: true });
    }

    expect(page).toContain(
      "**Repository synchronisation** — `installation` and `installation_repositories`.",
    );
    expect(known).not.toContain("push");
    expect(page).toContain(
      "Other events, such as **Push**, are acknowledged and ignored",
    );
  });

  it("names the permission GitHub offers each event with, and asks for it only to read", () => {
    const section: string = sectionOf(page, "### Set the permissions");

    for (const [event, permission] of [
      ["Check suite", "Checks"],
      ["Check run", "Checks"],
      ["Workflow run", "Actions"],
      ["Deployment status", "Deployments"],
    ] as Array<[string, string]>) {
      expect(rowOf(page, `**${event}**`)[1]).toContain(
        `GitHub offers this event only to an app with the **${permission}** permission`,
      );
      expect(rowOf(section, permission)).toBeDefined();
    }

    // The CI repair and the deploys only read what these two give.
    expect(rowOf(section, "Actions")[1]).toBe("Read-only");
    expect(rowOf(section, "Deployments")[1]).toBe("Read-only");
  });

  it("the six variables are the server's, and the chart passes each through", () => {
    expect(
      expectEnvironmentTableHeld(GITHUB, "### Environment variables reference"),
    ).toBe(6);
    expect(page).toContain("All six are required.");
  });

  it("the private key is taken as a PEM, or as a PEM base64-encoded", () => {
    const decode: string = blockFrom(
      readSource("environmentConfig"),
      "const decodePrivateKey",
      "export const GitHubAppPrivateKey",
    );

    expect(decode).toContain('key.trim().startsWith("-----BEGIN")');
    expect(decode).toContain('Buffer.from(key, "base64")');
    expect(page).toContain(
      "| `GITHUB_APP_PRIVATE_KEY` | `gitHubApp.privateKey` | The private key: the PEM, or the PEM base64-encoded. |",
    );
    expect(page).toContain("base64 < private-key.pem | tr -d '\\n'");
  });

  it("the install link needs GITHUB_APP_NAME, and it and the mention handle use the slug GitHub reports, falling back to the name lower-cased and hyphenated", () => {
    const install: string = blockFrom(
      api,
      '"/github/install-url"',
      "router.post(",
    );
    const conversation: string = readSource("githubConversation");
    const appSlug: string = blockFrom(
      conversation,
      "public static async getAppSlug",
      "\n  }\n",
    );
    const slugify: string = blockFrom(
      conversation,
      "public static slugifyAppName",
      "\n  }\n",
    );

    expect(install).toContain("if (!GitHubAppName) {");
    expect(install).toContain("await GitHubConversation.getAppSlug()");
    expect(install).toContain("https://github.com/apps/${encodeURIComponent(");
    expect(appSlug).toContain('"https://api.github.com/app"');
    expect(appSlug).toContain(
      "return GitHubConversation.slugifyAppName(GitHubAppName);",
    );
    expect(slugify).toContain(".toLowerCase()");
    expect(slugify).toContain('.replace(/[^a-z0-9]+/g, "-")');
    expect(page).toContain(
      "The display name is fine, spaces and capitals included: the install link and the app's `@mention` handle use the slug GitHub reports for the app, and are built from this name (lower-cased, spaces as hyphens) only when OneUptime cannot ask GitHub.",
    );
  });

  it("Code shows Connect GitHub once the app is set up, and says so when it is not", () => {
    const repositories: string = readSource("gitHubConnect");

    expect(repositories).toContain(
      'translator.translateText("Connect GitHub")',
    );
    expect(repositories).toContain(
      '"GitHub App is not configured on this server"',
    );
    expect(readSource("connectCallbackMessage")).toContain(
      'translationKey("GitHub was not connected")',
    );
    expect(page).toContain(
      "**Code** shows **Connect GitHub** instead of **GitHub App is not configured on this server**.",
    );
    expect(page).toContain("**Code** says **GitHub was not connected**");
  });

  it("Code is in the Products menu", () => {
    expect(readSource("navBar")).toContain('props.moreMenuTitle || "Products"');
    expect(readSource("navigationItems")).toContain(
      'title: t("navbar.items.codeTitle", "Code"),',
    );
    expect(page).toContain("Navigate to **Products** > **Code**");
    expect(page).not.toContain("Code Repositories");
  });

  it("on OneUptime Cloud, adding a code repository needs the Growth plan", () => {
    expect(new CodeRepository().getCreateBillingPlan()).toBe(PlanType.Growth);
    expect(page).toContain(
      "On OneUptime Cloud, code repositories need the Growth plan or above.",
    );
  });
});
