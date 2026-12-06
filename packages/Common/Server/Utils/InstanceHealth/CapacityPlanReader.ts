import PostgresAppInstance from "../../Infrastructure/PostgresDatabase";
import MonitorService from "../../Services/MonitorService";
import logger from "../Logger";
import { readCapacityPlanInstall } from "./CapacityPlanInstall";
import { withReadTimeout } from "./InstanceCapacity";
import { readInstanceCapacity } from "./InstanceCapacityReader";
import CapacityPlanUtil, {
  CapacityPlan,
  CapacityPlanTelemetryFacts,
  CapacityPlanWindow,
  getCapacityPlanWindow,
  toCapacityPlanDay,
} from "../../../Types/Capacity/CapacityPlan";
import { DAY_IN_MS } from "../../../Types/Capacity/GrowthForecast";
import { TELEMETRY_STORAGE } from "../../../Types/Capacity/ScaleProfiles";
import Dictionary from "../../../Types/Dictionary";
import {
  InstanceCapacityClickhouseDiskReading,
  InstanceCapacityResult,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import PositiveNumber from "../../../Types/PositiveNumber";

/*
 * THE CAPACITY PLAN, AS GET /api/admin/health/capacity/plan ANSWERS IT
 * (#12915, Types/Capacity/CapacityPlan).
 *
 * What every edition already measures, each part read on its own, so one
 * that cannot be read is Unknown in the plan and the others still count:
 *
 *   - the telemetry of the last 30 complete UTC days, from the usage counts
 *     the daily metering job (or billing) writes to TelemetryUsageBilling:
 *     one row for each project's resource, signal and day, written with the
 *     day's UTC midnight as its createdAt and the days that resource keeps
 *     it. The days read are from the first counted to the last, so a server
 *     younger than the window, or a day the job has not counted yet, does
 *     not count as a day of nothing;
 *   - the capacity checks, as Capacity reads them, with ClickHouse's disks
 *     and what each settles at (#12799);
 *   - the monitors with active monitoring, and the probes;
 *   - how the server was installed (CapacityPlanInstall).
 */

// The day's usage counts, all projects together.
const DAILY_USAGE_SQL: string = `SELECT "createdAt" AS "at", SUM("dataIngestedInGB")::float8 AS "gb"
FROM "TelemetryUsageBilling"
WHERE "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" < $2
GROUP BY "createdAt"`;

/*
 * What stays on disk, in GB days: each resource's GB of each signal, times
 * the days it is now kept (its latest row's) plus the day being written.
 */
const ON_DISK_SQL: string = `SELECT COALESCE(SUM("gb" * ("retention" + 1)), 0)::float8 AS "gbDays"
FROM (
  SELECT SUM("dataIngestedInGB") AS "gb",
    COALESCE((ARRAY_AGG("retainTelemetryDataForDays" ORDER BY "createdAt" DESC))[1], $3) AS "retention"
  FROM "TelemetryUsageBilling"
  WHERE "deletedAt" IS NULL AND "createdAt" >= $1 AND "createdAt" < $2
  GROUP BY "projectId", "productType", "primaryEntityId"
) AS "resources"`;

/*
 * The probes, and those connected. The monitors with active monitoring are
 * counted by the one rule for them, MonitorService.getEnabledMonitorQuery,
 * which leaves archived and paused monitors out.
 */
const PROBE_COUNTS_SQL: string = `SELECT
  (SELECT count(*) FROM "Probe" WHERE "deletedAt" IS NULL)::int AS "probes",
  (SELECT count(*) FROM "Probe" WHERE "deletedAt" IS NULL AND "connectionStatus" = 'connected')::int AS "connectedProbes"`;

const firstRow: (rows: unknown) => Record<string, unknown> | null = (
  rows: unknown,
): Record<string, unknown> | null => {
  return Array.isArray(rows) && rows[0] && typeof rows[0] === "object"
    ? (rows[0] as Record<string, unknown>)
    : null;
};

const toNumber: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  const number: number =
    typeof value === "number" ? value : Number.parseFloat(String(value));

  return Number.isFinite(number) ? number : null;
};

/*
 * Pure: the telemetry facts from the two reads' rows. The days are from the
 * first day counted to the last; the whole window when none was counted.
 */
export function toCapacityPlanTelemetryFacts(data: {
  window: CapacityPlanWindow;
  dailyRows: unknown;
  onDiskRows: unknown;
}): CapacityPlanTelemetryFacts {
  const gbByDay: Map<string, number> = new Map();

  for (const row of Array.isArray(data.dailyRows) ? data.dailyRows : []) {
    const record: Record<string, unknown> = (row || {}) as Record<
      string,
      unknown
    >;
    const at: Date = new Date(record["at"] as string | number | Date);
    const gb: number | null = toNumber(record["gb"]);

    if (
      Number.isNaN(at.getTime()) ||
      gb === null ||
      gb < 0 ||
      at.getTime() < data.window.start.getTime() ||
      at.getTime() >= data.window.end.getTime()
    ) {
      continue;
    }

    const day: string = toCapacityPlanDay(at);

    gbByDay.set(day, (gbByDay.get(day) || 0) + gb);
  }

  const days: Array<string> = Array.from(gbByDay.keys()).sort();
  const lastDay: string = toCapacityPlanDay(
    new Date(data.window.end.getTime() - DAY_IN_MS),
  );
  const startDay: string = days[0] || toCapacityPlanDay(data.window.start);
  const endDay: string = days[days.length - 1] || lastDay;
  const gbDaysOnDisk: number | null = toNumber(
    firstRow(data.onDiskRows)?.["gbDays"],
  );

  return {
    startDay: startDay,
    endDay: endDay,
    days:
      Math.round(
        (Date.parse(`${endDay}T00:00:00Z`) -
          Date.parse(`${startDay}T00:00:00Z`)) /
          DAY_IN_MS,
      ) + 1,
    dailyGb: days.map((day: string): { day: string; gb: number } => {
      return { day: day, gb: gbByDay.get(day) || 0 };
    }),
    gbDaysOnDisk: Math.max(0, gbDaysOnDisk || 0),
  };
}

// The telemetry counted in `window`; null when PostgreSQL is away, or the counts could not be read.
export async function readCapacityPlanTelemetry(
  window: CapacityPlanWindow,
): Promise<CapacityPlanTelemetryFacts | null> {
  const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
    PostgresAppInstance.getDataSource();

  if (!dataSource || !dataSource.isInitialized) {
    return null;
  }

  try {
    const [dailyRows, onDiskRows]: [unknown, unknown] = await withReadTimeout(
      "PostgreSQL",
      (): Promise<[unknown, unknown]> => {
        return Promise.all([
          dataSource.query(DAILY_USAGE_SQL, [window.start, window.end]),
          dataSource.query(ON_DISK_SQL, [
            window.start,
            window.end,
            TELEMETRY_STORAGE.retentionDays,
          ]),
        ]);
      },
    );

    return toCapacityPlanTelemetryFacts({
      window: window,
      dailyRows: dailyRows,
      onDiskRows: onDiskRows,
    });
  } catch (err) {
    logger.warn(
      "CapacityPlan: could not read the telemetry usage counts; the plan names no profile.",
    );
    logger.warn(err);
    return null;
  }
}

// The monitors with active monitoring, and the probes; null when they could not be counted.
export async function readCapacityPlanCounts(): Promise<{
  monitors: number;
  probes: { total: number; connected: number };
} | null> {
  const dataSource: ReturnType<typeof PostgresAppInstance.getDataSource> =
    PostgresAppInstance.getDataSource();

  if (!dataSource || !dataSource.isInitialized) {
    return null;
  }

  try {
    const [monitorCount, probeRows]: [PositiveNumber, unknown] =
      await Promise.all([
        withReadTimeout("PostgreSQL", (): Promise<PositiveNumber> => {
          return MonitorService.countBy({
            query: MonitorService.getEnabledMonitorQuery(),
            props: { isRoot: true },
          });
        }),
        withReadTimeout("PostgreSQL", (): Promise<unknown> => {
          return dataSource.query(PROBE_COUNTS_SQL);
        }),
      ]);
    const row: Record<string, unknown> | null = firstRow(probeRows);
    const monitors: number | null = toNumber(monitorCount.toNumber());
    const total: number | null = toNumber(row?.["probes"]);
    const connected: number | null = toNumber(row?.["connectedProbes"]);

    if (monitors === null || total === null || connected === null) {
      return null;
    }

    return {
      monitors: monitors,
      probes: { total: total, connected: connected },
    };
  } catch (err) {
    logger.warn("CapacityPlan: could not count the monitors and probes.");
    logger.warn(err);
    return null;
  }
}

// The plan, from what this server measures now.
export async function getCapacityPlan(options?: {
  now?: Date | undefined;
  env?: Dictionary<string | undefined> | undefined;
}): Promise<CapacityPlan> {
  const now: Date = options?.now || new Date();
  const window: CapacityPlanWindow = getCapacityPlanWindow(now);
  const [telemetry, counts, capacity]: [
    CapacityPlanTelemetryFacts | null,
    Awaited<ReturnType<typeof readCapacityPlanCounts>>,
    {
      results: Array<InstanceCapacityResult>;
      clickhouseDisks: Array<InstanceCapacityClickhouseDiskReading> | null;
    } | null,
  ] = await Promise.all([
    readCapacityPlanTelemetry(window),
    readCapacityPlanCounts(),
    readInstanceCapacity({ nowMs: now.getTime(), isLogOptional: true })
      .then(
        (read: {
          results: Array<InstanceCapacityResult>;
          facts: {
            clickhouseDisks?:
              | Array<InstanceCapacityClickhouseDiskReading>
              | null
              | undefined;
          };
        }) => {
          return {
            results: read.results,
            clickhouseDisks: read.facts.clickhouseDisks || null,
          };
        },
      )
      .catch((err: unknown): null => {
        logger.warn(
          "CapacityPlan: could not read the capacity checks; their rows are left out.",
        );
        logger.warn(err);
        return null;
      }),
  ]);

  return CapacityPlanUtil.plan({
    now: now,
    telemetry: telemetry,
    clickhouseDisks: capacity ? capacity.clickhouseDisks : null,
    limits: capacity ? capacity.results : [],
    monitors: counts ? counts.monitors : null,
    probes: counts ? counts.probes : null,
    install: readCapacityPlanInstall(options?.env || process.env),
  });
}
