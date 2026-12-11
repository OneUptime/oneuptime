import {
  RedisCommandTimeoutMs,
  RedisConnectTimeoutMs,
  RedisDb,
  RedisHostname,
  RedisIPFamily,
  RedisPassword,
  RedisPort,
  RedisQueueDb,
  RedisQueueHostname,
  RedisQueuePassword,
  RedisQueuePort,
  RedisQueueSentinelName,
  RedisQueueSentinelPassword,
  RedisQueueSentinelUsername,
  RedisQueueSentinels,
  RedisQueueUsername,
  RedisSentinelEndpoint,
  RedisSentinelName,
  RedisSentinelPassword,
  RedisSentinelUsername,
  RedisSentinels,
  RedisTlsCa,
  RedisTlsCert,
  RedisTlsKey,
  RedisTlsSentinelMode,
  RedisUsername,
  ShouldRedisTlsEnable,
} from "../EnvironmentConfig";
import logger from "../Utils/Logger";
import DatastoreWait, { Datastore } from "./DatastoreWait";
import { Redis as RedisClient, RedisOptions } from "ioredis";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import Telemetry from "../Utils/Telemetry";
import AppMetrics from "../Utils/Telemetry/AppMetrics";
import RedisCommandSpans from "../Utils/Telemetry/RedisCommandSpans";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";

export type ClientType = RedisClient;
export type RedisOptionsType = RedisOptions;

export interface BuildRedisOptionsParams {
  allowBlockingCommands?: boolean | undefined;
  useQueueOverrides?: boolean | undefined;
}

export default abstract class Redis {
  private static client: RedisClient | null = null;
  // The error the client last met, until it is ready again (getConnectionError).
  private static lastClientError: Error | null = null;
  /*
   * Shared non-blocking ioredis connection for BullMQ Queues and Workers.
   * Passing plain options to BullMQ opens a separate TCP connection (plus INFO
   * + ~30 Lua script loads) per Queue and per Worker — 12 non-blocking clients
   * per Worker pod. BullMQ explicitly supports sharing one ioredis client with
   * `maxRetriesPerRequest: null` across all Queues and Workers (each Worker
   * only duplicates its own blocking connection).
   */
  private static bullMqClient: RedisClient | null = null;

  /*
   * The queue Valkey, for a job added outside a queue job (QueueUnavailable,
   * #12923). The shared BullMQ client above never gives a command up, so an
   * add through it waited for as long as the queue Valkey was away, and ran
   * when it came back. This one holds nothing for later: a command sent
   * while it is not ready fails at once (enableOfflineQueue false), one in
   * flight as its connection drops fails then and is never sent again
   * (maxRetriesPerRequest 0, autoResendUnfulfilledCommands false), and each
   * has the command timeout. Made when an add first asks for it, and
   * connected then, by us rather than by BullMQ: a Queue whose first connect
   * BullMQ made and saw fail stays failed after Valkey is back.
   */
  private static bullMqFailFastClient: RedisClient | null = null;

  /*
   * The queue Valkey, for the data a queued job reads, while the queue Valkey
   * is separate (isQueueValkeySeparate): a payload stored under a key that
   * its job carries (TelemetryBodyStore), or a list a job works through
   * (IncomingRequestPendingStore). Kept with the queue, so a job and what it
   * reads survive a restart of the cache Valkey together.
   *
   * Its own non-blocking client, with the command timeout, rather than the
   * shared BullMQ client: that one has maxRetriesPerRequest null and no
   * command timeout, so a SET on a request's path could wait on it forever
   * while the queue Valkey is away. Created by connect() only when the queue
   * Valkey is separate; otherwise getJobDataClient() is the shared client.
   */
  private static jobDataClient: RedisClient | null = null;

  /*
   * Exponential backoff with full jitter for ioredis reconnects and Sentinel
   * retries so a Valkey failover does not cause every pod to reconnect in
   * lockstep. Capped at 5s so recovery remains fast.
   */
  public static computeRetryDelay(times: number): number {
    const attempt: number = Math.max(times - 1, 0);
    const baseMs: number = Math.min(
      50 * Math.pow(2, Math.min(attempt, 8)),
      5_000,
    );
    const jitterMs: number = Math.floor(
      Math.random() * Math.min(baseMs, 1_000),
    );
    return Math.min(baseMs + jitterMs, 5_000);
  }

  /*
   * No @CaptureSpan on the accessors: they answer in microseconds and run
   * before every cache read and write. With Database's two, their spans were
   * half of one telemetry job's trace (1,546 of 3,102 spans) and said
   * nothing. The commands themselves are traced - see RedisCommandSpans.
   */
  public static isConnected(): boolean {
    if (!this.client) {
      return false;
    }

    return this.client.status === "ready";
  }

  public static getClient(): RedisClient | null {
    return this.client;
  }

  /*
   * Why the client is not connected - the error it last met - while it is
   * not ready, for OneUptime Health; null while it is (#12767). A command
   * waits in its queue while the client reconnects, so a PING says only
   * that it took too long.
   */
  public static getConnectionError(): Error | null {
    if (!this.client || this.client.status === "ready") {
      return null;
    }

    return this.lastClientError;
  }

  public static getBullMqClient(): RedisClient | null {
    return this.bullMqClient;
  }

  /*
   * Where a store whose keys a queued job reads keeps them: the queue
   * Valkey's job-data client while the queue Valkey is separate, the shared
   * client otherwise. Null before connect() made it.
   */
  public static getJobDataClient(): RedisClient | null {
    if (this.jobDataClient) {
      return this.jobDataClient;
    }

    return this.isQueueValkeySeparate() ? null : this.getClient();
  }

  public static isJobDataConnected(): boolean {
    if (this.jobDataClient) {
      return this.jobDataClient.status === "ready";
    }

    return this.isQueueValkeySeparate() ? false : this.isConnected();
  }

  /*
   * The cache Valkey, while the queue Valkey is separate and the cache is
   * connected: where a job's data still is when it was stored before the
   * queue Valkey was split off, until the queue hand-over (QueueHandover)
   * moves it. Null when the queues share the cache Valkey: there is nowhere
   * else to look.
   */
  public static getJobDataLeftoverClient(): RedisClient | null {
    if (!this.isQueueValkeySeparate() || !this.isConnected()) {
      return null;
    }

    return this.getClient();
  }

  /*
   * True when BullMQ queue settings point to a different Valkey/Redis target
   * (host, port, db, or Sentinel master/endpoints) than the primary client.
   */
  public static isQueueValkeySeparate(): boolean {
    const hasPrimarySentinels: boolean =
      RedisSentinels.length > 0 && Boolean(RedisSentinelName);
    const hasQueueSentinels: boolean =
      RedisQueueSentinels.length > 0 && Boolean(RedisQueueSentinelName);
    const hasQueueStandaloneHost: boolean = Boolean(RedisQueueHostname);
    const queueUsesSentinels: boolean =
      hasQueueSentinels || (!hasQueueStandaloneHost && hasPrimarySentinels);

    if (queueUsesSentinels !== hasPrimarySentinels) {
      return true;
    }

    if (queueUsesSentinels) {
      if (hasQueueSentinels) {
        if (RedisQueueSentinelName !== RedisSentinelName) {
          return true;
        }

        const primaryEndpoints: string = RedisSentinels.map(
          (endpoint: RedisSentinelEndpoint) => {
            return `${endpoint.host}:${endpoint.port}`;
          },
        ).join(",");
        const queueEndpoints: string = RedisQueueSentinels.map(
          (endpoint: RedisSentinelEndpoint) => {
            return `${endpoint.host}:${endpoint.port}`;
          },
        ).join(",");

        if (primaryEndpoints !== queueEndpoints) {
          return true;
        }
      }
    } else {
      const effectiveQueueHost: string = RedisQueueHostname || RedisHostname;
      const effectiveQueuePort: number = (
        RedisQueuePort || RedisPort
      ).toNumber();

      if (
        effectiveQueueHost !== RedisHostname ||
        effectiveQueuePort !== RedisPort.toNumber()
      ) {
        return true;
      }
    }

    const effectiveQueueDb: number =
      RedisQueueDb !== undefined ? RedisQueueDb : RedisDb;

    return effectiveQueueDb !== RedisDb;
  }

  public static getRedisOptions(
    params?: BuildRedisOptionsParams,
  ): RedisOptions {
    const useQueueOverrides: boolean = Boolean(params?.useQueueOverrides);
    const hasQueueSentinels: boolean =
      useQueueOverrides &&
      RedisQueueSentinels.length > 0 &&
      Boolean(RedisQueueSentinelName);
    const hasPrimarySentinels: boolean =
      RedisSentinels.length > 0 && Boolean(RedisSentinelName);
    const hasQueueStandaloneHost: boolean =
      useQueueOverrides && Boolean(RedisQueueHostname);

    const useSentinels: boolean =
      hasQueueSentinels || (!hasQueueStandaloneHost && hasPrimarySentinels);

    const sentinels: Array<RedisSentinelEndpoint> = hasQueueSentinels
      ? RedisQueueSentinels
      : RedisSentinels;
    const sentinelName: string | undefined = hasQueueSentinels
      ? RedisQueueSentinelName
      : RedisSentinelName;
    const sentinelUsername: string | undefined = hasQueueSentinels
      ? RedisQueueSentinelUsername
      : RedisSentinelUsername;
    const sentinelPassword: string | undefined = hasQueueSentinels
      ? RedisQueueSentinelPassword
      : RedisSentinelPassword;

    const retryStrategy: (times: number) => number = (
      times: number,
    ): number => {
      return this.computeRetryDelay(times);
    };

    const redisOptions: RedisOptions = {
      username:
        (useQueueOverrides ? RedisQueueUsername : undefined) || RedisUsername,
      password:
        (useQueueOverrides ? RedisQueuePassword : undefined) || RedisPassword,
      db:
        useQueueOverrides && RedisQueueDb !== undefined
          ? RedisQueueDb
          : RedisDb,
      enableTLSForSentinelMode: RedisTlsSentinelMode,
      family: RedisIPFamily,
      lazyConnect: true,
      /*
       * Enable TCP keepalive so idle sockets dropped by NAT/kube-proxy/firewalls
       * fail fast instead of hanging until the OS retransmit timeout (~15 min).
       */
      keepAlive: 30_000,
      connectTimeout: RedisConnectTimeoutMs,
      retryStrategy,
    };

    /*
     * Only apply commandTimeout to non-blocking clients. BullMQ workers
     * duplicate their connection for long-lived blocking commands (BZPOPMIN /
     * BRPOPLPUSH), which must never be cut short by a client commandTimeout.
     */
    if (!params?.allowBlockingCommands && RedisCommandTimeoutMs > 0) {
      redisOptions.commandTimeout = RedisCommandTimeoutMs;
    }

    if (useSentinels && sentinelName) {
      redisOptions.sentinels = sentinels;
      redisOptions.name = sentinelName;
      redisOptions.sentinelRetryStrategy = retryStrategy;
      redisOptions.sentinelCommandTimeout = RedisConnectTimeoutMs;

      if (sentinelUsername) {
        redisOptions.sentinelUsername = sentinelUsername;
      }

      if (sentinelPassword) {
        redisOptions.sentinelPassword = sentinelPassword;
      }
    } else {
      redisOptions.host =
        (useQueueOverrides ? RedisQueueHostname : undefined) || RedisHostname;
      redisOptions.port = (
        (useQueueOverrides ? RedisQueuePort : undefined) || RedisPort
      ).toNumber();
    }

    if (ShouldRedisTlsEnable) {
      redisOptions.tls = {
        ca: RedisTlsCa || undefined,
        cert: RedisTlsCert || undefined,
        key: RedisTlsKey || undefined,
      };

      if (useSentinels && RedisTlsSentinelMode) {
        redisOptions.sentinelTLS = redisOptions.tls;
      }
    }

    return redisOptions;
  }

  public static getBullMQOptions(): RedisOptions {
    return {
      ...this.getRedisOptions({
        allowBlockingCommands: true,
        useQueueOverrides: true,
      }),
      maxRetriesPerRequest: null,
      enableReadyCheck: false,
    };
  }

  /*
   * Returns a process-wide shared non-blocking ioredis client for BullMQ when
   * Valkey is connected (falling back to plain options in unconnected/mocked
   * contexts so unit tests never leak sockets).
   */
  public static getBullMQConnection(): RedisClient | RedisOptions {
    if (!this.client) {
      return this.getBullMQOptions();
    }

    if (!this.bullMqClient || this.bullMqClient.status === "end") {
      this.bullMqClient = new RedisClient(this.getBullMQOptions());
      this.bullMqClient.on("error", (error: Error) => {
        if (GracefulShutdown.isInProgress()) {
          logger.warn(
            "Valkey BullMQ shared connection closed during shutdown.",
          );
          logger.debug(error);
          return;
        }
        logger.error("Valkey BullMQ shared connection error:");
        logger.error(error);
      });
      this.bullMqClient.on("reconnecting", (delay: number) => {
        logger.warn(
          `Reconnecting Valkey BullMQ shared connection (delay: ${delay}ms)...`,
        );
        this.recordReconnect("bullmq");
      });
      this.bullMqClient.on("ready", () => {
        logger.info("Valkey BullMQ shared connection ready.");
      });
      this.bullMqClient.on("close", () => {
        logger.warn("Valkey BullMQ shared connection closed.");
      });
      this.bullMqClient.on("end", () => {
        logger.warn("Valkey BullMQ shared connection ended.");
      });
    }

    return this.bullMqClient;
  }

  public static getBullMQFailFastOptions(): RedisOptions {
    return {
      ...this.getRedisOptions({ useQueueOverrides: true }),
      enableOfflineQueue: false,
      maxRetriesPerRequest: 0,
      autoResendUnfulfilledCommands: false,
    };
  }

  /*
   * The fail-fast client (see bullMqFailFastClient), made and connected when
   * first asked for. Null where Valkey is not connected - a test, a script -
   * and jobs are added through the shared BullMQ connection, as before.
   */
  public static getBullMqFailFastClient(): RedisClient | null {
    if (!this.client) {
      return null;
    }

    if (
      this.bullMqFailFastClient &&
      this.bullMqFailFastClient.status !== "end"
    ) {
      return this.bullMqFailFastClient;
    }

    const client: RedisClient = new RedisClient(
      this.getBullMQFailFastOptions(),
    );

    /*
     * At debug: the shared BullMQ client says the same of the same Valkey,
     * and QueueUnavailable says once what its adds do meanwhile.
     */
    client.on("error", (error: Error) => {
      logger.debug("Valkey BullMQ fail-fast connection error:");
      logger.debug(error);
    });
    client.on("reconnecting", (delay: number) => {
      logger.debug(
        `Reconnecting Valkey BullMQ fail-fast connection (delay: ${delay}ms)...`,
      );
      this.recordReconnect("bullmq-fail-fast");
    });
    client.on("ready", () => {
      logger.debug("Valkey BullMQ fail-fast connection ready.");
    });
    client.on("close", () => {
      logger.debug("Valkey BullMQ fail-fast connection closed.");
    });
    client.on("end", () => {
      logger.debug("Valkey BullMQ fail-fast connection ended.");
    });

    this.bullMqFailFastClient = client;

    // ioredis keeps reconnecting it after a first connect that fails.
    client.connect().catch((err: unknown) => {
      logger.debug(err);
    });

    return client;
  }

  /*
   * The job-data client (see jobDataClient), connecting in the background:
   * a process that starts while the queue Valkey is away still starts, and
   * ioredis keeps reconnecting it. Its stores fail until it is ready, as
   * they do while the shared client is away.
   */
  private static connectJobDataClient(): void {
    if (this.jobDataClient && this.jobDataClient.status !== "end") {
      return;
    }

    const client: RedisClient = new RedisClient(
      this.getRedisOptions({ useQueueOverrides: true }),
    );

    // A CLIENT span for each command, as for the shared client.
    RedisCommandSpans.instrument(client);

    client.on("error", (error: Error) => {
      if (GracefulShutdown.isInProgress()) {
        logger.warn(
          "Queue Valkey (job data) connection closed during shutdown.",
        );
        logger.debug(error);
        return;
      }

      if ((error as any).code === "ECONNRESET") {
        logger.error("Connection to the queue Valkey (job data) timed out.");
      } else if ((error as any).code === "ECONNREFUSED") {
        logger.error("Connection to the queue Valkey (job data) refused!");
      } else {
        logger.error("Queue Valkey (job data) connection error:");
        logger.error(error);
      }
    });

    client.on("reconnecting", (delay: number) => {
      this.recordReconnect("job-data");
      logger.warn(
        `Reconnecting to the queue Valkey (job data) (delay: ${delay}ms)...`,
      );
    });

    client.on("ready", () => {
      logger.debug("Queue Valkey (job data) connection ready.");
    });

    client.on("close", () => {
      logger.warn("Queue Valkey (job data) connection closed.");
    });

    client.on("end", () => {
      logger.warn("Queue Valkey (job data) connection ended.");
    });

    this.jobDataClient = client;

    client.connect().catch((err: unknown) => {
      logger.error(
        `Could not connect to the queue Valkey for queued job data at ${this.getQueueTargetDescription()}; retrying in the background.`,
      );
      logger.error(err);
    });
  }

  private static recordReconnect(
    clientRole: "primary" | "bullmq" | "bullmq-fail-fast" | "job-data",
  ): void {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled() &&
        typeof AppMetrics.getRedisReconnectCounter === "function"
      ) {
        AppMetrics.getRedisReconnectCounter().add(1, {
          "redis.client": clientRole,
        });
      }
    } catch {
      // Metrics must never break Redis event listeners.
    }
  }

  private static getTargetDescription(): string {
    if (RedisSentinels.length > 0 && RedisSentinelName) {
      return `sentinel://${RedisSentinelName}`;
    }

    return `${RedisHostname}:${RedisPort.toNumber()}`;
  }

  private static getQueueTargetDescription(): string {
    const options: RedisOptions = this.getRedisOptions({
      useQueueOverrides: true,
    });

    if (options.sentinels && options.name) {
      return `sentinel://${options.name} (db ${options.db ?? 0})`;
    }

    return `${options.host}:${options.port} (db ${options.db ?? 0})`;
  }

  @CaptureSpan()
  public static async connect(): Promise<RedisClient> {
    try {
      this.client = new RedisClient(this.getRedisOptions());

      /*
       * Until the client is first ready, connect() below says why each round
       * failed, once a round (DatastoreWait): ioredis retries every few
       * seconds by itself and would say it every time. The last error it
       * reported is that round's reason - a wrong password is reported
       * here, and connect() itself only says the connection closed.
       */
      let hasBeenReady: boolean = false;
      let lastConnectError: Error | null = null;

      // A CLIENT span for each command a traced request or job sends.
      RedisCommandSpans.instrument(this.client);

      // Listen to 'error' events to the Redis connection
      this.client.on("error", (error: Error) => {
        this.lastClientError = error;

        if (!hasBeenReady) {
          lastConnectError = error;
          return;
        }

        if (GracefulShutdown.isInProgress()) {
          logger.warn(
            "Valkey Session Store connection closed during shutdown.",
          );
          logger.debug(error);
          return;
        }

        if ((error as any).code === "ECONNRESET") {
          logger.error("Connection to Valkey Session Store timed out.");
        } else if ((error as any).code === "ECONNREFUSED") {
          logger.error("Connection to Valkey Session Store refused!");
        } else {
          logger.error(error);
        }
      });

      // Listen to 'reconnecting' event to Redis
      this.client.on("reconnecting", (delay: number) => {
        this.recordReconnect("primary");

        if (!hasBeenReady) {
          return;
        }

        if (this.client?.status === "reconnecting") {
          logger.warn(
            `Reconnecting to Valkey Session Store (delay: ${delay}ms)...`,
          );
        } else {
          logger.error("Error reconnecting to Valkey Session Store.");
        }
      });

      // Listen to the 'connect' event to Redis
      this.client.on("connect", (err: Error) => {
        if (!err) {
          logger.debug("Connected to Valkey Session Store!");
        }
      });

      this.client.on("ready", () => {
        hasBeenReady = true;
        this.lastClientError = null;
        logger.debug("Valkey Session Store connection ready.");
      });

      this.client.on("close", () => {
        if (hasBeenReady) {
          logger.warn("Valkey Session Store connection closed.");
        }
      });

      this.client.on("end", () => {
        if (hasBeenReady) {
          logger.warn("Valkey Session Store connection ended.");
        }
      });

      if (typeof AppMetrics.registerRedisConnectionGauge === "function") {
        AppMetrics.registerRedisConnectionGauge(() => {
          const entries: Array<{ client: string; connected: number }> = [
            {
              client: "primary",
              connected: this.client?.status === "ready" ? 1 : 0,
            },
          ];

          if (this.bullMqClient) {
            entries.push({
              client: "bullmq",
              connected: this.bullMqClient.status === "ready" ? 1 : 0,
            });
          }

          if (this.bullMqFailFastClient) {
            entries.push({
              client: "bullmq-fail-fast",
              connected: this.bullMqFailFastClient.status === "ready" ? 1 : 0,
            });
          }

          if (this.jobDataClient) {
            entries.push({
              client: "job-data",
              connected: this.jobDataClient.status === "ready" ? 1 : 0,
            });
          }

          return entries;
        });
      }

      const client: RedisClient = this.client;

      await DatastoreWait.connect<void>({
        datastore: Datastore.Valkey,
        target: this.getTargetDescription(),
        hintOptions: {
          isSentinel: RedisSentinels.length > 0 && Boolean(RedisSentinelName),
        },
        attempt: async (): Promise<void> => {
          // A previous attempt (or ioredis' background reconnect) already succeeded.
          if (client.status === "ready") {
            return;
          }

          /*
           * The client is created with lazyConnect, so it starts in the
           * "wait" state and only opens when we call connect(). If the first
           * attempt fails, ioredis begins auto-reconnecting in the background
           * (status "connecting" / "reconnecting"), and calling connect()
           * again in that state throws "Redis is already
           * connecting/connected" — which previously propagated out of init()
           * and crashlooped the process. So only issue connect() when the
           * client is idle; when a (re)connect is already in flight, this
           * round fails with the reason ioredis last reported, and the next
           * one looks again.
           */
          const isIdle: boolean =
            client.status === "wait" ||
            client.status === "end" ||
            client.status === "close";

          if (isIdle) {
            try {
              await client.connect();
              return;
            } catch (err) {
              throw lastConnectError || err;
            }
          }

          throw (
            lastConnectError ||
            new Error(
              `Unable to connect to Valkey at ${this.getTargetDescription()} (status: ${client.status})`,
            )
          );
        },
        // The pause ends as soon as ioredis' own reconnect succeeds.
        onWakeUp: (wakeUp: () => void): (() => void) => {
          if (
            typeof client.once !== "function" ||
            typeof client.removeListener !== "function"
          ) {
            return () => {
              return undefined;
            };
          }

          client.once("ready", wakeUp);

          return () => {
            client.removeListener("ready", wakeUp);
          };
        },
      });

      logger.debug(`Redis connected on ${this.getTargetDescription()}`);

      // Not awaited: startup does not wait for the queue Valkey.
      if (this.isQueueValkeySeparate()) {
        this.connectJobDataClient();
      }

      // Close the Redis connection on shutdown.
      GracefulShutdown.registerHandler(
        "Redis",
        ShutdownPriority.DataStores,
        () => {
          return this.disconnect();
        },
      );

      return this.client;
    } catch (err) {
      logger.error("Valkey Connection Failed");
      logger.error(err);
      throw err;
    }
  }

  @CaptureSpan()
  public static disconnect(): Promise<void> {
    if (this.bullMqClient) {
      this.bullMqClient.disconnect();
      this.bullMqClient = null;
    }

    if (this.bullMqFailFastClient) {
      this.bullMqFailFastClient.disconnect();
      this.bullMqFailFastClient = null;
    }

    if (this.jobDataClient) {
      this.jobDataClient.disconnect();
      this.jobDataClient = null;
    }

    if (this.client) {
      this.client.disconnect();
      this.client = null;
    }

    return Promise.resolve();
  }

  @CaptureSpan()
  public static async checkQueueConnectionStatus(): Promise<boolean> {
    try {
      if (!this.isQueueValkeySeparate()) {
        const result: "PONG" | undefined = await this.client?.ping();
        return result === "PONG";
      }

      /*
       * Every client this process holds on the queue Valkey: BullMQ's shared
       * one for its queues and workers, and the job-data client for what its
       * jobs read. A process with neither has not reached the queue Valkey.
       */
      const queueClients: Array<RedisClient> = [
        this.bullMqClient,
        this.jobDataClient,
      ].filter((client: RedisClient | null): client is RedisClient => {
        return Boolean(client);
      });

      if (queueClients.length === 0) {
        return false;
      }

      for (const queueClient of queueClients) {
        if (!(await this.pingQueueClient(queueClient))) {
          return false;
        }
      }

      return true;
    } catch (err) {
      logger.error("Queue Valkey Connection Lost");
      logger.error(err);
      return false;
    }
  }

  @CaptureSpan()
  public static async checkConnnectionStatus(): Promise<boolean> {
    // Ping redis to check if the connection is still alive
    try {
      const result: "PONG" | undefined = await this.client?.ping();

      if (result !== "PONG") {
        return false;
      }

      if (
        this.isQueueValkeySeparate() &&
        (this.bullMqClient || this.jobDataClient)
      ) {
        return await this.checkQueueConnectionStatus();
      }

      return true;
    } catch (err) {
      logger.error("Valkey Connection Lost");
      logger.error(err);
      return false;
    }
  }

  /*
   * A client on the queue Valkey answers a PING within the command timeout.
   * One that is not ready is not asked: the BullMQ client has no command
   * timeout, and a PING would wait in its offline queue.
   */
  private static async pingQueueClient(
    queueClient: RedisClient,
  ): Promise<boolean> {
    if (
      typeof queueClient.status === "string" &&
      queueClient.status !== "ready"
    ) {
      return false;
    }

    const timeoutMs: number =
      RedisCommandTimeoutMs > 0 ? RedisCommandTimeoutMs : 5_000;
    let timeoutHandle: ReturnType<typeof setTimeout> | null = null;

    try {
      const pingPromise: Promise<"PONG" | undefined> = queueClient
        .ping()
        .catch((err: unknown) => {
          logger.error("Queue Valkey Connection Lost");
          logger.error(err);
          return undefined;
        });

      const result: "PONG" | "TIMEOUT" | undefined = await Promise.race([
        pingPromise,
        new Promise<"TIMEOUT">((resolve: (value: "TIMEOUT") => void) => {
          timeoutHandle = setTimeout(() => {
            resolve("TIMEOUT");
          }, timeoutMs);
          timeoutHandle.unref?.();
        }),
      ]);

      return result === "PONG";
    } finally {
      if (timeoutHandle) {
        clearTimeout(timeoutHandle);
      }
    }
  }
}
