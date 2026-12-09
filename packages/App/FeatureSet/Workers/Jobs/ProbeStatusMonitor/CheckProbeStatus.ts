import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import runMonitorSweep, {
  MonitorSweepPageContext,
  runPageMonitorsWithConcurrency,
  shouldDispatchSweepToQueue,
} from "../../Utils/MonitorSweep";
import TelemetryQueueService, {
  MonitorSweepEvaluationJobData,
} from "../../../Telemetry/Services/Queue/TelemetryQueueService";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import MonitorService from "Common/Server/Services/MonitorService";
import ProjectService from "Common/Server/Services/ProjectService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import ProbeStatusMonitorEvaluator from "Common/Server/Utils/Monitor/ProbeStatusMonitorEvaluator";
import Monitor from "Common/Models/DatabaseModels/Monitor";

/*
 * Evaluates every Probe Status monitor once a minute, from the connection
 * status Probe:UpdateConnectionStatus keeps (every minute too). A probe's
 * flip already evaluates the monitors watching it as it happens
 * (ProbeService.onUpdateSuccess); this sweep is what makes the monitor right
 * whatever happened in between: a monitor just created or edited, a probe
 * deleted, an evaluation that failed, a flip from no status at all.
 *
 * Unchanged evaluations change nothing: the monitor keeps its status and its
 * open incident, so a probe that stays down is one incident, not one a
 * minute.
 */
RunCron(
  "ProbeStatusMonitor:CheckProbeStatus",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    logger.debug("Checking ProbeStatusMonitor:CheckProbeStatus", {
      service: "workers",
    });

    await runMonitorSweep({
      jobName: "ProbeStatusMonitor:CheckProbeStatus",
      report: report,
      queries: [
        {
          ...MonitorService.getEnabledMonitorQuery(),
          monitorType: MonitorType.ProbeStatus,
          project: { ...ProjectService.getActiveProjectStatusQuery() },
        },
      ],
      select: ProbeStatusMonitorEvaluator.MONITOR_SELECT,
      onPage: async (
        monitors: Array<Monitor>,
        context: MonitorSweepPageContext,
      ): Promise<void> => {
        if (monitors.length === 0 || !context.isAcquired()) {
          return;
        }

        if (shouldDispatchSweepToQueue()) {
          const bulkJobs: Array<MonitorSweepEvaluationJobData> = monitors
            .filter((monitor: Monitor): boolean => {
              return Boolean(monitor.id && monitor.projectId);
            })
            .map((monitor: Monitor): MonitorSweepEvaluationJobData => {
              return {
                kind: "probe-status",
                monitorId: monitor.id!.toString(),
                projectId: monitor.projectId!.toString(),
              };
            });

          if (bulkJobs.length > 0) {
            try {
              await TelemetryQueueService.addMonitorSweepEvaluationJobsBulk(
                bulkJobs,
              );
              return;
            } catch (error) {
              logger.error(
                `ProbeStatusMonitor:CheckProbeStatus failed to bulk-enqueue ${bulkJobs.length} monitor evaluations; falling back to inline evaluation.`,
              );
              logger.error(error);
            }
          }
        }

        await runPageMonitorsWithConcurrency({
          jobName: "ProbeStatusMonitor:CheckProbeStatus",
          monitors: monitors,
          isAcquired: context.isAcquired,
          report: context.report,
          processMonitor: async (monitor: Monitor): Promise<void> => {
            await ProbeStatusMonitorEvaluator.evaluateMonitor(monitor);
          },
        });
      },
    });
  },
);
