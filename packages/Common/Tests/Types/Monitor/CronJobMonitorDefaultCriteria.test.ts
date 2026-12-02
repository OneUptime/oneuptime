import {
  CheckOn,
  CriteriaFilter,
  FilterType,
} from "../../../Types/Monitor/CriteriaFilter";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import MonitorCriteriaInstance from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorType from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";

/*
 * A Cron Job is offline when any of a missed, a failed or an overrunning run
 * is true, and online again when none is.
 */
const STATUS_ID: ObjectID = new ObjectID("100000000000000000000011");
const SEVERITY_ID: ObjectID = new ObjectID("100000000000000000000013");

const CHECK_ONS: Array<CheckOn> = [
  CheckOn.CronJobRunMissed,
  CheckOn.CronJobRunFailed,
  CheckOn.CronJobRunTooLong,
];

function checkOnsOf(instance: MonitorCriteriaInstance): Array<CheckOn> {
  return instance.data!.filters.map((filter: CriteriaFilter) => {
    return filter.checkOn;
  });
}

describe("Cron Job default criteria", () => {
  test("online when all three checks are false", () => {
    const instance: MonitorCriteriaInstance | null =
      MonitorCriteriaInstance.getDefaultOnlineMonitorCriteriaInstance({
        monitorType: MonitorType.CronJob,
        monitorStatusId: STATUS_ID,
        monitorName: "Nightly backup",
      });

    expect(instance).not.toBeNull();
    expect(instance!.data!.filterCondition).toBe(FilterCondition.All);
    expect(checkOnsOf(instance!)).toEqual(CHECK_ONS);
    expect(
      instance!.data!.filters.every((filter: CriteriaFilter) => {
        return filter.filterType === FilterType.False;
      }),
    ).toBe(true);
    expect(instance!.data!.createIncidents).toBe(false);
  });

  test("offline when any check is true, opening an incident that auto-resolves", () => {
    const instance: MonitorCriteriaInstance =
      MonitorCriteriaInstance.getDefaultOfflineMonitorCriteriaInstance({
        monitorType: MonitorType.CronJob,
        monitorStatusId: STATUS_ID,
        incidentSeverityId: SEVERITY_ID,
        alertSeverityId: SEVERITY_ID,
        monitorName: "Nightly backup",
      });

    expect(instance.data!.filterCondition).toBe(FilterCondition.Any);
    expect(checkOnsOf(instance)).toEqual(CHECK_ONS);
    expect(
      instance.data!.filters.every((filter: CriteriaFilter) => {
        return filter.filterType === FilterType.True;
      }),
    ).toBe(true);
    expect(instance.data!.createIncidents).toBe(true);
    expect(instance.data!.incidents![0]!.autoResolveIncident).toBe(true);
    expect(instance.data!.incidents![0]!.title).toContain("Nightly backup");
  });
});
