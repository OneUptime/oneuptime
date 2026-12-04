import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import { createClient, ClickHouseClient } from "@clickhouse/client";
import PromQLMetricSeriesSource, {
  resolvePromQLSelection,
} from "../../../../Server/Utils/PromQL/PromQLMetricSeriesSource";
import {
  PromQLMetricRow,
  parsePromQLMetricRow,
  promQLSeriesFromRows,
} from "../../../../Server/Utils/PromQL/PromQLMetricRows";
import {
  ClickhousePassword,
  ClickhouseUsername,
} from "../../../../Server/EnvironmentConfig";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import {
  PromQLLabelMatcher,
  PromQLVectorSelector,
} from "../../../../Utils/PromQL/PromQLAst";
import {
  PromQLSeries,
  PromQLSeriesSelection,
} from "../../../../Utils/PromQL/PromQLEngineTypes";
import PromQLError from "../../../../Utils/PromQL/PromQLError";
import { PromQLStoredMetricEntry } from "../../../../Utils/PromQL/PromQLMetricNames";
import { parsePromQL } from "../../../../Utils/PromQL/PromQLParser";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * THE METRIC TABLE'S READ, A ROW PER SERIES, IN A REAL CLICKHOUSE (#12691).
 *
 * PromQLMetricSeriesSource groups the points a selector reads into a row
 * per series - name, point type, temporality and attributes, each of its
 * points' columns a list - so a series' attributes are sent once, not with
 * every point. Here the grouped read runs on the server, beside the read
 * it replaced (a row per point, the same WHERE), and every selector must
 * make the same series from both, in the same order:
 *
 *  - every shape: cumulative histograms (one whose counts stop short of
 *    +Inf), a delta sum, a summary, gauges with a stale marker and NaN
 *    values (both NULL in the answer, both kept by the grouping), a
 *    classic histogram stored as sums with `le`, attribute maps that make
 *    one label set (`a.b` and `a_b`, an empty value), an attribute named
 *    __proto__;
 *  - another project's rows and rows past retention are read by neither;
 *  - the answer: each series once, its points oldest first, a fraction of
 *    the bytes the per-point answer took for the same points;
 *  - the row limit, on the points read, not on the series they make.
 *
 * Opt in against a local ClickHouse server, for example
 *   docker run --rm -d --name <a name of your own> -p 127.0.0.1:8194:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:26.7.38.18
 * then TEST_CLICKHOUSE_URL=http://localhost:8194 CLICKHOUSE_PASSWORD=test npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;
const database: string = `promql_series_${process.pid}_${Date.now()}`;

const PROJECT_ID: ObjectID = new ObjectID(
  "0c126910-0000-4000-8000-0000000c1269",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0c126910-0000-4000-8000-0000000c126a",
);

const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const STEP_MS: number = 15 * SECOND;
const POINTS: number = 120;
// Half a minute past a whole minute, two hours ago: points land between seconds too.
const START_MS: number =
  Math.floor((Date.now() - 2 * 60 * MINUTE) / MINUTE) * MINUTE + 30 * SECOND;
const END_MS: number = START_MS + POINTS * STEP_MS;

const CATALOG: Array<PromQLStoredMetricEntry> = [
  { name: "http.server.duration", unit: "s" },
  { name: "queue.processed", isMonotonic: true },
  { name: "rpc.duration", unit: "ms" },
  { name: "system.memory.usage", unit: "By" },
  { name: "legacy_bucket" },
  { name: "weird" },
  { name: "wide.counter", isMonotonic: true },
];

const BOUNDS: Array<number> = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1];

let admin: ClickHouseClient;
let client: ClickHouseClient;
// Every series gets its own millisecond offset: no two series' first points tie.
let nextOffsetMs: number = 0;

interface PointColumns {
  value?: number | string | null;
  count?: number | null;
  sum?: number | null;
  bucketCounts?: Array<number>;
  explicitBounds?: Array<number>;
  summaryQuantiles?: Array<number>;
  summaryValues?: Array<number>;
}

// A stored point, as ingest writes one.
function pointRow(input: {
  name: string;
  pointType: string;
  temporality?: string | null | undefined;
  attributes: Record<string, string>;
  index: number;
  offsetMs: number;
  columns: PointColumns;
  projectId?: ObjectID | undefined;
  isExpired?: boolean | undefined;
}): JSONObject {
  const ms: number = START_MS + input.index * STEP_MS + input.offsetMs;
  const at: Date = new Date(ms);

  return {
    projectId: (input.projectId || PROJECT_ID).toString(),
    primaryEntityId: "5e7c0000-0000-4000-8000-000000000001",
    primaryEntityType: "Service",
    name: input.name,
    aggregationTemporality: input.temporality ?? null,
    metricPointType: input.pointType,
    time: OneUptimeDate.toClickhouseDateTime(at),
    timeUnixNano: `${ms}000000`,
    attributes: input.attributes,
    value: input.columns.value ?? null,
    count: input.columns.count ?? null,
    sum: input.columns.sum ?? null,
    bucketCounts: input.columns.bucketCounts || [],
    explicitBounds: input.columns.explicitBounds || [],
    summaryQuantiles: input.columns.summaryQuantiles || [],
    summaryValues: input.columns.summaryValues || [],
    retentionDate: OneUptimeDate.toClickhouseDateTime(
      new Date(Date.now() + (input.isExpired ? -1 : 30) * 24 * 60 * MINUTE),
    ),
    _id: ObjectID.generate().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
  } as JSONObject;
}

// A series' points, every one of them, at its own offset.
function seriesRows(input: {
  name: string;
  pointType: string;
  temporality?: string | null | undefined;
  attributes: (index: number) => Record<string, string>;
  columns: (index: number) => PointColumns | null;
  projectId?: ObjectID | undefined;
  isExpired?: boolean | undefined;
}): Array<JSONObject> {
  const offsetMs: number = ++nextOffsetMs * 7;
  const rows: Array<JSONObject> = [];

  for (let index: number = 0; index < POINTS; index++) {
    const columns: PointColumns | null = input.columns(index);

    if (!columns) {
      continue;
    }

    rows.push(
      pointRow({
        name: input.name,
        pointType: input.pointType,
        temporality: input.temporality,
        attributes: input.attributes(index),
        index,
        offsetMs,
        columns,
        projectId: input.projectId,
        isExpired: input.isExpired,
      }),
    );
  }

  return rows;
}

function fixture(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (const service of ["checkout", "cart"]) {
    for (const route of ["/a", "/b", "/e"]) {
      // checkout's /e sends no +Inf count: its total is its count.
      const buckets: number =
        service === "checkout" && route === "/e"
          ? BOUNDS.length
          : BOUNDS.length + 1;

      rows.push(
        ...seriesRows({
          name: "http.server.duration",
          pointType: "Histogram",
          temporality: "Cumulative",
          attributes: (): Record<string, string> => {
            return {
              "resource.service.name": service,
              "service.name": service,
              "http.route": route,
            };
          },
          columns: (index: number): PointColumns => {
            const bucketCounts: Array<number> = [];

            for (let bucket: number = 0; bucket < buckets; bucket++) {
              bucketCounts.push((index + 1) * ((bucket + route.length) % 7));
            }

            const count: number = bucketCounts.reduce(
              (total: number, item: number): number => {
                return total + item;
              },
              0,
            );

            return {
              count,
              sum: count * 0.07,
              bucketCounts,
              explicitBounds: BOUNDS,
            };
          },
        }),
      );
    }
  }

  for (const queue of ["q0", "q1", "q2"]) {
    rows.push(
      ...seriesRows({
        name: "queue.processed",
        pointType: "Sum",
        temporality: "Delta",
        attributes: (): Record<string, string> => {
          return { queue, "resource.service.name": "worker" };
        },
        columns: (index: number): PointColumns => {
          return { value: (index % 5) + queue.length };
        },
      }),
    );
  }

  for (const method of ["get", "put"]) {
    rows.push(
      ...seriesRows({
        name: "rpc.duration",
        pointType: "Summary",
        temporality: "Cumulative",
        attributes: (): Record<string, string> => {
          return { "rpc.method": method };
        },
        columns: (index: number): PointColumns => {
          return {
            count: index + 1,
            sum: (index + 1) * 12,
            summaryQuantiles: [0.5, 0.9, 0.99],
            summaryValues: [10, 20, 50 + (index % 3)],
          };
        },
      }),
    );
  }

  for (const host of ["h1", "h2", "h3"]) {
    rows.push(
      ...seriesRows({
        name: "system.memory.usage",
        pointType: "Gauge",
        attributes: (): Record<string, string> => {
          return { "host.name": host };
        },
        columns: (index: number): PointColumns | null => {
          if (host === "h2" && index > 60 && index < 80) {
            return null;
          }

          // h2's series ends at 60: a stale marker, no value and no count.
          if (host === "h2" && index === 60) {
            return {};
          }

          return { value: index % 25 === 7 ? "nan" : 1e9 + index };
        },
      }),
    );
  }

  for (const le of ["0.1", "1", "+Inf"]) {
    rows.push(
      ...seriesRows({
        name: "legacy_bucket",
        pointType: "Sum",
        temporality: "Cumulative",
        attributes: (): Record<string, string> => {
          return { job: "x", le };
        },
        columns: (index: number): PointColumns => {
          return { value: (index + 1) * le.length };
        },
      }),
    );
  }

  // Two maps that make one label set, taking turns.
  rows.push(
    ...seriesRows({
      name: "weird",
      pointType: "Gauge",
      attributes: (index: number): Record<string, string> => {
        return index % 2 === 0 ? { "a.b": "1", c: "x" } : { a_b: "1", c: "x" };
      },
      columns: (index: number): PointColumns => {
        return { value: index };
      },
    }),
    ...seriesRows({
      name: "weird",
      pointType: "Gauge",
      attributes: (index: number): Record<string, string> => {
        return index % 3 === 0 ? { c: "", d: "y" } : { d: "y" };
      },
      columns: (index: number): PointColumns => {
        return { value: index * 2 };
      },
    }),
    ...seriesRows({
      name: "weird",
      pointType: "Gauge",
      attributes: (): Record<string, string> => {
        return { ["__proto__"]: "p", x: "1" };
      },
      columns: (index: number): PointColumns => {
        return { value: index * 3 };
      },
    }),
    // Read by no one: another project's, and past retention.
    ...seriesRows({
      name: "weird",
      pointType: "Gauge",
      projectId: OTHER_PROJECT_ID,
      attributes: (): Record<string, string> => {
        return { d: "y" };
      },
      columns: (): PointColumns => {
        return { value: -1 };
      },
    }),
    ...seriesRows({
      name: "weird",
      pointType: "Gauge",
      isExpired: true,
      attributes: (): Record<string, string> => {
        return { d: "y" };
      },
      columns: (): PointColumns => {
        return { value: -2 };
      },
    }),
  );

  // Request counters with sixteen attributes each, as OpenTelemetry sends them.
  for (let series: number = 0; series < 40; series++) {
    const service: string = `svc-${series % 8}`;

    rows.push(
      ...seriesRows({
        name: "wide.counter",
        pointType: "Sum",
        temporality: "Cumulative",
        attributes: (): Record<string, string> => {
          return {
            "resource.service.name": service,
            "resource.service.namespace": "shop",
            "resource.service.instance.id": `${service}-${series % 2}-7d9f8c6b5`,
            "resource.service.version": "2.14.0",
            "resource.host.name": `ip-10-0-${series}.ec2.internal`,
            "resource.deployment.environment": "production",
            "resource.telemetry.sdk.language": "nodejs",
            "resource.telemetry.sdk.name": "opentelemetry",
            "resource.telemetry.sdk.version": "1.30.1",
            "resource.process.runtime.name": "nodejs",
            "service.name": service,
            "http.route": `/api/v1/items/${series % 5}`,
            "http.request.method": "GET",
            "http.response.status_code": String(200 + (series % 3)),
            "network.protocol.version": "1.1",
            "url.scheme": "http",
          };
        },
        columns: (index: number): PointColumns => {
          return { value: (index + 1) * (series + 1) };
        },
      }),
    );
  }

  return rows;
}

const matchersOf: (query: string) => Array<PromQLLabelMatcher> = (
  query: string,
): Array<PromQLLabelMatcher> => {
  return (parsePromQL(query) as PromQLVectorSelector).matchers;
};

// A read the product sends, in this suite's database, with its answer's bytes.
async function run(
  statement: Statement | string,
  params: Record<string, unknown> = {},
): Promise<{ rows: Array<JSONObject>; bytes: number }> {
  const isStatement: boolean = statement instanceof Statement;
  const result: { text: () => Promise<string> } = await client.query({
    query: isStatement ? (statement as Statement).query : (statement as string),
    query_params: isStatement ? (statement as Statement).query_params : params,
    format: "JSON",
  });
  const text: string = await result.text();

  return {
    rows: (JSON.parse(text) as { data: Array<JSONObject> }).data,
    bytes: text.length,
  };
}

// The statements the source sent, with their answers' bytes.
let sent: Array<{ statement: Statement; bytes: number; rows: number }> = [];

const sourceOf: (maxRows?: number) => PromQLMetricSeriesSource = (
  maxRows?: number,
): PromQLMetricSeriesSource => {
  return new PromQLMetricSeriesSource({
    projectId: PROJECT_ID,
    serviceFilter: {},
    maxRows,
    listStoredNames: async (): Promise<Array<PromQLStoredMetricEntry>> => {
      return CATALOG;
    },
    readRows: async (statement: Statement): Promise<Array<JSONObject>> => {
      const answer: { rows: Array<JSONObject>; bytes: number } =
        await run(statement);
      sent.push({ statement, bytes: answer.bytes, rows: answer.rows.length });
      return answer.rows;
    },
  });
};

const toWholeSecond: (timeMs: number) => string = (timeMs: number): string => {
  return OneUptimeDate.toClickhouseDateTime(
    new Date(Math.floor(timeMs / SECOND) * SECOND),
  );
};

/*
 * What the read made before #12691: a row per point, with the same WHERE
 * (project, names, the window widened to whole seconds, retention), each
 * row's labels made from its own attributes.
 */
async function seriesFromPointRows(
  selection: PromQLSeriesSelection,
): Promise<{ series: Array<PromQLSeries>; bytes: number; points: number }> {
  const requests: ReturnType<typeof resolvePromQLSelection> =
    resolvePromQLSelection(selection.matchers, CATALOG);
  const names: Array<string> = Array.from(
    new Set<string>(
      requests.map((request: { storedName: string }): string => {
        return request.storedName;
      }),
    ),
  );
  const answer: { rows: Array<JSONObject>; bytes: number } = await run(
    "SELECT name, metricPointType, aggregationTemporality, attributes, if(timeUnixNano > 0, toInt64(intDiv(timeUnixNano, 1000000)), toUnixTimestamp64Milli(time)) AS timestampMs, value, count, sum, bucketCounts, explicitBounds, summaryQuantiles, summaryValues FROM MetricItemV3 WHERE projectId = {projectId:String} AND name IN {names:Array(String)} AND time >= {start:DateTime64(9)} AND time <= {end:DateTime64(9)} AND retentionDate >= now()",
    {
      projectId: PROJECT_ID.toString(),
      names,
      start: toWholeSecond(selection.startTimeMs),
      end: toWholeSecond(selection.endTimeMs),
    },
  );
  const rows: Array<PromQLMetricRow> = answer.rows.map(
    (row: JSONObject): PromQLMetricRow => {
      return parsePromQLMetricRow(row as Record<string, unknown>);
    },
  );

  return {
    series: promQLSeriesFromRows({
      rows,
      requests,
      matchers: selection.matchers,
      startTimeMs: selection.startTimeMs,
      endTimeMs: selection.endTimeMs,
    }),
    bytes: answer.bytes,
    points: rows.length,
  };
}

const selectionOf: (
  query: string,
  window?: { startTimeMs: number; endTimeMs: number },
) => PromQLSeriesSelection = (
  query: string,
  window: { startTimeMs: number; endTimeMs: number } = {
    startTimeMs: START_MS - MINUTE,
    endTimeMs: END_MS + MINUTE,
  },
): PromQLSeriesSelection => {
  return {
    metricName: undefined,
    matchers: matchersOf(query),
    startTimeMs: window.startTimeMs,
    endTimeMs: window.endTimeMs,
  };
};

integration(
  "the metric table's read, a row per series, in a real ClickHouse",
  () => {
    beforeAll(async (): Promise<void> => {
      // The real ClickHouse HTTP client needs Node timers with unref().
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "This integration suite requires a local ClickHouse server.",
        );
      }

      admin = createClient({
        url: endpoint!,
        username: ClickhouseUsername,
        password: ClickhousePassword,
        request_timeout: 300000,
      });

      /*
       * The columns the read names, as the model keeps them: the product
       * writes its DDL ON CLUSTER, a Replicated local table behind a
       * Distributed MetricItemV3, which needs a Keeper this container does
       * not run.
       */
      await admin.command({ query: `CREATE DATABASE ${database}` });
      await admin.command({
        query: `CREATE TABLE ${database}.MetricItemV3 (projectId String, primaryEntityId String, primaryEntityType LowCardinality(Nullable(String)), name String, aggregationTemporality LowCardinality(Nullable(String)), metricPointType LowCardinality(Nullable(String)), time DateTime64(9), timeUnixNano UInt64, attributes Map(String, String), serviceEntityKey String DEFAULT '', hostEntityKey String DEFAULT '', k8sClusterEntityKey String DEFAULT '', containerEntityKey String DEFAULT '', count Nullable(Int64), sum Nullable(Float64), value Nullable(Float64), bucketCounts Array(Int64), explicitBounds Array(Float64), summaryQuantiles Array(Float64), summaryValues Array(Float64), retentionDate DateTime, _id String, createdAt DateTime) ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) PRIMARY KEY (projectId, name, primaryEntityId, time) ORDER BY (projectId, name, primaryEntityId, time)`,
      });

      client = createClient({
        url: endpoint!,
        username: ClickhouseUsername,
        password: ClickhousePassword,
        database,
        request_timeout: 300000,
      });

      // In three inserts: three parts, so a series' points come from more than one.
      const rows: Array<JSONObject> = fixture();
      const third: number = Math.ceil(rows.length / 3);

      for (let part: number = 0; part < 3; part++) {
        await client.insert({
          table: "MetricItemV3",
          values: rows.slice(part * third, (part + 1) * third),
          format: "JSONEachRow",
          // A NaN value is sent as "nan".
          clickhouse_settings: { input_format_json_read_numbers_as_strings: 1 },
        });
      }
    });

    afterAll(async (): Promise<void> => {
      // Closed while the clients still have Node's timers to close with.
      if (client) {
        await client.close();
      }

      if (admin) {
        await admin.command({ query: `DROP DATABASE IF EXISTS ${database}` });
        await admin.close();
      }

      jest.restoreAllMocks();
    });

    test.each([
      '{__name__=~".+"}',
      'http_server_duration_seconds_bucket{http_route="/e"}',
      'http_server_duration_seconds_count{service_name!="cart"}',
      "http_server_duration_seconds_sum",
      "queue_processed_total",
      "rpc_duration_milliseconds",
      "rpc_duration_milliseconds_count",
      'system_memory_usage_bytes{host_name=~"h[12]"}',
      'legacy_bucket{le=~"0.1|\\\\+Inf"}',
      "weird",
      'wide_counter_total{service_name="svc-3"}',
    ])(
      "%s: the series the per-point read made, in the same order",
      async (query: string) => {
        const selection: PromQLSeriesSelection = selectionOf(query);
        const expected: { series: Array<PromQLSeries> } =
          await seriesFromPointRows(selection);

        sent = [];
        const series: Array<PromQLSeries> = await sourceOf().select(selection);

        expect(series.length).toBeGreaterThan(0);
        expect(series).toEqual(expected.series);
      },
    );

    test("a window that starts and ends between points reads the same as the per-point read", async () => {
      const selection: PromQLSeriesSelection = selectionOf('{__name__=~".+"}', {
        startTimeMs: START_MS + 20 * STEP_MS + 3,
        endTimeMs: START_MS + 70 * STEP_MS + 500,
      });

      expect(await sourceOf().select(selection)).toEqual(
        (await seriesFromPointRows(selection)).series,
      );
    });

    test("the stale marker comes through the grouping, and other projects' and expired rows do not", async () => {
      const memory: Array<PromQLSeries> = await sourceOf().select(
        selectionOf('system_memory_usage_bytes{host_name="h2"}'),
      );

      expect(memory).toHaveLength(1);
      expect(memory[0]!.staleTimestampsMs).toContain(
        START_MS + 60 * STEP_MS + (memory[0]!.timestampsMs[0]! - START_MS),
      );

      const weird: Array<PromQLSeries> = await sourceOf().select(
        selectionOf("weird"),
      );

      for (const item of weird) {
        expect(Math.min(...Array.from(item.values))).toBeGreaterThanOrEqual(0);
      }
    });

    test("the answer holds each series once, its points oldest first, at a fraction of the per-point bytes", async () => {
      const selection: PromQLSeriesSelection =
        selectionOf("wide_counter_total");
      const expected: { bytes: number; points: number } =
        await seriesFromPointRows(selection);

      sent = [];
      await sourceOf().select(selection);

      expect(sent).toHaveLength(1);
      // 40 series, not 4,800 points.
      expect(sent[0]!.rows).toBe(40);
      expect(expected.points).toBe(40 * POINTS);
      // Sixteen attributes a point were most of what was sent.
      expect(sent[0]!.bytes).toBeLessThan(expected.bytes / 5);

      const answer: { rows: Array<JSONObject> } = await run(sent[0]!.statement);

      for (const row of answer.rows) {
        const times: Array<number> = (
          row["timestampsMs"] as Array<unknown>
        ).map((time: unknown): number => {
          return Number(time);
        });

        expect(times).toHaveLength(POINTS);
        expect(
          [...times].sort((a: number, b: number): number => {
            return a - b;
          }),
        ).toEqual(times);
        // No list columns for a sum: none of its points has any.
        expect(row["bucketCounts"]).toEqual([]);
      }
    });

    test("the row limit is on the points read, not on the series they make", async () => {
      const selection: PromQLSeriesSelection =
        selectionOf("wide_counter_total");
      const points: number = 40 * POINTS;

      await expect(sourceOf(points - 1).select(selection)).rejects.toThrow(
        PromQLError,
      );
      await expect(sourceOf(points).select(selection)).resolves.toHaveLength(
        40,
      );
    });
  },
);
