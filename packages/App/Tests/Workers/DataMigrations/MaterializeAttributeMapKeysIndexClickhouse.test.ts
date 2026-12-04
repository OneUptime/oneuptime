import {
  setTimeout as nodeSetTimeout,
  clearTimeout as nodeClearTimeout,
} from "timers";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

// A single node without a cluster: ON CLUSTER is left out, as CI's server has none.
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

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { ClickHouseSettings } from "Common/Server/Services/AnalyticsDatabaseService";
import MetricService from "Common/Server/Services/MetricService";
import { getStorageTableName } from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import MaterializeAttributeMapKeysIndex, {
  ATTRIBUTE_MAP_KEYS_INDEX_MODELS,
} from "../../../FeatureSet/Workers/DataMigrations/MaterializeAttributeMapKeysIndex";

/*
 * MaterializeAttributeMapKeysIndex AGAINST A REAL CLICKHOUSE (#12623).
 *
 * The four tables are built from their models, then lose
 * idx_attribute_map_keys, as an install from before it has them; the log
 * table gets its lines in several inserts, with a rare key in a few. Boot
 * then adds the definition alone, which no part already written carries:
 * a read by the map's keys prunes nothing. The migration builds the index
 * for those parts, and the same read prunes the granules idx_attribute_keys
 * prunes, with either analyzer, and finds the same rows.
 *
 * Opt in against a local, disposable ClickHouse server (24.8 and 26.7 are
 * the versions this was written against), for example
 *   docker run --rm -p 127.0.0.1:8193:8123 -e CLICKHOUSE_PASSWORD=test clickhouse/clickhouse-server:24.8
 * then TEST_CLICKHOUSE_URL=http://default:test@localhost:8193 npx jest <this file>.
 * The suite creates and removes only its own uniquely named database.
 */
const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `attribute_map_keys_${process.pid}_${Date.now()}`;
const GRANULE_ROWS: number = 1024;
const INSERTS: number = 4;
const ROWS_PER_INSERT: number = 20000;
// One line in 10,000 has the rare key: a few granules of the 80.
const RARE_EVERY: number = 10000;

type ModelType = { new (): AnalyticsBaseModel };

integration(
  "MaterializeAttributeMapKeysIndex against a real ClickHouse",
  () => {
    let client: ClickhouseClient;
    let older: ClickhouseClient | null = null;
    let original: Record<string, unknown> = {};

    const logTable: string = getStorageTableName(
      new ATTRIBUTE_MAP_KEYS_INDEX_MODELS[0]!().tableName,
    );

    async function value(
      query: string,
      on?: ClickhouseClient,
    ): Promise<number> {
      const result: { json: () => Promise<unknown> } = await (
        on || client
      ).query({ query, format: "JSONEachRow" });
      const [row] = (await result.json()) as Array<{ v: string | number }>;

      return Number(row?.v);
    }

    // The granules a read by `condition` keeps, per index, from EXPLAIN.
    async function granules(
      condition: string,
      on?: ClickhouseClient,
    ): Promise<Record<string, string>> {
      const result: { text: () => Promise<string> } = await (
        on || client
      ).query({
        query: `EXPLAIN indexes = 1 SELECT count() FROM ${logTable} WHERE ${condition}`,
        format: "TabSeparatedRaw",
      });
      const kept: Record<string, string> = {};
      let current: string | null = null;

      for (const line of (await result.text()).split("\n")) {
        const trimmed: string = line.trim();

        if (trimmed.startsWith("Name: ")) {
          current = trimmed.substring("Name: ".length);
        }

        if (trimmed.startsWith("Granules: ") && current) {
          kept[current] = trimmed.substring("Granules: ".length);
        }
      }

      return kept;
    }

    async function mutationsDone(): Promise<void> {
      for (let attempt: number = 0; attempt < 240; attempt++) {
        const pending: number = await value(
          `SELECT count() AS v FROM system.mutations WHERE database = '${database}' AND NOT is_done`,
        );

        if (pending === 0) {
          return;
        }

        await new Promise<void>((resolve: () => void): void => {
          nodeSetTimeout(resolve, 250);
        });
      }

      throw new Error("The index build did not finish in 60 s.");
    }

    beforeAll(async (): Promise<void> => {
      jest.spyOn(globalThis, "setTimeout").mockImplementation(nodeSetTimeout);
      jest
        .spyOn(globalThis, "clearTimeout")
        .mockImplementation(nodeClearTimeout);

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
        request_timeout: 120000,
      };
      const admin: ClickhouseDatabase = new ClickhouseDatabase(options);
      const adminClient: ClickhouseClient = await admin.connect(options);

      await adminClient.command({ query: `CREATE DATABASE ${database}` });
      await adminClient.close();

      const testOptions: ClickHouseClientConfigOptions = {
        ...options,
        database,
      };
      const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(
        testOptions,
      );

      client = await clickhouse.connect(testOptions);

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

      // The four tables as an install from before the index has them.
      for (const modelType of ATTRIBUTE_MAP_KEYS_INDEX_MODELS as Array<ModelType>) {
        const model: AnalyticsBaseModel = new modelType();
        const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
          modelType,
          database: clickhouse,
        }).toColumnsCreateStatement(model.tableColumns);
        const table: string = getStorageTableName(model.tableName);

        await client.command({
          query: `CREATE TABLE ${table} (${columns.query}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")}) SETTINGS index_granularity = ${GRANULE_ROWS}, index_granularity_bytes = 0`,
          query_params: columns.query_params,
        });
        await client.command({
          query: `ALTER TABLE ${table} DROP INDEX idx_attribute_map_keys`,
        });
      }

      // Several parts of log lines, merges stopped so they stay unindexed.
      await client.command({ query: `SYSTEM STOP MERGES ${logTable}` });

      for (let insert: number = 0; insert < INSERTS; insert++) {
        const first: number = insert * ROWS_PER_INSERT;

        await client.command({
          query: `INSERT INTO ${logTable} (_id, projectId, primaryEntityId, primaryEntityType, time, timeUnixNano, severityText, severityNumber, body, attributes, attributeKeys, retentionDate) SELECT toString(generateUUIDv4(number)), '0192f1a0-0000-7000-8000-000000012623', '0192f1a0-0000-7000-8000-00000001262a', 'OpenTelemetry', toDateTime64('2026-12-03 00:00:00', 9) + toIntervalMillisecond(number * 50), 0, 'Information', 9, 'request handled', attrs, mapKeys(attrs), now() + INTERVAL 30 DAY FROM (SELECT number, mapConcat(map('http.method', 'GET', 'http.route', concat('/orders/', toString(number % 100)), 'service.name', 'checkout'), if(number % ${RARE_EVERY} = 3, map('rare.key', 'yes'), map())) AS attrs FROM numbers(${first}, ${ROWS_PER_INSERT}))`,
        });
      }

      // Boot adds the definition: metadata only, no part already written has it.
      await client.command({
        query: `ALTER TABLE ${logTable} ADD INDEX IF NOT EXISTS idx_attribute_map_keys mapKeys(attributes) TYPE bloom_filter(0.01) GRANULARITY 1`,
      });

      const found: { json: () => Promise<unknown> } = await client.query({
        query:
          "SELECT name FROM system.settings WHERE name IN ('enable_analyzer', 'allow_experimental_analyzer') ORDER BY name = 'enable_analyzer' DESC LIMIT 1",
        format: "JSONEachRow",
      });
      const [setting] = (await found.json()) as Array<{ name: string }>;

      if (setting) {
        const olderOptions: ClickHouseClientConfigOptions = {
          ...testOptions,
          clickhouse_settings: { [setting.name]: 0 } as ClickHouseSettings,
        };
        older = await new ClickhouseDatabase(olderOptions).connect(
          olderOptions,
        );
      }
    });

    afterAll(async (): Promise<void> => {
      Object.assign(MetricService, original);

      if (client) {
        try {
          await client.command({
            query: `DROP DATABASE IF EXISTS ${database}`,
          });
        } finally {
          await client.close();
        }
      }

      if (older) {
        await older.close();
      }

      jest.restoreAllMocks();
    });

    test("before the migration, the parts already written have no index over the map's keys", async () => {
      const kept: Record<string, string> = await granules(
        "mapContains(attributes, 'rare.key')",
      );
      expect(
        await value(
          `SELECT count() AS v FROM system.parts WHERE database = '${database}' AND table = '${logTable}' AND active`,
        ),
      ).toBe(INSERTS);

      // The index exists, and skips nothing: no part has it.
      if (kept["idx_attribute_map_keys"]) {
        const [left, handed] = kept["idx_attribute_map_keys"]
          .split("/")
          .map(Number);

        expect(handed).toBeGreaterThan(0);
        expect(left).toBe(handed);
      }
    });

    test("the migration builds it for every part, and a read by the map's keys prunes what idx_attribute_keys prunes, with either analyzer", async () => {
      // The build is a mutation, which stopped merges would hold back too.
      await client.command({ query: `SYSTEM START MERGES ${logTable}` });
      await new MaterializeAttributeMapKeysIndex().migrate();
      await mutationsDone();

      for (const on of [client, older]) {
        if (!on) {
          continue;
        }

        const byColumn: Record<string, string> = await granules(
          "has(attributeKeys, 'rare.key')",
          on,
        );
        const byMap: Record<string, string> = await granules(
          "mapContains(attributes, 'rare.key')",
          on,
        );
        const [kept, handed] =
          byMap["idx_attribute_map_keys"]!.split("/").map(Number);

        expect(byMap["idx_attribute_map_keys"]).toBe(
          byColumn["idx_attribute_keys"],
        );
        expect(kept).toBeGreaterThan(0);
        expect(kept).toBeLessThan(handed!);
        expect(
          await value(
            `SELECT count() AS v FROM ${logTable} WHERE mapContains(attributes, 'rare.key')`,
            on,
          ),
        ).toBe((INSERTS * ROWS_PER_INSERT) / RARE_EVERY);
      }
    });

    test("every table has the index, built over the map's keys, and no row changed", async () => {
      for (const modelType of ATTRIBUTE_MAP_KEYS_INDEX_MODELS as Array<ModelType>) {
        const table: string = getStorageTableName(new modelType().tableName);

        expect(
          await value(
            `SELECT count() AS v FROM system.data_skipping_indices WHERE database = '${database}' AND table = '${table}' AND name = 'idx_attribute_map_keys' AND expr = 'mapKeys(attributes)'`,
          ),
        ).toBe(1);
      }

      expect(await value(`SELECT count() AS v FROM ${logTable}`)).toBe(
        INSERTS * ROWS_PER_INSERT,
      );
    });

    test("running it again changes nothing and fails nothing", async () => {
      const before: number = await value(
        `SELECT count() AS v FROM ${logTable} WHERE mapContains(attributes, 'rare.key')`,
      );

      await new MaterializeAttributeMapKeysIndex().migrate();
      await mutationsDone();

      expect(
        await value(
          `SELECT count() AS v FROM ${logTable} WHERE mapContains(attributes, 'rare.key')`,
        ),
      ).toBe(before);
      expect(
        await value(
          `SELECT count() AS v FROM system.mutations WHERE database = '${database}' AND latest_fail_reason != ''`,
        ),
      ).toBe(0);
    });
  },
);
