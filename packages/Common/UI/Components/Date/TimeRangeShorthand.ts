import InBetween from "../../../Types/BaseDatabase/InBetween";
import OneUptimeDate from "../../../Types/Date";
import RangeStartAndEndDateTime, {
  RangeStartAndEndDateTimeUtil,
} from "../../../Types/Time/RangeStartAndEndDateTime";
import TimeRange from "../../../Types/Time/TimeRange";

export interface ParsedRelativeTimeRange {
  value: RangeStartAndEndDateTime;
  matchedPreset: TimeRange | null;
}

const SHORTHAND_PATTERN: RegExp =
  /^(?:(?:now\s*-\s*)|(?:(?:last|past)\s+)|-)?(\d+(?:\.\d+)?)\s*(s|sec|secs|second|seconds|m|min|mins|minute|minutes|h|hr|hrs|hour|hours|d|day|days|w|wk|wks|week|weeks|mo|mon|mons|month|months)$/i;

const SECONDS_PER_MINUTE: number = 60;
const SECONDS_PER_HOUR: number = 60 * 60;
const SECONDS_PER_DAY: number = 24 * 60 * 60;
const SECONDS_PER_WEEK: number = 7 * SECONDS_PER_DAY;
const MAX_DURATION_SECONDS: number = 366 * SECONDS_PER_DAY;
const MIN_STEP_DURATION_MS: number = 60 * 1000;
const FORWARD_NOW_TOLERANCE_MS: number = 1000;

const PRESET_BY_SECONDS: ReadonlyArray<{
  seconds: number;
  range: TimeRange;
}> = [
  { seconds: 5 * SECONDS_PER_MINUTE, range: TimeRange.PAST_FIVE_MINS },
  { seconds: 15 * SECONDS_PER_MINUTE, range: TimeRange.PAST_FIFTEEN_MINS },
  { seconds: 30 * SECONDS_PER_MINUTE, range: TimeRange.PAST_THIRTY_MINS },
  { seconds: SECONDS_PER_HOUR, range: TimeRange.PAST_ONE_HOUR },
  { seconds: 2 * SECONDS_PER_HOUR, range: TimeRange.PAST_TWO_HOURS },
  { seconds: 3 * SECONDS_PER_HOUR, range: TimeRange.PAST_THREE_HOURS },
  { seconds: SECONDS_PER_DAY, range: TimeRange.PAST_ONE_DAY },
  { seconds: 2 * SECONDS_PER_DAY, range: TimeRange.PAST_TWO_DAYS },
  { seconds: SECONDS_PER_WEEK, range: TimeRange.PAST_ONE_WEEK },
  { seconds: 2 * SECONDS_PER_WEEK, range: TimeRange.PAST_TWO_WEEKS },
  { seconds: 30 * SECONDS_PER_DAY, range: TimeRange.PAST_ONE_MONTH },
  { seconds: 90 * SECONDS_PER_DAY, range: TimeRange.PAST_THREE_MONTHS },
];

const PRESET_BY_MONTHS: ReadonlyArray<{
  months: number;
  range: TimeRange;
}> = [
  { months: 1, range: TimeRange.PAST_ONE_MONTH },
  { months: 3, range: TimeRange.PAST_THREE_MONTHS },
];

function isPresetAllowed(
  preset: TimeRange,
  allowedPresets?: ReadonlyArray<TimeRange> | undefined,
): boolean {
  if (!allowedPresets) {
    return true;
  }

  return allowedPresets.includes(preset);
}

/*
 * Parses compact relative time range shorthand typed into TimeRangePickerDropdown
 * (e.g. "15m", "45m", "6h", "3d", "now-2h", "last 90s", "2w", "1mo").
 *
 * When the duration matches an existing rolling preset (and that preset is
 * offered by the picker), returns that rolling TimeRange so dashboards keep
 * auto-refreshing cleanly. Otherwise returns a custom window ending at `now`.
 */
export function parseRelativeTimeRangeShorthand(
  rawInput: string,
  options?: {
    now?: Date | undefined;
    allowedPresets?: ReadonlyArray<TimeRange> | undefined;
  },
): ParsedRelativeTimeRange | null {
  const normalized: string = rawInput.trim().toLowerCase();

  if (!normalized) {
    return null;
  }

  const match: RegExpMatchArray | null = normalized.match(SHORTHAND_PATTERN);

  if (!match) {
    return null;
  }

  const amount: number = Number(match[1]);
  const unit: string = match[2] || "";

  if (!Number.isFinite(amount) || amount <= 0) {
    return null;
  }

  const now: Date = options?.now || OneUptimeDate.getCurrentDate();

  if (
    unit === "mo" ||
    unit === "mon" ||
    unit === "mons" ||
    unit === "month" ||
    unit === "months"
  ) {
    if (amount > 12) {
      return null;
    }

    const matchedMonthPreset: TimeRange | undefined = PRESET_BY_MONTHS.find(
      (entry: { months: number; range: TimeRange }): boolean => {
        return entry.months === amount;
      },
    )?.range;

    if (
      matchedMonthPreset &&
      isPresetAllowed(matchedMonthPreset, options?.allowedPresets)
    ) {
      return {
        value: { range: matchedMonthPreset },
        matchedPreset: matchedMonthPreset,
      };
    }

    const wholeMonths: number = Math.floor(amount);
    const fractionalDays: number = Math.round((amount - wholeMonths) * 30);
    let start: Date =
      wholeMonths > 0 ? OneUptimeDate.addRemoveMonths(now, -wholeMonths) : now;

    if (fractionalDays > 0) {
      start = new Date(
        start.getTime() - fractionalDays * SECONDS_PER_DAY * 1000,
      );
    }

    return {
      value: {
        range: TimeRange.CUSTOM,
        startAndEndDate: new InBetween<Date>(start, new Date(now.getTime())),
      },
      matchedPreset: null,
    };
  }

  let multiplierSeconds: number = 1;

  if (
    unit === "m" ||
    unit === "min" ||
    unit === "mins" ||
    unit === "minute" ||
    unit === "minutes"
  ) {
    multiplierSeconds = SECONDS_PER_MINUTE;
  } else if (
    unit === "h" ||
    unit === "hr" ||
    unit === "hrs" ||
    unit === "hour" ||
    unit === "hours"
  ) {
    multiplierSeconds = SECONDS_PER_HOUR;
  } else if (unit === "d" || unit === "day" || unit === "days") {
    multiplierSeconds = SECONDS_PER_DAY;
  } else if (
    unit === "w" ||
    unit === "wk" ||
    unit === "wks" ||
    unit === "week" ||
    unit === "weeks"
  ) {
    multiplierSeconds = SECONDS_PER_WEEK;
  }

  const totalSeconds: number = Math.round(amount * multiplierSeconds);

  if (totalSeconds <= 0 || totalSeconds > MAX_DURATION_SECONDS) {
    return null;
  }

  const matchedPreset: TimeRange | undefined = PRESET_BY_SECONDS.find(
    (entry: { seconds: number; range: TimeRange }): boolean => {
      return entry.seconds === totalSeconds;
    },
  )?.range;

  if (
    matchedPreset &&
    isPresetAllowed(matchedPreset, options?.allowedPresets)
  ) {
    return {
      value: { range: matchedPreset },
      matchedPreset: matchedPreset,
    };
  }

  const end: Date = new Date(now.getTime());
  const start: Date = new Date(now.getTime() - totalSeconds * 1000);

  return {
    value: {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(start, end),
    },
    matchedPreset: null,
  };
}

/**
 * True when the active window ends strictly before `now`, so stepping forward
 * by one window width moves toward the present instead of into the future.
 */
export function canStepTimeRangeForward(
  value: RangeStartAndEndDateTime,
  now?: Date | undefined,
): boolean {
  if (value.range !== TimeRange.CUSTOM || !value.startAndEndDate) {
    return false;
  }

  const currentNow: Date = now || OneUptimeDate.getCurrentDate();

  return (
    value.startAndEndDate.endValue.getTime() <
    currentNow.getTime() - FORWARD_NOW_TOLERANCE_MS
  );
}

/**
 * Pans the active time window backward or forward by exactly one window width,
 * clamping forward movement so the window never extends past `now`.
 */
export function stepTimeRangeWindow(
  value: RangeStartAndEndDateTime,
  direction: "backward" | "forward",
  now?: Date | undefined,
): RangeStartAndEndDateTime {
  const currentNow: Date = now || OneUptimeDate.getCurrentDate();
  const bounds: InBetween<Date> =
    value.range === TimeRange.CUSTOM && value.startAndEndDate
      ? value.startAndEndDate
      : RangeStartAndEndDateTimeUtil.getStartAndEndDate(value);

  const startMs: number = bounds.startValue.getTime();
  const endMs: number = bounds.endValue.getTime();
  const durationMs: number = Math.max(endMs - startMs, MIN_STEP_DURATION_MS);

  if (direction === "backward") {
    return {
      range: TimeRange.CUSTOM,
      startAndEndDate: new InBetween<Date>(
        new Date(startMs - durationMs),
        new Date(startMs),
      ),
    };
  }

  const nowMs: number = currentNow.getTime();
  const nextEndMs: number = Math.min(endMs + durationMs, nowMs);
  const nextStartMs: number = nextEndMs - durationMs;

  return {
    range: TimeRange.CUSTOM,
    startAndEndDate: new InBetween<Date>(
      new Date(nextStartMs),
      new Date(nextEndMs),
    ),
  };
}
