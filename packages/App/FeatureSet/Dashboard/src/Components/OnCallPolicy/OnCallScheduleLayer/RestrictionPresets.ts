import OneUptimeDate, { Moment } from "Common/Types/Date";
import DayOfWeek from "Common/Types/Day/DayOfWeek";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WeeklyWindowDays, {
  WindowOnClock,
} from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours, {
  SimpleWorkingHours,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";

/*
 * One-click active-hours presets for schedule layers.
 *
 * Choosing "Monday 09:00 to Friday 17:00" as a single weekly span puts
 * responders on call 24 hours overnight Mon–Thu. These presets build the
 * exact per-day / off-hours weekly windows on the schedule timezone's clock
 * (anchored in the non-DST week of Monday 12 January 2026, matching
 * WorkingHours.fromSimpleHours) so standard schedules take a single click
 * and never leak overnight or desync weekdays.
 */

export enum RestrictionPresetKind {
  Always = "Always",
  BusinessHours = "BusinessHours",
  WeeknightsAndWeekends = "WeeknightsAndWeekends",
  WeekdaysOnly = "WeekdaysOnly",
}

const WEEKDAYS: Array<number> = [0, 1, 2, 3, 4];

const ISO_DAYS: ReadonlyArray<DayOfWeek> = [
  DayOfWeek.Monday,
  DayOfWeek.Tuesday,
  DayOfWeek.Wednesday,
  DayOfWeek.Thursday,
  DayOfWeek.Friday,
  DayOfWeek.Saturday,
  DayOfWeek.Sunday,
];

function resolveZone(timezone: string | undefined): string {
  const candidate: string =
    timezone || OneUptimeDate.getCurrentTimezone().toString();
  return WorkingHours.isKnownTimezone(candidate) ? candidate.trim() : "UTC";
}

function buildCanonicalWindow(data: {
  startDayIndex: number;
  startHour: number;
  startMinute: number;
  endDayIndex: number;
  endHour: number;
  endMinute: number;
  timezone: string;
}): WeeklyResctriction {
  // Non-DST reference week (Monday 2026-01-12), matching WorkingHours.fromSimpleHours.
  const monday: ReturnType<typeof Moment.tz> = Moment.tz(
    { year: 2026, month: 0, date: 12 },
    data.timezone,
  );

  const atDayAndClock: (
    dayOffset: number,
    hour: number,
    minute: number,
  ) => Date = (dayOffset: number, hour: number, minute: number): Date => {
    const day: ReturnType<typeof Moment.tz> = monday
      .clone()
      .add(dayOffset, "days");

    return Moment.tz(
      {
        year: day.year(),
        month: day.month(),
        date: day.date(),
        hour: hour,
        minute: minute,
        second: 0,
        millisecond: 0,
      },
      data.timezone,
    ).toDate();
  };

  return {
    startDay: ISO_DAYS[data.startDayIndex % 7]!,
    endDay: ISO_DAYS[data.endDayIndex % 7]!,
    startTime: atDayAndClock(
      data.startDayIndex,
      data.startHour,
      data.startMinute,
    ),
    endTime: atDayAndClock(data.endDayIndex, data.endHour, data.endMinute),
  };
}

export function buildRestrictionPreset(
  preset: RestrictionPresetKind,
  timezone?: string | undefined,
): RestrictionTimes {
  const zone: string = resolveZone(timezone);

  if (preset === RestrictionPresetKind.Always) {
    const none: RestrictionTimes = new RestrictionTimes();
    none.removeAllRestrictions();
    return none;
  }

  if (preset === RestrictionPresetKind.BusinessHours) {
    return WorkingHours.fromSimpleHours({
      days: WEEKDAYS,
      from: "09:00",
      to: "17:00",
      timezone: zone,
    });
  }

  if (preset === RestrictionPresetKind.WeekdaysOnly) {
    const weekdays: RestrictionTimes = new RestrictionTimes();
    weekdays.restrictionType = RestrictionType.Weekly;
    weekdays.dayRestrictionTimes = null;
    weekdays.weeklyRestrictionTimes = [
      buildCanonicalWindow({
        startDayIndex: 0, // Monday 00:00
        startHour: 0,
        startMinute: 0,
        endDayIndex: 5, // Saturday 00:00 (covers Mon–Fri full 24h)
        endHour: 0,
        endMinute: 0,
        timezone: zone,
      }),
    ];
    return weekdays;
  }

  // Weeknights & weekends: Mon–Thu 17:00–09:00 + Fri 17:00–Mon 09:00.
  const offHours: RestrictionTimes = new RestrictionTimes();
  offHours.restrictionType = RestrictionType.Weekly;
  offHours.dayRestrictionTimes = null;
  offHours.weeklyRestrictionTimes = [
    buildCanonicalWindow({
      startDayIndex: 0,
      startHour: 17,
      startMinute: 0,
      endDayIndex: 1,
      endHour: 9,
      endMinute: 0,
      timezone: zone,
    }),
    buildCanonicalWindow({
      startDayIndex: 1,
      startHour: 17,
      startMinute: 0,
      endDayIndex: 2,
      endHour: 9,
      endMinute: 0,
      timezone: zone,
    }),
    buildCanonicalWindow({
      startDayIndex: 2,
      startHour: 17,
      startMinute: 0,
      endDayIndex: 3,
      endHour: 9,
      endMinute: 0,
      timezone: zone,
    }),
    buildCanonicalWindow({
      startDayIndex: 3,
      startHour: 17,
      startMinute: 0,
      endDayIndex: 4,
      endHour: 9,
      endMinute: 0,
      timezone: zone,
    }),
    buildCanonicalWindow({
      startDayIndex: 4,
      startHour: 17,
      startMinute: 0,
      endDayIndex: 7, // Monday 09:00
      endHour: 9,
      endMinute: 0,
      timezone: zone,
    }),
  ];
  return offHours;
}

export function detectRestrictionPreset(
  restrictionTimes: RestrictionTimes | undefined,
  timezone?: string | undefined,
): RestrictionPresetKind | null {
  if (!restrictionTimes) {
    return RestrictionPresetKind.Always;
  }

  const parsed: RestrictionTimes = RestrictionTimes.fromJSON(restrictionTimes);

  if (parsed.restrictionType === RestrictionType.None) {
    return RestrictionPresetKind.Always;
  }

  if (parsed.restrictionType !== RestrictionType.Weekly) {
    return null;
  }

  const zone: string = resolveZone(timezone);
  const simple: SimpleWorkingHours | null = WorkingHours.toSimpleHours({
    hours: parsed,
    timezone: zone,
  });

  if (
    simple &&
    simple.from === "09:00" &&
    simple.to === "17:00" &&
    simple.days.length === 5 &&
    simple.days.every((day: number, index: number): boolean => {
      return day === index;
    })
  ) {
    return RestrictionPresetKind.BusinessHours;
  }

  const windows: Array<WindowOnClock> = (parsed.weeklyRestrictionTimes || [])
    .map((window: WeeklyResctriction): WindowOnClock | null => {
      return WeeklyWindowDays.readWindowOnClock(window, zone);
    })
    .filter((window: WindowOnClock | null): window is WindowOnClock => {
      return window !== null;
    });

  // Weekdays only: single span Mon 00:00 -> Sat 00:00.
  if (
    windows.length === 1 &&
    windows[0]!.start.dayIndex === 0 &&
    windows[0]!.start.minuteOfDay === 0 &&
    windows[0]!.end.dayIndex === 5 &&
    windows[0]!.end.minuteOfDay === 0
  ) {
    return RestrictionPresetKind.WeekdaysOnly;
  }

  // Weeknights & weekends: 5 windows matching Mon–Thu 17:00->next 09:00 + Fri 17:00->Mon 09:00.
  if (windows.length === 5) {
    const expectedSignatures: Array<string> = [
      "0:1020->1:540",
      "1:1020->2:540",
      "2:1020->3:540",
      "3:1020->4:540",
      "4:1020->0:540",
    ];
    const actualSignatures: Array<string> = windows
      .map((w: WindowOnClock): string => {
        return `${w.start.dayIndex}:${w.start.minuteOfDay}->${w.end.dayIndex}:${w.end.minuteOfDay}`;
      })
      .sort();

    if (
      actualSignatures.join(",") === [...expectedSignatures].sort().join(",")
    ) {
      return RestrictionPresetKind.WeeknightsAndWeekends;
    }
  }

  return null;
}
