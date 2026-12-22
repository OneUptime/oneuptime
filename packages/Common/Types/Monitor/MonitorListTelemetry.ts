/*
 * THE MONITOR LIST'S "LAST CHECKED" AND "RESPONSE TIME" COLUMNS (#11993,
 * #12427).
 *
 * A probe-based monitor's two values come from its probes' rows
 * (MonitorProbe): each probe's last ping, and the time and response time of
 * the last check of each step it runs (lastMonitoringLog). The list used to
 * read those rows whole, with every step's response headers and body (up to
 * 512 KB a step: a Website monitor's page, an API monitor's JSON), to use
 * two fields of each step.
 *
 * Now the list sends the page's monitor ids to
 * POST /monitor/list-telemetry. The server reads only those two fields of
 * each step (MonitorListTelemetryQuery) and returns each monitor's two
 * values, about 100 bytes a monitor however large its checks' responses are.
 * The server works the values out from the rows the same way the list did
 * (MonitorListTelemetryUtil.getProbeTelemetry).
 */

// The route, under the monitor API's own path (/monitor).
export const MONITOR_LIST_TELEMETRY_PATH: string = "/list-telemetry";

/*
 * The most monitors one request asks about: a page of the list at its
 * largest size. A larger page is asked about in several requests.
 */
export const MAX_MONITORS_PER_LIST_TELEMETRY_READ: number = 100;

// One monitor's two columns. Null shows as a dash.
export interface MonitorRowTelemetry {
  lastCheckedAt: Date | null;
  responseTimeInMs: number | null;
}

/*
 * A probe's row, as far as the two columns read it. Of each step's last
 * check in lastMonitoringLog (by step id), only monitoredAt and
 * responseTimeInMs are read.
 */
export interface MonitorProbeTelemetryRow {
  isEnabled?: boolean | null | undefined;
  lastPingAt?: Date | string | null | undefined;
  lastMonitoringLog?: unknown;
}

// What the route returns: an entry for each monitor with a probe row the caller can read.
export interface MonitorListTelemetryEntryJSON {
  monitorId: string;
  // ISO 8601, in UTC.
  lastCheckedAt: string | null;
  responseTimeInMs: number | null;
}

export interface MonitorListTelemetryJSON {
  monitors: Array<MonitorListTelemetryEntryJSON>;
}
