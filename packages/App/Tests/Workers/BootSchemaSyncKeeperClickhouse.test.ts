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
 * The ON CLUSTER statements boot's schema sync sends (#12138), against a
 * ClickHouse cluster of one shard and two replicas coordinated by Keeper -
 * the layout every install runs (a single node is a cluster of one).
 *
 * Boot sent CREATE TABLE IF NOT EXISTS ... ON CLUSTER for every analytics
 * table on every start: on a compose install of 18.3.0, 34 of them, which
 * took 5.5 of the 6.9 seconds the sync added to every restart, though each
 * did nothing once the table existed. Boot now reads once which tables
 * every host has, and sends the CREATE only for a table that some host
 * lacks. Here AnalyticsTableManagement runs with one table's service, and
 * ClickHouse's own query log says what reached the cluster:
 *
 *   - the first boot creates the local table and the Distributed table in
 *     front of it, ON CLUSTER, on both replicas;
 *   - a boot of the unchanged schema sends no ON CLUSTER statement at all,
 *     and every table stays as it was;
 *   - a model that gained a column, the skip index on it and a projection
 *     has them added on both replicas by the next boot, the Distributed
 *     table re-made to show the column, the table not created again; and
 *     the boot after that sends nothing;
 *   - a replica without the local table, as a host new to the cluster is,
 *     gets it from the next boot's CREATE TABLE IF NOT EXISTS ... ON
 *     CLUSTER, and nothing else is sent.
 *
 * Each of the App's three pools connected with CREATE DATABASE IF NOT
 * EXISTS ... ON CLUSTER on every start, as well. connect() now sends it
 * only while some replica lacks the database: the last test connects pools
 * to a database of its own, before and after both replicas have it, and
 * after one has lost it.
 *
 * Opt-in: it needs the cluster, which the docker compose file beside the
 * erasure suite starts (Tests/Workers/Fixtures/ClickhouseKeeperCluster):
 *
 *   docker compose -f Tests/Workers/Fixtures/ClickhouseKeeperCluster/docker-compose.yml up -d --wait
 *   TEST_CLICKHOUSE_KEEPER_CLUSTER_URL=http://default:test@localhost:18461 \
 *     npx jest Tests/Workers/BootSchemaSyncKeeperClickhouse.test.ts
 *   docker compose -f Tests/Workers/Fixtures/ClickhouseKeeperCluster/docker-compose.yml down
 *
 * The suite creates and drops only its own database, on both replicas.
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

// Boot's table management, without every service it syncs.
jest.mock("Common/Server/Services/Index", () => {
  return {
    __esModule: true,
    AnalyticsServices: [],
    default: [],
  };
});

import AnalyticsBaseModel from "Common/Models/AnalyticsModels/AnalyticsBaseModel/AnalyticsBaseModel";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import * as ClusterConfig from "Common/Server/Utils/AnalyticsDatabase/ClusterConfig";
import { Statement } from "Common/Server/Utils/AnalyticsDatabase/Statement";
import Route from "Common/Types/API/Route";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import Projection from "Common/Types/AnalyticsDatabase/Projection";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "Common/Types/JSON";
import AnalyticsTableManagement from "../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";

const endpoint: string | undefined =
  process.env["TEST_CLICKHOUSE_KEEPER_CLUSTER_URL"];

jest.setTimeout(300000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const CLUSTER: string = "oneuptime";
const REPLICAS: Array<string> = ["replica-1", "replica-2"];

const database: string = `boot_schema_sync_keeper_test_${process.pid}_${Date.now()}`;

// The database the connect() test has its pools make.
const connectDatabase: string = `${database}_connect`;

const TABLE: string = "BootSchemaSyncTest";
const LOCAL_TABLE: string = `${TABLE}Local`;

function columns(withService: boolean): Array<AnalyticsTableColumn> {
  const declared: Array<AnalyticsTableColumn> = [
    new AnalyticsTableColumn({
      key: "projectId",
      title: "Project",
      description: "Project",
      required: true,
      type: TableColumnType.ObjectID,
    }),
    new AnalyticsTableColumn({
      key: "traceId",
      title: "Trace",
      description: "Trace",
      required: true,
      type: TableColumnType.Text,
      skipIndex: {
        name: "idx_trace_id",
        type: SkipIndexType.BloomFilter,
        params: [0.01],
        granularity: 1,
      },
    }),
  ];

  if (withService) {
    declared.push(
      new AnalyticsTableColumn({
        key: "serviceId",
        title: "Service",
        description: "Service",
        required: true,
        type: TableColumnType.ObjectID,
        skipIndex: {
          name: "idx_service_id",
          type: SkipIndexType.BloomFilter,
          params: [0.01],
          granularity: 1,
        },
      }),
    );
  }

  return declared;
}

function projections(withService: boolean): Array<Projection> {
  return [
    { name: "prj_by_trace_id", query: "SELECT * ORDER BY projectId, traceId" },
    ...(withService
      ? [
          {
            name: "prj_by_service_id",
            query: "SELECT * ORDER BY projectId, serviceId",
          },
        ]
      : []),
  ];
}

// The table as one release declares it.
class BootSchemaSyncTestModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: TABLE,
      singularName: TABLE,
      pluralName: `${TABLE}s`,
      tableColumns: columns(false),
      crudApiPath: new Route("boot-schema-sync-test"),
      primaryKeys: ["projectId"],
      sortKeys: ["projectId"],
      partitionKey: "toYYYYMMDD(createdAt)",
      tableEngine: AnalyticsTableEngine.MergeTree,
      projections: projections(false),
    });
  }
}

// The same table as the next release declares it: a column, its skip index and a projection more.
class GrownBootSchemaSyncTestModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: TABLE,
      singularName: TABLE,
      pluralName: `${TABLE}s`,
      tableColumns: columns(true),
      crudApiPath: new Route("boot-schema-sync-test"),
      primaryKeys: ["projectId"],
      sortKeys: ["projectId"],
      partitionKey: "toYYYYMMDD(createdAt)",
      tableEngine: AnalyticsTableEngine.MergeTree,
      projections: projections(true),
    });
  }
}

integration("boot's schema sync on a cluster of two replicas (#12138)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let released: AnalyticsDatabaseService<AnalyticsBaseModel>;
  let grown: AnalyticsDatabaseService<AnalyticsBaseModel>;
  const savedEnvironment: Record<string, string | undefined> = {};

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

  /*
   * Boots the sync with a service, and gives back the ON CLUSTER statements
   * it sent, from the query log of the replica it is connected to - each as
   * what it does and to what.
   */
  async function bootWith(
    service: AnalyticsDatabaseService<AnalyticsBaseModel>,
  ): Promise<Array<string>> {
    const since: string = String(
      (await rows("SELECT toString(now64(6)) AS now"))[0]!["now"],
    );

    await AnalyticsTableManagement.createTables([service]);
    await AnalyticsTableManagement.createMaterializedViews([service]);

    await client.command({ query: "SYSTEM FLUSH LOGS" });

    const sent: Array<JSONObject> = await rows(
      `SELECT query FROM system.query_log WHERE event_time_microseconds >= toDateTime64('${since}', 6) AND type = 'QueryFinish' AND is_initial_query AND current_database = '${database}' AND query ILIKE '%ON CLUSTER%' ORDER BY event_time_microseconds`,
    );

    return sent.map((row: JSONObject): string => {
      const text: string = String(row["query"]).replace(/\s+/g, " ").trim();
      const what: RegExpMatchArray | null = text.match(
        /(CREATE TABLE IF NOT EXISTS|CREATE OR REPLACE TABLE|ADD (?:COLUMN|INDEX|PROJECTION) IF NOT EXISTS `?\w+|MATERIALIZE PROJECTION `?\w+)/,
      );

      return what ? what[1]!.replace(/`/g, "") : text;
    });
  }

  // Each replica's tables of the suite's database.
  async function tablesOnEachReplica(): Promise<Array<JSONObject>> {
    return rows(
      `SELECT hostName() AS replica, name, uuid FROM clusterAllReplicas('${CLUSTER}', system.tables) WHERE database = '${database}' ORDER BY replica, name`,
    );
  }

  // A pool's options, with the database it connects to.
  function optionsFor(name: string): ClickHouseClientConfigOptions {
    const url: URL = new URL(endpoint!);

    return {
      url: `${url.protocol}//${url.host}`,
      username: decodeURIComponent(url.username) || "default",
      password: decodeURIComponent(url.password),
      database: name,
      request_timeout: 120000,
    };
  }

  async function bothTablesOnEveryReplica(): Promise<boolean> {
    return (await tablesOnEachReplica()).length === REPLICAS.length * 2;
  }

  // What each replica holds of a table, from one of system's tables.
  async function namesOnEachReplica(
    systemTable: string,
    table: string,
  ): Promise<Array<string>> {
    return (
      await rows(
        `SELECT concat(hostName(), ' ', name) AS held FROM clusterAllReplicas('${CLUSTER}', system.${systemTable}) WHERE database = '${database}' AND table = '${table}' ORDER BY held`,
      )
    ).map((row: JSONObject): string => {
      return String(row["held"]);
    });
  }

  beforeAll(async (): Promise<void> => {
    const url: URL = new URL(endpoint!);

    if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
      throw new Error(
        "TEST_CLICKHOUSE_KEEPER_CLUSTER_URL must point at a local, disposable ClickHouse cluster.",
      );
    }

    // The cluster and database boot's statements name.
    for (const [key, value] of [
      ["CLICKHOUSE_CLUSTER_NAME", CLUSTER],
      ["CLICKHOUSE_DATABASE", database],
    ] as Array<[string, string]>) {
      savedEnvironment[key] = process.env[key];
      process.env[key] = value;
    }

    const options: ClickHouseClientConfigOptions = optionsFor(database);

    clickhouse = new ClickhouseDatabase(options);
    client = await clickhouse.connect(options);

    await client.command({
      query: `CREATE DATABASE IF NOT EXISTS ${database} ON CLUSTER '${CLUSTER}'`,
    });

    released = new AnalyticsDatabaseService<BootSchemaSyncTestModel>({
      modelType: BootSchemaSyncTestModel,
      database: clickhouse,
    }) as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>;
    grown = new AnalyticsDatabaseService<GrownBootSchemaSyncTestModel>({
      modelType: GrownBootSchemaSyncTestModel,
      database: clickhouse,
    }) as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>;
  });

  afterAll(async (): Promise<void> => {
    for (const [key, value] of Object.entries(savedEnvironment)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }

    if (client) {
      // The client's own database last: it reads nothing once that is gone.
      for (const name of [connectDatabase, database]) {
        await client.command({
          query: `DROP DATABASE IF EXISTS ${name} ON CLUSTER '${CLUSTER}' SYNC`,
        });
      }
    }

    if (clickhouse) {
      await clickhouse.disconnect();
    }
  });

  test("the first boot creates the local table and the Distributed table in front of it, ON CLUSTER, on both replicas", async () => {
    expect(await bootWith(released)).toEqual([
      "CREATE TABLE IF NOT EXISTS",
      "CREATE OR REPLACE TABLE",
    ]);

    await waitUntil("both replicas hold both tables", bothTablesOnEveryReplica);
  });

  test("a boot of the unchanged schema sends no ON CLUSTER statement at all, and every table stays as it was", async () => {
    const before: Array<JSONObject> = await tablesOnEachReplica();

    expect(await bootWith(released)).toEqual([]);
    expect(await tablesOnEachReplica()).toEqual(before);
  });

  test("a model that gained a column, its skip index and a projection: the next boot adds them on both replicas and re-makes the Distributed table to show the column, without creating the table again; the boot after sends nothing", async () => {
    expect(await bootWith(grown)).toEqual([
      "ADD COLUMN IF NOT EXISTS serviceId",
      "ADD INDEX IF NOT EXISTS idx_service_id",
      "ADD PROJECTION IF NOT EXISTS prj_by_service_id",
      "MATERIALIZE PROJECTION prj_by_service_id",
      "CREATE OR REPLACE TABLE",
    ]);

    await waitUntil("both replicas hold what the model added", async () => {
      return (
        JSON.stringify([
          await namesOnEachReplica("data_skipping_indices", LOCAL_TABLE),
          await namesOnEachReplica("projections", LOCAL_TABLE),
        ]) ===
        JSON.stringify([
          [
            "replica-1 idx_service_id",
            "replica-1 idx_trace_id",
            "replica-2 idx_service_id",
            "replica-2 idx_trace_id",
          ],
          [
            "replica-1 prj_by_service_id",
            "replica-1 prj_by_trace_id",
            "replica-2 prj_by_service_id",
            "replica-2 prj_by_trace_id",
          ],
        ])
      );
    });

    for (const table of [LOCAL_TABLE, TABLE]) {
      expect(
        (await namesOnEachReplica("columns", table)).filter(
          (held: string): boolean => {
            return held.endsWith(" serviceId");
          },
        ),
      ).toEqual(["replica-1 serviceId", "replica-2 serviceId"]);
    }

    expect(await bootWith(grown)).toEqual([]);
  });

  test("a replica without the local table, as a host new to the cluster is, gets it from the next boot's CREATE TABLE IF NOT EXISTS ... ON CLUSTER, and nothing else is sent", async () => {
    await client.command({
      query: `DROP TABLE ${database}.${LOCAL_TABLE} ON CLUSTER '${CLUSTER}' SYNC`,
    });

    /*
     * Made again on the replica the suite is connected to, and only there:
     * without ON CLUSTER, a Replicated table names its own UUID.
     */
    const uuid: string = String(
      (await rows("SELECT toString(generateUUIDv4()) AS uuid"))[0]!["uuid"],
    );
    const onCluster: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ClusterConfig, "onClusterClause")
      .mockReturnValue("");
    const create: Statement = grown.statementGenerator.toTableCreateStatement();
    onCluster.mockRestore();

    expect(create.query).not.toContain("ON CLUSTER");
    await client.command({
      query: create.query.replace(
        /(CREATE TABLE IF NOT EXISTS \S+)/,
        `$1 UUID '${uuid}'`,
      ),
      query_params: create.query_params,
    });

    expect(
      (await tablesOnEachReplica())
        .filter((table: JSONObject): boolean => {
          return table["name"] === LOCAL_TABLE;
        })
        .map((table: JSONObject): unknown => {
          return table["replica"];
        }),
    ).toEqual(["replica-1"]);

    expect(await bootWith(grown)).toEqual(["CREATE TABLE IF NOT EXISTS"]);

    await waitUntil("both replicas hold both tables", bothTablesOnEveryReplica);
  });

  test("connect() creates its database ON CLUSTER while some replica lacks it, and sends nothing once every replica has it", async () => {
    const created: string = `CREATE DATABASE IF NOT EXISTS ${connectDatabase} ON CLUSTER '${CLUSTER}'`;

    // Connects a pool, as each of the App's three does on every start, and gives back the CREATE DATABASE statements it sent.
    async function connectPool(): Promise<Array<string>> {
      const since: string = String(
        (await rows("SELECT toString(now64(6)) AS now"))[0]!["now"],
      );
      const pool: ClickhouseDatabase = new ClickhouseDatabase(
        optionsFor(connectDatabase),
      );

      await pool.connect(optionsFor(connectDatabase));
      await pool.disconnect();
      await client.command({ query: "SYSTEM FLUSH LOGS" });

      return (
        await rows(
          `SELECT query FROM system.query_log WHERE event_time_microseconds >= toDateTime64('${since}', 6) AND type = 'QueryFinish' AND is_initial_query AND query ILIKE 'CREATE DATABASE%' AND position(query, '${connectDatabase}') > 0 ORDER BY event_time_microseconds`,
        )
      ).map((row: JSONObject): string => {
        return String(row["query"]).replace(/\s+/g, " ").trim();
      });
    }

    async function replicasWithIt(): Promise<Array<string>> {
      return (
        await rows(
          `SELECT hostName() AS replica FROM clusterAllReplicas('${CLUSTER}', system.databases) WHERE name = '${connectDatabase}' ORDER BY replica`,
        )
      ).map((row: JSONObject): string => {
        return String(row["replica"]);
      });
    }

    async function onEveryReplica(): Promise<boolean> {
      return (
        JSON.stringify(await replicasWithIt()) === JSON.stringify(REPLICAS)
      );
    }

    expect(await connectPool()).toEqual([created]);
    await waitUntil("both replicas hold the database", onEveryReplica);

    expect(await connectPool()).toEqual([]);

    // Dropped from the replica the suite is connected to, and only there.
    await client.command({ query: `DROP DATABASE ${connectDatabase} SYNC` });
    expect(await replicasWithIt()).toEqual(["replica-2"]);

    expect(await connectPool()).toEqual([created]);
    await waitUntil("both replicas hold the database again", onEveryReplica);
  });
});
