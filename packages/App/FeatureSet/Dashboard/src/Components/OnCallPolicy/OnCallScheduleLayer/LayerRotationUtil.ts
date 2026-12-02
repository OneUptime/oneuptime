import OneUptimeDate, { Moment } from "Common/Types/Date";
import DayOfWeek from "Common/Types/Day/DayOfWeek";
import EventInterval from "Common/Types/Events/EventInterval";
import Recurring from "Common/Types/Events/Recurring";
import PositiveNumber from "Common/Types/PositiveNumber";

/*
 * Human-friendly rotation cadence and hand-off alignment helpers for a
 * schedule layer.
 *
 * Stored layers use three fields — `rotation` (Recurring), `startsAt` (Date),
 * and `handOffTime` (Date) — where `handOffTime` must be at or after
 * `startsAt`. Instead of exposing two raw `datetime-local` inputs that make
 * "Weekly on Mondays at 09:00" error-prone, the editor asks for Cadence
 * (Daily / Weekly / Custom) + Handoff day & time and keeps `handOffTime`
 * aligned on or after `startsAt` automatically.
 */

export enum RotationCadence {
  Daily = "Daily",
  Weekly = "Weekly",
  Custom = "Custom",
}

const ISO_WEEKDAYS: ReadonlyArray<DayOfWeek> = [
  DayOfWeek.Monday,
  DayOfWeek.Tuesday,
  DayOfWeek.Wednesday,
  DayOfWeek.Thursday,
  DayOfWeek.Friday,
  DayOfWeek.Saturday,
  DayOfWeek.Sunday,
];

function resolveZone(timezone: string | undefined): string {
  return timezone || OneUptimeDate.getCurrentTimezone().toString();
}

function getIsoWeekdayForDay(day: DayOfWeek): number {
  const index: number = ISO_WEEKDAYS.indexOf(day);
  return index >= 0 ? index + 1 : 1;
}

export function getRotationCadence(
  rotation: Recurring | undefined,
): RotationCadence {
  if (!rotation) {
    return RotationCadence.Weekly;
  }

  const parsed: Recurring = Recurring.fromJSON(rotation);
  const count: number = parsed.intervalCount?.toNumber
    ? parsed.intervalCount.toNumber()
    : 1;

  if (parsed.intervalType === EventInterval.Day && count === 1) {
    return RotationCadence.Daily;
  }

  if (parsed.intervalType === EventInterval.Week && count === 1) {
    return RotationCadence.Weekly;
  }

  return RotationCadence.Custom;
}

export function getRotationForCadence(
  cadence: RotationCadence,
  current?: Recurring | undefined,
): Recurring {
  const next: Recurring = new Recurring();

  if (cadence === RotationCadence.Daily) {
    next.intervalType = EventInterval.Day;
    next.intervalCount = new PositiveNumber(1);
    return next;
  }

  if (cadence === RotationCadence.Weekly) {
    next.intervalType = EventInterval.Week;
    next.intervalCount = new PositiveNumber(1);
    return next;
  }

  if (current) {
    return Recurring.fromJSON(Recurring.fromJSON(current).toJSON());
  }

  next.intervalType = EventInterval.Week;
  next.intervalCount = new PositiveNumber(2);
  return next;
}

export function isWeeklyInterval(rotation: Recurring | undefined): boolean {
  if (!rotation) {
    return true;
  }

  return Recurring.fromJSON(rotation).intervalType === EventInterval.Week;
}

export function getHandOffDayInTimezone(
  handOffTime: Date | string | undefined,
  timezone?: string | undefined,
): DayOfWeek {
  const zone: string = resolveZone(timezone);
  const date: Date = handOffTime
    ? OneUptimeDate.fromString(handOffTime)
    : OneUptimeDate.getCurrentDate();
  const clock: ReturnType<typeof Moment.tz> = Moment.tz(date, zone);

  return ISO_WEEKDAYS[clock.isoWeekday() - 1] || DayOfWeek.Monday;
}

export function getHandOffClockPartsInTimezone(
  handOffTime: Date | string | undefined,
  timezone?: string | undefined,
): { hour: number; minute: number } {
  const zone: string = resolveZone(timezone);
  const date: Date = handOffTime
    ? OneUptimeDate.fromString(handOffTime)
    : OneUptimeDate.getCurrentDate();
  const clock: ReturnType<typeof Moment.tz> = Moment.tz(date, zone);

  return {
    hour: clock.hour(),
    minute: clock.minute(),
  };
}

/*
 * Computes the earliest hand-off instant matching the chosen (day?, hour,
 * minute) on the schedule timezone's clock that is at or after `startsAt`
 * (compared to the minute, matching LayerConfigForm's validation).
 */
export function computeAlignedHandOffTime(params: {
  startsAt: Date | string | undefined;
  rotation: Recurring | undefined;
  handOffDay?: DayOfWeek | undefined;
  hour: number;
  minute: number;
  timezone?: string | undefined;
}): Date {
  const zone: string = resolveZone(params.timezone);
  const startDate: Date = params.startsAt
    ? OneUptimeDate.fromString(params.startsAt)
    : OneUptimeDate.getStartOfMinute(OneUptimeDate.getCurrentDate());
  const startClock: ReturnType<typeof Moment.tz> = Moment.tz(startDate, zone);
  const startMinuteMs: number = startClock.clone().startOf("minute").valueOf();

  let candidate: ReturnType<typeof Moment.tz> = Moment.tz(
    {
      year: startClock.year(),
      month: startClock.month(),
      date: startClock.date(),
      hour: params.hour,
      minute: params.minute,
      second: 0,
      millisecond: 0,
    },
    zone,
  );

  if (isWeeklyInterval(params.rotation) && params.handOffDay) {
    const targetIsoDay: number = getIsoWeekdayForDay(params.handOffDay);
    const dayDiff: number = (targetIsoDay - candidate.isoWeekday() + 7) % 7;

    if (dayDiff > 0) {
      candidate = Moment.tz(
        {
          year: startClock.clone().add(dayDiff, "days").year(),
          month: startClock.clone().add(dayDiff, "days").month(),
          date: startClock.clone().add(dayDiff, "days").date(),
          hour: params.hour,
          minute: params.minute,
          second: 0,
          millisecond: 0,
        },
        zone,
      );
    }

    if (candidate.valueOf() < startMinuteMs) {
      const nextWeekDay: ReturnType<typeof Moment.tz> = candidate
        .clone()
        .add(7, "days");
      candidate = Moment.tz(
        {
          year: nextWeekDay.year(),
          month: nextWeekDay.month(),
          date: nextWeekDay.date(),
          hour: params.hour,
          minute: params.minute,
          second: 0,
          millisecond: 0,
        },
        zone,
      );
    }

    return candidate.toDate();
  }

  if (candidate.valueOf() < startMinuteMs) {
    const nextDay: ReturnType<typeof Moment.tz> = startClock
      .clone()
      .add(1, "days");
    candidate = Moment.tz(
      {
        year: nextDay.year(),
        month: nextDay.month(),
        date: nextDay.date(),
        hour: params.hour,
        minute: params.minute,
        second: 0,
        millisecond: 0,
      },
      zone,
    );
  }

  return candidate.toDate();
}

/*
 * Keeps an existing hand-off time untouched (including seconds) when it is
 * already at or after `startsAt`, and advances it onto the next matching
 * hand-off boundary when `startsAt` moves past it.
 */
export function ensureHandOffAtOrAfterStart(params: {
  startsAt: Date | string | undefined;
  handOffTime: Date | string | undefined;
  rotation: Recurring | undefined;
  timezone?: string | undefined;
}): Date | undefined {
  if (!params.startsAt || !params.handOffTime) {
    return params.handOffTime
      ? OneUptimeDate.fromString(params.handOffTime)
      : undefined;
  }

  const startDate: Date = OneUptimeDate.fromString(params.startsAt);
  const handOffDate: Date = OneUptimeDate.fromString(params.handOffTime);

  const startMinute: Date = OneUptimeDate.getStartOfMinute(startDate);
  const handOffMinute: Date = OneUptimeDate.getStartOfMinute(handOffDate);

  if (!OneUptimeDate.isBefore(handOffMinute, startMinute)) {
    return handOffDate;
  }

  const { hour, minute } = getHandOffClockPartsInTimezone(
    handOffDate,
    params.timezone,
  );
  const handOffDay: DayOfWeek = getHandOffDayInTimezone(
    handOffDate,
    params.timezone,
  );

  return computeAlignedHandOffTime({
    startsAt: startDate,
    rotation: params.rotation,
    handOffDay: handOffDay,
    hour: hour,
    minute: minute,
    timezone: params.timezone,
  });
}
