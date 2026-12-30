/*
 * Offline fixture for the real monitor overview page.
 *
 * The monitor view Layout (ModelPage + SideMenu) and the overview Index are
 * the production components from this branch, mounted under their real
 * RouteMap pattern. Only the data boundary (ModelAPI / AnalyticsModelAPI /
 * API) and the signed-in user are replaced.
 *
 * Every record is fabricated for a generic "Acme Commerce" workspace. The
 * clock is pinned: every date is relative to NOW = 2026-09-21T12:00:00Z and
 * the spec fixes the browser clock to the same instant.
 *
 * One monitor exists per supported type, each on its own id (see
 * MONITORS below). Scenarios are picked with query parameters, parsed once
 * at load, so a scenario change needs a fresh page.goto. They shape the
 * monitor chosen with ?type= (the "subject"); every other monitor keeps the
 * defaults, so following a link to another monitor lands on a plain,
 * healthy one.
 *
 *   ?type=     api (default) | website | ssl | incoming-request
 *              | incoming-email | server | kubernetes | network-device
 *              | manual | probe-status | external-status-page
 *   ?state=    comma separated. The status: operational (default) |
 *              offline | degraded. Plus any of: disabled, maintenance,
 *              no-probes, probes-off, disconnected, one-disconnected,
 *              stale, awaiting. "disabled,probes-off" is a disabled
 *              monitor whose probes are all switched off.
 *   ?history=  full (default, created in March) | new (created 12 days
 *              ago, so most bars have no data) | flapping (an outage every
 *              few hours for three months)
 *   ?role=     owner (default) | viewer | monitor-viewer
 *              | read-project-monitor. The signed-in user's permissions.
 *              Reads of a model the role cannot read are refused the way
 *              the API refuses them, and so is a select that names a
 *              column the role cannot read.
 *   ?fail=     comma separated:
 *              uptime-summary  the FIRST uptime-summary request fails
 *              incidents       every Incident list fails
 *              probes          every MonitorProbe list fails
 *              monitor         the FIRST overview read of the Monitor row
 *                              fails (the Layout's and header's reads do
 *                              not)
 *              refresh-status  every refresh-status request fails
 *              owner-add       every owner the hero's Add owners list adds
 *                              is refused, as the server refuses a second
 *                              row for an owner
 *              maintenance     every ScheduledMaintenance list fails
 *              who-is-told     the FIRST who-is-told request fails, as a
 *                              gateway's 502 does ("When this goes down"
 *                              says so; its Try again reads it again)
 *              who-is-told-reference  the FIRST who-is-told request fails
 *                              as a failure the server could not explain
 *                              does: a 500 naming the reference of its log
 *                              lines (1f0c9a2b)
 *              who-is-told-recheck  the FIRST Recheck (refresh=true) of
 *                              "When this goes down" fails as a gateway's
 *                              502 does; the first read works (#7308)
 *   ?maintenance=1  the subject monitor has scheduled maintenance on its
 *              uptime strip: a completed database upgrade two days ago and
 *              load balancer patching in progress now. Without it the
 *              monitor has none (the project's four states are always
 *              there: the strip reads them to place events).
 *   ?nav=1     shows links to every fixture monitor in the header, to move
 *              between monitors on the same, still-mounted route.
 *   ?monitorLimit=  the project's limit on active monitors, as
 *              GET /monitor/active-monitor-limit answers it: none (default,
 *              no limit) | under (499 of a plan's 500) | at (500 of 500) |
 *              over (2,881 of 500: the support report's project) | free-at
 *              (10 of the Free plan's 10) | fail (the request fails). The
 *              Dashboard asks it only on a billed install: add ?billing=true
 *              (handled by server.js, as BILLING_ENABLED).
 *   ?plan=     free puts the project on the Free plan (with ?billing=true):
 *              Create Monitor then shows its pricing card. Any other value,
 *              or none, is no plan the page can name, as before.
 *   ?theme=    dark adds html.dark (handled by server.js).
 *   ?probes=   which probes ProbeUtil.getAllProbes finds: custom (default,
 *              the workspace's three probes, no global one) | self-hosted
 *              (no custom probe, one global probe: an installation's
 *              bundled probe) | both (the three and the global one). The
 *              Probe Status monitor's picker starts from these.
 *   ?cloud=    suggest: two cloud resources a cloud connection listed
 *              answer on the subject monitor's host - a CDN on the host
 *              itself, a load balancer the host's CNAME points to - so
 *              GET /monitor/cloud-resource-suggestions/:monitorId offers
 *              them on the Linked Resources card. Without it nothing is
 *              suggested. ?fail=cloud-suggestions fails that read (the card
 *              then offers nothing); ?fail=cloud-link refuses the link.
 *   ?components=  chosen: the External Status Page monitor watches two
 *              chosen components of its Core group (issue #5156), the
 *              Checkout API and a Payments API the page does not list,
 *              while an incident elsewhere on the page is not counted.
 *   ?lang=     de | fa: the page in German or Persian, from the Dashboard's
 *              own locale files, its <html lang> and dir set by the
 *              production helper. English without it.
 *   ?admin=1   the signed-in user is also this self-hosted server's master
 *              admin, who is told where to look when the server fails: the
 *              doctor's command, in code with a copy button (#7539), and
 *              OneUptime Health. Not one without it.
 *   ?security= what Security Events says about the hosts the subject
 *              monitor checks, on its Security card (POST /security-case/
 *              resource-security): news (an open case, a week of events
 *              and findings, some risk) or quiet (nothing named them this
 *              week). Left out, the project uses no Security Events and the
 *              card draws nothing. Only a monitor that checks a host (API,
 *              Website, SSL Certificate) asks, and only a role that may read
 *              security events.
 *   ?whoIsTold=  what "When this goes down" answers for a monitor
 *              (GET /who-is-told/monitor/:monitorId): pages (default: it
 *              goes Offline, opens a Critical incident, emails the
 *              project's owners and pages Ana Lopez through Primary
 *              On-Call) | nobody (no on-call rule matches, so nobody is
 *              paged - the break and its Set Up Paging link) | no-policy
 *              (the same in a project with no on-call policy yet, whose
 *              Set Up Paging opens the on-call guided setup, #7369) | hidden
 *              (paging runs through a policy the reader may not see, an
 *              owner rule and a status page they may not see) | rules
 *              (owner rules add the owners it emails, and a second status
 *              page shows it through a monitor group) | gaps (the policy
 *              pages Ben Ito as the next in Weekly Rotation's rotation,
 *              and two targets of its first level reach nobody: Team Night
 *              Shift has no members, and nobody is on call in schedule
 *              Holiday Cover now). Each "why them" and "who is not paged"
 *              comes as the server sends it: a code with its name, beside
 *              its English. own-rules (what a record's own rules make of
 *              it: an incident a privacy rule makes private, labelled by a
 *              label rule, naming two owners no email reaches, and an
 *              alert an alert incident rule turns into an incident after
 *              30 minutes, shown through the monitor group Checkout).
 *              POST /who-is-told/draft (Create Monitor's criteria, #7055)
 *              answers as this does, for the form's name, its online and
 *              offline criteria under the draft's own criteria ids.
 *   ?monitorTest=  what Test Monitor's probe answers on Create Monitor's
 *              criteria step (#7074): online (default: a 200 in 182 ms) |
 *              offline (a 503). The test row is created as MonitorTest
 *              creates it, and its answer - judged by the tested steps'
 *              criteria, as MonitorTestEvaluation judges it: the first
 *              online or offline criteria that matches - waits on the
 *              first read of the row.
 *   ?usedBy=   what "Used by" answers for a monitor (GET /used-by/
 *              monitor/:monitorId, and /:relation for See all's pages):
 *              none (default: nothing refers to it, so the card says what
 *              to do next) | used (five status pages - one more the reader
 *              may not see - a monitor group, an SLO, maintenance coming up
 *              and two workflows the reader may not see; See all pages the
 *              status pages fifty at a time). ?fail=used-by fails the FIRST
 *              read, as a gateway's 502 does; Try again reads it again.
 *   ?fireDrill= the subject monitor's last fire drill (#9386), at the end of
 *              When this goes down (GET /on-call-test-page/fire-drill/last/
 *              :monitorId): none (default: no drill was run, so nothing is
 *              drawn) | last (Ben Ito rehearsed its Offline failure, a
 *              Critical incident, yesterday: Primary On-Call's test, which
 *              Ana Lopez acknowledged by SMS 42 seconds after it paged).
 *   ?settings=1  the subject monitor's Settings page
 *              (/monitors/<id>/settings) is the production one rather than
 *              the stub every other page has: its Monitoring card, and the
 *              Response content card of a Website or API monitor (Request
 *              content for an Incoming Request monitor), whose switch saves
 *              Monitor.keepResponseContent. ?content=off: the monitor keeps
 *              no response content - an Incoming Request monitor's overview
 *              then gets its latest request with no headers or body.
 *   ?criteria= logs | several | owners: a Logs monitor, "Checkout logs",
 *              whose Criteria page (/monitors/<TELEMETRY_MONITOR_ID>/criteria)
 *              is the production one rather than the stub every other
 *              monitor has: "logs" holds the rule Too many errors makes
 *              (Error and Fatal logs, more than 10 in 5 minutes, an alert),
 *              "several" two rules (more than 10 an alert, more than 100 an
 *              incident), which the page shows in full. "owners" is
 *              "several" naming people (#13790): the incident is owned by
 *              Sam Rivera, Jordan Patel and Checkout SRE, its Incident
 *              Commander is Sam, and the alert is Maya's.
 *   ?template= behind | many | keeps | same: the subject monitor (?type=api)
 *              is linked to a template, "Public API availability", with two
 *              more API monitors (#16490). The template's page (/monitors/
 *              settings/templates/<MONITOR_TEMPLATE_ID>) and the subject's
 *              Criteria and Probes & Interval pages are the production ones.
 *              "behind": the template opens an incident and an alert, the
 *              subject and Orders API an alert alone, and the subject is
 *              checked every 5 minutes rather than every minute. "many": the
 *              same, of 23,425 linked monitors, and the template's name is a
 *              long one. "keeps": the template leaves each monitor what it
 *              watches itself. "same": every monitor has what the template
 *              says. A sync brings the monitors what they lack: of all of
 *              them it is a change (POST /monitor-template-change/start) that
 *              runs for three reads and is done at the next.
 *   ?sites=    stores: the project has network sites, a region and three of
 *              its stores, and so uses Network (#22009): Create Monitor asks
 *              the network site under More fields, and the subject monitor is
 *              at the Indianapolis store, which its Details card names.
 *              Without it the project has no site and is asked for none.
 *
 * A telemetry monitor's rule preview (POST /telemetry/<signal>/monitor-
 * preview) is answered with a steady count per window and one spike two
 * hours ago, over the windows TelemetryRulePreviewUtil.getRange reads for
 * the step's window: the rule editor's chart, verdict and suggestion.
 *
 * Every read is recorded on window.__monitorOverviewFixture: getItemRequests,
 * listRequests (analytics lists carry analytics: true), aggregateRequests,
 * apiRequests (with headers), updates, creates, and unhandled: anything the
 * fixture does not model (a model table, an analytics query or an API URL).
 * The spec asserts `unhandled` is empty.
 *
 * Create Monitor (Pages/Monitor/Create) is mounted too, at its real
 * /dashboard/:projectId/monitors/create, for CreateMonitor.spec.ts. Its
 * create is answered with CREATED_MONITOR_ID, whose page is a stub: the
 * monitor it made is recorded on `creates`, and nothing else reads it.
 *
 * So is Settings > Monitor Templates (Pages/Monitor/Settings/
 * MonitorTemplates), at /dashboard/:projectId/monitors/settings/templates,
 * with no template yet: its create form's Monitor Defaults step draws
 * Create Monitor's type picker, which CreateMonitor.spec.ts drives there
 * too. Nothing is created from it.
 */
import React from "react";
import { createRoot } from "react-dom/client";
import {
  BrowserRouter,
  Link,
  Route,
  Routes,
  useLocation,
  useNavigate,
  useParams,
} from "react-router-dom";
import i18next from "i18next";
import { initReactI18next } from "react-i18next";
import { followLanguageForPage } from "Common/UI/Utils/PageLanguage";
import { followLanguageForDates } from "Common/UI/Utils/DateDisplayLanguage";
import TelemetryRulePreviewUtil from "Common/Types/Monitor/TelemetryRulePreview";
import EN from "../../../App/FeatureSet/Dashboard/src/Locales/en.json";
import { localeResources } from "../../SuiteHelpers/FixtureLocales";
import { answerSharedNames } from "../../SuiteHelpers/SharedNameAnswers";
import { answerUniqueNames } from "../../SuiteHelpers/UniqueNameAnswers";
import { countByGroupOf } from "../../SuiteHelpers/CountByGroupAnswers";
import MonitorViewLayout from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Layout";
import MonitorView from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Index";
import MonitorLogs from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Logs";
import MonitorCreate from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Create";
import MonitorTemplates from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Settings/MonitorTemplates";
import MonitorTemplatesView from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/Settings/MonitorTemplatesView";
import MonitorCriteriaPage from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Criteria";
import MonitorProbesPage from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Probes";
import MonitorSettingsPage from "../../../App/FeatureSet/Dashboard/src/Pages/Monitor/View/Settings";
import {
  applyRecipe,
  getRecipe,
  TelemetryRuleRecipeKey,
} from "../../../App/FeatureSet/Dashboard/src/Utils/Form/Monitor/TelemetryRule/TelemetryRuleRecipes";
import { createTranslator } from "Common/UI/Utils/TranslateTemplate";
import RouteMap from "../../../App/FeatureSet/Dashboard/src/Utils/RouteMap";
import { REMEMBERED_PROJECT_PRODUCTS_KEY_PREFIX } from "../../../App/FeatureSet/Dashboard/src/Utils/ProjectProducts/ProjectProductsStore";
import PageMap from "../../../App/FeatureSet/Dashboard/src/Utils/PageMap";
import ChangeEvent from "Common/Models/AnalyticsModels/ChangeEvent";
import Metric from "Common/Models/AnalyticsModels/Metric";
import MonitorLog from "Common/Models/AnalyticsModels/MonitorLog";
import Alert from "Common/Models/DatabaseModels/Alert";
import CloudResource from "Common/Models/DatabaseModels/CloudResource";
import AlertSeverity from "Common/Models/DatabaseModels/AlertSeverity";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentRole from "Common/Models/DatabaseModels/IncidentRole";
import IncidentSeverity from "Common/Models/DatabaseModels/IncidentSeverity";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import KubernetesCluster from "Common/Models/DatabaseModels/KubernetesCluster";
import Label from "Common/Models/DatabaseModels/Label";
import MetricType from "Common/Models/DatabaseModels/MetricType";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorCustomField from "Common/Models/DatabaseModels/MonitorCustomField";
import MonitorFeed, {
  MonitorFeedEventType,
} from "Common/Models/DatabaseModels/MonitorFeed";
import MonitorOwnerTeam from "Common/Models/DatabaseModels/MonitorOwnerTeam";
import MonitorOwnerUser from "Common/Models/DatabaseModels/MonitorOwnerUser";
import MonitorProbe from "Common/Models/DatabaseModels/MonitorProbe";
import MonitorSecret from "Common/Models/DatabaseModels/MonitorSecret";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import MonitorTemplate from "Common/Models/DatabaseModels/MonitorTemplate";
import MonitorTest from "Common/Models/DatabaseModels/MonitorTest";
import NetworkDevice from "Common/Models/DatabaseModels/NetworkDevice";
import NetworkInterface from "Common/Models/DatabaseModels/NetworkInterface";
import NetworkSite from "Common/Models/DatabaseModels/NetworkSite";
import TableView from "Common/Models/DatabaseModels/TableView";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import Project from "Common/Models/DatabaseModels/Project";
import { getWhoIsToldBreaks } from "Common/Types/Monitor/WhoIsTold";
import { OnCallPageChannel } from "Common/Types/OnCallDutyPolicy/OnCallPageChannel";
import {
  OnCallTestPageRecordKind,
  OnCallTestPageStatus,
} from "Common/Types/OnCallDutyPolicy/OnCallTestPage";
import {
  UsedByRecordKind,
  UsedByRelation,
  getUsedByRelations,
} from "Common/Types/UsedBy/UsedBy";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import Service from "Common/Models/DatabaseModels/Service";
import Team from "Common/Models/DatabaseModels/Team";
import TeamMember from "Common/Models/DatabaseModels/TeamMember";
import User from "Common/Models/DatabaseModels/User";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import {
  ERROR_REFERENCE_FIELD,
  getUnexplainedServerErrorMessage,
} from "Common/Types/Exception/UnexplainedError";
import HTTPMethod from "Common/Types/API/HTTPMethod";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import CommonURL from "Common/Types/API/URL";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import NotEqual from "Common/Types/BaseDatabase/NotEqual";
import Search from "Common/Types/BaseDatabase/Search";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import Color from "Common/Types/Color";
import OneUptimeDate from "Common/Types/Date";
import Email from "Common/Types/Email";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorMetricType from "Common/Types/Monitor/MonitorMetricType";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import { MonitorStepKubernetesMonitorUtil } from "Common/Types/Monitor/MonitorStepKubernetesMonitor";
import ExternalStatusPageProviderType from "Common/Types/Monitor/ExternalStatusPageProviderType";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import {
  emptyMonitorTemplateChangeProgress,
  MonitorTemplateChangeStatus,
} from "Common/Types/Monitor/MonitorTemplateChange";
import MonitorTemplateSyncFieldUtil from "Common/Types/Monitor/MonitorTemplateSyncField";
import MonitorType from "Common/Types/Monitor/MonitorType";
import {
  MONITOR_UPTIME_ROLLING_WINDOWS,
  MonitorUptimeWindowKey,
} from "Common/Types/Monitor/MonitorUptimeSummary";
import Name from "Common/Types/Name";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import ProductKey from "Common/Types/Product/ProductKey";
import { ProductUsage } from "Common/Types/Product/ProductUsage";
import {
  getEmptyProjectProductsAnswer,
  toProjectProductsAnswerJSON,
} from "Common/Types/Product/ProjectProductsAnswer";
import { APP_API_URL } from "Common/UI/Config";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import API from "Common/UI/Utils/API/API";
import BaseAPI from "Common/Utils/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import { FormType } from "Common/UI/Components/Forms/ModelForm";
import ToastRegion from "Common/UI/Components/Toast/ToastRegion";
import Navigation from "Common/UI/Utils/Navigation";
import PermissionUtil from "Common/UI/Utils/Permission";
import PermissionGate, { ModelAction } from "Common/UI/Utils/PermissionGate";
import ProjectUtil from "Common/UI/Utils/Project";
import UserUtil from "Common/UI/Utils/User";
import MonitorUptimeSummaryUtil from "Common/Utils/Monitor/MonitorUptimeSummaryUtil";
import { getMonitorTargetHosts } from "Common/Utils/SecurityCase/SecurityConnectionMatch";
import { ARCHIVABLE_VALUE_TABLE_NAMES } from "Common/Utils/ArchivableValues";

/*
 * ---------------------------------------------------------------------------
 * Scenario switches
 * ---------------------------------------------------------------------------
 */
const params = new URLSearchParams(window.location.search);

function listParam(name) {
  return new Set(
    (params.get(name) || "")
      .split(",")
      .map((value) => {
        return value.trim();
      })
      .filter((value) => {
        return value.length > 0;
      }),
  );
}

const TYPE_KEYS = [
  "api",
  "website",
  "ssl",
  "incoming-request",
  "incoming-email",
  "server",
  "kubernetes",
  "network-device",
  "manual",
  "probe-status",
  "external-status-page",
];
const subjectType = TYPE_KEYS.includes(params.get("type"))
  ? params.get("type")
  : "api";
const stateFlags = listParam("state");
const statusMode = stateFlags.has("offline")
  ? "offline"
  : stateFlags.has("degraded")
    ? "degraded"
    : "operational";
const historyMode = ["new", "flapping"].includes(params.get("history"))
  ? params.get("history")
  : "full";
const ROLE_KEYS = ["owner", "viewer", "monitor-viewer", "read-project-monitor"];
const roleMode = ROLE_KEYS.includes(params.get("role"))
  ? params.get("role")
  : "owner";
const failures = listParam("fail");
const showNav = params.get("nav") === "1";
const planMode = params.get("plan") === "free" ? "free" : "none";
const probesMode = ["self-hosted", "both"].includes(params.get("probes"))
  ? params.get("probes")
  : "custom";
const cloudMode = params.get("cloud") === "suggest" ? "suggest" : "none";
const maintenanceMode = params.get("maintenance") === "1";
const componentsMode =
  params.get("components") === "chosen" ? "chosen" : "page";
const languageMode = ["de", "fa"].includes(params.get("lang"))
  ? params.get("lang")
  : "en";
const criteriaMode = ["logs", "several", "owners"].includes(
  params.get("criteria"),
)
  ? params.get("criteria")
  : null;
// The template the subject monitor is linked to (?template=).
const templateMode = ["behind", "many", "keeps", "same"].includes(
  params.get("template"),
)
  ? params.get("template")
  : null;
// Whether the project has network sites, the subject monitor at one (?sites=).
const sitesMode = params.get("sites") === "stores" ? "stores" : "none";
// ?settings=1: the subject monitor's Settings page is the production one.
const settingsMode = params.get("settings") === "1";
// ?content=off: the subject monitor keeps no response content.
const keepsResponseContent = params.get("content") !== "off";
/*
 * What a telemetry rule's preview answers: counts in every window (the
 * default), nothing at all (?preview=empty: a service that has not sent
 * yet), or a first read that fails at the time limit and a second that
 * counts (?preview=fail).
 */
const previewMode = ["empty", "fail"].includes(params.get("preview"))
  ? params.get("preview")
  : "counts";
// What Security Events says about the hosts the subject monitor checks.
const securityMode = ["news", "quiet"].includes(params.get("security"))
  ? params.get("security")
  : "none";
// What "Used by" answers (?usedBy=).
const usedByMode = params.get("usedBy") === "used" ? "used" : "none";
// What Test Monitor's probe answers (?monitorTest=).
const monitorTestMode =
  params.get("monitorTest") === "offline" ? "offline" : "online";
// The subject monitor's last fire drill (?fireDrill=).
const fireDrillMode = params.get("fireDrill") === "last" ? "last" : "none";
// What "When this goes down" answers (?whoIsTold=).
const whoIsToldMode = [
  "nobody",
  "no-policy",
  "hidden",
  "rules",
  "gaps",
  "own-rules",
].includes(params.get("whoIsTold"))
  ? params.get("whoIsTold")
  : "pages";

/*
 * The components the External Status Page monitor watches with
 * ?components=chosen: one the page lists, and one it does not.
 */
const CHOSEN_STATUS_PAGE_COMPONENTS = ["Checkout API", "Payments API"];

/*
 * The project's limit on active monitors (Types/Monitor/ActiveMonitorLimit),
 * as the server's JSON carries it.
 */
const MONITOR_LIMITS = {
  none: { limit: null, activeMonitors: null },
  under: { limit: { limit: 500, kind: "Plan" }, activeMonitors: 499 },
  at: { limit: { limit: 500, kind: "Plan" }, activeMonitors: 500 },
  over: { limit: { limit: 500, kind: "Plan" }, activeMonitors: 2881 },
  "free-at": { limit: { limit: 10, kind: "FreePlan" }, activeMonitors: 10 },
};
const monitorLimitMode =
  params.get("monitorLimit") === "fail" ||
  Object.keys(MONITOR_LIMITS).includes(params.get("monitorLimit"))
    ? params.get("monitorLimit")
    : "none";

/*
 * What every signed-in user holds (AccessTokenService's global permissions),
 * plus the one project permission of the role.
 */
const GLOBAL_PERMISSIONS = [
  Permission.Public,
  Permission.User,
  Permission.CurrentUser,
];
const ROLE_PERMISSIONS = {
  owner: [...GLOBAL_PERMISSIONS, Permission.ProjectOwner],
  viewer: [...GLOBAL_PERMISSIONS, Permission.Viewer],
  "monitor-viewer": [...GLOBAL_PERMISSIONS, Permission.MonitorViewer],
  "read-project-monitor": [
    ...GLOBAL_PERMISSIONS,
    Permission.ReadProjectMonitor,
  ],
};
const rolePermissions = ROLE_PERMISSIONS[roleMode];

/*
 * ---------------------------------------------------------------------------
 * Clock and ids
 * ---------------------------------------------------------------------------
 */
const NOW = new Date("2026-09-21T12:00:00.000Z");
const SECOND = 1000;
const MINUTE = 60 * SECOND;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

function ago(milliseconds) {
  return new Date(NOW.getTime() - milliseconds);
}

function fromNow(milliseconds) {
  return new Date(NOW.getTime() + milliseconds);
}

function uuid(prefix, number) {
  return `${prefix}-0000-4000-8000-${String(number).padStart(12, "0")}`;
}

const PROJECT_ID = "10000000-0000-4000-8000-000000000001";
const ID = {
  incident: (number) => uuid("20000000", number),
  incidentState: (number) => uuid("21000000", number),
  incidentSeverity: (number) => uuid("22000000", number),
  alert: (number) => uuid("30000000", number),
  alertState: (number) => uuid("31000000", number),
  alertSeverity: (number) => uuid("32000000", number),
  monitor: (number) => uuid("70000000", number),
  label: (number) => uuid("72000000", number),
  probe: (number) => uuid("73000000", number),
  user: (number) => uuid("80000000", number),
  team: (number) => uuid("81000000", number),
  status: (number) => uuid("83000000", number),
  step: (number) => uuid("84000000", number),
  networkDevice: (number) => uuid("85000000", number),
  secret: (number) => uuid("86000000", number),
  kubernetesCluster: (number) => uuid("87000000", number),
  cloudResource: (number) => uuid("88000000", number),
  networkSite: (number) => uuid("89000000", number),
};
let rowCounter = 0;
function rowId() {
  rowCounter += 1;
  return uuid("90000000", rowCounter);
}

const projectObjectId = new ObjectID(PROJECT_ID);

/*
 * ---------------------------------------------------------------------------
 * Recorder
 * ---------------------------------------------------------------------------
 */
const fixture = {
  now: NOW.toISOString(),
  scenario: {
    type: subjectType,
    state: Array.from(stateFlags),
    history: historyMode,
    role: roleMode,
    fail: Array.from(failures),
    monitorLimit: monitorLimitMode,
    plan: planMode,
    probes: probesMode,
    cloud: cloudMode,
    maintenance: maintenanceMode,
    security: securityMode,
  },
  getItemRequests: [],
  listRequests: [],
  countRequests: [],
  aggregateRequests: [],
  apiRequests: [],
  updates: [],
  creates: [],
  unhandled: [],
};
window.__monitorOverviewFixture = fixture;

function serialize(value) {
  return JSON.parse(JSON.stringify(value === undefined ? null : value));
}

function ok(data) {
  return new HTTPResponse(200, serialize(data), {});
}

function fail(statusCode, message) {
  return new HTTPErrorResponse(statusCode, { message }, {});
}

function make(modelType, record) {
  return Object.assign(new modelType(), record);
}

/*
 * ---------------------------------------------------------------------------
 * In-memory tables, keyed by model table name. Records are plain objects
 * whose relation values are already model instances; every read hands out a
 * fresh model instance holding only the selected columns, as the API does.
 * ---------------------------------------------------------------------------
 */
const tables = new Map();

function tableName(modelType) {
  return new modelType().tableName;
}

function table(modelType) {
  const name = tableName(modelType);
  if (!tables.has(name)) {
    tables.set(name, { modelType, records: [] });
  }
  return tables.get(name).records;
}

function insert(modelType, record) {
  const full = {
    _id: rowId(),
    projectId: projectObjectId,
    /*
     * A value records pick from - a status, a severity, a label - is not
     * archived unless a row says so, as its column's default holds in the
     * database: the pickers ask for isArchived false (ArchivableValues).
     */
    ...(ARCHIVABLE_VALUE_TABLE_NAMES.includes(tableName(modelType))
      ? { isArchived: false }
      : {}),
    ...record,
  };
  table(modelType).push(full);
  return make(modelType, full);
}

function idOf(value) {
  if (value === null || value === undefined) {
    return value;
  }
  if (typeof value === "object" && "_id" in value && value._id) {
    return String(value._id);
  }
  return String(value);
}

function comparable(value) {
  if (value === null || value === undefined) {
    return value;
  }
  if (value instanceof Date) {
    return value.getTime();
  }
  if (typeof value === "object" && value.constructor !== Object) {
    return value.toString();
  }
  return value;
}

function toTime(value) {
  if (value instanceof Date) {
    return value.getTime();
  }
  return new Date(value).getTime();
}

function isPlainObject(value) {
  return (
    value !== null &&
    typeof value === "object" &&
    (value.constructor === Object || value.constructor === undefined)
  );
}

function matchesCondition(actual, condition) {
  if (condition instanceof Includes) {
    const values = condition.values.map((value) => {
      return idOf(value);
    });
    // A relation list (Incident.monitors) matches when any member does.
    if (Array.isArray(actual)) {
      return actual.some((item) => {
        return values.includes(idOf(item));
      });
    }
    return values.includes(idOf(actual));
  }
  if (condition instanceof InBetween) {
    if (actual === null || actual === undefined) {
      return false;
    }
    const time = toTime(actual);
    return (
      time >= toTime(condition.startValue) && time <= toTime(condition.endValue)
    );
  }
  if (condition instanceof Search) {
    return String(actual ?? "")
      .toLowerCase()
      .includes(String(condition.value).toLowerCase());
  }
  if (condition instanceof NotEqual) {
    return String(comparable(actual)) !== String(comparable(condition.value));
  }
  if (
    condition !== null &&
    typeof condition === "object" &&
    !isPlainObject(condition) &&
    !(condition instanceof ObjectID) &&
    !(condition instanceof Date)
  ) {
    // Other query operators are not modelled: match.
    return true;
  }
  // A nested relation filter: { monitors: { _id: "..." } }.
  if (isPlainObject(condition)) {
    if (Array.isArray(actual)) {
      return actual.some((item) => {
        return matches(item, condition);
      });
    }
    if (actual && typeof actual === "object") {
      return matches(actual, condition);
    }
    return false;
  }
  return String(comparable(actual)) === String(comparable(condition));
}

function matches(record, query) {
  for (const [key, condition] of Object.entries(query || {})) {
    if (condition === undefined || key === "projectId") {
      continue;
    }
    if (!matchesCondition(record[key], condition)) {
      return false;
    }
  }
  return true;
}

function sortRecords(records, sort) {
  const entries = Object.entries(sort || {});
  if (entries.length === 0) {
    return records;
  }
  return [...records].sort((left, right) => {
    for (const [key, order] of entries) {
      const a = comparable(left[key]);
      const b = comparable(right[key]);
      if (a === b) {
        continue;
      }
      const direction = order === SortOrder.Descending ? -1 : 1;
      if (a === undefined || a === null) {
        return direction;
      }
      if (b === undefined || b === null) {
        return -direction;
      }
      return a > b ? direction : -direction;
    }
    return 0;
  });
}

/*
 * A relation value cut down to its selected columns. The id always comes
 * back, as it does from the API.
 */
function projectValue(value, subSelect) {
  if (
    subSelect === true ||
    subSelect === undefined ||
    value === null ||
    value === undefined
  ) {
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((item) => {
      return projectValue(item, subSelect);
    });
  }
  if (
    typeof value === "object" &&
    typeof subSelect === "object" &&
    !isPlainObject(value) &&
    "_id" in value
  ) {
    const copy = new value.constructor();
    copy._id = value._id;
    for (const [key, nested] of Object.entries(subSelect)) {
      if (value[key] !== undefined) {
        copy[key] = projectValue(value[key], nested);
      }
    }
    return copy;
  }
  return value;
}

function projectRecord(modelType, record, select) {
  if (!select) {
    return make(modelType, record);
  }
  const out = { _id: record._id };
  for (const [key, subSelect] of Object.entries(select)) {
    if (record[key] !== undefined) {
      out[key] = projectValue(record[key], subSelect);
    }
  }
  return make(modelType, out);
}

/*
 * ---------------------------------------------------------------------------
 * Shared catalogue: people, labels, statuses, probes, states, severities
 * ---------------------------------------------------------------------------
 */
const project = make(Project, { _id: PROJECT_ID, name: "Acme Commerce" });

function person(number, name, email) {
  return insert(User, {
    _id: ID.user(number),
    name: new Name(name),
    email: new Email(email),
    // Avatars come from /api/user/profile-picture/:userId (server.js).
    profilePictureId: new ObjectID(ID.user(number)),
  });
}

const people = {
  maya: person(1, "Maya Chen", "maya.chen@acme-commerce.example"),
  sam: person(2, "Sam Rivera", "sam.rivera@acme-commerce.example"),
  jordan: person(3, "Jordan Patel", "jordan.patel@acme-commerce.example"),
};

const team = insert(Team, { _id: ID.team(1), name: "Checkout SRE" });
/*
 * A second team, and the project's people as its members: what the hero's
 * Add owners list offers (the people picker reads TeamMember and Team).
 */
const platformTeam = insert(Team, { _id: ID.team(2), name: "Platform" });
for (const member of Object.values(people)) {
  insert(TeamMember, {
    teamId: team.id,
    team,
    userId: member.id,
    user: member,
    hasAcceptedInvitation: true,
  });
}

function label(number, name, color) {
  return insert(Label, {
    _id: ID.label(number),
    name,
    color: new Color(color),
  });
}

const labels = {
  checkout: label(1, "team:checkout", "#4f46e5"),
  production: label(2, "env:production", "#059669"),
  platform: label(3, "team:platform", "#7c3aed"),
  finance: label(4, "team:finance", "#0891b2"),
};

const STATUS_DEFINITIONS = {
  operational: {
    number: 1,
    name: "Operational",
    color: "#10b981",
    priority: 1,
    isOperationalState: true,
    isOfflineState: false,
  },
  degraded: {
    number: 2,
    name: "Degraded",
    color: "#f59e0b",
    priority: 2,
    isOperationalState: false,
    isOfflineState: false,
  },
  offline: {
    number: 3,
    name: "Offline",
    color: "#ef4444",
    priority: 3,
    isOperationalState: false,
    isOfflineState: true,
  },
};

const statuses = {};
for (const [key, definition] of Object.entries(STATUS_DEFINITIONS)) {
  statuses[key] = insert(MonitorStatus, {
    _id: ID.status(definition.number),
    name: definition.name,
    color: new Color(definition.color),
    priority: definition.priority,
    isOperationalState: definition.isOperationalState,
    isOfflineState: definition.isOfflineState,
  });
}

const PROBE_DEFINITIONS = [
  {
    number: 1,
    name: "Frankfurt (eu-central-1)",
    responseTimeInMs: 182,
    slowResponseTimeInMs: 2410,
  },
  {
    number: 2,
    name: "N. Virginia (us-east-1)",
    responseTimeInMs: 243,
    slowResponseTimeInMs: 2688,
  },
  {
    number: 3,
    name: "Singapore (ap-southeast-1)",
    responseTimeInMs: 311,
    slowResponseTimeInMs: 3120,
  },
];

for (const definition of PROBE_DEFINITIONS) {
  insert(Probe, {
    _id: ID.probe(definition.number),
    name: definition.name,
    connectionStatus: ProbeConnectionStatus.Connected,
  });
}

/*
 * The network device the Network Device monitor below watches, as Create
 * Monitor's device link reads it (?networkDeviceId=<ID.networkDevice(1)>):
 * a switch its Frankfurt probe polls at 10.20.0.1. With &check=web-ui the
 * link opens a Website monitor of its web UI (#5281); without, the
 * Network Device monitor and its alert pack, whose criteria step a phone
 * draws three cards deep.
 */
insert(NetworkDevice, {
  _id: ID.networkDevice(1),
  name: "sw-core-01",
  hostname: "10.20.0.1",
  monitoringMethod: "Probe",
  probeId: new ObjectID(ID.probe(1)),
  snmpTables: [],
});

/*
 * Its monitored ports, which the Network Device monitor's criteria offer a
 * filter's Interface list (MonitorStep reads the monitored ones, by name
 * and alias).
 */
for (const [interfaceIndex, name, alias] of [
  [1, "Gi1/0/1", "Uplink to dist-01"],
  [2, "Gi1/0/2", "Storage array"],
]) {
  insert(NetworkInterface, {
    networkDeviceId: new ObjectID(ID.networkDevice(1)),
    interfaceIndex,
    name,
    alias,
    isMonitored: true,
  });
}

/*
 * The cluster a Kubernetes monitor's criteria step offers (its cluster
 * picker reads the KubernetesCluster table): the one the Kubernetes monitor
 * below watches. Live, as a cluster is stored: the picker offers only
 * clusters that are not archived (isArchived: false, #10646).
 */
insert(KubernetesCluster, {
  _id: ID.kubernetesCluster(1),
  name: "Production cluster (eu-west-1)",
  clusterIdentifier: "prod-eu-west-1",
  isArchived: false,
});

/*
 * Cloud resources a cloud connection listed (the Linked Resources card
 * names a linked one): the CDN that answers on the storefront's host, and
 * the load balancer its CNAME points to. ?cloud=suggest offers both.
 */
const CLOUD_RESOURCES = {
  cdn: insert(CloudResource, {
    _id: ID.cloudResource(1),
    name: "storefront-cdn",
    // A resource in a cloud account: its page is Cloud's.
    cloudResourceKind: "resource",
    cloudProvider: "aws",
    cloudResourceType: "AWS::CloudFront::Distribution",
    isArchived: false,
  }),
  loadBalancer: insert(CloudResource, {
    _id: ID.cloudResource(2),
    name: "storefront-alb",
    cloudResourceKind: "resource",
    cloudProvider: "aws",
    cloudResourceType: "AWS::ElasticLoadBalancingV2::LoadBalancer",
    isArchived: false,
  }),
};

// What the suggestions read answers for the subject monitor, as MonitorAPI does.
const CLOUD_SUGGESTIONS = [
  {
    cloudResourceId: ID.cloudResource(1),
    name: "storefront-cdn",
    type: "AWS::CloudFront::Distribution",
    provider: "aws",
    endpoint: "shop.acme-commerce.example",
    via: "shop.acme-commerce.example",
  },
  {
    cloudResourceId: ID.cloudResource(2),
    name: "storefront-alb",
    type: "AWS::ElasticLoadBalancingV2::LoadBalancer",
    provider: "aws",
    endpoint: "storefront-alb-1234567890.us-east-1.elb.amazonaws.com",
    via: "shop.acme-commerce.example",
  },
];

/*
 * The one global probe, served by GET /probe/global-probes with ?probes=
 * self-hosted or both: the probe an installation run on its own servers
 * bundles. Not a row of the project's Probe table.
 */
const GLOBAL_PROBE = {
  _id: ID.probe(4),
  name: "Self-hosted probe",
  connectionStatus: ProbeConnectionStatus.Connected,
};

function eventStates(modelType, prefixId) {
  return {
    created: insert(modelType, {
      _id: prefixId(1),
      name: "Created",
      color: new Color("#ef4444"),
      isCreatedState: true,
      isResolvedState: false,
      order: 1,
    }),
    acknowledged: insert(modelType, {
      _id: prefixId(2),
      name: "Acknowledged",
      color: new Color("#f59e0b"),
      isAcknowledgedState: true,
      isResolvedState: false,
      order: 2,
    }),
    resolved: insert(modelType, {
      _id: prefixId(3),
      name: "Resolved",
      color: new Color("#10b981"),
      isResolvedState: true,
      order: 3,
    }),
  };
}

const incidentStates = eventStates(IncidentState, ID.incidentState);
const alertStates = eventStates(AlertState, ID.alertState);

const incidentSeverities = {
  sev1: insert(IncidentSeverity, {
    _id: ID.incidentSeverity(1),
    name: "SEV-1",
    color: new Color("#dc2626"),
    order: 1,
  }),
  sev2: insert(IncidentSeverity, {
    _id: ID.incidentSeverity(2),
    name: "SEV-2",
    color: new Color("#ea580c"),
    order: 2,
  }),
};

const alertSeverities = {
  critical: insert(AlertSeverity, {
    _id: ID.alertSeverity(1),
    name: "Critical",
    color: new Color("#dc2626"),
    order: 1,
  }),
  high: insert(AlertSeverity, {
    _id: ID.alertSeverity(2),
    name: "High",
    color: new Color("#ea580c"),
    order: 2,
  }),
};

insert(MetricType, {
  name: MonitorMetricType.ResponseTime,
  unit: "ms",
});
insert(MetricType, {
  name: MonitorMetricType.ExecutionTime,
  unit: "ms",
});

/*
 * Tables the page reads that are intentionally empty in this workspace (no
 * custom fields defined). Registering them marks them as modelled, so they
 * never show up in `unhandled`.
 */
for (const modelType of [MonitorCustomField]) {
  table(modelType);
}

/*
 * Create Monitor reads the project (whether global probes join new monitors)
 * and, on its criteria step, the project's on-call policies, incident roles,
 * people and telemetry services - and, for a telemetry monitor, the
 * infrastructure it can be scoped to: none in this workspace.
 */
table(Project).push({
  _id: PROJECT_ID,
  name: "Acme Commerce",
  doNotAddGlobalProbesByDefaultOnNewMonitors: false,
});

for (const modelType of [
  OnCallDutyPolicy,
  IncidentRole,
  TeamMember,
  Service,
  InventoryItem,
]) {
  table(modelType);
}

// Settings > Monitor Templates: no template but ?template='s, and no saved view of its table.
table(MonitorTemplate);
table(TableView);
table(MonitorSecret);

// The id the fixture answers Create Monitor's create with (a stub page).
const CREATED_MONITOR_ID = ID.monitor(100);
// The row Test Monitor creates (?monitorTest=).
const MONITOR_TEST_ID = "7c000000-0000-4000-8000-000000000001";

/*
 * What the probe says of a private OneUptime status page
 * (EXTERNAL_STATUS_PAGE_ONEUPTIME_PRIVATE_MESSAGE in the Probe).
 */
const EXTERNAL_STATUS_PAGE_PRIVATE_MESSAGE =
  "This status page is private: only people who sign in to it, or who know its password, can read it. Only a public status page can be watched.";

/*
 * One check of the platform team's status page, as the probe reports it
 * (ExternalStatusPageMonitorResponse): the Core group's resources in the
 * page's order, by the names the page gives them. The Orders database is
 * under maintenance while the team's event runs, whatever its monitors'
 * status; the Checkout API is operational. A page that went private
 * reports no components, and why.
 */
function externalStatusPageResponse(data) {
  const { isOnline, responseTimeInMs, failureCause, definition } = data;
  const componentNames =
    componentsMode === "chosen" ? [...CHOSEN_STATUS_PAGE_COMPONENTS] : [];
  if (!isOnline) {
    return {
      isOnline: false,
      isTimeout: false,
      overallStatus: "unknown",
      componentStatuses: [],
      activeIncidentCount: 0,
      responseTimeInMs: responseTimeInMs || 0,
      failureCause,
      componentGroupName: definition.componentGroupName,
      componentNames,
    };
  }
  /*
   * Watching chosen components of the Core group: the Checkout API, the one
   * the page lists, is all the check compares; the Payments API is not on
   * the page; and the incident open on the page's Search is not counted.
   */
  if (componentsMode === "chosen") {
    return {
      isOnline: true,
      overallStatus: "operational",
      componentStatuses: [
        {
          name: "Checkout API",
          status: "operational",
          description: "Operational",
          groupName: "Core / APIs",
        },
      ],
      activeIncidentCount: 0,
      activeIncidentNames: [],
      incidentsOutsideScopeCount: 1,
      unmatchedComponentNames: ["Payments API"],
      responseTimeInMs: responseTimeInMs || 0,
      failureCause: "",
      provider: ExternalStatusPageProviderType.OneUptime,
      componentGroupName: definition.componentGroupName,
      componentNames,
    };
  }
  return {
    isOnline: true,
    overallStatus: "under_maintenance",
    componentStatuses: [
      {
        name: "Checkout API",
        status: "operational",
        description: "Operational",
        groupName: "Core / APIs",
      },
      {
        name: "Orders database",
        status: "under_maintenance",
        description: "Under maintenance: Orders database upgrade",
        groupName: "Core / Databases",
      },
    ],
    activeIncidentCount: 0,
    responseTimeInMs: responseTimeInMs || 0,
    failureCause: "",
    provider: ExternalStatusPageProviderType.OneUptime,
    componentGroupName: definition.componentGroupName,
  };
}

/*
 * ---------------------------------------------------------------------------
 * Monitors
 * ---------------------------------------------------------------------------
 */
const MONITOR_DEFINITIONS = {
  api: {
    number: 1,
    name: "Checkout API",
    description: "Health check of the public checkout API.",
    monitorType: MonitorType.API,
    interval: "*/5 * * * *",
    labels: [labels.checkout, labels.production],
    destination: "https://api.acme-commerce.example/v1/checkout/health",
    minimumProbeAgreement: 2,
    failureCauses: [
      "HTTP 503 Service Unavailable: upstream connect error before headers.",
      "Request timed out after 30 seconds.",
      "HTTP 503 Service Unavailable: upstream connect error before headers.",
    ],
  },
  website: {
    number: 2,
    name: "Storefront",
    description: "The shop's home page, loaded from three regions.",
    monitorType: MonitorType.Website,
    interval: "*/5 * * * *",
    labels: [labels.checkout, labels.production],
    destination: "https://shop.acme-commerce.example/",
    minimumProbeAgreement: 1,
    failureCauses: [
      "HTTP 502 Bad Gateway.",
      "HTTP 502 Bad Gateway.",
      "HTTP 502 Bad Gateway.",
    ],
  },
  ssl: {
    number: 3,
    name: "Storefront TLS certificate",
    description: "Certificate served by shop.acme-commerce.example.",
    monitorType: MonitorType.SSLCertificate,
    interval: "0 * * * *",
    labels: [labels.platform],
    destination: "https://shop.acme-commerce.example",
    minimumProbeAgreement: 1,
    failureCauses: [
      "The certificate has expired.",
      "The certificate has expired.",
      "The certificate has expired.",
    ],
  },
  "incoming-request": {
    number: 4,
    name: "Nightly billing export",
    description: "The billing export posts here when it finishes.",
    monitorType: MonitorType.IncomingRequest,
    interval: "* * * * *",
    labels: [labels.finance],
  },
  "incoming-email": {
    number: 5,
    name: "Payroll run confirmation",
    description: "The payroll provider emails a confirmation every day.",
    monitorType: MonitorType.IncomingEmail,
    interval: "* * * * *",
    labels: [labels.finance],
  },
  server: {
    number: 6,
    name: "orders-db primary host",
    description: "The host running the primary orders database.",
    monitorType: MonitorType.Server,
    interval: "* * * * *",
    labels: [labels.platform, labels.production],
  },
  kubernetes: {
    number: 7,
    name: "Production cluster (eu-west-1)",
    description: "Pod restarts and node pressure on the production cluster.",
    monitorType: MonitorType.Kubernetes,
    interval: "* * * * *",
    labels: [labels.platform, labels.production],
  },
  "network-device": {
    number: 8,
    name: "Core switch sw-core-01",
    description: "Uplinks of the data-centre core switch.",
    monitorType: MonitorType.NetworkDevice,
    interval: "* * * * *",
    labels: [labels.platform],
  },
  manual: {
    number: 9,
    name: "Payment provider",
    description: "Set by the on-call engineer from the provider's own status.",
    monitorType: MonitorType.Manual,
    interval: "* * * * *",
    labels: [labels.checkout],
  },
  /*
   * Watches two of the workspace's probes. Offline: Singapore stopped
   * reporting 15 minutes ago (the monitor went Offline 12 minutes ago, once
   * the probe had been silent for three).
   */
  "probe-status": {
    number: 10,
    name: "Probe health",
    description:
      "Opens an incident when a probe our monitors run on goes offline.",
    monitorType: MonitorType.ProbeStatus,
    interval: undefined,
    labels: [labels.platform],
    watchedProbeNumbers: [1, 3],
    openIncidentTitle: "Probe disconnected: Singapore (ap-southeast-1)",
    openAlertTitle: "Probe disconnected: Singapore (ap-southeast-1)",
  },
  /*
   * Watches the Core group of another team's status page, made with
   * OneUptime (issue #5176). Operational: the page answers, and one of its
   * resources is under maintenance while the team's event runs. Offline:
   * the page has gone private, and every probe says so.
   */
  "external-status-page": {
    number: 11,
    name: "Platform team status",
    description: "The platform team's status page: its Core group.",
    monitorType: MonitorType.ExternalStatusPage,
    interval: "*/5 * * * *",
    labels: [labels.platform],
    statusPageUrl: "https://status.platform.acme-commerce.example",
    componentGroupName: "Core",
    minimumProbeAgreement: 1,
    failureCauses: [
      EXTERNAL_STATUS_PAGE_PRIVATE_MESSAGE,
      EXTERNAL_STATUS_PAGE_PRIVATE_MESSAGE,
      EXTERNAL_STATUS_PAGE_PRIVATE_MESSAGE,
    ],
  },
};

const PROBE_CHECK_TYPES = ["api", "website", "ssl", "external-status-page"];

function scenarioFor(typeKey) {
  if (typeKey !== subjectType) {
    return { status: "operational", flags: new Set(), history: "full" };
  }
  return { status: statusMode, flags: stateFlags, history: historyMode };
}

function createdAtFor(scenario) {
  if (scenario.flags.has("awaiting")) {
    return ago(2 * MINUTE);
  }
  if (scenario.history === "new") {
    return new Date("2026-09-09T08:30:00.000Z");
  }
  return new Date("2026-03-02T09:30:00.000Z");
}

function criteriaInstance(data) {
  const instance = new MonitorCriteriaInstance();
  instance.data = {
    ...instance.data,
    id: data.id,
    name: data.name,
    description: data.description || "",
    monitorStatusId: statuses[data.status].id,
    filterCondition: data.filterCondition || FilterCondition.Any,
    filters: data.filters,
    changeMonitorStatus: true,
    createIncidents: data.status === "offline",
    createAlerts: data.status !== "operational",
    isEnabled: true,
  };
  return instance;
}

function criteriaFor(typeKey) {
  const criteria = new MonitorCriteria();
  let instances = [];
  if (typeKey === "probe-status") {
    instances = [
      criteriaInstance({
        id: "criteria-offline",
        name: "Check if a probe is disconnected",
        status: "offline",
        filters: [
          {
            checkOn: CheckOn.DisconnectedProbes,
            filterType: FilterType.GreaterThan,
            value: 0,
          },
        ],
      }),
      criteriaInstance({
        id: "criteria-online",
        name: "Check if every probe is connected",
        status: "operational",
        filters: [
          {
            checkOn: CheckOn.DisconnectedProbes,
            filterType: FilterType.EqualTo,
            value: 0,
          },
        ],
      }),
    ];
  } else if (typeKey === "incoming-request" || typeKey === "incoming-email") {
    const checkOn =
      typeKey === "incoming-email"
        ? CheckOn.EmailReceivedAt
        : CheckOn.IncomingRequest;
    instances = [
      criteriaInstance({
        id: "criteria-missing",
        name: "Nothing received",
        status: "offline",
        filters: [
          {
            checkOn,
            filterType: FilterType.NotRecievedInMinutes,
            value: typeKey === "incoming-email" ? 1500 : 30,
          },
        ],
      }),
      criteriaInstance({
        id: "criteria-received",
        name: "Received on time",
        status: "operational",
        filters: [
          {
            checkOn,
            filterType: FilterType.RecievedInMinutes,
            value: typeKey === "incoming-email" ? 1500 : 30,
          },
        ],
      }),
    ];
  } else {
    instances = [
      criteriaInstance({
        id: "criteria-offline",
        name: "Offline",
        status: "offline",
        filters: [
          {
            checkOn: CheckOn.IsOnline,
            filterType: FilterType.False,
            value: undefined,
          },
        ],
      }),
      criteriaInstance({
        id: "criteria-online",
        name: "Online",
        status: "operational",
        filters: [
          {
            checkOn: CheckOn.IsOnline,
            filterType: FilterType.True,
            value: undefined,
          },
        ],
      }),
    ];
  }
  criteria.data = { monitorCriteriaInstanceArray: instances };
  return criteria;
}

function stepFor(typeKey, definition, stepNumber) {
  const step = new MonitorStep();
  step.data = {
    ...step.data,
    id: ID.step(definition.number * 10 + stepNumber),
    monitorCriteria: criteriaFor(typeKey),
    requestType: HTTPMethod.GET,
  };
  if (definition.destination) {
    step.data.monitorDestination = CommonURL.fromString(definition.destination);
  }
  if (typeKey === "external-status-page") {
    step.data.externalStatusPageMonitor = {
      statusPageUrl: definition.statusPageUrl,
      provider: ExternalStatusPageProviderType.OneUptime,
      componentGroupName: definition.componentGroupName,
      ...(componentsMode === "chosen"
        ? { componentNames: [...CHOSEN_STATUS_PAGE_COMPONENTS] }
        : {}),
      timeout: 10000,
      retries: 3,
    };
  }
  if (typeKey === "kubernetes") {
    step.data.kubernetesMonitor = {
      ...MonitorStepKubernetesMonitorUtil.getDefault(),
      clusterIdentifier: "prod-eu-west-1",
    };
  }
  if (typeKey === "network-device") {
    step.data.networkDeviceMonitor = {
      networkDeviceId: ID.networkDevice(1),
    };
  }
  if (typeKey === "probe-status") {
    // ?state=no-probes: a Probe Status monitor that watches no probe.
    step.data.probeStatusMonitor = {
      probeIds: scenarioFor(typeKey).flags.has("no-probes")
        ? []
        : definition.watchedProbeNumbers.map((number) => {
            return ID.probe(number);
          }),
    };
  }
  return step;
}

/*
 * A Probe Status evaluation, as ProbeStatusMonitorEvaluator hands it to the
 * pipeline and MonitorLogUtil writes it (a plain JSON round trip): the
 * watched probes, Singapore disconnected while the monitor is Offline.
 */
function probeStatusLogBody(data) {
  const { monitorId, steps, current, at } = data;
  const isDown = current.status === "offline";
  const definition = MONITOR_DEFINITIONS["probe-status"];
  const probes = definition.watchedProbeNumbers.map((number) => {
    const probeDefinition = PROBE_DEFINITIONS.find((item) => {
      return item.number === number;
    });
    const isConnected = !(isDown && number === 3);
    return {
      probeId: ID.probe(number),
      probeName: probeDefinition.name,
      isGlobalProbe: false,
      isConnected,
      lastAliveAt: (isConnected
        ? ago(20 * SECOND)
        : ago(15 * MINUTE)
      ).toISOString(),
    };
  });
  const connectedProbeCount = probes.filter((probe) => {
    return probe.isConnected;
  }).length;
  const disconnectedProbeCount = probes.length - connectedProbeCount;

  return {
    projectId: PROJECT_ID,
    monitorId,
    monitorStepId: steps.data.monitorStepsInstanceArray[0].data.id,
    probes,
    connectedProbeCount,
    disconnectedProbeCount,
    missingProbeIds: [],
    checkedAt: at.toISOString(),
    evaluationSummary: {
      evaluatedAt: at.toISOString(),
      criteriaResults: [
        {
          criteriaId: isDown ? "criteria-offline" : "criteria-online",
          criteriaName: isDown
            ? "Check if a probe is disconnected"
            : "Check if every probe is connected",
          filterCondition: FilterCondition.Any,
          met: true,
          message: isDown
            ? "Disconnected Probes is 1, which is greater than 0. Singapore (ap-southeast-1) is disconnected."
            : "Disconnected Probes is 0, which is equal to 0. All 2 probes are connected.",
          filters: [
            {
              checkOn: CheckOn.DisconnectedProbes,
              filterType: isDown ? FilterType.GreaterThan : FilterType.EqualTo,
              message: isDown
                ? "1 of 2 probes disconnected: Singapore (ap-southeast-1)."
                : "0 of 2 probes disconnected.",
              met: true,
            },
          ],
        },
      ],
      events: [],
    },
  };
}

function stepsFor(typeKey, definition) {
  if (typeKey === "manual") {
    return undefined;
  }
  const steps = new MonitorSteps();
  const count = typeKey === "kubernetes" ? 2 : 1;
  const instances = [];
  for (let index = 1; index <= count; index++) {
    instances.push(stepFor(typeKey, definition, index));
  }
  steps.data = {
    monitorStepsInstanceArray: instances,
    defaultMonitorStatusId: statuses.operational.id,
  };
  return steps;
}

/*
 * Past status changes, as [start, duration, status]. Every monitor with a
 * full or flapping history has these; a new one keeps those after it was
 * created.
 */
const PAST_OUTAGES = [
  {
    start: new Date("2026-07-12T14:05:00.000Z"),
    minutes: 42,
    status: "offline",
  },
  {
    start: new Date("2026-08-04T03:10:00.000Z"),
    minutes: 180,
    status: "degraded",
  },
  {
    start: new Date("2026-08-29T09:40:00.000Z"),
    minutes: 75,
    status: "offline",
  },
  {
    start: new Date("2026-09-12T17:20:00.000Z"),
    minutes: 18,
    status: "degraded",
  },
];

// The change that started today's "Operational for 3 days, 4 hours".
const LAST_RECOVERY = ago(3 * DAY + 4 * HOUR + 12 * MINUTE);
const LAST_DEGRADATION_MINUTES = 35;

// "disabled": when monitoring was turned off, as the probes last ran.
const MONITORING_TURNED_OFF_AGO = 6 * HOUR;

/*
 * Monitoring turned off at turnedOffAt, as MonitorStatusTimelineService
 * records it (issue #6480): the status held then starts a row of its own
 * marked isMonitoringOff, and so does any status set after it.
 */
function withMonitoringTurnedOff(segments, turnedOffAt) {
  const result = [];
  for (const segment of segments) {
    if ((segment.end || NOW).getTime() <= turnedOffAt.getTime()) {
      result.push(segment);
    } else if (segment.start.getTime() >= turnedOffAt.getTime()) {
      result.push({ ...segment, isMonitoringOff: true });
    } else {
      result.push({ ...segment, end: turnedOffAt });
      result.push({
        status: segment.status,
        start: turnedOffAt,
        end: segment.end,
        isMonitoringOff: true,
      });
    }
  }
  return result;
}

/*
 * The status changes of one monitor, oldest first: [{ status, start, end,
 * isMonitoringOff }], the last one still open (end undefined).
 */
function buildSegments(scenario, createdAt) {
  const outages = [];

  if (!scenario.flags.has("awaiting")) {
    for (const outage of PAST_OUTAGES) {
      if (outage.start.getTime() > createdAt.getTime()) {
        outages.push(outage);
      }
    }

    if (scenario.history === "flapping") {
      /*
       * An outage every 6h40m from a day after creation to four days ago,
       * 8 to 27 minutes long, alternating Offline and Degraded.
       */
      let start = new Date(createdAt.getTime() + DAY);
      let index = 0;
      while (start.getTime() < ago(4 * DAY).getTime()) {
        const overlapsFixed = PAST_OUTAGES.some((outage) => {
          return Math.abs(outage.start.getTime() - start.getTime()) < 6 * HOUR;
        });
        if (!overlapsFixed) {
          outages.push({
            start,
            minutes: 8 + ((index * 7) % 20),
            status: index % 3 === 0 ? "degraded" : "offline",
          });
        }
        start = new Date(start.getTime() + 6 * HOUR + 40 * MINUTE);
        index += 1;
      }
    }

    outages.push({
      start: new Date(
        LAST_RECOVERY.getTime() - LAST_DEGRADATION_MINUTES * MINUTE,
      ),
      minutes: LAST_DEGRADATION_MINUTES,
      status: "degraded",
    });
  }

  outages.sort((left, right) => {
    return left.start.getTime() - right.start.getTime();
  });

  const changes = [{ status: "operational", at: createdAt }];
  for (const outage of outages) {
    changes.push({ status: outage.status, at: outage.start });
    changes.push({
      status: "operational",
      at: new Date(outage.start.getTime() + outage.minutes * MINUTE),
    });
  }

  if (!scenario.flags.has("awaiting")) {
    if (scenario.status === "offline") {
      changes.push({ status: "offline", at: ago(12 * MINUTE) });
    }
    if (scenario.status === "degraded") {
      changes.push({ status: "degraded", at: ago(25 * MINUTE) });
    }
  }

  const segments = changes.map((change, index) => {
    const next = changes[index + 1];
    return {
      status: change.status,
      start: change.at,
      end: next ? next.at : undefined,
    };
  });

  return scenario.flags.has("disabled")
    ? withMonitoringTurnedOff(segments, ago(MONITORING_TURNED_OFF_AGO))
    : segments;
}

/*
 * One probe's latest result for one step, as MonitorResource writes it into
 * MonitorProbe.lastMonitoringLog (a JSON column, so dates are strings).
 */
function probeResult(data) {
  const result = {
    projectId: PROJECT_ID,
    monitorId: data.monitorId,
    probeId: data.probeId,
    monitorStepId: data.stepId,
    monitorDestination: data.destination,
    monitoredAt: data.monitoredAt.toISOString(),
    isOnline: data.isOnline,
    failureCause: data.isOnline ? "" : data.failureCause,
  };
  if (data.responseTimeInMs !== undefined) {
    result.responseTimeInMs = data.responseTimeInMs;
  }
  if (data.responseCode !== undefined) {
    result.responseCode = data.responseCode;
    result.responseHeaders = {
      "content-type": "application/json",
      server: "envoy",
    };
    result.responseBody = data.isOnline
      ? { status: "ok", version: "2026.09.21-1" }
      : "upstream connect error or disconnect/reset before headers";
  }
  if (data.sslResponse) {
    result.sslResponse = data.sslResponse;
  }
  if (data.externalStatusPageResponse) {
    result.externalStatusPageResponse = data.externalStatusPageResponse;
  }
  return result;
}

/*
 * When the probes of a monitor last ran, for each scenario. Offsets are per
 * probe, so the newest result is always Frankfurt's.
 */
function lastRunAgo(scenario) {
  if (scenario.flags.has("probes-off")) {
    return 2 * DAY;
  }
  if (scenario.flags.has("disabled")) {
    return MONITORING_TURNED_OFF_AGO;
  }
  if (scenario.flags.has("disconnected")) {
    return 52 * MINUTE;
  }
  if (scenario.flags.has("stale")) {
    return 38 * MINUTE;
  }
  if (scenario.flags.has("maintenance")) {
    return 25 * MINUTE;
  }
  return 41 * SECOND;
}

/*
 * While a probe-check monitor is Offline, N. Virginia's checks time out and
 * the others get a fast error response. A timeout records no response time;
 * an error response records how long it took (MonitorMetricUtil writes the
 * metric whenever a check has a response time, whatever its verdict).
 */
const TIMEOUT_PROBE_INDEX = 1;

function errorResponseTimeInMs(index) {
  return 94 + index * 11;
}

/*
 * "one-disconnected" loses Singapore: a probe that went offline three days
 * ago while Frankfurt and N. Virginia kept reporting. Only a probe's own
 * claim moves its nextPingAt forward, so that stays three days in the past
 * too, next to the others' future ones.
 */
const LOST_PROBE_INDEX = 2;
const LOST_PROBE_RUN_AGO = 3 * DAY + 2 * HOUR;

/*
 * A "stale" Kubernetes monitor: the worker still queues an evaluation every
 * minute, but the newest one in MonitorLog is this old.
 */
const STALE_EVALUATION_AGO = 14 * MINUTE;

function isLostProbe(scenario, index) {
  return scenario.flags.has("one-disconnected") && index === LOST_PROBE_INDEX;
}

// When one probe last ran; the newest result is always Frankfurt's.
function probeRunAgo(scenario, index) {
  if (isLostProbe(scenario, index)) {
    return LOST_PROBE_RUN_AGO;
  }
  return lastRunAgo(scenario) + index * 3 * SECOND;
}

function evaluationSummary(data) {
  const isDown = data.status === "offline";
  const filters = [
    {
      checkOn: CheckOn.IsOnline,
      filterType: isDown ? FilterType.False : FilterType.True,
      message: isDown ? "The check failed." : "The check succeeded.",
      met: true,
    },
  ];
  const events = [];
  if (isDown && data.withEvents) {
    events.push({
      type: "monitor-status-changed",
      title: "Status changed to Offline",
      at: data.at.toISOString(),
    });
  }
  return {
    evaluatedAt: data.at.toISOString(),
    criteriaResults: [
      {
        criteriaId: isDown ? "criteria-offline" : "criteria-online",
        criteriaName: isDown ? "Offline" : "Online",
        filterCondition: FilterCondition.Any,
        met: true,
        message: isDown
          ? "Offline matched: the check failed."
          : "Online matched: the check succeeded.",
        filters,
      },
    ],
    events,
  };
}

const monitors = {};
const segmentsByMonitorId = {};
const secretKeys = {};

function defineMonitor(typeKey) {
  const definition = MONITOR_DEFINITIONS[typeKey];
  const scenario = scenarioFor(typeKey);
  const monitorId = ID.monitor(definition.number);
  const createdAt = createdAtFor(scenario);
  const segments = buildSegments(scenario, createdAt);
  const current = segments[segments.length - 1];
  const isAwaiting = scenario.flags.has("awaiting");
  const steps = stepsFor(typeKey, definition);
  const secretKey = new ObjectID(ID.secret(definition.number));

  segmentsByMonitorId[monitorId] = segments;
  secretKeys[typeKey] = secretKey.toString();

  const record = {
    _id: monitorId,
    name: definition.name,
    description: definition.description,
    monitorType: definition.monitorType,
    labels: definition.labels,
    createdAt,
    currentMonitorStatusId: statuses[current.status].id,
    currentMonitorStatus: statuses[current.status],
    monitoringInterval: definition.interval,
    monitorSteps: steps,
    minimumProbeAgreement: definition.minimumProbeAgreement,
    disableActiveMonitoring: scenario.flags.has("disabled"),
    disableActiveMonitoringBecauseOfManualIncident: false,
    disableActiveMonitoringBecauseOfScheduledMaintenanceEvent:
      scenario.flags.has("maintenance"),
    isNoProbeEnabledOnThisMonitor:
      PROBE_CHECK_TYPES.includes(typeKey) &&
      (scenario.flags.has("probes-off") || scenario.flags.has("no-probes")),
    isAllProbesDisconnectedFromThisMonitor:
      PROBE_CHECK_TYPES.includes(typeKey) && scenario.flags.has("disconnected"),
    incomingRequestSecretKey:
      typeKey === "incoming-request" ? secretKey : undefined,
    incomingEmailSecretKey:
      typeKey === "incoming-email" ? secretKey : undefined,
    serverMonitorSecretKey: typeKey === "server" ? secretKey : undefined,
    keepResponseContent: typeKey === subjectType ? keepsResponseContent : true,
    customFields: {},
  };

  if (typeKey === "incoming-request" && !isAwaiting) {
    /*
     * The latest request as the server hands it to people (#6402): cut as
     * the monitor's logs are - its token masked - and with no headers or
     * body at all when the monitor keeps no request content
     * (?content=off).
     */
    const keepsRequestContent =
      typeKey === subjectType ? keepsResponseContent : true;

    record.incomingMonitorRequest = {
      projectId: PROJECT_ID,
      monitorId,
      requestMethod: HTTPMethod.POST,
      ...(keepsRequestContent
        ? {
            requestHeaders: {
              "content-type": "application/json",
              "user-agent": "billing-export/2.3",
              authorization: "[REDACTED]",
            },
            requestBody: { job: "nightly-billing-export", rows: 18234 },
          }
        : { isResponseContentOmitted: true }),
      incomingRequestReceivedAt: ago(7 * MINUTE).toISOString(),
      checkedAt: ago(40 * SECOND).toISOString(),
    };
    record.incomingRequestMonitorHeartbeatCheckedAt = ago(40 * SECOND);
  }

  if (typeKey === "incoming-email" && !isAwaiting) {
    const receivedAt = ago(2 * HOUR + 14 * MINUTE);
    record.incomingEmailMonitorLastEmailReceivedAt = receivedAt;
    record.incomingEmailMonitorHeartbeatCheckedAt = ago(40 * SECOND);
    record.incomingEmailMonitorRequest = {
      projectId: PROJECT_ID,
      monitorId,
      emailFrom: "notifications@payroll-provider.example",
      emailTo: `monitor-${secretKey.toString()}@inbound.acme-commerce.example`,
      emailSubject: "Payroll run 2026-09-21 completed",
      emailBody: "The payroll run for Acme Commerce completed at 09:44 UTC.",
      emailReceivedAt: receivedAt.toISOString(),
      checkedAt: ago(40 * SECOND).toISOString(),
    };
  }

  if (typeKey === "server" && !isAwaiting) {
    const receivedAt = ago(38 * SECOND);
    record.serverMonitorRequestReceivedAt = receivedAt;
    record.serverMonitorResponse = {
      projectId: PROJECT_ID,
      monitorId,
      hostname: "orders-db-01.eu-west-1.acme.internal",
      requestReceivedAt: receivedAt.toISOString(),
      onlyCheckRequestReceivedAt: false,
      basicInfrastructureMetrics: {
        cpuMetrics: { percentUsed: 37.4, cores: 8 },
        memoryMetrics: {
          total: 34359738368,
          used: 21234298880,
          free: 13125439488,
          percentUsed: 61.8,
          percentFree: 38.2,
        },
        diskMetrics: [
          {
            diskPath: "/",
            total: 214748364800,
            used: 116178779136,
            free: 98569585664,
            percentUsed: 54.1,
            percentFree: 45.9,
          },
        ],
      },
      processes: [
        {
          pid: 1182,
          name: "postgres",
          command: "/usr/lib/postgresql/16/bin/postgres",
          cpuPercent: 21.3,
          memoryPercent: 38.5,
        },
        {
          pid: 944,
          name: "pgbouncer",
          command: "/usr/sbin/pgbouncer /etc/pgbouncer/pgbouncer.ini",
          cpuPercent: 2.1,
          memoryPercent: 0.4,
        },
      ],
    };
  }

  if (typeKey === "kubernetes" && !isAwaiting) {
    /*
     * The worker writes this stamp when it queues an evaluation, so it
     * keeps moving even when "stale" evaluations stop landing in MonitorLog
     * (see STALE_EVALUATION_AGO below).
     */
    record.telemetryMonitorLastMonitorAt = ago(40 * SECOND);
    record.telemetryMonitorNextMonitorAt = fromNow(20 * SECOND);
  }

  monitors[typeKey] = insert(Monitor, record);

  // The status timeline: every change of this monitor, oldest first.
  for (const segment of segments) {
    insert(MonitorStatusTimeline, {
      monitorId: new ObjectID(monitorId),
      monitorStatusId: statuses[segment.status].id,
      monitorStatus: statuses[segment.status],
      startsAt: segment.start,
      endsAt: segment.end,
      isMonitoringOff: segment.isMonitoringOff === true,
      createdAt: segment.start,
    });
  }

  if (PROBE_CHECK_TYPES.includes(typeKey)) {
    defineProbes({ typeKey, definition, scenario, monitorId, steps, current });
  } else if (typeKey === "incoming-email" && !isAwaiting) {
    defineIncomingEmailLogs({ monitorId, record, current });
  } else if (
    !isAwaiting &&
    typeKey !== "manual" &&
    // A Probe Status monitor that watches no probe is never evaluated.
    !(typeKey === "probe-status" && scenario.flags.has("no-probes"))
  ) {
    // One evaluation per run for everything that is not a probe check.
    const at =
      typeKey === "kubernetes" && scenario.flags.has("stale")
        ? ago(STALE_EVALUATION_AGO)
        : record.telemetryMonitorLastMonitorAt ||
          record.serverMonitorRequestReceivedAt ||
          record.incomingMonitorRequest?.checkedAt ||
          record.incomingEmailMonitorHeartbeatCheckedAt ||
          ago(35 * SECOND);
    insert(MonitorLog, {
      monitorId: new ObjectID(monitorId),
      time: new Date(at),
      logBody:
        typeKey === "probe-status"
          ? probeStatusLogBody({
              monitorId,
              steps,
              current,
              at: new Date(at),
            })
          : {
              monitorId,
              evaluationSummary: evaluationSummary({
                status: current.status,
                at: new Date(at),
                withEvents: false,
              }),
            },
    });
  }

  defineOwners(typeKey, monitorId);
  defineFeed(typeKey, monitorId, createdAt, segments);
  defineIncidents(typeKey, monitorId, segments);
}

/*
 * The incoming email monitor's MonitorLog rows, shaped the way the server
 * writes them: one per email (Telemetry's processIncomingEmailFromQueue) and
 * one per scheduled "has an email arrived lately?" check, which carries a
 * copy of the last email. The newest row is that check, as the overview's
 * evaluation read expects. The recipient is masked, as ingest masks it.
 */
function defineIncomingEmailLogs(data) {
  const { monitorId, record, current } = data;
  const lastEmail = record.incomingEmailMonitorRequest;
  const checkedAt = new Date(record.incomingEmailMonitorHeartbeatCheckedAt);
  const receivedAt = new Date(lastEmail.emailReceivedAt);
  const dayBefore = new Date(receivedAt.getTime() - 24 * HOUR);
  const maskedTo = "monitor-[REDACTED]@inbound.acme-commerce.example";

  const email = (subject, body, at) => {
    return {
      ...lastEmail,
      emailTo: maskedTo,
      emailSubject: subject,
      emailBody: body,
      emailHeaders: {
        From: `Payroll Provider <${lastEmail.emailFrom}>`,
        To: maskedTo,
        Subject: subject,
        "Content-Type": "text/plain; charset=utf-8",
      },
      emailReceivedAt: at.toISOString(),
      checkedAt: at.toISOString(),
      onlyCheckForIncomingEmailReceivedAt: false,
    };
  };

  const lastEmailBody = email(
    lastEmail.emailSubject,
    lastEmail.emailBody,
    receivedAt,
  );

  insert(MonitorLog, {
    monitorId: new ObjectID(monitorId),
    time: checkedAt,
    logBody: {
      ...lastEmailBody,
      checkedAt: checkedAt.toISOString(),
      onlyCheckForIncomingEmailReceivedAt: true,
      evaluationSummary: evaluationSummary({
        status: current.status,
        at: checkedAt,
        withEvents: false,
      }),
    },
  });

  insert(MonitorLog, {
    monitorId: new ObjectID(monitorId),
    time: receivedAt,
    logBody: {
      ...lastEmailBody,
      evaluationSummary: evaluationSummary({
        status: "operational",
        at: receivedAt,
        withEvents: false,
      }),
    },
  });

  insert(MonitorLog, {
    monitorId: new ObjectID(monitorId),
    time: dayBefore,
    logBody: {
      ...email(
        "Payroll run 2026-09-20 completed",
        "The payroll run for Acme Commerce completed at 09:41 UTC.",
        dayBefore,
      ),
      evaluationSummary: evaluationSummary({
        status: "operational",
        at: dayBefore,
        withEvents: false,
      }),
    },
  });
}

function defineProbes(data) {
  const { typeKey, definition, scenario, monitorId, steps, current } = data;
  if (scenario.flags.has("no-probes")) {
    return;
  }
  const stepId = steps.data.monitorStepsInstanceArray[0].data.id;
  const isAwaiting = scenario.flags.has("awaiting");
  const isDown = current.status === "offline";
  const isSlow = current.status === "degraded";

  PROBE_DEFINITIONS.forEach((probeDefinition, index) => {
    const probeId = ID.probe(probeDefinition.number);
    const monitoredAt = ago(probeRunAgo(scenario, index));
    const isEnabled = !scenario.flags.has("probes-off");
    const probe = make(Probe, {
      _id: probeId,
      name: probeDefinition.name,
      connectionStatus:
        scenario.flags.has("disconnected") || isLostProbe(scenario, index)
          ? ProbeConnectionStatus.Disconnected
          : ProbeConnectionStatus.Connected,
    });

    let lastMonitoringLog = undefined;
    if (!isAwaiting) {
      // A status page that went private answers every probe, at once.
      const isTimeout =
        isDown &&
        index === TIMEOUT_PROBE_INDEX &&
        typeKey !== "external-status-page";
      const responseTimeInMs = isTimeout
        ? undefined
        : isDown
          ? errorResponseTimeInMs(index)
          : isSlow
            ? probeDefinition.slowResponseTimeInMs
            : probeDefinition.responseTimeInMs;
      lastMonitoringLog = {
        [stepId]: probeResult({
          monitorId,
          probeId,
          stepId,
          destination: definition.destination,
          monitoredAt,
          isOnline: !isDown,
          failureCause: definition.failureCauses[index],
          responseTimeInMs,
          responseCode:
            typeKey === "ssl" || typeKey === "external-status-page" || isTimeout
              ? undefined
              : isDown
                ? 503
                : 200,
          externalStatusPageResponse:
            typeKey === "external-status-page"
              ? externalStatusPageResponse({
                  isOnline: !isDown,
                  responseTimeInMs,
                  failureCause: definition.failureCauses[index],
                  definition,
                })
              : undefined,
          sslResponse:
            typeKey === "ssl"
              ? {
                  isValidCertificate: true,
                  isSelfSigned: false,
                  commonName: "shop.acme-commerce.example",
                  issuer: "R11 (Let's Encrypt)",
                  organization: "Acme Commerce",
                  createdAt: ago(67 * DAY).toISOString(),
                  expiresAt: fromNow(23 * DAY).toISOString(),
                }
              : undefined,
        }),
      };
    }

    insert(MonitorProbe, {
      monitorId: new ObjectID(monitorId),
      probeId: new ObjectID(probeId),
      probe,
      isEnabled,
      // A probe claims the job just before it reports the result.
      lastPingAt: isAwaiting
        ? ago(90 * SECOND)
        : new Date(monitoredAt.getTime() - 2 * SECOND),
      nextPingAt: isAwaiting
        ? fromNow(3 * MINUTE)
        : new Date(monitoredAt.getTime() + 5 * MINUTE),
      lastMonitoringLog,
      createdAt: new Date("2026-03-02T09:30:00.000Z"),
    });

    if (!isAwaiting) {
      // Two evaluations per probe, newest first.
      for (const offset of [0, 5 * MINUTE]) {
        const at = new Date(monitoredAt.getTime() - offset);
        /*
         * An external status page's log row carries the check it judged,
         * as the server writes it, so View Summary shows what the page
         * said (MonitorLogSummaryUtil reads a probe check by its
         * monitorStepId).
         */
        const checked =
          typeKey === "external-status-page"
            ? lastMonitoringLog[stepId]
            : undefined;
        insert(MonitorLog, {
          monitorId: new ObjectID(monitorId),
          time: at,
          logBody: {
            ...(checked ? { ...checked, monitoredAt: at.toISOString() } : {}),
            monitorId,
            probeId,
            evaluationSummary: evaluationSummary({
              status: offset === 0 ? current.status : "operational",
              at,
              withEvents: offset === 0 && index === 0,
            }),
          },
        });
      }
    }
  });
}

function defineOwners(typeKey, monitorId) {
  // The network device has nobody assigned, so its hero offers "Add owners".
  if (typeKey === "network-device") {
    return;
  }
  insert(MonitorOwnerUser, {
    monitorId: new ObjectID(monitorId),
    userId: people.maya.id,
    user: people.maya,
    createdAt: new Date("2026-03-02T09:31:00.000Z"),
  });
  insert(MonitorOwnerUser, {
    monitorId: new ObjectID(monitorId),
    userId: people.sam.id,
    user: people.sam,
    createdAt: new Date("2026-03-02T09:32:00.000Z"),
  });
  insert(MonitorOwnerTeam, {
    monitorId: new ObjectID(monitorId),
    teamId: team.id,
    team,
    createdAt: new Date("2026-03-02T09:33:00.000Z"),
  });
}

function defineFeed(typeKey, monitorId, createdAt, segments) {
  const name = MONITOR_DEFINITIONS[typeKey].name;
  insert(MonitorFeed, {
    monitorId: new ObjectID(monitorId),
    monitorFeedEventType: MonitorFeedEventType.MonitorCreated,
    feedInfoInMarkdown: `**${name}** was created by **Maya Chen**.`,
    displayColor: new Color("#6366f1"),
    user: people.maya,
    postedAt: createdAt,
    createdAt,
  });
  insert(MonitorFeed, {
    monitorId: new ObjectID(monitorId),
    monitorFeedEventType: MonitorFeedEventType.OwnerTeamAdded,
    feedInfoInMarkdown: "**Checkout SRE** was added as an owner.",
    displayColor: new Color("#6366f1"),
    user: people.maya,
    postedAt: new Date(createdAt.getTime() + 30 * SECOND),
    createdAt: new Date(createdAt.getTime() + 30 * SECOND),
  });
  // The last few status changes, as the server posts them.
  for (const segment of segments.slice(1).slice(-4)) {
    const status = STATUS_DEFINITIONS[segment.status];
    insert(MonitorFeed, {
      monitorId: new ObjectID(monitorId),
      monitorFeedEventType: MonitorFeedEventType.MonitorStatusChanged,
      feedInfoInMarkdown: `Status changed to **${status.name}**.`,
      displayColor: new Color(status.color),
      postedAt: segment.start,
      createdAt: segment.start,
    });
  }
}

let incidentCounter = 0;

function defineIncidents(typeKey, monitorId, segments) {
  const monitorRef = make(Monitor, {
    _id: monitorId,
    name: MONITOR_DEFINITIONS[typeKey].name,
  });
  const name = MONITOR_DEFINITIONS[typeKey].name;

  // Every past Offline spell raised an incident that has since resolved.
  for (const segment of segments) {
    if (segment.status !== "offline" || !segment.end) {
      continue;
    }
    if (segment.end.getTime() - segment.start.getTime() < 30 * MINUTE) {
      continue;
    }
    incidentCounter += 1;
    insert(Incident, {
      _id: ID.incident(incidentCounter),
      title: `${name} is down`,
      declaredAt: segment.start,
      createdAt: segment.start,
      incidentSeverity: incidentSeverities.sev2,
      currentIncidentState: incidentStates.resolved,
      currentIncidentStateId: incidentStates.resolved.id,
      monitors: [monitorRef],
    });
  }

  const current = segments[segments.length - 1];
  if (current.status !== "offline") {
    return;
  }

  // Offline right now: one incident and one alert are still open.
  insert(Incident, {
    _id: ID.incident(1042),
    title:
      MONITOR_DEFINITIONS[typeKey].openIncidentTitle ||
      `${name} is returning 503s`,
    declaredAt: ago(11 * MINUTE),
    createdAt: ago(11 * MINUTE),
    incidentSeverity: incidentSeverities.sev1,
    currentIncidentState: incidentStates.created,
    currentIncidentStateId: incidentStates.created.id,
    monitors: [monitorRef],
  });
  insert(Alert, {
    _id: ID.alert(311),
    title:
      MONITOR_DEFINITIONS[typeKey].openAlertTitle ||
      `${name} health check failing`,
    createdAt: ago(12 * MINUTE),
    alertSeverity: alertSeverities.critical,
    currentAlertState: alertStates.acknowledged,
    currentAlertStateId: alertStates.acknowledged.id,
    monitorId: new ObjectID(monitorId),
    monitor: monitorRef,
  });
}

// Alerts is read by the open-work card even when nothing is open.
table(Alert);
table(Incident);

for (const typeKey of TYPE_KEYS) {
  defineMonitor(typeKey);
}

/*
 * ?sites=stores: the project's network sites (#22009). The Dashboard's
 * header, which this page does without, asks the server which products the
 * project uses; the answer it left in the browser says Network, as it does
 * for a project with a site.
 */
if (sitesMode === "stores") {
  const stores = [
    "Great Lakes",
    "Chicago Loop",
    "Indianapolis",
    "Milwaukee Third Ward",
  ].map((name, index) => {
    return insert(NetworkSite, { _id: ID.networkSite(index + 1), name });
  });
  const subject = table(Monitor).find((record) => {
    return record._id === ID.monitor(MONITOR_DEFINITIONS[subjectType].number);
  });
  Object.assign(subject, { siteId: stores[2].id, site: stores[2] });

  window.localStorage.setItem(
    `${REMEMBERED_PROJECT_PRODUCTS_KEY_PREFIX}${PROJECT_ID}`,
    JSON.stringify(
      toProjectProductsAnswerJSON({
        ...getEmptyProjectProductsAnswer(),
        usage: { [ProductKey.Network]: ProductUsage.InUse },
      }),
    ),
  );
}

/*
 * ?criteria=: the telemetry monitor whose Criteria page is the real one. Its
 * criteria are what Create Monitor stores for the Too many errors recipe
 * (the recipe's own code builds them), with "several" adding a second rule
 * that declares an incident above 100.
 */
const TELEMETRY_MONITOR_ID = ID.monitor(200);
const TELEMETRY_MONITOR_NAME = "Checkout logs";

/*
 * ?criteria=owners: the role the incident's criteria give Sam Rivera, and
 * the incident's owners and the alert's (#13790) - people the reader, who
 * is not the server's master admin, may not read from the User model.
 */
const incidentCommander =
  criteriaMode === "owners"
    ? insert(IncidentRole, {
        name: "Incident Commander",
        color: new Color("#dc2626"),
        canAssignMultipleUsers: false,
      })
    : null;

function telemetryRuleSteps(mode) {
  const steps = MonitorSteps.getDefaultMonitorSteps({
    monitorType: MonitorType.Logs,
    monitorName: TELEMETRY_MONITOR_NAME,
    defaultMonitorStatusId: statuses.operational.id,
    onlineMonitorStatusId: statuses.operational.id,
    offlineMonitorStatusId: statuses.offline.id,
    defaultIncidentSeverityId: incidentSeverities.sev1.id,
    defaultAlertSeverityId: alertSeverities.high.id,
  });
  const step = applyRecipe({
    monitorStep: steps.data.monitorStepsInstanceArray[0],
    recipe: getRecipe(TelemetryRuleRecipeKey.ErrorLogs),
    seeds: {
      monitorName: TELEMETRY_MONITOR_NAME,
      operationalStatusId: statuses.operational.id,
      degradedStatusId: statuses.degraded.id,
      offlineStatusId: statuses.offline.id,
      incidentSeverityId: incidentSeverities.sev1.id,
      alertSeverityId: alertSeverities.high.id,
    },
    translator: createTranslator(undefined, "en"),
  });

  if (mode === "several" || mode === "owners") {
    const instances =
      step.data.monitorCriteria.data.monitorCriteriaInstanceArray;
    const second = MonitorCriteriaInstance.clone(instances[0]);
    second.data = {
      ...second.data,
      id: "criteria-incident",
      name: "Log Count is above 100",
      monitorStatusId: statuses.offline.id,
      createIncidents: true,
      createAlerts: false,
      filters: second.data.filters.map((filter) => {
        return { ...filter, value: 100 };
      }),
      incidents: [
        {
          id: "incident-1",
          title: `${TELEMETRY_MONITOR_NAME}: errors are piling up`,
          description: "",
          incidentSeverityId: incidentSeverities.sev1.id,
          autoResolveIncident: true,
          onCallPolicyIds: [],
          ...(mode === "owners"
            ? {
                ownerUserIds: [people.sam.id, people.jordan.id],
                ownerTeamIds: [team.id],
                incidentMemberRoles: [
                  { roleId: incidentCommander.id, userId: people.sam.id },
                ],
              }
            : {}),
        },
      ],
      alerts: [],
    };

    // "owners": the alert the first rule raises is Maya's.
    if (mode === "owners") {
      for (const alert of instances[0].data.alerts || []) {
        alert.ownerUserIds = [people.maya.id];
      }
    }
    step.data.monitorCriteria.data.monitorCriteriaInstanceArray = [
      second,
      ...instances,
    ];
  }

  steps.setMonitorStepsInstanceArray([step]);
  return steps;
}

if (criteriaMode) {
  insert(Monitor, {
    _id: TELEMETRY_MONITOR_ID,
    name: TELEMETRY_MONITOR_NAME,
    description: "Error and fatal logs of the checkout service.",
    monitorType: MonitorType.Logs,
    labels: [],
    createdAt: ago(9 * DAY),
    currentMonitorStatusId: statuses.operational.id,
    currentMonitorStatus: statuses.operational,
    monitoringInterval: "* * * * *",
    monitorSteps: telemetryRuleSteps(criteriaMode),
    disableActiveMonitoring: false,
    disableActiveMonitoringBecauseOfManualIncident: false,
    disableActiveMonitoringBecauseOfScheduledMaintenanceEvent: false,
    customFields: {},
  });
}

fixture.telemetryMonitorId = TELEMETRY_MONITOR_ID;

/*
 * ?template=: the template, and what each monitor linked to it lacks of it
 * (#16490). A monitor holds a copy of its template's criteria, and an edit of
 * the template reaches it when somebody syncs.
 */
const MONITOR_TEMPLATE_ID = uuid("74000000", 1);
const templateLinks = [];
// "many": linked monitors the fixture has no rows of, only their numbers.
const UNSEEN_LINKS =
  templateMode === "many"
    ? { linked: 23422, lackCriteria: 22904 }
    : { linked: 0, lackCriteria: 0 };
const LINKED_MONITORS = 3 + UNSEEN_LINKS.linked;

// An API monitor's steps that open an alert when it is offline, and an incident if they say so.
function templatedSteps({ destination, opensIncident }) {
  const steps = stepsFor("api", {
    ...MONITOR_DEFINITIONS.api,
    destination,
  });
  const step = steps.data.monitorStepsInstanceArray[0];
  const offline =
    step.data.monitorCriteria.data.monitorCriteriaInstanceArray[0];
  const title = "{{monitorName}} is offline";

  offline.data = {
    ...offline.data,
    createIncidents: opensIncident,
    incidents: opensIncident
      ? [
          {
            id: "incident-offline",
            title,
            description: "",
            incidentSeverityId: incidentSeverities.sev1.id,
            autoResolveIncident: true,
            onCallPolicyIds: [],
          },
        ]
      : [],
    createAlerts: true,
    alerts: [
      {
        id: "alert-offline",
        title,
        description: "",
        alertSeverityId: alertSeverities.high.id,
        autoResolveAlert: true,
        onCallPolicyIds: [],
      },
    ],
  };
  return steps;
}

if (templateMode) {
  const steps = templatedSteps({
    destination: "https://api.example.com/health",
    opensIncident: true,
  });
  if (templateMode === "keeps") {
    steps.data.monitorStepsInstanceArray[0].data.doNotSyncFields =
      MonitorTemplateSyncFieldUtil.getTargetFields(MonitorType.API).map(
        (field) => {
          return field.path;
        },
      );
  }
  const template = insert(MonitorTemplate, {
    _id: MONITOR_TEMPLATE_ID,
    templateName:
      templateMode === "many"
        ? "Availability of every public storefront, checkout and partner API in all regions"
        : "Public API availability",
    templateDescription: "Every public API answers, checked each minute.",
    monitorName: "",
    monitorType: MonitorType.API,
    monitorSteps: steps,
    monitoringInterval: "* * * * *",
    minimumProbeAgreement: 2,
    labels: [labels.production],
    customFields: {},
    createdAt: ago(200 * DAY),
  });
  const isBehind = templateMode !== "same";

  for (const [number, name, destination, lacksCriteria, lacksInterval] of [
    [1, "Checkout API", null, isBehind, isBehind],
    [
      301,
      "Orders API",
      "https://api.acme-commerce.example/v1/orders",
      isBehind,
      false,
    ],
    [
      302,
      "Search API",
      "https://api.acme-commerce.example/v1/search",
      false,
      false,
    ],
  ]) {
    const id = ID.monitor(number);
    const steps = templatedSteps({
      destination: destination || MONITOR_DEFINITIONS.api.destination,
      opensIncident: !lacksCriteria,
    });
    const record = {
      monitorTemplateId: new ObjectID(MONITOR_TEMPLATE_ID),
      monitorTemplate: template,
      monitorSteps: steps,
      monitoringInterval: lacksInterval ? "*/5 * * * *" : "* * * * *",
      minimumProbeAgreement: 2,
      isArchived: false,
    };
    const subject = table(Monitor).find((monitor) => {
      return String(monitor._id) === id;
    });

    if (subject) {
      Object.assign(subject, record);
    } else {
      insert(Monitor, {
        _id: id,
        name,
        description: "",
        monitorType: MonitorType.API,
        labels: [labels.production],
        createdAt: ago(90 * DAY),
        currentMonitorStatusId: statuses.operational.id,
        currentMonitorStatus: statuses.operational,
        disableActiveMonitoring: false,
        disableActiveMonitoringBecauseOfManualIncident: false,
        disableActiveMonitoringBecauseOfScheduledMaintenanceEvent: false,
        customFields: {},
        ...record,
      });
    }
    templateLinks.push({ id, name, lacksCriteria, lacksInterval });
  }
}

// One monitor's row takes what a sync of `fields` writes.
function syncFromTemplate(link, fields) {
  const record = table(Monitor).find((monitor) => {
    return String(monitor._id) === link.id;
  });
  const isSynced = (field) => {
    return !Array.isArray(fields) || fields.includes(field);
  };

  if (isSynced("monitorSteps")) {
    record.monitorSteps = templatedSteps({
      destination:
        record.monitorSteps.data.monitorStepsInstanceArray[0].data.monitorDestination.toString(),
      opensIncident: true,
    });
    link.lacksCriteria = false;
  }
  if (isSynced("monitoringInterval")) {
    record.monitoringInterval = "* * * * *";
    link.lacksInterval = false;
  }
}

// GET /monitor-template/:id/differences, by what the monitors lack.
function templateDifferences() {
  const areCriteriaSynced =
    templateChange?.status === MonitorTemplateChangeStatus.Completed;
  const lacking = (key, unseen) => {
    const links = templateLinks.filter((link) => {
      return link[key];
    });
    return {
      count: links.length + unseen,
      monitors: links.map((link) => {
        return { id: link.id, name: link.name };
      }),
    };
  };

  return {
    linkedMonitors: LINKED_MONITORS,
    criteria: lacking(
      "lacksCriteria",
      areCriteriaSynced ? 0 : UNSEEN_LINKS.lackCriteria,
    ),
    interval: lacking("lacksInterval", 0),
  };
}

// The change that syncs every linked monitor, once one was asked for.
let templateChange = null;

/*
 * A read of the change: at a third of the way the first times, so that its
 * progress can be seen, and then done, when the monitors have what it brings.
 */
function readTemplateChange() {
  templateChange.reads += 1;
  const isDone = templateChange.reads > 3;
  const processed = isDone ? LINKED_MONITORS : Math.ceil(LINKED_MONITORS / 3);

  if (
    isDone &&
    templateChange.status !== MonitorTemplateChangeStatus.Completed
  ) {
    templateChange.status = MonitorTemplateChangeStatus.Completed;
    templateChange.completedAt = NOW.toISOString();
    for (const link of templateLinks) {
      syncFromTemplate(link, templateChange.settings.sync.fields);
    }
  }
  return templateChangeView(processed);
}

function templateChangeView(processed) {
  const { reads, upToDate, ...change } = templateChange;
  const unchanged = Math.min(upToDate, processed);

  return {
    ...change,
    monitorTemplateId: MONITOR_TEMPLATE_ID,
    monitorTemplateName: table(MonitorTemplate)[0].templateName,
    progress: {
      ...emptyMonitorTemplateChangeProgress(LINKED_MONITORS),
      processed,
      changed: processed - unchanged,
      unchanged,
    },
    lines: [],
    isLinesTruncated: false,
    isStopRequested: false,
    retryableCount: 0,
    isTemplateDeleted: false,
    isAutoImportRulePointed: false,
  };
}

/*
 * What the Dashboard asks of a template (?template=): the changes of its
 * monitors, how they differ from it, and the sync of one of them. Undefined
 * for a request of anything else.
 */
function answerMonitorTemplate(method, path, body) {
  if (!templateMode) {
    return undefined;
  }
  if (method === "GET" && path.endsWith("/active")) {
    return {
      changes:
        templateChange &&
        templateChange.status !== MonitorTemplateChangeStatus.Completed
          ? [templateChangeView(Math.ceil(LINKED_MONITORS / 3))]
          : [],
    };
  }
  if (method === "POST" && path.endsWith("/monitor-template-change/start")) {
    const isCriteria = body.settings.sync.fields.includes("monitorSteps");
    const { criteria, interval } = templateDifferences();

    templateChange = {
      id: uuid("75000000", 1),
      status: MonitorTemplateChangeStatus.Running,
      settings: body.settings,
      createdAt: NOW.toISOString(),
      startedAt: NOW.toISOString(),
      reads: 0,
      upToDate:
        LINKED_MONITORS - (isCriteria ? criteria.count : interval.count),
    };
    return { change: templateChangeView(0) };
  }
  if (method === "GET" && path.includes("/monitor-template-change/change/")) {
    return { change: readTemplateChange() };
  }
  if (method === "GET" && path.endsWith("/differences")) {
    return templateDifferences();
  }

  const link = templateLinks.find((item) => {
    return path.endsWith(`/${item.id}`);
  });

  if (method === "GET" && path.includes("/differences/")) {
    return { criteria: link.lacksCriteria, interval: link.lacksInterval };
  }
  if (method === "POST" && path.includes("/sync-to-monitor/")) {
    syncFromTemplate(link, body.fields);
    return {
      syncedMonitorsCount: 1,
      resolvedIncidentCount: 0,
      resolvedAlertCount: 0,
    };
  }
  return undefined;
}

/*
 * What the list of a template's monitors asks about its rows: when each was
 * checked last and how long that took (#12427), and which of them share a
 * name (#11021).
 */
function answerMonitorList(method, path, url) {
  if (method === "POST" && path.endsWith("/monitor/list-telemetry")) {
    return {
      monitors: templateLinks.map((link, index) => {
        return {
          monitorId: link.id,
          lastCheckedAt: ago((20 + 15 * index) * SECOND).toISOString(),
          responseTimeInMs: 148 + 27 * index,
        };
      }),
    };
  }
  if (method !== "GET") {
    return null;
  }
  return answerSharedNames({
    url,
    kinds: [
      {
        modelType: Monitor,
        records: () => {
          return table(Monitor);
        },
      },
    ],
  });
}

fixture.monitors = Object.fromEntries(
  TYPE_KEYS.map((typeKey) => {
    return [
      typeKey,
      {
        id: String(monitors[typeKey]._id),
        name: MONITOR_DEFINITIONS[typeKey].name,
        secretKey: secretKeys[typeKey],
      },
    ];
  }),
);

/*
 * ---------------------------------------------------------------------------
 * Scheduled maintenance on the uptime strip (issue #5236)
 * ---------------------------------------------------------------------------
 *
 * The project's four built-in states, which the strip reads to place each
 * event in its life (only events that have started are drawn), and with
 * ?maintenance=1 two events on the subject monitor: one completed two days
 * ago, one in progress now.
 */
function maintenanceState(name, order, flag, color) {
  return insert(ScheduledMaintenanceState, {
    name,
    order,
    color: new Color(color),
    isScheduledState: flag === "scheduled",
    isOngoingState: flag === "ongoing",
    isEndedState: flag === "ended",
    isResolvedState: flag === "completed",
  });
}

const maintenanceStates = {
  scheduled: maintenanceState("Scheduled", 1, "scheduled", "#000000"),
  ongoing: maintenanceState("Ongoing", 2, "ongoing", "#eab308"),
  ended: maintenanceState("Ended", 3, "ended", "#4a4a4a"),
  completed: maintenanceState("Completed", 4, "completed", "#16a34a"),
};

table(ScheduledMaintenance);

// The seeded events, by title, so a spec can follow one to its page.
fixture.maintenance = {};

if (maintenanceMode) {
  const subjectRef = make(Monitor, {
    _id: String(monitors[subjectType]._id),
    name: MONITOR_DEFINITIONS[subjectType].name,
  });

  const upgrade = insert(ScheduledMaintenance, {
    title: "Database upgrade",
    startsAt: ago(2 * DAY + 4 * HOUR),
    endsAt: ago(2 * DAY + 2 * HOUR),
    currentScheduledMaintenanceState: maintenanceStates.completed,
    currentScheduledMaintenanceStateId: maintenanceStates.completed.id,
    monitors: [subjectRef],
  });

  const patching = insert(ScheduledMaintenance, {
    title: "Load balancer patching",
    startsAt: ago(1 * HOUR),
    endsAt: fromNow(1 * HOUR),
    currentScheduledMaintenanceState: maintenanceStates.ongoing,
    currentScheduledMaintenanceStateId: maintenanceStates.ongoing.id,
    monitors: [subjectRef],
  });

  fixture.maintenance = {
    [upgrade.title]: String(upgrade._id),
    [patching.title]: String(patching._id),
  };
}

/*
 * ---------------------------------------------------------------------------
 * The uptime summary route (GET /monitor/uptime-summary/:monitorId), built
 * from the same status changes the timeline rows come from, the way
 * MonitorStatusTimelineService.getMonitorUptimeSummary builds it.
 * ---------------------------------------------------------------------------
 */
function durationsIn(segments, start, end) {
  const secondsByStatus = new Map();
  let covered = 0;
  for (const segment of segments) {
    // Time with monitoring off is left out, as the server leaves it out.
    if (segment.isMonitoringOff) {
      continue;
    }
    const from = Math.max(segment.start.getTime(), start.getTime());
    const to = Math.min((segment.end || NOW).getTime(), end.getTime());
    if (to > from) {
      const seconds = Math.round((to - from) / 1000);
      covered += seconds;
      secondsByStatus.set(
        segment.status,
        (secondsByStatus.get(segment.status) || 0) + seconds,
      );
    }
  }
  return {
    coveredSeconds: covered,
    statusDurations: Array.from(secondsByStatus.entries())
      .map(([status, seconds]) => {
        return { monitorStatusId: statuses[status].id, seconds };
      })
      .sort((left, right) => {
        return right.seconds - left.seconds;
      }),
  };
}

function buildUptimeSummary(monitorId, timezone) {
  const segments = segmentsByMonitorId[monitorId] || [];
  const barsStart = OneUptimeDate.getStartOfDay(
    OneUptimeDate.addRemoveDays(NOW, -89, timezone),
    timezone,
  );
  const buckets = [];
  let dayStart = barsStart;
  while (dayStart.getTime() < NOW.getTime()) {
    const nextStart = OneUptimeDate.getStartOfDay(
      OneUptimeDate.addRemoveDays(dayStart, 1, timezone),
      timezone,
    );
    const dayEnd = nextStart.getTime() < NOW.getTime() ? nextStart : NOW;
    buckets.push({
      bucketStart: dayStart,
      bucketEnd: dayEnd,
      daySeconds: Math.round((dayEnd.getTime() - dayStart.getTime()) / 1000),
      ...durationsIn(segments, dayStart, dayEnd),
    });
    dayStart = nextStart;
  }

  const windows = MONITOR_UPTIME_ROLLING_WINDOWS.map((window) => {
    const start = new Date(NOW.getTime() - window.seconds * 1000);
    return {
      key: window.key,
      startDate: start,
      endDate: NOW,
      windowSeconds: window.seconds,
      ...durationsIn(segments, start, NOW),
    };
  });
  windows.push(
    MonitorUptimeSummaryUtil.sumBuckets({
      key: MonitorUptimeWindowKey.Last90Days,
      buckets,
      startDate: barsStart,
      endDate: NOW,
    }),
  );

  return {
    monitorId: new ObjectID(monitorId),
    timezone,
    generatedAt: NOW,
    startDate: barsStart,
    endDate: NOW,
    buckets,
    windows,
    isComplete: true,
    completeFrom: null,
    statuses: Object.values(STATUS_DEFINITIONS).map((definition) => {
      return {
        id: new ObjectID(ID.status(definition.number)),
        name: definition.name,
        color: definition.color,
        isOperationalState: definition.isOperationalState,
        isOfflineState: definition.isOfflineState,
        priority: definition.priority,
      };
    }),
  };
}

/*
 * ---------------------------------------------------------------------------
 * Response-time metric: one series per enabled probe, every five minutes,
 * for the probe-check monitors. While a monitor is Offline, only the checks
 * that got an error response record a time (see TIMEOUT_PROBE_INDEX).
 * ---------------------------------------------------------------------------
 */
function metricRows(aggregateBy) {
  const name = String(aggregateBy?.query?.name || "");
  const attributes = aggregateBy?.query?.attributes || {};
  const monitorId = String(attributes.monitorId || "");
  if (name !== MonitorMetricType.ResponseTime) {
    return [];
  }
  const typeKey = TYPE_KEYS.find((key) => {
    return String(monitors[key]._id) === monitorId;
  });
  if (!typeKey || !PROBE_CHECK_TYPES.includes(typeKey)) {
    return [];
  }
  const scenario = scenarioFor(typeKey);
  const segments = segmentsByMonitorId[monitorId];
  const start = Math.max(
    toTime(aggregateBy.startTimestamp),
    toTime(monitors[typeKey].createdAt),
  );
  const lastRun = ago(lastRunAgo(scenario)).getTime();
  const end = Math.min(
    toTime(aggregateBy.endTimestamp),
    lastRun,
    NOW.getTime(),
  );
  if (scenario.flags.has("awaiting") || scenario.flags.has("no-probes")) {
    return [];
  }
  const rows = [];
  const step = 5 * MINUTE;
  for (let time = Math.ceil(start / step) * step; time <= end; time += step) {
    const segment = segments.find((item) => {
      return (
        item.start.getTime() <= time && (!item.end || item.end.getTime() > time)
      );
    });
    if (!segment) {
      continue;
    }
    const isOffline = segment.status === "offline";
    PROBE_DEFINITIONS.forEach((probeDefinition, index) => {
      // A probe that went offline stopped recording then.
      if (
        isLostProbe(scenario, index) &&
        time > ago(probeRunAgo(scenario, index)).getTime()
      ) {
        return;
      }
      if (isOffline && index === TIMEOUT_PROBE_INDEX) {
        return;
      }
      const base = isOffline
        ? errorResponseTimeInMs(index)
        : segment.status === "degraded"
          ? probeDefinition.slowResponseTimeInMs
          : probeDefinition.responseTimeInMs;
      const wobble =
        Math.sin(time / (47 * MINUTE) + index) * 0.08 +
        Math.cos(time / (13 * MINUTE) + index * 2) * 0.05;
      rows.push({
        timestamp: new Date(time).toISOString(),
        value: Math.round(base * (1 + wobble)),
        attributes: {
          monitorId,
          probeId: ID.probe(probeDefinition.number),
          projectId: PROJECT_ID,
        },
      });
    });
  }
  return rows;
}

/*
 * ---------------------------------------------------------------------------
 * Identity and data-layer stubs
 * ---------------------------------------------------------------------------
 */
// The server's master admin too, with ?admin=1 (#7539).
const isServerMasterAdmin = params.get("admin") === "1";

UserUtil.isMasterAdmin = () => {
  return isServerMasterAdmin;
};
UserUtil.getUserId = () => {
  return people.maya.id;
};
UserUtil.getName = () => {
  return people.maya.name;
};
UserUtil.getEmail = () => {
  return people.maya.email;
};
PermissionUtil.getAllPermissions = () => {
  return [...rolePermissions];
};
/*
 * The same permissions through the two reads getAllPermissions is built
 * from. A model table checks every column against them
 * (BaseModelTable.getUserPermissions); without them the Monitoring Logs
 * table dropped all its data columns.
 */
PermissionUtil.getGlobalPermissions = () => {
  return {
    _type: "UserGlobalAccessPermission",
    projectIds: [projectObjectId],
    globalPermissions: [...GLOBAL_PERMISSIONS],
  };
};
PermissionUtil.getProjectPermissions = () => {
  return {
    _type: "UserTenantAccessPermission",
    projectId: projectObjectId,
    permissions: rolePermissions
      .filter((permission) => {
        return !GLOBAL_PERMISSIONS.includes(permission);
      })
      .map((permission) => {
        return { _type: "UserPermission", permission, labelIds: [] };
      }),
  };
};
ProjectUtil.getCurrentProjectId = () => {
  return new ObjectID(PROJECT_ID);
};
ProjectUtil.getCurrentProject = () => {
  return project;
};
// ?plan=free: the Free plan (isProjectOnFreePlan also needs ?billing=true).
ProjectUtil.getCurrentPlan = () => {
  return planMode === "free" ? PlanType.Free : null;
};
ModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};
AnalyticsModelAPI.getCommonHeaders = () => {
  return { tenantid: PROJECT_ID };
};

function knownTable(modelType, kind, extra) {
  const name = tableName(modelType);
  if (!tables.has(name)) {
    fixture.unhandled.push({ kind, modelName: name, ...extra });
    return null;
  }
  return tables.get(name);
}

/*
 * Refuses a read the role may not make, the way the API does: the table's
 * read permissions first, then every selected column that declares a read
 * permission (ColumnPermission fails the whole request on one of them).
 */
function assertCanRead(modelType, select) {
  const model = new modelType();
  const gate = PermissionGate.check(model, ModelAction.Read, {
    permissions: rolePermissions,
  });
  if (!gate.isAllowed) {
    throw fail(
      422,
      `You do not have permission to read ${model.singularName || "this item"}.`,
    );
  }
  if (!select || !model.getColumnAccessControlForAllColumns) {
    return;
  }
  for (const column of Object.keys(select)) {
    if (
      !PermissionGate.canReadColumn(model, column, {
        permissions: rolePermissions,
      })
    ) {
      throw fail(
        422,
        `User is not allowed to read on ${column} column of ${model.singularName}`,
      );
    }
  }
}

const OVERVIEW_MONITOR_SELECT_KEY = "currentMonitorStatusId";
let hasFailedMonitorRead = false;

ModelAPI.getItem = async (options) => {
  const modelName = tableName(options.modelType);
  const id = options.id?.toString();
  fixture.getItemRequests.push({
    modelName,
    id,
    select: serialize(options.select),
  });
  assertCanRead(options.modelType, options.select);
  if (
    failures.has("monitor") &&
    modelName === "Monitor" &&
    !hasFailedMonitorRead &&
    options.select?.[OVERVIEW_MONITOR_SELECT_KEY]
  ) {
    hasFailedMonitorRead = true;
    throw fail(503, "The monitor could not be read. The API is restarting.");
  }
  const known = knownTable(options.modelType, "getItem", { id });
  const record = known?.records.find((item) => {
    return String(item._id) === id;
  });
  if (known && !record) {
    fixture.unhandled.push({ kind: "getItem", modelName, id, missing: true });
  }
  return record
    ? projectRecord(options.modelType, record, options.select)
    : null;
};

ModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);
  fixture.listRequests.push({
    modelName,
    query: serialize(options.query),
    select: serialize(options.select),
    sort: serialize(options.sort),
    skip,
    limit,
  });
  assertCanRead(options.modelType, options.select);
  /*
   * GET /probe/global-probes (ProbeUtil.getAllProbes' second read): this
   * workspace runs its own three probes and no global ones.
   */
  if (
    modelName === tableName(Probe) &&
    String(options.requestOptions?.overrideRequestUrl || "").includes(
      "/probe/global-probes",
    )
  ) {
    const globalProbes =
      probesMode === "custom"
        ? []
        : [projectRecord(Probe, GLOBAL_PROBE, options.select)];
    return { data: globalProbes, count: globalProbes.length, skip, limit };
  }
  // ?probes=self-hosted: an installation with no probe of its own.
  if (modelName === tableName(Probe) && probesMode === "self-hosted") {
    return { data: [], count: 0, skip, limit };
  }
  if (failures.has("probes") && modelName === "MonitorProbe") {
    throw fail(500, "Probe results could not be read.");
  }
  if (failures.has("incidents") && modelName === "Incident") {
    throw fail(500, "Incidents could not be read.");
  }
  if (failures.has("maintenance") && modelName === "ScheduledMaintenance") {
    throw fail(500, "Scheduled maintenance could not be read.");
  }
  const known = knownTable(options.modelType, "getList", {
    query: serialize(options.query),
  });
  const records = sortRecords(
    (known?.records || []).filter((record) => {
      return matches(record, readableQuery(options.modelType, options.query));
    }),
    options.sort,
  );
  return {
    data: records.slice(skip, skip + limit).map((record) => {
      return projectRecord(options.modelType, record, options.select);
    }),
    count: records.length,
    skip,
    limit,
  };
};

/*
 * The User model, as the server answers it (TenantPermission): a person
 * reads their own account and nobody else's. A read that names anyone else
 * - or names people by a list of ids, as a page naming the people a record
 * holds would - is refused whole; one that names nobody is kept to the
 * reader's own row. The server's master admin (?admin=1) reads every
 * account. A page names a project's people through its memberships
 * (TeamMember), which every member may read (#13790).
 */
function readableQuery(modelType, query) {
  if (tableName(modelType) !== tableName(User) || isServerMasterAdmin) {
    return query;
  }
  const asked = query?._id;
  const ownId = String(people.maya.id);
  if (
    asked !== undefined &&
    ((typeof asked === "object" && !(asked instanceof ObjectID)) ||
      String(asked) !== ownId)
  ) {
    throw fail(
      422,
      "You do not have permission to access another user's User.",
    );
  }
  return { ...(query || {}), _id: ownId };
}

ModelAPI.count = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.countRequests.push({ modelName, query: serialize(options.query) });
  assertCanRead(options.modelType, undefined);
  const known = knownTable(options.modelType, "count", {
    query: serialize(options.query),
  });
  const found = (known?.records || []).filter((record) => {
    return matches(record, options.query);
  });
  // A template's monitors that no list here holds (?template=many) count too.
  const unseen =
    modelName === tableName(Monitor) && options.query?.monitorTemplateId
      ? UNSEEN_LINKS.linked
      : 0;
  return found.length + unseen;
};

// The tiles over a list of monitors: their number by status, in one read.
ModelAPI.countByGroup = async (options) => {
  const query = serialize(options.query);
  fixture.countRequests.push({
    modelName: tableName(options.modelType),
    query,
    groupBy: [...options.groupBy],
  });
  assertCanRead(options.modelType, undefined);
  const known = knownTable(options.modelType, "countByGroup", { query });
  return countByGroupOf({
    records: (known?.records || []).filter((record) => {
      return matches(record, options.query);
    }),
    groupBy: options.groupBy,
  });
};

/*
 * Create Monitor's create: recorded, and answered the way the API answers it
 * - the new row, with its id. Only monitors are made here.
 */
ModelAPI.createOrUpdate = async (options) => {
  const modelName = tableName(options.modelType);
  const data = serialize(
    options.model && options.model.toJSON
      ? options.model.toJSON()
      : options.model,
  );
  fixture.creates.push({
    modelName,
    formType: String(options.formType),
    data,
    miscDataProps: serialize(options.miscDataProps),
  });
  if (modelName === tableName(MonitorStatusTimeline)) {
    return createStatusEvent(options.model, data);
  }
  if (modelName === tableName(MonitorTest)) {
    return createMonitorTest(options.model);
  }
  if (
    modelName === tableName(MonitorOwnerUser) ||
    modelName === tableName(MonitorOwnerTeam)
  ) {
    return createOwner(modelName, options.model);
  }
  /*
   * The Criteria page's Edit (?criteria=), an update: the monitor's row
   * takes the steps it was saved with, as the API stores them, so the page
   * reads the changed rule back. The Details card's Edit saves no steps, and
   * the site the monitor is at, or that it is at none (?sites=). The update
   * answers with no body, as the API's does.
   */
  const updatedMonitor =
    modelName === tableName(Monitor) &&
    options.formType === FormType.Update &&
    table(Monitor).find((item) => {
      return (
        String(item._id) ===
        String(options.model?.id?.toString() || options.model?._id)
      );
    });
  if (updatedMonitor) {
    if (options.model.monitorSteps) {
      updatedMonitor.monitorSteps = options.model.monitorSteps;
    }
    if (options.model.site !== undefined) {
      const site = table(NetworkSite).find((record) => {
        return String(record._id) === idOf(options.model.site);
      });
      updatedMonitor.site = site ? make(NetworkSite, site) : null;
    }
    return new HTTPResponse(200, {}, {});
  }
  if (modelName !== tableName(Monitor)) {
    fixture.unhandled.push({ kind: "createOrUpdate", modelName });
    throw fail(400, `Creating a ${modelName} is not modelled.`);
  }
  return new HTTPResponse(200, { ...data, _id: CREATED_MONITOR_ID }, {});
};

/*
 * The status a criteria sets: "online" for the operational one, "offline"
 * for the offline one - read off the status, not the criteria's name,
 * which is written in the reader's language.
 */
function criteriaStatusKey(instance) {
  const statusId = String(instance?.data?.monitorStatusId || "");
  if (statusId === String(statuses.operational.id)) {
    return "online";
  }
  if (statusId === String(statuses.offline.id)) {
    return "offline";
  }
  return "";
}

/*
 * Test Monitor's row (?monitorTest=): what the probe answered for the
 * steps it was given, as ProcessProbeIngest stores it - the answer judged
 * by the tested steps' criteria (MonitorTestEvaluation): the first one,
 * top to bottom, that marks the monitor operational for an answer that is
 * up, or offline for one that is down.
 */
function createMonitorTest(model) {
  const steps = model.monitorSteps;
  const step = steps?.data?.monitorStepsInstanceArray?.[0];
  const stepId = String(step?.data?.id || "step-1");
  const isOnline = monitorTestMode === "online";
  const instances =
    step?.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray || [];
  let hasMatched = false;
  const criteriaResults = instances.map((instance) => {
    const name = String(instance.data?.name || "");
    const isMet =
      !hasMatched && criteriaStatusKey(instance) === monitorTestMode;
    hasMatched = hasMatched || isMet;
    return {
      criteriaId: String(instance.data?.id || ""),
      criteriaName: name,
      filterCondition: instance.data?.filterCondition,
      met: isMet,
      message: isMet ? "The check's answer matched." : "",
      filters: [],
    };
  });
  const now = OneUptimeDate.getCurrentDate();
  insert(MonitorTest, {
    _id: MONITOR_TEST_ID,
    monitorType: model.monitorType,
    probeId: model.probeId,
    monitorSteps: steps,
    monitorStepProbeResponse: {
      [stepId]: {
        probeId: model.probeId,
        monitorStepId: new ObjectID(stepId),
        monitorDestination: step?.data?.monitorDestination,
        isOnline: isOnline,
        responseCode: isOnline ? 200 : 503,
        responseTimeInMs: isOnline ? 182 : 2410,
        monitoredAt: now,
        failureCause: isOnline ? "" : "The server answered 503.",
        evaluationSummary: {
          evaluatedAt: now,
          criteriaResults: criteriaResults,
          events: [],
        },
      },
    },
  });
  const response = new HTTPResponse(200, { _id: MONITOR_TEST_ID }, {});
  response.data = make(MonitorTest, { _id: MONITOR_TEST_ID });
  return response;
}

/*
 * The draft's own criteria ids on the answer's online and offline
 * criteria: the ids a judged test result names (Test Monitor, #7074).
 */
function withDraftCriteriaIds(answer, monitorStepsJson) {
  let steps;
  try {
    steps = MonitorSteps.fromJSON(monitorStepsJson);
  } catch {
    return answer;
  }
  const instances = (steps?.data?.monitorStepsInstanceArray || []).flatMap(
    (step) => {
      return (
        step.data?.monitorCriteria?.data?.monitorCriteriaInstanceArray || []
      );
    },
  );
  const idFor = (key) => {
    const instance = instances.find((candidate) => {
      return criteriaStatusKey(candidate) === key;
    });
    return instance ? String(instance.data?.id || "") : "";
  };
  return {
    ...answer,
    criteria: answer.criteria.map((criteria) => {
      const id = idFor(criteria.id);
      return id ? { ...criteria, id: id } : criteria;
    }),
  };
}

/*
 * An owner added from the hero's Add owners list, as the server adds one: a
 * row naming the monitor and the person or the team, which the hero's read
 * then names. `?fail=owner-add` refuses every one, as the server refuses a
 * second row for an owner it has already.
 */
function createOwner(modelName, model) {
  const isUser = modelName === tableName(MonitorOwnerUser);
  if (failures.has("owner-add")) {
    throw fail(
      400,
      isUser
        ? "This user is already an owner of this monitor."
        : "This team is already an owner of this monitor.",
    );
  }
  const record = isUser
    ? {
        monitorId: new ObjectID(String(model.monitorId)),
        userId: new ObjectID(String(model.userId)),
        user: Object.values(people).find((candidate) => {
          return String(candidate.id) === String(model.userId);
        }),
      }
    : {
        monitorId: new ObjectID(String(model.monitorId)),
        teamId: new ObjectID(String(model.teamId)),
        team: [team, platformTeam].find((candidate) => {
          return String(candidate.id) === String(model.teamId);
        }),
      };
  const created = insert(isUser ? MonitorOwnerUser : MonitorOwnerTeam, {
    ...record,
    createdAt: OneUptimeDate.getCurrentDate(),
  });
  return new HTTPResponse(200, { _id: String(created.id) }, {});
}

/*
 * A status event - a manual monitor's Change status, from the hero's ⋯ -
 * recorded the way MonitorStatusTimelineService records one: refused for a
 * role that may not create one, and for the status the monitor already has;
 * otherwise the open event ends now, the new one starts now, the monitor's
 * current status moves, and the feed says so. The uptime history and the
 * status changes card read the same segments, so they move with it.
 * `?fail=change-status` refuses every one as an API restart would.
 */
function createStatusEvent(model, data) {
  if (
    !PermissionGate.check(new MonitorStatusTimeline(), ModelAction.Create, {
      permissions: rolePermissions,
    }).isAllowed
  ) {
    throw fail(
      422,
      "You do not have permission to create this Monitor Status Event.",
    );
  }
  if (failures.has("change-status")) {
    throw fail(503, "The status could not be changed. The API is restarting.");
  }

  const monitorId = String(model.monitorId);
  const statusId = String(model.monitorStatusId);
  const monitorRecord = table(Monitor).find((record) => {
    return String(record._id) === monitorId;
  });
  const statusKey = Object.keys(statuses).find((key) => {
    return String(statuses[key].id) === statusId;
  });

  if (!monitorRecord || !statusKey) {
    fixture.unhandled.push({
      kind: "createOrUpdate",
      modelName: tableName(MonitorStatusTimeline),
      missing: true,
    });
    throw fail(400, "Monitor or monitor status not found.");
  }
  if (String(monitorRecord.currentMonitorStatusId) === statusId) {
    throw fail(400, "Monitor Status cannot be same as previous status.");
  }

  const now = OneUptimeDate.getCurrentDate();

  for (const row of table(MonitorStatusTimeline)) {
    if (String(row.monitorId) === monitorId && !row.endsAt) {
      row.endsAt = now;
    }
  }
  const event = insert(MonitorStatusTimeline, {
    monitorId: new ObjectID(monitorId),
    monitorStatusId: statuses[statusKey].id,
    monitorStatus: statuses[statusKey],
    startsAt: now,
    createdAt: now,
    // A status set while monitoring is off is held with it off.
    isMonitoringOff: Boolean(monitorRecord.disableActiveMonitoring),
    rootCause: "Monitor status created by **Maya Chen**",
  });

  monitorRecord.currentMonitorStatusId = statuses[statusKey].id;
  monitorRecord.currentMonitorStatus = statuses[statusKey];

  const segments = segmentsByMonitorId[monitorId] || [];
  const open = segments[segments.length - 1];
  if (open) {
    open.end = now;
  }
  segments.push({
    status: statusKey,
    start: now,
    end: undefined,
    isMonitoringOff: Boolean(monitorRecord.disableActiveMonitoring),
  });

  const definition = STATUS_DEFINITIONS[statusKey];
  insert(MonitorFeed, {
    monitorId: new ObjectID(monitorId),
    monitorFeedEventType: MonitorFeedEventType.MonitorStatusChanged,
    feedInfoInMarkdown: `Status changed to **${definition.name}**.`,
    displayColor: new Color(definition.color),
    user: people.maya,
    postedAt: now,
    createdAt: now,
  });

  return new HTTPResponse(200, { ...data, _id: String(event._id) }, {});
}

ModelAPI.updateById = async (options) => {
  const modelName = tableName(options.modelType);
  const id = options.id?.toString();
  fixture.updates.push({ modelName, id, data: serialize(options.data) });
  const record = (tables.get(modelName)?.records || []).find((item) => {
    return String(item._id) === id;
  });
  if (
    modelName === tableName(Monitor) &&
    Array.isArray(options.data?.cloudResources) &&
    failures.has("cloud-link")
  ) {
    throw fail(422, "You do not have permission to link cloud resources.");
  }
  if (record) {
    /*
     * A relation is written as ids (linking a suggested cloud resource);
     * the row keeps the records they name, as the API reads them back.
     */
    const data = { ...options.data };
    if (Array.isArray(data.cloudResources)) {
      data.cloudResources = data.cloudResources.map((cloudResourceId) => {
        return make(
          CloudResource,
          table(CloudResource).find((item) => {
            return String(item._id) === String(cloudResourceId);
          }),
        );
      });
    }
    Object.assign(record, data);
  }
  return new HTTPResponse(200, {}, {});
};

/*
 * Analytics reads: the evaluation log (MonitorLog), the response-time
 * aggregate (Metric) and the chart's change-event markers (none here).
 */
const ANALYTICS_TABLES = [
  tableName(MonitorLog),
  tableName(ChangeEvent),
  tableName(Metric),
];
table(MonitorLog);
table(ChangeEvent);

AnalyticsModelAPI.getList = async (options) => {
  const modelName = tableName(options.modelType);
  const skip = Number(options.skip || 0);
  const limit = Number(options.limit || 10);
  fixture.listRequests.push({
    modelName,
    analytics: true,
    query: serialize(options.query),
    select: serialize(options.select),
    sort: serialize(options.sort),
    skip,
    limit,
  });
  assertCanRead(options.modelType, undefined);
  if (!ANALYTICS_TABLES.includes(modelName)) {
    fixture.unhandled.push({ kind: "analytics.getList", modelName });
    return { data: [], count: 0, skip, limit };
  }
  const records = sortRecords(
    table(options.modelType).filter((record) => {
      return matches(record, options.query);
    }),
    options.sort,
  );
  return {
    data: records.slice(skip, skip + limit).map((record) => {
      return projectRecord(options.modelType, record, options.select);
    }),
    count: records.length,
    skip,
    limit,
  };
};

AnalyticsModelAPI.count = async (modelType, query) => {
  const modelName = tableName(modelType);
  fixture.countRequests.push({
    modelName,
    analytics: true,
    query: serialize(query),
  });
  fixture.unhandled.push({ kind: "analytics.count", modelName });
  return 0;
};

AnalyticsModelAPI.aggregate = async (options) => {
  const modelName = tableName(options.modelType);
  fixture.aggregateRequests.push({
    modelName,
    name: String(options.aggregateBy?.query?.name || ""),
    attributes: serialize(options.aggregateBy?.query?.attributes),
  });
  assertCanRead(options.modelType, undefined);
  if (modelName !== tableName(Metric)) {
    fixture.unhandled.push({ kind: "analytics.aggregate", modelName });
    return { data: [] };
  }
  return { data: metricRows(options.aggregateBy) };
};

let hasFailedUptimeSummary = false;
let hasFailedPreview = false;
let hasFailedWhoIsTold = false;
// ?fail=who-is-told-recheck: the first Recheck (refresh=true) fails (#7308).
let hasFailedWhoIsToldRecheck = false;
let hasFailedUsedBy = false;

/*
 * What refers to a monitor, as UsedByService answers it: every relation of
 * the kind in its order, each with how many the reader may see, how many
 * they may not, and its rows. With ?usedBy=used, the subject monitor is on
 * five status pages (and one the reader may not see), in a monitor group,
 * measured by an SLO, named by maintenance coming up, and named by two
 * workflows the reader may not see. Nothing refers to any other monitor.
 */
function usedById(index) {
  return `71300000-0000-4000-8000-${String(index).padStart(12, "0")}`;
}

const USED_BY_ROWS = {
  [UsedByRelation.MonitorStatusPages]: {
    hiddenCount: 1,
    rows: [
      "Acme public status",
      "Acme partner status",
      "Checkout status",
      "EU customers",
      "Internal operations",
    ].map((name, index) => {
      return { id: usedById(100 + index), name: name };
    }),
  },
  [UsedByRelation.MonitorGroups]: {
    hiddenCount: 0,
    rows: [{ id: usedById(200), name: "Checkout path" }],
  },
  [UsedByRelation.MonitorSlos]: {
    hiddenCount: 0,
    rows: [{ id: usedById(300), name: "Checkout availability 99.9%" }],
  },
  [UsedByRelation.MonitorScheduledMaintenance]: {
    hiddenCount: 0,
    rows: [
      { id: usedById(400), name: "Load balancer patching", number: "SM-12" },
    ],
  },
  [UsedByRelation.MonitorWorkflows]: { hiddenCount: 2, rows: [] },
};

function usedByRowsOf(monitorId, relation) {
  const isSubject =
    monitorId === ID.monitor(MONITOR_DEFINITIONS[subjectType].number);

  if (usedByMode !== "used" || !isSubject) {
    return { hiddenCount: 0, rows: [] };
  }

  return USED_BY_ROWS[relation] || { hiddenCount: 0, rows: [] };
}

// GET /used-by/monitor/:monitorId[/:relation][?skip=&limit=].
function usedBy(parsed) {
  const parts = parsed.pathname.split("/used-by/")[1].split("/");
  const monitorId = parts[1];
  const relation = parts[2];

  if (relation) {
    const found = usedByRowsOf(monitorId, relation);
    const skip = Number(parsed.searchParams.get("skip")) || 0;
    const limit = Number(parsed.searchParams.get("limit")) || 50;

    return {
      recordKind: UsedByRecordKind.Monitor,
      recordId: monitorId,
      relation: relation,
      rowKind: getUsedByRelations(UsedByRecordKind.Monitor).find(
        (description) => {
          return description.relation === relation;
        },
      ).rowKind,
      count: found.rows.length,
      hiddenCount: found.hiddenCount,
      pageStart: skip,
      pageSize: limit,
      rows: found.rows.slice(skip, skip + limit),
    };
  }

  return {
    recordKind: UsedByRecordKind.Monitor,
    recordId: monitorId,
    groups: getUsedByRelations(UsedByRecordKind.Monitor).map((description) => {
      const found = usedByRowsOf(monitorId, description.relation);

      return {
        relation: description.relation,
        rowKind: description.rowKind,
        count: found.rows.length,
        hiddenCount: found.hiddenCount,
        rows: found.rows.slice(0, 3),
      };
    }),
  };
}

/*
 * POST /security-case/resource-security for a monitor, as the server answers
 * it (Server/Utils/SecurityEvent/Connections/ResourceSecurity): what named
 * the hosts it checks this week, read off its own steps with the same
 * reader the server uses. The case, the counts and the risk are made up,
 * for the subject monitor; any other monitor is quiet.
 */
function monitorSecurity(body) {
  const monitor = table(Monitor).find((item) => {
    return String(item._id) === String(body.id);
  });

  if (body.kind !== "Monitor" || !monitor) {
    throw fail(404, "This record could not be found.");
  }

  const targets = getMonitorTargetHosts(monitor.monitorSteps);
  const isSubject =
    String(body.id) === ID.monitor(MONITOR_DEFINITIONS[subjectType].number);
  const host = targets[0] || "";
  const quiet = {
    eventCount: 0,
    findingCount: 0,
    maxSeverityId: 0,
    lastSeen: null,
    openCases: { count: 0, items: [] },
    risk: null,
  };
  const news = {
    eventCount: 23,
    findingCount: 2,
    maxSeverityId: 4,
    lastSeen: ago(3 * HOUR).toISOString(),
    openCases: {
      count: 2,
      items: [
        {
          id: uuid("25000000", 151),
          number: "SEC-151",
          title: `Credential stuffing against ${host}`,
          priorityName: "High",
          priorityColor: "#f97316",
          statusName: "Investigating",
          statusColor: "#3b82f6",
          lastDetectedAt: ago(3 * HOUR).toISOString(),
        },
      ],
    },
    risk: { score: 41, entityValue: host, entityType: "Host" },
  };
  const figures =
    securityMode === "news" && isSubject
      ? news
      : securityMode === "none"
        ? { ...quiet, openCases: null }
        : quiet;

  return ok({
    kind: "Monitor",
    id: String(body.id),
    name: monitor.name,
    isInUse: securityMode !== "none",
    windowDays: 7,
    values: targets,
    isSearchedByLogs: false,
    entity: host ? { type: "Host", value: host } : null,
    ...figures,
  });
}

/*
 * What a record's own rules make of what the Offline criteria opens
 * (?whoIsTold=own-rules): an incident a privacy rule makes private - on no
 * status page, though the monitor is on one - whose labels a label rule
 * adds, and which names two owners no Created email reaches; and an alert
 * that an alert incident rule turns into an incident after 30 minutes, the
 * incident on a status page through the monitor group Checkout.
 */
function ownRulesEvents(monitorName, policy) {
  return [
    {
      kind: "Incident",
      title: `${monitorName} is offline`,
      severityName: "Critical",
      owners: {
        source: "Named",
        userNames: ["Ana Lopez"],
        teamNames: [],
        notReached: [
          {
            kind: "User",
            id: "5f000000-0000-4000-8000-0000000000f1",
            name: "",
            problem: "NotInProject",
            addedBy: "Criteria",
          },
          {
            kind: "Team",
            id: "5f000000-0000-4000-8000-0000000000f2",
            name: "Night Shift",
            problem: "TeamHasNobodyInProject",
            addedBy: "OwnerRule",
            rule: {
              id: "5f000000-0000-4000-8000-0000000000e1",
              name: "Checkout monitors",
            },
          },
        ],
      },
      ownerRules: [],
      rules: [
        { id: "5f000000-0000-4000-8000-0000000000b1", name: "Every incident" },
      ],
      policies: [policy],
      statusPages: [],
      isPrivate: true,
      privacyRules: [
        {
          id: "5f000000-0000-4000-8000-0000000000f3",
          name: "Payments are private",
        },
      ],
      isPrivateOffStatusPages: true,
      labelRules: [
        { id: "5f000000-0000-4000-8000-0000000000f4", name: "Tag checkout" },
      ],
    },
    {
      kind: "Alert",
      title: `${monitorName} is slow`,
      severityName: "High",
      owners: {
        source: "ProjectOwners",
        userNames: ["Ana Lopez"],
        teamNames: [],
      },
      ownerRules: [],
      rules: [],
      policies: [],
      statusPages: [],
      declares: {
        rule: {
          id: "5f000000-0000-4000-8000-0000000000f5",
          name: "Lasting alerts",
        },
        waitInMinutes: 30,
        incident: {
          kind: "Incident",
          title: `${monitorName} is slow`,
          severityName: "Critical",
          owners: {
            source: "ProjectOwners",
            userNames: ["Ana Lopez"],
            teamNames: [],
          },
          ownerRules: [],
          rules: [
            {
              id: "5f000000-0000-4000-8000-0000000000b1",
              name: "Every incident",
            },
          ],
          policies: [policy],
          statusPages: [
            {
              id: "5f000000-0000-4000-8000-0000000000d2",
              name: "Payments Status",
              groups: [
                {
                  id: "5f000000-0000-4000-8000-0000000000f6",
                  name: "Checkout",
                },
              ],
            },
          ],
        },
      },
    },
  ];
}

/*
 * GET /who-is-told/monitor/:monitorId (?whoIsTold=): the chain from the
 * monitor to the people it reaches, as WhoIsToldService answers it, with
 * the breaks worked out by the same pure helper.
 */
function whoIsTold(monitorId, draftName) {
  const monitor = table(Monitor).find((item) => {
    return String(item._id) === monitorId;
  });
  // A monitor not created yet goes by the form's name (POST /who-is-told/draft).
  const monitorName = monitor ? monitor.name : draftName || "Monitor";
  const isHidden = whoIsToldMode === "hidden";
  const hasOwnerRules = whoIsToldMode === "rules" || isHidden;
  // Nobody is paged: no rule matches, or (#7369) the project has no policy yet.
  const isNobodyPaged =
    whoIsToldMode === "nobody" || whoIsToldMode === "no-policy";
  const owners = {
    source: "ProjectOwners",
    userNames: ["Ana Lopez"],
    teamNames: [],
  };
  // Who the incident emails: owner rules add Ben Ito and Checkout SRE.
  const incidentOwners = hasOwnerRules
    ? {
        source: "OwnerRules",
        userNames: ["Ben Ito"],
        teamNames: ["Checkout SRE"],
      }
    : owners;
  /*
   * Why the policy pages Ben Ito, and the targets of its first level that
   * reach nobody (?whoIsTold=gaps): codes with their names, beside the
   * English, as OnCallTestPageService.readFirstLevel writes them.
   */
  const isGaps = whoIsToldMode === "gaps";
  // A record's own rules (?whoIsTold=own-rules, #7212 - #7572).
  const isOwnRules = whoIsToldMode === "own-rules";
  const benReachedThroughCode = isGaps
    ? { code: "ScheduleNextInRotation", name: "Weekly Rotation" }
    : { code: "Schedule", name: "Weekly Rotation" };
  const notPagedCodes = isGaps
    ? [
        {
          code: "TeamHasNoMembers",
          teamName: "Night Shift",
          message: "Team Night Shift has no members.",
        },
        {
          code: "NobodyOnCall",
          scheduleName: "Holiday Cover",
          message: "Nobody is on call in schedule Holiday Cover now.",
        },
      ]
    : [];
  const policy = {
    id: "5f000000-0000-4000-8000-0000000000a1",
    name: isHidden ? "" : "Primary On-Call",
    isHidden: isHidden,
    isNamedByCriteria: false,
    ruleIds: ["5f000000-0000-4000-8000-0000000000b1"],
    levelCount: isHidden ? 0 : 2,
    people: isHidden
      ? []
      : [
          {
            userId: "5f000000-0000-4000-8000-0000000000c1",
            name: "Ana Lopez",
            channels: ["SMS", "Email"],
            isFallback: false,
            isReachable: true,
          },
          {
            userId: "5f000000-0000-4000-8000-0000000000c2",
            name: "Ben Ito",
            reachedThrough: isGaps
              ? "Schedule Weekly Rotation (next in rotation)"
              : "Schedule Weekly Rotation",
            reachedThroughCode: benReachedThroughCode,
            channels: ["Push"],
            isFallback: true,
            isReachable: true,
          },
        ],
    notPaged: notPagedCodes.map((notPaged) => {
      return notPaged.message;
    }),
    notPagedCodes: isHidden ? [] : notPagedCodes,
  };
  const criteria = [
    {
      id: "online",
      name: "Online",
      statusName: "Operational",
      statusColor: "#10b981",
      statusOwners: owners,
      events: [],
    },
    {
      id: "offline",
      name: "Offline",
      statusName: "Offline",
      statusColor: "#ef4444",
      statusOwners: owners,
      events: isOwnRules
        ? ownRulesEvents(monitorName, policy)
        : [
            {
              kind: "Incident",
              title: `${monitorName} is offline`,
              severityName: "Critical",
              owners: incidentOwners,
              ownerRules: hasOwnerRules
                ? [
                    {
                      id: "5f000000-0000-4000-8000-0000000000e1",
                      name: isHidden ? "" : "Checkout monitors",
                    },
                  ]
                : [],
              rules: isNobodyPaged
                ? []
                : [
                    {
                      id: "5f000000-0000-4000-8000-0000000000b1",
                      name: isHidden ? "" : "Every incident",
                    },
                  ],
              policies: isNobodyPaged ? [] : [policy],
              statusPages: [
                {
                  id: "5f000000-0000-4000-8000-0000000000d1",
                  name: "Public Status",
                },
                // Shows the monitor through a monitor group it is in.
                ...(hasOwnerRules
                  ? [
                      {
                        id: "5f000000-0000-4000-8000-0000000000d2",
                        name: isHidden ? "" : "Payments Status",
                      },
                    ]
                  : []),
              ],
            },
          ],
    },
  ];
  const channels = {
    isBillingEnabled: false,
    isSmsOn: true,
    isCallOn: true,
    isWhatsAppOn: true,
    isTelegramOn: true,
    hasOwnTwilioForSms: false,
    hasOwnTwilioForCalls: false,
    serverCanSendEmail: true,
    serverCanSendSms: true,
    serverCanCall: true,
  };

  return {
    monitorId: monitorId,
    monitorName: monitor ? monitor.name : "",
    checkedAt: new Date().toISOString(),
    criteria: criteria,
    channels: channels,
    breaks: getWhoIsToldBreaks({
      criteria: criteria,
      channels: channels,
      projectHasIncidentOnCallRules: !isNobodyPaged,
      projectHasAlertOnCallRules: false,
      projectHasOnCallPolicies: whoIsToldMode !== "no-policy",
    }),
  };
}

/*
 * GET /on-call-test-page/fire-drill/last/:monitorId (?fireDrill=): the
 * monitor's last fire drill, as OnCallFireDrillHistoryService answers it -
 * none for a monitor nobody has drilled, which is every monitor by default.
 * With ?fireDrill=last, the subject monitor's: Ben Ito rehearsed the
 * failure When this goes down says pages somebody - Offline, a Critical
 * incident - yesterday, and Primary On-Call's test was acknowledged by Ana
 * Lopez, by SMS, 42 seconds after it paged.
 */
function lastFireDrill(monitorId) {
  const isSubject =
    monitorId === ID.monitor(MONITOR_DEFINITIONS[subjectType].number);

  if (fireDrillMode !== "last" || !isSubject) {
    return null;
  }

  const startedAt = new Date(NOW.getTime() - DAY - 2 * HOUR);

  return {
    fireDrillId: "5f000000-0000-4000-8000-0000000000f1",
    monitorId: monitorId,
    startedAt: startedAt.toISOString(),
    startedByName: "Ben Ito",
    failure: {
      criteriaName: "Offline",
      recordKind: OnCallTestPageRecordKind.Incident,
      severityName: "Critical",
    },
    walksEscalation: false,
    runs: [
      {
        executionLogId: "5f000000-0000-4000-8000-0000000000f2",
        policyId: "5f000000-0000-4000-8000-0000000000a1",
        policyName: "Primary On-Call",
        status: OnCallTestPageStatus.Acknowledged,
        startedAt: startedAt.toISOString(),
        endsAt: new Date(startedAt.getTime() + 15 * MINUTE).toISOString(),
        acknowledgedByName: "Ana Lopez",
        acknowledgedChannel: OnCallPageChannel.SMS,
        acknowledgedAfterSeconds: 42,
      },
    ],
  };
}

async function handleApi(method, options) {
  const url = options.url.toString();
  const body = serialize(options.data) || {};
  fixture.apiRequests.push({
    method,
    url,
    body,
    headers: serialize(options.headers) || {},
  });
  const parsed = new window.URL(url);

  // Batched exemplar availability check (#11778): monitor metrics carry no exemplars.
  if (
    method === "POST" &&
    parsed.pathname.endsWith("/telemetry/metrics/has-exemplars")
  ) {
    const names = Array.isArray(body.metricNames) ? body.metricNames : [];
    return ok({
      hasExemplars: Object.fromEntries(
        names.map((name) => {
          return [name, false];
        }),
      ),
    });
  }

  /*
   * GET /global-config/vars, which anybody may read, as the server answers
   * it (GlobalConfigAPI.buildVarsResponse): Create Monitor's card asks
   * whether the server can send email (#6877). This one can, so the card
   * says what it always said.
   */
  if (method === "GET" && parsed.pathname.endsWith("/global-config/vars")) {
    return ok({
      disableUserProjectCreation: false,
      disablePushNotifications: false,
      canSendEmail: true,
    });
  }

  if (
    method === "GET" &&
    parsed.pathname.endsWith("/monitor/active-monitor-limit")
  ) {
    if (monitorLimitMode === "fail") {
      throw fail(500, "The monitor limit could not be read.");
    }
    return ok(MONITOR_LIMITS[monitorLimitMode]);
  }

  if (
    method === "GET" &&
    parsed.pathname.includes("/monitor/refresh-status/")
  ) {
    if (failures.has("refresh-status")) {
      throw fail(500, "The monitor status could not be refreshed.");
    }
    return ok({});
  }

  if (
    method === "GET" &&
    parsed.pathname.includes("/monitor/uptime-summary/")
  ) {
    const monitorId = parsed.pathname.split("/").pop();
    if (failures.has("uptime-summary") && !hasFailedUptimeSummary) {
      hasFailedUptimeSummary = true;
      throw fail(500, "The uptime history could not be computed.");
    }
    if (
      !PermissionGate.check(new MonitorStatusTimeline(), ModelAction.Read, {
        permissions: rolePermissions,
      }).isAllowed
    ) {
      throw fail(
        422,
        "You do not have permission to read this monitor's status history.",
      );
    }
    let timezone;
    try {
      timezone = MonitorUptimeSummaryUtil.parseTimezone(
        parsed.searchParams.get("timezone") || undefined,
      );
    } catch (error) {
      throw fail(400, error.message);
    }
    if (!segmentsByMonitorId[monitorId]) {
      throw fail(422, "You are not authorized to access this project's data.");
    }
    return ok(
      MonitorUptimeSummaryUtil.toJSON(buildUptimeSummary(monitorId, timezone)),
    );
  }

  /*
   * GET /monitor/cloud-resource-suggestions/:monitorId: what the subject
   * monitor's host leads to, less what it is already linked to.
   */
  if (
    method === "GET" &&
    parsed.pathname.includes("/monitor/cloud-resource-suggestions/")
  ) {
    if (failures.has("cloud-suggestions")) {
      throw fail(500, "The cloud resources could not be read.");
    }
    const monitorId = parsed.pathname.split("/").pop();
    const monitor = table(Monitor).find((item) => {
      return String(item._id) === monitorId;
    });
    const linked = new Set(
      (monitor?.cloudResources || []).map((item) => {
        return String(item._id);
      }),
    );
    const isSubject =
      monitorId === ID.monitor(MONITOR_DEFINITIONS[subjectType].number);
    return ok({
      suggestions:
        cloudMode === "suggest" && isSubject
          ? CLOUD_SUGGESTIONS.filter((suggestion) => {
              return !linked.has(suggestion.cloudResourceId);
            })
          : [],
    });
  }

  /*
   * POST /telemetry/{logs,traces}/get-attributes: the attribute keys a Logs
   * or Traces monitor's filters offer.
   */
  if (
    method === "POST" &&
    (parsed.pathname.endsWith("/telemetry/logs/get-attributes") ||
      parsed.pathname.endsWith("/telemetry/traces/get-attributes"))
  ) {
    return ok({ attributes: ["http.route", "k8s.namespace.name"] });
  }

  /*
   * POST /telemetry/<signal>/monitor-preview: what a telemetry rule would
   * have caught, one count per window of the step's window, as the server
   * answers it (TelemetryAPI): a steady few in each window, and a spike of
   * 40 two hours before now.
   */
  const previewSignal = [
    ["logs", "lastXSecondsOfLogs"],
    ["traces", "lastXSecondsOfSpans"],
    ["exceptions", "lastXSecondsOfExceptions"],
  ].find(([signal]) => {
    return parsed.pathname.endsWith(`/telemetry/${signal}/monitor-preview`);
  });

  if (method === "POST" && previewSignal) {
    fixture.previewReads = (fixture.previewReads || 0) + 1;

    if (previewMode === "fail" && !hasFailedPreview) {
      hasFailedPreview = true;
      // What the server says when ClickHouse stops at the time limit.
      throw fail(
        504,
        "This query took longer than 45 seconds and was stopped before it finished. Try a shorter time range or more specific filters.",
      );
    }

    const range = TelemetryRulePreviewUtil.getRange({
      windowInSeconds: Number(body[previewSignal[1]] || 60),
      now: NOW,
    });

    if (previewMode === "empty") {
      return ok({
        buckets: [],
        windowInSeconds: range.windowInSeconds,
        startTime: range.startTime.toISOString(),
        endTime: range.endTime.toISOString(),
      });
    }
    const windowMs = range.windowInSeconds * 1000;
    const spikeAt = NOW.getTime() - 2 * 60 * MINUTE;
    const buckets = [];

    for (
      let start = range.startTime.getTime();
      start < range.endTime.getTime();
      start += windowMs
    ) {
      const isSpike = spikeAt >= start && spikeAt < start + windowMs;
      buckets.push({
        time: new Date(start).toISOString(),
        value: isSpike ? 40 : 3 + ((start / windowMs) % 4),
      });
    }

    return ok({
      buckets,
      windowInSeconds: range.windowInSeconds,
      startTime: range.startTime.toISOString(),
      endTime: range.endTime.toISOString(),
    });
  }

  // Who is told when a monitor goes down (?whoIsTold=).
  if (method === "GET" && parsed.pathname.includes("/who-is-told/monitor/")) {
    if (failures.has("who-is-told") && !hasFailedWhoIsTold) {
      hasFailedWhoIsTold = true;
      /*
       * A gateway's 502: the server could not be reached. Answered, not
       * thrown, as API.get answers an error response.
       */
      return fail(502, "Bad Gateway");
    }

    if (failures.has("who-is-told-reference") && !hasFailedWhoIsTold) {
      hasFailedWhoIsTold = true;
      /*
       * A failure the server could not explain, as its last-resort handler
       * answers it (Server/Utils/UnexplainedServerError): its sentence and
       * the reference of its log lines.
       */
      return new HTTPErrorResponse(
        500,
        {
          message: getUnexplainedServerErrorMessage("1f0c9a2b"),
          [ERROR_REFERENCE_FIELD]: "1f0c9a2b",
        },
        {},
      );
    }

    /*
     * A Recheck that fails (#7308): the first read worked, and the card
     * keeps its answer while it says why checking again did not.
     */
    if (
      failures.has("who-is-told-recheck") &&
      !hasFailedWhoIsToldRecheck &&
      parsed.searchParams.get("refresh") === "true"
    ) {
      hasFailedWhoIsToldRecheck = true;
      return fail(502, "Bad Gateway");
    }

    return ok(whoIsTold(parsed.pathname.split("/").pop()));
  }

  /*
   * Who a monitor not created yet would tell (#7055): Create Monitor's
   * criteria, answered as the overview's monitor is, for the form's name.
   */
  if (method === "POST" && parsed.pathname.endsWith("/who-is-told/draft")) {
    const name = typeof body.name === "string" ? body.name : "";

    return ok(
      withDraftCriteriaIds(
        { ...whoIsTold("", name), monitorId: "", monitorName: name },
        body.monitorSteps,
      ),
    );
  }

  /*
   * A monitor's last fire drill (GET /on-call-test-page/fire-drill/last/
   * :monitorId, #9386), which When this goes down reads under its chain:
   * none by default, so the card ends where it did; ?fireDrill=last gives
   * the subject monitor one (lastFireDrill).
   */
  if (
    method === "GET" &&
    parsed.pathname.includes("/on-call-test-page/fire-drill/last/")
  ) {
    return ok({ fireDrill: lastFireDrill(parsed.pathname.split("/").pop()) });
  }

  // What refers to a monitor (?usedBy=).
  if (method === "GET" && parsed.pathname.includes("/used-by/monitor/")) {
    if (failures.has("used-by") && !hasFailedUsedBy) {
      hasFailedUsedBy = true;
      return fail(502, "Bad Gateway");
    }

    return ok(usedBy(parsed));
  }

  // What Security Events says about the hosts a monitor checks (?security=).
  if (
    method === "POST" &&
    parsed.pathname.endsWith("/security-case/resource-security")
  ) {
    return monitorSecurity(body);
  }

  // The template the subject monitor is linked to (?template=).
  if (parsed.pathname.includes("/monitor-template")) {
    const answer = answerMonitorTemplate(method, parsed.pathname, body);
    if (answer) {
      return ok(answer);
    }
  }

  const ofTheList = answerMonitorList(method, parsed.pathname, url);
  if (ofTheList) {
    return ok(ofTheList);
  }

  /*
   * A new monitor's name, asked about as it is typed (#10761): no other
   * monitor of the project has it.
   */
  if (method === "GET") {
    const names = answerUniqueNames({ url });
    if (names) {
      return ok(names);
    }
  }

  fixture.unhandled.push({ kind: "api", method, url });
  return ok({ data: [], count: 0 });
}

/*
 * The Dashboard's API, and the base one under it: GlobalConfigUtil reads
 * GET /global-config/vars through that one.
 */
for (const api of [API, BaseAPI]) {
  api.get = async (options) => {
    return handleApi("GET", options);
  };
  api.post = async (options) => {
    return handleApi("POST", options);
  };
  api.put = async (options) => {
    return handleApi("PUT", options);
  };
  api.delete = async (options) => {
    return handleApi("DELETE", options);
  };
  api.fetch = async (options) => {
    return handleApi(options.method || "GET", options);
  };
}

// The production helpers, handed the page's i18next instance before it starts.
followLanguageForPage(i18next);
followLanguageForDates(i18next);

/*
 * English, the fallback, is in the bundle; German and Persian are each a
 * chunk of its own, loaded only by a page drawn in that language, as the
 * Dashboard loads a locale (src/Utils/I18nLocaleLoader.ts), and built as the
 * Dashboard ships them (server.js, SuiteHelpers/FixtureLocalesBuild.js).
 * Imported whole, they were parsed on every page load of every test (#8366).
 */
const LOCALE_LOADERS = {
  de: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/de.json");
  },
  fa: () => {
    return import("../../../App/FeatureSet/Dashboard/src/Locales/fa.json");
  },
};

await i18next.use(initReactI18next).init({
  lng: languageMode,
  fallbackLng: "en",
  resources: await localeResources({
    language: languageMode,
    english: EN,
    loaders: LOCALE_LOADERS,
  }),
  interpolation: { escapeValue: false },
  keySeparator: false,
  nsSeparator: false,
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

function FixtureLayout() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  return <MonitorViewLayout {...pageProps(undefined)} />;
}

function StubPage(props) {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  const location = useLocation();
  return (
    <main className="mx-auto max-w-3xl px-8 py-16">
      <h1 className="text-xl font-semibold text-gray-900">{props.title}</h1>
      <p
        data-testid="stub-page"
        data-page={props.pageKey}
        className="mt-2 break-all font-mono text-sm text-gray-600"
      >
        {location.pathname}
      </p>
    </main>
  );
}

/*
 * Every monitor sub-page but Monitoring Logs (and, with ?criteria= or
 * ?template=, the Criteria page), and every page the overview links to.
 */
const STUB_PAGES = [
  ...Object.values(PageMap)
    .filter((pageKey) => {
      return (
        String(pageKey).startsWith("MONITOR_VIEW_") &&
        pageKey !== PageMap.MONITOR_VIEW_LOGS &&
        !(
          (criteriaMode || templateMode) &&
          pageKey === PageMap.MONITOR_VIEW_CRITERIA
        ) &&
        !(templateMode && pageKey === PageMap.MONITOR_VIEW_PROBES) &&
        !(settingsMode && pageKey === PageMap.MONITOR_VIEW_SETTINGS)
      );
    })
    .map((pageKey) => {
      return [pageKey, String(pageKey)];
    }),
  [PageMap.INCIDENT_VIEW, "Incident"],
  [PageMap.ALERT_VIEW, "Alert"],
  [PageMap.NETWORK_DEVICE_VIEW, "Network Device"],
  [PageMap.NETWORK_SITE_VIEW, "Network Site"],
  [PageMap.MONITORS, "Monitors"],
  [PageMap.INCIDENTS, "Incidents"],
  [PageMap.ALERTS, "Alerts"],
  [PageMap.HOME, "Home"],
].filter(([pageKey]) => {
  return Boolean(pageKey && RouteMap[pageKey]);
});

// Create Monitor, under the dashboard's own navigation hooks.
function CreateMonitorPage() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  return (
    <main className="py-6">
      <MonitorCreate {...pageProps(PageMap.MONITOR_CREATE)} />
    </main>
  );
}

// Settings > Monitor Templates, under the dashboard's own navigation hooks.
function MonitorTemplatesPage() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  return (
    <main className="py-6">
      <MonitorTemplates {...pageProps(PageMap.MONITORS_SETTINGS_TEMPLATES)} />
    </main>
  );
}

// A template's own page (?template=), under the same hooks.
function MonitorTemplatePage() {
  Navigation.setNavigateHook(useNavigate());
  Navigation.setLocation(useLocation());
  Navigation.setParams(useParams());
  return (
    <main className="py-6">
      <MonitorTemplatesView
        {...pageProps(PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW)}
      />
    </main>
  );
}

const CREATED_MONITOR_PATH = RouteMap[PageMap.MONITOR_VIEW]
  .toString()
  .replace(":id", CREATED_MONITOR_ID);

function monitorPath(typeKey) {
  return `/dashboard/${PROJECT_ID}/monitors/${monitors[typeKey]._id}`;
}

/*
 * Like the dashboard's App, this reads the location on every navigation, so
 * the route elements are created again and the monitor view, which stays
 * mounted when the reader moves from one monitor to another, re-renders
 * with the new id.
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
        {showNav ? (
          <nav
            aria-label="Fixture monitors"
            className="flex w-full flex-wrap gap-x-4 gap-y-1 text-xs"
          >
            {TYPE_KEYS.map((typeKey) => {
              return (
                <Link
                  key={typeKey}
                  data-testid={`fixture-link-${typeKey}`}
                  to={`${monitorPath(typeKey)}${location.search}`}
                  className="text-indigo-600 hover:underline"
                >
                  {MONITOR_DEFINITIONS[typeKey].name}
                </Link>
              );
            })}
          </nav>
        ) : null}
      </header>
      <div className="mx-auto max-w-[1440px] px-4 sm:px-8">
        <Routes>
          <Route
            path={RouteMap[PageMap.MONITOR_CREATE].toString()}
            element={<CreateMonitorPage />}
          />
          <Route
            path={RouteMap[PageMap.MONITORS_SETTINGS_TEMPLATES].toString()}
            element={<MonitorTemplatesPage />}
          />
          <Route
            path={RouteMap[PageMap.MONITORS_SETTINGS_TEMPLATES_VIEW].toString()}
            element={<MonitorTemplatePage />}
          />
          <Route
            path={CREATED_MONITOR_PATH}
            element={
              <StubPage pageKey="created-monitor" title="Created monitor" />
            }
          />
          <Route
            path={RouteMap[PageMap.MONITOR_VIEW].toString()}
            element={<FixtureLayout />}
          >
            <Route
              index
              element={<MonitorView {...pageProps(PageMap.MONITOR_VIEW)} />}
            />
            <Route
              path="logs"
              element={
                <MonitorLogs {...pageProps(PageMap.MONITOR_VIEW_LOGS)} />
              }
            />
            {templateMode ? (
              <Route
                path="probes"
                element={
                  <MonitorProbesPage
                    {...pageProps(PageMap.MONITOR_VIEW_PROBES)}
                  />
                }
              />
            ) : null}
            {criteriaMode || templateMode ? (
              <Route
                path="criteria"
                element={
                  <MonitorCriteriaPage
                    {...pageProps(PageMap.MONITOR_VIEW_CRITERIA)}
                  />
                }
              />
            ) : null}
            {settingsMode ? (
              <Route
                path="settings"
                element={
                  <MonitorSettingsPage
                    {...pageProps(PageMap.MONITOR_VIEW_SETTINGS)}
                  />
                }
              />
            ) : null}
          </Route>
          {STUB_PAGES.map(([pageKey, title]) => {
            return (
              <Route
                key={pageKey}
                path={RouteMap[pageKey].toString()}
                element={<StubPage pageKey={pageKey} title={title} />}
              />
            );
          })}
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
 * at once, not in a React transition (Tests/Ops/E2EFixtureRouters). Beside it,
 * as there, the corner where the Dashboard says a change worked (ToastRegion).
 */
createRoot(document.getElementById("root")).render(
  <>
    <BrowserRouter useTransitions={false}>
      <FixtureApp />
    </BrowserRouter>
    <ToastRegion />
  </>,
);
