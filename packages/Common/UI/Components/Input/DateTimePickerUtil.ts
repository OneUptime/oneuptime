import OneUptimeDate, { Moment } from "../../../Types/Date";
import {
  getDateLocale,
  getDateTimeFormat,
  writeDigitsInLocale,
  writeStandAloneDayName,
} from "../../../Types/DateLanguage";

export interface WallClockDateTime {
  year: number;
  month: number; // 0-11 (January = 0)
  day: number; // 1-31
  hours: number; // 0-23
  minutes: number; // 0-59
  seconds: number; // 0-59
}

export type MinuteStep = 15 | 5 | 1;

export const MINUTE_STEP_OPTIONS: ReadonlyArray<MinuteStep> = [15, 5, 1];

export const DEFAULT_MINUTE_STEP: MinuteStep = 15;

/*
 * Pick the coarsest minute step that still shows the field's existing minute
 * value so opening the picker on :25 or :07 highlights it right away rather
 * than hiding it behind the 15-minute list.
 */
export const getInitialMinuteStep: (
  selected: WallClockDateTime | null,
) => MinuteStep = (selected: WallClockDateTime | null): MinuteStep => {
  if (!selected || selected.minutes % 15 === 0) {
    return 15;
  }

  if (selected.minutes % 5 === 0) {
    return 5;
  }

  return 1;
};

export interface HourOption {
  value: number; // 1-12 in 12h mode, 0-23 in 24h mode
  label: string;
}

export interface CalendarDayCell {
  year: number;
  month: number; // 0-11
  day: number; // 1-31
  isCurrentMonth: boolean;
  isToday: boolean;
  isSelected: boolean;
  key: string;
}

export interface WeekdayHeader {
  short: string;
  long: string;
}

export interface MonthNameOption {
  index: number; // 0-11
  long: string;
  short: string;
}

const MONDAY_FIRST_LANGUAGES: ReadonlyArray<string> = [
  "da",
  "de",
  "es",
  "fr",
  "it",
  "nb",
  "nl",
  "no",
  "pl",
  "ru",
  "sv",
  "tr",
];

const DAY_FIRST_SLASH_LANGUAGES: ReadonlyArray<string> = [
  "ar",
  "da",
  "de",
  "es",
  "fa",
  "fr",
  "hi",
  "it",
  "nb",
  "nl",
  "no",
  "pl",
  "pt",
  "ru",
  "sv",
  "tr",
];

const ENGLISH_MONTH_MAP: Readonly<Record<string, number>> = {
  jan: 0,
  january: 0,
  feb: 1,
  february: 1,
  mar: 2,
  march: 2,
  apr: 3,
  april: 3,
  may: 4,
  jun: 5,
  june: 5,
  jul: 6,
  july: 6,
  aug: 7,
  august: 7,
  sep: 8,
  sept: 8,
  september: 8,
  oct: 9,
  october: 9,
  nov: 10,
  november: 10,
  dec: 11,
  december: 11,
};

const pad2: (value: number) => string = (value: number): string => {
  return value < 10 ? `0${value}` : `${value}`;
};

const pad4: (value: number) => string = (value: number): string => {
  return String(value).padStart(4, "0");
};

export const isValidCalendarDate: (
  year: number,
  month: number,
  day: number,
) => boolean = (year: number, month: number, day: number): boolean => {
  if (
    !Number.isInteger(year) ||
    !Number.isInteger(month) ||
    !Number.isInteger(day)
  ) {
    return false;
  }

  if (year < 1 || year > 9999 || month < 0 || month > 11 || day < 1) {
    return false;
  }

  const maxDay: number = getDaysInMonth(year, month);
  return day <= maxDay;
};

export const getDaysInMonth: (year: number, month: number) => number = (
  year: number,
  month: number,
): number => {
  return new Date(Date.UTC(year, month + 1, 0)).getUTCDate();
};

export const getMinuteOptions: (step: MinuteStep) => Array<number> = (
  step: MinuteStep,
): Array<number> => {
  const options: Array<number> = [];

  for (let minute: number = 0; minute < 60; minute += step) {
    options.push(minute);
  }

  return options;
};

export const getSecondOptions: () => Array<number> = (): Array<number> => {
  const options: Array<number> = [];

  for (let second: number = 0; second < 60; second += 1) {
    options.push(second);
  }

  return options;
};

/*
 * A 12-hour clock writes its hour without a leading zero ("12", "1".."11");
 * a 24-hour clock keeps the zero ("00".."23").
 */
export const getHourOptions: (
  use12HourFormat: boolean,
  language?: string,
) => Array<HourOption> = (
  use12HourFormat: boolean,
  language?: string,
): Array<HourOption> => {
  const locale: string = getDateLocale(language);

  if (use12HourFormat) {
    const order: Array<number> = [12, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    return order.map((hour: number): HourOption => {
      return {
        value: hour,
        label: writeDigitsInLocale(String(hour), locale),
      };
    });
  }

  const options: Array<HourOption> = [];
  for (let hour: number = 0; hour < 24; hour += 1) {
    options.push({
      value: hour,
      label: writeDigitsInLocale(pad2(hour), locale),
    });
  }

  return options;
};

export const hour24To12: (hours24: number) => {
  hour12: number;
  isPM: boolean;
} = (hours24: number): { hour12: number; isPM: boolean } => {
  const normalized: number = ((hours24 % 24) + 24) % 24;
  const isPM: boolean = normalized >= 12;
  const hour12: number = normalized % 12 === 0 ? 12 : normalized % 12;
  return { hour12, isPM };
};

export const hour12To24: (hour12: number, isPM: boolean) => number = (
  hour12: number,
  isPM: boolean,
): number => {
  if (hour12 === 12) {
    return isPM ? 12 : 0;
  }
  return isPM ? hour12 + 12 : hour12;
};

export const formatPaddedClockUnit: (
  value: number,
  language?: string,
) => string = (value: number, language?: string): string => {
  return writeDigitsInLocale(pad2(value), getDateLocale(language));
};

export const formatLocalizedInteger: (
  value: number,
  language?: string,
) => string = (value: number, language?: string): string => {
  return writeDigitsInLocale(String(value), getDateLocale(language));
};

export const parseWallClockFromDisplayValue: (
  displayValue: string,
) => WallClockDateTime | null = (
  displayValue: string,
): WallClockDateTime | null => {
  const trimmed: string = displayValue.trim();
  if (!trimmed) {
    return null;
  }

  const match: RegExpMatchArray | null = trimmed.match(
    /^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?)?$/,
  );

  if (!match) {
    return null;
  }

  const year: number = parseInt(match[1]!, 10);
  const month: number = parseInt(match[2]!, 10) - 1;
  const day: number = parseInt(match[3]!, 10);
  const hours: number = match[4] !== undefined ? parseInt(match[4], 10) : 0;
  const minutes: number = match[5] !== undefined ? parseInt(match[5], 10) : 0;
  const seconds: number = match[6] !== undefined ? parseInt(match[6], 10) : 0;

  if (
    !isValidCalendarDate(year, month, day) ||
    hours < 0 ||
    hours > 23 ||
    minutes < 0 ||
    minutes > 59 ||
    seconds < 0 ||
    seconds > 59
  ) {
    return null;
  }

  return { year, month, day, hours, minutes, seconds };
};

export const getWallClockFromDate: (date: Date) => WallClockDateTime = (
  date: Date,
): WallClockDateTime => {
  const zoned: ReturnType<typeof Moment.tz> = Moment.tz(
    date,
    OneUptimeDate.getCurrentTimezone().toString(),
  );

  return {
    year: zoned.year(),
    month: zoned.month(),
    day: zoned.date(),
    hours: zoned.hours(),
    minutes: zoned.minutes(),
    seconds: zoned.seconds(),
  };
};

export const getCurrentWallClock: (
  includeSeconds: boolean,
) => WallClockDateTime = (includeSeconds: boolean): WallClockDateTime => {
  const now: WallClockDateTime = getWallClockFromDate(
    OneUptimeDate.getCurrentDate(),
  );

  return {
    ...now,
    seconds: includeSeconds ? now.seconds : 0,
  };
};

export const formatWallClockForInput: (
  parts: WallClockDateTime,
  options: { includeTime: boolean; includeSeconds: boolean },
) => string = (
  parts: WallClockDateTime,
  options: { includeTime: boolean; includeSeconds: boolean },
): string => {
  const datePart: string = `${pad4(parts.year)}-${pad2(parts.month + 1)}-${pad2(parts.day)}`;

  if (!options.includeTime) {
    return datePart;
  }

  const timePart: string = options.includeSeconds
    ? `${pad2(parts.hours)}:${pad2(parts.minutes)}:${pad2(parts.seconds)}`
    : `${pad2(parts.hours)}:${pad2(parts.minutes)}`;

  return `${datePart}T${timePart}`;
};

export const wallClockToIsoString: (
  parts: WallClockDateTime,
  options: { includeTime: boolean; includeSeconds: boolean },
) => string = (
  parts: WallClockDateTime,
  options: { includeTime: boolean; includeSeconds: boolean },
): string => {
  const localValue: string = formatWallClockForInput(parts, options);
  const date: Date = OneUptimeDate.fromDateTimeLocalString(localValue);
  return OneUptimeDate.toString(date);
};

export const getWeekStartDay: (language?: string) => 0 | 1 = (
  language?: string,
): 0 | 1 => {
  const base: string = (language || "en")
    .trim()
    .toLowerCase()
    .split(/[-_]/)[0]!;

  return MONDAY_FIRST_LANGUAGES.includes(base) ? 1 : 0;
};

export const getLocalizedWeekdayHeaders: (
  language: string | undefined,
  weekStartsOn: 0 | 1,
) => Array<WeekdayHeader> = (
  language: string | undefined,
  weekStartsOn: 0 | 1,
): Array<WeekdayHeader> => {
  const locale: string = getDateLocale(language);
  const shortFmt: ReturnType<typeof getDateTimeFormat> = getDateTimeFormat({
    locale,
    timezones: ["UTC"],
    options: { weekday: "short" },
  });
  const narrowFmt: ReturnType<typeof getDateTimeFormat> = getDateTimeFormat({
    locale,
    timezones: ["UTC"],
    options: { weekday: "narrow" },
  });
  const longFmt: ReturnType<typeof getDateTimeFormat> = getDateTimeFormat({
    locale,
    timezones: ["UTC"],
    options: { weekday: "long" },
  });

  // 2026-01-04 is a Sunday in UTC.
  const fallbackShort: Array<string> = [
    "Sun",
    "Mon",
    "Tue",
    "Wed",
    "Thu",
    "Fri",
    "Sat",
  ];
  const fallbackLong: Array<string> = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
  ];

  const rawShortHeaders: Array<string> = [];
  const rawNarrowHeaders: Array<string> = [];
  const rawLongHeaders: Array<string> = [];

  for (let offset: number = 0; offset < 7; offset += 1) {
    const weekdayIndex: number = (weekStartsOn + offset) % 7;
    const referenceDate: Date = new Date(
      Date.UTC(2026, 0, 4 + weekdayIndex, 12, 0, 0),
    );
    rawShortHeaders.push(
      shortFmt?.format(referenceDate) || fallbackShort[weekdayIndex]!,
    );
    rawNarrowHeaders.push(
      narrowFmt?.format(referenceDate) || fallbackShort[weekdayIndex]!,
    );
    rawLongHeaders.push(
      longFmt?.format(referenceDate) || fallbackLong[weekdayIndex]!,
    );
  }

  /*
   * Languages like Persian have no short weekday abbreviations, so Intl's
   * "short" returns full names ("چهارشنبه") that collide across 7 narrow
   * calendar columns. Fall back to "narrow" whenever any short header is long.
   */
  const useNarrow: boolean = rawShortHeaders.some((label: string): boolean => {
    return label.length > 4;
  });
  const chosenShort: Array<string> = useNarrow
    ? rawNarrowHeaders
    : rawShortHeaders;

  return chosenShort.map((shortLabel: string, index: number): WeekdayHeader => {
    return {
      short: writeStandAloneDayName({
        name: shortLabel,
        language,
        context: "standAlone",
      }),
      long: writeStandAloneDayName({
        name: rawLongHeaders[index]!,
        language,
        context: "standAlone",
      }),
    };
  });
};

export const getLocalizedMonthNames: (
  language?: string,
) => Array<MonthNameOption> = (language?: string): Array<MonthNameOption> => {
  const locale: string = getDateLocale(language);
  const longFmt: ReturnType<typeof getDateTimeFormat> = getDateTimeFormat({
    locale,
    timezones: ["UTC"],
    options: { month: "long" },
  });
  const shortFmt: ReturnType<typeof getDateTimeFormat> = getDateTimeFormat({
    locale,
    timezones: ["UTC"],
    options: { month: "short" },
  });

  const fallbackLong: Array<string> = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
  ];
  const fallbackShort: Array<string> = [
    "Jan",
    "Feb",
    "Mar",
    "Apr",
    "May",
    "Jun",
    "Jul",
    "Aug",
    "Sep",
    "Oct",
    "Nov",
    "Dec",
  ];

  const months: Array<MonthNameOption> = [];

  for (let index: number = 0; index < 12; index += 1) {
    const referenceDate: Date = new Date(Date.UTC(2026, index, 15, 12, 0, 0));
    months.push({
      index,
      long: longFmt?.format(referenceDate) || fallbackLong[index]!,
      short: shortFmt?.format(referenceDate) || fallbackShort[index]!,
    });
  }

  return months;
};

export const formatMonthYearHeading: (data: {
  year: number;
  month: number;
  language?: string | undefined;
}) => string = (data: {
  year: number;
  month: number;
  language?: string | undefined;
}): string => {
  const locale: string = getDateLocale(data.language);
  const fmt: ReturnType<typeof getDateTimeFormat> = getDateTimeFormat({
    locale,
    timezones: ["UTC"],
    options: { month: "long", year: "numeric" },
  });
  const referenceDate: Date = new Date(
    Date.UTC(data.year, data.month, 15, 12, 0, 0),
  );

  return fmt?.format(referenceDate) || `${data.year}-${pad2(data.month + 1)}`;
};

export const formatAccessibleDayLabel: (data: {
  year: number;
  month: number;
  day: number;
  language?: string | undefined;
}) => string = (data: {
  year: number;
  month: number;
  day: number;
  language?: string | undefined;
}): string => {
  const locale: string = getDateLocale(data.language);
  const fmt: ReturnType<typeof getDateTimeFormat> = getDateTimeFormat({
    locale,
    timezones: ["UTC"],
    options: {
      weekday: "long",
      year: "numeric",
      month: "long",
      day: "numeric",
    },
  });
  const referenceDate: Date = new Date(
    Date.UTC(data.year, data.month, data.day, 12, 0, 0),
  );

  return (
    fmt?.format(referenceDate) ||
    `${pad4(data.year)}-${pad2(data.month + 1)}-${pad2(data.day)}`
  );
};

export const formatSelectedPreview: (data: {
  parts: WallClockDateTime;
  includeTime: boolean;
  includeSeconds: boolean;
  use12HourFormat: boolean;
  language?: string | undefined;
}) => string = (data: {
  parts: WallClockDateTime;
  includeTime: boolean;
  includeSeconds: boolean;
  use12HourFormat: boolean;
  language?: string | undefined;
}): string => {
  const localValue: string = formatWallClockForInput(data.parts, {
    includeTime: data.includeTime,
    includeSeconds: data.includeSeconds,
  });
  const instant: Date = OneUptimeDate.fromDateTimeLocalString(localValue);

  if (!data.includeTime) {
    return OneUptimeDate.getDateAsLocalDayMonthYearString(instant);
  }

  return OneUptimeDate.getDateAsLocalShortDateTimeString(instant, {
    showYear: true,
    includeSeconds: data.includeSeconds,
    use12HourFormat: data.use12HourFormat,
  });
};

export const buildCalendarMonthGrid: (data: {
  viewYear: number;
  viewMonth: number;
  selected: { year: number; month: number; day: number } | null;
  today: { year: number; month: number; day: number };
  weekStartsOn: 0 | 1;
}) => Array<CalendarDayCell> = (data: {
  viewYear: number;
  viewMonth: number;
  selected: { year: number; month: number; day: number } | null;
  today: { year: number; month: number; day: number };
  weekStartsOn: 0 | 1;
}): Array<CalendarDayCell> => {
  const firstDayWeekday: number = new Date(
    Date.UTC(data.viewYear, data.viewMonth, 1),
  ).getUTCDay();
  const leadingDays: number = (firstDayWeekday - data.weekStartsOn + 7) % 7;
  const daysInViewMonth: number = getDaysInMonth(data.viewYear, data.viewMonth);

  const prevMonth: number = data.viewMonth === 0 ? 11 : data.viewMonth - 1;
  const prevYear: number =
    data.viewMonth === 0 ? data.viewYear - 1 : data.viewYear;
  const daysInPrevMonth: number = getDaysInMonth(prevYear, prevMonth);

  const nextMonth: number = data.viewMonth === 11 ? 0 : data.viewMonth + 1;
  const nextYear: number =
    data.viewMonth === 11 ? data.viewYear + 1 : data.viewYear;

  const cells: Array<CalendarDayCell> = [];

  const makeCell: (
    year: number,
    month: number,
    day: number,
    isCurrentMonth: boolean,
  ) => CalendarDayCell = (
    year: number,
    month: number,
    day: number,
    isCurrentMonth: boolean,
  ): CalendarDayCell => {
    return {
      year,
      month,
      day,
      isCurrentMonth,
      isToday:
        year === data.today.year &&
        month === data.today.month &&
        day === data.today.day,
      isSelected: Boolean(
        data.selected &&
          year === data.selected.year &&
          month === data.selected.month &&
          day === data.selected.day,
      ),
      key: `${pad4(year)}-${pad2(month + 1)}-${pad2(day)}`,
    };
  };

  for (let i: number = leadingDays - 1; i >= 0; i -= 1) {
    cells.push(makeCell(prevYear, prevMonth, daysInPrevMonth - i, false));
  }

  for (let day: number = 1; day <= daysInViewMonth; day += 1) {
    cells.push(makeCell(data.viewYear, data.viewMonth, day, true));
  }

  let trailingDay: number = 1;
  while (cells.length < 42) {
    cells.push(makeCell(nextYear, nextMonth, trailingDay, false));
    trailingDay += 1;
  }

  return cells;
};

export const shiftCalendarDay: (
  parts: { year: number; month: number; day: number },
  deltaDays: number,
) => { year: number; month: number; day: number } = (
  parts: { year: number; month: number; day: number },
  deltaDays: number,
): { year: number; month: number; day: number } => {
  const shifted: Date = new Date(
    Date.UTC(parts.year, parts.month, parts.day + deltaDays, 12, 0, 0),
  );
  return {
    year: shifted.getUTCFullYear(),
    month: shifted.getUTCMonth(),
    day: shifted.getUTCDate(),
  };
};

export const shiftCalendarMonth: (
  parts: { year: number; month: number; day: number },
  deltaMonths: number,
) => { year: number; month: number; day: number } = (
  parts: { year: number; month: number; day: number },
  deltaMonths: number,
): { year: number; month: number; day: number } => {
  const totalMonths: number = parts.year * 12 + parts.month + deltaMonths;
  const nextYear: number = Math.floor(totalMonths / 12);
  const nextMonth: number = ((totalMonths % 12) + 12) % 12;
  const maxDay: number = getDaysInMonth(nextYear, nextMonth);

  return {
    year: nextYear,
    month: nextMonth,
    day: Math.min(parts.day, maxDay),
  };
};

interface ParsedTimeFragment {
  hours: number;
  minutes: number;
  seconds: number;
}

const parseTimeFragment: (raw: string) => ParsedTimeFragment | null = (
  raw: string,
): ParsedTimeFragment | null => {
  const match: RegExpMatchArray | null = raw
    .trim()
    .match(/^(\d{1,2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?(?:\s*(am|pm))?$/i);

  if (!match) {
    return null;
  }

  let hours: number = parseInt(match[1]!, 10);
  const minutes: number = parseInt(match[2]!, 10);
  const seconds: number = match[3] !== undefined ? parseInt(match[3], 10) : 0;
  const meridiem: string | undefined = match[4]?.toLowerCase();

  if (minutes < 0 || minutes > 59 || seconds < 0 || seconds > 59) {
    return null;
  }

  if (meridiem) {
    if (hours < 1 || hours > 12) {
      return null;
    }
    hours = hour12To24(hours, meridiem === "pm");
  } else if (hours < 0 || hours > 23) {
    return null;
  }

  return { hours, minutes, seconds };
};

const normalizeIsoZoneOffset: (rawZone: string) => string | null = (
  rawZone: string,
): string | null => {
  const upper: string = rawZone.toUpperCase();
  if (upper === "Z" || upper === "UTC") {
    return "Z";
  }

  const offsetMatch: RegExpMatchArray | null = upper.match(
    /^([+-])(\d{2}):?(\d{2})$/,
  );
  if (!offsetMatch) {
    return null;
  }

  const offsetHours: number = parseInt(offsetMatch[2]!, 10);
  const offsetMinutes: number = parseInt(offsetMatch[3]!, 10);
  if (offsetHours > 23 || offsetMinutes > 59) {
    return null;
  }

  return `${offsetMatch[1]}${offsetMatch[2]}:${offsetMatch[3]}`;
};

const prefersDayFirstSlashDates: (language?: string) => boolean = (
  language?: string,
): boolean => {
  if (!language) {
    return false;
  }

  const normalized: string = language.trim().toLowerCase().replace("_", "-");
  if (
    normalized === "en-gb" ||
    normalized === "en-au" ||
    normalized === "en-in"
  ) {
    return true;
  }

  const base: string = normalized.split("-")[0]!;
  return DAY_FIRST_SLASH_LANGUAGES.includes(base);
};

/*
 * Parses pasted date or date-and-time text into wall-clock components in
 * OneUptime's configured timezone. Handles:
 *   - ISO with timezone offset or Z ("2026-11-13T09:30:00Z", "+05:30", "+0530")
 *   - ISO local ("2026-11-13T09:30", "2026-11-13 09:30:45.123", "2026-11-13 9:30 AM")
 *   - Slash dates ("11/13/2026", "13/11/2026", "11/13/2026, 9:30 AM")
 *   - Named months ("Nov 13, 2026, 9:30 AM", "13 Nov 2026 14:30")
 * Returns null for unrecognized or non-existent calendar dates (e.g. Feb 30).
 */
export const parsePastedDateInput: (
  rawText: string,
  options: {
    includeTime: boolean;
    includeSeconds: boolean;
    fallbackTime?: { hours: number; minutes: number; seconds: number } | null;
    language?: string | undefined;
  },
) => WallClockDateTime | null = (
  rawText: string,
  options: {
    includeTime: boolean;
    includeSeconds: boolean;
    fallbackTime?: { hours: number; minutes: number; seconds: number } | null;
    language?: string | undefined;
  },
): WallClockDateTime | null => {
  const text: string = rawText.trim().replace(/\s+/g, " ");

  if (!text) {
    return null;
  }

  const defaultTime: ParsedTimeFragment = options.fallbackTime || {
    hours: 0,
    minutes: 0,
    seconds: 0,
  };

  const finalize: (
    year: number,
    month: number,
    day: number,
    time: ParsedTimeFragment | null,
  ) => WallClockDateTime | null = (
    year: number,
    month: number,
    day: number,
    time: ParsedTimeFragment | null,
  ): WallClockDateTime | null => {
    if (!isValidCalendarDate(year, month, day)) {
      return null;
    }

    const resolvedTime: ParsedTimeFragment = options.includeTime
      ? time || defaultTime
      : { hours: 0, minutes: 0, seconds: 0 };

    return {
      year,
      month,
      day,
      hours: resolvedTime.hours,
      minutes: resolvedTime.minutes,
      seconds:
        options.includeTime && options.includeSeconds
          ? resolvedTime.seconds
          : 0,
    };
  };

  // 1. ISO timestamp with explicit Z or numeric offset ("2026-11-13T09:30:00Z").
  const isoWithZoneMatch: RegExpMatchArray | null = text.match(
    /^(\d{4})-(\d{2})-(\d{2})[T ](\d{2}):(\d{2})(?::(\d{2})(?:\.\d+)?)?\s*(Z|[+-]\d{2}:?\d{2}|UTC)$/i,
  );
  if (isoWithZoneMatch) {
    const year: number = parseInt(isoWithZoneMatch[1]!, 10);
    const month: number = parseInt(isoWithZoneMatch[2]!, 10) - 1;
    const day: number = parseInt(isoWithZoneMatch[3]!, 10);
    const hours: number = parseInt(isoWithZoneMatch[4]!, 10);
    const minutes: number = parseInt(isoWithZoneMatch[5]!, 10);
    const seconds: number =
      isoWithZoneMatch[6] !== undefined ? parseInt(isoWithZoneMatch[6], 10) : 0;

    if (
      !isValidCalendarDate(year, month, day) ||
      hours > 23 ||
      minutes > 59 ||
      seconds > 59
    ) {
      return null;
    }

    const normalizedZone: string | null = normalizeIsoZoneOffset(
      isoWithZoneMatch[7]!,
    );
    if (!normalizedZone) {
      return null;
    }

    const isoCandidate: string = `${pad4(year)}-${pad2(month + 1)}-${pad2(day)}T${pad2(hours)}:${pad2(minutes)}:${pad2(seconds)}${normalizedZone}`;
    const instant: Date = new Date(isoCandidate);

    if (Number.isNaN(instant.getTime())) {
      return null;
    }

    const wallClock: WallClockDateTime = getWallClockFromDate(instant);
    return finalize(wallClock.year, wallClock.month, wallClock.day, {
      hours: wallClock.hours,
      minutes: wallClock.minutes,
      seconds: wallClock.seconds,
    });
  }

  // 2. ISO local date or date-time ("2026-11-13", "2026-11-13 9:30 AM", "2026/11/13 14:30").
  const isoLocalMatch: RegExpMatchArray | null = text.match(
    /^(\d{4})[-/](\d{1,2})[-/](\d{1,2})(?:(?:[T ]|,\s*)(.+))?$/,
  );
  if (isoLocalMatch) {
    const year: number = parseInt(isoLocalMatch[1]!, 10);
    const month: number = parseInt(isoLocalMatch[2]!, 10) - 1;
    const day: number = parseInt(isoLocalMatch[3]!, 10);
    let time: ParsedTimeFragment | null = null;

    if (isoLocalMatch[4]) {
      time = parseTimeFragment(isoLocalMatch[4]);
      if (!time) {
        return null;
      }
    }

    return finalize(year, month, day, time);
  }

  // 3. Slash date ("MM/DD/YYYY" or "DD/MM/YYYY", optionally followed by time).
  const slashMatch: RegExpMatchArray | null = text.match(
    /^(\d{1,2})\/(\d{1,2})\/(\d{4})(?:(?:,\s*|\s+)(.+))?$/,
  );
  if (slashMatch) {
    const first: number = parseInt(slashMatch[1]!, 10);
    const second: number = parseInt(slashMatch[2]!, 10);
    const year: number = parseInt(slashMatch[3]!, 10);
    let month: number;
    let day: number;

    if (first > 12 && second <= 12) {
      day = first;
      month = second - 1;
    } else if (second > 12 && first <= 12) {
      month = first - 1;
      day = second;
    } else if (prefersDayFirstSlashDates(options.language)) {
      day = first;
      month = second - 1;
    } else {
      month = first - 1;
      day = second;
    }

    let time: ParsedTimeFragment | null = null;

    if (slashMatch[4]) {
      time = parseTimeFragment(slashMatch[4]);
      if (!time) {
        return null;
      }
    }

    return finalize(year, month, day, time);
  }

  // 4. Month-first text date ("Nov 13, 2026", "Nov 13, 2026, 9:30 AM").
  const monthFirstMatch: RegExpMatchArray | null = text.match(
    /^([A-Za-z]+)\.?\s+(\d{1,2}),?\s+(\d{4})(?:(?:,\s*|\s+)(.+))?$/,
  );
  if (monthFirstMatch) {
    const month: number | undefined =
      ENGLISH_MONTH_MAP[monthFirstMatch[1]!.toLowerCase()];
    if (month === undefined) {
      return null;
    }

    const day: number = parseInt(monthFirstMatch[2]!, 10);
    const year: number = parseInt(monthFirstMatch[3]!, 10);
    let time: ParsedTimeFragment | null = null;

    if (monthFirstMatch[4]) {
      time = parseTimeFragment(monthFirstMatch[4]);
      if (!time) {
        return null;
      }
    }

    return finalize(year, month, day, time);
  }

  // 5. Day-first text date ("13 Nov 2026", "13 Nov 2026, 14:30").
  const dayFirstMatch: RegExpMatchArray | null = text.match(
    /^(\d{1,2})\s+([A-Za-z]+)\.?,?\s+(\d{4})(?:(?:,\s*|\s+)(.+))?$/,
  );
  if (dayFirstMatch) {
    const month: number | undefined =
      ENGLISH_MONTH_MAP[dayFirstMatch[2]!.toLowerCase()];
    if (month === undefined) {
      return null;
    }

    const day: number = parseInt(dayFirstMatch[1]!, 10);
    const year: number = parseInt(dayFirstMatch[3]!, 10);
    let time: ParsedTimeFragment | null = null;

    if (dayFirstMatch[4]) {
      time = parseTimeFragment(dayFirstMatch[4]);
      if (!time) {
        return null;
      }
    }

    return finalize(year, month, day, time);
  }

  return null;
};
