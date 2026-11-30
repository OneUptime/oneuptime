import InBetween from "Common/Types/BaseDatabase/InBetween";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";

/*
 * Maps the Profiler's stored rangeMinutes / customWindow to the shared
 * TelemetryTimeRangePicker value, and maps picker presets back to minutes
 * when one of the standard preset durations is picked.
 */
const MINUTES_TO_TIME_RANGE: Readonly<Record<number, TimeRange>> = {
  15: TimeRange.PAST_FIFTEEN_MINS,
  60: TimeRange.PAST_ONE_HOUR,
  1440: TimeRange.PAST_ONE_DAY,
  10080: TimeRange.PAST_ONE_WEEK,
};

export const TIME_RANGE_TO_MINUTES: Readonly<
  Partial<Record<TimeRange, number>>
> = {
  [TimeRange.PAST_FIFTEEN_MINS]: 15,
  [TimeRange.PAST_ONE_HOUR]: 60,
  [TimeRange.PAST_ONE_DAY]: 1440,
  [TimeRange.PAST_ONE_WEEK]: 10080,
};

export function toProfileTimeRangeValue(data: {
  rangeMinutes: number;
  customWindow: { startTime: Date; endTime: Date } | null;
}): RangeStartAndEndDateTime {
  if (data.customWindow) {
    return {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(
        data.customWindow.startTime,
        data.customWindow.endTime,
      ),
    };
  }

  return {
    range: MINUTES_TO_TIME_RANGE[data.rangeMinutes] || TimeRange.PAST_ONE_HOUR,
  };
}
