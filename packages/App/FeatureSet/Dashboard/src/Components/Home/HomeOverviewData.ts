import { ResourceOwnerEntry } from "../ResourceOwners/OwnerEntry";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import URL from "Common/Types/API/URL";
import OwnedBy, { OWNED_BY_QUERY_KEY } from "Common/Types/BaseDatabase/OwnedBy";
import Query from "Common/Types/BaseDatabase/Query";
import {
  DASHBOARD_HOME_OVERVIEW_ROUTE,
  DashboardHomeOverviewOwnerJSON,
  DashboardHomeOverviewPartJSON,
  DashboardHomeOverviewWhoseJSON,
  getHomeOverviewSignalsOf,
  HOME_ATTENTION_LIST_LIMIT,
  HOME_OVERVIEW_PARTS,
  HOME_OVERVIEW_TOTALS,
  HomeOverviewPart,
  HomeOverviewSignal,
  HomeOverviewTotal,
} from "Common/Types/Dashboard/DashboardHomeOverview";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONArray, JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { APP_API_URL } from "Common/UI/Config";
import API from "Common/UI/Utils/API/API";
import ModelAPI from "Common/UI/Utils/ModelAPI/ModelAPI";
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
import Team from "Common/Models/DatabaseModels/Team";
import TelemetryException from "Common/Models/DatabaseModels/TelemetryException";
import User from "Common/Models/DatabaseModels/User";
import { DataAttentionItem } from "Common/Types/DataObservability/DataObservabilityAttention";
import ProductKey from "Common/Types/Product/ProductKey";

/*
 * Everything Home's status strip and "Needs attention" list show,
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
 * The open work of the products the project uses - its signals: security
 * cases and the playbook runs waiting for approval, data security issues,
 * Data Observability's issues, unresolved exceptions, AI insights - is read
 * in the same request (#12726), for those products alone. They were up to
 * seven more requests on every load, Security Events' case list waiting on
 * the status list read before it. Each is kept apart on the server - one its
 * reader may not read, or that fails, is none - and none holds Home back:
 * one still being read when the parts are comes back late, and is read again
 * on its own while Home shows the rest.
 *
 * Data Observability's issues joined last (#12739): they were worked out
 * from every table the project watches - half a second and more for twenty
 * thousand tables - and were read beside the request. Their late tables are
 * read by an index now, some 70 milliseconds for twenty thousand tables, two
 * thousand of them late, and a few for most projects.
 *
 * Filtered by owner (#12701), the request carries the Owner chip's filter,
 * and the server narrows each part to it inside the part's own query, as the
 * list the part opens is narrowed (OwnedBy): held to every permission the
 * unfiltered read is held to, and to a read of the owner tables. The filter
 * only ever narrows a part; it never shows a record the reader could not see
 * without it. The totals stay the project's, and the products' open work -
 * the signals, Data Observability's issues among them - is not read at all:
 * none of it has owners.
 */

// How many rows of each part the attention list shows before "View all".
export { HOME_ATTENTION_LIST_LIMIT };

export interface HomeList<TModel> {
  // The first HOME_ATTENTION_LIST_LIMIT rows, most relevant first.
  items: Array<TModel>;
  // Every row that matches, however many were read.
  count: number;
  // Whose each row is, by its id (#16255): of the kinds that have owners.
  whose?: Record<string, HomeRowWhose> | undefined;
}

// DashboardHomeOverviewWhoseJSON, read back as models.
export interface HomeRowWhose {
  // Left out where the reader may not see them: unknown, never "No owner".
  owners?: Array<ResourceOwnerEntry> | undefined;
  isYours: boolean;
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

/*
 * The signals the same request reads for the products in use (#12726),
 * named as the server names them.
 */
export interface HomeOverviewSignals {
  openSecurityCases: HomeList<SecurityCase>;
  pendingSecurityApprovals: HomeList<SecurityPlaybookRun>;
  openDataSecurityIssues: HomeList<DataSecurityIssue>;
  openDataObservabilityIssues: HomeList<DataAttentionItem>;
  unresolvedExceptions: HomeList<TelemetryException>;
  newAiInsights: HomeList<AIInsight>;
}

// The signals whose rows are records, read back as models.
type HomeOverviewModelSignal = Exclude<
  HomeOverviewSignal,
  HomeOverviewSignal.OpenDataObservabilityIssues
>;

// What each of those signals' rows are read back as.
const SIGNAL_MODEL_TYPES: Record<
  HomeOverviewModelSignal,
  { new (): BaseModel }
> = {
  [HomeOverviewSignal.OpenSecurityCases]: SecurityCase,
  [HomeOverviewSignal.PendingSecurityApprovals]: SecurityPlaybookRun,
  [HomeOverviewSignal.OpenDataSecurityIssues]: DataSecurityIssue,
  [HomeOverviewSignal.UnresolvedExceptions]: TelemetryException,
  [HomeOverviewSignal.NewAiInsights]: AIInsight,
};

/*
 * A Data Observability issue as it travels: an item of what needs someone
 * (DataAttentionItem), no record of its own. One that is not an item -
 * without a kind or a name - makes the signal one Home cannot read.
 */
const isDataAttentionItem: (row: unknown) => row is DataAttentionItem = (
  row: unknown,
): row is DataAttentionItem => {
  return (
    Boolean(row) &&
    typeof row === "object" &&
    !Array.isArray(row) &&
    typeof (row as JSONObject)["kind"] === "string" &&
    typeof (row as JSONObject)["name"] === "string"
  );
};

// A signal's rows as Home shows them: models, or Data Observability's items.
const readSignalRows: (
  signal: HomeOverviewSignal,
  items: JSONArray,
) => Array<BaseModel | DataAttentionItem> = (
  signal: HomeOverviewSignal,
  items: JSONArray,
): Array<BaseModel | DataAttentionItem> => {
  if (signal === HomeOverviewSignal.OpenDataObservabilityIssues) {
    if (!items.every(isDataAttentionItem)) {
      throw new BadDataException(
        "Home could not read Data Observability's issues from the server's answer.",
      );
    }

    return items as unknown as Array<DataAttentionItem>;
  }

  return BaseModel.fromJSONArray(items, SIGNAL_MODEL_TYPES[signal]);
};

// What one read of the server asks for: some parts, totals and signals.
export interface HomeOverviewRead {
  parts: ReadonlyArray<HomeOverviewPart>;
  totals: ReadonlyArray<HomeOverviewTotal>;
  signals?: ReadonlyArray<HomeOverviewSignal> | undefined;
}

/*
 * The answer to one read: the parts and totals asked for, the signals read
 * in time, and the signals still being read when it went.
 */
export interface HomeOverviewAnswer {
  core: Partial<HomeOverviewCore>;
  signals: Partial<HomeOverviewSignals>;
  late: Array<HomeOverviewSignal>;
}

// Everything: Home's first load, Refresh, a tab looked at again.
export const WHOLE_HOME_OVERVIEW: HomeOverviewRead = {
  parts: HOME_OVERVIEW_PARTS,
  totals: HOME_OVERVIEW_TOTALS,
};

const readOwner: (
  owner: DashboardHomeOverviewOwnerJSON,
) => ResourceOwnerEntry = (
  owner: DashboardHomeOverviewOwnerJSON,
): ResourceOwnerEntry => {
  return owner.kind === "team"
    ? { kind: "team", team: BaseModel.fromJSONObject(owner.team, Team) }
    : { kind: "user", user: BaseModel.fromJSONObject(owner.user, User) };
};

const readWhoseAnswer: (
  whose: Record<string, DashboardHomeOverviewWhoseJSON>,
) => Record<string, HomeRowWhose> = (
  whose: Record<string, DashboardHomeOverviewWhoseJSON>,
): Record<string, HomeRowWhose> => {
  const rows: Record<string, HomeRowWhose> = {};

  for (const [id, row] of Object.entries(whose)) {
    rows[id] = {
      owners: row.owners?.map(readOwner),
      isYours: row.isYours === true,
    };
  }

  return rows;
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

  const { whose } = value as unknown as DashboardHomeOverviewPartJSON;

  return {
    items: BaseModel.fromJSONArray(items as JSONArray, modelType),
    count: count,
    whose: whose ? readWhoseAnswer(whose) : undefined,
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
 * A signal of the answer: its rows read back as models - Data
 * Observability's as its items - or null when it was still being read as
 * the answer went (late). A signal the answer has none of that reads - a
 * server of another version that read none - is none: signals are kept
 * apart, never a Home that cannot be read.
 */
const readSignalAnswer: (
  answer: JSONObject,
  signal: HomeOverviewSignal,
) => HomeList<BaseModel | DataAttentionItem> | null = (
  answer: JSONObject,
  signal: HomeOverviewSignal,
): HomeList<BaseModel | DataAttentionItem> | null => {
  const value: unknown = answer[signal];

  if (!value || typeof value !== "object") {
    return emptyList<BaseModel>();
  }

  if ((value as JSONObject)["isLate"] === true) {
    return null;
  }

  const items: unknown = (value as JSONObject)["items"];
  const count: unknown = (value as JSONObject)["count"];

  if (!Array.isArray(items) || typeof count !== "number") {
    return emptyList<BaseModel>();
  }

  try {
    return {
      items: readSignalRows(signal, items as JSONArray),
      count: count,
    };
  } catch {
    return emptyList<BaseModel>();
  }
};

/*
 * Reads the parts, totals and signals asked for, in one request, for the
 * project given: the server reads each as Home's own read of it read it,
 * with the reader's own permissions (DashboardHomeOverviewAPI). Only what
 * was asked for comes back. A request that fails throws, as a list read
 * that failed did; a project that needs SSO the session has not signed in
 * with opens its SSO page, as every read does (ModelAPI.checkStatusCode).
 * With `ownedBy`, the parts are what the Owner chip matches (#12701); the
 * totals and signals never are.
 */
export const fetchHomeOverviewRead: (
  projectId: ObjectID,
  read: HomeOverviewRead,
  ownedBy?: OwnedBy | null,
) => Promise<HomeOverviewAnswer> = async (
  projectId: ObjectID,
  read: HomeOverviewRead,
  ownedBy: OwnedBy | null = null,
): Promise<HomeOverviewAnswer> => {
  const signals: ReadonlyArray<HomeOverviewSignal> = read.signals || [];
  const response: HTTPResponse<JSONObject> | HTTPErrorResponse =
    await API.post<JSONObject>({
      url: URL.fromString(APP_API_URL.toString()).addRoute(
        DASHBOARD_HOME_OVERVIEW_ROUTE,
      ),
      data: {
        parts: [...read.parts],
        totals: [...read.totals],
        // Named only when there are any: a part read after a change sends none.
        ...(signals.length > 0 ? { signals: [...signals] } : {}),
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

  const signalResult: Partial<HomeOverviewSignals> = {};
  const late: Array<HomeOverviewSignal> = [];

  for (const signal of signals) {
    const list: HomeList<BaseModel | DataAttentionItem> | null =
      readSignalAnswer(answer, signal);

    if (list) {
      (signalResult as Record<string, HomeList<BaseModel | DataAttentionItem>>)[
        signal
      ] = list;
    } else {
      late.push(signal);
    }
  }

  return { core: result, signals: signalResult, late: late };
};

/*
 * The parts and totals asked for, in one request (fetchHomeOverviewRead) -
 * the parts narrowed to `ownedBy`, if any.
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
  return (
    await fetchHomeOverviewRead(
      projectId,
      {
        parts: read.parts,
        totals: read.totals,
      },
      ownedBy,
    )
  ).core;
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

/*
 * Signals read on their own, in one request naming them alone - which the
 * server answers once every one is read. A request that fails reads none of
 * them, as each of the Dashboard's own reads answered a failure; and so does
 * an answer that comes back with one still late.
 */
export const fetchHomeOverviewSignals: (
  projectId: ObjectID,
  signals: ReadonlyArray<HomeOverviewSignal>,
) => Promise<Partial<HomeOverviewSignals>> = async (
  projectId: ObjectID,
  signals: ReadonlyArray<HomeOverviewSignal>,
): Promise<Partial<HomeOverviewSignals>> => {
  const none: Partial<HomeOverviewSignals> = {};

  for (const signal of signals) {
    (none as Record<string, HomeList<BaseModel>>)[signal] =
      emptyList<BaseModel>();
  }

  try {
    const answer: HomeOverviewAnswer = await fetchHomeOverviewRead(projectId, {
      parts: [],
      totals: [],
      signals: signals,
    });

    return { ...none, ...answer.signals };
  } catch {
    return none;
  }
};

// Home's name for each signal that can land after the rest: a signal still being read.
export type HomeLaterField = HomeOverviewSignal;

/*
 * What lands after Home shows the rest, each on its own: what it brings,
 * and the read bringing it. A read that fails brings none of them - it
 * never fails.
 */
export interface HomeOverviewLater {
  fields: Array<HomeLaterField>;
  read: Promise<Partial<HomeOverviewData>>;
}

const readSignalsLater: (
  projectId: ObjectID,
  signals: ReadonlyArray<HomeOverviewSignal>,
) => HomeOverviewLater = (
  projectId: ObjectID,
  signals: ReadonlyArray<HomeOverviewSignal>,
): HomeOverviewLater => {
  return {
    fields: [...signals],
    read: fetchHomeOverviewSignals(projectId, signals),
  };
};

/*
 * The signals of products found in use after Home's load - their list came
 * later than Home - read without the parts, in one request. Nothing, and no
 * request, for none of them.
 */
export const readProductSignals: (
  projectId: ObjectID,
  products: ReadonlyArray<ProductKey>,
) => Array<HomeOverviewLater> = (
  projectId: ObjectID,
  products: ReadonlyArray<ProductKey>,
): Array<HomeOverviewLater> => {
  const signals: Array<HomeOverviewSignal> = getHomeOverviewSignalsOf(products);

  return signals.length > 0 ? [readSignalsLater(projectId, signals)] : [];
};

/*
 * A load of Home: what it shows at once, and what lands after it - never
 * holding it back.
 */
export interface HomeOverviewLoad {
  // The parts, the totals, and the signals read in time.
  data: HomeOverviewData;
  // The signals still being read when it was answered, read again together.
  later: Array<HomeOverviewLater>;
}

/*
 * Home's whole batch: every part, both totals and the signals of the
 * products the project uses - Data Observability's issues among them
 * (#12739) - in ONE request.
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
) => Promise<HomeOverviewLoad> = async (
  projectId: ObjectID,
  activeProducts: ReadonlyArray<ProductKey> = [],
  ownedBy: OwnedBy | null = null,
): Promise<HomeOverviewLoad> => {
  // Filtered by owner, no product's open work is asked for: it has no owners.
  const products: ReadonlyArray<ProductKey> = ownedBy ? [] : activeProducts;

  const answer: HomeOverviewAnswer = await fetchHomeOverviewRead(
    projectId,
    {
      ...WHOLE_HOME_OVERVIEW,
      signals: getHomeOverviewSignalsOf(products),
    },
    ownedBy,
  );

  const later: Array<HomeOverviewLater> = [];

  if (answer.late.length > 0) {
    later.push(readSignalsLater(projectId, answer.late));
  }

  return {
    // fetchHomeOverviewRead read every part and total, or threw.
    data: {
      ...(answer.core as HomeOverviewCore),
      ...answer.signals,
    },
    later: later,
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
