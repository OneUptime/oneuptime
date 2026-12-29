import AttentionRowOwner from "./AttentionRowOwner";
import { HomeList, HomeOverviewData, HomeRowWhose } from "./HomeOverviewData";
import { getHomeListRoute } from "./HomeListRoute";
import {
  HOME_ATTENTION_PARAM,
  HOME_URL_STATE_KEY,
  HomeOwnerFacets,
} from "./HomeOwnerFilter";
import { OWNERS_CLEAR_HEADLINE } from "./ProjectHealth";
import { formatRelativeTime, toDate } from "./HomeRelativeTime";
import { HOME_ROW_CARD_BODY_CLASS_NAME } from "./HomeRowCard";
import { STATUS_LABELS } from "../AIInsights/InsightPresentation";
import AppLink from "../AppLink/AppLink";
import { ISSUE_KIND_LABELS } from "../DataObservability/IssuesCopy";
import { getAttentionRoute } from "../DataObservability/OverviewAttention";
import { getMonitorTypeTitleInLanguage } from "../Monitor/MonitorTypeTitle";
import { SETUP_HEALTH_HOME_WORDS } from "../SetupHealth/SetupHealthHomeWords";
import { getSlosAtRiskQueryParams } from "../Slo/SloListFacetRoute";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import Route from "Common/Types/API/Route";
import { Amber500, Gray500, Indigo500, Red500 } from "Common/Types/BrandColors";
import Color from "Common/Types/Color";
import { HomeOverviewSignal } from "Common/Types/Dashboard/DashboardHomeOverview";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import IconProp from "Common/Types/Icon/IconProp";
import AIInsightSeverity from "Common/Types/AI/AIInsightSeverity";
import {
  DataAttentionItem,
  DataAttentionKind,
} from "Common/Types/DataObservability/DataObservabilityAttention";
import SecuritySeverity from "Common/Types/SecuritySeverity";
import SloStatus from "Common/Types/ServiceLevelObjective/SloStatus";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import { COULD_NOT_LOAD_THIS_LIST } from "Common/UI/Components/Table/EmptyTableMessage";
import TableEmptyState, {
  TableEmptyStateKind,
} from "Common/UI/Components/Table/TableEmptyState";
import { CLEAR_FILTERS } from "Common/UI/Components/Table/TableEmptyStateBuilders";
import {
  getPillColors,
  getPillDotStyle,
} from "Common/UI/Components/Pill/PillColors";
import Navigation from "Common/UI/Utils/Navigation";
import RememberedFilters from "Common/UI/Utils/RememberedFilters";
import {
  PluralTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import {
  isRecordNameAsWritten,
  translateRecordName,
} from "Common/Utils/DefaultRecordNames";
import { StateListType } from "Common/Utils/StateOrder";
import useTranslator from "Common/UI/Utils/UseTranslator";
import {
  getLineDirection,
  LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME,
} from "Common/UI/Utils/LineDirection";
import { ReadingDirection } from "Common/Types/ReadingDirection";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import Alert from "Common/Models/DatabaseModels/Alert";
import AlertState from "Common/Models/DatabaseModels/AlertState";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import Incident from "Common/Models/DatabaseModels/Incident";
import IncidentState from "Common/Models/DatabaseModels/IncidentState";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import SecurityCase from "Common/Models/DatabaseModels/SecurityCase";
import SecurityPlaybookRun from "Common/Models/DatabaseModels/SecurityPlaybookRun";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
  useState,
} from "react";
import InlineSeparator from "Common/UI/Components/InlineSeparator/InlineSeparator";
import { getUnresolvedExceptionsListQuery } from "../../Utils/ExceptionsCoveringTimeRange";

/*
 * What is wrong in the project right now, by name: the open incidents, the
 * open alerts, the monitors that are not operational, the SLOs whose budget
 * is burning and the maintenance in progress. The strip above says how many;
 * this says which, and every row opens the record.
 *
 * The rows are read in Home's one batch (HomeOverviewData): the first few of
 * each kind, most relevant first, with the total beside the kind's name and
 * a "View all" into the full list. Kinds with nothing open are left out, so
 * the card only ever shows what needs someone.
 *
 * On Home the card is as tall as its row, and the column beside it is often
 * taller. A list keeps its rows at the top; a state with nothing to list -
 * all clear, nothing monitored yet, or a list that could not be loaded - is
 * the product's empty state, in the middle of the card.
 *
 * Filtered by owner (#12701), it lists what the Owner chip matches, and
 * each View all opens its list with the same chip set. The products' open
 * work has no owners and Setup is the project's own setup, so neither is
 * listed then. With nothing open among what the filter matches, it says so,
 * and that what the filter leaves out is not listed - never that nothing
 * needs attention.
 */

export enum AttentionGroupKey {
  Incidents = "incidents",
  Alerts = "alerts",
  Monitors = "monitors",
  Slos = "slos",
  SecurityCases = "security-cases",
  SecurityApprovals = "security-approvals",
  DataSecurityIssues = "data-security-issues",
  DataObservabilityIssues = "data-observability-issues",
  Exceptions = "exceptions",
  AiInsights = "ai-insights",
  Maintenance = "maintenance",
}

export interface AttentionRowTime {
  date: Date;
  // How the time is said: "2 hours ago" alone, or "Ends in 2 hours".
  template?: string | undefined;
}

export interface AttentionRow {
  id: string;
  // What the user named it: drawn as it is, never translated.
  title: string;
  // The number and severity, the monitor type or the budget left.
  subtitle?: string | undefined;
  // The colour of the bar at the row's left edge.
  accentColor: Color;
  /*
   * The record's state or status, as its badge reads it: a name the
   * project gave it as written (isUserContent), one of OneUptime's own in
   * the reader's language (Common/Utils/DefaultRecordNames).
   */
  pill?: { text: string; color: Color; isUserContent: boolean } | undefined;
  time?: AttentionRowTime | undefined;
  /*
   * Somebody is on it: it has left the state new ones start in. Left out
   * for what nobody acknowledges - a monitor, an SLO.
   */
  isPickedUp?: boolean | undefined;
  // Whose it is, where the server says (#16255).
  whose?: HomeRowWhose | undefined;
  to: Route;
}

export interface AttentionGroup {
  key: AttentionGroupKey;
  title: string;
  icon: IconProp;
  iconClassName: string;
  count: number;
  rows: Array<AttentionRow>;
  viewAll: PageMap;
  /*
   * That list's own filters, in its address, when it holds more than the
   * group: the SLOs list showing only the SLOs at risk.
   */
  viewAllQuery?: Dictionary<string> | undefined;
}

export const NEEDS_ATTENTION_TITLE: string = translationKey("Needs attention");

// The mark on a row its reader answers for, and why it is there (#16255).
export const YOURS: string = translationKey("Yours");

export const YOURS_TOOLTIP: string = translationKey(
  "You or one of your teams owns it, you hold a role on it, or you are on call for it.",
);

/*
 * WAITING, OR PICKED UP, IN ONE GLANCE (#16255). As mail tells the unread
 * from the read: what nobody is on yet has a bold name beside a full bar,
 * what somebody is on a plain one beside a faded bar. Its state says it in
 * words, so nothing rests on the weight or the colour alone.
 */
const getTitleClassName: (isPickedUp: boolean | undefined) => string = (
  isPickedUp: boolean | undefined,
): string => {
  if (isPickedUp === undefined) {
    return "font-medium text-gray-900";
  }

  return isPickedUp ? "text-gray-600" : "font-semibold text-gray-900";
};

export const ALL_CLEAR_TITLE: string = translationKey(
  "Nothing needs your attention",
);

export const ALL_CLEAR_DESCRIPTION: string = translationKey(
  "There are no open incidents or alerts, every monitor is operational and every SLO is within its error budget.",
);

export const ALL_CLEAR_ACTIVE_PRODUCTS_DESCRIPTION: string = translationKey(
  "There are no open incidents, alerts, or issues across your active products.",
);

export const NOTHING_MONITORED_TITLE: string = translationKey(
  "Problems will show up here",
);

export const NOTHING_MONITORED_DESCRIPTION: string = translationKey(
  "Once something is monitored, every open incident, alert and failing check is listed here first.",
);

export const UNAVAILABLE_DESCRIPTION: string = translationKey(
  "Use Try again above to load it.",
);

export const NEEDS_ATTENTION_DESCRIPTION: string = translationKey(
  "What is open in this project right now, most urgent first. Open a row to respond.",
);

// The card's description while Home is filtered by owner (#12701).
export const OWNERS_NEEDS_ATTENTION_DESCRIPTION: string = translationKey(
  "What is open right now that matches the owner filter, most urgent first. Open a row to respond.",
);

// Nothing open matches the owner filter: what the list leaves out.
export const OWNERS_ALL_CLEAR_DESCRIPTION: string = translationKey(
  "Anything the filter leaves out is not listed here.",
);

const OCCURRENCE_COUNT_TEMPLATE: PluralTemplate = {
  one: "{{count}} occurrence",
  other: "{{count}} occurrences",
};

/*
 * A state with nothing to list - all clear, nothing monitored yet, or a
 * list that could not be loaded - takes the room the card has and sits in
 * its middle: beside a taller column the card is tall, and the state at its
 * top would leave the rest of the card blank under it.
 */
export const CENTERED_STATE_CLASS_NAME: string =
  "flex flex-1 flex-col justify-center border-t border-gray-100 px-5 md:px-6";

const ENDS_TEMPLATE: string = translationKey("Ends {{time}}");
const STARTED_TEMPLATE: string = translationKey("Started {{time}}");

type JoinPartsFunction = (
  parts: Array<string | null | undefined>,
) => string | undefined;

// Names and numbers side by side: "INC-42 · SEV-1". Not a sentence.
const joinParts: JoinPartsFunction = (
  parts: Array<string | null | undefined>,
): string | undefined => {
  const present: Array<string> = parts.filter(
    (part: string | null | undefined): part is string => {
      return Boolean(part && part.trim());
    },
  );

  return present.length > 0 ? present.join(" · ") : undefined;
};

type ColorOfFunction = (
  value: Color | string | null | undefined,
  fallback: Color,
) => Color;

const colorOf: ColorOfFunction = (
  value: Color | string | null | undefined,
  fallback: Color,
): Color => {
  if (!value) {
    return fallback;
  }

  return value instanceof Color ? value : new Color(value.toString());
};

type ViewRouteFunction = (pageMap: PageMap, id: string) => Route;

const viewRoute: ViewRouteFunction = (pageMap: PageMap, id: string): Route => {
  return RouteUtil.populateRouteParams(RouteMap[pageMap] as Route, {
    modelId: id,
  });
};

/*
 * Whether somebody is on it. Unknown where its state does not say, and then
 * never drawn as though somebody were.
 */
const isPickedUp: (
  state: IncidentState | AlertState | undefined,
) => boolean | undefined = (
  state: IncidentState | AlertState | undefined,
): boolean | undefined => {
  return state?.isCreatedState === undefined
    ? undefined
    : !state.isCreatedState;
};

const incidentRow: (
  incident: Incident,
  translator: Translator,
) => AttentionRow = (
  incident: Incident,
  translator: Translator,
): AttentionRow => {
  const id: string = incident._id?.toString() || "";
  const number: string | undefined =
    incident.incidentNumberWithPrefix ||
    (incident.incidentNumber ? `#${incident.incidentNumber}` : undefined);
  const date: Date | undefined =
    toDate(incident.declaredAt) || toDate(incident.createdAt);

  return {
    id,
    title: incident.title || "",
    // Its severity by its list: "Critical Incident" in the reader's words.
    subtitle: joinParts([
      number,
      translateRecordName(
        translator,
        StateListType.IncidentSeverity,
        incident.incidentSeverity?.name,
      ),
    ]),
    accentColor: colorOf(
      incident.incidentSeverity?.color || incident.currentIncidentState?.color,
      Red500,
    ),
    pill: incident.currentIncidentState?.name
      ? {
          text: incident.currentIncidentState.name,
          color: colorOf(incident.currentIncidentState.color, Red500),
          isUserContent: isRecordNameAsWritten(
            StateListType.IncidentState,
            incident.currentIncidentState.name,
          ),
        }
      : undefined,
    time: date ? { date } : undefined,
    isPickedUp: isPickedUp(incident.currentIncidentState),
    to: viewRoute(PageMap.INCIDENT_VIEW, id),
  };
};

const alertRow: (alert: Alert, translator: Translator) => AttentionRow = (
  alert: Alert,
  translator: Translator,
): AttentionRow => {
  const id: string = alert._id?.toString() || "";
  const number: string | undefined =
    alert.alertNumberWithPrefix ||
    (alert.alertNumber ? `#${alert.alertNumber}` : undefined);
  const date: Date | undefined = toDate(alert.createdAt);

  return {
    id,
    title: alert.title || "",
    subtitle: joinParts([
      number,
      translateRecordName(
        translator,
        StateListType.AlertSeverity,
        alert.alertSeverity?.name,
      ),
    ]),
    accentColor: colorOf(
      alert.alertSeverity?.color || alert.currentAlertState?.color,
      Amber500,
    ),
    pill: alert.currentAlertState?.name
      ? {
          text: alert.currentAlertState.name,
          color: colorOf(alert.currentAlertState.color, Amber500),
          isUserContent: isRecordNameAsWritten(
            StateListType.AlertState,
            alert.currentAlertState.name,
          ),
        }
      : undefined,
    time: date ? { date } : undefined,
    isPickedUp: isPickedUp(alert.currentAlertState),
    to: viewRoute(PageMap.ALERT_VIEW, id),
  };
};

const monitorRow: (monitor: Monitor, translator: Translator) => AttentionRow = (
  monitor: Monitor,
  translator: Translator,
): AttentionRow => {
  const id: string = monitor._id?.toString() || "";

  return {
    id,
    title: monitor.name || "",
    /*
     * Its type by the name the type picker gives it, in the reader's words
     * ("SSL-Zertifikat"), never the stored English value (#8294).
     */
    subtitle: monitor.monitorType
      ? getMonitorTypeTitleInLanguage(monitor.monitorType, translator)
      : undefined,
    accentColor: colorOf(monitor.currentMonitorStatus?.color, Red500),
    pill: monitor.currentMonitorStatus?.name
      ? {
          text: monitor.currentMonitorStatus.name,
          color: colorOf(monitor.currentMonitorStatus.color, Red500),
          isUserContent: isRecordNameAsWritten(
            StateListType.MonitorStatus,
            monitor.currentMonitorStatus.name,
          ),
        }
      : undefined,
    to: viewRoute(PageMap.MONITOR_VIEW, id),
  };
};

const sloRow: (
  slo: ServiceLevelObjective,
  translator: Translator,
) => AttentionRow = (
  slo: ServiceLevelObjective,
  translator: Translator,
): AttentionRow => {
  const id: string = slo._id?.toString() || "";
  const isExhausted: boolean = slo.sloStatus === SloStatus.BudgetExhausted;
  const remaining: number | undefined =
    typeof slo.errorBudgetRemainingPercentage === "number" &&
    Number.isFinite(slo.errorBudgetRemainingPercentage)
      ? slo.errorBudgetRemainingPercentage
      : undefined;

  let subtitle: string | undefined = undefined;

  if (isExhausted || (remaining !== undefined && remaining <= 0)) {
    subtitle = translator.translateText("No error budget left");
  } else if (remaining !== undefined) {
    subtitle = translator.translateTemplate(
      "{{remaining}} of the error budget left",
      {
        remaining: `${translator.formatNumber(
          Math.round(remaining * 10) / 10,
        )}%`,
      },
    );
  }

  const color: Color = isExhausted ? Red500 : Amber500;

  return {
    id,
    title: slo.name || "",
    subtitle,
    accentColor: color,
    // The product's words for the SLO's standing, looked up.
    pill: slo.sloStatus
      ? { text: slo.sloStatus, color, isUserContent: false }
      : undefined,
    to: viewRoute(PageMap.SLO_VIEW, id),
  };
};

const maintenanceRow: (event: ScheduledMaintenance) => AttentionRow = (
  event: ScheduledMaintenance,
): AttentionRow => {
  const id: string = event._id?.toString() || "";
  const endsAt: Date | undefined = toDate(event.endsAt);
  const startsAt: Date | undefined = toDate(event.startsAt);

  return {
    id,
    title: event.title || "",
    accentColor: colorOf(
      event.currentScheduledMaintenanceState?.color,
      Gray500,
    ),
    pill: event.currentScheduledMaintenanceState?.name
      ? {
          text: event.currentScheduledMaintenanceState.name,
          color: colorOf(event.currentScheduledMaintenanceState.color, Gray500),
          isUserContent: isRecordNameAsWritten(
            StateListType.ScheduledMaintenanceState,
            event.currentScheduledMaintenanceState.name,
          ),
        }
      : undefined,
    time: endsAt
      ? { date: endsAt, template: ENDS_TEMPLATE }
      : startsAt
        ? { date: startsAt, template: STARTED_TEMPLATE }
        : undefined,
    to: viewRoute(PageMap.SCHEDULED_MAINTENANCE_VIEW, id),
  };
};

const securityCaseRow: (
  securityCase: SecurityCase,
  translator: Translator,
) => AttentionRow = (
  securityCase: SecurityCase,
  translator: Translator,
): AttentionRow => {
  const id: string = securityCase._id?.toString() || "";
  const number: string | undefined =
    securityCase.caseNumberWithPrefix ||
    (securityCase.caseNumber ? `#${securityCase.caseNumber}` : undefined);
  const date: Date | undefined =
    toDate(securityCase.lastDetectedAt) || toDate(securityCase.createdAt);

  return {
    id,
    title: securityCase.title || "",
    subtitle: joinParts([
      number,
      translateRecordName(
        translator,
        StateListType.SecurityCasePriority,
        securityCase.securityCasePriority?.name,
      ),
    ]),
    accentColor: colorOf(
      securityCase.securityCasePriority?.color ||
        securityCase.securityCaseStatus?.color,
      Red500,
    ),
    pill: securityCase.securityCaseStatus?.name
      ? {
          text: securityCase.securityCaseStatus.name,
          color: colorOf(securityCase.securityCaseStatus.color, Red500),
          isUserContent: isRecordNameAsWritten(
            StateListType.SecurityCaseStatus,
            securityCase.securityCaseStatus.name,
          ),
        }
      : undefined,
    time: date ? { date } : undefined,
    to: viewRoute(PageMap.SECURITY_CASE_VIEW, id),
  };
};

const securityApprovalRow: (
  run: SecurityPlaybookRun,
  translator: Translator,
) => AttentionRow = (
  run: SecurityPlaybookRun,
  translator: Translator,
): AttentionRow => {
  const id: string = run._id?.toString() || "";
  const caseId: string =
    run.securityCaseId?.toString() || run.securityCase?._id?.toString() || "";
  const caseNumber: string | undefined =
    run.securityCase?.caseNumberWithPrefix ||
    (run.securityCase?.caseNumber
      ? `#${run.securityCase.caseNumber}`
      : undefined);
  const date: Date | undefined = toDate(run.createdAt);

  return {
    id,
    title:
      run.playbookName ||
      translator.translateText("Security playbook") ||
      "Security playbook",
    subtitle: joinParts([caseNumber, run.securityCase?.title]),
    accentColor: Amber500,
    pill: {
      text: "Waiting for Approval",
      color: Amber500,
      isUserContent: false,
    },
    time: date ? { date } : undefined,
    to: caseId
      ? viewRoute(PageMap.SECURITY_CASE_VIEW_PLAYBOOK_RUNS, caseId)
      : getHomeListRoute(PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL),
  };
};

const dataSecurityIssueRow: (
  issue: DataSecurityIssue,
  translator: Translator,
) => AttentionRow = (
  issue: DataSecurityIssue,
  translator: Translator,
): AttentionRow => {
  const id: string = issue._id?.toString() || "";
  const date: Date | undefined =
    toDate(issue.lastDetectedAt) || toDate(issue.createdAt);
  const accentColor: Color =
    issue.severity === SecuritySeverity.Critical ||
    issue.severity === SecuritySeverity.High
      ? Red500
      : issue.severity === SecuritySeverity.Medium
        ? Amber500
        : Gray500;
  const riskSubtitle: string | undefined =
    typeof issue.riskScore === "number" && Number.isFinite(issue.riskScore)
      ? translator.translateTemplate("Risk score {{score}}", {
          score: translator.formatNumber(issue.riskScore),
        })
      : undefined;

  return {
    id,
    title: issue.title || "",
    subtitle: riskSubtitle,
    accentColor,
    pill: issue.severity
      ? {
          text: issue.severity,
          color: accentColor,
          isUserContent: false,
        }
      : undefined,
    time: date ? { date } : undefined,
    to: viewRoute(PageMap.DATA_SECURITY_ISSUE_VIEW, id),
  };
};

const dataObservabilityIssueRow: (
  item: DataAttentionItem,
  index: number,
) => AttentionRow = (item: DataAttentionItem, index: number): AttentionRow => {
  const kindLabel: string = ISSUE_KIND_LABELS[item.kind] || item.kind;
  const isFailure: boolean =
    item.kind === DataAttentionKind.CollectionFailed ||
    item.kind === DataAttentionKind.PipelineFailed ||
    item.kind === DataAttentionKind.PipelineStopped ||
    item.kind === DataAttentionKind.CheckFailing;
  const color: Color = isFailure ? Red500 : Amber500;
  const date: Date | undefined = toDate(item.since);
  const id: string =
    item.dataCheckId ||
    item.dataAssetId ||
    item.dataPipelineId ||
    item.dataProductId ||
    item.dataReconciliationId ||
    item.dataStoreId ||
    `data-issue-${index}`;

  return {
    id: `${item.kind}-${id}`,
    title: item.name || "",
    subtitle: joinParts([item.where, item.message]),
    accentColor: color,
    pill: {
      text: kindLabel,
      color,
      isUserContent: false,
    },
    time: date ? { date } : undefined,
    to: getAttentionRoute(item),
  };
};

const exceptionRow: (
  exception: TelemetryException,
  translator: Translator,
) => AttentionRow = (
  exception: TelemetryException,
  translator: Translator,
): AttentionRow => {
  const id: string = exception._id?.toString() || "";
  const title: string = exception.exceptionType || exception.message || "";
  const messageSubtitle: string | undefined =
    exception.exceptionType && exception.message
      ? exception.message
      : undefined;
  const countSubtitle: string | undefined =
    typeof exception.occuranceCount === "number" && exception.occuranceCount > 0
      ? translator.translatePlural(
          OCCURRENCE_COUNT_TEMPLATE,
          exception.occuranceCount,
        )
      : undefined;
  const date: Date | undefined = toDate(exception.lastSeenAt);
  const color: Color = exception.unhandled ? Red500 : Amber500;

  return {
    id,
    title,
    subtitle: joinParts([messageSubtitle, countSubtitle]),
    accentColor: color,
    pill: exception.unhandled
      ? {
          text: "Unhandled",
          color: Red500,
          isUserContent: false,
        }
      : undefined,
    time: date ? { date } : undefined,
    to: viewRoute(PageMap.EXCEPTIONS_VIEW, id),
  };
};

const aiInsightRow: (
  insight: AIInsight,
  translator: Translator,
) => AttentionRow = (
  insight: AIInsight,
  translator: Translator,
): AttentionRow => {
  const id: string = insight._id?.toString() || "";
  const date: Date | undefined = toDate(insight.createdAt);
  const color: Color =
    insight.severity === AIInsightSeverity.High
      ? Red500
      : insight.severity === AIInsightSeverity.Medium
        ? Amber500
        : Indigo500;
  const statusLabel: string | undefined = insight.status
    ? STATUS_LABELS[insight.status] || insight.status
    : undefined;

  return {
    id,
    title: insight.title || "",
    subtitle: insight.severity
      ? translator.translateText(insight.severity) || insight.severity
      : undefined,
    accentColor: color,
    pill: statusLabel
      ? {
          text: statusLabel,
          color: Indigo500,
          isUserContent: false,
        }
      : undefined,
    time: date ? { date } : undefined,
    to: viewRoute(PageMap.AI_INSIGHT_VIEW, id),
  };
};

// The rows of a list whose records have owners, each with whose it is.
const ownedRows: <TModel extends BaseModel>(
  list: HomeList<TModel>,
  toRow: (record: TModel) => AttentionRow,
) => Array<AttentionRow> = <TModel extends BaseModel>(
  list: HomeList<TModel>,
  toRow: (record: TModel) => AttentionRow,
): Array<AttentionRow> => {
  return list.items.map((record: TModel): AttentionRow => {
    const row: AttentionRow = toRow(record);

    return { ...row, whose: list.whose?.[row.id] };
  });
};

/*
 * The groups with something open, most urgent kind first: incidents affect
 * users, alerts and failing monitors are next, a burning budget after them,
 * then open work from active products (security cases, playbook approvals,
 * data security, data observability, unresolved exceptions, AI insights),
 * and maintenance - planned - last. Each group's View all opens the whole
 * list in its own product, as the strip's cells do - for SLOs, the SLOs list
 * showing only the ones at risk.
 */
export const getAttentionGroups: (
  data: HomeOverviewData,
  translator: Translator,
) => Array<AttentionGroup> = (
  data: HomeOverviewData,
  translator: Translator,
): Array<AttentionGroup> => {
  // The five core groups mirrored by the OverviewStats strip.
  const groups: Array<AttentionGroup> = [
    {
      key: AttentionGroupKey.Incidents,
      title: translationKey("Active incidents"),
      icon: IconProp.Alert,
      iconClassName: "text-red-600",
      count: data.activeIncidents.count,
      rows: ownedRows(
        data.activeIncidents,
        (incident: Incident): AttentionRow => {
          return incidentRow(incident, translator);
        },
      ),
      viewAll: PageMap.UNRESOLVED_INCIDENTS,
    },
    {
      key: AttentionGroupKey.Alerts,
      title: translationKey("Active alerts"),
      icon: IconProp.ExclaimationCircle,
      iconClassName: "text-amber-600",
      count: data.activeAlerts.count,
      rows: ownedRows(data.activeAlerts, (alert: Alert): AttentionRow => {
        return alertRow(alert, translator);
      }),
      viewAll: PageMap.UNRESOLVED_ALERTS,
    },
    {
      key: AttentionGroupKey.Monitors,
      title: translationKey("Not operational monitors"),
      icon: IconProp.AltGlobe,
      iconClassName: "text-red-600",
      count: data.notOperationalMonitors.count,
      rows: ownedRows(
        data.notOperationalMonitors,
        (monitor: Monitor): AttentionRow => {
          return monitorRow(monitor, translator);
        },
      ),
      viewAll: PageMap.MONITORS_INOPERATIONAL,
    },
    {
      key: AttentionGroupKey.Slos,
      title: translationKey("SLOs at risk"),
      icon: IconProp.Gauge,
      iconClassName: "text-amber-600",
      count: data.slosNeedingAttention.count,
      rows: ownedRows(
        data.slosNeedingAttention,
        (slo: ServiceLevelObjective): AttentionRow => {
          return sloRow(slo, translator);
        },
      ),
      viewAll: PageMap.SLOS,
      viewAllQuery: getSlosAtRiskQueryParams(),
    },
    {
      key: AttentionGroupKey.Maintenance,
      title: translationKey("Ongoing maintenance"),
      icon: IconProp.Clock,
      iconClassName: "text-indigo-600",
      count: data.ongoingMaintenance.count,
      rows: ownedRows(data.ongoingMaintenance, maintenanceRow),
      viewAll: PageMap.ONGOING_SCHEDULED_MAINTENANCE_EVENTS,
    },
  ];

  // Product-gated attention groups for active non-monitor products (#11668).
  const productSignalGroups: Array<AttentionGroup> = [
    {
      key: AttentionGroupKey.SecurityCases,
      title: translationKey("Open security cases"),
      icon: IconProp.ShieldExclamation,
      iconClassName: "text-red-600",
      count: data.openSecurityCases?.count || 0,
      rows: (data.openSecurityCases?.items || []).map(
        (securityCase: SecurityCase): AttentionRow => {
          return securityCaseRow(securityCase, translator);
        },
      ),
      viewAll: PageMap.SECURITY_CASES,
    },
    {
      key: AttentionGroupKey.SecurityApprovals,
      title: translationKey("Pending playbook approvals"),
      icon: IconProp.PauseCircle,
      iconClassName: "text-amber-600",
      count: data.pendingSecurityApprovals?.count || 0,
      rows: (data.pendingSecurityApprovals?.items || []).map(
        (run: SecurityPlaybookRun): AttentionRow => {
          return securityApprovalRow(run, translator);
        },
      ),
      viewAll: PageMap.SECURITY_PLAYBOOK_RUNS_WAITING_FOR_APPROVAL,
    },
    {
      key: AttentionGroupKey.DataSecurityIssues,
      title: translationKey("Open data security issues"),
      icon: IconProp.ShieldCheck,
      iconClassName: "text-red-600",
      count: data.openDataSecurityIssues?.count || 0,
      rows: (data.openDataSecurityIssues?.items || []).map(
        (issue: DataSecurityIssue): AttentionRow => {
          return dataSecurityIssueRow(issue, translator);
        },
      ),
      viewAll: PageMap.DATA_SECURITY_ISSUES,
    },
    {
      key: AttentionGroupKey.DataObservabilityIssues,
      title: translationKey("Data observability issues"),
      icon: IconProp.TableCells,
      iconClassName: "text-amber-600",
      count: data.openDataObservabilityIssues?.count || 0,
      rows: (data.openDataObservabilityIssues?.items || []).map(
        (item: DataAttentionItem, index: number): AttentionRow => {
          return dataObservabilityIssueRow(item, index);
        },
      ),
      viewAll: PageMap.DATA_OBSERVABILITY_ISSUES,
    },
    {
      key: AttentionGroupKey.Exceptions,
      title: translationKey("Unresolved exceptions"),
      icon: IconProp.Bug,
      iconClassName: "text-amber-600",
      count: data.unresolvedExceptions?.count || 0,
      rows: (data.unresolvedExceptions?.items || []).map(
        (exception: TelemetryException): AttentionRow => {
          return exceptionRow(exception, translator);
        },
      ),
      viewAll: PageMap.EXCEPTIONS_UNRESOLVED,
      // Every one counted, whenever last seen, of every class (#13131).
      viewAllQuery: getUnresolvedExceptionsListQuery(),
    },
    {
      key: AttentionGroupKey.AiInsights,
      title: translationKey("New AI insights"),
      icon: IconProp.LightBulb,
      iconClassName: "text-indigo-600",
      count: data.newAiInsights?.count || 0,
      rows: (data.newAiInsights?.items || []).map(
        (insight: AIInsight): AttentionRow => {
          return aiInsightRow(insight, translator);
        },
      ),
      viewAll: PageMap.AI_INSIGHTS,
    },
  ];

  const orderedGroups: Array<AttentionGroup> = [
    ...groups.slice(0, 4),
    ...productSignalGroups,
    groups[4]!,
  ];

  return orderedGroups.filter((group: AttentionGroup): boolean => {
    return group.count > 0;
  });
};

export interface ComponentProps {
  data: HomeOverviewData | null;
  isLoading: boolean;
  now: Date;
  /*
   * How many things in the project's setup need a look (Setup health,
   * #6812): the card ends with a Setup section that opens Setup health
   * while it is above zero. Null or left out says nothing of the setup.
   */
  setupHealthCount?: number | null | undefined;
  /*
   * Active/in-use products in the project (excluding hidden and server-off):
   * prevents showing "Nothing is monitored" when a project actively uses
   * non-monitor products like Kubernetes, Logs, Hosts, or Security Events (#11668).
   */
  activeProductsCount?: number | undefined;
  /*
   * Home is filtered by owner (#12701): the rows are what the Owner chip
   * matches, and each View all opens its list with the same chip set
   * (`ownerFacets`).
   */
  isFilteredByOwner?: boolean | undefined;
  ownerFacets?: HomeOwnerFacets | null | undefined;
  // Empties the Owner chip, when nothing open matches it.
  onClearOwnerFilter?: (() => void) | undefined;
}

/*
 * The kind picked above the list, from Home's address (#16266): kept there
 * beside the Owner chip, and remembered with it. Anything else is all kinds.
 */
type AttentionKind = AttentionGroupKey | "all";

const getKindInAddress: () => AttentionKind = (): AttentionKind => {
  const kind: string | null =
    Navigation.getQueryStringByName(HOME_ATTENTION_PARAM);

  return (
    Object.values(AttentionGroupKey).find((key: AttentionGroupKey): boolean => {
      return key === kind;
    }) || "all"
  );
};

/*
 * The kinds that can land after the rest, a product's own open work each
 * (UseHomeOverview): until its signal is read, nobody knows that none is open.
 */
const LATER_KINDS: Partial<Record<AttentionGroupKey, HomeOverviewSignal>> = {
  [AttentionGroupKey.SecurityCases]: HomeOverviewSignal.OpenSecurityCases,
  [AttentionGroupKey.SecurityApprovals]:
    HomeOverviewSignal.PendingSecurityApprovals,
  [AttentionGroupKey.DataSecurityIssues]:
    HomeOverviewSignal.OpenDataSecurityIssues,
  [AttentionGroupKey.DataObservabilityIssues]:
    HomeOverviewSignal.OpenDataObservabilityIssues,
  [AttentionGroupKey.Exceptions]: HomeOverviewSignal.UnresolvedExceptions,
  [AttentionGroupKey.AiInsights]: HomeOverviewSignal.NewAiInsights,
};

const isKindRead: (
  data: HomeOverviewData | null,
  kind: AttentionGroupKey,
) => boolean = (
  data: HomeOverviewData | null,
  kind: AttentionGroupKey,
): boolean => {
  const signal: HomeOverviewSignal | undefined = LATER_KINDS[kind];

  return data !== null && (!signal || data[signal] !== undefined);
};

// Where the Setup section opens: Setup health, saying it came from Home.
export const getSetupHealthRouteFromHome: () => Route = (): Route => {
  return getHomeListRoute(PageMap.HOME_SETUP_HEALTH, { from: "home" });
};

const NeedsAttention: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const [selectedGroupKey, setSelectedGroupKey] =
    useState<AttentionKind>(getKindInAddress);
  const hasFilteredRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const groups: Array<AttentionGroup> = props.data
    ? getAttentionGroups(props.data, translator)
    : [];

  const activeFilterKey: AttentionKind =
    selectedGroupKey !== "all" &&
    groups.some((group: AttentionGroup): boolean => {
      return group.key === selectedGroupKey;
    })
      ? selectedGroupKey
      : "all";

  const showKind: (kind: AttentionKind) => void = (
    kind: AttentionKind,
  ): void => {
    setSelectedGroupKey(kind);
    Navigation.setQueryString({
      [HOME_ATTENTION_PARAM]: kind === "all" ? null : kind,
    });
  };

  const pickKind: (kind: AttentionKind) => void = (
    kind: AttentionKind,
  ): void => {
    if (activeFilterKey !== kind) {
      hasFilteredRef.current = true;
    }

    showKind(kind);
    RememberedFilters.remember(HOME_URL_STATE_KEY);
  };

  /*
   * With nothing open of the kind picked, every kind is listed - and stays
   * listed until one is picked again: the next alert to open would otherwise
   * take the incidents off the list by itself.
   */
  const isPickedKindEmpty: boolean =
    selectedGroupKey !== "all" &&
    activeFilterKey === "all" &&
    isKindRead(props.data, selectedGroupKey);

  useEffect((): void => {
    if (isPickedKindEmpty) {
      showKind("all");
    }
  }, [isPickedKindEmpty]);

  const visibleGroups: Array<AttentionGroup> =
    activeFilterKey === "all"
      ? groups
      : groups.filter((group: AttentionGroup): boolean => {
          return group.key === activeFilterKey;
        });

  const totalListedCount: number = groups.reduce(
    (total: number, group: AttentionGroup): number => {
      return total + group.count;
    },
    0,
  );

  const totalOpen: number = groups.reduce(
    (total: number, group: AttentionGroup): number => {
      return group.key === AttentionGroupKey.Maintenance
        ? total
        : total + group.count;
    },
    0,
  );

  const renderTime: (time: AttentionRowTime) => ReactElement = (
    time: AttentionRowTime,
  ): ReactElement => {
    const relative: string = formatRelativeTime({
      date: time.date,
      now: props.now,
      language: translator.language,
    });

    return (
      <span
        data-testid="home-attention-row-time"
        title={OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          time.date,
        )}
        className="whitespace-nowrap"
      >
        {time.template
          ? translator.translateTemplate(time.template, { time: relative })
          : relative}
      </span>
    );
  };

  const renderRow: (row: AttentionRow, groupKey: string) => ReactElement = (
    row: AttentionRow,
    groupKey: string,
  ): ReactElement => {
    const titleDirection: ReadingDirection | undefined = getLineDirection(
      row.title,
      translator.language,
    );

    return (
      <li key={row.id}>
        <AppLink
          to={row.to}
          className="group flex items-center gap-3 px-5 py-3 transition-colors duration-150 ease-out hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 md:px-6"
        >
          <span
            data-testid={`home-attention-row-${groupKey}`}
            data-id={row.id}
            className="flex min-w-0 flex-1 items-center gap-3"
          >
            <span
              aria-hidden="true"
              data-ou-pill-dot=""
              className={`h-9 w-1 flex-none rounded-full${
                row.isPickedUp ? " opacity-40" : ""
              }`}
              style={getPillDotStyle(getPillColors(row.accentColor))}
            ></span>
            <span className="flex min-w-0 flex-1 flex-col gap-1.5 sm:flex-row sm:items-center sm:gap-3">
              <span className="min-w-0 flex-1">
                {/*
                 * Cut short at its own end: an English title on an Arabic
                 * page loses its end, not its start (LineDirection).
                 */}
                <span
                  className={`block truncate text-sm ${getTitleClassName(
                    row.isPickedUp,
                  )}${
                    titleDirection
                      ? ` ${LINE_ALIGNED_AS_THE_PAGE_CLASS_NAME}`
                      : ""
                  }`}
                  dir={titleDirection}
                >
                  {row.title || translator.translateText("Untitled")}
                </span>
                {row.subtitle || row.time ? (
                  <span className="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs text-gray-500">
                    {row.subtitle ? (
                      <span className="truncate">{row.subtitle}</span>
                    ) : (
                      <></>
                    )}
                    {row.subtitle && row.time ? (
                      <span aria-hidden="true">
                        <InlineSeparator markOnly />
                      </span>
                    ) : (
                      <></>
                    )}
                    {row.time ? renderTime(row.time) : <></>}
                  </span>
                ) : (
                  <></>
                )}
              </span>
              {/*
               * How far it is, and under that whose it is: at the end of
               * the row, or on a phone on one line under its title.
               */}
              {row.pill || row.whose ? (
                <span className="flex min-w-0 max-w-full items-center gap-2.5 sm:max-w-[45%] sm:flex-none sm:flex-col sm:items-end sm:gap-1">
                  <span className="flex min-w-0 max-w-full items-center gap-1.5 sm:flex-row-reverse">
                    {row.pill ? (
                      <span
                        data-testid="home-attention-row-pill"
                        className="inline-flex min-w-0"
                      >
                        <Pill
                          text={row.pill.text}
                          isUserContent={row.pill.isUserContent}
                          color={row.pill.color}
                          size={PillSize.Small}
                        />
                      </span>
                    ) : (
                      <></>
                    )}
                    {row.whose?.isYours ? (
                      <Pill
                        text={YOURS}
                        tone={PillTone.Info}
                        isDotHidden={true}
                        size={PillSize.Small}
                        tooltip={YOURS_TOOLTIP}
                        className="flex-none"
                        dataTestId="home-attention-row-yours"
                      />
                    ) : (
                      <></>
                    )}
                  </span>
                  {row.whose?.owners ? (
                    <AttentionRowOwner owners={row.whose.owners} />
                  ) : (
                    <></>
                  )}
                </span>
              ) : (
                <></>
              )}
            </span>
          </span>
          <Icon
            icon={IconProp.ChevronRight}
            className="h-4 w-4 flex-none text-gray-400 transition-transform duration-150 ease-out motion-reduce:transition-none group-hover:translate-x-0.5 [&:dir(rtl)]:group-hover:-translate-x-0.5"
          />
        </AppLink>
      </li>
    );
  };

  /*
   * The project's setup (Setup health, #6812): one row that says how many
   * things need a look and opens the page that lists them, each with its
   * fix. Last, after what is open now.
   */
  const renderSetupSection: (count: number) => ReactElement = (
    count: number,
  ): ReactElement => {
    const route: Route = getSetupHealthRouteFromHome();

    return (
      <section
        data-testid="home-attention-group-setup"
        aria-label={
          translator.translateText(SETUP_HEALTH_HOME_WORDS.group) ||
          SETUP_HEALTH_HOME_WORDS.group
        }
      >
        <div className="flex items-center gap-2 bg-gray-50 px-5 py-2 md:px-6">
          <Icon
            icon={IconProp.Wrench}
            className="h-4 w-4 flex-none text-amber-600"
          />
          <h3 className="truncate text-xs font-semibold uppercase tracking-wide text-gray-600">
            {translator.translateText(SETUP_HEALTH_HOME_WORDS.group)}
          </h3>
          <span
            data-testid="home-attention-group-setup-count"
            className="rounded-full bg-white px-2 py-0.5 text-xs font-semibold tabular-nums text-gray-700 ring-1 ring-inset ring-gray-200"
          >
            {translator.formatNumber(count)}
          </span>
        </div>
        <ul className="divide-y divide-gray-100">
          <li>
            <AppLink
              to={route}
              className="group flex items-center gap-3 px-5 py-3 transition-colors duration-150 ease-out hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-indigo-500 md:px-6"
            >
              <span
                data-testid="home-attention-row-setup"
                className="flex min-w-0 flex-1 items-center gap-3"
              >
                <span
                  aria-hidden="true"
                  data-ou-pill-dot=""
                  className="h-9 w-1 flex-none rounded-full"
                  style={getPillDotStyle(getPillColors(Amber500))}
                ></span>
                <span className="min-w-0 flex-1 text-sm font-medium text-gray-900">
                  {translator.translatePlural(
                    SETUP_HEALTH_HOME_WORDS.line,
                    count,
                  )}
                </span>
              </span>
              <Icon
                icon={IconProp.ChevronRight}
                className="h-4 w-4 flex-none text-gray-400 transition-transform duration-150 ease-out motion-reduce:transition-none group-hover:translate-x-0.5 [&:dir(rtl)]:group-hover:-translate-x-0.5"
              />
            </AppLink>
          </li>
        </ul>
      </section>
    );
  };

  const renderBody: () => ReactElement = (): ReactElement => {
    if (props.isLoading) {
      /*
       * Under the same divider as every state that follows it, so the
       * header does not gain a line when the list arrives.
       */
      return (
        <div
          data-testid="home-attention-loading"
          className="space-y-1 border-t border-gray-100 py-2"
        >
          {[0, 1, 2].map((index: number): ReactElement => {
            return (
              <div
                key={index}
                className="flex items-center gap-3 px-5 py-3 md:px-6"
              >
                <span className="h-9 w-1 flex-none rounded-full bg-gray-200"></span>
                <span className="flex-1 space-y-2">
                  <span className="block h-4 w-2/3 motion-safe:animate-pulse rounded bg-gray-100"></span>
                  <span className="block h-3 w-1/3 motion-safe:animate-pulse rounded bg-gray-100"></span>
                </span>
              </div>
            );
          })}
        </div>
      );
    }

    if (!props.data) {
      return (
        <div
          data-testid="home-attention-unavailable"
          className={CENTERED_STATE_CLASS_NAME}
        >
          <TableEmptyState
            kind={TableEmptyStateKind.Error}
            title={COULD_NOT_LOAD_THIS_LIST}
            description={UNAVAILABLE_DESCRIPTION}
            isCompact={true}
            dataTestId="home-attention-unavailable-state"
          />
        </div>
      );
    }

    // The project's setup is no one owner's: not listed while filtered.
    const setupCount: number = props.isFilteredByOwner
      ? 0
      : props.setupHealthCount || 0;

    /*
     * Nothing open, and something in the setup needs a look: the card is
     * the Setup section, never "Nothing needs your attention" above it.
     */
    if (groups.length === 0 && setupCount > 0) {
      return (
        <div
          data-testid="home-attention-groups"
          className="divide-y divide-gray-100 border-t border-gray-100"
        >
          {renderSetupSection(setupCount)}
        </div>
      );
    }

    if (groups.length === 0 && props.isFilteredByOwner) {
      return (
        <div
          data-testid="home-attention-empty"
          data-state="owners-clear"
          className={CENTERED_STATE_CLASS_NAME}
        >
          <TableEmptyState
            kind={TableEmptyStateKind.AllClear}
            title={OWNERS_CLEAR_HEADLINE}
            description={OWNERS_ALL_CLEAR_DESCRIPTION}
            actions={
              props.onClearOwnerFilter
                ? [
                    {
                      title: CLEAR_FILTERS,
                      icon: IconProp.Close,
                      onClick: props.onClearOwnerFilter,
                      dataTestId: "home-attention-clear-owner-filter",
                    },
                  ]
                : undefined
            }
            isCompact={true}
            dataTestId="home-attention-empty-state"
          />
        </div>
      );
    }

    if (groups.length === 0) {
      const activeProductsCount: number = Math.max(
        0,
        props.activeProductsCount || 0,
      );
      const isNothingMonitored: boolean =
        props.data.totalMonitors === 0 && activeProductsCount === 0;
      const allClearDescription: string =
        props.data.totalMonitors === 0
          ? ALL_CLEAR_ACTIVE_PRODUCTS_DESCRIPTION
          : ALL_CLEAR_DESCRIPTION;

      return (
        <div
          data-testid="home-attention-empty"
          data-state={isNothingMonitored ? "nothing-monitored" : "all-clear"}
          className={CENTERED_STATE_CLASS_NAME}
        >
          <TableEmptyState
            kind={
              isNothingMonitored
                ? TableEmptyStateKind.Empty
                : TableEmptyStateKind.AllClear
            }
            icon={isNothingMonitored ? IconProp.Inbox : undefined}
            title={
              isNothingMonitored ? NOTHING_MONITORED_TITLE : ALL_CLEAR_TITLE
            }
            description={
              isNothingMonitored
                ? NOTHING_MONITORED_DESCRIPTION
                : allClearDescription
            }
            isCompact={true}
            dataTestId="home-attention-empty-state"
          />
        </div>
      );
    }

    return (
      <div
        data-testid="home-attention-groups"
        className="divide-y divide-gray-100 border-t border-gray-100"
      >
        {groups.length >= 2 && (
          <div
            role="group"
            aria-label={translator.translateText("Filter")}
            data-testid="home-attention-filters"
            className="flex flex-wrap items-center gap-1.5 bg-white px-5 py-2.5 md:px-6"
          >
            <button
              type="button"
              aria-pressed={activeFilterKey === "all"}
              data-testid="home-attention-filter-all"
              onClick={() => {
                pickKind("all");
              }}
              className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-medium transition-colors duration-150 ease-out focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                activeFilterKey === "all"
                  ? "bg-indigo-50 text-indigo-700 ring-1 ring-inset ring-indigo-200"
                  : "text-gray-600 hover:bg-gray-100"
              }`}
            >
              <span>{translator.translateText("All")}</span>
              <span
                className={`tabular-nums ${
                  activeFilterKey === "all"
                    ? "text-indigo-500"
                    : "text-gray-500"
                }`}
              >
                {translator.formatNumber(totalListedCount)}
              </span>
            </button>
            {groups.map((group: AttentionGroup): ReactElement => {
              const isSelected: boolean = activeFilterKey === group.key;

              return (
                <button
                  key={group.key}
                  type="button"
                  aria-pressed={isSelected}
                  data-testid={`home-attention-filter-${group.key}`}
                  onClick={() => {
                    pickKind(group.key);
                  }}
                  className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-medium transition-colors duration-150 ease-out focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    isSelected
                      ? "bg-indigo-50 text-indigo-700 ring-1 ring-inset ring-indigo-200"
                      : "text-gray-600 hover:bg-gray-100"
                  }`}
                >
                  <Icon
                    icon={group.icon}
                    className={`h-3.5 w-3.5 flex-none ${group.iconClassName}`}
                  />
                  <span>{translator.translateText(group.title)}</span>
                  <span
                    className={`tabular-nums ${
                      isSelected ? "text-indigo-500" : "text-gray-500"
                    }`}
                  >
                    {translator.formatNumber(group.count)}
                  </span>
                </button>
              );
            })}
          </div>
        )}
        {visibleGroups.map((group: AttentionGroup): ReactElement => {
          const hidden: number = Math.max(0, group.count - group.rows.length);

          return (
            <section
              key={`${activeFilterKey}-${group.key}`}
              data-testid={`home-attention-group-${group.key}`}
              aria-label={translator.translateText(group.title) || group.title}
              className={
                hasFilteredRef.current ? "ou-animate-panel-in" : undefined
              }
            >
              <div className="flex items-center justify-between gap-3 bg-gray-50 px-5 py-2 md:px-6">
                <div className="flex min-w-0 items-center gap-2">
                  <Icon
                    icon={group.icon}
                    className={`h-4 w-4 flex-none ${group.iconClassName}`}
                  />
                  <h3 className="truncate text-xs font-semibold uppercase tracking-wide text-gray-600">
                    {translator.translateText(group.title)}
                  </h3>
                  <span
                    data-testid={`home-attention-group-${group.key}-count`}
                    className="rounded-full bg-white px-2 py-0.5 text-xs font-semibold tabular-nums text-gray-700 ring-1 ring-inset ring-gray-200"
                  >
                    {translator.formatNumber(group.count)}
                  </span>
                </div>
                <AppLink
                  to={getHomeListRoute(
                    group.viewAll,
                    group.viewAllQuery,
                    props.isFilteredByOwner ? props.ownerFacets : null,
                  )}
                  className="flex-none text-xs font-medium text-indigo-600 hover:text-indigo-700 hover:underline"
                >
                  <span
                    data-testid={`home-attention-group-${group.key}-view-all`}
                  >
                    {hidden > 0
                      ? translator.translateTemplate("View all {{count}}", {
                          count: translator.formatNumber(group.count),
                        })
                      : translator.translateText("View all")}
                  </span>
                </AppLink>
              </div>
              <ul className="divide-y divide-gray-100">
                {group.rows.map((row: AttentionRow): ReactElement => {
                  return renderRow(row, group.key);
                })}
              </ul>
            </section>
          );
        })}
        {setupCount > 0 ? renderSetupSection(setupCount) : <></>}
      </div>
    );
  };

  return (
    <div data-testid="home-needs-attention">
      {/*
       * As tall as Home's row: beside a taller column, a list keeps its
       * rows at the top with room under them, and a state with nothing to
       * list sits in the middle (CENTERED_STATE_CLASS_NAME).
       */}
      <Card
        fillHeight={true}
        title={NEEDS_ATTENTION_TITLE}
        description={
          props.isFilteredByOwner
            ? OWNERS_NEEDS_ATTENTION_DESCRIPTION
            : NEEDS_ATTENTION_DESCRIPTION
        }
        rightElement={
          props.data && totalOpen > 0 ? (
            <span
              data-testid="home-attention-total"
              className="rounded-full bg-red-50 px-2.5 py-1 text-xs font-semibold tabular-nums text-red-700 ring-1 ring-inset ring-red-200"
            >
              {translator.translatePlural(
                { one: "{{count}} open", other: "{{count}} open" },
                totalOpen,
              )}
            </span>
          ) : undefined
        }
        bodyClassName={HOME_ROW_CARD_BODY_CLASS_NAME}
      >
        {renderBody()}
      </Card>
    </div>
  );
};

export default NeedsAttention;
