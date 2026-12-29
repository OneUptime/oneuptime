import StatusPageSubscriber from "Common/Models/DatabaseModels/StatusPageSubscriber";
import OneUptimeDate from "Common/Types/Date";
import EventInterval from "Common/Types/Events/EventInterval";
import Field from "Common/UI/Components/Forms/Types/Field";
import FormFieldSchemaType from "Common/UI/Components/Forms/Types/FormFieldSchemaType";
import {
  PluralTemplate,
  Translator,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import StatusPageReportScheduleUtil, {
  StatusPageReportScheduleColumns,
  StatusPageReportScheduleFacts,
} from "Common/Utils/StatusPage/ReportSchedule";
import React from "react";

/*
 * The uptime report, on Subscribe by Email and on Update Subscription: one
 * checkbox, with how often a report goes out and what the next one covers
 * under it.
 *
 * It is a choice of its own, whatever else the page lets subscribers choose,
 * and it stands on the form rather than in the folded Preferences: someone
 * who only wants to hear about incidents should not find out from the first
 * report that they get those too, and then stop everything to be rid of them
 * (#12474).
 *
 * Offered only on a page that sends reports, whose public settings then hold
 * them (statusPage.reports).
 */

export interface StatusPageReportsSettings
  extends StatusPageReportScheduleColumns {
  // Whether a new subscriber who does not choose gets them.
  sendReportsToNewSubscribers?: boolean | undefined;
}

/*
 * How often, with what a report is. One of a unit is a sentence of its own:
 * Russian writes 21 and 31 with its "one" form too, where "every month"
 * would be wrong.
 */
export const REPORT_HOW_OFTEN: Record<
  EventInterval,
  { single: string; several: PluralTemplate }
> = {
  [EventInterval.Hour]: {
    single: translationKey("A summary of uptime and incidents, every hour."),
    several: {
      one: "A summary of uptime and incidents, every {{count}} hour.",
      other: "A summary of uptime and incidents, every {{count}} hours.",
    },
  },
  [EventInterval.Day]: {
    single: translationKey("A summary of uptime and incidents, every day."),
    several: {
      one: "A summary of uptime and incidents, every {{count}} day.",
      other: "A summary of uptime and incidents, every {{count}} days.",
    },
  },
  [EventInterval.Week]: {
    single: translationKey("A summary of uptime and incidents, every week."),
    several: {
      one: "A summary of uptime and incidents, every {{count}} week.",
      other: "A summary of uptime and incidents, every {{count}} weeks.",
    },
  },
  [EventInterval.Month]: {
    single: translationKey("A summary of uptime and incidents, every month."),
    several: {
      one: "A summary of uptime and incidents, every {{count}} month.",
      other: "A summary of uptime and incidents, every {{count}} months.",
    },
  },
  [EventInterval.Year]: {
    single: translationKey("A summary of uptime and incidents, every year."),
    several: {
      one: "A summary of uptime and incidents, every {{count}} year.",
      other: "A summary of uptime and incidents, every {{count}} years.",
    },
  },
};

// When the next one is sent and the days it covers, or the one day.
export const REPORT_NEXT_ONE: { days: string; oneDay: string } = {
  days: translationKey(
    "The next one is sent on {{date}} and covers {{startDate}} to {{endDate}}.",
  ),
  oneDay: translationKey(
    "The next one is sent on {{date}} and covers {{coveredDate}}.",
  ),
};

/*
 * The page's schedule in the reader's words, a sentence each: what a report is
 * and how often one goes out, then when the next one does and what it covers.
 * The dates are read in the report's own timezone, as the report writes them.
 */
export const getReportScheduleSentences: (data: {
  reports: StatusPageReportsSettings;
  translator: Translator;
  now?: Date | undefined;
}) => Array<string> = (data: {
  reports: StatusPageReportsSettings;
  translator: Translator;
  now?: Date | undefined;
}): Array<string> => {
  const { translator } = data;
  const facts: StatusPageReportScheduleFacts =
    StatusPageReportScheduleUtil.getFacts({
      columns: data.reports,
      now: data.now,
    });

  if (!facts.recurring || !facts.nextSendAt || !facts.period) {
    return [];
  }

  const day: (date: Date) => string = (date: Date): string => {
    return OneUptimeDate.getDateAsCustomFormattedStringInTimezone({
      date: date,
      format: "MMM D, YYYY",
      timezone: facts.timezone,
    });
  };

  const count: number = Math.floor(facts.recurring.intervalCount.toNumber());
  const howOften: { single: string; several: PluralTemplate } =
    REPORT_HOW_OFTEN[facts.recurring.intervalType];
  const date: string = day(facts.nextSendAt);
  const startDate: string = day(facts.period.startDate);
  const endDate: string = day(facts.period.endDate);

  return [
    count === 1
      ? translator.translateText(howOften.single) || howOften.single
      : translator.translatePlural(howOften.several, count),
    startDate === endDate
      ? translator.translateTemplate(REPORT_NEXT_ONE.oneDay, {
          date: date,
          coveredDate: startDate,
        })
      : translator.translateTemplate(REPORT_NEXT_ONE.days, {
          date: date,
          startDate: startDate,
          endDate: endDate,
        }),
  ];
};

// The checkbox, for a page that sends reports.
export const getSubscribeToReportsField: (data: {
  reports: StatusPageReportsSettings;
  title: string;
  translator: Translator;
}) => Field<StatusPageSubscriber> = (data: {
  reports: StatusPageReportsSettings;
  title: string;
  translator: Translator;
}): Field<StatusPageSubscriber> => {
  return {
    field: {
      isSubscribedToReports: true,
    },
    title: data.title,
    description: (
      <>
        {getReportScheduleSentences(data).map((sentence: string) => {
          return (
            <span className="block" key={sentence}>
              {sentence}
            </span>
          );
        })}
      </>
    ),
    hideColumnDescription: true,
    fieldType: FormFieldSchemaType.Checkbox,
    required: false,
    defaultValue: data.reports.sendReportsToNewSubscribers !== false,
  };
};
