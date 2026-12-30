import RestrictionTimes from "Common/Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours from "Common/Types/OnCallDutyPolicy/WorkingHours";
import OnCallRuleWhenToPage from "Common/Types/OnCallDutyPolicy/OnCallRuleWhenToPage";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";
import {
  HoursTextOptions,
  describeHours,
  formatClock,
} from "Common/UI/Utils/HoursText";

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
 * The hours are said on the rule's own clock, as all hours are
 * (Common/UI/Utils/HoursText).
 */

// The records an on-call rule pages for: its sentence names them.
export enum OnCallRuleRecord {
  Alert = "Alert",
  Incident = "Incident",
  AlertEpisode = "AlertEpisode",
  IncidentEpisode = "IncidentEpisode",
}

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

// The hours of the rule and their zone, or null when they never open.
export const describeWorkingHours: (
  rule: WorkingHoursOfRule,
  options: HoursTextOptions,
) => string | null = (
  rule: WorkingHoursOfRule,
  options: HoursTextOptions,
): string | null => {
  return describeHours(
    { hours: rule.workingHours, timezone: rule.workingHoursTimezone },
    options,
  );
};

/*
 * What the rule does with a match outside its hours, in one sentence - or
 * null for a rule that pages right away, or whose hours never open.
 */
export const getWorkingHoursSummary: (
  rule: WorkingHoursOfRule,
  record: OnCallRuleRecord,
  options: HoursTextOptions,
) => string | null = (
  rule: WorkingHoursOfRule,
  record: OnCallRuleRecord,
  options: HoursTextOptions,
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
  options: HoursTextOptions,
) => string | null = (
  rule: WorkingHoursOfRule,
  options: HoursTextOptions,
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
