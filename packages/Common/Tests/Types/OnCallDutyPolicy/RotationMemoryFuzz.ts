import moment from "moment-timezone";
import CalendarEvent from "../../../Types/Calendar/CalendarEvent";
import OneUptimeDate from "../../../Types/Date";
import EventInterval from "../../../Types/Events/EventInterval";
import Recurring from "../../../Types/Events/Recurring";
import LayerUtil, {
  ExpandedLayers,
  LayerEventsResult,
  LayerProps,
} from "../../../Types/OnCallDutyPolicy/Layer";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "../../../Types/OnCallDutyPolicy/RestrictionTimes";
import RotationMemory from "../../../Types/OnCallDutyPolicy/RotationMemory";
import ScheduleResolution from "../../../Types/OnCallDutyPolicy/ScheduleResolution";
import { rotation, user } from "./CalendarFeedTestFixtures";

/*
 * RANDOM SCHEDULES, EXPANDED WITH THE ENGINE'S MEMORY AND WITHOUT IT
 * (#13532).
 *
 * With RotationMemory on, the engine goes on from where it remembers a
 * layer's rotation had got to, and reads the turns it cut before; off, it
 * works everything out from each layer's start, as it always did. A run
 * here makes random layers - every kind of rotation, restriction and zone,
 * young and old - and expands them over a run of windows that moves as the
 * shift reminders' sweep moves (five minutes at a time), and as a person
 * paging through a calendar does (by hours, days and weeks, and back): each
 * expansion with the memory the run has built so far, and again without
 * any. The two must be the same to the millisecond, and in who is on call,
 * whose turn it is and where each turn starts.
 */

export const FUZZ_ZONES: ReadonlyArray<string | undefined> = [
  undefined,
  "UTC",
  "America/Los_Angeles",
  "America/New_York",
  "America/Sao_Paulo",
  "Europe/Berlin",
  "Europe/London",
  "Asia/Kolkata",
  "Australia/Lord_Howe",
  "Pacific/Chatham",
  "Antarctica/Troll",
];

const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

// A small, seeded generator (mulberry32): the same seed, the same run.
export class FuzzRandom {
  private state: number;

  public constructor(seed: number) {
    this.state = seed >>> 0;
  }

  public next(): number {
    this.state = (this.state + 0x6d2b79f5) >>> 0;
    let t: number = this.state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  }

  // A whole number from min to max, both included.
  public int(min: number, max: number): number {
    return min + Math.floor(this.next() * (max - min + 1));
  }

  public pick<T>(items: ReadonlyArray<T>): T {
    return items[this.int(0, items.length - 1)] as T;
  }

  public chance(probability: number): boolean {
    return this.next() < probability;
  }
}

// `wall` ("YYYY-MM-DD HH:mm") on the clock of `zone`, or of the process.
function onClock(wall: string, zone: string | undefined): Date {
  return zone ? moment.tz(wall, zone).toDate() : moment(wall).toDate();
}

function twoDigits(value: number): string {
  return String(value).padStart(2, "0");
}

function randomTime(random: FuzzRandom): string {
  return `${twoDigits(random.int(0, 23))}:${twoDigits(
    random.pick([0, 0, 0, 15, 30, 45, random.int(0, 59)]),
  )}`;
}

// Stored restriction times are read back from their JSON (fromJSON).
function asStored(restrictionTimes: RestrictionTimes): RestrictionTimes {
  return RestrictionTimes.fromJSON(
    JSON.parse(JSON.stringify(restrictionTimes.toDatabaseJSON())),
  );
}

export function randomRestriction(
  random: FuzzRandom,
  zone: string | undefined,
): { restrictionTimes: RestrictionTimes; text: string } {
  const restrictionTimes: RestrictionTimes = new RestrictionTimes();
  const kind: number = random.next();

  if (kind < 0.2) {
    restrictionTimes.restrictionType = RestrictionType.None;
    return { restrictionTimes, text: "none" };
  }

  if (kind < 0.42) {
    const start: string = randomTime(random);
    // Overnight, empty and ordinary windows of the day alike.
    const end: string = random.chance(0.1) ? start : randomTime(random);

    restrictionTimes.restrictionType = RestrictionType.Daily;
    restrictionTimes.dayRestrictionTimes = {
      startTime: onClock(`2026-01-05 ${start}`, zone),
      endTime: onClock(`2026-01-05 ${end}`, zone),
    };

    const stored: boolean = random.chance(0.3);

    return {
      restrictionTimes: stored ? asStored(restrictionTimes) : restrictionTimes,
      text: `daily ${start}-${end}${stored ? " (stored)" : ""}`,
    };
  }

  restrictionTimes.restrictionType = RestrictionType.Weekly;

  const windows: Array<WeeklyResctriction> = [];
  const texts: Array<string> = [];
  const count: number = random.pick([0, 1, 1, 2, 3, 5, 5]);
  const businessHours: boolean = count === 5 && random.chance(0.6);

  for (let index: number = 0; index < count; index++) {
    // In the week of Monday 2026-01-05.
    const startDay: number = businessHours ? index : random.int(0, 6);
    const startWall: string = businessHours
      ? `2026-01-${twoDigits(5 + startDay)} 09:00`
      : `2026-01-${twoDigits(5 + startDay)} ${randomTime(random)}`;
    const startTime: Date = onClock(startWall, zone);
    const lengthInMinutes: number = businessHours
      ? 8 * 60
      : random.pick([
          30,
          8 * 60,
          random.int(1, 24 * 60),
          random.int(1, 7 * 24 * 60 - 1),
        ]);
    const endTime: Date = zone
      ? moment.tz(startTime, zone).add(lengthInMinutes, "minutes").toDate()
      : moment(startTime).add(lengthInMinutes, "minutes").toDate();

    const window: WeeklyResctriction = {
      startDay: OneUptimeDate.getDayOfWeek(startTime, zone),
      endDay: OneUptimeDate.getDayOfWeek(endTime, zone),
      startTime: startTime,
      endTime: endTime,
    };

    // Now and then a day that is not the day of its time, as old rows hold.
    if (random.chance(0.08)) {
      window.endDay = OneUptimeDate.getDayOfWeek(
        new Date(endTime.getTime() + random.int(1, 6) * DAY),
        zone,
      );
    }

    windows.push(window);
    texts.push(
      `${window.startDay} ${startTime.toISOString()} -> ${window.endDay} ${endTime.toISOString()}`,
    );
  }

  restrictionTimes.weeklyRestrictionTimes = windows;

  const stored: boolean = random.chance(0.5);

  return {
    restrictionTimes: stored ? asStored(restrictionTimes) : restrictionTimes,
    text: `weekly [${texts.join("; ")}]${stored ? " (stored)" : ""}`,
  };
}

interface RotationKind {
  intervalType: EventInterval;
  intervalCount: number;
  // How old a layer of it may be: its walk is long enough, not too long to test.
  maxAgeInDays: number;
  // About how long one of its turns is.
  periodInMs: number;
}

/*
 * The rotations of one schedule: hours and days, or days and longer - so a
 * window wide enough for a layer of years is not stepped through an hour
 * at a time, which would test nothing more, and slowly.
 */
export enum RotationFamily {
  Short = "short",
  Long = "long",
}

function randomRotationKind(
  random: FuzzRandom,
  family: RotationFamily,
): RotationKind {
  const intervalType: EventInterval =
    family === RotationFamily.Short
      ? random.pick([EventInterval.Hour, EventInterval.Hour, EventInterval.Day])
      : random.pick([
          EventInterval.Day,
          EventInterval.Week,
          EventInterval.Week,
          EventInterval.Month,
          EventInterval.Year,
        ]);

  switch (intervalType) {
    case EventInterval.Hour: {
      const count: number = random.pick([1, 2, 3, 8, 12]);
      return {
        intervalType,
        intervalCount: count,
        maxAgeInDays: 3,
        periodInMs: count * HOUR,
      };
    }
    case EventInterval.Day: {
      const count: number = random.pick([1, 1, 2, 3]);
      return {
        intervalType,
        intervalCount: count,
        maxAgeInDays: 30 * count,
        periodInMs: count * DAY,
      };
    }
    case EventInterval.Week: {
      const count: number = random.pick([1, 1, 2]);
      return {
        intervalType,
        intervalCount: count,
        maxAgeInDays: 200 * count,
        periodInMs: count * 7 * DAY,
      };
    }
    case EventInterval.Month: {
      const count: number = random.pick([1, 2]);
      return {
        intervalType,
        intervalCount: count,
        maxAgeInDays: 450 * count,
        periodInMs: count * 30 * DAY,
      };
    }
    default:
      return {
        intervalType: EventInterval.Year,
        intervalCount: 1,
        maxAgeInDays: 1200,
        periodInMs: 365 * DAY,
      };
  }
}

export interface FuzzLayer {
  props: LayerProps;
  text: string;
  periodInMs: number;
}

/*
 * A layer whose rotation is `age` old at `now`, on the clock of `zone`: a
 * negative age starts it after `now`.
 */
export function randomLayer(data: {
  random: FuzzRandom;
  zone: string | undefined;
  now: Date;
  name: string;
  family: RotationFamily;
}): FuzzLayer {
  const random: FuzzRandom = data.random;
  const kind: RotationKind = randomRotationKind(random, data.family);

  const ageInMs: number = random.chance(0.08)
    ? -random.int(1, 3 * 24 * 60) * MINUTE
    : random.int(0, kind.maxAgeInDays * 24 * 60) * MINUTE;

  // The day it starts, at a time of day of its own (sometimes on the hour).
  const startDay: string = moment
    .tz(new Date(data.now.getTime() - ageInMs), data.zone || "UTC")
    .format("YYYY-MM-DD");
  const startTime: string = random.chance(0.4)
    ? `${twoDigits(random.int(0, 23))}:00`
    : randomTime(random);
  const startDateTimeOfLayer: Date = onClock(
    `${startDay} ${startTime}`,
    data.zone,
  );

  const layerRotation: Recurring = rotation(
    kind.intervalType,
    kind.intervalCount,
  );

  // As a layer is made (a turn after its start), or a hand-off of its own.
  const handOffTime: Date = random.chance(0.7)
    ? Recurring.getNextDateInterval(startDateTimeOfLayer, layerRotation)
    : new Date(
        startDateTimeOfLayer.getTime() +
          random.int(
            1,
            Math.max(2, Math.floor((2 * kind.periodInMs) / MINUTE)),
          ) *
            MINUTE,
      );

  const people: number = random.pick([1, 1, 2, 3, 4]);
  const { restrictionTimes, text } = randomRestriction(random, data.zone);

  return {
    props: {
      users: Array.from({ length: people }, (_: unknown, index: number) => {
        return user(`${data.name}-person-${index + 1}`);
      }),
      startDateTimeOfLayer,
      handOffTime,
      rotation: layerRotation,
      restrictionTimes,
      timezone: data.zone,
    },
    text: `${data.name}: every ${kind.intervalCount} ${kind.intervalType} from ${startDateTimeOfLayer.toISOString()} (hand-off ${handOffTime.toISOString()}) in ${data.zone ?? "the process's zone"}, ${people} people, ${text}`,
    periodInMs: kind.periodInMs,
  };
}

// A moment of 2026 to start a run at: near a change of the clocks, or any.
export function randomNow(random: FuzzRandom, zone: string | undefined): Date {
  const changes: Array<string> = [
    "2026-03-08T10:00:00Z", // America: clocks forward
    "2026-11-01T09:00:00Z", // America: clocks back
    "2026-03-29T01:00:00Z", // Europe, Troll: forward
    "2026-10-25T01:00:00Z", // Europe, Troll: back
    "2026-04-04T15:00:00Z", // Lord Howe, Chatham: back
    "2026-10-03T15:30:00Z", // Lord Howe: forward
    "2026-09-26T14:00:00Z", // Chatham: forward
  ];

  if (random.chance(0.5)) {
    return new Date(
      new Date(random.pick(changes)).getTime() +
        random.int(-3 * 24 * 60, 3 * 24 * 60) * MINUTE +
        random.int(0, 59) * 1000,
    );
  }

  return new Date(
    Date.UTC(2026, 0, 1) +
      random.int(0, 364 * 24 * 60) * MINUTE +
      random.int(0, 59) * 1000 +
      (zone ? 0 : random.int(0, 999)),
  );
}

// Every key of every event, its dates to the millisecond.
export function describeEvents(events: Array<CalendarEvent>): Array<string> {
  return events.map((event: CalendarEvent): string => {
    const fields: Array<string> = [];

    for (const key of Object.keys(event).sort()) {
      const value: unknown = (event as unknown as Record<string, unknown>)[key];
      fields.push(
        `${key}=${value instanceof Date ? `${value.getTime()}` : JSON.stringify(value)}`,
      );
    }

    return fields.join(" ");
  });
}

export function describeExpansion(expanded: ExpandedLayers): Array<string> {
  const lines: Array<string> = [`truncated=${expanded.truncated}`];

  for (const layer of expanded.layers) {
    lines.push(`layer priority=${layer.priority}`);
    lines.push(...describeEvents(layer.events));
  }

  return lines;
}

// `work` with the engine's memory off: what the engine does without it.
export function withoutMemory<T>(work: () => T): T {
  const enabled: boolean = RotationMemory.isEnabled();

  RotationMemory.setEnabled(false);

  try {
    return work();
  } finally {
    RotationMemory.setEnabled(enabled);
  }
}

export interface FuzzWindow {
  start: Date;
  end: Date;
  maxSimulationIterations?: number | undefined;
  /*
   * Also ask each layer, from the moment the window is about, for its first
   * few turns alone - as the roster asks who is on call now.
   */
  firstEventsFrom?: { at: Date; count: number } | undefined;
}

/*
 * The windows one run expands, in order: as the reminders' sweep asks
 * (two turns of the slowest layer either side of a day), moving on five
 * minutes at a time; then by an hour, a day and a week; back by days; and
 * on by five minutes again. Now and then with a cap on the walk.
 */
export function fuzzWindows(data: {
  random: FuzzRandom;
  now: Date;
  longestPeriodInMs: number;
}): Array<FuzzWindow> {
  const random: FuzzRandom = data.random;
  const before: number = Math.max(DAY, 2 * data.longestPeriodInMs);
  const after: number =
    24 * HOUR + 30 * MINUTE + Math.max(DAY, 2 * data.longestPeriodInMs);

  const steps: Array<number> = [
    0,
    5 * MINUTE,
    5 * MINUTE,
    5 * MINUTE,
    HOUR,
    random.int(1, 3) * DAY,
    7 * DAY + random.int(0, 600) * MINUTE,
    -random.int(2, 20) * DAY,
    5 * MINUTE,
    random.int(1, 90) * MINUTE,
  ];

  const windows: Array<FuzzWindow> = [];
  let at: number = data.now.getTime();

  for (const step of steps) {
    at += step;

    const window: FuzzWindow = {
      start: new Date(at - before),
      end: new Date(at + after),
    };

    if (random.chance(0.1)) {
      window.maxSimulationIterations = random.int(1, 80);
    }

    if (random.chance(0.3)) {
      window.firstEventsFrom = { at: new Date(at), count: random.int(1, 3) };
    }

    windows.push(window);
  }

  // A window of the calendar: a week from a midnight.
  if (random.chance(0.5)) {
    const midnight: Date = moment.utc(data.now).startOf("day").toDate();
    windows.push({
      start: midnight,
      end: new Date(midnight.getTime() + 7 * DAY),
    });
  }

  return windows;
}

export interface FuzzMismatch {
  run: number;
  window: number;
  layers: Array<string>;
  start: string;
  end: string;
  withMemory: Array<string>;
  withoutMemory: Array<string>;
}

/*
 * One run: a schedule of one to three random layers in one zone, expanded
 * over fuzzWindows with the memory the run builds and without it. Returns
 * the first window the two differ in, or null, and how many windows it
 * compared.
 */
export function fuzzRun(
  seed: number,
  run: number,
): {
  mismatch: FuzzMismatch | null;
  windows: number;
} {
  const random: FuzzRandom = new FuzzRandom(seed * 7919 + run);
  const zone: string | undefined = random.pick(FUZZ_ZONES);
  const now: Date = randomNow(random, zone);
  const count: number = random.pick([1, 1, 2, 3]);
  const family: RotationFamily = random.pick([
    RotationFamily.Short,
    RotationFamily.Long,
  ]);

  const layers: Array<FuzzLayer> = [];

  for (let index: number = 0; index < count; index++) {
    layers.push(
      randomLayer({
        random,
        zone,
        now,
        name: `run${run}-layer${index + 1}`,
        family,
      }),
    );
  }

  const windows: Array<FuzzWindow> = fuzzWindows({
    random,
    now,
    longestPeriodInMs: Math.min(
      Math.max(
        ...layers.map((layer: FuzzLayer): number => {
          return layer.periodInMs;
        }),
      ),
      // A window of months would test nothing more, and slowly.
      10 * DAY,
    ),
  });

  for (let index: number = 0; index < windows.length; index++) {
    const window: FuzzWindow = windows[index]!;

    const expand: () => ExpandedLayers = (): ExpandedLayers => {
      return ScheduleResolution.expand(
        {
          layers: layers.map((layer: FuzzLayer): LayerProps => {
            return layer.props;
          }),
          calendarStartDate: window.start,
          calendarEndDate: window.end,
        },
        { maxSimulationIterations: window.maxSimulationIterations },
      );
    };

    const firstEvents: () => Array<string> = (): Array<string> => {
      const lines: Array<string> = [];
      const from: { at: Date; count: number } | undefined =
        window.firstEventsFrom;

      if (!from) {
        return lines;
      }

      for (const layer of layers) {
        const result: LayerEventsResult = new LayerUtil().getEventsWithMeta(
          {
            ...layer.props,
            calendarStartDate: from.at,
            calendarEndDate: window.end,
          },
          { getNumberOfEvents: from.count, withTurnIndex: true },
        );

        lines.push(`first ${from.count} truncated=${result.truncated}`);
        lines.push(...describeEvents(result.events));
      }

      return lines;
    };

    const remembered: Array<string> = [
      ...describeExpansion(expand()),
      ...firstEvents(),
    ];
    const workedOut: Array<string> = withoutMemory((): Array<string> => {
      return [...describeExpansion(expand()), ...firstEvents()];
    });

    if (remembered.join("\n") !== workedOut.join("\n")) {
      return {
        mismatch: {
          run,
          window: index,
          layers: layers.map((layer: FuzzLayer): string => {
            return layer.text;
          }),
          start: window.start.toISOString(),
          end: window.end.toISOString(),
          withMemory: remembered,
          withoutMemory: workedOut,
        },
        windows: index + 1,
      };
    }
  }

  return { mismatch: null, windows: windows.length };
}
