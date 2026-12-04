import { JSONArray } from "../JSON";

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
 * The parts and totals a request names, each once, in their own order. A
 * name the server does not know is refused rather than skipped, so a
 * Dashboard and a server of different versions never show an empty part as
 * "nothing open".
 */
export const readDashboardHomeOverviewRequest: (
  body: unknown,
) => DashboardHomeOverviewRequestRead = (
  body: unknown,
): DashboardHomeOverviewRequestRead => {
  const asked: { parts?: unknown; totals?: unknown } =
    body && typeof body === "object"
      ? (body as { parts?: unknown; totals?: unknown })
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
    },
    unknownNames: unknownNames,
  };
};
