import CriteriaActiveHours from "../../../Server/Utils/Monitor/CriteriaActiveHours";
import BadDataException from "../../../Types/Exception/BadDataException";
import FilterCondition from "../../../Types/Filter/FilterCondition";
import { JSONObject } from "../../../Types/JSON";
import { CheckOn, FilterType } from "../../../Types/Monitor/CriteriaFilter";
import MonitorCriteriaInstance, {
  MonitorCriteriaInstanceType,
} from "../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorSteps from "../../../Types/Monitor/MonitorSteps";
import RestrictionTimes, {
  WeeklyResctriction,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../../Types/OnCallDutyPolicy/WorkingHours";
import MonitorStepsActiveHoursDays from "../../../Utils/Monitor/MonitorStepsActiveHoursDays";
import { describe, expect, test } from "@jest/globals";
import moment from "moment-timezone";

/*
 * A MONITOR CRITERIA'S ACTIVE HOURS ARE ON THE DAYS THEY NAME (#11522).
 *
 * A criteria judged only on certain days and times keeps a weekly window
 * of its hours as { startDay, startTime, endDay, endTime }, read in its own
 * zone. A write that named Monday with a Wednesday-dated time was saved,
 * and the criteria was judged on Wednesdays. MonitorStepsActiveHoursDays,
 * which a monitor's and a template's create and update run on the steps
 * they leave:
 *
 *   - refuses the issue's criteria, naming it and the window, and a time
 *     on Monday to send;
 *   - takes the hours the criteria form and Terraform write as they are,
 *     and fills in a day a window leaves out, nothing else;
 *   - lets through a window the monitor or its template holds already, in
 *     any criteria - as stored, or moved to the zone the write gives it;
 *   - reads each criteria in its own zone: one in Oslo, one in New York;
 *   - and what is judged: the issue's criteria was judged on Wednesday on
 *     the old code, and on Monday once moved onto its day.
 */

const OSLO: string = "Europe/Oslo";
const NEW_YORK: string = "America/New_York";
const WARSAW: string = "Europe/Warsaw";

function dateTime(iso: string): JSONObject {
  return { _type: "DateTime", value: iso };
}

function at(local: string, zone: string): Date {
  return moment.tz(local, zone).toDate();
}

function weeklyJSON(windows: Array<JSONObject>): JSONObject {
  return {
    _type: "RestrictionTimes",
    value: {
      restrictionType: "Weekly",
      dayRestrictionTimes: null,
      weeklyRestrictionTimes: windows,
    },
  };
}

// Monday 08:00 to 18:00 in Oslo, dated on a Wednesday: the issue's window.
const MONDAY_DATED_ON_A_WEDNESDAY: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-07T07:00:00.000Z"),
  endTime: dateTime("2026-01-07T17:00:00.000Z"),
};

const MONDAY_ON_ITS_DAY: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-05T07:00:00.000Z"),
  endTime: dateTime("2026-01-05T17:00:00.000Z"),
};

// Monday 01:00 to 09:00 set in Warsaw: from Sunday 19:00 read in New York.
const TO_CHECK_IN_NEW_YORK: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime(at("2026-01-12 01:00", WARSAW).toISOString()),
  endTime: dateTime(at("2026-01-12 09:00", WARSAW).toISOString()),
};

const ISSUE_REFUSAL: string =
  'The active hours of criteria "Access point is unstable" were not saved. activeHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T07:00:00.000Z, a Wednesday in Europe/Oslo, the criteria\'s time zone, but its startDay is Monday. A window of active hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T07:00:00.000Z, or set its startDay to Wednesday.';

function criteriaJSON(data: {
  id?: string;
  name?: string;
  activeHours: JSONObject | undefined;
  activeHoursTimezone: string | undefined;
}): JSONObject {
  return {
    _type: "MonitorCriteriaInstance",
    value: {
      id: data.id || "access-point-unstable",
      name: data.name || "Access point is unstable",
      description: "",
      filterCondition: FilterCondition.All,
      filters: [{ checkOn: CheckOn.IsOnline, filterType: FilterType.False }],
      incidents: [],
      alerts: [],
      changeMonitorStatus: false,
      createIncidents: false,
      createAlerts: false,
      isEnabled: true,
      activeHours: data.activeHours,
      activeHoursTimezone: data.activeHoursTimezone,
    },
  };
}

function stepsJSON(...criteria: Array<JSONObject>): JSONObject {
  return {
    _type: "MonitorSteps",
    value: {
      monitorStepsInstanceArray: [
        {
          _type: "MonitorStep",
          value: {
            id: "step-1",
            monitorDestination: "10.0.0.20",
            monitorCriteria: {
              _type: "MonitorCriteria",
              value: { monitorCriteriaInstanceArray: criteria },
            },
          },
        },
      ],
    },
  };
}

function steps(...criteria: Array<JSONObject>): MonitorSteps {
  return MonitorSteps.fromJSON(stepsJSON(...criteria));
}

function criteriaOf(
  monitorSteps: MonitorSteps,
): Array<MonitorCriteriaInstanceType> {
  return monitorSteps.data!.monitorStepsInstanceArray[0]!.data!.monitorCriteria.data!.monitorCriteriaInstanceArray.map(
    (instance: MonitorCriteriaInstance): MonitorCriteriaInstanceType => {
      return instance.data!;
    },
  );
}

// A restriction's windows as days and moments, however its times are held.
function windowsOf(hours: unknown): Array<Array<unknown>> {
  return (
    RestrictionTimes.fromJSON(hours as JSONObject).weeklyRestrictionTimes || []
  ).map((window: WeeklyResctriction): Array<unknown> => {
    return [
      window.startDay,
      WeeklyWindowDays.readTime(window.startTime)?.toISOString(),
      window.endDay,
      WeeklyWindowDays.readTime(window.endTime)?.toISOString(),
    ];
  });
}

function refusalOf(write: () => void): string {
  try {
    write();
  } catch (err) {
    expect(err).toBeInstanceOf(BadDataException);
    return (err as Error).message;
  }

  throw new Error("The steps were taken.");
}

describe("a criteria's active hours, held to the days they name", () => {
  test("REGRESSION #11522: Monday dated on a Wednesday is refused, naming the criteria, the window and a Monday to send", () => {
    expect(
      refusalOf(() => {
        MonitorStepsActiveHoursDays.holdToTheirDays({
          monitorSteps: steps(
            criteriaJSON({
              activeHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
              activeHoursTimezone: OSLO,
            }),
          ),
        });
      }),
    ).toBe(ISSUE_REFUSAL);
  });

  test("the hours the criteria form writes, in any zone, are taken as they are", () => {
    for (const zone of [OSLO, NEW_YORK, "Australia/Sydney", "Asia/Kolkata"]) {
      const hours: JSONObject = WorkingHours.fromSimpleHours({
        days: [0, 1, 2, 3, 4],
        from: "08:00",
        to: "18:00",
        timezone: zone,
      }).toJSON();

      const written: MonitorSteps = steps(
        criteriaJSON({ activeHours: hours, activeHoursTimezone: zone }),
      );
      const before: unknown = criteriaOf(written)[0]!.activeHours;

      MonitorStepsActiveHoursDays.holdToTheirDays({ monitorSteps: written });

      expect({
        zone,
        same: criteriaOf(written)[0]!.activeHours === before,
        windows: windowsOf(criteriaOf(written)[0]!.activeHours),
      }).toEqual({ zone, same: true, windows: windowsOf(hours) });
    }
  });

  test("a day a window leaves out is filled in from its time, and nothing else changes", () => {
    const written: MonitorSteps = steps(
      criteriaJSON({
        activeHours: weeklyJSON([
          {
            startTime: dateTime("2026-01-09T21:00:00.000Z"),
            endTime: dateTime("2026-01-10T05:00:00.000Z"),
          },
        ]),
        activeHoursTimezone: OSLO,
      }),
    );

    MonitorStepsActiveHoursDays.holdToTheirDays({ monitorSteps: written });

    const stored: JSONObject = criteriaOf(written)[0]!
      .activeHours as JSONObject;

    expect(Object.keys(stored["value"] as JSONObject).sort()).toEqual([
      "dayRestrictionTimes",
      "restrictionType",
      "weeklyRestrictionTimes",
    ]);
    expect(windowsOf(stored)).toEqual([
      [
        "Friday",
        "2026-01-09T21:00:00.000Z",
        "Saturday",
        "2026-01-10T05:00:00.000Z",
      ],
    ]);
  });

  test("each criteria is read in its own zone: the same moments are a Monday in Oslo and a Sunday in New York", () => {
    // Monday 00:30 in Oslo: Sunday 18:30 in New York.
    const window: JSONObject = {
      startDay: "Monday",
      endDay: "Monday",
      startTime: dateTime(at("2026-01-12 00:30", OSLO).toISOString()),
      endTime: dateTime(at("2026-01-12 08:00", OSLO).toISOString()),
    };

    expect(() => {
      MonitorStepsActiveHoursDays.holdToTheirDays({
        monitorSteps: steps(
          criteriaJSON({
            activeHours: weeklyJSON([window]),
            activeHoursTimezone: OSLO,
          }),
        ),
      });
    }).not.toThrow();

    expect(
      refusalOf(() => {
        MonitorStepsActiveHoursDays.holdToTheirDays({
          monitorSteps: steps(
            criteriaJSON({
              id: "oslo",
              name: "Judged in Oslo",
              activeHours: weeklyJSON([window]),
              activeHoursTimezone: OSLO,
            }),
            criteriaJSON({
              id: "new-york",
              name: "Judged in New York",
              activeHours: weeklyJSON([window]),
              activeHoursTimezone: NEW_YORK,
            }),
          ),
        });
      }),
    ).toContain(
      'The active hours of criteria "Judged in New York" were not saved. activeHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-11T23:30:00.000Z, a Sunday in America/New_York, the criteria\'s time zone',
    );
  });

  test("a window the monitor holds already, in any of its criteria, is not judged again", () => {
    const stored: JSONObject = stepsJSON(
      criteriaJSON({
        id: "renamed-since",
        activeHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
        activeHoursTimezone: OSLO,
      }),
    );

    const written: MonitorSteps = steps(
      criteriaJSON({
        activeHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
        activeHoursTimezone: OSLO,
      }),
    );

    expect(() => {
      MonitorStepsActiveHoursDays.holdToTheirDays({
        monitorSteps: written,
        heldBefore: [stored],
      });
    }).not.toThrow();
  });

  test("a window held before in another zone is not held in this one, unless it was moved to it as the form moves it", () => {
    const stored: JSONObject = stepsJSON(
      criteriaJSON({
        activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
        activeHoursTimezone: NEW_YORK,
      }),
    );

    // Sent back unmoved, in Warsaw: on its days there, so taken anyway.
    expect(() => {
      MonitorStepsActiveHoursDays.holdToTheirDays({
        monitorSteps: steps(
          criteriaJSON({
            activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
            activeHoursTimezone: WARSAW,
          }),
        ),
        heldBefore: [stored],
      });
    }).not.toThrow();

    // Moved to London as the form moves it: still the window to check.
    const moved: RestrictionTimes = WorkingHours.moveToTimezone({
      hours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
      fromTimezone: NEW_YORK,
      toTimezone: "Europe/London",
    })!;

    expect(() => {
      MonitorStepsActiveHoursDays.holdToTheirDays({
        monitorSteps: steps(
          criteriaJSON({
            activeHours: moved.toJSON(),
            activeHoursTimezone: "Europe/London",
          }),
        ),
        heldBefore: [stored],
      });
    }).not.toThrow();

    // Sent unmoved to Chicago: a Sunday there, and no window held reads so.
    expect(
      refusalOf(() => {
        MonitorStepsActiveHoursDays.holdToTheirDays({
          monitorSteps: steps(
            criteriaJSON({
              activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
              activeHoursTimezone: "America/Chicago",
            }),
          ),
          heldBefore: [stored],
        });
      }),
    ).toContain("the criteria's time zone");
  });

  test("a window its template holds is held too: a sync, or a monitor made from the template", () => {
    const template: JSONObject = stepsJSON(
      criteriaJSON({
        activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
        activeHoursTimezone: NEW_YORK,
      }),
    );

    const written: MonitorSteps = steps(
      criteriaJSON({
        activeHours: weeklyJSON([TO_CHECK_IN_NEW_YORK]),
        activeHoursTimezone: NEW_YORK,
      }),
    );

    expect(MonitorStepsActiveHoursDays.isHeldAsSent(written)).toBe(false);
    expect(() => {
      MonitorStepsActiveHoursDays.holdToTheirDays({
        monitorSteps: written,
        heldBefore: [undefined, template],
      });
    }).not.toThrow();
  });

  test("isHeldAsSent changes nothing: a day left out is still left out", () => {
    const written: MonitorSteps = steps(
      criteriaJSON({
        activeHours: weeklyJSON([
          {
            startTime: dateTime("2026-01-05T07:00:00.000Z"),
            endTime: dateTime("2026-01-05T17:00:00.000Z"),
          },
        ]),
        activeHoursTimezone: OSLO,
      }),
    );

    expect(MonitorStepsActiveHoursDays.isHeldAsSent(written)).toBe(true);
    expect(windowsOf(criteriaOf(written)[0]!.activeHours)).toEqual([
      [
        undefined,
        "2026-01-05T07:00:00.000Z",
        undefined,
        "2026-01-05T17:00:00.000Z",
      ],
    ]);
  });

  test("hours in a zone nobody knows, criteria without hours, and steps of no criteria are left to their own checks", () => {
    for (const written of [
      steps(
        criteriaJSON({
          activeHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
          activeHoursTimezone: "Atlantis/Lost_City",
        }),
      ),
      steps(
        criteriaJSON({ activeHours: undefined, activeHoursTimezone: OSLO }),
      ),
      MonitorSteps.fromJSON({
        _type: "MonitorSteps",
        value: { monitorStepsInstanceArray: [] },
      }),
    ]) {
      expect(() => {
        MonitorStepsActiveHoursDays.holdToTheirDays({ monitorSteps: written });
      }).not.toThrow();
    }
  });

  test("across midnight and over the week's end, on the weeks the clocks change: dated on their days, taken", () => {
    for (const [zone, startDay, start, endDay, end] of [
      [OSLO, "Saturday", "2026-03-28 22:00", "Sunday", "2026-03-29 06:00"],
      [OSLO, "Sunday", "2026-10-25 22:00", "Monday", "2026-10-26 06:00"],
      [NEW_YORK, "Saturday", "2026-03-07 23:00", "Sunday", "2026-03-08 07:00"],
      [NEW_YORK, "Sunday", "2026-11-01 20:00", "Monday", "2026-11-02 04:00"],
      [
        "Australia/Sydney",
        "Saturday",
        "2026-10-03 22:00",
        "Sunday",
        "2026-10-04 06:00",
      ],
    ] as Array<[string, string, string, string, string]>) {
      expect(() => {
        MonitorStepsActiveHoursDays.holdToTheirDays({
          monitorSteps: steps(
            criteriaJSON({
              activeHours: weeklyJSON([
                {
                  startDay: startDay,
                  endDay: endDay,
                  startTime: dateTime(at(start, zone).toISOString()),
                  endTime: dateTime(at(end, zone).toISOString()),
                },
              ]),
              activeHoursTimezone: zone,
            }),
          ),
        });
      }).not.toThrow();
    }
  });
});

describe("what is judged: the issue's criteria was judged on Wednesday, and on Monday once on its day", () => {
  function judgedAt(hours: JSONObject, local: string): boolean {
    return CriteriaActiveHours.isActive({
      criteria: {
        ...(MonitorCriteriaInstance.fromJSON(
          criteriaJSON({ activeHours: hours, activeHoursTimezone: OSLO }),
        ).data as MonitorCriteriaInstanceType),
      },
      at: at(local, OSLO),
    });
  }

  test("on the old code, stored as written: skipped on Monday at 10:00, judged on Wednesday", () => {
    const stored: JSONObject = weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]);

    expect(judgedAt(stored, "2026-11-30 10:00")).toBe(false);
    expect(judgedAt(stored, "2026-12-02 10:00")).toBe(true);
  });

  test("moved onto its days by the upgrade's rule: judged on Monday at 10:00, skipped on Wednesday", () => {
    const repaired: Array<WeeklyResctriction> =
      WeeklyWindowDays.getStoredWindowsRepair(
        RestrictionTimes.fromJSON(weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY])),
        OSLO,
      ).windows;

    expect(
      judgedAt(weeklyJSON(repaired as Array<never>), "2026-11-30 10:00"),
    ).toBe(true);
    expect(
      judgedAt(weeklyJSON(repaired as Array<never>), "2026-12-02 10:00"),
    ).toBe(false);
  });

  test("on its days as written, it is judged on Monday", () => {
    expect(judgedAt(weeklyJSON([MONDAY_ON_ITS_DAY]), "2026-11-30 10:00")).toBe(
      true,
    );
  });
});
