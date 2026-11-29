import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Metric from "Common/Models/AnalyticsModels/Metric";
import MetricBaselineHourly from "Common/Models/AnalyticsModels/MetricBaselineHourly";
import MetricItemAggMV1m from "Common/Models/AnalyticsModels/MetricItemAggMV1m";
import MetricItemAggMV1mByContainer from "Common/Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByHostV2 from "Common/Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "Common/Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
import MetricItemAggMV1mByService from "Common/Models/AnalyticsModels/MetricItemAggMV1mByService";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { METRIC_ROW_HAS_RECORDED_VALUE_SQL } from "Common/Types/AnalyticsDatabase/MetricRecordedValue";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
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
 * LeaveStaleMarkersOutOfMetricRollups against a real ClickHouse (#11647).
 *
 * The unit suite pins the statements. This one runs the migration on the
 * six views an install already has - each rolling MetricItemV3 up with no
 * condition, so a stale marker (a row with no value and no count) is an
 * observation of 0 - between the local tables they read and write, and
 * shows that:
 *
 *   - before it runs, a minute of a 5 and a marker rolls up as two
 *     observations, a sum of 5 and a minimum of 0, in every view;
 *   - it replaces each view's query in place, between the same tables, and
 *     the next minute's marker is left out of every view;
 *   - a minute rolled up before keeps what it holds;
 *   - running it again changes nothing.
 *
 * The CI server is a single node without a cluster, so ON CLUSTER is left
 * out of the statements and the tables are plain engines under the local
 * tables' names - the statements are otherwise the migration's own. The
 * App Test workflow provides the server; the guard at the bottom fails the
 * run there if it ever goes missing. Locally:
 *
 *   docker run -d --rm -p 18647:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18647 \
 *     npx jest Tests/Workers/DataMigrations/LeaveStaleMarkersOutOfMetricRollupsClickhouse.test.ts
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

jest.mock("Common/Server/Utils/AnalyticsDatabase/ClusterConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/Utils/AnalyticsDatabase/ClusterConfig",
  ) as Record<string, unknown>;

  return {
    ...actual,
    __esModule: true,
    onClusterClause: (): string => {
      return "";
    },
  };
});

import MetricService from "Common/Server/Services/MetricService";
import LeaveStaleMarkersOutOfMetricRollups from "../../../FeatureSet/Workers/DataMigrations/LeaveStaleMarkersOutOfMetricRollups";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(180000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `stale_marker_rollups_test_${process.pid}_${Date.now()}`;

const SOURCE: string = "MetricItemV3Local";

// Each rollup, its view, and the key it is read by.
const ROLLUPS: Array<{
  modelType: { new (): AnalyticsBaseModel };
  target: string;
  count: string;
  min: string;
  sum: string | null;
}> = [
  {
    modelType: MetricItemAggMV1m,
    target: "MetricItemAggMV1mLocal",
    count: "countMerge(valueCountState)",
    min: "minMerge(valueMinState)",
    sum: "sumMerge(valueSumState)",
  },
  {
    modelType: MetricItemAggMV1mByHostV2,
    target: "MetricItemAggMV1mByHostV2Local",
    count: "countMerge(valueCountState)",
    min: "minMerge(valueMinState)",
    sum: "sumMerge(valueSumState)",
  },
  {
    modelType: MetricItemAggMV1mByK8sCluster,
    target: "MetricItemAggMV1mByK8sClusterLocal",
    count: "countMerge(valueCountState)",
    min: "minMerge(valueMinState)",
    sum: "sumMerge(valueSumState)",
  },
  {
    modelType: MetricItemAggMV1mByContainer,
    target: "MetricItemAggMV1mByContainerLocal",
    count: "countMerge(valueCountState)",
    min: "minMerge(valueMinState)",
    sum: "sumMerge(valueSumState)",
  },
  {
    modelType: MetricItemAggMV1mByService,
    target: "MetricItemAggMV1mByServiceLocal",
    count: "countMerge(valueCountState)",
    min: "minMerge(valueMinState)",
    sum: "sumMerge(valueSumState)",
  },
  {
    modelType: MetricBaselineHourly,
    target: "MetricBaselineHourlyLocal",
    count: "countMerge(sampleCountState)",
    min: "minMerge(minObsState)",
    sum: null,
  },
];

const projectId: ObjectID = new ObjectID("6600000000000000000000a7");
const serviceId: ObjectID = new ObjectID("6600000000000000000000a8");

// Two minutes of one hour, an hour ago: a 5 and a marker in each.
const HOUR_MS: number = 60 * 60 * 1000;
const HOUR_START_MS: number =
  Math.floor((Date.now() - 2 * HOUR_MS) / HOUR_MS) * HOUR_MS;
const BEFORE_MINUTE_MS: number = HOUR_START_MS + 10 * 60 * 1000;
const AFTER_MINUTE_MS: number = HOUR_START_MS + 20 * 60 * 1000;

function row(atMs: number, value: number | null): JSONObject {
  const at: Date = new Date(atMs);

  return {
    _id: ObjectID.generate().toString(),
    createdAt: OneUptimeDate.toClickhouseDateTime(new Date()),
    projectId: projectId.toString(),
    primaryEntityId: serviceId.toString(),
    primaryEntityType: "Service",
    name: "kube_deployment_status_replicas_available",
    time: OneUptimeDate.toClickhouseDateTime64(
      at,
      (BigInt(atMs) * BigInt(1000000)).toString(),
    ),
    timeUnixNano: (BigInt(atMs) * BigInt(1000000)).toString(),
    metricPointType: "Gauge",
    attributes: {},
    attributeKeys: [],
    // Every per-entity view rolls the row up.
    hostEntityKey: "host-key",
    k8sClusterEntityKey: "cluster-key",
    containerEntityKey: "container-key",
    serviceEntityKey: "service-key",
    value: value,
    retentionDate: OneUptimeDate.toClickhouseDateTime(
      OneUptimeDate.addRemoveDays(new Date(), 30),
    ),
  };
}

integration("LeaveStaleMarkersOutOfMetricRollups against ClickHouse", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let original: Record<string, unknown> | undefined;

  async function rows<T>(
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

  async function createTable(
    modelType: { new (): AnalyticsBaseModel },
    name: string,
  ): Promise<void> {
    const model: AnalyticsBaseModel = new modelType();
    const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
      modelType: modelType,
      database: clickhouse,
    }).toColumnsCreateStatement(model.tableColumns);

    await client.command({
      query: `CREATE TABLE ${database}.${name} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) ORDER BY (${model.sortKeys.join(", ")})`,
      query_params: columns.query_params,
    });
  }

  // One rollup's minute (or the baseline's hour): its count, minimum and sum.
  async function rolledUp(
    rollup: (typeof ROLLUPS)[number],
    minuteMs: number,
  ): Promise<{ count: number; min: number; sum: number | null }> {
    const isBaseline: boolean = rollup.target === "MetricBaselineHourlyLocal";
    const found: Array<JSONObject> = await rows<JSONObject>(
      `SELECT toFloat64(${rollup.count}) AS count, toFloat64(${rollup.min}) AS min${
        rollup.sum ? `, toFloat64(${rollup.sum}) AS sum` : ""
      } FROM ${database}.${rollup.target} WHERE ${
        isBaseline
          ? "day = toDate({at:DateTime})"
          : "bucketTime = toStartOfMinute({at:DateTime})"
      }`,
      {
        at: OneUptimeDate.toClickhouseDateTime(new Date(minuteMs)),
      },
    );

    return {
      count: Number(found[0]!["count"]),
      min: Number(found[0]!["min"]),
      sum: rollup.sum ? Number(found[0]!["sum"]) : null,
    };
  }

  async function viewQuery(name: string): Promise<string> {
    const found: Array<{ query: string }> = await rows<{ query: string }>(
      `SELECT create_table_query AS query FROM system.tables WHERE database = {database:String} AND name = {name:String}`,
      { database: database, name: name },
    );

    return found[0]?.query || "";
  }

  async function insert(values: Array<JSONObject>): Promise<void> {
    await client.insert({
      table: `${database}.${SOURCE}`,
      values: values,
      format: "JSONEachRow",
    });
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
      request_timeout: 60000,
    };

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    original = {
      database: MetricService.database,
      databaseClient: MetricService.databaseClient,
      migrationDatabase: MetricService.migrationDatabase,
      migrationDatabaseClient: MetricService.migrationDatabaseClient,
    };

    MetricService.database = clickhouse;
    MetricService.databaseClient = client;
    MetricService.migrationDatabase = clickhouse;
    MetricService.migrationDatabaseClient = client;

    await createTable(Metric, SOURCE);

    for (const rollup of ROLLUPS) {
      await createTable(rollup.modelType, rollup.target);

      // The view as an install has it: every row rolled up, a marker as 0.
      const view: { name: string; query: string } = new rollup.modelType()
        .materializedViews[0]!;
      const select: string = view.query
        .slice(view.query.search(/\bAS\s+SELECT\b/))
        .replace(/^AS\s+/, "")
        .replace(` AND ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}`, "")
        .replace(`WHERE ${METRIC_ROW_HAS_RECORDED_VALUE_SQL}\n`, "")
        .replace("FROM MetricItemV3", `FROM ${database}.${SOURCE}`);

      expect(select).not.toContain("isNotNull(");

      await client.command({
        query: `CREATE MATERIALIZED VIEW ${database}.${view.name} TO ${database}.${rollup.target} AS ${select}`,
      });
    }

    // A minute written before the upgrade: a 5 and a marker.
    await insert([
      row(BEFORE_MINUTE_MS + 10000, 5),
      row(BEFORE_MINUTE_MS + 40000, null),
    ]);
  });

  afterAll(async (): Promise<void> => {
    if (original) {
      Object.assign(MetricService, original);
    }

    if (client) {
      await client.command({ query: `DROP DATABASE IF EXISTS ${database}` });
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  test.each(
    ROLLUPS.map((rollup: (typeof ROLLUPS)[number]) => {
      return [rollup.target, rollup];
    }),
  )(
    "before it runs, %s rolls the marker up as an observation of 0",
    async (_target: unknown, rollup: unknown) => {
      expect(
        await rolledUp(rollup as (typeof ROLLUPS)[number], BEFORE_MINUTE_MS),
      ).toEqual({
        count: 2,
        min: 0,
        sum: (rollup as (typeof ROLLUPS)[number]).sum ? 5 : null,
      });
    },
  );

  test("it replaces every view's query in place, between the same tables", async () => {
    await new LeaveStaleMarkersOutOfMetricRollups().migrate();

    for (const rollup of ROLLUPS) {
      const view: { name: string } = new rollup.modelType()
        .materializedViews[0]!;
      const query: string = await viewQuery(view.name);

      // 26.x writes the condition as it was written, 24.8 as IS NOT NULL.
      expect(
        query.includes("isNotNull(value) OR isNotNull(count)") ||
          query.includes("(value IS NOT NULL) OR (count IS NOT NULL)"),
      ).toBe(true);
      expect(query).toContain(`TO ${database}.${rollup.target}`);
      expect(query).toContain(`FROM ${database}.${SOURCE}`);
    }
  });

  test.each(
    ROLLUPS.map((rollup: (typeof ROLLUPS)[number]) => {
      return [rollup.target, rollup];
    }),
  )(
    "after it, %s leaves the next marker out, and the minute rolled up before keeps what it holds",
    async (_target: unknown, rollupUnknown: unknown) => {
      const rollup: (typeof ROLLUPS)[number] =
        rollupUnknown as (typeof ROLLUPS)[number];

      if (rollup === ROLLUPS[0]) {
        await insert([
          row(AFTER_MINUTE_MS + 10000, 5),
          row(AFTER_MINUTE_MS + 40000, null),
        ]);
      }

      if (rollup.target === "MetricBaselineHourlyLocal") {
        // One hour holds both minutes: the old minute's two and the new one's.
        expect(await rolledUp(rollup, AFTER_MINUTE_MS)).toEqual({
          count: 3,
          min: 0,
          sum: null,
        });
        return;
      }

      expect(await rolledUp(rollup, AFTER_MINUTE_MS)).toEqual({
        count: 1,
        min: 5,
        sum: 5,
      });
      expect(await rolledUp(rollup, BEFORE_MINUTE_MS)).toEqual({
        count: 2,
        min: 0,
        sum: 5,
      });
    },
  );

  test("running it again changes nothing", async () => {
    const queries: Array<string> = [];

    for (const rollup of ROLLUPS) {
      queries.push(
        await viewQuery(new rollup.modelType().materializedViews[0]!.name),
      );
    }

    const rolledBefore: Array<unknown> = [];

    for (const rollup of ROLLUPS) {
      rolledBefore.push(await rolledUp(rollup, AFTER_MINUTE_MS));
    }

    await new LeaveStaleMarkersOutOfMetricRollups().migrate();

    for (const [index, rollup] of ROLLUPS.entries()) {
      expect(
        await viewQuery(new rollup.modelType().materializedViews[0]!.name),
      ).toBe(queries[index]);
      expect(await rolledUp(rollup, AFTER_MINUTE_MS)).toEqual(
        rolledBefore[index],
      );
    }
  });
});

describe("LeaveStaleMarkersOutOfMetricRollups ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
