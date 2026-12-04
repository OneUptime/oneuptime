import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import Span, { SpanKind } from "Common/Models/AnalyticsModels/Span";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import MetricService from "Common/Server/Services/MetricService";
import SpanService from "Common/Server/Services/SpanService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { MESSAGE_QUEUE_DISCOVERY_METRIC_NAMES } from "Common/Server/Utils/Telemetry/MessageQueueDiscovery";
import {
  ClientSpanDependencyRow,
  DependencyQueryWindow,
  SERVICE_GRAPH_REQUEST_FAILED_METRIC,
  SERVICE_GRAPH_REQUEST_TOTAL_METRIC,
  ServiceGraphMetricRow,
  TraceLinkedDependencyRow,
  buildClientSpanDependencySql,
  buildServiceGraphMetricSql,
  buildTraceLinkedDependencySql,
} from "Common/Server/Utils/Telemetry/ServiceDependencyDiscovery";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import {
  ServiceDependencyTimeseriesSqlParams,
  buildServiceDependencyTimeseriesCountSql,
  buildServiceDependencyTimeseriesSql,
} from "../../../../FeatureSet/BaseAPI/API/ServiceDependencyTimeseries";
import { findProjectsWithRecentTelemetry } from "../../../../FeatureSet/Workers/Jobs/TelemetryEntity/ComputeServiceDependencies";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock("../../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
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

/*
 * ------------------------------------------------------------------
 * The service dependency queries read the ClickHouse database
 * CLICKHOUSE_DATABASE names, on a real ClickHouse server (#12647).
 *
 * The service dependency job's project scans, the dependency timeseries
 * API, and the client-span dependency, message queue and database endpoint
 * discovery queries named their tables in the `oneuptime` database
 * (`oneuptime.SpanItemV3`). Every other read names a table without a
 * database, so it reads the one the connection opens: CLICKHOUSE_DATABASE.
 * On a server whose CLICKHOUSE_DATABASE is anything else, they read another
 * database. Where there is no `oneuptime` database, they failed every time:
 * the job's project scan, so the job found no project, and the edge history
 * the Service Map charts.
 *
 * Here the services' connection opens a database of this suite's own, as a
 * server's opens CLICKHOUSE_DATABASE, on a server with no `oneuptime`
 * database. Each statement runs as the job or the API sends it, through
 * the same service, and reads the spans and metrics written there.
 * The other ClickHouse suites in Tests/Workers/Jobs/TelemetryEntity/ run
 * the client-span, database endpoint and message queue queries the same way.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/Jobs/TelemetryEntity/DependencyQueriesOwnDatabaseClickhouse.test.ts
 *
 * The App Test workflow provides the server; the guard at the bottom fails
 * the run there if it ever goes missing.
 * ------------------------------------------------------------------
 */

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

// Never `oneuptime`: the database CLICKHOUSE_DATABASE would name instead.
const database: string = `dependency_queries_own_database_test_${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;

// One whole minute, five minutes ago: every span and point is in it.
const CALL_MINUTE: Date = new Date(
  Math.floor(Date.now() / MINUTE) * MINUTE - 5 * MINUTE,
);
const WINDOW_START: Date = new Date(CALL_MINUTE.getTime() - 10 * MINUTE);
const WINDOW_END: Date = new Date(CALL_MINUTE.getTime() + 2 * MINUTE);

const START_SQL: string = `toDateTime64('${OneUptimeDate.toClickhouseDateTime64(WINDOW_START)}', 9)`;
const END_SQL: string = `toDateTime64('${OneUptimeDate.toClickhouseDateTime64(WINDOW_END)}', 9)`;

// A project with spans; one with service graph metrics; one with a broker's.
const SPAN_PROJECT: string = "12647000-0000-4000-8000-00000000000a";
const SERVICE_GRAPH_PROJECT: string = "12647000-0000-4000-8000-00000000000b";
const BROKER_PROJECT: string = "12647000-0000-4000-8000-00000000000c";

const CALLER: string = "12647000-0000-4000-8000-0000000000c1";
const CALLEE: string = "12647000-0000-4000-8000-0000000000c2";

const retentionDate: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
);

interface SpanFixture {
  service: string;
  kind: SpanKind;
  traceId: string;
  spanId: string;
  parentSpanId?: string;
  secondsIn: number;
  durationMs: number;
  statusCode?: number;
  attributes?: Record<string, string>;
}

const SPANS: Array<SpanFixture> = [
  // Two calls from the caller to the callee: the first answered with an error.
  {
    service: CALLER,
    kind: SpanKind.Client,
    traceId: "t1",
    spanId: "s1",
    secondsIn: 5,
    durationMs: 6,
    attributes: { "http.request.method": "GET", "server.address": "callee" },
  },
  {
    service: CALLEE,
    kind: SpanKind.Server,
    traceId: "t1",
    spanId: "s2",
    parentSpanId: "s1",
    secondsIn: 5,
    durationMs: 2,
    statusCode: 2,
  },
  {
    service: CALLER,
    kind: SpanKind.Client,
    traceId: "t2",
    spanId: "s3",
    secondsIn: 20,
    durationMs: 6,
    attributes: { "http.request.method": "GET", "server.address": "callee" },
  },
  {
    service: CALLEE,
    kind: SpanKind.Server,
    traceId: "t2",
    spanId: "s4",
    parentSpanId: "s3",
    secondsIn: 20,
    durationMs: 4,
    statusCode: 1,
  },
  // A call to a database no instrumented service answers.
  {
    service: CALLER,
    kind: SpanKind.Client,
    traceId: "t3",
    spanId: "s5",
    secondsIn: 30,
    durationMs: 3,
    attributes: {
      "db.system.name": "postgresql",
      "db.namespace": "orders",
      "server.address": "orders-db.internal",
      "server.port": "5432",
    },
  },
];

function spanRow(fixture: SpanFixture): JSONObject {
  const start: Date = new Date(
    CALL_MINUTE.getTime() + fixture.secondsIn * 1000,
  );
  const end: Date = new Date(start.getTime() + fixture.durationMs);
  const attributes: Record<string, string> = fixture.attributes || {};

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: SPAN_PROJECT,
    primaryEntityId: fixture.service,
    primaryEntityType: ServiceType.OpenTelemetry,
    startTime: OneUptimeDate.toClickhouseDateTime64(start),
    endTime: OneUptimeDate.toClickhouseDateTime64(end),
    startTimeUnixNano: String(start.getTime() * 1000000),
    endTimeUnixNano: String(end.getTime() * 1000000),
    durationUnixNano: String(fixture.durationMs * 1000000),
    traceId: fixture.traceId,
    spanId: fixture.spanId,
    parentSpanId: fixture.parentSpanId || "",
    name: "call",
    kind: fixture.kind,
    statusCode: fixture.statusCode || 0,
    statusMessage: "",
    attributes: attributes,
    attributeKeys: Object.keys(attributes),
    events: "[]",
    retentionDate: retentionDate,
  };
}

interface MetricFixture {
  projectId: string;
  name: string;
  secondsIn: number;
  value: number;
  attributes: Record<string, string>;
}

const SERVICE_GRAPH_SERIES: Record<string, string> = {
  client: "frontend",
  server: "checkout",
};

const METRICS: Array<MetricFixture> = [
  // Cumulative counters: 15 requests in the window, 2 of them failed.
  {
    projectId: SERVICE_GRAPH_PROJECT,
    name: SERVICE_GRAPH_REQUEST_TOTAL_METRIC,
    secondsIn: 10,
    value: 10,
    attributes: SERVICE_GRAPH_SERIES,
  },
  {
    projectId: SERVICE_GRAPH_PROJECT,
    name: SERVICE_GRAPH_REQUEST_TOTAL_METRIC,
    secondsIn: 40,
    value: 25,
    attributes: SERVICE_GRAPH_SERIES,
  },
  {
    projectId: SERVICE_GRAPH_PROJECT,
    name: SERVICE_GRAPH_REQUEST_FAILED_METRIC,
    secondsIn: 10,
    value: 1,
    attributes: SERVICE_GRAPH_SERIES,
  },
  {
    projectId: SERVICE_GRAPH_PROJECT,
    name: SERVICE_GRAPH_REQUEST_FAILED_METRIC,
    secondsIn: 40,
    value: 3,
    attributes: SERVICE_GRAPH_SERIES,
  },
  // A broker's metric, in a project nothing sends spans to.
  {
    projectId: BROKER_PROJECT,
    name: MESSAGE_QUEUE_DISCOVERY_METRIC_NAMES[0]!,
    secondsIn: 30,
    value: 7,
    attributes: {},
  },
];

function metricRow(fixture: MetricFixture): JSONObject {
  const time: Date = new Date(CALL_MINUTE.getTime() + fixture.secondsIn * 1000);

  return {
    _id: ObjectID.generateTimeOrdered().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: fixture.projectId,
    primaryEntityId: CALLER,
    primaryEntityType: ServiceType.OpenTelemetry,
    name: fixture.name,
    time: OneUptimeDate.toClickhouseDateTime64(time),
    timeUnixNano: String(time.getTime() * 1000000),
    metricPointType: "Sum",
    aggregationTemporality: "Cumulative",
    isMonotonic: true,
    attributes: fixture.attributes,
    attributeKeys: Object.keys(fixture.attributes),
    value: fixture.value,
    retentionDate: retentionDate,
  };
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
    query: `CREATE TABLE ${database}.${model.tableName} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
    query_params: columns.query_params,
  });
}

interface ServiceConnection {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
}

type ConnectedService = typeof MetricService | typeof SpanService;

function connectionOf(service: ConnectedService): ServiceConnection {
  return {
    database: service.database,
    databaseClient: service.databaseClient,
    ingestDatabase: service.ingestDatabase,
    ingestDatabaseClient: service.ingestDatabaseClient,
  };
}

// The rows a statement reads, run through a service as the job and the API run it.
async function rowsOf<T>(
  service: ConnectedService,
  sql: string,
): Promise<Array<T>> {
  const result: { json: () => Promise<{ data: Array<T> }> } =
    (await service.executeQuery(sql)) as unknown as {
      json: () => Promise<{ data: Array<T> }>;
    };

  return (await result.json()).data;
}

const WINDOW: DependencyQueryWindow = {
  projectId: SPAN_PROJECT,
  startSql: START_SQL,
  endSql: END_SQL,
  maxEntrySpans: 1000,
  maxRows: 100,
};

// A row of the API's series, as ClickHouse answers it.
interface TimeseriesBucket {
  bucketStart: string;
  callCount: string;
  errorCount: string;
  avgDurationNano: string;
}

const TIMESERIES: ServiceDependencyTimeseriesSqlParams = {
  projectIdSql: SPAN_PROJECT,
  serviceTypeSql: ServiceType.OpenTelemetry,
  callerIdSql: CALLER,
  calleeIdSql: CALLEE,
  startSql: START_SQL,
  endSql: END_SQL,
};

integration(
  "The service dependency queries against ClickHouse, in a database not named oneuptime",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let originalMetric: ServiceConnection | undefined;
    let originalSpan: ServiceConnection | undefined;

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
        request_timeout: 60000,
      };

      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      await createTable(client, clickhouse, Metric);
      await createTable(client, clickhouse, Span);

      originalMetric = connectionOf(MetricService);
      originalSpan = connectionOf(SpanService);

      for (const service of [
        MetricService,
        SpanService,
      ] as Array<ConnectedService>) {
        service.database = clickhouse;
        service.databaseClient = client;
        service.ingestDatabase = clickhouse;
        service.ingestDatabaseClient = client;
      }

      await SpanService.insertJsonRows(SPANS.map(spanRow), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
      await MetricService.insertJsonRows(METRICS.map(metricRow), {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });
    });

    afterAll(async (): Promise<void> => {
      if (originalMetric) {
        Object.assign(MetricService, originalMetric);
      }

      if (originalSpan) {
        Object.assign(SpanService, originalSpan);
      }

      if (client) {
        await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }
    });

    test("the server has no oneuptime database, and the connection opens this suite's own", async () => {
      const databases: Array<{ name: string }> = await rowsOf<{
        name: string;
      }>(SpanService, "SELECT name FROM system.databases");

      expect(
        databases.map((row: { name: string }): string => {
          return row.name;
        }),
      ).not.toContain("oneuptime");

      expect(
        await rowsOf<{ name: string }>(
          SpanService,
          "SELECT currentDatabase() AS name",
        ),
      ).toEqual([{ name: database }]);
    });

    test("the job finds every project with spans, service graph metrics or a broker's metrics", async () => {
      const projects: Array<string> = await findProjectsWithRecentTelemetry({
        startSql: START_SQL,
        endSql: END_SQL,
      });

      expect(projects).toEqual([
        SPAN_PROJECT,
        SERVICE_GRAPH_PROJECT,
        BROKER_PROJECT,
      ]);
    });

    test("the job reads the calls a trace links, from caller to callee", async () => {
      const rows: Array<TraceLinkedDependencyRow> =
        await rowsOf<TraceLinkedDependencyRow>(
          SpanService,
          buildTraceLinkedDependencySql(WINDOW),
        );

      expect(
        rows.map((row: TraceLinkedDependencyRow): Array<unknown> => {
          return [
            row.callerServiceId,
            row.calleeServiceId,
            Number(row.callCount),
            Number(row.errorCount),
            Number(row.avgDurationNano),
          ];
        }),
      ).toEqual([[CALLER, CALLEE, 2, 1, 3000000]]);
    });

    test("the job reads the calls no instrumented service answers", async () => {
      const rows: Array<ClientSpanDependencyRow> =
        await rowsOf<ClientSpanDependencyRow>(
          SpanService,
          buildClientSpanDependencySql(WINDOW),
        );

      expect(
        rows.map((row: ClientSpanDependencyRow): Array<unknown> => {
          return [
            row.callerServiceId,
            row.dbSystem,
            row.dbNamespace,
            row.serverAddress,
          ];
        }),
      ).toEqual([[CALLER, "postgresql", "orders", "orders-db.internal"]]);
    });

    test("the job reads the service graph's counters", async () => {
      const rows: Array<ServiceGraphMetricRow> =
        await rowsOf<ServiceGraphMetricRow>(
          MetricService,
          buildServiceGraphMetricSql({
            projectId: SERVICE_GRAPH_PROJECT,
            startSql: START_SQL,
            endSql: END_SQL,
            maxRows: 100,
          }),
        );

      expect(
        rows.map((row: ServiceGraphMetricRow): Array<unknown> => {
          return [
            row.client,
            row.server,
            Number(row.requestCount),
            Number(row.failedCount),
          ];
        }),
      ).toEqual([["frontend", "checkout", 15, 2]]);
    });

    test("the API counts both sides of an edge, and charts its calls by minute", async () => {
      expect(
        (
          await rowsOf<{ callerCount: string; calleeCount: string }>(
            SpanService,
            buildServiceDependencyTimeseriesCountSql(TIMESERIES),
          )
        ).map(
          (row: {
            callerCount: string;
            calleeCount: string;
          }): Array<number> => {
            return [Number(row.callerCount), Number(row.calleeCount)];
          },
        ),
      ).toEqual([[3, 2]]);

      const buckets: Array<TimeseriesBucket> = await rowsOf<TimeseriesBucket>(
        SpanService,
        buildServiceDependencyTimeseriesSql({
          ...TIMESERIES,
          bucketSeconds: 60,
        }),
      );

      // The bucket's start to the second, as the spans were written.
      expect(
        buckets.map((bucket: TimeseriesBucket): Array<unknown> => {
          return [
            bucket.bucketStart.substring(0, 19),
            Number(bucket.callCount),
            Number(bucket.errorCount),
            Number(bucket.avgDurationNano),
          ];
        }),
      ).toEqual([
        [OneUptimeDate.toClickhouseDateTime(CALL_MINUTE), 2, 1, 3000000],
      ]);
    });
  },
);

describe("Service dependency queries' own-database ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
