import { JSONObject } from "../JSON";
import { getRunbookScheduleCronError } from "../Runbook/RunbookSchedule";
import Timezone from "../Timezone";

/*
 * Step configuration for Cron Job monitors: when the job is expected to run
 * and how long a run may take. The job itself reports in by pinging its
 * heartbeat URL (start, success or fail), so the monitor only needs to know
 * what "on time" and "too long" mean.
 *
 * - schedule: a five-field cron expression, read on the wall clock of
 *   `timezone`.
 * - gracePeriodInMinutes: how late a run may start before it counts as
 *   missed.
 * - maxDurationInMinutes: how long a run may last before it counts as too
 *   long. Unset means any duration is fine.
 */
export default interface MonitorStepCronJobMonitor {
  schedule: string;
  timezone: Timezone;
  gracePeriodInMinutes: number;
  maxDurationInMinutes?: number | undefined;
}

export const CRON_JOB_MONITOR_DEFAULT_SCHEDULE: string = "0 * * * *";
export const CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES: number = 5;

export class MonitorStepCronJobMonitorUtil {
  public static getDefault(): MonitorStepCronJobMonitor {
    return {
      schedule: CRON_JOB_MONITOR_DEFAULT_SCHEDULE,
      timezone: Timezone.UTC,
      gracePeriodInMinutes: CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES,
      maxDurationInMinutes: undefined,
    };
  }

  public static getValidationError(
    monitor: MonitorStepCronJobMonitor | undefined,
  ): string | null {
    if (!monitor) {
      return "Cron job schedule is required.";
    }

    const cronError: string | null = getRunbookScheduleCronError(
      monitor.schedule,
    );

    if (cronError) {
      return cronError;
    }

    if (!Object.values(Timezone).includes(monitor.timezone)) {
      return "Pick a timezone for the cron job schedule.";
    }

    if (
      !Number.isFinite(monitor.gracePeriodInMinutes) ||
      monitor.gracePeriodInMinutes < 0
    ) {
      return "Grace period must be zero or more minutes.";
    }

    if (
      monitor.maxDurationInMinutes !== undefined &&
      (!Number.isFinite(monitor.maxDurationInMinutes) ||
        monitor.maxDurationInMinutes <= 0)
    ) {
      return "Max duration must be more than zero minutes.";
    }

    return null;
  }

  private static toNumber(value: unknown): number | undefined {
    if (value === null || value === undefined || value === "") {
      return undefined;
    }

    const parsed: number = Number(value);

    return Number.isFinite(parsed) ? parsed : undefined;
  }

  public static fromJSON(json: JSONObject): MonitorStepCronJobMonitor {
    const defaults: MonitorStepCronJobMonitor =
      MonitorStepCronJobMonitorUtil.getDefault();

    return {
      schedule:
        typeof json["schedule"] === "string"
          ? json["schedule"].trim()
          : defaults.schedule,
      timezone:
        typeof json["timezone"] === "string" && json["timezone"]
          ? (json["timezone"] as Timezone)
          : defaults.timezone,
      gracePeriodInMinutes:
        MonitorStepCronJobMonitorUtil.toNumber(json["gracePeriodInMinutes"]) ??
        defaults.gracePeriodInMinutes,
      maxDurationInMinutes: MonitorStepCronJobMonitorUtil.toNumber(
        json["maxDurationInMinutes"],
      ),
    };
  }

  public static toJSON(monitor: MonitorStepCronJobMonitor): JSONObject {
    const json: JSONObject = {
      schedule: monitor.schedule,
      timezone: monitor.timezone,
      gracePeriodInMinutes: monitor.gracePeriodInMinutes,
    };

    if (monitor.maxDurationInMinutes !== undefined) {
      json["maxDurationInMinutes"] = monitor.maxDurationInMinutes;
    }

    return json;
  }
}
