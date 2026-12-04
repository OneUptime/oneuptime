import ObjectID from "Common/Types/ObjectID";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import AuditLog from "Common/Models/AnalyticsModels/AuditLog";
import MetricItemAggMV1mByContainer from "Common/Models/AnalyticsModels/MetricItemAggMV1mByContainer";
import MetricItemAggMV1mByHostV2 from "Common/Models/AnalyticsModels/MetricItemAggMV1mByHostV2";
import MetricItemAggMV1mByK8sCluster from "Common/Models/AnalyticsModels/MetricItemAggMV1mByK8sCluster";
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

/*
 * ------------------------------------------------------------------
 * UnpinMonthPartitionsFromLongestRetention against a real ClickHouse.
 *
 * The unit suite pins the statements. This one shows what they do to the
 * data. It builds the audit log and the four per-entity minute rollups of
 * metrics the way an install created before #12222 has them - the models'
 * own columns and keys, partitioned by month, with
 * `TTL retentionDate DELETE` and ttl_only_drop_parts = 1 - and, beside each,
 * the table as a fresh install creates it now. Into each it writes, for
 * two tenants (two projects on the audit log, two services, hosts, clusters
 * or containers on a rollup), one keeping its rows 7 days and one 180:
 *
 *   - a day twenty days ago where both wrote side by side - one part, as a
 *     month's rows are once merged: the 7-day rows expired two weeks ago,
 *     the 180-day rows have five months left;
 *   - a day sixty days ago from the 7-day tenant only, in an earlier month:
 *     every row of it expired.
 *
 * Before the migration ClickHouse drops the earlier month outright and
 * keeps every row of the later one, on every table: that is the bug, a
 * project keeping its audit log 180 days holding every other project's
 * expired entries of the month on disk with its own. The fresh tables have
 * already lost the expired rows. The migration rewrites nothing when it
 * runs, and leaves each table with the TTL and the settings a fresh
 * install has; after it, a TTL merge removes the 7-day rows and keeps the
 * 180-day ones, and their aggregates. Rows whose retention ended before
 * today's midnight go; rows whose retention ended since stay until the
 * next one: each expired row leaves within a day.
 *
 * TTL merges are paced by merge_with_ttl_timeout (4 hours by default); the
 * tables here set it to 1 second. The CI server is a single node without a
 * cluster, so ON CLUSTER is left out of the statements and the tables are
 * plain MergeTree / AggregatingMergeTree - the local table names, the TTL
 * and the setting are the migration's own.
 *
 * The App Test workflow provides the ClickHouse server; the guard at the
 * bottom fails the run there if it ever goes missing. Locally:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/DataMigrations/UnpinMonthPartitionsFromLongestRetentionClickhouse.test.ts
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
import { getStorageTableName } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import UnpinMonthPartitionsFromLongestRetention from "../../../FeatureSet/Workers/DataMigrations/UnpinMonthPartitionsFromLongestRetention";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `unpin_month_partitions_test_${process.pid}_${Date.now()}`;

type ModelType = { new (): AnalyticsBaseModel };

interface TableUnderTest {
  modelType: ModelType;
  // The time the table is partitioned on, by month.
  timeColumn: string;
  // The column that tells the two tenants apart.
  tenantColumn: string;
  // An audit log entry, or a rollup's bucket of aggregate states.
  isRollup: boolean;
}

const TABLES: Array<TableUnderTest> = [
  {
    modelType: AuditLog,
    timeColumn: "createdAt",
    tenantColumn: "projectId",
    isRollup: false,
  },
  {
    modelType: MetricItemAggMV1mByService,
    timeColumn: "bucketTime",
    tenantColumn: "serviceEntityKey",
    isRollup: true,
  },
  {
    modelType: MetricItemAggMV1mByHostV2,
    timeColumn: "bucketTime",
    tenantColumn: "hostEntityKey",
    isRollup: true,
  },
  {
    modelType: MetricItemAggMV1mByK8sCluster,
    timeColumn: "bucketTime",
    tenantColumn: "k8sClusterEntityKey",
    isRollup: true,
  },
  {
    modelType: MetricItemAggMV1mByContainer,
    timeColumn: "bucketTime",
    tenantColumn: "containerEntityKey",
    isRollup: true,
  },
];

const ROLLUPS: Array<TableUnderTest> = TABLES.filter(
  (table: TableUnderTest): boolean => {
    return table.isRollup;
  },
);

function tableOf(table: TableUnderTest): string {
  return getStorageTableName(new table.modelType().tableName);
}

// What a fresh install creates: the same tables from the models as they are.
const FRESH_SUFFIX: string = "AsCreatedFresh";

// As every one of them was before the migration.
const OLD_TTL: string = "retentionDate DELETE";
// ...as ClickHouse shows it (DELETE is the default action).
const OLD_TTL_AS_SHOWN: string = "retentionDate";
const OLD_SETTINGS: string =
  "ttl_only_drop_parts = 1, non_replicated_deduplication_window = 10000";

// Both tenants wrote that day; in a later month than the expired one.
const MIXED_DAY: string =
  "toStartOfDay(now() - INTERVAL 20 DAY) + INTERVAL 12 HOUR";
// Forty days before it: always another month.
const EXPIRED_DAY: string =
  "toStartOfDay(now() - INTERVAL 60 DAY) + INTERVAL 12 HOUR";

// The shortest audit log retention, and the longest (AuditLogRetention).
const SHORT_RETENTION_DAYS: number = 7;
const LONG_RETENTION_DAYS: number = 180;

const SHORT_LIVED_ROWS: number = 200;
const LONG_LIVED_ROWS: number = 20;
const EXPIRED_DAY_ROWS: number = 100;
// Rows each side of the midnight the rounding test turns on.
const ROUNDING_ROWS: number = 10;

const POLL_INTERVAL_MS: number = 500;
const WAIT_LIMIT_MS: number = 120000;

// Long enough for merge_with_ttl_timeout = 1 to have come round several times.
const SETTLE_MS: number = 5000;

const projectId: string = ObjectID.generate().toString();
// Keeps its rows seven days.
const shortLived: string = ObjectID.generate().toString();
// Keeps its rows 180 days.
const longLived: string = ObjectID.generate().toString();
// Seven days too: its rows' retention ended yesterday, the last at 23:59.
const endedYesterday: string = ObjectID.generate().toString();
// Seven days too: its rows' retention ended today, the first at 00:00.
const endedToday: string = ObjectID.generate().toString();

interface Part {
  name: string;
  rows: number;
}

integration(
  "UnpinMonthPartitionsFromLongestRetention against ClickHouse",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let original:
      | Pick<
          typeof MetricService,
          | "database"
          | "databaseClient"
          | "migrationDatabase"
          | "migrationDatabaseClient"
        >
      | undefined;

    // What each rollup answered for the 180-day tenant before the migration.
    let aggregatesBefore: Map<string, string>;

    async function rows<T>(query: string): Promise<Array<T>> {
      const result: Awaited<ReturnType<ClickhouseClient["query"]>> =
        await client.query({
          query: query,
          format: "JSONEachRow",
          query_params: {
            projectId,
            shortLived,
            longLived,
            endedYesterday,
            endedToday,
          },
        });

      return (await result.json()) as Array<T>;
    }

    async function value(query: string): Promise<number> {
      const result: Array<{ v: string | number }> = await rows<{
        v: string | number;
      }>(`SELECT toUInt32(${query}) AS v`);

      return Number(result[0]?.v);
    }

    async function count(
      tableName: string,
      where: string = "1",
    ): Promise<number> {
      return value(
        `(SELECT count() FROM ${database}.${tableName} WHERE ${where})`,
      );
    }

    // Rows of one tenant in a table.
    async function rowsOf(
      table: TableUnderTest,
      tenant: string,
      tableName: string = tableOf(table),
      where: string = "1",
    ): Promise<number> {
      return count(
        tableName,
        `toString(${table.tenantColumn}) = {${tenant}:String} AND ${where}`,
      );
    }

    /*
     * The partitions of a table that still hold rows. A part TTL drops is
     * replaced by an empty one until the cleanup thread removes it, so only
     * parts with rows count.
     */
    async function partitions(tableName: string): Promise<Array<string>> {
      const result: Array<{ partition: string }> = await rows<{
        partition: string;
      }>(
        `SELECT DISTINCT partition FROM system.parts WHERE database = '${database}' AND table = '${tableName}' AND active AND rows > 0 ORDER BY partition`,
      );

      return result.map((row: { partition: string }): string => {
        return row.partition;
      });
    }

    /*
     * The parts of a table that hold rows. A rewritten part comes back under
     * a new name (a merge's level, a mutation's version), so the names show
     * whether anything was rewritten.
     */
    async function partsOf(tableName: string): Promise<Array<Part>> {
      return rows<Part>(
        `SELECT name, toUInt32(rows) AS rows FROM system.parts WHERE database = '${database}' AND table = '${tableName}' AND active AND rows > 0 ORDER BY name`,
      );
    }

    async function createTableQuery(tableName: string): Promise<string> {
      const result: Array<{ query: string }> = await rows<{ query: string }>(
        `SELECT create_table_query AS query FROM system.tables WHERE database = '${database}' AND name = '${tableName}'`,
      );

      return result[0]?.query || "";
    }

    // The TTL clause of a table, as ClickHouse formats it.
    async function ttlOf(tableName: string): Promise<string> {
      return (
        (await createTableQuery(tableName)).match(/ TTL (.*) SETTINGS /)?.[1] ||
        ""
      );
    }

    async function settingsOf(tableName: string): Promise<string> {
      return (await createTableQuery(tableName)).split(" SETTINGS ")[1] || "";
    }

    async function mutationCount(): Promise<number> {
      return value(
        `(SELECT count() FROM system.mutations WHERE database = '${database}')`,
      );
    }

    async function mutatedParts(): Promise<number> {
      await client.command({ query: "SYSTEM FLUSH LOGS" });

      return value(
        `(SELECT count() FROM system.part_log WHERE database = '${database}' AND toString(event_type) IN ('MutatePart', 'MutatePartStart'))`,
      );
    }

    /*
     * Holds every merge of a table, the TTL ones included: a part compared
     * before and after something must not be merged with its neighbour in
     * the month meanwhile.
     */
    async function holdMerges(table: TableUnderTest): Promise<void> {
      await client.command({
        query: `SYSTEM STOP MERGES ${database}.${tableOf(table)}`,
      });
      await client.command({
        query: `SYSTEM STOP TTL MERGES ${database}.${tableOf(table)}`,
      });
    }

    async function releaseMerges(table: TableUnderTest): Promise<void> {
      await client.command({
        query: `SYSTEM START MERGES ${database}.${tableOf(table)}`,
      });
      await client.command({
        query: `SYSTEM START TTL MERGES ${database}.${tableOf(table)}`,
      });
    }

    // What a chart reads of a rollup for one tenant: its merged states.
    async function aggregatesOf(
      table: TableUnderTest,
      tenant: string,
    ): Promise<string> {
      const result: Array<{ aggregates: string }> = await rows<{
        aggregates: string;
      }>(
        `SELECT concat(toString(sumMerge(valueSumState)), '/', toString(countMerge(valueCountState)), '/', toString(minMerge(valueMinState)), '/', toString(maxMerge(valueMaxState))) AS aggregates
        FROM ${database}.${tableOf(table)}
        WHERE toString(${table.tenantColumn}) = {${tenant}:String}`,
      );

      return result[0]?.aggregates || "";
    }

    async function serverDay(): Promise<string> {
      const result: Array<{ day: string }> = await rows<{ day: string }>(
        "SELECT toString(toStartOfDay(now())) AS day",
      );

      return result[0]!.day;
    }

    async function waitFor(
      description: string,
      condition: () => Promise<boolean>,
    ): Promise<void> {
      const deadline: number = Date.now() + WAIT_LIMIT_MS;

      while (!(await condition())) {
        if (Date.now() > deadline) {
          throw new Error(`Timed out waiting for ${description}`);
        }

        await sleep(POLL_INTERVAL_MS);
      }
    }

    async function sleep(ms: number): Promise<void> {
      await new Promise((resolve: (value: unknown) => void) => {
        setTimeout(resolve, ms);
      });
    }

    // A local table built from the model's own columns and keys.
    async function createLocalTable(data: {
      modelType: ModelType;
      ttl: string;
      settings: string;
      tableName: string;
    }): Promise<void> {
      const model: AnalyticsBaseModel = new data.modelType();
      const generator: StatementGenerator<AnalyticsBaseModel> =
        new StatementGenerator<AnalyticsBaseModel>({
          modelType: data.modelType,
          database: clickhouse,
        });

      const columns: Statement = generator.toColumnsCreateStatement(
        model.tableColumns,
      );

      await client.command({
        query: `CREATE TABLE ${database}.${data.tableName} (${columns.query}) ENGINE = ${model.tableEngine} PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) TTL ${data.ttl} SETTINGS ${data.settings}, merge_with_ttl_timeout = 1`,
        query_params: columns.query_params,
      });
    }

    /*
     * One INSERT, so one part per month. `select` gives each row's tenant,
     * its time (`t`) and its retention in days; every row is kept for its
     * retention from its time, which is what the recorder stamps on an
     * audit entry, and what a rollup's bucket keeps of its rows. A rollup
     * row holds the states of one value of 1.
     */
    async function insert(
      table: TableUnderTest,
      tableName: string,
      select: string,
    ): Promise<void> {
      const query: string = table.isRollup
        ? `INSERT INTO ${database}.${tableName} (projectId, name, ${table.tenantColumn}, bucketTime, valueSumState, valueCountState, valueMinState, valueMaxState, retentionDate)
          SELECT {projectId:String}, 'http.server.request.duration', tenant, t,
            initializeAggregation('sumState', toFloat64(1)),
            initializeAggregation('countState', toFloat64(1)),
            initializeAggregation('minState', toFloat64(1)),
            initializeAggregation('maxState', toFloat64(1)),
            t + toIntervalDay(days)
          FROM (${select})`
        : `INSERT INTO ${database}.${tableName} (projectId, resourceType, createdAt, retentionDate)
          SELECT tenant, 'Monitor', t, t + toIntervalDay(days)
          FROM (${select})`;

      await client.command({
        query,
        query_params: {
          projectId,
          shortLived,
          longLived,
          endedYesterday,
          endedToday,
        },
      });
    }

    // How far apart one tenant's rows are: an entry a second, a bucket a minute.
    function stepOf(table: TableUnderTest): number {
      return table.isRollup ? 60 : 1;
    }

    async function writeDays(
      table: TableUnderTest,
      tableName: string,
    ): Promise<void> {
      const step: number = stepOf(table);

      await insert(
        table,
        tableName,
        `SELECT {shortLived:String} AS tenant,
          ${EXPIRED_DAY} + toIntervalSecond(number * ${step}) AS t,
          ${SHORT_RETENTION_DAYS} AS days
        FROM numbers(${EXPIRED_DAY_ROWS})`,
      );

      await insert(
        table,
        tableName,
        `SELECT if(number < ${SHORT_LIVED_ROWS}, {shortLived:String}, {longLived:String}) AS tenant,
          ${MIXED_DAY} + toIntervalSecond(number * ${step}) AS t,
          if(number < ${SHORT_LIVED_ROWS}, ${SHORT_RETENTION_DAYS}, ${LONG_RETENTION_DAYS}) AS days
        FROM numbers(${SHORT_LIVED_ROWS + LONG_LIVED_ROWS})`,
      );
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

      // connect() creates the database it is pointed at.
      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      for (const table of TABLES) {
        const model: AnalyticsBaseModel = new table.modelType();

        // As an install created before the fix has it...
        await createLocalTable({
          modelType: table.modelType,
          ttl: OLD_TTL,
          settings: OLD_SETTINGS,
          tableName: tableOf(table),
        });

        // ...and as a fresh install creates it now.
        await createLocalTable({
          modelType: table.modelType,
          ttl: model.ttlExpression!,
          settings: model.tableSettings!,
          tableName: `${tableOf(table)}${FRESH_SUFFIX}`,
        });

        await writeDays(table, tableOf(table));
        await writeDays(table, `${tableOf(table)}${FRESH_SUFFIX}`);
      }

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

    test("before it: a month where every row expired is dropped, a month where a 180-day tenant wrote keeps every row of both", async () => {
      await waitFor(
        "the fully expired month to be dropped, and the fresh tables to drop the expired rows",
        async (): Promise<boolean> => {
          for (const table of TABLES) {
            if ((await partitions(tableOf(table))).length !== 1) {
              return false;
            }

            const fresh: string = `${tableOf(table)}${FRESH_SUFFIX}`;

            if (
              (await rowsOf(table, "shortLived", fresh)) !== 0 ||
              (await partitions(fresh)).length !== 1
            ) {
              return false;
            }
          }

          return true;
        },
      );
      await sleep(SETTLE_MS);

      for (const table of TABLES) {
        // The month only the 7-day tenant wrote: gone.
        expect(await partitions(tableOf(table))).toHaveLength(1);

        // The month it shared: all of it still there, its rows two weeks expired.
        expect(await rowsOf(table, "shortLived")).toBe(SHORT_LIVED_ROWS);
        expect(await rowsOf(table, "longLived")).toBe(LONG_LIVED_ROWS);
        expect(await count(tableOf(table), "retentionDate < now()")).toBe(
          SHORT_LIVED_ROWS,
        );

        // A fresh install keeps only what is still in retention.
        const fresh: string = `${tableOf(table)}${FRESH_SUFFIX}`;
        expect(await rowsOf(table, "shortLived", fresh)).toBe(0);
        expect(await rowsOf(table, "longLived", fresh)).toBe(LONG_LIVED_ROWS);
      }
    });

    test("the app's read filter already hides the expired rows: the cost is disk", async () => {
      // The predicate AnalyticsDatabaseService.getRetentionReadFilter appends.
      for (const table of TABLES) {
        expect(await count(tableOf(table), "retentionDate >= now()")).toBe(
          LONG_LIVED_ROWS,
        );
      }

      aggregatesBefore = new Map<string, string>();

      for (const table of ROLLUPS) {
        const aggregates: string = await aggregatesOf(table, "longLived");

        // Twenty buckets of one value of 1: sum, count, min, max.
        expect(aggregates).toBe(`${LONG_LIVED_ROWS}/${LONG_LIVED_ROWS}/1/1`);
        aggregatesBefore.set(tableOf(table), aggregates);
      }
    });

    test("it gives every table the TTL and the setting a fresh install has, and rewrites nothing doing it", async () => {
      /*
       * Hold merges, so the parts compared after the migration are the ones
       * it found.
       */
      const partsBefore: Map<string, Array<Part>> = new Map<
        string,
        Array<Part>
      >();

      for (const table of TABLES) {
        await holdMerges(table);

        partsBefore.set(tableOf(table), await partsOf(tableOf(table)));

        expect(await ttlOf(tableOf(table))).toBe(OLD_TTL_AS_SHOWN);
        expect(await settingsOf(tableOf(table))).toContain(
          "ttl_only_drop_parts = 1",
        );
      }

      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      for (const table of TABLES) {
        const tableName: string = tableOf(table);
        const settings: string = await settingsOf(tableName);
        const ttl: string = await ttlOf(tableName);

        // As system.tables shows an upgraded install's table: the fresh one's TTL.
        expect(ttl).not.toBe(OLD_TTL_AS_SHOWN);
        expect(ttl).toContain("toStartOfDay(retentionDate)");
        expect(ttl).toBe(await ttlOf(`${tableName}${FRESH_SUFFIX}`));
        expect(settings).toContain("ttl_only_drop_parts = 0");
        expect(settings).not.toContain("ttl_only_drop_parts = 1");
        // The rest of its settings, as they were.
        expect(settings).toContain(
          "non_replicated_deduplication_window = 10000",
        );
        expect(settings).toContain("merge_with_ttl_timeout = 1");

        // Still partitioned by month.
        expect(await createTableQuery(tableName)).toMatch(
          new RegExp(
            ` PARTITION BY \\(?toYYYYMM\\(${table.timeColumn}\\)\\)? PRIMARY KEY `,
          ),
        );

        // Every part the one it found.
        expect(await partsOf(tableName)).toEqual(partsBefore.get(tableName));
      }

      // No MATERIALIZE TTL was queued, and no part was rewritten.
      expect(await mutationCount()).toBe(0);
      expect(await mutatedParts()).toBe(0);
    });

    test("after it, a TTL merge removes the 7-day tenant's rows and keeps the 180-day tenant's, on every table", async () => {
      for (const table of TABLES) {
        await releaseMerges(table);
      }

      await waitFor("the expired rows to be removed", async () => {
        for (const table of TABLES) {
          if ((await rowsOf(table, "shortLived")) !== 0) {
            return false;
          }
        }

        return true;
      });
      await sleep(SETTLE_MS);

      for (const table of TABLES) {
        expect(await rowsOf(table, "shortLived")).toBe(0);
        expect(await rowsOf(table, "longLived")).toBe(LONG_LIVED_ROWS);

        // Nothing left on disk that a read would not see.
        expect(await count(tableOf(table), "retentionDate < now()")).toBe(0);
      }

      // What a chart reads of the 180-day tenant: as it was.
      for (const table of ROLLUPS) {
        expect(await aggregatesOf(table, "longLived")).toBe(
          aggregatesBefore.get(tableOf(table)),
        );
      }

      // Still no mutation: the TTL merges did it.
      expect(await mutationCount()).toBe(0);
    });

    test("each expired row leaves within a day: by the first midnight after its retention ended", async () => {
      /*
       * Rows of two 7-day tenants, recorded either side of the midnight
       * seven days ago - so their retention ended either side of today's
       * midnight - written in one part with rows of the 180-day tenant
       * that outlive them. Merges are held while they are written and
       * counted, so none is removed before it is counted. The day is read
       * once, so a run across midnight compares the day it wrote.
       */
      for (const table of TABLES) {
        await holdMerges(table);
      }

      const day: string = await serverDay();
      const midnight: string = `toDateTime('${day}')`;
      const sevenDaysBefore: string = `(${midnight} - INTERVAL ${SHORT_RETENTION_DAYS} DAY)`;

      for (const table of TABLES) {
        const step: number = stepOf(table);

        await insert(
          table,
          tableOf(table),
          `SELECT
            multiIf(number < ${ROUNDING_ROWS}, {endedYesterday:String}, number < ${2 * ROUNDING_ROWS}, {endedToday:String}, {longLived:String}) AS tenant,
            multiIf(
              number < ${ROUNDING_ROWS}, ${sevenDaysBefore} - toIntervalSecond((number + 1) * ${step}),
              number < ${2 * ROUNDING_ROWS}, ${sevenDaysBefore} + toIntervalSecond((number - ${ROUNDING_ROWS}) * ${step}),
              number = ${2 * ROUNDING_ROWS}, ${sevenDaysBefore} - toIntervalSecond(${step}),
              ${sevenDaysBefore}
            ) AS t,
            if(number < ${2 * ROUNDING_ROWS}, ${SHORT_RETENTION_DAYS}, ${LONG_RETENTION_DAYS}) AS days
          FROM numbers(${2 * ROUNDING_ROWS + 2})`,
        );

        // One tenant's retention ended before today's midnight...
        expect(
          await rowsOf(
            table,
            "endedYesterday",
            tableOf(table),
            `retentionDate < ${midnight}`,
          ),
        ).toBe(ROUNDING_ROWS);
        // ...the other's at or after it, the first of them at it: a read no longer returns that one.
        expect(
          await rowsOf(
            table,
            "endedToday",
            tableOf(table),
            `retentionDate >= ${midnight}`,
          ),
        ).toBe(ROUNDING_ROWS);
        expect(
          await rowsOf(
            table,
            "endedToday",
            tableOf(table),
            "retentionDate <= now()",
          ),
        ).toBeGreaterThanOrEqual(1);
      }

      for (const table of TABLES) {
        await releaseMerges(table);
      }

      await waitFor(
        "the rows whose retention ended yesterday to be removed",
        async () => {
          for (const table of TABLES) {
            if ((await rowsOf(table, "endedYesterday")) !== 0) {
              return false;
            }
          }

          return true;
        },
      );
      await sleep(SETTLE_MS);

      const sameDay: boolean = (await serverDay()) === day;

      for (const table of TABLES) {
        // Retention ended at 23:59 yesterday at the latest: gone.
        expect(await rowsOf(table, "endedYesterday")).toBe(0);

        if (sameDay) {
          // Retention ended today: kept until tonight's midnight...
          expect(await rowsOf(table, "endedToday")).toBe(ROUNDING_ROWS);

          // ...when the first part still holding them is due again.
          expect(
            await value(
              `(SELECT min(delete_ttl_info_min) = ${midnight} + INTERVAL 1 DAY FROM system.parts WHERE database = '${database}' AND table = '${tableOf(table)}' AND active AND rows > 0)`,
            ),
          ).toBe(1);
        }

        // The rows that outlive them in the same part: still there.
        expect(await rowsOf(table, "longLived")).toBe(LONG_LIVED_ROWS + 2);
      }

      expect(await mutationCount()).toBe(0);
    });

    test("running it again changes nothing", async () => {
      const ttls: Array<string> = [];
      const parts: Array<Array<Part>> = [];

      for (const table of TABLES) {
        await holdMerges(table);

        ttls.push(await ttlOf(tableOf(table)));
        parts.push(await partsOf(tableOf(table)));
      }

      await new UnpinMonthPartitionsFromLongestRetention().migrate();

      for (const [index, table] of TABLES.entries()) {
        expect(await ttlOf(tableOf(table))).toBe(ttls[index]);
        expect(await settingsOf(tableOf(table))).toContain(
          "ttl_only_drop_parts = 0",
        );
        expect(await partsOf(tableOf(table))).toEqual(parts[index]);
      }

      expect(await mutationCount()).toBe(0);
    });

    test("a table that does not exist is skipped, not a failure", async () => {
      await client.command({
        query: `DROP TABLE ${database}.${tableOf(TABLES[3]!)}`,
      });

      await expect(
        new UnpinMonthPartitionsFromLongestRetention().migrate(),
      ).resolves.toBeUndefined();

      expect(await settingsOf(tableOf(TABLES[0]!))).toContain(
        "ttl_only_drop_parts = 0",
      );
    });
  },
);

describe("unpin month partitions ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
