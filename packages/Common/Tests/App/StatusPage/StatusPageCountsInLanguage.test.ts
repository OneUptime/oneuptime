// UX rule: Docs/ux/README.md#numbers-dates-and-plurals
import i18n, {
  writeCountInSentence,
} from "../../../../App/FeatureSet/StatusPage/src/Utils/i18n";
import { afterEach, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * A STATUS PAGE'S COUNTS, IN THE PAGE'S LANGUAGE (#22154).
 *
 * The uptime on a Persian status page was "۹۹٫۹۵٪", and the sentence above it
 * said "همه 12 سرویس": the count was placed into the sentence as the code
 * wrote it. A number in a sentence is now written as the sentence's language
 * writes one, by the page's i18n itself, so that no page has to think of it.
 * What is text already - a name, a date, an uptime figure - stays as it is.
 */

const LOCALES_DIR: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/StatusPage/src/Locales",
);

type Json = { [key: string]: unknown };

const LANGUAGES: Array<string> = fs
  .readdirSync(LOCALES_DIR)
  .filter((file: string): boolean => {
    return file.endsWith(".json");
  })
  .map((file: string): string => {
    return file.slice(0, -".json".length);
  })
  .sort();

const PLACEHOLDER: RegExp = /\{\{[^}]*\}\}/g;

const wordsOf: (language: string, section: string) => Record<string, string> = (
  language: string,
  section: string,
): Record<string, string> => {
  const locale: Json = JSON.parse(
    fs.readFileSync(path.join(LOCALES_DIR, `${language}.json`), "utf8"),
  );

  return locale[section] as Record<string, string>;
};

// A no-break space reads as a space, and no direction marks.
const spaced: (text: string) => string = (text: string): string => {
  return text.replace(/[\u00a0\u202f]/g, " ").replace(/[\u200e\u200f]/g, "");
};

afterEach(async () => {
  await i18n.changeLanguage("en");
});

describe("a count in a status page's sentence", () => {
  test("in English, with its thousands apart", async () => {
    await i18n.changeLanguage("en");

    expect(i18n.t("overview.heroAllServicesOperational", { count: 12 })).toBe(
      "All 12 services operating normally",
    );
    expect(
      i18n.t("overview.heroImpactedOfTotal", { impacted: 3, total: 1234 }),
    ).toBe("3 of 1,234 services impacted");
    expect(i18n.t("overview.heroLastDays", { days: 90 })).toBe("Last 90 days");
  });

  test("in Persian, in Persian digits", async () => {
    await i18n.changeLanguage("fa");

    expect(i18n.t("overview.heroAllServicesOperational", { count: 12 })).toBe(
      "همه ۱۲ سرویس به‌طور عادی در حال کار هستند",
    );
    expect(
      i18n.t("overview.heroImpactedOfTotal", { impacted: 3, total: 1234 }),
    ).toBe("۳ از ۱٬۲۳۴ سرویس تحت تأثیر قرار گرفته‌اند");
    expect(i18n.t("uptimeHistory.graphLabel", { total: 90 })).toContain("۹۰");
  });

  test("in German, with a point between its thousands", async () => {
    await i18n.changeLanguage("de");

    expect(i18n.t("overview.heroAllServicesOperational", { count: 1234 })).toBe(
      "Alle 1.234 Dienste laufen normal",
    );
  });

  // As everywhere in the product: LATIN_DIGIT_LANGUAGES.
  test("in Arabic, in Latin digits, whatever the browser's default is", async () => {
    await i18n.changeLanguage("ar");

    expect(i18n.t("overview.heroAllServicesOperational", { count: 1234 })).toBe(
      "جميع الخدمات (1,234) تعمل بشكل طبيعي",
    );
    expect(writeCountInSentence(12, undefined, "ar")).toBe("12");
  });

  test("a language that changes takes the counts along", async () => {
    await i18n.changeLanguage("fa");
    const persian: string = i18n.t("incidents.showingCount", {
      shown: 10,
      total: 25,
    });
    await i18n.changeLanguage("en");

    expect(persian).toBe("نمایش ۱۰ از ۲۵");
    expect(i18n.t("incidents.showingCount", { shown: 10, total: 25 })).toBe(
      "Showing 10 of 25",
    );
  });

  test("text stays as it was written", async () => {
    await i18n.changeLanguage("fa");

    expect(i18n.t("overview.uptimePercent", { percent: "۹۹٫۹۵٪" })).toBe(
      "۹۹٫۹۵٪ زمان کارکرد",
    );
    expect(
      i18n.t("accounts.login.signInPrompt", { statusPageName: "Status 24" }),
    ).toContain("Status 24");
    expect(
      i18n.t("incidents.declaredAtTime", { time: "2026-10-14 10:15" }),
    ).toContain("2026-10-14 10:15");
  });

  // The strip's bars fill these in themselves, one day after the other.
  test("a sentence handed on keeps the places for what is filled in later", async () => {
    for (const language of ["en", "fa", "de"]) {
      await i18n.changeLanguage(language);

      const day: string = i18n.t("uptimeHistory.dayLabelWithIncidents");

      expect(day.match(PLACEHOLDER)!.sort()).toEqual([
        "{{date}}",
        "{{total}}",
        "{{uptime}}",
      ]);
    }
  });

  test("a sentence without its value says nothing in the value's place", async () => {
    await i18n.changeLanguage("en");

    expect(i18n.t("overview.heroLastDays", { days: undefined })).toBe(
      "Last  days",
    );
  });
});

/*
 * ONE WORD FOR UPTIME ON ONE PAGE.
 *
 * A Korean status page said "가동 시간 99.95%" beside a resource and "가동률"
 * in the day it opens: operating time, and rate of operation. Russian and
 * both Chinese pages did the same. The figure is a share, so it is the
 * second.
 */
describe("the uptime beside a resource and in its days is one word", () => {
  test("there are languages to check", () => {
    expect(LANGUAGES.length).toBe(18);
  });

  test.each(LANGUAGES)("%s", (language: string) => {
    const history: Record<string, string> = wordsOf(language, "uptimeHistory");
    const word: string = history["uptime"]!.toLocaleLowerCase(language);

    expect(word.length).toBeGreaterThan(1);

    for (const sentence of [
      wordsOf(language, "overview")["uptimePercent"]!,
      history["dayLabel"]!,
      history["dayLabelWithIncidents"]!,
    ]) {
      expect(spaced(sentence).toLocaleLowerCase(language)).toContain(word);
    }
  });
});
