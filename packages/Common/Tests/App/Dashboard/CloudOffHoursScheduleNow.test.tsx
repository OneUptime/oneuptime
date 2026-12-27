import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { cleanup, render } from "@testing-library/react";
import * as React from "react";

/*
 * Cloud > Schedules, the column Now: what a schedule's last run found, and
 * that it is turned off once nothing it stopped waits for its working hours
 * (#20685). ModelTable is captured instead of rendered.
 */

interface CapturedColumn {
  title: string;
  getElement: (item: CloudOffHoursSchedule) => React.ReactElement;
}

let mockColumns: Array<CapturedColumn> = [];

jest.mock("../../../UI/Components/ModelTable/ModelTable", () => {
  return {
    __esModule: true,
    default: (props: { columns: Array<CapturedColumn> }): null => {
      mockColumns = props.columns;
      return null;
    },
  };
});

import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import CloudSchedules from "../../../../App/FeatureSet/Dashboard/src/Pages/Cloud/Schedules";
import CloudOffHoursSchedule from "../../../Models/DatabaseModels/CloudOffHoursSchedule";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import { getJestSpyOn } from "../../Spy";

const FRIDAY_EVENING: Date = new Date("2026-12-18T19:00:00.000Z");
const SATURDAY: Date = new Date("2026-12-19T10:00:00.000Z");
const MONDAY_MORNING: Date = new Date("2026-12-21T08:00:00.000Z");

const RUNNING: JSONObject = {
  runningNow: true,
  nextChangeAt: FRIDAY_EVENING.toISOString(),
};
const STOPPED: JSONObject = {
  runningNow: false,
  nextChangeAt: MONDAY_MORNING.toISOString(),
};

// What the row of a schedule says at a time, `lastRun` being what its last run kept.
function readNow(
  now: Date,
  isEnabled: boolean,
  lastRun: JSONObject | null,
): string {
  getJestSpyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(now);

  const schedule: CloudOffHoursSchedule = new CloudOffHoursSchedule();
  schedule.isEnabled = isEnabled;

  if (lastRun) {
    schedule.lastRunAt = FRIDAY_EVENING;
    schedule.lastRunSummary = lastRun;
  }

  render(<CloudSchedules {...({} as unknown as PageComponentProps)} />);

  const column: CapturedColumn | undefined = mockColumns.find(
    (item: CapturedColumn): boolean => {
      return item.title === "Now";
    },
  );

  return (
    (column && render(column.getElement(schedule)).container.textContent) || ""
  );
}

describe("Cloud > Schedules says what each schedule does now", () => {
  afterEach(() => {
    cleanup();
    jest.restoreAllMocks();
  });

  test("a schedule that is on says what its last run found", () => {
    expect(readNow(SATURDAY, true, RUNNING)).toMatch(/^Running until Fri/);
    expect(readNow(SATURDAY, true, STOPPED)).toMatch(/^Stopped until Mon/);
    expect(readNow(SATURDAY, true, null)).toBe("Not run yet");
  });

  test("one that is off says so, but not before what it stopped is started again", () => {
    expect(readNow(SATURDAY, false, RUNNING)).toBe("Turned off");
    expect(readNow(SATURDAY, false, STOPPED)).toMatch(/^Stopped until Mon/);
    expect(readNow(MONDAY_MORNING, false, STOPPED)).toBe("Turned off");
    expect(readNow(SATURDAY, false, null)).toBe("Turned off");
  });
});
