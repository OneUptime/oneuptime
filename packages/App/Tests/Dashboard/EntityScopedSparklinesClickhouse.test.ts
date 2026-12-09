import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import JSONFunctions from "Common/Types/JSONFunctions";
import ObjectID from "Common/Types/ObjectID";
import AggregateBy from "Common/Types/BaseDatabase/AggregateBy";
import AggregatedModel from "Common/Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import InBetween from "Common/Types/BaseDatabase/InBetween";
import Includes from "Common/Types/BaseDatabase/Includes";
import Query from "Common/Types/BaseDatabase/Query";
import { LIMIT_PER_PROJECT } from "Common/Types/Database/LimitMax";
import MetricsAggregationType from "Common/Types/Metrics/MetricsAggregationType";
import {
  keyForHost,
  keyForKubernetesCluster,
} from "Common/Utils/Telemetry/EntityKey";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import MetricItemAggMV1m from "Common/Models/AnalyticsModels/MetricItemAggMV1m";
import MetricItemAggMV1mByHostV2 from "Common/Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "Common/Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
import MetricItemAggMV1mByContainer from "Common/Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByService from "Common/Models/AnalyticsModels/MetricItemAggMV1mByService";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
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
 * AN ENTITY'S METRICS TAB READS ITS ROWS' SPARKLINES TOGETHER, ON A REAL
 * CLICKHOUSE (#12432).
 *
 * A host's, a Kubernetes cluster's or a database's Metrics tab read each
 * row's sparkline on its own: an aggregate request a row, up to 50 for a
 * page, and again on every page, range, filter or refresh. It now reads
 * them as the project-wide list does (MetricUtil.fetchSparklineAggregates:
 * `name IN (...)`, grouped by name), under the entity's own scope.
 *
 * Here a project's metrics are stored as ingest writes them, in tables
 * built from the real models, the per-entity rollups and their views
 * included. A page of each tab is read both ways - a request a row, exactly
 * as the tab sent it before, and the batched read - each request sent
 * across the wire to the REAL MetricService. Every row's points are the
 * same both ways; the host's and the cluster's batched reads still come
 * from their rollups.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Dashboard/EntityScopedSparklinesClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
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

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    default: { addJob: jest.fn(), getQueue: jest.fn() },
    QueueName: { Telemetry: "Telemetry", Workflow: "Workflow" },
  };
});

// The dashboard's API client, answered by the real MetricService.
let mockAnswer: ((request: unknown) => Promise<unknown>) | null = null;
const mockRequests: Array<JSONObject> = [];

jest.mock("Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (request: unknown): Promise<unknown> => {
        if (!mockAnswer) {
          throw new Error("No backend picked for the aggregate request");
        }
        mockRequests.push((request as { aggregateBy: JSONObject }).aggregateBy);
        return mockAnswer(request);
      },
    },
  };
});

import MetricService from "Common/Server/Services/MetricService";
import AnalyticsModelAPI from "Common/UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ProjectUtil from "Common/UI/Utils/Project";
import MetricUtil from "../../FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `entity_scoped_sparklines_test_${process.pid}_${Date.now()}`;

const MINUTE_IN_MS: number = 60 * 1000;

/*
 * The suite's now: half a minute into the minute it loaded in, taken once.
 * Every window is the hour up to it, not up to the wall clock when its test
 * runs. The stored minutes end where the clock was at load, so a window
 * read later lost a stored minute at its start for each minute the run had
 * taken by then: on a busy runner a cluster's rows, read a minute after the
 * module loaded, held 58 of the hour's minutes. Half a minute in, the hour
 * starts after the points of the minute it starts in (ten and twenty
 * seconds into each), so the raw rows and a rollup read the same 59.
 */
const NOW_IN_MS: number =
  Math.floor(Date.now() / MINUTE_IN_MS) * MINUTE_IN_MS + MINUTE_IN_MS / 2;

// The newest stored minute: a whole minute before now, so it is complete.
const NEWEST_MINUTE_IN_MS: number =
  Math.floor(NOW_IN_MS / MINUTE_IN_MS) * MINUTE_IN_MS - MINUTE_IN_MS;
const STORED_MINUTES: number = 90;

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
).substring(0, 10);

const PROJECT_ID: ObjectID = ObjectID.generate();
const SERVICE_ID: string = ObjectID.generate().toString();

const HOST_ATTRIBUTE: string = "resource.host.name";
const CLUSTER_ATTRIBUTE: string = "resource.k8s.cluster.name";

// A page of rows: what the list asks sparklines for (DEFAULT_PAGE_SIZE).
const PAGE_OF_NAMES: Array<string> = Array.from(
  { length: 50 },
  (_value: unknown, index: number): string => {
    return `system.reading.${String(index).padStart(2, "0")}`;
  },
);

// A row its host reads as a total (MetricsViewer getRowAggregation).
const SUMMED_NAMES: Array<string> = PAGE_OF_NAMES.slice(0, 5);

const HISTOGRAM_NAME: string = "http.server.request.duration";

/*
 * Each entity reports every name in two series (a `state` attribute), so a
 * row's average is of several rows a minute; another entity of the same
 * kind reports the same names, and must never reach the page's sparklines.
 */
interface Entity {
  label: string;
  attributes: Record<string, string>;
  entityKeys: Array<string>;
  columns: Record<string, string>;
  // Keeps each entity's values apart, so a wrong scope shows.
  offset: number;
}

const WEB_01: Entity = {
  label: "web-01",
  attributes: { [HOST_ATTRIBUTE]: "web-01" },
  entityKeys: [keyForHost(PROJECT_ID.toString(), "web-01")],
  columns: { hostEntityKey: keyForHost(PROJECT_ID.toString(), "web-01") },
  offset: 0,
};

const WEB_02: Entity = {
  label: "web-02",
  attributes: { [HOST_ATTRIBUTE]: "web-02" },
  entityKeys: [keyForHost(PROJECT_ID.toString(), "web-02")],
  columns: { hostEntityKey: keyForHost(PROJECT_ID.toString(), "web-02") },
  offset: 1000,
};

const PROD_EU: Entity = {
  label: "prod-eu-1",
  attributes: { [CLUSTER_ATTRIBUTE]: "prod-eu-1" },
  entityKeys: [keyForKubernetesCluster(PROJECT_ID.toString(), "prod-eu-1")],
  columns: {
    k8sClusterEntityKey: keyForKubernetesCluster(
      PROJECT_ID.toString(),
      "prod-eu-1",
    ),
  },
  offset: 2000,
};

const PROD_US: Entity = {
  label: "prod-us-1",
  attributes: { [CLUSTER_ATTRIBUTE]: "prod-us-1" },
  entityKeys: [keyForKubernetesCluster(PROJECT_ID.toString(), "prod-us-1")],
  columns: {
    k8sClusterEntityKey: keyForKubernetesCluster(
      PROJECT_ID.toString(),
      "prod-us-1",
    ),
  },
  offset: 3000,
};

// A database's rows carry its entity key alone (a Database's Metrics tab).
const PG16_KEY: string = "6a1f0c9d2b3e4f50";
const PG16: Entity = {
  label: "pg16",
  attributes: { "db.system": "postgresql" },
  entityKeys: [PG16_KEY],
  columns: {},
  offset: 4000,
};

const PG15: Entity = {
  label: "pg15",
  attributes: { "db.system": "postgresql" },
  entityKeys: ["7b2e1dae3c4f5061"],
  columns: {},
  offset: 5000,
};

const ENTITIES: Array<Entity> = [WEB_01, WEB_02, PROD_EU, PROD_US, PG16, PG15];

// Whole numbers, so every sum and average is exact on either path.
function valueOf(data: {
  entity: Entity;
  nameIndex: number;
  minute: number;
  series: number;
}): number {
  return (
    data.entity.offset +
    data.nameIndex * 10 +
    ((data.minute * 7 + data.series * 3) % 11) +
    data.series * 2
  );
}

function scalarRow(data: {
  entity: Entity;
  name: string;
  nameIndex: number;
  minute: number;
  series: number;
}): JSONObject {
  // Ten seconds into each minute.
  const time: Date = new Date(
    NEWEST_MINUTE_IN_MS - data.minute * MINUTE_IN_MS + 10000,
  );
  const attributes: Record<string, string> = {
    ...data.entity.attributes,
    state: data.series === 0 ? "used" : "free",
  };

  return {
    projectId: PROJECT_ID.toString(),
    primaryEntityId: SERVICE_ID,
    primaryEntityType: "Service",
    name: data.name,
    aggregationTemporality: "Delta",
    metricPointType: "Gauge",
    time: OneUptimeDate.toClickhouseDateTime64(time),
    timeUnixNano: String(time.getTime() * 1000000 + data.series),
    attributes: attributes as JSONObject,
    attributeKeys: Object.keys(attributes),
    entityKeys: data.entity.entityKeys,
    ...data.entity.columns,
    value: valueOf(data),
    retentionDate: retentionDate,
  };
}

// A histogram's point: its count and sum, its sum in `value` (ingest).
function histogramRow(data: { entity: Entity; minute: number }): JSONObject {
  const time: Date = new Date(
    NEWEST_MINUTE_IN_MS - data.minute * MINUTE_IN_MS + 20000,
  );
  const count: number = 4 + (data.minute % 3);
  const sum: number = count * (10 + (data.minute % 5)) + data.entity.offset;

  return {
    projectId: PROJECT_ID.toString(),
    primaryEntityId: SERVICE_ID,
    primaryEntityType: "Service",
    name: HISTOGRAM_NAME,
    aggregationTemporality: "Delta",
    metricPointType: "Histogram",
    time: OneUptimeDate.toClickhouseDateTime64(time),
    timeUnixNano: String(time.getTime() * 1000000),
    attributes: data.entity.attributes as JSONObject,
    attributeKeys: Object.keys(data.entity.attributes),
    entityKeys: data.entity.entityKeys,
    ...data.entity.columns,
    count: count,
    sum: sum,
    min: 1,
    max: 40,
    value: sum,
    retentionDate: retentionDate,
  };
}

function storedRows(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (const entity of ENTITIES) {
    for (let minute: number = 0; minute < STORED_MINUTES; minute++) {
      PAGE_OF_NAMES.forEach((name: string, nameIndex: number) => {
        for (let series: number = 0; series < 2; series++) {
          rows.push(scalarRow({ entity, name, nameIndex, minute, series }));
        }
      });
      rows.push(histogramRow({ entity, minute }));
    }
  }

  return rows;
}

async function createTable(
  client: ClickhouseClient,
  clickhouse: ClickhouseDatabase,
  modelType: { new (): AnalyticsBaseModel },
): Promise<void> {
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
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });

  // A rollup's own view, read from the table it is written for.
  for (const view of model.materializedViews || []) {
    await client.command({ query: view.query });
  }
}

// A request as the wire carries it: serialized, sent, deserialized.
function overTheWire<T>(value: T): T {
  return JSONFunctions.deserialize(
    JSON.parse(
      JSON.stringify(JSONFunctions.serialize(value as unknown as JSONObject)),
    ) as JSONObject,
  ) as unknown as T;
}

async function answerFromClickhouse(request: unknown): Promise<unknown> {
  const sent: { aggregateBy: JSONObject } = request as {
    aggregateBy: JSONObject;
  };
  const aggregateBy: JSONObject = overTheWire(sent.aggregateBy);
  const result: AggregatedResult = await MetricService.aggregateBy({
    ...(aggregateBy as unknown as Parameters<
      typeof MetricService.aggregateBy
    >[0]),
    props: { isRoot: true },
  });
  return overTheWire({ ...result } as unknown as JSONObject);
}

// What a tab passes MetricsViewer, and the list reads its rows under.
interface TabScope {
  attributes: Record<string, string>;
  entityKeys: Array<string>;
  entityScope?:
    | {
        entityKeys: Array<string>;
        attributeKey: string;
        attributeValue: string;
      }
    | undefined;
}

// Pages/Host/View/Metrics.tsx.
const HOST_TAB: TabScope = {
  attributes: { [HOST_ATTRIBUTE]: "web-01" },
  entityKeys: [],
  entityScope: {
    entityKeys: WEB_01.entityKeys,
    attributeKey: HOST_ATTRIBUTE,
    attributeValue: "web-01",
  },
};

// Pages/Kubernetes/View/Metrics.tsx.
const CLUSTER_TAB: TabScope = {
  attributes: { [CLUSTER_ATTRIBUTE]: "prod-eu-1" },
  entityKeys: [],
  entityScope: {
    entityKeys: PROD_EU.entityKeys,
    attributeKey: CLUSTER_ATTRIBUTE,
    attributeValue: "prod-eu-1",
  },
};

// Pages/Database/View/Metrics.tsx: the database's entity keys alone.
const DATABASE_TAB: TabScope = {
  attributes: {},
  entityKeys: [PG16_KEY],
};

function aggregationOf(name: string): MetricsAggregationType {
  return SUMMED_NAMES.includes(name)
    ? MetricsAggregationType.Sum
    : MetricsAggregationType.Avg;
}

/*
 * A request a row, exactly as the tab sent it before #12432
 * (MetricsViewer's fetchEntityScopedSparklineAggregates).
 */
async function readEachRowOnItsOwn(data: {
  names: Array<string>;
  scope: TabScope;
  window: InBetween<Date>;
}): Promise<Map<string, AggregatedResult>> {
  const results: Array<[string, AggregatedResult]> = await Promise.all(
    data.names.map(
      async (name: string): Promise<[string, AggregatedResult]> => {
        const query: Query<Metric> = {
          projectId: PROJECT_ID,
          time: data.window,
          name,
        } as Query<Metric>;
        if (Object.keys(data.scope.attributes).length > 0) {
          (query as Record<string, unknown>)["attributes"] =
            data.scope.attributes;
        }
        if (data.scope.entityKeys.length > 0) {
          (query as Record<string, unknown>)["entityKeys"] = new Includes(
            data.scope.entityKeys,
          );
        }
        if (data.scope.entityScope) {
          (query as Record<string, unknown>)["entityScope"] =
            data.scope.entityScope;
        }
        const result: AggregatedResult =
          await AnalyticsModelAPI.aggregate<Metric>({
            modelType: Metric,
            aggregateBy: {
              query,
              aggregationType: aggregationOf(name),
              aggregateColumnName: "value",
              aggregationTimestampColumnName: "time",
              startTimestamp: data.window.startValue,
              endTimestamp: data.window.endValue,
              limit: LIMIT_PER_PROJECT,
              skip: 0,
            } as AggregateBy<Metric>,
          });
        return [name, result];
      },
    ),
  );

  return new Map(results);
}

// The batched read the tab sends now.
async function readThePageTogether(data: {
  names: Array<string>;
  scope: TabScope;
  window: InBetween<Date>;
}): Promise<Map<string, AggregatedResult>> {
  return MetricUtil.fetchSparklineAggregates({
    metricNames: data.names,
    attributes: data.scope.attributes,
    startAndEndDate: data.window,
    getAggregationType: aggregationOf,
    entityKeys: data.scope.entityKeys,
    entityScope: data.scope.entityScope,
  });
}

interface Point {
  time: string;
  value: number;
}

// A row's sparkline, oldest point first: what the list draws.
function pointsOf(result: AggregatedResult | undefined): Array<Point> {
  return (result?.data || [])
    .map((row: AggregatedModel): Point => {
      return {
        time: new Date(row.timestamp).toISOString(),
        value: Number(row.value),
      };
    })
    .sort((a: Point, b: Point): number => {
      return a.time.localeCompare(b.time);
    });
}

// The stored minutes that lie wholly in `window`, oldest first.
function storedMinutesWhollyIn(window: InBetween<Date>): Array<string> {
  const minutes: Array<string> = [];
  for (let minute: number = STORED_MINUTES - 1; minute >= 0; minute--) {
    const startMs: number = NEWEST_MINUTE_IN_MS - minute * MINUTE_IN_MS;
    if (
      startMs >= window.startValue.getTime() &&
      startMs + MINUTE_IN_MS <= window.endValue.getTime()
    ) {
      minutes.push(new Date(startMs).toISOString());
    }
  }
  return minutes;
}

/*
 * Each window its own, a millisecond on from the one before, as the clock
 * made them: the list answers a batched read like one it sent in the last
 * 8 s from its cache (MetricUtil's AGGREGATE_RESULT_TTL_MS), and each test's
 * read is to reach ClickHouse. Every window here ends in the same second,
 * so each starts after the points of the minute it starts in.
 */
let windowsRead: number = 0;

// The last hour, as the list's default range reads it, up to the suite's now.
function pastHour(): InBetween<Date> {
  windowsRead += 1;
  const endMs: number = NOW_IN_MS + windowsRead;
  return new InBetween<Date>(
    new Date(endMs - 60 * MINUTE_IN_MS),
    new Date(endMs),
  );
}

// The statements MetricService runs while `read` runs.
async function statementsOf<T>(
  read: () => Promise<T>,
): Promise<{ result: T; statements: Array<string> }> {
  const executed: SpyInstance<typeof MetricService.executeQuery> = jest.spyOn(
    MetricService,
    "executeQuery",
  );

  try {
    const result: T = await read();
    return {
      result,
      statements: executed.mock.calls.map(
        (call: Parameters<typeof MetricService.executeQuery>): string => {
          const statement: Statement | string = call[0];
          return statement instanceof Statement ? statement.query : statement;
        },
      ),
    };
  } finally {
    executed.mockRestore();
  }
}

integration("an entity's Metrics tab reads its sparklines together", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original:
    | {
        database: ClickhouseDatabase;
        databaseClient: ClickhouseClient | null;
        ingestDatabase: ClickhouseDatabase;
        ingestDatabaseClient: ClickhouseClient | null;
      }
    | undefined;

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
      );
    }

    // Connecting creates the database.
    const options: ClickHouseClientConfigOptions = {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: database,
      request_timeout: 60000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    for (const modelType of [
      Metric,
      MetricItemAggMV1m,
      MetricItemAggMV1mByHostV2,
      MetricItemAggMV1mByK8sCluster,
      MetricItemAggMV1mByContainer,
      MetricItemAggMV1mByService,
    ]) {
      await createTable(
        client,
        clickhouse,
        modelType as unknown as { new (): AnalyticsBaseModel },
      );
    }

    original = {
      database: MetricService.database,
      databaseClient: MetricService.databaseClient,
      ingestDatabase: MetricService.ingestDatabase,
      ingestDatabaseClient: MetricService.ingestDatabaseClient,
    };
    MetricService.database = clickhouse;
    MetricService.databaseClient = client;
    MetricService.ingestDatabase = clickhouse;
    MetricService.ingestDatabaseClient = client;

    await client.insert({
      table: `${database}.${new Metric().tableName}`,
      values: storedRows(),
      format: "JSONEachRow",
    });

    mockAnswer = answerFromClickhouse;

    jest.spyOn(ProjectUtil, "getCurrentProjectId").mockReturnValue(PROJECT_ID);
  });

  afterAll(async (): Promise<void> => {
    mockAnswer = null;
    jest.restoreAllMocks();

    if (original) {
      MetricService.database = original.database;
      MetricService.databaseClient = original.databaseClient;
      MetricService.ingestDatabase = original.ingestDatabase;
      MetricService.ingestDatabaseClient = original.ingestDatabaseClient;
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      await client.close();
    }
  });

  describe.each([
    { tab: "a host's", scope: HOST_TAB, entity: WEB_01, rollup: "ByHostV2" },
    {
      tab: "a Kubernetes cluster's",
      scope: CLUSTER_TAB,
      entity: PROD_EU,
      rollup: "ByK8sCluster",
    },
    { tab: "a database's", scope: DATABASE_TAB, entity: PG16, rollup: null },
  ])(
    "$tab Metrics tab",
    (tabCase: {
      tab: string;
      scope: TabScope;
      entity: Entity;
      rollup: string | null;
    }) => {
      test("a page of 50 rows reads its sparklines in one request per aggregation, where it sent one a row", async () => {
        const window: InBetween<Date> = pastHour();

        mockRequests.length = 0;
        await readEachRowOnItsOwn({
          names: PAGE_OF_NAMES,
          scope: tabCase.scope,
          window,
        });
        expect(mockRequests).toHaveLength(PAGE_OF_NAMES.length);

        mockRequests.length = 0;
        await readThePageTogether({
          names: PAGE_OF_NAMES,
          scope: tabCase.scope,
          window,
        });

        // The averaged rows together, the summed rows together.
        expect(mockRequests).toHaveLength(2);
        expect(
          mockRequests
            .map((request: JSONObject): unknown => {
              return request["aggregationType"];
            })
            .sort(),
        ).toEqual([MetricsAggregationType.Avg, MetricsAggregationType.Sum]);
      });

      test("every row's sparkline is the one its own request read", async () => {
        const window: InBetween<Date> = pastHour();
        // The hour's minutes but the one it starts in, every one of them stored.
        const storedMinutes: Array<string> = storedMinutesWhollyIn(window);
        expect(storedMinutes).toHaveLength(59);

        const eachOnItsOwn: Map<string, AggregatedResult> =
          await readEachRowOnItsOwn({
            names: PAGE_OF_NAMES,
            scope: tabCase.scope,
            window,
          });
        const together: Map<string, AggregatedResult> =
          await readThePageTogether({
            names: PAGE_OF_NAMES,
            scope: tabCase.scope,
            window,
          });

        for (const name of PAGE_OF_NAMES) {
          const expected: Array<Point> = pointsOf(eachOnItsOwn.get(name));
          // A point in each of them, as the row's own request read it.
          expect(
            expected.map((point: Point): string => {
              return point.time;
            }),
          ).toEqual(storedMinutes);
          expect(pointsOf(together.get(name))).toEqual(expected);
        }
      });

      test("a row reads its own entity's series alone", async () => {
        const window: InBetween<Date> = pastHour();
        const together: Map<string, AggregatedResult> =
          await readThePageTogether({
            names: PAGE_OF_NAMES,
            scope: tabCase.scope,
            window,
          });

        // A whole stored minute, well inside the window.
        const minute: number = 30;
        const minuteStart: string = new Date(
          NEWEST_MINUTE_IN_MS - minute * MINUTE_IN_MS,
        ).toISOString();

        PAGE_OF_NAMES.forEach((name: string, nameIndex: number) => {
          const values: Array<number> = [0, 1].map((series: number) => {
            return valueOf({
              entity: tabCase.entity,
              nameIndex,
              minute,
              series,
            });
          });
          const sum: number = values[0]! + values[1]!;
          const point: Point | undefined = pointsOf(together.get(name)).find(
            (candidate: Point): boolean => {
              return candidate.time === minuteStart;
            },
          );

          expect(point).toEqual({
            time: minuteStart,
            value:
              aggregationOf(name) === MetricsAggregationType.Sum
                ? sum
                : sum / 2,
          });
        });
      });

      if (tabCase.rollup) {
        test("the batched read still comes from the entity's rollup", async () => {
          const read: { statements: Array<string> } = await statementsOf(() => {
            return readThePageTogether({
              names: PAGE_OF_NAMES,
              scope: tabCase.scope,
              window: pastHour(),
            });
          });

          const aggregates: Array<string> = read.statements.filter(
            (statement: string): boolean => {
              return statement.includes("GROUP BY");
            },
          );
          expect(aggregates.length).toBeGreaterThan(0);
          for (const statement of aggregates.filter((candidate: string) => {
            return !candidate.includes("any(metricPointType)");
          })) {
            expect(statement).toContain(`.MetricItemAggMV1m${tabCase.rollup}`);
            expect(statement).toContain("name");
          }
        });
      }

      /*
       * A page with a histogram among its rows is read from the raw rows as
       * a whole (#12432), where a row's own read came from its tab's rollup
       * (a host's, a cluster's). The two hold the same whole minutes and
       * part on the minute the window starts in: a rollup reads its buckets
       * from the window's start on, so leaves that minute out, where the raw
       * rows hold its points from the window's start. A row read with the
       * histogram had a point more whenever the window started before that
       * minute's points, ten seconds in here: a run in six, when the window
       * ended at the clock. The suite's now is half a minute in, after them,
       * but a reader's window starts anywhere, so each row is held to its
       * own read over the minutes wholly in the window, every one of them
       * stored.
       */
      test("a page with a histogram among its rows reads each row's whole minutes as its own request did", async () => {
        const names: Array<string> = [HISTOGRAM_NAME, ...PAGE_OF_NAMES];
        const window: InBetween<Date> = pastHour();
        const wholeMinutes: Array<string> = storedMinutesWhollyIn(window);
        // All of the hour's but the one it starts in.
        expect(wholeMinutes).toHaveLength(59);
        const ofWholeMinutes: (points: Array<Point>) => Array<Point> = (
          points: Array<Point>,
        ): Array<Point> => {
          return points.filter((point: Point): boolean => {
            return wholeMinutes.includes(point.time);
          });
        };

        const eachOnItsOwn: Map<string, AggregatedResult> =
          await readEachRowOnItsOwn({ names, scope: tabCase.scope, window });
        const together: Map<string, AggregatedResult> =
          await readThePageTogether({ names, scope: tabCase.scope, window });

        for (const name of names) {
          const expected: Array<Point> = ofWholeMinutes(
            pointsOf(eachOnItsOwn.get(name)),
          );
          expect(
            expected.map((point: Point): string => {
              return point.time;
            }),
          ).toEqual(wholeMinutes);
          expect(ofWholeMinutes(pointsOf(together.get(name)))).toEqual(
            expected,
          );
        }
      });
    },
  );
});

describe("The entity-scoped sparklines' ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
