import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { SpyInstance } from "jest-mock";
import OneUptimeDate from "../../../Types/Date";
import EventInterval from "../../../Types/Events/EventInterval";
import { HolidayDates } from "../../../Types/OnCallDutyPolicy/HolidayCalendar";
import LayerUtil, {
  ExpandedLayers,
  LayerProps,
} from "../../../Types/OnCallDutyPolicy/Layer";
import RestrictionTimes, {
  RestrictionType,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import RotationMemory from "../../../Types/OnCallDutyPolicy/RotationMemory";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import {
  resetMomentDefaultZone,
  setMomentDefaultZone,
} from "../../Helpers/MomentDefaultZone";
import {
  businessHoursRestriction,
  dailyRestriction,
  rotation,
  tzInstant,
  user,
} from "./CalendarFeedTestFixtures";
import {
  FUZZ_ZONES,
  FuzzRandom,
  describeExpansion,
  randomNow,
  randomRestriction,
  withoutMemory,
} from "./RotationMemoryFuzz";

/*
 * THE ENGINE'S MEMORY OF ITS ROTATIONS (#13532).
 *
 * Whose turn it is in a layer with restriction times is found by walking
 * the layer's turns from its start, and the shift reminders' sweep asked
 * for it for every schedule every five minutes: its cost grew with the
 * age of every layer, and held the event loop for seconds. With
 * RotationMemory the engine goes on from where it remembers the walk had
 * got to, and reads the turns it cut before - and resolves exactly what it
 * resolved without them (here and in LayerUtilRotationMemoryDifferential).
 *
 * The work is counted in calls to getEventsByDailyRestriction - the cut of
 * one window of a restriction from one turn, the unit every restriction
 * time is worked out in - never in time, which a busy machine stretches.
 */

const TZ: string = "America/Los_Angeles";

// Thursday 10 December 2026, 03:31 in Los Angeles: when the sweep runs.
const NOW: Date = new Date("2026-12-10T11:31:18.000Z");

const MINUTE: number = 60 * 1000;
const DAY: number = 24 * 60 * MINUTE;

function people(count: number, prefix: string = "person"): LayerProps["users"] {
  return Array.from({ length: count }, (_: unknown, index: number) => {
    return user(`${prefix}-${index + 1}`);
  });
}

// A layer of daily turns from 09:00 on `startDay`, in office hours.
function officeHoursLayer(data: {
  startDay: string;
  people: number;
  restrictionTimes?: RestrictionTimes | undefined;
}): LayerProps {
  const startDateTimeOfLayer: Date = tzInstant(`${data.startDay} 09:00`, TZ);

  return {
    users: people(data.people),
    startDateTimeOfLayer,
    handOffTime: OneUptimeDate.addRemoveDays(startDateTimeOfLayer, 1, TZ),
    rotation: rotation(EventInterval.Day, 1),
    restrictionTimes: data.restrictionTimes ?? businessHoursRestriction(TZ),
    timezone: TZ,
  };
}

/*
 * The window the shift reminders' sweep expands at `at` for a schedule of
 * daily layers: two turns either side of a day, and the half hour after.
 */
function sweepWindow(at: Date): { start: Date; end: Date } {
  return {
    start: new Date(at.getTime() - 2 * DAY),
    end: new Date(at.getTime() + DAY + 30 * MINUTE + 2 * DAY),
  };
}

function expand(
  layers: Array<LayerProps>,
  window: { start: Date; end: Date },
  maxSimulationIterations?: number | undefined,
): ExpandedLayers {
  return ScheduleResolution.expand(
    {
      layers: layers,
      calendarStartDate: window.start,
      calendarEndDate: window.end,
    },
    { maxSimulationIterations },
  );
}

// The expansion with the memory, after checking it is the one without.
function expandAndCompare(
  layers: Array<LayerProps>,
  window: { start: Date; end: Date },
  maxSimulationIterations?: number | undefined,
): Array<string> {
  const remembered: Array<string> = describeExpansion(
    expand(layers, window, maxSimulationIterations),
  );

  const workedOut: Array<string> = withoutMemory((): Array<string> => {
    return describeExpansion(expand(layers, window, maxSimulationIterations));
  });

  expect(remembered).toEqual(workedOut);

  return remembered;
}

let cuts: SpyInstance<typeof LayerUtil.prototype.getEventsByDailyRestriction>;

// What an expansion cut: calls of getEventsByDailyRestriction.
function workOf(expansion: () => unknown): number {
  cuts.mockClear();
  expansion();
  return cuts.mock.calls.length;
}

// Sweeps five minutes apart: the work of each, after the first.
function sweepWork(layers: Array<LayerProps>, sweeps: number): Array<number> {
  const work: Array<number> = [];

  for (let index: number = 1; index <= sweeps; index++) {
    const at: Date = new Date(NOW.getTime() + index * 5 * MINUTE);

    work.push(
      workOf(() => {
        return expand(layers, sweepWindow(at));
      }),
    );
  }

  return work;
}

beforeEach(() => {
  RotationMemory.setEnabled(true);
  RotationMemory.clear();
  cuts = jest.spyOn(LayerUtil.prototype, "getEventsByDailyRestriction");
});

afterEach(() => {
  RotationMemory.setEnabled(true);
  RotationMemory.clear();
  resetMomentDefaultZone();
  jest.restoreAllMocks();
});

describe("a sweep's work does not grow with a layer's age", () => {
  test("five minutes on, a layer three years old costs what a layer a month old does", () => {
    const young: LayerProps = officeHoursLayer({
      startDay: "2026-11-10",
      people: 4,
    });
    const old: LayerProps = officeHoursLayer({
      startDay: "2023-12-10",
      people: 4,
    });

    // The first expansion walks from each layer's start: an old layer's walk is long.
    const firstOfYoung: number = workOf(() => {
      return expand([young], sweepWindow(NOW));
    });
    const firstOfOld: number = workOf(() => {
      return expand([old], sweepWindow(NOW));
    });

    expect(firstOfOld).toBeGreaterThan(firstOfYoung * 5);

    // And then they cost the same, and next to nothing: the window's first and last turns.
    const youngSweeps: Array<number> = sweepWork([young], 12);
    const oldSweeps: Array<number> = sweepWork([old], 12);

    expect(oldSweeps).toEqual(youngSweeps);

    for (const work of oldSweeps) {
      expect(work).toBeLessThan(firstOfYoung);
      // Two turns cut short by the window, five windows of the week each.
      expect(work).toBeLessThanOrEqual(2 * 5 * 2);
    }
  });

  test("what the sweeps resolve is what the engine resolves without its memory", () => {
    const layers: Array<LayerProps> = [
      officeHoursLayer({ startDay: "2026-09-14", people: 3 }),
      officeHoursLayer({ startDay: "2026-06-01", people: 2 }),
      {
        ...officeHoursLayer({ startDay: "2025-03-09", people: 1 }),
        restrictionTimes: dailyRestriction("22:00", "06:00", TZ),
      },
    ];

    // Through a day: every five minutes for an hour, then every three hours.
    for (let minutes: number = 0; minutes <= 24 * 60; ) {
      expandAndCompare(
        layers,
        sweepWindow(new Date(NOW.getTime() + minutes * MINUTE)),
      );

      minutes += minutes < 60 ? 5 : 180;
    }
  });

  test("with one person in a layer, not even the first expansion walks its turns' restriction times", () => {
    const work: (startDay: string) => number = (startDay: string): number => {
      RotationMemory.clear();

      return workOf(() => {
        return expand(
          [officeHoursLayer({ startDay, people: 1 })],
          sweepWindow(NOW),
        );
      });
    };

    expect(work("2021-12-10")).toBe(work("2026-11-10"));
  });

  test("a walk to a moment the memory has passed goes on from an earlier state, or from the start", () => {
    const layer: LayerProps = officeHoursLayer({
      startDay: "2025-06-02",
      people: 4,
    });

    expandAndCompare([layer], sweepWindow(NOW));
    expandAndCompare([layer], sweepWindow(new Date(NOW.getTime() - 40 * DAY)));
    expandAndCompare([layer], sweepWindow(new Date(NOW.getTime() - 400 * DAY)));
    expandAndCompare([layer], sweepWindow(new Date(NOW.getTime() + 3 * DAY)));
    expandAndCompare([layer], sweepWindow(new Date(NOW.getTime() - 3 * DAY)));
  });
});

describe("the walk's cap holds with the memory as without it", () => {
  test("a cap the remembered walk went past still stops the walk, and says so", () => {
    const layer: LayerProps = officeHoursLayer({
      startDay: "2025-12-01",
      people: 4,
    });

    // Remembers a walk of more than three hundred turns.
    expandAndCompare([layer], sweepWindow(NOW));

    const capped: Array<string> = expandAndCompare(
      [layer],
      sweepWindow(new Date(NOW.getTime() + 5 * MINUTE)),
      100,
    );

    expect(capped[0]).toBe("truncated=true");

    const uncapped: Array<string> = expandAndCompare(
      [layer],
      sweepWindow(new Date(NOW.getTime() + 10 * MINUTE)),
      400,
    );

    expect(uncapped[0]).toBe("truncated=false");
  });
});

describe("the memory never answers for a layer that has changed", () => {
  /*
   * Each change, one at a time, to a layer the memory has walked and cut:
   * what the engine resolves must be what it resolves for the changed layer
   * without any memory, and not what it resolved before the change.
   */
  function baseLayer(): LayerProps {
    return officeHoursLayer({ startDay: "2025-10-06", people: 4 });
  }

  const changes: Array<{
    name: string;
    change: (layer: LayerProps) => void;
  }> = [
    {
      name: "a window of its restriction times moved, in place",
      change: (layer: LayerProps): void => {
        const window: { startTime: Date } = layer.restrictionTimes
          .weeklyRestrictionTimes[2]! as { startTime: Date };
        window.startTime = new Date(window.startTime.getTime() + 60 * MINUTE);
      },
    },
    {
      name: "a window of its restriction times taken away, in place",
      change: (layer: LayerProps): void => {
        layer.restrictionTimes.weeklyRestrictionTimes.splice(0, 1);
      },
    },
    {
      name: "the kind of its restriction times",
      change: (layer: LayerProps): void => {
        layer.restrictionTimes.restrictionType = RestrictionType.Daily;
        layer.restrictionTimes.dayRestrictionTimes = {
          startTime: tzInstant("2026-01-05 10:00", TZ),
          endTime: tzInstant("2026-01-05 16:00", TZ),
        };
      },
    },
    {
      name: "the layer's start",
      change: (layer: LayerProps): void => {
        layer.startDateTimeOfLayer = new Date(
          layer.startDateTimeOfLayer.getTime() + DAY,
        );
      },
    },
    {
      name: "its hand-off",
      change: (layer: LayerProps): void => {
        layer.handOffTime = new Date(
          layer.handOffTime.getTime() + 3 * 60 * MINUTE,
        );
      },
    },
    {
      name: "how many days a turn is",
      change: (layer: LayerProps): void => {
        layer.rotation = rotation(EventInterval.Day, 2);
      },
    },
    {
      name: "a turn of a week instead of a day",
      change: (layer: LayerProps): void => {
        layer.rotation = rotation(EventInterval.Week, 1);
      },
    },
    {
      name: "how many people take turns",
      change: (layer: LayerProps): void => {
        layer.users = people(3);
      },
    },
  ];

  for (const { name, change } of changes) {
    test(name, () => {
      const layer: LayerProps = baseLayer();
      const window: { start: Date; end: Date } = sweepWindow(NOW);

      const before: Array<string> = expandAndCompare([layer], window);

      change(layer);

      const after: Array<string> = expandAndCompare([layer], window);

      expect(after).not.toEqual(before);
    });
  }

  test("the clock the process reckons by (moment's default zone), for a layer with no zone of its own", () => {
    const layer: LayerProps = {
      ...officeHoursLayer({ startDay: "2025-10-06", people: 4 }),
      timezone: undefined,
      restrictionTimes: dailyRestriction("09:00", "17:00", TZ),
    };
    const window: { start: Date; end: Date } = sweepWindow(NOW);

    setMomentDefaultZone("Asia/Kolkata");
    const inKolkata: Array<string> = expandAndCompare([layer], window);

    setMomentDefaultZone("Pacific/Chatham");
    const inChatham: Array<string> = expandAndCompare([layer], window);

    expect(inChatham).not.toEqual(inKolkata);

    resetMomentDefaultZone();
    expandAndCompare([layer], window);
  });

  /*
   * Read in another zone, the same instants are the same times of day but
   * where the clocks change: so the window takes in Los Angeles's change
   * of its clocks (Sunday 1 November 2026), which Kolkata does not have.
   */
  test("the schedule's zone, and layers with the same restriction times in different zones", () => {
    const restrictionTimes: RestrictionTimes = businessHoursRestriction(TZ);
    const window: { start: Date; end: Date } = sweepWindow(
      new Date("2026-11-01T12:00:00.000Z"),
    );

    const layer: LayerProps = officeHoursLayer({
      startDay: "2026-06-01",
      people: 4,
      restrictionTimes,
    });

    const inLosAngeles: Array<string> = expandAndCompare([layer], window);

    // The same restriction times, read in Kolkata by another layer...
    const inKolkata: Array<string> = expandAndCompare(
      [{ ...layer, timezone: "Asia/Kolkata" }],
      window,
    );

    expect(inKolkata).not.toEqual(inLosAngeles);

    // ...and the layer itself moved there.
    layer.timezone = "Asia/Kolkata";

    expect(expandAndCompare([layer], window)).toEqual(inKolkata);
  });
});

describe("what the engine cannot key, it does not remember", () => {
  test("when the process's zone cannot be read, nothing is remembered, and nothing changes", () => {
    const layer: LayerProps = officeHoursLayer({
      startDay: "2025-10-06",
      people: 4,
    });

    const window: { start: Date; end: Date } = sweepWindow(NOW);
    const expected: Array<string> = withoutMemory((): Array<string> => {
      return describeExpansion(expand([layer], window));
    });

    jest.spyOn(Intl, "DateTimeFormat").mockImplementation((() => {
      throw new Error("no time zone data");
    }) as never);

    expect(describeExpansion(expand([layer], window))).toEqual(expected);
    expect(RotationMemory.getSizes().checkpoints).toBe(0);
    expect(RotationMemory.getSizes().cuts).toBe(0);
  });

  test("restriction times holding something that is not plain data are not remembered", () => {
    const restrictionTimes: RestrictionTimes = businessHoursRestriction(TZ);

    (
      restrictionTimes.weeklyRestrictionTimes[0] as unknown as Record<
        string,
        unknown
      >
    )["note"] = new Map<string, string>();

    const layer: LayerProps = officeHoursLayer({
      startDay: "2025-10-06",
      people: 4,
      restrictionTimes,
    });

    expandAndCompare([layer], sweepWindow(NOW));

    expect(RotationMemory.getSizes().checkpoints).toBe(0);
    expect(RotationMemory.getSizes().cuts).toBe(0);
  });

  test("a layer with no restriction times needs no memory", () => {
    const layer: LayerProps = {
      ...officeHoursLayer({ startDay: "2025-10-06", people: 4 }),
      restrictionTimes: new RestrictionTimes(),
    };

    expandAndCompare([layer], sweepWindow(NOW));

    expect(RotationMemory.getSizes()).toEqual({
      rotations: 0,
      checkpoints: 0,
      cuts: 0,
      restrictions: 0,
    });
  });
});

describe("the memory with the engine's other paths", () => {
  test("a layer's holidays are cut out of remembered turns as from worked-out ones", () => {
    const holidays: Array<HolidayDates> = [
      { startsOn: "2026-12-10", endsOn: "2026-12-10" },
      { startsOn: "2026-12-14", endsOn: "2026-12-15" },
    ];

    const layer: LayerProps = {
      ...officeHoursLayer({ startDay: "2025-10-06", people: 3 }),
      holidays,
    };

    for (let minutes: number = 0; minutes <= 30; minutes += 5) {
      expandAndCompare(
        [layer],
        sweepWindow(new Date(NOW.getTime() + minutes * MINUTE)),
      );
    }
  });

  test("who is on call now (the first turn alone) is the same with the memory", () => {
    const layer: LayerProps = officeHoursLayer({
      startDay: "2025-09-01",
      people: 4,
    });

    for (let minutes: number = 0; minutes <= 60; minutes += 10) {
      const at: Date = new Date(NOW.getTime() + minutes * 7 * MINUTE);

      const first: () => Array<string> = (): Array<string> => {
        return new LayerUtil()
          .getEvents(
            {
              ...layer,
              calendarStartDate: at,
              calendarEndDate: new Date(at.getTime() + 30 * DAY),
            },
            { getNumberOfEvents: 1 },
          )
          .map((event: { title: string; start: Date; end: Date }) => {
            return `${event.title} ${event.start.toISOString()} ${event.end.toISOString()}`;
          });
      };

      expect(first()).toEqual(withoutMemory(first));
    }
  });
});

/*
 * What the walk asks of a turn - whether its restriction times leave any
 * time in it - is answered window by window, from the window after the one
 * the last turn had time in, and stops at the first that leaves any. The
 * engine's own internals, reached here because what they answer is too
 * rarely in doubt for whole expansions to try every case: whichever window
 * is tried first, the answer is what the turn's whole cut says.
 */
interface WalkInternals {
  timezone: string | undefined;
  expansion: {
    restrictionTimes: RestrictionTimes;
    restrictionId: number | null;
    windowsOnClock: Map<unknown, unknown>;
    nextWindowToTry: number;
  } | null;
  hasRestrictionTime(data: {
    eventStartTime: Date;
    eventEndTime: Date;
    restrictionTimes: RestrictionTimes;
  }): boolean;
  trimStartAndEndTimesBasedOnRestrictionTimes(data: {
    eventStartTime: Date;
    eventEndTime: Date;
    restrictionTimes: RestrictionTimes;
  }): Array<unknown>;
}

describe("whether a turn has time in it, as the walk asks", () => {
  test("is what the turn's whole cut says, whichever window is tried first", () => {
    const random: FuzzRandom = new FuzzRandom(13532);
    const lengths: Array<number> = [
      MINUTE,
      60 * MINUTE,
      8 * 60 * MINUTE,
      DAY,
      7 * DAY,
    ];

    let turnsWithTime: number = 0;
    let turnsWithout: number = 0;

    for (let run: number = 0; run < 200; run++) {
      const zone: string | undefined = random.pick(FUZZ_ZONES);
      const restrictionTimes: RestrictionTimes = randomRestriction(
        random,
        zone,
      ).restrictionTimes;

      const whole: WalkInternals = new LayerUtil() as unknown as WalkInternals;
      const walking: WalkInternals =
        new LayerUtil() as unknown as WalkInternals;
      const expansion: NonNullable<WalkInternals["expansion"]> = {
        restrictionTimes: restrictionTimes,
        restrictionId: null,
        windowsOnClock: new Map<unknown, unknown>(),
        nextWindowToTry: 0,
      };

      whole.timezone = zone;
      walking.timezone = zone;
      walking.expansion = expansion;

      const windows: number = (restrictionTimes.weeklyRestrictionTimes || [])
        .length;

      for (let turn: number = 0; turn < 20; turn++) {
        const start: Date = randomNow(random, zone);
        const length: number = random.chance(0.7)
          ? random.pick(lengths)
          : random.int(1, 14 * 24 * 60) * MINUTE;
        const data: {
          eventStartTime: Date;
          eventEndTime: Date;
          restrictionTimes: RestrictionTimes;
        } = {
          eventStartTime: start,
          eventEndTime: new Date(start.getTime() + length),
          restrictionTimes: restrictionTimes,
        };

        const hasTime: boolean =
          whole.trimStartAndEndTimesBasedOnRestrictionTimes(data).length > 0;

        for (let first: number = 0; first <= windows + 1; first++) {
          expansion.nextWindowToTry = first;

          expect(walking.hasRestrictionTime(data)).toBe(hasTime);
        }

        if (hasTime) {
          turnsWithTime++;
        } else {
          turnsWithout++;
        }
      }
    }

    // Both answers were asked for, many times.
    expect(turnsWithTime).toBeGreaterThan(500);
    expect(turnsWithout).toBeGreaterThan(200);
  });
});
