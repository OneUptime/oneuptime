import InBetween from "../BaseDatabase/InBetween";
import TimeRange from "./TimeRange";
import OneUptimeDate from "../Date";

export default interface RangeStartAndEndDateTime {
  startAndEndDate?: InBetween<Date> | undefined;
  range: TimeRange;
}

export class RangeStartAndEndDateTimeUtil {
  /*
   * `now` reads a preset as of another moment than this one: which preset
   * reaches back to a given time (ExceptionsCoveringTimeRange).
   */
  public static getStartAndEndDate(
    dashboardStartAndEndDate: RangeStartAndEndDateTime,
    now?: Date | undefined,
  ): InBetween<Date> {
    const currentDate: Date = now
      ? new Date(now.getTime())
      : OneUptimeDate.getCurrentDate();

    // 5 mins.
    if (dashboardStartAndEndDate.range === TimeRange.PAST_FIVE_MINS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveMinutes(currentDate, -5),
        currentDate,
      );
    }

    // 15 mins.
    if (dashboardStartAndEndDate.range === TimeRange.PAST_FIFTEEN_MINS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveMinutes(currentDate, -15),
        currentDate,
      );
    }

    // 30 mins.
    if (dashboardStartAndEndDate.range === TimeRange.PAST_THIRTY_MINS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveMinutes(currentDate, -30),
        currentDate,
      );
    }

    if (dashboardStartAndEndDate.range === TimeRange.PAST_ONE_HOUR) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveHours(currentDate, -1),
        currentDate,
      );
    }

    // two hours.
    if (dashboardStartAndEndDate.range === TimeRange.PAST_TWO_HOURS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveHours(currentDate, -2),
        currentDate,
      );
    }

    // three hours
    if (dashboardStartAndEndDate.range === TimeRange.PAST_THREE_HOURS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveHours(currentDate, -3),
        currentDate,
      );
    }

    /*
     * Days and weeks are fixed lengths, 24 hours a day, not calendar days:
     * a calendar day in the viewer's time zone is 23 or 25 hours long on the
     * day its clocks change, so "Past 1 Day" read an hour too few or too
     * many there, and a different window from the same range resolved in
     * UTC. Months stay calendar months.
     */
    if (dashboardStartAndEndDate.range === TimeRange.PAST_ONE_DAY) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveHours(currentDate, -24),
        currentDate,
      );
    }

    // two days .
    if (dashboardStartAndEndDate.range === TimeRange.PAST_TWO_DAYS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveHours(currentDate, -2 * 24),
        currentDate,
      );
    }

    if (dashboardStartAndEndDate.range === TimeRange.PAST_ONE_WEEK) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveHours(currentDate, -7 * 24),
        currentDate,
      );
    }

    // two weeks.
    if (dashboardStartAndEndDate.range === TimeRange.PAST_TWO_WEEKS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveHours(currentDate, -14 * 24),
        currentDate,
      );
    }

    if (dashboardStartAndEndDate.range === TimeRange.PAST_ONE_MONTH) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveMonths(currentDate, -1),
        currentDate,
      );
    }

    // three months.
    if (dashboardStartAndEndDate.range === TimeRange.PAST_THREE_MONTHS) {
      return new InBetween<Date>(
        OneUptimeDate.addRemoveMonths(currentDate, -3),
        currentDate,
      );
    }

    // custom
    return (
      dashboardStartAndEndDate.startAndEndDate ||
      new InBetween<Date>(currentDate, currentDate)
    );
  }
}
