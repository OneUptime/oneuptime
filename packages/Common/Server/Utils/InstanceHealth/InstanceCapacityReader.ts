import InstanceHealthLog, {
  InstanceHealthLogEventType,
  InstanceHealthLogStatus,
} from "../../../Models/DatabaseModels/InstanceHealthLog";
import InstanceHealthLogService from "../../Services/InstanceHealthLogService";
import logger from "../Logger";
import { readInstanceCapacityFacts } from "./InstanceCapacity";
import {
  readInstanceCapacityTrendsOrNone,
  withInstanceCapacityOutlook,
} from "./InstanceCapacitySamples";
import SortOrder from "../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../Types/Date";
import InstanceCapacityUtil, {
  INSTANCE_CAPACITY_CHECKS,
  InstanceCapacityAnswer,
  InstanceCapacityCheck,
  InstanceCapacityFacts,
  InstanceCapacityNearLimitBefore,
  InstanceCapacityResult,
} from "../../../Types/InstanceCapacity/InstanceCapacity";
import { InstanceCapacityTrendPoint } from "../../../Types/InstanceCapacity/InstanceCapacityForecast";

/*
 * WHAT THIS SERVER IS ABOUT TO RUN OUT OF, AS THE CAPACITY PAGE AND ITS
 * EMAILS BOTH READ IT.
 *
 * The page's route (GET /api/admin/health/capacity, App/API/AdminHealth.ts)
 * and the job that emails the master admins (Workers' EvaluateInstanceCapacity)
 * judge the same facts by the same log rows, so both read them here. The
 * emails' words stay with the job (InstanceCapacityNotification): the API
 * is loaded by every role, and a role that runs no workers loads none of
 * their jobs (Tests/Ops/AppRoleModuleGraph).
 */

// Each check's instance health log stream.
export const INSTANCE_CAPACITY_EVENT_TYPES: Readonly<
  Record<InstanceCapacityCheck, InstanceHealthLogEventType>
> = {
  [InstanceCapacityCheck.ValkeyMemory]:
    InstanceHealthLogEventType.ValkeyCapacityNotification,
  [InstanceCapacityCheck.QueueBacklog]:
    InstanceHealthLogEventType.QueueBacklogNotification,
  [InstanceCapacityCheck.PostgresConnections]:
    InstanceHealthLogEventType.PostgresConnectionCapacityNotification,
  // A stream of its own (#12766): the Enterprise storage check keeps its own.
  [InstanceCapacityCheck.PostgresDisk]:
    InstanceHealthLogEventType.PostgresDiskCapacityNotification,
  /*
   * The stream the ClickHouse page's own notification kept (#12783): a
   * notification it left open is this check's, so nobody is emailed twice
   * for one disk.
   */
  [InstanceCapacityCheck.ClickhouseDisk]:
    InstanceHealthLogEventType.ClickHouseCapacityNotification,
  [InstanceCapacityCheck.ProbeBacklog]:
    InstanceHealthLogEventType.ProbeBacklogNotification,
};

// Each check's latest log row, or null where it has none.
export type InstanceCapacityLatestLogs = Record<
  InstanceCapacityCheck,
  InstanceHealthLog | null
>;

/*
 * Whether a stream's notification is open: told, or being told - its email
 * pending or waiting out a failed delivery's cooldown. The check was near
 * its limit when it was last evaluated.
 */
export function isCapacityNotificationOpen(
  log: InstanceHealthLog | null,
): boolean {
  return (
    log?.status === InstanceHealthLogStatus.NotificationActive ||
    log?.status === InstanceHealthLogStatus.Running ||
    log?.status === InstanceHealthLogStatus.Failed
  );
}

export function getNearLimitBefore(
  logs: InstanceCapacityLatestLogs,
): InstanceCapacityNearLimitBefore {
  const before: InstanceCapacityNearLimitBefore = {};

  for (const check of INSTANCE_CAPACITY_CHECKS) {
    before[check] = isCapacityNotificationOpen(logs[check]);
  }

  return before;
}

// A stream's latest log row, or null where it has none.
export async function getLatestInstanceHealthLog(
  eventType: InstanceHealthLogEventType,
): Promise<InstanceHealthLog | null> {
  return await InstanceHealthLogService.findOneBy({
    query: {
      eventType,
    },
    select: {
      _id: true,
      eventType: true,
      status: true,
      message: true,
      createdAt: true,
      completedAt: true,
      nextCheckAt: true,
      capacityBeforePercent: true,
      capacityAfterPercent: true,
      thresholdPercent: true,
      metadata: true,
    },
    sort: {
      createdAt: SortOrder.Descending,
    },
    props: {
      isRoot: true,
    },
  });
}

export async function readLatestCapacityLogs(): Promise<InstanceCapacityLatestLogs> {
  const logs: Array<InstanceHealthLog | null> = await Promise.all(
    INSTANCE_CAPACITY_CHECKS.map(
      (check: InstanceCapacityCheck): Promise<InstanceHealthLog | null> => {
        return getLatestInstanceHealthLog(INSTANCE_CAPACITY_EVENT_TYPES[check]);
      },
    ),
  );

  const latest: Partial<InstanceCapacityLatestLogs> = {};

  INSTANCE_CAPACITY_CHECKS.forEach(
    (check: InstanceCapacityCheck, index: number): void => {
      latest[check] = logs[index] || null;
    },
  );

  return latest as InstanceCapacityLatestLogs;
}

// No check has a log row: what a page reads while the log cannot be read.
const NO_LATEST_LOGS: InstanceCapacityLatestLogs = {
  [InstanceCapacityCheck.ValkeyMemory]: null,
  [InstanceCapacityCheck.QueueBacklog]: null,
  [InstanceCapacityCheck.PostgresConnections]: null,
  [InstanceCapacityCheck.PostgresDisk]: null,
  [InstanceCapacityCheck.ClickhouseDisk]: null,
  [InstanceCapacityCheck.ProbeBacklog]: null,
};

function getErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/*
 * Each check's outcome now, with the latest log rows it was judged by.
 *
 * The job must know which notifications are open before it acts on them,
 * so a log it cannot read fails the whole evaluation: guessed as closed,
 * every open notification would be emailed again. A page only reads, so
 * it takes the facts without the log (`isLogOptional`): the hysteresis of a
 * value between its two lines is all it loses.
 */
export async function readInstanceCapacity(options?: {
  nowMs?: number | undefined;
  isLogOptional?: boolean | undefined;
}): Promise<{
  results: Array<InstanceCapacityResult>;
  latestLogs: InstanceCapacityLatestLogs;
  // What was read, settings too: the job reads ClickHouse's switch from it.
  facts: InstanceCapacityFacts;
}> {
  const nowMs: number = options?.nowMs ?? Date.now();
  const [facts, latestLogs]: [
    InstanceCapacityFacts,
    InstanceCapacityLatestLogs,
  ] = await Promise.all([
    readInstanceCapacityFacts(nowMs),
    options?.isLogOptional
      ? readLatestCapacityLogs().catch(
          (error: unknown): InstanceCapacityLatestLogs => {
            logger.warn(
              `InstanceCapacity: the instance health log could not be read, so the capacity checks are judged without it: ${getErrorMessage(error)}`,
            );
            return NO_LATEST_LOGS;
          },
        )
      : readLatestCapacityLogs(),
  ]);

  return {
    results: InstanceCapacityUtil.evaluate({
      facts: facts,
      nearLimitBefore: getNearLimitBefore(latestLogs),
    }),
    latestLogs: latestLogs,
    facts: facts,
  };
}

/*
 * The answer of GET /api/admin/health/capacity: each limit with its last
 * 30 days and when it runs out (#12799), from the hourly samples.
 */
export async function getInstanceCapacityAnswer(): Promise<InstanceCapacityAnswer> {
  const nowMs: number = Date.now();
  const [{ results }, trends]: [
    { results: Array<InstanceCapacityResult> },
    Map<string, Array<InstanceCapacityTrendPoint>>,
  ] = await Promise.all([
    readInstanceCapacity({ nowMs: nowMs, isLogOptional: true }),
    readInstanceCapacityTrendsOrNone({ now: new Date(nowMs) }),
  ]);

  return {
    results: results.map(
      (result: InstanceCapacityResult): InstanceCapacityResult => {
        return withInstanceCapacityOutlook({
          result: result,
          trends: trends,
          now: new Date(nowMs),
        });
      },
    ),
    checkedAt: OneUptimeDate.getCurrentDate().toISOString(),
  };
}
