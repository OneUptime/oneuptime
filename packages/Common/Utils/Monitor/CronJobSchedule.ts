import CronJobRunState, {
  CronJobRunResult,
  CronJobRunStateUtil,
} from "../../Types/Monitor/CronJobMonitor/CronJobRunState";
import MonitorStepCronJobMonitor from "../../Types/Monitor/MonitorStepCronJobMonitor";
import { getNextRunbookRun } from "../../Types/Runbook/RunbookSchedule";

/*
 * When a Cron Job monitor's job should have run, and whether it did.
 *
 * The schedule is read on the wall clock of the step's timezone, through the
 * same DST-aware search runbook schedules use. All functions here are pure:
 * the caller passes "now", so the evaluator and the tests agree.
 *
 * A run is MISSED when a scheduled time has passed by more than the grace
 * period and the job has not been heard from since. "Since" is measured from
 * the last ping plus the grace period, so a ping that arrives a little
 * before or after its scheduled time counts for that scheduled time and not
 * for the next one. Before the first ping, scheduled times from before the
 * monitor existed never count.
 */
const MINUTE_IN_MS: number = 60 * 1000;

export default class CronJobSchedule {
  public static getNextExpectedRunAt(
    config: MonitorStepCronJobMonitor,
    after: Date,
  ): Date | null {
    try {
      return getNextRunbookRun({
        cron: config.schedule,
        timezone: config.timezone,
        after: after,
      });
    } catch {
      return null;
    }
  }

  private static hasMaxDuration(config: MonitorStepCronJobMonitor): boolean {
    const maxInMinutes: number | undefined = config.maxDurationInMinutes;
    return maxInMinutes !== undefined && maxInMinutes > 0;
  }

  private static getGraceInMs(config: MonitorStepCronJobMonitor): number {
    const grace: number = Number(config.gracePeriodInMinutes);
    return Number.isFinite(grace) && grace > 0 ? grace * MINUTE_IN_MS : 0;
  }

  /*
   * The scheduled time that was missed, or null when none was.
   *
   * While a run is going and a max duration is set, no scheduled time is
   * missed: a job that runs past its next slot (and skips it, as a job
   * behind a lock does) is not late, and one that hangs is caught as Too
   * Long. Without a max duration that is the only way a hung run is
   * noticed, so the next slot passing unheard still counts as missed.
   */
  public static getMissedRunAt(data: {
    state: CronJobRunState | undefined | null;
    config: MonitorStepCronJobMonitor;
    now: Date;
    monitorCreatedAt: Date;
  }): Date | null {
    if (data.state?.isRunning && CronJobSchedule.hasMaxDuration(data.config)) {
      return null;
    }

    const graceInMs: number = CronJobSchedule.getGraceInMs(data.config);
    const lastHeardAt: Date | null = CronJobRunStateUtil.getLastHeardAt(
      data.state,
    );

    const searchFrom: Date = lastHeardAt
      ? new Date(lastHeardAt.getTime() + graceInMs)
      : data.monitorCreatedAt;

    const expectedAt: Date | null = CronJobSchedule.getNextExpectedRunAt(
      data.config,
      searchFrom,
    );

    if (!expectedAt) {
      return null;
    }

    return data.now.getTime() > expectedAt.getTime() + graceInMs
      ? expectedAt
      : null;
  }

  /*
   * How long the run took, or has been going, when that is over the max
   * duration; null when it is not or no max is set. A finished run that
   * took too long counts until the next run finishes in time.
   */
  public static getTooLongDurationInSeconds(data: {
    state: CronJobRunState | undefined | null;
    config: MonitorStepCronJobMonitor;
    now: Date;
  }): number | null {
    if (!CronJobSchedule.hasMaxDuration(data.config)) {
      return null;
    }

    const maxInSeconds: number = data.config.maxDurationInMinutes! * 60;

    if (data.state?.isRunning && data.state.lastStartedAt) {
      const startedAt: number = new Date(data.state.lastStartedAt).getTime();
      const elapsed: number = Math.round(
        (data.now.getTime() - startedAt) / 1000,
      );

      return elapsed > maxInSeconds ? elapsed : null;
    }

    const lastDuration: number | undefined = data.state?.lastDurationInSeconds;

    return lastDuration !== undefined && lastDuration > maxInSeconds
      ? lastDuration
      : null;
  }

  public static isLastRunFailed(
    state: CronJobRunState | undefined | null,
  ): boolean {
    return state?.lastResult === CronJobRunResult.Fail;
  }
}
