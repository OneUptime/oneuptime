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
 *     CLUSTER, and nothing else is sent;
 *   - a replica without a Distributed table and a materialized view that
 *     the replica boot reads has (#12657) - where a read by the table's
 *     name fails and a row inserted never reaches the table the view
 *     fills - gets both from the next boot's CREATE ... IF NOT EXISTS ...
 *     ON CLUSTER, and the replica that had them keeps them as they were;
 *   - the table, which has projections, is given
 *     lightweight_mutation_projection_mode = 'rebuild' on every replica by
 *     the boot that finds a replica without it, where the server has the
 *     setting (#12235): a host new to the cluster, and an install that
 *     ran its migration on ClickHouse 24.8, which has none. Without it
 *     26.7 refuses a lightweight DELETE on the table, and its rows are
 *     deleted by rewriting their parts. The boot after sends nothing.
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
 * It passes on ClickHouse 24.8 (the fixture's CLICKHOUSE_IMAGE) as on 26.7.
 * 24.8 has no system.projections, so there boot and this suite read each
 * table's projections from its definition (#12666).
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
import logger from "Common/Server/Utils/Logger";
import Route from "Common/Types/API/Route";
import AnalyticsTableEngine from "Common/Types/AnalyticsDatabase/AnalyticsTableEngine";
import Projection from "Common/Types/AnalyticsDatabase/Projection";
import AnalyticsTableColumn, {
  SkipIndexType,
} from "Common/Types/AnalyticsDatabase/TableColumn";
import TableColumnType from "Common/Types/AnalyticsDatabase/TableColumnType";
import { JSONObject } from "Common/Types/JSON";
import ClickHouseMigrationUtil from "../../FeatureSet/Workers/DataMigrations/ClickHouseMigrationUtil";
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

// A table a materialized view fills from the suite's table, as the metric rollups are filled from the metrics.
const ROLLUP: string = "BootSchemaSyncRollup";
const LOCAL_ROLLUP: string = `${ROLLUP}Local`;
const ROLLUP_VIEW: string = `${ROLLUP}_mv`;
const ROLLUP_VIEW_QUERY: string = `CREATE MATERIALIZED VIEW IF NOT EXISTS ${ROLLUP_VIEW} TO ${ROLLUP} AS SELECT projectId, traceId, createdAt FROM ${TABLE}`;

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

class BootSchemaSyncRollupModel extends AnalyticsBaseModel {
  public constructor() {
    super({
      tableName: ROLLUP,
      singularName: ROLLUP,
      pluralName: `${ROLLUP}s`,
      tableColumns: [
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
        }),
      ],
      crudApiPath: new Route("boot-schema-sync-rollup"),
      primaryKeys: ["projectId"],
      sortKeys: ["projectId"],
      partitionKey: "toYYYYMMDD(createdAt)",
      tableEngine: AnalyticsTableEngine.MergeTree,
      materializedViews: [{ name: ROLLUP_VIEW, query: ROLLUP_VIEW_QUERY }],
    });
  }
}

integration("boot's schema sync on a cluster of two replicas (#12138)", () => {
  let clickhouse: ClickhouseDatabase;
  let client: ClickhouseClient;
  let released: AnalyticsDatabaseService<AnalyticsBaseModel>;
  let grown: AnalyticsDatabaseService<AnalyticsBaseModel>;
  let rollup: AnalyticsDatabaseService<AnalyticsBaseModel>;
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
   * The rows of a read of the query log, once a flush brings no more. An ON
   * CLUSTER statement's QueryFinish row can reach the log a moment after its
   * client has read the last byte, so the flush right after it can come too
   * soon, more so on a busy machine.
   */
  async function loggedRows(query: string): Promise<Array<JSONObject>> {
    let read: string | undefined = undefined;

    for (let attempt: number = 0; attempt < 20; attempt++) {
      await client.command({ query: "SYSTEM FLUSH LOGS" });
      const logged: Array<JSONObject> = await rows(query);

      if (JSON.stringify(logged) === read) {
        return logged;
      }

      read = JSON.stringify(logged);
      await new Promise<void>((resolve: () => void): void => {
        setTimeout(resolve, 500);
      });
    }

    throw new Error(`The query log kept changing: ${query}`);
  }

  /*
   * Boots the sync with services, and gives back the ON CLUSTER statements
   * it sent, from the query log of the replica it is connected to - each as
   * what it does and to what.
   */
  async function bootWith(
    ...services: Array<AnalyticsDatabaseService<AnalyticsBaseModel>>
  ): Promise<Array<string>> {
    const since: string = String(
      (await rows("SELECT toString(now64(6)) AS now"))[0]!["now"],
    );

    await AnalyticsTableManagement.createTables(services);
    await AnalyticsTableManagement.createMaterializedViews(services);

    // Not a read: this one names ON CLUSTER too.
    const sent: Array<JSONObject> = await loggedRows(
      `SELECT query FROM system.query_log WHERE event_time_microseconds >= toDateTime64('${since}', 6) AND type = 'QueryFinish' AND is_initial_query AND current_database = '${database}' AND query_kind != 'Select' AND query ILIKE '%ON CLUSTER%' ORDER BY event_time_microseconds`,
    );

    return sent.map((row: JSONObject): string => {
      const text: string = String(row["query"]).replace(/\s+/g, " ").trim();
      const what: RegExpMatchArray | null = text.match(
        /(CREATE TABLE IF NOT EXISTS \S+|CREATE OR REPLACE TABLE \S+|CREATE MATERIALIZED VIEW IF NOT EXISTS \S+|ADD (?:COLUMN|INDEX|PROJECTION) IF NOT EXISTS `?\w+|MATERIALIZE PROJECTION `?\w+|MODIFY SETTING \w+)/,
      );

      return what
        ? what[1]!.replace(/`/g, "").replace(`${database}.`, "")
        : text;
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

  /*
   * What boot sends so a lightweight DELETE can run on the table, which has
   * projections (#12235). On a server with the setting, it sends the ALTER
   * that sets the mode on every host; on ClickHouse 24.8, which has no such
   * setting, nothing.
   */
  async function modeSetByBoot(): Promise<Array<string>> {
    const found: number = Number(
      (
        await rows(
          "SELECT count() AS found FROM system.merge_tree_settings WHERE name = 'lightweight_mutation_projection_mode'",
        )
      )[0]!["found"],
    );

    return found > 0
      ? ["MODIFY SETTING lightweight_mutation_projection_mode"]
      : [];
  }

  // The lightweight DELETE mode each replica's copy of a table has, "none" for none.
  async function modeOnEachReplica(table: string): Promise<Array<string>> {
    return (
      await rows(
        `SELECT hostName() AS host, extract(create_table_query, 'lightweight_mutation_projection_mode = \\'(\\\\w+)\\'') AS mode FROM clusterAllReplicas('${CLUSTER}', system.tables) WHERE database = '${database}' AND name = '${table}' ORDER BY host`,
      )
    ).map((row: JSONObject): string => {
      return `${String(row["host"])} ${String(row["mode"]) || "none"}`;
    });
  }

  /*
   * The projections each replica's copy of a table declares, as
   * namesOnEachReplica gives them: from system.projections, or, on a server
   * without it (ClickHouse 24.8), from each copy's definition, as boot reads
   * them there (#12666).
   */
  async function projectionsOnEachReplica(
    table: string,
  ): Promise<Array<string>> {
    const listsProjections: boolean =
      Number(
        (
          await rows(
            "SELECT count() AS found FROM system.tables WHERE database = 'system' AND name = 'projections'",
          )
        )[0]!["found"],
      ) > 0;

    if (listsProjections) {
      return namesOnEachReplica("projections", table);
    }

    return (
      await rows(
        `SELECT hostName() AS host, create_table_query FROM clusterAllReplicas('${CLUSTER}', system.tables) WHERE database = '${database}' AND name = '${table}'`,
      )
    )
      .flatMap((row: JSONObject): Array<string> => {
        return ClickHouseMigrationUtil.getProjectionNamesOfDefinition(
          String(row["create_table_query"]),
        ).map((name: string): string => {
          return `${String(row["host"])} ${name}`;
        });
      })
      .sort();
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
    rollup = new AnalyticsDatabaseService<BootSchemaSyncRollupModel>({
      modelType: BootSchemaSyncRollupModel,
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
      `CREATE TABLE IF NOT EXISTS ${LOCAL_TABLE}`,
      `CREATE OR REPLACE TABLE ${TABLE}`,
      ...(await modeSetByBoot()),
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
      `CREATE OR REPLACE TABLE ${TABLE}`,
    ]);

    await waitUntil("both replicas hold what the model added", async () => {
      return (
        JSON.stringify([
          await namesOnEachReplica("data_skipping_indices", LOCAL_TABLE),
          await projectionsOnEachReplica(LOCAL_TABLE),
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

    // The table made from the model lacks the lightweight DELETE mode, which boot then sets.
    expect(await bootWith(grown)).toEqual([
      `CREATE TABLE IF NOT EXISTS ${LOCAL_TABLE}`,
      ...(await modeSetByBoot()),
    ]);

    await waitUntil("both replicas hold both tables", bothTablesOnEveryReplica);
  });

  test("a table whose lightweight DELETE mode a replica lacks - a host new to the cluster, or an install that ran its migration on ClickHouse 24.8 and moved on - gets it from the next boot, on every replica; the boot after sends nothing (#12235)", async () => {
    const modeSet: Array<string> = await modeSetByBoot();

    if (modeSet.length === 0) {
      // ClickHouse 24.8: there is no mode to set, and boot sends nothing for it.
      expect(await bootWith(grown)).toEqual([]);
      return;
    }

    await client.command({
      query: `ALTER TABLE ${database}.${LOCAL_TABLE} ON CLUSTER '${CLUSTER}' RESET SETTING lightweight_mutation_projection_mode`,
    });

    await waitUntil("neither replica has the mode", async () => {
      return (
        JSON.stringify(await modeOnEachReplica(LOCAL_TABLE)) ===
        JSON.stringify(["replica-1 none", "replica-2 none"])
      );
    });

    expect(await bootWith(grown)).toEqual(modeSet);

    await waitUntil(
      "both replicas rebuild projections on a DELETE",
      async () => {
        return (
          JSON.stringify(await modeOnEachReplica(LOCAL_TABLE)) ===
          JSON.stringify(["replica-1 rebuild", "replica-2 rebuild"])
        );
      },
    );

    expect(await bootWith(grown)).toEqual([]);
  });

  test("a replica without a Distributed table and a materialized view that the replica boot reads has, as a host new to the cluster is, gets both from the next boot's CREATE ... IF NOT EXISTS ... ON CLUSTER; the replica that had them keeps them as they were, and the boot after sends nothing (#12657)", async () => {
    const everyRollupObject: Array<string> = [
      `replica-1 ${ROLLUP}`,
      `replica-1 ${LOCAL_ROLLUP}`,
      `replica-1 ${ROLLUP_VIEW}`,
      `replica-2 ${ROLLUP}`,
      `replica-2 ${LOCAL_ROLLUP}`,
      `replica-2 ${ROLLUP_VIEW}`,
    ];

    async function rollupOnEachReplica(): Promise<Array<string>> {
      return (
        await rows(
          `SELECT concat(hostName(), ' ', name) AS held FROM clusterAllReplicas('${CLUSTER}', system.tables) WHERE database = '${database}' AND startsWith(name, '${ROLLUP}') ORDER BY held`,
        )
      ).map((row: JSONObject): string => {
        return String(row["held"]);
      });
    }

    async function onEveryReplica(): Promise<boolean> {
      return (
        JSON.stringify(await rollupOnEachReplica()) ===
        JSON.stringify(everyRollupObject)
      );
    }

    // The Distributed table and the view, as the replica the suite is connected to has them.
    async function heldHere(): Promise<Array<JSONObject>> {
      return rows(
        `SELECT name, toString(uuid) AS uuid FROM system.tables WHERE database = '${database}' AND name IN ('${ROLLUP}', '${ROLLUP_VIEW}') ORDER BY name`,
      );
    }

    // A table of the other replica, through remote(), which reads and writes there.
    async function onReplica2(table: string): Promise<string> {
      const url: URL = new URL(endpoint!);
      const address: JSONObject = (
        await rows(
          `SELECT host_name, port FROM system.clusters WHERE cluster = '${CLUSTER}' AND NOT is_local`,
        )
      )[0]!;

      return `remote(${[
        `${String(address["host_name"])}:${String(address["port"])}`,
        database,
        table,
        decodeURIComponent(url.username) || "default",
        decodeURIComponent(url.password),
      ]
        .map(ClusterConfig.toStringLiteral)
        .join(", ")})`;
    }

    // Inserts a row on replica 2, and gives back how many rows of it reached the rollup there.
    async function insertedOnReplica2(traceId: string): Promise<number> {
      await client.command({
        query: `INSERT INTO FUNCTION ${await onReplica2(LOCAL_TABLE)} (projectId, traceId, serviceId) VALUES ('project', '${traceId}', 'service')`,
      });

      return Number(
        (
          await rows(
            `SELECT count() AS count FROM ${await onReplica2(LOCAL_ROLLUP)} WHERE traceId = '${traceId}'`,
          )
        )[0]!["count"],
      );
    }

    jest.mocked(logger.error).mockClear();
    jest.mocked(logger.info).mockClear();

    expect(await bootWith(grown, rollup)).toEqual([
      `CREATE TABLE IF NOT EXISTS ${LOCAL_ROLLUP}`,
      `CREATE OR REPLACE TABLE ${ROLLUP}`,
      `CREATE MATERIALIZED VIEW IF NOT EXISTS ${ROLLUP_VIEW}`,
    ]);
    await waitUntil(
      "both replicas hold the rollup, its Distributed table and its view",
      onEveryReplica,
    );

    // Dropped from both replicas, and made again on the replica the suite is connected to, and only there.
    await client.command({
      query: `DROP VIEW ${database}.${ROLLUP_VIEW} ON CLUSTER '${CLUSTER}' SYNC`,
    });
    await client.command({
      query: `DROP TABLE ${database}.${ROLLUP} ON CLUSTER '${CLUSTER}' SYNC`,
    });

    const onCluster: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ClusterConfig, "onClusterClause")
      .mockReturnValue("");
    const distributed: string =
      rollup.statementGenerator.toDistributedTableCreateStatement().query;
    onCluster.mockRestore();
    const view: string = ClusterConfig.applyClusterToMaterializedViewQuery(
      ROLLUP_VIEW_QUERY,
    ).replace(` ON CLUSTER '${CLUSTER}'`, "");

    expect(`${distributed}\n${view}`).not.toContain("ON CLUSTER");
    await client.command({ query: distributed });
    await client.command({ query: view });

    expect(await rollupOnEachReplica()).toEqual([
      `replica-1 ${ROLLUP}`,
      `replica-1 ${LOCAL_ROLLUP}`,
      `replica-1 ${ROLLUP_VIEW}`,
      `replica-2 ${LOCAL_ROLLUP}`,
    ]);

    // What replica 2 lacks: a row inserted there never reaches the rollup, and a read by the table's name fails.
    expect(
      await insertedOnReplica2("inserted-while-replica-2-lacks-the-view"),
    ).toBe(0);
    await expect(
      rows(`SELECT count() AS count FROM ${await onReplica2(ROLLUP)}`),
    ).rejects.toThrow(`There is no table \`${database}\`.\`${ROLLUP}\``);

    const before: Array<JSONObject> = await heldHere();
    expect(
      before.map((held: JSONObject): unknown => {
        return held["name"];
      }),
    ).toEqual([ROLLUP, ROLLUP_VIEW]);

    expect(await bootWith(grown, rollup)).toEqual([
      `CREATE TABLE IF NOT EXISTS ${ROLLUP}`,
      `CREATE MATERIALIZED VIEW IF NOT EXISTS ${ROLLUP_VIEW}`,
    ]);
    await waitUntil(
      "replica 2 holds the rollup's Distributed table and its view again",
      onEveryReplica,
    );

    // The replica that had them keeps them: neither was made again.
    expect(await heldHere()).toEqual(before);

    expect(
      await insertedOnReplica2("inserted-once-replica-2-has-the-view"),
    ).toBe(1);
    await waitUntil("replica 2 reads the rollup by its name", async () => {
      return (
        Number(
          (
            await rows(
              `SELECT count() AS count FROM ${await onReplica2(ROLLUP)} WHERE traceId = 'inserted-once-replica-2-has-the-view'`,
            )
          )[0]!["count"],
        ) === 1
      );
    });

    expect(await bootWith(grown, rollup)).toEqual([]);

    expect(
      jest
        .mocked(logger.info)
        .mock.calls.map((call: Array<unknown>): unknown => {
          return call[0];
        }),
    ).toEqual(
      expect.arrayContaining([
        `Distributed table ${ROLLUP} is missing on some host of the cluster - creating it there.`,
        `Materialized view ${ROLLUP_VIEW} is missing on some host of the cluster - creating it there.`,
      ]),
    );

    // Nothing went wrong, on 24.8 as on 26.7 (#12666).
    expect(jest.mocked(logger.error).mock.calls).toEqual([]);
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

      return (
        await loggedRows(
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
