import {
  ExtractedString,
  scanSourceText,
} from "../../FeatureSet/Dashboard/scripts/i18n/ExtractStrings";
import { hasNoLetters } from "../../FeatureSet/Dashboard/scripts/i18n/LocaleStatus";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { DASHBOARD_LANGUAGES } from "Common/Tests/Helpers/TranslatedLanguages";

/*
 * A QUEUE'S BROKER HEALTH SECTION SAYS ALL ITS WORDS IN THE READER'S
 * LANGUAGE.
 *
 * #5694 worded the section's metric names, its chart titles and the
 * sentences that link to the docs, while the section's own labels - "No
 * broker metrics in this range", "Set up broker metrics for this queue →",
 * "Open the Metrics explorer →", the line under a chart no monitor could
 * watch, "All metrics →" - and the chart dialog's notes stayed English in
 * fifteen languages: a German queue page drew "No series of this metric in
 * the selected range carries this queue's attributes ..." under its German
 * charts. Every string the section and its dialog draw is worded in every
 * language now, or kept as written on purpose (the language's
 * sameAsEnglish list: Danish and Norwegian "Sum").
 *
 * #5771 added the Broker metrics card (which metrics arrive, why the others
 * do not, the steps that fix it), the words its status module builds and the
 * Overview's broker-metric tiles and series: they are held to the same rule,
 * and so are the strings of theirs that live in shared files (the chart's
 * description, the P95 tile's note, the catalog's new metric names).
 */

const DASHBOARD: string = path.resolve(__dirname, "../../FeatureSet/Dashboard");
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../..");

const FILES: ReadonlyArray<string> = [
  "src/Components/MessageQueue/MessageQueueBrokerHealthSection.tsx",
  "src/Components/MessageQueue/MessageQueueMetricChartModal.tsx",
  "src/Components/MessageQueue/MessageQueueOverviewPresentation.ts",
  "src/Components/MessageQueue/MessageQueueBrokerMetricsCard.tsx",
  "src/Components/MessageQueue/MessageQueueBrokerMetricsStatus.ts",
  "src/Components/MessageQueue/MessageQueueOverviewFigures.ts",
];

/*
 * The broker-metric strings that live in files shared with older, still
 * partly English text: the Messages chart's two descriptions (beside a line
 * of spans, and with every line the broker's), the P95 tile's note, and the
 * names of the metrics the Service Bus catalog gained. The P95 chart's link
 * is the figures module's, so the section's own rule holds it.
 */
const SHARED_FILE_STRINGS: ReadonlyArray<string> = [
  "Messages published and consumed on this queue in each interval of the selected range, with its failures. A line marked broker metrics is the broker's own count, drawn where no traced application publishes, consumes or fails; the others count spans, as the tiles do. Only whole intervals are drawn.",
  "Messages published and consumed on this queue in each interval of the selected range, and its failures where the broker reports them, all from the broker's own counts: no traced application publishes to it or consumes from it. Only whole intervals are drawn.",
  "Needs consumer traces",
  "Scheduled messages",
  "Server send latency",
];

const LANGUAGES: ReadonlyArray<string> = [...DASHBOARD_LANGUAGES];

type Locale = Record<string, unknown>;

function readJson(file: string): unknown {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}

const ENGLISH: Locale = readJson(
  path.join(DASHBOARD, "src/Locales/en.json"),
) as Locale;

// Every string the section and its dialog draw, as the extractor reads them.
const SECTION_STRINGS: Array<string> = Array.from(
  new Set<string>(
    FILES.flatMap((file: string): Array<string> => {
      const full: string = path.join(DASHBOARD, file);

      return (
        scanSourceText(
          path.relative(REPOSITORY_ROOT, full),
          fs.readFileSync(full, "utf8"),
          { kind: "ui" },
        ).strings as Array<ExtractedString>
      ).map((entry: ExtractedString): string => {
        return entry.text;
      });
    }),
  ),
);

describe("a queue's Broker health section", () => {
  test("draws its labels as keys of the English locale", () => {
    for (const text of [
      "Broker health",
      "No broker metrics in this range",
      "Set up broker metrics for this queue →",
      "Open the Metrics explorer →",
      "No series of this metric in the selected range carries this queue's attributes, so a monitor would watch nothing. Widen the range and try again.",
      "Charted for this queue only: the datapoints tagged with its key.",
      "Supported metrics",
      "Collector configuration for this queue →",
      "Nothing from namespace {{namespace}} reaches OneUptime",
      "Published (broker metrics)",
      "broker metrics, selected range",
      "estimated from broker metrics",
      "Trace your consumers →",
    ]) {
      expect({ text, drawn: SECTION_STRINGS.includes(text) }).toEqual({
        text,
        drawn: true,
      });
      expect({ text, key: ENGLISH[text] }).toEqual({ text, key: text });
    }
  });

  test.each(LANGUAGES)(
    "%s words every one of them, or keeps one as written on purpose",
    (language: string) => {
      const words: Locale = readJson(
        path.join(DASHBOARD, `src/Locales/${language}.json`),
      ) as Locale;
      const kept: Set<string> = new Set<string>(
        (
          readJson(path.join(DASHBOARD, `i18n/Progress/${language}.json`)) as {
            sameAsEnglish?: Array<string>;
          }
        ).sameAsEnglish || [],
      );
      // "Sum" is Danish and Norwegian too.
      const sameWord: Set<string> = new Set<string>(
        ["da", "no"].includes(language) ? ["Sum"] : [],
      );

      /*
       * English with no letters of its own ("{{title}} ({{unit}})", a
       * joining template since #11625) is never untranslated, as
       * i18n:check reads it; JoiningMarksInReadersLanguage holds its marks.
       */
      const english: Array<string> = SECTION_STRINGS.filter(
        (text: string): boolean => {
          return (
            typeof ENGLISH[text] === "string" &&
            !hasNoLetters(String(ENGLISH[text])) &&
            words[text] === ENGLISH[text] &&
            !kept.has(String(ENGLISH[text])) &&
            !sameWord.has(text)
          );
        },
      );

      expect({ language, english }).toEqual({ language, english: [] });
    },
  );

  test("the broker-metric strings of shared files are keys of the English locale", () => {
    for (const text of SHARED_FILE_STRINGS) {
      expect({ text, key: ENGLISH[text] }).toEqual({ text, key: text });
    }
  });

  test.each(LANGUAGES)(
    "%s words the broker-metric strings of shared files, and each plural's one form",
    (language: string) => {
      const words: Locale = readJson(
        path.join(DASHBOARD, `src/Locales/${language}.json`),
      ) as Locale;
      const pluralKeys: Array<string> = SECTION_STRINGS.filter(
        (text: string): boolean => {
          return typeof ENGLISH[`${text}_one`] === "string";
        },
      ).map((text: string): string => {
        return `${text}_one`;
      });

      const english: Array<string> = [
        ...SHARED_FILE_STRINGS,
        ...pluralKeys,
      ].filter((text: string): boolean => {
        return words[text] === ENGLISH[text];
      });

      expect({ language, english }).toEqual({ language, english: [] });
    },
  );

  test.each(LANGUAGES)(
    "%s keeps every inline code span of the card's steps verbatim",
    (language: string) => {
      const words: Locale = readJson(
        path.join(DASHBOARD, `src/Locales/${language}.json`),
      ) as Locale;
      const spansOf: (text: string) => Array<string> = (
        text: string,
      ): Array<string> => {
        return (text.match(/`[^`]*`/g) || []).sort();
      };

      const changed: Array<string> = SECTION_STRINGS.filter(
        (text: string): boolean => {
          return (
            text.includes("`") &&
            typeof words[text] === "string" &&
            spansOf(String(words[text])).join("\n") !== spansOf(text).join("\n")
          );
        },
      );

      expect({ language, changed }).toEqual({ language, changed: [] });
    },
  );

  test.each(LANGUAGES)(
    "%s keeps the chart dialog's description first in its note",
    (language: string) => {
      const words: Locale = readJson(
        path.join(DASHBOARD, `src/Locales/${language}.json`),
      ) as Locale;
      const note: string = String(
        words["{{metricDescription}} Charted for this queue only."],
      );

      expect(note.startsWith("{{metricDescription}} ")).toBe(true);
    },
  );
});
