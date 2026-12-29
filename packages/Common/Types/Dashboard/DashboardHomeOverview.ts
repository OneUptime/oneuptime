import OwnedBy, { OWNED_BY_QUERY_KEY } from "../BaseDatabase/OwnedBy";
import BadDataException from "../Exception/BadDataException";
import { JSONArray, JSONObject, ObjectType } from "../JSON";
import ProductKey from "../Product/ProductKey";

/*
 * Home's open work, read in ONE request (#12710): the five parts its health
 * card, stat strip and Needs attention show, and the two totals that tell
 * "nothing is wrong" from "nothing is set up". The server reads each part as
 * its list reads it, with the reader's own permissions, and resolves the
 * states a part is scoped to (DashboardHomeOverviewAPI) - so the Dashboard
 * sends no state list and no request per part.
 *
 * A request names what it wants: Home's first load, Refresh and a tab looked
 * at again ask for every part and both totals; a part read after a change
 * asks for that part alone, with its total when there is none yet; a total
 * read after a change asks for that total alone.
 *
 * The same request reads the open work of the products the project uses
 * (#12726): its signals. Each is kept apart from the rest - one the reader
 * may not read, or that fails, is answered empty, never a failed Home - and
 * none holds the rest back: the answer waits for them at most
 * HOME_OVERVIEW_SIGNAL_GRACE_IN_MS once the parts and totals are read, and
 * a signal still being read then is answered late, for the Dashboard to read
 * again on its own. Data Observability's issues are one of them (#12739):
 * they were worked out from every table a project watches - half a second
 * and more for twenty thousand tables - and were read beside this request;
 * its late tables are read by an index now, in tens of milliseconds.
 *
 * Filtered by owner (#12701), it sends the Owner chip's filter too, under
 * "owners" as every list's query does, and each part it asks for is narrowed
 * to it. The totals never are: they say whether the project has monitors and
 * SLOs at all. Nor are the signals: a product's open work has no owners, so
 * a filtered Home asks for none.
 */
export const DASHBOARD_HOME_OVERVIEW_ROUTE: string = "/dashboard/home-overview";

// How many rows of each part Needs attention shows before "View all".
export const HOME_ATTENTION_LIST_LIMIT: number = 5;

export enum HomeOverviewPart {
  // Open incidents: in a state before the project's resolved state.
  ActiveIncidents = "activeIncidents",
  // Open alerts, the same way.
  ActiveAlerts = "activeAlerts",
  // Monitors that are checked and not operational (NotOperationalMonitorQuery).
  NotOperationalMonitors = "notOperationalMonitors",
  // Maintenance events in progress (ScheduledMaintenanceStart).
  OngoingMaintenance = "ongoingMaintenance",
  // Turned-on SLOs at risk or out of budget (SLO_STATUSES_AT_RISK).
  SlosNeedingAttention = "slosNeedingAttention",
}

export enum HomeOverviewTotal {
  // Every monitor that is not archived: zero means none was created.
  TotalMonitors = "totalMonitors",
  // Every SLO that is not archived: zero means none is set up.
  TotalSlos = "totalSlos",
}

export const HOME_OVERVIEW_PARTS: ReadonlyArray<HomeOverviewPart> = [
  HomeOverviewPart.ActiveIncidents,
  HomeOverviewPart.ActiveAlerts,
  HomeOverviewPart.NotOperationalMonitors,
  HomeOverviewPart.OngoingMaintenance,
  HomeOverviewPart.SlosNeedingAttention,
];

export const HOME_OVERVIEW_TOTALS: ReadonlyArray<HomeOverviewTotal> = [
  HomeOverviewTotal.TotalMonitors,
  HomeOverviewTotal.TotalSlos,
];

/*
 * The open work of a product, read with the parts when the project uses it
 * (#12726). Named as Home's data names them.
 */
export enum HomeOverviewSignal {
  // Security cases in an open status (SecurityCaseStatuses).
  OpenSecurityCases = "openSecurityCases",
  // Security playbook runs waiting for someone to approve them.
  PendingSecurityApprovals = "pendingSecurityApprovals",
  // Data security issues still open.
  OpenDataSecurityIssues = "openDataSecurityIssues",
  // What needs someone in Data Observability, worst first: its Issues page.
  OpenDataObservabilityIssues = "openDataObservabilityIssues",
  // Exceptions not resolved, archived or merged into another.
  UnresolvedExceptions = "unresolvedExceptions",
  // AI insights detected, or that need someone to act.
  NewAiInsights = "newAiInsights",
}

export const HOME_OVERVIEW_SIGNALS: ReadonlyArray<HomeOverviewSignal> = [
  HomeOverviewSignal.OpenSecurityCases,
  HomeOverviewSignal.PendingSecurityApprovals,
  HomeOverviewSignal.OpenDataSecurityIssues,
  HomeOverviewSignal.OpenDataObservabilityIssues,
  HomeOverviewSignal.UnresolvedExceptions,
  HomeOverviewSignal.NewAiInsights,
];

// The product whose open work each signal is: asked for while the project uses it.
export const HOME_OVERVIEW_SIGNAL_PRODUCTS: Readonly<
  Record<HomeOverviewSignal, ProductKey>
> = {
  [HomeOverviewSignal.OpenSecurityCases]: ProductKey.SecurityEvents,
  [HomeOverviewSignal.PendingSecurityApprovals]: ProductKey.SecurityEvents,
  [HomeOverviewSignal.OpenDataSecurityIssues]: ProductKey.DataSecurity,
  [HomeOverviewSignal.OpenDataObservabilityIssues]:
    ProductKey.DataObservability,
  [HomeOverviewSignal.UnresolvedExceptions]: ProductKey.Exceptions,
  [HomeOverviewSignal.NewAiInsights]: ProductKey.AIInsights,
};

// The signals of the products given, in their own order.
export const getHomeOverviewSignalsOf: (
  products: ReadonlyArray<ProductKey>,
) => Array<HomeOverviewSignal> = (
  products: ReadonlyArray<ProductKey>,
): Array<HomeOverviewSignal> => {
  return HOME_OVERVIEW_SIGNALS.filter((signal: HomeOverviewSignal): boolean => {
    return products.includes(HOME_OVERVIEW_SIGNAL_PRODUCTS[signal]);
  });
};

/*
 * How long the answer waits for the signals once the parts and totals are
 * read. Each signal is one indexed page and its count - a few milliseconds,
 * fifteen for a hundred thousand exceptions - and Data Observability's
 * issues a few indexed reads, some 70 for twenty thousand tables, two
 * thousand of them late (#12739). So one still being read then is stuck
 * behind something, and is answered late: the Dashboard reads it again on
 * its own, and shows the rest meanwhile.
 */
export const HOME_OVERVIEW_SIGNAL_GRACE_IN_MS: number = 250;

export interface DashboardHomeOverviewRequest {
  parts: Array<HomeOverviewPart>;
  totals: Array<HomeOverviewTotal>;
  // None, when not given.
  signals?: Array<HomeOverviewSignal> | undefined;
  /*
   * What the Owner chip matches (#12701), which the parts are narrowed to;
   * null or left out for the whole project.
   */
  owners?: OwnedBy | null | undefined;
}

// Who owns a row: a person or a team, as JSON.
export type DashboardHomeOverviewOwnerJSON =
  | { kind: "user"; user: JSONObject }
  | { kind: "team"; team: JSONObject };

// Whose a row is (#16255).
export interface DashboardHomeOverviewWhoseJSON {
  /*
   * Its owners, people before teams: none for a row nobody owns, left out
   * for a reader who may not see them.
   */
  owners?: Array<DashboardHomeOverviewOwnerJSON> | undefined;
  /*
   * The reader answers for it: they or one of their teams own it, they hold
   * a role on it, or it pages an on-call policy they are on duty for - the
   * rule the notification bell counts by (WhoseRecord).
   */
  isYours?: boolean | undefined;
}

/*
 * A part as it travels: its first rows, as JSON, how many match, and whose
 * each of those rows is, by its id. Incidents and alerts nobody has picked
 * up come before those somebody has.
 */
export interface DashboardHomeOverviewPartJSON {
  items: JSONArray;
  count: number;
  whose?: Record<string, DashboardHomeOverviewWhoseJSON> | undefined;
}

/*
 * A signal as it travels: a part's rows and count - none for one its reader
 * may not read, or that failed - or, still being read when the answer went,
 * late: read it again, on its own.
 */
export interface DashboardHomeOverviewSignalJSON {
  items: JSONArray;
  count: number;
  isLate?: boolean | undefined;
}

/*
 * Only what was asked for: a part, a total or a signal that was not asked
 * for is left out, never sent as empty.
 */
export type DashboardHomeOverviewResponse = Partial<
  Record<HomeOverviewPart, DashboardHomeOverviewPartJSON>
> &
  Partial<Record<HomeOverviewTotal, number>> &
  Partial<Record<HomeOverviewSignal, DashboardHomeOverviewSignalJSON>>;

export interface DashboardHomeOverviewRequestRead {
  // What it asks for, its signals always named: none, when it named none.
  request: DashboardHomeOverviewRequest & {
    signals: Array<HomeOverviewSignal>;
  };
  // Every name the request sent that is no part, total or signal.
  unknownNames: Array<string>;
}

/*
 * The owner filter a request sends under "owners", as a list's query sends
 * it (OwnedBy.toJSON: {"_type": "OwnedBy", ...}), or null when it sends
 * none. One that does not read as a filter is refused (BadDataException),
 * never left out: left out, it would show the whole project's open work as
 * what the filter matches.
 */
export const readDashboardHomeOverviewOwners: (
  value: unknown,
) => OwnedBy | null = (value: unknown): OwnedBy | null => {
  if (value === undefined || value === null) {
    return null;
  }

  if (value instanceof OwnedBy) {
    return value;
  }

  if (
    typeof value !== "object" ||
    Array.isArray(value) ||
    (value as JSONObject)["_type"] !== ObjectType.OwnedBy
  ) {
    throw new BadDataException(
      `"${OWNED_BY_QUERY_KEY}" is the Owner filter, sent as a list's query sends it: {"_type": "OwnedBy", "match": "AnyOf", "userIds": [...], "teamIds": [...]}.`,
    );
  }

  // Its people, teams and match are held to every rule a list's filter is.
  return OwnedBy.fromJSON(value as JSONObject);
};

// A request's body as it arrives, before it is read.
interface DashboardHomeOverviewRequestBody {
  parts?: unknown;
  totals?: unknown;
  signals?: unknown;
  owners?: unknown;
}

/*
 * The parts, totals and signals a request names, each once, in their own
 * order. A name the server does not know is refused rather than skipped, so
 * a Dashboard and a server of different versions never show an empty part
 * as "nothing open". Its owner filter, if any, is read as
 * readDashboardHomeOverviewOwners reads it: one that will not read throws.
 */
export const readDashboardHomeOverviewRequest: (
  body: unknown,
) => DashboardHomeOverviewRequestRead = (
  body: unknown,
): DashboardHomeOverviewRequestRead => {
  const asked: DashboardHomeOverviewRequestBody =
    body && typeof body === "object"
      ? (body as DashboardHomeOverviewRequestBody)
      : {};
  const unknownNames: Array<string> = [];

  const namesIn: (value: unknown) => Array<string> = (
    value: unknown,
  ): Array<string> => {
    if (value === undefined || value === null) {
      return [];
    }

    if (!Array.isArray(value)) {
      unknownNames.push(String(value));
      return [];
    }

    return value.map((name: unknown): string => {
      return String(name);
    });
  };

  const partNames: Array<string> = namesIn(asked.parts);
  const totalNames: Array<string> = namesIn(asked.totals);
  const signalNames: Array<string> = namesIn(asked.signals);
  const owners: OwnedBy | null = readDashboardHomeOverviewOwners(asked.owners);

  for (const name of partNames) {
    if (!(HOME_OVERVIEW_PARTS as ReadonlyArray<string>).includes(name)) {
      unknownNames.push(name);
    }
  }

  for (const name of totalNames) {
    if (!(HOME_OVERVIEW_TOTALS as ReadonlyArray<string>).includes(name)) {
      unknownNames.push(name);
    }
  }

  for (const name of signalNames) {
    if (!(HOME_OVERVIEW_SIGNALS as ReadonlyArray<string>).includes(name)) {
      unknownNames.push(name);
    }
  }

  return {
    request: {
      parts: HOME_OVERVIEW_PARTS.filter((part: HomeOverviewPart): boolean => {
        return partNames.includes(part);
      }),
      totals: HOME_OVERVIEW_TOTALS.filter(
        (total: HomeOverviewTotal): boolean => {
          return totalNames.includes(total);
        },
      ),
      signals: HOME_OVERVIEW_SIGNALS.filter(
        (signal: HomeOverviewSignal): boolean => {
          return signalNames.includes(signal);
        },
      ),
      // Only when it sends one: unfiltered, a request reads as it always has.
      ...(owners ? { owners: owners } : {}),
    },
    unknownNames: unknownNames,
  };
};
