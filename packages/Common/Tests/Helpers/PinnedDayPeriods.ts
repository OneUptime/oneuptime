/*
 * A LANGUAGE'S HALVES OF THE DAY AS A TEST MEANS THEM, WHATEVER CLDR ITS
 * NODE WAS BUILT WITH (#11277).
 *
 * Intl writes a 12-hour clock's half of the day ("AM", "ص", "午前") from the
 * CLDR data of the ICU its Node was built with, and that data changes from
 * release to release: Persian's morning is "قبل‌ازظهر" up to CLDR 46 - Node
 * 23 and older, and a Node linked to an ICU of its own, as Homebrew's is -
 * and "ق.ظ." from CLDR 48, on the Node 20, 22, 24 and 26 CI runs. A test
 * about how a sentence ends after "ق.ظ.", with a full stop of its own,
 * tested nothing where Persian's morning has none, and failed there.
 *
 * pinDayPeriods makes every formatter Intl.DateTimeFormat makes from then on
 * for `language` write its halves of the day as the test names them - in
 * format, formatToParts, formatRange and formatRangeToParts - and leaves all
 * the rest to Intl: the digits, the month's name, the order of the parts and
 * what stands between them. Formatters for other languages are Intl's own.
 * It returns what puts Intl.DateTimeFormat back.
 *
 * Install it before the code under test makes its first formatter for the
 * language, which may keep it (Common/Types/DateLanguage caches them): in a
 * beforeAll, or at the top of the file.
 */

export interface DayPeriods {
  // The language, as a locale names it first: "fa".
  language: string;
  // The morning's half of the day, and the afternoon's, as the test means them.
  am: string;
  pm: string;
}

// A date as Intl takes one: none is now.
type DateArgument = Date | number | undefined;

// A part of a range, as formatRangeToParts writes it, with the date it is of.
interface RangePart extends Intl.DateTimeFormatPart {
  source?: string;
}

/*
 * Intl.DateTimeFormat's ranges, typed structurally: Common compiles against
 * a library older than ES2021, which declares them (as Types/DateLanguage
 * types formatRange).
 */
interface RangeFormat {
  formatRangeToParts: (
    start: Date | number,
    end: Date | number,
  ) => Array<RangePart>;
}

// The language a locale is written in, its first subtag: "fa" for "fa-u-ca-gregory".
const languageOf: (locale: string) => string = (locale: string): string => {
  return (locale.split("-")[0] || "").toLowerCase();
};

// The half of the day `format` writes at `instant`, if it writes one.
const dayPeriodAt: (
  format: Intl.DateTimeFormat,
  instant: number,
) => string | null = (
  format: Intl.DateTimeFormat,
  instant: number,
): string | null => {
  const part: Intl.DateTimeFormatPart | undefined = format
    .formatToParts(instant)
    .find((each: Intl.DateTimeFormatPart): boolean => {
      return each.type === "dayPeriod";
    });

  return part ? part.value : null;
};

// The parts' values, end to end, as format and formatRange join them.
const joined: (parts: Array<Intl.DateTimeFormatPart>) => string = (
  parts: Array<Intl.DateTimeFormatPart>,
): string => {
  return parts
    .map((part: Intl.DateTimeFormatPart): string => {
      return part.value;
    })
    .join("");
};

export const pinDayPeriods: (periods: DayPeriods) => () => void = (
  periods: DayPeriods,
): (() => void) => {
  const Real: typeof Intl.DateTimeFormat = Intl.DateTimeFormat;

  // `format`, writing its language's halves of the day as `periods` names them.
  const pin: (format: Intl.DateTimeFormat) => Intl.DateTimeFormat = (
    format: Intl.DateTimeFormat,
  ): Intl.DateTimeFormat => {
    const locale: string = format.resolvedOptions().locale;

    if (languageOf(locale) !== languageOf(periods.language)) {
      return format;
    }

    // This build's own words for the two, in the same locale: what is replaced.
    const clock: Intl.DateTimeFormat = new Real(locale, {
      hour: "numeric",
      hour12: true,
      timeZone: "UTC",
    });
    const words: Map<string, string> = new Map<string, string>();
    const morning: string | null = dayPeriodAt(clock, Date.UTC(2000, 0, 1, 8));
    const afternoon: string | null = dayPeriodAt(
      clock,
      Date.UTC(2000, 0, 1, 20),
    );

    if (morning) {
      words.set(morning, periods.am);
    }

    if (afternoon) {
      words.set(afternoon, periods.pm);
    }

    const pinned: (parts: Array<RangePart>) => Array<RangePart> = (
      parts: Array<RangePart>,
    ): Array<RangePart> => {
      return parts.map((part: RangePart): RangePart => {
        const word: string | undefined =
          part.type === "dayPeriod" ? words.get(part.value) : undefined;

        return word === undefined ? part : { ...part, value: word };
      });
    };

    const formatToParts: (date?: DateArgument) => Array<RangePart> =
      Real.prototype.formatToParts.bind(format);
    const ranges: RangeFormat = Real.prototype as unknown as RangeFormat;
    const formatRangeToParts: (
      start: Date | number,
      end: Date | number,
    ) => Array<RangePart> = ranges.formatRangeToParts.bind(format);

    Object.defineProperties(format, {
      formatToParts: {
        configurable: true,
        value: (date?: DateArgument): Array<RangePart> => {
          return pinned(formatToParts(date));
        },
      },
      // A getter, as Intl's own is: `format` is bound, and may be passed around alone.
      format: {
        configurable: true,
        get: (): ((date?: DateArgument) => string) => {
          return (date?: DateArgument): string => {
            return joined(pinned(formatToParts(date)));
          };
        },
      },
      formatRangeToParts: {
        configurable: true,
        value: (start: Date | number, end: Date | number): Array<RangePart> => {
          return pinned(formatRangeToParts(start, end));
        },
      },
      formatRange: {
        configurable: true,
        value: (start: Date | number, end: Date | number): string => {
          return joined(pinned(formatRangeToParts(start, end)));
        },
      },
    });

    return format;
  };

  // Intl's own constructor, statics and prototype: only what it makes is pinned.
  Intl.DateTimeFormat = new Proxy(Real, {
    construct: (
      target: typeof Intl.DateTimeFormat,
      args: Array<unknown>,
    ): Intl.DateTimeFormat => {
      return pin(Reflect.construct(target, args) as Intl.DateTimeFormat);
    },
    apply: (
      target: typeof Intl.DateTimeFormat,
      thisArgument: unknown,
      args: Array<unknown>,
    ): Intl.DateTimeFormat => {
      return pin(
        Reflect.apply(target, thisArgument, args) as Intl.DateTimeFormat,
      );
    },
  });

  return (): void => {
    Intl.DateTimeFormat = Real;
  };
};

/*
 * Persian's halves of the day as CLDR 48 writes them - the morning "ق.ظ.",
 * the afternoon "ب.ظ.", each with a full stop of its own - on every Node.
 */
export const PERSIAN_DAY_PERIODS_OF_CLDR_48: DayPeriods = {
  language: "fa",
  am: "ق.ظ.",
  pm: "ب.ظ.",
};
