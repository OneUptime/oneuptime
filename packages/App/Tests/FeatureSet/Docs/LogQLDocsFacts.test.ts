import {
  readPage,
  scanMarkdown,
  TRANSLATED_LANGUAGES,
} from "./DocsContentSupport";
import {
  DOCS_CORPUS,
  DocsReader,
  DocsRuleFailure,
  DocsRuleId,
  ruleById,
} from "./DocsContentRules";
import { comparableFence } from "./DocsTranslationChecks";
import DocsNav, { NavGroup, NavLink } from "../../../FeatureSet/Docs/Utils/Nav";
import {
  LOGQL_DEFAULT_MAX_SAMPLE_LINES,
  LOGQL_DEFAULT_MAX_SCANNED_LINES,
  LOGQL_DEFAULT_MAX_SERIES,
  LOGQL_MAX_POINTS_PER_SERIES,
} from "Common/Utils/LogQL/LogQLEngine";
import {
  LOGQL_MAX_RESULT_BYTES,
  LOGQL_QUERY_TIMEOUT_SECONDS,
} from "Common/Server/Utils/LogQL/LogQLClickhouseSource";
import {
  LOKI_DEFAULT_LIMIT,
  LOKI_MAX_ENTRIES_LIMIT,
} from "Common/Server/Utils/LogQL/LokiHttpApi";
import {
  COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE,
  COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE,
} from "Common/Server/Middleware/CompatibleQueryRateLimit";
import CompatibleQueryAnswerCache, {
  CompatibleQueryAnswerApi,
  CompatibleQueryAnswerRoute,
} from "Common/Server/Utils/Telemetry/CompatibleQueryAnswerCache";
import SnappedWindowCache from "Common/Server/Utils/Telemetry/SnappedWindowCache";
import ObjectID from "Common/Types/ObjectID";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE LOGQL PAGE SAYS WHAT THE PRODUCT DOES (issue #7700).
 *
 * docs/telemetry/logql tells a reader how to point Grafana's Loki data
 * source at OneUptime, how a log's attributes read as LogQL labels, what
 * LogQL covers and what a query may read. Each claim is held here to the
 * code that makes it true, and every language's copy to the shape of the
 * English page, so a page and a product that drift apart fail the suite.
 */

const PAGE: string = "telemetry/logql";
const ENGLISH: string = readPage("en", PAGE);

const API_SOURCE: string = fs.readFileSync(
  path.resolve(__dirname, "../../../../Common/Server/API/LokiAPI.ts"),
  "utf8",
);

const formatCount: (value: number) => string = (value: number): string => {
  return value.toLocaleString("en-US");
};

// The row of the Limits table whose first cell is `name`.
const limitRow: (name: string) => string = (name: string): string => {
  const row: string | undefined = ENGLISH.split("\n").find(
    (line: string): boolean => {
      return line.startsWith(`| ${name} |`);
    },
  );

  if (!row) {
    throw new Error(`The Limits table has no row "${name}".`);
  }

  return row;
};

describe("LogQL docs: where the page lives", () => {
  test("is in the Telemetry nav, right after PromQL", () => {
    const telemetry: NavGroup | undefined = DocsNav.find(
      (group: NavGroup): boolean => {
        return group.title === "Telemetry";
      },
    );
    const urls: Array<string> = (telemetry?.links || []).map(
      (link: NavLink): string => {
        return link.url;
      },
    );

    expect(urls.indexOf("/docs/telemetry/logql")).toBe(
      urls.indexOf("/docs/telemetry/promql") + 1,
    );
  });

  test("the PromQL page links to it", () => {
    expect(readPage("en", "telemetry/promql")).toContain(
      "(/docs/telemetry/logql)",
    );
  });
});

describe("LogQL docs: the limits are the code's", () => {
  test.each([
    ["Lines a log query answers", formatCount(LOKI_MAX_ENTRIES_LIMIT)],
    [
      "Logs a log query reads, when filters past its parsers drop some",
      formatCount(LOGQL_DEFAULT_MAX_SCANNED_LINES),
    ],
    [
      "Logs a metric query reads itself, when ClickHouse cannot count them",
      formatCount(LOGQL_DEFAULT_MAX_SAMPLE_LINES),
    ],
    ["Series a metric query answers", formatCount(LOGQL_DEFAULT_MAX_SERIES)],
    [
      "Points in one series of a range query",
      formatCount(LOGQL_MAX_POINTS_PER_SERIES),
    ],
    ["Logs one read hands back", `${LOGQL_MAX_RESULT_BYTES / 1024 / 1024} MB`],
    ["Time a read may take", `${LOGQL_QUERY_TIMEOUT_SECONDS} seconds`],
    [
      "Requests a project may send each minute",
      formatCount(COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE),
    ],
    [
      "Requests each minute not answered from what was kept",
      formatCount(COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE),
    ],
  ])("%s: %s", (name: string, value: string) => {
    expect(limitRow(name)).toBe(`| ${name} | ${value} |`);
  });

  test("a log query's default limit is the API's", () => {
    expect(ENGLISH).toContain(
      `A log query answers \`limit\` lines, ${LOKI_DEFAULT_LIMIT} by default`,
    );
  });
});

describe("LogQL docs: the API is the one the server serves", () => {
  test("Grafana is pointed at /api/loki, under which Loki's own paths live", () => {
    expect(API_SOURCE).toContain(
      'export const LOKI_API_PATH: string = "/loki/loki/api/v1";',
    );
    expect(ENGLISH).toContain("`https://oneuptime.com/api/loki`");
  });

  test.each([
    "query",
    "query_range",
    "labels",
    "label/:labelName/values",
    "series",
  ])(
    "the server serves /loki/api/v1/%s, which the page lists",
    (route: string) => {
      expect(API_SOURCE).toContain(`\`\${LOKI_API_PATH}/${route}\``);
      expect(ENGLISH).toContain(
        `| \`/loki/api/v1/${route.replace(":labelName", "<name>")}\` |`,
      );
    },
  );
});

/*
 * HOW LONG AN ANSWER IS KEPT (#12266): the paragraph after the API's,
 * held to SnappedWindowCache's slots and CompatibleQueryAnswerCache's
 * rule, in every language.
 */
const HOUR_MS: number = 60 * 60 * 1000;
const DAY_MS: number = 24 * HOUR_MS;

const keptSeconds: (lengthMs: number) => number = (
  lengthMs: number,
): number => {
  return SnappedWindowCache.getBucketForWindow(0, lengthMs).ttlSeconds;
};

// The paragraph after the one naming /loki/api/v1/status/buildinfo.
const keptParagraph: (page: string) => string = (page: string): string => {
  const lines: Array<string> = page.split("\n");
  const index: number = lines.findIndex((line: string): boolean => {
    return line.includes("`/loki/api/v1/status/buildinfo`");
  });

  expect(index).toBeGreaterThan(-1);
  expect(lines[index + 1]).toBe("");

  return lines[index + 2] || "";
};

const PERSIAN_DIGITS: string = "۰۱۲۳۴۵۶۷۸۹";

const writtenIn: (lang: string, value: number) => string = (
  lang: string,
  value: number,
): string => {
  return lang === "fa"
    ? String(value).replace(/\d/g, (digit: string): string => {
        return PERSIAN_DIGITS[Number(digit)]!;
      })
    : String(value);
};

describe("LogQL docs: how long an answer is kept is how long the API keeps it", () => {
  test("query and query_range keep their answers in CompatibleQueryAnswerCache", () => {
    expect(API_SOURCE).toContain("return CompatibleQueryAnswerCache.answer({");
    expect(API_SOURCE).toContain("route: CompatibleQueryAnswerRoute.Query,");
    expect(API_SOURCE).toContain(
      "route: CompatibleQueryAnswerRoute.QueryRange,",
    );
  });

  test("the seconds the page gives are SnappedWindowCache's", () => {
    expect(keptSeconds(0)).toBe(15);
    expect(keptSeconds(HOUR_MS)).toBe(15);
    expect(keptSeconds(HOUR_MS + 1)).toBe(30);
    expect(keptSeconds(DAY_MS)).toBe(30);
    expect(keptSeconds(DAY_MS + 1)).toBe(45);
    expect(keptSeconds(7 * DAY_MS - 1)).toBe(45);
    expect(keptSeconds(7 * DAY_MS)).toBe(60);

    expect(keptParagraph(ENGLISH)).toContain(
      `A metric query whose time, or whose range's end, is now is worked out at most once every ${keptSeconds(HOUR_MS)} seconds and shared by everyone who asks it and may read the same services; a range of more than an hour is worked out at most every ${keptSeconds(HOUR_MS + 1)} seconds, of more than a day every ${keptSeconds(DAY_MS + 1)}, and of a week or more every ${keptSeconds(7 * DAY_MS)}.`,
    );
    expect(keptParagraph(ENGLISH)).toContain(
      `A metric query answered from what was kept counts toward the ${formatCount(COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE)} requests a minute, not toward the ${formatCount(COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE)}.`,
    );
  });

  test("a window that ends now is the one shared, and an earlier one is answered exactly", () => {
    const nowMs: number = Date.UTC(2026, 11, 4, 12, 0, 7);
    const isShared: (startMs: number, endMs: number) => boolean = (
      startMs: number,
      endMs: number,
    ): boolean => {
      return CompatibleQueryAnswerCache.getSlot({
        api: CompatibleQueryAnswerApi.Loki,
        route: CompatibleQueryAnswerRoute.QueryRange,
        projectId: ObjectID.generate(),
        serviceFilter: {},
        nowMs,
        startMs,
        endMs,
        parameters: {},
      }).isSnapped;
    };

    expect(isShared(nowMs - HOUR_MS, nowMs)).toBe(true);
    expect(isShared(nowMs - 2 * HOUR_MS, nowMs - HOUR_MS)).toBe(false);
  });

  test("a log query reads its lines every time: neither route keeps one", () => {
    expect(
      API_SOURCE.split(
        'if (asked.query.kind === "LogQuery") {\n          return null;',
      ).length - 1,
    ).toBe(2);
    expect(keptParagraph(ENGLISH)).toContain(
      "A metric query of an earlier time or range answers exactly the time it asks, and a log query reads its lines every time.",
    );
  });

  test.each(["en", ...TRANSLATED_LANGUAGES])(
    "%s says it after the API's paragraph, with the same seconds and rate",
    (lang: string) => {
      const paragraph: string = keptParagraph(readPage(lang, PAGE));

      for (const seconds of [
        keptSeconds(HOUR_MS),
        keptSeconds(HOUR_MS + 1),
        keptSeconds(DAY_MS + 1),
        keptSeconds(7 * DAY_MS),
      ]) {
        expect(paragraph).toContain(writtenIn(lang, seconds));
      }

      expect(paragraph).toMatch(lang === "fa" ? /۱٬۲۰۰/ : /1[.,\s]?200/);
      expect(paragraph).toMatch(lang === "fa" ? /۱۲٬۰۰۰/ : /12[.,\s]?000/);
    },
  );
});

/*
 * WHAT THE RATE COUNTS (#12690): every request is one of the project's
 * 12,000 a minute, and only a request not answered from what was kept is
 * one of its 1,200 - a log query every time - as the Limits table and the
 * troubleshooting entry say.
 */
describe("LogQL docs: an answer kept is a request, not a query worked out", () => {
  test("query and query_range count a query only when they work one out", () => {
    expect(API_SOURCE).toContain("countsQueryInRoute: true,");
    expect(API_SOURCE).toContain("await CompatibleQueryRateLimit.countQuery({");

    for (const route of ["query", "query_range"]) {
      for (const method of ["get", "post"]) {
        expect(API_SOURCE).toMatch(
          new RegExp(
            `router\\.${method}\\(\\s*\`\\$\\{LOKI_API_PATH\\}/${route}\`,\\s*\\.\\.\\.requireLogQueryAccess,`,
          ),
        );
      }
    }

    // Every other route is a query each time.
    expect(API_SOURCE).toContain(
      "router.get(`${LOKI_API_PATH}/labels`, ...requireLogReadAccess, labels);",
    );
  });

  test("the troubleshooting entry gives both limits", () => {
    expect(ENGLISH).toContain(
      `sent more than ${formatCount(COMPATIBLE_QUERY_DEFAULT_LIMIT_PER_MINUTE)} requests this minute that were not answered from what was kept, or more than ${formatCount(COMPATIBLE_QUERY_DEFAULT_REQUEST_LIMIT_PER_MINUTE)} in all.`,
    );
  });

  test.each(["en", ...TRANSLATED_LANGUAGES])(
    "%s gives both limits in its troubleshooting entry",
    (lang: string) => {
      const lines: Array<string> = readPage(lang, PAGE).split("\n");
      const entry: number = lines.findIndex((line: string): boolean => {
        return line.includes(
          '"This project sent more queries this minute than OneUptime answers."',
        );
      });

      expect(entry).toBeGreaterThan(-1);
      expect(lines[entry + 1]).toMatch(lang === "fa" ? /۱٬۲۰۰/ : /1[.,\s]?200/);
      expect(lines[entry + 1]).toMatch(
        lang === "fa" ? /۱۲٬۰۰۰/ : /12[.,\s]?000/,
      );
    },
  );
});

describe("LogQL docs: code reads the same in every language", () => {
  test.each(TRANSLATED_LANGUAGES)(
    "%s keeps the English code blocks, and the diagram's shape",
    (lang: string) => {
      expect(
        scanMarkdown(readPage(lang, PAGE)).fences.map(comparableFence),
      ).toEqual(scanMarkdown(ENGLISH).fences.map(comparableFence));
    },
  );
});

const RULES: Array<DocsRuleId> = [
  "title",
  "components",
  "codeClosed",
  "codeLanguage",
  "headingLevels",
  "uniqueHeadings",
  "pageLinks",
  "inPageAnchors",
  "sameShape",
];

describe("LogQL docs: every language keeps the docs' rules", () => {
  const docs: DocsReader = new DocsReader(DOCS_CORPUS);

  test.each(["en", ...TRANSLATED_LANGUAGES])(
    "%s has the page, and it passes the content rules",
    async (lang: string) => {
      expect(docs.hasPage(lang, PAGE)).toBe(true);

      const failures: Array<string> = [];

      for (const id of RULES) {
        if (id === "sameShape" && lang === "en") {
          continue;
        }

        const found: Array<DocsRuleFailure> = await ruleById(id).check(
          docs,
          lang,
        );

        for (const failure of found) {
          if (failure.page === PAGE) {
            failures.push(
              `${id}: line ${failure.line ?? "-"}: ${failure.detail}`,
            );
          }
        }
      }

      expect(failures).toEqual([]);
    },
  );
});
