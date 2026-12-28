import {
  ReaderDateTimeFormat,
  getDateLocale,
  getDateTimeFormat,
  writeClockInLocale,
} from "Common/Types/DateLanguage";
import RestrictionTimes from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours, {
  WorkingHoursSpan,
} from "Common/Types/OnCallDutyPolicy/WorkingHours";
import OnCallRuleWhenToPage from "Common/Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import { JSONObject } from "Common/Types/JSON";
import { Translator, translationKey } from "Common/UI/Utils/TranslateTemplate";
import { joinClauses, joinList } from "Common/UI/Utils/ListSeparator";

/*
 * AN ON-CALL RULE'S WORKING HOURS, IN THE READER'S WORDS.
 *
 * A rule set to "Only during working hours" says what that means in one
 * plain sentence, under the choice on its form - "Alerts that match this rule
 * outside Mon–Fri 09:00–17:00 (Europe/London) wait, and paging starts at
 * 09:00." - and in a few words on its row in the rules table: "Pages only
 * Mon–Fri 09:00–17:00 (Europe/London)". A rule that pages right away says
 * nothing: nothing about it changed.
 *
 * The hours are said on the rule's own clock - the zone they are in, named
 * after them - with the day names the Dashboard already translates, and the
 * time the way the reader's clock shows it: 09:00, or 9:00 AM.
 */

// The records an on-call rule pages for: its sentence names them.
export enum OnCallRuleRecord {
  Alert = "Alert",
  Incident = "Incident",
  AlertEpisode = "AlertEpisode",
  IncidentEpisode = "IncidentEpisode",
}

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

export interface WorkingHoursSummaryTemplates {
  // Every day of the hours begins at the same time.
  startsAt: string;
  // The days begin at different times.
  startsWhenTheyBegin: string;
}

// What happens to a match outside the hours, said for each kind of record.
export const WORKING_HOURS_SUMMARIES: Record<
  OnCallRuleRecord,
  WorkingHoursSummaryTemplates
> = {
  [OnCallRuleRecord.Alert]: {
    startsAt: translationKey(
      "Alerts that match this rule outside {{hours}} wait, and paging starts at {{time}}.",
    ),
    startsWhenTheyBegin: translationKey(
      "Alerts that match this rule outside {{hours}} wait, and paging starts when working hours begin.",
    ),
  },
  [OnCallRuleRecord.Incident]: {
    startsAt: translationKey(
      "Incidents that match this rule outside {{hours}} wait, and paging starts at {{time}}.",
    ),
    startsWhenTheyBegin: translationKey(
      "Incidents that match this rule outside {{hours}} wait, and paging starts when working hours begin.",
    ),
  },
  [OnCallRuleRecord.AlertEpisode]: {
    startsAt: translationKey(
      "Alert episodes that match this rule outside {{hours}} wait, and paging starts at {{time}}.",
    ),
    startsWhenTheyBegin: translationKey(
      "Alert episodes that match this rule outside {{hours}} wait, and paging starts when working hours begin.",
    ),
  },
  [OnCallRuleRecord.IncidentEpisode]: {
    startsAt: translationKey(
      "Incident episodes that match this rule outside {{hours}} wait, and paging starts at {{time}}.",
    ),
    startsWhenTheyBegin: translationKey(
      "Incident episodes that match this rule outside {{hours}} wait, and paging starts when working hours begin.",
    ),
  },
};

// On the rule's row in the rules table.
export const WORKING_HOURS_ROW_SUMMARY: string = translationKey(
  "Pages only {{hours}}",
);

/*
 * A rule whose working hours leave a holiday calendar's holidays out
 * (#12639): its row, and the sentence under its choice, say so.
 */
export const WORKING_HOURS_ROW_SUMMARY_WITHOUT_HOLIDAYS: string =
  translationKey("Pages only {{hours}}, not on holidays");

export const WORKING_HOURS_HOLIDAYS_NOTE: string = translationKey(
  "On a holiday of the holiday calendar picked, paging starts on the next working day.",
);

/*
 * The dash of a range - "Mon–Fri", "09:00–17:00" - held to the words on
 * either side by word joiners, so a line never breaks inside a range:
 * "09:00–" at the end of one line and "17:00" on the next.
 */
export const WORKING_HOURS_RANGE_DASH: string = "\u2060–\u2060";

// Between 12-hour times, which carry their AM and PM: "9:00 AM – 5:00 PM".
const WORKING_HOURS_SPACED_RANGE_DASH: string = "\u00a0–\u00a0";

export interface WorkingHoursTextOptions {
  translator: Translator;
  // The reader's clock: 9:00 AM, or 09:00.
  use12HourFormat: boolean;
  /*
   * Whether the hours end with their zone: "(Europe/London)". Left out, they
   * do; a line too short for it - the folded More fields line - leaves it out.
   */
  withTimezone?: boolean | undefined;
}

export interface WorkingHoursOfRule {
  whenToPage?: OnCallRuleWhenToPage | string | null | undefined;
  workingHours?: RestrictionTimes | JSONObject | null | undefined;
  workingHoursTimezone?: string | null | undefined;
  // The holiday calendar the hours leave out: its id, or the form's pick.
  workingHoursHolidayCalendarId?: unknown;
  workingHoursHolidayCalendar?: unknown;
}

// Whether the rule's working hours leave a holiday calendar's holidays out.
export const hasHolidayCalendar: (rule: WorkingHoursOfRule) => boolean = (
  rule: WorkingHoursOfRule,
): boolean => {
  return Boolean(
    rule.workingHoursHolidayCalendarId || rule.workingHoursHolidayCalendar,
  );
};

/*
 * "17:00" as the reader's clock shows it: "17:00", "17.00" in Danish,
 * "۱۷:۰۰" in Persian (writeClockInLocale, #7914), or "5:00 PM" on a
 * 12-hour clock. A clock of the day, not an instant: written at UTC.
 */
export const formatClock: (
  clock: string,
  options: WorkingHoursTextOptions,
) => string = (clock: string, options: WorkingHoursTextOptions): string => {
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
  options: WorkingHoursTextOptions,
) => string = (
  from: string,
  to: string,
  options: WorkingHoursTextOptions,
): string => {
  const separator: string = options.use12HourFormat
    ? WORKING_HOURS_SPACED_RANGE_DASH
    : WORKING_HOURS_RANGE_DASH;

  return `${formatClock(from, options)}${separator}${formatClock(to, options)}`;
};

const describeSpan: (
  span: WorkingHoursSpan,
  options: WorkingHoursTextOptions,
) => string = (
  span: WorkingHoursSpan,
  options: WorkingHoursTextOptions,
): string => {
  if (span.endsDaysLater <= 1) {
    return `${describeDays(span.days, options.translator)} ${describeRange(
      span.from,
      span.to,
      options,
    )}`;
  }

  // Hours over several days say where each begins and ends: "Fri 17:00 – Mon 09:00".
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
export const describeWorkingHours: (
  rule: WorkingHoursOfRule,
  options: WorkingHoursTextOptions,
) => string | null = (
  rule: WorkingHoursOfRule,
  options: WorkingHoursTextOptions,
): string | null => {
  const timezone: string | null | undefined = rule.workingHoursTimezone;

  if (
    WorkingHours.getProblem({ hours: rule.workingHours, timezone: timezone })
  ) {
    return null;
  }

  const spans: Array<WorkingHoursSpan> = WorkingHours.getSpans({
    hours: rule.workingHours,
    timezone: timezone,
  });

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
    : `${hours} (${timezone!.trim()})`;
};

/*
 * What the rule does with a match outside its hours, in one sentence - or
 * null for a rule that pages right away, or whose hours never open.
 */
export const getWorkingHoursSummary: (
  rule: WorkingHoursOfRule,
  record: OnCallRuleRecord,
  options: WorkingHoursTextOptions,
) => string | null = (
  rule: WorkingHoursOfRule,
  record: OnCallRuleRecord,
  options: WorkingHoursTextOptions,
): string | null => {
  if (rule.whenToPage !== OnCallRuleWhenToPage.WorkingHours) {
    return null;
  }

  const hours: string | null = describeWorkingHours(rule, options);

  if (!hours) {
    return null;
  }

  const templates: WorkingHoursSummaryTemplates =
    WORKING_HOURS_SUMMARIES[record];
  const start: string | null = WorkingHours.getStartTime({
    hours: rule.workingHours,
    timezone: rule.workingHoursTimezone,
  });

  const summary: string = start
    ? options.translator.translateTemplate(templates.startsAt, {
        hours: hours,
        time: formatClock(start, options),
      })
    : options.translator.translateTemplate(templates.startsWhenTheyBegin, {
        hours: hours,
      });

  return hasHolidayCalendar(rule)
    ? `${summary} ${options.translator.translateText(WORKING_HOURS_HOLIDAYS_NOTE)}`
    : summary;
};

/*
 * The rule's row: "Pages only Mon–Fri 09:00–17:00 (Europe/London)" - or
 * null for a rule that pages right away, or whose hours never open.
 */
/*
 * Under the name of a rule that waits for working hours with a window to
 * check (#11522): one saved on other days than its times fall on, which
 * the upgrade left as it pages. Its form says which, and what to do.
 */
export const WORKING_HOURS_TO_CHECK: string = translationKey(
  "Working hours to check",
);

// Whether a rule that waits for its working hours has a window to check.
export const hasWorkingHoursToCheck: (rule: WorkingHoursOfRule) => boolean = (
  rule: WorkingHoursOfRule,
): boolean => {
  return (
    rule.whenToPage === OnCallRuleWhenToPage.WorkingHours &&
    WorkingHours.getWindowsToCheck({
      hours: rule.workingHours,
      timezone: rule.workingHoursTimezone,
    }).length > 0
  );
};

export const getWorkingHoursRowSummary: (
  rule: WorkingHoursOfRule,
  options: WorkingHoursTextOptions,
) => string | null = (
  rule: WorkingHoursOfRule,
  options: WorkingHoursTextOptions,
): string | null => {
  if (rule.whenToPage !== OnCallRuleWhenToPage.WorkingHours) {
    return null;
  }

  const hours: string | null = describeWorkingHours(rule, options);

  if (!hours) {
    return null;
  }

  return options.translator.translateTemplate(
    hasHolidayCalendar(rule)
      ? WORKING_HOURS_ROW_SUMMARY_WITHOUT_HOLIDAYS
      : WORKING_HOURS_ROW_SUMMARY,
    {
      hours: hours,
    },
  );
};
