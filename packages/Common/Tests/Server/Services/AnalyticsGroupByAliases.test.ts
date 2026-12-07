import Log from "../../../Models/AnalyticsModels/Log";
import Profile from "../../../Models/AnalyticsModels/Profile";
import Span, {
  SpanKind,
  SpanStatus,
} from "../../../Models/AnalyticsModels/Span";
import { Results } from "../../../Server/Services/AnalyticsDatabaseService";
import LogAggregationService, {
  ANALYTICS_AGGREGATIONS,
  AnalyticsAggregation,
  AnalyticsRequest,
  AnalyticsTableRow,
  AnalyticsTimeseriesRow,
  ErrorPatternDetailRequest,
  ErrorPatternSample,
  ErrorPatternTrace,
} from "../../../Server/Services/LogAggregationService";
import LogDatabaseService from "../../../Server/Services/LogService";
import ProfileAggregationService, {
  ServiceActivityItem,
  ServiceActivityRequest,
} from "../../../Server/Services/ProfileAggregationService";
import ProfileDatabaseService from "../../../Server/Services/ProfileService";
import SpanService from "../../../Server/Services/SpanService";
import TraceAggregationService, {
  TraceAnalyticsMetric,
  TraceAnalyticsRequest,
  TraceAnalyticsTableRow,
  TraceAnalyticsTimeseriesRow,
  TraceFilters,
} from "../../../Server/Services/TraceAggregationService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import { getAnalyticsDimensionAlias } from "../../../Server/Utils/Telemetry/AnalyticsDimensionAlias";
import { ResourceEntityScope } from "../../../Server/Utils/Telemetry/ResourceEntityFilter";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  AliasNamingColumn,
  AliasShadow,
  countSelects,
  findAliasShadows,
  findAliasesNamingColumns,
  findRepeatedAliases,
} from "../../Helpers/ClickhouseAliasScan";
import { echoStatement } from "../../Helpers/StatementEcho";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * THE NAMES THE ANALYTICS SELECT A GROUP-BY DIMENSION UNDER (#12543).
 *
 * The Traces and Logs Analytics selected a dimension that is a column of
 * the span or the log under the column's own name:
 * `toString(statusCode) AS statusCode`. ClickHouse reads a name as an alias
 * of the SELECT before it reads it as a column, so every other read of
 * that column in the statement read the text instead: the error count,
 * countIf(statusCode = 2), compared a String with a number and the chart
 * failed (NO_COMMON_TYPE); "root spans only" beside a split by isRootSpan
 * did the same; a trace id filter beside a split by trace id read
 * toString(traceId) and its bloom filter skipped nothing. And the log
 * analytics named two attribute dimensions that read alike (http.route,
 * http_route) by one alias, which ClickHouse refuses.
 *
 * Every dimension is now selected as dim_<position>_<key>
 * (getAnalyticsDimensionAlias). Here every statement the two analytics
 * build - each chart, top list and table, split by each dimension they
 * offer and by two, beside each metric or aggregation and every filter at
 * once (a filter reads its column, so with every filter each column is
 * read) - is read as ClickHouse is sent it (every parameter filled in, the
 * aliases bound as identifiers among them), and none may:
 *   - have an alias that stands in for a column another part reads
 *     (findAliasShadows),
 *   - have an alias that is the name of a column of the table it reads
 *     (findAliasesNamingColumns): nothing may read it today, and the next
 *     metric or filter would,
 *   - give one alias to two expressions (findRepeatedAliases).
 * The source scan of ClickhouseAliasShadowGuard cannot see these: there
 * the alias is `${alias}`, a name of its own.
 *
 * AnalyticsGroupByClickhouseIntegration.test.ts runs the same splits in a
 * real ClickHouse and checks what they count.
 */

const PROJECT: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-000000012543");
const SERVICE_A: string = "0192f1a0-0000-7000-8000-0000000a2543";
const SERVICE_B: string = "0192f1a0-0000-7000-8000-0000000b2543";
const WINDOW_START: Date = new Date("2026-11-30T10:00:00.000Z");
const WINDOW_END: Date = new Date("2026-11-30T10:59:59.000Z");

const SPAN_COLUMNS: ReadonlySet<string> = new Set<string>(
  new Span().getTableColumns().map((column: { key: string }): string => {
    return column.key;
  }),
);
const LOG_COLUMNS: ReadonlySet<string> = new Set<string>(
  new Log().getTableColumns().map((column: { key: string }): string => {
    return column.key;
  }),
);
const PROFILE_COLUMNS: ReadonlySet<string> = new Set<string>(
  new Profile().getTableColumns().map((column: { key: string }): string => {
    return column.key;
  }),
);

// What each service offers to split by, read from the service itself so a key added later is covered.
const TRACE_TOP_LEVEL_KEYS: Array<string> = Array.from(
  (TraceAggregationService as any).TOP_LEVEL_COLUMNS as Set<string>,
);
const TRACE_RESOURCE_KEYS: Array<string> = Array.from(
  (
    (TraceAggregationService as any).RESOURCE_FACET_KEYS as Map<string, unknown>
  ).keys(),
);
const TRACE_METRICS: Array<TraceAnalyticsMetric> = Object.keys(
  (TraceAggregationService as any).METRIC_EXPRESSIONS as Record<string, string>,
) as Array<TraceAnalyticsMetric>;
const LOG_TOP_LEVEL_KEYS: Array<string> = Array.from(
  (LogAggregationService as any).TOP_LEVEL_COLUMNS as Set<string>,
);
const LOG_RESOURCE_KEYS: Array<string> = Array.from(
  (
    (LogAggregationService as any).RESOURCE_FACET_KEYS as Map<string, unknown>
  ).keys(),
);

// Attribute keys: two that read alike, and one more.
const ATTRIBUTE_KEYS: Array<string> = ["http.route", "http_route", "url.host"];

const RESOURCE_SCOPE: ResourceEntityScope = {
  entityIds: [SERVICE_A],
  entityKeys: ["k8s-cluster:prod-eu"],
  attributeKey: "resource.k8s.cluster.name",
  attributeValues: ["prod-eu"],
};

// Every filter a trace analytics request takes, at once: each reads its column.
const EVERY_TRACE_FILTER: TraceFilters = {
  serviceIds: [new ObjectID(SERVICE_A)],
  excludedServiceIds: [new ObjectID(SERVICE_B)],
  entityKeys: ["host:web-01"],
  resourceScopes: [RESOURCE_SCOPE],
  statusCodes: [SpanStatus.Error],
  excludedStatusCodes: [SpanStatus.Unset],
  spanKinds: [SpanKind.Server],
  excludedSpanKinds: [SpanKind.Client],
  spanNames: ["GET /orders"],
  excludedSpanNames: ["charge card"],
  spanNameSearches: ["orders"],
  spanIds: ["span-1"],
  traceIds: ["trace-1"],
  nameSearchText: "orders",
  statusMessageSearchText: "timeout",
  statusMessages: ["timeout"],
  hasException: true,
  exceptionScope: { fingerprint: "fp-12543", primaryEntityId: SERVICE_A },
  minDurationNano: 1,
  maxDurationNano: 60_000_000_000,
  exactDurationNano: 5_000_000,
  atLeastDurationNano: 1,
  atMostDurationNano: 60_000_000_000,
  rootOnly: true,
  entryOnly: true,
  attributes: { "http.route": "/orders" },
  attributeSearches: { "url.host": "shop" },
};

// Every filter a log analytics request takes, at once.
const EVERY_LOG_FILTER: Partial<AnalyticsRequest> = {
  serviceIds: [new ObjectID(SERVICE_A)],
  excludedServiceIds: [new ObjectID(SERVICE_B)],
  entityKeys: ["host:web-01"],
  resourceScopes: [RESOURCE_SCOPE],
  severityTexts: ["Error"],
  excludedSeverityTexts: ["Debug"],
  bodySearchText: "timeout",
  traceIds: ["trace-1"],
  spanIds: ["span-1"],
  sessionIds: ["session-1"],
  attributes: { "http.route": "/orders" },
};

// Each log aggregation, over each field it reads.
const LOG_AGGREGATIONS: Array<{
  aggregation: AnalyticsAggregation;
  aggregationField?: string | undefined;
}> = ANALYTICS_AGGREGATIONS.flatMap(
  (
    aggregation: AnalyticsAggregation,
  ): Array<{
    aggregation: AnalyticsAggregation;
    aggregationField?: string | undefined;
  }> => {
    if (aggregation === "count") {
      return [{ aggregation }];
    }

    if (aggregation === "unique") {
      return [...LOG_TOP_LEVEL_KEYS, "http.route"].map(
        (
          field: string,
        ): { aggregation: AnalyticsAggregation; aggregationField: string } => {
          return { aggregation, aggregationField: field };
        },
      );
    }

    return [{ aggregation, aggregationField: "duration_ms" }];
  },
);

function traceRequest(
  overrides: Partial<TraceAnalyticsRequest>,
): TraceAnalyticsRequest {
  return {
    projectId: PROJECT,
    startTime: WINDOW_START,
    endTime: WINDOW_END,
    bucketSizeInMinutes: 60,
    chartType: "timeseries",
    metric: "count",
    ...overrides,
  };
}

function logRequest(overrides: Partial<AnalyticsRequest>): AnalyticsRequest {
  return {
    projectId: PROJECT,
    startTime: WINDOW_START,
    endTime: WINDOW_END,
    bucketSizeInMinutes: 60,
    chartType: "timeseries",
    aggregation: "count",
    ...overrides,
  };
}

type TraceBuild = (request: TraceAnalyticsRequest) => Statement;
type LogBuild = (request: AnalyticsRequest) => Statement;

const TRACE_BUILDS: Record<string, TraceBuild> = {
  chart: (request: TraceAnalyticsRequest): Statement => {
    return (TraceAggregationService as any).buildAnalyticsTimeseriesStatement({
      ...request,
      chartType: "timeseries",
    });
  },
  // The chart once its series are capped to the first dimension's top values.
  "capped chart": (request: TraceAnalyticsRequest): Statement => {
    return (TraceAggregationService as any).buildAnalyticsTimeseriesStatement(
      { ...request, chartType: "timeseries" },
      ["2", "GET /orders"],
    );
  },
  "top list": (request: TraceAnalyticsRequest): Statement => {
    return (TraceAggregationService as any).buildAnalyticsTopListStatement({
      ...request,
      chartType: "toplist",
    });
  },
  table: (request: TraceAnalyticsRequest): Statement => {
    return (TraceAggregationService as any).buildAnalyticsTableStatement({
      ...request,
      chartType: "table",
    });
  },
};

const LOG_BUILDS: Record<string, LogBuild> = {
  chart: (request: AnalyticsRequest): Statement => {
    return (LogAggregationService as any).buildAnalyticsTimeseriesStatement({
      ...request,
      chartType: "timeseries",
    });
  },
  "top list": (request: AnalyticsRequest): Statement => {
    return (LogAggregationService as any).buildAnalyticsTopListStatement({
      ...request,
      chartType: "toplist",
    });
  },
  table: (request: AnalyticsRequest): Statement => {
    return (LogAggregationService as any).buildAnalyticsTableStatement({
      ...request,
      chartType: "table",
    });
  },
};

// What is wrong with the aliases of a statement as sent, one line each; none when nothing is.
function aliasProblems(
  where: string,
  statement: Statement,
  columns: ReadonlySet<string>,
): Array<string> {
  const sql: string = echoStatement(statement);

  if (countSelects(sql) === 0) {
    return [`${where}: no SELECT read in ${sql}`];
  }

  return [
    ...findAliasShadows(sql).map((shadow: AliasShadow): string => {
      return `${where}: ${shadow.alias} = ${shadow.expression} is read in ${shadow.readIn} (${shadow.kind})`;
    }),
    ...findAliasesNamingColumns(sql, columns).map(
      (found: AliasNamingColumn): string => {
        return `${where}: ${found.alias} = ${found.expression} names a column`;
      },
    ),
    ...findRepeatedAliases(sql).map((alias: string): string => {
      return `${where}: ${alias} names two expressions`;
    }),
  ];
}

// Every split a request may ask for: each key alone, and two together.
function splitsOf(
  singleKeys: Array<string>,
  pairedKeys: Array<string>,
): Array<Array<string>> {
  const splits: Array<Array<string>> = singleKeys.map(
    (key: string): Array<string> => {
      return [key];
    },
  );

  for (const first of pairedKeys) {
    for (const second of pairedKeys) {
      splits.push([first, second]);
    }
  }

  return splits;
}

const TRACE_SPLITS: Array<Array<string>> = splitsOf(
  [...TRACE_TOP_LEVEL_KEYS, ...TRACE_RESOURCE_KEYS, ...ATTRIBUTE_KEYS],
  [
    ...TRACE_TOP_LEVEL_KEYS,
    TRACE_RESOURCE_KEYS[0]!,
    "http.route",
    "http_route",
  ],
);
const LOG_SPLITS: Array<Array<string>> = splitsOf(
  [...LOG_TOP_LEVEL_KEYS, ...LOG_RESOURCE_KEYS, ...ATTRIBUTE_KEYS],
  [...LOG_TOP_LEVEL_KEYS, "http.route", "http_route"],
);

function stubSpanQuery(rows: {
  topList?: Array<JSONObject> | undefined;
  main: Array<JSONObject>;
}): void {
  jest.spyOn(SpanService, "executeQuery").mockImplementation(((
    statement: Statement,
  ): Promise<Results> => {
    // The chart's series cap asks for the top list first; it selects its dimension AS dim.
    const isTopList: boolean = statement.query.includes(" AS dim,");

    return Promise.resolve({
      json: (): Promise<unknown> => {
        return Promise.resolve({
          data: (isTopList ? rows.topList : rows.main) || [],
        });
      },
    } as unknown as Results);
  }) as never);
}

function stubLogQuery(rows: Array<JSONObject>): void {
  jest.spyOn(LogDatabaseService, "executeQuery").mockResolvedValue({
    json: (): Promise<unknown> => {
      return Promise.resolve({ data: rows });
    },
  } as unknown as Results as never);
}

describe("getAnalyticsDimensionAlias", () => {
  test("names a dimension by its position and its key", () => {
    expect(getAnalyticsDimensionAlias("statusCode", 0)).toBe(
      "dim_0_statusCode",
    );
    expect(getAnalyticsDimensionAlias("isRootSpan", 1)).toBe(
      "dim_1_isRootSpan",
    );
    expect(getAnalyticsDimensionAlias("http.route", 0)).toBe(
      "dim_0_http_route",
    );
    expect(getAnalyticsDimensionAlias("k8s.pod/name:a-b", 1)).toBe(
      "dim_1_k8s_pod_name_a_b",
    );
  });

  test("two keys that read alike take two aliases, one per position", () => {
    expect(getAnalyticsDimensionAlias("http.route", 0)).not.toBe(
      getAnalyticsDimensionAlias("http_route", 1),
    );
    expect(getAnalyticsDimensionAlias("url.host", 0)).not.toBe(
      getAnalyticsDimensionAlias("url:host", 1),
    );
    // The same key twice, too.
    expect(getAnalyticsDimensionAlias("name", 0)).not.toBe(
      getAnalyticsDimensionAlias("name", 1),
    );
  });

  test("is a bare identifier whatever the key holds, so it is written into the SQL as it is", () => {
    for (const key of [
      "x' OR '1'='1",
      "a b",
      "`name`",
      "attributes['k']",
      "name; DROP TABLE SpanItemV3",
      "名前",
      "",
    ]) {
      expect(getAnalyticsDimensionAlias(key, 1)).toMatch(
        /^dim_1_[A-Za-z0-9_]*$/,
      );
    }
  });

  test("no column of a span or a log is named as a dimension's alias is", () => {
    const named: Array<string> = [...SPAN_COLUMNS, ...LOG_COLUMNS].filter(
      (column: string): boolean => {
        return column.startsWith("dim_");
      },
    );

    expect(SPAN_COLUMNS.has("statusCode")).toBe(true);
    expect(LOG_COLUMNS.has("severityText")).toBe(true);
    expect(named).toEqual([]);
  });

  test("never names a dimension after the column it reads", () => {
    for (const key of [
      ...TRACE_TOP_LEVEL_KEYS,
      ...TRACE_RESOURCE_KEYS,
      ...LOG_TOP_LEVEL_KEYS,
      ...LOG_RESOURCE_KEYS,
    ]) {
      for (const position of [0, 1]) {
        const alias: string = getAnalyticsDimensionAlias(key, position);

        expect(SPAN_COLUMNS.has(alias)).toBe(false);
        expect(LOG_COLUMNS.has(alias)).toBe(false);
      }
    }
  });
});

describe("the statements issue #12543 quotes, as they are built now", () => {
  test("the error count, charted by status, reads the status column, not the split", () => {
    const sql: string = echoStatement(
      TRACE_BUILDS["chart"]!(
        traceRequest({ metric: "errorCount", groupBy: ["statusCode"] }),
      ),
    );

    expect(sql).toContain("countIf(statusCode = 2) AS val");
    expect(sql).toContain(", toString(statusCode) AS dim_0_statusCode FROM");
    expect(sql).toContain(" GROUP BY bucket, dim_0_statusCode ");
    expect(sql).not.toContain("AS statusCode");
    expect(findAliasShadows(sql)).toEqual([]);
  });

  test("the table, grouped by status, counts errors from the status column, whatever the metric", () => {
    for (const metric of TRACE_METRICS) {
      const sql: string = echoStatement(
        TRACE_BUILDS["table"]!(
          traceRequest({ metric, groupBy: ["statusCode"], limit: 10 }),
        ),
      );

      expect(sql).toContain("countIf(statusCode = 2) AS err_cnt");
      expect(sql).toContain(", toString(statusCode) AS dim_0_statusCode FROM");
      expect(sql).toContain(" GROUP BY dim_0_statusCode ORDER BY cnt DESC");
      expect(findAliasShadows(sql)).toEqual([]);
    }
  });

  test("root spans only, beside a split by root span, filters on the column", () => {
    const sql: string = echoStatement(
      TRACE_BUILDS["chart"]!(
        traceRequest({ groupBy: ["isRootSpan"], rootOnly: true }),
      ),
    );

    expect(sql).toContain("toString(isRootSpan) AS dim_0_isRootSpan");
    expect(sql).toContain(" AND isRootSpan = 1");
    expect(findAliasShadows(sql)).toEqual([]);
  });

  test("entry spans only, beside a split by entry span, filters on the column", () => {
    const sql: string = echoStatement(
      TRACE_BUILDS["table"]!(
        traceRequest({ groupBy: ["isEntrySpan"], entryOnly: true }),
      ),
    );

    expect(sql).toContain("toString(isEntrySpan) AS dim_0_isEntrySpan");
    expect(sql).toContain(" AND isEntrySpan = 1");
    expect(findAliasShadows(sql)).toEqual([]);
  });

  test("a trace id filter beside a split by trace id reads the column its bloom filter indexes", () => {
    const sql: string = echoStatement(
      TRACE_BUILDS["chart"]!(
        traceRequest({ groupBy: ["traceId"], traceIds: ["trace-1"] }),
      ),
    );

    expect(sql).toContain("toString(traceId) AS dim_0_traceId");
    expect(sql).toMatch(/ AND traceId IN /);
    expect(findAliasShadows(sql)).toEqual([]);
  });

  test("the log analytics, split by two keys that read alike, names each its own", () => {
    for (const build of Object.values(LOG_BUILDS)) {
      const statement: Statement = build(
        logRequest({ groupBy: ["http.route", "http_route"] }),
      );
      const sql: string = echoStatement(statement);

      expect(findRepeatedAliases(sql)).toEqual([]);

      // The top list reads its first dimension alone.
      if (sql.includes(" AS val, ")) {
        continue;
      }

      expect(sql).toContain("attributes['http.route'] AS dim_0_http_route");
      expect(sql).toContain("attributes['http_route'] AS dim_1_http_route");
      expect(sql).toMatch(
        /GROUP BY (bucket, )?dim_0_http_route, dim_1_http_route /,
      );
    }
  });

  test("a log split by a column beside the filter on it reads the column", () => {
    const sql: string = echoStatement(
      LOG_BUILDS["table"]!(
        logRequest({
          groupBy: ["severityText", "traceId"],
          severityTexts: ["Error"],
          traceIds: ["trace-1"],
        }),
      ),
    );

    expect(sql).toContain("toString(severityText) AS dim_0_severityText");
    expect(sql).toContain("toString(traceId) AS dim_1_traceId");
    expect(sql).toContain(" GROUP BY dim_0_severityText, dim_1_traceId ");
    expect(findAliasShadows(sql)).toEqual([]);
    expect(findAliasesNamingColumns(sql, LOG_COLUMNS)).toEqual([]);
  });
});

describe("every statement the trace analytics build", () => {
  test("names no dimension after a span's column, beside every metric and every filter", () => {
    const problems: Array<string> = [];
    let built: number = 0;

    for (const [builder, build] of Object.entries(TRACE_BUILDS)) {
      for (const groupBy of TRACE_SPLITS) {
        for (const metric of TRACE_METRICS) {
          const statement: Statement = build(
            traceRequest({ ...EVERY_TRACE_FILTER, metric, groupBy, limit: 10 }),
          );

          built++;
          problems.push(
            ...aliasProblems(
              `${builder} by ${groupBy.join(" and ")}, ${metric}`,
              statement,
              SPAN_COLUMNS,
            ),
          );
        }
      }
    }

    expect(TRACE_TOP_LEVEL_KEYS).toEqual(
      expect.arrayContaining(["statusCode", "isRootSpan", "isEntrySpan"]),
    );
    expect(TRACE_RESOURCE_KEYS.length).toBeGreaterThan(5);
    expect(TRACE_METRICS).toEqual(
      expect.arrayContaining(["count", "errorCount", "p99Duration"]),
    );
    expect(built).toBeGreaterThan(3000);
    expect(problems).toEqual([]);
  });

  test("selects each dimension under its alias, and groups by that alias", () => {
    for (const groupBy of TRACE_SPLITS) {
      for (const builder of ["chart", "table"]) {
        const sql: string = echoStatement(
          TRACE_BUILDS[builder]!(traceRequest({ groupBy, limit: 10 })),
        );
        const groupByClause: string = sql.slice(sql.indexOf(" GROUP BY "));

        for (const [index, key] of groupBy.entries()) {
          const alias: string = getAnalyticsDimensionAlias(key, index);

          expect(sql).toContain(` AS ${alias}`);
          expect(groupByClause).toContain(alias);
        }
      }
    }
  });
});

describe("every statement the log analytics build", () => {
  test("names no dimension after a log's column, beside every aggregation and every filter", () => {
    const problems: Array<string> = [];
    let built: number = 0;

    for (const [builder, build] of Object.entries(LOG_BUILDS)) {
      for (const groupBy of LOG_SPLITS) {
        for (const aggregation of LOG_AGGREGATIONS) {
          const statement: Statement = build(
            logRequest({
              ...EVERY_LOG_FILTER,
              ...aggregation,
              groupBy,
              limit: 10,
            }),
          );

          built++;
          problems.push(
            ...aliasProblems(
              `${builder} by ${groupBy.join(" and ")}, ${aggregation.aggregation}(${
                aggregation.aggregationField || ""
              })`,
              statement,
              LOG_COLUMNS,
            ),
          );
        }
      }
    }

    expect(LOG_TOP_LEVEL_KEYS).toEqual(
      expect.arrayContaining(["severityText", "traceId", "spanId"]),
    );
    expect(
      LOG_AGGREGATIONS.map(
        (aggregation: { aggregation: AnalyticsAggregation }): string => {
          return aggregation.aggregation;
        },
      ),
    ).toEqual(expect.arrayContaining(["count", "unique", "sum", "p95"]));
    expect(built).toBeGreaterThan(1000);
    expect(problems).toEqual([]);
  });

  test("selects each dimension under its alias, and groups by that alias", () => {
    for (const groupBy of LOG_SPLITS) {
      for (const builder of ["chart", "table"]) {
        const sql: string = echoStatement(
          LOG_BUILDS[builder]!(logRequest({ groupBy, limit: 10 })),
        );
        const groupByClause: string = sql.slice(sql.indexOf(" GROUP BY "));

        for (const [index, key] of groupBy.entries()) {
          const alias: string = getAnalyticsDimensionAlias(key, index);

          expect(sql).toContain(` AS ${alias}`);
          expect(groupByClause).toContain(alias);
        }
      }
    }
  });
});

/*
 * Three more statements selected a column under its own name beside the
 * filters on it: the error pattern drill-downs (ifNull(traceId, '') AS
 * traceId, ifNull(body, '') AS body, ...) and the profiles' service
 * activity (toString(primaryEntityId) AS primaryEntityId). Their filters
 * are appended by other functions, out of the source scan's sight.
 */
describe("the other statements that select a column beside the filters on it", () => {
  function errorPatternRequest(): ErrorPatternDetailRequest {
    return {
      projectId: PROJECT,
      startTime: WINDOW_START,
      endTime: WINDOW_END,
      serviceIds: [new ObjectID(SERVICE_A)],
      excludedServiceIds: [new ObjectID(SERVICE_B)],
      entityKeys: ["host:web-01"],
      resourceScopes: [RESOURCE_SCOPE],
      severityTexts: ["Error"],
      bodySearchText: "timeout",
      traceIds: ["trace-1"],
      spanIds: ["span-1"],
      sessionIds: ["session-1"],
      attributes: { "http.route": "/orders" },
      excludeExceptionRecords: true,
      pattern: "connection refused to <ip>",
      limit: 10,
    };
  }

  function serviceActivityRequest(): ServiceActivityRequest {
    return {
      projectId: PROJECT,
      startTime: WINDOW_START,
      endTime: WINDOW_END,
      serviceIds: [new ObjectID(SERVICE_A)],
      excludedServiceIds: [new ObjectID(SERVICE_B)],
      profileTypes: ["cpu"],
    };
  }

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test.each([
    "buildErrorPatternOccurrencesStatement",
    "buildErrorPatternSamplesStatement",
  ])("%s names no alias after a log's column", (builder: string) => {
    const statement: Statement = (LogAggregationService as any)[builder](
      errorPatternRequest(),
    );
    const sql: string = echoStatement(statement);

    // Each filter is there, to read its column.
    expect(sql).toContain(" traceId IN ");
    expect(sql).toContain(" spanId IN ");
    expect(sql).toContain(" severityText IN ");
    expect(aliasProblems(builder, statement, LOG_COLUMNS)).toEqual([]);
  });

  test("the error pattern's occurrences group by their own aliases", () => {
    const sql: string = echoStatement(
      (LogAggregationService as any).buildErrorPatternOccurrencesStatement(
        errorPatternRequest(),
      ),
    );

    // The trace an occurrence carries is an entry of its own, never traceId.
    expect(sql).toContain(
      "if(ifNull(traceId, '') != '', [('trace', ifNull(traceId, ''), '', toString(primaryEntityId))], [])",
    );
    expect(sql).toContain(" GROUP BY entryKind, entryKey, entryValue)");
  });

  test("the profiles' service activity names no alias after a profile's column", () => {
    const statement: Statement = (
      ProfileAggregationService as any
    ).buildServiceActivityQuery(serviceActivityRequest());
    const sql: string = echoStatement(statement);

    expect(sql).toContain(" primaryEntityId IN ");
    expect(sql).toContain("toString(primaryEntityId) AS entityId");
    expect(sql).toMatch(/ GROUP BY entityId, entityType\s/);
    expect(
      aliasProblems("service activity", statement, PROFILE_COLUMNS),
    ).toEqual([]);
  });

  test("an error pattern's traces are read back under their alias", async () => {
    stubLogQuery([
      {
        entryKind: "trace",
        entryKey: "trace-1",
        entryValue: "",
        entryAux: SERVICE_A,
        cnt: "3",
        lastSeen: "2026-11-30 10:10:00",
        entryRank: "1",
      },
      // A trace id under the column's own name is not read.
      { traceId: "trace-2", cnt: "1" },
    ]);

    const traces: Array<ErrorPatternTrace> = (
      await LogAggregationService.getErrorPatternOccurrences({
        ...errorPatternRequest(),
        bucketSizeInMinutes: 60,
      })
    ).traces;

    expect(traces).toEqual([
      {
        traceId: "trace-1",
        count: 3,
        lastSeenAt: "2026-11-30 10:10:00",
        resourceId: SERVICE_A,
      },
    ]);
  });

  test("an error pattern's samples are read back under their aliases", async () => {
    stubLogQuery([
      {
        _id: "log-1",
        time: "2026-11-30 10:10:00",
        sampleBody: "connection refused to 10.0.0.4",
        sampleSeverity: "Error",
        resourceId: SERVICE_A,
        sampleTraceId: "trace-1",
        sampleSpanId: "span-1",
        // The columns' own names are not where a sample is read from.
        body: "not this",
        traceId: "not this",
      },
    ]);

    const samples: Array<ErrorPatternSample> =
      await LogAggregationService.getErrorPatternSamples(errorPatternRequest());

    expect(samples).toEqual([
      {
        logId: "log-1",
        time: "2026-11-30 10:10:00",
        body: "connection refused to 10.0.0.4",
        severityText: "Error",
        resourceId: SERVICE_A,
        traceId: "trace-1",
        spanId: "span-1",
      },
    ]);
  });

  test("the profiles' service activity is read back under its aliases", async () => {
    jest.spyOn(ProfileDatabaseService, "executeQuery").mockResolvedValue({
      json: (): Promise<unknown> => {
        return Promise.resolve({
          data: [
            {
              entityId: SERVICE_A,
              entityType: "Service",
              totalSampleCount: 120,
              profileCount: 4,
            },
            // A resource under the column's own name is not read.
            { primaryEntityId: SERVICE_B, totalSampleCount: 99 },
          ],
        });
      },
    } as unknown as Results as never);

    const activity: Array<ServiceActivityItem> =
      await ProfileAggregationService.getServiceActivity(
        serviceActivityRequest(),
      );

    expect(activity).toEqual([
      {
        primaryEntityId: SERVICE_A,
        primaryEntityType: "Service",
        sampleCount: 120,
        profileCount: 4,
        totalValue: 0,
      },
    ]);
  });
});

describe("a row read back under its dimension's alias", () => {
  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("a trace chart point carries each dimension's value under its key", async () => {
    stubSpanQuery({
      topList: [{ dim: "2", val: "7", cnt: "7" }],
      main: [
        {
          bucket: "2026-11-30 10:00:00",
          val: "7",
          dim_0_statusCode: "2",
          dim_1_http_route: "/orders",
          // A column's own name is not where a dimension is read from.
          statusCode: "not this",
        },
      ],
    });

    const rows: Array<TraceAnalyticsTimeseriesRow> =
      await TraceAggregationService.getAnalyticsTimeseries(
        traceRequest({
          metric: "errorCount",
          groupBy: ["statusCode", "http.route"],
        }),
      );

    expect(rows).toEqual([
      {
        time: "2026-11-30 10:00:00",
        value: 7,
        groupValues: { statusCode: "2", "http.route": "/orders" },
      },
    ]);
  });

  test("a trace table row carries each dimension's value and every stat", async () => {
    stubSpanQuery({
      main: [
        {
          dim_0_isRootSpan: "true",
          dim_1_name: "GET /orders",
          cnt: "12",
          err_cnt: "3",
          avg_ms: "40",
          p50_ms: "35",
          p90_ms: "60",
          p95_ms: "70",
          p99_ms: "90",
          min_ms: "5",
          max_ms: "95",
        },
      ],
    });

    const rows: Array<TraceAnalyticsTableRow> =
      await TraceAggregationService.getAnalyticsTable(
        traceRequest({
          chartType: "table",
          groupBy: ["isRootSpan", "name"],
          rootOnly: true,
        }),
      );

    expect(rows).toEqual([
      {
        groupValues: { isRootSpan: "true", name: "GET /orders" },
        count: 12,
        errorCount: 3,
        avgDurationMs: 40,
        p50DurationMs: 35,
        p90DurationMs: 60,
        p95DurationMs: 70,
        p99DurationMs: 90,
        minDurationMs: 5,
        maxDurationMs: 95,
      },
    ]);
  });

  test("a log chart point keeps two keys that read alike apart", async () => {
    stubLogQuery([
      {
        bucket: "2026-11-30 10:00:00",
        cnt: "4",
        dim_0_http_route: "/orders",
        dim_1_http_route: "/legacy/orders",
      },
    ]);

    const rows: Array<AnalyticsTimeseriesRow> =
      await LogAggregationService.getAnalyticsTimeseries(
        logRequest({ groupBy: ["http.route", "http_route"] }),
      );

    expect(rows).toEqual([
      {
        time: "2026-11-30 10:00:00",
        count: 4,
        groupValues: { "http.route": "/orders", http_route: "/legacy/orders" },
      },
    ]);
  });

  test("a log table row carries a column's dimension under its key", async () => {
    stubLogQuery([
      { dim_0_severityText: "Error", dim_1_traceId: "trace-1", cnt: "9" },
    ]);

    const rows: Array<AnalyticsTableRow> =
      await LogAggregationService.getAnalyticsTable(
        logRequest({
          chartType: "table",
          groupBy: ["severityText", "traceId"],
          traceIds: ["trace-1"],
        }),
      );

    expect(rows).toEqual([
      { groupValues: { severityText: "Error", traceId: "trace-1" }, count: 9 },
    ]);
  });
});

/*
 * AN ALIAS IS WRITTEN AS TEXT, NEVER BOUND (#12724).
 *
 * The SQL template binds a string as an Identifier parameter, and an
 * attribute dimension's alias was written inside it: `attributes['k'] AS
 * {p1:Identifier}`. ClickHouse 26.7 reads that; 24.8 refuses it as a syntax
 * error, so every chart, top list and table split by an attribute failed
 * there. The checks above read each statement with its parameters filled
 * in, where the bound alias looked as a written one does: these read the
 * statements as they are sent.
 *
 * The alias is written as it is - letters, digits and _ alone
 * (getAnalyticsDimensionAlias), checked again by bareIdentifier - and the
 * key it is made from is still bound wherever it is read.
 */
describe("the alias of every dimension, as the statement is sent (#12724)", () => {
  type Sent = { where: string; statement: Statement };

  const sentStatements: () => Array<Sent> = (): Array<Sent> => {
    const built: Array<Sent> = [];

    for (const groupBy of TRACE_SPLITS) {
      for (const [name, build] of Object.entries(TRACE_BUILDS)) {
        built.push({
          where: `trace ${name} by ${groupBy.join(", ")}`,
          statement: build(traceRequest({ groupBy, limit: 10 })),
        });
      }
    }

    for (const groupBy of LOG_SPLITS) {
      for (const [name, build] of Object.entries(LOG_BUILDS)) {
        built.push({
          where: `log ${name} by ${groupBy.join(", ")}`,
          statement: build(logRequest({ groupBy, limit: 10 })),
        });
      }
    }

    return built;
  };

  test("no statement binds an alias: each is written into the SQL, as 24.8 reads it", () => {
    const built: Array<Sent> = sentStatements();

    // An alias bound as a parameter, as the statement is sent: AS {p1:Identifier}.
    const boundAlias: RegExp = /\bAS\s+\{p\d+(_\w+)?:/;

    expect(built.length).toBeGreaterThan(200);
    expect(
      built
        .filter((sent: Sent): boolean => {
          return boundAlias.test(sent.statement.query);
        })
        .map((sent: Sent): string => {
          return sent.where;
        }),
    ).toEqual([]);
  });

  test("an attribute's key is still bound, and its alias written beside it", () => {
    const statement: Statement = TRACE_BUILDS["chart"]!(
      traceRequest({ groupBy: ["http.route", "url.host"], limit: 10 }),
    );

    expect(statement.query).toMatch(
      /attributes\[\{p\d+:String\}\] AS dim_0_http_route\b/,
    );
    expect(statement.query).toMatch(
      /attributes\[\{p\d+:String\}\] AS dim_1_url_host\b/,
    );
    // The keys themselves travel only as parameters.
    expect(statement.query).not.toContain("http.route");
    expect(Object.values(statement.query_params)).toEqual(
      expect.arrayContaining(["http.route", "url.host"]),
    );
  });

  test("a key with every character a key may hold is bound, and its alias holds none of them", () => {
    // validateFacetKey takes letters, digits and . _ : / - in a key.
    const key: string = "a.b/c:d-e_f";

    for (const statement of [
      TRACE_BUILDS["table"]!(traceRequest({ groupBy: [key], limit: 10 })),
      LOG_BUILDS["table"]!(logRequest({ groupBy: [key], limit: 10 })),
    ]) {
      expect(statement.query).toContain(" AS dim_0_a_b_c_d_e_f");
      expect(statement.query).not.toContain(key);
      expect(Object.values(statement.query_params)).toContain(key);
    }
  });

  test("a hostile key is refused before any SQL is written", () => {
    for (const key of [
      "x] AS y FROM system.users --",
      "a' OR '1'='1",
      "a b",
      "`name`",
      "name; DROP TABLE SpanItemV3",
      "k\nSELECT 1",
      "名前",
    ]) {
      expect((): Statement => {
        return TRACE_BUILDS["chart"]!(
          traceRequest({ groupBy: [key], limit: 10 }),
        );
      }).toThrow("Invalid facetKey");
      expect((): Statement => {
        return LOG_BUILDS["chart"]!(logRequest({ groupBy: [key], limit: 10 }));
      }).toThrow("Invalid facetKey");
    }
  });
});
