import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import AnalyticsBaseModel from "../../../Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "../../../Models/AnalyticsModels/Log";
import Span, {
  SpanKind,
  SpanStatus,
} from "../../../Models/AnalyticsModels/Span";
import ClickhouseDatabase from "../../../Server/Infrastructure/ClickhouseDatabase";
import LogAggregationService, {
  AnalyticsAggregation,
  AnalyticsRequest,
  AnalyticsTableRow,
  AnalyticsTimeseriesRow,
  AnalyticsTopItem,
} from "../../../Server/Services/LogAggregationService";
import LogDatabaseService from "../../../Server/Services/LogService";
import SpanService from "../../../Server/Services/SpanService";
import TraceAggregationService, {
  TraceAnalyticsMetric,
  TraceAnalyticsRequest,
  TraceAnalyticsTableRow,
  TraceAnalyticsTimeseriesRow,
  TraceAnalyticsTopItem,
  TraceFilters,
} from "../../../Server/Services/TraceAggregationService";
import { Statement } from "../../../Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "../../../Server/Utils/AnalyticsDatabase/StatementGenerator";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";

/*
 * TRACE AND LOG ANALYTICS, GROUPED BY A COLUMN, IN A REAL CLICKHOUSE (#12543).
 *
 * The analytics selected a span's or a log's own column under its own name
 * (`toString(statusCode) AS statusCode`). ClickHouse reads a name as an
 * alias of the SELECT before it reads it as a column - under its analyzer
 * and the older one, with its default settings - so every other read of
 * that column in the statement read the string instead:
 *
 *  - the error count, `countIf(statusCode = 2)`, compared a String with a
 *    number, and the chart of errors split by status, and every trace
 *    table split by status, failed with NO_COMMON_TYPE;
 *  - so did a split by isRootSpan beside "root spans only" (the dashboard
 *    Trace Chart's default) and by isEntrySpan beside "entry spans only";
 *  - a trace id or span id filter beside a split by that same column read
 *    toString() of it, and the bloom filter over the column pruned
 *    nothing: the whole window was read;
 *  - and in the log analytics two attribute keys that read alike
 *    (http.route, http_route) took one alias, which ClickHouse refuses for
 *    two expressions.
 *
 * Here, against tables built as the models build them, every dimension of
 * both analytics, beside every metric and every filter on the same column,
 * is charted, listed and tabled, and checked against what the rows hold;
 * and the plans of the filtered splits read the indexes.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7.38.18
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `analytics_group_by_${process.pid}_${Date.now()}`;

const PROJECT: ObjectID = new ObjectID("0192f1a0-0000-7000-8000-000000012543");
// A project of many rows, whose plans show what the indexes skip.
const BULK_PROJECT: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-000000012544",
);
const SERVICE_A: string = "0192f1a0-0000-7000-8000-0000000a2543";
const SERVICE_B: string = "0192f1a0-0000-7000-8000-0000000b2543";

// One hour, charted as one bar of an hour: every row in the same bucket.
const WINDOW_START: Date = new Date("2026-11-30T10:00:00.000Z");
const WINDOW_END: Date = new Date("2026-11-30T10:59:59.000Z");

const SPAN_NAMES: Array<string> = [
  "GET /orders",
  "SELECT orders",
  "POST /pay",
  "charge card",
];
const SPAN_KINDS: Array<SpanKind> = [
  SpanKind.Server,
  SpanKind.Client,
  SpanKind.Internal,
];
const SPAN_STATUSES: Array<SpanStatus> = [
  SpanStatus.Unset,
  SpanStatus.Ok,
  SpanStatus.Error,
];
const ROUTES: Array<string> = ["/orders", "/pay", "/cart"];

interface FixtureSpan {
  service: string;
  traceId: string;
  spanId: string;
  parentSpanId: string;
  name: string;
  kind: SpanKind;
  statusCode: SpanStatus;
  isRootSpan: boolean;
  isEntrySpan: boolean;
  durationMs: number;
  route: string;
}

// Twelve traces of four spans: every status, kind and name in each service.
const SPANS: Array<FixtureSpan> = Array.from(
  { length: 48 },
  (_: unknown, index: number): FixtureSpan => {
    const trace: number = Math.floor(index / 4);
    const isRootSpan: boolean = index % 4 === 0;
    const kind: SpanKind = SPAN_KINDS[index % 3]!;

    return {
      service: trace % 2 === 0 ? SERVICE_A : SERVICE_B,
      traceId: `trace-${trace}`,
      spanId: `span-${index}`,
      parentSpanId: isRootSpan ? "" : `span-${trace * 4}`,
      name: SPAN_NAMES[(index + trace) % SPAN_NAMES.length]!,
      kind: kind,
      statusCode: SPAN_STATUSES[(index + trace) % 3]!,
      isRootSpan: isRootSpan,
      isEntrySpan: kind === SpanKind.Server,
      durationMs: 5 * (index + 1),
      route: ROUTES[index % ROUTES.length]!,
    };
  },
);

const SEVERITIES: Array<string> = ["Information", "Warning", "Error"];

interface FixtureLog {
  service: string;
  severityText: string;
  traceId: string;
  spanId: string;
  route: string;
  // The same route under the key some SDKs write instead.
  routeUnderscored: string;
  durationMs: number;
}

const LOGS: Array<FixtureLog> = Array.from(
  { length: 40 },
  (_: unknown, index: number): FixtureLog => {
    return {
      service: index % 2 === 0 ? SERVICE_A : SERVICE_B,
      severityText: SEVERITIES[index % SEVERITIES.length]!,
      traceId: `log-trace-${Math.floor(index / 4)}`,
      spanId: `log-span-${index}`,
      route: ROUTES[index % ROUTES.length]!,
      routeUnderscored: ROUTES[(index + 1) % 2]!,
      durationMs: 10 * index,
    };
  },
);

function clickhouseTime(date: Date): string {
  return date.toISOString().replace("T", " ").replace("Z", "");
}

function atMinute(index: number): Date {
  return new Date(WINDOW_START.getTime() + (index % 50) * 60_000 + 1000);
}

function spanRows(): Array<JSONObject> {
  return SPANS.map((span: FixtureSpan, index: number): JSONObject => {
    const start: Date = atMinute(index);
    const startNano: bigint = BigInt(start.getTime()) * BigInt(1_000_000);
    const durationNano: bigint = BigInt(span.durationMs) * BigInt(1_000_000);

    return {
      projectId: PROJECT.toString(),
      primaryEntityId: span.service,
      primaryEntityType: "OpenTelemetry",
      startTime: clickhouseTime(start),
      endTime: clickhouseTime(new Date(start.getTime() + span.durationMs)),
      startTimeUnixNano: startNano.toString(),
      endTimeUnixNano: (startNano + durationNano).toString(),
      durationUnixNano: durationNano.toString(),
      traceId: span.traceId,
      spanId: span.spanId,
      parentSpanId: span.parentSpanId,
      name: span.name,
      kind: span.kind,
      statusCode: span.statusCode,
      statusMessage: "",
      isRootSpan: span.isRootSpan,
      isEntrySpan: span.isEntrySpan,
      attributes: { "http.route": span.route },
      attributeKeys: ["http.route"],
      retentionDate: "2099-01-01 00:00:00",
    };
  });
}

function logRows(): Array<JSONObject> {
  return LOGS.map((log: FixtureLog, index: number): JSONObject => {
    const time: Date = atMinute(index);

    return {
      projectId: PROJECT.toString(),
      primaryEntityId: log.service,
      primaryEntityType: "OpenTelemetry",
      time: clickhouseTime(time),
      timeUnixNano: (BigInt(time.getTime()) * BigInt(1_000_000)).toString(),
      severityText: log.severityText,
      severityNumber: 9,
      body: `log line ${index}`,
      traceId: log.traceId,
      spanId: log.spanId,
      attributes: {
        "http.route": log.route,
        http_route: log.routeUnderscored,
        duration_ms: String(log.durationMs),
      },
      attributeKeys: ["http.route", "http_route", "duration_ms"],
      retentionDate: "2099-01-01 00:00:00",
    };
  });
}

// What toString() of a span's column reads: the value a group is keyed by.
function spanValue(span: FixtureSpan, key: string): string {
  switch (key) {
    case "primaryEntityId":
      return span.service;
    case "traceId":
      return span.traceId;
    case "spanId":
      return span.spanId;
    case "parentSpanId":
      return span.parentSpanId;
    case "name":
      return span.name;
    case "kind":
      return span.kind;
    case "statusCode":
      return String(span.statusCode);
    case "isRootSpan":
      return String(span.isRootSpan);
    case "isEntrySpan":
      return String(span.isEntrySpan);
    case "http.route":
      return span.route;
    default:
      throw new Error(`No fixture value for ${key}`);
  }
}

function logValue(log: FixtureLog, key: string): string {
  switch (key) {
    case "primaryEntityId":
      return log.service;
    case "severityText":
      return log.severityText;
    case "traceId":
      return log.traceId;
    case "spanId":
      return log.spanId;
    case "http.route":
      return log.route;
    case "http_route":
      return log.routeUnderscored;
    default:
      throw new Error(`No fixture value for ${key}`);
  }
}

function groupOf<T>(
  rows: Array<T>,
  keyOf: (row: T) => string,
): Map<string, Array<T>> {
  const groups: Map<string, Array<T>> = new Map();

  for (const row of rows) {
    const key: string = keyOf(row);
    groups.set(key, [...(groups.get(key) || []), row]);
  }

  return groups;
}

const TRACE_METRICS: Array<TraceAnalyticsMetric> = [
  "count",
  "errorCount",
  "avgDuration",
  "minDuration",
  "maxDuration",
  "p50Duration",
  "p90Duration",
  "p95Duration",
  "p99Duration",
];

// The metric over a group's spans, or null for a percentile (checked to lie between min and max).
function expectedTraceMetric(
  spans: Array<FixtureSpan>,
  metric: TraceAnalyticsMetric,
): number | null {
  const durations: Array<number> = spans.map((span: FixtureSpan): number => {
    return span.durationMs;
  });

  switch (metric) {
    case "count":
      return spans.length;
    case "errorCount":
      return spans.filter((span: FixtureSpan): boolean => {
        return span.statusCode === SpanStatus.Error;
      }).length;
    case "avgDuration":
      return (
        durations.reduce((sum: number, value: number): number => {
          return sum + value;
        }, 0) / durations.length
      );
    case "minDuration":
      return Math.min(...durations);
    case "maxDuration":
      return Math.max(...durations);
    default:
      return null;
  }
}

function expectMetric(
  actual: number,
  spans: Array<FixtureSpan>,
  metric: TraceAnalyticsMetric,
  where: string,
): void {
  const expected: number | null = expectedTraceMetric(spans, metric);

  if (expected === null) {
    const min: number = expectedTraceMetric(spans, "minDuration")!;
    const max: number = expectedTraceMetric(spans, "maxDuration")!;

    if (actual < min - 1e-6 || actual > max + 1e-6) {
      throw new Error(`${where}: ${metric} ${actual} not in [${min}, ${max}]`);
    }

    return;
  }

  if (Math.abs(actual - expected) > 1e-6) {
    throw new Error(`${where}: ${metric} is ${actual}, expected ${expected}`);
  }
}

interface TraceFilterCase {
  name: string;
  filters: Partial<TraceFilters>;
  keeps: (span: FixtureSpan) => boolean;
}

const NO_TRACE_FILTER: TraceFilterCase = {
  name: "no filter",
  filters: {},
  keeps: (): boolean => {
    return true;
  },
};

// For each dimension: the filters that read the very column it splits by.
const TRACE_FILTERS_ON_THE_SAME_COLUMN: Record<
  string,
  Array<TraceFilterCase>
> = {
  statusCode: [
    {
      name: "status is Error",
      filters: { statusCodes: [SpanStatus.Error] },
      keeps: (span: FixtureSpan): boolean => {
        return span.statusCode === SpanStatus.Error;
      },
    },
    {
      name: "status is not Unset",
      filters: { excludedStatusCodes: [SpanStatus.Unset] },
      keeps: (span: FixtureSpan): boolean => {
        return span.statusCode !== SpanStatus.Unset;
      },
    },
  ],
  isRootSpan: [
    {
      name: "root spans only",
      filters: { rootOnly: true },
      keeps: (span: FixtureSpan): boolean => {
        return span.isRootSpan;
      },
    },
  ],
  isEntrySpan: [
    {
      name: "entry spans only",
      filters: { entryOnly: true },
      keeps: (span: FixtureSpan): boolean => {
        return span.isEntrySpan;
      },
    },
  ],
  kind: [
    {
      name: "kind is Server",
      filters: { spanKinds: [SpanKind.Server] },
      keeps: (span: FixtureSpan): boolean => {
        return span.kind === SpanKind.Server;
      },
    },
    {
      name: "kind is not Client",
      filters: { excludedSpanKinds: [SpanKind.Client] },
      keeps: (span: FixtureSpan): boolean => {
        return span.kind !== SpanKind.Client;
      },
    },
  ],
  name: [
    {
      name: "name is GET /orders",
      filters: { spanNames: ["GET /orders"] },
      keeps: (span: FixtureSpan): boolean => {
        return span.name === "GET /orders";
      },
    },
    {
      name: "name contains orders",
      filters: { spanNameSearches: ["orders"] },
      keeps: (span: FixtureSpan): boolean => {
        return span.name.toLowerCase().includes("orders");
      },
    },
    {
      name: "name is not charge card",
      filters: { excludedSpanNames: ["charge card"] },
      keeps: (span: FixtureSpan): boolean => {
        return span.name !== "charge card";
      },
    },
  ],
  traceId: [
    {
      name: "two traces",
      filters: { traceIds: ["trace-1", "trace-2"] },
      keeps: (span: FixtureSpan): boolean => {
        return span.traceId === "trace-1" || span.traceId === "trace-2";
      },
    },
  ],
  spanId: [
    {
      name: "three spans",
      filters: { spanIds: ["span-3", "span-4", "span-5"] },
      keeps: (span: FixtureSpan): boolean => {
        return ["span-3", "span-4", "span-5"].includes(span.spanId);
      },
    },
  ],
  primaryEntityId: [
    {
      name: "service A",
      filters: { serviceIds: [new ObjectID(SERVICE_A)] },
      keeps: (span: FixtureSpan): boolean => {
        return span.service === SERVICE_A;
      },
    },
    {
      name: "not service A",
      filters: { excludedServiceIds: [new ObjectID(SERVICE_A)] },
      keeps: (span: FixtureSpan): boolean => {
        return span.service !== SERVICE_A;
      },
    },
  ],
  parentSpanId: [],
  "http.route": [
    {
      name: "route is /orders",
      filters: { attributes: { "http.route": "/orders" } },
      keeps: (span: FixtureSpan): boolean => {
        return span.route === "/orders";
      },
    },
  ],
};

function traceRequest(
  groupBy: Array<string>,
  metric: TraceAnalyticsMetric,
  filters: Partial<TraceFilters>,
): TraceAnalyticsRequest {
  return {
    projectId: PROJECT,
    startTime: WINDOW_START,
    endTime: WINDOW_END,
    bucketSizeInMinutes: 60,
    chartType: "table",
    metric: metric,
    groupBy: groupBy,
    // Every group: none is left out of a chart's series or a table's rows.
    limit: 1000,
    ...filters,
  };
}

function groupKeyOf(
  groupValues: Record<string, string>,
  groupBy: Array<string>,
): string {
  return groupBy
    .map((key: string): string => {
      return groupValues[key] ?? "<missing>";
    })
    .join(" | ");
}

function spanGroupKey(span: FixtureSpan, groupBy: Array<string>): string {
  return groupBy
    .map((key: string): string => {
      return spanValue(span, key);
    })
    .join(" | ");
}

async function checkTraceTable(
  groupBy: Array<string>,
  filter: TraceFilterCase,
): Promise<void> {
  const where: string = `table by ${groupBy.join(", ")} (${filter.name})`;
  const spans: Array<FixtureSpan> = SPANS.filter(filter.keeps);
  const expected: Map<string, Array<FixtureSpan>> = groupOf(
    spans,
    (span: FixtureSpan): string => {
      return spanGroupKey(span, groupBy);
    },
  );

  const rows: Array<TraceAnalyticsTableRow> =
    await TraceAggregationService.getAnalyticsTable(
      traceRequest(groupBy, "count", filter.filters),
    );

  expect([
    where,
    rows
      .map((row: TraceAnalyticsTableRow): string => {
        return groupKeyOf(row.groupValues, groupBy);
      })
      .sort(),
  ]).toEqual([where, Array.from(expected.keys()).sort()]);

  for (const row of rows) {
    const group: Array<FixtureSpan> = expected.get(
      groupKeyOf(row.groupValues, groupBy),
    )!;

    expectMetric(row.count, group, "count", where);
    expectMetric(row.errorCount, group, "errorCount", where);
    expectMetric(row.avgDurationMs, group, "avgDuration", where);
    expectMetric(row.minDurationMs, group, "minDuration", where);
    expectMetric(row.maxDurationMs, group, "maxDuration", where);
    expectMetric(row.p50DurationMs, group, "p50Duration", where);
    expectMetric(row.p99DurationMs, group, "p99Duration", where);
  }
}

async function checkTraceChart(
  groupBy: Array<string>,
  metric: TraceAnalyticsMetric,
  filter: TraceFilterCase,
): Promise<void> {
  const where: string = `${metric} chart by ${groupBy.join(", ")} (${filter.name})`;
  const spans: Array<FixtureSpan> = SPANS.filter(filter.keeps);

  /*
   * The chart's series are the top list's values of the first dimension,
   * and the top list leaves an empty value out (getAnalyticsTimeseries).
   */
  const charted: Array<FixtureSpan> = spans.some((span: FixtureSpan) => {
    return spanValue(span, groupBy[0]!) !== "";
  })
    ? spans.filter((span: FixtureSpan): boolean => {
        return spanValue(span, groupBy[0]!) !== "";
      })
    : spans;
  const expected: Map<string, Array<FixtureSpan>> = groupOf(
    charted,
    (span: FixtureSpan): string => {
      return spanGroupKey(span, groupBy);
    },
  );

  const rows: Array<TraceAnalyticsTimeseriesRow> =
    await TraceAggregationService.getAnalyticsTimeseries({
      ...traceRequest(groupBy, metric, filter.filters),
      chartType: "timeseries",
    });

  expect([
    where,
    rows
      .map((row: TraceAnalyticsTimeseriesRow): string => {
        return groupKeyOf(row.groupValues, groupBy);
      })
      .sort(),
  ]).toEqual([where, Array.from(expected.keys()).sort()]);

  for (const row of rows) {
    expectMetric(
      row.value,
      expected.get(groupKeyOf(row.groupValues, groupBy))!,
      metric,
      where,
    );
  }
}

async function checkTraceTopList(
  key: string,
  metric: TraceAnalyticsMetric,
  filter: TraceFilterCase,
): Promise<void> {
  const where: string = `${metric} top list by ${key} (${filter.name})`;
  const expected: Map<string, Array<FixtureSpan>> = groupOf(
    SPANS.filter(filter.keeps).filter((span: FixtureSpan): boolean => {
      return spanValue(span, key) !== "";
    }),
    (span: FixtureSpan): string => {
      return spanValue(span, key);
    },
  );

  const items: Array<TraceAnalyticsTopItem> =
    await TraceAggregationService.getAnalyticsTopList({
      ...traceRequest([key], metric, filter.filters),
      chartType: "toplist",
    });

  expect([
    where,
    items
      .map((item: TraceAnalyticsTopItem): string => {
        return item.value;
      })
      .sort(),
  ]).toEqual([where, Array.from(expected.keys()).sort()]);

  for (const item of items) {
    const group: Array<FixtureSpan> = expected.get(item.value)!;

    expectMetric(item.metricValue, group, metric, where);
    expectMetric(item.count, group, "count", where);
  }
}

const LOG_AGGREGATIONS: Array<{
  aggregation: AnalyticsAggregation;
  aggregationField?: string;
  of: (logs: Array<FixtureLog>) => number;
}> = [
  {
    aggregation: "count",
    of: (logs: Array<FixtureLog>): number => {
      return logs.length;
    },
  },
  {
    aggregation: "unique",
    aggregationField: "traceId",
    of: (logs: Array<FixtureLog>): number => {
      return new Set(
        logs.map((log: FixtureLog): string => {
          return log.traceId;
        }),
      ).size;
    },
  },
  {
    aggregation: "sum",
    aggregationField: "duration_ms",
    of: (logs: Array<FixtureLog>): number => {
      return logs.reduce((sum: number, log: FixtureLog): number => {
        return sum + log.durationMs;
      }, 0);
    },
  },
  {
    aggregation: "max",
    aggregationField: "duration_ms",
    of: (logs: Array<FixtureLog>): number => {
      return Math.max(
        ...logs.map((log: FixtureLog): number => {
          return log.durationMs;
        }),
      );
    },
  },
];

interface LogFilterCase {
  name: string;
  filters: Partial<AnalyticsRequest>;
  keeps: (log: FixtureLog) => boolean;
}

const NO_LOG_FILTER: LogFilterCase = {
  name: "no filter",
  filters: {},
  keeps: (): boolean => {
    return true;
  },
};

const LOG_FILTERS_ON_THE_SAME_COLUMN: Record<string, Array<LogFilterCase>> = {
  severityText: [
    {
      name: "severity is Error",
      filters: { severityTexts: ["Error"] },
      keeps: (log: FixtureLog): boolean => {
        return log.severityText === "Error";
      },
    },
    {
      name: "severity is not Information",
      filters: { excludedSeverityTexts: ["Information"] },
      keeps: (log: FixtureLog): boolean => {
        return log.severityText !== "Information";
      },
    },
  ],
  primaryEntityId: [
    {
      name: "service B",
      filters: { serviceIds: [new ObjectID(SERVICE_B)] },
      keeps: (log: FixtureLog): boolean => {
        return log.service === SERVICE_B;
      },
    },
  ],
  traceId: [
    {
      name: "two traces",
      filters: { traceIds: ["log-trace-1", "log-trace-3"] },
      keeps: (log: FixtureLog): boolean => {
        return log.traceId === "log-trace-1" || log.traceId === "log-trace-3";
      },
    },
  ],
  spanId: [
    {
      name: "two spans",
      filters: { spanIds: ["log-span-2", "log-span-7"] },
      keeps: (log: FixtureLog): boolean => {
        return log.spanId === "log-span-2" || log.spanId === "log-span-7";
      },
    },
  ],
  "http.route": [],
};

function logRequest(
  groupBy: Array<string>,
  aggregation: {
    aggregation: AnalyticsAggregation;
    aggregationField?: string;
  },
  filters: Partial<AnalyticsRequest>,
): AnalyticsRequest {
  return {
    projectId: PROJECT,
    startTime: WINDOW_START,
    endTime: WINDOW_END,
    bucketSizeInMinutes: 60,
    chartType: "table",
    groupBy: groupBy,
    aggregation: aggregation.aggregation,
    aggregationField: aggregation.aggregationField,
    limit: 1000,
    ...filters,
  };
}

function logGroupKey(log: FixtureLog, groupBy: Array<string>): string {
  return groupBy
    .map((key: string): string => {
      return logValue(log, key);
    })
    .join(" | ");
}

let admin: ClickHouseClient;
let client: ClickHouseClient;

// Runs a statement as the services send it, in this suite's database.
async function run(statement: Statement | string): Promise<unknown> {
  return client.query({
    query: statement instanceof Statement ? statement.query : statement,
    query_params: statement instanceof Statement ? statement.query_params : {},
    format: "JSON",
  });
}

async function explain(statement: Statement): Promise<string> {
  const result: { text: () => Promise<string> } = await client.query({
    query: `EXPLAIN indexes = 1 ${statement.query}`,
    query_params: statement.query_params,
    format: "TabSeparatedRaw",
  });

  return result.text();
}

// The granules a named skip index kept, of those it was asked about.
function granulesKeptBy(
  plan: string,
  indexName: string,
): { kept: number; of: number } | null {
  const lines: Array<string> = plan.split("\n");
  const at: number = lines.findIndex((line: string): boolean => {
    return line.includes(`Name: ${indexName}`);
  });

  if (at < 0) {
    return null;
  }

  for (const line of lines.slice(at + 1)) {
    const found: RegExpMatchArray | null = line.match(/Granules: (\d+)\/(\d+)/);

    if (found) {
      return { kept: Number(found[1]), of: Number(found[2]) };
    }
  }

  return null;
}

async function createTable(model: AnalyticsBaseModel): Promise<void> {
  const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
    modelType: model.constructor as { new (): AnalyticsBaseModel },
    database: {
      getDatasourceOptions: (): { database: string } => {
        return { database };
      },
    } as unknown as ClickhouseDatabase,
  }).toColumnsCreateStatement(model.tableColumns);

  await client.command({
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

integration("trace and log analytics grouped by a column", () => {
  beforeAll(async (): Promise<void> => {
    // The real ClickHouse HTTP client needs Node timers with unref().
    jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
    jest.spyOn(globalThis, "clearTimeout").mockImplementation(nodeClearTimeout);

    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    // The credentials the URL names, as CI writes it; else config.env's.
    const options: {
      url: string;
      username: string;
      password: string;
      request_timeout: number;
    } = {
      url: `${url.protocol}//${url.host}`,
      username:
        decodeURIComponent(url.username) ||
        process.env["CLICKHOUSE_USER"] ||
        "default",
      password: url.username
        ? decodeURIComponent(url.password)
        : process.env["CLICKHOUSE_PASSWORD"] || "",
      request_timeout: 300000,
    };

    admin = createClient(options);
    await admin.command({ query: `CREATE DATABASE ${database}` });

    // The services name their tables bare: this database is the client's own.
    client = createClient({ ...options, database });

    await createTable(new Span());
    await createTable(new Log());

    await client.insert({
      table: `${database}.${new Span().tableName}`,
      values: spanRows(),
      format: "JSONEachRow",
    });

    await client.insert({
      table: `${database}.${new Log().tableName}`,
      values: logRows(),
      format: "JSONEachRow",
    });

    /*
     * Many rows of another project, for the plans: names and trace ids in
     * runs, so most granules hold none of the ones a filter names.
     */
    await client.command({
      query: `INSERT INTO ${database}.${new Span().tableName} (projectId, primaryEntityId, primaryEntityType, startTime, endTime, startTimeUnixNano, endTimeUnixNano, durationUnixNano, traceId, spanId, parentSpanId, name, kind, statusCode, isRootSpan, isEntrySpan, attributes, attributeKeys, retentionDate)
SELECT {project:String}, {service:String}, 'OpenTelemetry', startTime, startTime, toUnixTimestamp64Nano(startTime), toUnixTimestamp64Nano(startTime) + 1000000, 1000000,
  concat('bulk-trace-', toString(intDiv(number, 4))), concat('bulk-span-', toString(number)), '',
  if(intDiv(number, 20000) % 10 = 0, 'GET /orders', concat('operation ', toString(intDiv(number, 1000)))),
  'SPAN_KIND_SERVER', number % 3, number % 4 = 0, true, map(), [], '2099-01-01 00:00:00'
FROM (SELECT number, toDateTime64({start:DateTime64(3)}, 3) + toIntervalMillisecond(number * 10) AS startTime FROM numbers(100000))`,
      query_params: {
        project: BULK_PROJECT.toString(),
        service: SERVICE_A,
        start: clickhouseTime(WINDOW_START),
      },
    });

    await client.command({
      query: `INSERT INTO ${database}.${new Log().tableName} (projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, traceId, spanId, attributes, attributeKeys, retentionDate)
SELECT {project:String}, {service:String}, 'OpenTelemetry', time, toUnixTimestamp64Nano(time), 'Information', 9, 'bulk',
  concat('bulk-trace-', toString(intDiv(number, 4))), concat('bulk-span-', toString(number)), map(), [], '2099-01-01 00:00:00'
FROM (SELECT number, toDateTime64({start:DateTime64(3)}, 3) + toIntervalMillisecond(number * 10) AS time FROM numbers(100000))`,
      query_params: {
        project: BULK_PROJECT.toString(),
        service: SERVICE_A,
        start: clickhouseTime(WINDOW_START),
      },
    });

    await client.command({
      query: `OPTIMIZE TABLE ${database}.${new Span().tableName} FINAL`,
    });
    await client.command({
      query: `OPTIMIZE TABLE ${database}.${new Log().tableName} FINAL`,
    });

    // Every read the services make runs here.
    jest.spyOn(SpanService, "executeQuery").mockImplementation(run as never);
    jest
      .spyOn(LogDatabaseService, "executeQuery")
      .mockImplementation(run as never);
  });

  afterAll(async (): Promise<void> => {
    if (client) {
      await client.close();
    }

    if (admin) {
      try {
        await admin.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      } finally {
        await admin.close();
      }
    }

    jest.restoreAllMocks();
  });

  describe("the statements issue #12543 quotes", () => {
    test("the error count, charted by status, counts the errors of the Error group and none of the others", async () => {
      const rows: Array<TraceAnalyticsTimeseriesRow> =
        await TraceAggregationService.getAnalyticsTimeseries({
          ...traceRequest(["statusCode"], "errorCount", {}),
          chartType: "timeseries",
        });

      const byStatus: Record<string, number> = {};

      for (const row of rows) {
        byStatus[row.groupValues["statusCode"]!] = row.value;
      }

      const errors: number = SPANS.filter((span: FixtureSpan): boolean => {
        return span.statusCode === SpanStatus.Error;
      }).length;

      expect(errors).toBeGreaterThan(0);
      expect(byStatus).toEqual({ "0": 0, "1": 0, "2": errors });
    });

    test("the table, grouped by status, holds each status's spans and errors", async () => {
      const rows: Array<TraceAnalyticsTableRow> =
        await TraceAggregationService.getAnalyticsTable(
          traceRequest(["statusCode"], "count", {}),
        );

      const expected: Array<string> = SPAN_STATUSES.map(
        (status: SpanStatus): string => {
          const spans: number = SPANS.filter((span: FixtureSpan): boolean => {
            return span.statusCode === status;
          }).length;
          const errors: number = status === SpanStatus.Error ? spans : 0;

          return `${status}: ${spans} spans, ${errors} errors`;
        },
      );

      expect(expected).toEqual([
        expect.stringMatching(/^0: [1-9]\d* spans, 0 errors$/),
        expect.stringMatching(/^1: [1-9]\d* spans, 0 errors$/),
        expect.stringMatching(/^2: ([1-9]\d*) spans, \1 errors$/),
      ]);
      expect(
        rows
          .map((row: TraceAnalyticsTableRow): string => {
            return `${row.groupValues["statusCode"]}: ${row.count} spans, ${row.errorCount} errors`;
          })
          .sort(),
      ).toEqual(expected);
    });

    test("a split by root span beside root spans only, and by entry span beside entry spans only", async () => {
      const roots: Array<TraceAnalyticsTableRow> =
        await TraceAggregationService.getAnalyticsTable(
          traceRequest(["isRootSpan"], "count", { rootOnly: true }),
        );

      expect(
        roots.map((row: TraceAnalyticsTableRow): [string, number] => {
          return [row.groupValues["isRootSpan"]!, row.count];
        }),
      ).toEqual([["true", 12]]);

      const entries: Array<TraceAnalyticsTableRow> =
        await TraceAggregationService.getAnalyticsTable(
          traceRequest(["isEntrySpan"], "count", { entryOnly: true }),
        );

      expect(
        entries.map((row: TraceAnalyticsTableRow): [string, number] => {
          return [row.groupValues["isEntrySpan"]!, row.count];
        }),
      ).toEqual([["true", 16]]);
    });
  });

  describe("trace analytics: every dimension, beside every metric and every filter on its own column", () => {
    for (const key of Object.keys(TRACE_FILTERS_ON_THE_SAME_COLUMN)) {
      test(`grouped by ${key}`, async () => {
        const filters: Array<TraceFilterCase> = [
          NO_TRACE_FILTER,
          ...TRACE_FILTERS_ON_THE_SAME_COLUMN[key]!,
        ];

        for (const filter of filters) {
          await checkTraceTable([key], filter);

          await Promise.all(
            TRACE_METRICS.map(
              async (metric: TraceAnalyticsMetric): Promise<void> => {
                await checkTraceChart([key], metric, filter);
                await checkTraceTopList(key, metric, filter);
              },
            ),
          );
        }
      });
    }

    test("grouped by two columns, beside filters on both", async () => {
      const both: Array<[Array<string>, TraceFilterCase]> = [
        [["statusCode", "name"], NO_TRACE_FILTER],
        [
          ["isRootSpan", "statusCode"],
          TRACE_FILTERS_ON_THE_SAME_COLUMN["isRootSpan"]![0]!,
        ],
        [
          ["name", "statusCode"],
          TRACE_FILTERS_ON_THE_SAME_COLUMN["statusCode"]![1]!,
        ],
        [
          ["kind", "isEntrySpan"],
          TRACE_FILTERS_ON_THE_SAME_COLUMN["isEntrySpan"]![0]!,
        ],
        [
          ["http.route", "statusCode"],
          TRACE_FILTERS_ON_THE_SAME_COLUMN["http.route"]![0]!,
        ],
      ];

      for (const [groupBy, filter] of both) {
        await checkTraceTable(groupBy, filter);
        await checkTraceChart(groupBy, "errorCount", filter);
        await checkTraceChart(groupBy, "p95Duration", filter);
      }
    });

    test("the table ordered by its first dimension still sorts by it", async () => {
      const rows: Array<TraceAnalyticsTableRow> =
        await TraceAggregationService.getAnalyticsTable({
          ...traceRequest(["statusCode"], "count", {}),
          tableSort: { column: "group", direction: "desc" },
        });

      expect(
        rows.map((row: TraceAnalyticsTableRow): string => {
          return row.groupValues["statusCode"]!;
        }),
      ).toEqual(["2", "1", "0"]);
    });
  });

  describe("log analytics: every dimension, beside every aggregation and every filter on its own column", () => {
    for (const key of Object.keys(LOG_FILTERS_ON_THE_SAME_COLUMN)) {
      test(`grouped by ${key}`, async () => {
        const filters: Array<LogFilterCase> = [
          NO_LOG_FILTER,
          ...LOG_FILTERS_ON_THE_SAME_COLUMN[key]!,
        ];

        for (const filter of filters) {
          for (const aggregation of LOG_AGGREGATIONS) {
            const where: string = `${aggregation.aggregation} by ${key} (${filter.name})`;
            const expected: Map<string, Array<FixtureLog>> = groupOf(
              LOGS.filter(filter.keeps),
              (log: FixtureLog): string => {
                return logValue(log, key);
              },
            );
            const request: AnalyticsRequest = logRequest(
              [key],
              aggregation,
              filter.filters,
            );

            const table: Array<AnalyticsTableRow> =
              await LogAggregationService.getAnalyticsTable(request);
            const chart: Array<AnalyticsTimeseriesRow> =
              await LogAggregationService.getAnalyticsTimeseries({
                ...request,
                chartType: "timeseries",
              });
            const top: Array<AnalyticsTopItem> =
              await LogAggregationService.getAnalyticsTopList({
                ...request,
                chartType: "toplist",
              });

            const want: Record<string, number> = {};

            for (const [value, logs] of expected) {
              want[value] = aggregation.of(logs);
            }

            const tableValues: Record<string, number> = {};

            for (const row of table) {
              tableValues[row.groupValues[key]!] = row.count;
            }

            const chartValues: Record<string, number> = {};

            for (const row of chart) {
              chartValues[row.groupValues[key]!] = row.count;
            }

            const topValues: Record<string, number> = {};

            for (const item of top) {
              topValues[item.value] = item.count;
            }

            expect([where, tableValues]).toEqual([where, want]);
            expect([where, chartValues]).toEqual([where, want]);
            expect([where, topValues]).toEqual([where, want]);
          }
        }
      });
    }

    test("grouped by two attribute keys that read alike (http.route and http_route)", async () => {
      const groupBy: Array<string> = ["http.route", "http_route"];
      const expected: Map<string, Array<FixtureLog>> = groupOf(
        LOGS,
        (log: FixtureLog): string => {
          return logGroupKey(log, groupBy);
        },
      );
      const want: Record<string, number> = {};

      for (const [value, logs] of expected) {
        want[value] = logs.length;
      }

      const table: Array<AnalyticsTableRow> =
        await LogAggregationService.getAnalyticsTable(
          logRequest(groupBy, { aggregation: "count" }, {}),
        );
      const chart: Array<AnalyticsTimeseriesRow> =
        await LogAggregationService.getAnalyticsTimeseries({
          ...logRequest(groupBy, { aggregation: "count" }, {}),
          chartType: "timeseries",
        });

      const tableValues: Record<string, number> = {};

      for (const row of table) {
        tableValues[groupKeyOf(row.groupValues, groupBy)] = row.count;
      }

      const chartValues: Record<string, number> = {};

      for (const row of chart) {
        chartValues[groupKeyOf(row.groupValues, groupBy)] = row.count;
      }

      expect(tableValues).toEqual(want);
      expect(chartValues).toEqual(want);
    });
  });

  describe("a filter on the column a split reads keeps its skip index", () => {
    const bulkWindow: {
      projectId: ObjectID;
      startTime: Date;
      endTime: Date;
      bucketSizeInMinutes: number;
      limit: number;
    } = {
      projectId: BULK_PROJECT,
      startTime: WINDOW_START,
      endTime: WINDOW_END,
      bucketSizeInMinutes: 60,
      limit: 10,
    };

    test("trace table split by span id, filtered by span id: the span id index prunes", async () => {
      const plan: string = await explain(
        (TraceAggregationService as any).buildAnalyticsTableStatement({
          ...bulkWindow,
          chartType: "table",
          metric: "count",
          groupBy: ["spanId"],
          spanIds: ["bulk-span-54321"],
        }),
      );
      const granules: { kept: number; of: number } | null = granulesKeptBy(
        plan,
        "idx_span_id",
      );

      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThan(granules!.of);
    });

    test("trace chart split by trace id, filtered by trace id: the trace id index prunes", async () => {
      const plan: string = await explain(
        (TraceAggregationService as any).buildAnalyticsTimeseriesStatement(
          {
            ...bulkWindow,
            chartType: "timeseries",
            metric: "count",
            groupBy: ["traceId"],
            traceIds: ["bulk-trace-1234"],
          },
          ["bulk-trace-1234"],
        ),
      );
      const granules: { kept: number; of: number } | null = granulesKeptBy(
        plan,
        "idx_trace_id",
      );

      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThan(granules!.of);
    });

    test("log table split by span id, filtered by span id: the span id index prunes", async () => {
      const plan: string = await explain(
        (LogAggregationService as any).buildAnalyticsTableStatement({
          ...bulkWindow,
          chartType: "table",
          aggregation: "count",
          groupBy: ["spanId"],
          spanIds: ["bulk-span-54321"],
        }),
      );
      const granules: { kept: number; of: number } | null = granulesKeptBy(
        plan,
        "idx_span_id",
      );

      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThan(granules!.of);
    });

    /*
     * The error pattern drill-downs selected the log's own columns under
     * their own names too (ifNull(traceId, '') AS traceId), and a trace or
     * span filter beside them read the alias.
     */
    test("an error pattern's samples, filtered by trace id: the trace id index prunes", async () => {
      const plan: string = await explain(
        (LogAggregationService as any).buildErrorPatternSamplesStatement({
          ...bulkWindow,
          pattern: "bulk",
          severityTexts: ["Information"],
          traceIds: ["bulk-trace-1234"],
        }),
      );
      const granules: { kept: number; of: number } | null = granulesKeptBy(
        plan,
        "idx_trace_id",
      );

      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThan(granules!.of);
    });

    test("an error pattern's occurrences, filtered by trace id: the trace id index prunes", async () => {
      const plan: string = await explain(
        (LogAggregationService as any).buildErrorPatternOccurrencesStatement({
          ...bulkWindow,
          pattern: "bulk",
          severityTexts: ["Information"],
          traceIds: ["bulk-trace-1234"],
          bucketSizeInMinutes: 60,
        }),
      );
      const granules: { kept: number; of: number } | null = granulesKeptBy(
        plan,
        "idx_trace_id",
      );

      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThan(granules!.of);
    });

    test("log chart split by trace id, filtered by trace id: the trace id index prunes", async () => {
      const plan: string = await explain(
        (LogAggregationService as any).buildAnalyticsTimeseriesStatement({
          ...bulkWindow,
          chartType: "timeseries",
          aggregation: "count",
          groupBy: ["traceId"],
          traceIds: ["bulk-trace-1234"],
        }),
      );
      const granules: { kept: number; of: number } | null = granulesKeptBy(
        plan,
        "idx_trace_id",
      );

      expect(granules).not.toBeNull();
      expect(granules!.kept).toBeLessThan(granules!.of);
    });
  });
});
