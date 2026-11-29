import { readPage, TRANSLATED_LANGUAGES } from "./DocsContentSupport";
import { getPromQLFunction } from "Common/Utils/PromQL/PromQLFunctions";
import { PROMQL_METRIC_ONLY_LABELS } from "Common/Utils/PromQL/PromQLLabelOrigins";
import { PROMQL_METRIC_NAME_LABEL } from "Common/Utils/PromQL/PromQLAst";
import {
  PROMQL_JOB_SERVICE_NAME_ATTRIBUTE,
  attributesToPromQLLabelsWithOrigins,
  toPromQLLabelName,
} from "Common/Utils/PromQL/PromQLMetricNames";
import { describe, expect, test } from "@jest/globals";

/*
 * WHAT THE METRICS MONITOR PAGE SAYS OF A PROMQL MONITOR'S LINKS (#10559).
 *
 * docs/monitor/metrics-monitor says, of a step written in PromQL, that its
 * status changes link to the logs and the traces of the series that set
 * them, filtered by the attributes the series' labels came from, and which
 * labels are left out. Each claim is held here to the code that makes it
 * true, and every language's copy to the English line, so the page and the
 * product cannot drift apart.
 */

const PAGE: string = "monitor/metrics-monitor";
const LEAD: string =
  "**Its status changes link to the series' logs and traces.**";

// The English line, and its line number, which every translation keeps.
const englishLines: Array<string> = readPage("en", PAGE).split("\n");
const lineIndex: number = englishLines.findIndex((line: string): boolean => {
  return line.startsWith(`- ${LEAD}`);
});
const englishLine: string = englishLines[lineIndex] || "";

// The code spans of a line, in the order it writes them.
function codeSpansOf(line: string): Array<string> {
  return Array.from(line.matchAll(/`([^`]+)`/g)).map(
    (match: RegExpMatchArray): string => {
      return match[1]!;
    },
  );
}

describe("the metrics monitor page on a PromQL monitor's links", () => {
  test("says it, in the PromQL section, after what its charts draw", () => {
    expect(lineIndex).toBeGreaterThan(0);
    expect(englishLines[lineIndex - 1]).toMatch(
      /^- \*\*Its charts draw the expression\.\*\*/,
    );

    const section: number = englishLines.indexOf(
      "## Alert on a PromQL expression",
    );
    expect(section).toBeGreaterThan(0);
    expect(section).toBeLessThan(lineIndex);
  });

  test("the label it names is the one PromQL makes of the attribute it names", () => {
    expect(englishLine).toContain(
      "`resource_host_name` is `resource.host.name`",
    );
    expect(toPromQLLabelName("resource.host.name")).toBe("resource_host_name");
    expect(
      attributesToPromQLLabelsWithOrigins({ "resource.host.name": "web-01" })
        .origins["resource_host_name"],
    ).toEqual([{ key: "resource.host.name", value: "web-01" }]);
  });

  test("job is its service's name", () => {
    expect(englishLine).toContain("`job` is its service's name");
    expect(
      attributesToPromQLLabelsWithOrigins({
        [PROMQL_JOB_SERVICE_NAME_ATTRIBUTE]: "checkout",
      }).origins["job"],
    ).toEqual([{ key: "resource.service.name", value: "checkout" }]);
  });

  test("the labels only metrics have that it names are the ones left out", () => {
    const named: Array<string> = ["le", "quantile"];

    for (const label of named) {
      expect(englishLine).toContain(`\`${label}\``);
      expect(PROMQL_METRIC_ONLY_LABELS.has(label)).toBe(true);
    }

    // The rest of them is the metric's name, which no reader writes as a label.
    expect(
      Array.from(PROMQL_METRIC_ONLY_LABELS).filter((label: string) => {
        return !named.includes(label);
      }),
    ).toEqual([PROMQL_METRIC_NAME_LABEL]);
  });

  test("the function it names makes labels, and is one PromQL monitors evaluate", () => {
    expect(englishLine).toContain("`label_replace`");
    expect(getPromQLFunction("label_replace")).toBeTruthy();
  });

  test.each(TRANSLATED_LANGUAGES)(
    "the %s page says it on the same line, with the same names",
    (language: string) => {
      const line: string =
        readPage(language, PAGE).split("\n")[lineIndex] || "";

      expect(line.startsWith("- **")).toBe(true);
      expect(codeSpansOf(line).sort()).toEqual(codeSpansOf(englishLine).sort());
    },
  );
});
