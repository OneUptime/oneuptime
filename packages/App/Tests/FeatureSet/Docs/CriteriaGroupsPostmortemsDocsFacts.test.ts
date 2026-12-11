import {
  BUILT_IN_POSTMORTEM_OUTLINES,
  CRITERIA_AND_STATUSES,
  MONITOR_GROUPS,
  POSTMORTEMS,
  SEEDED_MONITOR_STATUSES,
} from "./CriteriaGroupsPostmortemsDocsPages";
import { readPage } from "./DocsContentSupport";
import {
  MenuSection,
  PACKAGES_DIR,
  developerSection,
  menuSections,
  readCommonSource,
  readDashboardSource,
  sectionByTitle,
  startsCollapsed,
  workspaceSection,
} from "./DocsDashboardMenus";
import { escapeRegExp } from "./DocsTranslationChecks";
import {
  getWordOfMeaningKey,
  withMeaningKeyAsItsWord,
} from "Common/Types/MeaningKeys";
import CriteriaNameUtil from "../../../FeatureSet/Dashboard/src/Utils/Form/Monitor/CriteriaName";
import CriteriaFilterUiUtil from "../../../FeatureSet/Dashboard/src/Utils/Form/Monitor/CriteriaFilter";
import { MonitorMoreFieldsTitles } from "../../../FeatureSet/Dashboard/src/Components/Form/Monitor/MonitorMoreFields";
import {
  STATE_SETTINGS_COPY,
  StateSettingsCountsAsCopy,
  StateSettingsSharedCopy,
} from "../../../FeatureSet/Dashboard/src/Components/StateSettings/StateSettingsCopy";
import MonitorGroupsSwitchCopy, {
  MONITOR_GROUPS_SWITCH_COLUMN,
} from "../../../FeatureSet/Dashboard/src/Components/MonitorGroup/MonitorGroupsSwitchCopy";
import {
  AI_LANE_ADVANCED_CARDS,
  AI_LANE_ADVANCED_CARD_TITLES,
  AI_LANE_SWITCHES,
  AiLane,
  AiLaneAdvancedCard,
} from "../../../FeatureSet/Dashboard/src/Components/AISettings/ProjectAiSettingsCopy";
import { POSTMORTEM_RULE_TEMPLATES_TITLE } from "../../../FeatureSet/Dashboard/src/Components/AISettings/PostmortemRulesCopy";
import { INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS } from "../../../FeatureSet/Dashboard/src/Components/Postmortem/IncidentPostmortemForm";
import {
  PostmortemCommentThread,
  PostmortemCommentThreads,
  groupCommentThreads,
} from "../../../FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemCommentThreads";
import {
  POSTMORTEM_TEMPLATE_SECTIONS,
  PostmortemKeyFacts,
  getPostmortemKeyFacts,
  getTimelineTable,
} from "../../../FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemDocumentContent";
import { getPostmortemSlashCommands } from "../../../FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemSlashCommands";
import {
  countDiffChanges,
  diffLines,
} from "../../../FeatureSet/Dashboard/src/Components/Postmortem/Document/PostmortemVersionDiff";
import { StatusPageDisplaySettingsCopy } from "../../../FeatureSet/Dashboard/src/Components/StatusPage/StatusPageDisplaySettingsCopy";
import MonitorGroupMonitorsCopy from "../../../FeatureSet/Dashboard/src/Components/MonitorGroup/MonitorGroupMonitorsCopy";
import MonitorGroupMonitoringCopy from "../../../FeatureSet/Dashboard/src/Components/MonitorGroup/MonitorGroupMonitoringCopy";
import MonitoringSwitchCopy from "../../../FeatureSet/Dashboard/src/Components/Monitor/MonitoringSwitchCopy";
import {
  EVALUATION_DETAILS_HEADING,
  EVALUATION_FACT_LABELS,
  FILTER_FACT_LABELS,
  SHOW_EVALUATION_DETAILS,
  getShownFilters,
  hasDetailsToShow,
} from "../../../FeatureSet/Dashboard/src/Components/EventView/EventEvaluationDetailsCopy";
import {
  REQUEST_CONTENT_SWITCH_COPY,
  RESPONSE_CONTENT_MONITOR_TYPES,
  RESPONSE_CONTENT_SWITCH_COLUMN,
  RESPONSE_CONTENT_SWITCH_COPY,
} from "../../../FeatureSet/Dashboard/src/Components/Monitor/ResponseContentSwitchCopy";
import JavaScriptExpressionValues from "Common/Server/Utils/Monitor/JavaScriptExpressionValues";
import MonitorEvidenceRedaction from "Common/Server/Utils/Monitor/MonitorEvidenceRedaction";
import MonitorQuotedValue from "Common/Server/Utils/Monitor/MonitorQuotedValue";
import MonitorRecordEvidence from "Common/Server/Utils/Monitor/MonitorRecordEvidence";
import ResponseExcerpt, {
  MatchExcerptResult,
  ResponseText,
} from "Common/Server/Utils/Monitor/ResponseExcerpt";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import { JSONObject } from "Common/Types/JSON";
import {
  MonitorEvaluationDetailsVersion,
  MonitorEvaluationExcerpt,
  MonitorEvaluationFieldValue,
  MonitorEvaluationFilterDetails,
} from "Common/Types/Monitor/MonitorEvaluationDetails";
import SubscriberNotificationResendCopy from "../../../FeatureSet/Dashboard/src/Components/StatusPageSubscribers/SubscriberNotificationResendCopy";
import Alert from "Common/Models/DatabaseModels/Alert";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentEpisode from "Common/Models/DatabaseModels/IncidentEpisode";
import IncidentPostmortemComment from "Common/Models/DatabaseModels/IncidentPostmortemComment";
import IncidentPostmortemStatus from "Common/Models/DatabaseModels/IncidentPostmortemStatus";
import IncidentPostmortemTemplate from "Common/Models/DatabaseModels/IncidentPostmortemTemplate";
import IncidentPostmortemVersion from "Common/Models/DatabaseModels/IncidentPostmortemVersion";
import MonitorGroup from "Common/Models/DatabaseModels/MonitorGroup";
import MonitorGroupResource from "Common/Models/DatabaseModels/MonitorGroupResource";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import MonitorStatusTimeline from "Common/Models/DatabaseModels/MonitorStatusTimeline";
import Project from "Common/Models/DatabaseModels/Project";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import StatusPage from "Common/Models/DatabaseModels/StatusPage";
import { ColumnAccessControl } from "Common/Types/BaseDatabase/AccessControl";
import { PlanType } from "Common/Types/Billing/SubscriptionPlan";
import FilterCondition from "Common/Types/Filter/FilterCondition";
import { isFilterConditionNeeded } from "Common/Types/Filter/FilterConditionUtil";
import {
  CheckOn,
  CriteriaFilter,
  CriteriaFilterUtil,
  EvaluateOverTimeType,
  FilterType,
} from "Common/Types/Monitor/CriteriaFilter";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";
import {
  NOTIFICATION_SETTINGS_TAB_NAMES,
  NotificationSettingsTab,
} from "Common/Types/NotificationSetting/NotificationSettingsTab";
import ObjectID from "Common/Types/ObjectID";
import Permission from "Common/Types/Permission";
import { PermissionHelper } from "Common/Types/PermissionHelper";
import PermissionDescriptions from "Common/Types/PermissionDescriptions";
import IncidentPostmortemPublication, {
  PostmortemNotificationAction,
} from "Common/Types/StatusPage/IncidentPostmortemPublication";
import StatusPageSubscriberNotificationStatus from "Common/Types/StatusPage/StatusPageSubscriberNotificationStatus";
import { POSTMORTEM_WAITS_FOR_PREPARING_TRANSCRIPT_MS } from "Common/Types/VideoCall/CallTranscriptAutoFetch";
import IncidentMeasurementAnchorType from "Common/Types/Incident/IncidentMeasurementAnchorType";
import PostmortemVersionKind from "Common/Types/Incident/PostmortemVersionKind";
import {
  DocumentNode,
  DocumentNodeType,
} from "Common/Utils/CollaborativeDocument/DocumentJson";
import {
  applyMarkdownToYDoc,
  createYDocFromMarkdown,
  getDocumentFragment,
  mergeMarkdownIntoYFragment,
  yDocToMarkdown,
} from "Common/Utils/CollaborativeDocument/DocumentYjs";
import { POSTMORTEM_TEMPLATES } from "Common/UI/Components/AI/AITemplates";
import {
  MORE_FIELDS_SECTION_TITLE,
  MORE_SETTINGS_SECTION_TITLE,
} from "Common/UI/Components/FoldedSection/FoldedSectionTitles";
import { RULE_CRITERIA_SUBJECT_COPY } from "Common/UI/Components/RuleCriteria/RuleCriteriaSubjectCopy";
import { RULE_CRITERIA_FIELDS_BY_MODEL } from "Common/Types/Rules/RuleCriteriaFieldRegistry";
import RuleCriteriaSubject, {
  getRuleCriteriaSubjectForModel,
} from "Common/Types/Rules/RuleCriteriaSubject";
import AIPostmortemRule from "Common/Models/DatabaseModels/AIPostmortemRule";
import {
  MeasurementDomain,
  MeasurementPreset,
  getMeasurementPresets,
} from "Common/Utils/Measurement/MeasurementMoments";
import MonitorDependencyRule, {
  ParentMonitorStatusRef,
} from "Common/Utils/Monitor/MonitorDependencyRule";
import PostmortemStatusUtil, {
  DEFAULT_POSTMORTEM_STATUSES,
  DefaultPostmortemStatus,
  PostmortemProgress,
} from "Common/Utils/Incident/PostmortemStatus";
import FrozenMonitorResources from "Common/Utils/StatusPage/FrozenMonitorResources";
import MonitorGroupMonitoring from "Common/Utils/Monitor/MonitorGroupMonitoring";
import NotOperationalMonitorQuery from "Common/Utils/Monitor/NotOperationalMonitorQuery";
import StatusPageResourceUptimeUtil from "Common/Utils/StatusPage/ResourceUptime";
import UptimeUtil from "Common/Utils/Uptime/UptimeUtil";
import {
  STATE_LISTS,
  StateListRow,
  StateListType,
  getStateListDeleteRefusal,
  getStateListInsertValue,
  toStateListRow,
} from "Common/Utils/StateOrder";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Docs overhaul task 36 added three pages the docs never had, and each one
 * names a great deal of the product:
 *
 *   - Criteria & Statuses: how criteria judge a check (top to
 *     bottom, the first match decides, the default status when none does),
 *     what a criteria holds, when its incidents and alerts open and close,
 *     the criteria editor, and the project's monitor statuses - seeded,
 *     ordered, built in, planned and permitted;
 *   - Monitor Groups: the worst-status rule, the feature flag, the plan and
 *     roles, the group's pages, and a group on a status page;
 *   - Postmortems: the incident's Postmortem page, where the team writes
 *     it together (#12070) - its comments and mentions, its version history
 *     - templates and AI drafts, publishing on the status page and telling
 *     subscribers once, episodes and the API fields.
 *
 * Markdown is not compiled, so nothing else notices when the product moves
 * on. These hold the English pages to the source: Common's types, rules and
 * models imported (and their rules run on made-up rows), the Dashboard's
 * React-free modules imported and its pages read as text, the server's
 * services, the status page app and the workers read as text (an App test
 * must not import the Dashboard's React components, nor any package but App
 * and Common). A renamed label, a moved default, a changed rule fails here
 * until the English pages follow - and CriteriaGroupsPostmortemsDocs-
 * Translations then carries the change into every language.
 */

function english(page: string): string {
  return readPage("en", page);
}

// The postmortem statuses a new project starts with, as the API returns them.
function defaultStatusRows(): Array<Record<string, unknown>> {
  return DEFAULT_POSTMORTEM_STATUSES.map(
    (
      status: DefaultPostmortemStatus,
      index: number,
    ): Record<string, unknown> => {
      return {
        _id: `status-${index + 1}`,
        name: status.name,
        order: status.order,
        isNotStartedStatus: status.flag === "isNotStartedStatus",
        isDraftStatus: status.flag === "isDraftStatus",
        isCompletedStatus: status.flag === "isCompletedStatus",
      };
    },
  );
}

// A file of any package, as text.
function readPackageFile(relative: string): string {
  return fs.readFileSync(path.join(PACKAGES_DIR, relative), "utf8");
}

// A file of the workers, as text.
function readWorkerSource(relative: string): string {
  return readPackageFile(path.join("App/FeatureSet/Workers/Jobs", relative));
}

const HEADING_LEVEL: RegExp = /^(#+) /;
const BOLD: RegExp = /\*\*([^*\n]+)\*\*/g;

/*
 * The text of the section under `heading` ("## X"), up to the next heading of
 * its level or above. A heading the page lacks fails, naming it.
 */
function section(markdown: string, heading: string): string {
  const start: number = markdown.indexOf(`\n${heading}\n`);

  expect({ heading: heading, found: start >= 0 }).toEqual({
    heading: heading,
    found: true,
  });

  const level: number = (heading.match(HEADING_LEVEL)?.[1] || "#").length;
  const rest: string = markdown.slice(start + heading.length + 2);
  const end: number = rest.search(new RegExp(`\\n#{1,${level}} `));

  return end === -1 ? rest : rest.slice(0, end);
}

// The cells of a markdown table row, trimmed, without the empty outer ones.
function tableCells(row: string): Array<string> {
  return row
    .split("|")
    .slice(1, -1)
    .map((cell: string): string => {
      return cell.trim();
    });
}

// The body rows of the first table in a piece of markdown.
function tableRows(markdown: string): Array<string> {
  const lines: Array<string> = markdown.split("\n");
  const start: number = lines.findIndex((line: string): boolean => {
    return line.startsWith("|");
  });

  if (start < 0) {
    return [];
  }

  const rows: Array<string> = [];

  for (const line of lines.slice(start)) {
    if (!line.startsWith("|")) {
      break;
    }

    rows.push(line);
  }

  return rows.slice(2);
}

// The first cell of each body row of the first table in a piece of markdown.
function firstColumn(markdown: string): Array<string> {
  return tableRows(markdown).map((row: string): string => {
    return tableCells(row)[0] || "";
  });
}

// A field of the postmortem's Edit Publishing form.
type PublishingField =
  (typeof INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS)[number];

// The words of a node of the postmortem's document, its children's joined.
function documentText(node: DocumentNode): string {
  return node.text ?? (node.content || []).map(documentText).join("");
}

// The words of each row of a table in the postmortem's document, cell by cell.
function tableRowTexts(table: DocumentNode | null): Array<Array<string>> {
  return (table?.content || []).map((row: DocumentNode): Array<string> => {
    return (row.content || []).map(documentText);
  });
}

// Every **bold** name in a piece of markdown, in order.
function boldNames(markdown: string): Array<string> {
  return Array.from(markdown.matchAll(BOLD)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
}

// "A, B or C": names as a sentence lists them, without bold.
function listedPlainly(
  names: ReadonlyArray<string>,
  conjunction: string,
): string {
  if (names.length < 2) {
    return names.join("");
  }

  return `${names.slice(0, -1).join(", ")} ${conjunction} ${names[names.length - 1]}`;
}

// The titles of a list of permissions, as a custom role's picker shows them.
function permissionTitles(permissions: Array<Permission>): Array<string> {
  return permissions.map((permission: Permission): string => {
    return PermissionHelper.getTitle(permission);
  });
}

// Whether a permission is a role (Project Owner, Monitor Admin, ...).
function isRole(permission: Permission): boolean {
  return PermissionHelper.getAllPermissionProps().some(
    (props: { permission: Permission; isRolePermission?: boolean }) => {
      return props.permission === permission && Boolean(props.isRolePermission);
    },
  );
}

// The role names among a list of permissions, the custom permissions left out.
function rolesOf(permissions: Array<Permission>): Array<string> {
  return permissionTitles(permissions.filter(isRole));
}

// The custom permissions among a list, by title.
function customPermissionsOf(permissions: Array<Permission>): Array<string> {
  return permissionTitles(
    permissions.filter((permission: Permission): boolean => {
      return !isRole(permission);
    }),
  );
}

/*
 * The text of a source between two markers, the first one included. A
 * marker the source lacks fails, naming it.
 */
function between(source: string, start: string, end: string): string {
  const from: number = source.indexOf(start);

  expect({ marker: start, found: from >= 0 }).toEqual({
    marker: start,
    found: true,
  });

  const to: number = source.indexOf(end, from + start.length);

  expect({ marker: end, found: to >= 0 }).toEqual({ marker: end, found: true });

  return source.slice(from, to);
}

/*
 * Code with its white space and its trailing commas taken out: what a label
 * declaration says whichever way Prettier wraps it.
 */
function compact(code: string): string {
  return code.split(/\s+/).join("").split(",)").join(")");
}

/*
 * Whether `source` declares the label `constant` as the Dashboard key `text`
 * (translationKey), however the line is wrapped.
 */
function expectLabelDeclared(
  source: string,
  constant: string,
  text: string,
): void {
  expect(compact(source)).toContain(
    compact(
      `export const ${constant}: string = translationKey(${JSON.stringify(text)});`,
    ),
  );
}

/*
 * The source of the object a field is declared in on a form, from its title:
 * the text between the `{` that opens it and the `}` that closes it, found by
 * brace depth around `title: "<title>"`.
 */
function fieldObject(source: string, title: string): string {
  const at: number = source.search(
    new RegExp(`title:\\s*"${escapeRegExp(title)}"`),
  );

  expect({ field: title, found: at >= 0 }).toEqual({
    field: title,
    found: true,
  });

  let start: number = at;
  let depth: number = 0;

  while (start > 0) {
    const character: string = source[start] as string;

    if (character === "}") {
      depth++;
    }

    if (character === "{") {
      if (depth === 0) {
        break;
      }

      depth--;
    }

    start--;
  }

  let end: number = at;
  depth = 0;

  while (end < source.length) {
    const character: string = source[end] as string;

    if (character === "{") {
      depth++;
    }

    if (character === "}") {
      if (depth === 0) {
        break;
      }

      depth--;
    }

    end++;
  }

  return source.slice(start, end + 1);
}

/*
 * The decorators of a model's property, from the declaration back to the
 * end of the property before it: what TypeORM is told about that column or
 * relation.
 */
function propertyDecorators(source: string, declaration: string): string {
  const at: number = source.indexOf(declaration);

  expect({ declaration: declaration, found: at >= 0 }).toEqual({
    declaration: declaration,
    found: true,
  });

  const before: string = source.slice(0, at);
  const previous: number = before.lastIndexOf("= undefined;");

  return before.slice(previous + 1);
}

// A status as a project's list holds it, for the list rules.
function statusRow(
  id: string,
  name: string,
  priority: number,
  flags: { isOperationalState?: boolean; isOfflineState?: boolean } = {},
): StateListRow {
  return toStateListRow(STATE_LISTS[StateListType.MonitorStatus], {
    _id: id,
    name: name,
    priority: priority,
    ...flags,
  });
}

// A MonitorStatus row with a place, for the worst-status rules.
function monitorStatus(name: string, priority: number): MonitorStatus {
  const status: MonitorStatus = new MonitorStatus();
  status.name = name;
  status.priority = priority;

  return status;
}

const ONLINE_STATUS_ID: ObjectID = ObjectID.generate();
const OFFLINE_STATUS_ID: ObjectID = ObjectID.generate();
const INCIDENT_SEVERITY_ID: ObjectID = ObjectID.generate();
const ALERT_SEVERITY_ID: ObjectID = ObjectID.generate();

// What a new monitor of a type starts with, as the dashboard seeds it.
function defaultCriteria(
  monitorType: MonitorType,
): Array<MonitorCriteriaInstance> {
  return (
    MonitorCriteria.getDefaultMonitorCriteria({
      monitorType: monitorType,
      monitorName: "Acme",
      onlineMonitorStatusId: ONLINE_STATUS_ID,
      offlineMonitorStatusId: OFFLINE_STATUS_ID,
      defaultIncidentSeverityId: INCIDENT_SEVERITY_ID,
      defaultAlertSeverityId: ALERT_SEVERITY_ID,
    }).data?.monitorCriteriaInstanceArray || []
  );
}

// ---- Sources -------------------------------------------------------------------

const EVALUATOR: string = readCommonSource(
  "Server/Utils/Monitor/MonitorCriteriaEvaluator.ts",
);
const MONITOR_RESOURCE: string = readCommonSource(
  "Server/Utils/Monitor/MonitorResource.ts",
);
const MONITOR_INCIDENT: string = readCommonSource(
  "Server/Utils/Monitor/MonitorIncident.ts",
);
const MONITOR_ALERT: string = readCommonSource(
  "Server/Utils/Monitor/MonitorAlert.ts",
);
const MONITOR_LOG_UTIL: string = readCommonSource(
  "Server/Utils/Monitor/MonitorLogUtil.ts",
);
const CRITERIA_INSTANCE_FORM: string = readDashboardSource(
  "Components/Form/Monitor/MonitorCriteriaInstance.tsx",
);
const CRITERIA_LIST_FORM: string = readDashboardSource(
  "Components/Form/Monitor/MonitorCriteria.tsx",
);
const CRITERIA_FILTER_FORM: string = readDashboardSource(
  "Components/Form/Monitor/CriteriaFilter.tsx",
);
const CRITERIA_INCIDENT_FORM: string = readDashboardSource(
  "Components/Form/Monitor/MonitorCriteriaIncidentForm.tsx",
);
const CRITERIA_ALERT_FORM: string = readDashboardSource(
  "Components/Form/Monitor/MonitorCriteriaAlertForm.tsx",
);
const MONITOR_STEPS_FORM: string = readDashboardSource(
  "Components/Form/Monitor/MonitorSteps.tsx",
);
const MONITOR_TEST_FORM: string = readDashboardSource(
  "Components/Form/Monitor/MonitorTest.tsx",
);
const CRITERIA_PAGE: string = readDashboardSource(
  "Pages/Monitor/View/Criteria.tsx",
);
const DEPENDENCIES_PAGE: string = readDashboardSource(
  "Pages/Monitor/View/Dependencies.tsx",
);
const STATUS_TIMELINE_PAGE: string = readDashboardSource(
  "Pages/Monitor/View/StatusTimeline.tsx",
);
const MONITOR_STATUSES_PAGE: string = readDashboardSource(
  "Pages/Monitor/Settings/MonitorStatus.tsx",
);
const STATE_SETTINGS_TABLE: string = readDashboardSource(
  "Components/StateSettings/StateSettingsTable.tsx",
);
const MONITOR_MENU: string = readDashboardSource(
  "Pages/Monitor/View/SideMenu.tsx",
);
const MONITORS_MENU_FILE: string = readDashboardSource(
  "Pages/Monitor/SideMenu.tsx",
);
const MONITORS_MENU_SOURCE: string = MONITORS_MENU_FILE.slice(
  MONITORS_MENU_FILE.indexOf("const sections: SideMenuSectionProps[]"),
);
const SETTINGS_MENU: string = readDashboardSource(
  "Pages/Settings/SideMenu.tsx",
);
const INCIDENTS_MENU: string = readDashboardSource(
  "Pages/Incidents/SideMenu.tsx",
);
const INCIDENT_MENU: string = readDashboardSource(
  "Pages/Incidents/View/SideMenu.tsx",
);
const EPISODE_MENU: string = readDashboardSource(
  "Pages/Incidents/EpisodeView/SideMenu.tsx",
);
const SUMMARY_CARD: string = readDashboardSource(
  "Components/Monitor/SummaryView/Summary.tsx",
);
const WHAT_HAPPENED_CARD: string = readDashboardSource(
  "Components/EventView/EventWhatHappenedCard.tsx",
);
const EVALUATION_DETAILS_SECTION: string = readDashboardSource(
  "Components/EventView/EventEvaluationDetails.tsx",
);
const INCIDENT_VIEW_PAGE: string = readDashboardSource(
  "Pages/Incidents/View/Index.tsx",
);
const ALERT_VIEW_PAGE: string = readDashboardSource(
  "Pages/Alerts/View/Index.tsx",
);
const MONITOR_SETTINGS_PAGE: string = readDashboardSource(
  "Pages/Monitor/View/Settings.tsx",
);
const EVALUATION_DETAILS_BUILDER: string = readCommonSource(
  "Server/Utils/Monitor/MonitorEvaluationDetailsBuilder.ts",
);
const GROUPS_PAGE: string = readDashboardSource(
  "Pages/MonitorGroup/MonitorGroups.tsx",
);
const GROUP_OVERVIEW_PAGE: string = readDashboardSource(
  "Pages/MonitorGroup/View/Index.tsx",
);
const GROUP_MONITORS_PAGE: string = readDashboardSource(
  "Pages/MonitorGroup/View/Monitors.tsx",
);
// The list's Current Status, and the line it and the Overview draw for an empty group.
const GROUP_CURRENT_STATUS: string = readDashboardSource(
  "Components/MonitorGroup/CurrentStatus.tsx",
);
const NO_MONITORS_STATUS: string = readDashboardSource(
  "Components/MonitorGroup/NoMonitorsStatus.tsx",
);
// The Overview's Monitoring card, and the Disabled it and the list draw (#6401).
const GROUP_MONITORING_CARD: string = readDashboardSource(
  "Components/MonitorGroup/MonitorGroupMonitoringCard.tsx",
);
const GROUP_DISABLED_STATUS: string = readDashboardSource(
  "Components/MonitorGroup/MonitorGroupDisabledStatus.tsx",
);
// The status page's own words for its overview, in English (#6478).
const STATUS_PAGE_ENGLISH_OVERVIEW: Record<string, unknown> = (
  JSON.parse(
    readPackageFile("App/FeatureSet/StatusPage/src/Locales/en.json"),
  ) as Record<string, Record<string, unknown>>
)["overview"] as Record<string, unknown>;
const GROUP_MENU: string = readDashboardSource(
  "Pages/MonitorGroup/View/SideMenu.tsx",
);
const STATUS_PAGE_MENU: string = readDashboardSource(
  "Pages/StatusPages/View/SideMenu.tsx",
);
const STATUS_PAGE_RESOURCES_PAGE: string = readDashboardSource(
  "Pages/StatusPages/View/Resources.tsx",
);
const STATUS_PAGE_RESOURCE_FIELDS: string = readDashboardSource(
  "Components/StatusPage/StatusPageResourceFormFields.ts",
);
const STATUS_PAGE_RESOURCE_PANEL: string = readDashboardSource(
  "Components/StatusPage/StatusPageResourcePanel.tsx",
);
const STATUS_PAGE_RESOURCE_TARGET_SWITCH: string = readDashboardSource(
  "Components/StatusPage/StatusPageResourceTargetSwitch.tsx",
);
const POSTMORTEM_PAGE: string = readDashboardSource(
  "Pages/Incidents/View/Postmortem.tsx",
);
const EPISODE_POSTMORTEM_PAGE: string = readDashboardSource(
  "Pages/Incidents/EpisodeView/Postmortem.tsx",
);
const POSTMORTEM_FORM: string = readDashboardSource(
  "Components/Postmortem/IncidentPostmortemForm.ts",
);
const POSTMORTEM_CARD_BUTTONS: string = readDashboardSource(
  "Components/Postmortem/PostmortemCardButtons.ts",
);
const POSTMORTEM_TEMPLATE_MODAL: string = readDashboardSource(
  "Components/Postmortem/ApplyPostmortemTemplateModal.tsx",
);
const POSTMORTEM_TEMPLATES_MODULE: string = readDashboardSource(
  "Components/Postmortem/PostmortemTemplates.ts",
);
const POSTMORTEM_EMPTY_STATE: string = readDashboardSource(
  "Components/Postmortem/PostmortemEmptyState.tsx",
);
const POSTMORTEM_MORE_MENU: string = readDashboardSource(
  "Components/Postmortem/PostmortemMoreMenu.tsx",
);
const POSTMORTEM_SUMMARY: string = readDashboardSource(
  "Components/Postmortem/PostmortemSummary.tsx",
);
// The postmortem written together (#12070): its card, and what is in it.
const POSTMORTEM_WORKSPACE: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemWorkspace.tsx",
);
const POSTMORTEM_KEY_FACTS: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemKeyFactsStrip.tsx",
);
// The postmortem printed, or saved as a PDF (#13585).
const POSTMORTEM_PRINTING: string = readDashboardSource(
  "Components/Postmortem/Document/usePostmortemPrinting.ts",
);
const POSTMORTEM_PRINTOUT: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemPrintout.ts",
);
const POSTMORTEM_PRINTOUT_CSS: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemPrintout.css",
);
const POSTMORTEM_SLASH_COMMANDS: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemSlashCommands.ts",
);
const POSTMORTEM_COMMENTS_PANEL: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemCommentsPanel.tsx",
);
const POSTMORTEM_COMMENT_COMPOSER: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemCommentComposer.tsx",
);
const POSTMORTEM_HISTORY_MODAL: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemHistoryModal.tsx",
);
// The postmortem written full screen (#12705), and the keys that leave it.
const POSTMORTEM_FULL_SCREEN: string = readDashboardSource(
  "Components/Postmortem/Document/usePostmortemFullScreen.ts",
);
const POSTMORTEM_FULL_SCREEN_KEYS: string = readDashboardSource(
  "Components/Postmortem/Document/PostmortemFullScreenKeys.ts",
);
const COLLABORATIVE_EDITOR: string = readCommonSource(
  "UI/Components/CollaborativeEditor/CollaborativeEditor.tsx",
);
// The words comment threads are on: found, and shown (#12073, #13590).
const COMMENT_MARKS: string = readCommonSource(
  "UI/Components/CollaborativeEditor/CommentMarks.ts",
);
// No toolbar: the menu over the words selected (#12072).
const SELECTION_MENU: string = readCommonSource(
  "UI/Components/CollaborativeEditor/SelectionMenu.tsx",
);
const DOCUMENT_PRESENCE: string = readCommonSource(
  "UI/Components/CollaborativeEditor/DocumentPresence.tsx",
);
// Following a link in the postmortem (#13701), and the editor's link mark.
const OPEN_LINKS: string = readCommonSource(
  "UI/Components/CollaborativeEditor/OpenLinks.ts",
);
const COLLABORATIVE_EDITOR_EXTENSIONS: string = readCommonSource(
  "UI/Components/CollaborativeEditor/CollaborativeEditorExtensions.ts",
);
const DOCUMENT_SYNC_SESSION: string = readCommonSource(
  "UI/Components/CollaborativeEditor/DocumentSyncSession.ts",
);
const CARD_MODEL_DETAIL: string = readCommonSource(
  "UI/Components/ModelDetail/CardModelDetail.tsx",
);
const USER_SETTINGS_MENU: string = readDashboardSource(
  "Pages/UserSettings/SideMenu.tsx",
);
const POSTMORTEM_STATUS_PICKER: string = readDashboardSource(
  "Components/Postmortem/PostmortemStatusPicker.tsx",
);
const POSTMORTEMS_TABLE: string = readDashboardSource(
  "Components/Postmortem/PostmortemsTable.tsx",
);
const POSTMORTEM_LIST_FACETS_SOURCE: string = readDashboardSource(
  "Components/Postmortem/PostmortemListFacets.ts",
);
const POSTMORTEM_STATUS_TILES: string = readDashboardSource(
  "Components/Postmortem/PostmortemStatusTiles.ts",
);
const BULK_POSTMORTEM_STATUS: string = readDashboardSource(
  "Components/Postmortem/BulkPostmortemStatusAction.tsx",
);
const RESOURCE_OWNERS_HOOK: string = readDashboardSource(
  "Components/ResourceOwners/useResourceOwners.tsx",
);
const ARCHIVABLE_VALUE_COPY_SOURCE: string = readDashboardSource(
  "Components/ArchivableValue/ArchivableValueCopy.ts",
);
const GENERATE_FROM_AI_MODAL: string = readCommonSource(
  "UI/Components/AI/GenerateFromAIModal.tsx",
);
const INCIDENT_API: string = readCommonSource("Server/API/IncidentAPI.ts");
const EPISODE_API: string = readCommonSource(
  "Server/API/IncidentEpisodeAPI.ts",
);
const INCIDENT_AI_CONTEXT: string = readCommonSource(
  "Server/Utils/AI/IncidentAIContextBuilder.ts",
);
const EPISODE_AI_CONTEXT: string = readCommonSource(
  "Server/Utils/AI/IncidentEpisodeAIContextBuilder.ts",
);
const POSTMORTEM_RUNNER: string = readCommonSource(
  "Server/Utils/AI/SRE/IncidentPostmortemRunner.ts",
);
// The live postmortem on the server: kept, written back, its sessions closed.
const POSTMORTEM_DOCUMENT_SERVICE: string = readCommonSource(
  "Server/Services/IncidentPostmortemDocumentService.ts",
);
const POSTMORTEM_COLLABORATION: string = readCommonSource(
  "Server/Utils/Realtime/PostmortemCollaboration.ts",
);
const POSTMORTEM_COMMENT_SERVICE: string = readCommonSource(
  "Server/Services/IncidentPostmortemCommentService.ts",
);
const POSTMORTEM_COMMENT_MODEL: string = readCommonSource(
  "Models/DatabaseModels/IncidentPostmortemComment.ts",
);
const POSTMORTEM_VERSION_SERVICE: string = readCommonSource(
  "Server/Services/IncidentPostmortemVersionService.ts",
);
const POSTMORTEM_MENTIONS: string = readCommonSource(
  "Server/Utils/Incident/PostmortemMentionNotifications.ts",
);
const POSTMORTEM_RULES_PLAN: string = readCommonSource(
  "Server/Utils/AI/SRE/PostmortemRules.ts",
);
const POSTMORTEM_TEMPLATE_PICK: string = readCommonSource(
  "Server/Utils/AI/SRE/PostmortemTemplatePick.ts",
);
const INCIDENT_AI_SETTINGS_PAGE: string = readDashboardSource(
  "Pages/Incidents/Settings/IncidentAISettings.tsx",
);
const INCIDENT_SERVICE: string = readCommonSource(
  "Server/Services/IncidentService.ts",
);
const INCIDENT_STATE_TIMELINE_SERVICE: string = readCommonSource(
  "Server/Services/IncidentStateTimelineService.ts",
);
const EPISODE_STATE_TIMELINE_SERVICE: string = readCommonSource(
  "Server/Services/IncidentEpisodeStateTimelineService.ts",
);
const PROJECT_SERVICE: string = readCommonSource(
  "Server/Services/ProjectService.ts",
);
const MONITOR_SERVICE: string = readCommonSource(
  "Server/Services/MonitorService.ts",
);
const MONITOR_CRITERIA_REPLACED: string = readCommonSource(
  "Server/Utils/Monitor/MonitorCriteriaReplaced.ts",
);
const MONITOR_STATUS_SERVICE: string = readCommonSource(
  "Server/Services/MonitorStatusService.ts",
);
const MONITOR_PROBE_SERVICE: string = readCommonSource(
  "Server/Services/MonitorProbeService.ts",
);

/*
 * The due rows the probes' claim reads (MonitorProbeService.getClaimableSql,
 * its "dueRows"), once they are checked to be the only rows it reads: every
 * read of the claim - one, or two with a synthetic limit (#12299) - selects
 * them, and nothing else in it reads the monitor probes.
 */
function claimDueRowsSource(monitorProbeService: string): string {
  const start: number = monitorProbeService.indexOf(
    "public static getClaimableSql(",
  );
  expect(start).toBeGreaterThan(-1);

  const claimableSql: string = monitorProbeService.slice(
    start,
    monitorProbeService.indexOf("\n  }\n", start),
  );
  const reads: Array<string> = claimableSql.split("SELECT ${columns}").slice(1);

  expect(reads.length).toBeGreaterThan(0);

  for (const read of reads) {
    expect(read.trimStart().startsWith("${dueRows}")).toBe(true);
  }

  expect(claimableSql.split('FROM "MonitorProbe"')).toHaveLength(2);

  const dueRowsStart: number = claimableSql.indexOf(
    "const dueRows: string = `",
  );
  expect(dueRowsStart).toBeGreaterThan(-1);

  return claimableSql.slice(
    dueRowsStart,
    claimableSql.indexOf("`;", dueRowsStart),
  );
}
const MONITOR_GROUP_SERVICE: string = readCommonSource(
  "Server/Services/MonitorGroupService.ts",
);
const MONITOR_GROUP_RESOURCE_SERVICE: string = readCommonSource(
  "Server/Services/MonitorGroupResourceService.ts",
);
// What turning a monitor's monitoring off resolves (#6400).
const MONITOR_TURNED_OFF: string = readCommonSource(
  "Server/Utils/Monitor/MonitorTurnedOff.ts",
);
const STATUS_PAGE_SERVICE: string = readCommonSource(
  "Server/Services/StatusPageService.ts",
);
const STATUS_PAGE_RESOURCE_SERVICE: string = readCommonSource(
  "Server/Services/StatusPageResourceService.ts",
);
const NOTIFICATION_SETTING_SERVICE: string = readCommonSource(
  "Server/Services/UserNotificationSettingService.ts",
);
const STATUS_TIMELINE_UTIL: string = readCommonSource(
  "Server/Utils/Monitor/MonitorStatusTimeline.ts",
);
const STATUS_PAGE_RESOURCE_MODEL: string = readCommonSource(
  "Models/DatabaseModels/StatusPageResource.ts",
);
const MONITOR_GROUP_RESOURCE_MODEL: string = readCommonSource(
  "Models/DatabaseModels/MonitorGroupResource.ts",
);
const STATUS_PAGE_INCIDENT_PAGE: string = readPackageFile(
  "App/FeatureSet/StatusPage/src/Pages/Incidents/Detail.tsx",
);
const NOTIFICATION_SETTINGS_PAGE: string = readDashboardSource(
  "Pages/UserSettings/NotificationSettings.tsx",
);
const POSTMORTEM_NOTIFICATION_JOB: string = readWorkerSource(
  "Incident/SendPostmortemNotificationToSubscribers.ts",
);
const POSTMORTEM_MENTIONS_JOB: string = readWorkerSource(
  "Incident/SendPostmortemMentionNotifications.ts",
);
const STATUS_CHANGE_NOTIFICATION_JOB: string = readWorkerSource(
  "MonitorOwners/SendStatusChangeNotification.ts",
);

// ---- Criteria & Statuses: how criteria decide --------------------------------

describe("how criteria decide", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const loop: string = between(
    EVALUATOR,
    "for (const criteriaInstance of criteria.data.monitorCriteriaInstanceArray) {",
    "if (fanOutAcrossCriteria) {",
  );

  it("judges the criteria from the top of the list down: the first match acts, and none after it once the status is decided", () => {
    expect(loop).toContain(
      "if (matchedCriteria.length > 0 && !fanOutAcrossCriteria) {",
    );
    expect(loop).toContain(
      "MonitorCriteriaEvaluator.pushNotEvaluatedCriteriaResult({",
    );
    // The first match is what acts: the incidents and alerts of the check.
    expect(loop).toContain(
      "input.probeApiIngestResponse.criteriaMetId = criteriaInstance.data?.id;",
    );
    expect(criteriaPage).toContain(
      "Each time a monitor is checked, its criteria judge the result from the top of the list down. The first criteria whose filters match decides what happens: it declares its incidents, creates its alerts and, when it is set to, changes the monitor's status. The criteria below it are looked at only when it changes no status, and then only for the status.",
    );
    expect(criteriaPage).toContain(
      "- [How criteria decide](#how-criteria-decide): Top to bottom: the first match acts, and the first that changes the status sets it.",
    );
  });

  it("lets only a criteria that changes the status decide it: the criteria after a first match that changes none are judged for it (#11238)", () => {
    // Whether a criteria changes the status is asked of each one past the first match.
    expect(loop).toContain(
      "MonitorCriteriaInstance.changesMonitorStatus(criteriaInstance.data);",
    );
    expect(loop).toContain("if (isJudgedForStatusOnly) {");
    expect(loop).toContain("statusMatch = {");
    expect(loop).toContain("matchedCriteria.push({");
    expect(
      readCommonSource("Types/Monitor/MonitorCriteriaInstance.ts"),
    ).toContain(
      "return Boolean(criteria?.changeMonitorStatus && criteria.monitorStatusId);",
    );

    // The warning a certificate monitor starts with changes no status, above the online one.
    const certificate: Array<MonitorCriteriaInstance> = defaultCriteria(
      MonitorType.SSLCertificate,
    );

    expect(certificate[1]?.data?.changeMonitorStatus).toBe(false);
    expect(certificate[1]?.data?.createAlerts).toBe(true);
    expect(
      MonitorCriteriaInstance.changesMonitorStatus(certificate[2]?.data),
    ).toBe(true);
    expect(criteriaPage).toContain(
      "A criteria that matches but changes no status, such as a warning that only creates an alert, decides no status. Its alert opens and resolves as any criteria's does, and the criteria below it that change the status are judged for the status alone, in their order: the first of them that matches sets the status, and opens nothing on that check.",
    );
    // What changed for monitors made before, said plainly.
    expect(criteriaPage).toContain(
      "> A criteria that matched first and changed no status used to leave the monitor in the status it had, for as long as it kept matching:",
    );
  });

  it("moves the monitor to its Default Monitor Status when no criteria matches, telling no owner", () => {
    expect(MONITOR_RESOURCE).toContain(
      "No criteria met. Change to default status.",
    );
    expect(MONITOR_RESOURCE).toContain(
      "monitorStatusTimeline.monitorStatusId = input.defaultMonitorStatusId;",
    );
    // And when only criteria that change no status matched (#11238).
    expect(MONITOR_RESOURCE).toContain(
      "because: DefaultStatusBecause.NoStatusCriteriaMet,",
    );
    expect(MONITOR_RESOURCE).toContain(
      "monitorStatusTimeline.isOwnerNotified = true; // no need to notify owner as this is default status.",
    );
    // The owners' job sends only rows nobody has been told about.
    expect(STATUS_CHANGE_NOTIFICATION_JOB).toContain("isOwnerNotified: false,");
    expect(MONITOR_STEPS_FORM).toContain('title="Default Monitor Status"');
    /*
     * Unless the recovery margin keeps its status (#10743): a criteria that
     * brings it back has yet to match.
     */
    expect(criteriaPage).toContain(
      "When none matches, the monitor goes to its **Default Monitor Status**, unless a criteria that brings it back has yet to match: see [When a criteria recovers](#when-a-criteria-recovers).",
    );
    expect(MONITOR_RESOURCE).toContain(
      "!response.criteriaMetId &&\n        !isSnmpTrapEvent &&\n        (response.statusKeptForRecoveryCriteriaIds || []).length > 0 &&",
    );
    expect(criteriaPage).toContain(
      "When none of them matches, the monitor goes to its **Default Monitor Status**, as when no criteria matches.",
    );
    expect(criteriaPage).toContain(
      "A monitor that goes back to its **Default Monitor Status** because no criteria matched notifies nobody.",
    );
  });

  it("starts a new monitor's criteria worst first: offline, a warning where the type has one, then online", () => {
    const ping: Array<MonitorCriteriaInstance> = defaultCriteria(
      MonitorType.Ping,
    );

    expect(
      ping.map((criteria: MonitorCriteriaInstance): string | undefined => {
        return criteria.data?.monitorStatusId?.toString();
      }),
    ).toEqual([OFFLINE_STATUS_ID.toString(), ONLINE_STATUS_ID.toString()]);

    for (const monitorType of [
      MonitorType.SSLCertificate,
      MonitorType.Domain,
    ]) {
      const criteria: Array<MonitorCriteriaInstance> =
        defaultCriteria(monitorType);

      expect({ monitorType, count: criteria.length }).toEqual({
        monitorType,
        count: 3,
      });
      expect(criteria[0]?.data?.monitorStatusId?.toString()).toBe(
        OFFLINE_STATUS_ID.toString(),
      );
      expect(criteria[1]?.data?.monitorStatusId).toBeUndefined();
      expect(criteria[2]?.data?.monitorStatusId?.toString()).toBe(
        ONLINE_STATUS_ID.toString(),
      );
    }

    expect(
      MonitorCriteriaInstance.getDefaultWarningMonitorCriteriaInstance({
        monitorType: MonitorType.Website,
        alertSeverityId: ALERT_SEVERITY_ID,
        monitorName: "Acme",
      }),
    ).toBeNull();
    expect(criteriaPage).toContain(
      "A new monitor lists its criteria worst first: offline, then a warning where its type has one (a certificate or a domain that expires soon), then online.",
    );
  });

  it("seeds a probe monitor's healthy criteria with Is Online set to True, last", () => {
    const ping: Array<MonitorCriteriaInstance> = defaultCriteria(
      MonitorType.Ping,
    );
    const online: CriteriaFilter | undefined =
      ping[ping.length - 1]?.data?.filters[0];

    expect(online?.checkOn).toBe(CheckOn.IsOnline);
    expect(online?.filterType).toBe(FilterType.True);
    expect(CheckOn.IsOnline).toBe("Is Online");
    expect(FilterType.True).toBe("True");
    expect(criteriaPage).toContain(
      `A broad healthy criteria, such as **${CheckOn.IsOnline}** set to **${FilterType.True}**, matches almost every check, so it goes last: above the others, it would match first every time and they would never act.`,
    );
  });

  it("gives a new monitor the operational status as its default, under More fields below the criteria", () => {
    const steps: MonitorSteps = MonitorSteps.getDefaultMonitorSteps({
      defaultMonitorStatusId: ONLINE_STATUS_ID,
      monitorType: MonitorType.Website,
      monitorName: "Acme",
      onlineMonitorStatusId: ONLINE_STATUS_ID,
      offlineMonitorStatusId: OFFLINE_STATUS_ID,
      defaultIncidentSeverityId: INCIDENT_SEVERITY_ID,
      defaultAlertSeverityId: ALERT_SEVERITY_ID,
    });

    expect(steps.data?.defaultMonitorStatusId?.toString()).toBe(
      ONLINE_STATUS_ID.toString(),
    );
    // The dashboard seeds the steps with the project's operational status.
    expect(MONITOR_STEPS_FORM).toContain(
      "defaultMonitorStatusId: operationalMonitorStatusId!,",
    );
    expect(MORE_FIELDS_SECTION_TITLE).toBe("More fields");
    expect(
      between(
        MONITOR_STEPS_FORM,
        "title={MORE_FIELDS_SECTION_TITLE}",
        "</FoldedSection>",
      ),
    ).toContain('title="Default Monitor Status"');
    expect(criteriaPage).toContain(
      `A new monitor's default is **${SEEDED_MONITOR_STATUSES[0]?.name}**; change it under **${MORE_FIELDS_SECTION_TITLE}**, below the criteria.`,
    );
  });

  it("judges every criteria on a monitor that raises one per host, but not on an Incoming Request monitor", () => {
    expect(EVALUATOR).toContain(
      "const fanOutAcrossCriteria: boolean =\n      isPerSeriesMonitor &&\n      input.monitor.monitorType !== MonitorType.IncomingRequest;",
    );

    const perSeries: string = between(
      EVALUATOR,
      "private static isPerSeriesMonitor(input: {",
      "\n  }\n",
    );

    /*
     * A metric-backed step is judged series by series when it is grouped
     * by attributes or written in PromQL, every series of whose expression
     * is its own (#7712): MonitorStepPromQL.test.ts holds both answers.
     */
    expect(perSeries).toContain(
      "return MonitorStep.isJudgedPerSeries(input.monitorStep);",
    );

    const judgedPerSeries: string = between(
      readCommonSource("Types/Monitor/MonitorStep.ts"),
      "public static isJudgedPerSeries(",
      "\n  }\n",
    );

    expect(judgedPerSeries).toContain(
      "MonitorStepMetricMonitorUtil.isPromQL(monitorStep?.data?.metricMonitor)",
    );
    expect(judgedPerSeries).toContain(
      "MonitorStep.getGroupByAttributeKeys(monitorStep).length > 0",
    );
    expect(perSeries).toContain(
      "MonitorStepLogMonitorUtil.getGroupByAttributes(",
    );
    // A "*" disk, port or table row - each criteria's own opt-in.
    expect(perSeries).toContain("PerEntityCriteriaFanOut.isFanOutConfigured({");

    const fanOutOptIn: string = between(
      readCommonSource("Server/Utils/Monitor/PerEntityCriteriaFanOut.ts"),
      "public static isFanOutConfigured(input: {",
      "\n  }\n",
    );

    for (const optIn of [
      "isServerDiskFanOutConfigured(",
      "isSnmpInterfaceFanOutConfigured(",
      "isSnmpTableFanOutConfigured(",
    ]) {
      expect(fanOutOptIn).toContain(optIn);
    }

    expect(criteriaPage).toContain(
      "> A monitor that raises one incident or alert per host, container, disk or interface judges every criteria on each check, so two hosts can match two different criteria at once.",
    );
    expect(criteriaPage).toContain(
      "That is a monitor whose query has a **Group By**, such as a Metrics or Logs monitor, or a criteria that names `*` for every disk or interface. So is a Metrics monitor that watches a PromQL expression: each series the expression returns is judged on its own. An Incoming Request monitor that groups incidents by a payload field still stops at the first match.",
    );
  });

  /*
   * Judging a window of checks, when a criteria recovers and when it is
   * judged (#10355, #10743): the page says what the code does.
   */
  it("counts the window's checks per probe, in the database, and matches a growing count early", () => {
    const counts: string = readCommonSource(
      "Server/Utils/Monitor/Criteria/CheckWindowCounts.ts",
    );

    // One group a probe: a monitor checked from three probes counts each.
    expect(counts).toContain("groupByAttributeKeys: [PROBE_ID_ATTRIBUTE]");
    // More checks only add to a count or a number of changes.
    expect(counts).toContain(
      "data.type === EvaluateOverTimeType.Count ||\n      data.type === EvaluateOverTimeType.StatusChanges;",
    );
    expect(counts).toContain(
      "(comparison.filterType === FilterType.GreaterThan ||\n        comparison.filterType === FilterType.GreaterThanOrEqualTo)",
    );

    // Windows of 2 minutes to 24 hours in the form.
    const minutes: string = between(
      readCommonSource("Types/Monitor/CriteriaFilter.ts"),
      "export enum EvaluateOverTimeMinutes {",
      "\n}\n",
    );
    expect(minutes).toContain('TwoMinutes = "2"');
    expect(minutes).toContain('TwentyFourHours = "1440"');

    // A Server monitor's Is Online is not counted.
    expect(readCommonSource("Types/Monitor/CriteriaFilter.ts")).toContain(
      "if (monitorType === MonitorType.Server && checkOn === CheckOn.IsOnline) {\n      return false;\n    }",
    );

    expect(criteriaPage).toContain(
      "- **Each probe on its own.** **Count**, **Percentage** and **Status Changes** count the checks of the probe that made the check",
    );
    expect(criteriaPage).toContain(
      "**Count** and **Status Changes** match early when they are already past **Greater Than** or **Greater Than Or Equal To**, since more checks only add to them; anything else waits for a full window.",
    );
    expect(criteriaPage).toContain("from 2 minutes to 24 hours");
    expect(criteriaPage).toContain(
      "A Server monitor's **Is Online** is not counted",
    );
  });

  it("keeps a criteria with a recovery condition in effect until it is met, and an ungrouped monitor's status inside the margin", () => {
    const evaluator: string = readCommonSource(
      "Server/Utils/Monitor/MonitorCriteriaEvaluator.ts",
    );

    // In effect: its status, or an incident or alert it opened.
    expect(evaluator).toContain(
      "const isInEffect: boolean = await input.criteriaInEffect.isInEffect({",
    );
    /*
     * The margin, for a monitor that judges no series on its own (#10743):
     * judged on every check, and read when no criteria that changes the
     * status matched (#11238).
     */
    expect(evaluator).toContain("GroupedMonitorRecovery.judgeWholeMonitor({");
    expect(evaluator).toContain(
      "MonitorCriteriaEvaluator.getStatusKeptForRecoveryCriteriaIds({",
    );
    expect(
      readCommonSource("Server/Utils/Monitor/MonitorResource.ts"),
    ).toContain(
      "const recoveryCriteriaIds: Array<string> =\n      input.response.statusKeptForRecoveryCriteriaIds || [];",
    );
    expect(criteriaPage).toContain(
      "When no criteria that changes the status matches, a monitor that a criteria moved off its **Default Monitor Status** keeps the status it has",
    );

    const wholeMonitor: string = between(
      readCommonSource("Server/Utils/Monitor/GroupedMonitorRecovery.ts"),
      "public static judgeWholeMonitor(input: {",
      "\n  }\n",
    );

    // Kept for a problem criteria without a recovery condition of its own.
    expect(wholeMonitor).toContain(
      "!MonitorCriteriaInstance.hasRecoveryCondition(criteriaInstance.data)",
    );
    expect(wholeMonitor).toContain("recoveryCriteriaIds.length === 0");

    expect(criteriaPage).toContain(
      "**Recover only when a condition of its own is met** keeps the criteria in effect after its filters stop matching, until the filters under **Recover When** match.",
    );
    expect(criteriaPage).toContain(
      "so at 89% the monitor stays where it is. Its incidents and alerts still resolve when their own criteria stops matching.",
    );
  });

  it("skips a criteria outside its active hours, read on its time zone's clock", () => {
    const evaluator: string = readCommonSource(
      "Server/Utils/Monitor/MonitorCriteriaEvaluator.ts",
    );

    expect(evaluator).toContain(
      "if (!CriteriaActiveHours.isActive({ criteria: criteriaInstance.data })) {",
    );
    expect(evaluator).toContain('skipCause: "outside-active-hours",');
    expect(
      readCommonSource("Server/Utils/Monitor/CriteriaActiveHours.ts"),
    ).toContain("return WorkingHours.isWithin({");

    expect(criteriaPage).toContain(
      "Outside those hours the criteria is skipped as a disabled criteria is: it matches nothing, so what it opened resolves",
    );
  });

  it("brings a grouped monitor back only once the hosts behind its status meet the criteria that brings it back (#10061)", () => {
    const recovery: string = readCommonSource(
      "Server/Utils/Monitor/GroupedMonitorRecovery.ts",
    );

    // "Only brings it back": the default status, and nothing opened.
    const getRole: string = between(
      recovery,
      "public static getRole(input: {",
      "\n  }\n",
    );

    expect(getRole).toContain("criteria.isEnabled === false");
    expect(getRole).toContain(
      "return MonitorCriteriaInstance.opensRecords(criteria)",
    );
    expect(getRole).toContain(": GroupedCriteriaRole.Recovery;");

    /*
     * It waits for the series behind the status, not for every series, nor
     * for one its own criteria's recovery condition let go (#10355).
     */
    expect(recovery).toContain(
      "behind.has(fingerprint) &&\n          !recovery.metSeries.has(fingerprint) &&\n          // Its own criteria's recovery condition let it go already.\n          !input.recoveredSeries?.has(fingerprint)",
    );

    // The first match after it, and the status kept while one waits.
    expect(EVALUATOR).toContain(
      "await MonitorCriteriaEvaluator.applyGroupedRecoveryRule({",
    );
    expect(
      readCommonSource("Server/Utils/Monitor/MonitorResource.ts"),
    ).toContain("await MonitorResourceUtil.keepStatusForSeriesBehindIt({");

    // The status from the first match that stands among those that change it (#11238).
    expect(EVALUATOR).toContain(
      "statusMatch: getStatusMatch(input.matchedCriteria),",
    );

    expect(criteriaPage).toContain(
      "> Such a monitor still has one status, set by the first criteria that matches among those that change the status. A criteria that only brings it back to its **Default Monitor Status**, opening no incident or alert, waits for the hosts that met a criteria setting another status: it matches once each of them meets it, whatever the other hosts do. Until then the monitor keeps its status, even when no criteria that changes the status matches, while each host's incidents and alerts still resolve on their own.",
    );
  });
});

// ---- What a criteria holds ----------------------------------------------------------

describe("what a criteria holds", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const parts: string = section(criteriaPage, "## What a criteria holds");

  it("is a name and three sections, with Settings folding to a one-line summary, as the parts table lists them", () => {
    expect(CRITERIA_INSTANCE_FORM).toContain('title={"Criteria Name"}');
    expect(CRITERIA_INSTANCE_FORM).toContain(
      'data-criteria-section-title={isMetricOnly ? "Alert Rules" : "Filters"}',
    );
    expect(CRITERIA_INSTANCE_FORM).toContain(
      'data-criteria-section-title="Actions"',
    );
    expect(CRITERIA_INSTANCE_FORM).toContain('title="Settings"');
    // Condition and Actions stay open in a 2-part flow; Settings folds with its status badge.
    expect(CRITERIA_INSTANCE_FORM.split("<CollapsibleSection").length - 1).toBe(
      1,
    );
    expect(CRITERIA_INSTANCE_FORM.split("badge={").length - 1).toBe(1);
    expect(firstColumn(parts)).toEqual([
      "**Criteria Name**",
      "**Filters**",
      "**Actions**",
      "**Settings**",
    ]);
    expect(parts).toContain(
      "Open a criteria and it has a name and three sections, each of which folds to a one-line summary.",
    );
  });

  it("names the incidents and alerts a criteria opens in their root cause", () => {
    expect(EVALUATOR).toContain(
      "**Criteria Name**: ${criteriaInstance.data?.name}",
    );
    expect(parts).toContain(
      "| **Criteria Name** | The name in the criteria list, and in the root cause of every incident and alert the criteria opens.",
    );
  });

  it("names a new criteria after its filters, and the name follows them until you type one of your own", () => {
    const criteria: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    const filters: Array<CriteriaFilter> = [
      {
        checkOn: CheckOn.ResponseTime,
        filterType: FilterType.GreaterThan,
        value: 3000,
      },
    ];

    criteria.setFilters(filters);
    criteria.setName(CriteriaNameUtil.getNameForCriteria(criteria));

    const generated: string = criteria.data?.name || "";

    expect(generated).toContain(CheckOn.ResponseTime);
    expect(
      CriteriaNameUtil.isNameFromFilters({
        name: generated,
        filters: criteria.data?.filters,
        filterCondition: criteria.data?.filterCondition,
      }),
    ).toBe(true);

    const nextFilters: Array<CriteriaFilter> = [
      { ...(filters[0] as CriteriaFilter), value: 5000 },
    ];
    const followed: string = CriteriaNameUtil.getNameAfterFiltersChange({
      name: generated,
      previous: { filters: filters, filterCondition: FilterCondition.All },
      next: { filters: nextFilters, filterCondition: FilterCondition.All },
    });

    expect(followed).not.toBe(generated);
    expect(followed).toContain("5000");
    expect(
      CriteriaNameUtil.getNameAfterFiltersChange({
        name: "Checkout is slow",
        previous: { filters: filters, filterCondition: FilterCondition.All },
        next: { filters: nextFilters, filterCondition: FilterCondition.All },
      }),
    ).toBe("Checkout is slow");
    // Add Criteria names the criteria it adds.
    expect(CRITERIA_LIST_FORM).toContain(
      "newMonitorCriteria.setName(\n                CriteriaNameUtil.getNameForCriteria(newMonitorCriteria),",
    );
    expect(parts).toContain(
      "**Add Criteria** names a new criteria after its filters, and the name follows them until you type one of your own.",
    );
  });

  it("calls the filters Alert Rules on metric-backed monitors such as Kubernetes and Metrics", () => {
    expect(CRITERIA_INSTANCE_FORM).toContain(
      "const isMetricOnly: boolean = CriteriaFilterUtil.isMetricOnlyMonitorType(",
    );
    expect(CRITERIA_INSTANCE_FORM).toContain(
      'isMetricOnly ? "Alert Rules" : "Filters"',
    );
    expect(
      MonitorTypeHelper.isMetricBackedMonitor(MonitorType.Kubernetes),
    ).toBe(true);
    expect(MonitorTypeHelper.isMetricBackedMonitor(MonitorType.Metrics)).toBe(
      true,
    );
    expect(MonitorTypeHelper.isMetricBackedMonitor(MonitorType.Website)).toBe(
      false,
    );
    expect(parts).toContain(
      "| **Filters** | What the check must show, as one or more filters. Kubernetes and Metrics monitors call them **Alert Rules**. |",
    );
  });

  it("keeps the switch, the description, when it recovers and when it is judged and, on Incoming Request monitors only, grouping under Settings", () => {
    const settings: string = between(
      CRITERIA_INSTANCE_FORM,
      'title="Settings"',
      'title="Delete Criteria"',
    );

    expect(settings).toContain('title="Enable this criteria"');
    expect(settings).toContain('title={"Description"}');
    // Its recovery condition and its active hours (#10355), off until needed.
    expect(settings).toContain("<CriteriaRecoveryAndActiveHours");
    expect(settings).toContain(
      'props.monitorType === MonitorType.IncomingRequest && (\n            <div className="mt-6 border-t border-gray-100 pt-4">\n              <Toggle\n                value={showIncidentGrouping}\n                title="Group incidents and alerts by a payload field"',
    );

    const recoveryAndActiveHours: string = readDashboardSource(
      "Components/Form/Monitor/CriteriaRecoveryAndActiveHours.tsx",
    );

    expect(recoveryAndActiveHours).toContain(
      'export const RECOVERY_TOGGLE_TITLE: string = translationKey(\n  "Recover only when a condition of its own is met",\n);',
    );
    expect(recoveryAndActiveHours).toContain(
      'export const ACTIVE_HOURS_TOGGLE_TITLE: string = translationKey(\n  "Judge this criteria only on certain days and times",\n);',
    );
    expect(recoveryAndActiveHours).toContain(
      "value={hasRecoveryCondition}\n          title={RECOVERY_TOGGLE_TITLE}",
    );
    expect(recoveryAndActiveHours).toContain(
      "value={hasActiveHours}\n          title={ACTIVE_HOURS_TOGGLE_TITLE}",
    );

    expect(parts).toContain(
      "| **Settings** | **Enable this criteria**, an optional **Description**, when it recovers and when it is judged and, on Incoming Request monitors, **Group incidents and alerts by a payload field**. |",
    );
    expect(criteriaPage).toContain(
      "**Recover only when a condition of its own is met** and **Judge this criteria only on certain days and times** are off for a new criteria.",
    );
  });
});

describe("a criteria's filters", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const filters: string = section(criteriaPage, "### Filters");

  it("read one thing from the check and compare it: Filter Type, Filter Condition and Value", () => {
    expect(CRITERIA_FILTER_FORM).toContain(
      '<FieldLabelElement title="Filter Type" />',
    );
    expect(CRITERIA_FILTER_FORM).toContain(
      'title={isMetricOnly ? "Condition" : "Filter Condition"}',
    );
    expect(CRITERIA_FILTER_FORM).toContain(
      'title={isMetricOnly ? "Threshold" : "Value"}',
    );
    expect(CheckOn.ResponseStatusCode).toBe("Response Status Code");
    expect(FilterType.GreaterThan).toBe("Greater Than");
    expect(filters).toContain(
      `A filter reads one thing from the check and compares it: a **Filter Type** (what to read, such as **${CheckOn.ResponseStatusCode}**), a **Filter Condition** (how to compare, such as **${FilterType.GreaterThan}**) and a **Value**.`,
    );
  });

  it("ask for a Condition and a Threshold on the monitors that compare metrics", () => {
    for (const monitorType of [MonitorType.Kubernetes, MonitorType.Metrics]) {
      expect({
        monitorType,
        metricOnly: CriteriaFilterUiUtil.isMetricOnlyMonitorType(monitorType),
      }).toEqual({ monitorType, metricOnly: true });
    }

    expect(
      CriteriaFilterUiUtil.isMetricOnlyMonitorType(MonitorType.Website),
    ).toBe(false);
    expect(filters).toContain(
      "Monitors that compare metrics, such as Kubernetes and Metrics monitors, ask for a **Condition** and a **Threshold** instead.",
    );
  });

  it("show Match Condition from two filters on, All or Any, and a new criteria starts on All", () => {
    const one: Array<CriteriaFilter> = [
      {
        checkOn: CheckOn.IsOnline,
        filterType: FilterType.True,
        value: undefined,
      },
    ];

    expect(isFilterConditionNeeded(one)).toBe(false);
    expect(isFilterConditionNeeded([...one, ...one])).toBe(true);
    expect(compact(CRITERIA_INSTANCE_FORM)).toContain(
      compact(
        "{isFilterConditionNeeded(monitorCriteriaInstance?.data?.filters) && (",
      ),
    );
    expect(CRITERIA_INSTANCE_FORM).toContain('title="Match Condition"');
    expect(new MonitorCriteriaInstance().data?.filterCondition).toBe(
      FilterCondition.All,
    );
    expect(filters).toContain(
      `With two filters or more, **Match Condition** appears below them: **${FilterCondition.All}** means every filter must match, **${FilterCondition.Any}** means one is enough. A new criteria starts on **${FilterCondition.All}**.`,
    );
  });

  it("offer a window on the checks every check measures, starting on the last 5 minutes with All Values", () => {
    for (const checkOn of [
      CheckOn.IsOnline,
      CheckOn.ResponseStatusCode,
      CheckOn.ResponseTime,
    ]) {
      expect({
        checkOn,
        offered: CriteriaFilterUtil.isEvaluateOverTimeFilter(
          checkOn,
          MonitorType.Website,
        ),
      }).toEqual({ checkOn, offered: true });
    }

    const ticked: CriteriaFilter = CriteriaFilterUiUtil.setEvaluateOverTime({
      criteriaFilter: {
        checkOn: CheckOn.ResponseTime,
        filterType: FilterType.GreaterThan,
        value: 3000,
      },
      evaluateOverTime: true,
    });

    expect(ticked.evaluateOverTimeOptions?.timeValueInMinutes).toBe(5);
    expect(ticked.evaluateOverTimeOptions?.evaluateOverTimeType).toBe(
      EvaluateOverTimeType.AllValues,
    );
    expect(EvaluateOverTimeType.AllValues).toBe("All Values");
    expect(CRITERIA_FILTER_FORM).toContain(
      'title={"Evaluate this criteria over a period of time"}',
    );
    expect(filters).toContain(
      `Filters that measure every check, such as **${CheckOn.IsOnline}**, **${CheckOn.ResponseStatusCode}** and **${CheckOn.ResponseTime}**, offer **Evaluate this criteria over a period of time**.`,
    );
    expect(filters).toContain(
      `It judges a window of recent checks instead of the latest one, and starts on the last ${ticked.evaluateOverTimeOptions?.timeValueInMinutes} minutes with **${EvaluateOverTimeType.AllValues}**, which matches only once every check in the window did.`,
    );
  });
});

describe("a criteria's actions", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const actions: string = section(criteriaPage, "### Actions");

  it("are three switches, each naming what it sets up, in the order the form draws them", () => {
    const switches: Array<string> = [
      "When filters match, change monitor status.",
      "When filters match, create an alert.",
      "When filters match, declare an incident.",
    ];
    const positions: Array<number> = switches.map((title: string): number => {
      return CRITERIA_INSTANCE_FORM.indexOf(`title="${title}"`);
    });

    expect(
      positions.every((at: number): boolean => {
        return at > 0;
      }),
    ).toBe(true);
    expect(
      [...positions].sort((a: number, b: number): number => {
        return a - b;
      }),
    ).toEqual(positions);
    expect(firstColumn(actions)).toEqual(
      switches.map((title: string): string => {
        return `**${title}**`;
      }),
    );

    /*
     * Create Alert and Create Incident head their sections, and Change
     * monitor status to is the status the switch above it asks for: none
     * says "(Optional)", as the docs name them.
     */
    const formOnOneLine: string = CRITERIA_INSTANCE_FORM.replace(/\s+/g, " ");

    for (const label of [
      'title="Change monitor status to" description="What would you like the monitor status to be when the criteria have been met?" hideOptionalLabel={true} />',
      '<FieldLabelElement title="Create Alert" hideOptionalLabel={true} />',
      '<FieldLabelElement title="Create Incident" hideOptionalLabel={true} />',
    ]) {
      expect(formOnOneLine).toContain(label);
    }

    expect(actions).toContain(
      "| **When filters match, change monitor status.** | Moves the monitor to the status picked in **Change monitor status to**. |",
    );
  });

  it("tell the team with an alert and show an incident on status pages", () => {
    expect(CRITERIA_INSTANCE_FORM).toContain(
      'tooltip="When you create an alert, it is used to notify the team but is not shown on the status page."',
    );
    expect(CRITERIA_INSTANCE_FORM).toContain(
      'tooltip="When you declare an incident, it is used to notify the team and is shown on the status page as well."',
    );
    expect(actions).toContain(
      "| **When filters match, create an alert.** | Creates the alerts set up under **Create Alert**. An alert tells your team and never shows on a status page. |",
    );
    expect(actions).toContain(
      "| **When filters match, declare an incident.** | Declares the incidents set up under **Create Incident**. Your status pages can show them. |",
    );
  });

  it("ask an incident for a title and a Severity, with the rest folded away, and page through On-Call", () => {
    for (const label of [
      'title="Incident Title"',
      '<FieldLabelElement title="Severity" required={true} />',
      'title="Description"',
      'title="On-Call"',
      'title="On-Call Policies"',
      'title="Ownership & Labels"',
      'title="Owners"',
      'title="Labels"',
    ]) {
      expect({ label, drawn: CRITERIA_INCIDENT_FORM.includes(label) }).toEqual({
        label,
        drawn: true,
      });
    }

    expect(actions).toContain(
      "An incident or an alert asks for a title, a **Severity** and, folded away, a description, owners, labels and on-call policies.",
    );
    expect(actions).toContain(
      "To page someone when the criteria matches, pick a policy under **On-Call**: see [On-Call Policies](/docs/on-call/policies).",
    );
  });
});

describe("a criteria's settings", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const settings: string = section(criteriaPage, "### Settings");

  it("start every new criteria enabled; a disabled one is skipped and says so in its header", () => {
    expect(new MonitorCriteriaInstance().data?.isEnabled).toBe(true);
    expect(EVALUATOR).toContain(
      "if (criteriaInstance.data?.isEnabled === false) {",
    );
    expect(EVALUATOR).toContain(
      '"This criterion is disabled, so it was not evaluated."',
    );
    expect(CRITERIA_INSTANCE_FORM).toContain(
      'description="When disabled, this criteria will not be evaluated. It will not change the monitor status, create incidents, or trigger alerts."',
    );
    expect(
      between(CRITERIA_LIST_FORM, "{isCriteriaDisabled && (", ")}"),
    ).toContain('"Disabled"');
    expect(settings).toContain(
      "**Enable this criteria** is on for every new criteria. Turn it off to keep a criteria without using it: it is skipped on every check, changes no status, opens nothing, and its header shows **Disabled**.",
    );
  });

  it("open one incident per value found in an incoming request when grouping is on", () => {
    expect(CRITERIA_INSTANCE_FORM).toContain(
      "Open a separate incident and alert for each value of a field in the request body, so one webhook can keep several open.",
    );
    expect(settings).toContain(
      "**Group incidents and alerts by a payload field** opens one incident per value found in an incoming request, so one webhook address can keep several incidents open.",
    );
  });
});

// ---- When incidents and alerts open and close -----------------------------------------

describe("when a criteria's incidents and alerts open and close", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const lifecycle: string = section(
    criteriaPage,
    "## When incidents and alerts open and close",
  );

  it("opens one at a time per criteria, per host or value when grouped", () => {
    /*
     * A criteria's open incidents, kept by their series and looked up for
     * each series the criteria matched (#10108): another criteria's, or
     * another series', never stops one opening.
     */
    expect(MONITOR_INCIDENT).toContain(
      "if ((incident.createdCriteriaId || undefined) !== criteriaId) {",
    );
    expect(MONITOR_INCIDENT).toContain(
      "const seriesKey: string | undefined =\n        incident.seriesFingerprint || undefined;",
    );
    expect(MONITOR_INCIDENT).toContain(
      "openIncidentsBySeries.get(seriesFingerprint)",
    );
    expect(MONITOR_INCIDENT).toContain(
      '"Skipped creating a new incident because an active incident exists for this criteria."',
    );
    expect(MONITOR_ALERT).toContain(
      "(alert.createdCriteriaId || undefined) ===",
    );
    expect(MONITOR_ALERT).toContain(
      "openAlertsBySeries.get(seriesFingerprint)",
    );
    expect(MONITOR_ALERT).toContain(
      '"Skipped creating a new alert because an active alert exists for this criteria."',
    );
    expect(lifecycle).toContain(
      "- **One at a time.** While an incident a criteria declared is still open, the same criteria matching again declares no other. Alerts work the same way. A monitor that groups by host or by payload field keeps one open per host or value",
    );
  });

  it("opens one per email on an Incoming Email criteria that says so", () => {
    const everyEmail: MonitorCriteriaInstance = new MonitorCriteriaInstance();

    everyEmail.data!.openForEveryEmail = true;

    expect(
      MonitorCriteriaInstance.isOpenForEveryEmail({
        monitorType: MonitorType.IncomingEmail,
        criteriaInstance: everyEmail,
      }),
    ).toBe(true);
    expect(
      MonitorCriteriaInstance.isOpenForEveryEmail({
        monitorType: MonitorType.IncomingRequest,
        criteriaInstance: everyEmail,
      }),
    ).toBe(false);
    expect(CRITERIA_INSTANCE_FORM).toContain(
      '? "Open a new incident for every email"',
    );
    expect(lifecycle).toContain(
      "and an Incoming Email criteria with **Open a new incident for every email** opens one per email.",
    );
  });

  it("resolves on a later check that another criteria, or none, decides, where the criteria auto-resolves", () => {
    const close: string = between(
      MONITOR_INCIDENT,
      "private static shouldCloseIncident(input: {",
      "\n  }\n}",
    );

    expect(close).toContain(
      "input.openIncident.createdCriteriaId?.toString() ===\n      input.criteriaInstance?.data?.id?.toString()",
    );
    expect(close).toContain("// same incident active. So, do not close.");
    expect(close).toContain(
      "return MonitorIncident.isAutoResolveConfiguredForIncident({",
    );
    expect(MonitorMoreFieldsTitles.autoResolveIncident).toBe(
      "Auto Resolve Incident",
    );
    expect(MonitorMoreFieldsTitles.autoResolveAlert).toBe("Auto Resolve Alert");
    expect(
      between(
        CRITERIA_INCIDENT_FORM,
        "title={MORE_FIELDS_SECTION_TITLE}",
        "</FoldedSection>",
      ),
    ).toContain('title="Auto Resolve Incident"');
    expect(CRITERIA_ALERT_FORM).toContain("title={MORE_FIELDS_SECTION_TITLE}");
    expect(lifecycle).toContain(
      `- **Closing.** On a later check where another criteria matches, or none, an incident whose criteria has **${MonitorMoreFieldsTitles.autoResolveIncident}** on is resolved, and so is an alert with **${MonitorMoreFieldsTitles.autoResolveAlert}**. Both sit under **${MORE_FIELDS_SECTION_TITLE}** in the incident or alert`,
    );
  });

  it("gives the criteria a new monitor starts with auto-resolving incidents and alerts", () => {
    const offline: MonitorCriteriaInstance | undefined = defaultCriteria(
      MonitorType.Ping,
    )[0];

    expect(offline?.data?.incidents.length).toBeGreaterThan(0);
    expect(offline?.data?.alerts.length).toBeGreaterThan(0);

    for (const incident of offline?.data?.incidents || []) {
      expect(incident.autoResolveIncident).toBe(true);
    }

    for (const alert of offline?.data?.alerts || []) {
      expect(alert.autoResolveAlert).toBe(true);
    }

    expect(lifecycle).toContain(
      "and the criteria a new monitor starts with have them on.",
    );
  });

  it("resolves an incident whose criteria is deleted as the change is saved, and leaves one stranded earlier for someone to resolve", () => {
    // The auto-resolve rules are read from the criteria the monitor has now.
    expect(MONITOR_RESOURCE).toContain(
      'for (const criteriaInstance of criteriaInstances) {\n        criteriaInstanceMap[criteriaInstance.data?.id || ""] = criteriaInstance;',
    );
    expect(MONITOR_INCIDENT).toContain(
      "if (!autoResolveTemplates || autoResolveTemplates.length === 0) {\n      return false;\n    }",
    );
    /*
     * So no check resolves it once its criteria is gone: the write that
     * takes the criteria away resolves it instead (#11453) - an edit, a
     * template's sync, the API and Terraform alike, one place for all.
     */
    expect(MONITOR_SERVICE).toContain(
      "if (criteriaChange && updatedItemIds.length > 0) {\n      await this.resolveWhatTheWriteTookOff({",
    );
    /*
     * And so does one that keeps the criteria but takes the incident out of
     * it (#11540): what it opened is resolved by the same write.
     */
    expect(MONITOR_CRITERIA_REPLACED).toContain(
      "MonitorAutoResolveTemplates.ofTemplatesRemoved({",
    );
    expect(criteriaPage).toContain(
      "Deleting an incident's criteria, or syncing a template that no longer has it, resolves the incident when it was set to resolve on its own, and so does taking the incident out of a criteria you keep, through the API, Terraform or a template's sync. One left open by such a change in an earlier version of OneUptime, or set to be resolved by hand, you resolve yourself.",
    );
    expect(criteriaPage).toContain(
      "An open incident or alert whose criteria you deleted is resolved as you save, when it was set to resolve on its own",
    );
    expect(criteriaPage).not.toContain(
      "An incident from a criteria you have since deleted is not resolved by the monitor",
    );
  });

  it("changes a monitor several probes check only when its probes agree", () => {
    expect(MONITOR_RESOURCE).toContain(
      "MonitorTypeHelper.isProbableMonitor(monitor.monitorType) &&",
    );
    expect(MONITOR_RESOURCE).toContain("Probe agreement not reached:");
    expect(MONITOR_RESOURCE).toContain(
      "if (!probeAgreementResult.hasAgreement) {",
    );
    expect(lifecycle).toContain(
      "- **Several probes.** A monitor checked by more than one probe changes only when its probes agree.",
    );
  });

  it("holds back new incidents and alerts while a parent monitor is in a suppressing status, by default any offline one", () => {
    const parent: (
      isOffline: boolean,
      statusId: string,
    ) => ParentMonitorStatusRef = (
      isOffline: boolean,
      statusId: string,
    ): ParentMonitorStatusRef => {
      return {
        monitorId: "router",
        monitorName: "Router",
        statusId: statusId,
        statusName: isOffline ? "Offline" : "Degraded",
        isOfflineState: isOffline,
      };
    };

    expect(
      MonitorDependencyRule.getSuppressingParents({
        parents: [parent(true, "offline")],
        configuredSuppressionStatusIds: new Set<string>(),
      }),
    ).toHaveLength(1);
    expect(
      MonitorDependencyRule.getSuppressingParents({
        parents: [parent(false, "degraded")],
        configuredSuppressionStatusIds: new Set<string>(),
      }),
    ).toHaveLength(0);
    expect(
      MonitorDependencyRule.getSuppressingParents({
        parents: [parent(false, "degraded")],
        configuredSuppressionStatusIds: new Set<string>(["degraded"]),
      }),
    ).toHaveLength(1);
    expect(DEPENDENCIES_PAGE).toContain('title: "Depends On Monitors",');
    expect(DEPENDENCIES_PAGE).toContain(
      'title: "Suppress When Parent Status Is",',
    );
    expect(MONITOR_MENU).toContain('title: "Dependencies",');
    // Only creation is held back: the status and the resolve path go on.
    expect(MONITOR_INCIDENT).toContain(
      "This monitor's status still updates normally; open incidents still auto-resolve.",
    );
    expect(lifecycle).toContain(
      "- **A parent monitor that is down.** On a monitor's **Configuration → Dependencies** page, **Depends On Monitors** names the monitors it relies on. While one of them is in a status listed in **Suppress When Parent Status Is** (any offline status, when that is left empty), the monitor opens no incidents or alerts. Its status still changes, and what is open still resolves.",
    );
  });

  it("does not check a monitor while a maintenance event it is on is in progress", () => {
    /*
     * The probes' claim hands out only the monitor probes its one rule
     * (MonitorProbeService.getProbeableSql) says may be probed, and the
     * maintenance pause flag is in it: the rows its one statement takes
     * (#10819) are its claimable rows, read from the due rows under that
     * rule.
     */
    expect(MONITOR_PROBE_SERVICE).toContain("WITH ${Service.getClaimableSql({");
    expect(MONITOR_PROBE_SERVICE).toContain('FROM "claimable" c');
    expect(claimDueRowsSource(MONITOR_PROBE_SERVICE)).toContain(
      'AND ${Service.getProbeableSql("$4")}',
    );
    expect(MONITOR_PROBE_SERVICE).toContain(
      '`m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false`,',
    );
    expect(MONITOR_RESOURCE).toContain(
      "if (monitor.disableActiveMonitoringBecauseOfScheduledMaintenanceEvent) {",
    );
    expect(lifecycle).toContain(
      "- **Scheduled maintenance.** A monitor on a maintenance event that is in progress is not checked, so its criteria do not run.",
    );
  });

  it("shows how a check was judged on the Monitor Summary card, a skipped incident included", () => {
    expect(SUMMARY_CARD).toContain('title="Monitor Summary"');
    expect(SUMMARY_CARD).toContain("evaluationSummary");
    expect(MONITOR_INCIDENT).toContain('type: "incident-skipped",');
    expect(lifecycle).toContain(
      "To see how a check was judged, open the monitor's **Overview**: the **Monitor Summary** card shows which criteria matched and what each one did, including an incident it skipped because one was already open.",
    );
  });
});

// ---- What an incident or alert keeps of the check -------------------------------------------

describe("what an incident or alert keeps of the check", () => {
  const kept: string = section(
    english(CRITERIA_AND_STATUSES),
    "## What an incident or alert keeps of the check",
  );
  const REDACTED: string = MonitorEvidenceRedaction.REDACTED;

  it("is kept on the incident or the alert itself, which only OneUptime writes: one opened by hand has none", () => {
    for (const model of [new Incident(), new Alert()]) {
      const access: ColumnAccessControl | null =
        model.getColumnAccessControlFor("evaluationDetails");

      expect(access?.create).toEqual([]);
      expect(access?.update).toEqual([]);
      expect((access?.read || []).length).toBeGreaterThan(0);
    }

    // The monitor's incident and alert creators write it, from the check.
    expect(MONITOR_INCIDENT).toContain("evaluationDetails");
    expect(MONITOR_ALERT).toContain("evaluationDetails");
    expect(kept).toContain(
      "An incident or an alert a monitor opens keeps the check that opened it, so you can see why long after the monitor's own logs are gone.",
    );
    expect(kept).toContain(
      "An incident or alert opened by hand, or before evaluation details were kept, has none.",
    );
  });

  it("shows Evaluation details under the root cause: the criteria and what each filter that matched found, the rest and the check itself behind Show details", () => {
    expect(EVALUATION_DETAILS_HEADING).toBe("Evaluation details");
    expect(SHOW_EVALUATION_DETAILS).toBe("Show details");
    expect([
      EVALUATION_FACT_LABELS.request,
      EVALUATION_FACT_LABELS.checked,
      EVALUATION_FACT_LABELS.probe,
      EVALUATION_FACT_LABELS.statusCode,
      EVALUATION_FACT_LABELS.responseTime,
    ]).toEqual(["Request", "Checked", "Probe", "Status code", "Response time"]);

    const matched: MonitorEvaluationFilterDetails = {
      checkOn: CheckOn.ResponseStatusCode,
      filterType: FilterType.GreaterThan,
      value: 499,
      met: true,
      message: "Response Status Code was 503, above the 499 threshold.",
      actual: "503",
    };
    const notMatched: MonitorEvaluationFilterDetails = {
      checkOn: CheckOn.ResponseTime,
      filterType: FilterType.GreaterThan,
      value: 5000,
      met: false,
      message: "Response Time (in ms) was 120 ms.",
    };

    // Folded: the filters that matched. Show details adds the others.
    expect(getShownFilters([notMatched, matched], false)).toEqual([matched]);
    expect(getShownFilters([notMatched, matched], true)).toEqual([
      matched,
      notMatched,
    ]);

    // The check itself - the request, when, the probe, what came back - opens with them.
    expect(EVALUATION_DETAILS_SECTION).toContain(
      "<CheckFacts details={details} isOpen={isShowingDetails} />",
    );
    expect(
      hasDetailsToShow({
        version: MonitorEvaluationDetailsVersion,
        monitorType: MonitorType.API,
        evaluatedAt: new Date("2026-11-08T10:04:12.000Z"),
        filterCondition: FilterCondition.All,
        filters: [matched],
        request: { method: "GET", url: "https://api.example.com/health" },
        response: { statusCode: 503, responseTimeInMs: 1234 },
      }),
    ).toBe(true);

    // Under the root cause of the What happened card, on both pages.
    const rootCause: number = WHAT_HAPPENED_CARD.indexOf(
      'translator.translateText("Root cause")',
    );

    expect(rootCause).toBeGreaterThan(0);
    expect(
      WHAT_HAPPENED_CARD.indexOf("<EventEvaluationDetails"),
    ).toBeGreaterThan(rootCause);

    for (const page of [INCIDENT_VIEW_PAGE, ALERT_VIEW_PAGE]) {
      expect(page).toContain("evaluationDetails: true,");
      expect(page).toContain("evaluationDetails={");
    }

    expect(kept).toContain(
      "Under its root cause, **Evaluation details** names the criteria that matched and, for each filter that matched, what the check found. **Show details** adds the rest of the evidence, the filters that did not match, and the check itself: the request, when it ran, from which probe and what came back. What a filter found can be:",
    );
  });

  it("names where a Response Body filter matched, with a short excerpt around the match, marked, never the whole body", () => {
    const body: string = JSON.stringify({
      padding: "x".repeat(5000),
      checks: [
        { name: "database", status: "ok" },
        { name: "cache", status: "down: connection refused" },
      ],
    });
    const response: ResponseText = ResponseExcerpt.readText(
      body,
    ) as ResponseText;
    const found: MatchExcerptResult = ResponseExcerpt.aroundMatch({
      response: response,
      needle: "down",
    }) as MatchExcerptResult;
    const excerpt: MonitorEvaluationExcerpt =
      found.excerpt as MonitorEvaluationExcerpt;
    const excerptText: string = `${excerpt.before}${excerpt.match}${excerpt.after}`;

    expect(found.path).toBe("checks[1].status");
    expect(excerpt.match).toBe("down");
    expect(excerpt.isCutAtStart).toBe(true);
    expect(excerptText.length).toBeLessThan(body.length / 4);

    // The section names the place and marks the match.
    expect(FILTER_FACT_LABELS.field).toBe("Found at");
    expect(FILTER_FACT_LABELS.excerpt).toBe("Excerpt");
    expect(EVALUATION_DETAILS_SECTION).toContain(
      'data-testid="evaluation-excerpt-match"',
    );

    expect(CheckOn.ResponseBody).toBe("Response Body");
    expect(CheckOn.ResponseHeaderValue).toBe("Response Header Value");
    expect(kept).toContain(
      "- **The field.** Where a **Response Body** filter matched in a JSON body, such as `checks[1].status`, or the header a **Response Header Value** filter matched.",
    );
    expect(kept).toContain(
      "- **An excerpt.** A short piece of the response around the match, with the match marked: never the whole body.",
    );
  });

  it("lists what each value a JavaScript Expression reads held when it ran", () => {
    const values: Array<MonitorEvaluationFieldValue> =
      JavaScriptExpressionValues.readReferences({
        expression: "{{responseBody.status}} === 'down'",
        storageMap: { responseBody: { status: "down" } },
      }).values;

    // The section writes each one as "path = value".
    expect(EVALUATION_DETAILS_SECTION).toContain('{" = "}');
    expect(
      values.map((value: MonitorEvaluationFieldValue): string => {
        return `${value.path} = ${value.value}`;
      }),
    ).toEqual(['responseBody.status = "down"']);
    expect(FILTER_FACT_LABELS.values).toBe("Values");

    expect(CheckOn.JavaScriptExpression).toBe("JavaScript Expression");
    expect(kept).toContain(
      '- **The values.** What each value a **JavaScript Expression** reads held when it ran, such as `responseBody.status = "down"`.',
    );
  });

  it("masks secrets and personal data first: by a header's or a field's name, and text shaped like one", () => {
    expect(
      MonitorEvidenceRedaction.redactHeaders({
        Authorization: "Bearer 8f2b1c9d0e7a",
        Cookie: "sid=42",
        "Set-Cookie": "sid=42; HttpOnly",
        "Content-Type": "application/json",
      }),
    ).toEqual({
      Authorization: REDACTED,
      Cookie: REDACTED,
      "Set-Cookie": REDACTED,
      "Content-Type": "application/json",
    });

    // Values no text rule would catch: the names alone mask them.
    expect(
      MonitorEvidenceRedaction.redactJson({
        password: "hunter2",
        token: "t-1",
        api_key: "k-1",
        session: "s-1",
        email: "ana.lopez",
        status: "down",
      }),
    ).toEqual({
      password: REDACTED,
      token: REDACTED,
      api_key: REDACTED,
      session: REDACTED,
      email: REDACTED,
      status: "down",
    });

    const jwt: string =
      "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U";

    for (const secret of [
      "Bearer 8f2b1c9d0e7a5b3c",
      jwt,
      "4111111111111111",
      "ana@example.com",
    ]) {
      const text: string = MonitorEvidenceRedaction.redactText(
        `checkout failed for ${secret} at step 2`,
      );

      expect({ secret, kept: text.includes(secret) }).toEqual({
        secret,
        kept: false,
      });
    }

    // Ids and times are the evidence, and stay.
    expect(
      MonitorEvidenceRedaction.redactText("order 1700000000000 failed"),
    ).toBe("order 1700000000000 failed");

    expect(kept).toContain(
      "Secrets and personal data are masked before anything is kept: headers such as `Authorization`, `Cookie` and `Set-Cookie`, fields whose names say `password`, `token`, `key`, `session` or `email`, and text that looks like a bearer token, a JWT, a card number or an email address.",
    );
  });

  it("masks the monitor's Monitoring Logs, and a value a root cause quotes, the same way", () => {
    // The monitor's logs: each check, by the name and the text rules.
    expect(MONITOR_MENU).toContain('title: "Monitoring Logs"');
    expect(MONITOR_LOG_UTIL).toContain(
      "const logBody: JSONObject = MonitorRecordEvidence.redactCheck({",
    );

    const logged: JSONObject = MonitorRecordEvidence.redactCheck({
      check: {
        responseCode: 500,
        responseHeaders: { authorization: "Basic YWxhZGRpbjpvcGVu" },
        responseBody: { status: "down", email: "ana.lopez" },
        failureCause: "checkout failed for ana@example.com",
      },
      keepResponseContent: true,
    });

    expect(logged).toEqual({
      responseCode: 500,
      responseHeaders: { authorization: REDACTED },
      responseBody: { status: "down", email: REDACTED },
      failureCause: `checkout failed for ${REDACTED}`,
    });

    // A root cause's quote of a value the check carried.
    expect(
      MonitorQuotedValue.quote(
        "checkout failed for ana@example.com\nretry with password=hunter2",
      ),
    ).toBe(`checkout failed for ${REDACTED} retry with password=${REDACTED}`);

    expect(kept).toContain(
      "The monitor's **Monitoring Logs**, and any value a root cause quotes, are masked the same way.",
    );
  });

  it("keeps the URL as the monitor was set up: a secret's name, never its value, and no secret query value", () => {
    expect(
      MonitorEvidenceRedaction.redactUrl(
        "https://api.example.com/v1/{{monitorSecrets.TENANT}}/health?api_key=abc123&page=2",
      ),
    ).toBe(
      `https://api.example.com/v1/{{monitorSecrets.TENANT}}/health?api_key=${REDACTED}&page=2`,
    );

    // The details read the step as configured, not what the probe was handed.
    expect(EVALUATION_DETAILS_BUILDER).toContain(
      "MonitorRecordEvidence.getStepDestination(input.monitorStep)",
    );
    expect(kept).toContain(
      "The request's URL is the one the monitor was set up with, so `{{monitorSecrets.NAME}}` stays a name, and a secret query value is masked.",
    );
  });

  it("keeps no part of the response for a Website or API monitor set not to, on its Advanced → Settings page; an Incoming Request monitor has the same switch for requests", () => {
    expect(RESPONSE_CONTENT_MONITOR_TYPES).toEqual([
      MonitorType.Website,
      MonitorType.API,
      MonitorType.IncomingRequest,
    ]);
    expect(RESPONSE_CONTENT_SWITCH_COPY.cardTitle).toBe("Response content");
    expect(RESPONSE_CONTENT_SWITCH_COPY.switchTitle).toBe(
      "Keep response content",
    );
    expect(RESPONSE_CONTENT_SWITCH_COPY.offDescription).toBe(
      "Monitoring logs, incidents and alerts keep no part of the response: only which filters matched, the status code and the response time.",
    );
    expect(REQUEST_CONTENT_SWITCH_COPY.cardTitle).toBe("Request content");
    expect(REQUEST_CONTENT_SWITCH_COPY.switchTitle).toBe(
      "Keep request content",
    );

    // On to start: a monitor keeps its response content until it is told not to.
    expect(
      new Monitor().getTableColumnMetadata(RESPONSE_CONTENT_SWITCH_COLUMN)
        .defaultValue,
    ).toBe(true);

    // The card is on the monitor's Settings page, in its menu's Advanced section.
    expect(MONITOR_SETTINGS_PAGE).toContain("<ResponseContentCard");
    expect(between(MONITOR_MENU, "const advancedItems", "];")).toContain(
      'title: "Settings"',
    );
    expect(compact(MONITOR_MENU)).toContain(
      compact('title: "Advanced", items: advancedItems,'),
    );

    // What it changes is what a record keeps when it is opened.
    expect(MONITOR_INCIDENT).toContain(
      "keepResponseContent: MonitorRecordEvidence.keepsResponseContent(",
    );
    expect(MONITOR_ALERT).toContain(
      "keepResponseContent: MonitorRecordEvidence.keepsResponseContent(",
    );

    // And what the monitor's logs keep of each check it runs: off, no body and no headers.
    expect(MONITOR_LOG_UTIL).toContain(
      "keepResponseContent: data.keepResponseContent,",
    );
    expect(compact(MONITOR_RESOURCE)).toContain(
      compact(
        "keepResponseContent: MonitorRecordEvidence.keepsResponseContent(monitor),",
      ),
    );
    expect(
      MonitorRecordEvidence.redactCheck({
        check: {
          responseCode: 503,
          responseTimeInMs: 840,
          responseHeaders: { "content-type": "application/json" },
          responseBody: '{"status":"down"}',
        },
        keepResponseContent: false,
      }),
    ).toEqual({
      responseCode: 503,
      responseTimeInMs: 840,
      isResponseContentOmitted: true,
    });

    expect(kept).toContain(
      "> When a Website or API monitor's responses are sensitive in themselves, turn off **Keep response content** in the **Response content** card on its **Advanced → Settings** page. Its monitoring logs, incidents and alerts then keep which filters matched, the status code and the response time, and no part of the response. An Incoming Request monitor has the same switch for the requests it receives: **Keep request content**, in the **Request content** card. The switch applies to the checks that run, and the incidents and alerts that open, after you change it.",
    );
  });

  it("is named on the incident's and the alert's Overview, which link here", () => {
    const link: string =
      "See [What an incident or alert keeps of the check](/docs/monitor/criteria-and-statuses#what-an-incident-or-alert-keeps-of-the-check).";

    expect(english("incidents/index")).toContain(
      `When a monitor declared the incident, **Evaluation details** under its root cause names the filters that matched and what each found, and **Show details** adds an excerpt of the response and the check itself. ${link}`,
    );
    expect(english("alerts/index")).toContain(
      `When a monitor created the alert, **Evaluation details** under its root cause names the filters that matched and what each found, and **Show details** adds an excerpt of the response and the check itself. ${link}`,
    );
  });
});

// ---- Changing a monitor's criteria ---------------------------------------------------------

describe("changing a monitor's criteria", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const steps: string = section(criteriaPage, "## Change a monitor's criteria");

  it("starts from the Criteria page, under the monitor's Configuration section, which starts folded", () => {
    const configuration: string = between(
      MONITOR_MENU,
      "const configurationItems: SideMenuItemProps[] = [];",
      "const advancedItems",
    );

    expect(configuration).toContain('title: "Criteria",');
    expect(configuration).toContain('title: "Dependencies",');
    expect(MONITOR_MENU).toContain('title: "Configuration",');
    expect(startsCollapsed(MONITOR_MENU, "Configuration")).toBe(true);
    expect(startsCollapsed(MONITOR_MENU, "Overview")).toBe(false);
    expect(steps).toContain(
      "Go to **Monitors** and open the monitor. Expand **Configuration** in its side menu and click **Criteria**. The **Criteria** card shows each criteria, what it checks and what it does.",
    );
  });

  it("edits on the Criteria card, every criteria open", () => {
    expect(CRITERIA_PAGE).toContain('title: "Criteria",');
    expect(CRITERIA_PAGE).toContain('editButtonText="Edit Criteria"');
    // Only Create Monitor folds a new monitor's criteria to their headers.
    expect(CRITERIA_PAGE).not.toContain("foldDefaultCriteria");
    expect(readDashboardSource("Pages/Monitor/Create.tsx")).toContain(
      "foldDefaultCriteria={true}",
    );
    expect(CRITERIA_LIST_FORM).toContain(
      "if (!props.foldDefaultCriteria) {\n      return false;\n    }",
    );
    expect(steps).toContain("### Click Edit Criteria");
    expect(steps).toContain("The editor shows every criteria open.");
  });

  it("folds a criteria to its header: name, filter count and what it does", () => {
    const header: string = between(
      CRITERIA_LIST_FORM,
      "const parts: Array<string> = [",
      "return parts",
    );

    expect(header).toContain("getCriteriaFilterCountText({");
    expect(header).toContain('translator.translateText("status change")');
    expect(CRITERIA_LIST_FORM).toContain("aria-expanded={!isCollapsed}");
    expect(steps).toContain(
      "Click a criteria's header to fold it to one line: its name, how many filters it has and what it does.",
    );
  });

  it("adds at the bottom, open; reorders by the handle on the left; keeps at least one", () => {
    const add: string = between(
      CRITERIA_LIST_FORM,
      'title="Add Criteria"',
      "props.onChange?.(",
    );

    expect(add).toContain(
      "addedCriteriaIds.current.add(newMonitorCriteria.data.id);",
    );
    expect(add).toContain("newMonitorCriterias.push(newMonitorCriteria);");
    expect(CRITERIA_LIST_FORM).toContain(
      "if (addedCriteriaIds.current.has(criteriaId)) {\n      return false;\n    }",
    );
    /*
     * The drag handle is the first thing in a criteria's header: drawn at
     * once, and wired up once the drag library is there (#12416).
     */
    const handle: number = CRITERIA_LIST_FORM.indexOf(
      "{...draggableProvided?.dragHandleProps}",
    );
    const toggle: number = CRITERIA_LIST_FORM.indexOf(
      "aria-expanded={!isCollapsed}",
    );

    expect(handle).toBeGreaterThan(0);
    expect(handle).toBeLessThan(toggle);
    expect(CRITERIA_INSTANCE_FORM).toContain('title="Delete Criteria"');
    expect(CRITERIA_LIST_FORM).toContain('title="This is the only criteria"');
    expect(CRITERIA_LIST_FORM).toContain(
      "A monitor needs at least one criteria.",
    );
    expect(steps).toContain(
      "**Add Criteria** adds one at the bottom, open and named after its filter. Drag a criteria by the handle on its left to move it: the first match wins, so put the worst case first. **Delete Criteria** removes one; a monitor keeps at least one criteria.",
    );
  });

  it("saves with Save Changes", () => {
    expect(
      readCommonSource("UI/Components/ModelDetail/CardModelDetail.tsx"),
    ).toContain("submitButtonText={`Save Changes`}");
    expect(steps).toContain(
      "Click **Save Changes**. The next check is judged by the new criteria.",
    );
  });

  it("tests a monitor probes check from the card", () => {
    expect(CRITERIA_PAGE).toContain(
      "rightElement: monitorSteps ? (\n            <MonitorTestForm",
    );
    expect(MONITOR_TEST_FORM).toContain("if (!isProbeable || !canRunTest) {");
    for (const label of [
      'title={props.buttonTitle || "Test Monitor"}',
      'title={"Test Monitor"}',
      'submitButtonText="Run Test"',
      'title: "Select Probe",',
      'title="Monitor Test Result"',
    ]) {
      expect({ label, drawn: MONITOR_TEST_FORM.includes(label) }).toEqual({
        label,
        drawn: true,
      });
    }

    /*
     * The test starts on a probe that checks the monitor (#7985), and its
     * result says which criteria the answer matches and what would follow
     * (#7074).
     */
    expect(CRITERIA_PAGE).toContain("preferredProbeIds={monitorProbeIds}");
    expect(MONITOR_TEST_FORM).toContain(
      "initialValues: startingProbeId ? { probe: startingProbeId } : {},",
    );
    expect(MONITOR_TEST_FORM).toContain("<MonitorTestVerdict");

    expect(steps).toContain(
      "On a monitor that probes check, click **Test Monitor** on the card: the test starts on a probe the monitor is checked from. Pick another under **Select Probe** if you like, then click **Run Test**. **Monitor Test Result** shows what the check found. It also says which criteria the answer matches and what would follow: the status, the incident or alert, and who is told.",
    );
  });

  it("has no criteria on a Manual monitor", () => {
    expect(
      MonitorTypeHelper.doesMonitorTypeHaveCriteria(MonitorType.Manual),
    ).toBe(false);
    expect(
      MonitorTypeHelper.doesMonitorTypeHaveCriteria(MonitorType.Website),
    ).toBe(true);
    expect(CRITERIA_PAGE).toContain(
      'title={"No Criteria for Manual Monitors"}',
    );
    expect(criteriaPage).toContain(
      "A Manual monitor has no criteria: you set its status yourself.",
    );
  });
});

// ---- Monitor statuses -----------------------------------------------------------------------

/*
 * What a new project is seeded with, read from ProjectService's
 * addDefaultMonitorStatus: each status's name, place, colour and flag.
 */
interface SeededStatus {
  name: string;
  priority: number;
  color: string;
  flag: string | null;
}

function seededStatuses(): Array<SeededStatus> {
  const body: string = between(
    PROJECT_SERVICE,
    "async addDefaultMonitorStatus(",
    "\n  }\n",
  );

  return body
    .split("if (!existingNames.has(")
    .slice(1)
    .map((block: string): SeededStatus => {
      const field: (name: string) => string = (name: string): string => {
        return (
          block.match(
            new RegExp(`\\.${escapeRegExp(name)} =\\s*([^;]+);`),
          )?.[1] || ""
        ).trim();
      };
      const flag: RegExpMatchArray | null = block.match(
        /\.(is\w+State) = true;/,
      );

      return {
        name: JSON.parse(field("name")) as string,
        priority: Number(field("priority")),
        color: field("color"),
        flag: flag ? (flag[1] as string) : null,
      };
    });
}

describe("the monitor statuses a new project has", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const statuses: string = section(criteriaPage, "## Monitor statuses");
  const seeded: Array<SeededStatus> = seededStatuses();

  it("are three, the operational status first and the offline status last", () => {
    expect(
      seeded.map((status: SeededStatus): Array<string | number | null> => {
        return [status.name, status.priority, status.color, status.flag];
      }),
    ).toEqual([
      ["Operational", 1, "Green", "isOperationalState"],
      ["Degraded", 2, "Yellow", null],
      ["Offline", 3, "Red", "isOfflineState"],
    ]);
    expect(
      SEEDED_MONITOR_STATUSES.map(
        (status: {
          name: string;
          place: number;
          color: string;
        }): Array<string | number> => {
          return [status.name, status.place, status.color];
        },
      ),
    ).toEqual(
      seeded.map((status: SeededStatus): Array<string | number> => {
        return [status.name, status.priority, status.color];
      }),
    );
    expect(statuses).toContain(
      "A monitor is always in one of your project's statuses. A new project has three, from the healthiest to the worst:",
    );
  });

  it("are the statuses table: name, place and colour, the built-in ones marked", () => {
    const rows: Array<Array<string>> = tableRows(statuses).map(tableCells);

    expect(
      rows.map((cells: Array<string>): Array<string> => {
        return cells.slice(0, 3);
      }),
    ).toEqual(
      seeded.map((status: SeededStatus): Array<string> => {
        return [`**${status.name}**`, String(status.priority), status.color];
      }),
    );

    for (const [index, status] of seeded.entries()) {
      const what: string = (rows[index] as Array<string>)[3] || "";

      expect({
        status: status.name,
        builtIn: what.endsWith(" Built-in."),
      }).toEqual({
        status: status.name,
        builtIn: status.flag !== null,
      });
    }
  });

  it("say what OneUptime does with each built-in status, as their Built-in tags do", () => {
    const tooltips: Record<string, string> =
      STATE_SETTINGS_COPY[StateListType.MonitorStatus].builtInTooltips;
    const rows: Array<string> = tableRows(statuses);

    expect(tooltips["isOperationalState"]).toContain(
      "New monitors start in this status.",
    );
    expect(tooltips["isOfflineState"]).toContain(
      "OneUptime treats a monitor in this status as down.",
    );
    expect(rows[0]).toContain("New monitors start in it,");
    expect(rows[2]).toContain("OneUptime treats a monitor in it as down.");
    // New monitors start in the project's operational status.
    expect(
      between(
        MONITOR_SERVICE,
        "A new monitor starts in the project's operational status.",
        "RelationIdUtil.stamp(",
      ),
    ).toContain("isOperationalState: true,");
  });

  it("are an order in which the status lowest in the list wins where monitors are shown together", () => {
    expect(
      STATE_SETTINGS_COPY[StateListType.MonitorStatus].description,
    ).toContain(
      "From healthiest to worst. Where monitors are shown together, as on a status page or in a monitor group, the status lowest in this list wins.",
    );
    expect(
      StatusPageResourceUptimeUtil.getWorstMonitorStatus({
        monitorStatuses: [
          monitorStatus("Operational", 1),
          monitorStatus("Offline", 3),
          monitorStatus("Degraded", 2),
        ],
      }).name,
    ).toBe("Offline");
    expect(MONITOR_GROUP_SERVICE).toContain(
      "if (monitorStatus && currentStatus.priority! < monitorStatus.priority!) {",
    );
    expect(statuses).toContain(
      "The list is an order. Where monitors are shown together, the status lowest in the list wins: a monitor group, a status page group and a status page's overall status each show the worst status among their monitors.",
    );
  });
});

describe("where a monitor's status counts", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const counts: string = section(criteriaPage, "### Where a status counts");
  const rows: Array<string> = tableRows(counts);

  it("lists the Monitors list, status pages, monitor groups, SLOs and dependencies", () => {
    expect(firstColumn(counts)).toEqual([
      "The **Monitors** list",
      "Status pages",
      "Monitor groups",
      "SLOs",
      "Dependencies",
    ]);
  });

  it("counts every monitor not in the operational status under Not Operational, in red", () => {
    const monitors: Array<MenuSection> = menuSections(MONITORS_MENU_SOURCE, {
      "...(workspaceSection ? [workspaceSection] : [])": workspaceSection(),
      "addDeveloperSideMenuSection(sections": developerSection(),
    });
    const attention: string = between(
      MONITORS_MENU_SOURCE,
      'title: "Not Operational",',
      'title: "Probes Disconnected",',
    );

    expect(sectionByTitle(monitors, "Attention Required").items).toContain(
      "Not Operational",
    );
    expect(attention).toContain("badgeType: BadgeType.DANGER,");
    expect(attention).toContain(
      "...NotOperationalMonitorQuery.getQuery(props.project?._id),",
    );
    expect(NotOperationalMonitorQuery.getQuery().currentMonitorStatus).toEqual({
      isOperationalState: false,
    });
    expect(rows[0]).toContain(
      "**Not Operational** lists the monitors in any status but the operational one, with a red count beside it.",
    );
  });

  it("leaves monitors with monitoring turned off out of Not Operational, for Disabled to list, in grey beside All Monitors (#6400, #9126)", () => {
    const monitors: Array<MenuSection> = menuSections(MONITORS_MENU_SOURCE, {
      "...(workspaceSection ? [workspaceSection] : [])": workspaceSection(),
      "addDeveloperSideMenuSection(sections": developerSection(),
    });
    const disabled: string = between(
      MONITORS_MENU_SOURCE,
      'title: "Disabled",',
      'title: "Attention Required",',
    );

    expect(NotOperationalMonitorQuery.getQuery()).toEqual({
      isArchived: false,
      disableActiveMonitoring: false,
      currentMonitorStatus: { isOperationalState: false },
    });
    expect(sectionByTitle(monitors, "Monitors").items).toContain("Disabled");
    expect(sectionByTitle(monitors, "Attention Required").items).not.toContain(
      "Disabled",
    );
    expect(disabled).toContain("disableActiveMonitoring: true,");
    expect(disabled).toContain("badgeType: BadgeType.PAUSED,");
    expect(rows[0]).toContain(
      "Monitors with monitoring turned off are left out: nothing checks them, and **Disabled** lists them.",
    );
    expect(rows[0]).toContain(
      "**Disabled** sits under **All Monitors** in the side menu, with a grey count: turning monitoring off is a choice, not a fault.",
    );
  });

  it("names the monitors no probe checks as the menu does (#9126)", () => {
    const monitors: Array<MenuSection> = menuSections(MONITORS_MENU_SOURCE, {
      "...(workspaceSection ? [workspaceSection] : [])": workspaceSection(),
      "addDeveloperSideMenuSection(sections": developerSection(),
    });

    expect(sectionByTitle(monitors, "Attention Required").items).toEqual([
      "Not Operational",
      "Probes Disconnected",
      "No Probe Enabled",
    ]);
    expect(rows[0]).toContain(
      "Beside **Not Operational**, under **Attention Required**, **Probes Disconnected** lists the monitors whose enabled probes are all disconnected, and **No Probe Enabled** the monitors no enabled probe checks: their probes are all disabled, or they have none.",
    );
  });

  it("counts against a status page's uptime only its Counts as downtime statuses, every non-operational one to start", () => {
    expect(StatusPageDisplaySettingsCopy.downtimeLabel).toBe(
      "Counts as downtime",
    );
    expect(new StatusPage().getTableColumns().columns).toContain(
      "downtimeMonitorStatuses",
    );
    expect(STATUS_PAGE_SERVICE).toContain(
      "if (!createBy.data.downtimeMonitorStatuses) {",
    );
    expect(STATUS_PAGE_SERVICE).toContain(
      "return !monitorStatus.isOperationalState;",
    );
    expect(rows[1]).toContain(
      `only the statuses in the page's **${StatusPageDisplaySettingsCopy.downtimeLabel}** count against it. A new status page starts with every status but the operational one.`,
    );
  });

  it("leaves a status added later out of the lists existing status pages hold", () => {
    expect(MONITOR_STATUS_SERVICE).not.toContain("downtimeMonitorStatuses");
    expect(criteriaPage).toContain(
      "A status you add later is not added to the **Counts as downtime** list of an existing status page: add it there yourself.",
    );
  });

  it("gives an SLO its own list of statuses that count as downtime", () => {
    expect(new ServiceLevelObjective().getTableColumns().columns).toContain(
      "downtimeMonitorStatuses",
    );
    expect(rows[3]).toContain(
      "| SLOs | The downtime an SLO counts, from its own list of statuses.",
    );
  });

  it("holds back a child's incidents and alerts while its parent is offline, by default", () => {
    expect(rows[4]).toBe(
      "| Dependencies | Whether a parent monitor holds back its children's incidents and alerts: by default, while it is in an offline status. |",
    );
  });
});

describe("adding a monitor status of your own", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  // Its steps are headings of their own, so the section runs to the next one of its level.
  const adding: string = between(
    criteriaPage,
    "### Add a status of your own",
    "### The status timeline",
  );
  const definition: (typeof STATE_LISTS)[StateListType.MonitorStatus] =
    STATE_LISTS[StateListType.MonitorStatus];
  const rows: Array<StateListRow> = [
    statusRow("operational", "Operational", 1, { isOperationalState: true }),
    statusRow("degraded", "Degraded", 2),
    statusRow("offline", "Offline", 3, { isOfflineState: true }),
  ];

  it("starts from Monitor Status under the Monitors menu's Settings section, which starts folded", () => {
    const monitors: Array<MenuSection> = menuSections(MONITORS_MENU_SOURCE, {
      "...(workspaceSection ? [workspaceSection] : [])": workspaceSection(),
      "addDeveloperSideMenuSection(sections": developerSection(),
    });

    expect(sectionByTitle(monitors, "Settings").items[0]).toBe(
      "Monitor Status",
    );
    expect(startsCollapsed(MONITORS_MENU_SOURCE, "Settings")).toBe(true);
    expect(STATE_SETTINGS_COPY[StateListType.MonitorStatus].title).toBe(
      "Monitor Statuses",
    );
    expect(MONITOR_STATUSES_PAGE).toContain("sortOrder={SortOrder.Ascending}");
    expect(adding).toContain(
      "Go to **Monitors → Settings → Monitor Status**. **Settings** starts collapsed in the side menu: expand it first. The **Monitor Statuses** card lists the statuses from the healthiest to the worst.",
    );
  });

  it("creates a status with its name, description and colour, just above the offline status", () => {
    expect(new MonitorStatus().singularName).toBe("Monitor Status");
    expect(MONITOR_STATUSES_PAGE).toContain("isCreateable={true}");
    expect([
      StateSettingsSharedCopy.nameFieldTitle,
      StateSettingsSharedCopy.descriptionFieldTitle,
      StateSettingsSharedCopy.colorFieldTitle,
    ]).toEqual(["Name", "Description", "Color"]);
    expect(STATE_SETTINGS_TABLE).toContain(
      "title: StateSettingsSharedCopy.colorFieldTitle,",
    );
    expect(definition.insertAboveFlag).toBe("isOfflineState");
    // The new status takes the offline status's place, and it steps down one.
    expect(getStateListInsertValue(definition, rows)).toBe(3);
    expect(MONITOR_STATUS_SERVICE).toContain(
      "definition: STATE_LISTS[StateListType.MonitorStatus],",
    );
    expect(adding).toContain(
      "Click **Create Monitor Status** and fill in **Name**, **Description** and **Color**. The new status goes in just above the offline status, so an outage still reads as the worst.",
    );
  });

  it("is dragged into its place, a status lower in the list reading as worse", () => {
    expect(MONITOR_STATUSES_PAGE).toContain("enableDragAndDrop={true}");
    expect(MONITOR_STATUSES_PAGE).toContain('dragDropIndexField="priority"');
    expect(adding).toContain(
      "Drag the status by its handle. A status lower in the list reads as worse than every status above it.",
    );
  });

  it("does nothing until a criteria moves monitors into it", () => {
    expect(STATUS_TIMELINE_UTIL).toContain(
      "input.criteriaInstance.data?.monitorStatusId.toString() !==\n        input.monitor.currentMonitorStatusId?.toString()",
    );
    expect(adding).toContain(
      "A status does nothing until a criteria moves monitors into it. Pick it in **Change monitor status to** on the criteria that should set it.",
    );
  });

  it("keeps the operational and offline statuses: renamed, recoloured, never deleted", () => {
    expect(
      definition.builtIns.map((builtIn: { flag: string }): string => {
        return builtIn.flag;
      }),
    ).toEqual(["isOperationalState", "isOfflineState"]);
    expect(
      getStateListDeleteRefusal({
        definition: definition,
        rows: rows,
        idsToDelete: ["offline"],
      })?.builtIn.flag,
    ).toBe("isOfflineState");
    expect(
      getStateListDeleteRefusal({
        definition: definition,
        rows: rows,
        idsToDelete: ["degraded"],
      }),
    ).toBeNull();
    expect(StateSettingsSharedCopy.builtInTag).toBe("Built-in");
    expect(
      STATE_SETTINGS_COPY[StateListType.MonitorStatus].deleteLockedReason,
    ).toBe("Built-in statuses can be renamed, but not deleted.");
    expect(criteriaPage).toContain(
      "The operational and offline statuses are marked **Built-in**: you can rename them and change their color, but not delete them.",
    );
    expect(criteriaPage).toContain(
      "**Operational** and **Offline** are built-in: OneUptime moves monitors into them, so they can be renamed but not deleted.",
    );
  });

  it("needs the Growth plan to create or change a status on OneUptime Cloud", () => {
    const model: MonitorStatus = new MonitorStatus();

    expect([
      model.getCreateBillingPlan(),
      model.getUpdateBillingPlan(),
      model.getReadBillingPlan(),
      model.getDeleteBillingPlan(),
    ]).toEqual([
      PlanType.Growth,
      PlanType.Growth,
      PlanType.Free,
      PlanType.Free,
    ]);
    expect(criteriaPage).toContain(
      `On OneUptime Cloud, creating a status or changing one needs the ${PlanType.Growth} plan.`,
    );
  });

  it("is managed by the Project Owner, Project Admin and Monitor Admin roles, or the matching custom permission", () => {
    const model: MonitorStatus = new MonitorStatus();
    const roles: Array<string> = rolesOf(model.getCreatePermissions());

    expect(roles).toEqual(["Project Owner", "Project Admin", "Monitor Admin"]);
    expect(rolesOf(model.getUpdatePermissions())).toEqual(roles);
    expect(rolesOf(model.getDeletePermissions())).toEqual(roles);
    expect(customPermissionsOf(model.getCreatePermissions())).toEqual([
      "Create Monitor Status",
    ]);
    expect(customPermissionsOf(model.getUpdatePermissions())).toEqual([
      "Edit Monitor Status",
    ]);
    expect(criteriaPage).toContain(
      `Managing statuses takes the ${listedPlainly(roles, "or")} role, or a custom role with the matching monitor status permission.`,
    );
  });
});

describe("a monitor's status timeline", () => {
  const criteriaPage: string = english(CRITERIA_AND_STATUSES);
  const timeline: string = section(criteriaPage, "### The status timeline");

  it("keeps every change, with its cause, and takes a status added by hand", () => {
    expect(MONITOR_MENU).toContain('title: "Status Timeline",');
    expect(STATUS_TIMELINE_PAGE).toContain('title: "View Cause",');
    expect(STATUS_TIMELINE_PAGE).toContain("isCreateable={true}");
    expect(new MonitorStatusTimeline().singularName).toBe(
      "Monitor Status Event",
    );
    expect(timeline).toContain(
      "Every status change is kept on the monitor's **Status Timeline**: when it started, how long it lasted, and **View Cause** for the criteria that set it. **Create Monitor Status Event** adds a status by hand.",
    );
  });

  it("tells owners of a change only once they turn Monitor status changed on, which a new member has off", () => {
    expect(NOTIFICATION_SETTINGS_PAGE).toContain(
      '[NotificationSettingEventType.SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION]:\n    {\n      label: "Monitor status changed",',
    );
    // A new member's defaults leave it off.
    expect(
      between(
        NOTIFICATION_SETTING_SERVICE,
        "public async addDefaultNotificationSettingsForUser(",
        "\n  }\n",
      ),
    ).toContain(
      "await this.addMonitorNotificationSettings(userId, projectId);",
    );
    expect(NOTIFICATION_SETTING_SERVICE).not.toContain(
      "SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION",
    );
    expect(STATUS_CHANGE_NOTIFICATION_JOB).toContain(
      "NotificationSettingEventType.SEND_MONITOR_STATUS_CHANGED_OWNER_NOTIFICATION",
    );
    expect(timeline).toContain(
      "Changing a monitor's status notifies its owners only when they have turned on **Monitor status changed** in their notification settings: it starts off.",
    );
  });
});

// ---- Monitor groups -----------------------------------------------------------------------

describe("a monitor group's status", () => {
  const groupsPage: string = english(MONITOR_GROUPS);
  const status: string = between(
    MONITOR_GROUP_SERVICE,
    "public async getCurrentStatus(",
    "\n  }\n",
  );

  it("rolls the group's monitors up into one status a status page shows as one row", () => {
    expect(MonitorGroupsSwitchCopy.note).toBe(
      "A monitor group rolls several monitors up into one status, which a status page can show as one row. Turning this off deletes no group.",
    );
    expect(GROUPS_PAGE).toContain(
      '"Monitors that together make up one service, such as Checkout. A group shows the worst status among its monitors, and a status page can show the whole group as one resource."',
    );
    expect(groupsPage).toContain(
      "A monitor group rolls several monitors up into one status. Group the monitors that together make up one service, such as Checkout",
    );
    expect(groupsPage).toContain(
      "The group shows the worst status among them, keeps its own uptime, and a status page can show the whole group as one row.",
    );
  });

  it("starts at the operational status and takes the worst among the group's monitors", () => {
    expect(status).toContain("return monitorStatus.isOperationalState;");
    expect(status).toContain(
      "if (monitorStatus && currentStatus.priority! < monitorStatus.priority!) {",
    );
    expect(groupsPage).toContain(
      "A group starts at your operational status and takes the worst status among its monitors: the one lowest in your project's list of monitor statuses.",
    );
  });

  it("leaves archived monitors out, so a group of none or only archived ones is operational", () => {
    expect(status).toContain("FrozenMonitorResources.withoutFrozenMonitors(");
    expect(
      FrozenMonitorResources.withoutArchivedMonitors([
        { monitor: { isArchived: true } },
        { monitor: { isArchived: false } },
        { monitor: {} },
      ]),
    ).toHaveLength(2);
    expect(
      FrozenMonitorResources.withoutFrozenMonitors([
        { monitor: { isArchived: true } },
        { monitor: { isArchived: false } },
        { monitor: {} },
      ]),
    ).toHaveLength(2);
    expect(groupsPage).toContain(
      "- **Archived monitors do not count.** An archived monitor is not checked, so its status is frozen; the group leaves it out.",
    );
    expect(groupsPage).toContain(
      "- **An empty group is operational.** A group with no monitors, or with only archived ones, shows your operational status. Until you add a monitor, the Dashboard shows **No monitors yet** in place of its status.",
    );
  });

  /*
   * Issue #8960, documented in #9032: a member's time before its first
   * check is in neither the group's bars nor its uptime. Both are read
   * from the statement every status page reads a group's days from, which
   * reads its rows through the first-check cut; and the Dashboard's group
   * page reads them through the uptime summary route, which measures every
   * status change (#6886) rather than the newest 10,000 rows.
   */
  it("leaves each monitor's time before its first check out of the group's bars and uptime, on the Dashboard as on a status page (#8960)", () => {
    const timelineService: string = compact(
      readCommonSource("Server/Services/MonitorStatusTimelineService.ts"),
    );
    const summary: string = between(
      MONITOR_GROUP_SERVICE,
      "public async getUptimeSummary(",
      "\n  }\n",
    );

    expect(summary).toContain("getMonitorGroupDailyUptimeAggregate(");
    expect(timelineService).toContain(
      compact(
        '${Service.getTimelineSourceCtes({ monitorIds: "$2::uuid[]", migrationComplete: data.migrationComplete, })}',
      ),
    );
    expect(timelineService).toContain(
      compact("public static getFirstCheckCutSql("),
    );
    expect(GROUP_OVERVIEW_PAGE).toContain("fetchMonitorGroupUptimeSummary(");

    expect(groupsPage).toContain(
      "A monitor's time before its first check is not in them: until something has checked a monitor, its status is only the operational one every monitor is created in, so the group's bars and uptime leave that time out. The Dashboard measures them from every status change of the group's monitors, however many there are, as a status page does.",
    );
  });

  /*
   * Issue #6478: a monitor whose monitoring is off holds the status its last
   * check saw. The group's status, and its batched twin a status page reads,
   * leave it out, so one monitor left Offline does not hold the group
   * Offline. The timeline the group's uptime and Uptime Graph are drawn from
   * keeps it (#6987): its rows up to when its monitoring was turned off
   * count, and the rows from then on mark monitoring off (isMonitoringOff,
   * #6480), which uptime leaves out.
   */
  it("leaves monitors with monitoring off out of its status, and of its uptime and Uptime Graph from when it was turned off (#6478, #6987)", () => {
    const timeline: string = between(
      MONITOR_GROUP_SERVICE,
      "public async getStatusTimeline(",
      "\n  }\n",
    );
    const batched: string = between(
      MONITOR_GROUP_SERVICE,
      "public async getCurrentStatusesForMonitorGroups(",
      "\n  }\n",
    );

    for (const source of [status, batched]) {
      expect(source).toContain("FrozenMonitorResources.withoutFrozenMonitors(");
    }
    // Each status read carries the switch the monitor is left out by.
    expect(status).toContain("...MONITORING_OFF_SELECT,");
    expect(
      FrozenMonitorResources.withoutFrozenMonitors([
        { monitor: { disableActiveMonitoring: true } },
        { monitor: { disableActiveMonitoring: false } },
        { monitor: { isArchived: true, disableActiveMonitoring: false } },
        { monitor: {} },
      ]),
    ).toEqual([
      { monitor: { disableActiveMonitoring: false } },
      { monitor: {} },
    ]);

    // The timeline keeps every monitor but an archived one, and its switch rows.
    expect(timeline).toContain(
      "FrozenMonitorResources.withoutArchivedMonitors(",
    );
    expect(timeline).not.toContain("withoutFrozenMonitors");
    expect(timeline).toContain("isMonitoringOff: true,");

    /*
     * A monitor Offline for a day, then turned off: the day counts, the
     * time since does not. Measured over the time it was monitored.
     */
    const monitorId: ObjectID = ObjectID.generate();
    const offline: MonitorStatus = new MonitorStatus();
    offline._id = ObjectID.generate().toString();
    offline.name = "Offline";
    offline.priority = 3;
    const now: number = Date.now();
    const DAY_MS: number = 24 * 60 * 60 * 1000;
    const row: (data: {
      startsAt: number;
      endsAt?: number | undefined;
      status: MonitorStatus;
      isMonitoringOff?: boolean | undefined;
    }) => MonitorStatusTimeline = (data: {
      startsAt: number;
      endsAt?: number | undefined;
      status: MonitorStatus;
      isMonitoringOff?: boolean | undefined;
    }): MonitorStatusTimeline => {
      const item: MonitorStatusTimeline = new MonitorStatusTimeline();
      item.monitorId = monitorId;
      item.monitorStatus = data.status;
      item.startsAt = new Date(data.startsAt);
      if (data.endsAt !== undefined) {
        item.endsAt = new Date(data.endsAt);
      }
      item.isMonitoringOff = data.isMonitoringOff === true;
      return item;
    };
    const operational: MonitorStatus = new MonitorStatus();
    operational._id = ObjectID.generate().toString();
    operational.name = "Operational";
    operational.priority = 1;
    const rows: Array<MonitorStatusTimeline> = [
      row({
        startsAt: now - 10 * DAY_MS,
        endsAt: now - 9 * DAY_MS,
        status: offline,
      }),
      row({
        startsAt: now - 9 * DAY_MS,
        endsAt: now - 3 * DAY_MS,
        status: operational,
      }),
      row({
        startsAt: now - 3 * DAY_MS,
        status: operational,
        isMonitoringOff: true,
      }),
    ];
    const totals: {
      totalDowntimeInSeconds: number;
      totalSecondsInTimePeriod: number;
    } = UptimeUtil.getTotalDowntimeInSeconds(rows, [offline], {
      startDate: new Date(now - 10 * DAY_MS),
      endDate: new Date(now),
    });
    expect(Math.round(totals.totalDowntimeInSeconds)).toBe(24 * 60 * 60);
    // Seven days were monitored: the three since monitoring went off are not.
    expect(Math.round(totals.totalSecondsInTimePeriod / 3600)).toBe(7 * 24);

    // The percentage, of the monitored time only, and none when none was.
    const percent: string = between(
      GROUP_OVERVIEW_PAGE,
      "const getUptimePercent",
      "const getCurrentStatusBubble",
    );
    expect(percent).toContain(
      "UptimeUtil.calculateUptimePercentageOfMonitoredTime(",
    );
    expect(percent).toContain("if (uptimePercent === null) {");
    expect(GROUP_OVERVIEW_PAGE).toContain('title="Uptime Graph"');

    expect(groupsPage).toContain(
      "- **Monitors with monitoring off do not count.** Nothing checks a monitor whose monitoring is turned off, so its status is only what its last check saw. The group leaves it out of its status: a monitor left **Offline** when its monitoring was turned off does not make the group **Offline**. The group's uptime and **Uptime Graph** keep the monitor's history up to when its monitoring was turned off, and leave out the time after, on the Dashboard and on status pages alike. Turned back on, the monitor counts again from that moment.",
    );
  });

  it("says No monitors yet in the Dashboard for a group with no monitors at all, on its Overview and in the list", () => {
    expect(MonitorGroupMonitorsCopy.emptyGroupStatus).toBe("No monitors yet");
    // Both count the group's rows - archived monitors included - and draw it.
    expect(GROUP_OVERVIEW_PAGE).toContain("modelType: MonitorGroupResource,");
    expect(GROUP_OVERVIEW_PAGE).toContain("return <NoMonitorsStatus />;");
    expect(GROUP_CURRENT_STATUS).toContain("modelType: MonitorGroupResource,");
    expect(GROUP_CURRENT_STATUS).toContain("return <NoMonitorsStatus />;");
    expect(NO_MONITORS_STATUS).toContain(
      "translator.translateText(MonitorGroupMonitorsCopy.emptyGroupStatus)",
    );
  });

  it("says Disabled in the Dashboard for a group whose monitors all have monitoring off, on its Overview and in the list (#6401)", () => {
    expect(MonitorGroupMonitoringCopy.disabledStatus).toBe("Disabled");
    // The status bubble translates its own text, as the Monitors list's does.
    expect(GROUP_DISABLED_STATUS).toContain(
      "text={MonitorGroupMonitoringCopy.disabledStatus}",
    );

    for (const source of [GROUP_OVERVIEW_PAGE, GROUP_CURRENT_STATUS]) {
      expect(source).toContain(
        "MonitorGroupMonitoring.isMonitoringOffForEveryMonitor(",
      );
      expect(source).toContain("return <MonitorGroupDisabledStatus />;");
    }

    // Every monitor that counts - none archived - has monitoring off.
    expect(
      MonitorGroupMonitoring.isMonitoringOffForEveryMonitor({
        monitorCount: 2,
        monitoringOffCount: 2,
      }),
    ).toBe(true);
    expect(
      MonitorGroupMonitoring.isMonitoringOffForEveryMonitor({
        monitorCount: 2,
        monitoringOffCount: 1,
      }),
    ).toBe(false);
    expect(
      MonitorGroupMonitoring.isMonitoringOffForEveryMonitor({
        monitorCount: 0,
        monitoringOffCount: 0,
      }),
    ).toBe(false);
    expect(groupsPage).toContain(
      "- **Monitoring off shows Disabled.** When monitoring is turned off for every monitor in a group, nothing checks them, so the Dashboard shows **Disabled** in place of the group's status, and its **Uptime Graph** and uptime end where monitoring was turned off for the last of them. A status page shows the group as **Not monitored**. Each day all of them stay off, both draw that day's bar as monitoring off, not as a day with no data.",
    );
    // A status page draws such a group in the words the Dashboard has for it.
    expect(STATUS_PAGE_ENGLISH_OVERVIEW["notMonitored"]).toBe("Not monitored");
    expect(
      FrozenMonitorResources.getNotMonitoredResourceIds({
        statusPageResources: [{ _id: "group-row", monitorGroupId: "group" }],
        monitorGroupResources: {
          group: [
            { monitor: { disableActiveMonitoring: true } },
            { monitor: { disableActiveMonitoring: true } },
          ],
        },
      }),
    ).toEqual(["group-row"]);
  });

  it("is not a status page group", () => {
    expect(groupsPage).toContain(
      "A monitor group is not a status page group. A status page group is a heading on one status page that holds rows. A monitor group is one row that stands for several monitors, and any status page can show it.",
    );
  });
});

describe("before a project uses monitor groups", () => {
  const groupsPage: string = english(MONITOR_GROUPS);
  const before: string = section(groupsPage, "## Before you begin");

  it("needs the Scale plan on OneUptime Cloud", () => {
    const model: MonitorGroup = new MonitorGroup();

    expect([
      model.getCreateBillingPlan(),
      model.getReadBillingPlan(),
      model.getUpdateBillingPlan(),
      model.getDeleteBillingPlan(),
    ]).toEqual([
      PlanType.Scale,
      PlanType.Scale,
      PlanType.Scale,
      PlanType.Scale,
    ]);
    expect(before).toContain(
      `- **Your plan.** On OneUptime Cloud, monitor groups need the ${PlanType.Scale} plan.`,
    );
  });

  it("is switched on per project, off to start, by the Project Owner or a custom role with Edit Project or Manage Billing", () => {
    const project: Project = new Project();

    expect(MONITOR_GROUPS_SWITCH_COLUMN).toBe(
      "isFeatureFlagMonitorGroupsEnabled",
    );
    expect(
      project.getTableColumnMetadata(MONITOR_GROUPS_SWITCH_COLUMN).defaultValue,
    ).toBe(false);

    const updaters: Array<Permission> =
      project.getColumnAccessControlFor(MONITOR_GROUPS_SWITCH_COLUMN)?.update ||
      [];

    expect(rolesOf(updaters)).toEqual(["Project Owner"]);
    expect([...customPermissionsOf(updaters)].sort()).toEqual([
      "Edit Project",
      "Manage Billing",
    ]);
    expect(before).toContain(
      "- **The switch.** Monitor groups are hidden until **Monitor Groups** is turned on for the project (see below). Turning it on takes the Project Owner role, or a custom role with the Edit Project or Manage Billing permission.",
    );
  });

  it("lets five roles create, change and delete groups, and a Viewer only see them", () => {
    const model: MonitorGroup = new MonitorGroup();
    const roles: Array<string> = rolesOf(model.getCreatePermissions());

    expect(roles).toEqual([
      "Project Owner",
      "Project Admin",
      "Project Member",
      "Monitor Admin",
      "Monitor Member",
    ]);
    expect(rolesOf(model.getUpdatePermissions())).toEqual(roles);
    expect(rolesOf(model.getDeletePermissions())).toEqual(roles);
    expect(rolesOf(model.getReadPermissions())).toContain("Viewer");
    expect(rolesOf(model.getCreatePermissions())).not.toContain("Viewer");
    expect(before).toContain(
      `- **Your role.** Creating, changing and deleting groups takes the ${listedPlainly(roles, "or")} role, or a custom role with the matching monitor group permissions. A Viewer can see groups but not change them.`,
    );
  });
});

describe("turning monitor groups on", () => {
  const groupsPage: string = english(MONITOR_GROUPS);
  const turningOn: string = section(groupsPage, "## Turn on monitor groups");

  it("is a switch on Products, under Monitors, in Project Settings' Basic section, which starts open (#7324)", () => {
    const settings: Array<MenuSection> = menuSections(SETTINGS_MENU);

    expect(sectionByTitle(settings, "Basic").items).toContain("Products");
    expect(sectionByTitle(settings, "Advanced").items).not.toContain(
      "Feature Flags",
    );
    expect(startsCollapsed(SETTINGS_MENU, "Basic")).toBe(false);
    expect(MonitorGroupsSwitchCopy.switchTitle).toBe("Monitor Groups");
    expect(turningOn).toContain(
      "### Open Products\n\nGo to **Project Settings → Basic → Products**.\n",
    );
  });

  it("puts Monitor Groups in the Monitors menu and renames a status page's Monitors item Resources", () => {
    expect(MONITORS_MENU_SOURCE).toContain(
      '...(props.project?.isFeatureFlagMonitorGroupsEnabled\n          ? [\n              {\n                link: {\n                  title: "Monitor Groups",',
    );
    expect(STATUS_PAGE_MENU).toContain(
      'title: project?.isFeatureFlagMonitorGroupsEnabled\n              ? "Resources"\n              : "Monitors",',
    );
    expect(turningOn).toContain(
      "Flip the **Monitor Groups** switch, under **Monitors**. It saves at once: **Monitor Groups** appears in the **Monitors** side menu, and each status page's **Monitors** item is renamed **Resources**, where you can add a group.",
    );
  });

  it("deletes no group when it is turned off", () => {
    expect(MonitorGroupsSwitchCopy.note).toContain(
      "Turning this off deletes no group.",
    );
    expect(groupsPage).toContain(
      "Turning the switch off again hides **Monitor Groups** from the menu. It deletes no group.",
    );
  });
});

describe("creating a monitor group", () => {
  const groupsPage: string = english(MONITOR_GROUPS);
  const creating: string = section(groupsPage, "## Create a monitor group");

  it("lists each group with its current status, labels and owners", () => {
    const columns: string = between(GROUPS_PAGE, "columns={[", "]}\n      />");

    expect(GROUPS_PAGE).toContain('title: "Monitor Groups",');
    expect(
      Array.from(columns.matchAll(/title: "([^"]+)"/g)).map(
        (match: RegExpMatchArray): string => {
          return match[1] as string;
        },
      ),
    ).toEqual(["Name", "Current Status", "Labels", "Owners"]);
    expect(creating).toContain(
      "Go to **Monitors → Monitor Groups**. The **Monitor Groups** card lists each group with its **Current Status**, labels and owners.",
    );
  });

  it("asks a new group for a name and an optional description, and creates it with no monitors", () => {
    const form: string = between(
      GROUPS_PAGE,
      "formFields={[",
      "viewPageRoute=",
    );

    expect(new MonitorGroup().singularName).toBe("Monitor Group");
    expect(GROUPS_PAGE).toContain("isCreateable={true}");
    expect(fieldObject(form, "Name")).toContain("required: true,");
    expect(fieldObject(form, "Description")).toContain("required: false,");
    expect(creating).toContain(
      "Click **Create Monitor Group**, enter a **Name** and, if you like, a **Description**, and click **Create Monitor Group** at the bottom of the form. The group starts with no monitors.",
    );
  });

  it("adds monitors from an empty group's Overview, or its Monitors page, several at a time", () => {
    expect(GROUP_MONITORS_PAGE).toContain('title={"Monitors in Group"}');
    expect(MonitorGroupMonitorsCopy.addButton).toBe("Add Monitors");
    expect(MonitorGroupMonitorsCopy.monitorsField).toBe("Monitors");
    expect(GROUP_MONITORS_PAGE).toContain(
      "title: MonitorGroupMonitorsCopy.addButton,",
    );
    expect(GROUP_MONITORS_PAGE).toContain(
      "title: MonitorGroupMonitorsCopy.monitorsField,",
    );
    expect(GROUP_MONITORS_PAGE).toContain(
      "fieldType: FormFieldSchemaType.MultiSelectDropdown,",
    );
    expect(GROUP_MONITORS_PAGE).toContain(
      "submitButtonText={MonitorGroupMonitorsCopy.addButton}",
    );
    // An empty group's Overview offers it, and opens the page with it open.
    expect(GROUP_OVERVIEW_PAGE).toContain("monitorCount === 0 ? (");
    expect(GROUP_OVERVIEW_PAGE).toContain(
      "title={MonitorGroupMonitorsCopy.addButton}",
    );
    expect(GROUP_OVERVIEW_PAGE).toContain(
      "PageMap.MONITOR_GROUP_VIEW_MONITORS",
    );
    expect(GROUP_OVERVIEW_PAGE).toContain(
      '[ADD_MONITORS_QUERY_PARAM]: "true",',
    );
    expect(creating).toContain(
      "### Add its monitors\n\nOpen the group: until it has a monitor, its **Overview** offers **Add Monitors**. Later, click **Monitors** in its side menu, then **Add Monitors**. Pick every monitor of the group under **Monitors** and click **Add Monitors**.",
    );
  });

  it("shows the group's status now and over the last 90 days, one bar per day", () => {
    expect(GROUP_OVERVIEW_PAGE).toContain('title: "Current Status",');
    expect(GROUP_OVERVIEW_PAGE).toContain('title="Uptime Graph"');
    /*
     * The graph's description, as it reads while every monitor of the group
     * is checked; with monitoring off for some or all of them it says so
     * instead (#6478).
     */
    expect(GROUP_OVERVIEW_PAGE).toContain(
      ': "This group\'s status over the last 90 days, one bar per day."',
    );
    expect(GROUP_OVERVIEW_PAGE).toContain(
      "startDate={OneUptimeDate.getSomeDaysAgo(90)}",
    );
    expect(creating).toContain(
      "Click **Overview**. **Current Status** shows the group's status now, and **Uptime Graph** shows its last 90 days, one bar per day.",
    );
  });

  it("takes a monitor out with Remove, leaving the monitor as it is, in as many groups as you like", () => {
    expect(GROUP_MONITORS_PAGE).toContain('title: "Remove",');
    expect(GROUP_MONITORS_PAGE).toContain("isDeleteable={false}");
    // Nothing keeps a monitor to one group.
    expect(MONITOR_GROUP_RESOURCE_SERVICE).not.toContain("onBeforeCreate");
    expect(groupsPage).toContain(
      "To take a monitor out of the group, click **Remove** on its row in **Monitors in Group**. The monitor itself does not change. A monitor can belong to more than one group.",
    );
  });
});

describe("a monitor group's pages", () => {
  const groupsPage: string = english(MONITOR_GROUPS);
  const pages: string = section(groupsPage, "## A group's pages");
  const menu: Array<MenuSection> = menuSections(GROUP_MENU);

  it("are its side menu's pages, Owners, Audit Logs and Delete Group under Advanced, which starts folded", () => {
    expect(
      menu.map((menuSection: MenuSection): Array<string> => {
        return [menuSection.title, ...menuSection.items];
      }),
    ).toEqual([
      ["Overview", "Overview", "Monitors"],
      ["Activity", "Incidents", "Alerts"],
      ["Advanced", "Owners", "Audit Logs", "Delete Group"],
    ]);
    expect(startsCollapsed(GROUP_MENU, "Advanced")).toBe(true);
    expect(firstColumn(pages)).toEqual(
      menu
        .flatMap((menuSection: MenuSection): Array<string> => {
          return menuSection.items;
        })
        .map((item: string): string => {
          return `**${item}**`;
        }),
    );
    expect(pages).toContain(
      "| **Owners** | The people and teams responsible for the group. It is under **Advanced**, which starts collapsed. |",
    );
    expect(pages).toContain(
      "| **Audit Logs** | Who changed the group, and when, also under **Advanced**. |",
    );
    expect(pages).toContain(
      "| **Delete Group** | Deletes the group, also under **Advanced**. |",
    );
  });

  it("show the group's details, its Monitoring and its uptime over the last 90 days on Overview", () => {
    expect(GROUP_OVERVIEW_PAGE).toContain('title: "Monitor Group Details",');
    expect(GROUP_OVERVIEW_PAGE).toContain(
      "startDate: OneUptimeDate.getSomeDaysAgo(90),",
    );
    expect(GROUP_OVERVIEW_PAGE).toContain("<MonitorGroupMonitoringCard");
    expect(MonitorGroupMonitoringCopy.cardTitle).toBe("Monitoring");
    expect(pages).toContain(
      "| **Overview** | **Monitor Group Details**, **Current Status**, **Monitoring**, and **Uptime Graph** with the group's uptime percentage over the last 90 days. A group with no monitors offers **Add Monitors** in place of the graph. |",
    );
    expect(GROUP_OVERVIEW_PAGE).toContain(
      "title={MonitorGroupMonitorsCopy.emptyGroupCardTitle}",
    );
  });

  it("count every status but the operational one as downtime in the group's uptime", () => {
    expect(GROUP_OVERVIEW_PAGE).toContain(
      "setDowntimeMonitorStatues(\n        monitorStatuses.data.filter((status: MonitorStatus) => {\n          return !status.isOperationalState;",
    );
    expect(pages).toContain(
      "The uptime on **Overview** counts every status but the operational one as downtime.",
    );
  });

  it("let the list filter by owner and label, label and own many groups at once, and export or import JSON", () => {
    expect(GROUPS_PAGE).toContain("showLabelsFacet: true,");
    expect(GROUPS_PAGE).toContain(
      "buttons: [...labelBulkActions, ...ownerBulkActions],",
    );
    expect(GROUPS_PAGE).toContain("enableJsonImportExport={true}");
    expect(groupsPage).toContain(
      "The **Monitor Groups** list can filter groups by owner and label, set labels and owners on many groups at once, and export or import groups as JSON.",
    );
  });
});

describe("turning monitoring off for a whole group (#6401)", () => {
  const groupsPage: string = english(MONITOR_GROUPS);
  const turning: string = section(
    groupsPage,
    "## Turn monitoring off for a whole group",
  );
  const setMonitoring: string = between(
    MONITOR_GROUP_SERVICE,
    "public async setMonitoringForMonitorsInGroup(",
    "\n  }\n",
  );

  it("is the Monitoring card on the group's Overview, for every monitor in it", () => {
    expect(GROUP_OVERVIEW_PAGE).toContain("<MonitorGroupMonitoringCard");
    expect(MonitorGroupMonitoringCopy.cardTitle).toBe("Monitoring");
    expect(MonitorGroupMonitoringCopy.cardDescription).toBe(
      "Turn monitoring off or on for every monitor in this group at once.",
    );
    expect(turning).toContain(
      "The **Monitoring** card on a group's **Overview** turns monitoring off, or back on, for every monitor in the group at once.",
    );
  });

  it("asks before turning it off, and turns it back on at once", () => {
    expect(MonitorGroupMonitoringCopy.turnOffButton).toBe(
      "Turn monitoring off",
    );
    expect(MonitorGroupMonitoringCopy.turnOnButton).toBe("Turn monitoring on");
    // Off opens the dialog; on saves.
    expect(GROUP_MONITORING_CARD).toContain("setIsConfirmingOff(true);");
    expect(GROUP_MONITORING_CARD).toContain("void turn(true);");
    expect(GROUP_MONITORING_CARD).toContain("<ConfirmModal");
    expect(turning).toContain(
      "- **Turn monitoring off** asks first. Nothing then checks the group's monitors until monitoring is turned back on, so they open no incidents or alerts, and the group shows **Disabled** in place of its status.",
    );
    expect(turning).toContain(
      "- **Turn monitoring on** saves at once. Each monitor's next check sets its status again.",
    );
  });

  it("resolves only what each monitor's auto-resolve would have, in the save hook every way of turning it off goes through", () => {
    expect(MONITOR_SERVICE).toContain(
      "await MonitorTurnedOff.resolveWhatItWouldHaveResolved({",
    );
    expect(MONITOR_TURNED_OFF).toContain(
      "return MonitorIncident.isAutoResolveConfiguredForIncident({",
    );
    expect(MONITOR_TURNED_OFF).toContain(
      "return MonitorAlert.isAutoResolveConfiguredForAlert({",
    );
    // A monitor's own switch is the same column, saved the same way.
    expect(MonitoringSwitchCopy.cardTitle).toBe("Monitoring");
    expect(MONITOR_SETTINGS_PAGE).toContain(
      "<MonitoringCard monitorId={modelId} />",
    );
    expect(setMonitoring).toContain("await MonitorService.updateBy({");
    expect(turning).toContain(
      "Turning monitoring off also resolves the monitors' open incidents and alerts that are set to auto-resolve, as each monitor would have on recovery. Incidents and alerts declared by hand, or whose criteria do not auto-resolve, stay open. Turning off one monitor's monitoring, on its **Settings** page, does the same.",
    );
  });

  it("changes the monitors, not the group: archived ones are left alone, and the card counts a mix", () => {
    // The group keeps no switch of its own.
    expect(new MonitorGroup().getTableColumns().columns).not.toContain(
      "disableActiveMonitoring",
    );
    expect(setMonitoring).toContain("isArchived: false,");
    expect(setMonitoring).toContain(
      "disableActiveMonitoring: !disableActiveMonitoring,",
    );
    expect(MonitorGroupMonitoringCopy.mixedLine).toBe(
      "Monitoring is off for {{off}} of {{total}} monitors in this group.",
    );
    expect(turning).toContain(
      "The card changes the monitors, not the group: each monitor's own **Monitoring** card shows the change, and a monitor added to the group later keeps its own setting. Archived monitors are left as they are. While only some of the monitors have monitoring off, the card says how many and offers both buttons.",
    );
  });
});

describe("a monitor group on a status page", () => {
  const groupsPage: string = english(MONITOR_GROUPS);
  const showing: string = section(
    groupsPage,
    "## Show a group on a status page",
  );

  it("is added from the page's Resources with Add Monitor, switched to a group while the switch is on", () => {
    // The link under the picker, drawn only while the switch is on.
    const footer: string = between(
      STATUS_PAGE_RESOURCE_PANEL,
      "targetFooterElement: props.isMonitorGroupsFeatureEnabled ? (",
      ") : undefined,",
    );

    expect(footer).toContain("<StatusPageResourceTargetSwitch");
    expect(STATUS_PAGE_RESOURCES_PAGE).toContain(
      "isMonitorGroupsFeatureEnabled={Boolean(\n          props.currentProject?.isFeatureFlagMonitorGroupsEnabled,\n        )}",
    );
    expect(STATUS_PAGE_RESOURCE_TARGET_SWITCH).toContain(
      'translator.translateText("Add a Monitor Group instead.")',
    );
    expect(STATUS_PAGE_RESOURCE_PANEL).toContain('title="Add Monitor"');
    expect(STATUS_PAGE_RESOURCE_PANEL).toContain(
      'submitButtonText="Add Monitor"',
    );
    expect(STATUS_PAGE_RESOURCE_FIELDS).toContain('title: "Monitor Group",');
    expect(showing).toContain(
      "Click **Add Monitor**. Under the monitor dropdown, click **Add a Monitor Group instead.** The dropdown becomes **Monitor Group**.",
    );
    expect(groupsPage).toContain(
      "**Add a Monitor Group instead.** appears in the dialog only while the **Monitor Groups** switch is on for the project.",
    );
  });

  /*
   * Edit resource opens on what the row shows, and its link swaps the
   * picker for that dialog alone (#6540, #6559): the words come from the
   * switch the Edit form draws, and saving clears what the row showed.
   */
  it("points a monitor's row at a group, and back, from Edit resource", () => {
    expect(STATUS_PAGE_RESOURCE_PANEL).toContain('title="Edit resource"');
    expect(STATUS_PAGE_RESOURCE_PANEL).toContain(
      "targetType: getStatusPageResourceTargetType(statusPageResource),",
    );
    expect(STATUS_PAGE_RESOURCE_TARGET_SWITCH).toContain(
      'translator.translateText("Show a Monitor instead.")',
    );
    expect(STATUS_PAGE_RESOURCE_TARGET_SWITCH).toContain(
      'translator.translateText("Show a Monitor Group instead.")',
    );
    expect(STATUS_PAGE_RESOURCE_SERVICE).toContain(
      "RelationIdUtil.stamp(updateData, MONITOR_GROUP_KEYS, null);",
    );
    expect(STATUS_PAGE_RESOURCE_SERVICE).toContain(
      "RelationIdUtil.stamp(updateData, MONITOR_KEYS, null);",
    );
    expect(showing).toContain(
      "A row that shows a monitor can show a group instead: open its **Edit resource**, the pencil on the row, and click **Show a Monitor Group instead.** under the dropdown. On a group's row, **Edit resource** opens with the group picked, and **Show a Monitor instead.** points the row at a monitor. Saving clears what the row showed before: a row shows one monitor or one monitor group, never both.",
    );
  });

  it("names the row after the group until you type a name of your own", () => {
    expect(fieldObject(STATUS_PAGE_RESOURCE_FIELDS, "Display Name")).toContain(
      "The name visitors see on the status page. It follows what you pick above until you type a name of your own.",
    );
    expect(showing).toContain(
      "Pick the group. **Display Name**, the name visitors read, fills in with the group's name until you type one of your own.",
    );
  });

  it("shows the status of the group's monitors that are checked, and Not monitored when none is (#6478)", () => {
    const groupStatuses: string = between(
      STATUS_PAGE_SERVICE,
      "public async getMonitorGroupCurrentStatuses(",
      "\n  }\n",
    );

    /*
     * The status the group has everywhere else: the worst among its checked
     * monitors (getCurrentStatusesForMonitorGroups leaves the frozen ones
     * out), and none when every one of them is off.
     */
    expect(groupStatuses).toContain(
      "MonitorGroupService.getCurrentStatusesForMonitorGroups({",
    );
    expect(groupStatuses).toContain(
      "FrozenMonitorResources.withoutNotMonitoredMonitorGroups({",
    );
    expect(
      between(
        MONITOR_GROUP_SERVICE,
        "public async getCurrentStatusesForMonitorGroups(",
        "\n  }\n",
      ),
    ).toContain("FrozenMonitorResources.withoutFrozenMonitors(");
    expect(
      FrozenMonitorResources.getNotMonitoredResourceIds({
        statusPageResources: [
          { _id: "every-monitor-off", monitorGroupId: "a" },
          { _id: "one-monitor-on", monitorGroupId: "b" },
        ],
        monitorGroupResources: {
          a: [
            { monitor: { disableActiveMonitoring: true } },
            { monitor: { disableActiveMonitoring: true } },
          ],
          b: [
            { monitor: { disableActiveMonitoring: true } },
            { monitor: { disableActiveMonitoring: false } },
          ],
        },
      }),
    ).toEqual(["every-monitor-off"]);
    expect(groupsPage).toContain(
      "- **Its status.** It is the group's: the worst among its monitors whose monitoring is on. When monitoring is off for every one of them, the row shows **Not monitored** and counts toward neither the heading above it nor the page's overall status.",
    );
  });

  it("shows the incidents of the group's monitors, naming the group among the affected resources", () => {
    expect(STATUS_PAGE_INCIDENT_PAGE).toContain(
      "monitorsInGroup[monitorGroupId]! || []",
    );
    expect(groupsPage).toContain(
      "- **Its incidents.** An incident on any monitor in the group appears on the page, with the group named among the affected resources.",
    );
  });

  it("tells a subscriber who picks the group about every monitor in it", () => {
    expect(STATUS_PAGE_RESOURCE_SERVICE).toContain(
      "monitorGroupId: QueryHelper.any(monitorGroupIds),",
    );
    expect(groupsPage).toContain(
      "- **Its subscribers.** A subscriber who picks the group hears about every monitor in it.",
    );
  });

  it("goes with the group: deleting it deletes its rows and memberships, never its monitors", () => {
    expect(
      propertyDecorators(
        STATUS_PAGE_RESOURCE_MODEL,
        "public monitorGroup?: MonitorGroup = undefined;",
      ),
    ).toContain('onDelete: "CASCADE",');
    expect(
      propertyDecorators(
        MONITOR_GROUP_RESOURCE_MODEL,
        "public monitorGroup?: MonitorGroup = undefined;",
      ),
    ).toContain('onDelete: "CASCADE",');
    expect(groupsPage).toContain(
      "> Deleting a monitor group also deletes its row from every status page that shows it. The monitors in the group, and their incidents, are not deleted.",
    );
  });
});

describe("monitor groups through the API and Terraform", () => {
  const groupsPage: string = english(MONITOR_GROUPS);

  it("are /api/monitor-group, and a row of /api/monitor-group-resource for each monitor in one", () => {
    const resourceColumns: Array<string> =
      new MonitorGroupResource().getTableColumns().columns;

    expect(new MonitorGroup().crudApiPath?.toString()).toBe("/monitor-group");
    expect(new MonitorGroupResource().crudApiPath?.toString()).toBe(
      "/monitor-group-resource",
    );
    expect(resourceColumns).toContain("monitorGroupId");
    expect(resourceColumns).toContain("monitorId");
    expect(groupsPage).toContain(
      "A group is `/api/monitor-group`, and each monitor in it is a row of `/api/monitor-group-resource` that pairs a `monitorGroupId` with a `monitorId`.",
    );
  });

  it("are the Terraform resources the Terraform examples page uses", () => {
    const examples: string = english("terraform/examples");

    expect(examples).toContain('resource "oneuptime_monitor_group"');
    expect(examples).toContain('resource "oneuptime_monitor_group_resource"');
    expect(examples).toContain("\n### Monitor group\n");
    expect(groupsPage).toContain(
      "In Terraform they are `oneuptime_monitor_group` and `oneuptime_monitor_group_resource`: see [Monitor group](/docs/terraform/examples#monitor-group).",
    );
  });
});

// ---- Postmortems -------------------------------------------------------------------------

describe("where a postmortem is written", () => {
  const postmortems: string = english(POSTMORTEMS);
  const writing: string = section(postmortems, "## Write a postmortem");

  it("is the incident's Postmortem page, under Investigation in its side menu", () => {
    const investigation: string = between(
      INCIDENT_MENU,
      '<SideMenuSection title="Investigation">',
      "</SideMenuSection>",
    );

    expect(investigation).toContain('title: "Postmortem",');
    expect(postmortems).toContain(
      "They are on the incident's **Postmortem** page, under **Investigation** in its side menu.",
    );
    expect(writing).toContain(
      "Open the incident, then click **Postmortem** under **Investigation** in its side menu.",
    );
  });

  it("is the Postmortem card for what it says, with its comments and versions, and the Publishing card under it", () => {
    const publishingCard: string = POSTMORTEM_PAGE.slice(
      POSTMORTEM_PAGE.indexOf("<CardModelDetail<Incident>"),
    );

    expectLabelDeclared(POSTMORTEM_WORKSPACE, "POSTMORTEM_TITLE", "Postmortem");
    expect(POSTMORTEM_WORKSPACE).toContain("title={POSTMORTEM_TITLE}");
    expect(POSTMORTEM_WORKSPACE).toContain("<PostmortemCommentsPanel");
    // Its earlier versions, from the card's ⋯.
    expect(POSTMORTEM_MORE_MENU).toContain("text={VERSION_HISTORY}");
    expect(POSTMORTEM_WORKSPACE).toContain("onOpenHistory={");
    expectLabelDeclared(POSTMORTEM_PAGE, "PUBLISHING_TITLE", "Publishing");
    expect(POSTMORTEM_PAGE).toContain("title: PUBLISHING_TITLE,");
    // The postmortem first, then its publishing.
    expect(POSTMORTEM_PAGE.indexOf("<PostmortemWorkspace")).toBeGreaterThan(-1);
    expect(
      POSTMORTEM_PAGE.indexOf("<CardModelDetail<Incident>"),
    ).toBeGreaterThan(POSTMORTEM_PAGE.indexOf("<PostmortemWorkspace"));
    expect(publishingCard).toContain('title: "Postmortem Attachments",');
    expect(publishingCard).toContain(
      'title: "Postmortem visible on Status Page?",',
    );
    expect(postmortems).toContain(
      "What it says is on the **Postmortem** card, with its comments and its earlier versions; its attachments and the status page are on the **Publishing** card under it.",
    );
  });

  it("keeps what it says as the incident's postmortem note, in Markdown", () => {
    const writeBack: string = between(
      POSTMORTEM_DOCUMENT_SERVICE,
      "public async writeBack(",
      "public async closeEditingSession(",
    );

    expect(writeBack).toContain(
      "const markdown: string = yDocToMarkdown(document);",
    );
    expect(compact(writeBack)).toContain(
      compact(
        "await IncidentService.updateOneById({\n            id: data.incidentId,\n            data: {\n              postmortemNote: markdown,\n            },",
      ),
    );
    expect(postmortems).toContain(
      "A postmortem has three parts, all on the incident: what it says, which your team writes together and OneUptime keeps as the incident's postmortem note, in Markdown; its attachments, such as screenshots and reports; and whether it is on your status page.",
    );
  });

  it("opens on its status and owners, then the facts it is written from, read off the incident, how long it lasted only where that is not its time to resolve", () => {
    // The facts of an incident through these states, each so many minutes after 10:00.
    const factsThrough: (
      states: Array<[string, number]>,
    ) => PostmortemKeyFacts = (
      states: Array<[string, number]>,
    ): PostmortemKeyFacts => {
      return getPostmortemKeyFacts({
        declaredAt: new Date(Date.UTC(2026, 10, 2, 10, 0)),
        timelines: states.map(
          (state: [string, number]): { stateId: string; startsAt: Date } => {
            return {
              stateId: state[0],
              startsAt: new Date(Date.UTC(2026, 10, 2, 10, state[1])),
            };
          },
        ),
        acknowledgedStateIds: ["acknowledged"],
        resolvedStateIds: ["resolved"],
      });
    };
    const card: string = between(
      POSTMORTEM_WORKSPACE,
      'data-testid="postmortem-workspace"',
      "<PostmortemCommentsPanel",
    );

    // The summary, then the facts, then the postmortem itself.
    expect(card.indexOf("{props.summary}")).toBeGreaterThan(-1);
    expect(card.indexOf("<PostmortemKeyFactsStrip")).toBeGreaterThan(
      card.indexOf("{props.summary}"),
    );
    expect(card.indexOf("{renderDocument()}")).toBeGreaterThan(
      card.indexOf("<PostmortemKeyFactsStrip"),
    );
    expect(compact(POSTMORTEM_PAGE)).toContain(
      compact("summary={\n          <PostmortemSummary"),
    );
    expect(POSTMORTEM_SUMMARY).toContain('<DetailFieldLabel title="Status" />');
    expect(POSTMORTEM_SUMMARY).toContain('<DetailFieldLabel title="Owners" />');
    expectLabelDeclared(POSTMORTEM_KEY_FACTS, "STARTED", "Started");
    expectLabelDeclared(POSTMORTEM_KEY_FACTS, "LASTED", "Lasted");
    // The facts in the order the strip draws them.
    expect(
      Array.from(POSTMORTEM_KEY_FACTS.matchAll(/\n\s+label: ([^,\n]+),/g)).map(
        (match: RegExpMatchArray): string => {
          return match[1] as string;
        },
      ),
    ).toEqual([
      '"Severity"',
      "STARTED",
      '"Time to acknowledge"',
      '"Time to resolve"',
      "LASTED",
    ]);
    expect(compact(POSTMORTEM_KEY_FACTS)).toContain(
      compact('id: "duration",\n      label: LASTED,'),
    );

    const open: PostmortemKeyFacts = factsThrough([
      ["created", 0],
      ["acknowledged", 5],
    ]);
    const resolvedOnce: PostmortemKeyFacts = factsThrough([
      ["created", 0],
      ["acknowledged", 5],
      ["resolved", 30],
    ]);
    const resolvedAgain: PostmortemKeyFacts = factsThrough([
      ["created", 0],
      ["acknowledged", 5],
      ["resolved", 30],
      ["created", 60],
      ["resolved", 120],
    ]);

    // Still open: how long it has lasted so far, which nothing else says.
    expect(open.isResolved).toBe(false);
    expect(open.durationEndsAt).toBeUndefined();
    expectLabelDeclared(POSTMORTEM_KEY_FACTS, "ONGOING", "{{duration}} so far");
    expect(compact(POSTMORTEM_KEY_FACTS)).toContain(
      compact("translator.translateTemplate(ONGOING, {"),
    );
    // Resolved once: it lasted its time to resolve.
    expect(resolvedOnce.isResolved).toBe(true);
    expect(resolvedOnce.durationEndsAt?.getTime()).toBe(
      resolvedOnce.resolvedAt?.getTime(),
    );
    // Reopened and resolved again: it lasted longer than its time to resolve.
    expect(resolvedAgain.resolvedAt?.toISOString()).toBe(
      "2026-11-02T10:30:00.000Z",
    );
    expect(resolvedAgain.durationEndsAt?.toISOString()).toBe(
      "2026-11-02T12:00:00.000Z",
    );
    // So the strip shows Lasted only where its end is not the first resolution.
    expect(compact(POSTMORTEM_KEY_FACTS)).toContain(
      compact(
        "const isLastedItsOwn: boolean = Boolean(\n    !keyFacts.isResolved ||\n      !keyFacts.resolvedAt ||\n      !keyFacts.durationEndsAt ||\n      keyFacts.durationEndsAt.getTime() !== keyFacts.resolvedAt.getTime(),\n  );",
      ),
    );
    expect(compact(POSTMORTEM_KEY_FACTS)).toContain(
      compact('return fact.id !== "duration" || isLastedItsOwn;'),
    );
    expect(POSTMORTEM_KEY_FACTS).toContain("{shown.map(");
    expect(writing).toContain(
      "The **Postmortem** card shows the postmortem's **Status** and **Owners**, then, under them, the facts it is written from, read off the incident: its **Severity**, when it **Started**, and its **Time to acknowledge** and **Time to resolve**. While the incident is still open, they also show how long it has **Lasted** so far. Once it is resolved, they show **Lasted** only if it was reopened and resolved again, because otherwise it equals the time to resolve.",
    );
  });

  it("formats the words selected from the menu over them, and adds blocks with /: the incident's timeline, oldest first, or the sections to fill in", () => {
    const blocks: ReturnType<typeof getPostmortemSlashCommands> =
      getPostmortemSlashCommands({
        insertTimeline: (): void => {},
        insertSections: (): void => {},
      });
    const timeline: DocumentNode | null = getTimelineTable({
      events: [
        { at: new Date("2026-11-02T10:30:00Z"), text: "Moved to Resolved" },
        { at: new Date("2026-11-02T10:00:00Z"), text: "Moved to Acknowledged" },
      ],
      timeHeading: "Time",
      eventHeading: "Event",
      formatTime: (date: Date): string => {
        return date.toISOString();
      },
    });

    // The / menu is these blocks, the postmortem's own first.
    expect(POSTMORTEM_WORKSPACE).toContain(
      "return getPostmortemSlashCommands({",
    );
    expect(
      blocks.slice(0, 2).map((block: { title: string }): string => {
        return block.title;
      }),
    ).toEqual(["Incident Timeline", "Postmortem Sections"]);
    expectLabelDeclared(
      POSTMORTEM_SLASH_COMMANDS,
      "INCIDENT_TIMELINE_HELP",
      "The incident's state changes and notes, as a table.",
    );
    // The timeline as a table, oldest first, whatever order its moments come in.
    expect(timeline?.type).toBe(DocumentNodeType.Table);
    expect(tableRowTexts(timeline)).toEqual([
      ["Time", "Event"],
      ["2026-11-02T10:00:00.000Z", "Moved to Acknowledged"],
      ["2026-11-02T10:30:00.000Z", "Moved to Resolved"],
    ]);
    // The sections, from the summary to the lessons learned, each with what goes there.
    expect(POSTMORTEM_TEMPLATE_SECTIONS[0]?.heading).toBe("Summary");
    expect(
      POSTMORTEM_TEMPLATE_SECTIONS[POSTMORTEM_TEMPLATE_SECTIONS.length - 1]
        ?.heading,
    ).toBe("Lessons Learned");

    for (const templateSection of POSTMORTEM_TEMPLATE_SECTIONS) {
      expect(templateSection.prompt.trim()).not.toBe("");
    }

    // No toolbar: the editor draws a menu over the words selected.
    expect(COLLABORATIVE_EDITOR).toContain("<SelectionMenu");
    expect(COLLABORATIVE_EDITOR).not.toContain("EditorToolbar");
    // Shown while words are selected: over them, under them on a touch screen.
    expect(compact(SELECTION_MENU)).toContain(
      compact("((props.isLinkOpen && canFormat) || isSelectingWords(editor));"),
    );
    expect(SELECTION_MENU).toContain(
      'side={isTouchScreen() ? "bottom" : "top"}',
    );
    /*
     * Its marks, in order, then a link, for someone who may write it - each
     * as English draws it: Bold is bold text's own key, worded apart from
     * the status page's Bold theme (MeaningKeys).
     */
    expect(
      Array.from(
        between(
          SELECTION_MENU,
          "export const getSelectionActions",
          "// Keeps the editor's focus",
        ).matchAll(/\n\s+label: "([^"]+)",/g),
      ).map((match: RegExpMatchArray): string => {
        return withMeaningKeyAsItsWord(match[1] as string);
      }),
    ).toEqual(["Bold", "Italic", "Strikethrough", "Code"]);
    expect(SELECTION_MENU).toContain('label: "Bold (text formatting)",');
    expect(getWordOfMeaningKey("Bold (text formatting)")).toBe("Bold");
    expect(SELECTION_MENU).toContain('label="Link"');
    expect(compact(SELECTION_MENU)).toContain(
      compact("const canFormat: boolean = props.isEditable;"),
    );
    expect(compact(SELECTION_MENU)).toContain(
      compact(
        "{canFormat ? (\n              <>\n                {getSelectionActions().map(",
      ),
    );
    // Headings, lists, task lists, tables and quotes are blocks of the / menu.
    expect(
      blocks.map((block: { title: string }): string => {
        return block.title;
      }),
    ).toEqual(
      expect.arrayContaining([
        "Heading 1",
        "Bullet List",
        "Task List",
        "Table",
        "Quote",
      ]),
    );
    expect(writing).toContain(
      "Select words to format them: a menu over them, or under them on a touch screen, offers **Bold**, **Italic**, **Strikethrough**, **Code** and **Link**. Headings, lists, task lists, tables and quotes are blocks.",
    );
    expect(writing).toContain(
      "Type `/` to add a block: **Incident Timeline** puts in the incident's state changes and notes as a table, oldest first, and **Postmortem Sections** the sections a postmortem answers, from the summary to the lessons learned, each with a line that says what goes there.",
    );
  });

  it("follows a link from the card under it, with Ctrl+click (⌘+click), a middle click or Alt+Enter, and with a click for whoever may only read it (#13701)", () => {
    // The card under the link the caret is in: its address, then Edit Link and Remove Link.
    expect(SELECTION_MENU).toContain(
      'export const EDIT_LINK: string = translationKey("Edit Link");',
    );
    expect(SELECTION_MENU).toContain(
      'export const REMOVE_LINK: string = translationKey("Remove Link");',
    );
    const card: string = between(
      SELECTION_MENU,
      "const renderLinkCard:",
      "const canFormat: boolean = props.isEditable;",
    );
    expect(card).toContain('side="bottom"');
    expect(card).toContain("label={EDIT_LINK}");
    expect(card).toContain("label={REMOVE_LINK}");
    // Remove Link takes the link off its words, which stay.
    expect(card).toContain("editor.chain().focus().unsetLink().run();");
    // The address opens the link in a new tab, cut loose from the page.
    const address: string = between(
      SELECTION_MENU,
      "const renderLinkAddress:",
      "const renderLinkCard:",
    );
    expect(address).toContain('target="_blank"');
    expect(address).toContain('rel="noopener noreferrer"');
    // For whoever may write the postmortem: a viewer's click is the browser's.
    expect(
      compact(
        between(
          SELECTION_MENU,
          "const getLinkOnCard:",
          "return getLinkAtCaret",
        ),
      ),
    ).toContain(compact("!canFormat ||"));

    // Ctrl+click (Cmd+click on a Mac), a middle click, and Alt+Enter, in a new tab.
    expect(COLLABORATIVE_EDITOR_EXTENSIONS).toContain(
      "extensions.push(OpenLinks);",
    );
    expect(compact(OPEN_LINKS)).toContain(
      compact("if (event.button === 1) {\n    return true;\n  }"),
    );
    expect(compact(OPEN_LINKS)).toContain(
      compact("(isApplePlatform ? event.metaKey : event.ctrlKey)"),
    );
    expect(compact(OPEN_LINKS)).toContain(
      compact('event.key === "Enter" &&\n    event.altKey &&'),
    );
    expect(OPEN_LINKS).toContain(
      'window.open(address, "_blank", "noopener,noreferrer");',
    );
    expect(OPEN_LINKS).toContain(
      "if (!view.editable || !isOpenLinkPress(event)) {",
    );
    // A viewer's click: every link the editor draws opens in a new tab.
    expect(compact(COLLABORATIVE_EDITOR_EXTENSIONS)).toContain(
      compact(
        'rel: "noopener noreferrer nofollow",\n          target: "_blank",',
      ),
    );

    expect(writing).toContain(
      "To follow a link, click it: a card under it shows where it goes, and clicking the address opens it in a new tab. Beside the address, **Edit Link** changes where it goes and **Remove Link** leaves its words as plain text. Ctrl+click (⌘+click on a Mac) or a middle click opens a link at once, as does Alt+Enter (⌥↵ on a Mac) with the cursor in it. Anyone who can only read the postmortem opens a link with a click.",
    );
  });

  it("offers Start with under an empty postmortem to whoever may write it: the same blocks, a template and an AI draft", () => {
    const quickStart: string = between(
      POSTMORTEM_WORKSPACE,
      "const renderQuickStart:",
      "\n  return (\n    <>",
    );

    expectLabelDeclared(POSTMORTEM_WORKSPACE, "START_WITH", "Start with");
    expect(compact(quickStart)).toContain(
      compact(
        "if (!isEmpty || !isDocumentWritable || !editor) {\n      return <></>;\n    }",
      ),
    );
    expect(
      Array.from(quickStart.matchAll(/title=\{([A-Z_]+)\}/g)).map(
        (match: RegExpMatchArray): string => {
          return match[1] as string;
        },
      ),
    ).toEqual([
      "STANDARD_SECTIONS",
      "APPLY_TEMPLATE",
      "GENERATE_WITH_AI",
      "INSERT_INCIDENT_TIMELINE",
    ]);
    expectLabelDeclared(
      POSTMORTEM_SLASH_COMMANDS,
      "STANDARD_SECTIONS",
      "Postmortem Sections",
    );
    // Under the postmortem.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact("{renderDocument()}\n              {renderQuickStart()}"),
    );
    expect(writing).toContain(
      "While the postmortem is empty, **Start with**, under it, offers the same, and a template or a draft by OneUptime AI: see [Start from a template or an AI draft](#start-from-a-template-or-an-ai-draft).",
    );
  });

  it("is written by everyone who has it open at once, its header saying who is there and whether the edits are kept", () => {
    const statusLook: string = between(
      DOCUMENT_PRESENCE,
      "export const getDocumentStatusLook",
      "export const DocumentSaveStatus",
    );

    const presence: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        "const presence: ReactElement = (",
        "const commentsToggle:",
      ),
    );

    // Each writer's cursor, by their name.
    expect(POSTMORTEM_WORKSPACE).toContain(
      "user: { name: person.name, color: person.color },",
    );
    // Who else has it open, and whether the edits are kept, in the card's header.
    expect(presence).toContain(compact("<DocumentPeople people={people} />"));
    expect(presence).toContain(
      compact("<DocumentSaveStatus state={syncState} />"),
    );
    expect(POSTMORTEM_WORKSPACE).toContain("rightElement={presence}");
    expect(compact(statusLook)).toContain(
      compact(
        'case DocumentSyncStatus.Saving:\n      return {\n        icon: IconProp.ArrowPath,\n        label: "Saving…",',
      ),
    );
    expect(compact(statusLook)).toContain(
      compact(
        'case DocumentSyncStatus.Saved:\n      return {\n        icon: IconProp.CheckCircle,\n        label: "Saved",',
      ),
    );
    expect(writing).toContain(
      "Everyone who has the postmortem open can write it at the same time: each edit shows for the others as it is typed, with the writer's cursor and name. The card's header shows who else has it open, and whether your edits are kept: **Saving…**, then **Saved**.",
    );
  });

  it("is written full screen from Full Screen beside the card's ⋯ or in it, under a bar that keeps who is there, the saving, the comments and the ⋯, and left by Exit Full Screen or Esc", () => {
    const header: string = compact(
      between(POSTMORTEM_WORKSPACE, "buttons={[", 'id="incident-postmortem"'),
    );
    const toggle: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        "const fullScreenToggle:",
        "const incidentName:",
      ),
    );
    const bar: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        "const renderFullScreenBar:",
        "const renderDocument:",
      ),
    );
    const keys: string = between(
      POSTMORTEM_FULL_SCREEN_KEYS,
      "export function getPostmortemFullScreenKeyAction(",
      "return PostmortemFullScreenKeyAction.Exit;",
    );

    expectLabelDeclared(POSTMORTEM_MORE_MENU, "FULL_SCREEN", "Full Screen");
    expectLabelDeclared(
      POSTMORTEM_MORE_MENU,
      "EXIT_FULL_SCREEN",
      "Exit Full Screen",
    );
    // The square beside the ⋯ in the card's header, for anyone who reads it...
    expect(header).toContain(
      compact("buttons={[commentsToggle, fullScreenToggle, moreMenu]}"),
    );
    expect(toggle).toContain(compact("icon={IconProp.Expand}"));
    expect(toggle).toContain(compact("ariaLabel={FULL_SCREEN}"));
    expect(toggle).not.toContain("isDisabled");
    // ...and the last item of the ⋯.
    expect(compact(POSTMORTEM_MORE_MENU)).toContain(
      compact("text={props.isFullScreen ? EXIT_FULL_SCREEN : FULL_SCREEN}"),
    );
    expect(POSTMORTEM_MORE_MENU.indexOf('key="full-screen"')).toBeGreaterThan(
      POSTMORTEM_MORE_MENU.indexOf('key="download-markdown"'),
    );
    expect(
      POSTMORTEM_MORE_MENU.indexOf(
        "items.push(",
        POSTMORTEM_MORE_MENU.indexOf('key="full-screen"'),
      ),
    ).toBe(-1);
    expect(POSTMORTEM_WORKSPACE).toContain(
      "onToggleFullScreen={isFullScreen ? fullScreen.exit : fullScreen.enter}",
    );
    // The bar: the incident named, who is there, the saving, the comments and the ⋯.
    expect(bar).toContain(compact("{incidentName}"));
    expect(bar).toContain(compact("{presence}"));
    expect(bar).toContain(compact("{commentsToggle}"));
    expect(bar).toContain(compact("{moreMenu}"));
    // The comments beside it on a wide screen, held in view as it scrolls.
    expect(POSTMORTEM_WORKSPACE).toContain("lg:sticky lg:top-6");
    // Nothing opened again: the same card, its header hidden under the bar.
    expect(POSTMORTEM_WORKSPACE).toContain("isHeaderHidden={isFullScreen}");
    // The words being read stay where they were on the screen.
    expect(POSTMORTEM_FULL_SCREEN).toContain(
      "scroller.scrollTop += now - before;",
    );
    // Exit Full Screen, and Esc, which does the same...
    expect(toggle).toContain(compact("title={EXIT_FULL_SCREEN}"));
    expect(toggle).toContain(compact('shortcutHint="Esc"'));
    expect(keys).toContain(
      'if (event.key !== "Escape" && event.key !== "Esc") {',
    );
    // ...unless a menu, a dialog or the / list took it first.
    expect(keys).toContain("event.defaultPrevented ||");
    expect(keys).toContain(
      "if (data.hasOpenLayer || data.isBrowserFullScreen) {",
    );
    expect(writing).toContain(
      "To write with nothing else on the screen, click **Full Screen**, the square button beside the **⋯** in the card's header, or in the **⋯** menu. The postmortem then fills the window, under a bar that names the incident and keeps in view who else has it open, whether your edits are kept, the comments and the **⋯** menu. On a wide screen, the comments stay beside the postmortem as you scroll. Nothing is opened again on the way in or out: the words you were reading stay where they were, and so does a comment you were writing. **Exit Full Screen**, or Esc, brings it back to the page; an Esc that closes a menu, a dialog or the `/` list does only that. Anyone who can read the postmortem can read it full screen.",
    );
  });

  it("takes its files on the Publishing card, through Edit Publishing", () => {
    expectLabelDeclared(POSTMORTEM_PAGE, "EDIT_PUBLISHING", "Edit Publishing");
    expect(POSTMORTEM_PAGE).toContain("editButtonText={EDIT_PUBLISHING}");
    expect(POSTMORTEM_PAGE).toContain(
      "formFields={INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS}",
    );
    expect(INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS[0]?.title).toBe(
      "Postmortem Attachments",
    );
    expect(compact(CARD_MODEL_DETAIL)).toContain(
      compact("submitButtonText={`Save Changes`}"),
    );
    expect(writing).toContain(
      "Screenshots, reports and timelines go on the **Publishing** card, under the postmortem: click **Edit Publishing**, add them under **Postmortem Attachments**, and click **Save Changes**.",
    );
  });

  it("keeps each edit as it is typed, with no Save button, and writes the note three seconds after the typing pauses, 20 at most", () => {
    expect(POSTMORTEM_WORKSPACE).not.toContain("Save Changes");
    expect(POSTMORTEM_PAGE).not.toContain("Edit Postmortem Note");
    expect(POSTMORTEM_DOCUMENT_SERVICE).toContain(
      "export const POSTMORTEM_WRITE_BACK_QUIET_MS: number = 3000;",
    );
    expect(POSTMORTEM_DOCUMENT_SERVICE).toContain(
      "export const POSTMORTEM_WRITE_BACK_MAX_WAIT_MS: number = 20000;",
    );
    expect(compact(POSTMORTEM_COLLABORATION)).toContain(
      compact(
        "Math.min(\n        POSTMORTEM_WRITE_BACK_QUIET_MS,\n        firstScheduledAt + POSTMORTEM_WRITE_BACK_MAX_WAIT_MS - now,\n      )",
      ),
    );
    expect(postmortems).toContain(
      "There is no Save button: each edit is kept as it is typed. The incident's postmortem note follows three seconds after the typing pauses, and at least every 20 seconds while it goes on, so the status page, OneUptime AI and the API read what your team wrote.",
    );
  });

  it("moves a postmortem not started to Draft once its first words are written back", () => {
    const statuses: Array<Record<string, unknown>> = defaultStatusRows();
    const move: string = between(
      INCIDENT_SERVICE,
      "Writing the postmortem's first note moves it to the draft status",
      "const shouldRefreshReminders",
    );

    expect(
      (
        PostmortemStatusUtil.getAutomaticMove({
          statuses: statuses,
          stored: { postmortemNote: "", showPostmortemOnStatusPage: false },
          written: { postmortemNote: "## What happened" },
          statusIdBefore: "status-1",
        }) as Record<string, unknown> | null
      )?.["name"],
    ).toBe("Draft");
    // The editor's write-back moves it as any write of the note does.
    expect(move).toContain("await this.movePostmortemStatusAfterUpdate({");
    expect(move).not.toContain("PostmortemEditor");
    expect(postmortems).toContain(
      "The first words move the postmortem's status from **Not Started** to **Draft**: see [How a postmortem moves](#how-a-postmortem-moves).",
    );
  });

  it("records an editing session that changed it once, in the feed and its chat channel, after two quiet minutes, and keeps it as a version", () => {
    const closed: string = between(
      POSTMORTEM_COLLABORATION,
      "private static async onEditingSessionClosed(",
      "private static unrefTimer(",
    );
    const feedItem: string = between(
      INCIDENT_SERVICE,
      "public async writePostmortemNoteFeedItem(",
      "public async getIncidentLinkInDashboard(",
    );
    const noteChanged: string = between(
      INCIDENT_SERVICE,
      "if (IncidentPostmortemPublication.isNoteChanged(comparison)) {",
      "const action: PostmortemNotificationAction =",
    );

    expect(POSTMORTEM_DOCUMENT_SERVICE).toContain(
      "export const POSTMORTEM_EDITING_SESSION_IDLE_MS: number = 2 * 60 * 1000;",
    );
    // A session that changed nothing leaves nothing.
    expect(compact(closed)).toContain(
      compact(
        "if (closed.markdown === closed.markdownBefore) {\n      return;\n    }",
      ),
    );
    expect(closed).toContain(
      "await IncidentService.writePostmortemNoteFeedItem({",
    );
    expect(closed).toContain(
      "await IncidentPostmortemVersionService.keepEditingSessionVersion({",
    );
    // One entry, posted to the incident's channels.
    expect(feedItem).toContain(
      "incidentFeedEventType: IncidentFeedEventType.PostmortemNote,",
    );
    expect(feedItem).toContain("sendWorkspaceNotification: true,");
    // One line and a link to the postmortem, never the note itself (#13778).
    expect(feedItem).toContain("Service.getPostmortemNoteFeedMarkdown({");
    expect(feedItem).not.toContain("FeedMarkdown.asMarkdown(data.note)");
    expect(
      readPackageFile("Common/Server/Services/IncidentService.ts"),
    ).toContain("[View postmortem](${postmortemLink})");
    // Never one per write-back of the editor.
    expect(compact(noteChanged)).toContain(
      compact(
        "if (!data.isWrittenByPostmortemEditor) {\n        await this.writePostmortemNoteFeedItem({",
      ),
    );
    // Nobody on the status page hears of an unpublished postmortem's edits.
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: {
          showPostmortemOnStatusPage: false,
          postmortemNote: "What happened",
        },
        written: { postmortemNote: "What happened, and why" },
      }),
    ).toBe(PostmortemNotificationAction.None);
    expect(postmortems).toContain(
      "An editing session ends once nobody has edited the postmortem for two minutes. A session that changed it is recorded once in the incident's feed, and posted to the incident's Slack or Microsoft Teams channel when it has one. The entry is one line with a link to the postmortem, rather than the postmortem itself. It is kept as a version too: see [Version history](#version-history). While the postmortem is not published, no status page subscriber hears about it.",
    );
  });

  it("is written by the roles that edit incidents, and read as it is written by whoever reads the incident", () => {
    const incident: Incident = new Incident();
    const access: ColumnAccessControl | null =
      incident.getColumnAccessControlFor("postmortemNote");
    const roles: Array<string> = rolesOf(access?.update || []);

    expect(roles).toEqual([
      "Project Owner",
      "Project Admin",
      "Project Member",
      "Incident Admin",
      "Incident Member",
    ]);
    expect(customPermissionsOf(access?.update || [])).toEqual([
      "Edit Incident",
    ]);
    expect([...(access?.read || [])].sort()).toEqual(
      [...incident.getReadPermissions()].sort(),
    );
    // The live postmortem: joined by whoever reads the incident, written by whoever may write its note.
    expect(POSTMORTEM_COLLABORATION).toContain(
      "access: IncidentService.getRealtimeReadAccess(),",
    );
    expect(POSTMORTEM_COLLABORATION).toContain(
      '{ postmortemNote: "" } as QueryDeepPartialEntity<Incident>,',
    );
    expectLabelDeclared(DOCUMENT_PRESENCE, "VIEW_ONLY", "View only");
    expect(postmortems).toContain(
      `Writing a postmortem takes the ${listedPlainly(roles, "or")} role, or a custom role with the Edit Incident permission. Anyone who can read the incident can read its postmortem. Someone who cannot write it sees **View only** in the card's header, and the postmortem as it is written.`,
    );
  });

  it("says Offline while the page is away, sending its edits once it is back, and Not saved, with why, for edits OneUptime did not keep", () => {
    const troubleshooting: string = section(postmortems, "## Troubleshooting");
    const statusLook: string = compact(
      between(
        DOCUMENT_PRESENCE,
        "export const getDocumentStatusLook",
        "export const DocumentSaveStatus",
      ),
    );

    // Offline: what is written here is sent once the page joins again.
    expect(statusLook).toContain(
      compact(
        'case DocumentSyncStatus.Offline:\n      return {\n        icon: IconProp.NoSignal,\n        label: "Offline",\n        note: OFFLINE_NOTE,',
      ),
    );
    expectLabelDeclared(
      DOCUMENT_PRESENCE,
      "OFFLINE_NOTE",
      "Your edits are kept here and sync when you are back online.",
    );
    expect(DOCUMENT_SYNC_SESSION).toContain(
      "const missing: Uint8Array = Y.encodeStateAsUpdate(",
    );
    expect(compact(DOCUMENT_SYNC_SESSION)).toContain(
      compact(
        "if (answer.canEdit && hasSomethingToSend) {\n      this.pendingUpdate = missing;\n    }",
      ),
    );
    // Not saved: no longer allowed to change it, or too large - in its tooltip.
    expect(statusLook).toContain(
      compact(
        'label: "Not saved",\n      note: NOT_SAVED_NO_LONGER_EDITABLE_NOTE,',
      ),
    );
    expect(statusLook).toContain(
      compact('label: "Not saved",\n            note: TOO_LARGE_NOTE,'),
    );
    expectLabelDeclared(
      DOCUMENT_PRESENCE,
      "NOT_SAVED_NO_LONGER_EDITABLE_NOTE",
      "You can no longer change this postmortem, so your latest edits were not saved.",
    );
    expectLabelDeclared(
      DOCUMENT_PRESENCE,
      "TOO_LARGE_NOTE",
      "This postmortem is too large to keep editing. Remove some of it to save again.",
    );
    expect(compact(DOCUMENT_PRESENCE)).toContain(
      compact("return <Tooltip text={look.note}>{content}</Tooltip>;"),
    );
    // Copy as Markdown copies the page's own copy, the edits not kept included.
    expect(
      compact(
        between(POSTMORTEM_WORKSPACE, "const getMarkdown:", "const showError:"),
      ),
    ).toContain(compact("return yDocToMarkdown(session.document);"));
    expect(troubleshooting).toContain(
      ":::details The postmortem says Offline or Not saved\n**Offline** means the page lost its connection to OneUptime. Keep writing: your edits stay on the page and are sent once it is back, when it says **Saved** again. **Not saved** means OneUptime did not keep your latest edits: you can no longer change the postmortem, or it is too large to keep, and its tooltip says which. Before you leave the page, copy what you wrote with **Copy as Markdown**. A postmortem too large to keep saves again once you remove some of it.\n:::",
    );
  });
});

/*
 * The discussion of a postmortem (#12073) and its @mentions (#12074): the
 * Comments panel beside it, its threads on words or on all of it, and who
 * is told about a mention, when and how.
 */
describe("commenting on a postmortem and mentioning people", () => {
  const postmortems: string = english(POSTMORTEMS);
  const commenting: string = section(
    postmortems,
    "## Comment and mention people",
  );
  const comment: IncidentPostmortemComment = new IncidentPostmortemComment();
  const writingRoles: Array<string> = [
    "Project Owner",
    "Project Admin",
    "Project Member",
    "Incident Admin",
    "Incident Member",
  ];

  // A comment as the panel reads it: by its id, when it was written, and whether it is resolved.
  function postmortemComment(data: {
    minute: number;
    isResolved?: boolean;
  }): IncidentPostmortemComment {
    const made: IncidentPostmortemComment = new IncidentPostmortemComment();
    made._id = ObjectID.generate().toString().toLowerCase();
    made.createdAt = new Date(Date.UTC(2026, 10, 2, 10, data.minute));
    made.isResolved = Boolean(data.isResolved);

    return made;
  }

  function threadIds(threads: Array<PostmortemCommentThread>): Array<string> {
    return threads.map((thread: PostmortemCommentThread): string => {
      return thread.root._id as string;
    });
  }

  it("is the Comments panel, beside the postmortem on a wide screen and under it otherwise, shown while threads are open and by the button in the card's header", () => {
    const toggle: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        'key="postmortem-comments-toggle"',
        "<PostmortemMoreMenu",
      ),
    );

    expectLabelDeclared(
      POSTMORTEM_COMMENTS_PANEL,
      "COMMENTS_TITLE",
      "Comments",
    );
    expect(
      between(
        POSTMORTEM_WORKSPACE,
        "xl:grid-cols-[minmax(0,1fr)_20rem]",
        "</Card>",
      ),
    ).toContain("<PostmortemCommentsPanel");
    // Shown while threads are open, until the reader shows or hides it.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "const openThreadCount: number = comments.comments.filter(\n    (comment: IncidentPostmortemComment): boolean => {\n      return !comment.threadId && !comment.isResolved;\n    },\n  ).length;",
      ),
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "const isCommentsOpen: boolean =\n    Boolean(pendingComment) ||\n    (commentsChoice === null ? openThreadCount > 0 : commentsChoice);",
      ),
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        '{isCommentsOpen ? (\n              <div\n                id="postmortem-comments"',
      ),
    );
    // The button in the card's header: the open threads counted, Show comments or Hide comments.
    expectLabelDeclared(
      POSTMORTEM_COMMENTS_PANEL,
      "SHOW_COMMENTS",
      "Show comments",
    );
    expectLabelDeclared(
      POSTMORTEM_COMMENTS_PANEL,
      "HIDE_COMMENTS",
      "Hide comments",
    );
    expect(toggle).toContain(
      compact(
        "title={\n              openThreadCount > 0\n                ? translator.formatNumber(openThreadCount)\n                : undefined\n            }",
      ),
    );
    expect(toggle).toContain(
      compact("tooltip={isCommentsOpen ? HIDE_COMMENTS : SHOW_COMMENTS}"),
    );
    expect(toggle).toContain(compact("setCommentsChoice(!isCommentsOpen);"));
    expect(commenting).toContain(
      "**Comments**, beside the postmortem on a wide screen and under it otherwise, lists the open threads: those on the postmortem's words in the order the words come, then those on the whole postmortem. It is shown while threads are open, and the button in the card's header that counts them, **Show comments** or **Hide comments**, shows and hides it.",
    );
  });

  it("lists the open threads on words in the order the words come, then those on the whole postmortem", () => {
    const onTheWholePostmortem: IncidentPostmortemComment = postmortemComment({
      minute: 1,
    });
    const onLaterWords: IncidentPostmortemComment = postmortemComment({
      minute: 2,
    });
    const onEarlierWords: IncidentPostmortemComment = postmortemComment({
      minute: 3,
    });
    const resolved: IncidentPostmortemComment = postmortemComment({
      minute: 4,
      isResolved: true,
    });
    const threads: PostmortemCommentThreads = groupCommentThreads({
      comments: [onTheWholePostmortem, onLaterWords, onEarlierWords, resolved],
      positions: new Map<string, number>([
        [onEarlierWords._id as string, 5],
        [onLaterWords._id as string, 40],
      ]),
    });

    expect(threadIds(threads.open)).toEqual([
      onEarlierWords._id,
      onLaterWords._id,
      onTheWholePostmortem._id,
    ]);
    expect(threadIds(threads.resolved)).toEqual([resolved._id]);
    expect(POSTMORTEM_COMMENTS_PANEL).toContain(
      "{threads.open.map(renderThread)}",
    );
  });

  it("comments on selected words from the menu over them, their words highlighted while the thread is open", () => {
    expectLabelDeclared(SELECTION_MENU, "COMMENT_ON_SELECTION", "Comment");
    // In the menu while words are selected, for whoever may comment.
    expect(compact(SELECTION_MENU)).toContain(
      compact(
        "const isShown: boolean =\n    (canFormat || canComment) &&\n    ((props.isLinkOpen && canFormat) || isSelectingWords(editor));",
      ),
    );
    expect(compact(SELECTION_MENU)).toContain(
      compact("const canComment: boolean = Boolean(props.onComment);"),
    );
    expect(compact(COLLABORATIVE_EDITOR)).toContain(
      compact("onComment={props.onComment ? requestComment : undefined}"),
    );
    expect(POSTMORTEM_WORKSPACE).toContain(
      "onComment: canComment ? onComment : undefined,",
    );
    // Only the open threads' words are highlighted, and pressing them opens the thread.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact("return !comment.threadId && !comment.isResolved;"),
    );
    expect(POSTMORTEM_WORKSPACE).toContain("openThreadIds: openThreadIds,");
    expect(COLLABORATIVE_EDITOR).toContain(
      "if (threadId && openThreadIds.includes(threadId)) {",
    );
    expect(compact(COLLABORATIVE_EDITOR)).toContain(
      compact(
        "const threadId: string | null = getOpenThreadAt(\n        event.target,\n        propsRef.current.openThreadIds,\n      );\n\n      if (threadId) {\n        propsRef.current.onThreadClicked?.(threadId);",
      ),
    );
    // ...with Comments shown, though it was hidden.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "onThreadClicked: (threadId: string): void => {\n            setActiveThreadId(threadId);\n            setCommentsChoice(true);",
      ),
    );
    // The thread quotes them, and it finds them: its quote, or a press anywhere on it but its buttons (#13590).
    expect(POSTMORTEM_COMMENTS_PANEL).toContain(
      'data-testid="postmortem-comment-quote"',
    );
    expect(compact(POSTMORTEM_COMMENTS_PANEL)).toContain(
      compact(
        "onClick={(): void => {\n              showWords(threadId);\n            }}",
      ),
    );
    expect(compact(POSTMORTEM_COMMENTS_PANEL)).toContain(
      compact(
        "if (isPressOnThreadItself(event)) {\n                  showWords(threadId);",
      ),
    );
    // ...every press, never one that lets them go.
    expect(POSTMORTEM_COMMENTS_PANEL).not.toContain(
      "isActive ? null : threadId",
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "if (threadId && editor) {\n                    revealCommentThread(editor, threadId);",
      ),
    );
    // Brought into view, and lit up for a moment.
    expect(COMMENT_MARKS).toContain(
      'block: "center",\n        behavior: isCalm ? "auto" : "smooth",',
    );
    expect(COMMENT_MARKS).toContain(
      "element.animate(REVEALED_WORDS_KEYFRAMES, REVEALED_WORDS_TIMING);",
    );
    // A press elsewhere in the postmortem lets the open thread go.
    expect(COLLABORATIVE_EDITOR).toContain(
      "propsRef.current.onPressAwayFromThreads?.();",
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "onPressAwayFromThreads: (): void => {\n            setActiveThreadId(pendingComment?.pendingThreadId || null);",
      ),
    );
    expect(commenting).toContain(
      "- To comment on some words, select them and click **Comment** in the menu over them. The words stay highlighted while the thread is open: click them to open the thread, or click the thread to find them: they come into view and light up for a moment.",
    );
  });

  it("comments on the whole postmortem with Comment on the Postmortem, the + at the top of Comments, which opens on the box for one before anyone has commented", () => {
    const panelHeader: string = compact(
      between(
        POSTMORTEM_COMMENTS_PANEL,
        'data-testid="postmortem-comments"',
        "{props.comments.error ? (",
      ),
    );
    const nothingOpen: string = compact(
      between(
        POSTMORTEM_COMMENTS_PANEL,
        'data-testid="postmortem-comments-empty"',
        "{openCount > 0 ? (",
      ),
    );

    expectLabelDeclared(
      POSTMORTEM_COMMENTS_PANEL,
      "COMMENT_ON_POSTMORTEM",
      "Comment on the Postmortem",
    );
    // A + at the top of Comments, named Comment on the Postmortem, once there is a thread.
    expect(panelHeader).toContain(
      compact(
        "{props.canComment && !isWritingPageComment && hasThreads ? (\n            <Button\n              icon={IconProp.Add}\n              buttonStyle={ButtonStyleType.ICON}\n              ariaLabel={COMMENT_ON_POSTMORTEM}\n              tooltip={COMMENT_ON_POSTMORTEM}",
      ),
    );
    expect(compact(POSTMORTEM_COMMENTS_PANEL)).toContain(
      compact(
        "const hasThreads: boolean = openCount + threads.resolved.length > 0;",
      ),
    );
    // Before any thread, the box for the first comment: one on the whole postmortem.
    expect(nothingOpen).toContain(
      compact(
        "{props.canComment && !hasThreads ? (\n            <PostmortemCommentComposer",
      ),
    );
    expect(nothingOpen).toContain(
      compact("await createComment({ draft: draft });"),
    );
    expect(commenting).toContain(
      "- To comment on the whole postmortem, click **Comment on the Postmortem**, the + at the top of **Comments**. On a postmortem nobody has commented on yet, **Show comments** opens **Comments** with the box for the first comment.",
    );
  });

  it("replies to a thread under it, resolves and reopens it from a check on its first comment, the resolved ones apart with who resolved them", () => {
    const commentSource: string = between(
      POSTMORTEM_COMMENTS_PANEL,
      "const renderComment:",
      "const renderThread:",
    );
    const thread: string = between(
      POSTMORTEM_COMMENTS_PANEL,
      "const renderThread:",
      "const openCount: number",
    );
    const resolve: string = compact(
      between(
        commentSource,
        "{isRoot && props.canResolve ? (",
        "{isOwn || props.isModerator ? (",
      ),
    );

    // Reply, under the thread's comments.
    expect(thread).toContain("{renderComment(thread.root, thread, true)}");
    expect(thread).toContain('title="Reply"');
    expect(thread.indexOf('title="Reply"')).toBeGreaterThan(
      thread.indexOf("{renderComment(thread.root, thread, true)}"),
    );
    // Resolve, a check on the first comment's line, over its words; Reopen in its place.
    expect(resolve).toContain(
      compact("icon={thread.isResolved ? IconProp.Refresh : IconProp.Check}"),
    );
    expect(compact(commentSource)).toContain(
      compact(
        "const resolveLabel: string | undefined = translator.translateText(thread.isResolved ? REOPEN : RESOLVE);",
      ),
    );
    expect(resolve).toContain(compact("aria-label={resolveLabel}"));
    expect(resolve).toContain(
      compact("<Tooltip text={resolveLabel} isTextTranslated={true}>"),
    );
    expectLabelDeclared(POSTMORTEM_COMMENTS_PANEL, "RESOLVE", "Resolve");
    expectLabelDeclared(POSTMORTEM_COMMENTS_PANEL, "REOPEN", "Reopen");
    // ...drawn as the ⋯ beside it is, a bare icon washed grey under the pointer (#13590).
    expect(resolve).toContain(
      compact("className={getMoreMenuBareTriggerClassName(false)}"),
    );
    expect(
      commentSource.indexOf("{isRoot && props.canResolve ? ("),
    ).toBeLessThan(
      commentSource.indexOf("<LazyMarkdownViewer text={comment.note"),
    );
    expectLabelDeclared(
      POSTMORTEM_COMMENTS_PANEL,
      "SHOW_RESOLVED",
      "Show resolved threads",
    );
    expectLabelDeclared(
      POSTMORTEM_COMMENTS_PANEL,
      "RESOLVED_BY",
      "Resolved by {{name}}",
    );
    const onUpdatePermitted: string = between(
      POSTMORTEM_COMMENT_SERVICE,
      "protected override async onUpdatePermitted(",
      "\n  }\n",
    );
    // Resolving records who did it, stamped once the update is permitted.
    expect(compact(POSTMORTEM_COMMENT_SERVICE)).toContain(
      compact(
        'const RESOLVED_BY_USER_KEYS: Array<string> = [\n  "resolvedByUserId",\n  "resolvedByUser",\n];',
      ),
    );
    expect(POSTMORTEM_COMMENT_SERVICE).toContain(
      "pendingStamps.isResolved = isResolved;",
    );
    expect(compact(onUpdatePermitted)).toContain(
      compact(
        "RelationIdUtil.stamp(\n        data,\n        RESOLVED_BY_USER_KEYS,\n        isResolved ? updateBy.props.userId || null : null,\n      );",
      ),
    );
    expect(commenting).toContain(
      "- **Reply**, under a thread, answers it, and **Resolve**, the check on its first comment, closes it. **Show resolved threads** lists the closed ones, each with who resolved it, and **Reopen**, where **Resolve** was, opens one again.",
    );
  });

  it("lets a comment's writer edit it, and its writer, a Project Owner or a Project Admin delete it, with its replies", () => {
    const moderators: string = compact(
      "const MODERATOR_PERMISSIONS: Array<Permission> = [\n  Permission.ProjectOwner,\n  Permission.ProjectAdmin,\n];",
    );

    // On the page: Edit for its writer, Delete for them and the moderators.
    expect(compact(POSTMORTEM_COMMENTS_PANEL)).toContain(
      compact("{isOwn || props.isModerator ? ("),
    );
    expect(compact(POSTMORTEM_COMMENTS_PANEL)).toContain(
      compact(
        '...(isOwn\n                  ? [\n                      <MoreMenuItem\n                        key="edit"\n                        icon={IconProp.Edit}\n                        text="Edit"',
      ),
    );
    expect(POSTMORTEM_COMMENTS_PANEL).toContain('text="Delete"');
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(moderators);
    // And on the server, whatever the page.
    expect(compact(POSTMORTEM_COMMENT_SERVICE)).toContain(moderators);
    expect(POSTMORTEM_COMMENT_SERVICE).toContain(
      "Only the person who wrote this comment can change what it says.",
    );
    expect(POSTMORTEM_COMMENT_SERVICE).toContain(
      "Only the person who wrote this comment, or a Project Owner or Project Admin, can delete it.",
    );
    // A thread's replies go with the comment that starts it.
    expect(
      propertyDecorators(
        POSTMORTEM_COMMENT_MODEL,
        "public thread?: IncidentPostmortemComment",
      ),
    ).toContain('onDelete: "CASCADE",');
    expect(commenting).toContain(
      "- In a comment's **⋯** menu, its writer can **Edit** it, and its writer, a Project Owner or a Project Admin can **Delete** it. Deleting the comment that starts a thread deletes its replies too.",
    );
  });

  it("mentions someone with @, in the postmortem or in a comment, from the project's people", () => {
    expectLabelDeclared(
      POSTMORTEM_WORKSPACE,
      "EDITOR_PLACEHOLDER",
      "Write what happened, why, and what changes now. Type / for blocks, @ to mention someone.",
    );
    expectLabelDeclared(
      POSTMORTEM_COMMENT_COMPOSER,
      "WRITE_A_COMMENT",
      "Write a comment. Type @ to mention someone.",
    );
    expect(POSTMORTEM_WORKSPACE).toContain(
      "await getPeoplePickerKindDefinition(PeoplePickerKind.User).search({",
    );
    expect(commenting).toContain(
      "To mention someone, type `@` and part of their name, in the postmortem or in a comment, and pick them from the project's people.",
    );
  });

  it("tells them by their Mentioned in a postmortem setting, on the Incidents tab, by email and push to start with, with the words and a link", () => {
    const setting: string = between(
      NOTIFICATION_SETTINGS_PAGE,
      "[NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION]: {",
      "},",
    );
    const seeded: string = between(
      NOTIFICATION_SETTING_SERVICE,
      "public async addPostmortemMentionNotificationSettings(",
      "\n  }\n",
    );

    expect(setting).toContain('label: "Mentioned in a postmortem",');
    expect(
      between(
        NOTIFICATION_SETTINGS_PAGE,
        "const incidents: Array<SectionDef> = [",
        "];",
      ),
    ).toContain(
      "NotificationSettingEventType.SEND_POSTMORTEM_MENTION_NOTIFICATION,",
    );
    // The tab takes its name from the list links into the page share (#13163).
    expect(compact(NOTIFICATION_SETTINGS_PAGE)).toContain(
      compact(
        "name: NOTIFICATION_SETTINGS_TAB_NAMES[NotificationSettingsTab.Incidents],\n            children: renderSections(incidents),",
      ),
    );
    expect(
      NOTIFICATION_SETTINGS_TAB_NAMES[NotificationSettingsTab.Incidents],
    ).toBe("Incidents");
    expect(USER_SETTINGS_MENU).toContain('title: "Notification Settings",');
    // Every member starts with it on, by email and push.
    expect(
      between(
        NOTIFICATION_SETTING_SERVICE,
        "public async addDefaultNotificationSettingsForUser(",
        "\n  }\n",
      ),
    ).toContain(
      "await this.addPostmortemMentionNotificationSettings(userId, projectId);",
    );
    expect(seeded).toContain("{ alertByPush: true },");
    expect(
      between(
        NOTIFICATION_SETTING_SERVICE,
        "private async addNotificationSettingIfNotExists(",
        "\n  }\n",
      ),
    ).toContain("item.alertByEmail = true;");
    // The words around the mention, and a link to the postmortem.
    expect(POSTMORTEM_MENTIONS).toContain(
      "excerpt: getMentionExcerpt(data.text),",
    );
    expect(POSTMORTEM_MENTIONS).toContain(
      "return `${incidentUrl}/postmortem`;",
    );
    expect(commenting).toContain(
      "They are told by email and push, with the words around the mention and a link to the postmortem, unless they change their **Mentioned in a postmortem** setting under **User Settings → Notification Settings**, on the **Incidents** tab.",
    );
  });

  it("tells the people a comment mentions within a minute, each once however often it is edited", () => {
    expect(POSTMORTEM_MENTIONS_JOB).toContain(
      '"PostmortemComment:SendMentionNotifications",\n  { schedule: EVERY_MINUTE,',
    );
    const onUpdatePermitted: string = between(
      POSTMORTEM_COMMENT_SERVICE,
      "protected override async onUpdatePermitted(",
      "\n  }\n",
    );
    // An edit tells only the people it mentions newly, stamped once permitted.
    expect(compact(POSTMORTEM_COMMENT_SERVICE)).toContain(
      compact(
        "pendingStamps.isMentionNotificationPending = mentioned.some(\n          (id: string): boolean => {\n            return !told.includes(id);",
      ),
    );
    expect(compact(onUpdatePermitted)).toContain(
      compact(
        'data["isMentionNotificationPending"] =\n        pendingStamps.isMentionNotificationPending;',
      ),
    );
    expect(commenting).toContain(
      "- A comment tells the people it mentions within a minute, each of them once, even when it is edited later.",
    );
  });

  it("tells the people the postmortem mentions once its editing session ends, and only the ones it did not mention before", () => {
    const closed: string = between(
      POSTMORTEM_COLLABORATION,
      "private static async onEditingSessionClosed(",
      "private static unrefTimer(",
    );

    // Who it mentions is read off the postmortem as the session left it.
    expect(compact(POSTMORTEM_COLLABORATION)).toContain(
      compact(
        "mentionedUserIds: (state: Uint8Array): Array<string> => {\n          return getMentionedIds(",
      ),
    );
    expect(compact(closed)).toContain(
      compact(
        "const newlyMentioned: Array<string> = closed.mentionedUserIds.filter(\n      (id: string): boolean => {\n        return !mentionedBefore.has(id);",
      ),
    );
    expect(closed).toContain("place: PostmortemMentionPlace.Postmortem,");
    expect(commenting).toContain(
      "- The postmortem tells them once its editing session ends, so a name typed and deleted again tells nobody, and someone it mentioned before is not told again.",
    );
  });

  it("tells only members of the project who can read the incident, never the person who mentioned them", () => {
    const recipients: string = between(
      POSTMORTEM_MENTIONS,
      "public static async getRecipients(",
      "public static async getFacts(",
    );

    expect(recipients).toContain(
      "!data.mentionedByUserId || id !== normalizeId(data.mentionedByUserId)",
    );
    expect(recipients).toContain(
      "await TeamMemberService.filterUsersToProjectMembers({",
    );
    expect(recipients).toContain("await this.canReadIncident({");
    expect(commenting).toContain(
      "- Only members of the project who can read the incident are told, never the person who mentioned them.",
    );
  });

  it("is commented on by the roles that write postmortems, each with the matching Postmortem Comment permission, and read like the incident", () => {
    const incident: Incident = new Incident();

    for (const [permissions, custom] of [
      [comment.getCreatePermissions(), "Create Postmortem Comment"],
      [comment.getUpdatePermissions(), "Edit Postmortem Comment"],
      [comment.getDeletePermissions(), "Delete Postmortem Comment"],
    ] as Array<[Array<Permission>, string]>) {
      expect(rolesOf(permissions)).toEqual(writingRoles);
      expect(customPermissionsOf(permissions)).toEqual([custom]);
    }

    // Resolving and reopening a thread is an edit of its comment.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "const canResolve: boolean = PermissionGate.check(\n    commentModel,\n    ModelAction.Update,",
      ),
    );
    expect(
      PermissionDescriptions.getDescription(
        Permission.EditIncidentPostmortemComment,
      ),
    ).toContain("resolve and reopen anyone's");
    expect(rolesOf(comment.getReadPermissions())).toEqual(
      rolesOf(incident.getReadPermissions()),
    );
    expect(comment.canAccessIfCanReadOn).toBe("incident");
    // A private incident's comments are read through the incident's own privacy rule.
    expect(POSTMORTEM_COMMENT_SERVICE).toContain(
      "findBy.query = applyIncidentRelatedRecordPrivacyFilter(",
    );
    expect(commenting).toContain(
      `Commenting takes the ${listedPlainly(writingRoles, "or")} role, or a custom role with the matching Postmortem Comment permission: Create Postmortem Comment to comment and reply, Edit Postmortem Comment to edit your own comments and to resolve or reopen threads, and Delete Postmortem Comment to delete your own. Reading comments takes what reading the incident takes. A private incident's comments, like the incident, are visible only to its owner users, the members of its owner teams, Project Admins and Project Owners.`,
    );
  });
});

/*
 * Every earlier version of a postmortem (#12076): kept by each editing
 * session, before each replacement and by name; compared and restored; and
 * the postmortem as Markdown, to copy or download.
 */
describe("a postmortem's version history", () => {
  const postmortems: string = english(POSTMORTEMS);
  const history: string = section(postmortems, "## Version history");
  const version: IncidentPostmortemVersion = new IncidentPostmortemVersion();

  it("is Version History, in the Postmortem card's ⋯, newest first", () => {
    const cardMenu: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        "<PostmortemMoreMenu",
        'id="incident-postmortem"',
      ),
    );

    expectLabelDeclared(
      POSTMORTEM_HISTORY_MODAL,
      "VERSION_HISTORY",
      "Version History",
    );
    // An item of the card's ⋯, whatever the reader may write.
    expect(POSTMORTEM_MORE_MENU).toContain(
      'import { VERSION_HISTORY } from "./Document/PostmortemHistoryModal";',
    );
    expect(compact(POSTMORTEM_MORE_MENU)).toContain(
      compact(
        'if (props.onOpenHistory) {\n    items.push(\n      <MoreMenuItem\n        key="version-history"\n        text={VERSION_HISTORY}',
      ),
    );
    expect(cardMenu).toContain(
      compact(
        "onOpenHistory={(): void => {\n              setIsShowingHistory(true);\n            }}",
      ),
    );
    expect(POSTMORTEM_HISTORY_MODAL).toContain(
      "sort: { createdAt: SortOrder.Descending },",
    );
    expect(history).toContain(
      "**Version History**, in the **Postmortem** card's **⋯** menu, lists the postmortem's earlier versions, newest first:",
    );
  });

  it("keeps one per editing session that changed it, one before each replacement, and the ones saved by name", () => {
    const sessionVersion: string = between(
      POSTMORTEM_VERSION_SERVICE,
      "public async keepEditingSessionVersion(",
      "\n}\n",
    );

    expect(Object.values(PostmortemVersionKind)).toEqual([
      "Saved",
      "EditingSession",
      "BeforeReplace",
    ]);
    // A session's: by when it ended, under who edited it last.
    expect(sessionVersion).toContain(
      "version.kind = PostmortemVersionKind.EditingSession;",
    );
    expect(sessionVersion).toContain(
      "userId: data.lastEditedByUserId || undefined,",
    );
    expectLabelDeclared(
      POSTMORTEM_HISTORY_MODAL,
      "EDITED_BY",
      "Edited by {{names}}",
    );
    // Before a template, a draft or a restore replaced it.
    expectLabelDeclared(
      POSTMORTEM_HISTORY_MODAL,
      "BEFORE_REPLACE",
      "Before it was replaced",
    );
    expect(compact(POSTMORTEM_HISTORY_MODAL)).toContain(
      compact(
        "if (version.kind === PostmortemVersionKind.BeforeReplace) {\n      return translator.translateText(BEFORE_REPLACE) || BEFORE_REPLACE;",
      ),
    );
    // Saved by name, typed above Save Version, from what OneUptime reads the postmortem to say.
    expectLabelDeclared(
      POSTMORTEM_HISTORY_MODAL,
      "SAVE_VERSION",
      "Save Version",
    );
    expectLabelDeclared(
      POSTMORTEM_HISTORY_MODAL,
      "VERSION_NAME_PLACEHOLDER",
      "Sent to the customer",
    );
    expect(
      POSTMORTEM_HISTORY_MODAL.indexOf(
        "placeholder={VERSION_NAME_PLACEHOLDER}",
      ),
    ).toBeGreaterThan(-1);
    expect(
      POSTMORTEM_HISTORY_MODAL.indexOf("title={SAVE_VERSION}"),
    ).toBeGreaterThan(
      POSTMORTEM_HISTORY_MODAL.indexOf(
        "placeholder={VERSION_NAME_PLACEHOLDER}",
      ),
    );
    expect(POSTMORTEM_HISTORY_MODAL).toContain(
      "version.kind = PostmortemVersionKind.Saved;",
    );
    expect(POSTMORTEM_VERSION_SERVICE).toContain(
      "createBy.data.markdown = await this.readPostmortemMarkdown(",
    );

    for (const line of [
      "- one each time an editing session that changed it ends, by when it ended and who edited it last;",
      "- one marked **Before it was replaced** each time a template, an AI draft or a restore replaced what it said;",
      "- the ones your team saved. To save one, type a name above **Save Version**, such as **Sent to the customer**, and click it: the version keeps the postmortem as it reads now.",
    ]) {
      expect(history).toContain(line);
    }
  });

  it("shows the changes since a version or the version as it read, and restores it, keeping what it replaced", () => {
    const replace: string = between(
      POSTMORTEM_WORKSPACE,
      "const replaceDocument:",
      "const offerReplacement:",
    );

    expectLabelDeclared(
      POSTMORTEM_HISTORY_MODAL,
      "CHANGES_SINCE",
      "Changes since then",
    );
    expectLabelDeclared(POSTMORTEM_HISTORY_MODAL, "AS_IT_READ", "As it read");
    expectLabelDeclared(
      POSTMORTEM_HISTORY_MODAL,
      "RESTORE_VERSION",
      "Restore This Version",
    );
    // From the version to the postmortem now: the lines added and removed since.
    expect(compact(POSTMORTEM_HISTORY_MODAL)).toContain(
      compact(
        'diffLines(\n      version.markdown || "",\n      props.getCurrentMarkdown(),\n    );',
      ),
    );
    expect(
      countDiffChanges(
        diffLines(
          "## Impact\nCheckout failed.",
          "## Impact\nCheckout failed for 20 minutes.\nThe pool was too small.",
        ),
      ),
    ).toEqual({ added: 2, removed: 1 });
    // A restore replaces it for everyone writing it, keeping what it said first.
    expect(POSTMORTEM_WORKSPACE).toContain(
      'await replaceDocument(version.markdown || "");',
    );
    expect(replace).toContain(
      "version.kind = PostmortemVersionKind.BeforeReplace;",
    );
    expect(
      replace.indexOf("version.kind = PostmortemVersionKind.BeforeReplace;"),
    ).toBeLessThan(replace.indexOf(".setContent("));
    expect(history).toContain(
      "Click a version to read it: **Changes since then** shows the lines added and removed since, and **As it read** shows the version as it was. **Restore This Version** makes the postmortem read as it did, for everyone writing it. What it said just before is kept as a version first, so a restore can be undone too.",
    );
  });

  it("copies or downloads the postmortem as Markdown, or prints it, from the same ⋯ as Version History, for anyone who reads it", () => {
    const header: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        "const moreMenu: ReactElement = (",
        "const fullScreenToggle:",
      ),
    );

    // The card's ⋯ is the one its header draws.
    expect(
      compact(
        between(POSTMORTEM_WORKSPACE, "buttons={[", 'id="incident-postmortem"'),
      ),
    ).toContain("moreMenu]");

    expectLabelDeclared(
      POSTMORTEM_MORE_MENU,
      "COPY_AS_MARKDOWN",
      "Copy as Markdown",
    );
    expectLabelDeclared(
      POSTMORTEM_MORE_MENU,
      "DOWNLOAD_MARKDOWN",
      "Download Markdown",
    );
    // The card's ⋯, the one Version History is in.
    expect(header).toContain("<PostmortemMoreMenu");
    expect(header).toContain("onOpenHistory={");
    expect(header).toContain("onCopyMarkdown={copyMarkdown}");
    expect(header).toContain("onDownloadMarkdown={downloadMarkdown}");
    // Never behind the gate of writing it.
    expect(POSTMORTEM_MORE_MENU).toContain("if (props.onCopyMarkdown) {");
    expect(POSTMORTEM_MORE_MENU).toContain("if (props.onDownloadMarkdown) {");
    expect(POSTMORTEM_WORKSPACE).toContain("onCopyMarkdown={copyMarkdown}");
    expect(POSTMORTEM_WORKSPACE).toContain(
      "onDownloadMarkdown={downloadMarkdown}",
    );
    expect(POSTMORTEM_WORKSPACE).toContain(
      "? `incident-${number}-postmortem.md`",
    );

    // Print or Save as PDF: the browser's print dialog, from the same ⋯ (#13585).
    expectLabelDeclared(
      POSTMORTEM_MORE_MENU,
      "PRINT_OR_SAVE_AS_PDF",
      "Print or Save as PDF",
    );
    expect(header).toContain("onPrint={printing.print}");
    expect(POSTMORTEM_MORE_MENU).toContain("if (props.onPrint) {");
    expect(compact(POSTMORTEM_MORE_MENU)).toContain(
      compact("text={PRINT_OR_SAVE_AS_PDF}\n        icon={IconProp.Printer}"),
    );
    // It opens the browser's own print dialog, once the postmortem's pictures are in.
    expect(compact(POSTMORTEM_PRINTING)).toContain(
      compact(
        "afterPicturesCome({\n      addresses: getPrintedPictures(getPrintoutRef.current().document),",
      ),
    );
    expect(compact(POSTMORTEM_PRINTING)).toContain(
      compact("if (isOpenRef.current) {\n          window.print();\n        }"),
    );
    /*
     * The browser's own Print (Ctrl+P, ⌘P on a Mac) prints the same: the
     * browser says before it prints and after, whichever opened its dialog.
     */
    expect(POSTMORTEM_PRINTING).toContain(
      'window.addEventListener("beforeprint", putIn);',
    );
    expect(POSTMORTEM_PRINTING).toContain(
      'window.addEventListener("afterprint", takeAway);',
    );
    // The postmortem alone: the incident's name, the facts on its card, then what it says.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "facts: getShownPostmortemKeyFacts({\n          facts: props.facts,\n          translator: translator,\n        })",
      ),
    );
    expect(POSTMORTEM_WORKSPACE).toContain("document: getDocument(),");
    expect(POSTMORTEM_PRINTOUT).toContain(
      'create(page, "h1", "postmortem-printout-title", printout.title)',
    );
    // Without its comments: their highlight is a mark the printout draws no element for.
    expect(POSTMORTEM_PRINTOUT).not.toContain("DocumentMarkType.Comment");
    expect(between(POSTMORTEM_PRINTOUT, "const MARK_TAGS", "];")).not.toContain(
      "Comment",
    );
    // Everything else in the page is off the paper while it prints.
    expect(POSTMORTEM_PRINTOUT_CSS).toContain(
      "html.postmortem-printing body > :not(.postmortem-printout) {\n    display: none !important;",
    );
    expect(history).toContain(
      "To take the postmortem elsewhere, open the same **⋯** menu: **Copy as Markdown** copies it as it reads now, **Download Markdown** saves it as a file named after the incident, such as `incident-42-postmortem.md`, and **Print or Save as PDF** opens your browser's print dialog, where you can print it or save it as a PDF. Only the postmortem is printed: the incident's name and the facts it is written from, then what it says, without its comments. Printing the page from your browser, with Ctrl+P (⌘P on a Mac), prints the same. Anyone who can read the postmortem can do all three.",
    );
  });

  it("is saved by the roles that write postmortems, restored only by someone who may write it, and read like the incident", () => {
    const incident: Incident = new Incident();

    expect(rolesOf(version.getCreatePermissions())).toEqual([
      "Project Owner",
      "Project Admin",
      "Project Member",
      "Incident Admin",
      "Incident Member",
    ]);
    expect(customPermissionsOf(version.getCreatePermissions())).toEqual([
      "Create Postmortem Version",
    ]);
    expect(POSTMORTEM_WORKSPACE).toContain(
      "canRestore={isDocumentWritable && canSaveVersion}",
    );
    expect(rolesOf(version.getReadPermissions())).toEqual(
      rolesOf(incident.getReadPermissions()),
    );
    expect(version.canAccessIfCanReadOn).toBe("incident");
    // Never changed, and deleted only by the project's owners and admins.
    expect(version.getUpdatePermissions()).toEqual([]);
    expect(rolesOf(version.getDeletePermissions())).toEqual([
      "Project Owner",
      "Project Admin",
    ]);
    expect(customPermissionsOf(version.getDeletePermissions())).toEqual([]);
    expect(history).toContain(
      `Saving a version takes the ${listedPlainly(rolesOf(version.getCreatePermissions()), "or")} role, or a custom role with the Create Postmortem Version permission, and restoring one takes writing the postmortem too. Reading versions takes what reading the incident takes. A version never changes, and only Project Owners and Project Admins can delete one, through the API.`,
    );
  });
});

describe("starting a postmortem from a template or an AI draft", () => {
  const postmortems: string = english(POSTMORTEMS);
  const starting: string = section(
    postmortems,
    "## Start from a template or an AI draft",
  );

  it("offers Apply Template and Generate with AI in the Postmortem card's ⋯, and in Start with while it is empty", () => {
    const quickStart: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        "const renderQuickStart:",
        "\n  return (\n    <>",
      ),
    );

    expect(POSTMORTEM_WORKSPACE).toContain(
      "const hasTemplates: boolean = props.templates.length > 0;",
    );
    expect(POSTMORTEM_WORKSPACE).toContain(
      "const isAiOffered: boolean = useAiOffered();",
    );
    expectLabelDeclared(
      POSTMORTEM_MORE_MENU,
      "APPLY_TEMPLATE",
      "Apply Template",
    );
    expectLabelDeclared(
      POSTMORTEM_EMPTY_STATE,
      "GENERATE_WITH_AI",
      "Generate with AI",
    );
    expect(POSTMORTEM_MORE_MENU).toContain(
      'import { GENERATE_WITH_AI } from "./PostmortemEmptyState";',
    );
    // The ⋯: Apply Template once there is a template, Generate with AI while AI is on.
    expect(POSTMORTEM_MORE_MENU).toContain("<CardMoreMenu");
    expect(POSTMORTEM_MORE_MENU).toContain(
      "if (props.hasTemplates && isWritable) {",
    );
    expect(POSTMORTEM_MORE_MENU).toContain("text={APPLY_TEMPLATE}");
    expect(POSTMORTEM_MORE_MENU).toContain(
      "if (props.isAiOffered && isWritable) {",
    );
    expect(POSTMORTEM_MORE_MENU).toContain("text={GENERATE_WITH_AI}");
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "hasTemplates={hasTemplates}\n            isAiOffered={isAiOffered}",
      ),
    );
    // Start with, under an empty postmortem: the same two, on the same conditions.
    expect(quickStart).toContain(
      compact(
        "{hasTemplates ? (\n          <Button\n            title={APPLY_TEMPLATE}",
      ),
    );
    expect(quickStart).toContain(
      compact(
        "{isAiOffered ? (\n          <Button\n            title={GENERATE_WITH_AI}",
      ),
    );
    expect(starting).toContain(
      "**Apply Template** and **Generate with AI** fill the postmortem in for you. They are in the **Postmortem** card's **⋯** menu, and in **Start with**, under the postmortem, while it is empty: **Apply Template** once the project has a postmortem template, and **Generate with AI** while AI is on for the project.",
    );
  });

  it("puts a template or a draft into an empty postmortem at once, and asks Replace the Postmortem? before replacing a written one, keeping it as a version", () => {
    const offer: string = compact(
      between(
        POSTMORTEM_WORKSPACE,
        "const offerReplacement:",
        "const generateWithAI:",
      ),
    );
    const replace: string = between(
      POSTMORTEM_WORKSPACE,
      "const replaceDocument:",
      "const offerReplacement:",
    );
    const confirm: string = between(
      POSTMORTEM_WORKSPACE,
      "{pendingReplacement ? (",
      ") : (",
    );

    expect(offer).toContain(
      compact(
        "if (editor && editor.isEmpty) {\n      replaceDocument(markdown)",
      ),
    );
    expect(offer).toContain(
      compact("setPendingReplacement({ markdown: markdown });"),
    );
    // A template picked and a draft generated are both offered so.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "setIsPickingTemplate(false);\n            offerReplacement(template.note);",
      ),
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "setIsGeneratingWithAI(false);\n            offerReplacement(generated);",
      ),
    );
    expectLabelDeclared(
      POSTMORTEM_WORKSPACE,
      "REPLACE_POSTMORTEM_TITLE",
      "Replace the Postmortem?",
    );
    expectLabelDeclared(
      POSTMORTEM_WORKSPACE,
      "REPLACE_POSTMORTEM_DESCRIPTION",
      "Everyone writing it sees the postmortem replaced at once. What it says now is kept in its version history, so it can be restored.",
    );
    expectLabelDeclared(POSTMORTEM_WORKSPACE, "REPLACE", "Replace");
    expect(confirm).toContain("title={REPLACE_POSTMORTEM_TITLE}");
    expect(confirm).toContain("submitButtonText={REPLACE}");
    // What it said is kept first, as the version Before it was replaced.
    expect(compact(replace)).toContain(compact("if (!editor.isEmpty) {"));
    expect(replace).toContain(
      "version.kind = PostmortemVersionKind.BeforeReplace;",
    );
    expect(
      replace.indexOf("version.kind = PostmortemVersionKind.BeforeReplace;"),
    ).toBeLessThan(replace.indexOf(".setContent("));
    expect(starting).toContain(
      "An empty postmortem takes the template or the draft at once, for everyone writing it: read it and change it as you would your own words. A written one asks first, with **Replace the Postmortem?**: **Replace** replaces what it says for everyone writing it, and keeps what it said in its version history, marked **Before it was replaced**, so you can restore it. See [Version history](#version-history).",
    );
  });

  it("makes templates under Incidents → Settings → Postmortem Templates, on the Growth plan", () => {
    const incidents: Array<MenuSection> = menuSections(INCIDENTS_MENU);
    const template: IncidentPostmortemTemplate =
      new IncidentPostmortemTemplate();

    expect(sectionByTitle(incidents, "Settings").items).toContain(
      "Templates & Notes",
    );
    expect(
      readDashboardSource(
        "Pages/Incidents/Settings/IncidentTemplatesAndNotesSettings.tsx",
      ),
    ).toContain('name: "Postmortem Templates"');
    expect(template.getCreateBillingPlan()).toBe(PlanType.Growth);
    expect(starting).toContain(
      `You make them under **Incidents → Settings → Postmortem Templates**: see [Postmortem templates](/docs/incidents/settings#postmortem-templates). On OneUptime Cloud, templates need the ${PlanType.Growth} plan.`,
    );
  });

  it("applies a template from the Apply Postmortem Template dialog, one template picked already", () => {
    const initialValues: string = between(
      POSTMORTEM_TEMPLATES_MODULE,
      "export function getPostmortemTemplatePickerInitialValues(",
      "\n}\n",
    );
    const quickStart: string = between(
      POSTMORTEM_WORKSPACE,
      "const renderQuickStart:",
      "\n  return (\n    <>",
    );

    expect(POSTMORTEM_TEMPLATE_MODAL).toContain(
      'title="Apply Postmortem Template"',
    );
    expect(POSTMORTEM_TEMPLATE_MODAL).toContain(
      'submitButtonText="Apply Template"',
    );
    expect(POSTMORTEM_TEMPLATE_MODAL).toContain('title: "Select Template",');
    expect(initialValues).toContain(
      "if (templates.length !== 1) {\n    return {};\n  }",
    );
    expect(initialValues).toContain(
      "[POSTMORTEM_TEMPLATE_PICKER_FIELD]: templates[0]!.id,",
    );
    expect(POSTMORTEM_TEMPLATE_MODAL).toContain(
      "initialValues: getPostmortemTemplatePickerInitialValues(",
    );
    // The ⋯ and Start with open the same picker.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "onApplyTemplate={(): void => {\n              setIsPickingTemplate(true);",
      ),
    );
    expect(quickStart).toContain("setIsPickingTemplate(true);");
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "{isPickingTemplate && hasTemplates ? (\n        <ApplyPostmortemTemplateModal",
      ),
    );
    expect(starting).toContain(
      "Click **Apply Template**, pick one under **Select Template** in the **Apply Postmortem Template** dialog, and click **Apply Template**. A project with one template has it picked already.",
    );
  });

  it("offers the three built-in outlines first, then the project's templates, each editable before it generates", () => {
    expect(
      POSTMORTEM_TEMPLATES.slice(0, BUILT_IN_POSTMORTEM_OUTLINES.length).map(
        (template: { name: string }): string => {
          return template.name;
        },
      ),
    ).toEqual([...BUILT_IN_POSTMORTEM_OUTLINES]);
    expect(POSTMORTEM_WORKSPACE).toContain(
      'title="Generate Postmortem with AI"',
    );
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "templates={[\n            ...POSTMORTEM_TEMPLATES,\n            ...toAITemplates(props.templates),\n          ]}",
      ),
    );
    expect(GENERATE_FROM_AI_MODAL).toContain(
      'translator.translateText("Select Template")',
    );
    expect(GENERATE_FROM_AI_MODAL).toContain(
      'translator.translateText("Template Preview")',
    );
    expect(GENERATE_FROM_AI_MODAL).toContain("<MarkdownEditor");
    expect(GENERATE_FROM_AI_MODAL).toContain('"Generate with AI"');
    expect(starting).toContain(
      `The **Generate Postmortem with AI** dialog offers an outline under **Select Template**: ${BUILT_IN_POSTMORTEM_OUTLINES.slice(
        0,
        -1,
      )
        .map((name: string): string => {
          return `**${name}**`;
        })
        .join(
          ", ",
        )} or **${BUILT_IN_POSTMORTEM_OUTLINES[BUILT_IN_POSTMORTEM_OUTLINES.length - 1]}**, then your own postmortem templates. **Template Preview** shows the outline, and you can change it before you generate.`,
    );
  });

  it("writes from the incident: its description, root cause, remediation, timeline, notes, chat messages and calls, and goes in as a template does", () => {
    expect(INCIDENT_AI_CONTEXT).toContain(
      "export interface IncidentContextData {\n  incident: Incident;\n  stateTimeline: Array<IncidentStateTimeline>;\n  internalNotes: Array<IncidentInternalNote>;\n  publicNotes: Array<IncidentPublicNote>;\n  workspaceMessages: Array<WorkspaceChannelMessage>;\n",
    );
    // What was said on its calls (issue #4875), which the draft asks for.
    expect(INCIDENT_AI_CONTEXT).toContain(
      "  calls?: Array<IncidentCallForPrompt> | undefined;\n}",
    );

    for (const column of [
      "description: true,",
      "rootCause: true,",
      "remediationNotes: true,",
    ]) {
      expect(INCIDENT_AI_CONTEXT).toContain(column);
    }

    expect(INCIDENT_API).toContain(
      "const includeWorkspaceMessages: boolean = true;",
    );
    expect(
      between(
        INCIDENT_API,
        "private async generatePostmortemFromAI(",
        "private async generateNoteFromAI(",
      ),
    ).toContain("includeCalls: true,");
    // The draft is offered as a template is.
    expect(compact(POSTMORTEM_WORKSPACE)).toContain(
      compact(
        "setIsGeneratingWithAI(false);\n            offerReplacement(generated);",
      ),
    );
    expect(starting).toContain(
      "OneUptime AI reads the incident (its description, root cause and remediation, its state timeline, its public and private notes, the messages in its Slack or Microsoft Teams channel, and what was said on [its calls](/docs/workspace-connections/video-calls#call-transcripts)) and writes the postmortem in your outline. It goes in as a template does.",
    );
  });

  it("generates only with AI on for the project, and only for the Project Owner, Project Admin or Edit Incident", () => {
    const generate: string = between(
      INCIDENT_API,
      "private async generatePostmortemFromAI(",
      "private async generateNoteFromAI(",
    );

    expect(generate).toContain(
      "CallerPermission.holdsAnyOf(props, [\n      Permission.ProjectOwner,\n      Permission.ProjectAdmin,\n      Permission.EditProjectIncident,\n    ]);",
    );
    expect(generate).toContain(
      "await AIService.assertProjectAIEnabled(incident.projectId);",
    );
    expect(PermissionHelper.getTitle(Permission.EditProjectIncident)).toBe(
      "Edit Incident",
    );
    expect(sectionByTitle(menuSections(SETTINGS_MENU), "AI").items).toContain(
      "AI Features",
    );
    expect(starting).toContain(
      "Generating needs AI turned on for the project, under **Project Settings → AI → AI Features**, and an LLM provider: see [LLM Providers](/docs/ai/llm-provider). It also takes the Project Owner or Project Admin role, or a custom role with the Edit Incident permission: other roles can write the postmortem, but not generate it.",
    );
  });

  it("lets OneUptime AI draft one when an incident resolves, a switch new projects start with on", () => {
    const draftSwitch: { column: string; title: string } | undefined =
      AI_LANE_SWITCHES[AiLane.Incident].find(
        (definition: { column: string }): boolean => {
          return definition.column === "enableAutomaticPostmortemDraft";
        },
      );

    expect(draftSwitch?.title).toBe(
      "Draft a postmortem when an incident resolves",
    );
    expect(
      between(
        PROJECT_SERVICE,
        "export const NEW_PROJECT_AI_DEFAULT_COLUMNS",
        "];",
      ),
    ).toContain('"enableAutomaticPostmortemDraft",');
    expect(sectionByTitle(menuSections(INCIDENTS_MENU), "AI").items).toContain(
      "Settings",
    );
    expect(INCIDENT_STATE_TIMELINE_SERVICE).toContain(
      "AIIncidentPostmortemRunner.draftPostmortemOnResolve({",
    );
    expect(starting).toContain(
      `With **${draftSwitch?.title}** on, OneUptime AI drafts the postmortem each time an incident is resolved, saves it as the note, and posts it to the incident's feed for your team to review. The switch is on **Incidents → AI → Settings**, and it is on for new projects.`,
    );
  });

  it("never replaces a written note, never drafts into a published postmortem, and keeps to the AI switch and daily limits", () => {
    const draft: string = between(
      POSTMORTEM_RUNNER,
      "public static async draftPostmortemOnResolve(",
      "\n  }\n}",
    );
    const enabled: string = between(
      POSTMORTEM_RUNNER,
      "public static async isEnabledForProject(",
      "\n  }\n",
    );

    expect(draft).toContain(
      "if (incident.postmortemNote && incident.postmortemNote.trim().length > 0) {",
    );
    expect(draft).toContain(
      "if (incident.showPostmortemOnStatusPage === true) {",
    );
    // Both the draft on resolve and the draft that waited for its calls check it.
    expect(
      draft.split("!AIIncidentPostmortemRunner.isDraftable(incident)"),
    ).toHaveLength(3);
    expect(draft).toContain("postmortemNote: draft,");
    expect(draft).toContain(
      "incidentFeedEventType: IncidentFeedEventType.PostmortemNote,",
    );
    // The two switches, asked first: AI on, and drafting on.
    const drafting: string = between(
      POSTMORTEM_RUNNER,
      "private static isDraftingOn(",
      "\n  }\n",
    );

    expect(enabled).toContain(
      "if (!AIIncidentPostmortemRunner.isDraftingOn(project)) {",
    );
    expect(drafting).toContain("project.enableAi !== false &&");
    expect(drafting).toContain(
      "project.enableAutomaticPostmortemDraft === true",
    );
    // The daily limits, for the provider the draft would use.
    expect(enabled).toMatch(
      /await AIService\.getReachedProjectDailyLimit\(\{\s*projectId,\s*project,/,
    );
    expect(starting).toContain(
      "- It never replaces a note that is already written.",
    );
    expect(starting).toContain(
      "- It never writes into a postmortem that is already published, where the draft would reach the status page unreviewed.",
    );
    expect(starting).toContain(
      "- It needs AI turned on for the project, and stops for the day once the project reaches its daily AI limits.",
    );
  });

  it("waits for the transcript of the incident's call, as long as the rule it is held to says", () => {
    const draft: string = between(
      POSTMORTEM_RUNNER,
      "public static async draftPostmortemOnResolve(",
      "\n  }\n}",
    );

    expect(draft).toContain("await IncidentPostmortemCallWait.isWaiting({");
    expect(draft).toContain("await IncidentService.startPostmortemDraftWait({");
    expect(
      POSTMORTEM_WAITS_FOR_PREPARING_TRANSCRIPT_MS / (60 * 60 * 1000),
    ).toBe(6);
    expect(starting).toContain(
      "- When the transcript of the incident's call is still on its way as the incident resolves, it waits for OneUptime AI to read it, so the draft reads what was said on the call: up to six hours while the provider prepares the transcript. See [Record and transcribe every call](/docs/workspace-connections/video-calls#record-and-transcribe-every-call).",
    );
  });
});

/*
 * Postmortem rules: which resolved incidents OneUptime AI drafts a
 * postmortem for, and the templates the draft may follow - "rules for these
 * just like we have investigation rules in more options", the maintainer
 * asked. The page says what the rules page, the planner
 * (Common/Server/Utils/AI/SRE/PostmortemRules) and the template pick do.
 */
describe("which resolved incidents get a draft, and the template it follows", () => {
  const postmortems: string = english(POSTMORTEMS);
  const rules: string = section(
    postmortems,
    "#### Choose which incidents get a draft, and its template",
  );
  const cardTitle: string =
    AI_LANE_ADVANCED_CARD_TITLES[AiLane.Incident][
      AiLaneAdvancedCard.PostmortemRules
    ];

  it("sits under More settings on the incident AI settings page, by the title the page gives it", () => {
    expect(cardTitle).toBe("Postmortem rules");
    expect(MORE_SETTINGS_SECTION_TITLE).toBe("More settings");
    expect(AI_LANE_ADVANCED_CARDS[AiLane.Incident]).toContain(
      AiLaneAdvancedCard.PostmortemRules,
    );
    // An alert has no postmortem, so the alerts' page has no such rules.
    expect(AI_LANE_ADVANCED_CARDS[AiLane.Alert]).not.toContain(
      AiLaneAdvancedCard.PostmortemRules,
    );
    expect(INCIDENT_AI_SETTINGS_PAGE).toContain("<AIPostmortemRulesTable");
    expect(rules).toContain(
      `With no rule, every resolved incident gets a draft, in OneUptime AI's standard outline. **${cardTitle}**, under **${MORE_SETTINGS_SECTION_TITLE}** on the same page, change that:`,
    );
    expect(POSTMORTEM_RULES_PLAN).toContain(
      "if (rules.length === 0) {\n      return POSTMORTEM_DRAFT_PLAN_WITHOUT_RULES;\n    }",
    );
  });

  it("matches as an AI rule does, with the conditions builder's two answers", () => {
    const subject: RuleCriteriaSubject | null =
      getRuleCriteriaSubjectForModel("AIPostmortemRule");
    const fields: ReadonlyArray<string> =
      RULE_CRITERIA_FIELDS_BY_MODEL["AIPostmortemRule"] || [];

    expect(subject).toBe(RuleCriteriaSubject.Incidents);
    expect([...fields]).toEqual([
      "monitors",
      "incidentSeverities",
      "labels",
      "monitorLabels",
      "titlePattern",
      "descriptionPattern",
    ]);

    /*
     * An AI rule's incident fields, every one of them (the AI rules hold
     * the investigation rules now).
     */
    for (const field of fields) {
      expect(RULE_CRITERIA_FIELDS_BY_MODEL["AutoRemediationRule"]).toContain(
        field,
      );
    }
    expect(
      RULE_CRITERIA_FIELDS_BY_MODEL["AIInvestigationRule"],
    ).toBeUndefined();

    expect(POSTMORTEM_RULES_PLAN).toContain(
      "await IncidentAlertRuleMatcher.doesIncidentMatch(",
    );
    expect(rules).toContain(
      `- A rule matches **${RULE_CRITERIA_SUBJECT_COPY[RuleCriteriaSubject.Incidents].all}**, or **${RULE_CRITERIA_SUBJECT_COPY[RuleCriteriaSubject.Incidents].matching}** on monitors, severities, labels, monitor labels, title and description, as an AI rule does.`,
    );
  });

  it("follows the rule's templates: the standard outline with none, that one with one, the best fit of several, named in the feed", () => {
    expect(POSTMORTEM_RULE_TEMPLATES_TITLE).toBe("Templates");
    expect(POSTMORTEM_TEMPLATE_PICK).toContain(
      "if (templates.length === 0) {\n      return null;\n    }",
    );
    expect(POSTMORTEM_TEMPLATE_PICK).toContain(
      "if (templates.length === 1) {\n      return templates[0]!;\n    }",
    );
    expect(POSTMORTEM_TEMPLATE_PICK).toContain(
      "Answer with the number of the template that fits this incident best",
    );
    expect(POSTMORTEM_RUNNER).toContain(
      "mdText`, following the postmortem template **${template.name",
    );
    expect(rules).toContain(
      `- Its **${POSTMORTEM_RULE_TEMPLATES_TITLE}** are the postmortem templates the draft may follow. With none, the draft follows the standard outline; with one, that template; with several, the one OneUptime AI finds fits the incident best. The draft's post in the feed names the template it followed.`,
    );
  });

  it("lets the first enabled rule that matches decide, from the top, and drafts nothing when none does or the rules cannot be read", () => {
    expect(POSTMORTEM_RULES_PLAN).toContain("isEnabled: true,");
    expect(POSTMORTEM_RULES_PLAN).toContain(
      "sort: {\n            order: SortOrder.Ascending,",
    );
    expect(POSTMORTEM_RULES_PLAN).toContain(
      "return {\n      isInScope: false,",
    );
    expect(POSTMORTEM_RULES_PLAN).toContain(
      "if (rules === null) {\n      return null;\n    }",
    );
    expect(rules).toContain(
      "- The first enabled rule that matches the incident decides, from the top of the list: drag a rule to change its place. An incident that no rule matches gets no draft, and so does every incident while the rules cannot be read.",
    );
  });

  it("leaves the switch the one way to stop drafts, and Generate with AI every outline", () => {
    const generate: string = between(
      INCIDENT_API,
      "private async generatePostmortemFromAI(",
      "private async generateNoteFromAI(",
    );

    expect(generate).not.toContain("PostmortemRules");
    expect(POSTMORTEM_PAGE).not.toContain("AIPostmortemRule");
    expect(POSTMORTEM_WORKSPACE).not.toContain("AIPostmortemRule");
    expect(rules).toContain(
      "- **Draft a postmortem when an incident resolves** stays the one switch that turns drafts off. Rules decide only the drafts OneUptime AI writes on its own: **Generate with AI** offers every outline, whatever they say.",
    );
  });

  it("takes the Project Owner or Project Admin role, and on OneUptime Cloud the Growth plan for templates", () => {
    const rule: AIPostmortemRule = new AIPostmortemRule();

    for (const permissions of [
      rule.getCreatePermissions(),
      rule.getUpdatePermissions(),
      rule.getDeletePermissions(),
    ]) {
      expect(rolesOf(permissions)).toEqual(["Project Owner", "Project Admin"]);
      expect(customPermissionsOf(permissions)).toEqual([]);
    }

    expect(new IncidentPostmortemTemplate().getReadBillingPlan()).toBe(
      PlanType.Growth,
    );
    // Below the plan, a rule's templates are not followed.
    expect(POSTMORTEM_RULES_PLAN).toContain(
      "if (!(await this.isTemplatePlanMet(data.projectId))) {",
    );
    expect(rules).toContain(
      `- Creating, editing and reordering rules takes the ${listedPlainly(rolesOf(rule.getCreatePermissions()), "or")} role. On OneUptime Cloud, templates need the ${PlanType.Growth} plan: below it, rules still decide which incidents get a draft, and every draft follows the standard outline.`,
    );
  });

  it("is a reason the troubleshooting gives when no draft appeared", () => {
    expect(postmortems).toContain(
      "The incident already had a note, the postmortem was already published, no postmortem rule matched it, or **Draft a postmortem when an incident resolves** is off.",
    );
  });
});

describe("publishing a postmortem on the status page", () => {
  const postmortems: string = english(POSTMORTEMS);
  const publishing: string = section(
    postmortems,
    "## Publish it on your status page",
  );

  it("shows the note highlighted in the incident's timeline, with its attachments to download", () => {
    const item: string = between(
      STATUS_PAGE_INCIDENT_PAGE,
      "IncidentPostmortemPublication.isPublished(incident)",
      "timeline.sort(",
    );

    expect(item).toContain("highlight: true,");
    expect(item).toContain("downloadUrl: downloadRoute.toString(),");
    expect(item).toContain("incident.postmortemPostedAt ||");
    expect(publishing).toContain(
      "A published postmortem is the incident's closing update for your customers: the status page shows the note, highlighted in the incident's timeline, with its attachments to download.",
    );
  });

  it("takes what the team writes to the status page while it is published, a few seconds after the typing pauses, telling nobody", () => {
    const item: string = between(
      STATUS_PAGE_INCIDENT_PAGE,
      "IncidentPostmortemPublication.isPublished(incident)",
      "timeline.sort(",
    );

    // The status page shows the incident's note, which the editor writes back.
    expect(item).toContain("note: incident.postmortemNote,");
    expect(POSTMORTEM_DOCUMENT_SERVICE).toContain(
      "export const POSTMORTEM_WRITE_BACK_QUIET_MS: number = 3000;",
    );
    expect(
      between(
        POSTMORTEM_DOCUMENT_SERVICE,
        "public async writeBack(",
        "public async closeEditingSession(",
      ),
    ).toContain("postmortemNote: markdown,");
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: {
          showPostmortemOnStatusPage: true,
          postmortemNote: "What happened",
          subscriberNotificationStatusOnPostmortemPublished:
            StatusPageSubscriberNotificationStatus.Success,
        },
        written: { postmortemNote: "What happened, and why" },
      }),
    ).toBe(PostmortemNotificationAction.None);
    expect(publishing).toContain(
      "While it is published, what your team writes reaches the status page too, a few seconds after the typing pauses.",
    );
  });

  it("opens Edit Publishing on the Publishing card: one page, the attachments, then Publish on Status Page, which starts off", () => {
    const publish: string = fieldObject(
      POSTMORTEM_FORM,
      "Publish on Status Page",
    );

    expect(
      INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS.map(
        (field: PublishingField): string => {
          return field.title || "";
        },
      ),
    ).toEqual([
      "Postmortem Attachments",
      "Publish on Status Page",
      "Notify Subscribers",
      "Postmortem Published At",
    ]);

    // One page, and never what the postmortem says.
    for (const field of INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS) {
      expect({ field: field.title, stepId: field.stepId }).toEqual({
        field: field.title,
        stepId: undefined,
      });
      expect(Object.keys(field.field || {})).not.toContain("postmortemNote");
    }

    expect(POSTMORTEM_PAGE).not.toContain("formSteps=");
    expect(POSTMORTEM_PAGE).toContain("editButtonText={EDIT_PUBLISHING}");
    expect(POSTMORTEM_PAGE).toContain("editModalTitle={EDIT_PUBLISHING}");
    expect(publish).toContain("defaultValue: false,");
    expect(publishing).toContain("\n### Click Edit Publishing\n");
    expect(publishing).toContain(
      "On the **Publishing** card, under the postmortem, click **Edit Publishing**. The dialog asks everything on one page: **Postmortem Attachments**, then **Publish on Status Page**, which starts off, so the postmortem stays with your team.",
    );
  });

  it("asks Notify Subscribers, on, and Published At, now, once Publish on Status Page is on", () => {
    const notify: string = fieldObject(POSTMORTEM_FORM, "Notify Subscribers");
    const postedAt: string = fieldObject(
      POSTMORTEM_FORM,
      "Postmortem Published At",
    );
    const onPublishing: string = between(
      POSTMORTEM_FORM,
      "export function getPostmortemValuesWhenPublishingChanges(",
      "\n}\n",
    );

    expect(notify).toContain("defaultValue: true,");
    expect(notify).toContain("showIf: isPublishing,");
    expect(postedAt).toContain("showIf: isPublishing,");
    expect(onPublishing).toContain('current["postmortemPostedAt"] = now;');
    expect(publishing).toContain(
      "Turn on **Publish on Status Page**. Two more fields appear: **Notify Subscribers**, which is on, and **Postmortem Published At**, which is now.",
    );
    expect(publishing).toContain(
      "Change **Postmortem Published At** to show another time beside the postmortem.",
    );
  });

  it("shows on the card whether it is visible, whether subscribers are told, how that went and when it was published", () => {
    const titles: Array<string> = [
      "Postmortem visible on Status Page?",
      "Notify Subscribers",
      "Subscriber Notification Status",
      "Postmortem Published At",
    ];
    const positions: Array<number> = titles.map((title: string): number => {
      return POSTMORTEM_PAGE.indexOf(`title: "${title}",`);
    });

    // Every field is on the card, in the order the page names them.
    expect(
      positions.every((at: number): boolean => {
        return at > 0;
      }),
    ).toBe(true);
    expect(
      [...positions].sort((a: number, b: number): number => {
        return a - b;
      }),
    ).toEqual(positions);

    const cardLine: string =
      publishing.split("\n").find((line: string): boolean => {
        return line.startsWith("Click **Save Changes**. The card now shows");
      }) || "";

    expect(boldNames(cardLine)).toEqual(["Save Changes", ...titles]);
    expect(compact(CARD_MODEL_DETAIL)).toContain(
      compact("submitButtonText={`Save Changes`}"),
    );
    expect(publishing).toContain(
      "Click **Save Changes**. The card now shows **Postmortem visible on Status Page?**, **Notify Subscribers**, **Subscriber Notification Status** and **Postmortem Published At**.",
    );
  });

  it("is shown only on an incident the status page shows, with a note that says something", () => {
    expect(
      IncidentPostmortemPublication.isIncidentShown({
        isVisibleOnStatusPage: true,
        isPrivate: false,
      }),
    ).toBe(true);
    expect(
      IncidentPostmortemPublication.isIncidentShown({
        isVisibleOnStatusPage: true,
        isPrivate: true,
      }),
    ).toBe(false);
    expect(
      IncidentPostmortemPublication.isIncidentShown({
        isVisibleOnStatusPage: false,
        isPrivate: false,
      }),
    ).toBe(false);
    expect(
      IncidentPostmortemPublication.isPublished({
        showPostmortemOnStatusPage: true,
        postmortemNote: "  \n ",
      }),
    ).toBe(false);
    expect(readDashboardSource("Pages/Incidents/View/Settings.tsx")).toContain(
      'title: "Visible on Status Page",',
    );
    expect(publishing).toContain(
      "- **The incident must be on the status page.** A status page shows a postmortem only on an incident it shows: **Visible on Status Page** on, and the incident not private.",
    );
    expect(publishing).toContain(
      "- **The note must say something.** A postmortem published with an empty note is not shown, and nobody is told.",
    );
  });

  it("tells subscribers once: the first publish, again after being taken off, and not on a save or an edit", () => {
    const published: {
      showPostmortemOnStatusPage: boolean;
      postmortemNote: string;
      subscriberNotificationStatusOnPostmortemPublished: StatusPageSubscriberNotificationStatus;
    } = {
      showPostmortemOnStatusPage: true,
      postmortemNote: "What happened",
      subscriberNotificationStatusOnPostmortemPublished:
        StatusPageSubscriberNotificationStatus.Success,
    };

    // The first publish.
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: {
          showPostmortemOnStatusPage: false,
          postmortemNote: "What happened",
        },
        written: { showPostmortemOnStatusPage: true },
      }),
    ).toBe(PostmortemNotificationAction.Queue);
    // Saving it again, and editing it while it is published.
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: published,
        written: {
          showPostmortemOnStatusPage: true,
          postmortemNote: "What happened",
        },
      }),
    ).toBe(PostmortemNotificationAction.None);
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: published,
        written: { postmortemNote: "What happened, and why" },
      }),
    ).toBe(PostmortemNotificationAction.None);
    // Taken off, then published again.
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: { ...published, showPostmortemOnStatusPage: false },
        written: { showPostmortemOnStatusPage: true },
      }),
    ).toBe(PostmortemNotificationAction.Queue);
    expect(publishing).toContain(
      "- **Subscribers are told once**, the first time the status page shows the postmortem. Saving it again, or editing it while it is published, updates the page and tells nobody. Taking it off and publishing it again tells them again.",
    );
  });

  it("sends one published while its incident was hidden once the incident is made visible", () => {
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: {
          showPostmortemOnStatusPage: true,
          postmortemNote: "What happened",
          isVisibleOnStatusPage: false,
          isPrivate: false,
          subscriberNotificationStatusOnPostmortemPublished:
            StatusPageSubscriberNotificationStatus.Skipped,
          subscriberNotificationStatusMessageOnPostmortemPublished:
            IncidentPostmortemPublication.hiddenIncidentMessage,
        },
        written: { isVisibleOnStatusPage: true },
      }),
    ).toBe(PostmortemNotificationAction.QueueIfSkippedAsHidden);
    expect(publishing).toContain(
      "One published while its incident is hidden is sent when the incident is made visible.",
    );
  });

  it("reads Notify Subscribers when the notification goes out, so turning it on later sends nothing", () => {
    expect(POSTMORTEM_NOTIFICATION_JOB).toContain(
      "if (!incident.notifySubscribersOnPostmortemPublished) {",
    );
    expect(
      IncidentPostmortemPublication.getNotificationAction({
        stored: {
          showPostmortemOnStatusPage: true,
          postmortemNote: "What happened",
          subscriberNotificationStatusOnPostmortemPublished:
            StatusPageSubscriberNotificationStatus.Skipped,
        },
        written: { notifySubscribersOnPostmortemPublished: true },
      }),
    ).toBe(PostmortemNotificationAction.None);
    expect(publishing).toContain(
      "- **Notify Subscribers is read when the notification goes out.** Turning it on after the postmortem was published sends nothing.",
    );
  });

  it("shows how the notification went, with Retry after a failure", () => {
    expect(SubscriberNotificationResendCopy.retryButton).toBe("Retry");
    expect(POSTMORTEM_PAGE).toContain(
      "subscriberNotificationStatusOnPostmortemPublished:\n              StatusPageSubscriberNotificationStatus.Pending,",
    );
    expect(publishing).toContain(
      `**Subscriber Notification Status** shows whether the notification went out, and offers **${SubscriberNotificationResendCopy.retryButton}** when it failed.`,
    );
  });

  it("counts as published at Published At for the Time to postmortem measurement", () => {
    const preset: MeasurementPreset | undefined = getMeasurementPresets(
      MeasurementDomain.Incident,
    ).find((candidate: MeasurementPreset): boolean => {
      return candidate.id === "time-to-postmortem";
    });

    expect(preset?.name).toBe("Time to postmortem");
    expect(preset?.endMoment).toBe(
      IncidentMeasurementAnchorType.PostmortemPostedAt,
    );
    expect(postmortems).toContain(
      `**Postmortem Published At** is also when the postmortem counts as published for the **${preset?.name}** measurement: see [Ready-made measurements](/docs/incidents/settings#ready-made-measurements).`,
    );
  });
});

describe("postmortems of episodes", () => {
  const postmortems: string = english(POSTMORTEMS);
  const episodes: string = section(postmortems, "## Postmortems of episodes");

  it("are an episode's Postmortem page, under Investigation, written in its Edit Postmortem dialog, not together", () => {
    const investigation: string = between(
      EPISODE_MENU,
      '<SideMenuSection title="Investigation">',
      "</SideMenuSection>",
    );

    expect(investigation).toContain('title: "Postmortem",');
    expect(EPISODE_POSTMORTEM_PAGE).toContain(
      'editButtonText="Edit Postmortem"',
    );
    expect(compact(CARD_MODEL_DETAIL)).toContain(
      compact("submitButtonText={`Save Changes`}"),
    );
    expect(EPISODE_POSTMORTEM_PAGE).toContain("getPostmortemCardButtons({");
    expect(EPISODE_POSTMORTEM_PAGE).toContain("...POSTMORTEM_TEMPLATES,");

    // Not the incident's postmortem, written together: no comments, no versions.
    for (const part of [
      "PostmortemWorkspace",
      "PostmortemCommentsPanel",
      "PostmortemHistoryModal",
      "IncidentPostmortemComment",
      "IncidentPostmortemVersion",
    ]) {
      expect({ part, used: EPISODE_POSTMORTEM_PAGE.includes(part) }).toEqual({
        part,
        used: false,
      });
    }

    expect(episodes).toContain(
      "An incident episode has a **Postmortem** page too, under **Investigation**: one write-up for every incident in the episode. Click **Edit Postmortem** to write it, and **Save Changes** to save it: an episode's postmortem is written in a dialog, not together, and has no comments or version history.",
    );
  });

  it("fill that dialog in from a template or the AI, which reads the episode and its member incidents", () => {
    expect(EPISODE_AI_CONTEXT).toContain(
      "memberIncidents: Array<IncidentEpisodeMember>;",
    );
    expect(EPISODE_API).toContain(
      "IncidentEpisodeAIContextBuilder.formatEpisodeContextForPostmortem(",
    );
    // A template or a draft opens the same dialog, filled in, saved only on Save Changes.
    expect(compact(EPISODE_POSTMORTEM_PAGE)).toContain(
      compact(
        '{draftNote !== null ? (\n        <ModelFormModal<IncidentEpisode>\n          title="Edit Postmortem"\n          submitButtonText="Save Changes"',
      ),
    );
    expect(compact(EPISODE_POSTMORTEM_PAGE)).toContain(
      compact(
        "initialValues={{\n            postmortemNote: draftNote,\n          }}",
      ),
    );
    expect(EPISODE_POSTMORTEM_PAGE).toContain("setDraftNote(template.note);");
    expect(EPISODE_POSTMORTEM_PAGE).toContain(
      "setDraftNote(generatedContent);",
    );
    expect(episodes).toContain(
      "**Apply Template** and **Generate with AI**, on its card, open that dialog with the postmortem filled in, to read and change before you save it, and the AI reads the episode and its member incidents.",
    );
  });

  it("are the note alone, never on a status page, never drafted on their own", () => {
    const columns: Array<string> = new IncidentEpisode().getTableColumns()
      .columns;

    expect(columns).toContain("postmortemNote");
    expect(columns).not.toContain("postmortemAttachments");
    expect(columns).not.toContain("showPostmortemOnStatusPage");
    expect(EPISODE_STATE_TIMELINE_SERVICE).not.toContain("PostmortemRunner");
    expect(episodes).toContain(
      "An episode's postmortem is the note alone: it has no attachments, and no status page shows it. OneUptime AI does not draft one on its own when an episode resolves.",
    );
  });

  it("are generated only by the Project Owner, Project Admin or Edit Incident Episode", () => {
    expect(EPISODE_API).toContain(
      "CallerPermission.holdsAnyOf(props, [\n      Permission.ProjectOwner,\n      Permission.ProjectAdmin,\n      Permission.EditIncidentEpisode,\n    ]);",
    );
    expect(PermissionHelper.getTitle(Permission.EditIncidentEpisode)).toBe(
      "Edit Incident Episode",
    );
    expect(episodes).toContain(
      "Generating one takes the Project Owner or Project Admin role, or a custom role with the Edit Incident Episode permission.",
    );
  });

  it("leave alerts and maintenance events with no postmortem", () => {
    expect(new Alert().getTableColumns().columns).not.toContain(
      "postmortemNote",
    );
    expect(new ScheduledMaintenance().getTableColumns().columns).not.toContain(
      "postmortemNote",
    );
    expect(episodes).toContain(
      "Alerts and maintenance events have no postmortem.",
    );
  });
});

describe("a postmortem through the API", () => {
  const postmortems: string = english(POSTMORTEMS);
  const api: string = section(postmortems, "## Through the API");
  const incident: Incident = new Incident();

  it("is fields of the incident, read and written through /api/incident, its note as the team last wrote it", () => {
    expect(incident.crudApiPath?.toString()).toBe("/incident");
    expect(
      firstColumn(api).map((cell: string): string => {
        return cell.replace(/`/g, "");
      }),
    ).toEqual([
      "postmortemNote",
      "showPostmortemOnStatusPage",
      "notifySubscribersOnPostmortemPublished",
      "postmortemPostedAt",
      "postmortemStatusId",
    ]);

    for (const column of firstColumn(api)) {
      const name: string = column.replace(/`/g, "");

      expect({
        column: name,
        isColumn: incident.getTableColumns().columns.includes(name),
      }).toEqual({
        column: name,
        isColumn: true,
      });
    }

    // What the team writes, written back as Markdown.
    expect(
      between(
        POSTMORTEM_DOCUMENT_SERVICE,
        "public async writeBack(",
        "public async closeEditingSession(",
      ),
    ).toContain("const markdown: string = yDocToMarkdown(document);");
    expect(api).toContain(
      "A postmortem is a set of fields on the incident, read and written through `/api/incident` like the rest of it:",
    );
    expect(api).toContain(
      "| `postmortemNote` | What the postmortem says, in Markdown, as your team last wrote it. |",
    );
  });

  it("starts unpublished, with subscribers to be told", () => {
    expect(
      incident.getTableColumnMetadata("showPostmortemOnStatusPage")
        .defaultValue,
    ).toBe(false);
    expect(
      incident.getTableColumnMetadata("notifySubscribersOnPostmortemPublished")
        .defaultValue,
    ).toBe(true);
    expect(api).toContain(
      "| `showPostmortemOnStatusPage` | Whether the postmortem is published on your status pages. Starts `false`. |",
    );
    expect(api).toContain(
      "| `notifySubscribersOnPostmortemPublished` | Whether subscribers are told when it is published. Starts `true`. |",
    );
  });

  it("merges a note written through the API into the postmortem as it is written, keeping the edits not in the note yet, and records it in the feed at once", () => {
    const written: string = "## Impact\n\nCheckout failed for 20 minutes.";
    const document: ReturnType<typeof createYDocFromMarkdown> =
      createYDocFromMarkdown(written);
    const elsewhere: string = between(
      POSTMORTEM_COLLABORATION,
      "public static async onNoteWrittenElsewhere(",
      "public static queueEvent(",
    );
    const noteChanged: string = between(
      INCIDENT_SERVICE,
      "if (IncidentPostmortemPublication.isNoteChanged(comparison)) {",
      "const action: PostmortemNotificationAction =",
    );

    // The team adds a line, not written back to the note yet.
    applyMarkdownToYDoc({
      document: document,
      markdown: `${written}\n\nThe pool was too small.`,
    });
    // The API writes a summary above what the note said.
    mergeMarkdownIntoYFragment({
      fragment: getDocumentFragment(document),
      base: written,
      theirs: `## Summary\n\nThe database ran out of connections.\n\n${written}`,
    });
    expect(yDocToMarkdown(document).trim()).toBe(
      "## Summary\n\nThe database ran out of connections.\n\n## Impact\n\nCheckout failed for 20 minutes.\n\nThe pool was too small.",
    );
    // The service merges a note so, and sends what changed to every open editor.
    expect(
      between(
        POSTMORTEM_DOCUMENT_SERVICE,
        "export const mergeNoteIntoState:",
        "\n};\n",
      ),
    ).toContain("mergeMarkdownIntoYFragment({");
    expect(elsewhere).toContain(
      "await IncidentPostmortemDocumentService.mergeNoteWrittenElsewhere({",
    );
    expect(elsewhere).toContain("kind: PostmortemDocumentEventKind.Update,");
    expect(elsewhere).toContain("exceptSocketId: null,");
    // A note the editor did not write: merged, and in the feed at once.
    expect(compact(noteChanged)).toContain(
      compact(
        "if (!data.isWrittenByPostmortemEditor) {\n        await this.writePostmortemNoteFeedItem({",
      ),
    );
    expect(noteChanged).toContain(
      "PostmortemCollaboration.onNoteWrittenElsewhere({",
    );
    expect(api).toContain(
      "A `postmortemNote` written through the API is merged into the postmortem your team is writing: every open editor shows it at once, and edits not yet in the note are kept. The incident's feed records it at once.",
    );
  });

  it("is published by writing the switch on over a written note, as Edit Publishing does", () => {
    expect(
      IncidentPostmortemPublication.isPublishedByUpdate({
        stored: {
          showPostmortemOnStatusPage: false,
          postmortemNote: "What happened",
        },
        written: { showPostmortemOnStatusPage: true },
      }),
    ).toBe(true);
    expect(
      IncidentPostmortemPublication.isPublishedByUpdate({
        stored: { showPostmortemOnStatusPage: false, postmortemNote: "" },
        written: { showPostmortemOnStatusPage: true },
      }),
    ).toBe(false);
    // Edit Publishing writes the same switch.
    expect(
      INCIDENT_POSTMORTEM_PUBLISHING_FORM_FIELDS.some(
        (field: PublishingField): boolean => {
          return Object.keys(field.field || {}).includes(
            "showPostmortemOnStatusPage",
          );
        },
      ),
    ).toBe(true);
    expect(api).toContain(
      "Writing `showPostmortemOnStatusPage` as `true` over a written `postmortemNote` publishes the postmortem, as **Edit Publishing** does.",
    );
  });

  it("names the postmortem's status, one of the project's statuses at /api/incident-postmortem-status, which publishing moves unless the write names one", () => {
    expect(incident.getTableColumnMetadata("postmortemStatus").modelType).toBe(
      IncidentPostmortemStatus,
    );
    expect(
      incident.getTableColumnMetadata("postmortemStatus")
        .manyToOneRelationColumn,
    ).toBe("postmortemStatusId");
    expect(new IncidentPostmortemStatus().crudApiPath?.toString()).toBe(
      "/incident-postmortem-status",
    );
    expect(api).toContain(
      "| `postmortemStatusId` | The postmortem's status: one of the project's statuses, at `/api/incident-postmortem-status`. |",
    );

    const statuses: Array<Record<string, unknown>> = defaultStatusRows();
    const publishing: {
      stored: { postmortemNote: string; showPostmortemOnStatusPage: boolean };
      statusIdBefore: string;
    } = {
      stored: {
        postmortemNote: "What happened",
        showPostmortemOnStatusPage: false,
      },
      statusIdBefore: "status-2",
    };

    expect(
      (
        PostmortemStatusUtil.getAutomaticMove({
          statuses: statuses,
          ...publishing,
          written: { showPostmortemOnStatusPage: true },
        }) as Record<string, unknown> | null
      )?.["name"],
    ).toBe("Completed");
    expect(
      PostmortemStatusUtil.getAutomaticMove({
        statuses: statuses,
        ...publishing,
        written: {
          showPostmortemOnStatusPage: true,
          postmortemStatusId: "status-2",
        },
      }),
    ).toBeNull();
    expect(api).toContain(
      "publishes the postmortem, as **Edit Publishing** does. It moves the postmortem to **Completed** as well, unless the same write sets `postmortemStatusId`.",
    );
  });

  it("keeps a postmortem's comments and versions as records of their own, a version's words read by OneUptime", () => {
    const comment: IncidentPostmortemComment = new IncidentPostmortemComment();
    const version: IncidentPostmortemVersion = new IncidentPostmortemVersion();
    const columnsOf: (
      model: IncidentPostmortemComment | IncidentPostmortemVersion,
      names: Array<string>,
    ) => Array<{ column: string; isColumn: boolean }> = (
      model: IncidentPostmortemComment | IncidentPostmortemVersion,
      names: Array<string>,
    ): Array<{ column: string; isColumn: boolean }> => {
      return names.map(
        (name: string): { column: string; isColumn: boolean } => {
          return {
            column: name,
            isColumn: model.getTableColumns().columns.includes(name),
          };
        },
      );
    };
    const commentColumns: Array<string> = [
      "incidentId",
      "note",
      "threadId",
      "quotedText",
      "mentionedUserIds",
      "isResolved",
    ];
    const versionColumns: Array<string> = [
      "incidentId",
      "markdown",
      "name",
      "kind",
    ];

    expect(comment.getCrudApiPath()?.toString()).toBe(
      "/incident-postmortem-comment",
    );
    expect(version.getCrudApiPath()?.toString()).toBe(
      "/incident-postmortem-version",
    );
    expect(columnsOf(comment, commentColumns)).toEqual(
      commentColumns.map(
        (name: string): { column: string; isColumn: boolean } => {
          return { column: name, isColumn: true };
        },
      ),
    );
    expect(columnsOf(version, versionColumns)).toEqual(
      versionColumns.map(
        (name: string): { column: string; isColumn: boolean } => {
          return { column: name, isColumn: true };
        },
      ),
    );
    expect(Object.values(PostmortemVersionKind)).toEqual([
      "Saved",
      "EditingSession",
      "BeforeReplace",
    ]);
    // Only the comment that starts a thread is resolved.
    expect(POSTMORTEM_COMMENT_SERVICE).toContain(
      "A reply is not resolved on its own.",
    );
    // A person's version keeps the postmortem as OneUptime reads it then.
    expect(compact(POSTMORTEM_VERSION_SERVICE)).toContain(
      compact('if (!isOneUptime || typeof data["markdown"] !== "string") {'),
    );
    expect(api).toContain(
      "A postmortem's comments are records of their own, at `/api/incident-postmortem-comment`: each with its `incidentId`, its `note`, the `threadId` of the comment it replies to, the `quotedText` it was left on, the `mentionedUserIds` it tells and, on the comment that starts a thread, `isResolved`. Its versions are at `/api/incident-postmortem-version`: each with its `incidentId`, `markdown`, `name` and `kind` (`Saved`, `EditingSession` or `BeforeReplace`). A version you create keeps the postmortem as it reads at that moment, whatever `markdown` you send.",
    );
  });
});

describe("where each postmortem stands", () => {
  const postmortems: string = english(POSTMORTEMS);
  const standing: string = section(
    postmortems,
    "## Track where each postmortem stands",
  );
  const moving: string = section(postmortems, "### How a postmortem moves");
  const yourself: string = section(postmortems, "### Move it yourself");
  const ownStatuses: string = section(
    postmortems,
    "### Make the statuses your own",
  );
  const statuses: Array<Record<string, unknown>> = defaultStatusRows();

  function progressOf(name: string): PostmortemProgress | null {
    const status: Record<string, unknown> | undefined = statuses.find(
      (candidate: Record<string, unknown>): boolean => {
        return candidate["name"] === name;
      },
    );

    return PostmortemStatusUtil.getProgress({
      statuses: statuses,
      statusId: status?.["_id"] as string,
    });
  }

  function nameOf(status: unknown): string | null {
    return status
      ? ((status as Record<string, unknown>)["name"] as string)
      : null;
  }

  it("is shown under Status at the top of the Postmortem card", () => {
    expect(POSTMORTEM_SUMMARY).toContain('<DetailFieldLabel title="Status" />');
    expect(POSTMORTEM_SUMMARY).toContain("<PostmortemStatusPicker");
    expect(standing).toContain(
      "Every incident's postmortem is in one of the project's postmortem statuses, shown under **Status** at the top of its **Postmortem** card.",
    );
  });

  it("lists a new project's four statuses, each with what it means and whether it is still owed", () => {
    expect(PROJECT_SERVICE).toContain(
      "this.addDefaultIncidentPostmortemStatuses(createdItem),",
    );
    expect(firstColumn(standing)).toEqual(
      DEFAULT_POSTMORTEM_STATUSES.map(
        (status: DefaultPostmortemStatus): string => {
          return `**${status.name}**`;
        },
      ),
    );

    for (const status of DEFAULT_POSTMORTEM_STATUSES) {
      const owed: boolean = progressOf(status.name) !== PostmortemProgress.Done;

      expect(standing).toContain(
        `| **${status.name}** | ${status.description} | ${owed ? "Yes" : "No"} |`,
      );
    }

    expect(standing).toContain(
      "A new project has four. A postmortem in **Not Started** or **Draft** is still owed; one in **Completed** or **Not Needed** is not:",
    );
  });

  it("starts by its fields, moves forward on its first note and on publishing, and never back or over a pick", () => {
    const starting: (postmortem: Record<string, unknown>) => string | null = (
      postmortem: Record<string, unknown>,
    ): string | null => {
      return nameOf(
        PostmortemStatusUtil.getStartingStatus({
          statuses: statuses,
          postmortem: postmortem,
        }),
      );
    };

    expect(starting({ postmortemNote: "" })).toBe("Not Started");
    expect(starting({ postmortemNote: "## What happened" })).toBe("Draft");
    expect(
      starting({
        postmortemNote: "## What happened",
        showPostmortemOnStatusPage: true,
      }),
    ).toBe("Completed");

    const move: (data: {
      before: string;
      stored: Record<string, unknown>;
      written: Record<string, unknown>;
    }) => string | null = (data: {
      before: string;
      stored: Record<string, unknown>;
      written: Record<string, unknown>;
    }): string | null => {
      const before: Record<string, unknown> | undefined = statuses.find(
        (status: Record<string, unknown>): boolean => {
          return status["name"] === data.before;
        },
      );

      return nameOf(
        PostmortemStatusUtil.getAutomaticMove({
          statuses: statuses,
          stored: data.stored,
          written: data.written,
          statusIdBefore: before?.["_id"] as string,
        }),
      );
    };

    // The first note: Not Started to Draft, and nothing else moves.
    expect(
      move({
        before: "Not Started",
        stored: { postmortemNote: "" },
        written: { postmortemNote: "## Impact" },
      }),
    ).toBe("Draft");
    expect(
      move({
        before: "Completed",
        stored: { postmortemNote: "" },
        written: { postmortemNote: "## Impact" },
      }),
    ).toBeNull();
    // Publishing: to Completed, unless done already.
    expect(
      move({
        before: "Draft",
        stored: { postmortemNote: "## Impact" },
        written: { showPostmortemOnStatusPage: true },
      }),
    ).toBe("Completed");
    expect(
      move({
        before: "Not Needed",
        stored: { postmortemNote: "## Impact" },
        written: { showPostmortemOnStatusPage: true },
      }),
    ).toBeNull();
    // Never back: clearing the note, taking it off the status page.
    expect(
      move({
        before: "Draft",
        stored: { postmortemNote: "## Impact" },
        written: { postmortemNote: "" },
      }),
    ).toBeNull();
    expect(
      move({
        before: "Completed",
        stored: {
          postmortemNote: "## Impact",
          showPostmortemOnStatusPage: true,
        },
        written: { showPostmortemOnStatusPage: false },
      }),
    ).toBeNull();
    // A status picked in the same save stands.
    expect(
      move({
        before: "Not Started",
        stored: { postmortemNote: "" },
        written: { postmortemNote: "## Impact", postmortemStatusId: "x" },
      }),
    ).toBeNull();

    for (const line of [
      "- A new incident's postmortem starts in **Not Started**, or in **Draft** when the incident is declared with a note, or in **Completed** when that note is published with it.",
      "- The first note of a postmortem in **Not Started** moves it to **Draft**, whether someone writes it, applies a template or OneUptime AI drafts it.",
      "- Publishing it on the status page moves it to **Completed**, unless it is done already.",
      "It never moves back: clearing the note, or taking the postmortem off the status page, leaves its status where it is. A status someone picks in the same save always stands.",
    ]) {
      expect(moving).toContain(line);
    }
  });

  it("moves from its status under Move postmortem to, by the roles that write it", () => {
    const incident: Incident = new Incident();

    expectLabelDeclared(
      POSTMORTEM_STATUS_PICKER,
      "POSTMORTEM_STATUS_MENU_TITLE",
      "Move postmortem to",
    );
    expect(POSTMORTEMS_TABLE).toContain("<PostmortemStatusPicker");
    expect(
      [
        ...(incident.getColumnAccessControlFor("postmortemStatusId")?.update ||
          []),
      ].sort(),
    ).toEqual(
      [
        ...(incident.getColumnAccessControlFor("postmortemNote")?.update || []),
      ].sort(),
    );
    expect(yourself).toContain(
      "Click the status, on the incident's **Postmortem** page or on its row of the postmortems list, and pick one under **Move postmortem to**. The postmortem moves at once. Moving a postmortem takes the roles that write one, and anyone who can read the incident sees where its postmortem stands.",
    );
  });

  it("is the project's own list under Incidents → Settings → Postmortem Statuses, a new status just above Completed", () => {
    const incidents: Array<MenuSection> = menuSections(INCIDENTS_MENU);
    const status: IncidentPostmortemStatus = new IncidentPostmortemStatus();

    expect(sectionByTitle(incidents, "Settings").items).toContain(
      "Templates & Notes",
    );
    expect(
      readDashboardSource(
        "Pages/Incidents/Settings/IncidentTemplatesAndNotesSettings.tsx",
      ),
    ).toContain('name: "Postmortem Statuses"');
    expect(status.singularName).toBe("Postmortem Status");
    expect(
      STATE_SETTINGS_COPY[StateListType.IncidentPostmortemStatus]
        .namePlaceholder,
    ).toBe("In Review");
    expect(
      STATE_LISTS[StateListType.IncidentPostmortemStatus].insertAboveFlag,
    ).toBe("isCompletedStatus");
    expect(ownStatuses).toContain(
      "Open **Incidents → Settings → Postmortem Statuses**, click **Create Postmortem Status**, and give it a name, such as **In Review**, a color and a description. A new status goes just above **Completed**; drag a status to change where it sits.",
    );
  });

  it("counts a status by where it sits, as Counts as shows it", () => {
    const countsAs: StateSettingsCountsAsCopy | undefined =
      STATE_SETTINGS_COPY[StateListType.IncidentPostmortemStatus].countsAs;

    expect(countsAs?.title).toBe("Counts as");
    expect(countsAs?.aboveAll).toBe("Not started");
    expect(countsAs?.byBuiltIn).toEqual({
      isNotStartedStatus: "Not started",
      isDraftStatus: "In progress",
      isCompletedStatus: "Done",
    });

    // A project's own In Review, between Draft and Completed, is still owed.
    const withReview: Array<Record<string, unknown>> = [
      ...statuses.slice(0, 2),
      { _id: "status-review", name: "In Review", order: 3 },
      ...statuses
        .slice(2)
        .map((row: Record<string, unknown>): Record<string, unknown> => {
          return { ...row, order: (row["order"] as number) + 1 };
        }),
    ];

    expect(
      PostmortemStatusUtil.getProgress({
        statuses: withReview,
        statusId: "status-review",
      }),
    ).toBe(PostmortemProgress.InProgress);
    expect(ownStatuses).toContain(
      "Where a status sits decides what it counts as, shown under **Counts as**: above **Draft**, **Not started**; from **Draft** down, **In progress**; from **Completed** down, **Done**, and no longer owed. **In Review**, between them, is still owed; **Not Needed**, below **Completed**, is not.",
    );
  });

  it("keeps the three built in, archives the rest, and is edited by the roles that manage incidents", () => {
    const status: IncidentPostmortemStatus = new IncidentPostmortemStatus();

    expect(
      STATE_LISTS[StateListType.IncidentPostmortemStatus].builtIns.map(
        (builtIn: { flag: string }): string => {
          return builtIn.flag;
        },
      ),
    ).toEqual(["isNotStartedStatus", "isDraftStatus", "isCompletedStatus"]);
    expect(ARCHIVABLE_VALUE_COPY_SOURCE).toContain(
      'archivedTitle: translationKey("Archived Postmortem Statuses"),',
    );

    for (const permissions of [
      status.getCreatePermissions(),
      status.getUpdatePermissions(),
      status.getDeletePermissions(),
    ]) {
      expect(rolesOf(permissions)).toEqual([
        "Project Owner",
        "Project Admin",
        "Incident Admin",
      ]);
    }

    expect(ownStatuses).toContain(
      "**Not Started**, **Draft** and **Completed** are built in, since OneUptime moves postmortems into them: you can rename and recolor them, but not delete or archive them, and they keep their order.",
    );
    expect(ownStatuses).toContain(
      "**Archived Postmortem Statuses**, folded under the table, lists them, with **Unarchive** to bring one back. Creating, editing and deleting statuses takes the Project Owner, Project Admin or Incident Admin role, or a custom role with the matching Postmortem Status permission.",
    );
  });
});

describe("every postmortem in one list", () => {
  const postmortems: string = english(POSTMORTEMS);
  const list: string = section(postmortems, "## See every postmortem");

  it("is Incidents → Postmortems, with the incident, its title, status, severity, owners and when it was declared", () => {
    const incidents: Array<MenuSection> = menuSections(INCIDENTS_MENU);

    expect(sectionByTitle(incidents, "Overview").items).toContain(
      "Postmortems",
    );
    expect(
      Array.from(
        POSTMORTEMS_TABLE.slice(
          POSTMORTEMS_TABLE.indexOf("columns={["),
        ).matchAll(/\n {12}title: "([^"]+)",/g),
      ).map((match: RegExpMatchArray): string => {
        return match[1] as string;
      }),
    ).toEqual([
      "Incident",
      "Title",
      "Postmortem Status",
      "Severity",
      "Owners",
      "Declared",
      "Labels",
    ]);
    // Labels is there for those who want it, from Columns.
    expect(
      POSTMORTEMS_TABLE.slice(POSTMORTEMS_TABLE.indexOf('title: "Labels",')),
    ).toContain("isHiddenByDefault: true,");
    expect(POSTMORTEMS_TABLE).toContain('viewButtonText="View"');
    expect(POSTMORTEMS_TABLE).toContain(
      "RouteMap[PageMap.INCIDENT_VIEW_POSTMORTEM] as Route",
    );
    expect(list).toContain(
      "**Incidents → Postmortems** lists the postmortem of every incident in the project, newest first, with the columns **Incident**, **Title**, **Postmortem Status**, **Severity**, **Owners** and **Declared**. **View** on a row opens the incident's **Postmortem** page.",
    );
  });

  it("counts each status in a tile that lists only those, and a second click lists them all", () => {
    expect(POSTMORTEM_STATUS_TILES).toContain(
      'data.setFacetSelection(POSTMORTEM_STATUS_FACET_KEY, [], "is");',
    );
    expect(POSTMORTEMS_TABLE).toContain("<PostmortemStatusSummaryCards");
    expect(list).toContain(
      "Above the list, a tile per status counts the postmortems in it. Click a tile to list only those, and click it again to list them all.",
    );
  });

  it("filters by owner, severity, status, incident state, labels and what the incident affects", () => {
    expect(RESOURCE_OWNERS_HOOK).toContain('label="Owner"');
    expect(RESOURCE_OWNERS_HOOK).toContain('label="Labels"');
    expect(POSTMORTEMS_TABLE).toContain("showLabelsFacet: true,");
    expect(
      Array.from(
        POSTMORTEM_LIST_FACETS_SOURCE.matchAll(
          /label: translationKey\("([^"]+)"\)/g,
        ),
      ).map((match: RegExpMatchArray): string => {
        return match[1] as string;
      }),
    ).toEqual(["Severity", "Incident State"]);
    expect(POSTMORTEM_LIST_FACETS_SOURCE).toContain(
      "label: POSTMORTEM_STATUS_FACET_LABEL,",
    );
    expect(POSTMORTEM_LIST_FACETS_SOURCE).toContain(
      "buildAffectedResourcesFacet<Incident>({",
    );
    expect(POSTMORTEMS_TABLE).toContain("urlStateKey={POSTMORTEMS_TABLE_ID}");
    expect(list).toContain(
      "Filter the list with the chips above it: **Owner**, a person or a team; **Severity**; **Postmortem Status**; **Incident State**; **Labels**; and **Affected Resources**.",
    );
    expect(list).toContain(
      "The filters are kept in the page's address, so you can bookmark the list or share it.",
    );
  });

  it("changes many at once: Change Postmortem Status, Add Owner and Remove Owner", () => {
    expectLabelDeclared(
      BULK_POSTMORTEM_STATUS,
      "CHANGE_POSTMORTEM_STATUS",
      "Change Postmortem Status",
    );
    expect(POSTMORTEMS_TABLE).toContain(
      "buttons: [statusBulkAction, ...ownerBulkActions],",
    );
    expect(list).toContain(
      "To change many at once, select them and open **Bulk Actions**: **Change Postmortem Status** moves them all to one status, such as **Not Needed** for incidents that need none, and **Add Owner** and **Remove Owner** change who owns them.",
    );
  });

  it("leaves out episodes, whose postmortem has no status and keeps the card's own buttons", () => {
    const episodes: string = section(postmortems, "## Postmortems of episodes");

    expect(EPISODE_POSTMORTEM_PAGE).not.toContain("postmortemStatus");
    // An episode's card still offers Apply Template and Generate with AI as buttons.
    expect(EPISODE_POSTMORTEM_PAGE).toContain(
      "buttons: getPostmortemCardButtons({",
    );
    expect(POSTMORTEM_CARD_BUTTONS).toContain('title: "Generate with AI",');
    expect(POSTMORTEM_CARD_BUTTONS).toContain(
      'if (options.hasTemplates) {\n    buttons.push({\n      title: "Apply Template",',
    );
    expect(episodes).toContain(
      "**Apply Template** and **Generate with AI**, on its card, open that dialog",
    );
    expect(episodes).toContain(
      "It has no status either, and the postmortems list leaves it out.",
    );
  });
});
