import DataObservabilityApi from "../DataObservability/DataObservabilityApi";
import {
  getSecurityCaseValues,
  SecurityCaseValueLists,
} from "../SecurityCase/SecurityCaseValues";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import Includes from "Common/Types/BaseDatabase/Includes";
import IsNull from "Common/Types/BaseDatabase/IsNull";
import ListResult from "Common/Types/BaseDatabase/ListResult";
import OwnedBy, { OWNED_BY_QUERY_KEY } from "Common/Types/BaseDatabase/OwnedBy";
import Query from "Common/Types/BaseDatabase/Query";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import {
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
  HomeOverviewTotal,
} from "Common/Types/Dashboard/DashboardHomeOverview";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
import PermissionGate from "Common/UI/Utils/PermissionGate";
import BaseModel from "Common/Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import AIInsight from "Common/Models/DatabaseModels/AIInsight";
import Alert from "Common/Models/DatabaseModels/Alert";
import DataSecurityIssue from "Common/Models/DatabaseModels/DataSecurityIssue";
import Incident from "Common/Models/DatabaseModels/Incident";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ScheduledMaintenance from "Common/Models/DatabaseModels/ScheduledMaintenance";
import SecurityCase from "Common/Models/DatabaseModels/SecurityCase";
import SecurityPlaybookRun from "Common/Models/DatabaseModels/SecurityPlaybookRun";
import ServiceLevelObjective from "Common/Models/DatabaseModels/ServiceLevelObjective";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import SecurityCaseStatuses from "Common/Utils/SecurityCase/SecurityCaseStatuses";
import AIInsightStatus from "Common/Types/AI/AIInsightStatus";
import { DataObservabilityIssuesResponse } from "Common/Types/DataObservability/DataObservabilityApiTypes";
import { DataAttentionItem } from "Common/Types/DataObservability/DataObservabilityAttention";
import DataSecurityIssueStatus from "Common/Types/DataSecurity/DataSecurityIssueStatus";
import ProductKey from "Common/Types/Product/ProductKey";
import SecurityPlaybookRunStatus from "Common/Types/SecurityPlaybook/SecurityPlaybookRunStatus";

/*
 * Everything Home's health card, stat strip and "Needs attention" list show,
 * read in ONE request (#12710).
 *
 * The five parts - open incidents and alerts, monitors that are not
 * operational, maintenance in progress, SLOs at risk - and the two totals
 * are read on the server, in one POST that names what it wants
 * (DashboardHomeOverviewAPI). Each part answers its first rows AND how many
 * match, so the stat strip has its number and the attention list its rows;
 * the server resolves the states a part is scoped to and reads every part
 * in parallel, with the reader's own permissions.
 *
 * They were 7 to 10 requests: a list per part, a count per total, and the
 * incident, alert and maintenance state lists whenever ModelListCache had
 * let them go - every time someone opened Home, pressed Refresh or looked at
 * a Home tab again after a minute. A part read after a change is one request
 * now too, with its total when it needs it, and no state list.
 *
 * The product-gated signals (Security Events, Data Security, Data
 * Observability, Exceptions, AI Insights) are read beside it, only for the
 * products the project uses.
 *
 * Filtered by owner (#12701), the request carries the Owner chip's filter,
 * and the server narrows each part to it inside the part's own query, as the
 * list the part opens is narrowed (OwnedBy): held to every permission the
 * unfiltered read is held to, and to a read of the owner tables. The filter
 * only ever narrows a part; it never shows a record the reader could not see
 * without it. The totals, and the products' signals, are not filtered: the
 * totals stay the project's, and the signals are not read at all.
 */

// How many rows of each part the attention list shows before "View all".
export { HOME_ATTENTION_LIST_LIMIT };

export interface HomeList<TModel> {
  // The first HOME_ATTENTION_LIST_LIMIT rows, most relevant first.
  items: Array<TModel>;
  // Every row that matches, however many were read.
  count: number;
}

export interface HomeProductAttentionSignals {
  openSecurityCases: HomeList<SecurityCase>;
  pendingSecurityApprovals: HomeList<SecurityPlaybookRun>;
  openDataSecurityIssues: HomeList<DataSecurityIssue>;
  openDataObservabilityIssues: HomeList<DataAttentionItem>;
  unresolvedExceptions: HomeList<TelemetryException>;
  newAiInsights: HomeList<AIInsight>;
}

/*
 * Products whose open work Home surfaces alongside incidents, alerts,
 * monitors and SLOs (#11668). Each is queried ONLY when the project uses it
 * and has neither hidden it nor switched it off on the server, so a simple
 * monitoring project pays zero extra queries.
 */
export const HOME_ATTENTION_SIGNAL_PRODUCTS: ReadonlyArray<ProductKey> = [
  ProductKey.SecurityEvents,
  ProductKey.DataSecurity,
  ProductKey.DataObservability,
  ProductKey.Exceptions,
  ProductKey.AIInsights,
];

export interface HomeOverviewData {
  activeIncidents: HomeList<Incident>;
  activeAlerts: HomeList<Alert>;
  notOperationalMonitors: HomeList<Monitor>;
  ongoingMaintenance: HomeList<ScheduledMaintenance>;
  slosNeedingAttention: HomeList<ServiceLevelObjective>;
  // Product-gated attention signals: populated only for active, visible products.
  openSecurityCases?: HomeList<SecurityCase> | undefined;
  pendingSecurityApprovals?: HomeList<SecurityPlaybookRun> | undefined;
  openDataSecurityIssues?: HomeList<DataSecurityIssue> | undefined;
  openDataObservabilityIssues?: HomeList<DataAttentionItem> | undefined;
  unresolvedExceptions?: HomeList<TelemetryException> | undefined;
  newAiInsights?: HomeList<AIInsight> | undefined;
  // Every monitor that is not archived: zero means none was created.
  totalMonitors: number;
  // Every SLO that is not archived: zero means none is set up.
  totalSlos: number;
}

// The numbers alone, which is all the health verdict and the strip read.
export interface HomeCounts {
  activeIncidents: number;
  activeAlerts: number;
  notOperationalMonitors: number;
  ongoingMaintenance: number;
  slosNeedingAttention: number;
  openSecurityCases?: number | undefined;
  pendingSecurityApprovals?: number | undefined;
  openDataSecurityIssues?: number | undefined;
  openDataObservabilityIssues?: number | undefined;
  unresolvedExceptions?: number | undefined;
  newAiInsights?: number | undefined;
  /*
   * Active/in-use products in this project (excluding hidden and server-off
   * products): >0 means the project is actively monitoring or observing
   * systems even when it has zero synthetic monitors (#11668).
   */
  activeProductsCount?: number | undefined;
  totalMonitors: number;
  totalSlos: number;
}

/*
 * The Owner chip's filter as a list's query adds it: under "owners", or
 * nothing when Home is not filtered. The same key every list's chip writes
 * (OwnerFacetQuery), so a card that reads its own list beside the batch
 * (Upcoming maintenance) counts what the list it opens shows.
 */
export const getOwnedByQuery: <TModel extends BaseModel>(
  ownedBy: OwnedBy | null | undefined,
) => Query<TModel> = <TModel extends BaseModel>(
  ownedBy: OwnedBy | null | undefined,
): Query<TModel> => {
  if (!ownedBy) {
    return {} as Query<TModel>;
  }

  return { [OWNED_BY_QUERY_KEY]: ownedBy } as unknown as Query<TModel>;
};

type EmptyListFunction = <TModel>() => HomeList<TModel>;

const emptyList: EmptyListFunction = <TModel>(): HomeList<TModel> => {
  return { items: [], count: 0 };
};

type ToHomeListFunction = <TModel extends BaseModel>(
  result: ListResult<TModel>,
) => HomeList<TModel>;

const toHomeList: ToHomeListFunction = <TModel extends BaseModel>(
  result: ListResult<TModel>,
): HomeList<TModel> => {
  return {
    items: result.data,
    // A list without its total still says how many rows it holds.
    count: typeof result.count === "number" ? result.count : result.data.length,
  };
};

// The five parts and the two totals: what the server reads in one request.
export type HomeOverviewCore = Pick<
  HomeOverviewData,
  | "activeIncidents"
  | "activeAlerts"
  | "notOperationalMonitors"
  | "ongoingMaintenance"
  | "slosNeedingAttention"
  | "totalMonitors"
  | "totalSlos"
>;

// What one read of the server asks for: some parts, some totals, or both.
export interface HomeOverviewRead {
  parts: ReadonlyArray<HomeOverviewPart>;
  totals: ReadonlyArray<HomeOverviewTotal>;
}

// Everything: Home's first load, Refresh, a tab looked at again.
export const WHOLE_HOME_OVERVIEW: HomeOverviewRead = {
  parts: HOME_OVERVIEW_PARTS,
  totals: HOME_OVERVIEW_TOTALS,
};

/*
 * A part of the answer, its rows read back as models. An answer without a
 * part that was asked for, or with one that will not read, is an answer
 * Home cannot read: never "nothing open".
 */
const readPartAnswer: <TModel extends BaseModel>(
  answer: JSONObject,
  part: HomeOverviewPart,
  modelType: { new (): TModel },
) => HomeList<TModel> = <TModel extends BaseModel>(
  answer: JSONObject,
  part: HomeOverviewPart,
  modelType: { new (): TModel },
): HomeList<TModel> => {
  const value: unknown = answer[part];
  const items: unknown =
    value && typeof value === "object"
      ? (value as JSONObject)["items"]
      : undefined;
  const count: unknown =
    value && typeof value === "object"
      ? (value as JSONObject)["count"]
      : undefined;

  if (!Array.isArray(items) || typeof count !== "number") {
    throw new BadDataException(
      `Home could not read its ${part} from the server's answer. Refresh the page and try again.`,
    );
  }

  return {
    items: BaseModel.fromJSONArray(items as JSONArray, modelType),
    count: count,
  };
};

const readTotalAnswer: (
  answer: JSONObject,
  total: HomeOverviewTotal,
) => number = (answer: JSONObject, total: HomeOverviewTotal): number => {
  const value: unknown = answer[total];

  if (typeof value !== "number") {
    throw new BadDataException(
      `Home could not read its ${total} from the server's answer. Refresh the page and try again.`,
    );
  }

  return value;
};

/*
 * Reads the parts and totals asked for, in one request, for the project
 * given: the server reads each as its list reads it, with the reader's own
 * permissions (DashboardHomeOverviewAPI). Only what was asked for comes
 * back. A request that fails throws, as a list read that failed did; a
 * project that needs SSO the session has not signed in with opens its SSO
 * page, as every read does (ModelAPI.checkStatusCode). With `ownedBy`, the
 * parts are what the Owner chip matches (#12701); the totals never are.
 */
export const fetchHomeOverviewParts: (
  projectId: ObjectID,
  read: HomeOverviewRead,
  ownedBy?: OwnedBy | null,
) => Promise<Partial<HomeOverviewCore>> = async (
  projectId: ObjectID,
  read: HomeOverviewRead,
  ownedBy: OwnedBy | null = null,
): Promise<Partial<HomeOverviewCore>> => {
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        DASHBOARD_HOME_OVERVIEW_ROUTE,
      ),
      data: {
        parts: [...read.parts],
        totals: [...read.totals],
        // As a list's query sends it, words such as Me included.
        ...(ownedBy ? { owners: ownedBy.toJSON() } : {}),
      },
      headers: {
        // The project this read is for, whichever project is open now.
        tenantid: projectId.toString(),
      },
    });

  if (response instanceof HTTPErrorResponse || !response.isSuccess()) {
    ModelAPI.checkStatusCode(response);
    throw response;
  }

  const answer: JSONObject = (response.data || {}) as JSONObject;
  const asks: (part: HomeOverviewPart) => boolean = (
    part: HomeOverviewPart,
  ): boolean => {
    return read.parts.includes(part);
  };
  const result: Partial<HomeOverviewCore> = {};

  if (asks(HomeOverviewPart.ActiveIncidents)) {
    result.activeIncidents = readPartAnswer<Incident>(
      answer,
      HomeOverviewPart.ActiveIncidents,
      Incident,
    );
  }

  if (asks(HomeOverviewPart.ActiveAlerts)) {
    result.activeAlerts = readPartAnswer<Alert>(
      answer,
      HomeOverviewPart.ActiveAlerts,
      Alert,
    );
  }

  if (asks(HomeOverviewPart.NotOperationalMonitors)) {
    result.notOperationalMonitors = readPartAnswer<Monitor>(
      answer,
      HomeOverviewPart.NotOperationalMonitors,
      Monitor,
    );
  }

  if (asks(HomeOverviewPart.OngoingMaintenance)) {
    result.ongoingMaintenance = readPartAnswer<ScheduledMaintenance>(
      answer,
      HomeOverviewPart.OngoingMaintenance,
      ScheduledMaintenance,
    );
  }

  if (asks(HomeOverviewPart.SlosNeedingAttention)) {
    result.slosNeedingAttention = readPartAnswer<ServiceLevelObjective>(
      answer,
      HomeOverviewPart.SlosNeedingAttention,
      ServiceLevelObjective,
    );
  }

  if (read.totals.includes(HomeOverviewTotal.TotalMonitors)) {
    result.totalMonitors = readTotalAnswer(
      answer,
      HomeOverviewTotal.TotalMonitors,
    );
  }

  if (read.totals.includes(HomeOverviewTotal.TotalSlos)) {
    result.totalSlos = readTotalAnswer(answer, HomeOverviewTotal.TotalSlos);
  }

  return result;
};

/*
 * Every part and both totals, in one request: what the first load, Refresh
 * and a tab looked at again read - the parts narrowed to `ownedBy`, if any.
 */
export const fetchWholeHomeOverview: (
  projectId: ObjectID,
  ownedBy?: OwnedBy | null,
) => Promise<HomeOverviewCore> = async (
  projectId: ObjectID,
  ownedBy: OwnedBy | null = null,
): Promise<HomeOverviewCore> => {
  const read: Partial<HomeOverviewCore> = await fetchHomeOverviewParts(
    projectId,
    WHOLE_HOME_OVERVIEW,
    ownedBy,
  );

  // fetchHomeOverviewParts read every one of them, or threw.
  return read as HomeOverviewCore;
};

export const fetchOpenSecurityCases: (
  projectId: ObjectID,
) => Promise<HomeList<SecurityCase>> = async (
  projectId: ObjectID,
): Promise<HomeList<SecurityCase>> => {
  try {
    const values: SecurityCaseValueLists =
      await getSecurityCaseValues(projectId);
    const openStatusIds: Array<ObjectID> =
      SecurityCaseStatuses.getOpenStatusIds(values.statuses).map(
        (id: string): ObjectID => {
          return new ObjectID(id);
        },
      );

    if (openStatusIds.length === 0) {
      return emptyList<SecurityCase>();
    }

    return toHomeList<SecurityCase>(
      await ModelAPI.getList<SecurityCase>({
        modelType: SecurityCase,
        query: {
          projectId: projectId,
          securityCaseStatusId: new Includes(openStatusIds),
        },
        select: {
          _id: true,
          title: true,
          caseNumber: true,
          caseNumberWithPrefix: true,
          lastDetectedAt: true,
          createdAt: true,
          securityCaseStatus: {
            _id: true,
            name: true,
            color: true,
          },
          securityCasePriority: {
            _id: true,
            name: true,
            color: true,
          },
        },
        sort: {
          lastDetectedAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<SecurityCase>();
  }
};

export const fetchPendingSecurityApprovals: (
  projectId: ObjectID,
) => Promise<HomeList<SecurityPlaybookRun>> = async (
  projectId: ObjectID,
): Promise<HomeList<SecurityPlaybookRun>> => {
  try {
    return toHomeList<SecurityPlaybookRun>(
      await ModelAPI.getList<SecurityPlaybookRun>({
        modelType: SecurityPlaybookRun,
        query: {
          projectId: projectId,
          status: SecurityPlaybookRunStatus.WaitingForApproval,
        },
        select: PermissionGate.getSelectReadableThroughRelations(
          SecurityPlaybookRun,
          {
            _id: true,
            playbookName: true,
            securityCaseId: true,
            createdAt: true,
            securityCase: {
              _id: true,
              title: true,
              caseNumber: true,
              caseNumberWithPrefix: true,
            },
          },
        ),
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<SecurityPlaybookRun>();
  }
};

export const fetchOpenDataSecurityIssues: (
  projectId: ObjectID,
) => Promise<HomeList<DataSecurityIssue>> = async (
  projectId: ObjectID,
): Promise<HomeList<DataSecurityIssue>> => {
  try {
    return toHomeList<DataSecurityIssue>(
      await ModelAPI.getList<DataSecurityIssue>({
        modelType: DataSecurityIssue,
        query: {
          projectId: projectId,
          status: DataSecurityIssueStatus.Open,
        },
        select: {
          _id: true,
          title: true,
          severity: true,
          riskScore: true,
          lastDetectedAt: true,
          createdAt: true,
        },
        sort: {
          riskScore: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<DataSecurityIssue>();
  }
};

export const fetchOpenDataObservabilityIssues: () => Promise<
  HomeList<DataAttentionItem>
> = async (): Promise<HomeList<DataAttentionItem>> => {
  try {
    const response: DataObservabilityIssuesResponse =
      await DataObservabilityApi.getIssues({
        skip: 0,
        limit: HOME_ATTENTION_LIST_LIMIT,
      });

    return {
      items: response.items.slice(0, HOME_ATTENTION_LIST_LIMIT),
      count: response.totalCount,
    };
  } catch {
    return emptyList<DataAttentionItem>();
  }
};

export const fetchUnresolvedExceptions: (
  projectId: ObjectID,
) => Promise<HomeList<TelemetryException>> = async (
  projectId: ObjectID,
): Promise<HomeList<TelemetryException>> => {
  try {
    return toHomeList<TelemetryException>(
      await ModelAPI.getList<TelemetryException>({
        modelType: TelemetryException,
        query: {
          projectId: projectId,
          isResolved: false,
          isArchived: false,
          mergedIntoTelemetryExceptionId: new IsNull(),
        },
        select: {
          _id: true,
          exceptionType: true,
          message: true,
          occuranceCount: true,
          lastSeenAt: true,
          unhandled: true,
        },
        sort: {
          lastSeenAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<TelemetryException>();
  }
};

export const fetchNewAiInsights: (
  projectId: ObjectID,
) => Promise<HomeList<AIInsight>> = async (
  projectId: ObjectID,
): Promise<HomeList<AIInsight>> => {
  try {
    return toHomeList<AIInsight>(
      await ModelAPI.getList<AIInsight>({
        modelType: AIInsight,
        query: {
          projectId: projectId,
          status: new Includes([
            AIInsightStatus.ActionRequired,
            AIInsightStatus.Detected,
          ]),
        },
        select: {
          _id: true,
          title: true,
          severity: true,
          status: true,
          createdAt: true,
        },
        sort: {
          createdAt: SortOrder.Descending,
        },
        limit: HOME_ATTENTION_LIST_LIMIT,
        skip: 0,
      }),
    );
  } catch {
    return emptyList<AIInsight>();
  }
};

/*
 * Fetches product-gated attention signals in parallel for only the products in
 * `activeProducts`. Returns empty lists with zero network requests when none
 * of the signal products are active.
 */
export const fetchProductAttentionSignals: (
  projectId: ObjectID,
  activeProducts: ReadonlyArray<ProductKey>,
) => Promise<HomeProductAttentionSignals> = async (
  projectId: ObjectID,
  activeProducts: ReadonlyArray<ProductKey>,
): Promise<HomeProductAttentionSignals> => {
  const has: (product: ProductKey) => boolean = (
    product: ProductKey,
  ): boolean => {
    return activeProducts.includes(product);
  };

  const [
    openSecurityCases,
    pendingSecurityApprovals,
    openDataSecurityIssues,
    openDataObservabilityIssues,
    unresolvedExceptions,
    newAiInsights,
  ]: [
    HomeList<SecurityCase>,
    HomeList<SecurityPlaybookRun>,
    HomeList<DataSecurityIssue>,
    HomeList<DataAttentionItem>,
    HomeList<TelemetryException>,
    HomeList<AIInsight>,
  ] = await Promise.all([
    has(ProductKey.SecurityEvents)
      ? fetchOpenSecurityCases(projectId)
      : Promise.resolve(emptyList<SecurityCase>()),
    has(ProductKey.SecurityEvents)
      ? fetchPendingSecurityApprovals(projectId)
      : Promise.resolve(emptyList<SecurityPlaybookRun>()),
    has(ProductKey.DataSecurity)
      ? fetchOpenDataSecurityIssues(projectId)
      : Promise.resolve(emptyList<DataSecurityIssue>()),
    has(ProductKey.DataObservability)
      ? fetchOpenDataObservabilityIssues()
      : Promise.resolve(emptyList<DataAttentionItem>()),
    has(ProductKey.Exceptions)
      ? fetchUnresolvedExceptions(projectId)
      : Promise.resolve(emptyList<TelemetryException>()),
    has(ProductKey.AIInsights)
      ? fetchNewAiInsights(projectId)
      : Promise.resolve(emptyList<AIInsight>()),
  ]);

  return {
    openSecurityCases,
    pendingSecurityApprovals,
    openDataSecurityIssues,
    openDataObservabilityIssues,
    unresolvedExceptions,
    newAiInsights,
  };
};

/*
 * Home's whole batch: every part and both totals in one request, and beside
 * it - never behind it - the signals of the products the project uses
 * (none, and no request, for a project that uses none of them).
 *
 * Filtered by owner - `ownedBy` (#12701) - the five parts are what the Owner
 * chip matches, and the products' own open work is not read at all: a
 * security case, a playbook run, a data issue, an exception and an AI
 * insight have no owners, so none of them is anyone's in particular. The two
 * totals stay the project's: they say whether it has monitors and SLOs.
 */
export const fetchHomeOverview: (
  projectId: ObjectID,
  activeProducts?: ReadonlyArray<ProductKey>,
  ownedBy?: OwnedBy | null,
) => Promise<HomeOverviewData> = async (
  projectId: ObjectID,
  activeProducts: ReadonlyArray<ProductKey> = [],
  ownedBy: OwnedBy | null = null,
): Promise<HomeOverviewData> => {
  const [core, productSignals]: [
    HomeOverviewCore,
    HomeProductAttentionSignals,
  ] = await Promise.all([
    fetchWholeHomeOverview(projectId, ownedBy),
    fetchProductAttentionSignals(projectId, ownedBy ? [] : activeProducts),
  ]);

  return {
    ...core,
    ...productSignals,
  };
};

/*
 * What Home shows of the batch on this server (#7478): a product switched
 * off on it has no rows in Needs attention and no number in the headline -
 * its open incidents, its alerts, its monitors that are down, its SLOs at
 * risk, its maintenance in progress, and its product-gated signals - as the
 * stat strip leaves its cell out (OverviewStats). Its records are still read
 * and kept: nothing is deleted, and switched on again it shows them as
 * before. What a project has set up (its monitors and SLOs, counted) stays,
 * so Home never tells a project whose monitors still check that nothing is
 * monitored.
 */
export const getHomeOverviewOnServer: (
  data: HomeOverviewData,
  offProducts: ReadonlyArray<ProductKey>,
) => HomeOverviewData = (
  data: HomeOverviewData,
  offProducts: ReadonlyArray<ProductKey>,
): HomeOverviewData => {
  const isOff: (product: ProductKey) => boolean = (
    product: ProductKey,
  ): boolean => {
    return offProducts.includes(product);
  };

  return {
    ...data,
    activeIncidents: isOff(ProductKey.Incidents)
      ? emptyList<Incident>()
      : data.activeIncidents,
    activeAlerts: isOff(ProductKey.Alerts)
      ? emptyList<Alert>()
      : data.activeAlerts,
    notOperationalMonitors: isOff(ProductKey.Monitors)
      ? emptyList<Monitor>()
      : data.notOperationalMonitors,
    ongoingMaintenance: isOff(ProductKey.ScheduledMaintenance)
      ? emptyList<ScheduledMaintenance>()
      : data.ongoingMaintenance,
    slosNeedingAttention: isOff(ProductKey.Slos)
      ? emptyList<ServiceLevelObjective>()
      : data.slosNeedingAttention,
    openSecurityCases: isOff(ProductKey.SecurityEvents)
      ? emptyList<SecurityCase>()
      : data.openSecurityCases,
    pendingSecurityApprovals: isOff(ProductKey.SecurityEvents)
      ? emptyList<SecurityPlaybookRun>()
      : data.pendingSecurityApprovals,
    openDataSecurityIssues: isOff(ProductKey.DataSecurity)
      ? emptyList<DataSecurityIssue>()
      : data.openDataSecurityIssues,
    openDataObservabilityIssues: isOff(ProductKey.DataObservability)
      ? emptyList<DataAttentionItem>()
      : data.openDataObservabilityIssues,
    unresolvedExceptions: isOff(ProductKey.Exceptions)
      ? emptyList<TelemetryException>()
      : data.unresolvedExceptions,
    newAiInsights: isOff(ProductKey.AIInsights)
      ? emptyList<AIInsight>()
      : data.newAiInsights,
  };
};

export const getHomeCounts: (
  data: HomeOverviewData,
  activeProductsCount?: number,
) => HomeCounts = (
  data: HomeOverviewData,
  activeProductsCount?: number,
): HomeCounts => {
  return {
    activeIncidents: data.activeIncidents.count,
    activeAlerts: data.activeAlerts.count,
    notOperationalMonitors: data.notOperationalMonitors.count,
    ongoingMaintenance: data.ongoingMaintenance.count,
    slosNeedingAttention: data.slosNeedingAttention.count,
    openSecurityCases: data.openSecurityCases?.count || 0,
    pendingSecurityApprovals: data.pendingSecurityApprovals?.count || 0,
    openDataSecurityIssues: data.openDataSecurityIssues?.count || 0,
    openDataObservabilityIssues: data.openDataObservabilityIssues?.count || 0,
    unresolvedExceptions: data.unresolvedExceptions?.count || 0,
    newAiInsights: data.newAiInsights?.count || 0,
    ...(activeProductsCount !== undefined ? { activeProductsCount } : {}),
    totalMonitors: data.totalMonitors,
    totalSlos: data.totalSlos,
  };
};
