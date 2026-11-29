import { afterEach, describe, expect, test } from "@jest/globals";
import {
  DayPeriods,
  PERSIAN_DAY_PERIODS_OF_CLDR_48,
  pinDayPeriods,
} from "./PinnedDayPeriods";

/*
 * pinDayPeriods (#11277): a test names a language's halves of the day, and
 * every formatter Intl makes for that language writes them so, whatever
 * CLDR its Node was built with; the rest is Intl's.
 *
 * The words pinned here are made up - no CLDR writes them - so each check
 * sees them replace this build's own, whichever those are.
 */

// Intl's own constructor, taken before any test pins anything.
const RealDateTimeFormat: typeof Intl.DateTimeFormat = Intl.DateTimeFormat;

const MADE_UP: DayPeriods = { language: "fa", am: "<am>", pm: "<pm>" };

// 08:00, 09:30 and 20:00 on 26 October 2026, in UTC.
const MORNING: number = Date.UTC(2026, 9, 26, 8, 0);
const LATER_THAT_MORNING: number = Date.UTC(2026, 9, 26, 9, 30);
const EVENING: number = Date.UTC(2026, 9, 26, 20, 0);

const PERSIAN: string = "fa-u-ca-gregory";

// A day and a time on a 12-hour clock: "۲۶ اکتبر، ۸:۰۰ ق.ظ.".
const TWELVE_HOURS: Intl.DateTimeFormatOptions = {
  month: "short",
  day: "numeric",
  hour: "numeric",
  minute: "2-digit",
  hour12: true,
  timeZone: "UTC",
};

interface RangePart extends Intl.DateTimeFormatPart {
  source?: string;
}

// Intl's ranges, typed structurally: Common compiles against ES2018's library.
interface Ranged {
  formatRange: (start: number, end: number) => string;
  formatRangeToParts: (start: number, end: number) => Array<RangePart>;
}

const ranged: (format: Intl.DateTimeFormat) => Ranged = (
  format: Intl.DateTimeFormat,
): Ranged => {
  return format as unknown as Ranged;
};

// What this build writes, with its own halves of the day swapped for `periods`' by hand.
const swapped: (
  parts: Array<RangePart>,
  periods: DayPeriods,
) => Array<RangePart> = (
  parts: Array<RangePart>,
  periods: DayPeriods,
): Array<RangePart> => {
  const real: Intl.DateTimeFormat = new RealDateTimeFormat(PERSIAN, {
    hour: "numeric",
    hour12: true,
    timeZone: "UTC",
  });
  const wordAt: (instant: number) => string = (instant: number): string => {
    return real.formatToParts(instant).find((part: RangePart): boolean => {
      return part.type === "dayPeriod";
    })!.value;
  };
  const am: string = wordAt(MORNING);
  const pm: string = wordAt(EVENING);

  return parts.map((part: RangePart): RangePart => {
    if (part.type !== "dayPeriod") {
      return part;
    }

    return {
      ...part,
      value:
        part.value === am ? periods.am : part.value === pm ? periods.pm : "?",
    };
  });
};

const joined: (parts: Array<RangePart>) => string = (
  parts: Array<RangePart>,
): string => {
  return parts
    .map((part: RangePart): string => {
      return part.value;
    })
    .join("");
};

let unpin: (() => void) | null = null;

afterEach(() => {
  unpin?.();
  unpin = null;
});

describe("pinDayPeriods writes a language's halves of the day as the test names them", () => {
  test("in format, formatToParts, formatRange and formatRangeToParts, every other part as Intl writes it", () => {
    const real: Intl.DateTimeFormat = new RealDateTimeFormat(
      PERSIAN,
      TWELVE_HOURS,
    );

    unpin = pinDayPeriods(MADE_UP);

    const pinned: Intl.DateTimeFormat = new Intl.DateTimeFormat(
      PERSIAN,
      TWELVE_HOURS,
    );

    expect(pinned.format(MORNING)).toBe(
      joined(swapped(real.formatToParts(MORNING), MADE_UP)),
    );
    expect(pinned.format(MORNING)).toContain("<am>");
    expect(pinned.format(EVENING)).toContain("<pm>");
    expect(pinned.formatToParts(EVENING)).toEqual(
      swapped(real.formatToParts(EVENING), MADE_UP),
    );

    // A range of two halves names both; one within a morning names it once, shared.
    expect(ranged(pinned).formatRange(MORNING, EVENING)).toBe(
      joined(
        swapped(ranged(real).formatRangeToParts(MORNING, EVENING), MADE_UP),
      ),
    );
    expect(ranged(pinned).formatRange(MORNING, EVENING)).toMatch(/<am>.*<pm>/);

    const morningRange: Array<RangePart> = ranged(pinned).formatRangeToParts(
      MORNING,
      LATER_THAT_MORNING,
    );

    expect(morningRange).toEqual(
      swapped(
        ranged(real).formatRangeToParts(MORNING, LATER_THAT_MORNING),
        MADE_UP,
      ),
    );
    expect(
      morningRange.filter((part: RangePart): boolean => {
        return part.type === "dayPeriod";
      }),
    ).toEqual([{ type: "dayPeriod", value: "<am>", source: "shared" }]);

    // Nothing but the halves of the day differs from Intl's own.
    expect(pinned.format(MORNING).replace("<am>", "")).toBe(
      real.format(MORNING).replace(
        real.formatToParts(MORNING).find((part: RangePart): boolean => {
          return part.type === "dayPeriod";
        })!.value,
        "",
      ),
    );
  });

  test("its format, passed around on its own, still writes them", () => {
    unpin = pinDayPeriods(MADE_UP);

    const format: (date?: Date | number) => string = new Intl.DateTimeFormat(
      PERSIAN,
      TWELVE_HOURS,
    ).format;

    expect(format(MORNING)).toContain("<am>");
    expect(format(MORNING)).toContain("۲۶ اکتبر");
  });

  test("another language's formatters, and a 24-hour clock's, are Intl's own", () => {
    unpin = pinDayPeriods(MADE_UP);

    for (const locale of ["ar-u-ca-gregory", "en-US", "ja"]) {
      expect(
        new Intl.DateTimeFormat(locale, TWELVE_HOURS).format(EVENING),
      ).toBe(new RealDateTimeFormat(locale, TWELVE_HOURS).format(EVENING));
    }

    const twentyFourHours: Intl.DateTimeFormatOptions = {
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
      timeZone: "UTC",
    };

    expect(
      new Intl.DateTimeFormat(PERSIAN, twentyFourHours).format(EVENING),
    ).toBe(new RealDateTimeFormat(PERSIAN, twentyFourHours).format(EVENING));
  });

  test("the language is the locale's first part, in any case, with any region or extension", () => {
    unpin = pinDayPeriods(MADE_UP);

    for (const locale of ["fa", "fa-IR", "FA-AF", "fa-u-ca-gregory"]) {
      expect({
        locale,
        written: new Intl.DateTimeFormat(locale, TWELVE_HOURS).format(MORNING),
      }).toEqual({ locale, written: expect.stringContaining("<am>") });
    }
  });

  test("it is still Intl's constructor: called without new, its statics, its prototype, what it resolves", () => {
    unpin = pinDayPeriods(MADE_UP);

    const called: Intl.DateTimeFormat = (
      Intl.DateTimeFormat as unknown as (
        locale: string,
        options: Intl.DateTimeFormatOptions,
      ) => Intl.DateTimeFormat
    )(PERSIAN, TWELVE_HOURS);

    expect(called.format(MORNING)).toContain("<am>");
    expect(called).toBeInstanceOf(RealDateTimeFormat);
    expect(new Intl.DateTimeFormat(PERSIAN, TWELVE_HOURS)).toBeInstanceOf(
      Intl.DateTimeFormat,
    );
    expect(Intl.DateTimeFormat.supportedLocalesOf(["fa", "de"])).toEqual(
      RealDateTimeFormat.supportedLocalesOf(["fa", "de"]),
    );
    expect(Intl.DateTimeFormat.prototype).toBe(RealDateTimeFormat.prototype);
    expect(called.resolvedOptions()).toEqual(
      new RealDateTimeFormat(PERSIAN, TWELVE_HOURS).resolvedOptions(),
    );
  });

  test("put back, Intl.DateTimeFormat is Intl's own again, and writes this build's words", () => {
    const pinnedBefore: () => void = pinDayPeriods(MADE_UP);

    expect(Intl.DateTimeFormat).not.toBe(RealDateTimeFormat);

    pinnedBefore();

    expect(Intl.DateTimeFormat).toBe(RealDateTimeFormat);
    expect(new Intl.DateTimeFormat(PERSIAN, TWELVE_HOURS).format(MORNING)).toBe(
      new RealDateTimeFormat(PERSIAN, TWELVE_HOURS).format(MORNING),
    );
  });

  test("Persian as CLDR 48 writes it, ق.ظ. and ب.ظ. with their own full stops, on whatever CLDR this Node has", () => {
    unpin = pinDayPeriods(PERSIAN_DAY_PERIODS_OF_CLDR_48);

    const format: Intl.DateTimeFormat = new Intl.DateTimeFormat(
      PERSIAN,
      TWELVE_HOURS,
    );

    expect(format.format(MORNING)).toBe("۲۶ اکتبر، ۸:۰۰ ق.ظ.");
    expect(format.format(EVENING)).toBe("۲۶ اکتبر، ۸:۰۰ ب.ظ.");
    expect(
      new Intl.DateTimeFormat(PERSIAN, {
        hour: "numeric",
        minute: "2-digit",
        hour12: true,
        timeZone: "UTC",
      }).format(LATER_THAT_MORNING),
    ).toBe("۹:۳۰ ق.ظ.");
  });
});
