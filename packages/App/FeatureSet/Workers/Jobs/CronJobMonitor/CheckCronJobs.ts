import RunCron from "../../Utils/Cron";
import CronRunReport from "../../Utils/CronRunReport";
import runMonitorSweep from "../../Utils/MonitorSweep";
import IncomingMonitorRequest from "Common/Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import CronJobRunState, {
  CronJobRunStateUtil,
} from "Common/Types/Monitor/CronJobMonitor/CronJobRunState";
import MonitorStepCronJobMonitor from "Common/Types/Monitor/MonitorStepCronJobMonitor";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorType from "Common/Types/Monitor/MonitorType";
import { EVERY_MINUTE } from "Common/Utils/CronTime";
import CronJobSchedule from "Common/Utils/Monitor/CronJobSchedule";
import MonitorService from "Common/Server/Services/MonitorService";
import ProjectService from "Common/Server/Services/ProjectService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import logger from "Common/Server/Utils/Logger";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import { logMonitorEvaluationError } from "Common/Server/Utils/Monitor/NonActionableIngestError";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";

/*
 * A Cron Job monitor hears from its job only when the job pings, so a run
 * that never starts, or one that starts and never ends, is noticed here:
 * every minute, each enabled Cron Job monitor is judged against its schedule
 * and, when a run has been missed or has gone over its maximum duration, is
 * evaluated like any ping (the criteria decide what that means; by default
 * the monitor goes Offline and an incident opens). The next good ping
 * recovers it, evaluated as the ping arrives.
 *
 * Only a monitor with something to report is evaluated, so a healthy fleet
 * costs a read per monitor per minute and no more. One already reported is
 * evaluated again, harmlessly: the evaluation does not open a second
 * incident for a status the monitor already has.
 */
RunCron(
  "CronJobMonitor:CheckCronJobs",
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (
    _deadline: JobDeadline = JobDeadline.none(),
    report: CronRunReport = new CronRunReport(),
  ): Promise<void> => {
    logger.debug(
      "Checking CronJobMonitor:CheckCronJobs at " +
        OneUptimeDate.getDateAsUserFriendlyLocalFormattedString(
          OneUptimeDate.getCurrentDate(),
        ),
    );

    await runMonitorSweep({
      jobName: "CronJobMonitor:CheckCronJobs",
      report: report,
      queries: [
        {
          ...MonitorService.getEnabledMonitorQuery(),
          monitorType: MonitorType.CronJob,
          project: { ...ProjectService.getActiveProjectStatusQuery() },
        },
      ],
      select: {
        _id: true,
        monitorSteps: true,
        cronJobRunState: true,
        createdAt: true,
        projectId: true,
      },
      processMonitor: checkCronJob,
    });
  },
);

const getCronJobConfig: (
  monitor: Monitor,
) => MonitorStepCronJobMonitor | null = (
  monitor: Monitor,
): MonitorStepCronJobMonitor | null => {
  for (const step of monitor.monitorSteps?.data?.monitorStepsInstanceArray ||
    []) {
    const config: MonitorStepCronJobMonitor | undefined = (step as MonitorStep)
      .data?.cronJobMonitor;

    if (config) {
      return config;
    }
  }

  return null;
};

const checkCronJob: (monitor: Monitor) => Promise<void> = async (
  monitor: Monitor,
): Promise<void> => {
  try {
    const config: MonitorStepCronJobMonitor | null = getCronJobConfig(monitor);

    if (!config) {
      logger.debug("Cron job monitor has no schedule. Skipping...");
      return;
    }

    const state: CronJobRunState = CronJobRunStateUtil.fromJSON(
      monitor.cronJobRunState as JSONObject | undefined,
    );

    const now: Date = OneUptimeDate.getCurrentDate();

    const missedAt: Date | null = CronJobSchedule.getMissedRunAt({
      state: state,
      config: config,
      now: now,
      monitorCreatedAt: monitor.createdAt || now,
    });

    const tooLongInSeconds: number | null =
      CronJobSchedule.getTooLongDurationInSeconds({
        state: state,
        config: config,
        now: now,
      });

    if (!missedAt && tooLongInSeconds === null) {
      return;
    }

    /*
     * Not a ping: only the run state, as stored, is judged
     * (onlyCheckForIncomingRequestReceivedAt keeps it from being saved as
     * the monitor's latest request).
     */
    const request: IncomingMonitorRequest = {
      incomingRequestReceivedAt:
        CronJobRunStateUtil.getLastHeardAt(state) || monitor.createdAt || now,
      onlyCheckForIncomingRequestReceivedAt: true,
      cronJobRunState: state,
      monitorId: monitor.id!,
      projectId: monitor.projectId!,
      checkedAt: now,
    };

    await MonitorResourceUtil.monitorResource(request);
  } catch (error) {
    /*
     * A monitor paused, archived or disabled since the sweep read it is
     * refused, as expected: logged at debug, and the sweep goes on.
     */
    logMonitorEvaluationError({
      error: error,
      message: `Error while processing cron job monitor: ${monitor.id?.toString()}`,
      attributes: { projectId: monitor.projectId?.toString() },
    });
  }
};
