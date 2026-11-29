// UX rule: Docs/ux/README.md#in-every-language
import { describe, expect, test } from "@jest/globals";
import { readDashboardLocale } from "Common/Tests/Helpers/DashboardLocales";
import { isTranslatableText } from "../../FeatureSet/Dashboard/scripts/i18n/ExtractStrings";

/*
 * VALUES JOINED WITH THE READER'S MARKS (#11556).
 *
 * A template with no words of its own joins its values with marks: a day's
 * name and its maintenance ("{{label}}, {{maintenance}}"), a label and its
 * value ("{{label}}: {{value}}"), two sentences ("{{title}}.
 * {{description}}"). The extractor left every such template out of the
 * locales, since it has no letters, so no language could word it: the
 * Dashboard's uptime bars joined with English's ", " in Arabic, Persian and
 * Chinese, where the status page's own key said "،" and "，". Each is a key
 * now (ExtractStrings' isJoiningTemplate), and each language joins with its
 * own marks: "،" in Arabic and Persian, "，" and "：" and "。" in Chinese,
 * "、" and "。" in Japanese, "।" in Hindi, and a space before French's colon.
 */

type Locale = Record<string, string>;

const ENGLISH: Locale = readDashboardLocale("en");
const LETTER: RegExp = /\p{L}/u;
const PLACEHOLDER: RegExp = /\{\{[^{}]*\}\}/g;

/*
 * The keys with no words of their own that join values with marks.
 * A mark a language may write its own way: anything but a space or a digit.
 */
const JOINING_MARK: RegExp = /[^\s\p{N}]/u;

const JOINING_KEYS: Array<string> = Object.keys(ENGLISH).filter(
  (key: string): boolean => {
    const marks: string = key.replace(PLACEHOLDER, "");

    return (
      key.includes("{{") && !LETTER.test(marks) && JOINING_MARK.test(marks)
    );
  },
);

// An ordinal's dot ("{{order}}. "): a number's, never a sentence's stop.
const WITHOUT_ORDINAL: (text: string) => string = (text: string): string => {
  return text.replace(/^\{\{order\}\}\. /, "");
};

interface MarkRule {
  language: string;
  // Each English mark the language writes its own way, with what it writes.
  marks: Array<{ english: RegExp; written: string }>;
}

const SENTENCE_STOP: RegExp = /\.(?: |$)/;

const RULES: ReadonlyArray<MarkRule> = [
  { language: "ar", marks: [{ english: /, /, written: "، " }] },
  { language: "fa", marks: [{ english: /, /, written: "، " }] },
  {
    language: "zh-CN",
    marks: [
      { english: /, /, written: "，" },
      { english: /: |:$/, written: "：" },
      { english: SENTENCE_STOP, written: "。" },
    ],
  },
  {
    language: "zh-TW",
    marks: [
      { english: /, /, written: "，" },
      { english: /: |:$/, written: "：" },
      { english: SENTENCE_STOP, written: "。" },
    ],
  },
  {
    language: "ja",
    marks: [
      { english: /, /, written: "、" },
      { english: SENTENCE_STOP, written: "。" },
    ],
  },
  { language: "hi", marks: [{ english: SENTENCE_STOP, written: "।" }] },
  // French sets its colon apart: "{{label}} : {{value}}".
  { language: "fr", marks: [{ english: /\}\}:/, written: "}} :" }] },
];

// The joining keys a language still writes with an English mark it writes its own way.
function englishMarksLeft(rule: MarkRule, words: Locale): Array<string> {
  return JOINING_KEYS.filter((key: string): boolean => {
    const value: string = WITHOUT_ORDINAL(words[key] || key);

    return rule.marks.some(
      (mark: { english: RegExp; written: string }): boolean => {
        return mark.english.test(value);
      },
    );
  });
}

describe("a template that joins its values with marks", () => {
  test("is a key the extractor keeps, when it is one a translation is asked for", () => {
    expect(isTranslatableText("{{label}}, {{maintenance}}", "call")).toBe(true);
    expect(isTranslatableText("{{label}}: {{value}}", "call")).toBe(true);
    expect(isTranslatableText("{{title}} ({{unit}})", "plural")).toBe(true);
    // Values and spaces only, a lone value and a lone mark: nothing to word.
    expect(isTranslatableText("{{first}} {{second}}", "call")).toBe(false);
    expect(isTranslatableText("{{count}}", "call")).toBe(false);
    expect(isTranslatableText("—", "call")).toBe(false);
    // A prop's text is read only with words.
    expect(isTranslatableText("{{label}}, {{maintenance}}", "prop")).toBe(
      false,
    );
  });

  test("the locales hold them, the uptime bars' join among them", () => {
    expect(JOINING_KEYS).toContain("{{label}}, {{maintenance}}");
    expect(JOINING_KEYS).toContain("{{label}}: {{identifier}}");
    expect(JOINING_KEYS.length).toBeGreaterThan(60);
  });

  test.each(
    RULES.map((rule: MarkRule): [string, MarkRule] => {
      return [rule.language, rule];
    }),
  )(
    "%s joins every one with its own marks",
    (language: string, rule: MarkRule) => {
      const words: Locale = readDashboardLocale(language);

      expect(englishMarksLeft(rule, words)).toEqual([]);

      // And says them: a check that finds none would pass.
      for (const mark of rule.marks) {
        expect({
          language,
          written: mark.written,
          used: JOINING_KEYS.some((key: string): boolean => {
            return (words[key] || "").includes(mark.written);
          }),
        }).toEqual({ language, written: mark.written, used: true });
      }
    },
  );

  test("finds a join left in English's marks (the uptime bars' join before #11556)", () => {
    const arabic: MarkRule = RULES[0]!;

    expect(
      englishMarksLeft(arabic, {
        ...readDashboardLocale("ar"),
        "{{label}}, {{maintenance}}": "{{label}}, {{maintenance}}",
      }),
    ).toEqual(["{{label}}, {{maintenance}}"]);
    // An ordinal's dot is a number's: "{{order}}. {{name}}：{{targets}}".
    expect(WITHOUT_ORDINAL("{{order}}. {{name}}：{{targets}}")).not.toMatch(
      SENTENCE_STOP,
    );
  });
});
