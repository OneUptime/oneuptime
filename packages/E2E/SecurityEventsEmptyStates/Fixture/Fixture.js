/*
 * Offline fixture for the Security Events pages of a project that has not
 * sent or connected anything yet.
 *
 * The Security Events Layout (Page, breadcrumbs, side menu), the Security
 * Events page (SecurityEventsViewer inside TelemetryViewer), the
 * Connections page (SecurityEventConnectionsTable inside ModelTable) and the
 * Add connection form are the production components from this branch,
 * mounted under their real RouteMap patterns. Only the data boundary
 * (ModelAPI / AnalyticsModelAPI / API) and the signed-in user are replaced:
 * every table answers empty, so both pages show their empty state.
 *
 * Scenarios, parsed once per page load:
 *
 *   ?role=   owner (default) | viewer. A viewer holds Security Viewer only:
 *            it can read connections but not create them, so Add connection
 *            is disabled and says which permission is missing.
 *   ?theme=  dark adds html.dark (handled by server.js).
 *   ?latest= none (default) | pending | old. Once its time window comes
 *            back empty, the Security Events page looks up the project's
 *            newest event (one row, no time window) to tell "nothing ever
 *            arrived" from "nothing in this window".
 *            none: there is no event at all, so the page shows its empty
 *            state. pending: that lookup does not answer until the spec
 *            calls window.__securityEventsEmptyStatesFixture
 *            .resolveLatestEvent(). old: the newest event arrived at
 *            OLD_EVENT_TIME, outside the default one-day window.
 *   ?events= one: the window holds one event (EVENT), so a row opens its
 *            drawer, and the drawer's Connected tab reads what the event
 *            names in the rest of OneUptime (POST /security-case/connections),
 *            answered from Security Operations' records with the server's own
 *            matching rules (../../SecurityOperations/Fixture/ConnectionsFixture.js),
 *            and where what it names appears in the logs and traces (POST
 *            /security-case/connections/telemetry, TelemetryMentionsFixture.js).
 *   ?logs=   off (default) | on | found | check-failed | fail. on: the
 *            project's Your logs is on, last checked two minutes before the
 *            pinned clock, nothing found yet (LOGS_ON_SOURCE). found: on,
 *            and its kinds in every state of health (LOGS_FOUND_SOURCE):
 *            Windows events and CEF found by the last check, SSH sign-ins,
 *            AWS CloudTrail and Azure found before, the rest never.
 *            check-failed: on, and that last check failed
 *            (LOGS_CHECK_FAILED_ERROR). fail: reading it fails (a 500), on
 *            the Events page and on Connections alike.
 *   ?tools=  rows: three security tools in Your security tools (TOOLS):
 *            one polling well, one whose last poll failed, one turned off -
 *            the table at its widest, for how it fits its card. states:
 *            those three and seven more (TOOLS_IN_OTHER_STATES), a row in
 *            each state Health can say, for each state's pill.
 *   ?lang=   de, ru, hi, ar or fa: the Dashboard's German, Russian, Hindi,
 *            Arabic or Persian locale, loaded and switched to, dates and
 *            times with it, for the pages whose words run longer than the
 *            English (#6891) - Arabic and Persian laid out right to left,
 *            as production's followLanguageForPage sets <html dir>.
 *   ?cloud=  none (default) | connected. How many cloud accounts the
 *            project has connected under Cloud (CloudConnection), which
 *            Your OneUptime data's Cloud audit logs read: none, so its row
 *            says so and links to Connect a Cloud Account, or one.
 *   ?cloudaudit= off (default) | on | found | check-failed: Your OneUptime
 *            data's Cloud audit logs (CLOUD_AUDIT_*): on and not read yet,
 *            read with security events found, or its last read failed.
 *   ?aws=    key (default) | server | no-identity: what an AWS Security Hub
 *            connection may sign in with (#14913), which its form asks (GET
 *            /security-event-connection/aws-role-setup). key: an access key
 *            alone, as on OneUptime Cloud. server: the server's own AWS
 *            identity too, which the server's operator allowed. no-identity:
 *            that, on a server that has no AWS identity. Its test of a role
 *            (POST /security-event-connection/test) says that the role's
 *            trust policy let OneUptime in to nothing.
 *
 * Your logs' Open cases from and the Cloud audit logs switch save through
 * ModelAPI.updateById (and create, for a kind turned on the first time):
 * each write is recorded on `updates` / `creates` and applied to the record,
 * so the card reads it back. ?save=fail refuses every update with the
 * server's reason (SAVE_REFUSED_MESSAGE).
 *
 * The side menu counts the open cases and the playbook runs waiting for
 * approval beside Cases and Playbook Runs; both answer 0.
 *
 * Connections' More settings (Trusted Proxies, Trusted Automatically, Access
 * Logs) read the project by its id, and what is trusted without being listed
 * (POST /security-trusted-proxies/automatic): a new project's settings, and
 * nothing trusted beyond the private addresses.
 *
 * Check a log line has the server read a pasted line (POST
 * /security-log-lines/check, #11046): answered by the server's own reading
 * (checkSecurityLogLines) with those trusted proxies. The security tools'
 * and the SIEMs' tables ask which of their rows share a name (GET
 * /shared-names/<Table>, #11021), answered from the rows as the server
 * finds them (SuiteHelpers/SharedNameAnswers.js).
 *
 * Every read is recorded on window.__securityEventsEmptyStatesFixture:
 * listRequests (analytics lists carry analytics: true), countRequests,
 * itemRequests, aggregateRequests, apiRequests, creates, and unhandled:
 * anything the fixture does not model (a model table, an analytics query or
 * an API URL). The spec asserts `unhandled` is empty.
 */
import React from "react";
import { createRoot } from "react-dom/client";
import {
  BrowserRouter,
  Route,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import i18next from "i18next";
/*
 * English, the fallback, as the Dashboard ships it (#8645): what another
 * language's chunk leaves out because English reads the same.
 */
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { initReactI18next } from "react-i18next";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import { followLanguageForPage } from "Common/UI/Utils/PageLanguage";
import SecurityEventsLayout from "../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/Layout";
import SecurityEventsPage from "../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/Index";
import SecurityEventsConnectionsPage from "../../../App/FeatureSet/Dashboard/src/Pages/SecurityEvents/Connections";
import RouteMap, {
  SecurityEventsRoutePath,
} from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import CloudConnection from "Common/Models/DatabaseModels/CloudConnection";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import Project from "Common/Models/DatabaseModels/Project";
import SecurityCase from "Common/Models/DatabaseModels/SecurityCase";
import SecurityCasePriority from "Common/Models/DatabaseModels/SecurityCasePriority";
import SecurityCaseStatus from "Common/Models/DatabaseModels/SecurityCaseStatus";
import { SECURITY_CASE_PRIORITY_LEVEL_FLAGS } from "Common/Types/SecurityCase/SecurityCasePriorityLevel";
import { SECURITY_CASE_STAGE_FLAGS } from "Common/Types/SecurityCase/SecurityCaseStage";
import { DEFAULT_SECURITY_CASE_PRIORITIES } from "Common/Utils/SecurityCase/SecurityCasePriorities";
import { DEFAULT_SECURITY_CASE_STATUSES } from "Common/Utils/SecurityCase/SecurityCaseStatuses";
import SecurityEventConnection from "Common/Models/DatabaseModels/SecurityEventConnection";
import SecurityEventDestination from "Common/Models/DatabaseModels/SecurityEventDestination";
import SecurityHunt from "Common/Models/DatabaseModels/SecurityHunt";
import SecurityLogSource from "Common/Models/DatabaseModels/SecurityLogSource";
import SecurityTelemetrySource from "Common/Models/DatabaseModels/SecurityTelemetrySource";
import SecurityPlaybookRun from "Common/Models/DatabaseModels/SecurityPlaybookRun";
import Service from "Common/Models/DatabaseModels/Service";
import WorkspaceProjectAuthToken from "Common/Models/DatabaseModels/WorkspaceProjectAuthToken";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import {
  AWS_SECURITY_HUB_ROLE_SETUP_ROUTE,
  EXAMPLE_AWS_ACCOUNT,
} from "Common/Types/SecurityEvent/Connectors/AwsSecurityHubRoleSetup";
import {
  AUTOMATIC_TRUSTED_PROXIES_PATH,
  automaticTrustedProxiesToJSON,
  NO_AUTOMATIC_TRUSTED_PROXIES,
} from "Common/Types/SecurityEvent/AutomaticTrustedProxies";
import {
  MAX_CHECKED_TEXT_LENGTH,
  SECURITY_LOG_LINE_CHECK_PATH,
  securityLogLineCheckResultToJSON,
} from "Common/Types/SecurityEvent/SecurityLogLineCheck";
import { checkSecurityLogLines } from "Common/Utils/SecurityEvent/SecurityLogLineCheck";
import { NO_TRUSTED_PROXY_SOURCES } from "Common/Utils/SecurityEvent/TrustedProxySources";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import { answerSharedNames } from "../../SuiteHelpers/SharedNameAnswers";
import { createConnectionsFixture } from "../../SecurityOperations/Fixture/ConnectionsFixture.js";
import { createTelemetryMentionsFixture } from "../../SecurityOperations/Fixture/TelemetryMentionsFixture.js";
import { SECURITY_EVENT_CONNECTION_TEST_ROUTE } from "../../../App/FeatureSet/Dashboard/src/Components/SecurityEvents/SecurityEventConnectionDiagnosticsUtil";
import {
  ingestionBudgetStatus,
  isIngestionBudgetRead,
} from "../../SecurityOperations/Fixture/IngestionBudgetFixture.js";

const PROJECT_ID = "10000000-0000-4000-8000-000000000001";
const USER_ID = "80000000-0000-4000-8000-000000000001";

const params = new URLSearchParams(window.location.search);
const role = params.get("role") === "viewer" ? "viewer" : "owner";
const rolePermissions =
  role === "viewer" ? [Permission.SecurityViewer] : [Permission.ProjectOwner];
const latest = ["pending", "old"].includes(params.get("latest"))
  ? params.get("latest")
  : "none";
// ?latest=old: well before the spec's pinned clock (2026-09-22T12:00:00Z).
const OLD_EVENT_TIME = "2026-09-01T09:30:00.000Z";
// ?siem=rows: three SIEMs in the Send to your SIEM table.
const siem = params.get("siem") === "rows" ? "rows" : "none";
/*
 * ?tools=rows: three security tools in the Your security tools table;
 * ?tools=states: a row in each state Health can say.
 */
const tools = ["rows", "states"].includes(params.get("tools"))
  ? params.get("tools")
  : "none";
/*
 * ?lang=: the Dashboard's German, Russian, Hindi, Arabic or Persian locale,
 * loaded and switched to. Each loads only when ?lang= names it - a locale is some four
 * megabytes of JSON, which every page the suite opens would parse if it were
 * bundled into the entry - and by one static import per language, so the
 * value only ever chooses among these.
 */
function loadLocale(language) {
  switch (language) {
    case "de":
      return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
    case "hi":
      return import("../../../App/FeatureSet/Dashboard/src/Locales/hi.json");
    case "ru":
      return import("../../../App/FeatureSet/Dashboard/src/Locales/ru.json");
    case "ar":
      return import("../../../App/FeatureSet/Dashboard/src/Locales/ar.json");
    case "fa":
      return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
    default:
      return null;
  }
}
const LANGUAGES = ["de", "hi", "ru", "ar", "fa"];
const language = LANGUAGES.includes(params.get("lang"))
  ? params.get("lang")
  : "en";
// ?events=one: one event in the window, and its drawer's Connected tab.
const events = params.get("events") === "one" ? "one" : "none";
/*
 * ?logs=on: Your logs is on already; ?logs=found: on, with its kinds found
 * now, before and never; ?logs=check-failed: on, its last check failed;
 * ?logs=fail: it cannot be read.
 */
const logs = ["on", "found", "check-failed", "fail"].includes(
  params.get("logs"),
)
  ? params.get("logs")
  : "off";
// ?cloud=connected: one cloud account connected under Cloud; none otherwise.
const cloud = params.get("cloud") === "connected" ? "connected" : "none";
/*
 * ?cloudaudit=on: Your OneUptime data's Cloud audit logs are on and not read
 * yet; found: read two minutes ago, security events found; check-failed:
 * the last read failed.
 */
const cloudAudit = ["on", "found", "check-failed"].includes(
  params.get("cloudaudit"),
)
  ? params.get("cloudaudit")
  : "off";
/*
 * ?aws=server: connections may sign in to AWS as this server, which runs as
 * a role of account 210987654321; no-identity: they may, and it is no one in
 * AWS. The external id is the project's own either way.
 */
const aws = ["server", "no-identity"].includes(params.get("aws"))
  ? params.get("aws")
  : "key";
const AWS_EXTERNAL_ID = "oneuptime-4f1c8e2ab7d94c06a35e9d1f7b60c284";
const AWS_ROLE_SETUP = {
  isServerIdentityAllowed: aws !== "key",
  externalId: AWS_EXTERNAL_ID,
  ...(aws === "server"
    ? { trustedPrincipalArn: "arn:aws:iam::210987654321:root" }
    : {}),
};
// ?save=fail: the server refuses every update, with its reason.
const isSaveRefused = params.get("save") === "fail";
const SAVE_REFUSED_MESSAGE =
  "This change could not be saved. Please try again.";

/*
 * ?events=one's event, twenty minutes before the spec's pinned clock: a
 * detection naming a user by email, a host by name and an address, the
 * three kinds of value Connected Signals looks for.
 */
const NOW = new Date("2026-09-22T12:00:00.000Z");
const MINUTE = 60 * 1000;
const EVENT = {
  _id: "b0000000-0000-4000-8000-000000000001",
  projectId: PROJECT_ID,
  time: new Date(NOW.getTime() - 20 * MINUTE),
  eventUid: "defender-7f3a2c91",
  severityName: "High",
  severityId: 4,
  categoryName: "Findings",
  categoryUid: 2,
  className: "Detection Finding",
  classUid: 2004,
  activityName: "Create",
  statusName: "New",
  message: "Encoded PowerShell started by a web worker on web-03",
  vendorName: "Microsoft",
  productName: "Defender for Endpoint",
  ruleName: "Encoded PowerShell command line",
  principalUser: "k.morgan@acme-commerce.example",
  principalHost: "web-03",
  principalIp: "203.0.113.30",
  processName: "powershell.exe",
  processCommandLine: "powershell.exe -NoProfile -EncodedCommand SQBFAFgA",
  observables: [],
  attributes: {},
};

/*
 * What the event names among the project's hosts and members, the records
 * Security Operations' fixture lays out (web-03 and its staging namesake,
 * Kai Morgan), worked out with the server's own matching rules.
 */
const connections = createConnectionsFixture({
  now: NOW,
  uuid: (prefix, number) => {
    return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
  },
  MINUTE,
  scenario: null,
  findCase: () => {
    return null;
  },
});

// ...and where it appears in the logs and traces of the hour around it.
const telemetryMentions = createTelemetryMentionsFixture({
  now: NOW,
  uuid: (prefix, number) => {
    return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
  },
  scenario: null,
  findCase: () => {
    return null;
  },
  runnerHostId: connections.hosts[0].id,
});

/*
 * Sending, failing and not sent yet, by name: what each is sent reads under
 * its name, how sending goes in its status. Times are before the spec's
 * pinned clock (2026-09-22T12:00:00Z).
 */
const DESTINATIONS = [
  {
    _id: "a0000000-0000-4000-8000-000000000001",
    name: "Google SecOps production",
    provider: "google-secops",
    config: {},
    sendScope: "detections",
    isEnabled: true,
    lastAttemptAt: "2026-09-22T11:59:00.000Z",
    lastSentAt: "2026-09-22T11:59:00.000Z",
  },
  {
    _id: "a0000000-0000-4000-8000-000000000002",
    name: "SecOps EU - all events",
    provider: "google-secops",
    config: {},
    sendScope: "all-events",
    isEnabled: true,
    lastAttemptAt: "2026-09-22T11:58:00.000Z",
    lastSentAt: "2026-09-22T10:00:00.000Z",
    lastError:
      "The service account cannot import events into this Google SecOps instance (HTTP 403).",
  },
  {
    _id: "a0000000-0000-4000-8000-000000000003",
    name: "SecOps sandbox",
    provider: "google-secops",
    config: {},
    sendScope: "detections",
    isEnabled: true,
  },
];

/*
 * ?tools=rows: a tool polling well, one whose last poll failed (so its row
 * offers View Error) and one turned off, with every column filled - times
 * before the spec's pinned clock (2026-09-22T12:00:00Z).
 */
const pollResult = (data) => {
  return {
    type: "poll",
    provider: data.provider,
    status: data.status,
    startedAt: data.at,
    completedAt: data.at,
    durationMs: 1800,
    windowStart: new Date(
      new Date(data.at).getTime() - 5 * MINUTE,
    ).toISOString(),
    windowEnd: data.at,
    fetchedCount: data.fetched,
    ingestedCount: data.fetched,
    duplicateCount: 0,
    rejectedCount: 0,
    failedCount: 0,
    complete: true,
    requestCount: 1,
    warnings: [],
    samples: [],
    checks: [],
  };
};

const TOOLS = [
  {
    _id: "a1000000-0000-4000-8000-000000000001",
    name: "Okta production",
    provider: "okta",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-08-14T09:00:00.000Z",
    lastPolledAt: "2026-09-22T11:58:00.000Z",
    lastSuccessfulPollAt: "2026-09-22T11:58:00.000Z",
    lastEventIngestedAt: "2026-09-22T11:57:00.000Z",
    lastPollResult: pollResult({
      provider: "okta",
      status: "success",
      at: "2026-09-22T11:58:00.000Z",
      fetched: 214,
    }),
  },
  {
    _id: "a1000000-0000-4000-8000-000000000002",
    name: "Defender XDR - EU tenant",
    provider: "microsoft-defender-xdr",
    alertingOnly: true,
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-08-20T09:00:00.000Z",
    lastPolledAt: "2026-09-22T11:56:00.000Z",
    lastSuccessfulPollAt: "2026-09-20T16:05:00.000Z",
    lastEventIngestedAt: "2026-09-20T16:04:00.000Z",
    lastError:
      "The app registration cannot read alerts in this tenant (HTTP 403): grant it SecurityAlert.Read.All.",
    lastPollResult: pollResult({
      provider: "microsoft-defender-xdr",
      status: "failed",
      at: "2026-09-22T11:56:00.000Z",
      fetched: 0,
    }),
  },
  {
    _id: "a1000000-0000-4000-8000-000000000003",
    name: "Google SecOps detections",
    provider: "google-secops",
    isEnabled: false,
    pollIntervalInMinutes: 15,
    createdAt: "2026-07-02T09:00:00.000Z",
    lastPolledAt: "2026-09-12T08:15:00.000Z",
    lastSuccessfulPollAt: "2026-09-12T08:15:00.000Z",
    lastEventIngestedAt: "2026-09-11T22:40:00.000Z",
    lastPollResult: pollResult({
      provider: "google-secops",
      status: "success",
      at: "2026-09-12T08:15:00.000Z",
      fetched: 3,
    }),
  },
];

/*
 * ?tools=states: the three above, and a row in each other state Health can
 * say (connectorHealth), by the pinned clock: a partial import, polls that
 * succeed with nothing imported yet, a poll overdue, a backlog being caught
 * up, the first poll still to come, a poll that found nothing, and a poll
 * whose details were not kept.
 */
const TOOLS_IN_OTHER_STATES = [
  {
    _id: "a1000000-0000-4000-8000-000000000004",
    name: "Falcon - US-2",
    provider: "crowdstrike-falcon",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-08-21T09:00:00.000Z",
    lastPolledAt: "2026-09-22T11:58:00.000Z",
    lastSuccessfulPollAt: "2026-09-22T11:58:00.000Z",
    lastEventIngestedAt: "2026-09-22T11:57:00.000Z",
    lastPollResult: {
      ...pollResult({
        provider: "crowdstrike-falcon",
        status: "partial",
        at: "2026-09-22T11:58:00.000Z",
        fetched: 40,
      }),
      complete: false,
    },
  },
  {
    _id: "a1000000-0000-4000-8000-000000000005",
    name: "Sentinel - SOC workspace",
    provider: "microsoft-sentinel",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-09-21T09:00:00.000Z",
    lastPolledAt: "2026-09-22T11:58:00.000Z",
    lastSuccessfulPollAt: "2026-09-22T11:58:00.000Z",
    lastPollResult: pollResult({
      provider: "microsoft-sentinel",
      status: "success",
      at: "2026-09-22T11:58:00.000Z",
      fetched: 0,
    }),
  },
  {
    _id: "a1000000-0000-4000-8000-000000000006",
    name: "Splunk ES",
    provider: "splunk",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-08-02T09:00:00.000Z",
    lastPolledAt: "2026-09-22T10:30:00.000Z",
    lastSuccessfulPollAt: "2026-09-22T10:30:00.000Z",
    lastEventIngestedAt: "2026-09-22T10:29:00.000Z",
    lastPollResult: pollResult({
      provider: "splunk",
      status: "success",
      at: "2026-09-22T10:30:00.000Z",
      fetched: 12,
    }),
  },
  {
    _id: "a1000000-0000-4000-8000-000000000007",
    name: "Elastic Security",
    provider: "elastic-security",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-09-20T09:00:00.000Z",
    lastPolledAt: "2026-09-22T11:58:00.000Z",
    lastSuccessfulPollAt: "2026-09-22T11:58:00.000Z",
    lastEventIngestedAt: "2026-09-21T06:00:00.000Z",
    lastPollResult: {
      ...pollResult({
        provider: "elastic-security",
        status: "success",
        at: "2026-09-22T11:58:00.000Z",
        fetched: 10000,
      }),
      windowStart: "2026-09-21T05:00:00.000Z",
      windowEnd: "2026-09-21T06:00:00.000Z",
    },
  },
  {
    _id: "a1000000-0000-4000-8000-000000000008",
    name: "Entra ID sign-ins",
    provider: "microsoft-entra-id",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-09-22T11:59:00.000Z",
  },
  {
    _id: "a1000000-0000-4000-8000-000000000009",
    name: "Security Hub - us-east-1",
    provider: "aws-security-hub",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-08-30T09:00:00.000Z",
    lastPolledAt: "2026-09-22T11:58:00.000Z",
    lastSuccessfulPollAt: "2026-09-22T11:58:00.000Z",
    lastEventIngestedAt: "2026-09-19T14:10:00.000Z",
    lastPollResult: pollResult({
      provider: "aws-security-hub",
      status: "empty",
      at: "2026-09-22T11:58:00.000Z",
      fetched: 0,
    }),
  },
  {
    _id: "a1000000-0000-4000-8000-000000000010",
    name: "Workspace audit",
    provider: "google-workspace",
    isEnabled: true,
    pollIntervalInMinutes: 5,
    createdAt: "2026-08-12T09:00:00.000Z",
    lastPolledAt: "2026-09-22T11:58:00.000Z",
    lastSuccessfulPollAt: "2026-09-22T11:58:00.000Z",
    lastEventIngestedAt: "2026-09-22T11:50:00.000Z",
  },
];
const toolRows =
  tools === "states"
    ? [...TOOLS, ...TOOLS_IN_OTHER_STATES]
    : tools === "rows"
      ? TOOLS
      : [];

let releaseLatestEvent = () => {};
const latestEventReleased = new Promise((resolve) => {
  releaseLatestEvent = resolve;
});

const fixture = {
  role,
  latest,
  siem,
  tools,
  events,
  logs,
  cloud,
  cloudAudit,
  aws,
  listRequests: [],
  countRequests: [],
  itemRequests: [],
  aggregateRequests: [],
  apiRequests: [],
  creates: [],
  updates: [],
  unhandled: [],
  // ?latest=pending: answer the newest-event lookup now.
  resolveLatestEvent: () => {
    releaseLatestEvent();
  },
};
window.__securityEventsEmptyStatesFixture = fixture;

function serialize(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function tableName(modelType) {
  return new modelType().tableName;
}

/*
 * The project, with the settings Connections' More settings read of it
 * (#10416, #10546, #10548) as a new project has them: Trusted Proxies lists
 * none, its own load balancers are trusted (on unless turned off), and its
 * access logs are not read for X-Forwarded-For (off unless turned on).
 */
const project = Object.assign(new Project(), {
  _id: PROJECT_ID,
  name: "Acme Commerce",
  securityTrustedProxies: null,
  securityTrustOwnLoadBalancers: true,
  securityReadAccessLogForwardedFor: false,
});

/*
 * The tables the two pages read. Every one of them is empty: Connections
 * reads your logs' switch, the security tools and the SIEMs sent to, and
 * the side menu's Workspace section asks which chat workspaces the project
 * has connected - none, so it offers to connect one.
 */
const MODEL_TABLES = [
  tableName(SecurityEventConnection),
  tableName(SecurityLogSource),
  // The other signals Security watches: a new project's watches none yet.
  tableName(SecurityTelemetrySource),
  tableName(SecurityEventDestination),
  tableName(Service),
  tableName(WorkspaceProjectAuthToken),
  tableName(SecurityCasePriority),
  tableName(SecurityCaseStatus),
  // The Events toolbar's Hunts list: a new project has saved no hunt yet.
  tableName(SecurityHunt),
];

/*
 * The project's case priorities and statuses: a new project's, as every
 * project has them from its creation. The side menu's case counts read
 * which statuses count as open.
 */
const CASE_VALUES = {
  [tableName(SecurityCasePriority)]: DEFAULT_SECURITY_CASE_PRIORITIES.map(
    (value, index) => {
      return Object.assign(new SecurityCasePriority(), {
        _id: `2b000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
        name: value.name,
        color: value.color,
        order: value.order,
        isArchived: false,
        [SECURITY_CASE_PRIORITY_LEVEL_FLAGS[value.level]]: true,
      });
    },
  ),
  [tableName(SecurityCaseStatus)]: DEFAULT_SECURITY_CASE_STATUSES.map(
    (value, index) => {
      return Object.assign(new SecurityCaseStatus(), {
        _id: `2c000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
        name: value.name,
        color: value.color,
        order: value.order,
        isArchived: false,
        [SECURITY_CASE_STAGE_FLAGS[value.stage]]: true,
      });
    },
  ),
};
const ANALYTICS_TABLES = [tableName(SecurityEvent)];
// The side menu's badges: open cases, and runs waiting for approval.
const BADGE_TABLES = [tableName(SecurityCase), tableName(SecurityPlaybookRun)];

/*
 * ---------------------------------------------------------------------------
 * Identity and data-layer stubs
 * ---------------------------------------------------------------------------
 */
UserUtil.isMasterAdmin = () => {
  return false;
};
UserUtil.getUserId = () => {
  return new ObjectID(USER_ID);
};
UserUtil.getName = () => {
  return "Maya Chen";
};
UserUtil.getEmail = () => {
  return "maya.chen@acme-commerce.example";
};
PermissionUtil.getAllPermissions = () => {
  return [...rolePermissions];
};
ProjectUtil.getCurrentProjectId = () => {
  return new ObjectID(PROJECT_ID);
};
ProjectUtil.getCurrentProject = () => {
  return project;
};
ModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};
AnalyticsModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};

/*
 * One record is read by its id: the project, by Connections' More settings
 * - Trusted Proxies' list and the Trusted Automatically and Access Logs
 * switches, each card its own read.
 */
ModelAPI.getItem = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.itemRequests.push({
    modelName,
    id: String(options.id),
    select: serialize(options.select),
  });
  if (modelName === tableName(Project) && String(options.id) === PROJECT_ID) {
    return project;
  }
  fixture.unhandled.push({ kind: "getItem", modelName });
  return null;
};

/*
 * Your logs' record: none until the switch is first turned on, which
 * creates it (ModelAPI.create below); after that the card reads it back.
 * ?logs=on starts with it on: checked two minutes before the pinned clock,
 * nothing found in the logs yet.
 */
const LOGS_ON_SOURCE = {
  _id: "90000000-0000-4000-8000-000000000001",
  projectId: new ObjectID(PROJECT_ID),
  isEnabled: true,
  lastScannedAt: new Date(NOW.getTime() - 2 * MINUTE),
  // Open cases from: the column's default, as every new record has it.
  caseMinimumSeverity: "High",
};
/*
 * ?logs=found: what the scan keeps of each kind (SecurityLogScanResult):
 * the last check found 12 Windows events and 3 CEF records; SSH sign-ins
 * were last found three hours before, AWS CloudTrail two days and Azure
 * nine days before; the other kinds never.
 */
const minutesAgo = (minutes) => {
  return new Date(NOW.getTime() - minutes * MINUTE).toISOString();
};
const LOGS_FOUND_SOURCE = Object.assign({}, LOGS_ON_SOURCE, {
  lastEventFoundAt: new Date(NOW.getTime() - 2 * MINUTE),
  lastScanResult: {
    logsRead: 18234,
    eventsFound: 15,
    byFormat: { "windows-events": 12, cef: 3 },
    lastFoundAtByFormat: {
      "windows-events": minutesAgo(2),
      cef: minutesAgo(2),
      "ssh-sign-in": minutesAgo(3 * 60),
      "aws-cloudtrail": minutesAgo(2 * 24 * 60),
      "azure-activity": minutesAgo(9 * 24 * 60),
    },
  },
});
// What the last check said when it failed, as the scanner words it.
const LOGS_CHECK_FAILED_ERROR =
  "Could not read this project's logs: the query took longer than 30 seconds.";
const logSources =
  logs === "on"
    ? [LOGS_ON_SOURCE]
    : logs === "found"
      ? [LOGS_FOUND_SOURCE]
      : logs === "check-failed"
        ? [
            Object.assign({}, LOGS_ON_SOURCE, {
              lastError: LOGS_CHECK_FAILED_ERROR,
            }),
          ]
        : [];

/*
 * Your OneUptime data's records: none until a kind is first turned on
 * (ModelAPI.create below). ?cloudaudit= starts with Cloud audit logs on:
 * not read yet, read with 7 CloudTrail events found two minutes before the
 * pinned clock, or its last read failed (CLOUD_AUDIT_FAILED_ERROR).
 */
const CLOUD_AUDIT_FAILED_ERROR =
  "Could not store the audit records of this read: the database did not answer in time.";
const CLOUD_AUDIT_SOURCE = {
  _id: "91000000-0000-4000-8000-000000000001",
  projectId: new ObjectID(PROJECT_ID),
  kind: "cloud-audit",
  isEnabled: true,
};
const telemetrySources =
  cloudAudit === "on"
    ? [CLOUD_AUDIT_SOURCE]
    : cloudAudit === "found"
      ? [
          Object.assign({}, CLOUD_AUDIT_SOURCE, {
            lastScannedAt: new Date(NOW.getTime() - 2 * MINUTE),
            lastEventFoundAt: new Date(NOW.getTime() - 2 * MINUTE),
            lastScanResult: {
              recordsRead: 412,
              eventsFound: 7,
              bySignal: { "aws-cloudtrail": 7 },
            },
          }),
        ]
      : cloudAudit === "check-failed"
        ? [
            Object.assign({}, CLOUD_AUDIT_SOURCE, {
              lastScannedAt: new Date(NOW.getTime() - 2 * MINUTE),
              lastError: CLOUD_AUDIT_FAILED_ERROR,
            }),
          ]
        : [];

ModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);
  fixture.listRequests.push({
    modelName,
    query: serialize(options.query),
    skip,
    limit,
  });
  if (!MODEL_TABLES.includes(modelName)) {
    fixture.unhandled.push({ kind: "getList", modelName });
  }
  if (CASE_VALUES[modelName]) {
    return {
      data: CASE_VALUES[modelName].slice(skip, skip + limit),
      count: CASE_VALUES[modelName].length,
      skip,
      limit,
    };
  }
  if (modelName === tableName(SecurityLogSource)) {
    if (logs === "fail") {
      throw new HTTPErrorResponse(
        500,
        { message: "Your logs could not be read. Please try again." },
        {},
      );
    }
    return {
      data: logSources.map((record) => {
        return Object.assign(new SecurityLogSource(), record);
      }),
      count: logSources.length,
      skip,
      limit,
    };
  }
  if (modelName === tableName(SecurityTelemetrySource)) {
    return {
      data: telemetrySources.map((record) => {
        return Object.assign(new SecurityTelemetrySource(), record);
      }),
      count: telemetrySources.length,
      skip,
      limit,
    };
  }
  if (modelName === tableName(SecurityEventDestination) && siem === "rows") {
    return {
      data: DESTINATIONS.map((record) => {
        return Object.assign(new SecurityEventDestination(), record);
      }),
      count: DESTINATIONS.length,
      skip,
      limit,
    };
  }
  if (modelName === tableName(SecurityEventConnection) && tools !== "none") {
    return {
      data: toolRows.slice(skip, skip + limit).map((record) => {
        return Object.assign(new SecurityEventConnection(), record);
      }),
      count: toolRows.length,
      skip,
      limit,
    };
  }
  return { data: [], count: 0, skip, limit };
};

ModelAPI.getCount = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.countRequests.push({ modelName, query: serialize(options.query) });
  if (!MODEL_TABLES.includes(modelName)) {
    fixture.unhandled.push({ kind: "getCount", modelName });
  }
  if (modelName === tableName(SecurityEventDestination) && siem === "rows") {
    return DESTINATIONS.length;
  }
  if (modelName === tableName(SecurityEventConnection) && tools !== "none") {
    return toolRows.length;
  }
  return 0;
};

/*
 * The side menu's badge counts (CountModelSideMenuItem), and the cloud
 * accounts connected under Cloud, which Your OneUptime data's Cloud audit
 * logs read (?cloud=).
 */
ModelAPI.count = async (options) => {
  const modelName = tableName(options.modelType);
  if (modelName === tableName(CloudConnection)) {
    fixture.countRequests.push({ modelName, query: serialize(options.query) });
    return cloud === "connected" ? 1 : 0;
  }
  fixture.countRequests.push({
    modelName,
    badge: true,
    query: serialize(options.query),
  });
  if (!BADGE_TABLES.includes(modelName)) {
    fixture.unhandled.push({ kind: "count", modelName });
  }
  return 0;
};

ModelAPI.create = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.creates.push({ modelName, data: serialize(options.model) });
  if (modelName === tableName(SecurityLogSource)) {
    logSources.push({
      _id: "90000000-0000-4000-8000-000000000001",
      projectId: options.model.projectId,
      isEnabled: options.model.isEnabled === true,
      // The column's default, as the server stores a new record.
      caseMinimumSeverity: "High",
    });
    return new HTTPResponse(200, {}, {});
  }
  if (modelName === tableName(SecurityTelemetrySource)) {
    telemetrySources.push({
      _id:
        "91000000-0000-4000-8000-00000000000" + (telemetrySources.length + 2),
      projectId: options.model.projectId,
      kind: options.model.kind,
      isEnabled: options.model.isEnabled === true,
    });
    return new HTTPResponse(200, {}, {});
  }
  fixture.unhandled.push({ kind: "create", modelName });
  return { data: options.model, miscData: {} };
};

/*
 * Your logs' Open cases from and switch, and Your OneUptime data's
 * switches, once their record exists: recorded on `updates`, and applied
 * to the record so the card reads it back - or, with ?save=fail, refused
 * with the server's reason.
 */
ModelAPI.updateById = async (options) => {
  const modelName = tableName(options.modelType);
  const id = options.id?.toString();
  fixture.updates.push({ modelName, id, data: serialize(options.data) });
  const records =
    modelName === tableName(SecurityLogSource)
      ? logSources
      : modelName === tableName(SecurityTelemetrySource)
        ? telemetrySources
        : null;
  const record = (records || []).find((item) => {
    return String(item._id) === id;
  });
  if (!record) {
    fixture.unhandled.push({ kind: "updateById", modelName, id });
    return new HTTPResponse(200, {}, {});
  }
  if (isSaveRefused) {
    throw new HTTPErrorResponse(400, { message: SAVE_REFUSED_MESSAGE }, {});
  }
  Object.assign(record, options.data);
  return new HTTPResponse(200, {}, {});
};

AnalyticsModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);
  fixture.listRequests.push({
    modelName,
    analytics: true,
    query: serialize(options.query),
    skip,
    limit,
  });
  if (!ANALYTICS_TABLES.includes(modelName)) {
    fixture.unhandled.push({ kind: "analytics.getList", modelName });
  }
  // The newest-event lookup: one row, no time window (see ?latest=).
  const isLatestEventLookup =
    modelName === tableName(SecurityEvent) &&
    limit === 1 &&
    !(options.query && options.query.time);
  if (isLatestEventLookup && latest === "pending") {
    await latestEventReleased;
  }
  if (isLatestEventLookup && latest === "old") {
    return {
      data: [{ time: new Date(OLD_EVENT_TIME) }],
      count: 1,
      skip,
      limit,
    };
  }
  // ?events=one: the list's read of the window, on its first page.
  if (
    events === "one" &&
    modelName === tableName(SecurityEvent) &&
    options.query &&
    options.query.time &&
    skip === 0
  ) {
    return {
      data: [Object.assign(new SecurityEvent(), EVENT)],
      count: 1,
      skip,
      limit,
    };
  }
  return { data: [], count: 0, skip, limit };
};

AnalyticsModelAPI.count = async (modelType, query) => {
  const modelName = tableName(modelType);
  fixture.countRequests.push({
    modelName,
    analytics: true,
    query: serialize(query),
  });
  if (!ANALYTICS_TABLES.includes(modelName)) {
    fixture.unhandled.push({ kind: "analytics.count", modelName });
  }
  return 0;
};

AnalyticsModelAPI.aggregate = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.aggregateRequests.push({
    modelName,
    aggregateBy: serialize(options.aggregateBy),
  });
  if (!ANALYTICS_TABLES.includes(modelName)) {
    fixture.unhandled.push({ kind: "analytics.aggregate", modelName });
  }
  return { data: [] };
};

/*
 * A test of an AWS connection whose role does not let it in, in the server's
 * words (rust/crates/ou-domain-platform/src/security_connections/aws_sign_in.rs):
 * the step that failed, and what to change there.
 */
function awsRoleRefusedReport(config) {
  const isTheServer = config.authMethod === "server-identity";
  const refused = isTheServer
    ? "AWS did not let OneUptime sign in to the role."
    : `AWS did not let the access key sign in to the role: User: arn:aws:iam::${EXAMPLE_AWS_ACCOUNT}:user/oneuptime is not authorized to perform: sts:AssumeRole on resource: ${config.roleArn}`;
  const remediation = isTheServer
    ? `Check that the role exists and that its trust policy trusts this OneUptime with your project's external ID, ${AWS_EXTERNAL_ID}: the connection's form shows the policy to copy. The AWS identity this server runs as also has to be allowed sts:AssumeRole on the role.`
    : `Check that the role exists and that its trust policy trusts the AWS account of the access key. If the policy asks for an external ID, it has to be ${AWS_EXTERNAL_ID}. The access key's own user also has to be allowed sts:AssumeRole on the role.`;
  return {
    provider: "aws-security-hub",
    status: "fail",
    startedAt: NOW.toISOString(),
    completedAt: NOW.toISOString(),
    durationMs: 412,
    summary:
      "1 check failed: Sign in to the IAM role. Follow the remediation under each failed check.",
    checks: [
      {
        key: "configuration",
        name: "Configuration",
        status: "pass",
        durationMs: 0,
        message:
          "The AWS Security Hub configuration and credentials are present and well formed.",
      },
      {
        key: "authentication",
        name: "Authenticate with AWS",
        status: "pass",
        durationMs: 188,
        message: isTheServer
          ? "AWS accepted this server's own AWS identity."
          : "AWS accepted the access key.",
      },
      {
        key: "role-sign-in",
        name: "Sign in to the IAM role",
        status: "fail",
        durationMs: 224,
        message: refused,
        remediation,
      },
      {
        key: "read-permission",
        name: "Read findings",
        status: "skip",
        durationMs: 0,
        message: "Skipped because the role was not signed in to.",
      },
      {
        key: "detections-available",
        name: "Findings available to import",
        status: "skip",
        durationMs: 0,
        message: "Skipped because the role was not signed in to.",
      },
    ],
  };
}

async function handleApi(method, options) {
  const url = options.url.toString();
  fixture.apiRequests.push({ method, url, body: serialize(options.data) });
  const parsed = new window.URL(url);

  // The layout's ingestion budget banner: the project sets no budget.
  if (isIngestionBudgetRead(method, parsed.pathname)) {
    return new HTTPResponse(200, ingestionBudgetStatus(NOW), {});
  }

  // The search bar's attribute-key completion: nothing has been seen yet.
  if (
    method === "POST" &&
    parsed.pathname.endsWith("/telemetry/security-events/get-attributes")
  ) {
    return new HTTPResponse(200, { attributes: [] }, {});
  }

  /*
   * Trusted Automatically's details (#10546): what is trusted without being
   * listed. A new project has connected no edge and its cloud accounts list
   * no load balancer of its own; a reader who may not read cloud resources -
   * a Security Viewer - is told only that they could not be listed, as the
   * server tells them (Server/API/SecurityTrustedProxiesAPI).
   */
  if (
    method === "POST" &&
    parsed.pathname.endsWith(AUTOMATIC_TRUSTED_PROXIES_PATH)
  ) {
    return new HTTPResponse(
      200,
      automaticTrustedProxiesToJSON(
        new CloudResource().hasReadPermissions(rolePermissions)
          ? NO_AUTOMATIC_TRUSTED_PROXIES
          : { ...NO_AUTOMATIC_TRUSTED_PROXIES, areLoadBalancersRead: false },
      ),
      {},
    );
  }

  // ?events=one's drawer, its Connected tab: what the event names.
  if (
    events === "one" &&
    method === "POST" &&
    parsed.pathname.endsWith("/security-case/connections")
  ) {
    const answer = connections.answer(options.data);
    return answer.status === 200
      ? new HTTPResponse(200, answer.body, {})
      : new HTTPErrorResponse(answer.status, answer.body, {});
  }

  // ...and where what it names appears in the logs and traces.
  if (
    events === "one" &&
    method === "POST" &&
    parsed.pathname.endsWith("/security-case/connections/telemetry")
  ) {
    const answer = telemetryMentions.answer(options.data);
    return answer.status === 200
      ? new HTTPResponse(200, answer.body, {})
      : new HTTPErrorResponse(answer.status, answer.body, {});
  }

  // What an AWS Security Hub connection may sign in with (#14913, ?aws=).
  if (
    method === "GET" &&
    parsed.pathname.endsWith(AWS_SECURITY_HUB_ROLE_SETUP_ROUTE)
  ) {
    return new HTTPResponse(200, AWS_ROLE_SETUP, {});
  }

  // The form's test of an AWS connection's settings with a role.
  if (
    method === "POST" &&
    parsed.pathname.endsWith(SECURITY_EVENT_CONNECTION_TEST_ROUTE) &&
    options.data?.provider === "aws-security-hub" &&
    options.data?.config?.roleArn
  ) {
    return new HTTPResponse(200, awsRoleRefusedReport(options.data.config), {});
  }

  /*
   * Check a log line (#11046): the pasted lines, read as the scans read the
   * project's logs (Server/Utils/SecurityEvent/SecurityLogLineCheck), with
   * the project's trusted proxies. A new project's are only the private
   * addresses: Trusted Proxies lists none, it connected no edge, its cloud
   * accounts list no load balancer of its own (the automatic answer above)
   * and its access logs are not read for X-Forwarded-For.
   */
  if (
    method === "POST" &&
    parsed.pathname.endsWith(SECURITY_LOG_LINE_CHECK_PATH)
  ) {
    return new HTTPResponse(
      200,
      securityLogLineCheckResultToJSON(
        checkSecurityLogLines({
          text: String(options.data?.text ?? "").slice(
            0,
            MAX_CHECKED_TEXT_LENGTH,
          ),
          sources: NO_TRUSTED_PROXY_SOURCES,
          now: NOW,
        }),
      ),
      {},
    );
  }

  /*
   * Which security tools, and which SIEMs, share a name (#11021): each table
   * asks with every read of its rows, to mark them. None here: each has a
   * name of its own.
   */
  const twins =
    method === "GET"
      ? answerSharedNames({
          url,
          kinds: [
            {
              modelType: SecurityEventConnection,
              records: () => {
                return toolRows;
              },
            },
            {
              modelType: SecurityEventDestination,
              records: () => {
                return siem === "rows" ? DESTINATIONS : [];
              },
            },
          ],
        })
      : null;
  if (twins) {
    return new HTTPResponse(200, twins, {});
  }

  fixture.unhandled.push({ kind: "api", method, url });
  return new HTTPResponse(200, { data: [], count: 0 }, {});
}

API.get = async (options) => {
  return handleApi("GET", options);
};
API.post = async (options) => {
  return handleApi("POST", options);
};
API.put = async (options) => {
  return handleApi("PUT", options);
};
API.delete = async (options) => {
  return handleApi("DELETE", options);
};
API.fetch = async (options) => {
  return handleApi(options.method || "GET", options);
};

const resources = { en: { translation: EN } };

if (language !== "en") {
  resources[language] = {
    translation: (await loadLocale(language)).default,
  };
}

/*
 * Times follow the language as the Dashboard's own start-up has them
 * (Utils/i18n.ts): "2 минуты назад" on a Russian page, not "2 minutes ago".
 */
followLanguageForDates(i18next);
/*
 * <html lang> and <html dir> follow the language, as production's do: an
 * Arabic or Persian page reads right to left.
 */
followLanguageForPage(i18next);

await i18next.use(initReactI18next).init({
  lng: language,
  fallbackLng: "en",
  resources,
  interpolation: { escapeValue: false },
});

/*
 * ---------------------------------------------------------------------------
 * Router
 * ---------------------------------------------------------------------------
 */
function pageProps(pageKey) {
  return {
    pageRoute: pageKey ? RouteMap[pageKey] : undefined,
    currentProject: project,
    hasPaymentMethod: true,
  };
}

function StubPage(props) {
  const location = useLocation();
  return (
    <div className="rounded-xl border border-gray-200 bg-white px-8 py-12">
      <h2 className="text-xl font-semibold text-gray-900">{props.title}</h2>
      <p
        data-testid="stub-page"
        data-page={props.pageKey}
        className="mt-2 break-all font-mono text-sm text-gray-600"
      >
        {location.pathname}
      </p>
    </div>
  );
}

/*
 * Every other Security Events page, each an entry of the side menu: the
 * empty states link to some of them.
 */
const STUB_TABS = [
  [PageMap.SECURITY_EVENTS_OVERVIEW, "Overview"],
  [PageMap.SECURITY_CASES, "Open Cases"],
  [PageMap.SECURITY_CASES_ASSIGNED_TO_ME, "Assigned to Me"],
  [PageMap.SECURITY_CASES_UNASSIGNED, "Unassigned"],
  [PageMap.SECURITY_CASES_CLOSED, "Closed Cases"],
  [PageMap.SECURITY_CASES_ALL, "All Cases"],
  [PageMap.SECURITY_EVENTS_CORRELATE, "Correlate"],
  [PageMap.SECURITY_EVENTS_ENTITY_RISK, "Entity Risk"],
  [PageMap.SECURITY_EVENTS_DETECTION_RULES, "Detection Rules"],
  [PageMap.SECURITY_EVENTS_RULE_LIBRARY, "Rule Library"],
  [PageMap.SECURITY_EVENTS_ATTACK_COVERAGE, "ATT&CK Coverage"],
  [PageMap.SECURITY_EVENTS_THREAT_INTEL, "Threat Intel"],
  [PageMap.SECURITY_EVENTS_MONITORS, "Monitors"],
  [PageMap.SECURITY_PLAYBOOKS, "Playbooks"],
  [PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL, "Approvals"],
  [PageMap.SECURITY_PLAYBOOK_RUNS, "Playbook Runs"],
  [PageMap.SECURITY_EVENTS_DOCUMENTATION, "Setup Guide"],
];

function FixtureLayout() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  return <SecurityEventsLayout {...pageProps(undefined)} />;
}

/*
 * Like the dashboard's App, this reads the location on every navigation so
 * Navigation always knows the current route.
 */
function FixtureApp() {
  const location = useLocation();
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(location);

  return (
    <>
      <header
        data-testid="fixture-header"
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white px-4 py-4 sm:px-6"
      >
        <div className="flex items-center gap-5">
          <span className="text-lg font-semibold text-gray-900">OneUptime</span>
          <span className="text-sm text-gray-500">Acme Commerce</span>
        </div>
        <span data-testid="synthetic-banner" className="text-xs text-gray-500">
          Preview workspace · Synthetic data
        </span>
      </header>
      <div className="mx-auto max-w-[1440px] px-4 sm:px-8">
        <Routes>
          <Route
            path={RouteMap[PageMap.SECURITY_EVENTS].toString()}
            element={<FixtureLayout />}
          >
            <Route
              index
              element={
                <SecurityEventsPage {...pageProps(PageMap.SECURITY_EVENTS)} />
              }
            />
            <Route
              path={
                SecurityEventsRoutePath[PageMap.SECURITY_EVENTS_CONNECTIONS]
              }
              element={
                <SecurityEventsConnectionsPage
                  {...pageProps(PageMap.SECURITY_EVENTS_CONNECTIONS)}
                />
              }
            />
            {STUB_TABS.map(([pageKey, title]) => {
              return (
                <Route
                  key={pageKey}
                  path={SecurityEventsRoutePath[pageKey]}
                  element={<StubPage pageKey={pageKey} title={title} />}
                />
              );
            })}
          </Route>
          <Route
            path="*"
            element={<StubPage pageKey="unknown" title="Not modelled" />}
          />
        </Routes>
      </div>
    </>
  );
}

/*
 * Navigates as the Dashboard does (its src/Index.tsx): each navigation renders
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters).
 */
createRoot(document.getElementById("root")).render(
  <BrowserRouter useTransitions={false}>
    <FixtureApp />
  </BrowserRouter>,
);
