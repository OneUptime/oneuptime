import fs from "fs";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import MetricItemAggMV1m from "Common/Models/AnalyticsModels/MetricItemAggMV1m";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AggregateBy from "Common/Server/Types/AnalyticsDatabase/AggregateBy";
import Query from "Common/Server/Types/AnalyticsDatabase/Query";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import {
  METRIC_ROW_HAS_RECORDED_VALUE_SQL,
  getMetricRowHasRecordedValueSql,
} from "Common/Types/AnalyticsDatabase/MetricRecordedValue";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import TelemetryCheckWindow from "Common/Types/Monitor/TelemetryCheckWindow";
import ObjectID from "Common/Types/ObjectID";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * WHAT LEAVING STALE MARKERS OUT COSTS A READ, ON A REAL CLICKHOUSE
 * (#11647).
 *
 * Every read of the raw metric rows now holds them to (value or count is
 * not null). This measures what that costs: a busy project's metric - 500
 * pods' CPU every 10 s for three hours, 540,000 rows, one in 200 of them a
 * stale marker of a failed scrape - read as each kind of read reads it, as
 * the statement was and as it is now, five times each, alternately, after
 * the parts are merged: rows and bytes read, time and memory, from
 * system.query_log, the median of each. The condition reads the value's
 * and the count's null maps: a byte a row each, mostly zeros, which ZSTD
 * folds to almost nothing, and the aggregations read the value already.
 *
 * Opt in, against a disposable server, with a file to write the report to:
 *
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18647 \
 *   STALE_MARKERS_READ_COST_REPORT_FILE=/tmp/read-cost.json \
 *     npx jest Tests/Workers/Jobs/TelemetryMonitor/StaleMarkersReadCostClickhouse.test.ts
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

import MetricService from "Common/Server/Services/MetricService";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
const reportFile: string | undefined =
  process.env["STALE_MARKERS_READ_COST_REPORT_FILE"];

const measured: typeof describe.skip =
  endpoint && reportFile ? describe : describe.skip;

jest.setTimeout(30 * 60 * 1000);

const SECOND_MS: number = 1000;
const MINUTE_MS: number = 60 * SECOND_MS;
const HOUR_MS: number = 60 * MINUTE_MS;

const PODS: number = 500;
const HOURS: number = 3;
const EVERY_MS: number = 10 * SECOND_MS;
const MARKER_EVERY: number = 200;
const RUNS: number = 5;

const database: string = `stale_markers_cost_${process.pid}_${Date.now()}`;
const PROJECT: ObjectID = ObjectID.generate();
const SERVICE: ObjectID = ObjectID.generate();
const METRIC: string = "k8s.pod.cpu.utilization";

const START_MS: number =
  Math.floor((Date.now() - (HOURS + 1) * HOUR_MS) / HOUR_MS) * HOUR_MS;
const END_MS: number = START_MS + HOURS * HOUR_MS;

const QUALIFIED: string = getMetricRowHasRecordedValueSql("MetricItemV3");

interface Cost {
  readRows: number;
  readBytes: number;
  durationMs: number;
  memoryBytes: number;
  resultRows: number;
}

interface Measured {
  read: string;
  before: Cost;
  after: Cost;
}

function median(values: Array<number>): number {
  const sorted: Array<number> = [...values].sort((a: number, b: number) => {
    return a - b;
  });

  return sorted[Math.floor(sorted.length / 2)]!;
}

// The statement as it was: without the condition, wherever it holds it.
function asItWas(query: string): string {
  return query
    .split(` AND ${QUALIFIED}`)
    .join("")
    .split(` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`)
    .join("");
}

measured("What leaving stale markers out costs a read (#11647)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  const original: Record<string, unknown> = {};
  const results: Array<Measured> = [];

  async function createTable(modelType: {
    new (): AnalyticsBaseModel;
  }): Promise<void> {
    const model: AnalyticsBaseModel = new modelType();
    const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    }).toColumnsCreateStatement(model.tableColumns);

    await client.command({
      query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });

    for (const view of model.materializedViews || []) {
      await client.command({ query: view.query });
    }
  }

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 600000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    for (const modelType of [Metric, MetricItemAggMV1m] as Array<{
      new (): AnalyticsBaseModel;
    }>) {
      await createTable(modelType);
    }

    const target: Record<string, unknown> = MetricService as unknown as Record<
      string,
      unknown
    >;

    for (const key of ["database", "databaseClient"]) {
      original[key] = target[key];
    }

    Object.assign(target, { database: clickhouse, databaseClient: client });

    let batch: Array<JSONObject> = [];
    let index: number = 0;

    for (let atMs: number = START_MS; atMs < END_MS; atMs += EVERY_MS) {
      for (let pod: number = 0; pod < PODS; pod++) {
        const isMarker: boolean = index++ % MARKER_EVERY === 0;
        const at: Date = new Date(atMs);
        const attributes: Record<string, string> = {
          "resource.k8s.pod.name": `checkout-${pod}`,
          "resource.k8s.namespace.name": `team-${pod % 20}`,
        };

        batch.push({
          _id: ObjectID.generate().toString(),
          createdAt: OneUptimeDate.toClickhouseDateTime(
            new Date(atMs + 2 * SECOND_MS),
          ),
          projectId: PROJECT.toString(),
          primaryEntityId: SERVICE.toString(),
          primaryEntityType: "Service",
          name: METRIC,
          time: OneUptimeDate.toClickhouseDateTime64(
            at,
            (BigInt(atMs) * BigInt(1000000)).toString(),
          ),
          timeUnixNano: (BigInt(atMs) * BigInt(1000000)).toString(),
          metricPointType: "Gauge",
          attributes: attributes,
          attributeKeys: Object.keys(attributes).sort(),
          value: isMarker ? null : (pod % 97) / 10,
          retentionDate: OneUptimeDate.toClickhouseDateTime(
            OneUptimeDate.addRemoveDays(new Date(), 30),
          ),
        });

        if (batch.length >= 50000) {
          await client.insert({
            table: `${database}.${new Metric().tableName}`,
            format: "JSONEachRow",
            values: batch,
          });
          batch = [];
        }
      }
    }

    if (batch.length > 0) {
      await client.insert({
        table: `${database}.${new Metric().tableName}`,
        format: "JSONEachRow",
        values: batch,
      });
    }

    // Merged, as a day's parts are by the time they are read.
    await client.command({
      query: `OPTIMIZE TABLE ${database}.${new Metric().tableName} FINAL`,
    });
  });

  afterAll(async (): Promise<void> => {
    Object.assign(
      MetricService as unknown as Record<string, unknown>,
      original,
    );

    if (reportFile) {
      fs.writeFileSync(reportFile, JSON.stringify(results, null, 2));
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      await clickhouse.disconnect();
    }
  });

  async function cost(
    read: string,
    statement: Statement,
  ): Promise<{ before: Cost; after: Cost }> {
    const tag: string = `${database}_${read.replace(/[^a-z0-9]+/gi, "_")}`;
    const variants: Record<"before" | "after", string> = {
      before: asItWas(statement.query),
      after: statement.query,
    };

    expect(variants.after).not.toBe(variants.before);

    const resultRows: Record<string, number> = {};

    for (let run: number = 0; run < RUNS; run++) {
      for (const variant of ["before", "after"] as const) {
        const answer: { data: Array<unknown> } = (await (
          await client.query({
            query: variants[variant],
            query_params: statement.query_params,
            format: "JSON",
            query_id: `${tag}_${variant}_${run}`,
          })
        ).json()) as { data: Array<unknown> };

        resultRows[variant] = answer.data.length;
      }
    }

    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const measuredCost: Record<string, Cost> = {};

    for (const variant of ["before", "after"] as const) {
      const rows: Array<JSONObject> = (
        (await (
          await client.query({
            query: `SELECT read_rows, read_bytes, query_duration_ms, memory_usage FROM system.query_log WHERE type = 'QueryFinish' AND query_id LIKE {prefix:String}`,
            query_params: { prefix: `${tag}_${variant}_%` },
            format: "JSON",
          })
        ).json()) as { data: Array<JSONObject> }
      ).data;

      expect(rows).toHaveLength(RUNS);

      const pick: (key: string) => number = (key: string): number => {
        return median(
          rows.map((row: JSONObject): number => {
            return Number(row[key]);
          }),
        );
      };

      measuredCost[variant] = {
        readRows: pick("read_rows"),
        readBytes: pick("read_bytes"),
        durationMs: pick("query_duration_ms"),
        memoryBytes: pick("memory_usage"),
        resultRows: resultRows[variant]!,
      };
    }

    results.push({
      read,
      before: measuredCost["before"]!,
      after: measuredCost["after"]!,
    });

    return { before: measuredCost["before"]!, after: measuredCost["after"]! };
  }

  function aggregate(data: {
    aggregationType: AggregationType;
    time: InBetween<Date>;
    attributes?: Record<string, string>;
    groupByAttributeKeys?: Array<string>;
  }): Statement {
    return MetricService.toAggregateStatement({
      query: {
        projectId: PROJECT,
        name: METRIC,
        time: data.time,
        ...(data.attributes ? { attributes: data.attributes } : {}),
      } as AggregateBy<Metric>["query"],
      aggregationType: data.aggregationType,
      aggregateColumnName: "value",
      aggregationTimestampColumnName: "time",
      aggregationInterval: AggregationInterval.Minute,
      startTimestamp: new Date(data.time.startValue),
      endTimestamp: new Date(data.time.endValue),
      limit: 100000,
      skip: 0,
      sort: { time: SortOrder.Ascending } as AggregateBy<Metric>["sort"],
      props: { isRoot: true },
      ...(data.groupByAttributeKeys
        ? { groupByAttributeKeys: data.groupByAttributeKeys }
        : {}),
    }).statement;
  }

  const lastHour: InBetween<Date> = TelemetryCheckWindow.from(
    new Date(END_MS - HOUR_MS + 7 * SECOND_MS),
    new Date(END_MS - 53 * SECOND_MS),
  );
  const lastFiveMinutes: InBetween<Date> = TelemetryCheckWindow.from(
    new Date(END_MS - 5 * MINUTE_MS + 7 * SECOND_MS),
    new Date(END_MS + 7 * SECOND_MS),
  );

  // Never more rows or bytes than a few percent and a granule's worth.
  function expectCheap(measuredCost: { before: Cost; after: Cost }): void {
    expect(measuredCost.after.readRows).toBe(measuredCost.before.readRows);
    expect(measuredCost.after.readBytes).toBeLessThanOrEqual(
      measuredCost.before.readBytes * 1.1 + 64 * 1024,
    );
  }

  test("a grouped monitor's read: average CPU of every pod, by the minute, over an hour", async () => {
    expectCheap(
      await cost(
        "grouped average by pod, 1 hour",
        aggregate({
          aggregationType: AggregationType.Avg,
          time: lastHour,
          groupByAttributeKeys: ["resource.k8s.pod.name"],
        }),
      ),
    );
  });

  test("one pod's minimum over five minutes, as a threshold check reads it", async () => {
    expectCheap(
      await cost(
        "one pod's minimum, 5 minutes",
        aggregate({
          aggregationType: AggregationType.Min,
          time: lastFiveMinutes,
          attributes: { "resource.k8s.pod.name": "checkout-7" },
        }),
      ),
    );
  });

  test("a namespace's p95 over an hour", async () => {
    expectCheap(
      await cost(
        "a namespace's p95, 1 hour",
        aggregate({
          aggregationType: AggregationType.P95,
          time: lastHour,
          attributes: { "resource.k8s.namespace.name": "team-3" },
        }),
      ),
    );
  });

  test("an ungrouped long check split between the rollup and the raw rows", async () => {
    expectCheap(
      await cost(
        "ungrouped average, 1 hour, split",
        aggregate({ aggregationType: AggregationType.Avg, time: lastHour }),
      ),
    );
  });

  test("when every pod's data arrived, over an hour", async () => {
    expectCheap(
      await cost(
        "readSeriesArrivals by pod, 1 hour",
        MetricService.toSeriesArrivalsStatement({
          query: {
            projectId: PROJECT,
            name: METRIC,
            time: lastHour,
          } as Query<Metric>,
          attributeGroupKeys: ["resource.k8s.pod.name"],
          limit: 100000,
        }),
      ),
    );
  });

  test("the newest hundred points of a pod, as the worker's resource scan finds them", async () => {
    expectCheap(
      await cost(
        "find the newest 100 points of a pod",
        MetricService.toFindStatement({
          query: {
            projectId: PROJECT,
            name: METRIC,
            time: lastHour,
            attributes: { "resource.k8s.pod.name": "checkout-7" },
          } as Query<Metric>,
          select: { attributes: true, value: true, time: true },
          sort: { time: SortOrder.Descending },
          limit: 100,
          skip: 0,
          props: { isRoot: true },
        } as never).statement,
      ),
    );
  });
});
