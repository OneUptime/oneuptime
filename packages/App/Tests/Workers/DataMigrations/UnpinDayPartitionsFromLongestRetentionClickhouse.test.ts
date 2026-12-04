import ObjectID from "Common/Types/ObjectID";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import ChangeEvent from "Common/Models/AnalyticsModels/ChangeEvent";
import ExceptionInstance from "Common/Models/AnalyticsModels/ExceptionInstance";
import KubernetesCostAllocation from "Common/Models/AnalyticsModels/KubernetesCostAllocation";
import Profile from "Common/Models/AnalyticsModels/Profile";
import ProfileSample from "Common/Models/AnalyticsModels/ProfileSample";
import RumSession from "Common/Models/AnalyticsModels/RumSession";
import SecurityEvent from "Common/Models/AnalyticsModels/SecurityEvent";
import Span from "Common/Models/AnalyticsModels/Span";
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
 * UnpinDayPartitionsFromLongestRetention against a real ClickHouse.
 *
 * The unit suite pins the statements. This one shows what they do to the
 * data. It builds the eight tables the way an install created before #12219
 * has them - the models' own columns, keys and projections, with
 * `TTL retentionDate DELETE` and ttl_only_drop_parts = 1 - and, beside each,
 * the table as a fresh install creates it now. Into each it writes:
 *
 *   - a day, five days ago, where two services wrote side by side: one
 *     that keeps its data a day (expired four days ago) and one that keeps
 *     it thirty days (25 days left) - one part, as a day's rows are once
 *     merged;
 *   - a day, ten days ago, from the one-day service only: every row of it
 *     expired.
 *
 * Before the migration ClickHouse drops the second day outright and keeps
 * every row of the first, on every table: that is the bug, a service kept
 * a month holding the other's expired day on disk. The fresh tables have
 * already lost the expired rows. The migration rewrites nothing when it
 * runs, and leaves each table with the TTL and the settings a fresh install
 * has; after it, TTL removes the one-day service's rows and keeps the
 * thirty-day service's, projections included.
 *
 * TTL merges are paced by merge_with_ttl_timeout (4 hours by default); the
 * tables here set it to 1 second. The CI server is a single node without a
 * cluster, so ON CLUSTER is left out of the statements and the tables are
 * plain MergeTree / ReplacingMergeTree - the local table names, the TTL and
 * the setting are the migration's own.
 *
 * The App Test workflow provides the ClickHouse server; the guard at the
 * bottom fails the run there if it ever goes missing. Locally:
 *
 *   docker run -d --rm -p 18124:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *     npx jest Tests/Workers/DataMigrations/UnpinDayPartitionsFromLongestRetentionClickhouse.test.ts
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
import UnpinDayPartitionsFromLongestRetention from "../../../FeatureSet/Workers/DataMigrations/UnpinDayPartitionsFromLongestRetention";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `unpin_day_partitions_test_${process.pid}_${Date.now()}`;

type ModelType = { new (): AnalyticsBaseModel };

interface TableUnderTest {
  modelType: ModelType;
  // The time the table is partitioned on.
  timeColumn: string;
  // The column that tells the two services (applications, clusters) apart.
  serviceColumn: string;
}

const TABLES: Array<TableUnderTest> = [
  {
    modelType: Span,
    timeColumn: "startTime",
    serviceColumn: "primaryEntityId",
  },
  {
    modelType: ExceptionInstance,
    timeColumn: "time",
    serviceColumn: "primaryEntityId",
  },
  {
    modelType: Profile,
    timeColumn: "startTime",
    serviceColumn: "primaryEntityId",
  },
  {
    modelType: ProfileSample,
    timeColumn: "time",
    serviceColumn: "primaryEntityId",
  },
  {
    modelType: SecurityEvent,
    timeColumn: "time",
    serviceColumn: "primaryEntityId",
  },
  {
    modelType: RumSession,
    timeColumn: "startTime",
    serviceColumn: "rumApplicationId",
  },
  {
    modelType: KubernetesCostAllocation,
    timeColumn: "windowStart",
    serviceColumn: "kubernetesClusterId",
  },
  {
    modelType: ChangeEvent,
    timeColumn: "time",
    serviceColumn: "primaryEntityId",
  },
];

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

const MIXED_DAY: string =
  "toStartOfDay(now() - INTERVAL 5 DAY) + INTERVAL 12 HOUR";
const EXPIRED_DAY: string =
  "toStartOfDay(now() - INTERVAL 10 DAY) + INTERVAL 12 HOUR";

const SHORT_RETENTION_DAYS: number = 1;
const LONG_RETENTION_DAYS: number = 30;

const SHORT_LIVED_ROWS: number = 200;
const LONG_LIVED_ROWS: number = 20;
const EXPIRED_DAY_ROWS: number = 100;

const POLL_INTERVAL_MS: number = 500;
const WAIT_LIMIT_MS: number = 120000;

// Long enough for merge_with_ttl_timeout = 1 to have come round several times.
const SETTLE_MS: number = 5000;

const projectId: string = ObjectID.generate().toString();
// Keeps its data a day.
const shortLivedService: string = ObjectID.generate().toString();
// Keeps its data thirty days.
const longLivedService: string = ObjectID.generate().toString();

interface Part {
  name: string;
  rows: number;
}

integration("UnpinDayPartitionsFromLongestRetention against ClickHouse", () => {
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

  // Parts per table, as the migration found them.
  let partsBefore: Map<string, Array<Part>>;

  async function rows<T>(query: string): Promise<Array<T>> {
    const result: Awaited<ReturnType<ClickhouseClient["query"]>> =
      await client.query({
        query: query,
        format: "JSONEachRow",
        query_params: { projectId, shortLivedService, longLivedService },
      });

    return (await result.json()) as Array<T>;
  }

  async function value(query: string): Promise<number> {
    const result: Array<{ v: string | number }> = await rows<{
      v: string | number;
    }>(`SELECT toUInt32(${query}) AS v`);

    return Number(result[0]?.v);
  }

  /*
   * The rows a table holds, read from the rows themselves: an aggregate
   * projection could answer a count by service too, and ClickHouse 24.8
   * does not rebuild one in the TTL merge that deletes rows.
   */
  async function count(
    tableName: string,
    where: string = "1",
  ): Promise<number> {
    return value(
      `(SELECT count() FROM ${database}.${tableName} WHERE ${where} SETTINGS optimize_use_projections = 0)`,
    );
  }

  // Rows of one service in a table.
  async function rowsOf(
    table: TableUnderTest,
    service: string,
    tableName: string = tableOf(table),
  ): Promise<number> {
    return count(
      tableName,
      `toString(${table.serviceColumn}) = {${service}:String}`,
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

  // A local table built from the model's own columns, keys and projections.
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

    // As boot schema-sync adds them, before any row is written.
    for (const projection of model.projections || []) {
      await client.command({
        query: `ALTER TABLE ${database}.${data.tableName} ADD PROJECTION IF NOT EXISTS ${projection.name} (${projection.query})`,
      });
    }
  }

  /*
   * One INSERT per table and day, so each day is one part. Every row is
   * ingested at the time it happened, and kept for its service's
   * retention from then: what ingest stamps.
   */
  async function writeDays(
    table: TableUnderTest,
    tableName: string,
  ): Promise<void> {
    const insert: (data: {
      day: string;
      rows: number;
      longLivedFrom: number;
    }) => Promise<void> = async (data: {
      day: string;
      rows: number;
      longLivedFrom: number;
    }): Promise<void> => {
      const longLived: string = `number >= ${data.longLivedFrom}`;

      await client.command({
        query: `INSERT INTO ${database}.${tableName} (projectId, ${table.serviceColumn}, ${table.timeColumn}, createdAt, retentionDate)
        SELECT {projectId:String},
          if(${longLived}, {longLivedService:String}, {shortLivedService:String}),
          toDateTime64(${data.day}, 9) + toIntervalSecond(number) AS t,
          toDateTime(t),
          toDateTime(t) + toIntervalDay(if(${longLived}, ${LONG_RETENTION_DAYS}, ${SHORT_RETENTION_DAYS}))
        FROM numbers(${data.rows})`,
        query_params: { projectId, shortLivedService, longLivedService },
      });
    };

    await insert({
      day: EXPIRED_DAY,
      rows: EXPIRED_DAY_ROWS,
      longLivedFrom: EXPIRED_DAY_ROWS,
    });

    await insert({
      day: MIXED_DAY,
      rows: SHORT_LIVED_ROWS + LONG_LIVED_ROWS,
      longLivedFrom: SHORT_LIVED_ROWS,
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

  test("before it: a day where every row expired is dropped, a day where one service lives on keeps every row of both", async () => {
    await waitFor(
      "the fully expired day to be dropped, and the fresh tables to drop the expired rows",
      async (): Promise<boolean> => {
        for (const table of TABLES) {
          if ((await partitions(tableOf(table))).length !== 1) {
            return false;
          }

          const fresh: string = `${tableOf(table)}${FRESH_SUFFIX}`;

          if (
            (await rowsOf(table, "shortLivedService", fresh)) !== 0 ||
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
      // The day the one-day service wrote alone: gone.
      expect(await partitions(tableOf(table))).toHaveLength(1);

      // The day it shared: all of it still there, its rows long expired.
      expect(await rowsOf(table, "shortLivedService")).toBe(SHORT_LIVED_ROWS);
      expect(await rowsOf(table, "longLivedService")).toBe(LONG_LIVED_ROWS);
      expect(await count(tableOf(table), "retentionDate < now()")).toBe(
        SHORT_LIVED_ROWS,
      );

      // A fresh install keeps only what is still in retention.
      const fresh: string = `${tableOf(table)}${FRESH_SUFFIX}`;
      expect(await rowsOf(table, "shortLivedService", fresh)).toBe(0);
      expect(await rowsOf(table, "longLivedService", fresh)).toBe(
        LONG_LIVED_ROWS,
      );
    }
  });

  test("the app's read filter already hides the expired rows: the cost is disk, every day of it", async () => {
    // The predicate AnalyticsDatabaseService.getRetentionReadFilter appends.
    for (const table of TABLES) {
      expect(await count(tableOf(table), "retentionDate >= now()")).toBe(
        LONG_LIVED_ROWS,
      );
    }
  });

  test("it gives every table the TTL and the setting a fresh install has, and rewrites nothing doing it", async () => {
    /*
     * Hold TTL merges, so the parts compared after the migration are the
     * ones it found.
     */
    partsBefore = new Map<string, Array<Part>>();

    for (const table of TABLES) {
      await client.command({
        query: `SYSTEM STOP TTL MERGES ${database}.${tableOf(table)}`,
      });

      partsBefore.set(tableOf(table), await partsOf(tableOf(table)));

      expect(await ttlOf(tableOf(table))).toBe(OLD_TTL_AS_SHOWN);
      expect(await settingsOf(tableOf(table))).toContain(
        "ttl_only_drop_parts = 1",
      );
    }

    await new UnpinDayPartitionsFromLongestRetention().migrate();

    for (const table of TABLES) {
      const tableName: string = tableOf(table);
      const settings: string = await settingsOf(tableName);

      expect(await ttlOf(tableName)).not.toBe(OLD_TTL_AS_SHOWN);
      expect(await ttlOf(tableName)).toBe(
        await ttlOf(`${tableName}${FRESH_SUFFIX}`),
      );
      expect(settings).toContain("ttl_only_drop_parts = 0");
      expect(settings).not.toContain("ttl_only_drop_parts = 1");
      // The rest of its settings, as they were.
      expect(settings).toContain("non_replicated_deduplication_window = 10000");
      expect(settings).toContain("merge_with_ttl_timeout = 1");

      // Every part the one it found.
      expect(await partsOf(tableName)).toEqual(partsBefore.get(tableName));
    }

    // The raw tables line rows up with the time they are partitioned on.
    expect(await ttlOf(tableOf(TABLES[0]!))).toContain(
      "dateDiff('second', createdAt, startTime)",
    );

    // No MATERIALIZE TTL was queued, and no part was rewritten.
    expect(await mutationCount()).toBe(0);
    expect(await mutatedParts()).toBe(0);
  });

  test("after it, the one-day service's rows go and the thirty-day service's stay, on every table", async () => {
    for (const table of TABLES) {
      await client.command({
        query: `SYSTEM START TTL MERGES ${database}.${tableOf(table)}`,
      });
    }

    await waitFor("the expired rows to be removed", async () => {
      for (const table of TABLES) {
        if ((await rowsOf(table, "shortLivedService")) !== 0) {
          return false;
        }
      }

      return true;
    });
    await sleep(SETTLE_MS);

    for (const table of TABLES) {
      expect(await rowsOf(table, "shortLivedService")).toBe(0);
      expect(await rowsOf(table, "longLivedService")).toBe(LONG_LIVED_ROWS);

      // Nothing left on disk that a read would not see.
      expect(await count(tableOf(table), "retentionDate < now()")).toBe(0);
    }

    // Still no mutation: the TTL merges did it.
    expect(await mutationCount()).toBe(0);
  });

  test("the projections the TTL merges rebuilt hold only what is left", async () => {
    /*
     * Each projection of each table with one, as stored with the part the
     * TTL merge wrote, against the same projection of the fresh table: the
     * projection counts what is left, not the expired rows the old part
     * had. ClickHouse 26.7 rebuilds an aggregate projection in that merge.
     * 24.8 and 25.3 do not: there it goes on counting the deleted rows
     * until their part is dropped whole, as it counted them while they
     * stayed on disk before the migration. So this holds on 26.7, where CI
     * runs it, and not on those.
     */
    for (const table of TABLES) {
      const projectionNames: Array<string> = (
        new table.modelType().projections || []
      ).map((projection: { name: string }): string => {
        return projection.name;
      });

      if (projectionNames.length === 0) {
        continue;
      }

      const projectionRows: (
        tableName: string,
      ) => Promise<Array<{ name: string; rows: number }>> = async (
        tableName: string,
      ): Promise<Array<{ name: string; rows: number }>> => {
        return rows<{ name: string; rows: number }>(
          `SELECT name, toUInt32(sum(rows)) AS rows FROM system.projection_parts
          WHERE database = '${database}' AND table = '${tableName}' AND active
            AND parent_name IN (SELECT name FROM system.parts WHERE database = '${database}' AND table = '${tableName}' AND active AND rows > 0 AND partition = (SELECT toString(toYYYYMMDD(${MIXED_DAY}))))
          GROUP BY name ORDER BY name`,
        );
      };

      const migrated: Array<{ name: string; rows: number }> =
        await projectionRows(tableOf(table));

      expect(
        migrated.map((projection: { name: string }): string => {
          return projection.name;
        }),
      ).toEqual([...projectionNames].sort());

      expect(migrated).toEqual(
        await projectionRows(`${tableOf(table)}${FRESH_SUFFIX}`),
      );
    }

    // A read through the span table's service projection counts the spans left.
    const throughProjection: Array<{ service: string; spans: number }> =
      await rows<{ service: string; spans: number }>(
        `SELECT toString(primaryEntityId) AS service, toUInt32(count()) AS spans
        FROM ${database}.${tableOf(TABLES[0]!)}
        WHERE projectId = {projectId:String}
        GROUP BY service
        SETTINGS optimize_use_projections = 1, force_optimize_projection_name = 'proj_agg_by_service'`,
      );

    expect(throughProjection).toEqual([
      { service: longLivedService, spans: LONG_LIVED_ROWS },
    ]);
  });

  test("on a fresh install, a day of spans stamped ahead of the ingest clock is one TTL, lined up on startTime", async () => {
    /*
     * Ingested at noon, kept thirty days; every tenth row stamped 30
     * seconds into the day by a clock 40 seconds ahead of the one that
     * ingested it the evening before. Rounded on retentionDate alone, those
     * would expire a day before the rest of the day and cost it a rewrite.
     */
    // Read once, so a run across midnight compares the day it wrote.
    const dayRows: Array<{ day: string }> = await rows<{ day: string }>(
      "SELECT toString(toStartOfDay(now() - INTERVAL 2 DAY)) AS day",
    );
    const day: string = `toDateTime('${dayRows[0]!.day}')`;

    for (const table of [TABLES[0]!, TABLES[2]!]) {
      const tableName: string = `${tableOf(table)}${FRESH_SUFFIX}`;

      await client.command({
        query: `INSERT INTO ${database}.${tableName} (projectId, primaryEntityId, startTime, createdAt, retentionDate)
        SELECT {projectId:String}, {longLivedService:String},
          if(number % 10 = 0, toDateTime64(${day} + INTERVAL 30 SECOND, 9), toDateTime64(${day} + INTERVAL 12 HOUR + toIntervalSecond(number), 9)) AS t,
          if(number % 10 = 0, ${day} - INTERVAL 10 SECOND, toDateTime(t) + INTERVAL 2 SECOND) AS c,
          c + INTERVAL 30 DAY
        FROM numbers(100)`,
        query_params: { projectId, longLivedService },
      });

      const bounds: Array<{ lined: number }> = await rows<{ lined: number }>(
        `SELECT toUInt8(delete_ttl_info_min = ${day} + INTERVAL 31 DAY AND delete_ttl_info_max = ${day} + INTERVAL 31 DAY) AS lined
        FROM system.parts
        WHERE database = '${database}' AND table = '${tableName}' AND active
          AND partition_id = toString(toYYYYMMDD(${day}))`,
      );

      expect(bounds).toEqual([{ lined: 1 }]);
    }
  });

  test("running it again changes nothing", async () => {
    const ttls: Array<string> = [];
    const parts: Array<Array<Part>> = [];

    for (const table of TABLES) {
      ttls.push(await ttlOf(tableOf(table)));
      parts.push(await partsOf(tableOf(table)));
    }

    await new UnpinDayPartitionsFromLongestRetention().migrate();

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
      query: `DROP TABLE ${database}.${tableOf(TABLES[1]!)}`,
    });

    await expect(
      new UnpinDayPartitionsFromLongestRetention().migrate(),
    ).resolves.toBeUndefined();

    expect(await settingsOf(tableOf(TABLES[0]!))).toContain(
      "ttl_only_drop_parts = 0",
    );
  });
});

describe("unpin day partitions ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
