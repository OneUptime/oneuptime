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
import Sleep from "../../Types/Sleep";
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

  public static getBullMqClient(): RedisClient | null {
    return this.bullMqClient;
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

  private static recordReconnect(clientRole: "primary" | "bullmq"): void {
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

  @CaptureSpan()
  public static async connect(): Promise<RedisClient> {
    let retry: number = 0;

    try {
      this.client = new RedisClient(this.getRedisOptions());

      // A CLIENT span for each command a traced request or job sends.
      RedisCommandSpans.instrument(this.client);

      // Listen to 'error' events to the Redis connection
      this.client.on("error", (error: Error) => {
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
        logger.debug("Valkey Session Store connection ready.");
      });

      this.client.on("close", () => {
        logger.warn("Valkey Session Store connection closed.");
      });

      this.client.on("end", () => {
        logger.warn("Valkey Session Store connection ended.");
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

          return entries;
        });
      }

      type ConnectToDatabaseFunction = (client: RedisClient) => Promise<void>;

      const connectToDatabase: ConnectToDatabaseFunction = async (
        client: RedisClient,
      ): Promise<void> => {
        // A previous attempt (or ioredis' background reconnect) already succeeded.
        if (client.status === "ready") {
          return;
        }

        /*
         * The client is created with lazyConnect, so it starts in the "wait" state
         * and only opens when we call connect(). If the first attempt fails, ioredis
         * begins auto-reconnecting in the background (status "connecting" /
         * "reconnecting"), and calling connect() again in that state throws
         * "Redis is already connecting/connected" — which previously propagated out
         * of init() and crashlooped the process. So only issue connect() when the
         * client is idle; when a (re)connect is already in flight, skip the call and
         * wait for it to settle on the next iteration.
         */
        const isIdle: boolean =
          client.status === "wait" ||
          client.status === "end" ||
          client.status === "close";

        try {
          if (isIdle) {
            await client.connect();
            return;
          }
        } catch (err) {
          if (retry >= 3) {
            throw err;
          }
        }

        if (retry >= 3) {
          throw new Error(
            `Unable to connect to Redis at ${this.getTargetDescription()} (status: ${client.status})`,
          );
        }

        logger.debug("Cannot connect to Valkey. Retrying again in 5 seconds");
        // sleep for 5 seconds.

        await Sleep.sleep(5000);

        retry++;
        return await connectToDatabase(client);
      };

      await connectToDatabase(this.client);

      logger.debug(`Redis connected on ${this.getTargetDescription()}`);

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

      const queueClient: RedisClient | null = this.bullMqClient;

      if (!queueClient) {
        return false;
      }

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

      if (this.isQueueValkeySeparate() && this.bullMqClient) {
        return await this.checkQueueConnectionStatus();
      }

      return true;
    } catch (err) {
      logger.error("Valkey Connection Lost");
      logger.error(err);
      return false;
    }
  }
}
