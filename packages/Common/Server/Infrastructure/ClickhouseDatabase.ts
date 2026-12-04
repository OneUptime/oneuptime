import logger from "../Utils/Logger";
import {
  ClickHouseClientConfigOptions,
  dataSourceOptions,
  hasClickhouseReadReplica,
  ingestDataSourceOptions,
  migrationDataSourceOptions,
  readDataSourceOptions,
  testDataSourceOptions,
} from "./ClickhouseConfig";
import { PingResult, createClient, ClickHouseClient } from "@clickhouse/client";
import DatabaseNotConnectedException from "../../Types/Exception/DatabaseNotConnectedException";
import DatastoreWait, { Datastore } from "./DatastoreWait";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import ClickhouseQuerySpans from "../Utils/Telemetry/ClickhouseQuerySpans";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";
import {
  getClusterHostsQuery,
  getNamesOnEveryHostQuery,
  onClusterClause,
  toStringLiteral,
} from "../Utils/AnalyticsDatabase/ClusterConfig";
import { JSONObject } from "../../Types/JSON";
import { markErrorReported } from "../../Types/Telemetry/ErrorClass";

export type ClickhouseClient = ClickHouseClient;

export default class ClickhouseDatabase {
  private dataSource: ClickhouseClient | null = null;
  private connectPromise: Promise<ClickhouseClient> | null = null;
  private options: ClickHouseClientConfigOptions;
  private readonly isReadReplica: boolean;
  private readonly poolRole: "read" | "ingest" | "migration" | undefined;

  /*
   * The options connect() made the pool's own client with. Its insert body
   * clients are made with the same options (getInsertBodyClient).
   */
  private connectedOptions: ClickHouseClientConfigOptions | null = null;

  // The pool's insert body clients, by the Content-Encoding they send.
  private insertBodyClients: Map<string, ClickhouseClient> = new Map();

  /*
   * Each instance owns its own pool (App, Ingest, Migration), so each needs a
   * distinct shutdown-handler name. The instances share a database name, so a
   * per-instance counter is what makes the names unique.
   */
  private static instanceCounter: number = 0;
  private readonly instanceId: number = ++ClickhouseDatabase.instanceCounter;

  public constructor(
    options: ClickHouseClientConfigOptions = dataSourceOptions,
    config?: {
      isReadReplica?: boolean | undefined;
      poolRole?: "read" | "ingest" | "migration" | undefined;
    },
  ) {
    this.options = options;
    this.isReadReplica = Boolean(config?.isReadReplica);
    this.poolRole = config?.poolRole;
  }

  public isReadReplicaDatabase(): boolean {
    return this.isReadReplica;
  }

  public getDatasourceOptions(): ClickHouseClientConfigOptions {
    return this.options;
  }

  public getTestDatasourceOptions(): ClickHouseClientConfigOptions {
    return testDataSourceOptions;
  }

  public getDataSource(): ClickhouseClient | null {
    return this.dataSource;
  }

  public isConnected(): boolean {
    return Boolean(this.dataSource);
  }

  /*
   * The client a telemetry insert's body goes through instead of
   * `ownClient`, the pool's own client (#12228, InsertBodyCompression). The
   * caller has already compressed the body as `encoding` says, or left it as
   * it is when `encoding` is null.
   *
   * @clickhouse/client gzips a request body itself, at level 6, whenever
   * request compression is on, and it cannot set a header on one request.
   * So a body the caller compressed goes through a client made for it. That
   * client has the pool's options, with the client's own compression off and
   * the body's Content-Encoding among its headers. One is made for each
   * encoding the first time it is asked for, and kept until the pool
   * disconnects. A body sent as it is goes through the pool's own client if
   * that client does not compress requests.
   *
   * Returns null when `ownClient` is not the client this pool connected
   * with, such as a stand-in a test gives the service. The caller then sends
   * the body through `ownClient`, as that client is set up to send it.
   *
   * An insert body client has its own sockets, up to the pool's
   * max_open_connections. Inserts are what the ingest pool is for, so the
   * pool's own client is left with only the few other statements it runs.
   */
  public getInsertBodyClient(
    ownClient: ClickhouseClient,
    encoding: string | null,
  ): ClickhouseClient | null {
    const options: ClickHouseClientConfigOptions | null = this.connectedOptions;

    if (!this.dataSource || ownClient !== this.dataSource || !options) {
      return null;
    }

    if (!encoding && !options.compression?.request) {
      return this.dataSource;
    }

    const key: string = encoding || "identity";
    const existing: ClickhouseClient | undefined =
      this.insertBodyClients.get(key);

    if (existing) {
      return existing;
    }

    const client: ClickhouseClient = createClient({
      ...options,
      compression: { request: false, response: false },
      http_headers: {
        ...(options.http_headers || {}),
        ...(encoding ? { "Content-Encoding": encoding } : {}),
      },
    });

    // The same CLIENT spans as the pool's own client.
    ClickhouseQuerySpans.instrument(client, {
      url: options.url,
      database: options.database,
      poolRole: this.poolRole,
    });

    this.insertBodyClients.set(key, client);

    return client;
  }

  private static readonly CLUSTER_NOT_FOUND_PATTERN: RegExp =
    /Requested cluster .* not found/i;
  private static readonly NO_KEEPER_DDL_PATTERN: RegExp =
    /NO_ZOOKEEPER|no\s+zookeeper\s+configuration|ZooKeeper.*not configured|Distributed DDL.*not configured|DDLWorker.*not/i;

  private static isStandaloneClusterFallbackError(error: unknown): boolean {
    if (!error || typeof error !== "object") {
      return false;
    }

    const code: string = String(
      (error as { code?: string | number | undefined }).code ?? "",
    );
    const type: string = String(
      (error as { type?: string | undefined }).type ?? "",
    );
    const message: string = String(
      (error as { message?: string | undefined }).message ?? "",
    );

    // ClickHouse BAD_GET (170): "Requested cluster '<name>' not found"
    if (
      code === "170" ||
      ClickhouseDatabase.CLUSTER_NOT_FOUND_PATTERN.test(message)
    ) {
      return true;
    }

    /*
     * ClickHouse NO_ZOOKEEPER (225) or NO_ELEMENTS_IN_CONFIG (139) with
     * "There is no Zookeeper configuration in server config." when a
     * standalone node defines the cluster (e.g. built-in 'default') without
     * Keeper / DDLWorker.
     */
    if (
      code === "225" ||
      type === "NO_ZOOKEEPER" ||
      ClickhouseDatabase.NO_KEEPER_DDL_PATTERN.test(message)
    ) {
      return true;
    }

    return false;
  }

  /*
   * Whether every host of the cluster has the database already. connect()
   * then leaves out its CREATE DATABASE IF NOT EXISTS ... ON CLUSTER, which
   * would do nothing on any host, yet go through Keeper's DDL queue and wait
   * for every host's DDLWorker - once for each of the App's three pools, on
   * every start of every pod (#12138). false when that cannot be known (the
   * cluster is not defined on this server, a host cannot be reached, the
   * read fails): the CREATE then goes out, as before.
   */
  public static async isDatabaseOnEveryHost(
    client: ClickhouseClient,
    database: string,
  ): Promise<boolean> {
    const rowsOf: (query: string) => Promise<Array<JSONObject>> = async (
      query: string,
    ): Promise<Array<JSONObject>> => {
      const result: { json: () => Promise<unknown> } = await client.query({
        query,
        format: "JSONEachRow",
      });

      return (await result.json()) as Array<JSONObject>;
    };

    try {
      const hostRows: Array<JSONObject> = await rowsOf(getClusterHostsQuery());
      const hosts: number = Number(hostRows[0]?.["hosts"] ?? 0);

      if (!Number.isInteger(hosts) || hosts < 1) {
        return false;
      }

      const named: Array<JSONObject> = await rowsOf(
        getNamesOnEveryHostQuery({
          hosts,
          isLocal: Number(hostRows[0]?.["isLocal"] ?? 0) === 1,
          systemTable: "databases",
          condition: `name = ${toStringLiteral(database)}`,
        }),
      );

      return named.length > 0;
    } catch (error) {
      logger.debug(
        `Could not read whether every host of the ClickHouse cluster has database ${database} - creating it ON CLUSTER: ${(error as Error).message}`,
      );
      return false;
    }
  }

  public async ensureConnected(): Promise<ClickhouseClient> {
    if (this.dataSource) {
      return this.dataSource;
    }

    if (!this.connectPromise) {
      this.connectPromise = this.connect(this.getDatasourceOptions()).finally(
        () => {
          this.connectPromise = null;
        },
      );
    }

    return await this.connectPromise;
  }

  /*
   * One round, shared with ensureConnected(): connects, or throws why it
   * could not, without trying again or logging it. For a caller that tries
   * again itself and says why once (ClickhouseReconnect, #12925).
   */
  public async connectOnce(): Promise<ClickhouseClient> {
    if (this.dataSource) {
      return this.dataSource;
    }

    if (!this.connectPromise) {
      this.connectPromise = this.connect(this.getDatasourceOptions(), {
        once: true,
      }).finally(() => {
        this.connectPromise = null;
      });
    }

    return await this.connectPromise;
  }

  // Where the pool connects, without credentials: "clickhouse:8123".
  public static describeTarget(
    dataSourceOptions: ClickHouseClientConfigOptions,
  ): string {
    const url: string = String(dataSourceOptions.url || "");

    try {
      const parsed: URL = new URL(url);
      const port: string =
        parsed.port || (parsed.protocol === "https:" ? "443" : "80");

      return `${parsed.hostname}:${port}`;
    } catch {
      return url || "(no address)";
    }
  }

  @CaptureSpan()
  public async connect(
    dataSourceOptions: ClickHouseClientConfigOptions,
    options: { once?: boolean | undefined } = {},
  ): Promise<ClickhouseClient> {
    try {
      /*
       * DatastoreWait says why a round failed, and how long to wait for the
       * next: until ClickHouse answers while the App starts and needs it
       * (BootStatus), three more rounds otherwise.
       */
      const client: ClickhouseClient =
        await DatastoreWait.connect<ClickhouseClient>({
          datastore: Datastore.ClickHouse,
          target: ClickhouseDatabase.describeTarget(dataSourceOptions),
          hintOptions: { isReadReplica: this.isReadReplica },
          once: options.once,
          attempt: async (): Promise<ClickhouseClient> => {
            /*
             * Skip database-creation DDL on dedicated read replicas: a read
             * replica user may be read-only, and ClickhouseIngestInstance /
             * ClickhouseMigrationInstance run CREATE DATABASE IF NOT EXISTS
             * against the primary.
             */
            if (!this.isReadReplica && dataSourceOptions.database) {
              const defaultDbClient: ClickhouseClient = createClient({
                ...dataSourceOptions,
                database: "default",
              });
              const clusterClause: string = onClusterClause();
              try {
                try {
                  if (
                    clusterClause &&
                    (await ClickhouseDatabase.isDatabaseOnEveryHost(
                      defaultDbClient,
                      dataSourceOptions.database,
                    ))
                  ) {
                    logger.debug(
                      `ClickHouse database ${dataSourceOptions.database} exists on every host of the cluster - not issuing CREATE DATABASE IF NOT EXISTS ... ON CLUSTER.`,
                    );
                  } else {
                    await defaultDbClient.exec({
                      query: `CREATE DATABASE IF NOT EXISTS ${dataSourceOptions.database}${clusterClause}`,
                    });
                  }
                } catch (createDbErr: unknown) {
                  /*
                   * Fall back to a local CREATE DATABASE only when the target
                   * server does not define the configured cluster / Keeper DDL
                   * queue (e.g. a stock single-node test container). Any other
                   * failure (auth, network, DDL timeout) is rethrown so
                   * clustered deployments never silently create the database
                   * on a single shard.
                   */
                  if (
                    clusterClause &&
                    ClickhouseDatabase.isStandaloneClusterFallbackError(
                      createDbErr,
                    )
                  ) {
                    logger.warn(
                      `ClickHouse ON CLUSTER database creation is unavailable on this server; falling back to local CREATE DATABASE IF NOT EXISTS ${dataSourceOptions.database}.`,
                    );
                    await defaultDbClient.exec({
                      query: `CREATE DATABASE IF NOT EXISTS ${dataSourceOptions.database}`,
                    });
                  } else {
                    throw createDbErr;
                  }
                }
              } finally {
                await defaultDbClient.close();
              }
            }

            const clickhouseClient: ClickhouseClient =
              createClient(dataSourceOptions);

            // A CLIENT span for each call a traced request or job makes.
            ClickhouseQuerySpans.instrument(clickhouseClient, {
              url: dataSourceOptions.url,
              database: dataSourceOptions.database,
              poolRole: this.poolRole,
            });

            const result: PingResult = await clickhouseClient
              .ping()
              .catch(async (pingErr: unknown) => {
                await clickhouseClient.close().catch(() => {
                  return;
                });
                throw pingErr;
              });

            if (result.success === false) {
              await clickhouseClient.close().catch(() => {
                return;
              });

              // Why the ping failed, for DatastoreWait to say.
              throw Object.assign(
                new DatabaseNotConnectedException(
                  "Clickhouse Database is not connected",
                ),
                { cause: result.error },
              );
            }

            this.dataSource = clickhouseClient;
            this.connectedOptions = dataSourceOptions;

            logger.debug(
              `Clickhouse Database Connected: ${dataSourceOptions.url?.toString()}`,
            );

            return clickhouseClient;
          },
        });

      // Close this Clickhouse pool on shutdown.
      GracefulShutdown.registerHandler(
        `ClickhouseDatabase#${this.instanceId}`,
        ShutdownPriority.DataStores,
        () => {
          return this.disconnect();
        },
      );

      return client;
    } catch (err) {
      if (options.once) {
        /*
         * Its caller says why, once (connectOnce): not logged here, nor by
         * CaptureSpan as it leaves this method.
         */
        markErrorReported(err);
        throw err;
      }

      logger.error("Clickhouse Database Connection Failed");
      logger.error(err);
      throw err;
    }
  }

  @CaptureSpan()
  public async disconnect(): Promise<void> {
    // The insert body clients go with the pool (getInsertBodyClient).
    const insertBodyClients: Array<ClickhouseClient> = Array.from(
      this.insertBodyClients.values(),
    );
    this.insertBodyClients.clear();
    this.connectedOptions = null;

    for (const client of insertBodyClients) {
      await client.close();
    }

    if (this.dataSource) {
      await this.dataSource.close();
      this.dataSource = null;
    }
  }

  @CaptureSpan()
  public async checkConnnectionStatus(): Promise<boolean> {
    // Ping ClickHouse through the configured client so TLS, mTLS certs, and auth are honored.
    try {
      logger.debug(
        "Checking Clickhouse Connection Status - pinging clickhouse",
      );

      const client: ClickhouseClient | null = this.getDataSource();

      if (!client) {
        logger.debug("Clickhouse client is not initialized");
        return false;
      }

      const result: PingResult = await client.ping();

      logger.debug("Clickhouse Connection Status Result");
      logger.debug(result);

      if (result && result.success) {
        return true;
      }

      logger.error("Clickhouse Connection Lost");
      if (result && "error" in result && result.error) {
        logger.error(result.error);
      }

      return false;
    } catch (err) {
      logger.error("Clickhouse Connection Lost");
      logger.error(err);
      return false;
    }
  }
}

/*
 * Interactive read pool. Routes to dedicated read replicas when
 * CLICKHOUSE_READ_HOST is configured (with prefer_localhost_replica = 1);
 * falls back cleanly to the primary CLICKHOUSE_HOST when unset.
 */
export const ClickhouseAppInstance: ClickhouseDatabase = new ClickhouseDatabase(
  readDataSourceOptions,
  { isReadReplica: hasClickhouseReadReplica, poolRole: "read" },
);

/*
 * Separate pool for high-volume telemetry inserts. Reads/DDL keep using
 * ClickhouseAppInstance so dashboard queries are not starved of HTTP
 * sockets when ingest is bursting.
 */
export const ClickhouseIngestInstance: ClickhouseDatabase =
  new ClickhouseDatabase(ingestDataSourceOptions, { poolRole: "ingest" });

/*
 * Separate pool for schema sync + data migrations. Identical to the App pool
 * except for a much higher request_timeout (see migrationDataSourceOptions):
 * the App pool's 58s socket-idle timer is correct for dashboard reads but
 * would destroy a long-running migration DDL/mutation mid-flight and crash
 * boot. Schema sync and migrations route through this instance via
 * MigrationExecuteOptions (AnalyticsDatabaseService).
 */
export const ClickhouseMigrationInstance: ClickhouseDatabase =
  new ClickhouseDatabase(migrationDataSourceOptions, { poolRole: "migration" });
