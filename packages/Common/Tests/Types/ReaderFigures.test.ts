// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  formatReaderCount,
  formatReaderDollars,
  formatReaderFigure,
  inEnglishDates,
  setDateDisplayLanguage,
} from "../../Types/DateLanguage";

/*
 * THE SHARED WRITERS OF A FIGURE (#22160).
 *
 * A figure a page drew with toFixed, a count it wrote with
 * toLocaleString("en-US") and an amount with a dollar sign typed before it
 * read in English on every page. formatReaderFigure, formatReaderCount and
 * formatReaderDollars write them in the page's language, and in English
 * exactly as before.
 */

// The marks a language writes around its signs.
const DIRECTION_MARKS: RegExp = /[\u200E\u200F]/g;

function read(text: string): string {
  return text.replace(DIRECTION_MARKS, "");
}

afterEach(() => {
  setDateDisplayLanguage("en");
});

describe("formatReaderFigure", () => {
  test.each([
    ["en", "12.50", "12.5", "12.5%", "1204"],
    ["en-GB", "12.50", "12.5", "12.5%", "1204"],
    ["de", "12,50", "12,5", "12,5\u00A0%", "1.204"],
    ["fr", "12,50", "12,5", "12,5\u00A0%", "1\u202F204"],
    ["fa", "۱۲٫۵۰", "۱۲٫۵", "۱۲٫۵٪", "۱٬۲۰۴"],
    ["ar", "12.50", "12.5", "12.5%", "1,204"],
  ])(
    "%s: its decimals, without trailing zeros, a share and a thousand",
    (
      language: string,
      fixed: string,
      trimmed: string,
      share: string,
      thousand: string,
    ) => {
      setDateDisplayLanguage(language);

      expect(read(formatReaderFigure(12.5, { decimals: 2 }))).toBe(fixed);
      expect(
        read(
          formatReaderFigure(12.5, { decimals: 2, dropTrailingZeros: true }),
        ),
      ).toBe(trimmed);
      expect(
        read(formatReaderFigure(12.5, { decimals: 1, isPercent: true })),
      ).toBe(share);
      expect(read(formatReaderFigure(1204, { decimals: 0 }))).toBe(thousand);
    },
  );

  test("English is toFixed's text, whatever the number", () => {
    for (const value of [0, 0.05, 1.005, 1.45, 12.345, 99.95, 1204.5, -3.25]) {
      for (const decimals of [0, 1, 2, 4]) {
        expect(formatReaderFigure(value, { decimals: decimals })).toBe(
          value.toFixed(decimals),
        );
      }
    }
  });

  test.each([
    ["en", "+1.2", "-1.2", "+0.0", "+1.2%"],
    ["de", "+1,2", "-1,2", "+0,0", "+1,2\u00A0%"],
    ["fa", "+۱٫۲", "−۱٫۲", "+۰٫۰", "+۱٫۲٪"],
    ["ar", "+1.2", "-1.2", "+0.0", "+1.2%"],
  ])(
    "%s: a change has its plus as it has its minus",
    (
      language: string,
      up: string,
      down: string,
      none: string,
      share: string,
    ) => {
      setDateDisplayLanguage(language);

      const change: (value: number, isPercent?: boolean) => string = (
        value: number,
        isPercent?: boolean,
      ): string => {
        return read(
          formatReaderFigure(value, {
            decimals: 1,
            showsSign: true,
            isPercent: isPercent,
          }),
        );
      };

      expect(change(1.2)).toBe(up);
      expect(change(-1.2)).toBe(down);
      expect(change(0)).toBe(none);
      expect(change(1.2, true)).toBe(share);
    },
  );

  test("Persian puts its mark before the sign, so the sign is drawn before the number", () => {
    setDateDisplayLanguage("fa");

    expect(formatReaderFigure(1.2, { decimals: 1, showsSign: true })).toMatch(
      /^\u200E\+/,
    );
    expect(formatReaderFigure(-1.2, { decimals: 1 })).toMatch(/^\u200E−/);
  });
});

describe("formatReaderCount", () => {
  test.each([
    ["en", "1,204", "850"],
    ["en-GB", "1,204", "850"],
    ["de", "1.204", "850"],
    ["fr", "1\u202F204", "850"],
    ["fa", "۱٬۲۰۴", "۸۵۰"],
    ["ar", "1,204", "850"],
  ])(
    "%s groups its thousands",
    (language: string, thousands: string, hundreds: string) => {
      setDateDisplayLanguage(language);

      expect(formatReaderCount(1204)).toBe(thousands);
      expect(formatReaderCount(850)).toBe(hundreds);
    },
  );

  test("a language handed in goes before the page's", () => {
    setDateDisplayLanguage("de");

    expect(formatReaderCount(1204, "fa")).toBe("۱٬۲۰۴");
    expect(formatReaderCount(1204, "en")).toBe("1,204");
  });
});

describe("formatReaderDollars", () => {
  test.each([
    ["en", "$0.0042", "$12.50", "$1204.00", "$0"],
    ["en-GB", "$0.0042", "$12.50", "$1204.00", "$0"],
    ["de", "0,0042\u00A0$", "12,50\u00A0$", "1.204,00\u00A0$", "0\u00A0$"],
    ["fa", "$۰٫۰۰۴۲", "$۱۲٫۵۰", "$۱٬۲۰۴٫۰۰", "$۰"],
    [
      "ar",
      "0.0042\u00A0US$",
      "12.50\u00A0US$",
      "1,204.00\u00A0US$",
      "0\u00A0US$",
    ],
  ])(
    "%s writes its own dollars",
    (
      language: string,
      call: string,
      day: string,
      month: string,
      nothing: string,
    ) => {
      setDateDisplayLanguage(language);

      expect(read(formatReaderDollars(0.0042, { decimals: 4 }))).toBe(call);
      expect(read(formatReaderDollars(12.5, { decimals: 2 }))).toBe(day);
      expect(read(formatReaderDollars(1204, { decimals: 2 }))).toBe(month);
      expect(read(formatReaderDollars(0, { decimals: 0 }))).toBe(nothing);
    },
  );

  test("a page whose English groups its thousands hands it in", () => {
    const month: () => string = (): string => {
      return formatReaderDollars(1204, {
        decimals: 2,
        english: "$1,204.00",
      });
    };

    expect(month()).toBe("$1,204.00");
    setDateDisplayLanguage("de");
    expect(month()).toBe("1.204,00\u00A0$");
  });

  test("every language rounds the amount as English does", () => {
    // 1.005 is a hair below 1.005 as a number: toFixed writes "1.00".
    expect(formatReaderDollars(1.005, { decimals: 2 })).toBe("$1.00");
    setDateDisplayLanguage("de");
    expect(formatReaderDollars(1.005, { decimals: 2 })).toBe("1,00\u00A0$");
  });
});

describe("a text kept for others", () => {
  test("is written in English on a page in another language", () => {
    setDateDisplayLanguage("fa");

    expect(
      inEnglishDates((): string => {
        return [
          formatReaderFigure(12.5, { decimals: 1, isPercent: true }),
          formatReaderCount(1204),
          formatReaderDollars(0.5, { decimals: 2 }),
        ].join(" ");
      }),
    ).toBe("12.5% 1,204 $0.50");
    expect(formatReaderCount(1204)).toBe("۱٬۲۰۴");
  });
});
