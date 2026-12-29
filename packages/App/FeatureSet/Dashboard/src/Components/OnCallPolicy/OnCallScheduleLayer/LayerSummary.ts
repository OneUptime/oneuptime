import OneUptimeDate from "Common/Types/Date";
import DayOfWeek from "Common/Types/Day/DayOfWeek";
import EventInterval from "Common/Types/Events/EventInterval";
import Recurring from "Common/Types/Events/Recurring";
import RestrictionTimes, {
  RestrictionType,
  WeeklyResctriction,
} from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import ScheduleTimelineLayout from "Common/Types/OnCallDutyPolicy/ScheduleTimelineLayout";
import WeeklyWindowDays from "Common/Types/OnCallDutyPolicy/WeeklyWindowDays";
import WorkingHours, {
  SimpleWorkingHours,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";
import { JSONObject } from "Common/Types/JSON";
import Timezone from "Common/Types/Timezone";
import {
  getGlobalTranslator,
  PluralTemplate,
  translatableTerm,
  translatePlural,
  translateTemplate,
  translationKey,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import { formatCompactDuration } from "../../../Utils/Milliseconds";
import { describeDays, formatClock } from "../../OnCallRule/WorkingHoursText";

/*
 * Small, pure helpers that turn the layer's rotation / restriction / start-time
 * configuration into short, human-readable summaries. These are shown in the
 * collapsed layer header so a user can understand a layer at a glance without
 * expanding it.
 */

/*
 * How a rotation is described, a whole sentence per interval so each language
 * words it its own way: once per interval ("Rotates daily"), or every few
 * intervals ("Rotates every 2 days").
 */
type IntervalSentences = {
  once: string;
  every: PluralTemplate;
};

const intervalSentences: Record<EventInterval, IntervalSentences> = {
  [EventInterval.Hour]: {
    once: translationKey("Rotates hourly"),
    every: {
      one: "Rotates every {{count}} hour",
      other: "Rotates every {{count}} hours",
    },
  },
  [EventInterval.Day]: {
    once: translationKey("Rotates daily"),
    every: {
      one: "Rotates every {{count}} day",
      other: "Rotates every {{count}} days",
    },
  },
  [EventInterval.Week]: {
    once: translationKey("Rotates weekly"),
    every: {
      one: "Rotates every {{count}} week",
      other: "Rotates every {{count}} weeks",
    },
  },
  [EventInterval.Month]: {
    once: translationKey("Rotates monthly"),
    every: {
      one: "Rotates every {{count}} month",
      other: "Rotates every {{count}} months",
    },
  },
  [EventInterval.Year]: {
    once: translationKey("Rotates yearly"),
    every: {
      one: "Rotates every {{count}} year",
      other: "Rotates every {{count}} years",
    },
  },
};

export function summarizeRotation(rotation: Recurring | undefined): string {
  if (!rotation) {
    return translateTemplate("No rotation");
  }

  const intervalType: EventInterval =
    rotation.intervalType || EventInterval.Day;
  const count: number = rotation.intervalCount?.toNumber
    ? rotation.intervalCount.toNumber()
    : 1;

  const sentences: IntervalSentences =
    intervalSentences[intervalType] || intervalSentences[EventInterval.Day];

  if (count <= 1) {
    return translateTemplate(sentences.once);
  }

  return translatePlural(sentences.every, count);
}

export function summarizeHandOff(handOffTime: Date | undefined): string | null {
  if (!handOffTime) {
    return null;
  }

  return translateTemplate("Hands off at {{time}}", {
    time: OneUptimeDate.getLocalHourAndMinuteFromDate(handOffTime),
  });
}

/*
 * Whether a layer's weekly window is on call on other days than it was
 * saved with (#11455), in the schedule's zone: one a data migration left
 * as it pages because a time zone could explain it, or one not read by it
 * yet. Its card says so, and its form says which.
 */
export function hasWeeklyWindowsToCheck(
  restrictionTimes: RestrictionTimes | JSONObject | undefined | null,
  timezone?: string | undefined,
): boolean {
  if (!restrictionTimes) {
    return false;
  }

  try {
    return (
      WeeklyWindowDays.getWindowsToCheck(
        RestrictionTimes.fromJSON(restrictionTimes),
        timezone || null,
      ).length > 0
    );
  } catch {
    return false;
  }
}

export function summarizeRestriction(
  restrictionTimes: RestrictionTimes | undefined,
  /*
   * The zone the schedule pages in (getPagedTimezone). Restriction wall-clock
   * hours are ENFORCED by the engine in this zone, so the summary must render
   * them in it too — otherwise the chip shows the viewer's browser-zone hours
   * and contradicts both the preview on the same screen and who actually gets
   * paged (audit F10).
   */
  timezone: string,
): string {
  if (!restrictionTimes) {
    return translateTemplate("On call 24/7");
  }

  const restrictionType: RestrictionType =
    restrictionTimes.restrictionType || RestrictionType.None;

  if (restrictionType === RestrictionType.None) {
    return translateTemplate("On call 24/7");
  }

  // A short "(<tz>)" suffix so it is unambiguous which zone the hours are in.
  const tzSuffix: string = ` (${timezone})`;

  if (restrictionType === RestrictionType.Daily) {
    const day: { startTime: Date; endTime: Date } | null =
      restrictionTimes.dayRestrictionTimes;
    if (day && day.startTime && day.endTime) {
      return `${translateTemplate("Daily {{start}} – {{end}}", {
        start: OneUptimeDate.getHourAndMinuteInTimezoneString(
          day.startTime,
          timezone,
        ),
        end: OneUptimeDate.getHourAndMinuteInTimezoneString(
          day.endTime,
          timezone,
        ),
      })}${tzSuffix}`;
    }
    return translateTemplate("Restricted to specific hours daily");
  }

  // Weekly
  const weekly: Array<WeeklyResctriction> =
    restrictionTimes.weeklyRestrictionTimes || [];

  if (weekly.length === 0) {
    return translateTemplate("Restricted to specific times each week");
  }

  if (weekly.length === 1) {
    const w: WeeklyResctriction = weekly[0]!;
    /*
     * Derive the day-of-week from the stored timestamps (in the schedule
     * timezone), NOT from the startDay/endDay enum. The engine resolves coverage
     * from the timestamp's weekday and ignores the enum, so a raw-API payload
     * whose enum disagrees with its timestamp would otherwise show a day here
     * that contradicts who is actually paged. Using the timestamp keeps the
     * summary consistent with the engine and the preview.
     */
    const startDay: DayOfWeek = OneUptimeDate.getDayOfWeek(
      w.startTime,
      timezone,
    );
    const endDay: DayOfWeek = OneUptimeDate.getDayOfWeek(w.endTime, timezone);
    // Only names and times: the days are written in the reader's language.
    return `${translateTemplate(
      "{{startDay}} {{startTime}} – {{endDay}} {{endTime}}",
      {
        startDay: translatableTerm(startDay),
        startTime: OneUptimeDate.getHourAndMinuteInTimezoneString(
          w.startTime,
          timezone,
        ),
        endDay: translatableTerm(endDay),
        endTime: OneUptimeDate.getHourAndMinuteInTimezoneString(
          w.endTime,
          timezone,
        ),
      },
    )}${tzSuffix}`;
  }

  const simple: SimpleWorkingHours | null = WorkingHours.toSimpleHours({
    hours: restrictionTimes,
    timezone: timezone,
  });

  if (simple) {
    const translator: Translator = getGlobalTranslator();
    const use12HourFormat: boolean = OneUptimeDate.getUserPrefers12HourFormat();
    const daysText: string = describeDays(simple.days, translator);
    const startText: string = formatClock(simple.from, {
      translator,
      use12HourFormat,
    });
    const endText: string = formatClock(simple.to, {
      translator,
      use12HourFormat,
    });
    return `${daysText} ${startText} – ${endText}${tzSuffix}`;
  }

  return translatePlural(
    {
      one: "{{count}} weekly time window",
      other: "{{count}} weekly time windows",
    },
    weekly.length,
  );
}

/*
 * What actually happens outside a restricted layer's active hours.
 *
 * This used to be a hard-coded "outside those hours, lower-priority layers take
 * over" — which is only true when a lower-priority layer EXISTS. For the
 * bottom-priority layer (and for a schedule with a single layer, the common
 * case) it was a flat falsehood: a user configuring one Mon-Fri 9-5 layer was
 * told that nights and weekends were handled, when in fact nobody is on call
 * then and every alert in that window goes unanswered.
 *
 * Returns null when there is nothing to say (no restriction => the layer covers
 * every hour), so callers can omit the sentence entirely.
 */
export function summarizeOffHoursFallback(data: {
  hasRestriction: boolean;
  hasLowerPriorityLayer: boolean;
  /*
   * The sentence is used both mid-sentence (after a semicolon) and as a
   * sentence of its own, so the caller states which it needs rather than
   * slicing the returned string.
   */
  capitalize?: boolean | undefined;
}): string | null {
  if (!data.hasRestriction) {
    return null;
  }

  const sentence: string = data.hasLowerPriorityLayer
    ? translateTemplate("outside those hours, lower-priority layers take over.")
    : translateTemplate(
        "outside those hours nobody in this schedule is on call — this is the lowest-priority layer, so there is nothing to fall back to.",
      );

  if (!data.capitalize) {
    return sentence;
  }

  return sentence.charAt(0).toUpperCase() + sentence.slice(1);
}

export function summarizeStartsAt(startsAt: Date | undefined): string {
  if (!startsAt) {
    return translateTemplate("Start time not set");
  }

  return translateTemplate("Starts {{date}}", {
    date: OneUptimeDate.getDateAsLocalFormattedString(startsAt, false),
  });
}

/*
 * The following helpers format the concrete rotation SHIFTS the summaries list
 * ("Alice is on call from Mon 9:00 AM to Tue 9:00 AM"): the shift's absolute
 * instants in the zone given - on a layer's card the one the schedule pages in,
 * under the timeline the one it is viewed in - or in the reader's own.
 */

// e.g. "Mon, Jul 7, 2025, 9:00 AM EDT"
export function formatShiftInstant(
  date: Date,
  timezone?: string | undefined,
): string {
  return OneUptimeDate.getDateAsFormattedStringInTimezone({
    date,
    timezone,
    showWeekday: true,
  });
}

/*
 * A moment in a list of hand-offs that says its zone once (HandOffTimes):
 * "Mon, Jul 7, 9:00 AM" - no zone, and no year while it is the year `now`
 * is in, read in the same zone. One of another year keeps its year: "Thu,
 * Jan 1, 2026, 9:00 AM".
 */
export function formatHandOffInstant(
  date: Date,
  timezone: string | undefined,
  now: Date,
): string {
  return OneUptimeDate.getDateAsFormattedStringInTimezone({
    date,
    timezone,
    showWeekday: true,
    hideZone: true,
    hideYear: OneUptimeDate.isSameYearInTimezone(date, now, timezone),
  });
}

/*
 * The hand-off a Final schedule's headline card names - "Until Wed, Nov 4,
 * 9:00 AM GMT", "Starts Wed, Nov 11, 9:00 AM GMT" - with its zone, the one
 * the card says before the list of hand-offs under it, and like the list's
 * moments without the year while it is this year: "Until Wed, Nov 4, 2026,
 * 9:00 AM GMT (1h left)" put "GMT (1h left)" on a line of its own on a
 * phone.
 */
export function formatHeadlineHandOffInstant(
  date: Date,
  timezone: string | undefined,
  now: Date,
): string {
  return OneUptimeDate.getDateAsFormattedStringInTimezone({
    date,
    timezone,
    showWeekday: true,
    hideYear: OneUptimeDate.isSameYearInTimezone(date, now, timezone),
  });
}

/*
 * When a shift ends, on the line under the one that says when it starts
 * (formatHeadlineHandOffInstant): "Starts Mon, Nov 9, 9:00 AM GMT", then
 * "Until 5:00 PM", or "Until Mon, Nov 16, 9:00 AM". What the start said is
 * not said again - its day, its year, its zone - unless the end's is another
 * one. The zone's other name matters there: a week the clocks change in ends
 * at "9:00 AM EST" after it started at "9:00 AM EDT", which is why it lasts
 * "7d 1h".
 */
export function formatHandOffEnd(data: {
  start: Date;
  end: Date;
  timezone: string | undefined;
}): string {
  const timezone: Timezone = (data.timezone ||
    OneUptimeDate.getCurrentTimezone()) as Timezone;
  const isInTheStartsZone: boolean =
    OneUptimeDate.getZoneAbbrByTimezone(timezone, data.start) ===
    OneUptimeDate.getZoneAbbrByTimezone(timezone, data.end);
  const isOnTheStartsDay: boolean =
    ScheduleTimelineLayout.getDayKey(data.start, timezone) ===
    ScheduleTimelineLayout.getDayKey(data.end, timezone);

  if (isInTheStartsZone && isOnTheStartsDay) {
    return OneUptimeDate.getTimeStringInTimezone(data.end, { timezone });
  }

  return OneUptimeDate.getDateAsFormattedStringInTimezone({
    date: data.end,
    timezone,
    showWeekday: true,
    hideYear: OneUptimeDate.isSameYearInTimezone(
      data.start,
      data.end,
      timezone,
    ),
    hideZone: isInTheStartsZone,
  });
}

/*
 * Compact human duration from a raw seconds count, e.g. "24h", "8h 30m",
 * "5d 12h", "45m".
 *
 * Counted to the nearest minute. A rotation's turns are a second apart (the
 * next turn starts one second after the last ends, Layer.ts), so a weekly
 * turn runs a week less one second: cut down to the whole hour it read
 * "6d 23h" on every row of a weekly rotation, beside two times a week
 * apart. Under a minute still reads "1m", never "0m".
 *
 * In the reader's units and digits ("5 T. 12 Std.", "۸ ساعت ۳۰ دقیقه";
 * #8455), English exactly as above.
 */
export function formatDurationFromSeconds(
  totalSeconds: number,
  translator: Translator = getGlobalTranslator(),
): string {
  if (totalSeconds <= 0) {
    return formatCompactDuration(translator, { minutes: 0 });
  }

  const roundedSeconds: number = Math.max(
    60,
    Math.round(totalSeconds / 60) * 60,
  );

  const days: number = Math.floor(roundedSeconds / 86400);
  const hours: number = Math.floor((roundedSeconds % 86400) / 3600);
  const minutes: number = Math.floor((roundedSeconds % 3600) / 60);

  if (days > 0) {
    return formatCompactDuration(
      translator,
      hours > 0 ? { days, hours } : { days },
    );
  }
  if (hours > 0) {
    return formatCompactDuration(
      translator,
      minutes > 0 ? { hours, minutes } : { hours },
    );
  }
  return formatCompactDuration(translator, { minutes: minutes || 1 });
}

// Compact human duration of a shift's wall-clock span (start -> end).
export function formatShiftDuration(
  start: Date,
  end: Date,
  translator: Translator = getGlobalTranslator(),
): string {
  return formatDurationFromSeconds(
    OneUptimeDate.getDifferenceInSeconds(end, start),
    translator,
  );
}

/*
 * Human-readable LENGTH of a forward window, for copy like "in the next
 * 3 months". Prefers the coarsest unit the span sits on cleanly, so a 91-day
 * window reads as "3 months" rather than as an arbitrary day count.
 *
 * The 60-day floor for months keeps the rounding honest: below it, "1 month"
 * would be a worse description of the real span than the week or day count.
 */
export function formatWindowSpan(start: Date, end: Date): string {
  const days: number = Math.max(
    1,
    Math.round(OneUptimeDate.getDifferenceInSeconds(end, start) / 86400),
  );

  if (days >= 60) {
    // 30.44 = mean calendar month, so 89-92 day spans all land on "3 months".
    const months: number = Math.round(days / 30.44);
    return translatePlural(
      { one: "{{count}} month", other: "{{count}} months" },
      months,
    );
  }

  if (days >= 14 && days % 7 === 0) {
    return translatePlural(
      { one: "{{count}} week", other: "{{count}} weeks" },
      days / 7,
    );
  }

  return translatePlural(
    { one: "{{count}} day", other: "{{count}} days" },
    days,
  );
}

/*
 * A short "when does this start relative to now" label for an upcoming shift:
 * "Now" for a shift already in progress, otherwise "in 45 min" / "in 3 hours" /
 * "in 2 days" / "in 3 weeks".
 */
export function formatRelativeStart(start: Date, now: Date): string {
  if (OneUptimeDate.isOnOrBefore(start, now)) {
    return translateTemplate("Now");
  }

  const seconds: number = OneUptimeDate.getDifferenceInSeconds(start, now);
  const minutes: number = Math.round(seconds / 60);

  if (minutes < 60) {
    return translateTemplate("in {{minutes}} min", {
      minutes: Math.max(1, minutes),
    });
  }

  const hours: number = Math.round(minutes / 60);
  if (hours < 24) {
    return translatePlural(
      { one: "in {{count}} hour", other: "in {{count}} hours" },
      hours,
    );
  }

  const days: number = Math.round(hours / 24);
  if (days < 7) {
    return translatePlural(
      { one: "in {{count}} day", other: "in {{count}} days" },
      days,
    );
  }

  const weeks: number = Math.round(days / 7);
  if (weeks < 5) {
    return translatePlural(
      { one: "in {{count}} week", other: "in {{count}} weeks" },
      weeks,
    );
  }

  const months: number = Math.round(days / 30);
  return translatePlural(
    { one: "in {{count}} month", other: "in {{count}} months" },
    months,
  );
}
