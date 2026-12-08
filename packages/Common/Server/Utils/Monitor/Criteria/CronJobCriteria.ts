import DataToProcess from "../DataToProcess";
import OneUptimeDate from "../../../../Types/Date";
import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../../Types/Monitor/CriteriaFilter";
import IncomingMonitorRequest from "../../../../Types/Monitor/IncomingMonitor/IncomingMonitorRequest";
import MonitorStepCronJobMonitor from "../../../../Types/Monitor/MonitorStepCronJobMonitor";
import CronJobSchedule from "../../../../Utils/Monitor/CronJobSchedule";
import CronJobRunState from "../../../../Types/Monitor/CronJobMonitor/CronJobRunState";
import CaptureSpan from "../../Telemetry/CaptureSpan";

/*
 * The three things that can be wrong with a Cron Job, each a true/false
 * check on the job's run state (the monitor's cronJobRunState, with the
 * latest ping folded in) against its schedule:
 *
 *   - Cron Job Run Missed:   a scheduled run passed its grace period unheard.
 *   - Cron Job Run Failed:   the last run ended with a fail ping or a
 *                            non-zero exit code.
 *   - Cron Job Run Too Long: the run in progress, or the last one, went over
 *                            the maximum duration; the last one counts until
 *                            a run finishes in time.
 *
 * A filter is met, and says why, when the check's answer is the one the
 * filter asks for (True or False).
 */
export default class CronJobCriteria {
  @CaptureSpan()
  public static async isMonitorInstanceCriteriaFilterMet(input: {
    dataToProcess: DataToProcess;
    criteriaFilter: CriteriaFilter;
    cronJobMonitor: MonitorStepCronJobMonitor | undefined;
    monitorCreatedAt: Date | undefined;
  }): Promise<string | null> {
    const checkOn: CheckOn = input.criteriaFilter.checkOn;

    if (
      checkOn !== CheckOn.CronJobRunMissed &&
      checkOn !== CheckOn.CronJobRunFailed &&
      checkOn !== CheckOn.CronJobRunTooLong
    ) {
      return null;
    }

    const filterType: FilterType | undefined = input.criteriaFilter.filterType;

    if (filterType !== FilterType.True && filterType !== FilterType.False) {
      return null;
    }

    const state: CronJobRunState | undefined = (
      input.dataToProcess as IncomingMonitorRequest
    ).cronJobRunState;

    const now: Date = OneUptimeDate.getCurrentDate();

    let problem: string | null = null;
    let allClear: string = "";

    if (checkOn === CheckOn.CronJobRunMissed) {
      if (!input.cronJobMonitor) {
        return null;
      }

      const missedAt: Date | null = CronJobSchedule.getMissedRunAt({
        state: state,
        config: input.cronJobMonitor,
        now: now,
        monitorCreatedAt: input.monitorCreatedAt || now,
      });

      problem = missedAt
        ? `Run expected at ${missedAt.toISOString().slice(0, 16).replace("T", " ")} UTC was not received`
        : null;
      allClear = "No scheduled run was missed";
    }

    if (checkOn === CheckOn.CronJobRunFailed) {
      const failed: boolean = CronJobSchedule.isLastRunFailed(state);

      problem = failed
        ? state?.lastExitCode !== undefined && state.lastExitCode !== 0
          ? `Last run failed with exit code ${state.lastExitCode}`
          : "Last run failed"
        : null;
      allClear = "Last run did not fail";
    }

    if (checkOn === CheckOn.CronJobRunTooLong) {
      if (!input.cronJobMonitor) {
        return null;
      }

      const tooLong: { durationInSeconds: number; isOngoing: boolean } | null =
        CronJobSchedule.getTooLongRun({
          state: state,
          config: input.cronJobMonitor,
          now: now,
        });

      problem = tooLong
        ? `Run ${tooLong.isOngoing ? "has been going for" : "took"} ${Math.round(tooLong.durationInSeconds / 60)} min, over the ${input.cronJobMonitor.maxDurationInMinutes} min maximum`
        : null;
      allClear = "No run went over the maximum duration";
    }

    if (filterType === FilterType.True) {
      return problem;
    }

    return problem === null ? allClear : null;
  }
}
