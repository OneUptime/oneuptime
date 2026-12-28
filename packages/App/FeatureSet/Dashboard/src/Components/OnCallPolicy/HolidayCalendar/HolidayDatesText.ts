import OneUptimeDate from "Common/Types/Date";
import HolidayCalendarUtil from "Common/Types/OnCallDutyPolicy/HolidayCalendar";
import { Translator } from "Common/UI/Utils/TranslateTemplate";

/*
 * The days of a holiday as its calendar's page lists them (#12639), in the
 * reader's language: "Fri, Dec 25, 2026" for one day, "Dec 24 – 26, 2026"
 * for several.
 *
 * A holiday is days, not moments: each is written as the day it is, read
 * on UTC's clock at that day's midnight, so no reader's time zone moves it
 * to the day before.
 */

// The day's midnight on UTC's clock: the day itself, in any zone's words.
const UTC: string = "UTC";

function toUtcMidnight(date: string): Date {
  return new Date(`${date}T00:00:00.000Z`);
}

export function getHolidayDatesText(data: {
  startsOn: string;
  endsOn: string;
  translator: Translator;
}): string {
  if (!HolidayCalendarUtil.isDate(data.startsOn)) {
    return data.translator.translateText("Not a date") || data.startsOn;
  }

  const endsOn: string = HolidayCalendarUtil.isDate(data.endsOn)
    ? data.endsOn
    : data.startsOn;

  if (endsOn <= data.startsOn) {
    return OneUptimeDate.getDateAsFormattedStringInTimezone({
      date: toUtcMidnight(data.startsOn),
      timezone: UTC,
      onlyShowDate: true,
      showWeekday: true,
      hideZone: true,
    });
  }

  return OneUptimeDate.getDayRangeInTimezoneString({
    start: toUtcMidnight(data.startsOn),
    end: toUtcMidnight(endsOn),
    timezone: UTC,
  });
}
