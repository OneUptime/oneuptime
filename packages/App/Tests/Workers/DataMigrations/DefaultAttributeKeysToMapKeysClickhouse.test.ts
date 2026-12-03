import fs from "fs";
import path from "path";
import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import KubernetesCostAllocation from "Common/Models/AnalyticsModels/KubernetesCostAllocation";
import Log from "Common/Models/AnalyticsModels/Log";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import { JsonCompactEachRowLines } from "Common/Server/Utils/AnalyticsDatabase/JsonCompactEachRowBody";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import StatementGenerator from "Common/Server/Utils/AnalyticsDatabase/StatementGenerator";
import { mapKeysDefaultExpression } from "Common/Types/AnalyticsDatabase/MapKeysColumn";
import { JSONObject } from "Common/Types/JSON";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * ------------------------------------------------------------------
 * ROWS THAT LEAVE THEIR KEYS OUT ARE STORED WITH THEIR MAP'S KEYS,
 * IN A REAL CLICKHOUSE (#12226).
 *
 * attributeKeys keeps the keys of attributes a second time, for the bloom
 * filter the attribute filters read; labelKeys does the same for the cost
 * allocations' labels. This suite builds the log and cost allocation tables
 * as an install has them before the upgrade - the model's own columns, the
 * keys column without a DEFAULT, behind a Distributed table - and shows:
 *
 *   - a row that leaves its keys out is stored with none, even with the
 *     DEFAULT on the local table: the Distributed table fills the column
 *     from its own default first;
 *   - DefaultAttributeKeysToMapKeys puts DEFAULT mapKeys(<map>) on both
 *     tables of each, rewriting no part and queueing no mutation, keeping
 *     the codec and the skip index; again, it changes nothing;
 *   - then a row that leaves its keys out is stored with its map's keys,
 *     however the service writes it (JSONEachRow, with its columns named
 *     once, with a null in the column), and the filters find it by them; a
 *     row that sends its keys stores what it sent, and the rows stored
 *     before keep theirs.
 *
 * Opt in locally by pointing TEST_CLICKHOUSE_URL at a disposable server:
 *
 *   docker run -d --rm -p 18125:8123 -e CLICKHOUSE_PASSWORD=test \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18125 \
 *     npx jest Tests/Workers/DataMigrations/DefaultAttributeKeysToMapKeysClickhouse.test.ts
 *
 * CI's server has no Keeper, so the tables are MergeTree on its own
 * `default` cluster and ON CLUSTER is left out of the migration's
 * statements. The App Test workflow provides the server; the guard at the
 * bottom fails the run there if it ever goes missing.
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
    // CI's server has no Keeper to run ON CLUSTER with.
    onClusterClause: (): string => {
      return "";
    },
  };
});

import KubernetesCostAllocationService from "Common/Server/Services/KubernetesCostAllocationService";
import LogService from "Common/Server/Services/LogService";
import MetricService from "Common/Server/Services/MetricService";
import DefaultAttributeKeysToMapKeys from "../../../FeatureSet/Workers/DataMigrations/DefaultAttributeKeysToMapKeys";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

jest.setTimeout(240000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const database: string = `map_keys_default_${process.pid}_${Date.now()}`;

const GOLDEN_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "Telemetry",
  "Fixtures",
  "IngestRowsByteForByte",
);

// The log rows ingest builds, from the golden files.
function goldenLogRows(): Array<JSONObject> {
  const rows: Array<JSONObject> = [];

  for (const file of fs.readdirSync(GOLDEN_DIR)) {
    let table: string | null = null;

    for (const line of fs
      .readFileSync(path.join(GOLDEN_DIR, file), "utf-8")
      .split("\n")) {
      const header: RegExpMatchArray | null = line.match(/^# (\S+) \(/);

      if (header) {
        table = header[1]!;
        continue;
      }

      if (line && table === "LogItemV3") {
        rows.push(JSON.parse(line) as JSONObject);
      }
    }
  }

  return rows;
}

interface WiredService {
  database: ClickhouseDatabase;
  databaseClient: ClickhouseClient | null;
  ingestDatabase: ClickhouseDatabase;
  ingestDatabaseClient: ClickhouseClient | null;
  migrationDatabase: ClickhouseDatabase;
  migrationDatabaseClient: ClickhouseClient | null;
  statementGenerator: StatementGenerator<AnalyticsBaseModel>;
  model: AnalyticsBaseModel;
}

interface PartState {
  table: string;
  name: string;
  modified: string;
}

const ENV_KEYS: Array<string> = ["CLICKHOUSE_INSERT_JSON_COMPACT"];

integration(
  "rows that leave their keys out are stored with their map's keys, in a real ClickHouse",
  () => {
    let options: ClickHouseClientConfigOptions;
    let clickhouse: ClickhouseDatabase;
    let client: ClickhouseClient;
    const wired: Array<{
      service: WiredService;
      saved: Partial<WiredService>;
    }> = [];
    const savedEnv: Record<string, string | undefined> = {};

    const log: WiredService = LogService as unknown as WiredService;
    const costs: WiredService =
      KubernetesCostAllocationService as unknown as WiredService;
    const golden: Array<JSONObject> = goldenLogRows();

    let sequence: number = 0;

    // Rows of their own, so each test finds just the rows it wrote.
    function tagged(
      rows: Array<JSONObject>,
      tag: string,
      keepKeys: boolean,
    ): Array<JSONObject> {
      return rows.map((row: JSONObject): JSONObject => {
        // Padded, so ORDER BY _id is the order they were written in.
        const copy: JSONObject = {
          ...row,
          _id: `${tag}-${String(sequence++).padStart(6, "0")}`,
        };

        if (!keepKeys) {
          delete copy["attributeKeys"];
        }

        return copy;
      });
    }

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

    // Each row of a tag: whether its keys are its map's, and the keys stored.
    async function storedKeys(
      tag: string,
    ): Promise<
      Array<{ id: string; keys: Array<string>; mapKeys: Array<string> }>
    > {
      return rowsOf(
        `SELECT _id AS id, attributeKeys AS keys, mapKeys(attributes) AS mapKeys FROM ${database}.LogItemV3 WHERE startsWith(_id, {tag:String}) ORDER BY _id`,
        { tag: `${tag}-` },
      );
    }

    async function columnState(
      table: string,
      column: string,
    ): Promise<{ kind: string; expression: string; codec: string } | null> {
      const found: Array<{ kind: string; expression: string; codec: string }> =
        await rowsOf(
          "SELECT default_kind AS kind, default_expression AS expression, compression_codec AS codec FROM system.columns WHERE database = {db:String} AND table = {table:String} AND name = {column:String}",
          { db: database, table: table, column: column },
        );

      return found[0] || null;
    }

    async function activeParts(): Promise<Array<PartState>> {
      return rowsOf<PartState>(
        "SELECT table, name, toString(modification_time) AS modified FROM system.parts WHERE database = {db:String} AND active ORDER BY table, name",
        { db: database },
      );
    }

    // Wires a service - reads, inserts, migrations, DDL - to this database.
    function wire(service: WiredService): void {
      wired.push({
        service,
        saved: {
          database: service.database,
          databaseClient: service.databaseClient,
          ingestDatabase: service.ingestDatabase,
          ingestDatabaseClient: service.ingestDatabaseClient,
          migrationDatabase: service.migrationDatabase,
          migrationDatabaseClient: service.migrationDatabaseClient,
          statementGenerator: service.statementGenerator,
        },
      });

      service.database = clickhouse;
      service.databaseClient = client;
      service.ingestDatabase = clickhouse;
      service.ingestDatabaseClient = client;
      service.migrationDatabase = clickhouse;
      service.migrationDatabaseClient = client;
      service.statementGenerator = new StatementGenerator<AnalyticsBaseModel>({
        modelType: service.model.constructor as { new (): AnalyticsBaseModel },
        database: clickhouse,
      });
    }

    /*
     * A table as an install has it before the upgrade: the model's own
     * columns, the keys column without its DEFAULT, and the Distributed
     * table in front of it. The DEFAULT comes out of the statement, not the
     * model: every instance of a model shares its columns, the services'
     * included.
     */
    async function createTablesBeforeTheUpgrade(
      modelType: { new (): AnalyticsBaseModel },
      keysColumn: string,
      mapColumn: string,
    ): Promise<void> {
      const model: AnalyticsBaseModel = new modelType();

      const columns: Statement = new StatementGenerator<AnalyticsBaseModel>({
        modelType: modelType,
        database: clickhouse,
      }).toColumnsCreateStatement(model.tableColumns);

      const withDefault: string = `${keysColumn} Array(String) DEFAULT ${mapKeysDefaultExpression(mapColumn)} `;
      expect(columns.query).toContain(withDefault);

      await client.command({
        query: `CREATE TABLE ${database}.${model.tableName}Local (${columns.query.replace(withDefault, `${keysColumn} Array(String) `)}) ENGINE = MergeTree PARTITION BY (${model.partitionKey}) PRIMARY KEY (${model.primaryKeys.join(", ")}) ORDER BY (${model.sortKeys.join(", ")})`,
        query_params: columns.query_params,
      });
      await client.command({
        query: `CREATE TABLE ${database}.${model.tableName} AS ${database}.${model.tableName}Local ENGINE = Distributed('default', ${database}, ${model.tableName}Local, ${model.shardingKey})`,
      });
    }

    async function insertThroughWrapper(
      table: string,
      rows: Array<JSONObject>,
    ): Promise<void> {
      await client.insert({
        table: `${database}.${table}`,
        values: rows,
        format: "JSONEachRow",
        clickhouse_settings: { insert_distributed_sync: 1 },
      });
    }

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      for (const key of ENV_KEYS) {
        savedEnv[key] = process.env[key];
      }

      options = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: database,
        request_timeout: 120000,
      };

      // Connecting creates the database.
      clickhouse = new ClickhouseDatabase(options);
      client = await clickhouse.connect(options);

      await createTablesBeforeTheUpgrade(Log, "attributeKeys", "attributes");
      await createTablesBeforeTheUpgrade(
        KubernetesCostAllocation,
        "labelKeys",
        "labels",
      );

      /*
       * The log rows written before the upgrade, keys and all; in two
       * inserts, so there are parts for the migration not to touch.
       */
      expect(golden.length).toBeGreaterThan(20);
      await insertThroughWrapper(
        "LogItemV3",
        tagged(golden.slice(0, 20), "before", true),
      );
      await insertThroughWrapper(
        "LogItemV3",
        tagged(golden.slice(20), "before", true),
      );

      // ClickHouseMigrationUtil reads the schema through MetricService.
      wire(log);
      wire(costs);
      wire(MetricService as unknown as WiredService);
    });

    afterEach(() => {
      for (const key of ENV_KEYS) {
        if (savedEnv[key] === undefined) {
          delete process.env[key];
        } else {
          process.env[key] = savedEnv[key];
        }
      }
      jest.restoreAllMocks();
    });

    afterAll(async (): Promise<void> => {
      for (const { service, saved } of wired) {
        Object.assign(service, saved);
      }

      if (client) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${database} SYNC`,
        });
        await client.close();
      }
    });

    test("before the upgrade, a row that leaves its keys out is stored with none, even with the DEFAULT on the local table alone", async () => {
      await insertThroughWrapper(
        "LogItemV3",
        tagged(golden.slice(0, 3), "nodefault", false),
      );

      for (const row of await storedKeys("nodefault")) {
        expect(row.keys).toEqual([]);
        expect(row.mapKeys.length).toBeGreaterThan(0);
      }

      /*
       * The local table's DEFAULT is not enough: the Distributed table
       * fills the column from its own default before the row reaches it.
       * (On a copy, so the tables the migration runs on stay as they were.)
       */
      await client.command({
        query: `CREATE TABLE ${database}.LogLocalOnly AS ${database}.LogItemV3Local ENGINE = MergeTree PARTITION BY toYYYYMMDD(time) PRIMARY KEY (projectId, time, primaryEntityId) ORDER BY (projectId, time, primaryEntityId)`,
      });
      await client.command({
        query: `CREATE TABLE ${database}.LogLocalOnlyWrapper AS ${database}.LogLocalOnly ENGINE = Distributed('default', ${database}, LogLocalOnly, rand())`,
      });
      await client.command({
        query: `ALTER TABLE ${database}.LogLocalOnly MODIFY COLUMN attributeKeys DEFAULT mapKeys(attributes)`,
      });
      await insertThroughWrapper(
        "LogLocalOnlyWrapper",
        tagged(golden.slice(0, 3), "localonly", false),
      );

      expect(
        await scalar(
          `SELECT countIf(empty(attributeKeys)) AS n FROM ${database}.LogLocalOnly`,
        ),
      ).toBe(3);

      await client.command({
        query: `DROP TABLE ${database}.LogLocalOnlyWrapper SYNC`,
      });
      await client.command({
        query: `DROP TABLE ${database}.LogLocalOnly SYNC`,
      });
    });

    test("the migration puts DEFAULT mapKeys(<map>) on both tables of each, rewriting no part and queueing no mutation", async () => {
      const partsBefore: Array<PartState> = await activeParts();
      const codecBefore: string = (await columnState(
        "LogItemV3Local",
        "attributeKeys",
      ))!.codec;

      expect(partsBefore.length).toBeGreaterThanOrEqual(3);
      expect(codecBefore).toBe("CODEC(ZSTD(3))");

      await new DefaultAttributeKeysToMapKeys().migrate();

      for (const [table, column, map] of [
        ["LogItemV3Local", "attributeKeys", "attributes"],
        ["LogItemV3", "attributeKeys", "attributes"],
        ["KubernetesCostAllocationV1Local", "labelKeys", "labels"],
        ["KubernetesCostAllocationV1", "labelKeys", "labels"],
      ] as Array<[string, string, string]>) {
        expect({
          table,
          ...(await columnState(table, column)),
          codec: undefined,
        }).toEqual({
          table,
          kind: "DEFAULT",
          expression: `mapKeys(${map})`,
          codec: undefined,
        });
      }

      // Metadata only: the same parts, untouched, nothing queued, the codec and index kept.
      expect(await activeParts()).toEqual(partsBefore);
      expect(
        await scalar(
          `SELECT count() AS n FROM system.mutations WHERE database = '${database}'`,
        ),
      ).toBe(0);
      expect(
        (await columnState("LogItemV3Local", "attributeKeys"))!.codec,
      ).toBe(codecBefore);
      expect(
        await scalar(
          `SELECT count() AS n FROM system.data_skipping_indices WHERE database = '${database}' AND table = 'LogItemV3Local' AND name = 'idx_attribute_keys' AND expr = 'attributeKeys'`,
        ),
      ).toBe(1);

      // Again: nothing to do, nothing sent.
      const logStatements: ReturnType<typeof jest.spyOn> = jest.spyOn(
        LogService,
        "execute",
      );
      await new DefaultAttributeKeysToMapKeys().migrate();

      expect(logStatements).not.toHaveBeenCalled();
      expect(await activeParts()).toEqual(partsBefore);
    });

    test("then a row that leaves its keys out is stored with its map's keys, however the service writes it", async () => {
      // As the service inserts rows today: their columns named once, from their own keys.
      await LogService.insertJsonRows(
        tagged(golden.slice(0, 10), "compact", false),
        { dedupToken: `compact-${Date.now()}` },
      );

      // As JSONEachRow, with compact inserts switched off.
      process.env["CLICKHOUSE_INSERT_JSON_COMPACT"] = "false";
      await LogService.insertJsonRows(
        tagged(golden.slice(10, 20), "eachrow", false),
        { dedupToken: `eachrow-${Date.now()}` },
      );
      delete process.env["CLICKHOUSE_INSERT_JSON_COMPACT"];

      // As a worker posts them to the writer: every model column named, a null in attributeKeys.
      const lines: JsonCompactEachRowLines | null =
        LogService.encodeJsonCompactLines(
          tagged(golden.slice(20, 30), "nulls", false),
        );
      expect(lines).not.toBeNull();
      expect(JSON.parse(lines!.names.toString("utf-8"))).toContain(
        "attributeKeys",
      );
      await LogService.insertJsonCompactLines(lines!, {
        dedupToken: `nulls-${Date.now()}`,
      });

      for (const tag of ["compact", "eachrow", "nulls"]) {
        const stored: Array<{
          id: string;
          keys: Array<string>;
          mapKeys: Array<string>;
        }> = await storedKeys(tag);

        expect({ tag, rows: stored.length }).toEqual({ tag, rows: 10 });
        for (const row of stored) {
          expect(row.keys).toEqual(row.mapKeys);
          expect(row.keys.length).toBeGreaterThan(0);
        }
      }

      // The filters find them by their keys.
      const someKey: string = (await storedKeys("nulls"))[0]!.mapKeys[0]!;
      expect(
        await scalar(
          `SELECT count() AS n FROM ${database}.LogItemV3 WHERE startsWith(_id, 'nulls-') AND has(attributeKeys, '${someKey.replace(/[\\']/g, "\\$&")}')`,
        ),
      ).toBe(
        (await storedKeys("nulls")).filter(
          (row: { mapKeys: Array<string> }) => {
            return row.mapKeys.includes(someKey);
          },
        ).length,
      );
    });

    test("a row that sends its keys stores what it sent, and the rows stored before keep theirs", async () => {
      const sent: Array<JSONObject> = tagged(golden.slice(0, 2), "sent", true);
      sent[0]!["attributeKeys"] = ["as", "the", "writer", "sent", "them"];

      await LogService.insertJsonRows(sent, {
        dedupToken: `sent-${Date.now()}`,
      });

      const stored: Array<{ id: string; keys: Array<string> }> =
        await storedKeys("sent");

      expect(
        stored.map((row: { keys: Array<string> }) => {
          return row.keys;
        }),
      ).toEqual([
        ["as", "the", "writer", "sent", "them"],
        sent[1]!["attributeKeys"] as Array<string>,
      ]);

      // Written before the upgrade: the keys they were written with.
      const before: Array<{ id: string; keys: Array<string> }> =
        await storedKeys("before");

      expect(before).toHaveLength(golden.length);
      before.forEach((row: { keys: Array<string> }, index: number) => {
        expect(row.keys).toEqual(golden[index]!["attributeKeys"]);
      });

      // And the row written with none before the DEFAULT keeps none.
      for (const row of await storedKeys("nodefault")) {
        expect(row.keys).toEqual([]);
      }
    });

    test("a cost allocation that leaves its label keys out is stored with its labels' keys", async () => {
      await insertThroughWrapper("KubernetesCostAllocationV1", [
        {
          projectId: "6f0d8bb1-6c55-4a39-a0a9-6b0a4a4e5a10",
          kubernetesClusterId: "0b6a3a2e-21d8-4f0e-9c1b-6a3cbb0c7d11",
          windowStart: "2026-12-03 10:00:00",
          windowEnd: "2026-12-03 11:00:00",
          namespace: "checkout",
          labels: { team: "payments", app: "checkout", env: "production" },
        },
      ]);

      expect(
        await rowsOf<{ labelKeys: Array<string> }>(
          `SELECT labelKeys FROM ${database}.KubernetesCostAllocationV1 WHERE namespace = 'checkout'`,
        ),
      ).toEqual([{ labelKeys: ["team", "app", "env"] }]);
    });
  },
);

describe("DefaultAttributeKeysToMapKeys ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
    }
  });
});
