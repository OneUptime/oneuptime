import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import runMonitorSweep, {
  MONITOR_SWEEP_CONCURRENCY,
  MonitorSweepPageContext,
  shouldDispatchSweepToQueue,
} from "../../Utils/MonitorSweep";
import { forEachWithConcurrency } from "../../Utils/BatchedWork";
import TelemetryQueueService, {
  MonitorSweepEvaluationJobData,
} from "../../../Telemetry/Services/Queue/TelemetryQueueService";
import { CheckOn, FilterType } from "Common/Types/Monitor/CriteriaFilter";
import IncomingMonitorRequest from "Common/Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_THIRTY_SECONDS } from "Common/Utils/CronTime";
import MonitorService from "Common/Server/Services/MonitorService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import {
  isNonActionableIngestError,
  logMonitorEvaluationError,
} from "Common/Server/Utils/Monitor/NonActionableIngestError";
import IncomingRequestKnownKeyStore from "Common/Server/Utils/Monitor/IncomingRequestKnownKeyStore";
import IncomingRequestReceivedAtStore from "Common/Server/Utils/Monitor/IncomingRequestReceivedAtStore";
import MonitorHeartbeatState, {
  HeartbeatKind,
  HeartbeatWrite,
} from "Common/Server/Utils/Monitor/MonitorHeartbeatState";
import ReceivingCoverage, {
  TELEMETRY_EVALUATION_MAX_DEFERRAL_MS,
} from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ProjectService from "Common/Server/Services/ProjectService";
import OneUptimeDate from "Common/Types/Date";

RunCron(
  "IncomingRequestMonitor:CheckHeartbeat",
  { schedule: EVERY_THIRTY_SECONDS, runOnStartup: false },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    logger.debug(
      "Checking IncomingRequestMonitor:CheckHeartbeat at " +
        OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          OneUptimeDate.getCurrentDate(),
        ),
    );

    await runMonitorSweep({
      jobName: "IncomingRequestMonitor:CheckHeartbeat",
      report: report,
      /*
       * Every enabled incoming request monitor of an active project, once:
       * the sweep's ID cursor visits each monitor once. Monitors used to be
       * stamped as they were visited, and queried by that stamp so none was
       * visited twice; the stamp is now written only every few minutes
       * (MonitorHeartbeatState.CHECK_STAMP_WRITE_EVERY_SECONDS), so it no
       * longer says who was visited.
       */
      queries: [
        {
          ...MonitorService.getEnabledMonitorQuery(),
          monitorType: MonitorType.IncomingRequest,
          project: { ...ProjectService.getActiveProjectStatusQuery() },
        },
      ],
      select: {
        _id: true,
        monitorSteps: true,
        /*
         * The latest request as it came, which this job judges again, and
         * not the copy people read beside it, which is cut. Every server
         * since 14.0.106 writes the two in one statement
         * (LatestIncomingRequest.toColumns), and 16 is upgraded to from 15
         * only, so no server that writes the copy alone runs beside this
         * one any more. One JSON column, read for every monitor every 30
         * seconds (#8906).
         */
        incomingMonitorRequestAsReceived: true,
        // Keys this monitor's arrivals in IncomingRequestReceivedAtStore.
        incomingRequestSecretKey: true,
        createdAt: true,
        projectId: true,
        // What its last evaluation found (MonitorHeartbeatState).
        currentMonitorStatusId: true,
      },
      onPage: checkHeartbeatPage,
    });
  },
);

const checkHeartbeatPage: (
  monitors: Array<Monitor>,
  context: MonitorSweepPageContext,
) => Promise<void> = async (
  monitors: Array<Monitor>,
  context: MonitorSweepPageContext,
): Promise<void> => {
  if (monitors.length > 0 && context.isAcquired()) {
    /*
     * Keep every enabled Incoming Request monitor's URL key registered as
     * known at the ingest edge in one pipelined Redis round trip — including
     * monitors with no Incoming Request time-window criteria (which are
     * skipped below and never enter IncomingRequestReceivedAtStore).
     */
    await IncomingRequestKnownKeyStore.rememberBatch(
      monitors.map((monitor: Monitor): ObjectID | undefined => {
        return monitor.incomingRequestSecretKey;
      }),
    );
  }

  const monitorsWithSteps: Array<Monitor> = monitors.filter(
    (monitor: Monitor): boolean => {
      if (!monitor.monitorSteps || !monitor.id) {
        logger.debug("Monitor has no steps. Skipping...");
        return false;
      }
      return true;
    },
  );

  if (monitorsWithSteps.length === 0 || !context.isAcquired()) {
    return;
  }

  /*
   * "Monitor Status Check At", as the Dashboard shows it: written at most
   * every few minutes (MonitorHeartbeatState.CHECK_STAMP_WRITE_EVERY_SECONDS),
   * single statement without hooks, with a pipelined write-fence check across
   * the whole page (1 Redis MGET instead of N GETs, #11746).
   */
  const writesDue: Set<string> = await MonitorHeartbeatState.getWritesDueBatch({
    monitorIds: monitorsWithSteps.map((monitor: Monitor): ObjectID => {
      return monitor.id!;
    }),
    write: HeartbeatWrite.IncomingRequestCheck,
  });

  const failedStampMonitorIds: Set<string> = new Set<string>();
  const stampedMonitorIds: Array<ObjectID> = [];
  const monitorsToStamp: Array<Monitor> = monitorsWithSteps.filter(
    (monitor: Monitor): boolean => {
      return writesDue.has(monitor.id!.toString().toLowerCase());
    },
  );

  if (monitorsToStamp.length > 0 && context.isAcquired()) {
    await forEachWithConcurrency<Monitor>({
      items: monitorsToStamp,
      concurrency: MONITOR_SWEEP_CONCURRENCY,
      shouldStop: (): boolean => {
        return !context.isAcquired();
      },
      /*
       * A monitor whose stamp could not be written is not evaluated this
       * sweep, and fails the run (#13052).
       */
      report: context.report,
      what: "status check time writes",
      isExpected: isNonActionableIngestError,
      work: async (monitor: Monitor): Promise<void> => {
        await MonitorService.updateColumnsByIdWithoutHooks({
          id: monitor.id!,
          data: {
            incomingRequestMonitorHeartbeatCheckedAt:
              OneUptimeDate.getCurrentDate(),
          },
        });
        stampedMonitorIds.push(monitor.id!);
      },
      onError: (monitor: Monitor, error: unknown): void => {
        failedStampMonitorIds.add(monitor.id!.toString().toLowerCase());
        logMonitorEvaluationError({
          error: error,
          message: `Error while processing incoming request monitor: ${monitor.id?.toString()}`,
          attributes: { projectId: monitor.projectId?.toString() },
        });
      },
    });

    if (stampedMonitorIds.length > 0) {
      await MonitorHeartbeatState.markWrittenBatch({
        monitorIds: stampedMonitorIds,
        write: HeartbeatWrite.IncomingRequestCheck,
        everySeconds: MonitorHeartbeatState.CHECK_STAMP_WRITE_EVERY_SECONDS,
      });
    }
  }

  if (!context.isAcquired()) {
    return;
  }

  const eligibleMonitors: Array<Monitor> = monitorsWithSteps.filter(
    (monitor: Monitor): boolean => {
      if (failedStampMonitorIds.has(monitor.id!.toString().toLowerCase())) {
        return false;
      }

      const processRequest: boolean = shouldProcessRequest(monitor);
      logger.debug(
        `Monitor: ${monitor.id} should process request: ${processRequest}`,
      );
      return processRequest;
    },
  );

  if (eligibleMonitors.length === 0) {
    return;
  }

  /*
   * Judge the latest ARRIVAL from IncomingRequestReceivedAtStore, read after
   * the bookkeeping stamp write above (which can wait on a busy database).
   * Pipelined across the page (1 Redis pipeline instead of N EVAL round trips,
   * #11746), falling back to per-monitor `track` when mocked without
   * `trackBatch` in unit tests.
   */
  const trackInputs: Array<{
    secretKey: ObjectID | undefined;
    receivedAt: Date;
  }> = eligibleMonitors.map((monitor: Monitor) => {
    const latestRequest: IncomingMonitorRequest | undefined =
      monitor.incomingMonitorRequestAsReceived || undefined;
    return {
      secretKey: monitor.incomingRequestSecretKey,
      receivedAt:
        latestRequest?.incomingRequestReceivedAt || monitor.createdAt!,
    };
  });

  const latestReceivedAts: Array<Date> =
    typeof IncomingRequestReceivedAtStore.trackBatch === "function"
      ? await IncomingRequestReceivedAtStore.trackBatch(trackInputs)
      : await Promise.all(
          trackInputs.map(
            (input: {
              secretKey: ObjectID | undefined;
              receivedAt: Date;
            }): Promise<Date> => {
              return IncomingRequestReceivedAtStore.track(input);
            },
          ),
        );

  const checkedAt: Date = OneUptimeDate.getCurrentDate();

  /*
   * Read after the arrivals: a store emptied before they were read is found
   * empty here too (isWithinArrivalStoreGrace).
   */
  const keepingSince: Date | null =
    await IncomingRequestReceivedAtStore.getKeepingSince(checkedAt);

  const candidates: Array<{
    monitor: Monitor;
    request: IncomingMonitorRequest;
  }> = eligibleMonitors.map((monitor: Monitor, index: number) => {
    const latestRequest: IncomingMonitorRequest | undefined =
      monitor.incomingMonitorRequestAsReceived || undefined;
    const latestReceivedAt: Date = latestReceivedAts[index]!;

    const incomingRequest: IncomingMonitorRequest = {
      ...(latestRequest || {}),
      incomingRequestReceivedAt:
        IncomingRequestReceivedAtStore.getReceivedAtAsOf(
          latestReceivedAt,
          checkedAt,
        ),
      onlyCheckForIncomingRequestReceivedAt: true,
      monitorId: monitor.id!,
      projectId: monitor.projectId!,
      checkedAt: checkedAt,
    };

    return {
      monitor: monitor,
      request: incomingRequest,
    };
  });

  /*
   * Evaluated only once a heartbeat window can have turned
   * (MonitorHeartbeatState.canSkipEvaluationBatch): pipelined skip check
   * across the page (1 Redis MGET instead of N GETs, #11746).
   */
  const skippableIds: Set<string> =
    await MonitorHeartbeatState.canSkipEvaluationBatch({
      kind: HeartbeatKind.IncomingRequest,
      evaluations: candidates.map(
        (candidate: { monitor: Monitor; request: IncomingMonitorRequest }) => {
          return {
            kind: HeartbeatKind.IncomingRequest,
            monitorId: candidate.monitor.id!,
            receivedAt: candidate.request.incomingRequestReceivedAt,
            monitorSteps: candidate.monitor.monitorSteps,
            monitorStatusId: candidate.monitor.currentMonitorStatusId,
            now: checkedAt,
          };
        },
      ),
    });

  const silenceCutoffByMinutes: Map<number, Date> = new Map();
  const getSilenceCutoff: (silenceInMinutes: number) => Promise<Date> = async (
    silenceInMinutes: number,
  ): Promise<Date> => {
    const cached: Date | undefined =
      silenceCutoffByMinutes.get(silenceInMinutes);

    if (cached) {
      return cached;
    }

    const cutoff: Date = await ReceivingCoverage.getSilenceCutoff({
      silenceInMinutes: silenceInMinutes,
      now: checkedAt,
    });
    silenceCutoffByMinutes.set(silenceInMinutes, cutoff);
    return cutoff;
  };

  const dueCandidates: Array<{
    monitor: Monitor;
    request: IncomingMonitorRequest;
  }> = [];

  for (const candidate of candidates) {
    if (skippableIds.has(candidate.monitor.id!.toString().toLowerCase())) {
      logger.debug(
        `Incoming request monitor ${candidate.monitor.id?.toString()}: its latest request was evaluated and no heartbeat window has passed since. Skipping.`,
      );
      continue;
    }

    if (
      isWithinArrivalStoreGrace({
        monitorSteps: candidate.monitor.monitorSteps,
        receivedAt: candidate.request.incomingRequestReceivedAt,
        checkedAt: checkedAt,
        keepingSince: keepingSince,
      })
    ) {
      logger.debug(
        `Incoming request monitor ${candidate.monitor.id?.toString()}: the arrival store has kept arrivals for less than its heartbeat window, and none from it. Skipping.`,
      );
      continue;
    }

    if (
      await isWithinReceivingOutageGrace({
        monitorSteps: candidate.monitor.monitorSteps,
        receivedAt: candidate.request.incomingRequestReceivedAt,
        checkedAt: checkedAt,
        getSilenceCutoff: getSilenceCutoff,
      })
    ) {
      logger.debug(
        `Incoming request monitor ${candidate.monitor.id?.toString()}: within OneUptime receiving-outage grace window. Skipping.`,
      );
      continue;
    }

    dueCandidates.push(candidate);
  }

  if (dueCandidates.length === 0 || !context.isAcquired()) {
    return;
  }

  if (shouldDispatchSweepToQueue()) {
    try {
      const bulkJobs: Array<MonitorSweepEvaluationJobData> = dueCandidates.map(
        (candidate: {
          monitor: Monitor;
          request: IncomingMonitorRequest;
        }): MonitorSweepEvaluationJobData => {
          return {
            kind: "incoming-request",
            monitorId: candidate.monitor.id!.toString(),
            projectId: candidate.monitor.projectId!.toString(),
            payload: candidate.request as unknown as JSONObject,
          };
        },
      );
      await TelemetryQueueService.addMonitorSweepEvaluationJobsBulk(bulkJobs);
      return;
    } catch (error) {
      logger.error(
        `IncomingRequestMonitor:CheckHeartbeat failed to bulk-enqueue ${dueCandidates.length} monitor evaluations; falling back to inline evaluation.`,
      );
      logger.error(error);
    }
  }

  await forEachWithConcurrency<{
    monitor: Monitor;
    request: IncomingMonitorRequest;
  }>({
    items: dueCandidates,
    concurrency: MONITOR_SWEEP_CONCURRENCY,
    shouldStop: (): boolean => {
      return !context.isAcquired();
    },
    /*
     * A monitor whose evaluation failed fails the run, once the others were
     * evaluated (#13052); one refused because it stopped being monitored
     * mid-check does not.
     */
    report: context.report,
    what: "monitors",
    isExpected: isNonActionableIngestError,
    work: async (candidate: {
      monitor: Monitor;
      request: IncomingMonitorRequest;
    }): Promise<void> => {
      logger.debug(
        `Processing incoming request monitor: ${candidate.monitor.id?.toString()}`,
      );
      await MonitorResourceUtil.monitorResource(candidate.request);
      logger.debug(
        `Processed incoming request monitor: ${candidate.monitor.id?.toString()}`,
      );
    },
    onError: (
      candidate: { monitor: Monitor; request: IncomingMonitorRequest },
      error: unknown,
    ): void => {
      logMonitorEvaluationError({
        error: error,
        message: `Error while processing incoming request monitor: ${candidate.monitor.id?.toString()}`,
        attributes: { projectId: candidate.monitor.projectId?.toString() },
      });
    },
  });
};

const DEFAULT_HEARTBEAT_GRACE_WINDOW_MINUTES: number = 1;

function getShortestHeartbeatWindowMinutes(
  monitorSteps: MonitorSteps | undefined,
): number {
  let shortest: number | null = null;

  for (const step of monitorSteps?.data?.monitorStepsInstanceArray || []) {
    for (const criteria of step.data?.monitorCriteria?.data
      ?.monitorCriteriaInstanceArray || []) {
      for (const filter of criteria.data?.filters || []) {
        if (
          filter.checkOn !== CheckOn.IncomingRequest ||
          (filter.filterType !== FilterType.NotRecievedInMinutes &&
            filter.filterType !== FilterType.RecievedInMinutes)
        ) {
          continue;
        }

        const raw: number | string | undefined = filter.value;

        const numericValue: number =
          typeof raw === "string"
            ? parseInt(raw, 10)
            : typeof raw === "number"
              ? raw
              : Number.NaN;

        if (Number.isFinite(numericValue) && numericValue > 0) {
          shortest =
            shortest === null ? numericValue : Math.min(shortest, numericValue);
        }
      }
    }
  }

  return shortest ?? DEFAULT_HEARTBEAT_GRACE_WINDOW_MINUTES;
}

/*
 * Whether the arrival store has not kept arrivals long enough to say this
 * monitor fell silent (IncomingRequestReceivedAtStore.getKeepingSince).
 *
 * Right after the store comes back empty, a monitor's latest arrival is the
 * time Postgres kept, which trails the arrivals by however far behind the
 * queue was. On 2026-11-27 the queue's Valkey, where the store lives too,
 * restarted empty while heartbeats were eleven minutes behind, and the next
 * sweep set twelve monitors with live senders Offline against their
 * ten-minute window. The queue's loss watch (TelemetryQueueLossWatch)
 * records such a loss as time OneUptime was not receiving, but only at an
 * ingress process's next receiving heartbeat, up to 30 seconds later, and
 * through a batched write: a sweep in between judged the stale time.
 *
 * So a monitor the store has heard nothing from since it started keeping
 * arrivals is judged once the store has kept them for the monitor's whole
 * heartbeat window, and never more than TELEMETRY_EVALUATION_MAX_DEFERRAL_MS
 * (15 minutes) after it started: as long as a telemetry check waits after
 * time OneUptime was not receiving. By then the loss watch has long recorded
 * what the queue lost, so the lost time no longer counts toward a longer
 * window (ReceivingSilence), and a day-long window is not left unjudged for
 * a day after a restart, or after the release that brings this in. A sender
 * that is up is heard from well before then, and one that stopped is judged
 * as before, at most that late. With the store keeping arrivals for longer,
 * or unable to say, this never skips.
 */
function isWithinArrivalStoreGrace(data: {
  monitorSteps: MonitorSteps | undefined;
  receivedAt: Date | undefined;
  checkedAt: Date;
  keepingSince: Date | null | undefined;
}): boolean {
  if (!(data.keepingSince instanceof Date)) {
    return false;
  }

  // Not a Date - a stored value track() could not parse: judged as before.
  if (!(data.receivedAt instanceof Date)) {
    return false;
  }

  // The store has kept an arrival from this monitor since it started.
  if (data.receivedAt.getTime() >= data.keepingSince.getTime()) {
    return false;
  }

  const graceInMs: number = Math.min(
    getShortestHeartbeatWindowMinutes(data.monitorSteps) * 60_000,
    TELEMETRY_EVALUATION_MAX_DEFERRAL_MS,
  );

  return data.checkedAt.getTime() - data.keepingSince.getTime() < graceInMs;
}

/*
 * Outage grace backed by ReceivingCoverage.getSilenceCutoff (#12027): when
 * OneUptime had a receiving gap (upgrade, restart, or BullMQ ingest lag),
 * getSilenceCutoff walks back past that gap. Any heartbeat monitor whose last
 * arrival is newer than that receiving-time cutoff has not actually gone
 * silent for its heartbeat window in receiving time, so the sweep skips
 * dispatching/evaluating it instead of mass-firing false Offline incidents.
 * When OneUptime was receiving continuously (no gap), this never skips.
 */
async function isWithinReceivingOutageGrace(data: {
  monitorSteps: MonitorSteps | undefined;
  receivedAt: Date | undefined;
  checkedAt: Date;
  getSilenceCutoff: (silenceInMinutes: number) => Promise<Date>;
}): Promise<boolean> {
  if (!data.receivedAt) {
    return false;
  }

  const windowMinutes: number = getShortestHeartbeatWindowMinutes(
    data.monitorSteps,
  );
  const cutoff: Date = await data.getSilenceCutoff(windowMinutes);

  const wallCutoffMs: number =
    data.checkedAt.getTime() - windowMinutes * 60_000;

  // No receiving gap in this window: evaluate strictly as normal.
  if (cutoff.getTime() >= wallCutoffMs) {
    return false;
  }

  return data.receivedAt.getTime() > cutoff.getTime();
}

type ShouldProcessRequestFunction = (monitor: Monitor) => boolean;

const shouldProcessRequest: ShouldProcessRequestFunction = (
  monitor: Monitor,
): boolean => {
  /*
   * check if any criteria has request time step. If yes, then process the request. If no then skip the request.
   * We dont want Incoming Request Monitor to process the request if there is no criteria that checks for incoming request.
   * Those monitors criteria should be checked if the request is receievd from the API and not through the worker.
   */

  let shouldWeProcessRequest: boolean = false;

  for (const steps of monitor.monitorSteps?.data?.monitorStepsInstanceArray ||
    []) {
    if (steps.data?.monitorCriteria.data?.monitorCriteriaInstanceArray) {
      for (const criteria of steps.data?.monitorCriteria.data
        ?.monitorCriteriaInstanceArray || []) {
        for (const filters of criteria.data?.filters || []) {
          if (filters.checkOn === CheckOn.IncomingRequest) {
            shouldWeProcessRequest = true;
            break;
          }
        }

        if (shouldWeProcessRequest) {
          break;
        }
      }
    }

    if (shouldWeProcessRequest) {
      break;
    }
  }

  return shouldWeProcessRequest;
};
