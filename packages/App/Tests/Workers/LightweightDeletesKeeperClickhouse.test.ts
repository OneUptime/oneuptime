import ObjectID from "Common/Types/ObjectID";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import Log from "Common/Models/AnalyticsModels/Log";
import Metric from "Common/Models/AnalyticsModels/Metric";
import MetricBaselineHourly from "Common/Models/AnalyticsModels/MetricBaselineHourly";
import MetricItemAggMV1m from "Common/Models/AnalyticsModels/MetricItemAggMV1m";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import LogService from "Common/Server/Services/LogService";
import MetricService from "Common/Server/Services/MetricService";
import RowDeletion from "Common/Server/Utils/AnalyticsDatabase/RowDeletion";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import LetLightweightDeletesRebuildProjections from "../../FeatureSet/Workers/DataMigrations/LetLightweightDeletesRebuildProjections";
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
 * A delete of analytics rows, ON CLUSTER, against a ClickHouse cluster of
 * one shard and two replicas coordinated by Keeper (#12235).
 *
 * AnalyticsDatabaseService.deleteBy sends a lightweight DELETE on the
 * local table, and the ALTER ... DELETE mutation where ClickHouse refuses
 * it (RowDeletion). Here both go to production's own tables
 * (StatementGenerator, cluster mode: a Replicated local table ON CLUSTER
 * behind a Distributed one): the log table, which has a projection, and
 * the metric table with its two rollups, which have none. Which statement
 * deleted the rows is read from system.mutations: a lightweight DELETE is
 * queued as an update of _row_exists, the mutation as a DELETE.
 *
 *   - Until LetLightweightDeletesRebuildProjections runs, ClickHouse
 *     refuses the DELETE on the log table - 26.7 because its projection
 *     mode throws, 24.8 because it deletes no row of a table with
 *     projections that way - and the mutation deletes the rows.
 *   - Where the server has lightweight_mutation_projection_mode (26.7),
 *     the migration sets it to 'rebuild' on every replica, and the log
 *     table's rows go by the lightweight DELETE from then on, its
 *     projection's counts leaving them out. On 24.8 it changes nothing and
 *     the mutation goes on deleting them.
 *   - A delete of a resource's metrics deletes the resource's rows from
 *     both rollups too, by the lightweight DELETE on both versions. The
 *     cascade sent its DELETE to the Distributed table before, which
 *     ClickHouse refuses: it deleted nothing.
 *
 * Every delete is checked on each replica's own table, once every
 * mutation and DDL task has finished.
 *
 * Opt-in: it needs the cluster, which the docker compose file beside it
 * starts (Tests/Workers/Fixtures/ClickhouseKeeperCluster):
 *
 *   docker compose -f Tests/Workers/Fixtures/ClickhouseKeeperCluster/docker-compose.yml up -d --wait
 *   TEST_CLICKHOUSE_KEEPER_CLUSTER_URL=http://default:test@localhost:18461 \
 *     npx jest Tests/Workers/LightweightDeletesKeeperClickhouse.test.ts
 *   docker compose -f Tests/Workers/Fixtures/ClickhouseKeeperCluster/docker-compose.yml down
 *
 * CLICKHOUSE_IMAGE=clickhouse/clickhouse-server:24.8 before the first
 * command runs it on the oldest version OneUptime supports. The suite
 * creates and drops only its own database, on both replicas.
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

const endpoint: string | undefined =
  process.env["TEST_CLICKHOUSE_KEEPER_CLUSTER_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const CLUSTER: string = "oneuptime";
const REPLICAS: Array<string> = ["replica-1", "replica-2"];

const database: string = `lightweight_delete_keeper_test_${process.pid}_${Date.now()}`;

const projectId: ObjectID = new ObjectID("6600000000000000000000c1");

// The logs: three traces, deleted one by one, and one kept.
const TRACES: Array<string> = [
  "0af7651916cd43dd8448eb211c80319c",
  "1bf7651916cd43dd8448eb211c80319d",
  "2cf7651916cd43dd8448eb211c80319e",
];
const KEPT_TRACE: string = "3df7651916cd43dd8448eb211c80319f";
const LOGS_PER_TRACE: number = 500;

// The metrics: a resource whose metrics are deleted, and one whose are kept.
const deletedResource: string = "6600000000000000000000c2";
const keptResource: string = "6600000000000000000000c3";

const LOG_TABLE: string = "LogItemV3";
const PROJECT_LOGS: string = `projectId = '${projectId.toString()}'`;
const METRIC_TABLE: string = "MetricItemV3";
const MINUTE_ROLLUP_TABLE: string = "MetricItemAggMV1m";
const BASELINE_TABLE: string = "MetricBaselineHourly";

integration(
  "Deletes of analytics rows ON CLUSTER, one shard of two replicas with Keeper",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let hasProjectionMode: boolean = false;
    const savedEnvironment: Record<string, string | undefined> = {};
    const originals: Array<Record<string, unknown>> = [];

    const services: Array<{
      database: unknown;
      databaseClient: unknown;
      migrationDatabase: unknown;
      migrationDatabaseClient: unknown;
    }> = [LogService, MetricService] as never;

    async function rows(query: string): Promise<Array<JSONObject>> {
      const result: { json: () => Promise<unknown> } = await client.query({
        query: query,
        format: "JSONEachRow",
      });

      return (await result.json()) as Array<JSONObject>;
    }

    async function waitUntil(
      description: string,
      condition: () => Promise<boolean>,
    ): Promise<void> {
      const deadline: number = Date.now() + 120000;

      while (Date.now() < deadline) {
        if (await condition()) {
          return;
        }

        await new Promise<void>((resolve: () => void): void => {
          setTimeout(resolve, 500);
        });
      }

      throw new Error(`Timed out waiting until ${description}`);
    }

    // Once every mutation on every replica, and every DDL task, has finished.
    async function waitForTheDeletes(): Promise<void> {
      await waitUntil("the deletes have landed on both replicas", async () => {
        const pending: Array<JSONObject> = await rows(
          `SELECT toString((SELECT count() FROM clusterAllReplicas('${CLUSTER}', system.mutations) WHERE database = '${database}' AND NOT is_done)) AS mutations, toString((SELECT count() FROM system.distributed_ddl_queue WHERE cluster = '${CLUSTER}' AND status != 'Finished' AND query LIKE '%${database}%')) AS tasks`,
        );

        return (
          pending[0]?.["mutations"] === "0" && pending[0]?.["tasks"] === "0"
        );
      });
    }

    /*
     * How each replica's own copy of a table counts the rows a condition
     * matches, row by row: no projection answers it.
     */
    async function countOnEachReplica(
      table: string,
      condition: string,
    ): Promise<Record<string, number>> {
      const found: Array<JSONObject> = await rows(
        `SELECT hostName() AS replica, toString(count()) AS c FROM clusterAllReplicas('${CLUSTER}', ${database}.${table}Local) WHERE ${condition} GROUP BY replica ORDER BY replica SETTINGS optimize_use_projections = 0`,
      );

      const counts: Record<string, number> = {};

      for (const replica of REPLICAS) {
        counts[replica] = 0;
      }

      for (const row of found) {
        counts[String(row["replica"])] = Number(row["c"]);
      }

      return counts;
    }

    function onBoth(count: number): Record<string, number> {
      const counts: Record<string, number> = {};

      for (const replica of REPLICAS) {
        counts[replica] = count;
      }

      return counts;
    }

    /*
     * The log rows the replicas' projections count, together: read from
     * the projection alone, on each replica (a read that cannot use it
     * fails). Each replica's own count is not asked for by name, as 24.8
     * cannot answer hostName() from a projection.
     */
    async function projectionCountOnBothReplicas(
      condition: string,
    ): Promise<number> {
      const found: Array<JSONObject> = await rows(
        `SELECT toString(count()) AS c FROM clusterAllReplicas('${CLUSTER}', ${database}.${LOG_TABLE}Local) WHERE ${condition} SETTINGS force_optimize_projection_name = 'proj_severity_histogram_v2'`,
      );

      return Number(found[0]?.["c"]);
    }

    /*
     * What the last delete of a table was queued as, on each replica: a
     * lightweight DELETE is an update of _row_exists, the mutation a
     * DELETE.
     */
    async function lastDeleteOnEachReplica(
      table: string,
    ): Promise<Record<string, string>> {
      const found: Array<JSONObject> = await rows(
        `SELECT hostName() AS replica, argMax(command, create_time) AS command FROM clusterAllReplicas('${CLUSTER}', system.mutations) WHERE database = '${database}' AND table = '${table}Local' GROUP BY replica ORDER BY replica`,
      );

      const kinds: Record<string, string> = {};

      for (const row of found) {
        const command: string = String(row["command"]);

        kinds[String(row["replica"])] = command.includes("_row_exists")
          ? "lightweight"
          : command.includes("DELETE WHERE")
            ? "mutation"
            : command;
      }

      return kinds;
    }

    function both(kind: string): Record<string, string> {
      const kinds: Record<string, string> = {};

      for (const replica of REPLICAS) {
        kinds[replica] = kind;
      }

      return kinds;
    }

    async function createTable(modelType: {
      new (): AnalyticsBaseModel;
    }): Promise<void> {
      const generator: StatementGenerator<AnalyticsBaseModel> =
        new StatementGenerator<AnalyticsBaseModel>({
          modelType: modelType,
          database: clickhouse,
        });

      for (const statement of [
        generator.toTableCreateStatement(),
        generator.toDistributedTableCreateStatement(),
      ]) {
        await client.command({
          query: statement.query,
          query_params: statement.query_params,
        });
      }
    }

    async function insert(table: string, select: string): Promise<void> {
      await client.command({
        query: `INSERT INTO ${database}.${table} ${select} SETTINGS insert_distributed_sync = 1`,
      });
    }

    async function deleteLogsOfTrace(traceId: string): Promise<void> {
      await LogService.deleteBy({
        query: { projectId: projectId, traceId: traceId } as never,
        props: { isRoot: true, ignoreHooks: true },
      });

      await waitForTheDeletes();
    }

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_KEEPER_CLUSTER_URL must point at a local, disposable ClickHouse cluster.",
        );
      }

      // The cluster and database the statements name.
      for (const [key, value] of [
        ["CLICKHOUSE_CLUSTER_NAME", CLUSTER],
        ["CLICKHOUSE_DATABASE", database],
      ] as Array<[string, string]>) {
        savedEnvironment[key] = process.env[key];
        process.env[key] = value;
      }

      const options: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: database,
        request_timeout: 120000,
      };

      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      await client.command({
        query: `CREATE DATABASE IF NOT EXISTS ${database} ON CLUSTER '${CLUSTER}'`,
      });

      for (const service of services) {
        originals.push({
          database: service.database,
          databaseClient: service.databaseClient,
          migrationDatabase: service.migrationDatabase,
          migrationDatabaseClient: service.migrationDatabaseClient,
        });

        service.database = clickhouse;
        service.databaseClient = client;
        service.migrationDatabase = clickhouse;
        service.migrationDatabaseClient = client;
      }

      for (const modelType of [
        Log,
        Metric,
        MetricItemAggMV1m,
        MetricBaselineHourly,
      ]) {
        await createTable(
          modelType as unknown as { new (): AnalyticsBaseModel },
        );
      }

      const traces: string = [...TRACES, KEPT_TRACE]
        .map((traceId: string): string => {
          return `'${traceId}'`;
        })
        .join(", ");

      await insert(
        `${LOG_TABLE} (projectId, primaryEntityId, time, severityText, traceId, body, retentionDate)`,
        `SELECT '${projectId.toString()}', '${keptResource}', now64(9) - toIntervalSecond(number), ['Info', 'Error'][number % 2 + 1], [${traces}][intDiv(number, ${LOGS_PER_TRACE}) + 1], concat('request ', toString(number)), today() + 30 FROM numbers(${LOGS_PER_TRACE * (TRACES.length + 1)})`,
      );

      for (const resource of [deletedResource, keptResource]) {
        await insert(
          `${METRIC_TABLE} (projectId, name, primaryEntityId, time, value, retentionDate)`,
          `SELECT '${projectId.toString()}', 'http.server.duration', '${resource}', now64(9) - toIntervalMinute(number), number, today() + 30 FROM numbers(60)`,
        );
        await insert(
          `${MINUTE_ROLLUP_TABLE} (projectId, name, primaryEntityId, bucketTime, retentionDate)`,
          `SELECT '${projectId.toString()}', 'http.server.duration', '${resource}', toStartOfMinute(now()) - toIntervalMinute(number), today() + 30 FROM numbers(60)`,
        );
        await insert(
          `${BASELINE_TABLE} (projectId, name, primaryEntityId, day, hourOfWeek)`,
          `SELECT '${projectId.toString()}', 'http.server.duration', '${resource}', today() - number, toUInt16(number % 168) FROM numbers(7)`,
        );
      }

      // Written through one replica; the other fetches the parts.
      await waitUntil("both replicas hold every row", async () => {
        for (const [table, expected] of [
          [LOG_TABLE, LOGS_PER_TRACE * (TRACES.length + 1)],
          [METRIC_TABLE, 120],
          [MINUTE_ROLLUP_TABLE, 120],
          [BASELINE_TABLE, 14],
        ] as Array<[string, number]>) {
          const counts: Record<string, number> = await countOnEachReplica(
            table,
            `projectId = '${projectId.toString()}'`,
          );

          if (
            REPLICAS.some((replica: string): boolean => {
              return counts[replica] !== expected;
            })
          ) {
            return false;
          }
        }

        return true;
      });

      hasProjectionMode =
        await LetLightweightDeletesRebuildProjections.serverHasTheSetting();
    });

    afterAll(async (): Promise<void> => {
      RowDeletion.refusedUntil.clear();

      originals.forEach((original: Record<string, unknown>, index: number) => {
        Object.assign(services[index]!, original);
      });

      for (const [key, value] of Object.entries(savedEnvironment)) {
        if (value === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = value;
        }
      }

      if (client) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${database} ON CLUSTER '${CLUSTER}' SYNC`,
        });
      }

      if (clickhouse) {
        await clickhouse.disconnect();
      }
    });

    test("ClickHouse takes no DELETE on a Distributed table: the rollups' cascade, as it was, deleted nothing", async () => {
      await expect(
        client.command({
          query: `DELETE FROM ${database}.${MINUTE_ROLLUP_TABLE} WHERE primaryEntityId = '${deletedResource}'`,
        }),
      ).rejects.toThrow(/DELETE query is not supported/);

      expect(
        await countOnEachReplica(
          MINUTE_ROLLUP_TABLE,
          `primaryEntityId = '${deletedResource}'`,
        ),
      ).toEqual(onBoth(60));
    });

    test("before the migration, the log table's rows are deleted by the mutation, on both replicas", async () => {
      RowDeletion.refusedUntil.clear();

      await deleteLogsOfTrace(TRACES[0]!);

      // Refused, then remembered as refused.
      expect(
        RowDeletion.refusedUntil.has(`${database}.${LOG_TABLE}Local`),
      ).toBe(true);
      expect(await lastDeleteOnEachReplica(LOG_TABLE)).toEqual(
        both("mutation"),
      );
      expect(
        await countOnEachReplica(LOG_TABLE, `traceId = '${TRACES[0]}'`),
      ).toEqual(onBoth(0));
      expect(
        await countOnEachReplica(LOG_TABLE, `traceId != '${TRACES[0]}'`),
      ).toEqual(onBoth(LOGS_PER_TRACE * TRACES.length));
      expect(await projectionCountOnBothReplicas(PROJECT_LOGS)).toBe(
        REPLICAS.length * LOGS_PER_TRACE * TRACES.length,
      );
    });

    test("the migration sets 'rebuild' on every replica's log table, where the server has the setting", async () => {
      await new LetLightweightDeletesRebuildProjections().migrate();
      await waitForTheDeletes();

      const definitions: Array<JSONObject> = await rows(
        `SELECT hostName() AS replica, create_table_query AS definition FROM clusterAllReplicas('${CLUSTER}', system.tables) WHERE database = '${database}' AND name = '${LOG_TABLE}Local' ORDER BY replica`,
      );

      expect(definitions).toHaveLength(REPLICAS.length);

      for (const row of definitions) {
        if (hasProjectionMode) {
          expect(String(row["definition"])).toContain(
            "lightweight_mutation_projection_mode = 'rebuild'",
          );
        } else {
          expect(String(row["definition"])).not.toContain(
            "lightweight_mutation_projection_mode",
          );
        }
      }

      // The tables without projections are left as they are.
      const others: Array<JSONObject> = await rows(
        `SELECT name FROM clusterAllReplicas('${CLUSTER}', system.tables) WHERE database = '${database}' AND name != '${LOG_TABLE}Local' AND create_table_query LIKE '%lightweight_mutation_projection_mode%'`,
      );

      expect(others).toEqual([]);
    });

    test("after it, the log table's rows are marked where the server has the setting, and the projection leaves them out on both replicas", async () => {
      RowDeletion.refusedUntil.clear();

      await deleteLogsOfTrace(TRACES[1]!);

      expect(await lastDeleteOnEachReplica(LOG_TABLE)).toEqual(
        both(hasProjectionMode ? "lightweight" : "mutation"),
      );
      expect(
        await countOnEachReplica(LOG_TABLE, `traceId = '${TRACES[1]}'`),
      ).toEqual(onBoth(0));

      const left: number = LOGS_PER_TRACE * (TRACES.length - 1);

      expect(await countOnEachReplica(LOG_TABLE, PROJECT_LOGS)).toEqual(
        onBoth(left),
      );
      expect(await projectionCountOnBothReplicas(PROJECT_LOGS)).toBe(
        REPLICAS.length * left,
      );
      expect(
        await projectionCountOnBothReplicas(
          `${PROJECT_LOGS} AND severityText = 'Error'`,
        ),
      ).toBe((REPLICAS.length * left) / 2);
    });

    test("a delete of a resource's metrics deletes its rollups too, with a lightweight DELETE, on both replicas", async () => {
      RowDeletion.refusedUntil.clear();

      await MetricService.deleteBy({
        query: {
          projectId: projectId,
          primaryEntityId: deletedResource,
        } as never,
        props: { isRoot: true, ignoreHooks: true },
      });

      await waitForTheDeletes();

      for (const [table, kept] of [
        [METRIC_TABLE, 60],
        [MINUTE_ROLLUP_TABLE, 60],
        [BASELINE_TABLE, 7],
      ] as Array<[string, number]>) {
        expect(await lastDeleteOnEachReplica(table)).toEqual(
          both("lightweight"),
        );
        expect(
          await countOnEachReplica(
            table,
            `primaryEntityId = '${deletedResource}'`,
          ),
        ).toEqual(onBoth(0));
        expect(
          await countOnEachReplica(
            table,
            `primaryEntityId = '${keptResource}'`,
          ),
        ).toEqual(onBoth(kept));
      }

      expect(RowDeletion.refusedUntil.size).toBe(0);
    });
  },
);
