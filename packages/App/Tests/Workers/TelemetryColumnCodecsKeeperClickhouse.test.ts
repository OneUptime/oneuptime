import { JSONObject } from "Common/Types/JSON";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import MetricService from "Common/Server/Services/MetricService";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import SetMeasuredCodecsOnTelemetryColumns, {
  COLUMNS_GIVEN_A_CODEC,
  CodecChange,
  getCodecChanges,
  getModelsOfEveryTable,
  normalizeCodec,
} from "../../FeatureSet/Workers/DataMigrations/SetMeasuredCodecsOnTelemetryColumns";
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
 * SetMeasuredCodecsOnTelemetryColumns on a ClickHouse cluster of one shard
 * and two replicas coordinated by Keeper (#12232).
 *
 * Every table the migration changes - each with a createdAt, the exception,
 * audit log, network flow and Kubernetes cost tables among them - is
 * created as production creates it (StatementGenerator, cluster mode: a
 * Replicated local table ON CLUSTER behind a Distributed one, with its
 * engine, keys, TTL, skip indexes and projections), then set back to the
 * codecs an earlier release created it with: none on the columns #12232
 * gave one, DoubleDelta then ZSTD(1) on a flow's end. Rows are written,
 * and the migration run:
 *
 *   - each column it changes has its model's codec on both replicas, and
 *     keeps its type; every other column is as it was, and so are the
 *     skip indexes;
 *   - no mutation is queued and no part rewritten: both replicas keep the
 *     same parts and the same rows;
 *   - run again, it sends nothing.
 *
 * Opt-in: it needs the cluster, which the docker compose file beside it
 * starts (Tests/Workers/Fixtures/ClickhouseKeeperCluster):
 *
 *   docker compose -f Tests/Workers/Fixtures/ClickhouseKeeperCluster/docker-compose.yml up -d --wait
 *   TEST_CLICKHOUSE_KEEPER_CLUSTER_URL=http://default:test@localhost:18461 \
 *     npx jest Tests/Workers/TelemetryColumnCodecsKeeperClickhouse.test.ts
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

// Some 20 tables, each created, set back and changed ON CLUSTER.
jest.setTimeout(900000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const CLUSTER: string = "oneuptime";
const REPLICAS: Array<string> = ["replica-1", "replica-2"];

const database: string = `codec_keeper_test_${process.pid}_${Date.now()}`;

const ROWS: number = 3000;

const INTEGER_TYPE: RegExp = /^U?Int(8|16|32|64)$/;
const FLOAT_TYPE: RegExp = /^Float(32|64)$/;

type ModelType = { new (): AnalyticsBaseModel };

// Every table the migration changes: those whose model has createdAt.
const MODELS: Array<ModelType> = getModelsOfEveryTable().filter(
  (modelType: ModelType): boolean => {
    return Boolean(new modelType().getTableColumn("createdAt"));
  },
);

const TABLES: Array<string> = MODELS.map((modelType: ModelType): string => {
  return new modelType().tableName;
});

// The tables that have more columns changed than createdAt.
const MEASURED_TABLES: Array<string> = COLUMNS_GIVEN_A_CODEC.map(
  (entry: { modelType: ModelType }): string => {
    return new entry.modelType().tableName;
  },
);

// What an earlier release declared for a column #12232 changed, where it declared one.
const EARLIER_CODECS: Record<string, string> = {
  flowEndAt: "DoubleDelta, ZSTD(1)",
};

// A column on one replica: its type and its codec.
interface ColumnState {
  type: string;
  default: string;
  codec: string;
}

// What one replica holds of one table.
interface TableState {
  columns: Record<string, ColumnState>;
  parts: Array<string>;
  rows: string;
  checksum: string;
  indexes: Array<string>;
}

integration(
  "The codecs #12232 measured, set ON CLUSTER on one shard of two replicas with Keeper",
  () => {
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    let changes: Array<CodecChange> = [];
    let before: Record<string, Record<string, TableState>> = {};
    const savedEnvironment: Record<string, string | undefined> = {};
    const service: {
      database: unknown;
      databaseClient: unknown;
      migrationDatabase: unknown;
      migrationDatabaseClient: unknown;
    } = MetricService as never;
    const original: Record<string, unknown> = {};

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

    // Once every DDL task of the suite's database has finished on every host.
    async function waitForTheDdl(): Promise<void> {
      await waitUntil("every DDL task has finished", async () => {
        const pending: Array<JSONObject> = await rows(
          `SELECT toString(count()) AS tasks FROM system.distributed_ddl_queue WHERE cluster = '${CLUSTER}' AND status != 'Finished' AND query LIKE '%${database}%'`,
        );

        return pending[0]?.["tasks"] === "0";
      });
    }

    async function command(query: string): Promise<void> {
      await client.command({ query: query });
    }

    /*
     * A value for a column of this type; null leaves the type's default.
     * Each row's text is its own, so a table that replaces rows of the same
     * key (ReplacingMergeTree) keeps every row of the insert.
     */
    function valueFor(column: string, type: string): string | null {
      const inner: string = type
        .replace(/^LowCardinality\((.*)\)$/, "$1")
        .replace(/^Nullable\((.*)\)$/, "$1");

      if (column === "retentionDate") {
        return "now() + INTERVAL 30 DAY";
      }

      if (inner === "String") {
        return `concat('${column}-', toString(number))`;
      }

      if (INTEGER_TYPE.test(inner)) {
        return "number % 1000";
      }

      if (FLOAT_TYPE.test(inner)) {
        return "number / 10";
      }

      if (inner === "Bool") {
        return "number % 2 = 0";
      }

      if (inner === "DateTime" || inner.startsWith("DateTime(")) {
        return "now() - toIntervalSecond(number)";
      }

      if (inner.startsWith("DateTime64")) {
        return "now64(3) - toIntervalSecond(number)";
      }

      // Today, so a TTL on the day keeps the row.
      if (inner === "Date" || inner === "Date32") {
        return "today()";
      }

      if (inner === "Map(String, String)") {
        return "map('k', toString(number % 5))";
      }

      if (inner === "Array(String)") {
        return "['k']";
      }

      return null;
    }

    async function writeRows(table: string): Promise<void> {
      const columns: Array<JSONObject> = await rows(
        `SELECT name, type FROM system.columns WHERE database = '${database}' AND table = '${table}Local' AND default_kind NOT IN ('MATERIALIZED', 'ALIAS', 'EPHEMERAL') ORDER BY position`,
      );

      const names: Array<string> = [];
      const values: Array<string> = [];

      for (const column of columns) {
        const value: string | null = valueFor(
          String(column["name"]),
          String(column["type"]),
        );

        if (value !== null) {
          names.push(`\`${String(column["name"])}\``);
          values.push(value);
        }
      }

      await command(
        `INSERT INTO ${database}.${table} (${names.join(", ")}) SELECT ${values.join(", ")} FROM numbers(${ROWS}) SETTINGS insert_distributed_sync = 1`,
      );
    }

    // What each replica holds of a table: its columns, parts, rows and a checksum of them.
    async function stateOnEachReplica(
      table: string,
    ): Promise<Record<string, TableState>> {
      const states: Record<string, TableState> = {};

      for (const replica of REPLICAS) {
        states[replica] = {
          columns: {},
          parts: [],
          rows: "0",
          checksum: "",
          indexes: [],
        };
      }

      for (const row of await rows(
        `SELECT hostName() AS replica, name, type, concat(default_kind, ' ', default_expression) AS columnDefault, compression_codec AS codec FROM clusterAllReplicas('${CLUSTER}', system.columns) WHERE database = '${database}' AND table = '${table}Local'`,
      )) {
        states[String(row["replica"])]!.columns[String(row["name"])] = {
          type: String(row["type"]),
          default: String(row["columnDefault"]),
          codec: String(row["codec"]),
        };
      }

      for (const row of await rows(
        `SELECT hostName() AS replica, arraySort(groupArray(name)) AS parts FROM clusterAllReplicas('${CLUSTER}', system.parts) WHERE database = '${database}' AND table = '${table}Local' AND active GROUP BY replica`,
      )) {
        states[String(row["replica"])]!.parts = row["parts"] as Array<string>;
      }

      for (const row of await rows(
        `SELECT hostName() AS replica, toString(count()) AS c, toString(sum(cityHash64(*))) AS h FROM clusterAllReplicas('${CLUSTER}', ${database}.${table}Local) GROUP BY replica`,
      )) {
        states[String(row["replica"])]!.rows = String(row["c"]);
        states[String(row["replica"])]!.checksum = String(row["h"]);
      }

      for (const row of await rows(
        `SELECT hostName() AS replica, arraySort(groupArray(concat(name, ' ', type_full, ' ', expr))) AS indexes FROM clusterAllReplicas('${CLUSTER}', system.data_skipping_indices) WHERE database = '${database}' AND table = '${table}Local' GROUP BY replica`,
      )) {
        states[String(row["replica"])]!.indexes = row[
          "indexes"
        ] as Array<string>;
      }

      return states;
    }

    function changesOf(table: string): Array<CodecChange> {
      return changes.filter((change: CodecChange): boolean => {
        return change.tableName === table;
      });
    }

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_KEEPER_CLUSTER_URL must point at a local, disposable ClickHouse cluster.",
        );
      }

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

      await command(
        `CREATE DATABASE IF NOT EXISTS ${database} ON CLUSTER '${CLUSTER}'`,
      );

      Object.assign(original, {
        database: service.database,
        databaseClient: service.databaseClient,
        migrationDatabase: service.migrationDatabase,
        migrationDatabaseClient: service.migrationDatabaseClient,
      });
      service.database = clickhouse;
      service.databaseClient = client;
      service.migrationDatabase = clickhouse;
      service.migrationDatabaseClient = client;

      changes = getCodecChanges().filter((change: CodecChange): boolean => {
        return TABLES.includes(change.tableName);
      });

      for (const modelType of MODELS) {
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

      // The tables as an earlier release created them, one ALTER a table.
      for (const table of TABLES) {
        const setBack: Array<string> = changesOf(table).map(
          (change: CodecChange): string => {
            const earlier: string | undefined = EARLIER_CODECS[change.column];

            return earlier
              ? `MODIFY COLUMN \`${change.column}\` CODEC(${earlier})`
              : `MODIFY COLUMN \`${change.column}\` REMOVE CODEC`;
          },
        );

        await command(
          `ALTER TABLE ${database}.${table}Local ON CLUSTER '${CLUSTER}' ${setBack.join(", ")}`,
        );
      }

      await waitForTheDdl();

      for (const table of TABLES) {
        await writeRows(table);
      }

      // Written through one replica; the other fetches the parts.
      for (const table of TABLES) {
        await waitUntil(
          `both replicas hold the ${ROWS} rows of ${table}`,
          async () => {
            const counts: Array<JSONObject> = await rows(
              `SELECT hostName() AS replica, toString(count()) AS c FROM clusterAllReplicas('${CLUSTER}', ${database}.${table}Local) GROUP BY replica`,
            );

            return (
              counts.length === REPLICAS.length &&
              counts.every((row: JSONObject): boolean => {
                return row["c"] === String(ROWS);
              })
            );
          },
        );
      }

      before = {};

      for (const table of TABLES) {
        before[table] = await stateOnEachReplica(table);
      }
    });

    afterAll(async (): Promise<void> => {
      Object.assign(service, original);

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

    test("the tables start as an earlier release left them: the columns #12232 changes have no codec, a flow's end DoubleDelta", () => {
      // Every table has its createdAt changed; the four measured, more columns.
      expect(TABLES.length).toBeGreaterThan(10);

      for (const table of TABLES) {
        expect(
          changesOf(table).some((change: CodecChange): boolean => {
            return change.column === "createdAt";
          }),
        ).toBe(true);
        expect(changesOf(table).length > 1).toBe(
          MEASURED_TABLES.includes(table),
        );
      }

      for (const table of MEASURED_TABLES) {
        expect(TABLES).toContain(table);
      }

      for (const change of changes) {
        for (const replica of REPLICAS) {
          expect(
            normalizeCodec(
              before[change.tableName]![replica]!.columns[change.column]!.codec,
            ),
          ).toBe(normalizeCodec(EARLIER_CODECS[change.column] ?? ""));
        }
      }
    });

    test("the migration gives each column its model's codec on both replicas, and changes nothing else", async () => {
      await new SetMeasuredCodecsOnTelemetryColumns().migrate();
      await waitForTheDdl();

      for (const table of TABLES) {
        const after: Record<string, TableState> =
          await stateOnEachReplica(table);
        const changed: Map<string, string> = new Map<string, string>(
          changesOf(table).map((change: CodecChange): [string, string] => {
            return [change.column, change.codec];
          }),
        );

        for (const replica of REPLICAS) {
          const was: TableState = before[table]![replica]!;
          const is: TableState = after[replica]!;

          expect(Object.keys(is.columns).sort()).toEqual(
            Object.keys(was.columns).sort(),
          );

          for (const [column, state] of Object.entries(is.columns)) {
            // Its type and default, always as they were.
            expect(`${table}.${column}: ${state.type} ${state.default}`).toBe(
              `${table}.${column}: ${was.columns[column]!.type} ${was.columns[column]!.default}`,
            );

            // Its codec: the model's for a changed column, as it was for any other.
            expect(`${table}.${column}: ${normalizeCodec(state.codec)}`).toBe(
              `${table}.${column}: ${normalizeCodec(
                changed.has(column)
                  ? changed.get(column)!
                  : was.columns[column]!.codec,
              )}`,
            );
          }

          // The skip indexes, as they were.
          expect(is.indexes).toEqual(was.indexes);
        }
      }
    });

    test("no part is rewritten: no mutation, and both replicas keep the same parts and the same rows", async () => {
      const mutations: Array<JSONObject> = await rows(
        `SELECT toString(count()) AS c FROM clusterAllReplicas('${CLUSTER}', system.mutations) WHERE database = '${database}'`,
      );

      expect(mutations[0]?.["c"]).toBe("0");

      for (const table of TABLES) {
        const after: Record<string, TableState> =
          await stateOnEachReplica(table);

        for (const replica of REPLICAS) {
          expect(after[replica]!.parts.length).toBeGreaterThan(0);
          expect(after[replica]!.parts).toEqual(before[table]![replica]!.parts);
          expect(after[replica]!.rows).toBe(String(ROWS));
          expect(after[replica]!.checksum).toBe(
            before[table]![replica]!.checksum,
          );
        }
      }
    });

    test("run again, it sends nothing", async () => {
      const execute: ReturnType<typeof jest.spyOn> = jest.spyOn(
        MetricService,
        "execute",
      );

      try {
        await new SetMeasuredCodecsOnTelemetryColumns().migrate();

        expect(execute).not.toHaveBeenCalled();
      } finally {
        execute.mockRestore();
      }
    });
  },
);
