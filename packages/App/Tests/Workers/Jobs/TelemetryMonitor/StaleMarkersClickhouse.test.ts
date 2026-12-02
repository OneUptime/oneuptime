import Monitor from "Common/Models/DatabaseModels/Monitor";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import MetricItemAggMV1m from "Common/Models/AnalyticsModels/MetricItemAggMV1m";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AggregateBy from "Common/Server/Types/AnalyticsDatabase/AggregateBy";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import SloMetricCounting from "Common/Server/Utils/Slo/SloMetricCounting";
import PromQLMetricSeriesSource from "Common/Server/Utils/PromQL/PromQLMetricSeriesSource";
import {
  METRIC_ROW_HAS_RECORDED_VALUE_SQL,
  getMetricRowHasRecordedValueSql,
} from "Common/Types/AnalyticsDatabase/MetricRecordedValue";
import AggregationType from "Common/Types/BaseDatabase/AggregationType";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import AggregationInterval from "Common/Types/BaseDatabase/AggregationInterval";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import SortOrder from "Common/Types/BaseDatabase/SortOrder";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import MetricQueryConfigData from "Common/Types/Metrics/MetricQueryConfigData";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import MetricsViewConfig from "Common/Types/Metrics/MetricsViewConfig";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "Common/Types/Monitor/CriteriaFilter";
import { getCephAlertTemplateById } from "Common/Types/Monitor/CephAlertTemplates";
import MetricMonitorResponse from "Common/Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MonitorCriteria from "Common/Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "Common/Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MonitorSteps from "Common/Types/Monitor/MonitorSteps";
import MonitorType from "Common/Types/Monitor/MonitorType";
import TelemetryCheckWindow from "Common/Types/Monitor/TelemetryCheckWindow";
import { getXcpNgAlertTemplateById } from "Common/Types/Monitor/XcpNgAlertTemplates";
import ObjectID from "Common/Types/ObjectID";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import { XCP_NG_POOL_RESOURCE_ATTRIBUTE } from "Common/Utils/Monitor/MonitorStepMetricQueries";
import PromQLEngine from "Common/Utils/PromQL/PromQLEngine";
import { PromQLQueryResult } from "Common/Utils/PromQL/PromQLEngineTypes";
import { SloMetricKind } from "Common/Utils/Slo/SloMetricSli";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

/*
 * ------------------------------------------------------------------
 * A STALE MARKER ENDS ITS SERIES IN EVERY READ, AGAINST A REAL CLICKHOUSE
 * (#11647).
 *
 * A stale marker (OTLP NO_RECORDED_VALUE) is stored as a metric row with no
 * value and no count: the Prometheus receiver in every agent sends one for
 * each untimed series of a target whose scrape failed, and a probe reading
 * XCP-ng one for xcp_pool_connected when a read fails. Before #11647 every
 * read took the row for a reading:
 *
 *   - the raw rows' aggregates read a minute holding only markers as 0 for
 *     Avg, Sum and Count (and the percentiles), NULL for Min and Max, which
 *     a monitor compared as 0;
 *   - the minute rollups rolled a marker up as an observation of 0: a minute
 *     of a 5 and a marker read Avg 2.5, Min 0, Count 2;
 *   - readSeriesArrivals counted it as an arrival, and an SLO's counter as a
 *     reset to 0, counting its whole total again.
 *
 * Two databases are built from the models here, holding the same rows: one
 * with the rollups' views as they are now, one with them as they were
 * (their query without the condition), read by MetricService with its read
 * filter as it was - so every case shows what the code before read beside
 * what it reads now. Each aggregation reads a marker alone in its minute,
 * after good values and before them, on the raw rows, on a rollup and on a
 * check's window split between the two; real zeros, histograms and
 * summaries read as before. Then the monitors: a threshold monitor that no
 * longer fires from a marker, XCP-ng's Pool Disconnected (a stopped
 * reporting template) firing on time, and Ceph's Monitor Quorum Degraded.
 * Then PromQL and an SLO over the same rows.
 *
 * Opt in by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18647:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18647 \
 *     npx jest Tests/Workers/Jobs/TelemetryMonitor/StaleMarkersClickhouse.test.ts
 *
 * The App Test workflow provides the server.
 * ------------------------------------------------------------------
 */

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn(), getQueue: jest.fn() },
    QueueName: { Telemetry: "Telemetry" },
  };
});

jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
});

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

jest.mock("Common/Server/Services/MonitorService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneById: jest.fn(),
      getEnabledMonitorQuery: jest.fn(() => {
        return {};
      }),
    },
  };
});

jest.mock("Common/Server/Utils/Monitor/MonitorResource", () => {
  return { __esModule: true, default: { monitorResource: jest.fn() } };
});

// The metric catalog lives in Postgres: none here.
jest.mock("Common/Server/Services/MetricTypeService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(async () => {
        return [];
      }),
    },
  };
});

// An infrastructure step's resource is its own: no rename to follow.
jest.mock("Common/Server/Utils/Monitor/InfrastructureResourceBinding", () => {
  return {
    __esModule: true,
    default: {
      resolveForEvaluation: jest.fn(
        async (data: { monitorStep: unknown }): Promise<unknown> => {
          return data.monitorStep;
        },
      ),
    },
  };
});

jest.mock(
  "../../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService",
  () => {
    return {
      __esModule: true,
      default: { addTelemetryMonitorEvaluationJob: jest.fn() },
    };
  },
);

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return { __esModule: true, default: jest.fn() };
});

import MonitorService from "Common/Server/Services/MonitorService";
import MetricService from "Common/Server/Services/MetricService";
import PostgresAppInstance from "Common/Server/Infrastructure/PostgresDatabase";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import MetricMonitorCriteria, {
  MetricSeriesEvaluationResult,
} from "Common/Server/Utils/Monitor/Criteria/MetricMonitorCriteria";
import CompareCriteria from "Common/Server/Utils/Monitor/Criteria/CompareCriteria";
import ReceivingCoverage from "Common/Server/Utils/Telemetry/ReceivingCoverage";
import TelemetryIngestBacklog from "Common/Server/Utils/Telemetry/TelemetryIngestBacklog";
import { processTelemetryMonitorEvaluationFromQueue } from "../../../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

jest.setTimeout(10 * 60 * 1000);

const SECOND_MS: number = 1000;
const MINUTE_MS: number = 60 * SECOND_MS;

const run: string = `${process.pid}_${Date.now()}`;
const AFTER: string = `stale_markers_after_${run}`;
const BEFORE: string = `stale_markers_before_${run}`;

// Two hours ago, on a whole minute: every row the cases below write is after.
const T0_MS: number =
  Math.floor((Date.now() - 2 * 60 * MINUTE_MS) / MINUTE_MS) * MINUTE_MS;

function at(offsetMs: number): Date {
  return new Date(T0_MS + offsetMs);
}

// The condition as a raw read names it, through the table.
const QUALIFIED_CONDITION: string =
  getMetricRowHasRecordedValueSql("MetricItemV3");

// The views as they were: their query without the condition #11647 added.
function viewAsItWas(query: string): string {
  return query
    .replace(` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`, "")
    .replace(`WHERE ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}\n`, "");
}

interface Databases {
  clickhouse: ClickhouseDatabase;
  client: ClickhouseClient;
}

const databases: Map<string, Databases> = new Map();

async function createTable(
  which: string,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
  const { clickhouse, client } = databases.get(which)!;
  const model: AnalyticsBaseModel = new modelType();
  const generator: StatementGenerator<AnalyticsBaseModel> =
    new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    });
  const columns: Statement = generator.toColumnsCreateStatement(
    model.tableColumns,
  );

  await client.command({
    query: `CREATE TABLE ${which}.${model.tableName} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });

  for (const view of model.materializedViews || []) {
    const query: string =
      which === BEFORE ? viewAsItWas(view.query) : view.query;

    if (which === BEFORE) {
      expect(query).not.toContain("isNotNull(");
    }

    await client.command({ query: query });
  }
}

interface Row {
  name: string;
  atMs: number;
  // null: a stale marker.
  value: number | null;
  attributes?: Record<string, string>;
  pointType?: string;
  count?: number | null;
  sum?: number | null;
  temporality?: string;
  bucketCounts?: Array<number>;
  explicitBounds?: Array<number>;
  primaryEntityId?: ObjectID;
}

const PROJECT: ObjectID = ObjectID.generate();
const SERVICE: ObjectID = ObjectID.generate();

function asDateTime64(date: Date): string {
  return OneUptimeDate.toClickhouseDateTime64(
    date,
    (BigInt(date.getTime()) * BigInt(1000000)).toString(),
  );
}

async function insert(rows: Array<Row>): Promise<void> {
  const values: Array<JSONObject> = rows.map((row: Row): JSONObject => {
    const time: Date = at(row.atMs);
    const attributes: Record<string, string> = row.attributes || {};

    return {
      _id: ObjectID.generate().toString(),
      createdAt: OneUptimeDate.toClickhouseDateTime(
        new Date(time.getTime() + 2 * SECOND_MS),
      ),
      projectId: PROJECT.toString(),
      primaryEntityId: (row.primaryEntityId || SERVICE).toString(),
      primaryEntityType: "Service",
      name: row.name,
      time: asDateTime64(time),
      timeUnixNano: (BigInt(time.getTime()) * BigInt(1000000)).toString(),
      metricPointType: row.pointType || "Gauge",
      aggregationTemporality: row.temporality || null,
      attributes: attributes,
      attributeKeys: Object.keys(attributes).sort(),
      value: row.value,
      count: row.count ?? null,
      sum: row.sum ?? null,
      bucketCounts: row.bucketCounts || [],
      explicitBounds: row.explicitBounds || [],
      retentionDate: OneUptimeDate.toClickhouseDateTime(
        OneUptimeDate.addRemoveDays(new Date(), 30),
      ),
    };
  });

  for (const which of [AFTER, BEFORE]) {
    await databases.get(which)!.client.insert({
      table: `${which}.${new Metric().tableName}`,
      format: "JSONEachRow",
      values: values,
    });
  }
}

const original: Record<string, unknown> = {};

/*
 * Reads through MetricService as the code is, or as it was: its read
 * filter without the marker's condition, over the views as they were.
 */
async function as<T>(
  code: "now" | "before",
  read: () => Promise<T>,
): Promise<T> {
  const target: Record<string, unknown> = MetricService as unknown as Record<
    string,
    unknown
  >;
  const which: Databases = databases.get(code === "now" ? AFTER : BEFORE)!;

  Object.assign(target, {
    database: which.clickhouse,
    databaseClient: which.client,
    ingestDatabase: which.clickhouse,
    ingestDatabaseClient: which.client,
  });

  /*
   * Every read as its SQL was: without the condition, named through the
   * table or not, wherever a statement holds it - a raw read, a split
   * read's edges, readSeriesArrivals.
   */
  type ToReadRequest = (
    statement: Statement | string,
    options?: unknown,
  ) => Promise<{ query: string }>;
  const service: { toReadRequest: ToReadRequest } =
    MetricService as unknown as { toReadRequest: ToReadRequest };
  const toReadRequest: ToReadRequest =
    service.toReadRequest.bind(MetricService);
  const filter: SpyInstance<ToReadRequest> | null =
    code === "before"
      ? jest
          .spyOn(service, "toReadRequest")
          .mockImplementation(
            async (statement: Statement | string, options?: unknown) => {
              const read: { query: string } = await toReadRequest(
                statement,
                options,
              );

              read.query = read.query
                .split(` AND ${QUALIFIED_CONDITION}`)
                .join("")
                .split(` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`)
                .join("");

              return read;
            },
          )
      : null;

  // And compared every value as it came, null as 0, as the criteria did.
  const comparison: SpyInstance<(value: unknown) => boolean> | null =
    code === "before"
      ? jest
          .spyOn(
            CompareCriteria as unknown as {
              isReading: (value: unknown) => boolean;
            },
            "isReading",
          )
          .mockReturnValue(true)
      : null;

  try {
    return await read();
  } finally {
    filter?.mockRestore();
    comparison?.mockRestore();
    Object.assign(target, {
      database: databases.get(AFTER)!.clickhouse,
      databaseClient: databases.get(AFTER)!.client,
      ingestDatabase: databases.get(AFTER)!.clickhouse,
      ingestDatabaseClient: databases.get(AFTER)!.client,
    });
  }
}

function aggregateBy(data: {
  name: string;
  aggregationType: AggregationType;
  time: InBetween<Date>;
  attributes?: Record<string, string>;
}): AggregateBy<Metric> {
  return {
    query: {
      projectId: PROJECT,
      name: data.name,
      time: data.time,
      ...(data.attributes ? { attributes: data.attributes } : {}),
    } as AggregateBy<Metric>["query"],
    aggregationType: data.aggregationType,
    aggregateColumnName: "value",
    aggregationTimestampColumnName: "time",
    aggregationInterval: AggregationInterval.Minute,
    startTimestamp: new Date(data.time.startValue),
    endTimestamp: new Date(data.time.endValue),
    limit: 10000,
    skip: 0,
    sort: { time: SortOrder.Ascending } as AggregateBy<Metric>["sort"],
    props: { isRoot: true },
  };
}

// A read's buckets as { minute after T0: value }.
function byMinute(result: AggregatedResult): Record<number, number | null> {
  const buckets: Record<number, number | null> = {};

  for (const row of result.data) {
    const minute: number = Math.round(
      (new Date(row.timestamp).getTime() - T0_MS) / MINUTE_MS,
    );
    const value: unknown = (row as AggregatedModel).value;

    buckets[minute] =
      value === null || value === undefined ? null : Number(value);
  }

  return buckets;
}

/*
 * One gauge, `stale.gauge`, of one pod, minute by minute from T0:
 *   0  a stale marker alone
 *   2  a 5, then a marker: the marker after good values
 *   4  a marker, then a 5: the marker before good values
 *   6  a real 0
 *   7  a 3 and a 7
 */
const GAUGE: string = "stale.gauge";
const POD: Record<string, string> = { "resource.k8s.pod.name": "checkout-1" };

const GAUGE_ROWS: Array<Row> = [
  { name: GAUGE, atMs: 10 * SECOND_MS, value: null },
  { name: GAUGE, atMs: 2 * MINUTE_MS + 10 * SECOND_MS, value: 5 },
  { name: GAUGE, atMs: 2 * MINUTE_MS + 40 * SECOND_MS, value: null },
  { name: GAUGE, atMs: 4 * MINUTE_MS + 10 * SECOND_MS, value: null },
  { name: GAUGE, atMs: 4 * MINUTE_MS + 40 * SECOND_MS, value: 5 },
  { name: GAUGE, atMs: 6 * MINUTE_MS + 10 * SECOND_MS, value: 0 },
  { name: GAUGE, atMs: 7 * MINUTE_MS + 10 * SECOND_MS, value: 3 },
  { name: GAUGE, atMs: 7 * MINUTE_MS + 40 * SECOND_MS, value: 7 },
].map((row: Row): Row => {
  return { ...row, attributes: POD };
});

// What each aggregation reads of each minute now, on every path.
const NOW: Record<string, Record<number, number>> = {
  [AggregationType.Sum]: { 2: 5, 4: 5, 6: 0, 7: 10 },
  [AggregationType.Avg]: { 2: 5, 4: 5, 6: 0, 7: 5 },
  [AggregationType.Count]: { 2: 1, 4: 1, 6: 1, 7: 2 },
  [AggregationType.Min]: { 2: 5, 4: 5, 6: 0, 7: 3 },
  [AggregationType.Max]: { 2: 5, 4: 5, 6: 0, 7: 7 },
};

// A chart's range: both ends held, so a rollup serves it whole.
const CHART: InBetween<Date> = new InBetween<Date>(at(0), at(10 * MINUTE_MS));

integration("A stale marker against a real ClickHouse (#11647)", () => {
  const captured: Map<string, JSONObject> = new Map();

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    for (const which of [AFTER, BEFORE]) {
      const options: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: "default",
        request_timeout: 300000,
      };
      const setup: ClickhouseDatabase = new ClickhouseDatabase(options);
      const setupClient: ClickhouseClient = await setup.connect(options);

      await setupClient.command({ query: `CREATE DATABASE ${which}` });
      await setup.disconnect();

      const scoped: ClickHouseClientConfigOptions = {
        ...options,
        database: which,
      };
      const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(scoped);

      databases.set(which, {
        clickhouse,
        client: await clickhouse.connect(scoped),
      });

      for (const modelType of [Metric, MetricItemAggMV1m] as Array<{
        new (): AnalyticsBaseModel;
      }>) {
        await createTable(which, modelType);
      }
    }

    const target: Record<string, unknown> = MetricService as unknown as Record<
      string,
      unknown
    >;

    for (const key of [
      "database",
      "databaseClient",
      "ingestDatabase",
      "ingestDatabaseClient",
    ]) {
      original[key] = target[key];
    }

    Object.assign(target, {
      database: databases.get(AFTER)!.clickhouse,
      databaseClient: databases.get(AFTER)!.client,
      ingestDatabase: databases.get(AFTER)!.clickhouse,
      ingestDatabaseClient: databases.get(AFTER)!.client,
    });

    (
      MonitorResourceUtil.monitorResource as unknown as jest.Mock
    ).mockImplementation((async (
      response: JSONObject & { monitorId: ObjectID },
    ): Promise<null> => {
      captured.set(response.monitorId.toString(), response);
      return null;
    }) as never);

    jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(false);
    jest
      .spyOn(TelemetryIngestBacklog, "getOldestWaitingSince")
      .mockResolvedValue(null);
    ReceivingCoverage.clearCache();

    await insert(GAUGE_ROWS);
  });

  afterAll(async (): Promise<void> => {
    jest.restoreAllMocks();
    Object.assign(
      MetricService as unknown as Record<string, unknown>,
      original,
    );

    for (const [which, { clickhouse, client }] of databases) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${which}` });
      await clickhouse.disconnect();
    }
  });

  describe("an aggregation over the raw rows (a query filtered by an attribute)", () => {
    const read: (
      code: "now" | "before",
      aggregationType: AggregationType,
    ) => Promise<Record<number, number | null>> = async (
      code: "now" | "before",
      aggregationType: AggregationType,
    ): Promise<Record<number, number | null>> => {
      return byMinute(
        await as(code, () => {
          return MetricService.aggregateBy(
            aggregateBy({
              name: GAUGE,
              aggregationType,
              time: CHART,
              attributes: POD,
            }),
          );
        }),
      );
    };

    test.each([
      AggregationType.Sum,
      AggregationType.Avg,
      AggregationType.Count,
      AggregationType.Min,
      AggregationType.Max,
    ])(
      "%s: a marker alone is no bucket, and beside good values changes none",
      async (aggregationType: AggregationType) => {
        expect(await read("now", aggregationType)).toEqual(
          NOW[aggregationType],
        );
      },
    );

    test("before: the minute of a marker alone read 0 for Sum, Avg and Count, NULL for Min and Max", async () => {
      expect((await read("before", AggregationType.Sum))[0]).toBe(0);
      expect((await read("before", AggregationType.Avg))[0]).toBe(0);
      expect((await read("before", AggregationType.Count))[0]).toBe(0);
      expect((await read("before", AggregationType.Min))[0]).toBeNull();
      expect((await read("before", AggregationType.Max))[0]).toBeNull();
    });

    test("P95: a marker alone is no bucket; before, it was a sample of 0", async () => {
      const now: Record<number, number | null> = await read(
        "now",
        AggregationType.P95,
      );
      const before: Record<number, number | null> = await read(
        "before",
        AggregationType.P95,
      );

      expect(now[0]).toBeUndefined();
      expect(now[6]).toBe(0);
      expect(now[7]).toBe(7);
      expect(before[0]).toBe(0);
    });
  });

  describe("an aggregation a minute rollup serves (an ungrouped chart's)", () => {
    const read: (
      code: "now" | "before",
      aggregationType: AggregationType,
    ) => Promise<Record<number, number | null>> = async (
      code: "now" | "before",
      aggregationType: AggregationType,
    ): Promise<Record<number, number | null>> => {
      return byMinute(
        await as(code, () => {
          return MetricService.aggregateBy(
            aggregateBy({ name: GAUGE, aggregationType, time: CHART }),
          );
        }),
      );
    };

    test("it is read from MetricItemAggMV1m", () => {
      const statement: string = MetricService.toAggregateStatement(
        aggregateBy({
          name: GAUGE,
          aggregationType: AggregationType.Avg,
          time: CHART,
        }),
      ).statement.query;

      expect(statement).toContain(".MetricItemAggMV1m WHERE bucketTime");
    });

    test.each([
      AggregationType.Sum,
      AggregationType.Avg,
      AggregationType.Count,
      AggregationType.Min,
      AggregationType.Max,
    ])(
      "%s reads what the raw rows read: the view rolled no marker up",
      async (aggregationType: AggregationType) => {
        expect(await read("now", aggregationType)).toEqual(
          NOW[aggregationType],
        );
      },
    );

    test("before: a marker was an observation of 0 - alone 0, beside a 5 an Avg of 2.5, a Min of 0 and a Count of 2", async () => {
      expect(await read("before", AggregationType.Avg)).toEqual({
        0: 0,
        2: 2.5,
        4: 2.5,
        6: 0,
        7: 5,
      });
      expect(await read("before", AggregationType.Min)).toEqual({
        0: 0,
        2: 0,
        4: 0,
        6: 0,
        7: 3,
      });
      expect(await read("before", AggregationType.Count)).toEqual({
        0: 1,
        2: 2,
        4: 2,
        6: 1,
        7: 2,
      });
    });
  });

  describe("a long check's window, split between the rollup and the raw rows", () => {
    // From 7 s into T0's minute, 45 minutes: its first minute is an edge.
    const window: InBetween<Date> = TelemetryCheckWindow.from(
      at(7 * SECOND_MS),
      at(45 * MINUTE_MS + 7 * SECOND_MS),
    );

    const read: (
      code: "now" | "before",
      aggregationType: AggregationType,
    ) => Promise<Record<number, number | null>> = async (
      code: "now" | "before",
      aggregationType: AggregationType,
    ): Promise<Record<number, number | null>> => {
      return byMinute(
        await as(code, () => {
          return MetricService.aggregateBy(
            aggregateBy({ name: GAUGE, aggregationType, time: window }),
          );
        }),
      );
    };

    test("it is split: whole minutes from the rollup, its edges from the raw rows", () => {
      const statement: string = MetricService.toAggregateStatement(
        aggregateBy({
          name: GAUGE,
          aggregationType: AggregationType.Avg,
          time: window,
        }),
      ).statement.query;

      expect(statement).toContain("UNION ALL SELECT");
    });

    test.each([
      AggregationType.Sum,
      AggregationType.Avg,
      AggregationType.Count,
      AggregationType.Min,
      AggregationType.Max,
    ])(
      "%s: the marker in the raw edge and those in the rollup's minutes are all left out",
      async (aggregationType: AggregationType) => {
        expect(await read("now", aggregationType)).toEqual(
          NOW[aggregationType],
        );
      },
    );

    test("before: the edge's marker was a bucket of one 0, the rollup's an observation of 0", async () => {
      expect(await read("before", AggregationType.Count)).toEqual({
        0: 1,
        2: 2,
        4: 2,
        6: 1,
        7: 2,
      });
    });
  });

  describe("real zeros, histograms and summaries read as before", () => {
    const HISTOGRAM: string = "stale.duration";

    beforeAll(async (): Promise<void> => {
      await insert([
        // A histogram with its sum, and one that leaves it out.
        {
          name: HISTOGRAM,
          atMs: 20 * MINUTE_MS + 10 * SECOND_MS,
          value: 30,
          pointType: "Histogram",
          count: 3,
          sum: 30,
          attributes: POD,
        },
        {
          name: HISTOGRAM,
          atMs: 20 * MINUTE_MS + 20 * SECOND_MS,
          value: null,
          pointType: "Histogram",
          count: 10,
          sum: null,
          attributes: POD,
        },
        // A summary of no observations.
        {
          name: HISTOGRAM,
          atMs: 21 * MINUTE_MS + 10 * SECOND_MS,
          value: 0,
          pointType: "Summary",
          count: 0,
          sum: 0,
          attributes: POD,
        },
        // A histogram's marker, as ingest stores one now: no count at all.
        {
          name: HISTOGRAM,
          atMs: 22 * MINUTE_MS + 10 * SECOND_MS,
          value: null,
          pointType: "Histogram",
          count: null,
          sum: null,
          explicitBounds: [1, 10],
          attributes: POD,
        },
      ]);
    });

    const read: (
      aggregationType: AggregationType,
    ) => Promise<Record<number, number | null>> = async (
      aggregationType: AggregationType,
    ): Promise<Record<number, number | null>> => {
      return byMinute(
        await MetricService.aggregateBy(
          aggregateBy({
            name: HISTOGRAM,
            aggregationType,
            time: new InBetween<Date>(at(20 * MINUTE_MS), at(23 * MINUTE_MS)),
            attributes: POD,
          }),
        ),
      );
    };

    test("Count counts every histogram's observations, its sum known or not; the summary of none counts 0", async () => {
      expect(await read(AggregationType.Count)).toEqual({ 20: 13, 21: 0 });
    });

    test("Avg divides the known total by its observations; the summary of none reads 0, as it did", async () => {
      expect(await read(AggregationType.Avg)).toEqual({ 20: 10, 21: 0 });
    });

    test("Sum is the known total", async () => {
      expect(await read(AggregationType.Sum)).toEqual({ 20: 30, 21: 0 });
    });

    test("the histogram's marker is no bucket", async () => {
      expect(Object.keys(await read(AggregationType.Count))).not.toContain(
        "22",
      );
    });
  });

  describe("when a series' data arrived (readSeriesArrivals)", () => {
    const ARRIVALS: string = "stale.arrivals";

    beforeAll(async (): Promise<void> => {
      await insert([
        // A pod whose last point is 25:10, then a marker at 26:10.
        {
          name: ARRIVALS,
          atMs: 25 * MINUTE_MS + 10 * SECOND_MS,
          value: 1,
          attributes: { pod: "kept" },
        },
        {
          name: ARRIVALS,
          atMs: 26 * MINUTE_MS + 10 * SECOND_MS,
          value: null,
          attributes: { pod: "kept" },
        },
        // A pod that sent only a marker in the window.
        {
          name: ARRIVALS,
          atMs: 26 * MINUTE_MS + 20 * SECOND_MS,
          value: null,
          attributes: { pod: "gone" },
        },
      ]);
    });

    const arrivals: (
      code: "now" | "before",
    ) => Promise<Record<string, number>> = async (
      code: "now" | "before",
    ): Promise<Record<string, number>> => {
      const rows: Array<{
        attributes: JSONObject;
        aggregates: { newestPointTimeMs: number };
      }> = await as(code, () => {
        return MetricService.readSeriesArrivals({
          query: {
            projectId: PROJECT,
            name: ARRIVALS,
            time: new InBetween<Date>(at(24 * MINUTE_MS), at(28 * MINUTE_MS)),
          } as never,
          groupByAttributeKeys: ["pod"],
          limit: 100,
          props: { isRoot: true },
        });
      });
      const newest: Record<string, number> = {};

      for (const row of rows) {
        newest[String(row.attributes["pod"])] = Math.round(
          (row.aggregates.newestPointTimeMs - T0_MS) / SECOND_MS,
        );
      }

      return newest;
    };

    test("a marker is no arrival: a series' newest point is its last reading, and one of only markers has none", async () => {
      expect(await arrivals("now")).toEqual({ kept: 25 * 60 + 10 });
    });

    test("before, the marker was its newest point, and the gone pod a series that arrived", async () => {
      expect(await arrivals("before")).toEqual({
        kept: 26 * 60 + 10,
        gone: 26 * 60 + 20,
      });
    });
  });

  describe("monitors", () => {
    const MONITOR: ObjectID = ObjectID.generate();
    let monitorStep: MonitorStep;
    let monitorType: MonitorType;

    beforeAll(() => {
      (MonitorService.findOneById as unknown as jest.Mock).mockImplementation(
        (async (): Promise<Monitor> => {
          const monitor: Monitor = new Monitor(MONITOR);
          const steps: MonitorSteps = new MonitorSteps();

          steps.data = {
            monitorStepsInstanceArray: [monitorStep],
            defaultMonitorStatusId: undefined,
          };
          monitor.projectId = PROJECT;
          monitor.monitorType = monitorType;
          monitor.monitorSteps = steps;
          return monitor;
        }) as never,
      );
    });

    // The worker's read of the step at a moment, judged by its criteria.
    async function check(
      code: "now" | "before",
      dueAt: Date,
      criteriaInstance: MonitorCriteriaInstance,
    ): Promise<Array<MetricSeriesEvaluationResult>> {
      captured.delete(MONITOR.toString());

      // The read and its judgement, both as the code is or as it was.
      return await as(
        code,
        async (): Promise<Array<MetricSeriesEvaluationResult>> => {
          await processTelemetryMonitorEvaluationFromQueue({
            monitorId: MONITOR.toString(),
            projectId: PROJECT.toString(),
            dueAt: dueAt.toISOString(),
          } as never);

          const response: JSONObject | undefined = captured.get(
            MONITOR.toString(),
          );

          expect(response).toBeDefined();

          const results: Array<MetricSeriesEvaluationResult> = [];

          for (const filter of criteriaInstance.data!.filters) {
            results.push(
              ...(await MetricMonitorCriteria.evaluateAllSeries({
                dataToProcess: response as unknown as MetricMonitorResponse,
                criteriaFilter: filter as CriteriaFilter,
                monitorStep: monitorStep,
              })),
            );
          }

          return results;
        },
      );
    }

    function fired(
      results: Array<MetricSeriesEvaluationResult>,
    ): Array<string> {
      return results
        .filter((result: MetricSeriesEvaluationResult): boolean => {
          return result.rootCause !== null;
        })
        .map((result: MetricSeriesEvaluationResult): string => {
          return JSON.stringify(result.labels);
        });
    }

    describe("a threshold monitor: a pod's average CPU of a minute falls below 1", () => {
      const THRESHOLD: string = "stale.threshold";
      const criteria: MonitorCriteriaInstance = new MonitorCriteriaInstance();

      beforeAll(async (): Promise<void> => {
        const query: MetricQueryConfigData = {
          metricAliasData: {
            metricVariable: "cpu",
            title: "cpu",
            description: undefined,
            legend: undefined,
            legendUnit: undefined,
          },
          metricQueryData: {
            filterData: {
              metricName: THRESHOLD,
              attributes: POD,
              aggegationType: MetricsAggregationType.Avg,
            },
          },
        } as MetricQueryConfigData;
        const metricViewConfig: MetricsViewConfig = {
          queryConfigs: [query],
          formulaConfigs: [],
        };

        criteria.data = {
          id: ObjectID.generate().toString(),
          monitorStatusId: ObjectID.generate(),
          filterCondition: "Any",
          filters: [
            {
              checkOn: CheckOn.MetricValue,
              filterType: FilterType.LessThan,
              value: 1,
              metricMonitorOptions: {
                metricAlias: "cpu",
                metricAggregationType: EvaluateOverTimeType.AnyValue,
              },
            },
          ],
          incidents: [],
          alerts: [],
          changeMonitorStatus: true,
          createIncidents: true,
          createAlerts: false,
          name: "CPU below 1",
          description: "",
        } as unknown as MonitorCriteriaInstance["data"];

        const step: MonitorStep = new MonitorStep();
        const monitorCriteria: MonitorCriteria = new MonitorCriteria();
        monitorCriteria.data = { monitorCriteriaInstanceArray: [criteria] };
        step.data!.metricMonitor = {
          metricViewConfig,
          rollingTime: RollingTime.Past5Minutes,
        };
        step.data!.monitorCriteria = monitorCriteria;
        monitorStep = step;
        monitorType = MonitorType.Metrics;

        // A failed scrape: the window's only rows are the marker.
        await insert([
          {
            name: THRESHOLD,
            atMs: 31 * MINUTE_MS + 10 * SECOND_MS,
            value: 4,
            attributes: POD,
          },
          {
            name: THRESHOLD,
            atMs: 32 * MINUTE_MS + 10 * SECOND_MS,
            value: null,
            attributes: POD,
          },
        ]);
      });

      // Five minutes from 31:30: the 4 of 31:10 is out, the marker of 32:10 in.
      const DUE: Date = at(36 * MINUTE_MS + 30 * SECOND_MS);

      test("before, a marker alone in the window fired it: its minute read an average of 0", async () => {
        expect(fired(await check("before", DUE, criteria))).toHaveLength(1);
      });

      test("now it does not: the window holds no data", async () => {
        expect(fired(await check("now", DUE, criteria))).toEqual([]);
      });

      test("and a real 0 still fires it", async () => {
        await insert([
          {
            name: THRESHOLD,
            atMs: 33 * MINUTE_MS + 10 * SECOND_MS,
            value: 0,
            attributes: POD,
          },
        ]);

        expect(fired(await check("now", DUE, criteria))).toHaveLength(1);
      });
    });

    describe("XCP-ng's Pool Disconnected, a stopped reporting template", () => {
      const POOL: string = "a4b0e7a1-0c47-4c1f-9b7b-1f7c33f0e001";
      const offline: ObjectID = ObjectID.generate();
      let criteria: MonitorCriteriaInstance;

      beforeAll(async (): Promise<void> => {
        monitorStep = getXcpNgAlertTemplateById(
          "xcp-ng-pool-disconnected",
        )!.getMonitorStep({
          poolIdentifier: POOL,
          onlineMonitorStatusId: ObjectID.generate(),
          offlineMonitorStatusId: offline,
          defaultIncidentSeverityId: ObjectID.generate(),
          defaultAlertSeverityId: ObjectID.generate(),
          monitorName: "pool-a",
        });
        monitorType = MonitorType.XcpNg;
        criteria =
          monitorStep.data!.monitorCriteria.data!
            .monitorCriteriaInstanceArray[0]!;

        expect(criteria.data!.monitorStatusId!.toString()).toBe(
          offline.toString(),
        );

        // Connected every minute to 39:30, then the probe's read failed at 40:00.
        const rows: Array<Row> = [];

        for (let minute: number = 30; minute < 40; minute++) {
          rows.push({
            name: "xcp_pool_connected",
            atMs: minute * MINUTE_MS + 30 * SECOND_MS,
            value: 1,
            attributes: { [XCP_NG_POOL_RESOURCE_ATTRIBUTE]: POOL },
          });
        }

        rows.push({
          name: "xcp_pool_connected",
          atMs: 40 * MINUTE_MS,
          value: null,
          attributes: { [XCP_NG_POOL_RESOURCE_ATTRIBUTE]: POOL },
        });

        await insert(rows);
      });

      // Ten minutes after the last heartbeat: the window holds only the marker.
      const DUE: Date = at(49 * MINUTE_MS + 45 * SECOND_MS);

      test("fires on time: ten minutes after the last heartbeat, the marker is no data", async () => {
        const results: Array<MetricSeriesEvaluationResult> = await check(
          "now",
          DUE,
          criteria,
        );

        expect(fired(results)).toHaveLength(1);
        expect(
          results.find((result: MetricSeriesEvaluationResult): boolean => {
            return result.rootCause !== null;
          })!.rootCause,
        ).toContain("No data received");
      });

      test("before, the marker's bucket was data, so it fired a read late", async () => {
        expect(fired(await check("before", DUE, criteria))).toEqual([]);
      });

      test("while the heartbeat comes, it does not fire", async () => {
        expect(
          fired(
            await check("now", at(39 * MINUTE_MS + 45 * SECOND_MS), criteria),
          ),
        ).toEqual([]);
      });
    });

    describe("Ceph's Monitor Quorum Degraded: the lowest quorum status of each mon in a minute falls below 1", () => {
      const CLUSTER: string = "ceph-prod";
      let criteria: MonitorCriteriaInstance;

      beforeAll(async (): Promise<void> => {
        monitorStep = getCephAlertTemplateById(
          "ceph-mon-quorum-degraded",
        )!.getMonitorStep({
          clusterIdentifier: CLUSTER,
          onlineMonitorStatusId: ObjectID.generate(),
          offlineMonitorStatusId: ObjectID.generate(),
          defaultIncidentSeverityId: ObjectID.generate(),
          defaultAlertSeverityId: ObjectID.generate(),
          monitorName: "ceph-prod",
        });
        monitorType = MonitorType.Ceph;
        criteria =
          monitorStep.data!.monitorCriteria.data!
            .monitorCriteriaInstanceArray[0]!;

        const metric: string = (
          monitorStep.data!.cephMonitor!.metricViewConfig.queryConfigs[0]!
            .metricQueryData.filterData.metricName as string
        ).toString();
        const of: (daemon: string) => Record<string, string> = (
          daemon: string,
        ): Record<string, string> => {
          return {
            "resource.ceph.cluster.name": CLUSTER,
            ceph_daemon: daemon,
          };
        };
        const rows: Array<Row> = [];

        // Every 30 s from 50:00: mon.a in quorum throughout, mon.c out of it.
        for (let second: number = 0; second < 120; second += 30) {
          rows.push({
            name: metric,
            atMs: 50 * MINUTE_MS + second * SECOND_MS,
            value: 1,
            attributes: of("mon.a"),
          });
          rows.push({
            name: metric,
            atMs: 50 * MINUTE_MS + second * SECOND_MS,
            value: 0,
            attributes: of("mon.c"),
          });
        }

        // mon.b in quorum until the mgr's scrapes of 51:00 and 51:30 failed.
        rows.push({
          name: metric,
          atMs: 50 * MINUTE_MS,
          value: 1,
          attributes: of("mon.b"),
        });
        rows.push({
          name: metric,
          atMs: 50 * MINUTE_MS + 30 * SECOND_MS,
          value: 1,
          attributes: of("mon.b"),
        });
        rows.push({
          name: metric,
          atMs: 51 * MINUTE_MS,
          value: null,
          attributes: of("mon.b"),
        });
        rows.push({
          name: metric,
          atMs: 51 * MINUTE_MS + 30 * SECOND_MS,
          value: null,
          attributes: of("mon.b"),
        });

        await insert(rows);
      });

      const DUE: Date = at(52 * MINUTE_MS);

      test("now only the mon that is out of quorum fires: mon.b's failed scrapes are no data", async () => {
        const now: Array<string> = fired(await check("now", DUE, criteria));

        expect(now.join(" ")).toContain("mon.c");
        expect(now.join(" ")).not.toContain("mon.b");
      });

      test("before, mon.b's markers read as a quorum status of 0, and it fired too", async () => {
        const before: Array<string> = fired(
          await check("before", DUE, criteria),
        );

        expect(before.join(" ")).toContain("mon.c");
        expect(before.join(" ")).toContain("mon.b");
      });
    });
  });

  describe("PromQL over the stored rows", () => {
    const engine: () => PromQLEngine = (): PromQLEngine => {
      return new PromQLEngine(
        new PromQLMetricSeriesSource({
          projectId: PROJECT,
          serviceFilter: {},
          listStoredNames: async (): Promise<Array<string>> => {
            return ["xcp_pool_connected"];
          },
        }),
      );
    };

    async function poolsAt(atMs: number): Promise<number> {
      const result: PromQLQueryResult = await engine().instantQuery(
        "xcp_pool_connected",
        T0_MS + atMs,
      );

      return result.resultType === "vector" ? result.samples.length : -1;
    }

    test("the pool reads connected until the probe's failed read, though the lookback reaches its last heartbeat after", async () => {
      expect(await poolsAt(39 * MINUTE_MS + 50 * SECOND_MS)).toBe(1);
      // 40:00 is the marker; the heartbeat of 39:30 is 60 s old at 40:30.
      expect(await poolsAt(40 * MINUTE_MS + 30 * SECOND_MS)).toBe(0);
      expect(await poolsAt(43 * MINUTE_MS)).toBe(0);
    });

    test("a range query shows a gap from the marker on, not the last value standing", async () => {
      const result: PromQLQueryResult = await engine().rangeQuery(
        "xcp_pool_connected",
        T0_MS + 39 * MINUTE_MS,
        T0_MS + 43 * MINUTE_MS,
        30 * SECOND_MS,
      );

      expect(result.resultType).toBe("matrix");
      const points: Array<number> =
        result.resultType === "matrix"
          ? result.series[0]!.points.map(
              (point: { timestampMs: number }): number => {
                return (point.timestampMs - T0_MS) / SECOND_MS;
              },
            )
          : [];

      expect(points).toEqual([39 * 60, 39 * 60 + 30]);
    });
  });

  describe("an SLO over a counter whose scrape failed once", () => {
    const COUNTER: string = "stale_requests_total";

    beforeAll(async (): Promise<void> => {
      const sum: Partial<Row> = {
        pointType: "Sum",
        temporality: "Cumulative",
        attributes: { "http.response.status_code": "200" },
      };

      await insert(
        [
          { atMs: 60 * MINUTE_MS, value: 1000 },
          { atMs: 61 * MINUTE_MS, value: 1100 },
          // The failed scrape.
          { atMs: 62 * MINUTE_MS, value: null },
          { atMs: 63 * MINUTE_MS, value: 1200 },
          { atMs: 64 * MINUTE_MS, value: 1300 },
        ].map((row: { atMs: number; value: number | null }): Row => {
          return { ...sum, name: COUNTER, ...row } as Row;
        }),
      );
    });

    async function total(code: "now" | "before"): Promise<number> {
      const config: {
        metricName: string;
        kind: SloMetricKind;
        goodFilter: string;
      } = {
        metricName: COUNTER,
        kind: SloMetricKind.Counter,
        goodFilter: "@http.response.status_code:<500",
      };
      const statement: Statement = SloMetricCounting.buildRecentCountStatement({
        projectId: PROJECT,
        serviceIds: [SERVICE],
        config,
        range: { from: at(60 * MINUTE_MS + SECOND_MS), to: at(65 * MINUTE_MS) },
      });
      const sql: string =
        code === "before"
          ? statement.query.replace(
              ` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`,
              "",
            )
          : statement.query;
      const { client } = databases.get(code === "now" ? AFTER : BEFORE)!;
      const rows: Array<JSONObject> = (
        (await (
          await client.query({
            query: sql,
            query_params: statement.query_params,
            format: "JSON",
          })
        ).json()) as { data: Array<JSONObject> }
      ).data;

      return Number(rows[0]?.["totalCount"] || 0);
    }

    test("counts the requests the counter grew by: 300 between 61:00 and 64:00", async () => {
      expect(await total("now")).toBe(300);
    });

    test("before, the marker read as a reset to 0, and the counter's 1,200 counted again", async () => {
      // 100, then 0 at the marker, then 1,200 from 0, then 100.
      expect(await total("before")).toBe(1400);
    });
  });
});

describe("StaleMarkersClickhouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
