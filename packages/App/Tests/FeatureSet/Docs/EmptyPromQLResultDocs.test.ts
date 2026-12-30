import { describe, expect, it, jest } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What the docs say of a PromQL query that finds nothing (issue #22007).
 *
 * The PromQL page's table quotes what the Dashboard says under such a query,
 * and a reader looks the sentence on their screen up in it. So each row is
 * held to the code that writes the sentence, in every language: a sentence
 * worded anew, or a reason added, fails here until the pages say it too.
 *
 * The browser-bound modules are mocked: Common/UI/Config reads `window` at
 * import time.
 */
jest.mock("Common/UI/Config", () => {
  return { __esModule: true };
});

jest.mock("Common/UI/Utils/ModelAPI/ModelAPI", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/UI/Utils/API/API", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/UI/Utils/Project", () => {
  return { __esModule: true, default: {} };
});

import { SUPPORTED_DOCS_LANGUAGE_CODES } from "../../../FeatureSet/Docs/Utils/I18n";
import {
  EmptyPromQLReasonSentence,
  getEmptyPromQLReasonSentences,
} from "../../../FeatureSet/Dashboard/src/Components/Metrics/PromQL/EmptyPromQLReasonCopy";
import {
  EmptyPromQLReason,
  EmptyPromQLReasonKind,
} from "../../../FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery";
import { joinSentences } from "Common/UI/Utils/SentenceSeparator";
import { TemplateValues } from "Common/UI/Utils/TranslateTemplate";
import { slugifyMarkdownHeading } from "Common/Utils/MarkdownSlugify";
import { dashboardTranslator } from "./DocsDashboardLabels";
import {
  flattened,
  otherChangesItemAtEnglishPlace,
} from "./UpgradingDocsNotes";

const CONTENT_DIR: string = path.resolve(
  __dirname,
  "../../../FeatureSet/Docs/Content",
);

const LANGUAGES: Array<string> = Array.from(
  new Set<string>(["en", ...SUPPORTED_DOCS_LANGUAGE_CODES]),
);

const PROMQL_PAGE: string = "telemetry/promql";
const TITLE: string = "## When a query finds nothing";

const METRIC: string = "http_requests_total";

// The reasons the table has a row for, in its order.
const REASONS: ReadonlyArray<EmptyPromQLReason> = [
  {
    kind: EmptyPromQLReasonKind.UnknownMetric,
    metric: "http_requsts_total",
    suggestions: [METRIC],
  },
  {
    kind: EmptyPromQLReasonKind.MissingLabels,
    metric: METRIC,
    missing: ["staus_code"],
    labels: ["status_code", "method"],
    moreLabels: 0,
  },
  {
    kind: EmptyPromQLReasonKind.NoMatch,
    metric: METRIC,
    matchers: ['method="PUT"'],
  },
  { kind: EmptyPromQLReasonKind.NoData, metric: METRIC, earlierBy: null },
  {
    kind: EmptyPromQLReasonKind.ShortRange,
    metric: METRIC,
    functionName: "rate",
    range: "1m",
    enough: "5m",
  },
  { kind: EmptyPromQLReasonKind.NoBucketLabel },
  { kind: EmptyPromQLReasonKind.NothingMatched },
];

function linesOf(language: string, page: string): Array<string> {
  return fs
    .readFileSync(path.join(CONTENT_DIR, language, `${page}.md`), "utf8")
    .split("\n");
}

/*
 * The section in any language, its heading first: the pages are translated
 * line for line, so it stands where the English page has it.
 */
function section(language: string): Array<string> {
  const start: number = linesOf("en", PROMQL_PAGE).indexOf(TITLE);
  const lines: Array<string> = linesOf(language, PROMQL_PAGE).slice(start);

  expect({ language, start: start > 0, heading: lines[0] }).toEqual({
    language,
    start: true,
    heading: expect.stringMatching(/^## \S/),
  });

  const end: number = lines.findIndex((line: string, index: number) => {
    return index > 0 && line.startsWith("## ");
  });

  return lines.slice(0, end);
}

// The table's rows below its head, each as what it says and what to do.
function rows(language: string): Array<Array<string>> {
  return section(language)
    .filter((line: string): boolean => {
      return line.startsWith("| ");
    })
    .slice(2)
    .map((line: string): Array<string> => {
      return line.slice(2, -2).split(" | ");
    });
}

/*
 * What the Dashboard says of a reason in a language, with a query's own words
 * set as code, as a page writes them.
 */
function said(language: string, reason: EmptyPromQLReason): Array<string> {
  return getEmptyPromQLReasonSentences({ reason, isInstant: false }).map(
    (sentence: EmptyPromQLReasonSentence): string => {
      const values: TemplateValues = {};

      for (const [slot, code] of Object.entries(sentence.code)) {
        values[slot] = code
          .map((word: string): string => {
            return `\`${word}\``;
          })
          .join(", ");
      }

      return dashboardTranslator(language).translateTemplate(
        sentence.template as string,
        values,
      );
    },
  );
}

it("the table has a row for every reason there is", () => {
  expect(
    REASONS.map((reason: EmptyPromQLReason): string => {
      return reason.kind;
    }).sort(),
  ).toEqual(Object.values(EmptyPromQLReasonKind).sort());
});

describe.each(LANGUAGES)("%s", (language: string) => {
  it("quotes what the Dashboard says, in its words", () => {
    const quoted: Array<string> = rows(language).map(
      (row: Array<string>): string => {
        expect(row).toHaveLength(2);

        return row[0]!;
      },
    );

    expect(quoted).toEqual(
      REASONS.map((reason: EmptyPromQLReason): string => {
        const sentences: Array<string> = said(language, reason);

        // What to do about it is the table's other column.
        return joinSentences(
          reason.kind === EmptyPromQLReasonKind.NoBucketLabel
            ? sentences.slice(0, 1)
            : sentences,
        );
      }),
    );
  });

  it("says how to keep the label of the buckets as the Dashboard does", () => {
    const place: number = REASONS.findIndex(
      (reason: EmptyPromQLReason): boolean => {
        return reason.kind === EmptyPromQLReasonKind.NoBucketLabel;
      },
    );
    const example: string = "`sum by (le) (...)`";

    expect(said(language, REASONS[place]!)[1]).toContain(example);
    expect(rows(language)[place]![1]).toContain(example);
  });

  it("says that a public dashboard and Grafana do not tell the reason", () => {
    const bullets: Array<string> = section(language).filter(
      (line: string): boolean => {
        return line.startsWith("- **");
      },
    );

    expect(bullets).toHaveLength(3);
    expect(bullets[1]).toContain("](/docs/dashboards/sharing)");
    expect(bullets[2]).toContain("Grafana");
    expect(bullets[2]).toContain("**PromQL**");
  });

  it("is found from the pages of the widgets and the monitor, and from the upgrade notes", () => {
    const heading: string = section(language)[0]!.replace(/^## /, "");
    const link: string = `](/docs/${PROMQL_PAGE}#${slugifyMarkdownHeading(heading)})`;
    const upgradeNote: string = flattened(
      otherChangesItemAtEnglishPlace(
        language,
        "From 19.1.0, PromQL on a dashboard",
        19,
      ),
    );

    for (const page of ["dashboards/data-sources", "monitor/metrics-monitor"]) {
      expect({
        page,
        isLinked: linesOf(language, page).join("\n").includes(link),
      }).toEqual({ page, isLinked: true });
    }

    expect(upgradeNote).toContain(link);
    expect(upgradeNote).toContain("19.1.0");
    expect(upgradeNote).toContain("`system_memory_usage_bytes`");
  });
});
