import { JSONObject } from "../Types/JSON";
import RestrictionTimes from "../Types/OnCallDutyPolicy/RestrictionTimes";
import WorkingHours, {
  WorkingHoursInput,
} from "../Types/OnCallDutyPolicy/WorkingHours";

/*
 * SERVICE HOURS: when a service is promised to work, such as a shop's Monday
 * to Saturday from 08:00 to 20:00. An SLO and a status page can be measured
 * over them alone (#1599).
 *
 * They measure, they never silence: checks, incidents and alerts go on
 * around the clock. The server works every figure out (ou-model-hooks'
 * service_hours.rs); what is here is for the pages that show them.
 */

// The service hours a record holds, or a form.
export interface ServiceHoursOfRecord {
  serviceHours?: RestrictionTimes | JSONObject | null | undefined;
  serviceHoursTimezone?: string | null | undefined;
  // The holiday calendar whose days they leave out: its id, or the form's pick.
  serviceHoursHolidayCalendarId?: unknown;
  serviceHoursHolidayCalendar?: unknown;
  // What the server says of it to a reader who may not know the calendar.
  serviceHoursExceptHolidays?: boolean | undefined;
}

// The hours in the zone they are in, as WorkingHours reads them.
export const getServiceHoursInput: (
  record: ServiceHoursOfRecord | null | undefined,
) => WorkingHoursInput = (
  record: ServiceHoursOfRecord | null | undefined,
): WorkingHoursInput => {
  return {
    hours: record?.serviceHours,
    timezone: record?.serviceHoursTimezone,
  };
};

/*
 * Whether the record's numbers are measured during service hours. Hours that
 * never open, or are in no zone OneUptime knows, are around the clock, as
 * the server reads them.
 */
export const isMeasuredInServiceHours: (
  record: ServiceHoursOfRecord | null | undefined,
) => boolean = (record: ServiceHoursOfRecord | null | undefined): boolean => {
  return WorkingHours.getProblem(getServiceHoursInput(record)) === null;
};

/*
 * How much of an ordinary week counts for the record: 40 of 168 hours for
 * Monday to Friday, 09:00 to 17:00, and all of it (1) around the clock.
 */
export const getShareOfTimeCounted: (
  record: ServiceHoursOfRecord | null | undefined,
) => number = (record: ServiceHoursOfRecord | null | undefined): number => {
  return isMeasuredInServiceHours(record)
    ? WorkingHours.getShareOfWeek(getServiceHoursInput(record))
    : 1;
};

export const leavesOutHolidays: (record: ServiceHoursOfRecord) => boolean = (
  record: ServiceHoursOfRecord,
): boolean => {
  return Boolean(
    record.serviceHoursHolidayCalendarId ||
      record.serviceHoursHolidayCalendar ||
      record.serviceHoursExceptHolidays,
  );
};
