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
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import { CheckOn } from "Common/Types/Monitor/CriteriaFilter";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ServerMonitorResponse from "Common/Types/Monitor/ServerMonitor/ServerMonitorResponse";
import ObjectID from "Common/Types/ObjectID";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import MonitorService from "Common/Server/Services/MonitorService";
import QueryHelper from "Common/Server/Types/Database/QueryHelper";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import MonitorHeartbeatState from "Common/Server/Utils/Monitor/MonitorHeartbeatState";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import {
  isNonActionableIngestError,
  logMonitorEvaluationError,
} from "Common/Server/Utils/Monitor/NonActionableIngestError";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import ProjectService from "Common/Server/Services/ProjectService";

const SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES: number = 3;

RunCron(
  "ServerMonitor:CheckOnlineStatus",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    try {
      /*
       * Three minutes of silence while OneUptime was receiving (#12027):
       * during upgrades, restarts, or BullMQ ingest lag, agents could not
       * report and must not be mass-swept or falsely flipped Offline. With
       * no receiving gap this equals exactly three minutes ago.
       */
      const staleCutoff: Date = await ReceivingCoverage.getSilenceCutoff({
        silenceInMinutes: SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES,
        now: OneUptimeDate.getCurrentDate(),
      });

      await runMonitorSweep({
        jobName: "ServerMonitor:CheckOnlineStatus",
        report: report,
        queries: [
          {
            monitorType: MonitorType.Server,
            serverMonitorRequestReceivedAt:
              QueryHelper.lessThanEqualToOrNull(staleCutoff),
            ...MonitorService.getEnabledMonitorQuery(),
            project: {
              ...ProjectService.getActiveProjectStatusQuery(),
            },
          },
        ],
        /*
         * Fetch every field needed to construct ServerMonitorResponse on the
         * sweep page itself — eliminating the per-monitor Postgres `findOneBy`
         * triple-fetch (#11746). Freshness since the sweep is verified via one
         * pipelined Redis `MonitorHeartbeatState.getLatestArrivals` MGET per
         * page instead of N point SELECTs.
         */
        select: {
          _id: true,
          projectId: true,
          monitorSteps: true,
          serverMonitorRequestReceivedAt: true,
          createdAt: true,
          serverMonitorResponse: true,
        },
        onPage: async (
          monitors: Array<Monitor>,
          context: MonitorSweepPageContext,
        ): Promise<void> => {
          const candidates: Array<Monitor> = monitors.filter(
            (monitor: Monitor): boolean => {
              if (!monitor.id || !monitor.monitorSteps) {
                return false;
              }
              return shouldProcessRequest(monitor);
            },
          );

          if (candidates.length === 0 || !context.isAcquired()) {
            return;
          }

          /*
           * One pipelined Redis MGET for the entire page: skips monitors whose
           * agent reported a fresher heartbeat within the last 3 minutes
           * (whose Postgres write may still be fenced by MonitorHeartbeatState).
           */
          const latestArrivals: Map<string, Date> =
            await MonitorHeartbeatState.getLatestArrivals({
              kind: "server-report",
              monitorIds: candidates.map((monitor: Monitor): ObjectID => {
                return monitor.id!;
              }),
            });

          const cutoffMs: number = staleCutoff.getTime();
          const now: Date = OneUptimeDate.getCurrentDate();
          const duePayloads: Array<{
            monitor: Monitor;
            response: ServerMonitorResponse;
          }> = [];

          for (const monitor of candidates) {
            const monitorIdStr: string = monitor.id!.toString().toLowerCase();
            const liveArrival: Date | undefined =
              latestArrivals.get(monitorIdStr);

            if (liveArrival && liveArrival.getTime() > cutoffMs) {
              // Server monitor received a fresher report in Redis since cutoff.
              continue;
            }

            if (!monitor.projectId) {
              logger.error(
                `Server monitor ${monitor.id} does not have a projectId. Skipping.`,
              );
              continue;
            }

            const serverMonitorResponse: ServerMonitorResponse = {
              monitorId: monitor.id!,
              onlyCheckRequestReceivedAt: true,
              projectId: monitor.projectId,
              requestReceivedAt:
                liveArrival ||
                monitor.serverMonitorRequestReceivedAt ||
                monitor.serverMonitorResponse?.requestReceivedAt ||
                monitor.createdAt!,
              hostname: monitor.serverMonitorResponse?.hostname || "",
              timeNow: now,
            };

            duePayloads.push({
              monitor: monitor,
              response: serverMonitorResponse,
            });
          }

          if (duePayloads.length === 0 || !context.isAcquired()) {
            return;
          }

          if (shouldDispatchSweepToQueue()) {
            try {
              const bulkJobs: Array<MonitorSweepEvaluationJobData> =
                duePayloads.map(
                  (entry: {
                    monitor: Monitor;
                    response: ServerMonitorResponse;
                  }): MonitorSweepEvaluationJobData => {
                    return {
                      kind: "server-monitor",
                      monitorId: entry.monitor.id!.toString(),
                      projectId: entry.monitor.projectId!.toString(),
                      payload: entry.response as unknown as JSONObject,
                    };
                  },
                );
              await TelemetryQueueService.addMonitorSweepEvaluationJobsBulk(
                bulkJobs,
              );
              return;
            } catch (error) {
              logger.error(
                `ServerMonitor:CheckOnlineStatus failed to bulk-enqueue ${duePayloads.length} monitor evaluations; falling back to inline evaluation.`,
              );
              logger.error(error);
            }
          }

          await forEachWithConcurrency<{
            monitor: Monitor;
            response: ServerMonitorResponse;
          }>({
            items: duePayloads,
            concurrency: MONITOR_SWEEP_CONCURRENCY,
            shouldStop: (): boolean => {
              return !context.isAcquired();
            },
            /*
             * A monitor whose evaluation failed fails the run, once the
             * others were evaluated (#13052); one refused because it
             * stopped being monitored mid-check does not.
             */
            report: context.report,
            what: "monitors",
            isExpected: isNonActionableIngestError,
            work: async (entry: {
              monitor: Monitor;
              response: ServerMonitorResponse;
            }): Promise<void> => {
              await MonitorResourceUtil.monitorResource(entry.response);
            },
            onError: (
              entry: {
                monitor: Monitor;
                response: ServerMonitorResponse;
              },
              error: unknown,
            ): void => {
              /*
               * A monitor paused, archived or disabled since the sweep read
               * it is refused, as expected: logged at debug, and the sweep
               * goes on (logMonitorEvaluationError, issue #8069).
               */
              logMonitorEvaluationError({
                error: error,
                message: `Error in ServerMonitor:CheckOnlineStatus for monitorId: ${entry.monitor.id}`,
              });
            },
          });
        },
      });
    } catch (error) {
      logger.error("Error in ServerMonitor:CheckOnlineStatus");
      throw error;
    }
  },
);

type ShouldProcessRequestFunction = (monitor: Monitor) => boolean;

const shouldProcessRequest: ShouldProcessRequestFunction = (
  monitor: Monitor,
): boolean => {
  // check if any criteria has Is Online step. If yes, then process the request. If no then skip the request.

  let shouldWeProcessRequest: boolean = false;

  for (const steps of monitor.monitorSteps?.data?.monitorStepsInstanceArray ||
    []) {
    if (steps.data?.monitorCriteria.data?.monitorCriteriaInstanceArray) {
      for (const criteria of steps.data?.monitorCriteria.data
        ?.monitorCriteriaInstanceArray || []) {
        for (const filters of criteria.data?.filters || []) {
          if (filters.checkOn === CheckOn.IsOnline) {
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
