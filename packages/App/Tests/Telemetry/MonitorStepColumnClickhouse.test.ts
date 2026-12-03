import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { ClickHouseSettings } from "Common/Server/Services/AnalyticsDatabaseService";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import AnalyticsTableColumn from "Common/Types/AnalyticsDatabase/TableColumn";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import {
  CRITERIA_FILTER_KEY_ATTRIBUTE,
  CRITERIA_FILTER_MATCH_METRIC_NAME,
} from "Common/Types/Monitor/CriteriaFilterMatchHistory";
import MonitorMetricType from "Common/Types/Monitor/MonitorMetricType";
import { MONITOR_STEP_ID_COLUMN } from "Common/Types/Monitor/MonitorStepIdColumn";
import { MONITOR_STEP_ID_ATTRIBUTE } from "Common/Types/Monitor/MonitorStepSeries";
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
 * A STEP'S WINDOWS READ ITS COLUMN, IN A REAL CLICKHOUSE (#11581).
 *
 * The metric table gains monitorStepId, DEFAULT attributes['monitorStepId'],
 * and a monitor's windows of one step - the over-time window, the counted
 * window, the previous check - filter it instead of the attributes map. This
 * suite builds the metric table as an install has it before the upgrade
 * (the model's own columns without monitorStepId, behind a Distributed
 * table), with a monitor's checks among other series' rows, each batch a part
 * of its own, and shows:
 *
 *   - before the column, every read that names it is refused, reads the map
 *     instead, and hands back the rows it always did; a read that decodes
 *     the map anyway - for a disk, a probe it groups by or hands back -
 *     takes the step from it and never names the column;
 *   - AddMonitorStepIdToMetricTable adds the column, DEFAULT and all, to the
 *     local table and the wrapper without rewriting a part or queueing a
 *     mutation, and every old row reads its step through it; again, it
 *     changes nothing;
 *   - the reads whose step is all they take from the map then name the
 *     column, and every read hands back the same rows as the map read did,
 *     on both of ClickHouse's analyzers, before the old parts merge and
 *     after;
 *   - rows written as monitors write them (insertJsonRows) and as a create
 *     writes them (its "" sent as NULL) store their step, and a merge
 *     writes the old parts' out;
 *   - reading the column costs what a read with no step filter costs, a
 *     fraction of the map's bytes - and while the old parts are unmerged,
 *     what the map cost, never more;
 *   - a shard that lags the ALTER (the wrapper has the column, the local
 *     table not yet) is read through the map;
 *   - a wrapper that lost the DEFAULT stores "" for every insert, which the
 *     migration puts right.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server. CI's
 * has no Keeper, so the tables are MergeTree on the server's own `default`
 * cluster and ON CLUSTER is left out of the migration's statements; with
 * TEST_CLICKHOUSE_KEEPER=true, on a server started as Compose runs it
 * (Clickhouse/config.d/cluster.xml), it runs as well over a
 * ReplicatedMergeTree on the `oneuptime` cluster, ON CLUSTER and all:
 *
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18581 \
 *   TEST_CLICKHOUSE_KEEPER=true \
 *     npx jest Tests/Telemetry/MonitorStepColumnClickhouse.test.ts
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

// The cluster the migration's statements name, per layout (none on CI's server).
let mockOnClusterClause: string = "";

jest.mock("Common/Server/Utils/AnalyticsDatabase/ClusterConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/AnalyticsDatabase/ClusterConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    onClusterClause: (): string => {
      return mockOnClusterClause;
    },
  };
});

import MetricService from "Common/Server/Services/MetricService";
import AddMonitorStepIdToMetricTable from "../../FeatureSet/Workers/DataMigrations/AddMonitorStepIdToMetricTable";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];
const hasKeeper: boolean = process.env["TEST_CLICKHOUSE_KEEPER"] === "true";

jest.setTimeout(600000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const RUN: string = `${process.pid}_${Date.now()}`;

const MINUTE: number = 60 * 1000;

/*
 * Yesterday at 12:30 UTC: always in the past, inside every row's retention,
 * and every minute of the fixture (12:00..12:31 UTC, including the +1m write)
 * stays inside one daily partition (`toYYYYMMDD(time)`). Anchoring to
 * `Date.now() - 60m` split the fixture across two daily partitions whenever CI
 * ran near 01:00 UTC, shifting `ONE_STEP_MONITOR` past the midpoint of its
 * single 8,192-row granule where ClickHouse's `MergeTreeRangeReader` stops
 * skipping trailing non-matching rows of post-PREWHERE columns.
 */
const NOW: Date = new Date();
const END: Date = new Date(
  Date.UTC(
    NOW.getUTCFullYear(),
    NOW.getUTCMonth(),
    NOW.getUTCDate() - 1,
    12,
    30,
    0,
    0,
  ),
);
const WINDOW_START: Date = new Date(END.getTime() - 10 * MINUTE);

const PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000001158a1",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000001158a2",
);
// A Website monitor of one step, checked from two probes.
const ONE_STEP_MONITOR: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000001158b1",
);
const ONE_STEP: string = "0192f1a0-0000-7000-8000-0000001158c1";
// An API monitor of two steps.
const TWO_STEP_MONITOR: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000001158b2",
);
const FIRST_STEP: string = "0192f1a0-0000-7000-8000-0000001158c2";
const SECOND_STEP: string = "0192f1a0-0000-7000-8000-0000001158c3";
// A server with two disks.
const SERVER_MONITOR: ObjectID = new ObjectID(
  "0192f1a0-0000-7000-8000-0000001158b3",
);
const SERVER_STEP: string = "0192f1a0-0000-7000-8000-0000001158c4";
const PROBE_A: string = "0192f1a0-0000-7000-8000-0000001158d1";
const PROBE_B: string = "0192f1a0-0000-7000-8000-0000001158d2";
const FILTER_KEY: string = "5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0c";

const inThirtyDays: string = OneUptimeDate.toClickhouseDateTime(
  OneUptimeDate.addRemoveDays(new Date(), 30),
);

interface CheckRow {
  monitorId: ObjectID;
  metricName: string;
  minutesBeforeEnd: number;
  value: number | null;
  attributes: Record<string, string>;
}

// A check's row, as MonitorMetricUtil writes it: to the second, no step column.
function checkRow(row: CheckRow): JSONObject {
  const at: Date = new Date(END.getTime() - row.minutesBeforeEnd * MINUTE);
  const attributes: Record<string, string> = {
    monitorId: row.monitorId.toString(),
    projectId: PROJECT_ID.toString(),
    monitorName: "Checkout",
    ...row.attributes,
  };

  return {
    _id: ObjectID.generate().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(at),
    projectId: PROJECT_ID.toString(),
    primaryEntityId: row.monitorId.toString(),
    primaryEntityType: "Monitor",
    name: row.metricName,
    metricPointType: "Sum",
    time: OneUptimeDate.toClickhouseDateTime(at),
    timeUnixNano: String(at.getTime() * 1000000),
    attributes: attributes,
    attributeKeys: Object.keys(attributes).sort(),
    entityKeys: [],
    value: row.value,
    retentionDate: inThirtyDays,
  };
}

// A batch of checks: every series' check of each minute of `minutes`.
function checks(minutes: Array<number>): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (const minute of minutes) {
    rows.push(
      // Probe A names the step; probe B's rows before five minutes ago do not.
      checkRow({
        monitorId: ONE_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        minutesBeforeEnd: minute,
        value: 100 + minute,
        attributes: { probeId: PROBE_A, [MONITOR_STEP_ID_ATTRIBUTE]: ONE_STEP },
      }),
      checkRow({
        monitorId: ONE_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        minutesBeforeEnd: minute,
        value: 200 + minute,
        attributes:
          minute < 5
            ? { probeId: PROBE_B, [MONITOR_STEP_ID_ATTRIBUTE]: ONE_STEP }
            : { probeId: PROBE_B },
      }),
      checkRow({
        monitorId: ONE_STEP_MONITOR,
        metricName: MonitorMetricType.IsOnline,
        minutesBeforeEnd: minute,
        value: minute % 4 === 0 ? 0 : 1,
        attributes: { probeId: PROBE_A, [MONITOR_STEP_ID_ATTRIBUTE]: ONE_STEP },
      }),
      // Each step of the monitor of two: a fast page and a slow one.
      checkRow({
        monitorId: TWO_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        minutesBeforeEnd: minute,
        value: 10 + minute,
        attributes: {
          probeId: PROBE_A,
          [MONITOR_STEP_ID_ATTRIBUTE]: FIRST_STEP,
        },
      }),
      checkRow({
        monitorId: TWO_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        minutesBeforeEnd: minute,
        value: 900 + minute,
        attributes: {
          probeId: PROBE_A,
          [MONITOR_STEP_ID_ATTRIBUTE]: SECOND_STEP,
        },
      }),
      // A server's two disks.
      ...["/", "/data"].map((diskPath: string): JSONObject => {
        return checkRow({
          monitorId: SERVER_MONITOR,
          metricName: MonitorMetricType.DiskUsagePercent,
          minutesBeforeEnd: minute,
          value: diskPath === "/" ? 40 : 70 + minute / 10,
          attributes: {
            diskPath: diskPath,
            [MONITOR_STEP_ID_ATTRIBUTE]: SERVER_STEP,
          },
        });
      }),
      // A body check's match history from each probe.
      checkRow({
        monitorId: ONE_STEP_MONITOR,
        metricName: CRITERIA_FILTER_MATCH_METRIC_NAME,
        minutesBeforeEnd: minute,
        value: minute % 3 === 0 ? 0 : 1,
        attributes: {
          probeId: minute % 2 === 0 ? PROBE_A : PROBE_B,
          [CRITERIA_FILTER_KEY_ATTRIBUTE]: FILTER_KEY,
          [MONITOR_STEP_ID_ATTRIBUTE]: ONE_STEP,
        },
      }),
    );
  }

  return rows;
}

// Minutes 0 to 30, each batch of ten a part of its own.
const OLD_BATCHES: Array<Array<number>> = [
  [21, 22, 23, 24, 25, 26, 27, 28, 29, 30],
  [11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
  [6, 7, 8, 9, 10],
  [0, 1, 2, 3, 4, 5],
];

/*
 * One window read of every kind a step is read with, and one that reads no
 * step, each with the attributes its caller sends.
 */
interface WindowRead {
  name: string;
  read: () => Promise<Array<unknown>>;
  /*
   * Whether the step is all it takes from the map, so it names the column:
   * a read that decodes the map for anything else takes the step from it.
   */
  readsStepColumn: boolean;
  // Rows it hands back on the fixtures above.
  expectedCount: number;
}

function sortedJson(rows: Array<unknown>): Array<string> {
  return rows
    .map((row: unknown): string => {
      const json: JSONObject =
        row instanceof AnalyticsBaseModel
          ? (row.toJSON() as JSONObject)
          : (row as JSONObject);

      return JSON.stringify(json, Object.keys(json).sort());
    })
    .sort();
}

const READS: Array<WindowRead> = [
  {
    // As EvaluateOverTime reads it: each row's time and value, nothing else.
    name: "an over-time window of a monitor of one step: its rows and those that name none",
    read: (): Promise<Array<unknown>> => {
      return MetricService.readMonitorWindowRows({
        projectId: PROJECT_ID,
        monitorId: ONE_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        windowStart: WINDOW_START,
        windowEnd: END,
        attributes: { [MONITOR_STEP_ID_ATTRIBUTE]: [ONE_STEP, ""] },
        limit: 10000,
      });
    },
    readsStepColumn: true,
    expectedCount: 22,
  },
  {
    name: "an over-time window of one step of a monitor of several",
    read: (): Promise<Array<unknown>> => {
      return MetricService.readMonitorWindowRows({
        projectId: PROJECT_ID,
        monitorId: TWO_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        windowStart: WINDOW_START,
        windowEnd: END,
        attributes: { [MONITOR_STEP_ID_ATTRIBUTE]: [SECOND_STEP] },
        limit: 10000,
      });
    },
    readsStepColumn: true,
    expectedCount: 11,
  },
  {
    // The map is read for the disk: the step comes from it too.
    name: "an over-time window of a disk, within its step",
    read: (): Promise<Array<unknown>> => {
      return MetricService.readMonitorWindowRows({
        projectId: PROJECT_ID,
        monitorId: SERVER_MONITOR,
        metricName: MonitorMetricType.DiskUsagePercent,
        windowStart: WINDOW_START,
        windowEnd: END,
        attributes: {
          diskPath: "/data",
          [MONITOR_STEP_ID_ATTRIBUTE]: [SERVER_STEP],
        },
        limit: 10000,
      });
    },
    readsStepColumn: false,
    expectedCount: 11,
  },
  {
    // Grouped by the probe, from the map: the step comes from it too.
    name: "a counted window of a step, per probe",
    read: (): Promise<Array<unknown>> => {
      return MetricService.summarizeMonitorChecks({
        projectId: PROJECT_ID,
        monitorId: ONE_STEP_MONITOR,
        metricName: MonitorMetricType.IsOnline,
        windowStart: new Date(END.getTime() - 30 * MINUTE),
        windowEnd: END,
        attributes: { [MONITOR_STEP_ID_ATTRIBUTE]: [ONE_STEP, ""] },
        groupByAttributeKeys: ["probeId"],
        condition: { comparison: "ne", threshold: 1 },
      });
    },
    readsStepColumn: false,
    expectedCount: 1,
  },
  {
    /*
     * Grouped by nothing, over a step one probe checks: its checks' times
     * differ, so the order the changes are counted in is the read's own.
     */
    name: "a counted window of a step, grouped by nothing",
    read: (): Promise<Array<unknown>> => {
      return MetricService.summarizeMonitorChecks({
        projectId: PROJECT_ID,
        monitorId: TWO_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        windowStart: new Date(END.getTime() - 30 * MINUTE),
        windowEnd: END,
        attributes: { [MONITOR_STEP_ID_ATTRIBUTE]: [SECOND_STEP] },
        groupByAttributeKeys: [],
        condition: { comparison: "gt", threshold: 915 },
      });
    },
    readsStepColumn: true,
    expectedCount: 1,
  },
  {
    // Grouped by the probe, from the map: the step comes from it too.
    name: "a previous check of each step of a monitor of several",
    read: (): Promise<Array<unknown>> => {
      return MetricService.readPreviousMonitorChecks({
        projectId: PROJECT_ID,
        monitorId: TWO_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        windowStart: WINDOW_START,
        before: END,
        attributes: { [MONITOR_STEP_ID_ATTRIBUTE]: [FIRST_STEP] },
        groupByAttributeKeys: ["probeId"],
      });
    },
    readsStepColumn: false,
    expectedCount: 1,
  },
  {
    name: "a previous check of a step, grouped by nothing",
    read: (): Promise<Array<unknown>> => {
      return MetricService.readPreviousMonitorChecks({
        projectId: PROJECT_ID,
        monitorId: TWO_STEP_MONITOR,
        metricName: MonitorMetricType.ResponseTime,
        windowStart: WINDOW_START,
        before: END,
        attributes: { [MONITOR_STEP_ID_ATTRIBUTE]: [SECOND_STEP] },
        groupByAttributeKeys: [],
      });
    },
    readsStepColumn: true,
    expectedCount: 1,
  },
  {
    name: "a match history, by its filter key alone",
    read: (): Promise<Array<unknown>> => {
      return MetricService.readMonitorWindowRows({
        projectId: PROJECT_ID,
        monitorId: ONE_STEP_MONITOR,
        metricName: CRITERIA_FILTER_MATCH_METRIC_NAME,
        windowStart: WINDOW_START,
        windowEnd: END,
        attributes: { [CRITERIA_FILTER_KEY_ATTRIBUTE]: FILTER_KEY },
        readAttributeKeys: ["probeId"],
        limit: 10000,
      });
    },
    readsStepColumn: false,
    expectedCount: 11,
  },
];

interface WiredService {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
  migrationDatabase: ClickhouseDatabase;
  migrationDatabaseClient: ClickhouseClient | null;
  statementGenerator: StatementGenerator<Metric>;
}

interface Layout {
  label: string;
  cluster: string;
  replicated: boolean;
  onCluster: string;
}

const LAYOUTS: Array<Layout> = [
  {
    label: "a Distributed table over a MergeTree, as CI's server holds it",
    cluster: "default",
    replicated: false,
    onCluster: "",
  },
  ...(hasKeeper
    ? [
        {
          label:
            "a Distributed table over a ReplicatedMergeTree, as a OneUptime cluster stores it",
          cluster: "oneuptime",
          replicated: true,
          onCluster: " ON CLUSTER 'oneuptime'",
        },
      ]
    : []),
];

interface ReadCost {
  readRows: number;
  readBytes: number;
}

interface PartState {
  name: string;
  modified: string;
}

integration("a step's windows read its column, in a real ClickHouse", () => {
  describe.each(LAYOUTS)("in $label", (layout: Layout) => {
    const database: string = `monitor_step_column_${layout.cluster}_${RUN}`;
    const service: WiredService = MetricService as unknown as WiredService;
    const model: Metric = new Metric();
    const localTable: string = `${model.tableName}Local`;

    let options: ClickHouseClientConfigOptions;
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let saved: WiredService;
    let measureSettings: ClickHouseSettings = {};

    // The rows every read handed back before the column, through the map.
    const before: Map<string, Array<string>> = new Map();

    async function rowsOf<T>(
      query: string,
      queryParams: Record<string, unknown> = {},
    ): Promise<Array<T>> {
      const result: { json: () => Promise<unknown> } = await client.query({
        query: query,
        query_params: queryParams,
        format: "JSONEachRow",
      });

      return (await result.json()) as Array<T>;
    }

    async function scalar(query: string): Promise<number> {
      const found: Array<{ n: string | number }> = await rowsOf<{
        n: string | number;
      }>(query);

      return Number(found[0]?.n);
    }

    // Wires MetricService - reads, inserts, migrations, DDL - to `target`.
    function wire(
      target: ClickhouseDatabase,
      targetClient: ClickhouseClient,
    ): void {
      service.database = target;
      service.databaseClient = targetClient;
      service.ingestDatabase = target;
      service.ingestDatabaseClient = targetClient;
      service.migrationDatabase = target;
      service.migrationDatabaseClient = targetClient;
      service.statementGenerator = new StatementGenerator<Metric>({
        modelType: Metric,
        database: target,
      });
    }

    function engineFor(db: string, table: string): string {
      return layout.replicated
        ? `ReplicatedMergeTree('/clickhouse/tables/${db}/${table}', 'r1')`
        : "MergeTree";
    }

    /*
     * The metric table as an install has it before the upgrade: the model's
     * own columns, keys and partitions without monitorStepId, and the
     * Distributed table in front of it.
     */
    async function createTablesWithoutColumn(db: string): Promise<void> {
      const columns: Statement = new StatementGenerator<Metric>({
        modelType: Metric,
        database: clickhouse,
      }).toColumnsCreateStatement(
        model.tableColumns.filter((column: AnalyticsTableColumn): boolean => {
          return column.key !== MONITOR_STEP_ID_COLUMN;
        }),
      );

      await client.command({
        query: `CREATE TABLE ${db}.${localTable} (${columns.query}) ENGINE = ${engineFor(db, localTable)} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });
      await client.command({
        query: `CREATE TABLE ${db}.${model.tableName} AS ${db}.${localTable} ENGINE = Distributed('${layout.cluster}', ${db}, ${localTable}, ${model.shardingKey})`,
      });
    }

    async function columnDefault(
      db: string,
      table: string,
    ): Promise<{ kind: string; expression: string } | null> {
      const found: Array<{ kind: string; expression: string }> = await rowsOf<{
        kind: string;
        expression: string;
      }>(
        "SELECT default_kind AS kind, default_expression AS expression FROM system.columns WHERE database = {db:String} AND table = {table:String} AND name = {name:String}",
        { db: db, table: table, name: MONITOR_STEP_ID_COLUMN },
      );

      return found[0] || null;
    }

    async function activeParts(): Promise<Array<PartState>> {
      return rowsOf<PartState>(
        "SELECT name, toString(modification_time) AS modified FROM system.parts WHERE database = {db:String} AND table = {table:String} AND active ORDER BY name",
        { db: database, table: localTable },
      );
    }

    // The active parts that hold the column, rather than read it from the map.
    async function partsHoldingColumn(): Promise<Array<string>> {
      return (
        await rowsOf<{ name: string }>(
          "SELECT DISTINCT name FROM system.parts_columns WHERE database = {db:String} AND table = {table:String} AND active AND column = {column:String} ORDER BY name",
          { db: database, table: localTable, column: MONITOR_STEP_ID_COLUMN },
        )
      ).map((part: { name: string }): string => {
        return part.name;
      });
    }

    async function rowsWhereColumnIsNotTheMap(): Promise<number> {
      return scalar(
        `SELECT count() AS n FROM ${database}.${localTable} WHERE ${MONITOR_STEP_ID_COLUMN} != attributes['${MONITOR_STEP_ID_ATTRIBUTE}']`,
      );
    }

    // Every statement a read sends, captured as it is sent and run as usual.
    async function statementsOf(
      read: () => Promise<unknown>,
    ): Promise<Array<Statement>> {
      const sent: Array<Statement> = [];
      const executeQuery: typeof MetricService.executeQuery =
        MetricService.executeQuery.bind(MetricService);

      const spy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(MetricService, "executeQuery")
        .mockImplementation((async (
          statement: Statement,
          ...rest: Array<never>
        ) => {
          sent.push(statement);
          return executeQuery(statement, ...rest);
        }) as never);

      try {
        await read();
      } finally {
        spy.mockRestore();
      }

      return sent;
    }

    function namesColumn(statement: Statement): boolean {
      return statement.query.includes(` AND ${MONITOR_STEP_ID_COLUMN} `);
    }

    // Reads `read` through the map, as reads were sent before the column.
    async function readThroughMap(
      read: () => Promise<Array<unknown>>,
    ): Promise<Array<unknown>> {
      MetricService.monitorStepColumn.markRefused(
        new Error("held to the map for the comparison"),
      );

      try {
        return await read();
      } finally {
        MetricService.monitorStepColumn.reset();
      }
    }

    async function withOlderAnalyzer<T>(read: () => Promise<T>): Promise<T> {
      const found: Array<{ name: string }> = await rowsOf<{ name: string }>(
        "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
      );
      const setting: string = found[0]!.name;
      const olderOptions: ClickHouseClientConfigOptions = {
        ...options,
        clickhouse_settings: { [setting]: 0 } as ClickHouseSettings,
      };
      const older: ClickhouseDatabase = new ClickhouseDatabase(olderOptions);
      const olderClient: ClickhouseClient = await older.connect(olderOptions);

      wire(older, olderClient);

      try {
        return await read();
      } finally {
        wire(clickhouse, client);
        await olderClient.close();
      }
    }

    /*
     * What one statement cost ClickHouse, from its own query log: every entry
     * of the read, the initial one and any it sent a shard.
     */
    async function costOf(statement: Statement): Promise<ReadCost> {
      const queryId: string = `monitor-step-column-${ObjectID.generate().toString()}`;

      const result: { json: () => Promise<unknown> } = await client.query({
        query: statement.query,
        query_params: statement.query_params,
        format: "JSONEachRow",
        query_id: queryId,
        clickhouse_settings: measureSettings,
      });
      await result.json();

      for (let attempt: number = 0; attempt < 100; attempt++) {
        await client.command({ query: "SYSTEM FLUSH LOGS" });

        const logged: Array<{
          readRows: string | number;
          readBytes: string | number;
          entries: string | number;
        }> = await rowsOf<{
          readRows: string | number;
          readBytes: string | number;
          entries: string | number;
        }>(
          "SELECT sum(read_rows) AS readRows, sum(read_bytes) AS readBytes, count() AS entries FROM system.query_log WHERE type = 'QueryFinish' AND (query_id = {id:String} OR initial_query_id = {id:String})",
          { id: queryId },
        );

        if (Number(logged[0]!.entries) > 0) {
          return {
            readRows: Number(logged[0]!.readRows),
            readBytes: Number(logged[0]!.readBytes),
          };
        }

        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 100);
        });
      }

      throw new Error(`No query_log entry for ${queryId}.`);
    }

    // The ten-minute window of the monitor of one step, three ways.
    async function windowCosts(): Promise<{
      column: ReadCost;
      map: ReadCost;
      noStepFilter: ReadCost;
    }> {
      const read: WindowRead = READS[0]!;
      const [columnStatement] = await statementsOf(read.read);
      const [mapStatement] = await statementsOf((): Promise<unknown> => {
        return readThroughMap(read.read);
      });
      const [noStepStatement] = await statementsOf((): Promise<unknown> => {
        return MetricService.readMonitorWindowRows({
          projectId: PROJECT_ID,
          monitorId: ONE_STEP_MONITOR,
          metricName: MonitorMetricType.ResponseTime,
          windowStart: WINDOW_START,
          windowEnd: END,
          limit: 10000,
        });
      });

      expect(namesColumn(columnStatement!)).toBe(true);
      expect(columnStatement!.query).not.toContain("attributes");
      expect(namesColumn(mapStatement!)).toBe(false);
      expect(noStepStatement!.query).not.toContain(MONITOR_STEP_ID_ATTRIBUTE);
      expect(noStepStatement!.query).not.toContain("attributes");

      return {
        column: await costOf(columnStatement!),
        map: await costOf(mapStatement!),
        noStepFilter: await costOf(noStepStatement!),
      };
    }

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      mockOnClusterClause = layout.onCluster;

      options = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: database,
        request_timeout: 240000,
      };

      // Connecting creates the database.
      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      // Measured without the query condition cache, so a repeat read is not cheaper for an earlier one.
      const conditionCache: number = await scalar(
        "SELECT count() AS n FROM system.settings WHERE name = 'use_query_condition_cache'",
      );
      measureSettings = (
        conditionCache > 0 ? { use_query_condition_cache: 0 } : {}
      ) as ClickHouseSettings;

      await createTablesWithoutColumn(database);

      // The monitors' checks, each batch a part, written before the column.
      for (const batch of OLD_BATCHES) {
        await client.insert({
          table: `${database}.${localTable}`,
          values: checks(batch),
          format: "JSONEachRow",
        });
      }

      /*
       * Other series' rows around them, written in the same minutes: 4,000
       * monitors checked every minute, with maps of the size telemetry sends -
       * about 450 bytes a row. Placing 60 noise monitors before
       * ONE_STEP_MONITOR and the other 3,940 after it (with the non-ResponseTime
       * metrics that sort before ResponseTime on OTHER_PROJECT_ID) keeps
       * ONE_STEP_MONITOR at a fixed ~1,988-row offset inside granule 0 (around
       * 25% into the ~8,061-row granule, immune to adaptive-granule drift
       * across earlier granules), surrounded by ~7,800 noise rows in the same
       * granule so both the map-vs-column and column-vs-noStepFilter bounds
       * hold with wide margin.
       */
      await client.command({
        query: `INSERT INTO ${database}.${localTable} (projectId, primaryEntityId, primaryEntityType, name, metricPointType, time, timeUnixNano, attributes, attributeKeys, entityKeys, value, retentionDate, _id, createdAt)
        SELECT
          if(intDiv(number, 4000) % 4 IN (1, 2), '${OTHER_PROJECT_ID.toString()}', '${PROJECT_ID.toString()}'),
          concat('0192f1a0-0000-7000-8000-', if(number % 4000 < 60, '00000000', '00000020'), leftPad(toString(number % 4000), 4, '0')),
          'Monitor',
          arrayElement(['${MonitorMetricType.ResponseTime}', '${MonitorMetricType.IsOnline}', 'http.server.duration', 'system.cpu.utilization'], 1 + intDiv(number, 4000) % 4),
          'Sum',
          toDateTime64(${Math.floor(END.getTime() / 1000)} - (intDiv(number, 16000) % 31) * 60, 9) AS rowTime,
          toUInt64(toUnixTimestamp64Nano(rowTime)),
          map('monitorId', toString(number % 4000), 'probeId', '${PROBE_A}', 'monitorStepId', toString(generateUUIDv4(number % 4000)), 'http.route', '/api/v1/orders/{id}/items', 'service.instance.id', toString(generateUUIDv4(number)), 'host.name', concat('ip-10-0-', toString(number % 256), '.ec2.internal'), 'k8s.pod.name', concat('checkout-7f9c8d-', hex(number % 65536)), 'telemetry.sdk.version', '1.26.0', 'monitorName', concat('A monitor with a name of some length ', toString(number % 4000))) AS rowAttributes,
          arraySort(mapKeys(rowAttributes)),
          [],
          number % 1000,
          '${inThirtyDays}',
          toString(generateUUIDv4(number + 1)),
          now()
        FROM numbers(${16000 * 31})`,
      });

      saved = {
        database: service.database,
        databaseClient: service.databaseClient,
        ingestDatabase: service.ingestDatabase,
        ingestDatabaseClient: service.ingestDatabaseClient,
        migrationDatabase: service.migrationDatabase,
        migrationDatabaseClient: service.migrationDatabaseClient,
        statementGenerator: service.statementGenerator,
      };

      wire(clickhouse, client);
      MetricService.monitorStepColumn.reset();
    });

    afterAll(async (): Promise<void> => {
      if (saved) {
        Object.assign(service, saved);
      }

      MetricService.monitorStepColumn.reset();

      if (client) {
        // The client's own database last: its queries need it.
        for (const db of [
          `${database}_lagging`,
          `${database}_wrapper`,
          database,
        ]) {
          await client.command({ query: `DROP DATABASE IF EXISTS ${db} SYNC` });
        }
        await client.close();
      }
    });

    test("before the column, each read that names it is refused and read through the map; the rest never name it", async () => {
      expect(await columnDefault(database, localTable)).toBeNull();
      expect(await columnDefault(database, model.tableName)).toBeNull();

      for (const read of READS) {
        MetricService.monitorStepColumn.reset();

        let rows: Array<unknown> = [];
        const sent: Array<Statement> = await statementsOf(
          async (): Promise<void> => {
            rows = await read.read();
          },
        );

        expect(rows).toHaveLength(read.expectedCount);

        if (read.readsStepColumn) {
          // Refused for the column, then the map, as before #11581.
          expect(sent).toHaveLength(2);
          expect(namesColumn(sent[0]!)).toBe(true);
          expect(namesColumn(sent[1]!)).toBe(false);
          expect(sent[1]!.query).toMatch(
            /AND attributes\[\{p\d+:String\}\] IN \{p\d+:Array\(String\)\}/,
          );
          expect(MetricService.monitorStepColumn.readsColumn()).toBe(false);
        } else {
          expect(sent).toHaveLength(1);
          expect(sent[0]!.query).not.toContain(MONITOR_STEP_ID_COLUMN);
        }

        before.set(read.name, sortedJson(rows));
      }

      MetricService.monitorStepColumn.reset();
    });

    test("the migration adds the column with its DEFAULT to both tables, rewriting no part and queueing no mutation", async () => {
      const partsBefore: Array<PartState> = await activeParts();

      expect(partsBefore.length).toBeGreaterThanOrEqual(OLD_BATCHES.length);
      expect(await partsHoldingColumn()).toEqual([]);

      await new AddMonitorStepIdToMetricTable().migrate();

      for (const table of [localTable, model.tableName]) {
        expect(await columnDefault(database, table)).toEqual({
          kind: "DEFAULT",
          expression: `attributes['${MONITOR_STEP_ID_ATTRIBUTE}']`,
        });
      }

      // Metadata only: the same parts, untouched, and nothing queued.
      expect(await activeParts()).toEqual(partsBefore);
      expect(
        await scalar(
          `SELECT count() AS n FROM system.mutations WHERE database = '${database}'`,
        ),
      ).toBe(0);
      expect(await partsHoldingColumn()).toEqual([]);

      // Every old row reads its step through the column: the map's.
      expect(await rowsWhereColumnIsNotTheMap()).toBe(0);
      expect(
        await scalar(
          `SELECT count() AS n FROM ${database}.${model.tableName} WHERE ${MONITOR_STEP_ID_COLUMN} = '${SECOND_STEP}'`,
        ),
      ).toBe(31);

      // Again: nothing to do, nothing changed.
      await new AddMonitorStepIdToMetricTable().migrate();

      expect(await activeParts()).toEqual(partsBefore);
      expect(await columnDefault(database, model.tableName)).toEqual({
        kind: "DEFAULT",
        expression: `attributes['${MONITOR_STEP_ID_ATTRIBUTE}']`,
      });
    });

    test("then each read whose step is all it takes from the map names the column, and every read hands back the rows the map read did, on both analyzers", async () => {
      for (const read of READS) {
        let rows: Array<unknown> = [];
        const sent: Array<Statement> = await statementsOf(
          async (): Promise<void> => {
            rows = await read.read();
          },
        );

        expect(sent).toHaveLength(1);
        expect(namesColumn(sent[0]!)).toBe(read.readsStepColumn);
        expect(sortedJson(rows)).toEqual(before.get(read.name));

        const older: Array<unknown> = await withOlderAnalyzer(read.read);

        expect(sortedJson(older)).toEqual(before.get(read.name));
      }

      expect(MetricService.monitorStepColumn.readsColumn()).toBe(true);
    });

    test("while the old parts are unmerged, the column costs what the map did, never more", async () => {
      const costs: {
        column: ReadCost;
        map: ReadCost;
        noStepFilter: ReadCost;
      } = await windowCosts();

      // The same granules; the step read from the map either way.
      expect(costs.column.readRows).toBe(costs.map.readRows);
      expect(costs.column.readBytes).toBeLessThanOrEqual(
        costs.map.readBytes * 1.05,
      );
    });

    test("rows written as monitors write them, and as a create writes them, store their step", async () => {
      const lastMinute: number = -1;
      const written: Array<JSONObject> = checks([lastMinute]);

      // As MonitorMetricUtil writes them: no step column, async, through the wrapper.
      await MetricService.insertJsonRows(written, {
        clickhouseSettings: { wait_for_async_insert: 1 },
      });

      // As a create sends one: every model column, its "" as NULL.
      const created: Metric = Metric.fromJSON(
        checkRow({
          monitorId: TWO_STEP_MONITOR,
          metricName: MonitorMetricType.ResponseTime,
          minutesBeforeEnd: lastMinute,
          value: 950,
          attributes: {
            probeId: PROBE_B,
            [MONITOR_STEP_ID_ATTRIBUTE]: SECOND_STEP,
          },
        }),
        Metric,
      ) as Metric;
      created.setColumnValue(MONITOR_STEP_ID_COLUMN, "");

      // A create waits for its rows to be stored (#11819).
      const createStatement: string =
        service.statementGenerator.toCreateStatement({ item: [created] });
      expect(createStatement).toContain("wait_for_async_insert=1");

      await client.command({ query: createStatement });

      await client.command({
        query: `SYSTEM FLUSH DISTRIBUTED ${database}.${model.tableName}`,
      });

      // Stored, not read from the map: the new parts hold the column.
      expect((await partsHoldingColumn()).length).toBeGreaterThan(0);
      expect(await rowsWhereColumnIsNotTheMap()).toBe(0);
      expect(
        await scalar(
          `SELECT count() AS n FROM ${database}.${localTable} WHERE ${MONITOR_STEP_ID_COLUMN} = '${SECOND_STEP}' AND value = 950`,
        ),
      ).toBe(1);

      // The window that ends at the new minute reads them, either way.
      const newestWindow: () => Promise<Array<unknown>> = (): Promise<
        Array<unknown>
      > => {
        return MetricService.readMonitorWindowRows({
          projectId: PROJECT_ID,
          monitorId: TWO_STEP_MONITOR,
          metricName: MonitorMetricType.ResponseTime,
          windowStart: WINDOW_START,
          windowEnd: new Date(END.getTime() + MINUTE),
          attributes: { [MONITOR_STEP_ID_ATTRIBUTE]: [SECOND_STEP] },
          limit: 10000,
        });
      };

      const byColumn: Array<unknown> = await newestWindow();

      expect(byColumn).toHaveLength(13);
      expect(sortedJson(byColumn)).toEqual(
        sortedJson(await readThroughMap(newestWindow)),
      );
    });

    test("a merge writes the old parts' column out, and the reads still hand back the same rows, at a fraction of the map's bytes", async () => {
      await client.command({
        query: `OPTIMIZE TABLE ${database}.${localTable} FINAL`,
      });

      // Every active part now holds the column.
      const parts: Array<PartState> = await activeParts();
      expect(await partsHoldingColumn()).toEqual(
        parts.map((part: PartState): string => {
          return part.name;
        }),
      );
      expect(await rowsWhereColumnIsNotTheMap()).toBe(0);

      for (const read of READS) {
        expect(sortedJson(await read.read())).toEqual(before.get(read.name));
        expect(sortedJson(await readThroughMap(read.read))).toEqual(
          before.get(read.name),
        );
      }

      const costs: {
        column: ReadCost;
        map: ReadCost;
        noStepFilter: ReadCost;
      } = await windowCosts();

      // The same granules, the map left alone: what no step filter costs.
      expect(costs.column.readRows).toBe(costs.map.readRows);
      expect(costs.column.readBytes * 1.5).toBeLessThan(costs.map.readBytes);
      expect(costs.column.readBytes).toBeLessThanOrEqual(
        costs.noStepFilter.readBytes * 1.25,
      );
    });

    test("a shard that lags the ALTER - the wrapper has the column, its local table not yet - is read through the map", async () => {
      const lagging: string = `${database}_lagging`;

      await client.command({ query: `CREATE DATABASE ${lagging}` });
      await createTablesWithoutColumn(lagging);

      // The wrapper as the ALTER left it on the host that ran it first.
      await client.command({
        query: `ALTER TABLE ${lagging}.${model.tableName} ADD COLUMN ${MONITOR_STEP_ID_COLUMN} String DEFAULT attributes['${MONITOR_STEP_ID_ATTRIBUTE}']`,
      });
      await client.insert({
        table: `${lagging}.${localTable}`,
        values: checks([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
        format: "JSONEachRow",
      });

      const laggingOptions: ClickHouseClientConfigOptions = {
        ...options,
        database: lagging,
      };
      const laggingDatabase: ClickhouseDatabase = new ClickhouseDatabase(
        laggingOptions,
      );
      const laggingClient: ClickhouseClient =
        await laggingDatabase.connect(laggingOptions);

      wire(laggingDatabase, laggingClient);
      MetricService.monitorStepColumn.reset();

      try {
        let rows: Array<unknown> = [];
        const sent: Array<Statement> = await statementsOf(
          async (): Promise<void> => {
            rows = await READS[1]!.read();
          },
        );

        expect(sent).toHaveLength(2);
        expect(namesColumn(sent[0]!)).toBe(true);
        expect(namesColumn(sent[1]!)).toBe(false);
        expect(sortedJson(rows)).toEqual(before.get(READS[1]!.name));
        expect(MetricService.monitorStepColumn.readsColumn()).toBe(false);
      } finally {
        wire(clickhouse, client);
        MetricService.monitorStepColumn.reset();
        await laggingClient.close();
      }
    });

    test('a wrapper that lost the DEFAULT stores "" for each insert; the migration puts it back', async () => {
      const wrapperDb: string = `${database}_wrapper`;

      await client.command({ query: `CREATE DATABASE ${wrapperDb}` });
      await createTablesWithoutColumn(wrapperDb);

      const wrapperOptions: ClickHouseClientConfigOptions = {
        ...options,
        database: wrapperDb,
      };
      const wrapperDatabase: ClickhouseDatabase = new ClickhouseDatabase(
        wrapperOptions,
      );
      const wrapperClient: ClickhouseClient =
        await wrapperDatabase.connect(wrapperOptions);

      const storedSteps: () => Promise<Array<string>> = async (): Promise<
        Array<string>
      > => {
        return (
          await rowsOf<{ step: string }>(
            `SELECT ${MONITOR_STEP_ID_COLUMN} AS step FROM ${wrapperDb}.${localTable} WHERE name = '${MonitorMetricType.ResponseTime}' AND primaryEntityId = '${TWO_STEP_MONITOR.toString()}' ORDER BY value`,
          )
        ).map((row: { step: string }): string => {
          return row.step;
        });
      };

      wire(wrapperDatabase, wrapperClient);

      try {
        await new AddMonitorStepIdToMetricTable().migrate();

        // The wrapper's column as a hand-made ALTER could leave it.
        await wrapperClient.command({
          query: `ALTER TABLE ${wrapperDb}.${model.tableName} MODIFY COLUMN ${MONITOR_STEP_ID_COLUMN} REMOVE DEFAULT`,
        });
        expect(await columnDefault(wrapperDb, model.tableName)).toEqual({
          kind: "",
          expression: "",
        });

        await MetricService.insertJsonRows(checks([3]), {
          clickhouseSettings: { wait_for_async_insert: 1 },
        });
        await wrapperClient.command({
          query: `SYSTEM FLUSH DISTRIBUTED ${wrapperDb}.${model.tableName}`,
        });

        // Filled from the wrapper's type default before the shard saw it.
        expect(await storedSteps()).toEqual(["", ""]);

        await new AddMonitorStepIdToMetricTable().migrate();

        expect(await columnDefault(wrapperDb, model.tableName)).toEqual({
          kind: "DEFAULT",
          expression: `attributes['${MONITOR_STEP_ID_ATTRIBUTE}']`,
        });

        await MetricService.insertJsonRows(checks([2]), {
          clickhouseSettings: { wait_for_async_insert: 1 },
        });
        await wrapperClient.command({
          query: `SYSTEM FLUSH DISTRIBUTED ${wrapperDb}.${model.tableName}`,
        });

        // Ordered by value: the minute-2 checks (12, 902) before minute 3's.
        expect(await storedSteps()).toEqual([FIRST_STEP, "", SECOND_STEP, ""]);
      } finally {
        wire(clickhouse, client);
        await wrapperClient.close();
      }
    });
  });
});

describe("Monitor step column ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
