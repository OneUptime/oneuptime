/*
 * IS THIS SERVER BEHIND IN A WAY A PROJECT'S MEMBERS NOTICE? (#12798)
 *
 * Only a server's master admins were told when it fell behind (OneUptime
 * Health, outage notifications), and a project's members, who file most
 * "OneUptime is broken" reports, were told nothing while it lasted: their
 * logs and traces stopped arriving and they debugged their own collector,
 * an incident fired and nobody was paged yet, monitors were checked late
 * and read as if they were checked on time.
 *
 * GET /api/project-server-impact answers any signed-in member of the
 * project with three answers, and nothing else - never a datastore's name,
 * a setting or an error, which stay the server's admins':
 *
 *   - telemetryDelayed      OneUptime is behind on storing telemetry;
 *   - notificationsDelayed  it is behind on sending pages and notifications;
 *   - monitorsCheckedLate   it checks monitors later than they are set to.
 *
 * Each is null while it is not so, and since when while it is. The
 * Dashboard says it in the pages it is about (Logs, Metrics, Traces...;
 * Incidents, Alerts and On-Call; Monitors), only while it lasts. Never on
 * OneUptime Cloud, whose servers are its operator's to watch.
 *
 * Read in a browser, anything that is not a time - an older server's 404,
 * a failed read - is null: a page then says nothing, as it always did.
 *
 * Pure, with no Node or browser APIs.
 */

export const PROJECT_SERVER_IMPACT_API_PATH: string = "/project-server-impact";

// What a member notices, by its name in the answer.
export enum ServerImpactArea {
  Telemetry = "telemetryDelayed",
  Notifications = "notificationsDelayed",
  Monitors = "monitorsCheckedLate",
}

export const SERVER_IMPACT_AREAS: ReadonlyArray<ServerImpactArea> = [
  ServerImpactArea.Telemetry,
  ServerImpactArea.Notifications,
  ServerImpactArea.Monitors,
];

export interface ServerImpactSince {
  // When it began, ISO 8601.
  since: string;
}

export type ProjectServerImpactAnswer = Record<
  ServerImpactArea,
  ServerImpactSince | null
>;

export const NO_SERVER_IMPACT: Readonly<ProjectServerImpactAnswer> = {
  [ServerImpactArea.Telemetry]: null,
  [ServerImpactArea.Notifications]: null,
  [ServerImpactArea.Monitors]: null,
};

/*
 * How often a page that shows one asks again, so it goes within ten
 * seconds of the server's answer changing: the server reads its answer
 * again at most this often too (ProjectServerImpactReader).
 */
export const SERVER_IMPACT_READ_AGAIN_SHOWN_MS: number = 5 * 1000;

// How often a page it would show on asks while it shows none.
export const SERVER_IMPACT_READ_AGAIN_MS: number = 60 * 1000;

const readSince: (value: unknown) => ServerImpactSince | null = (
  value: unknown,
): ServerImpactSince | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const since: unknown = (value as Record<string, unknown>)["since"];

  if (typeof since !== "string" || Number.isNaN(Date.parse(since))) {
    return null;
  }

  return { since: new Date(Date.parse(since)).toISOString() };
};

export default class ProjectServerImpact {
  // The answer read in a browser: only a time is an answer.
  public static parse(value: unknown): ProjectServerImpactAnswer {
    const row: Record<string, unknown> =
      value && typeof value === "object" && !Array.isArray(value)
        ? (value as Record<string, unknown>)
        : {};

    return {
      [ServerImpactArea.Telemetry]: readSince(row[ServerImpactArea.Telemetry]),
      [ServerImpactArea.Notifications]: readSince(
        row[ServerImpactArea.Notifications],
      ),
      [ServerImpactArea.Monitors]: readSince(row[ServerImpactArea.Monitors]),
    };
  }
}
