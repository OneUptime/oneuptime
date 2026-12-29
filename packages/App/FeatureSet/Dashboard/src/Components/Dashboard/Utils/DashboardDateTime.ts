import OneUptimeDate from "Common/Types/Date";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";

/**
 * Every timestamp a dashboard widget shows goes through here.
 *
 * Widgets used to print bare dates ("Jul 16, 2026"), which is unusable on a
 * dashboard: three incidents declared on the same day all read identically,
 * and a log stream where every line carries the same date tells you nothing.
 * So a widget timestamp is always date *and* time of day.
 *
 * Widget columns are narrow, so the visible label stays compact (no timezone
 * abbreviation, no seconds unless the surface needs them) and the full,
 * timezone-qualified, second-precision timestamp goes in the cell's `title`
 * so it is one hover away.
 *
 * Both parts resolve through OneUptimeDate's current-timezone helpers, so a
 * user who picked a timezone in User Settings reads that wall clock here too,
 * and the date and the time can never disagree about which zone they are in.
 */

// What a cell shows when there is no usable timestamp.
export const NO_DATE_LABEL: string = EMPTY_VALUE_MARK;

export interface DashboardDateTime {
  // Compact, for the cell itself: "Jul 16, 2026 14:32".
  label: string;
  // Full precision, for the cell's title attribute: "Jul 16 2026, 14:32:05 PDT".
  title: string;
}

export interface DashboardDateTimeOptions {
  /*
   * Surfaces where sub-minute ordering matters (log lines, spans) put seconds
   * in the visible label too.
   */
  showSeconds?: boolean | undefined;
}

/**
 * Anything a widget hands us — a Date, an ISO string off the API, null,
 * undefined, or junk — resolved to a Date we can format, or null.
 */
function toDisplayableDate(
  date: Date | string | null | undefined,
): Date | null {
  if (date === null || date === undefined || date === "") {
    return null;
  }

  let parsed: Date;

  try {
    parsed = OneUptimeDate.fromString(date);
  } catch {
    // fromString throws on a value that is not a Date, string or date JSON.
    return null;
  }

  if (!(parsed instanceof Date) || Number.isNaN(parsed.getTime())) {
    return null;
  }

  return parsed;
}

/**
 * The label + hover title a widget should render for a timestamp. Never
 * throws: an absent or unparseable date yields the placeholder and no title.
 */
export function getDashboardDateTime(
  date: Date | string | null | undefined,
  options?: DashboardDateTimeOptions | undefined,
): DashboardDateTime {
  const displayableDate: Date | null = toDisplayableDate(date);

  if (!displayableDate) {
    return {
      label: NO_DATE_LABEL,
      title: "",
    };
  }

  const datePart: string = OneUptimeDate.getDateAsLocalFormattedString(
    displayableDate,
    true,
  );

  const timePart: string = OneUptimeDate.getLocalTimeString(displayableDate, {
    includeMinutes: true,
    includeSeconds: options?.showSeconds === true,
  });

  /*
   * The label's clock, the one the reader chose (else 24-hour, as the chart
   * axes beside the widget), so its hover title reads as the label does.
   */
  return {
    label: `${datePart} ${timePart}`,
    title: OneUptimeDate.getDateAsLocalFormattedString(
      displayableDate,
      false, // onlyShowDate
      OneUptimeDate.getChosen12HourFormatOr(false), // use12HourFormat
      true, // showSeconds
    ),
  };
}

/**
 * The visible label on its own, for surfaces that have nowhere to hang a
 * title attribute (honeycomb tooltip rows, for example).
 */
export function getDashboardDateTimeLabel(
  date: Date | string | null | undefined,
  options?: DashboardDateTimeOptions | undefined,
): string {
  return getDashboardDateTime(date, options).label;
}

export interface DashboardSpanLabels {
  start: string;
  end: string;
}

const DAY_IN_MS: number = 24 * 60 * 60 * 1000;

/*
 * Past this a day of the month says enough, and past the next the month
 * does: the same steps the chart axes take (Common/UI/Components/Charts/
 * Utils/XAxis.ts) as their buckets widen.
 */
const SPAN_LABELLED_BY_DAY_AND_TIME_IN_MS: number = 3 * DAY_IN_MS;
const SPAN_LABELLED_BY_DAY_IN_MS: number = 183 * DAY_IN_MS;

/**
 * How to label an instant inside a stretch of time, as a chart's time axis
 * labels its ticks, for a line too small to carry an axis of its own (the
 * Value widget's sparkline) and for the halves its trend compares. Each label
 * is as short as it can be while still telling the instants of the stretch
 * apart:
 *
 *   within one day        "09:00"         "10:00"
 *   up to three days      "21 Oct, 10:00" "22 Oct, 10:00"
 *   up to half a year     "15 Oct"        "22 Oct"
 *   longer                "Apr 2026"      "Oct 2026"
 *
 * Like the axis ticks, the clock is a 24-hour one and the wall clock the
 * configured timezone's, so the labels read the way the charts beside the
 * widget do. Null when either end is not a usable date.
 */
export function getDashboardSpanLabeller(
  start: Date | string | null | undefined,
  end: Date | string | null | undefined,
): ((date: Date) => string) | null {
  const startDate: Date | null = toDisplayableDate(start);
  const endDate: Date | null = toDisplayableDate(end);

  if (!startDate || !endDate) {
    return null;
  }

  const spanInMs: number = Math.abs(endDate.getTime() - startDate.getTime());

  if (
    spanInMs < DAY_IN_MS &&
    OneUptimeDate.getDateAsLocalDayMonthString(startDate) ===
      OneUptimeDate.getDateAsLocalDayMonthString(endDate)
  ) {
    return (date: Date): string => {
      return OneUptimeDate.getLocalTimeString(date);
    };
  }

  if (spanInMs <= SPAN_LABELLED_BY_DAY_AND_TIME_IN_MS) {
    return (date: Date): string => {
      return OneUptimeDate.getDateAsLocalDayMonthTimeString(date);
    };
  }

  if (spanInMs <= SPAN_LABELLED_BY_DAY_IN_MS) {
    return (date: Date): string => {
      return OneUptimeDate.getDateAsLocalDayMonthString(date);
    };
  }

  return (date: Date): string => {
    return OneUptimeDate.getDateAsLocalMonthYearString(date);
  };
}

// The short label of a row's instant, null for a date it cannot read.
export type DashboardRowTimeLabeller = (
  date: Date | string | null | undefined,
) => string | null;

/**
 * How a narrow widget's rows say when each was (DashboardWidgetRoom): as an
 * instant inside the stretch of time they cover together, "09:00" while they
 * are all of one day. The row keeps the whole of it, the date and the
 * seconds, under the pointer.
 */
export function getDashboardRowTimeLabeller(
  dates: ReadonlyArray<Date | string | null | undefined>,
): DashboardRowTimeLabeller {
  let earliest: Date | null = null;
  let latest: Date | null = null;

  for (const date of dates) {
    const displayableDate: Date | null = toDisplayableDate(date);

    if (!displayableDate) {
      continue;
    }

    if (!earliest || displayableDate < earliest) {
      earliest = displayableDate;
    }

    if (!latest || displayableDate > latest) {
      latest = displayableDate;
    }
  }

  const getLabel: ((date: Date) => string) | null = getDashboardSpanLabeller(
    earliest,
    latest,
  );

  return (date: Date | string | null | undefined): string | null => {
    const displayableDate: Date | null = toDisplayableDate(date);

    return displayableDate && getLabel ? getLabel(displayableDate) : null;
  };
}

/*
 * A bucket this long or longer stands for a month or more: the chart axes
 * name it by its month and year.
 */
const BUCKET_LABELLED_BY_MONTH_IN_MS: number = 28 * DAY_IN_MS;

/**
 * The time of one point of a series, named as precisely as the bucket the
 * point stands for, the way a chart's tooltip names the bucket under the
 * pointer (its time axis's labels: Common/UI/Components/Charts/Utils/
 * XAxis.ts):
 *
 *   a bucket shorter than a day   "18 Oct, 22:00"
 *   a day or a week               "18 Oct"
 *   a month or longer             "Oct 2026"
 *
 * Day first, so the hovered point of a Value widget's sparkline reads like
 * the line chart beside it and like the labels at the line's two ends
 * (getDashboardSpanLabeller). An unknown bucket width (zero, or not a
 * number) is read as the finest. The placeholder when the date is unusable.
 */
export function getDashboardBucketLabel(
  date: Date | string | null | undefined,
  bucketWidthMs: number,
): string {
  const displayableDate: Date | null = toDisplayableDate(date);

  if (!displayableDate) {
    return NO_DATE_LABEL;
  }

  if (!(bucketWidthMs >= DAY_IN_MS)) {
    return OneUptimeDate.getDateAsLocalDayMonthTimeString(displayableDate);
  }

  if (bucketWidthMs < BUCKET_LABELLED_BY_MONTH_IN_MS) {
    return OneUptimeDate.getDateAsLocalDayMonthString(displayableDate);
  }

  return OneUptimeDate.getDateAsLocalMonthYearString(displayableDate);
}

// The two ends of a stretch of time, labelled by getDashboardSpanLabeller.
export function getDashboardSpanLabels(
  start: Date | string | null | undefined,
  end: Date | string | null | undefined,
): DashboardSpanLabels | null {
  const label: ((date: Date) => string) | null = getDashboardSpanLabeller(
    start,
    end,
  );

  if (!label) {
    return null;
  }

  return {
    start: label(toDisplayableDate(start) as Date),
    end: label(toDisplayableDate(end) as Date),
  };
}
