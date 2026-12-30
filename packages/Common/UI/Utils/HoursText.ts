import {
  ReaderDateTimeFormat,
  getDateLocale,
  getDateTimeFormat,
  writeClockInLocale,
} from "../../Types/DateLanguage";
import WorkingHours, {
  WorkingHoursInput,
  WorkingHoursSpan,
} from "../../Types/OnCallDutyPolicy/WorkingHours";
import { joinClauses, joinList } from "./ListSeparator";
import { Translator, translationKey } from "./TranslateTemplate";

/*
 * HOURS OF THE WEEK, IN THE READER'S WORDS: "Mon–Fri 09:00–17:00
 * (Europe/London)".
 *
 * An on-call rule's working hours, a schedule layer's restriction times, and
 * the service hours an SLO or a status page is measured in (#1599) are all
 * said this way: on their own clock - the zone they are in, named after them -
 * with the names of the days in the reader's language, and the time the way
 * the reader's clock shows it: 09:00, or 9:00 AM.
 */

// Monday first, as WorkingHours counts the days.
export const WORKING_HOURS_DAY_SHORT_NAMES: ReadonlyArray<string> = [
  translationKey("Mon"),
  translationKey("Tue"),
  translationKey("Wed"),
  translationKey("Thu"),
  translationKey("Fri"),
  translationKey("Sat"),
  translationKey("Sun"),
];

export const WORKING_HOURS_DAY_NAMES: ReadonlyArray<string> = [
  translationKey("Monday"),
  translationKey("Tuesday"),
  translationKey("Wednesday"),
  translationKey("Thursday"),
  translationKey("Friday"),
  translationKey("Saturday"),
  translationKey("Sunday"),
];

export const WORKING_HOURS_EVERY_DAY: string = translationKey("Every day");

/*
 * The dash of a range - "Mon–Fri", "09:00–17:00" - held to the words on
 * either side by word joiners, so a line never breaks inside a range:
 * "09:00–" at the end of one line and "17:00" on the next.
 */
export const WORKING_HOURS_RANGE_DASH: string = "\u2060–\u2060";

// Between 12-hour times, which carry their AM and PM: "9:00 AM – 5:00 PM".
const WORKING_HOURS_SPACED_RANGE_DASH: string = "\u00a0–\u00a0";

export interface HoursTextOptions {
  translator: Translator;
  // The reader's clock: 9:00 AM, or 09:00.
  use12HourFormat: boolean;
  /*
   * Whether the hours end with their zone: "(Europe/London)". Left out, they
   * do; a line too short for it - the folded More fields line - leaves it out.
   */
  withTimezone?: boolean | undefined;
}

/*
 * "17:00" as the reader's clock shows it: "17:00", "17.00" in Danish,
 * "۱۷:۰۰" in Persian (writeClockInLocale, #7914), or "5:00 PM" on a
 * 12-hour clock. A clock of the day, not an instant: written at UTC.
 */
export const formatClock: (
  clock: string,
  options: HoursTextOptions,
) => string = (clock: string, options: HoursTextOptions): string => {
  const minuteOfDay: number | null = WorkingHours.parseClock(clock);
  const locale: string = getDateLocale(options.translator.language);

  if (minuteOfDay === null) {
    return clock;
  }

  if (!options.use12HourFormat) {
    return writeClockInLocale(clock, locale);
  }

  const format: ReaderDateTimeFormat | null = getDateTimeFormat({
    locale: locale,
    timezones: ["UTC"],
    options: { hour: "numeric", minute: "2-digit", hour12: true },
  });

  return format
    ? format.format(
        new Date(
          Date.UTC(2024, 0, 1, Math.floor(minuteOfDay / 60), minuteOfDay % 60),
        ),
      )
    : clock;
};

/*
 * The days, as few words as they take: "Mon–Fri", "Mon, Wed, Fri",
 * "Mon–Wed, Fri", "Sat, Sun", or "Every day". Days in a row - three or more -
 * are one range.
 */
export const describeDays: (
  days: ReadonlyArray<number>,
  translator: Translator,
) => string = (days: ReadonlyArray<number>, translator: Translator): string => {
  const sorted: Array<number> = Array.from(new Set(days))
    .filter((day: number): boolean => {
      return day >= 0 && day <= 6;
    })
    .sort((a: number, b: number): number => {
      return a - b;
    });

  if (sorted.length === 7) {
    return translator.translateText(WORKING_HOURS_EVERY_DAY)!;
  }

  const name: (day: number) => string = (day: number): string => {
    return translator.translateText(WORKING_HOURS_DAY_SHORT_NAMES[day]!)!;
  };

  const runs: Array<Array<number>> = [];

  for (const day of sorted) {
    const run: Array<number> | undefined = runs[runs.length - 1];

    if (run && run[run.length - 1] === day - 1) {
      run.push(day);
      continue;
    }

    runs.push([day]);
  }

  // The days' names joined as they are written: "دوشنبه، چهارشنبه" in Persian.
  return joinList(
    runs.map((run: Array<number>): string => {
      if (run.length >= 3) {
        return `${name(run[0]!)}${WORKING_HOURS_RANGE_DASH}${name(
          run[run.length - 1]!,
        )}`;
      }

      return joinList(run.map(name));
    }),
  );
};

// From one time to another: "09:00–17:00", or "9:00 AM – 5:00 PM".
const describeRange: (
  from: string,
  to: string,
  options: HoursTextOptions,
) => string = (from: string, to: string, options: HoursTextOptions): string => {
  const separator: string = options.use12HourFormat
    ? WORKING_HOURS_SPACED_RANGE_DASH
    : WORKING_HOURS_RANGE_DASH;

  return `${formatClock(from, options)}${separator}${formatClock(to, options)}`;
};

const describeSpan: (
  span: WorkingHoursSpan,
  options: HoursTextOptions,
) => string = (span: WorkingHoursSpan, options: HoursTextOptions): string => {
  if (span.endsDaysLater === (WorkingHours.endsNextDay(span) ? 1 : 0)) {
    return `${describeDays(span.days, options.translator)} ${describeRange(
      span.from,
      span.to,
      options,
    )}`;
  }

  // Longer than a day, they say where each begins and ends: "Fri 17:00 – Mon 09:00".
  return joinList(
    span.days.map((day: number): string => {
      const endDay: number = (day + span.endsDaysLater) % 7;

      return `${describeDays([day], options.translator)} ${formatClock(
        span.from,
        options,
      )} – ${describeDays([endDay], options.translator)} ${formatClock(
        span.to,
        options,
      )}`;
    }),
  );
};

/*
 * The hours and their zone: "Mon–Fri 09:00–17:00 (Europe/London)". Null when
 * they never open, or are in no zone OneUptime knows.
 */
export const describeHours: (
  input: WorkingHoursInput,
  options: HoursTextOptions,
) => string | null = (
  input: WorkingHoursInput,
  options: HoursTextOptions,
): string | null => {
  if (WorkingHours.getProblem(input)) {
    return null;
  }

  const spans: Array<WorkingHoursSpan> = WorkingHours.getSpans(input);

  if (spans.length === 0) {
    return null;
  }

  /*
   * Days that keep different hours are clauses of one line, set off with
   * the semicolon of the script their names are written in: "Mon–Thu
   * 08:30–18:00; Fri 08:30–15:00", "؛ " in Persian, "；" in Chinese - and
   * " ; " in French, whose day names the translator gave.
   */
  const hours: string = joinClauses(
    spans.map((span: WorkingHoursSpan): string => {
      return describeSpan(span, options);
    }),
    options.translator.language,
  );

  return options.withTimezone === false
    ? hours
    : `${hours} (${input.timezone!.trim()})`;
};
