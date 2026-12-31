import StartAndEndTime from "../Time/StartAndEndTime";
import moment from "moment-timezone";

/*
 * HOLIDAY CALENDARS: THE DAYS NOBODY IS ON CALL FOR WORKING HOURS (#12639).
 *
 * A project keeps its holidays in holiday calendars (HolidayCalendar) - the
 * days its people do not work: "Denmark", "US office". A calendar holds
 * holidays typed in by hand, and those of an iCalendar (.ics) link it follows,
 * read once a day (HolidayCalendarRefresher). Three things read them:
 *
 *   - a schedule layer that is off on holidays (its holidayCalendarId): on
 *     those days the layer covers nobody, and the layers below it take over.
 *     Who takes which turn does not change - a holiday is cut out of the turn
 *     it falls in, as a restriction is - so the rotation goes on after it as
 *     it would have. Whoever joins the layer is off on the holidays too.
 *   - an on-call rule that pages only during working hours
 *     (workingHoursHolidayCalendarId): a holiday is outside working hours, so
 *     a page held for them waits for the first working hours after it.
 *   - a service level objective or a status page measured during service hours
 *     (serviceHoursHolidayCalendarId, #1599): a holiday is outside them, so
 *     nothing on it counts, for or against the uptime.
 *
 * A holiday is days, not times: from the first day it covers to the last,
 * "YYYY-MM-DD". Its days are read on the clock of whatever reads it - the
 * schedule's time zone, the working hours' - from midnight to midnight, so a
 * holiday on 25 December is the whole of 25 December for a team in
 * Copenhagen and for one in Los Angeles, on the day the clocks change too.
 * Holidays that meet or overlap are one stretch of time off.
 *
 * What both sides share lives here, free of server and React imports: the
 * engine that works out who is on call (LayerUtil), working hours
 * (WorkingHours), the Dashboard's previews and forms, and the server's checks.
 */

// One holiday: the first and the last day it covers, "YYYY-MM-DD".
export interface HolidayDates {
  startsOn: string;
  endsOn: string;
}

// The time holidays cover on one clock: from startsAt, up to but not including endsAt.
export interface HolidayPeriod {
  startsAt: Date;
  endsAt: Date;
}

// How many holiday calendars one project may have.
export const HOLIDAY_CALENDARS_PER_PROJECT: number = 50;

// How many holidays one calendar may hold, typed in and read from its link each.
export const HOLIDAYS_PER_CALENDAR: number = 1000;

// The longest one holiday may be: a year.
export const HOLIDAY_MAX_LENGTH_IN_DAYS: number = 366;

// The longest name of a holiday; a longer one read from a link is cut.
export const HOLIDAY_MAX_NAME_LENGTH: number = 100;

// How often a calendar's link is read: once a day. Holidays rarely change.
export const HOLIDAY_CALENDAR_REFRESH_INTERVAL_IN_MINUTES: number = 24 * 60;

// After a read of the link that failed, the next one is tried an hour later.
export const HOLIDAY_CALENDAR_RETRY_AFTER_FAILURE_IN_MINUTES: number = 60;

// What a holiday read from a link is called when its event has no title.
export const HOLIDAY_DEFAULT_NAME: string = "Holiday";

export const HOLIDAY_DATE_FORMAT: string = "YYYY-MM-DD";

// One holiday with its name, as a calendar's link gives it.
export interface NamedHoliday extends HolidayDates {
  name: string;
}

// An event of a calendar's link, as the calendar reader works it out.
export interface HolidayCalendarEvent {
  title: string;
  startsAt: Date;
  endsAt: Date;
  isAllDay: boolean;
}

export const HOLIDAY_DATE_NOT_A_DATE_MESSAGE: string =
  "Write a holiday's days as YYYY-MM-DD, such as 2026-12-25.";
export const HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE: string =
  "A holiday's last day cannot be before its first day.";
export const HOLIDAY_TOO_LONG_MESSAGE: string = `A holiday can last at most ${HOLIDAY_MAX_LENGTH_IN_DAYS}\u00A0days.`;
export const HOLIDAY_NAME_MISSING_MESSAGE: string = "Name the holiday.";
export const HOLIDAY_CALENDAR_LIMIT_MESSAGE: string = `A project can have up to ${HOLIDAY_CALENDARS_PER_PROJECT} holiday calendars. Delete one to add another.`;
export const HOLIDAYS_PER_CALENDAR_LIMIT_MESSAGE: string = `A holiday calendar can hold up to ${HOLIDAYS_PER_CALENDAR} holidays. Delete past ones to add more.`;
export const HOLIDAY_FROM_LINK_READ_ONLY_MESSAGE: string =
  "This holiday comes from the calendar's link. Change it in the calendar the link points at.";

const DATE_PATTERN: RegExp = /^\d{4}-\d{2}-\d{2}$/;

const MILLISECONDS_PER_DAY: number = 24 * 60 * 60 * 1000;

export default class HolidayCalendarUtil {
  // Whether a value is a day that exists, written "YYYY-MM-DD".
  public static isDate(value: unknown): value is string {
    if (typeof value !== "string" || !DATE_PATTERN.test(value)) {
      return false;
    }

    return moment.utc(value, HOLIDAY_DATE_FORMAT, true).isValid();
  }

  /*
   * What is wrong with a holiday's days, in a sentence, or null. The last
   * day may be left out: the holiday is then its first day alone.
   */
  public static getProblem(data: {
    startsOn: unknown;
    endsOn?: unknown;
  }): string | null {
    if (!this.isDate(data.startsOn)) {
      return HOLIDAY_DATE_NOT_A_DATE_MESSAGE;
    }

    if (
      data.endsOn === undefined ||
      data.endsOn === null ||
      data.endsOn === ""
    ) {
      return null;
    }

    if (!this.isDate(data.endsOn)) {
      return HOLIDAY_DATE_NOT_A_DATE_MESSAGE;
    }

    if (data.endsOn < data.startsOn) {
      return HOLIDAY_ENDS_BEFORE_IT_STARTS_MESSAGE;
    }

    if (
      this.getLengthInDays({ startsOn: data.startsOn, endsOn: data.endsOn }) >
      HOLIDAY_MAX_LENGTH_IN_DAYS
    ) {
      return HOLIDAY_TOO_LONG_MESSAGE;
    }

    return null;
  }

  // How many days a holiday covers: one for a holiday of one day.
  public static getLengthInDays(holiday: HolidayDates): number {
    const first: number = moment
      .utc(holiday.startsOn, HOLIDAY_DATE_FORMAT, true)
      .valueOf();
    const last: number = moment
      .utc(holiday.endsOn, HOLIDAY_DATE_FORMAT, true)
      .valueOf();

    return Math.round((last - first) / MILLISECONDS_PER_DAY) + 1;
  }

  // A day some days after another: addDays("2026-12-31", 1) is "2027-01-01".
  public static addDays(date: string, days: number): string {
    return moment
      .utc(date, HOLIDAY_DATE_FORMAT, true)
      .add(days, "days")
      .format(HOLIDAY_DATE_FORMAT);
  }

  // The day a moment falls on, on the zone's clock.
  public static getDateAt(
    at: Date,
    timezone: string | null | undefined,
  ): string {
    const zone: string | null = this.getZone(timezone);

    return (zone ? moment.tz(at, zone) : moment(at)).format(
      HOLIDAY_DATE_FORMAT,
    );
  }

  /*
   * The first moment of a day on the zone's clock: its midnight, or the
   * first time the clock shows that day where the clocks change at midnight.
   * With no zone, or one OneUptime does not know, the clock is the one the
   * rest of the engine falls back to: the machine's own.
   */
  public static getStartOfDay(
    date: string,
    timezone: string | null | undefined,
  ): Date {
    const zone: string | null = this.getZone(timezone);

    return (
      zone
        ? moment.tz(date, HOLIDAY_DATE_FORMAT, true, zone)
        : moment(date, HOLIDAY_DATE_FORMAT, true)
    ).toDate();
  }

  /*
   * The time the holidays cover on the zone's clock, in order, those that
   * meet or overlap joined into one. With `from` and `until`, only the time
   * that touches [from, until). A holiday whose days are not days is left
   * out: the server never stores one.
   */
  public static getPeriods(data: {
    holidays: Array<HolidayDates> | null | undefined;
    timezone: string | null | undefined;
    from?: Date | null | undefined;
    until?: Date | null | undefined;
  }): Array<HolidayPeriod> {
    if (!data.holidays || data.holidays.length === 0) {
      return [];
    }

    /*
     * A day either side of the window, on the zone's clock: a holiday that
     * ends the day before `from` still covers the first hours of it in a zone
     * ahead of the one `from` was read in.
     */
    const firstDay: string | null = data.from
      ? this.addDays(this.getDateAt(data.from, data.timezone), -1)
      : null;
    const lastDay: string | null = data.until
      ? this.addDays(this.getDateAt(data.until, data.timezone), 1)
      : null;

    const periods: Array<HolidayPeriod> = [];

    for (const holiday of data.holidays) {
      if (!holiday || !this.isDate(holiday.startsOn)) {
        continue;
      }

      const endsOn: string = this.isDate(holiday.endsOn)
        ? holiday.endsOn
        : holiday.startsOn;

      if (endsOn < holiday.startsOn) {
        continue;
      }

      if (firstDay && endsOn < firstDay) {
        continue;
      }

      if (lastDay && holiday.startsOn > lastDay) {
        continue;
      }

      const startsAt: Date = this.getStartOfDay(
        holiday.startsOn,
        data.timezone,
      );
      const endsAt: Date = this.getStartOfDay(
        this.addDays(endsOn, 1),
        data.timezone,
      );

      if (
        isNaN(startsAt.getTime()) ||
        isNaN(endsAt.getTime()) ||
        endsAt.getTime() <= startsAt.getTime()
      ) {
        continue;
      }

      periods.push({ startsAt: startsAt, endsAt: endsAt });
    }

    periods.sort((first: HolidayPeriod, second: HolidayPeriod): number => {
      return first.startsAt.getTime() - second.startsAt.getTime();
    });

    const joined: Array<HolidayPeriod> = [];

    for (const period of periods) {
      const last: HolidayPeriod | undefined = joined[joined.length - 1];

      if (last && period.startsAt.getTime() <= last.endsAt.getTime()) {
        if (period.endsAt.getTime() > last.endsAt.getTime()) {
          last.endsAt = period.endsAt;
        }

        continue;
      }

      joined.push({ startsAt: period.startsAt, endsAt: period.endsAt });
    }

    return joined.filter((period: HolidayPeriod): boolean => {
      if (data.from && period.endsAt.getTime() <= data.from.getTime()) {
        return false;
      }

      if (data.until && period.startsAt.getTime() >= data.until.getTime()) {
        return false;
      }

      return true;
    });
  }

  // The stretch of holidays a moment is in, or null when it is in none.
  public static getPeriodAt(
    at: Date,
    periods: Array<HolidayPeriod>,
  ): HolidayPeriod | null {
    const time: number = at.getTime();

    for (const period of periods) {
      if (period.startsAt.getTime() > time) {
        return null;
      }

      if (time < period.endsAt.getTime()) {
        return period;
      }
    }

    return null;
  }

  /*
   * The times left of each once the holidays are cut out of it - a layer's
   * turns, after its restriction times. A time no holiday touches is kept as
   * it is; one a holiday splits becomes the part before it and the part after.
   * `periods` are in order, as getPeriods hands them out.
   */
  public static cutOut(
    times: Array<StartAndEndTime>,
    periods: Array<HolidayPeriod>,
  ): Array<StartAndEndTime> {
    if (periods.length === 0) {
      return times;
    }

    const kept: Array<StartAndEndTime> = [];

    for (const time of times) {
      const end: number = time.endTime.getTime();
      let start: number = time.startTime.getTime();
      let isTouched: boolean = false;

      for (const period of periods) {
        const periodStart: number = period.startsAt.getTime();
        const periodEnd: number = period.endsAt.getTime();

        if (periodEnd <= start) {
          continue;
        }

        if (periodStart >= end) {
          break;
        }

        isTouched = true;

        if (periodStart > start) {
          kept.push({
            startTime: new Date(start),
            endTime: new Date(periodStart),
          });
        }

        start = Math.max(start, periodEnd);

        if (start >= end) {
          break;
        }
      }

      if (!isTouched) {
        kept.push(time);
        continue;
      }

      if (start < end) {
        kept.push({ startTime: new Date(start), endTime: new Date(end) });
      }
    }

    return kept;
  }

  /*
   * THE HOLIDAYS OF A CALENDAR'S LINK: its all-day events. A public holiday
   * calendar - Google's, Outlook's, a government's - gives each holiday as an
   * all-day event, its days as dates (DTSTART;VALUE=DATE), which the reader
   * hands over as midnight UTC of the first day and of the day after the
   * last. An event at a time of day is a meeting, not a day off: left out.
   *
   * Each holiday once, in order; a name is trimmed and cut to
   * HOLIDAY_MAX_NAME_LENGTH, and one with no name (a private event) is
   * HOLIDAY_DEFAULT_NAME. One longer than HOLIDAY_MAX_LENGTH_IN_DAYS is no
   * holiday: left out. At most HOLIDAYS_PER_CALENDAR are kept - those not
   * over yet on `today` first, soonest first, then the latest of the rest -
   * and `hasMore` says some were left.
   */
  public static fromCalendarEvents(data: {
    events: Array<HolidayCalendarEvent>;
    today: string;
  }): { holidays: Array<NamedHoliday>; hasMore: boolean } {
    const byKey: Map<string, NamedHoliday> = new Map<string, NamedHoliday>();

    for (const event of data.events) {
      if (!event.isAllDay) {
        continue;
      }

      const startsOn: string = moment
        .utc(event.startsAt)
        .format(HOLIDAY_DATE_FORMAT);

      // Its end is the midnight after its last day.
      const lastMoment: number = Math.max(
        event.startsAt.getTime(),
        event.endsAt.getTime() - MILLISECONDS_PER_DAY,
      );
      const endsOn: string = moment.utc(lastMoment).format(HOLIDAY_DATE_FORMAT);

      if (this.getProblem({ startsOn: startsOn, endsOn: endsOn }) !== null) {
        continue;
      }

      const name: string =
        (event.title || "").trim().slice(0, HOLIDAY_MAX_NAME_LENGTH).trim() ||
        HOLIDAY_DEFAULT_NAME;

      byKey.set(`${startsOn}|${endsOn}|${name}`, {
        name: name,
        startsOn: startsOn,
        endsOn: endsOn,
      });
    }

    const all: Array<NamedHoliday> = Array.from(byKey.values()).sort(
      (first: NamedHoliday, second: NamedHoliday): number => {
        return this.compare(first, second);
      },
    );

    if (all.length <= HOLIDAYS_PER_CALENDAR) {
      return { holidays: all, hasMore: false };
    }

    const notOver: Array<NamedHoliday> = all.filter(
      (holiday: NamedHoliday): boolean => {
        return holiday.endsOn >= data.today;
      },
    );
    const over: Array<NamedHoliday> = all.filter(
      (holiday: NamedHoliday): boolean => {
        return holiday.endsOn < data.today;
      },
    );

    const kept: Array<NamedHoliday> = notOver.slice(0, HOLIDAYS_PER_CALENDAR);
    const room: number = HOLIDAYS_PER_CALENDAR - kept.length;

    if (room > 0) {
      kept.push(...over.slice(over.length - room));
    }

    kept.sort((first: NamedHoliday, second: NamedHoliday): number => {
      return this.compare(first, second);
    });

    return { holidays: kept, hasMore: true };
  }

  /*
   * When a calendar's link is next read, after a read at `readAt`: a day on,
   * or an hour on after a read that failed.
   */
  public static getNextReadAt(data: { readAt: Date; failed: boolean }): Date {
    const minutes: number = data.failed
      ? HOLIDAY_CALENDAR_RETRY_AFTER_FAILURE_IN_MINUTES
      : HOLIDAY_CALENDAR_REFRESH_INTERVAL_IN_MINUTES;

    return new Date(data.readAt.getTime() + minutes * 60 * 1000);
  }

  // Holidays in order: by first day, then last day, then name.
  private static compare(first: NamedHoliday, second: NamedHoliday): number {
    if (first.startsOn !== second.startsOn) {
      return first.startsOn < second.startsOn ? -1 : 1;
    }

    if (first.endsOn !== second.endsOn) {
      return first.endsOn < second.endsOn ? -1 : 1;
    }

    return first.name.localeCompare(second.name);
  }

  // A time zone moment-timezone knows, trimmed, or null.
  private static getZone(timezone: string | null | undefined): string | null {
    const trimmed: string = (timezone || "").trim();

    if (!trimmed || !moment.tz.zone(trimmed)) {
      return null;
    }

    return trimmed;
  }
}
