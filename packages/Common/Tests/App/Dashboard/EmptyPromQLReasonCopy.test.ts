import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  EmptyPromQLReasonSentence,
  getEmptyPromQLReasonSentences,
  writeEmptyPromQLReason,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/PromQL/EmptyPromQLReasonCopy";
import {
  EmptyPromQLReason,
  EmptyPromQLReasonKind,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/EmptyPromQLQuery";
import {
  DASHBOARD_LANGUAGES,
  dashboardTranslator,
  readDashboardLocale,
} from "../../Helpers/DashboardLocales";

/*
 * What an empty PromQL answer is explained with (issue #22007), for every
 * reason the server tells: the file is the one its own test tells them from
 * (rust/crates/ou-analytics-api/src/promql_loki/why_empty/mod.rs).
 */

const TOLD: Array<Record<string, unknown>> = (
  JSON.parse(
    fs.readFileSync(
      path.join(
        __dirname,
        "../../../../../rust/crates/ou-analytics-api/tests/fixtures/empty_promql_reasons.json",
      ),
      "utf8",
    ),
  ) as { reasons: Array<Record<string, unknown>> }
).reasons;

// As the client reads them (EmptyPromQLQuery.test.ts).
const REASONS: Array<EmptyPromQLReason> = TOLD.map(
  (told: Record<string, unknown>): EmptyPromQLReason => {
    const { function: functionName, ...rest } = told;

    return {
      ...rest,
      ...(functionName ? { functionName } : {}),
    } as unknown as EmptyPromQLReason;
  },
);

// The marks that hold a name apart on a page read from the right.
const ISOLATES: RegExp = /[\u2066-\u2069]/g;

const say: (data: {
  reason: EmptyPromQLReason;
  isInstant?: boolean;
  language?: string;
}) => string = (data: {
  reason: EmptyPromQLReason;
  isInstant?: boolean;
  language?: string;
}): string => {
  return writeEmptyPromQLReason({
    reason: data.reason,
    isInstant: Boolean(data.isInstant),
    translator: dashboardTranslator(data.language || "en"),
  }).replace(ISOLATES, "");
};

describe("why a query is empty, in English", () => {
  test("every reason says what to change in the query, by its name there", () => {
    expect(
      REASONS.map((reason: EmptyPromQLReason): string => {
        return say({ reason });
      }),
    ).toEqual([
      "There is no metric called http_requsts_total. Did you mean http_requests_total or http_request_size_bytes?",
      "There is no metric called up.",
      "http_requests_total exists, but has no data in this time range.",
      "http_requests_total has no data 1w before this time range.",
      "http_requests_total has no label staus_code. It has status_code, http_route, instance, job, method and 3 other labels.",
      "http_requests_total does not have the labels zone, region. It has job.",
      "queue_size has no label job. It has no labels at all.",
      'http_requests_total has data in this time range, but none with job="chekout", method=~"GET|POST".',
      "histogram_quantile() needs the label le, and this query leaves it out. Group by it too, as in sum by (le) (...).",
      "rate() needs at least two data points in its range, and http_requests_total has fewer in [1m]. Try [5m].",
      "increase() needs at least two data points in its range, and backups_total has fewer in [1h].",
      "The metrics and labels in this query exist, but it has no result in this time range.",
    ]);
  });

  test("a table's query is worked out at the end of the time range, and is told so", () => {
    const ofKind: (kind: EmptyPromQLReasonKind) => EmptyPromQLReason = (
      kind: EmptyPromQLReasonKind,
    ): EmptyPromQLReason => {
      return REASONS.find((reason: EmptyPromQLReason): boolean => {
        return reason.kind === kind;
      })!;
    };

    expect(
      [
        EmptyPromQLReasonKind.NoData,
        EmptyPromQLReasonKind.NoMatch,
        EmptyPromQLReasonKind.NothingMatched,
      ].map((kind: EmptyPromQLReasonKind): string => {
        return say({ reason: ofKind(kind), isInstant: true });
      }),
    ).toEqual([
      "http_requests_total exists, but has no data at the end of this time range.",
      'http_requests_total has data at the end of this time range, but none with job="chekout", method=~"GET|POST".',
      "The metrics and labels in this query exist, but it has no result at the end of this time range.",
    ]);
  });

  test("one other label is one label", () => {
    expect(
      say({
        reason: {
          kind: EmptyPromQLReasonKind.MissingLabels,
          metric: "up",
          missing: ["zone"],
          labels: ["job", "instance"],
          moreLabels: 1,
        },
      }),
    ).toBe("up has no label zone. It has job, instance and 1 other label.");
  });
});

describe("why a query is empty, in every language", () => {
  const templatesOf: (
    reason: EmptyPromQLReason,
    isInstant: boolean,
  ) => Array<string> = (
    reason: EmptyPromQLReason,
    isInstant: boolean,
  ): Array<string> => {
    return getEmptyPromQLReasonSentences({ reason, isInstant }).flatMap(
      (sentence: EmptyPromQLReasonSentence): Array<string> => {
        return typeof sentence.template === "string"
          ? [sentence.template]
          : [sentence.template.other, `${sentence.template.other}_one`];
      },
    );
  };

  test.each([...DASHBOARD_LANGUAGES])(
    "%s has words of its own for each, and the query's names as they are written",
    (language: string) => {
      const locale: Record<string, string> = readDashboardLocale(language);
      const english: Record<string, string> = readDashboardLocale("en");

      for (const isInstant of [false, true]) {
        for (const reason of REASONS) {
          for (const template of templatesOf(reason, isInstant)) {
            expect({ template, words: english[template] }).not.toEqual({
              template,
              words: undefined,
            });
            expect(locale[template]).not.toBe(english[template]);
          }

          const said: string = say({ reason, isInstant, language });

          expect(said).not.toMatch(/[{}]{2}/);

          for (const sentence of getEmptyPromQLReasonSentences({
            reason,
            isInstant,
          })) {
            for (const code of Object.values(sentence.code).flat()) {
              expect(said).toContain(code);
            }
          }
        }
      }
    },
  );

  test("a German, a Japanese and a Persian reader read whole sentences", () => {
    const [unknown, , noData, , missing] = REASONS as [
      EmptyPromQLReason,
      EmptyPromQLReason,
      EmptyPromQLReason,
      EmptyPromQLReason,
      EmptyPromQLReason,
    ];

    expect(say({ reason: unknown, language: "de" })).toBe(
      "Es gibt keine Metrik namens http_requsts_total. Meinten Sie http_requests_total oder http_request_size_bytes?",
    );
    expect(say({ reason: missing, language: "ja" })).toBe(
      "http_requests_total にラベル staus_code はありません。このメトリクスには status_code、http_route、instance、job、method と、ほかに 3 個のラベルがあります。",
    );
    expect(say({ reason: noData, language: "fa" })).toBe(
      "متریک http_requests_total وجود دارد، اما در این بازه زمانی داده‌ای ندارد.",
    );
  });

  test("on a page read from the right, each name stands apart from the words round it", () => {
    const said: string = writeEmptyPromQLReason({
      reason: REASONS.find((reason: EmptyPromQLReason): boolean => {
        return reason.kind === EmptyPromQLReasonKind.NoMatch;
      })!,
      isInstant: false,
      translator: dashboardTranslator("ar"),
    });

    // From an isolate's start to its end, the names and the matchers.
    const apart: Array<string> = (
      said.match(/[\u2066-\u2068][^\u2069]*\u2069/g) || []
    ).map((part: string): string => {
      return part.replace(ISOLATES, "");
    });

    expect(apart.join(" ")).toContain("http_requests_total");
    expect(apart.join(" ")).toContain('job="chekout"');
  });
});
