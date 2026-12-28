import OneUptimeDate from "../Date";
import StartAndEndTime from "../Time/StartAndEndTime";
import LayerUtil, { LayerProps } from "./Layer";

/*
 * WHEN A SCHEDULE IS MEANT TO HAVE SOMEBODY ON CALL: ITS ON-CALL HOURS
 * (#12654).
 *
 * A schedule covers around the clock unless it says otherwise: any moment
 * nobody is on call in it is a coverage gap, warned of on its Final
 * schedule, on the Schedule Timeline and in Setup health. A team on call only
 * in office hours - every layer restricted to Monday to Friday, 08:00 to
 * 16:00 - saw every evening and weekend reported as a gap, and the real ones
 * (the turn of someone who has not joined the project, a layer emptied by
 * mistake) drowned in them.
 *
 * Such a schedule covers only its layers' active hours
 * (OnCallDutyPolicySchedule.coversOnlyActiveHours). Its on-call hours are
 * then its layers' active hours joined (LayerUtil.getActiveWindows): inside
 * a layer's restriction times, from the moment its rotation starts, and off
 * its holidays - whoever is in the layer, so a layer emptied by mistake
 * still leaves a gap. A moment inside them with nobody on call is a coverage
 * gap, warned of exactly as before. A moment outside them is off hours:
 * nobody is meant to be on call, so nothing warns, and a page that finds
 * nobody then waits for the hours to begin (OnCallEscalationAdvance) - so
 * off hours never lose a page.
 *
 * Every window here is [start, end): a layer on call until 16:00 is off
 * hours from 16:00, and on call again from 08:00.
 *
 * React-free and server-safe: paging, Setup health, the Schedule Timeline
 * and the Dashboard's previews all read this one answer.
 */

export interface OnCallHoursWindow {
  start: Date;
  end: Date;
}

/*
 * How far ahead paging looks for a schedule's on-call hours to begin. Off
 * hours with no on-call hours in this long are not off hours: the schedule
 * is never on call, which is a gap to warn of, and a page held for hours
 * that never come is a page lost. Long enough for a closure over Christmas
 * and New Year, or a summer shutdown of several weeks.
 */
export const ON_CALL_HOURS_LOOKAHEAD_DAYS: number = 62;

/*
 * The first seconds of on-call hours, for a page that found nobody in them.
 * LayerUtil starts a turn a second after the turn before it ends: on the day
 * a rotation hands over at 08:00, as the hours begin, its first person is on
 * call from 08:00:01. A page at 08:00:00 can find nobody yet - and should
 * wait those seconds out, not end as one that found a gap.
 */
export const ON_CALL_HOURS_SETTLE_SECONDS: number = 5;

// Where a schedule stands at a moment, for a page that found nobody on call.
export interface OffHoursAt {
  /*
   * Outside the schedule's on-call hours, with on-call hours ahead: nobody
   * is meant to be on call. False around the clock, inside the hours, and
   * when no hours begin within ON_CALL_HOURS_LOOKAHEAD_DAYS.
   */
  isOffHours: boolean;
  // When the on-call hours next begin; null unless off hours.
  onCallHoursBeginAt: Date | null;
}

export default class ScheduleOnCallHours {
  /*
   * The on-call hours of a schedule's layers over [from, until): each
   * layer's active hours, joined, in order. Empty for no layers.
   */
  public static getWindows(data: {
    layers: Array<LayerProps>;
    from: Date;
    until: Date;
  }): Array<OnCallHoursWindow> {
    const windows: Array<OnCallHoursWindow> = [];

    for (const layer of data.layers || []) {
      if (!layer || !layer.startDateTimeOfLayer || !layer.restrictionTimes) {
        continue;
      }

      const active: Array<StartAndEndTime> = new LayerUtil().getActiveWindows({
        startDateTimeOfLayer: layer.startDateTimeOfLayer,
        restrictionTimes: layer.restrictionTimes,
        timezone: layer.timezone,
        holidays: layer.holidays,
        from: data.from,
        until: data.until,
      });

      for (const time of active) {
        windows.push({ start: time.startTime, end: time.endTime });
      }
    }

    return this.join(windows, { acrossSeconds: ON_CALL_HOURS_SETTLE_SECONDS });
  }

  /*
   * The on-call hours of a schedule over [from, until), or null when it
   * covers around the clock: every moment of the window is then on-call
   * hours. What the coverage of a schedule is read against
   * (ScheduleShiftUtil.getCoverageState).
   */
  public static getWindowsOfSchedule(data: {
    coversOnlyActiveHours: boolean | null | undefined;
    layers: Array<LayerProps>;
    from: Date;
    until: Date;
  }): Array<OnCallHoursWindow> | null {
    if (data.coversOnlyActiveHours !== true) {
      return null;
    }

    return this.getWindows({
      layers: data.layers,
      from: data.from,
      until: data.until,
    });
  }

  /*
   * How far to read a schedule's on-call hours for its coverage from `now`
   * to `windowEnd` (ScheduleShiftUtil.getCoverageState): to the end of the
   * window, so a gap anywhere in it is seen, and on as far as paging looks
   * for the hours to begin again (ON_CALL_HOURS_LOOKAHEAD_DAYS), so off
   * hours that end past a short window are still off hours - whichever is
   * later.
   */
  public static getReadUntil(now: Date, windowEnd: Date): Date {
    const lookahead: Date = OneUptimeDate.addRemoveDays(
      now,
      ON_CALL_HOURS_LOOKAHEAD_DAYS,
    );

    return windowEnd.getTime() > lookahead.getTime()
      ? new Date(windowEnd.getTime())
      : lookahead;
  }

  // Whether a moment is inside the windows: at or after a start, before its end.
  public static isWithin(windows: Array<OnCallHoursWindow>, at: Date): boolean {
    const time: number = at.getTime();

    return windows.some((window: OnCallHoursWindow): boolean => {
      return window.start.getTime() <= time && time < window.end.getTime();
    });
  }

  /*
   * The first moment, from `at` on, inside the windows: `at` itself when it
   * is inside one, the start of the next one otherwise, and null when no
   * window is left.
   */
  public static getNextStart(
    windows: Array<OnCallHoursWindow>,
    at: Date,
  ): Date | null {
    const time: number = at.getTime();
    let next: number | null = null;

    for (const window of windows) {
      const start: number = window.start.getTime();
      const end: number = window.end.getTime();

      if (start <= time && time < end) {
        return new Date(time);
      }

      if (start > time && (next === null || start < next)) {
        next = start;
      }
    }

    return next === null ? null : new Date(next);
  }

  /*
   * Whether a schedule is in off hours at a moment, and when its on-call
   * hours begin: what paging asks of a schedule it found nobody on call in.
   * Read from its layers over the days ahead (ON_CALL_HOURS_LOOKAHEAD_DAYS).
   * Never off hours around the clock, nor for a schedule with no layers,
   * which can never put anybody on call. The first seconds of the hours
   * count as off hours until they settle (ON_CALL_HOURS_SETTLE_SECONDS).
   */
  public static getOffHoursAt(data: {
    coversOnlyActiveHours: boolean | null | undefined;
    layers: Array<LayerProps>;
    at: Date;
    lookaheadDays?: number | undefined;
  }): OffHoursAt {
    const notOffHours: OffHoursAt = {
      isOffHours: false,
      onCallHoursBeginAt: null,
    };

    if (
      data.coversOnlyActiveHours !== true ||
      !data.layers ||
      data.layers.length === 0 ||
      isNaN(data.at.getTime())
    ) {
      return notOffHours;
    }

    const lookaheadDays: number =
      data.lookaheadDays !== undefined &&
      Number.isFinite(data.lookaheadDays) &&
      data.lookaheadDays > 0
        ? data.lookaheadDays
        : ON_CALL_HOURS_LOOKAHEAD_DAYS;

    /*
     * Read from a minute before the moment, so that hours that began in the
     * last few seconds are seen to begin, not cut off at the moment.
     */
    const from: Date = OneUptimeDate.addRemoveSeconds(data.at, -60);

    const windows: Array<OnCallHoursWindow> = this.getWindows({
      layers: data.layers,
      from: from,
      until: OneUptimeDate.addRemoveDays(data.at, lookaheadDays),
    });

    const at: number = data.at.getTime();

    const inside: OnCallHoursWindow | undefined = windows.find(
      (window: OnCallHoursWindow): boolean => {
        return window.start.getTime() <= at && at < window.end.getTime();
      },
    );

    if (inside) {
      const settledAt: number =
        inside.start.getTime() + ON_CALL_HOURS_SETTLE_SECONDS * 1000;

      // Hours that began seconds ago: nobody may be on call yet.
      if (
        inside.start.getTime() > from.getTime() &&
        at < settledAt &&
        settledAt < inside.end.getTime()
      ) {
        return { isOffHours: true, onCallHoursBeginAt: new Date(settledAt) };
      }

      return notOffHours;
    }

    const beginAt: Date | null = this.getNextStart(windows, data.at);

    if (!beginAt || beginAt.getTime() <= data.at.getTime()) {
      return notOffHours;
    }

    return { isOffHours: true, onCallHoursBeginAt: beginAt };
  }

  /*
   * When a schedule's off hours end, as its roster has them
   * (OnCallDutyPolicySchedule.rosterOffHoursUntil): the moment while it is
   * still ahead, null otherwise. A moment that has passed says nothing - the
   * hours have begun and the roster's refresh has not caught up yet - so a
   * list or a policy never shows a gap as off hours.
   */
  public static getRosterOffHoursUntil(
    rosterOffHoursUntil: Date | string | null | undefined,
    now: Date,
  ): Date | null {
    if (!rosterOffHoursUntil) {
      return null;
    }

    const until: Date = new Date(rosterOffHoursUntil);

    if (isNaN(until.getTime()) || until.getTime() <= now.getTime()) {
      return null;
    }

    return until;
  }

  /*
   * The parts of `intervals` inside the windows: the gaps of a schedule
   * that fall in its on-call hours. In order, each [start, end).
   */
  public static clip(
    intervals: Array<OnCallHoursWindow>,
    windows: Array<OnCallHoursWindow>,
  ): Array<OnCallHoursWindow> {
    const joined: Array<OnCallHoursWindow> = this.join(windows);
    const parts: Array<OnCallHoursWindow> = [];

    for (const interval of this.sort(intervals)) {
      const start: number = interval.start.getTime();
      const end: number = interval.end.getTime();

      for (const window of joined) {
        const partStart: number = Math.max(start, window.start.getTime());
        const partEnd: number = Math.min(end, window.end.getTime());

        if (partEnd > partStart) {
          parts.push({ start: new Date(partStart), end: new Date(partEnd) });
        }
      }
    }

    return this.sort(parts);
  }

  /*
   * The parts of `intervals` outside the windows: the off hours among the
   * stretches nobody is on call. In order, each [start, end).
   */
  public static outside(
    intervals: Array<OnCallHoursWindow>,
    windows: Array<OnCallHoursWindow>,
  ): Array<OnCallHoursWindow> {
    const joined: Array<OnCallHoursWindow> = this.join(windows);
    const parts: Array<OnCallHoursWindow> = [];

    for (const interval of this.sort(intervals)) {
      const end: number = interval.end.getTime();
      let start: number = interval.start.getTime();

      for (const window of joined) {
        const windowStart: number = window.start.getTime();
        const windowEnd: number = window.end.getTime();

        if (windowEnd <= start) {
          continue;
        }

        if (windowStart >= end) {
          break;
        }

        if (windowStart > start) {
          parts.push({ start: new Date(start), end: new Date(windowStart) });
        }

        start = Math.max(start, windowEnd);

        if (start >= end) {
          break;
        }
      }

      if (start < end) {
        parts.push({ start: new Date(start), end: new Date(end) });
      }
    }

    return parts;
  }

  // The seconds the windows hold inside [from, until).
  public static getSecondsWithin(
    windows: Array<OnCallHoursWindow>,
    from: Date,
    until: Date,
  ): number {
    const total: number = this.clip([{ start: from, end: until }], windows)
      .map((window: OnCallHoursWindow): number => {
        return window.end.getTime() - window.start.getTime();
      })
      .reduce((sum: number, milliseconds: number): number => {
        return sum + milliseconds;
      }, 0);

    return Math.round(total / 1000);
  }

  /*
   * Windows in order, those that meet or overlap joined into one - and,
   * with acrossSeconds, those no more than that apart: the millisecond
   * LayerUtil leaves at midnight between the two days of an overnight
   * window is no break in the hours.
   */
  public static join(
    windows: Array<OnCallHoursWindow>,
    options?: { acrossSeconds?: number | undefined } | undefined,
  ): Array<OnCallHoursWindow> {
    const joined: Array<OnCallHoursWindow> = [];
    const across: number = Math.max(0, (options?.acrossSeconds || 0) * 1000);

    for (const window of this.sort(windows)) {
      const last: OnCallHoursWindow | undefined = joined[joined.length - 1];

      if (last && window.start.getTime() <= last.end.getTime() + across) {
        if (window.end.getTime() > last.end.getTime()) {
          last.end = new Date(window.end.getTime());
        }

        continue;
      }

      joined.push({
        start: new Date(window.start.getTime()),
        end: new Date(window.end.getTime()),
      });
    }

    return joined;
  }

  // Windows with a length, in order of their start; the windows given are not changed.
  private static sort(
    windows: Array<OnCallHoursWindow>,
  ): Array<OnCallHoursWindow> {
    return (windows || [])
      .filter((window: OnCallHoursWindow): boolean => {
        return (
          Boolean(window) &&
          window.start instanceof Date &&
          window.end instanceof Date &&
          !isNaN(window.start.getTime()) &&
          !isNaN(window.end.getTime()) &&
          window.end.getTime() > window.start.getTime()
        );
      })
      .sort((first: OnCallHoursWindow, second: OnCallHoursWindow): number => {
        return first.start.getTime() - second.start.getTime();
      });
  }
}
