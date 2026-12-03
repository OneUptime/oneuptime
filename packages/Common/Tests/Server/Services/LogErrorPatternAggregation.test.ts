import LogAggregationService, {
  DEFAULT_ERROR_LOG_SEVERITIES,
  ErrorPatternCoOccurrence,
  ErrorPatternDetail,
  ErrorPatternOccurrences,
  ErrorPatternSample,
  TopErrorPattern,
} from "../../../Server/Services/LogAggregationService";
import LogDatabaseService from "../../../Server/Services/LogService";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import {
  LOG_ERROR_PATTERN_MAX_LENGTH,
  normalizeLogBodyToErrorPattern,
} from "../../../Utils/Telemetry/LogErrorPattern";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import { decodedQueryParams } from "../../Helpers/StatementEcho";
import type { SpyInstance } from "jest-mock";

/*
 * The error-pattern reads are what turn the Logs Insights page from a pile
 * of counters into an answer. Every one of them has to satisfy the same
 * three properties, which is what this suite pins:
 *
 *   1. the clustering happens in ClickHouse, over the whole window;
 *   2. every drill-down sees EXACTLY the slice the top-list saw (same
 *      window, same severities, same resource scope) — a panel that
 *      quietly widened its own scope would show correlations that are not
 *      real;
 *   3. nothing a caller supplies reaches the SQL text.
 */

const projectId: ObjectID = ObjectID.generate();
const startTime: Date = new Date("2026-08-19T00:00:00.000Z");
const endTime: Date = new Date("2026-08-21T00:00:00.000Z");
const pattern: string = "connection refused to <ip>:<num>";

/*
 * Stub the ClickHouse boundary and capture the Statements handed to it, so
 * the public (async) read methods can be exercised without a database —
 * the same pattern the sibling LogAggregationService suite uses.
 */
function stubAndCapture(rows: Array<JSONObject>): Array<Statement> {
  const captured: Array<Statement> = [];
  const fakeResult: Results = {
    json: () => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results;

  jest
    .spyOn(LogDatabaseService, "executeQuery")
    .mockImplementation((statement: Statement | string): Promise<Results> => {
      captured.push(statement as Statement);
      return Promise.resolve(fakeResult);
    });

  return captured;
}

function baseFilters(): {
  projectId: ObjectID;
  startTime: Date;
  endTime: Date;
} {
  return { projectId, startTime, endTime };
}

function detailRequest(overrides: Record<string, unknown> = {}): any {
  return {
    ...baseFilters(),
    pattern,
    bucketSizeInMinutes: 60,
    ...overrides,
  };
}

/** Every async error-pattern read, so shared invariants can be swept. */
const DETAIL_READS: Array<{
  name: string;
  run: (request: any) => Promise<unknown>;
}> = [
  {
    name: "occurrences",
    run: (request: any) => {
      return LogAggregationService.getErrorPatternOccurrences(request);
    },
  },
  {
    name: "co-occurrences",
    run: (request: any) => {
      return LogAggregationService.getErrorPatternCoOccurrences(request);
    },
  },
  {
    name: "samples",
    run: (request: any) => {
      return LogAggregationService.getErrorPatternSamples(request);
    },
  },
];

/*
 * The text after the last `GLOBAL IN (`: where the co-occurrence read's
 * equality on the pattern is. Every other read has one WHERE, all of it.
 */
function patternScopedPart(query: string): string {
  const at: number = query.lastIndexOf("GLOBAL IN (");

  return at < 0 ? query : query.slice(at);
}

// The bound value of each `position(assumeNotNull(body), {pN:String})`.
function prefilterRuns(statement: Statement): Array<string> {
  const params: Record<string, unknown> = decodedQueryParams(statement);

  return Array.from(
    statement.query.matchAll(
      /position\(assumeNotNull\(body\), \{(p\d+):String\}\) > 0/g,
    ),
  ).map((match: RegExpMatchArray): string => {
    return params[match[1] as string] as string;
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("getTopErrorPatterns", () => {
  test("groups in the database and returns one row per pattern", async () => {
    const captured: Array<Statement> = stubAndCapture([
      {
        pattern,
        cnt: 30,
        sampleBody: "connection refused to 10.0.0.4:5432",
        firstSeen: "2026-08-19 03:00:00.000000000",
        lastSeen: "2026-08-20 22:14:02.000000000",
        resourceCount: 2,
        resourceIds: ["svc-a", "svc-b"],
        severities: ["Error"],
        traceCount: 4,
        sampleTraceIds: ["t1", "t2"],
      },
    ]);

    const patterns: Array<TopErrorPattern> =
      await LogAggregationService.getTopErrorPatterns(baseFilters());

    expect(captured.length).toBe(1);
    expect(captured[0]!.query).toContain("GROUP BY pattern");
    expect(captured[0]!.query).toContain("ORDER BY cnt DESC");
    // GROUP BY -> HAVING -> ORDER BY -> LIMIT, in that order.
    expect(captured[0]!.query).toMatch(
      /GROUP BY pattern HAVING pattern != '' ORDER BY cnt DESC LIMIT/,
    );
    expect(captured[0]!.query).toContain("replaceRegexpAll(");

    expect(patterns).toEqual([
      {
        pattern,
        sampleBody: "connection refused to 10.0.0.4:5432",
        count: 30,
        firstSeenAt: "2026-08-19 03:00:00.000000000",
        lastSeenAt: "2026-08-20 22:14:02.000000000",
        resourceCount: 2,
        resourceIds: ["svc-a", "svc-b"],
        severities: ["Error"],
        traceCount: 4,
        sampleTraceIds: ["t1", "t2"],
      },
    ]);
  });

  test("selects the first-seen, last-seen and reach columns the list needs", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns(baseFilters());

    const query: string = captured[0]!.query;

    expect(query).toContain("min(time) AS firstSeen");
    expect(query).toContain("max(time) AS lastSeen");
    expect(query).toContain("uniq(primaryEntityId) AS resourceCount");
    expect(query).toContain("argMax(ifNull(body, ''), time) AS sampleBody");
    /*
     * Trace reach must ignore the Nullable column's NULLs explicitly:
     * `traceId != ''` alone is NULL for a log with no trace, and a NULL
     * condition is not a counted one.
     */
    expect(query).toContain(
      "uniqIf(traceId, ifNull(traceId, '') != '') AS traceCount",
    );
  });

  test("defaults to Error and Fatal when the caller names no severities", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns(baseFilters());

    expect(captured[0]!.query).toContain("AND severityText IN (");
    expect(Object.values(decodedQueryParams(captured[0]!))).toContainEqual(
      DEFAULT_ERROR_LOG_SEVERITIES,
    );
  });

  test("an explicit severity selection replaces the default", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns({
      ...baseFilters(),
      severityTexts: ["Warning"],
    });

    expect(Object.values(decodedQueryParams(captured[0]!))).toContainEqual([
      "Warning",
    ]);
    expect(Object.values(decodedQueryParams(captured[0]!))).not.toContainEqual(
      DEFAULT_ERROR_LOG_SEVERITIES,
    );
  });

  test("an empty severity array is treated as 'not specified', not as 'match nothing'", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns({
      ...baseFilters(),
      severityTexts: [],
    });

    expect(Object.values(decodedQueryParams(captured[0]!))).toContainEqual(
      DEFAULT_ERROR_LOG_SEVERITIES,
    );
  });

  test("guards against an empty-pattern group with BOTH a prefilter and a HAVING", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns(baseFilters());

    const query: string = captured[0]!.query;

    // The cheap early skip...
    expect(query).toContain("AND notEmpty(trimBoth(ifNull(body, '')))");

    /*
     * ...and the actual guarantee. The prefilter alone is NOT enough:
     * ClickHouse's trimBoth strips spaces only, so a body of tabs or
     * newlines survives it and still normalizes to "" once the whitespace
     * rule collapses it — silently consuming one of the LIMIT slots. Pinned
     * here because the prefilter-only assertion this test used to make
     * passed while that bug was live.
     */
    expect(query).toContain("GROUP BY pattern HAVING pattern != ''");
  });

  test("the empty pattern a tab-only body produces is what the HAVING excludes", () => {
    /*
     * Ties the SQL guard to the behaviour it exists for: this is the exact
     * value such a row groups under, and it is the value the HAVING drops.
     */
    expect(normalizeLogBodyToErrorPattern("\t\n\t")).toBe("");
  });

  test("applies the read-side retention filter", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns(baseFilters());

    expect(captured[0]!.query).toContain("AND retentionDate >= now()");
  });

  test("threads the service scope into the read", async () => {
    const serviceId: ObjectID = ObjectID.generate();
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns({
      ...baseFilters(),
      serviceIds: [serviceId],
    });

    expect(captured[0]!.query).toMatch(
      /AND primaryEntityId IN \(\{p\d+:Array\(String\)\}\)/,
    );
    expect(Object.values(decodedQueryParams(captured[0]!))).toContainEqual([
      serviceId.toString(),
    ]);
  });

  test("threads entity keys, trace/span/session scope and attribute filters", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns({
      ...baseFilters(),
      entityKeys: ["host-key-1"],
      traceIds: ["trace-1"],
      spanIds: ["span-1"],
      sessionIds: ["sess-1"],
      attributes: { "k8s.pod.name": "checkout-7d9" },
    });

    const query: string = captured[0]!.query;
    const values: Array<unknown> = Object.values(
      decodedQueryParams(captured[0]!),
    );

    expect(query).toContain("hasAny(entityKeys,");
    expect(query).toMatch(/AND traceId IN \(\{p\d+:Array\(String\)\}\)/);
    expect(query).toMatch(/AND spanId IN \(\{p\d+:Array\(String\)\}\)/);
    expect(query).toMatch(/AND sessionId IN \(\{p\d+:Array\(String\)\}\)/);
    expect(query).toContain("arrayExists((k, v) -> lowerUTF8(k) = lowerUTF8(");
    expect(values).toContainEqual(["host-key-1"]);
    expect(values).toContain("checkout-7d9");
  });

  test("clamps the limit into range and defaults when it is absent or nonsense", async () => {
    const limitOf: (statement: Statement) => number = (
      statement: Statement,
    ): number => {
      const numbers: Array<number> = Object.values(
        decodedQueryParams(statement),
      ).filter((value: unknown): value is number => {
        return typeof value === "number";
      });

      // The trailing LIMIT is the last bound number in the statement.
      return numbers[numbers.length - 1]!;
    };

    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns(baseFilters());
    expect(limitOf(captured[0]!)).toBe(10);

    await LogAggregationService.getTopErrorPatterns({
      ...baseFilters(),
      limit: 5000,
    });
    expect(limitOf(captured[1]!)).toBe(50);

    await LogAggregationService.getTopErrorPatterns({
      ...baseFilters(),
      limit: 0,
    });
    expect(limitOf(captured[2]!)).toBe(1);

    await LogAggregationService.getTopErrorPatterns({
      ...baseFilters(),
      limit: Number.NaN,
    });
    expect(limitOf(captured[3]!)).toBe(10);
  });

  test("drops rows whose pattern came back empty", async () => {
    stubAndCapture([
      { pattern: "", cnt: 9 },
      { pattern, cnt: 3 },
    ]);

    const patterns: Array<TopErrorPattern> =
      await LogAggregationService.getTopErrorPatterns(baseFilters());

    expect(
      patterns.map((p: TopErrorPattern) => {
        return p.pattern;
      }),
    ).toEqual([pattern]);
  });

  test("coerces malformed array aggregates instead of throwing", async () => {
    stubAndCapture([
      {
        pattern,
        cnt: "12",
        resourceIds: "not-an-array",
        severities: ["Error", null, ""],
        sampleTraceIds: null,
      },
    ]);

    const patterns: Array<TopErrorPattern> =
      await LogAggregationService.getTopErrorPatterns(baseFilters());

    expect(patterns[0]!.count).toBe(12);
    expect(patterns[0]!.resourceIds).toEqual([]);
    expect(patterns[0]!.severities).toEqual(["Error"]);
    expect(patterns[0]!.sampleTraceIds).toEqual([]);
  });

  test("caps the sampled id arrays so a hot pattern cannot return a huge row", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getTopErrorPatterns(baseFilters());

    /*
     * Inlined constants, not bound parameters: these are the parameters of
     * a parametric aggregate function, which ClickHouse requires to be
     * constants.
     */
    expect(captured[0]!.query).toContain(
      "groupUniqArray(5)(toString(primaryEntityId)) AS resourceIds",
    );
    expect(captured[0]!.query).toContain(
      "groupUniqArray(8)(toString(severityText)) AS severities",
    );
    expect(captured[0]!.query).toContain(
      "groupUniqArrayIf(5)(ifNull(traceId, ''), ifNull(traceId, '') != '') AS sampleTraceIds",
    );
  });
});

describe("error-pattern drill-downs share the top list's scope", () => {
  test.each(DETAIL_READS)(
    "$name scopes to the pattern, the window and the default severities",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest());

      const statement: Statement = captured[0]!;
      const values: Array<unknown> = Object.values(
        decodedQueryParams(statement),
      );

      expect(statement.query).toContain("replaceRegexpAll(");
      expect(values).toContain(pattern);
      expect(values).toContainEqual(DEFAULT_ERROR_LOG_SEVERITIES);
      expect(statement.query).toContain("AND retentionDate >= now()");
      expect(statement.query).toContain(
        "AND notEmpty(trimBoth(ifNull(body, '')))",
      );
    },
  );

  test.each(DETAIL_READS)(
    "$name normalizes only the bodies that hold the pattern's words",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest());

      const statement: Statement = captured[0]!;
      const scoped: string = patternScopedPart(statement.query);

      /*
       * "connection refused to <ip>:<num>": its runs of three characters or
       * more, the longest first, each as a bound parameter.
       */
      expect(prefilterRuns(statement)).toEqual(["connection", "refused"]);
      expect(statement.query).not.toContain("connection");

      // Asked before the expression, so the expression reads only those.
      expect(scoped.indexOf("position(assumeNotNull(body), ")).toBeGreaterThan(
        -1,
      );
      expect(scoped.indexOf("position(assumeNotNull(body), ")).toBeLessThan(
        scoped.indexOf("replaceRegexpAll("),
      );
    },
  );

  test.each(DETAIL_READS)(
    "$name normalizes every body when the pattern holds no word to ask for",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest({ pattern: "<num> <ip>:<num>" }));

      expect(prefilterRuns(captured[0]!)).toEqual([]);
      expect(captured[0]!.query).toContain("replaceRegexpAll(");
    },
  );

  test.each(DETAIL_READS)(
    "$name carries the caller's service scope",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      const serviceId: ObjectID = ObjectID.generate();
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest({ serviceIds: [serviceId] }));

      expect(Object.values(decodedQueryParams(captured[0]!))).toContainEqual([
        serviceId.toString(),
      ]);
    },
  );

  test.each(DETAIL_READS)(
    "$name never puts the caller's pattern into the query text",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      const injection: string =
        "x' OR 1=1 UNION ALL SELECT version() FROM system.one -- ";
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest({ pattern: injection }));

      expect(captured[0]!.query).not.toContain("UNION");
      expect(captured[0]!.query).not.toContain(injection);
      expect(Object.values(decodedQueryParams(captured[0]!))).toContain(
        injection,
      );
    },
  );

  test.each(DETAIL_READS)(
    "$name clamps an oversized pattern to the expression's own maximum",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      const oversized: string = "y".repeat(LOG_ERROR_PATTERN_MAX_LENGTH * 4);
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest({ pattern: oversized }));

      const echoed: Array<string> = Object.values(
        decodedQueryParams(captured[0]!),
      ).filter((value: unknown): value is string => {
        return typeof value === "string" && value.startsWith("yyy");
      });

      expect(echoed.length).toBeGreaterThan(0);
      for (const value of echoed) {
        expect(value.length).toBe(LOG_ERROR_PATTERN_MAX_LENGTH);
      }
    },
  );

  test.each(DETAIL_READS)(
    "$name emits balanced parens and binds every placeholder it references",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      /*
       * None of these statements has ever been executed against a real
       * ClickHouse, so a stray paren or an unbound {pN} would first surface
       * as a syntax error on a user's dashboard. Cheap to pin here.
       */
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest({ serviceIds: [ObjectID.generate()] }));

      const query: string = captured[0]!.query;

      let depth: number = 0;

      for (const character of query) {
        if (character === "(") {
          depth++;
        }

        if (character === ")") {
          depth--;
        }

        // Never closes more than it opened at any point.
        expect(depth).toBeGreaterThanOrEqual(0);
      }

      expect(depth).toBe(0);

      const referenced: Array<string> = Array.from(
        query.matchAll(/\{(p\d+):/g),
      ).map((match: RegExpMatchArray): string => {
        return match[1] as string;
      });

      expect(referenced.length).toBeGreaterThan(0);

      for (const name of referenced) {
        expect(decodedQueryParams(captured[0]!)).toHaveProperty(name);
      }

      // Every read stays tenant-scoped, on every path.
      expect(query).toContain("WHERE projectId = ");
    },
  );

  test.each(DETAIL_READS)(
    "$name bounds its runtime below the client request timeout",
    async ({ run }: { run: (request: any) => Promise<unknown> }) => {
      const captured: Array<Statement> = stubAndCapture([]);

      await run(detailRequest());

      expect(captured[0]!.query).toContain("max_execution_time = 45");
      // A wide window stops with an error the page can explain (#4707).
      expect(captured[0]!.query).toContain("timeout_overflow_mode = 'throw'");
      expect(captured[0]!.query).toContain("max_memory_usage =");
    },
  );
});

describe("getErrorPatternOccurrences", () => {
  test("buckets by the requested interval, in seconds", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternOccurrences(
      detailRequest({ bucketSizeInMinutes: 15 }),
    );

    expect(captured[0]!.query).toMatch(
      /\('bucket', toString\(toStartOfInterval\(time, INTERVAL \{p\d+:Int32\} SECOND\)\), '', ''\)/,
    );
    expect(Object.values(decodedQueryParams(captured[0]!))).toContain(15 * 60);
  });

  test.each([0, -5, Number.NaN, undefined])(
    "an unusable bucket size (%s) never compiles to INTERVAL 0",
    async (bucketSizeInMinutes: number | undefined) => {
      const captured: Array<Statement> = stubAndCapture([]);

      await LogAggregationService.getErrorPatternOccurrences(
        detailRequest({ bucketSizeInMinutes }),
      );

      const seconds: Array<number> = Object.values(
        decodedQueryParams(captured[0]!),
      ).filter((value: unknown): value is number => {
        return typeof value === "number";
      });

      for (const value of seconds) {
        expect(value).toBeGreaterThan(0);
      }
    },
  );

  test("reads the window once, for every panel", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternOccurrences(detailRequest());

    const query: string = captured[0]!.query;

    expect(captured.length).toBe(1);
    expect((query.match(/ FROM LogItemV3/g) || []).length).toBe(1);
    expect((query.match(/ WHERE projectId = /g) || []).length).toBe(1);
    // The four the page draws: buckets, resources, traces, attributes.
    for (const kind of ["bucket", "resource", "trace", "attribute"]) {
      expect(query).toContain(`('${kind}', `);
    }
  });

  test("array-joins over the pattern's occurrences, not the raw table", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternOccurrences(detailRequest());

    const query: string = captured[0]!.query;

    /*
     * Written flat, the ARRAY JOIN explodes the whole window into one row
     * per attribute before the pattern predicate narrows it. The subquery
     * is what keeps a tooltip-sized answer from costing a twentyfold scan.
     */
    expect(query).toContain("FROM (SELECT time AS occurredAt, arrayConcat(");
    expect(query).toContain(
      ") ARRAY JOIN entries AS entry GROUP BY entryKind, entryKey, entryValue)",
    );
    expect(query.indexOf("ARRAY JOIN")).toBeGreaterThan(
      query.indexOf("WHERE projectId"),
    );
    expect(query.indexOf("ARRAY JOIN")).toBeGreaterThan(
      query.lastIndexOf("replaceRegexpAll("),
    );
  });

  test("an occurrence adds its trace only when it has one, and every attribute it carries", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternOccurrences(detailRequest());

    const query: string = captured[0]!.query;

    expect(query).toContain(
      "if(ifNull(traceId, '') != '', [('trace', ifNull(traceId, ''), '', toString(primaryEntityId))], [])",
    );
    expect(query).toContain(
      "arrayMap((attributeKey, attributeValue) -> ('attribute', attributeKey, attributeValue, ''), mapKeys(attributes), mapValues(attributes))",
    );
    /*
     * primaryEntityType is Nullable — a row written before the
     * discriminator existed would otherwise surface as a null resource
     * type and break the UI's dispatch to the right detail page.
     */
    expect(query).toContain(
      "('resource', toString(primaryEntityId), '', toString(ifNull(primaryEntityType, '')))",
    );
  });

  test("keeps every bucket, and the most common of each other panel, ties the latest seen first", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternOccurrences(
      detailRequest({ limit: 5000 }),
    );

    const query: string = captured[0]!.query;

    expect(query).toContain(
      "row_number() OVER (PARTITION BY entryKind ORDER BY cnt DESC, lastSeen DESC, entryKey ASC, entryValue ASC) AS entryRank",
    );
    expect(query).toMatch(
      /\) WHERE entryKind = 'bucket' OR entryRank <= \{p\d+:Int32\}/,
    );

    // The panels' limit is clamped as the top list's is.
    const numbers: Array<number> = Object.values(
      decodedQueryParams(captured[0]!),
    ).filter((value: unknown): value is number => {
      return typeof value === "number";
    });

    expect(numbers[numbers.length - 1]).toBe(50);
  });

  test("sorts each row into its panel: buckets by time, the rest by rank, keyless ones dropped", async () => {
    stubAndCapture([
      {
        entryKind: "attribute",
        entryKey: "host.name",
        entryValue: "web-4",
        entryAux: "",
        cnt: 12,
        lastSeen: "2026-08-20 21:00:00.000000000",
        entryRank: 2,
      },
      {
        entryKind: "bucket",
        entryKey: "2026-08-20 11:00:00",
        entryValue: "",
        entryAux: "",
        cnt: 1,
        lastSeen: "2026-08-20 11:59:00.000000000",
        entryRank: 1,
      },
      {
        entryKind: "trace",
        entryKey: "abc",
        entryValue: "",
        entryAux: "svc-1",
        cnt: 3,
        lastSeen: "2026-08-20 22:00:00.000000000",
        entryRank: 1,
      },
      // A log with no trace adds no trace entry; one that did is dropped.
      {
        entryKind: "trace",
        entryKey: "",
        entryValue: "",
        entryAux: "svc-1",
        cnt: 99,
        lastSeen: "2026-08-20 22:00:00.000000000",
        entryRank: 2,
      },
      {
        entryKind: "attribute",
        entryKey: "host.name",
        entryValue: "web-3",
        entryAux: "",
        cnt: 30,
        lastSeen: "2026-08-20 22:00:00.000000000",
        entryRank: 1,
      },
      {
        entryKind: "attribute",
        entryKey: "",
        entryValue: "orphan",
        entryAux: "",
        cnt: 1,
        lastSeen: "2026-08-20 22:00:00.000000000",
        entryRank: 3,
      },
      {
        entryKind: "bucket",
        entryKey: "2026-08-20 10:00:00",
        entryValue: "",
        entryAux: "",
        cnt: 4,
        lastSeen: "2026-08-20 10:30:00.000000000",
        entryRank: 0,
      },
      {
        entryKind: "resource",
        entryKey: "svc-1",
        entryValue: "",
        entryAux: "Host",
        cnt: 21,
        lastSeen: "2026-08-20 22:00:00.000000000",
        entryRank: 1,
      },
      // A row of no panel the page draws is not read.
      { entryKind: "something-else", entryKey: "x", cnt: 1, entryRank: 1 },
    ]);

    const occurrences: ErrorPatternOccurrences =
      await LogAggregationService.getErrorPatternOccurrences(detailRequest());

    expect(occurrences).toEqual({
      timeline: [
        { time: "2026-08-20 10:00:00", count: 4 },
        { time: "2026-08-20 11:00:00", count: 1 },
      ],
      attributes: [
        { key: "host.name", value: "web-3", count: 30 },
        { key: "host.name", value: "web-4", count: 12 },
      ],
      resources: [
        {
          resourceId: "svc-1",
          resourceType: "Host",
          count: 21,
          lastSeenAt: "2026-08-20 22:00:00.000000000",
        },
      ],
      traces: [
        {
          traceId: "abc",
          count: 3,
          lastSeenAt: "2026-08-20 22:00:00.000000000",
          resourceId: "svc-1",
        },
      ],
    });
  });

  test("no rows is four empty panels", async () => {
    stubAndCapture([]);

    expect(
      await LogAggregationService.getErrorPatternOccurrences(detailRequest()),
    ).toEqual({ timeline: [], attributes: [], resources: [], traces: [] });
  });
});

describe("getErrorPatternDetail", () => {
  function spyOnReads(): {
    occurrences: SpyInstance<
      typeof LogAggregationService.getErrorPatternOccurrences
    >;
    coOccurrences: SpyInstance<
      typeof LogAggregationService.getErrorPatternCoOccurrences
    >;
    samples: SpyInstance<typeof LogAggregationService.getErrorPatternSamples>;
  } {
    return {
      occurrences: jest
        .spyOn(LogAggregationService, "getErrorPatternOccurrences")
        .mockResolvedValue({
          timeline: [{ time: "2026-08-20 10:00:00", count: 4 }],
          attributes: [{ key: "host.name", value: "web-3", count: 4 }],
          resources: [
            {
              resourceId: "svc-1",
              resourceType: "Service",
              count: 4,
              lastSeenAt: "2026-08-20 10:10:00",
            },
          ],
          traces: [],
        }),
      coOccurrences: jest
        .spyOn(LogAggregationService, "getErrorPatternCoOccurrences")
        .mockResolvedValue([
          { pattern: "upstream timed out", count: 7, sampleBody: "upstream" },
        ]),
      samples: jest
        .spyOn(LogAggregationService, "getErrorPatternSamples")
        .mockResolvedValue([]),
    };
  }

  test("makes three reads, at once, of one request", async () => {
    const reads: ReturnType<typeof spyOnReads> = spyOnReads();
    const request: any = detailRequest();

    const detail: ErrorPatternDetail =
      await LogAggregationService.getErrorPatternDetail(request);

    for (const spy of [reads.occurrences, reads.coOccurrences, reads.samples]) {
      expect(spy).toHaveBeenCalledTimes(1);
      expect(spy.mock.calls[0]![0]).toBe(request);
    }

    expect(detail).toEqual({
      timeline: [{ time: "2026-08-20 10:00:00", count: 4 }],
      attributes: [{ key: "host.name", value: "web-3", count: 4 }],
      resources: [
        {
          resourceId: "svc-1",
          resourceType: "Service",
          count: 4,
          lastSeenAt: "2026-08-20 10:10:00",
        },
      ],
      traces: [],
      coOccurringPatterns: [
        { pattern: "upstream timed out", count: 7, sampleBody: "upstream" },
      ],
      samples: [],
      failedReads: [],
    });
  });

  test("the occurrences read failing empties its four panels and no other", async () => {
    const reads: ReturnType<typeof spyOnReads> = spyOnReads();
    reads.occurrences.mockRejectedValue(new Error("timed out"));

    const detail: ErrorPatternDetail =
      await LogAggregationService.getErrorPatternDetail(detailRequest());

    expect(detail.timeline).toEqual([]);
    expect(detail.attributes).toEqual([]);
    expect(detail.resources).toEqual([]);
    expect(detail.traces).toEqual([]);
    expect(detail.coOccurringPatterns).toHaveLength(1);
    expect(detail.failedReads).toEqual(["occurrences"]);
  });

  test("the co-occurrence read failing empties its panel and no other", async () => {
    const reads: ReturnType<typeof spyOnReads> = spyOnReads();
    reads.coOccurrences.mockRejectedValue(new Error("timed out"));

    const detail: ErrorPatternDetail =
      await LogAggregationService.getErrorPatternDetail(detailRequest());

    expect(detail.coOccurringPatterns).toEqual([]);
    expect(detail.timeline).toHaveLength(1);
    expect(detail.failedReads).toEqual(["coOccurringPatterns"]);
  });

  test("every read failing still answers, every panel empty, each read named", async () => {
    const reads: ReturnType<typeof spyOnReads> = spyOnReads();
    for (const spy of [reads.occurrences, reads.coOccurrences, reads.samples]) {
      (spy as any).mockRejectedValue(new Error("clickhouse is down"));
    }

    const detail: ErrorPatternDetail =
      await LogAggregationService.getErrorPatternDetail(detailRequest());

    expect(detail).toEqual({
      timeline: [],
      attributes: [],
      resources: [],
      traces: [],
      coOccurringPatterns: [],
      samples: [],
      failedReads: expect.arrayContaining([
        "occurrences",
        "coOccurringPatterns",
        "samples",
      ]),
    });
    expect(detail.failedReads).toHaveLength(3);
  });

  test("against the database: three statements, one each", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternDetail(detailRequest());

    expect(captured.length).toBe(3);
    expect(
      captured.filter((statement: Statement): boolean => {
        return statement.query.includes("ARRAY JOIN entries AS entry");
      }),
    ).toHaveLength(1);
    expect(
      captured.filter((statement: Statement): boolean => {
        return statement.query.includes("GLOBAL IN (");
      }),
    ).toHaveLength(1);
    expect(
      captured.filter((statement: Statement): boolean => {
        return statement.query.includes("ORDER BY time DESC");
      }),
    ).toHaveLength(1);
  });
});

describe("getErrorPatternCoOccurrences", () => {
  test("restricts to the buckets the investigated pattern landed in, and excludes itself", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternCoOccurrences(detailRequest());

    const query: string = captured[0]!.query;

    // The self-exclusion...
    expect(query).toMatch(/!= \{p\d+:String\}/);
    // ...the same empty-pattern guard the top list carries...
    expect(query).toContain("GROUP BY pattern HAVING pattern != ''");
    // ...and the temporal join onto the investigated pattern's own buckets.
    /*
     * GLOBAL IN, not plain IN. LogItemV3 is a Distributed table, and a
     * subquery on the same Distributed table inside its own WHERE is
     * rejected by multi-shard ClickHouse (Code 288,
     * distributed_product_mode = 'deny'). Because the endpoint wraps each
     * correlation read in a degrade-to-empty catch, plain IN fails SILENTLY
     * — the panel just says "nothing else was failing" forever.
     */
    expect(query).toContain(
      "GLOBAL IN (SELECT DISTINCT toStartOfInterval(time,",
    );
    expect(query).toContain("GROUP BY pattern");
  });

  test("asks for the pattern's words only where it finds the pattern's buckets", async () => {
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternCoOccurrences(detailRequest());

    const query: string = captured[0]!.query;
    const subquery: number = query.indexOf("GLOBAL IN (");

    /*
     * The outer read counts every OTHER pattern in those buckets, which
     * holds none of this one's words: asked for them there, it would count
     * nothing.
     */
    expect(
      (query.match(/position\(assumeNotNull\(body\), /g) || []).length,
    ).toBe(2);
    expect(query.indexOf("position(assumeNotNull(body), ")).toBeGreaterThan(
      subquery,
    );
  });

  test("the inner bucket subquery is scoped identically to the outer read", async () => {
    const serviceId: ObjectID = ObjectID.generate();
    const captured: Array<Statement> = stubAndCapture([]);

    await LogAggregationService.getErrorPatternCoOccurrences(
      detailRequest({ serviceIds: [serviceId] }),
    );

    const query: string = captured[0]!.query;

    /*
     * Two WHERE clauses (outer + subquery), two retention filters, two
     * severity predicates, two service predicates. A subquery that skipped
     * any of them would collect buckets from logs the outer query cannot
     * see, and every "co-occurring" error would be correlated against the
     * wrong timeline.
     */
    expect((query.match(/ WHERE projectId = /g) || []).length).toBe(2);
    expect((query.match(/AND retentionDate >= now\(\)/g) || []).length).toBe(2);
    expect((query.match(/AND severityText IN \(/g) || []).length).toBe(2);
    expect((query.match(/AND primaryEntityId IN \(/g) || []).length).toBe(2);
  });

  test("maps rows and drops empty patterns", async () => {
    stubAndCapture([
      { pattern: "upstream timed out", cnt: 7, sampleBody: "upstream timed" },
      { pattern: "", cnt: 3 },
    ]);

    const rows: Array<ErrorPatternCoOccurrence> =
      await LogAggregationService.getErrorPatternCoOccurrences(detailRequest());

    expect(rows).toEqual([
      { pattern: "upstream timed out", count: 7, sampleBody: "upstream timed" },
    ]);
  });
});

describe("getErrorPatternSamples", () => {
  test("returns the newest raw lines with their correlation ids", async () => {
    // Each column comes back under a name of its own, never its own (#12543).
    const captured: Array<Statement> = stubAndCapture([
      {
        _id: "log-1",
        time: "2026-08-20 22:00:00.000000000",
        sampleBody: "connection refused to 10.0.0.4:5432",
        sampleSeverity: "Error",
        resourceId: "svc-1",
        sampleTraceId: "abc",
        sampleSpanId: "def",
      },
    ]);

    const rows: Array<ErrorPatternSample> =
      await LogAggregationService.getErrorPatternSamples(detailRequest());

    expect(captured[0]!.query).toContain("ORDER BY time DESC");
    expect(rows).toEqual([
      {
        logId: "log-1",
        time: "2026-08-20 22:00:00.000000000",
        body: "connection refused to 10.0.0.4:5432",
        severityText: "Error",
        resourceId: "svc-1",
        traceId: "abc",
        spanId: "def",
      },
    ]);
  });

  test("a row missing every optional field maps to empty strings, not undefined", async () => {
    stubAndCapture([{}]);

    const rows: Array<ErrorPatternSample> =
      await LogAggregationService.getErrorPatternSamples(detailRequest());

    expect(rows).toEqual([
      {
        logId: "",
        time: "",
        body: "",
        severityText: "",
        resourceId: "",
        traceId: "",
        spanId: "",
      },
    ]);
  });
});
