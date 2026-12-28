import { describe, expect, test } from "@jest/globals";
import { DOCS_LANGUAGES, readPage } from "./DocsContentSupport";

/*
 * Logs and Traces draw the same charts in Analytics, so their guides say the
 * same of the second field to group by: a time series or a table takes one, a
 * top list does not (isSecondFieldOffered in
 * Common/UI/Components/TelemetryViewer/AnalyticsChart, #20461).
 */

const SENTENCE_END: RegExp = /(?<=[.。।])\s*/;

// The sentences on Analytics: the paragraph that names the measures.
function sentencesOnAnalytics(language: string, page: string): Array<string> {
  const paragraphs: Array<string> = readPage(language, page)
    .split("\n")
    .filter((line: string): boolean => {
      return line.includes("P90") && line.includes("P99");
    });

  expect(paragraphs).toHaveLength(1);

  return paragraphs[0]!.split(SENTENCE_END);
}

describe.each(DOCS_LANGUAGES)("Analytics, in %s", (language: string) => {
  test("the guides Logs and Traces name the charts a second field is for", () => {
    const ofTraces: Array<string> = sentencesOnAnalytics(
      language,
      "telemetry/traces-explorer",
    );
    const same: Array<string> = sentencesOnAnalytics(
      language,
      "telemetry/logs-explorer",
    ).filter((sentence: string): boolean => {
      return sentence.length > 0 && ofTraces.includes(sentence);
    });

    expect(same).toHaveLength(1);

    if (language === "en") {
      expect(same).toEqual([
        "A time series or a table can be grouped by a second field too.",
      ]);
    }
  });
});
