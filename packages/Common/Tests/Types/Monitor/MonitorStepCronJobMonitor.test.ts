import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorStepCronJobMonitor, {
  CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES,
  CRON_JOB_MONITOR_DEFAULT_SCHEDULE,
  MonitorStepCronJobMonitorUtil,
} from "../../../Types/Monitor/MonitorStepCronJobMonitor";
import MonitorType from "../../../Types/Monitor/MonitorType";
import Timezone from "../../../Types/Timezone";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

const getDefaultStep: (monitorType: MonitorType) => MonitorStep = (
  monitorType: MonitorType,
): MonitorStep => {
  return MonitorStep.getDefaultMonitorStep({
    monitorName: "Nightly backup",
    monitorType,
    onlineMonitorStatusId: ObjectID.generate(),
    offlineMonitorStatusId: ObjectID.generate(),
    defaultIncidentSeverityId: ObjectID.generate(),
    defaultAlertSeverityId: ObjectID.generate(),
  });
};

describe("MonitorStepCronJobMonitor", () => {
  const valid: MonitorStepCronJobMonitor = {
    schedule: "0 3 * * *",
    timezone: Timezone.EuropeParis,
    gracePeriodInMinutes: 10,
    maxDurationInMinutes: 30,
  };

  test("defaults to hourly, UTC, five minutes of grace and no max duration", () => {
    expect(MonitorStepCronJobMonitorUtil.getDefault()).toEqual({
      schedule: CRON_JOB_MONITOR_DEFAULT_SCHEDULE,
      timezone: Timezone.UTC,
      gracePeriodInMinutes: CRON_JOB_MONITOR_DEFAULT_GRACE_PERIOD_IN_MINUTES,
      maxDurationInMinutes: undefined,
    });
    expect(
      MonitorStepCronJobMonitorUtil.getValidationError(
        MonitorStepCronJobMonitorUtil.getDefault(),
      ),
    ).toBeNull();
  });

  test("round-trips through JSON", () => {
    const json: JSONObject = MonitorStepCronJobMonitorUtil.toJSON(valid);
    expect(MonitorStepCronJobMonitorUtil.fromJSON(json)).toEqual(valid);
  });

  test("leaves max duration out of the JSON when unset", () => {
    const json: JSONObject = MonitorStepCronJobMonitorUtil.toJSON({
      ...valid,
      maxDurationInMinutes: undefined,
    });
    expect(json["maxDurationInMinutes"]).toBeUndefined();
  });

  test("reads numbers written as strings and falls back to defaults", () => {
    expect(
      MonitorStepCronJobMonitorUtil.fromJSON({
        schedule: " */15 * * * * ",
        gracePeriodInMinutes: "2",
        maxDurationInMinutes: "",
      }),
    ).toEqual({
      schedule: "*/15 * * * *",
      timezone: Timezone.UTC,
      gracePeriodInMinutes: 2,
      maxDurationInMinutes: undefined,
    });
  });

  test.each([
    ["an empty schedule", { schedule: "" }],
    ["a six-field schedule", { schedule: "0 0 3 * * *" }],
    ["a nonsense schedule", { schedule: "every day" }],
    ["an unknown timezone", { timezone: "Mars/Olympus" as Timezone }],
    ["a negative grace period", { gracePeriodInMinutes: -1 }],
    ["a zero max duration", { maxDurationInMinutes: 0 }],
  ])(
    "rejects %s",
    (_name: string, patch: Partial<MonitorStepCronJobMonitor>) => {
      expect(
        MonitorStepCronJobMonitorUtil.getValidationError({
          ...valid,
          ...patch,
        }),
      ).not.toBeNull();
    },
  );

  test("a missing config is an error", () => {
    expect(
      MonitorStepCronJobMonitorUtil.getValidationError(undefined),
    ).not.toBeNull();
  });

  test("MonitorStep seeds, validates and serializes the cron job config", () => {
    const step: MonitorStep = getDefaultStep(MonitorType.CronJob);

    expect(step.data?.cronJobMonitor).toEqual(
      MonitorStepCronJobMonitorUtil.getDefault(),
    );

    /*
     * Whole-step validation also checks criteria, which are seeded for this
     * type separately; here only the cron job part is pinned.
     */
    const badSchedule: MonitorStepCronJobMonitor = {
      ...valid,
      schedule: "bad",
    };
    step.setCronJobMonitor(badSchedule);
    expect(
      MonitorStepCronJobMonitorUtil.getValidationError(
        step.data?.cronJobMonitor,
      ),
    ).not.toBeNull();

    step.setCronJobMonitor(valid);
    const copy: MonitorStep = MonitorStep.fromJSON(step.toJSON());
    expect(copy.data?.cronJobMonitor).toEqual(valid);
  });

  test("other monitor types carry no cron job config", () => {
    const step: MonitorStep = getDefaultStep(MonitorType.IncomingRequest);
    expect(step.data?.cronJobMonitor).toBeUndefined();
  });
});
