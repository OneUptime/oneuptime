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
 * Which tables every host of the cluster has, read by boot before it
 * creates any (#12138), against a real ClickHouse.
 *
 * Boot sends CREATE TABLE IF NOT EXISTS ... ON CLUSTER only for a table
 * that some host lacks, and reads which those are in one query
 * (AnalyticsTableManagement.getTablesOnEveryHost). The unit suite,
 * Tests/Workers/Utils/AnalyticsTableManagement.test.ts, pins the
 * statements. This one runs them:
 *
 *   - a cluster of one host that is this server (its own `default`
 *     cluster): this server's tables of the database, none of another's;
 *   - a database with no table yet, as on a fresh install: no table;
 *   - a cluster this server does not define: nothing known, so boot
 *     creates every table, as before;
 *   - a cluster of two hosts that both have every table (two names of
 *     this server): read through clusterAllReplicas, a table counting once
 *     for each host that has it;
 *   - a cluster whose two shards both name this server: one host, so this
 *     server's own tables, as clusterAllReplicas reads such a server once;
 *   - a cluster with a host that cannot be reached: nothing known, so boot
 *     creates every table, as before, and says why.
 *
 * And the same of the database, which connect() reads the same way before
 * it sends CREATE DATABASE IF NOT EXISTS ... ON CLUSTER
 * (ClickhouseDatabase.isDatabaseOnEveryHost): every host has it, or the
 * CREATE goes out, as before.
 *
 * The clusters of more than one shard or replica are at the end of
 * Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml. The App Test
 * workflow provides the server and that file; the guard at the bottom
 * fails the run there if either goes missing. Locally, from packages/App:
 *
 *   docker run -d --rm --name tables-on-every-host-ch -p 18124:8123 \
 *     -e CLICKHOUSE_PASSWORD=test \
 *     -v "$(pwd)/Tests/Telemetry/Fixtures/ClickhouseTwoShardCluster.xml:/etc/clickhouse-server/config.d/two-shards.xml" \
 *     clickhouse/clickhouse-server:26.7
 *   TEST_CLICKHOUSE_URL=http://default:test@localhost:18124 \
 *   TEST_CLICKHOUSE_TWO_SHARD_CLUSTER=paged_find_bound_two_shards \
 *     npx jest Tests/Workers/TablesOnEveryHostClickhouse.test.ts
 *
 * The suite creates and drops only its own databases.
 * ------------------------------------------------------------------
 */

const mockWarnings: Array<unknown> = [];

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn((detail: unknown): void => {
        mockWarnings.push(detail);
      }),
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
import Log from "Common/Models/AnalyticsModels/Log";
import { ClickHouseClientConfigOptions } from "Common/Server/Infrastructure/ClickhouseConfig";
import ClickhouseDatabase, {
  ClickhouseClient,
} from "Common/Server/Infrastructure/ClickhouseDatabase";
import AnalyticsDatabaseService from "Common/Server/Services/AnalyticsDatabaseService";
import AnalyticsTableManagement from "../../FeatureSet/Workers/Utils/AnalyticsDatabase/TableManegement";

const endpoint: string | undefined = process.env["TEST_CLICKHOUSE_URL"];

// Says Fixtures/ClickhouseTwoShardCluster.xml is installed.
const twoShardCluster: string | undefined =
  process.env["TEST_CLICKHOUSE_TWO_SHARD_CLUSTER"];

jest.setTimeout(120000);

const integration: typeof describe.skip = endpoint ? describe : describe.skip;

const TWO_HOSTS: string = "tables_on_every_host_two_hosts";
const ONE_HOST_TWICE: string = "tables_on_every_host_one_host_twice";
const UNREACHABLE_HOST: string = "tables_on_every_host_unreachable_host";
const FIXTURE_CLUSTERS: Array<string> = [
  TWO_HOSTS,
  ONE_HOST_TWICE,
  UNREACHABLE_HOST,
];

const database: string = `tables_on_every_host_test_${process.pid}_${Date.now()}`;
const emptyDatabase: string = `${database}_empty`;
const otherDatabase: string = `${database}_other`;

integration(
  "which tables every host has, as boot reads it before creating any (#12138)",
  () => {
    const connections: Array<ClickhouseDatabase> = [];
    let client: ClickhouseClient;
    const savedClusterName: string | undefined =
      process.env["CLICKHOUSE_CLUSTER_NAME"];

    // A connection whose default database is the one given, made if missing.
    async function connectTo(name: string): Promise<ClickhouseDatabase> {
      const url: URL = new URL(endpoint!);
      const options: ClickHouseClientConfigOptions = {
        url: `${url.protocol}//${url.host}`,
        username: decodeURIComponent(url.username) || "default",
        password: decodeURIComponent(url.password),
        database: name,
        request_timeout: 60000,
      };
      const clickhouse: ClickhouseDatabase = new ClickhouseDatabase(options);

      await clickhouse.connect(options);
      connections.push(clickhouse);

      return clickhouse;
    }

    // A service whose tables are in the database the connection is to.
    function serviceOf(
      clickhouse: ClickhouseDatabase,
    ): AnalyticsDatabaseService<AnalyticsBaseModel> {
      return new AnalyticsDatabaseService<Log>({
        modelType: Log,
        database: clickhouse,
      }) as unknown as AnalyticsDatabaseService<AnalyticsBaseModel>;
    }

    // What boot reads, sorted, with the cluster boot is pointed at.
    async function tablesOnEveryHost(data: {
      cluster: string;
      of: ClickhouseDatabase;
    }): Promise<Array<string> | null> {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = data.cluster;

      const tables: Set<string> | null =
        await AnalyticsTableManagement.getTablesOnEveryHost(serviceOf(data.of));

      return tables ? Array.from(tables).sort() : null;
    }

    // What connect() reads before it creates its database.
    async function databaseOnEveryHost(data: {
      cluster: string;
      database: string;
    }): Promise<boolean> {
      process.env["CLICKHOUSE_CLUSTER_NAME"] = data.cluster;

      return await ClickhouseDatabase.isDatabaseOnEveryHost(
        client,
        data.database,
      );
    }

    let suiteDatabase: ClickhouseDatabase;
    let fresh: ClickhouseDatabase;

    beforeAll(async (): Promise<void> => {
      const url: URL = new URL(endpoint!);

      if (!["localhost", "127.0.0.1", "[::1]"].includes(url.hostname)) {
        throw new Error(
          "TEST_CLICKHOUSE_URL must point at a local, disposable ClickHouse server.",
        );
      }

      // No Keeper on the test server: connect() makes each database without ON CLUSTER.
      suiteDatabase = await connectTo(database);
      fresh = await connectTo(emptyDatabase);
      client = (await connectTo(otherDatabase)).getDataSource()!;

      for (const table of [
        `${database}.BootSyncTestLocal`,
        `${database}.BootSyncTest`,
        `${otherDatabase}.OtherTableLocal`,
      ]) {
        await client.command({
          query: `CREATE TABLE ${table} (id UInt64) ENGINE = MergeTree ORDER BY id`,
        });
      }

      mockWarnings.length = 0;
    });

    afterAll(async (): Promise<void> => {
      if (savedClusterName === undefined) {
        delete process.env["CLICKHOUSE_CLUSTER_NAME"];
      } else {
        process.env["CLICKHOUSE_CLUSTER_NAME"] = savedClusterName;
      }

      if (client) {
        for (const name of [database, emptyDatabase, otherDatabase]) {
          await client.command({ query: `DROP DATABASE IF EXISTS ${name}` });
        }
      }

      for (const clickhouse of connections) {
        await clickhouse.disconnect();
      }
    });

    test("a cluster of one host that is this server: this server's tables of the database, and none of another database's", async () => {
      expect(
        await tablesOnEveryHost({ cluster: "default", of: suiteDatabase }),
      ).toEqual(["BootSyncTest", "BootSyncTestLocal"]);
    });

    test("a database with no table yet, as on a fresh install: none, so boot creates every table", async () => {
      expect(
        await tablesOnEveryHost({ cluster: "default", of: fresh }),
      ).toEqual([]);
    });

    test("a cluster this server does not define: nothing known, so boot creates every table, as before", async () => {
      expect(
        await tablesOnEveryHost({
          cluster: "no_such_cluster",
          of: suiteDatabase,
        }),
      ).toBeNull();
      expect(mockWarnings).toEqual([]);
    });

    test("the database, as connect() reads it before creating it: on a cluster of one host that is this server, every host has one it has and not one it lacks; on a cluster it does not define, not known, so connect() creates it, as before", async () => {
      expect(await databaseOnEveryHost({ cluster: "default", database })).toBe(
        true,
      );
      expect(
        await databaseOnEveryHost({
          cluster: "default",
          database: `${database}_missing`,
        }),
      ).toBe(false);
      expect(
        await databaseOnEveryHost({ cluster: "no_such_cluster", database }),
      ).toBe(false);
    });

    const withTwoHostClusters: typeof describe.skip = twoShardCluster
      ? describe
      : describe.skip;

    withTwoHostClusters(
      "clusters of more than one shard or replica (Fixtures/ClickhouseTwoShardCluster.xml)",
      () => {
        beforeAll(async (): Promise<void> => {
          /*
           * The clusters come from a config file the server reads a moment
           * after it lands (the workflow copies it in just before the tests
           * run): wait for them rather than race it.
           */
          for (let attempt: number = 0; attempt < 120; attempt++) {
            const result: { json: () => Promise<unknown> } = await client.query(
              {
                query:
                  "SELECT DISTINCT cluster FROM system.clusters WHERE cluster IN ({clusters:Array(String)})",
                query_params: { clusters: FIXTURE_CLUSTERS },
                format: "JSONEachRow",
              },
            );

            if (
              ((await result.json()) as Array<unknown>).length ===
              FIXTURE_CLUSTERS.length
            ) {
              return;
            }

            await new Promise<void>((resolve: () => void): void => {
              setTimeout(resolve, 500);
            });
          }

          throw new Error(
            `The ClickHouse clusters ${FIXTURE_CLUSTERS.join(", ")} are missing. Is Fixtures/ClickhouseTwoShardCluster.xml installed?`,
          );
        });

        test("two hosts that both have every table: read through clusterAllReplicas, a table counting once for each host that has it", async () => {
          expect(
            await tablesOnEveryHost({ cluster: TWO_HOSTS, of: suiteDatabase }),
          ).toEqual(["BootSyncTest", "BootSyncTestLocal"]);
          expect(
            await tablesOnEveryHost({ cluster: TWO_HOSTS, of: fresh }),
          ).toEqual([]);
          expect(mockWarnings).toEqual([]);
        });

        test("two shards that both name this server: one host, so this server's own tables", async () => {
          expect(
            await tablesOnEveryHost({
              cluster: ONE_HOST_TWICE,
              of: suiteDatabase,
            }),
          ).toEqual(["BootSyncTest", "BootSyncTestLocal"]);
          expect(mockWarnings).toEqual([]);
        });

        test("a host that cannot be reached: nothing known, so boot creates every table, as before, and a warning says why", async () => {
          expect(
            await tablesOnEveryHost({
              cluster: UNREACHABLE_HOST,
              of: suiteDatabase,
            }),
          ).toBeNull();
          expect(
            mockWarnings.map((warning: unknown): unknown => {
              return (warning as { message?: unknown }).message;
            }),
          ).toEqual([
            `Could not read which tables every host of ClickHouse cluster ${UNREACHABLE_HOST} has - issuing CREATE TABLE IF NOT EXISTS ... ON CLUSTER for every analytics table, as on a first start.`,
          ]);
        });

        test("the database, as connect() reads it: two hosts that both have it, and one host named twice, have it; two hosts do not have one they lack; with a host that cannot be reached, not known, so connect() creates it, as before", async () => {
          expect(
            await databaseOnEveryHost({ cluster: TWO_HOSTS, database }),
          ).toBe(true);
          expect(
            await databaseOnEveryHost({
              cluster: TWO_HOSTS,
              database: `${database}_missing`,
            }),
          ).toBe(false);
          expect(
            await databaseOnEveryHost({ cluster: ONE_HOST_TWICE, database }),
          ).toBe(true);
          expect(
            await databaseOnEveryHost({ cluster: UNREACHABLE_HOST, database }),
          ).toBe(false);
        });
      },
    );
  },
);

describe("tables on every host ClickHouse suite wiring", () => {
  test("runs whenever the suite is under CI, with the clusters of two hosts", () => {
    if (process.env["GITHUB_ACTIONS"] === "true") {
      expect(endpoint).toBeTruthy();
      expect(twoShardCluster).toBeTruthy();
    }
  });
});
