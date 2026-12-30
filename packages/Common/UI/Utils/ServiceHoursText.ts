import {
  ServiceHoursOfRecord,
  getServiceHoursInput,
  leavesOutHolidays,
} from "../../Utils/ServiceHours";
import { HoursTextOptions, describeHours } from "./HoursText";
import { translationKey } from "./TranslateTemplate";

/*
 * SERVICE HOURS IN WORDS (Utils/ServiceHours): what an SLO's or a status
 * page's numbers are measured over, wherever such a number is shown. Nothing
 * is said of a record that is measured around the clock.
 */

// On a bar, a day and a figure of a period with no service hour in it.
export const OUTSIDE_SERVICE_HOURS: string = translationKey(
  "Outside service hours",
);

export const MEASURED_DURING_SERVICE_HOURS: string = translationKey(
  "Measured during service hours: {{hours}}",
);

// Beside one figure among others, in a table: the hours are its tooltip.
export const DURING_SERVICE_HOURS: string = translationKey(
  "During service hours",
);

export const SERVICE_HOURS_EXCEPT_ON_HOLIDAYS: string = translationKey(
  "{{hours}}, except on holidays",
);

/*
 * The hours as they are said on a page: "Mon–Sat 08:00–20:00; Sun
 * 09:00–19:00 (America/Detroit), except on holidays". Null for a record that
 * is measured around the clock.
 */
export const describeServiceHours: (
  record: ServiceHoursOfRecord | null | undefined,
  options: HoursTextOptions,
) => string | null = (
  record: ServiceHoursOfRecord | null | undefined,
  options: HoursTextOptions,
): string | null => {
  const hours: string | null = describeHours(
    getServiceHoursInput(record),
    options,
  );

  if (hours && record && leavesOutHolidays(record)) {
    return options.translator.translateTemplate(
      SERVICE_HOURS_EXCEPT_ON_HOLIDAYS,
      { hours: hours },
    );
  }

  return hours;
};

// "Measured during service hours: Mon–Fri 09:00–17:00 (Europe/London)".
export const getServiceHoursNote: (
  record: ServiceHoursOfRecord | null | undefined,
  options: HoursTextOptions,
  template?: string | undefined,
) => string | null = (
  record: ServiceHoursOfRecord | null | undefined,
  options: HoursTextOptions,
  template?: string | undefined,
): string | null => {
  const hours: string | null = describeServiceHours(record, options);

  return hours
    ? options.translator.translateTemplate(
        template || MEASURED_DURING_SERVICE_HOURS,
        { hours: hours },
        { setsValuesApart: true },
      )
    : null;
};
