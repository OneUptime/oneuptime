import OwnedBy, { OWNED_BY_QUERY_KEY } from "../BaseDatabase/OwnedBy";
import BadDataException from "../Exception/BadDataException";
import { JSONArray, JSONObject, ObjectType } from "../JSON";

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
 * Filtered by owner (#12701), it sends the Owner chip's filter too, under
 * "owners" as every list's query does, and each part it asks for is narrowed
 * to it. The totals never are: they say whether the project has monitors and
 * SLOs at all.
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

export interface DashboardHomeOverviewRequest {
  parts: Array<HomeOverviewPart>;
  totals: Array<HomeOverviewTotal>;
  /*
   * What the Owner chip matches (#12701), which the parts are narrowed to;
   * null or left out for the whole project.
   */
  owners?: OwnedBy | null | undefined;
}

// A part as it travels: its first rows, as JSON, and how many match.
export interface DashboardHomeOverviewPartJSON {
  items: JSONArray;
  count: number;
}

/*
 * Only what was asked for: a part or a total that was not asked for is left
 * out, never sent as empty.
 */
export type DashboardHomeOverviewResponse = Partial<
  Record<HomeOverviewPart, DashboardHomeOverviewPartJSON>
> &
  Partial<Record<HomeOverviewTotal, number>>;

export interface DashboardHomeOverviewRequestRead {
  request: DashboardHomeOverviewRequest;
  // Every name the request sent that is no part or total.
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

/*
 * The parts and totals a request names, each once, in their own order. A
 * name the server does not know is refused rather than skipped, so a
 * Dashboard and a server of different versions never show an empty part as
 * "nothing open". Its owner filter, if any, is read as
 * readDashboardHomeOverviewOwners reads it: one that will not read throws.
 */
export const readDashboardHomeOverviewRequest: (
  body: unknown,
) => DashboardHomeOverviewRequestRead = (
  body: unknown,
): DashboardHomeOverviewRequestRead => {
  const asked: { parts?: unknown; totals?: unknown; owners?: unknown } =
    body && typeof body === "object"
      ? (body as { parts?: unknown; totals?: unknown; owners?: unknown })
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
      // Only when it sends one: unfiltered, a request reads as it always has.
      ...(owners ? { owners: owners } : {}),
    },
    unknownNames: unknownNames,
  };
};
