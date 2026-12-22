import PageMap from "../../Utils/PageMap";
import {
  getEntityStateSuggestions,
  getMonitorEntityState,
  getResolvableEntityState,
  getScheduledMaintenanceEntityState,
  PageEntityState,
} from "./PageEntityState";
import ResourcePageContextUtil from "./ResourcePageContext";
import {
  PALETTE_LIST_CREATE_ACTIONS,
  PaletteListCreateAction,
} from "../CommandPalette/DashboardCommandPaletteHelpers";
import AlertStateUtil from "../../Utils/AlertState";
import {
  getHomeBreadcrumbs,
  getOnCallDutyBreadcrumbs,
  getSettingsBreadcrumbs,
  getStatusPagesBreadcrumbs,
} from "../../Utils/Breadcrumbs";
import { getUserSettingsBreadcrumbs } from "../../Utils/Breadcrumbs/UserSettingsBreadcrumbs";
import IncidentStateUtil from "../../Utils/IncidentState";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import RouteParams from "../../Utils/RouteParams";
import CreateFormAddress from "Common/UI/Utils/CreateFormAddress";
import Link from "Common/Types/Link";
import DashboardModel from "Common/Models/DatabaseModels/Dashboard";
import Form from "Common/Models/DatabaseModels/Form";
import IncomingCallPolicy from "Common/Models/DatabaseModels/IncomingCallPolicy";
import OnCallDutyPolicy from "Common/Models/DatabaseModels/OnCallDutyPolicy";
import OnCallDutyPolicySchedule from "Common/Models/DatabaseModels/OnCallDutyPolicySchedule";
import Runbook from "Common/Models/DatabaseModels/Runbook";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import Team from "Common/Models/DatabaseModels/Team";
import ScheduledMaintenanceStateUtil from "../../Utils/ScheduledMaintenanceState";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import CloudAccount from "Common/Models/DatabaseModels/CloudAccount";
import DataAsset from "Common/Models/DatabaseModels/DataAsset";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import DataStore from "Common/Models/DatabaseModels/DataStore";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import ScheduledMaintenanceState from "Common/Models/DatabaseModels/ScheduledMaintenanceState";
import ProjectUtil from "Common/UI/Utils/Project";
import ResolvedStateUtil, {
  ResolvedStateList,
} from "Common/Utils/ResolvedState";
import ScheduledMaintenanceStartUtil, {
  ScheduledMaintenancePhaseOfState,
} from "Common/Utils/ScheduledMaintenanceStart";
import { StateListType } from "Common/Utils/StateOrder";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import RumApplication from "Common/Models/DatabaseModels/RumApplication";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import SecurityCase from "Common/Models/DatabaseModels/SecurityCase";
import Workflow from "Common/Models/DatabaseModels/Workflow";
import Service from "Common/Models/DatabaseModels/Service";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import Route from "Common/Types/API/Route";
import AIChatPageContextType, {
  AIChatPageContext,
  AIChatPageContextHelper,
} from "Common/Types/AI/AIChatPageContext";
import Select from "Common/Types/BaseDatabase/Select";
import IconProp from "Common/Types/Icon/IconProp";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import Navigation from "Common/UI/Utils/Navigation";
import {
  getGlobalTranslator,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import {
  formatRecordNumber,
  getNumberedRecordName,
} from "Common/Utils/Project/RecordNumber";

/*
 * Detects what the user is looking at in the dashboard so Ask AI can offer
 * "ask about this incident"-style context: a chip in the composer, contextual
 * suggested questions, and a hint the server folds into the system prompt.
 */

export interface DashboardPageContext extends AIChatPageContext {
  /*
   * Lower-case noun for UI copy — "incident", "monitor", "the logs explorer".
   * An English key, put into a translated sentence as a term.
   */
  noun: string;
  /*
   * Short label for the composer chip — "This incident", "Logs explorer".
   * English or already translated; the chip translates it when drawn.
   */
  chipLabel: string;
  icon: IconProp;
  // True when the context points at one specific record (has an entityId).
  isEntity: boolean;
  /*
   * The page on screen's own name, where it says more than the chip's
   * label: "API Keys" beside "Project Settings" (#7062). An English key,
   * as its menu and its breadcrumbs name it; the chip translates it. It
   * stays in the browser: the server names the page from `page`.
   */
  pageTitle?: string | undefined;
  /*
   * Where that record stands (resolved, not operational, not started yet),
   * read with its title each time Ask AI opens on it. It picks the
   * questions Ask AI suggests and stays in the browser: the server reads
   * the record itself.
   */
  entityState?: PageEntityState | undefined;
}

export interface SuggestedQuestion {
  icon: IconProp;
  title: string;
  question: string;
}

// What one read of the record on screen says about it.
export interface ResolvedPageEntity {
  // Its display title, or null when it has none to show.
  title: string | null;
  // Where it stands, for a record whose questions follow its state.
  state?: PageEntityState | undefined;
}

// OpenTelemetry trace ids are hex (not OneUptime UUIDs).
const TRACE_ID_REGEX: RegExp = /^[0-9a-fA-F]{8,64}$/;

interface EntityPageRule {
  pageMapKey: PageMap;
  type: AIChatPageContextType;
  noun: string;
  chipLabel: string;
  icon: IconProp;
  isValidId: (id: string) => boolean;
}

interface AreaPageRule {
  // Matched with isStartWith against this base route (subpages included).
  baseRoute: Route | undefined;
  type: AIChatPageContextType;
  noun: string;
  chipLabel: string;
  icon: IconProp;
}

const isUuid: (id: string) => boolean = (id: string): boolean => {
  return ObjectID.isValidUUID(id);
};

/*
 * A numbered record's title for the chip and the prompt: its number, then
 * its title - "INC-18 Manually declared" - or null without a title, so the
 * chip keeps its plain label ("This incident").
 */
const getNumberedEntityTitle: (data: {
  title: string | null | undefined;
  number: string | undefined;
}) => string | null = (data: {
  title: string | null | undefined;
  number: string | undefined;
}): string | null => {
  if (!data.title || !data.title.trim()) {
    return null;
  }

  return getNumberedRecordName({ number: data.number, name: data.title });
};

/*
 * Entity pages are checked first, most specific wins. The id extracted from
 * the URL is validated (UUID / hex) so static sibling pages that also match
 * the `:id` wildcard — e.g. /monitors/inoperational — fall through to the
 * area rules instead of being mistaken for an entity.
 */
const entityPageRules: Array<EntityPageRule> = [
  {
    pageMapKey: PageMap.INCIDENT_VIEW,
    type: AIChatPageContextType.Incident,
    noun: translationKey("incident"),
    chipLabel: "This incident",
    icon: IconProp.Alert,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.ALERT_VIEW,
    type: AIChatPageContextType.Alert,
    noun: translationKey("alert"),
    chipLabel: "This alert",
    icon: IconProp.ExclaimationCircle,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.MONITOR_VIEW,
    type: AIChatPageContextType.Monitor,
    noun: translationKey("monitor"),
    chipLabel: "This monitor",
    icon: IconProp.AltGlobe,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.SCHEDULED_MAINTENANCE_VIEW,
    type: AIChatPageContextType.ScheduledMaintenanceEvent,
    noun: translationKey("maintenance event"),
    chipLabel: "This maintenance event",
    icon: IconProp.Clock,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.SERVICE_VIEW,
    type: AIChatPageContextType.TelemetryService,
    noun: translationKey("service"),
    chipLabel: "This service",
    icon: IconProp.SquareStack,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.RUM_APPLICATION_VIEW,
    type: AIChatPageContextType.RumApplication,
    noun: translationKey("RUM application"),
    chipLabel: "This RUM application",
    icon: IconProp.AltGlobe,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.TRACE_VIEW,
    type: AIChatPageContextType.Trace,
    noun: translationKey("trace"),
    chipLabel: "This trace",
    icon: IconProp.Waterfall,
    isValidId: (id: string) => {
      return TRACE_ID_REGEX.test(id);
    },
  },
  {
    pageMapKey: PageMap.EXCEPTIONS_VIEW,
    type: AIChatPageContextType.Exception,
    noun: translationKey("exception"),
    chipLabel: "This exception",
    icon: IconProp.Bug,
    isValidId: isUuid,
  },
  /*
   * An AI insight's detail page (both the inbox view and product-scoped AI
   * insight detail routes): "this AI insight" resolves to the finding on
   * screen so Ask AI reads its evidence, correlates deployments and drafts
   * remediation steps.
   */
  {
    pageMapKey: PageMap.AI_INSIGHT_VIEW,
    type: AIChatPageContextType.AIInsight,
    noun: translationKey("AI insight"),
    chipLabel: "This AI insight",
    icon: IconProp.LightBulb,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.LOGS_AI_INSIGHT_VIEW,
    type: AIChatPageContextType.AIInsight,
    noun: translationKey("AI insight"),
    chipLabel: "This AI insight",
    icon: IconProp.LightBulb,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.METRICS_AI_INSIGHT_VIEW,
    type: AIChatPageContextType.AIInsight,
    noun: translationKey("AI insight"),
    chipLabel: "This AI insight",
    icon: IconProp.LightBulb,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.TRACES_AI_INSIGHT_VIEW,
    type: AIChatPageContextType.AIInsight,
    noun: translationKey("AI insight"),
    chipLabel: "This AI insight",
    icon: IconProp.LightBulb,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.PROFILES_AI_INSIGHT_VIEW,
    type: AIChatPageContextType.AIInsight,
    noun: translationKey("AI insight"),
    chipLabel: "This AI insight",
    icon: IconProp.LightBulb,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.EXCEPTIONS_AI_INSIGHT_VIEW,
    type: AIChatPageContextType.AIInsight,
    noun: translationKey("AI insight"),
    chipLabel: "This AI insight",
    icon: IconProp.LightBulb,
    isValidId: isUuid,
  },
  /*
   * A workflow's pages, its Builder among them: "this workflow" is this one,
   * which Ask AI reads and can change - each change asked first.
   */
  {
    pageMapKey: PageMap.WORKFLOW_VIEW,
    type: AIChatPageContextType.Workflow,
    noun: translationKey("workflow"),
    chipLabel: "This workflow",
    icon: IconProp.Workflow,
    isValidId: isUuid,
  },
  /*
   * A security case's page: Ask AI reads the case, its detections and its
   * triage (query_security_cases), and can add a note or start a playbook
   * on it - each asked first.
   */
  {
    pageMapKey: PageMap.SECURITY_CASE_VIEW,
    type: AIChatPageContextType.SecurityCase,
    noun: translationKey("security case"),
    chipLabel: "This security case",
    icon: IconProp.ShieldExclamation,
    isValidId: isUuid,
  },
  /*
   * A data store's pages, and a data security issue's: Ask AI reads the
   * store - what it holds, who can reach it, its issues - or the issue and
   * how to fix it (DataSecurityTools), never a sensitive value.
   */
  {
    pageMapKey: PageMap.DATA_SECURITY_STORE_VIEW,
    type: AIChatPageContextType.DataStore,
    noun: translationKey("data store"),
    chipLabel: "This data store",
    icon: IconProp.Database,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.DATA_SECURITY_ISSUE_VIEW,
    type: AIChatPageContextType.DataSecurityIssue,
    noun: translationKey("data security issue"),
    chipLabel: "This data security issue",
    icon: IconProp.ShieldExclamation,
    isValidId: isUuid,
  },
  /*
   * A table's pages in Data Observability - its overview, Lineage tab,
   * checks and the rest (#6735): Ask AI reads that table by its ID - how
   * fresh it is, what it is built from and what is built from it - so
   * "this table" is the one on screen, even when several databases have a
   * table of its name.
   */
  {
    pageMapKey: PageMap.DATA_OBSERVABILITY_TABLE_VIEW,
    type: AIChatPageContextType.DataTable,
    noun: translationKey("table"),
    chipLabel: "This table",
    icon: IconProp.TableCells,
    isValidId: isUuid,
  },
  /*
   * A status page's pages, and an on-call policy's (#7062): "how do I put
   * this on my own domain?" and "how do I add someone to this?" are about
   * the one on screen, and end at its own page (#7065).
   */
  {
    pageMapKey: PageMap.STATUS_PAGE_VIEW,
    type: AIChatPageContextType.StatusPage,
    noun: translationKey("status page"),
    chipLabel: "This status page",
    icon: IconProp.CheckCircle,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.ON_CALL_DUTY_POLICY_VIEW,
    type: AIChatPageContextType.OnCallPolicy,
    noun: translationKey("on-call policy"),
    chipLabel: "This on-call policy",
    icon: IconProp.Call,
    isValidId: isUuid,
  },
  /*
   * One on-call schedule's pages, one incoming call policy's, one team's,
   * one dashboard's, one runbook's, one SLO's and one form's (#10104):
   * "how do I add a layer to this schedule?" is about the one on screen,
   * and ends at its own page (#7065). Each with its area's own icon.
   */
  {
    pageMapKey: PageMap.ON_CALL_DUTY_SCHEDULE_VIEW,
    type: AIChatPageContextType.OnCallSchedule,
    noun: translationKey("on-call schedule"),
    chipLabel: "This on-call schedule",
    icon: IconProp.Calendar,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.ON_CALL_DUTY_INCOMING_CALL_POLICY_VIEW,
    type: AIChatPageContextType.IncomingCallPolicy,
    noun: translationKey("incoming call policy"),
    chipLabel: "This incoming call policy",
    icon: IconProp.IncomingCall,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.TEAM_VIEW,
    type: AIChatPageContextType.Team,
    noun: translationKey("team"),
    chipLabel: "This team",
    icon: IconProp.Team,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.DASHBOARD_VIEW,
    type: AIChatPageContextType.Dashboard,
    noun: translationKey("dashboard"),
    chipLabel: "This dashboard",
    icon: IconProp.ChartPie,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.RUNBOOK_VIEW,
    type: AIChatPageContextType.Runbook,
    noun: translationKey("runbook"),
    chipLabel: "This runbook",
    icon: IconProp.BookOpen,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.SLO_VIEW,
    type: AIChatPageContextType.Slo,
    noun: translationKey("SLO"),
    chipLabel: "This SLO",
    icon: IconProp.Gauge,
    isValidId: isUuid,
  },
  {
    pageMapKey: PageMap.FORM_VIEW,
    type: AIChatPageContextType.Form,
    noun: translationKey("form"),
    chipLabel: "This form",
    icon: IconProp.ClipboardDocumentList,
    isValidId: isUuid,
  },
];

/*
 * THE PAGES WHERE A PROJECT IS SET UP (#7062): Home, Project Settings, the
 * person's own User Settings, On-Call and Status Pages, each by the root
 * its pages are under. Read after the records' and the lists' rules, so a
 * status page's own pages stay that status page, and an on-call policy's
 * that policy.
 */
interface SetupPageRule {
  baseRoute: Route | undefined;
  type: AIChatPageContextType;
  noun: string;
  chipLabel: string;
  icon: IconProp;
  // The trail of the page on screen, by its route template, when it has one.
  getBreadcrumbs: (path: string) => Array<Link> | undefined;
}

const setupPageRules: Array<SetupPageRule> = [
  {
    baseRoute: RouteMap[PageMap.HOME],
    type: AIChatPageContextType.Home,
    noun: translationKey("Home"),
    chipLabel: "Home",
    icon: IconProp.Home,
    getBreadcrumbs: getHomeBreadcrumbs,
  },
  {
    baseRoute: new Route(`/dashboard/${RouteParams.ProjectID}/settings`),
    type: AIChatPageContextType.ProjectSettings,
    noun: translationKey("Project Settings"),
    chipLabel: "Project Settings",
    icon: IconProp.Settings,
    getBreadcrumbs: getSettingsBreadcrumbs,
  },
  {
    baseRoute: new Route(`/dashboard/${RouteParams.ProjectID}/user-settings`),
    type: AIChatPageContextType.UserSettings,
    noun: translationKey("User Settings"),
    chipLabel: "User Settings",
    icon: IconProp.User,
    getBreadcrumbs: getUserSettingsBreadcrumbs,
  },
  {
    baseRoute: new Route(`/dashboard/${RouteParams.ProjectID}/on-call-duty`),
    type: AIChatPageContextType.OnCall,
    noun: translationKey("On-Call"),
    chipLabel: "On-Call",
    icon: IconProp.Call,
    getBreadcrumbs: getOnCallDutyBreadcrumbs,
  },
  {
    baseRoute: RouteMap[PageMap.STATUS_PAGES],
    type: AIChatPageContextType.StatusPagesList,
    noun: translationKey("status pages"),
    chipLabel: "Status Pages",
    icon: IconProp.CheckCircle,
    getBreadcrumbs: getStatusPagesBreadcrumbs,
  },
];

/*
 * The contexts that also say which of their pages is on screen (#7062):
 * the setup pages, whose area has many pages - API Keys, Labels, SSO -
 * and the records whose own pages Ask AI opens (#7065, #10104), where
 * "here" is a status page's Custom Domains, a policy's Escalation Rules,
 * a monitor's Criteria or a schedule's Layers. Every one of them is a
 * record kind of the server's catalog of record pages, which names the
 * page; a list's own questions are about its data, and keep the context
 * they had.
 */
const PAGE_TELLING_CONTEXT_TYPES: ReadonlyArray<AIChatPageContextType> = [
  AIChatPageContextType.Home,
  AIChatPageContextType.ProjectSettings,
  AIChatPageContextType.UserSettings,
  AIChatPageContextType.OnCall,
  AIChatPageContextType.StatusPagesList,
  AIChatPageContextType.CreateForm,
  AIChatPageContextType.StatusPage,
  AIChatPageContextType.OnCallPolicy,
  AIChatPageContextType.Monitor,
  AIChatPageContextType.Incident,
  AIChatPageContextType.Alert,
  AIChatPageContextType.ScheduledMaintenanceEvent,
  AIChatPageContextType.TelemetryService,
  AIChatPageContextType.Workflow,
  AIChatPageContextType.OnCallSchedule,
  AIChatPageContextType.IncomingCallPolicy,
  AIChatPageContextType.Team,
  AIChatPageContextType.Dashboard,
  AIChatPageContextType.Runbook,
  AIChatPageContextType.Slo,
  AIChatPageContextType.Form,
];

/*
 * THE FORMS THAT CREATE SOMETHING (#7062): "what does this field do?" is
 * about the form on screen. A product's own create page (Create Monitor,
 * Declare Incident), and a list's create form opened from its address
 * (?create=1: Create Status Page, Invite User), named as Search names
 * them (PALETTE_LIST_CREATE_ACTIONS). Read before the lists' rules, which
 * would take Create Monitor for the monitors list.
 */
interface CreateFormRule {
  page: PageMap;
  // The form's name, as its page and Search give it: an English key.
  title: string;
  // A list's form, opened on the list's own address with ?create=1.
  isListForm: boolean;
}

const createFormRules: Array<CreateFormRule> = [
  { page: PageMap.MONITOR_CREATE, title: "Create Monitor", isListForm: false },
  {
    page: PageMap.INCIDENT_CREATE,
    title: "Declare Incident",
    isListForm: false,
  },
  { page: PageMap.ALERT_CREATE, title: "Create Alert", isListForm: false },
  {
    page: PageMap.SCHEDULED_MAINTENANCE_EVENT_CREATE,
    title: "Create Maintenance Event",
    isListForm: false,
  },
  {
    page: PageMap.ANNOUNCEMENT_CREATE,
    title: "Create Announcement",
    isListForm: false,
  },
  ...PALETTE_LIST_CREATE_ACTIONS.map(
    (action: PaletteListCreateAction): CreateFormRule => {
      return { page: action.page, title: action.title, isListForm: true };
    },
  ),
];

/*
 * A cloud account's pages, and Cloud > Accounts. Read before every other
 * rule: they are under /cloud, where a cloud resource's own pages are
 * (/cloud/:id), so the resource detection would take an account's
 * address for a list of cloud resources.
 */
const CLOUD_ACCOUNT_PAGE_RULE: EntityPageRule = {
  pageMapKey: PageMap.CLOUD_ACCOUNT_VIEW,
  type: AIChatPageContextType.CloudAccount,
  noun: translationKey("cloud account"),
  chipLabel: "This cloud account",
  icon: IconProp.Cloud,
  isValidId: isUuid,
};

const CLOUD_ACCOUNTS_PAGE_RULE: AreaPageRule = {
  baseRoute: RouteMap[PageMap.CLOUD_ACCOUNTS],
  type: AIChatPageContextType.CloudAccountsList,
  noun: translationKey("cloud accounts"),
  chipLabel: "Cloud accounts",
  icon: IconProp.Cloud,
};

const areaPageRules: Array<AreaPageRule> = [
  {
    baseRoute: RouteMap[PageMap.AI_INSIGHTS],
    type: AIChatPageContextType.AIInsightsList,
    noun: translationKey("AI insights"),
    chipLabel: "AI Insights",
    icon: IconProp.LightBulb,
  },
  {
    baseRoute: RouteMap[PageMap.RUM_APPLICATIONS],
    type: AIChatPageContextType.RumApplications,
    noun: translationKey("RUM applications"),
    chipLabel: "RUM applications",
    icon: IconProp.AltGlobe,
  },
  {
    baseRoute: RouteMap[PageMap.SERVICES],
    type: AIChatPageContextType.TelemetryServicesList,
    noun: translationKey("services"),
    chipLabel: "Services",
    icon: IconProp.SquareStack,
  },
  {
    baseRoute: RouteMap[PageMap.INCIDENTS],
    type: AIChatPageContextType.IncidentsList,
    noun: translationKey("incidents"),
    chipLabel: "Incidents",
    icon: IconProp.Alert,
  },
  {
    baseRoute: RouteMap[PageMap.ALERTS],
    type: AIChatPageContextType.AlertsList,
    noun: translationKey("alerts"),
    chipLabel: "Alerts",
    icon: IconProp.ExclaimationCircle,
  },
  {
    baseRoute: RouteMap[PageMap.MONITORS],
    type: AIChatPageContextType.MonitorsList,
    noun: translationKey("monitors"),
    chipLabel: "Monitors",
    icon: IconProp.AltGlobe,
  },
  {
    baseRoute: RouteMap[PageMap.SCHEDULED_MAINTENANCE_EVENTS],
    type: AIChatPageContextType.ScheduledMaintenanceList,
    noun: translationKey("scheduled maintenance"),
    chipLabel: "Scheduled maintenance",
    icon: IconProp.Clock,
  },
  {
    baseRoute: RouteMap[PageMap.LOGS],
    type: AIChatPageContextType.LogsExplorer,
    noun: translationKey("logs"),
    chipLabel: "Logs",
    icon: IconProp.Logs,
  },
  {
    baseRoute: RouteMap[PageMap.TRACES],
    type: AIChatPageContextType.TracesExplorer,
    noun: translationKey("traces"),
    chipLabel: "Traces",
    icon: IconProp.Waterfall,
  },
  {
    baseRoute: RouteMap[PageMap.METRICS],
    type: AIChatPageContextType.MetricsExplorer,
    noun: translationKey("metrics"),
    chipLabel: "Metrics",
    icon: IconProp.Heartbeat,
  },
  {
    baseRoute: RouteMap[PageMap.PROFILES],
    type: AIChatPageContextType.ProfilesExplorer,
    noun: translationKey("profiles"),
    chipLabel: "Profiles",
    icon: IconProp.Fire,
  },
  {
    /*
     * Every other Security Events page - the case queue, the events,
     * entities, detections, playbooks: Ask AI searches the security events
     * in plain words and reads cases, threat intel and playbooks.
     */
    baseRoute: RouteMap[PageMap.SECURITY_EVENTS],
    type: AIChatPageContextType.SecurityEvents,
    noun: translationKey("security events"),
    chipLabel: "Security Events",
    icon: IconProp.ShieldExclamation,
  },
  {
    /*
     * Every other Data Security page - the overview, the stores, issues,
     * sensitive data, access, compliance: Ask AI reads the stores, the
     * issues and who can reach what.
     */
    baseRoute: RouteMap[PageMap.DATA_SECURITY],
    type: AIChatPageContextType.DataSecurity,
    noun: translationKey("data security"),
    chipLabel: "Data Security",
    icon: IconProp.ShieldCheck,
  },
  {
    /*
     * The exceptions area has no plain base entry in RouteMap (EXCEPTIONS
     * points at /exceptions/unresolved and EXCEPTIONS_ROOT is a `/*` wildcard
     * that segment-matching cannot use), so build the base route here.
     */
    baseRoute: new Route(`/dashboard/${RouteParams.ProjectID}/exceptions`),
    type: AIChatPageContextType.ExceptionsList,
    noun: translationKey("exceptions"),
    chipLabel: "Exceptions",
    icon: IconProp.Bug,
  },
];

export default class PageContextUtil {
  /*
   * Best-effort: never throws — a page we cannot classify simply yields no
   * context and Ask AI behaves exactly as before.
   */
  public static detectPageContext(): DashboardPageContext | null {
    const context: DashboardPageContext | null =
      PageContextUtil.detectPageSubject();

    if (!context || !PAGE_TELLING_CONTEXT_TYPES.includes(context.type)) {
      return context;
    }

    /*
     * Which page it is (#7062): its route template, which the server names
     * from its own catalogs - never the address, with its ids.
     */
    const page: string | undefined = PageContextUtil.getCurrentPageTemplate();

    return page ? { ...context, page } : context;
  }

  /*
   * The route template of the page on screen, as the Dashboard's route map
   * has it ("/dashboard/:projectId/settings/api-keys"), or undefined.
   */
  public static getCurrentPageTemplate(): string | undefined {
    try {
      return AIChatPageContextHelper.sanitizePage(
        Navigation.getRoutePath(RouteUtil.getRoutes()).replace(/\/+$/, ""),
      );
    } catch {
      return undefined;
    }
  }

  private static detectPageSubject(): DashboardPageContext | null {
    try {
      const cloudAccountContext: DashboardPageContext | null =
        PageContextUtil.detectCloudAccountPage();
      if (cloudAccountContext) {
        return cloudAccountContext;
      }

      const resourceContext: DashboardPageContext | null =
        ResourcePageContextUtil.detect();
      if (resourceContext) {
        return resourceContext;
      }

      for (const rule of entityPageRules) {
        const route: Route | undefined = RouteMap[rule.pageMapKey];

        if (!route || !Navigation.isStartWith(route)) {
          continue;
        }

        const entityId: string | null = Navigation.getParamByName(
          RouteParams.ModelID,
          route,
        );

        if (!entityId || !rule.isValidId(entityId)) {
          continue;
        }

        return {
          type: rule.type,
          entityId: entityId,
          noun: rule.noun,
          chipLabel: rule.chipLabel,
          icon: rule.icon,
          isEntity: true,
        };
      }

      const createForm: DashboardPageContext | null =
        PageContextUtil.detectCreateForm();
      if (createForm) {
        return createForm;
      }

      for (const rule of areaPageRules) {
        if (!rule.baseRoute || !Navigation.isStartWith(rule.baseRoute)) {
          continue;
        }

        return {
          type: rule.type,
          noun: rule.noun,
          chipLabel: rule.chipLabel,
          icon: rule.icon,
          isEntity: false,
        };
      }

      return PageContextUtil.detectSetupPage();
    } catch {
      // Detection is a nice-to-have; fall through to "no context".
    }

    return null;
  }

  /*
   * A form that creates something (#7062): a product's own create page, or
   * a list's create form opened from its address. Named by the form: its
   * chip reads "Create Monitor". Null on any other page.
   */
  private static detectCreateForm(): DashboardPageContext | null {
    const current: string = Navigation.getRoutePath(RouteUtil.getRoutes());

    for (const rule of createFormRules) {
      const route: Route | undefined = RouteMap[rule.page];

      if (
        !route ||
        current !== route.toString() ||
        (rule.isListForm && !CreateFormAddress.isAskedFor())
      ) {
        continue;
      }

      return {
        type: AIChatPageContextType.CreateForm,
        noun: rule.title,
        chipLabel: rule.title,
        icon: IconProp.Add,
        isEntity: false,
      };
    }

    return null;
  }

  /*
   * Home, Project Settings, User Settings, On-Call or Status Pages (#7062),
   * with the page's own name beside the chip's where its trail has one:
   * "Project Settings · API Keys". Null on any other page.
   */
  private static detectSetupPage(): DashboardPageContext | null {
    for (const rule of setupPageRules) {
      if (!rule.baseRoute || !Navigation.isStartWith(rule.baseRoute)) {
        continue;
      }

      const trail: Array<Link> | undefined = rule.getBreadcrumbs(
        Navigation.getRoutePath(RouteUtil.getRoutes()),
      );
      const pageTitle: string | undefined = trail?.[trail.length - 1]?.title;

      return {
        type: rule.type,
        noun: rule.noun,
        chipLabel: rule.chipLabel,
        icon: rule.icon,
        isEntity: false,
        ...(pageTitle && pageTitle !== rule.chipLabel ? { pageTitle } : {}),
      };
    }

    return null;
  }

  /*
   * A cloud account's pages - Overview, Resources, Changes, Costs and the
   * rest - are about that account; Cloud > Accounts about every one. Null
   * on any other page.
   */
  private static detectCloudAccountPage(): DashboardPageContext | null {
    const accountRoute: Route | undefined =
      RouteMap[CLOUD_ACCOUNT_PAGE_RULE.pageMapKey];

    if (accountRoute && Navigation.isStartWith(accountRoute)) {
      const entityId: string | null = Navigation.getParamByName(
        RouteParams.ModelID,
        accountRoute,
      );

      if (entityId && CLOUD_ACCOUNT_PAGE_RULE.isValidId(entityId)) {
        return {
          type: CLOUD_ACCOUNT_PAGE_RULE.type,
          entityId: entityId,
          noun: CLOUD_ACCOUNT_PAGE_RULE.noun,
          chipLabel: CLOUD_ACCOUNT_PAGE_RULE.chipLabel,
          icon: CLOUD_ACCOUNT_PAGE_RULE.icon,
          isEntity: true,
        };
      }
    }

    if (
      CLOUD_ACCOUNTS_PAGE_RULE.baseRoute &&
      Navigation.isStartWith(CLOUD_ACCOUNTS_PAGE_RULE.baseRoute)
    ) {
      return {
        type: CLOUD_ACCOUNTS_PAGE_RULE.type,
        noun: CLOUD_ACCOUNTS_PAGE_RULE.noun,
        chipLabel: CLOUD_ACCOUNTS_PAGE_RULE.chipLabel,
        icon: CLOUD_ACCOUNTS_PAGE_RULE.icon,
        isEntity: false,
      };
    }

    return null;
  }

  /*
   * Resolve the on-screen entity's display title (incident title, monitor
   * name, …) for the chip and the prompt. Returns null when the entity type
   * has no title, the record is gone, or the user cannot read it.
   */
  public static async resolveEntityTitle(
    context: DashboardPageContext,
  ): Promise<string | null> {
    const entity: ResolvedPageEntity | null =
      await PageContextUtil.resolveEntity(context);

    return entity?.title || null;
  }

  /*
   * One read of the on-screen entity, each time Ask AI opens on it: its
   * display title for the chip and the prompt, and - for an incident, an
   * alert, a monitor or a scheduled maintenance event - where it stands,
   * for the questions it suggests. Returns null when the record is gone or
   * the user cannot read it.
   */
  public static async resolveEntity(
    context: DashboardPageContext,
  ): Promise<ResolvedPageEntity | null> {
    if (!context.entityId || !ObjectID.isValidUUID(context.entityId)) {
      return null;
    }

    const id: ObjectID = new ObjectID(context.entityId);

    try {
      switch (context.type) {
        case AIChatPageContextType.Resource:
          return PageContextUtil.titleOnly(
            await ResourcePageContextUtil.resolveTitle(context),
          );
        /*
         * An incident, an alert or a maintenance event is named by its
         * number as the project numbered it, then its title - "INC-18
         * Manually declared", as its page is headed - so the chip and the
         * prompt name the one on screen, not one of several with that
         * title (Utils/Project/RecordNumber).
         */
        case AIChatPageContextType.Incident: {
          // The project's states, read beside the incident (a cached list).
          const states: Promise<Array<IncidentState> | null> =
            PageContextUtil.readProjectStates<IncidentState>(
              (projectId: ObjectID): Promise<Array<IncidentState>> => {
                return IncidentStateUtil.getIncidentStates(projectId);
              },
            );
          const item: Incident | null = await ModelAPI.getItem<Incident>({
            modelType: Incident,
            id: id,
            select: {
              title: true,
              incidentNumber: true,
              incidentNumberWithPrefix: true,
              currentIncidentStateId: true,
            },
          });
          if (!item) {
            return null;
          }
          return {
            title: getNumberedEntityTitle({
              title: item.title,
              number: formatRecordNumber({
                number: item.incidentNumber,
                numberWithPrefix: item.incidentNumberWithPrefix,
              }),
            }),
            state: getResolvableEntityState(
              PageContextUtil.isResolvedIn({
                list: StateListType.IncidentState,
                states: await states,
                stateId: item.currentIncidentStateId,
              }),
            ),
          };
        }
        case AIChatPageContextType.Alert: {
          const states: Promise<Array<AlertState> | null> =
            PageContextUtil.readProjectStates<AlertState>(
              (projectId: ObjectID): Promise<Array<AlertState>> => {
                return AlertStateUtil.getAlertStates(projectId);
              },
            );
          const item: Alert | null = await ModelAPI.getItem<Alert>({
            modelType: Alert,
            id: id,
            select: {
              title: true,
              alertNumber: true,
              alertNumberWithPrefix: true,
              currentAlertStateId: true,
            },
          });
          if (!item) {
            return null;
          }
          return {
            title: getNumberedEntityTitle({
              title: item.title,
              number: formatRecordNumber({
                number: item.alertNumber,
                numberWithPrefix: item.alertNumberWithPrefix,
              }),
            }),
            state: getResolvableEntityState(
              PageContextUtil.isResolvedIn({
                list: StateListType.AlertState,
                states: await states,
                stateId: item.currentAlertStateId,
              }),
            ),
          };
        }
        case AIChatPageContextType.Monitor: {
          const item: Monitor | null =
            await PageContextUtil.readWithState<Monitor>({
              modelType: Monitor,
              id: id,
              select: { name: true },
              /*
               * With whether its monitoring is off: then its status is only
               * what its last check saw, and it is asked about as such.
               */
              stateSelect: {
                disableActiveMonitoring: true,
                currentMonitorStatus: { isOperationalState: true },
              },
            });
          if (!item) {
            return null;
          }
          return {
            title: item.name || null,
            state: getMonitorEntityState(
              item.currentMonitorStatus?.isOperationalState,
              item.disableActiveMonitoring,
            ),
          };
        }
        case AIChatPageContextType.ScheduledMaintenanceEvent: {
          const states: Promise<Array<ScheduledMaintenanceState> | null> =
            PageContextUtil.readProjectStates<ScheduledMaintenanceState>(
              (
                projectId: ObjectID,
              ): Promise<Array<ScheduledMaintenanceState>> => {
                return ScheduledMaintenanceStateUtil.getScheduledMaintenanceStates(
                  projectId,
                );
              },
            );
          const item: ScheduledMaintenance | null =
            await ModelAPI.getItem<ScheduledMaintenance>({
              modelType: ScheduledMaintenance,
              id: id,
              select: {
                title: true,
                scheduledMaintenanceNumber: true,
                scheduledMaintenanceNumberWithPrefix: true,
                currentScheduledMaintenanceStateId: true,
              },
            });
          if (!item) {
            return null;
          }
          return {
            title: getNumberedEntityTitle({
              title: item.title,
              number: formatRecordNumber({
                number: item.scheduledMaintenanceNumber,
                numberWithPrefix: item.scheduledMaintenanceNumberWithPrefix,
              }),
            }),
            state: getScheduledMaintenanceEntityState(
              PageContextUtil.getMaintenancePhase({
                states: await states,
                stateId: item.currentScheduledMaintenanceStateId,
              }),
            ),
          };
        }
        case AIChatPageContextType.TelemetryService: {
          const item: Service | null = await ModelAPI.getItem<Service>({
            modelType: Service,
            id: id,
            select: { name: true },
          });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.RumApplication: {
          const item: RumApplication | null =
            await ModelAPI.getItem<RumApplication>({
              modelType: RumApplication,
              id: id,
              select: { name: true },
            });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.Exception: {
          const item: TelemetryException | null =
            await ModelAPI.getItem<TelemetryException>({
              modelType: TelemetryException,
              id: id,
              select: { message: true, exceptionType: true },
            });
          return PageContextUtil.titleOnly(
            item?.message?.trim() || item?.exceptionType?.trim(),
          );
        }
        case AIChatPageContextType.Workflow: {
          const item: Workflow | null = await ModelAPI.getItem<Workflow>({
            modelType: Workflow,
            id: id,
            select: { name: true },
          });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.SecurityCase: {
          const item: SecurityCase | null =
            await ModelAPI.getItem<SecurityCase>({
              modelType: SecurityCase,
              id: id,
              select: { title: true, caseNumberWithPrefix: true },
            });
          if (!item?.title) {
            return null;
          }
          return {
            title: item.caseNumberWithPrefix
              ? `${item.caseNumberWithPrefix} ${item.title}`
              : item.title,
          };
        }
        case AIChatPageContextType.AIInsight: {
          const item: AIInsight | null = await ModelAPI.getItem<AIInsight>({
            modelType: AIInsight,
            id: id,
            select: { title: true },
          });
          return PageContextUtil.titleOnly(item?.title);
        }
        case AIChatPageContextType.DataStore: {
          const item: DataStore | null = await ModelAPI.getItem<DataStore>({
            modelType: DataStore,
            id: id,
            select: { name: true },
          });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.DataSecurityIssue: {
          const item: DataSecurityIssue | null =
            await ModelAPI.getItem<DataSecurityIssue>({
              modelType: DataSecurityIssue,
              id: id,
              select: { title: true },
            });
          return PageContextUtil.titleOnly(item?.title);
        }
        // A table by its schema.table key, as its page is headed: read with the viewer's own grants.
        case AIChatPageContextType.DataTable: {
          const item: DataAsset | null = await ModelAPI.getItem<DataAsset>({
            modelType: DataAsset,
            id: id,
            select: { assetKey: true, name: true },
          });
          return PageContextUtil.titleOnly(item?.assetKey || item?.name);
        }
        // An account by the name it has in OneUptime.
        case AIChatPageContextType.CloudAccount: {
          const item: CloudAccount | null =
            await ModelAPI.getItem<CloudAccount>({
              modelType: CloudAccount,
              id: id,
              select: { name: true },
            });
          return PageContextUtil.titleOnly(item?.name);
        }
        // A status page and an on-call policy by their names (#7062).
        case AIChatPageContextType.StatusPage: {
          const item: StatusPage | null = await ModelAPI.getItem<StatusPage>({
            modelType: StatusPage,
            id: id,
            select: { name: true },
          });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.OnCallPolicy: {
          const item: OnCallDutyPolicy | null =
            await ModelAPI.getItem<OnCallDutyPolicy>({
              modelType: OnCallDutyPolicy,
              id: id,
              select: { name: true },
            });
          return PageContextUtil.titleOnly(item?.name);
        }
        // The records #10104 gives a context, each by its name.
        case AIChatPageContextType.OnCallSchedule: {
          const item: OnCallDutyPolicySchedule | null =
            await ModelAPI.getItem<OnCallDutyPolicySchedule>({
              modelType: OnCallDutyPolicySchedule,
              id: id,
              select: { name: true },
            });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.IncomingCallPolicy: {
          const item: IncomingCallPolicy | null =
            await ModelAPI.getItem<IncomingCallPolicy>({
              modelType: IncomingCallPolicy,
              id: id,
              select: { name: true },
            });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.Team: {
          const item: Team | null = await ModelAPI.getItem<Team>({
            modelType: Team,
            id: id,
            select: { name: true },
          });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.Dashboard: {
          const item: DashboardModel | null =
            await ModelAPI.getItem<DashboardModel>({
              modelType: DashboardModel,
              id: id,
              select: { name: true },
            });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.Runbook: {
          const item: Runbook | null = await ModelAPI.getItem<Runbook>({
            modelType: Runbook,
            id: id,
            select: { name: true },
          });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.Slo: {
          const item: ServiceLevelObjective | null =
            await ModelAPI.getItem<ServiceLevelObjective>({
              modelType: ServiceLevelObjective,
              id: id,
              select: { name: true },
            });
          return PageContextUtil.titleOnly(item?.name);
        }
        case AIChatPageContextType.Form: {
          const item: Form | null = await ModelAPI.getItem<Form>({
            modelType: Form,
            id: id,
            select: { name: true },
          });
          return PageContextUtil.titleOnly(item?.name);
        }
        default:
          return null;
      }
    } catch {
      // No read access / record deleted — the generic chip label is used.
      return null;
    }
  }

  /*
   * The project's states of one kind, top first with their places and
   * flags, through the Dashboard's cached list (one request per project a
   * minute, which the header and the lists read too) - or null when there
   * is no project, none is there, or the read fails: then where the record
   * stands is not known, and its page type's questions stay.
   */
  private static async readProjectStates<T>(
    read: (projectId: ObjectID) => Promise<Array<T>>,
  ): Promise<Array<T> | null> {
    const projectId: ObjectID | null = ProjectUtil.getCurrentProjectId();

    if (!projectId) {
      return null;
    }

    try {
      const states: Array<T> = await read(projectId);

      return states.length > 0 ? states : null;
    } catch {
      return null;
    }
  }

  /*
   * Whether an incident or an alert in `stateId` is resolved, by the one
   * rule (ResolvedStateUtil): its state at or below the project's resolved
   * state. Null when that cannot be told.
   */
  private static isResolvedIn(data: {
    list: ResolvedStateList;
    states: Array<unknown> | null;
    stateId: ObjectID | undefined;
  }): boolean | null {
    if (!data.states || !data.stateId) {
      return null;
    }

    return ResolvedStateUtil.isResolved({
      list: data.list,
      states: data.states,
      stateId: data.stateId,
    });
  }

  /*
   * Where a scheduled maintenance event in `stateId` is in its life, by the
   * one rule (ScheduledMaintenanceStartUtil.getPhase), read off the
   * project's states. Null when that cannot be told.
   */
  private static getMaintenancePhase(data: {
    states: Array<ScheduledMaintenanceState> | null;
    stateId: ObjectID | undefined;
  }): ScheduledMaintenancePhaseOfState | null {
    if (!data.states || !data.stateId) {
      return null;
    }

    const stateId: string = data.stateId.toString().toLowerCase();
    const state: ScheduledMaintenanceState | undefined = data.states.find(
      (candidate: ScheduledMaintenanceState): boolean => {
        return (candidate.id?.toString() || "").toLowerCase() === stateId;
      },
    );

    if (!state) {
      return null;
    }

    return ScheduledMaintenanceStartUtil.getPhase({
      states: data.states,
      state: state,
    });
  }

  // A record whose questions do not follow a state: its title, if it has one.
  private static titleOnly(
    title: string | null | undefined,
  ): ResolvedPageEntity | null {
    return title ? { title: title } : null;
  }

  /*
   * The record with its state, in one read. The state is the extra: when
   * that read is refused, the record is read again without it, so a person
   * who may read the record but not its state still sees its title and the
   * page type's own questions, as before its state was read.
   */
  private static async readWithState<TBaseModel extends BaseModel>(data: {
    modelType: { new (): TBaseModel };
    id: ObjectID;
    select: Select<TBaseModel>;
    stateSelect: Select<TBaseModel>;
  }): Promise<TBaseModel | null> {
    try {
      return await ModelAPI.getItem<TBaseModel>({
        modelType: data.modelType,
        id: data.id,
        select: { ...data.select, ...data.stateSelect } as Select<TBaseModel>,
      });
    } catch {
      return await ModelAPI.getItem<TBaseModel>({
        modelType: data.modelType,
        id: data.id,
        select: data.select,
      });
    }
  }

  // The wire shape for POST /ai-chat/send-message.
  public static toRequestPayload(context: DashboardPageContext): JSONObject {
    return {
      type: context.type,
      ...(context.entityId ? { entityId: context.entityId } : {}),
      ...(context.entityTitle ? { entityTitle: context.entityTitle } : {}),
      ...(context.resourceType ? { resourceType: context.resourceType } : {}),
      ...(context.subresource
        ? { subresource: { ...context.subresource } }
        : {}),
      // Which page, by its route template only (#7062).
      ...(context.page ? { page: context.page } : {}),
    };
  }

  /*
   * Contextual suggested questions for the chat home view. The fixed ones are
   * English keys the view translates; a resource's are written for the noun
   * on the page, so they come back in the reader's language.
   */
  public static getSuggestions(
    context: DashboardPageContext,
    translator: Translator = getGlobalTranslator(),
  ): Array<SuggestedQuestion> {
    // A record whose state the page type's own questions do not fit.
    const stateSuggestions: Array<SuggestedQuestion> | null =
      context.isEntity && context.entityId
        ? getEntityStateSuggestions(context.type, context.entityState)
        : null;

    if (stateSuggestions) {
      return stateSuggestions;
    }

    switch (context.type) {
      case AIChatPageContextType.Resource:
      case AIChatPageContextType.ResourcesList:
        return ResourcePageContextUtil.getSuggestions(context, translator);
      case AIChatPageContextType.RumApplication:
        return [
          {
            icon: IconProp.ChartBar,
            title: "Web vitals trends",
            question:
              "Chart this RUM application's LCP, INP and CLS over the last 24 hours. Which web vitals need attention?",
          },
          {
            icon: IconProp.Activity,
            title: "Performance regressions",
            question:
              "Compare this RUM application's web vitals over the last 24 hours with the previous 24 hours. Which metrics regressed?",
          },
          {
            icon: IconProp.Waterfall,
            title: "Slow or failing requests",
            question:
              "Investigate this RUM application's slow browser requests and error spans over the last 6 hours. What operations need attention?",
          },
          {
            icon: IconProp.Heartbeat,
            title: "Connection health",
            question:
              "Check this RUM application's connection status and when it last sent telemetry. Is data arriving?",
          },
        ];
      case AIChatPageContextType.RumApplications:
        return [
          {
            icon: IconProp.Heartbeat,
            title: "Connection health",
            question:
              "List my RUM applications, their connection status and when each last sent telemetry. Which need attention?",
          },
          {
            icon: IconProp.ChartBar,
            title: "Compare web vitals",
            question:
              "Compare LCP, INP and CLS across my RUM applications over the last 24 hours. Which applications have the poorest web vitals?",
          },
          {
            icon: IconProp.Activity,
            title: "Performance regressions",
            question:
              "Which RUM applications had web vitals regressions in the last 24 hours compared with the previous 24 hours?",
          },
          {
            icon: IconProp.Waterfall,
            title: "Slow or failing requests",
            question:
              "Find slow browser requests and error spans across my RUM applications over the last 6 hours. Identify the affected applications and operations.",
          },
        ];
      case AIChatPageContextType.TelemetryServicesList:
        return [
          {
            icon: IconProp.Activity,
            title: "Service health",
            question:
              "Give me a health overview of my services using errors, latency and logs over the last 24 hours.",
          },
          {
            icon: IconProp.ChartBar,
            title: "Slowest services",
            question:
              "Which services have the highest p95 request latency over the last 24 hours? Chart their latency trends.",
          },
          {
            icon: IconProp.Error,
            title: "Error hotspots",
            question:
              "Which services have the most error spans and error logs over the last 6 hours?",
          },
          {
            icon: IconProp.Search,
            title: "Available telemetry",
            question:
              "List my services so I can choose one to investigate, then show the metrics available in this project.",
          },
        ];
      case AIChatPageContextType.Incident:
        return [
          {
            icon: IconProp.Document,
            title: "Summarize",
            question:
              "Summarize this incident: what happened, its current state, and the impact.",
          },
          {
            icon: IconProp.Search,
            title: "Find root cause",
            question:
              "Investigate the likely root cause of this incident using logs, traces and metrics from around when it started.",
          },
          {
            icon: IconProp.Clock,
            title: "What changed?",
            question:
              "What changed around the time this incident started — new exceptions, monitor status changes or deployments?",
          },
          {
            icon: IconProp.Announcement,
            title: "Draft status update",
            question:
              "Draft a clear public status update for this incident based on what we know so far.",
          },
        ];
      case AIChatPageContextType.Alert:
        return [
          {
            icon: IconProp.Document,
            title: "Summarize",
            question: "Summarize this alert and its current state.",
          },
          {
            icon: IconProp.Search,
            title: "Investigate",
            question:
              "Investigate what triggered this alert — check related logs, traces and metrics around when it fired.",
          },
          {
            icon: IconProp.Alert,
            title: "Is this an outage?",
            question:
              "Assess the impact of this alert. If it looks like a real outage, create an incident for it.",
          },
          {
            icon: IconProp.Clock,
            title: "What changed?",
            question:
              "What changed recently that could explain this alert firing?",
          },
        ];
      case AIChatPageContextType.Monitor:
        return [
          {
            icon: IconProp.Document,
            title: "Status summary",
            question:
              "Summarize this monitor's current status and its recent status timeline.",
          },
          {
            icon: IconProp.Search,
            title: "Last status change",
            question:
              "Why did this monitor last change status? Investigate the telemetry around that time.",
          },
          {
            icon: IconProp.Activity,
            title: "Is it flapping?",
            question:
              "Is this monitor flapping? Analyze its status changes over the last 7 days.",
          },
          {
            icon: IconProp.Alert,
            title: "Related incidents",
            question:
              "Which incidents and alerts are connected to this monitor?",
          },
        ];
      case AIChatPageContextType.ScheduledMaintenanceEvent:
        return [
          {
            icon: IconProp.Document,
            title: "Summarize",
            question: "Summarize this maintenance event.",
          },
          {
            icon: IconProp.Activity,
            title: "Impact during window",
            question:
              "What changed in our telemetry during this maintenance window — errors, monitor status changes or anomalies?",
          },
          {
            icon: IconProp.AltGlobe,
            title: "Monitor status",
            question:
              "Did any monitors change status during this maintenance window?",
          },
          {
            icon: IconProp.Clock,
            title: "Recent changes",
            question:
              "Show recent changes across the project around this maintenance window.",
          },
        ];
      case AIChatPageContextType.TelemetryService:
        return [
          {
            icon: IconProp.Activity,
            title: "Health overview",
            question:
              "Give me a health overview of this service — errors, latency and log volume over the last 24 hours.",
          },
          {
            icon: IconProp.ChartBar,
            title: "Slowest endpoints",
            question:
              "What are this service's slowest endpoints right now? Chart their p95 latency.",
          },
          {
            icon: IconProp.Logs,
            title: "Error logs",
            question:
              "Show this service's error log volume over the last 6 hours, and the most common error messages.",
          },
          {
            icon: IconProp.Heartbeat,
            title: "Anomalies",
            question:
              "Are any of this service's key metrics behaving abnormally compared to their baseline?",
          },
        ];
      case AIChatPageContextType.Trace:
        return [
          {
            icon: IconProp.Waterfall,
            title: "Walk me through it",
            question:
              "Walk me through this trace — where is the time going, and which spans dominate?",
          },
          {
            icon: IconProp.Error,
            title: "Errors in trace",
            question:
              "Are there errors or exceptions in this trace? Explain what failed.",
          },
          {
            icon: IconProp.Logs,
            title: "Trace logs",
            question: "Show me the logs that belong to this trace.",
          },
          {
            icon: IconProp.ChartBar,
            title: "Slower than normal?",
            question:
              "Is this trace slower than normal for this operation? Compare it against recent latency for the same endpoint.",
          },
        ];
      case AIChatPageContextType.Exception:
        return [
          {
            icon: IconProp.Document,
            title: "Explain it",
            question: "Explain this exception and its likely cause.",
          },
          {
            icon: IconProp.Code,
            title: "Find the code",
            question:
              "Find the code that throws this exception and explain the bug.",
          },
          {
            icon: IconProp.ChartBar,
            title: "How often?",
            question:
              "How often does this exception occur, and is it trending up?",
          },
          {
            icon: IconProp.Wrench,
            title: "Propose a fix",
            question:
              "Propose a code fix for this exception as a pull request.",
          },
        ];
      case AIChatPageContextType.IncidentsList:
        return [
          {
            icon: IconProp.Alert,
            title: "Active incidents",
            question:
              "Which incidents are currently active or unresolved, and what state is each in?",
          },
          {
            icon: IconProp.ChartBar,
            title: "This week",
            question:
              "Summarize incident activity over the last 7 days — how many, how severe, how long to resolve.",
          },
          {
            icon: IconProp.Search,
            title: "Common causes",
            question:
              "What are the most common root causes across recent incidents?",
          },
          {
            icon: IconProp.Clock,
            title: "What changed?",
            question:
              "What changed across the project in the last 24 hours — new exceptions, monitor status changes or maintenance?",
          },
        ];
      case AIChatPageContextType.AlertsList:
        return [
          {
            icon: IconProp.ExclaimationCircle,
            title: "Open alerts",
            question:
              "Which alerts are currently open, and which look most urgent?",
          },
          {
            icon: IconProp.ChartBar,
            title: "Last 24 hours",
            question: "Summarize alert activity over the last 24 hours.",
          },
          {
            icon: IconProp.Search,
            title: "Noisiest source",
            question:
              "Which monitor or source is generating the most alerts recently?",
          },
          {
            icon: IconProp.Alert,
            title: "Needs an incident?",
            question:
              "Do any current alerts look like a real outage that deserves an incident?",
          },
        ];
      case AIChatPageContextType.MonitorsList:
        return [
          {
            icon: IconProp.AltGlobe,
            title: "Unhealthy monitors",
            question:
              "Which monitors are not operational right now, and since when?",
          },
          {
            icon: IconProp.Activity,
            title: "Flapping monitors",
            question:
              "Are any monitors flapping — changing status repeatedly over the last few days?",
          },
          {
            icon: IconProp.ChartBar,
            title: "Uptime summary",
            question:
              "Summarize the recent status history of our most important monitors.",
          },
          {
            icon: IconProp.Clock,
            title: "Recent status changes",
            question: "Which monitors changed status in the last 24 hours?",
          },
        ];
      case AIChatPageContextType.ScheduledMaintenanceList:
        return [
          {
            icon: IconProp.Clock,
            title: "Upcoming windows",
            question:
              "What scheduled maintenance is coming up or currently ongoing?",
          },
          {
            icon: IconProp.Activity,
            title: "Recent impact",
            question:
              "Did recent maintenance windows correlate with errors or monitor status changes?",
          },
          {
            icon: IconProp.ChartBar,
            title: "Error volume",
            question:
              "Show error log volume over the last 24 hours by severity.",
          },
          {
            icon: IconProp.Search,
            title: "Recent changes",
            question: "What changed across the project in the last 48 hours?",
          },
        ];
      case AIChatPageContextType.LogsExplorer:
        return [
          {
            icon: IconProp.ChartBar,
            title: "Error volume",
            question:
              "Show me error log volume over the last 6 hours by severity.",
          },
          {
            icon: IconProp.Search,
            title: "Common errors",
            question:
              "What are the most common error messages in the last hour?",
          },
          {
            icon: IconProp.Logs,
            title: "Noisiest service",
            question:
              "Which service is producing the most error logs right now?",
          },
          {
            icon: IconProp.Activity,
            title: "Anything unusual?",
            question:
              "Is the current log volume unusual compared to earlier today?",
          },
        ];
      case AIChatPageContextType.TracesExplorer:
        return [
          {
            icon: IconProp.ChartBar,
            title: "Slowest endpoints",
            question:
              "Chart the p95 latency of my slowest endpoints over the last 24 hours.",
          },
          {
            icon: IconProp.Error,
            title: "Highest error rate",
            question:
              "Which operations have the highest error rate in the last 6 hours?",
          },
          {
            icon: IconProp.Waterfall,
            title: "Latency outliers",
            question:
              "Find the slowest traces in the last hour and explain where the time goes.",
          },
          {
            icon: IconProp.Activity,
            title: "Latency trend",
            question:
              "Is overall latency trending up or down over the last 24 hours?",
          },
        ];
      case AIChatPageContextType.MetricsExplorer:
        return [
          {
            icon: IconProp.Search,
            title: "What can I chart?",
            question:
              "What metrics are available in this project? List the most useful ones.",
          },
          {
            icon: IconProp.ChartBar,
            title: "CPU & memory",
            question:
              "Chart CPU and memory usage over the last 24 hours for my services.",
          },
          {
            icon: IconProp.Heartbeat,
            title: "Anomalies",
            question:
              "Are any key metrics behaving abnormally compared to their baseline right now?",
          },
          {
            icon: IconProp.Activity,
            title: "Request rate",
            question: "Chart the request rate over the last 24 hours.",
          },
        ];
      case AIChatPageContextType.ProfilesExplorer:
        return [
          {
            icon: IconProp.Fire,
            title: "Where the CPU goes",
            question:
              "Which functions use the most CPU time across my services in the last hour?",
          },
          {
            icon: IconProp.Clock,
            title: "Slower since the deploy",
            question:
              "Did any function get slower after the latest deploy? Compare the hour before it with the hour after.",
          },
          {
            icon: IconProp.Code,
            title: "In my code",
            question:
              "Which of my own functions take the most CPU time, and why?",
          },
          {
            icon: IconProp.Cube,
            title: "Memory",
            question: "What holds the most memory in my services right now?",
          },
        ];
      case AIChatPageContextType.Workflow:
        return [
          {
            icon: IconProp.Document,
            title: "Explain it",
            question:
              "Explain what this workflow does, step by step, and what starts it.",
          },
          {
            icon: IconProp.Alert,
            title: "Why did it fail?",
            question:
              "Did this workflow's recent runs fail? If so, why, and how do I fix it?",
          },
          {
            icon: IconProp.Clock,
            title: "When did it run?",
            question: "When did this workflow last run, and what started it?",
          },
          {
            icon: IconProp.Edit,
            title: "Improve it",
            question: "What would make this workflow simpler or more reliable?",
          },
        ];
      case AIChatPageContextType.SecurityCase:
        return [
          {
            icon: IconProp.Document,
            title: "Summarize",
            question:
              "Summarize this security case: what happened, which users and hosts it is about, and how bad it is.",
          },
          {
            icon: IconProp.ShieldExclamation,
            title: "Is it real?",
            question:
              "Is this security case a real attack or a false positive? Weigh the evidence for each.",
          },
          {
            icon: IconProp.Search,
            title: "Check threat intel",
            question:
              "Check this case's IP addresses, domains and file hashes against our threat intel.",
          },
          {
            icon: IconProp.Bolt,
            title: "What next?",
            question:
              "What should I do next on this case? Name the playbook that fits, if one does.",
          },
        ];
      case AIChatPageContextType.SecurityEvents:
        return [
          {
            icon: IconProp.Search,
            title: "Failed sign-ins",
            question:
              "Show failed sign-ins in the last hour, by user and source IP address.",
          },
          {
            icon: IconProp.ShieldExclamation,
            title: "Open cases",
            question:
              "Which security cases are open, and which look most urgent?",
          },
          {
            icon: IconProp.Activity,
            title: "Unusual activity",
            question:
              "Which users or hosts had unusual security activity in the last 24 hours?",
          },
          {
            icon: IconProp.ChartBar,
            title: "This week",
            question:
              "Summarize security events over the last 7 days by event class and severity.",
          },
        ];
      case AIChatPageContextType.ExceptionsList:
        return [
          {
            icon: IconProp.Bug,
            title: "Top exceptions",
            question: "What are the top exceptions this week?",
          },
          {
            icon: IconProp.Clock,
            title: "New today",
            question: "Which exceptions appeared for the first time today?",
          },
          {
            icon: IconProp.ChartBar,
            title: "Trending up",
            question:
              "Which exceptions are occurring more often than last week?",
          },
          {
            icon: IconProp.Code,
            title: "Worst offender",
            question:
              "Take the most frequent unresolved exception, find the code that throws it, and explain the bug.",
          },
        ];
      case AIChatPageContextType.DataStore:
        return [
          {
            icon: IconProp.Fingerprint,
            title: "What's inside",
            question:
              "What sensitive data does this store hold, and where in it?",
          },
          {
            icon: IconProp.Key,
            title: "Who can reach it",
            question:
              "Who can reach this store? Start with public access and accounts outside ours.",
          },
          {
            icon: IconProp.ShieldExclamation,
            title: "Fix first",
            question:
              "Which of this store's issues should I fix first, and how?",
          },
          {
            icon: IconProp.MagnifyingGlass,
            title: "How sure",
            question:
              "When was this store last scanned, and how sure are its findings?",
          },
        ];
      // What a table's own answers say (get_data_table_freshness, get_data_table_lineage).
      case AIChatPageContextType.DataTable:
        return [
          {
            icon: IconProp.FlowDiagram,
            title: "Built from",
            question:
              "What is this table built from, and is anything upstream late or failing?",
          },
          {
            icon: IconProp.Alert,
            title: "What breaks",
            question:
              "What breaks if this table stops loading? List the tables and dashboards built on it.",
          },
          {
            icon: IconProp.Clock,
            title: "Is it fresh",
            question:
              "Is this table fresh? When did it last change, and how often does it usually?",
          },
          {
            icon: IconProp.ExclaimationCircle,
            title: "Open alerts",
            question:
              "What alerts are open on this table, and is a pipeline that writes it failing?",
          },
        ];
      case AIChatPageContextType.DataSecurityIssue:
        return [
          {
            icon: IconProp.Document,
            title: "Explain",
            question:
              "Explain this issue in plain words: what is wrong, and what could happen.",
          },
          {
            icon: IconProp.Wrench,
            title: "How to fix",
            question:
              "How do I fix this issue on the store's cloud? Give me the steps and the command.",
          },
          {
            icon: IconProp.Key,
            title: "Who can reach it",
            question:
              "Who can reach the store this issue is on, and is any of it from outside our accounts?",
          },
          {
            icon: IconProp.ChartBar,
            title: "How serious",
            question:
              "How serious is this issue, given what the store holds and how exposed it is?",
          },
        ];
      case AIChatPageContextType.CloudAccount:
        return [
          {
            icon: IconProp.Clock,
            title: "What changed",
            question:
              "What changed in this account in the last 24 hours? Start with what failed and with changes to networks and permissions.",
          },
          /*
           * Who did what, from the activity log recent_changes reads: no
           * tool reads which resources need attention, so it is not asked
           * here (#5702's review).
           */
          {
            icon: IconProp.User,
            title: "Who changed it",
            question:
              "Who changed this account this week, and what did each of them change?",
          },
          {
            icon: IconProp.Cloud,
            title: "Provider health",
            question:
              "Did the cloud provider publish any health event about this account this week?",
          },
          {
            icon: IconProp.SquareStack,
            title: "What it holds",
            question:
              "What does this account hold, by type and region, and is a connection still reading it?",
          },
        ];
      case AIChatPageContextType.CloudAccountsList:
        return [
          {
            icon: IconProp.Cloud,
            title: "Connections",
            question:
              "Which of our cloud accounts are connected, and is any of them no longer being read?",
          },
          {
            icon: IconProp.Clock,
            title: "What changed",
            question:
              "What changed in our cloud accounts in the last 24 hours? Start with what failed.",
          },
          {
            icon: IconProp.SquareStack,
            title: "Biggest accounts",
            question:
              "Which accounts hold the most resources, and of what types?",
          },
          {
            icon: IconProp.Heartbeat,
            title: "Provider health",
            question:
              "Did any cloud provider publish a health event about our accounts this week?",
          },
        ];
      /*
       * The pages where a project is set up (#7062): how to do something
       * here, answered from the docs for the page on screen, and ending
       * at the page where it is done.
       */
      case AIChatPageContextType.StatusPage:
        return [
          {
            icon: IconProp.Globe,
            title: "Use my own domain",
            question: "How do I put this status page on my own domain?",
          },
          {
            icon: IconProp.Lock,
            title: "Make it private",
            question:
              "How do I make this status page private, so only the people I choose can see it?",
          },
          {
            icon: IconProp.Email,
            title: "Who subscribes",
            question:
              "How many people subscribe to this status page, and how do people subscribe to it?",
          },
          {
            icon: IconProp.Announcement,
            title: "Post an update",
            question:
              "How do I post an update about an incident on this status page?",
          },
        ];
      case AIChatPageContextType.OnCallPolicy:
        return [
          {
            icon: IconProp.Call,
            title: "Who gets paged",
            question: "Who does this policy page, and in what order?",
          },
          {
            icon: IconProp.UserPlus,
            title: "Add someone",
            question: "How do I add someone to this policy?",
          },
          {
            icon: IconProp.Bell,
            title: "Did it page anyone?",
            question:
              "Did this policy page anyone in the last 24 hours, and did they acknowledge?",
          },
          {
            icon: IconProp.Clock,
            title: "Escalate sooner",
            question:
              "How do I page the next person sooner when nobody acknowledges?",
          },
        ];
      /*
       * The records #10104 gives a context: what the person sees there and
       * how to set it up, each answered for the one on screen and ending
       * at its own page.
       */
      case AIChatPageContextType.OnCallSchedule:
        return [
          {
            icon: IconProp.User,
            title: "Who is on call?",
            question:
              "Who is on call on this schedule right now, and who is up next?",
          },
          {
            icon: IconProp.Layers,
            title: "Add a layer",
            question: "How do I add a layer to this schedule?",
          },
          {
            icon: IconProp.ArrowPath,
            title: "Take turns weekly",
            question:
              "How do I make people on this schedule take turns each week?",
          },
          {
            icon: IconProp.Clock,
            title: "Cover a shift",
            question: "How do I cover someone's shift on this schedule?",
          },
        ];
      case AIChatPageContextType.IncomingCallPolicy:
        return [
          {
            icon: IconProp.IncomingCall,
            title: "What happens on a call?",
            question:
              "What happens when someone calls this policy's phone number?",
          },
          {
            icon: IconProp.UserPlus,
            title: "Ring someone else",
            question:
              "How do I make this policy ring someone else when nobody answers?",
          },
          {
            icon: IconProp.Logs,
            title: "Recent calls",
            question:
              "Where do I see the calls this policy took, and who answered them?",
          },
          {
            icon: IconProp.Settings,
            title: "Change the greeting",
            question:
              "How do I change what callers hear when they call this policy?",
          },
        ];
      case AIChatPageContextType.Team:
        return [
          {
            icon: IconProp.Team,
            title: "Who is in it?",
            question:
              "Who is in this team, and who has not accepted their invitation yet?",
          },
          {
            icon: IconProp.UserPlus,
            title: "Add someone",
            question: "How do I add someone to this team?",
          },
          {
            icon: IconProp.Lock,
            title: "What can it do?",
            question: "How do I change what the members of this team may do?",
          },
          {
            icon: IconProp.Call,
            title: "Who pages it?",
            question: "Which on-call policies page this team?",
          },
        ];
      case AIChatPageContextType.Dashboard:
        return [
          {
            icon: IconProp.Add,
            title: "Add a chart",
            question: "How do I add a chart to this dashboard?",
          },
          {
            icon: IconProp.Filter,
            title: "Filter it",
            question: "How do I let people filter this dashboard by service?",
          },
          {
            icon: IconProp.Share,
            title: "Share it",
            question:
              "How do I share this dashboard with people outside my project?",
          },
          {
            icon: IconProp.Globe,
            title: "Use my own domain",
            question:
              "How do I put this dashboard's public link on my own domain?",
          },
        ];
      case AIChatPageContextType.Runbook:
        return [
          {
            icon: IconProp.BookOpen,
            title: "What does it do?",
            question: "What does this runbook do, step by step?",
          },
          {
            icon: IconProp.Play,
            title: "Did it work?",
            question: "When did this runbook last run, and did it succeed?",
          },
          {
            icon: IconProp.Add,
            title: "Add a step",
            question: "How do I add a step to this runbook?",
          },
          {
            icon: IconProp.Bolt,
            title: "Run it on its own",
            question:
              "How do I make this runbook run on its own when an incident starts?",
          },
        ];
      case AIChatPageContextType.Slo:
        return [
          {
            icon: IconProp.Gauge,
            title: "Budget left",
            question:
              "How much of this SLO's error budget is left, and how fast is it burning?",
          },
          {
            icon: IconProp.Bell,
            title: "Alert on fast burn",
            question:
              "How do I get alerted when this SLO burns its error budget too fast?",
          },
          {
            icon: IconProp.Settings,
            title: "Change the target",
            question: "How do I change this SLO's target?",
          },
          {
            icon: IconProp.Pause,
            title: "Freeze deploys",
            question:
              "How do I freeze deployments when this SLO runs out of error budget?",
          },
        ];
      case AIChatPageContextType.Form:
        return [
          {
            icon: IconProp.Add,
            title: "Add a question",
            question: "How do I add a question to this form?",
          },
          {
            icon: IconProp.Alert,
            title: "What it creates",
            question:
              "What does a submission of this form create in my project?",
          },
          {
            icon: IconProp.Link,
            title: "Share it",
            question:
              "How do I share this form with the people who should fill it in?",
          },
          {
            icon: IconProp.Lock,
            title: "Who can submit",
            question: "How do I limit who can submit this form?",
          },
        ];
      case AIChatPageContextType.Home:
        return [
          {
            icon: IconProp.Book,
            title: "Where do I start?",
            question:
              "Where do I start with OneUptime, and what should I set up first?",
          },
          {
            icon: IconProp.Alert,
            title: "What needs attention?",
            question: "What needs my attention in this project right now?",
          },
          {
            icon: IconProp.Call,
            title: "Get paged",
            question: "How do I get paged on my phone when something breaks?",
          },
          {
            icon: IconProp.Globe,
            title: "Watch my website",
            question: "How do I know when my website goes down?",
          },
        ];
      case AIChatPageContextType.ProjectSettings:
      case AIChatPageContextType.UserSettings:
      case AIChatPageContextType.OnCall:
      case AIChatPageContextType.StatusPagesList:
        return [
          {
            icon: IconProp.Book,
            title: "What is this page?",
            question: "What is this page for, and when would I use it?",
          },
          {
            icon: IconProp.QuestionMarkCircle,
            title: "How do I use it?",
            question: "How do I set up what this page is for, step by step?",
          },
          {
            icon: IconProp.Settings,
            title: "What can I change?",
            question:
              "What can I change on this page, and what does each setting do?",
          },
          {
            icon: IconProp.Team,
            title: "Who can change it?",
            question: "Who in my project can change what is on this page?",
          },
        ];
      case AIChatPageContextType.CreateForm:
        return [
          {
            icon: IconProp.Book,
            title: "What do I fill in?",
            question:
              "Which fields of this form do I need to fill in, and what does each one do?",
          },
          {
            icon: IconProp.QuestionMarkCircle,
            title: "Which option fits me?",
            question:
              "Which of the options on this form fits what I want to do?",
          },
          {
            icon: IconProp.Edit,
            title: "Can I change it later?",
            question: "Can I change what I fill in here after it is created?",
          },
          {
            icon: IconProp.ArrowRight,
            title: "What happens next?",
            question:
              "What happens after I create it, and what should I set up next?",
          },
        ];
      case AIChatPageContextType.AIInsight:
        return [
          {
            icon: IconProp.Search,
            title: "Root cause & blast radius",
            question:
              "Explain the root cause and blast radius of this AI insight from its evidence and related telemetry.",
          },
          {
            icon: IconProp.Clock,
            title: "Recent deployments",
            question:
              "Check recent deployments and changes on this insight's service around when it started.",
          },
          {
            icon: IconProp.CheckCircle,
            title: "Remediation plan",
            question:
              "Draft a step-by-step remediation plan for this AI insight based on the observed evidence.",
          },
          {
            icon: IconProp.Activity,
            title: "Related telemetry",
            question:
              "Show related errors, latency spikes, or metric anomalies on this service in the last 24 hours.",
          },
        ];
      case AIChatPageContextType.AIInsightsList:
        return [
          {
            icon: IconProp.Alert,
            title: "Priority findings",
            question:
              "Which open AI insights need attention first, and what is their impact?",
          },
          {
            icon: IconProp.Clock,
            title: "Recent changes",
            question:
              "Do any open AI insights line up with recent deployments or configuration changes?",
          },
          {
            icon: IconProp.SquareStack,
            title: "Noisiest services",
            question:
              "Which services have the most open AI insights in the last 7 days?",
          },
          {
            icon: IconProp.LightBulb,
            title: "Action plan",
            question:
              "Summarize the open AI insights and recommend which ones to fix or dismiss.",
          },
        ];
      case AIChatPageContextType.DataSecurity:
        return [
          {
            icon: IconProp.ShieldExclamation,
            title: "Fix first",
            question:
              "What are the riskiest data security issues right now, and what should I fix first?",
          },
          {
            icon: IconProp.Fingerprint,
            title: "Card numbers",
            question:
              "Which data stores hold card numbers, and are any of them public?",
          },
          {
            icon: IconProp.Globe,
            title: "Exposed data",
            question:
              "Which sensitive stores are public or shared with accounts outside ours?",
          },
          {
            icon: IconProp.Key,
            title: "Blast radius",
            question:
              "If one of our roles leaked, which sensitive stores could it reach? List the roles with the most access first.",
          },
        ];
      default:
        return [];
    }
  }
}
