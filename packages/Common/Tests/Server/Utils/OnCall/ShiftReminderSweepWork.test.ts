import OnCallShiftMaterializer, {
  MaterializeResult,
} from "../../../../Server/Utils/OnCall/OnCallShiftMaterializer";
import PendingInviteeProfiles from "../../../../Server/Utils/TeamMember/PendingInviteeProfiles";
import OneUptimeDate from "../../../../Types/Date";
import EventInterval from "../../../../Types/Events/EventInterval";
import ObjectID from "../../../../Types/ObjectID";
import LayerUtil from "../../../../Types/OnCallDutyPolicy/Layer";
import { MaterializedShift } from "../../../../Types/OnCallDutyPolicy/MaterializedShift";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "../../../../Types/OnCallDutyPolicy/RestrictionTimes";
import RotationMemory from "../../../../Types/OnCallDutyPolicy/RotationMemory";
import {
  businessHoursRestriction,
  noRestriction,
  rotation,
  tzInstant,
} from "../../../Types/OnCallDutyPolicy/CalendarFeedTestFixtures";
import {
  FakeDb,
  emptyDb,
  installFakeDb,
  makeAttachment,
  makeLayer,
  makeLayerUser,
  makeOverride,
  makeProject,
  makeSchedule,
  makeUser,
  oid,
} from "./OnCallResolverTestHarness";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";

/*
 * THE SHIFT REMINDERS' SWEEP OVER ONE CUSTOMER'S SCHEDULES (#13532).
 *
 * OnCallDutySchedule:SendShiftReminders held the event loop for about two
 * seconds every five minutes on seven schedules: every sweep walked each
 * restricted layer's turns from the layer's start, and cut every turn of
 * a window five weeks wide, again. This is their setup - seven schedules in
 * Los Angeles; eleven layers, eight weekly and three daily, started between
 * 16 August and 28 September 2026; office-hours restrictions on nine of
 * them, a weekend on one, none on one; twenty overrides; reminders a day
 * ahead - swept as the job sweeps it, through the materializer and the
 * real resolver.
 *
 * The work is counted in calls of getEventsByDailyRestriction, the cut of
 * one restriction window from one turn, the unit every restriction time is
 * worked out in. Never in time, which a busy machine stretches.
 */

const TZ: string = "America/Los_Angeles";
const PROJECT: string = "project-1";

// Wednesday 9 December 2026, 19:31 in Los Angeles: a sweep the customer timed.
const NOW: Date = new Date("2026-12-10T03:31:18.000Z");

// The reminders are a day ahead: the window reaches the lead and half an hour.
const WINDOW_MINUTES: number = 24 * 60 + 30;

const WEEK_IN_DAYS: number = 7;

function asStored(restrictionTimes: RestrictionTimes): RestrictionTimes {
  return RestrictionTimes.fromJSON(
    JSON.parse(JSON.stringify(restrictionTimes.toDatabaseJSON())),
  );
}

// Monday to Friday, 09:00 to 17:00, as it is stored.
function officeHours(): RestrictionTimes {
  return asStored(businessHoursRestriction(TZ));
}

// Friday 17:00 to Monday 09:00, as it is stored.
function weekend(): RestrictionTimes {
  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  const startTime: Date = tzInstant("2026-01-09 17:00", TZ);
  const endTime: Date = tzInstant("2026-01-12 09:00", TZ);
  const window: WeeklyResctriction = {
    startDay: OneUptimeDate.getDayOfWeek(startTime, TZ),
    endDay: OneUptimeDate.getDayOfWeek(endTime, TZ),
    startTime,
    endTime,
  };

  restrictionTimes.restrictionType = RestrictionType.Weekly;
  restrictionTimes.weeklyRestrictionTimes = [window];

  return asStored(restrictionTimes);
}

interface LayerSpec {
  id: string;
  start: string;
  interval: EventInterval;
  restrictionTimes: () => RestrictionTimes;
  people: Array<string>;
}

const CUSTOMER_SCHEDULES: Array<Array<LayerSpec>> = [
  [
    {
      id: "s1-daily",
      start: "2026-09-08 09:00",
      interval: EventInterval.Day,
      restrictionTimes: officeHours,
      people: ["a1", "a2", "a3", "a4"],
    },
    {
      id: "s1-weekly",
      start: "2026-08-16 09:00",
      interval: EventInterval.Week,
      restrictionTimes: officeHours,
      people: ["u1"],
    },
  ],
  [
    {
      id: "s2-daily",
      start: "2026-09-28 09:00",
      interval: EventInterval.Day,
      restrictionTimes: officeHours,
      people: ["b1", "b2", "b3", "b4"],
    },
    {
      id: "s2-weekly",
      start: "2026-08-23 09:00",
      interval: EventInterval.Week,
      restrictionTimes: officeHours,
      people: ["u2"],
    },
  ],
  [
    {
      id: "s3-weekly",
      start: "2026-08-30 09:00",
      interval: EventInterval.Week,
      restrictionTimes: officeHours,
      people: ["u3"],
    },
    {
      id: "s3-daily",
      start: "2026-09-14 09:00",
      interval: EventInterval.Day,
      restrictionTimes: noRestriction,
      people: ["c1"],
    },
  ],
  [
    {
      id: "s4-weekly",
      start: "2026-09-06 09:00",
      interval: EventInterval.Week,
      restrictionTimes: officeHours,
      people: ["u4"],
    },
    {
      id: "s4-weekend",
      start: "2026-08-21 17:00",
      interval: EventInterval.Week,
      restrictionTimes: weekend,
      people: ["u5"],
    },
  ],
  [
    {
      id: "s5-weekly",
      start: "2026-09-13 09:00",
      interval: EventInterval.Week,
      restrictionTimes: officeHours,
      people: ["u6"],
    },
  ],
  [
    {
      id: "s6-weekly",
      start: "2026-09-20 09:00",
      interval: EventInterval.Week,
      restrictionTimes: officeHours,
      people: ["u7"],
    },
  ],
  [
    {
      id: "s7-weekly",
      start: "2026-09-27 09:00",
      interval: EventInterval.Week,
      restrictionTimes: officeHours,
      people: [],
    },
  ],
];

/*
 * The customer's database, every layer started `weeksEarlier` weeks before
 * it was: the same days of the week and times of day, older rotations.
 */
function customerDb(weeksEarlier: number = 0): {
  db: FakeDb;
  scheduleIds: Array<ObjectID>;
} {
  const db: FakeDb = emptyDb();
  const scheduleIds: Array<ObjectID> = [];
  const everybody: Set<string> = new Set<string>();

  db.projects.push(makeProject({ id: PROJECT, name: "Acme" }));

  CUSTOMER_SCHEDULES.forEach((layers: Array<LayerSpec>, index: number) => {
    const scheduleId: string = `schedule-${index + 1}`;

    scheduleIds.push(oid(scheduleId));
    db.schedules.push(
      makeSchedule({ id: scheduleId, projectId: PROJECT, timezone: TZ }),
    );
    db.attachments.push(
      makeAttachment({
        id: `attachment-${index + 1}`,
        scheduleId,
        projectId: PROJECT,
        policyId: "policy-1",
        ruleId: `rule-${index + 1}`,
      }),
    );

    layers.forEach((spec: LayerSpec, order: number) => {
      const startsAt: Date = OneUptimeDate.addRemoveDays(
        tzInstant(spec.start, TZ),
        -weeksEarlier * WEEK_IN_DAYS,
        TZ,
      );

      db.layers.push(
        makeLayer({
          id: spec.id,
          scheduleId,
          projectId: PROJECT,
          order: order + 1,
          startsAt,
          handOffTime: OneUptimeDate.addRemoveDays(
            startsAt,
            spec.interval === EventInterval.Week ? WEEK_IN_DAYS : 1,
            TZ,
          ),
          rotation: rotation(spec.interval, 1),
          restrictionTimes: spec.restrictionTimes(),
        }),
      );

      spec.people.forEach((userId: string, position: number) => {
        everybody.add(userId);
        db.layerUsers.push(
          makeLayerUser({
            id: `${spec.id}-${userId}`,
            scheduleId,
            layerId: spec.id,
            projectId: PROJECT,
            userId,
            order: position + 1,
          }),
        );
      });
    });
  });

  for (const userId of everybody) {
    db.users.push(makeUser({ id: userId, name: userId, timezone: TZ }));
  }

  // Twenty overrides through the fortnight around the sweeps.
  const people: Array<string> = Array.from(everybody);

  for (let index: number = 0; index < 20; index++) {
    const startsAt: Date = OneUptimeDate.addRemoveHours(
      new Date("2026-11-25T17:00:00.000Z"),
      index * 30,
    );

    db.overrides.push(
      makeOverride({
        id: `override-${index + 1}`,
        projectId: PROJECT,
        overrideUserId: people[index % people.length]!,
        routeAlertsToUserId:
          index % 4 === 3 ? null : people[(index + 3) % people.length]!,
        startsAt,
        endsAt: OneUptimeDate.addRemoveHours(startsAt, 20),
      }),
    );
  }

  return { db, scheduleIds };
}

let cuts: SpyInstance<typeof LayerUtil.prototype.getEventsByDailyRestriction>;

// The sweep's materialization at `now`, and the cuts it made.
async function sweep(
  scheduleIds: Array<ObjectID>,
  now: Date,
): Promise<{ shifts: Array<string>; truncated: boolean; work: number }> {
  cuts.mockClear();

  const result: MaterializeResult =
    await OnCallShiftMaterializer.materializeForSchedules({
      scheduleIds,
      windowStart: now,
      windowEnd: OneUptimeDate.addRemoveMinutes(now, WINDOW_MINUTES),
      now,
    });

  return {
    shifts: result.shifts.map((shift: MaterializedShift): string => {
      return `${shift.scheduleId} ${shift.userId} ${shift.start.toISOString()} ${shift.end.toISOString()} ${shift.layerId ?? ""} ${JSON.stringify(shift.override ?? null)}`;
    }),
    truncated: result.truncated,
    work: cuts.mock.calls.length,
  };
}

async function sweepWithoutMemory(
  scheduleIds: Array<ObjectID>,
  now: Date,
): Promise<{ shifts: Array<string>; truncated: boolean; work: number }> {
  RotationMemory.setEnabled(false);

  try {
    return await sweep(scheduleIds, now);
  } finally {
    RotationMemory.setEnabled(true);
  }
}

function minutesAfter(date: Date, minutes: number): Date {
  return OneUptimeDate.addRemoveMinutes(date, minutes);
}

/*
 * What one sweep may cut once the memory has the layers: the two turns of
 * each restricted layer that the window cuts short - its first and its
 * last, which move with the window - window by window of its restriction:
 * office hours have five, the weekend's one window wraps round the week
 * and is cut in two. Every other turn, and the walk to the window, is
 * read from the memory.
 */
const OFFICE_HOURS_LAYERS_WITH_PEOPLE: number = 8;
const MOST_A_SWEEP_CUTS: number =
  OFFICE_HOURS_LAYERS_WITH_PEOPLE * 2 * 5 + 1 * 2 * 2;

describe("the shift reminders' sweep over the customer's schedules (#13532)", () => {
  beforeEach(() => {
    RotationMemory.setEnabled(true);
    RotationMemory.clear();

    jest
      .spyOn(PendingInviteeProfiles, "readWithheldProfilesInProject")
      .mockResolvedValue(new Map() as never);

    cuts = jest.spyOn(LayerUtil.prototype, "getEventsByDailyRestriction");
  });

  afterEach(() => {
    RotationMemory.clear();
    jest.restoreAllMocks();
  });

  test("every five minutes, the same shifts as the engine works out without its memory", async () => {
    const { db, scheduleIds } = customerDb();
    installFakeDb(db);

    const comparedAt: Set<number> = new Set<number>([0, 5, 30, 60]);

    for (let minutes: number = 0; minutes <= 60; minutes += 5) {
      const now: Date = minutesAfter(NOW, minutes);
      const remembered: { shifts: Array<string>; truncated: boolean } =
        await sweep(scheduleIds, now);

      expect(remembered.truncated).toBe(false);
      expect(remembered.shifts.length).toBeGreaterThan(0);

      if (comparedAt.has(minutes)) {
        const workedOut: { shifts: Array<string>; truncated: boolean } =
          await sweepWithoutMemory(scheduleIds, now);

        expect(remembered.shifts).toEqual(workedOut.shifts);
        expect(remembered.truncated).toBe(workedOut.truncated);
      }
    }

    // A day on, and a week on: the windows the memory has not seen.
    for (const minutes of [24 * 60, 8 * 24 * 60]) {
      const now: Date = minutesAfter(NOW, minutes);

      expect((await sweep(scheduleIds, now)).shifts).toEqual(
        (await sweepWithoutMemory(scheduleIds, now)).shifts,
      );
    }
  }, 120000);

  test("five minutes on, a sweep cuts only the turns the window cuts short - however old the layers are", async () => {
    const youngDb: { db: FakeDb; scheduleIds: Array<ObjectID> } = customerDb();
    const oldDb: { db: FakeDb; scheduleIds: Array<ObjectID> } = customerDb(
      2 * 52,
    );

    const workOfSweeps: (customer: {
      db: FakeDb;
      scheduleIds: Array<ObjectID>;
    }) => Promise<{ first: number; then: Array<number> }> = async (customer: {
      db: FakeDb;
      scheduleIds: Array<ObjectID>;
    }): Promise<{ first: number; then: Array<number> }> => {
      RotationMemory.clear();
      installFakeDb(customer.db);

      const first: number = (await sweep(customer.scheduleIds, NOW)).work;
      const then: Array<number> = [];

      for (let minutes: number = 5; minutes <= 60; minutes += 5) {
        then.push(
          (await sweep(customer.scheduleIds, minutesAfter(NOW, minutes))).work,
        );
      }

      return { first, then };
    };

    const young: { first: number; then: Array<number> } =
      await workOfSweeps(youngDb);
    const old: { first: number; then: Array<number> } =
      await workOfSweeps(oldDb);

    // Without the memory, every sweep cut what the first one does, and more.
    installFakeDb(youngDb.db);
    const withoutMemory: number = (
      await sweepWithoutMemory(youngDb.scheduleIds, minutesAfter(NOW, 5))
    ).work;

    expect(withoutMemory).toBeGreaterThan(young.first);

    // The first sweep after a start walks each layer once: the older, the longer.
    expect(old.first).toBeGreaterThan(young.first);

    // Then every sweep costs the same, whatever the layers' age...
    expect(old.then).toEqual(young.then);

    // ...and only the turns the window cuts short.
    for (const work of young.then) {
      expect(work).toBeLessThanOrEqual(MOST_A_SWEEP_CUTS);
      expect(work * 10).toBeLessThan(withoutMemory);
    }
  }, 120000);
});
