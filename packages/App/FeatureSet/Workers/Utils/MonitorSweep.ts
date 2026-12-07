import Monitor from "Common/Models/DatabaseModels/Monitor";
import Redis from "Common/Server/Infrastructure/Redis";
import Semaphore, {
  SemaphoreMutex,
  SemaphoreLockTimeoutError,
} from "Common/Server/Infrastructure/Semaphore";
import MonitorService from "Common/Server/Services/MonitorService";
import Query from "Common/Server/Types/Database/Query";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import Select from "Common/Server/Types/Database/Select";
import logger from "Common/Server/Utils/Logger";
import { parseBooleanEnvVar } from "Common/Server/Utils/EnvParse";
import { logMonitorEvaluationError } from "Common/Server/Utils/Monitor/NonActionableIngestError";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import ObjectID from "Common/Types/ObjectID";
import RunLockUnavailableError from "./RunLockUnavailableError";

export const MONITOR_SWEEP_BATCH_SIZE: number = 100;
export const MONITOR_SWEEP_CONCURRENCY: number = 10;

/*
 * Whether sweep jobs should fan out due monitor evaluations horizontally via
 * `QueueName.MonitorIngest` (`addBulk`) instead of running them inline on the
 * single sweep pod. Enabled whenever Redis is connected (production) and not
 * explicitly forced inline via `MONITOR_SWEEP_INLINE_ONLY=true`.
 */
export function shouldDispatchSweepToQueue(): boolean {
  return (
    Redis.isConnected() &&
    !parseBooleanEnvVar("MONITOR_SWEEP_INLINE_ONLY", false)
  );
}

/*
 * Bounded per-monitor parallel execution helper shared by `runMonitorSweep`
 * and page-level sweep handlers (e.g. inline fallback when Redis queue
 * dispatch is unavailable).
 */
export async function runPageMonitorsWithConcurrency(data: {
  jobName: string;
  monitors: Array<Monitor>;
  concurrency?: number | undefined;
  isAcquired: () => boolean;
  processMonitor: (monitor: Monitor) => Promise<void>;
}): Promise<void> {
  if (data.monitors.length === 0) {
    return;
  }

  const concurrency: number = Math.max(
    1,
    data.concurrency ?? MONITOR_SWEEP_CONCURRENCY,
  );
  let nextIndex: number = 0;

  await Promise.all(
    Array.from(
      { length: Math.min(concurrency, data.monitors.length) },
      async (): Promise<void> => {
        while (nextIndex < data.monitors.length && data.isAcquired()) {
          const monitor: Monitor = data.monitors[nextIndex++]!;
          /*
           * A monitor paused, archived or disabled since this page
           * was read is refused by MonitorResource, as expected:
           * logged at debug, and the sweep goes on
           * (logMonitorEvaluationError, issue #8069).
           */
          try {
            await data.processMonitor(monitor);
          } catch (error) {
            logMonitorEvaluationError({
              error: error,
              message: `${data.jobName}: error processing monitor ${monitor.id}`,
            });
          }
        }
      },
    ),
  );
}

/*
 * Keep at most one page of monitor JSON and ten evaluations in memory. An
 * immutable ID cursor avoids OFFSET skipping rows when processing changes the
 * query's matching set. The renewing mutex also covers work that outlives the
 * queue timeout: a later tick must not start another copy of the same sweep.
 */
export default async function runMonitorSweep(data: {
  jobName: string;
  queries: Array<Query<Monitor>>;
  select: Select<Monitor>;
  processMonitor?: ((monitor: Monitor) => Promise<void>) | undefined;
  /*
   * Optional page-level handler so sweep jobs can pipeline Redis checks
   * across the whole page (1 MGET / pipeline instead of 3N round trips) and
   * bulk-enqueue due monitors onto QueueName.MonitorIngest (#11746).
   */
  onPage?:
    | ((
        monitors: Array<Monitor>,
        context: { isAcquired: () => boolean },
      ) => Promise<void>)
    | undefined;
  concurrency?: number | undefined;
}): Promise<void> {
  let mutex: SemaphoreMutex;

  try {
    mutex = await Semaphore.lock({
      namespace: "monitor-heartbeat-sweep",
      key: data.jobName,
      lockTimeout: 60_000,
      acquireAttemptsLimit: 1,
    });
  } catch (error) {
    if (error instanceof SemaphoreLockTimeoutError) {
      logger.debug(
        `${data.jobName}: skipping tick because another sweep is running`,
      );
      return;
    }

    /*
     * Valkey could not be asked: this run checked no monitor, and ends as
     * failed rather than as a run that went fine (#13050).
     */
    throw new RunLockUnavailableError({
      jobName: data.jobName,
      lock: "the sweep lock",
      error: error,
    });
  }

  try {
    for (const query of data.queries) {
      let cursor: ObjectID | undefined;

      while (mutex.isAcquired) {
        const monitors: Array<Monitor> = await MonitorService.findBy({
          query: {
            ...query,
            ...(cursor ? { _id: QueryHelper.greaterThan(cursor) } : {}),
          },
          select: { ...data.select, _id: true },
          sort: { _id: SortOrder.Ascending },
          skip: 0,
          limit: MONITOR_SWEEP_BATCH_SIZE,
          props: { isRoot: true },
        });

        if (monitors.length === 0) {
          break;
        }

        const lastId: ObjectID | null = monitors[monitors.length - 1]!.id;
        if (!lastId || (cursor && lastId.toString() <= cursor.toString())) {
          throw new Error(
            `${data.jobName}: monitor page did not advance its ID cursor`,
          );
        }
        cursor = lastId;

        if (data.onPage) {
          await data.onPage(monitors, {
            isAcquired: (): boolean => {
              return mutex.isAcquired;
            },
          });
        } else if (data.processMonitor) {
          await runPageMonitorsWithConcurrency({
            jobName: data.jobName,
            monitors: monitors,
            concurrency: data.concurrency,
            isAcquired: (): boolean => {
              return mutex.isAcquired;
            },
            processMonitor: data.processMonitor,
          });
        }

        if (monitors.length < MONITOR_SWEEP_BATCH_SIZE) {
          break;
        }
      }
    }
  } finally {
    try {
      await Semaphore.release(mutex);
    } catch (error) {
      logger.error(`${data.jobName}: failed to release sweep lock`);
      logger.error(error);
    }
  }
}
