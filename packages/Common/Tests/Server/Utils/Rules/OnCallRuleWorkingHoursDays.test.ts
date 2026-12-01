import AlertOnCallRule from "../../../../Models/DatabaseModels/AlertOnCallRule";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import OnCallRulePagingHoldUtil, {
  OnCallRulePagingHold,
} from "../../../../Server/Utils/OnCall/OnCallRulePagingHold";
import OnCallRuleWhenToPageCheck, {
  WORKING_HOURS_IN_DIFFERENT_ZONES_MESSAGE,
  WORKING_HOURS_ZONE_CHANGE_DIFFERS_MESSAGE,
} from "../../../../Server/Utils/Rules/OnCallRuleWhenToPageCheck";
import DayOfWeek from "../../../../Types/Day/DayOfWeek";
import BadDataException from "../../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import OnCallRuleWhenToPage from "../../../../Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "../../../../Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays from "../../../../Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours from "../../../../Types/OnCallDutyPolicy/WorkingHours";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import type { Mock } from "jest-mock";
import moment from "moment-timezone";

/*
 * AN ON-CALL RULE'S WORKING HOURS ARE ON THE DAYS THEY NAME (#11522).
 *
 * A weekly window of a rule's working hours is { startDay, startTime,
 * endDay, endTime }, read in the rule's time zone. The hours were read on
 * the days their times fall on, and a write was never held to the days it
 * named: an API write naming Monday with a time on a Wednesday was saved,
 * and the rule held its pages until Wednesday. Now, through
 * OnCallRuleWhenToPageCheck, which every rule's create and update runs:
 *
 *   - the issue's write is refused with a 400 that names the window, the
 *     day its time falls on and a time on Monday to send; the hours the
 *     Dashboard and the defaults write are taken as they are;
 *   - a day left out is filled in, and nothing else of what was sent moves;
 *   - an update judges the hours in the zone it writes, else the rule's,
 *     and lets through a window the rule holds already - as stored, or
 *     moved to a new zone as the form moves it;
 *   - a new zone written alone keeps the hours on the clock;
 *   - across midnight, from Sunday into Monday, and on the weeks the clocks
 *     change in Warsaw, New York and Sydney;
 *   - and what pages: the issue's window held its page until Wednesday on
 *     the old code, and pages on Monday once moved onto its day.
 */

const WARSAW: string = "Europe/Warsaw";
const NEW_YORK: string = "America/New_York";
const SYDNEY: string = "Australia/Sydney";
const LONDON: string = "Europe/London";

function dateTime(iso: string): JSONObject {
  return { _type: "DateTime", value: iso };
}

function at(local: string, zone: string): Date {
  return moment.tz(local, zone).toDate();
}

function weeklyJSON(
  windows: Array<JSONObject>,
  type: JSONObject = { restrictionType: "Weekly" },
): JSONObject {
  return {
    _type: "RestrictionTimes",
    value: {
      ...type,
      dayRestrictionTimes: null,
      weeklyRestrictionTimes: windows,
    },
  };
}

function weekly(windows: Array<WeeklyResctriction>): RestrictionTimes {
  const restriction: RestrictionTimes = new RestrictionTimes();
  restriction.restrictionType = RestrictionType.Weekly;
  restriction.dayRestrictionTimes = null;
  restriction.weeklyRestrictionTimes = windows;
  return restriction;
}

// The issue's window: Monday 09:00 to 17:00 in Warsaw, dated on a Wednesday.
const MONDAY_DATED_ON_A_WEDNESDAY: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-07T08:00:00.000Z"),
  endTime: dateTime("2026-01-07T16:00:00.000Z"),
};

// The same window dated on its Monday.
const MONDAY_ON_ITS_DAY: JSONObject = {
  startDay: "Monday",
  endDay: "Monday",
  startTime: dateTime("2026-01-05T08:00:00.000Z"),
  endTime: dateTime("2026-01-05T16:00:00.000Z"),
};

// Monday 01:00 to 09:00 set in Warsaw: from Sunday 19:00 read in New York.
const MONDAY_ONE_IN_WARSAW: WeeklyResctriction = {
  startDay: DayOfWeek.Monday,
  endDay: DayOfWeek.Monday,
  startTime: at("2026-01-12 01:00", WARSAW),
  endTime: at("2026-01-12 09:00", WARSAW),
};

const ISSUE_REFUSAL: string =
  "workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T08:00:00.000Z, a Wednesday in Europe/Warsaw, the rule's time zone, but its startDay is Monday. A window of working hours is on the days it names: date its startTime on a Monday, such as 2026-01-05T08:00:00.000Z, or set its startDay to Wednesday.";

function rule(values: {
  whenToPage?: string | undefined;
  workingHours?: unknown;
  workingHoursTimezone?: string | null | undefined;
}): AlertOnCallRule {
  const model: AlertOnCallRule = new AlertOnCallRule();

  for (const [key, value] of Object.entries(values)) {
    (model as unknown as Record<string, unknown>)[key] = value;
  }

  return model;
}

function workingHoursOf(model: AlertOnCallRule): unknown {
  return (model as unknown as Record<string, unknown>)["workingHours"];
}

// A create as the four services run it; what it is to store.
function create(model: AlertOnCallRule): AlertOnCallRule {
  OnCallRuleWhenToPageCheck.checkCreate({
    data: model,
    props: { isRoot: true },
  });

  return model;
}

function refusalOf(write: () => unknown): string {
  try {
    write();
  } catch (err) {
    expect(err).toBeInstanceOf(BadDataException);
    return (err as Error).message;
  }

  throw new Error("The write was taken.");
}

async function refusalOfUpdate(write: () => Promise<unknown>): Promise<string> {
  try {
    await write();
  } catch (err) {
    expect(err).toBeInstanceOf(BadDataException);
    return (err as Error).message;
  }

  throw new Error("The update was taken.");
}

type FindBy = Mock<
  (...args: Array<unknown>) => Promise<Array<AlertOnCallRule>>
>;

interface Updated {
  findBy: FindBy;
  // What the update is to write, after the check.
  data: AlertOnCallRule;
}

// An update, against the rules it names as they are stored.
async function update(
  written: AlertOnCallRule,
  stored: Array<AlertOnCallRule>,
): Promise<Updated> {
  const findBy: FindBy = jest.fn<
    (...args: Array<unknown>) => Promise<Array<AlertOnCallRule>>
  >(async (): Promise<Array<AlertOnCallRule>> => {
    return stored;
  });

  await OnCallRuleWhenToPageCheck.checkUpdate({
    service: {
      findRowsAndHoldUpdateToThem: findBy,
    } as unknown as DatabaseService<AlertOnCallRule>,
    updateBy: {
      query: { _id: ObjectID.generate().toString() },
      data: written,
      props: { isRoot: true },
    } as never,
  });

  return { findBy: findBy, data: written };
}

// The days and hours a rule's hours are on, on its zone's clock.
function spansOf(hours: unknown, zone: string): string {
  return WorkingHours.getSpans({
    hours: hours as RestrictionTimes | JSONObject,
    timezone: zone,
  })
    .map((span: { days: Array<number>; from: string; to: string }): string => {
      return `${span.days.join(",")} ${span.from}-${span.to}`;
    })
    .join("; ");
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("a new rule's working hours are held to the days they name", () => {
  test("REGRESSION #11522: the issue's write - Monday, dated on a Wednesday - is refused, naming the window and a Monday to send", () => {
    expect(
      refusalOf(() => {
        return create(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
            workingHoursTimezone: WARSAW,
          }),
        );
      }),
    ).toBe(ISSUE_REFUSAL);
  });

  test("the time it offers to send is on the Monday, at the time of day sent, and is taken", () => {
    const window: JSONObject = {
      ...MONDAY_DATED_ON_A_WEDNESDAY,
      startTime: dateTime("2026-01-05T08:00:00.000Z"),
      endTime: dateTime("2026-01-05T16:00:00.000Z"),
    };

    const created: AlertOnCallRule = create(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: weeklyJSON([window]),
        workingHoursTimezone: WARSAW,
      }),
    );

    expect(spansOf(workingHoursOf(created), WARSAW)).toBe("0 09:00-17:00");
  });

  test("the end of a window is held to its day too", () => {
    expect(
      refusalOf(() => {
        return create(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: weeklyJSON([
              {
                ...MONDAY_ON_ITS_DAY,
                endDay: "Tuesday",
              },
            ]),
            workingHoursTimezone: WARSAW,
          }),
        );
      }),
    ).toBe(
      "workingHours.value.weeklyRestrictionTimes[0].endTime is 2026-01-05T16:00:00.000Z, a Monday in Europe/Warsaw, the rule's time zone, but its endDay is Tuesday. A window of working hours is on the days it names: date its endTime on a Tuesday, such as 2026-01-06T16:00:00.000Z, or set its endDay to Monday.",
    );
  });

  test("a day that is no day of the week is refused", () => {
    expect(
      refusalOf(() => {
        return create(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: weeklyJSON([
              { ...MONDAY_ON_ITS_DAY, startDay: "monday" },
            ]),
            workingHoursTimezone: WARSAW,
          }),
        );
      }),
    ).toBe(
      'workingHours.value.weeklyRestrictionTimes[0].startDay is "monday", which is not a day of the week. Write Monday, Tuesday, Wednesday, Thursday, Friday, Saturday or Sunday.',
    );
  });

  test("the hours the Dashboard's picker and its defaults write are taken as they are", () => {
    for (const zone of [WARSAW, NEW_YORK, SYDNEY, "Asia/Kolkata"]) {
      for (const hours of [
        WorkingHours.fromSimpleHours({
          days: [0, 1, 2, 3, 4],
          from: "09:00",
          to: "17:00",
          timezone: zone,
        }),
        WorkingHours.fromSimpleHours({
          days: [4, 5, 6],
          from: "22:00",
          to: "06:00",
          timezone: zone,
        }),
        WorkingHours.getDefaultHours({
          timezone: zone,
          now: new Date("2026-03-29T12:00:00Z"),
        }),
      ]) {
        const created: AlertOnCallRule = create(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: hours,
            workingHoursTimezone: zone,
          }),
        );

        expect({ zone, same: workingHoursOf(created) === hours }).toEqual({
          zone,
          same: true,
        });
      }
    }
  });

  test("the same hours sent as JSON - an API call, Terraform - are stored exactly as sent", () => {
    const sent: JSONObject = weeklyJSON([MONDAY_ON_ITS_DAY], {
      restrictionType: "Weekly",
      restictionType: "Weekly",
    });

    const created: AlertOnCallRule = create(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: sent,
        workingHoursTimezone: WARSAW,
      }),
    );

    expect(workingHoursOf(created)).toBe(sent);
  });

  test("a day left out is filled in from its time; every other key, and every time, is as sent", () => {
    const sent: JSONObject = weeklyJSON(
      [
        {
          startTime: dateTime("2026-01-09T16:00:00.000Z"),
          endTime: dateTime("2026-01-12T08:00:00.000Z"),
        },
      ],
      { restictionType: "Weekly" },
    );

    const created: AlertOnCallRule = create(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: sent,
        workingHoursTimezone: WARSAW,
      }),
    );

    expect(workingHoursOf(created)).toEqual({
      _type: "RestrictionTimes",
      value: {
        restictionType: "Weekly",
        dayRestrictionTimes: null,
        weeklyRestrictionTimes: [
          {
            startDay: "Friday",
            endDay: "Monday",
            startTime: dateTime("2026-01-09T16:00:00.000Z"),
            endTime: dateTime("2026-01-12T08:00:00.000Z"),
          },
        ],
      },
    });
    // Friday 17:00 to Monday 09:00, over the weekend, as before.
    expect(spansOf(workingHoursOf(created), WARSAW)).toBe("4 17:00-09:00");
  });

  test("hours kept on a rule that pages right away are held to their days as well: they are what it waits for once it is switched", () => {
    expect(
      refusalOf(() => {
        return create(
          rule({
            whenToPage: OnCallRuleWhenToPage.RightAway,
            workingHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
            workingHoursTimezone: WARSAW,
          }),
        );
      }),
    ).toBe(ISSUE_REFUSAL);
  });

  test("hours in no zone OneUptime knows are on no clock to hold them to: a rule that pages right away keeps them as sent", () => {
    const sent: JSONObject = weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]);

    for (const zone of [null, undefined, "Nowhere/Nothing"]) {
      const created: AlertOnCallRule = create(
        rule({
          whenToPage: OnCallRuleWhenToPage.RightAway,
          workingHours: sent,
          workingHoursTimezone: zone,
        }),
      );

      expect(workingHoursOf(created)).toBe(sent);
    }
  });

  test("a daily window has no days to hold: taken as it is", () => {
    const daily: JSONObject = {
      _type: "RestrictionTimes",
      value: {
        restrictionType: "Daily",
        dayRestrictionTimes: {
          startTime: dateTime("2026-01-07T08:00:00.000Z"),
          endTime: dateTime("2026-01-07T16:00:00.000Z"),
        },
        weeklyRestrictionTimes: [],
      },
    };

    const created: AlertOnCallRule = create(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: daily,
        workingHoursTimezone: WARSAW,
      }),
    );

    expect(workingHoursOf(created)).toBe(daily);
  });

  test("weekly windows sent as anything but a list are refused as hours that hold no window, not with a crash", () => {
    expect(
      refusalOf(() => {
        return create(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: {
              _type: "RestrictionTimes",
              value: {
                restrictionType: "Weekly",
                weeklyRestrictionTimes: { startDay: "Monday" },
              },
            },
            workingHoursTimezone: WARSAW,
          }),
        );
      }),
    ).toBe("Add at least one window of working hours.");
  });
});

describe("an update of a rule's working hours", () => {
  const storedIssueRule: AlertOnCallRule = rule({
    whenToPage: OnCallRuleWhenToPage.WorkingHours,
    workingHours: RestrictionTimes.fromJSON(
      weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
    ),
    workingHoursTimezone: WARSAW,
  });

  test("that writes all of it, on its days, reads no rule and keeps what it sent", async () => {
    const sent: JSONObject = weeklyJSON([MONDAY_ON_ITS_DAY]);

    const updated: Updated = await update(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: sent,
        workingHoursTimezone: WARSAW,
      }),
      [storedIssueRule],
    );

    expect(updated.findBy).not.toHaveBeenCalled();
    expect(workingHoursOf(updated.data)).toBe(sent);
  });

  test("that writes all of it with a day left out fills it in, reading no rule", async () => {
    const updated: Updated = await update(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: weeklyJSON([
          {
            startTime: dateTime("2026-01-05T08:00:00.000Z"),
            endTime: dateTime("2026-01-05T16:00:00.000Z"),
          },
        ]),
        workingHoursTimezone: WARSAW,
      }),
      [storedIssueRule],
    );

    expect(updated.findBy).not.toHaveBeenCalled();
    expect(
      ((workingHoursOf(updated.data) as JSONObject)["value"] as JSONObject)[
        "weeklyRestrictionTimes"
      ],
    ).toEqual([
      {
        startDay: "Monday",
        endDay: "Monday",
        startTime: dateTime("2026-01-05T08:00:00.000Z"),
        endTime: dateTime("2026-01-05T16:00:00.000Z"),
      },
    ]);
  });

  test("REGRESSION #11522: the issue's window written to a rule that does not hold it is refused", async () => {
    expect(
      await refusalOfUpdate(() => {
        return update(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
            workingHoursTimezone: WARSAW,
          }),
          [
            rule({
              whenToPage: OnCallRuleWhenToPage.WorkingHours,
              workingHours: RestrictionTimes.fromJSON(
                weeklyJSON([MONDAY_ON_ITS_DAY]),
              ),
              workingHoursTimezone: WARSAW,
            }),
          ],
        );
      }),
    ).toBe(ISSUE_REFUSAL);
  });

  test("a window the rule holds already, sent back as it is - a save that does not touch the hours - is not judged again", async () => {
    const updated: Updated = await update(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
        workingHoursTimezone: WARSAW,
      }),
      [storedIssueRule],
    );

    expect(updated.findBy).toHaveBeenCalledTimes(1);
    expect(workingHoursOf(updated.data)).toEqual(
      weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
    );
  });

  test("hours written without a zone are judged in the zone the rule has", async () => {
    expect(
      await refusalOfUpdate(() => {
        return update(
          rule({ workingHours: weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]) }),
          [
            rule({
              whenToPage: OnCallRuleWhenToPage.WorkingHours,
              workingHours: WorkingHours.getDefaultHours({ timezone: WARSAW }),
              workingHoursTimezone: WARSAW,
            }),
          ],
        );
      }),
    ).toBe(ISSUE_REFUSAL);
  });

  test("a window to check, moved to a new zone as the form moves it, is still not judged again", async () => {
    const stored: AlertOnCallRule = rule({
      whenToPage: OnCallRuleWhenToPage.WorkingHours,
      // Stored in New York, where it falls on Sunday 19:00: one to check.
      workingHours: weekly([MONDAY_ONE_IN_WARSAW]),
      workingHoursTimezone: NEW_YORK,
    });

    const moved: RestrictionTimes = WorkingHours.moveToTimezone({
      hours: weekly([MONDAY_ONE_IN_WARSAW]),
      fromTimezone: NEW_YORK,
      toTimezone: LONDON,
    })!;

    const updated: Updated = await update(
      rule({
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: moved,
        workingHoursTimezone: LONDON,
      }),
      [stored],
    );

    expect(workingHoursOf(updated.data)).toBe(moved);
    expect(spansOf(moved, LONDON)).toBe("6 19:00-03:00");
  });

  test("the same window given a new zone without being moved is judged there: Monday 01:00 in Warsaw is a Sunday in New York", async () => {
    const stored: AlertOnCallRule = rule({
      whenToPage: OnCallRuleWhenToPage.WorkingHours,
      workingHours: weekly([MONDAY_ONE_IN_WARSAW]),
      workingHoursTimezone: WARSAW,
    });

    expect(
      await refusalOfUpdate(() => {
        return update(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: weekly([MONDAY_ONE_IN_WARSAW]),
            workingHoursTimezone: NEW_YORK,
          }),
          [stored],
        );
      }),
    ).toBe(
      "workingHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-12T00:00:00.000Z, a Sunday in America/New_York, the rule's time zone, but its startDay is Monday. A window of working hours is on the days it names: date its startTime on a Monday, such as 2026-01-13T00:00:00.000Z, or set its startDay to Sunday.",
    );
  });

  test("the same hours written to rules in different zones, where a day left out reads otherwise, are refused", async () => {
    expect(
      await refusalOfUpdate(() => {
        return update(
          rule({
            workingHours: weeklyJSON([
              {
                // Monday 00:30 in Warsaw: Sunday 18:30 in New York.
                startTime: dateTime("2026-01-11T23:30:00.000Z"),
                endTime: dateTime("2026-01-12T08:00:00.000Z"),
              },
            ]),
          }),
          [
            rule({
              workingHours: WorkingHours.getDefaultHours({ timezone: WARSAW }),
              workingHoursTimezone: WARSAW,
            }),
            rule({
              workingHours: WorkingHours.getDefaultHours({
                timezone: NEW_YORK,
              }),
              workingHoursTimezone: NEW_YORK,
            }),
          ],
        );
      }),
    ).toBe(WORKING_HOURS_IN_DIFFERENT_ZONES_MESSAGE);
  });
});

describe("a new time zone written alone keeps a rule's hours on the clock", () => {
  test("Monday to Friday, 09:00 to 17:00 in Warsaw is Monday to Friday, 09:00 to 17:00 in New York, and pages there", async () => {
    const hours: RestrictionTimes = WorkingHours.fromSimpleHours({
      days: [0, 1, 2, 3, 4],
      from: "09:00",
      to: "17:00",
      timezone: WARSAW,
    });

    const updated: Updated = await update(
      rule({ workingHoursTimezone: NEW_YORK }),
      [
        rule({
          whenToPage: OnCallRuleWhenToPage.WorkingHours,
          workingHours: hours,
          workingHoursTimezone: WARSAW,
        }),
      ],
    );

    const moved: unknown = workingHoursOf(updated.data);

    expect(spansOf(moved, NEW_YORK)).toBe("0,1,2,3,4 09:00-17:00");
    expect(
      (moved as RestrictionTimes).weeklyRestrictionTimes.map(
        (window: WeeklyResctriction): string => {
          return `${window.startDay}-${window.endDay}`;
        },
      ),
    ).toEqual([
      "Monday-Monday",
      "Tuesday-Tuesday",
      "Wednesday-Wednesday",
      "Thursday-Thursday",
      "Friday-Friday",
    ]);
    expect(
      WorkingHours.getNextStart({
        hours: moved as RestrictionTimes,
        timezone: NEW_YORK,
        at: at("2026-11-28 12:00", NEW_YORK),
      })?.toISOString(),
    ).toBe(at("2026-11-30 09:00", NEW_YORK).toISOString());
  });

  test("a rule's hours that were in no zone keep their moments when it gets its first", async () => {
    const updated: Updated = await update(
      rule({ workingHoursTimezone: NEW_YORK }),
      [
        rule({
          whenToPage: OnCallRuleWhenToPage.RightAway,
          workingHours: WorkingHours.getDefaultHours({ timezone: WARSAW }),
          workingHoursTimezone: null,
        }),
      ],
    );

    expect(workingHoursOf(updated.data)).toBeUndefined();
  });

  test("a rule with no hours, or whose zone does not change, has nothing to move", async () => {
    for (const stored of [
      rule({ workingHours: null, workingHoursTimezone: WARSAW }),
      rule({
        workingHours: WorkingHours.getDefaultHours({ timezone: NEW_YORK }),
        workingHoursTimezone: NEW_YORK,
      }),
    ]) {
      const updated: Updated = await update(
        rule({ workingHoursTimezone: NEW_YORK }),
        [stored],
      );

      expect(workingHoursOf(updated.data)).toBeUndefined();
    }
  });

  test("rules whose hours would move to different hours are refused, to be changed one at a time; rules with the same hours move together", async () => {
    expect(
      await refusalOfUpdate(() => {
        return update(rule({ workingHoursTimezone: NEW_YORK }), [
          rule({
            workingHours: WorkingHours.getDefaultHours({ timezone: WARSAW }),
            workingHoursTimezone: WARSAW,
          }),
          rule({
            workingHours: WorkingHours.fromSimpleHours({
              days: [5, 6],
              from: "10:00",
              to: "14:00",
              timezone: WARSAW,
            }),
            workingHoursTimezone: WARSAW,
          }),
        ]);
      }),
    ).toBe(WORKING_HOURS_ZONE_CHANGE_DIFFERS_MESSAGE);

    const same: RestrictionTimes = WorkingHours.fromSimpleHours({
      days: [5, 6],
      from: "10:00",
      to: "14:00",
      timezone: WARSAW,
    });

    const updated: Updated = await update(
      rule({ workingHoursTimezone: NEW_YORK }),
      [
        rule({ workingHours: same, workingHoursTimezone: WARSAW }),
        rule({ workingHours: same, workingHoursTimezone: WARSAW }),
      ],
    );

    expect(spansOf(workingHoursOf(updated.data), NEW_YORK)).toBe(
      "5,6 10:00-14:00",
    );
  });

  test("a window to check moves keeping where it pages on the clock, its days as they were written", async () => {
    const updated: Updated = await update(
      rule({ workingHoursTimezone: LONDON }),
      [
        rule({
          whenToPage: OnCallRuleWhenToPage.WorkingHours,
          workingHours: weekly([MONDAY_ONE_IN_WARSAW]),
          workingHoursTimezone: NEW_YORK,
        }),
      ],
    );

    const moved: RestrictionTimes = workingHoursOf(
      updated.data,
    ) as RestrictionTimes;

    expect(spansOf(moved, LONDON)).toBe("6 19:00-03:00");
    expect(moved.weeklyRestrictionTimes[0]!.startDay).toBe(DayOfWeek.Monday);
  });
});

describe("working hours across midnight, from Sunday into Monday, and on the weeks the clocks change", () => {
  test.each([
    [
      "Friday 22:00 to Saturday 06:00 in New York, the week it springs forward",
      NEW_YORK,
      "Friday",
      "2026-03-06 22:00",
      "Saturday",
      "2026-03-07 06:00",
    ],
    [
      "Saturday 22:00 to Sunday 06:00 in New York, across its change",
      NEW_YORK,
      "Saturday",
      "2026-03-07 22:00",
      "Sunday",
      "2026-03-08 06:00",
    ],
    [
      "Saturday 22:00 to Sunday 06:00 in Warsaw, across its autumn change",
      WARSAW,
      "Saturday",
      "2026-10-24 22:00",
      "Sunday",
      "2026-10-25 06:00",
    ],
    [
      "Sunday 22:00 to Monday 06:00 in New York, over the week's end the night it springs forward",
      NEW_YORK,
      "Sunday",
      "2026-03-08 22:00",
      "Monday",
      "2026-03-09 06:00",
    ],
    [
      "Saturday 23:00 to Sunday 07:00 in Warsaw, across its spring change",
      WARSAW,
      "Saturday",
      "2026-03-28 23:00",
      "Sunday",
      "2026-03-29 07:00",
    ],
    [
      "Saturday 20:00 to Sunday 04:00 in Sydney, across its autumn change",
      SYDNEY,
      "Saturday",
      "2026-04-04 20:00",
      "Sunday",
      "2026-04-05 04:00",
    ],
    [
      "Saturday 23:00 to Sunday 08:00 in Sydney, across its spring change",
      SYDNEY,
      "Saturday",
      "2026-10-03 23:00",
      "Sunday",
      "2026-10-04 08:00",
    ],
  ])(
    "%s: dated on its days, taken",
    (
      _name: string,
      zone: string,
      startDay: string,
      start: string,
      endDay: string,
      end: string,
    ) => {
      const sent: JSONObject = weeklyJSON([
        {
          startDay: startDay,
          endDay: endDay,
          startTime: dateTime(at(start, zone).toISOString()),
          endTime: dateTime(at(end, zone).toISOString()),
        },
      ]);

      const created: AlertOnCallRule = create(
        rule({
          whenToPage: OnCallRuleWhenToPage.WorkingHours,
          workingHours: sent,
          workingHoursTimezone: zone,
        }),
      );

      expect(workingHoursOf(created)).toBe(sent);
    },
  );

  test("Sunday 22:00 to Monday 06:00, named Monday to Monday: its start is a Sunday, and is refused for it", () => {
    expect(
      refusalOf(() => {
        return create(
          rule({
            whenToPage: OnCallRuleWhenToPage.WorkingHours,
            workingHours: weeklyJSON([
              {
                startDay: "Monday",
                endDay: "Monday",
                startTime: dateTime(
                  at("2026-10-25 22:00", WARSAW).toISOString(),
                ),
                endTime: dateTime(at("2026-10-26 06:00", WARSAW).toISOString()),
              },
            ]),
            workingHoursTimezone: WARSAW,
          }),
        );
      }),
    ).toContain(
      "a Sunday in Europe/Warsaw, the rule's time zone, but its startDay is Monday",
    );
  });

  test("the time a refusal offers lands on the named day at the time sent, even where that day's clock skips it: 02:30 on New York's spring-forward Sunday", () => {
    const message: string = refusalOf(() => {
      return create(
        rule({
          whenToPage: OnCallRuleWhenToPage.WorkingHours,
          workingHours: weeklyJSON([
            {
              startDay: "Sunday",
              endDay: "Sunday",
              // Saturday 2026-03-07 02:30 in New York.
              startTime: dateTime(
                at("2026-03-07 02:30", NEW_YORK).toISOString(),
              ),
              endTime: dateTime(at("2026-03-08 06:00", NEW_YORK).toISOString()),
            },
          ]),
          workingHoursTimezone: NEW_YORK,
        }),
      );
    });

    const offered: string = message.match(/such as ([^,]+), or/)![1]!;

    expect(moment.tz(offered, NEW_YORK).format("dddd HH:mm")).toBe(
      "Sunday 02:30",
    );
  });

  test("hours dated in summer, judged in a rule's zone in winter, are on the same days", () => {
    for (const zone of [WARSAW, NEW_YORK, SYDNEY]) {
      const sent: JSONObject = weeklyJSON([
        {
          startDay: "Wednesday",
          endDay: "Wednesday",
          startTime: dateTime(at("2026-07-15 09:00", zone).toISOString()),
          endTime: dateTime(at("2026-07-15 17:00", zone).toISOString()),
        },
      ]);

      expect(
        workingHoursOf(
          create(
            rule({
              whenToPage: OnCallRuleWhenToPage.WorkingHours,
              workingHours: sent,
              workingHoursTimezone: zone,
            }),
          ),
        ),
      ).toBe(sent);
    }
  });
});

describe("what pages: the issue's window held its page until Wednesday, and pages on Monday once on its day", () => {
  const issueHours: RestrictionTimes = RestrictionTimes.fromJSON(
    weeklyJSON([MONDAY_DATED_ON_A_WEDNESDAY]),
  );

  function holdFrom(hours: RestrictionTimes, local: string): string | null {
    const hold: OnCallRulePagingHold | null = OnCallRulePagingHoldUtil.getHold(
      {
        whenToPage: OnCallRuleWhenToPage.WorkingHours,
        workingHours: hours,
        workingHoursTimezone: WARSAW,
      },
      at(local, WARSAW),
    );

    return hold
      ? moment.tz(hold.pagingStartsAt, WARSAW).format("dddd YYYY-MM-DD HH:mm")
      : null;
  }

  test("on the old code, stored as written: an alert on Sunday night waited for Wednesday, and Monday paged nobody at 10:00", () => {
    expect(holdFrom(issueHours, "2026-11-29 23:00")).toBe(
      "Wednesday 2026-12-02 09:00",
    );
    expect(holdFrom(issueHours, "2026-11-30 10:00")).toBe(
      "Wednesday 2026-12-02 09:00",
    );
  });

  test("moved onto its days by the upgrade's rule, it pages Monday 09:00, and right away on Monday at 10:00", () => {
    const repaired: RestrictionTimes = weekly(
      WeeklyWindowDays.getStoredWindowsRepair(issueHours, WARSAW).windows,
    );

    expect(holdFrom(repaired, "2026-11-29 23:00")).toBe(
      "Monday 2026-11-30 09:00",
    );
    expect(holdFrom(repaired, "2026-11-30 10:00")).toBeNull();
  });
});
