import OneUptimeDate from "../../Types/Date";
import BadDataException from "../../Types/Exception/BadDataException";
import { JSONObject } from "../../Types/JSON";
import {
  MAX_MONITORS_PER_LIST_TELEMETRY_READ,
  MonitorListTelemetryEntryJSON,
  MonitorListTelemetryJSON,
  MonitorProbeTelemetryRow,
  MonitorRowTelemetry,
} from "../../Types/Monitor/MonitorListTelemetry";
import ObjectID from "../../Types/ObjectID";

/*
 * The monitor list's "Last checked" and "Response time" columns, and what
 * POST /monitor/list-telemetry receives and returns (see
 * Types/Monitor/MonitorListTelemetry.ts for why the server works them out).
 */

// A step's last check, as far as the columns read it.
interface StepCheck {
  monitoredAt?: unknown;
  responseTimeInMs?: unknown;
}

const toValidDate: (value: unknown) => Date | null = (
  value: unknown,
): Date | null => {
  if (!value) {
    return null;
  }

  try {
    const parsed: Date = OneUptimeDate.fromString(
      value as string | JSONObject | Date,
    );

    return Number.isNaN(parsed.getTime()) ? null : parsed;
  } catch {
    return null;
  }
};

const toFiniteResponseTime: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return null;
  }

  return value;
};

export default class MonitorListTelemetryUtil {
  /*
   * A probe-based monitor's two columns, from its probes' rows. These are
   * the rules the list used when it read the rows itself:
   *
   *   - only enabled probes count, unless none is enabled;
   *   - "Last checked" is the latest of each probe's last ping and each
   *     step's last check (a check with no time of its own counts as at its
   *     probe's last ping);
   *   - "Response time" is the latest check's that has one. Checks at the
   *     same moment go to the one read last.
   */
  public static getProbeTelemetry(
    rows: ReadonlyArray<MonitorProbeTelemetryRow>,
  ): MonitorRowTelemetry {
    const enabledRows: Array<MonitorProbeTelemetryRow> = rows.filter(
      (row: MonitorProbeTelemetryRow): boolean => {
        return row.isEnabled !== false;
      },
    );
    const candidateRows: ReadonlyArray<MonitorProbeTelemetryRow> =
      enabledRows.length > 0 ? enabledRows : rows;

    let latestCheckedAt: Date | null = null;
    let latestResponseAtMs: number = -1;
    let latestResponseTimeInMs: number | null = null;

    for (const row of candidateRows) {
      const rowPingAt: Date | null = toValidDate(row.lastPingAt);

      if (
        rowPingAt &&
        (!latestCheckedAt || rowPingAt.getTime() > latestCheckedAt.getTime())
      ) {
        latestCheckedAt = rowPingAt;
      }

      const log: unknown = row.lastMonitoringLog;

      if (!log || typeof log !== "object") {
        continue;
      }

      for (const response of Object.values(log) as Array<
        StepCheck | undefined
      >) {
        if (!response || typeof response !== "object") {
          continue;
        }

        const stepAt: Date | null =
          toValidDate(response.monitoredAt) || rowPingAt;

        if (
          stepAt &&
          (!latestCheckedAt || stepAt.getTime() > latestCheckedAt.getTime())
        ) {
          latestCheckedAt = stepAt;
        }

        const responseMs: number | null = toFiniteResponseTime(
          response.responseTimeInMs,
        );

        if (responseMs !== null) {
          const responseTimestamp: number = stepAt ? stepAt.getTime() : 0;

          if (
            latestResponseTimeInMs === null ||
            responseTimestamp >= latestResponseAtMs
          ) {
            latestResponseAtMs = responseTimestamp;
            latestResponseTimeInMs = responseMs;
          }
        }
      }
    }

    return {
      lastCheckedAt: latestCheckedAt,
      responseTimeInMs: latestResponseTimeInMs,
    };
  }

  /*
   * The monitors a request asks about: { monitorIds: [...] }, at most
   * MAX_MONITORS_PER_LIST_TELEMETRY_READ ids, each a UUID. An id sent twice
   * is asked about once.
   */
  public static readRequest(body: unknown): Array<ObjectID> {
    const monitorIds: unknown =
      body && typeof body === "object" && !Array.isArray(body)
        ? (body as JSONObject)["monitorIds"]
        : undefined;

    if (!Array.isArray(monitorIds)) {
      throw new BadDataException(
        "Send the monitors to read as monitorIds, a list of monitor IDs.",
      );
    }

    if (monitorIds.length > MAX_MONITORS_PER_LIST_TELEMETRY_READ) {
      throw new BadDataException(
        `Ask about at most ${MAX_MONITORS_PER_LIST_TELEMETRY_READ} monitors at once.`,
      );
    }

    const seen: Set<string> = new Set<string>();
    const ids: Array<ObjectID> = [];

    for (const monitorId of monitorIds) {
      if (typeof monitorId !== "string" || !ObjectID.isValidUUID(monitorId)) {
        throw new BadDataException("Each monitor ID must be a UUID.");
      }

      const key: string = monitorId.toLowerCase();

      if (seen.has(key)) {
        continue;
      }

      seen.add(key);
      ids.push(new ObjectID(key));
    }

    return ids;
  }

  public static toJSON(
    telemetry: ReadonlyMap<string, MonitorRowTelemetry>,
  ): MonitorListTelemetryJSON {
    const monitors: Array<MonitorListTelemetryEntryJSON> = [];

    for (const [monitorId, value] of telemetry) {
      monitors.push({
        monitorId: monitorId,
        lastCheckedAt: value.lastCheckedAt
          ? value.lastCheckedAt.toISOString()
          : null,
        responseTimeInMs: value.responseTimeInMs,
      });
    }

    return { monitors: monitors };
  }

  /*
   * The route's answer, by monitor id. An answer with no list of monitors is
   * refused, so the list keeps the values it shows rather than blanking
   * them. An entry that cannot be read is skipped, and its monitor shows
   * dashes.
   */
  public static fromJSON(json: unknown): Map<string, MonitorRowTelemetry> {
    const monitors: unknown =
      json && typeof json === "object" && !Array.isArray(json)
        ? (json as JSONObject)["monitors"]
        : undefined;

    if (!Array.isArray(monitors)) {
      throw new BadDataException(
        "The server's answer did not include the monitors' check times.",
      );
    }

    const telemetry: Map<string, MonitorRowTelemetry> = new Map<
      string,
      MonitorRowTelemetry
    >();

    for (const entry of monitors) {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        continue;
      }

      const monitorId: unknown = (entry as JSONObject)["monitorId"];

      if (typeof monitorId !== "string" || !monitorId) {
        continue;
      }

      telemetry.set(monitorId, {
        lastCheckedAt: toValidDate((entry as JSONObject)["lastCheckedAt"]),
        responseTimeInMs: toFiniteResponseTime(
          (entry as JSONObject)["responseTimeInMs"],
        ),
      });
    }

    return telemetry;
  }
}
