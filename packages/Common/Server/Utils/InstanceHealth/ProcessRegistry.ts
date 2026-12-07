import crypto from "crypto";
import os from "os";
import {
  PerformanceEntry,
  PerformanceObserver,
  PerformanceObserverEntryList,
} from "perf_hooks";
import v8 from "v8";
import { Redis as RedisClient, RedisOptions } from "ioredis";
import {
  AppVersion,
  getEnvironmentConfigWarnings,
  GitSha,
  IsDevelopment,
  IsEncryptionSecretInsecure,
  IsTest,
} from "../../EnvironmentConfig";
import Redis from "../../Infrastructure/Redis";
import EventLoopStalls, { EventLoopStall } from "../EventLoopStalls";
import GracefulShutdown, { ShutdownPriority } from "../GracefulShutdown";
import logger from "../Logger";
import { redactLogString } from "../LogRedaction";
import MemoryUtil from "../Memory";
import { getServerInstallKind } from "../ServerSetup/ServerInstallKind";
import ProcessHealthUtil, {
  PROCESS_BOOTS_KEPT_FOR_MS,
  PROCESS_COMPARED_SETTINGS,
  PROCESS_REPORT_EVERY_MS,
  PROCESS_SAMPLES_KEPT,
  PROCESS_VIEW_KEPT_FOR_MS,
  ProcessBootRecord,
  ProcessConfig,
  ProcessEnd,
  ProcessFleet,
  ProcessPreviousBoot,
  ProcessSample,
  ProcessView,
} from "../../../Types/InstallationHealth/ProcessHealth";
import { getProcessSettings } from "../../Config/EffectiveSettings";

/*
 * EVERY SERVER PROCESS WRITES WHO IT IS AND HOW IT IS, AND HOW EACH OF ITS
 * BOOTS ENDED (#12763).
 *
 * An app, worker, ingest or telemetry-writer process (App/Index.ts) starts
 * this once Valkey is connected. From then on:
 *
 *   - every PROCESS_REPORT_EVERY_MS it rewrites its view in one Valkey hash
 *     (PROCESS_VIEWS_KEY), under its host and role: its version, when it
 *     started, its heap against its limit, its container's memory limit,
 *     and its last reports' heap use and longest event-loop stall
 *     (EventLoopStalls, which the Postgres statements already start). Two
 *     commands every ten seconds, whatever the size of the install;
 *   - at its start it pushes a start onto a list of boots (PROCESS_BOOTS_KEY,
 *     the newest BOOTS_KEPT_AT_MOST, read for a day), with what the boot
 *     before it on the same host last reported - the view it is about to
 *     replace - so a boot that ended without a word can be told "probably
 *     out of memory";
 *   - asked to stop (GracefulShutdown begins), it pushes "stopped" and takes
 *     its view away, so a stop, a rollout or a scale to zero is never read
 *     as a crash. A failed boot (App/Index.ts's init().catch) pushes "failed
 *     to start" with the error's first line, redacted as a log line is, and
 *     a process about to end on an error it threw pushes "crashed"
 *     (recordCrash) the same way. So does the shutdown a process starts
 *     itself after an uncaught exception (ProcessFaults, #12922), which
 *     sets the exit code first: a crash, with the exception's first line,
 *     never read as a stop.
 *
 * Its view also says its build and what it reads of its own settings
 * (getConfig, #12772): the runtime checks OneUptime Health once made of the
 * one process that answered - TLS verification turned off, a shipped
 * ENCRYPTION_SECRET, the settings it found invalid - and a fingerprint of
 * each setting every process must share (getSettingsFingerprints), so a pod
 * that runs with another ENCRYPTION_SECRET is told apart without the
 * secret, or an unkeyed hash of it, ever leaving its process.
 *
 * OneUptime Health reads both (read), with the reading process's own view
 * taken live, and ProcessHealth makes the Processes page and the findings
 * of them.
 *
 * None of it may hold a process up: every write is bounded, never throws
 * and is dropped when Valkey does not answer; boot and shutdown never wait
 * on it for longer than a moment; with Valkey away a read answers null, and
 * OneUptime Health says nothing of the processes but that it could not
 * check them (#12759).
 */

export const PROCESS_VIEWS_KEY: string = "process-registry:views";
export const PROCESS_BOOTS_KEY: string = "process-registry:boots";

// The boots kept: a day of an install's restarts, or the last of a crash loop.
export const BOOTS_KEPT_AT_MOST: number = 400;

const VIEWS_KEY_TTL_SECONDS: number = 2 * 60 * 60;
const BOOTS_KEY_TTL_SECONDS: number = Math.round(
  (2 * PROCESS_BOOTS_KEPT_FOR_MS) / 1000,
);

// No Valkey write or read here may take longer than this.
const COMMAND_TIMEOUT_MS: number = 1500;

// A fatal end is recorded within this, or not at all.
export const FATAL_END_TIMEOUT_MS: number = 2000;

/*
 * An uncaught exception thrown at most this long before a shutdown with a
 * failing exit code began is what ended the process (#12922): one longer
 * ago, which the process lived through, is not said as its crash.
 */
const FAULT_ERROR_FRESH_MS: number = 1000;

// The slice of the Valkey client the registry uses; injectable for tests.
export interface ProcessRegistryClient {
  hset(key: string, field: string, value: string): Promise<unknown>;
  hget(key: string, field: string): Promise<string | null>;
  hgetall(key: string): Promise<Record<string, string> | null>;
  hdel(key: string, ...fields: Array<string>): Promise<unknown>;
  expire(key: string, seconds: number): Promise<unknown>;
  lpush(key: string, value: string): Promise<unknown>;
  ltrim(key: string, start: number, stop: number): Promise<unknown>;
  lrange(key: string, start: number, stop: number): Promise<Array<string>>;
}

// Who this process is.
export interface ProcessIdentity {
  bootId: string;
  hostname: string;
  role: string;
  version: string;
  // GIT_SHA; null when the image does not say it.
  build: string | null;
  startedAt: string;
}

// A promise's answer within ms, or a rejection.
const within: <T>(promise: Promise<T>, ms: number) => Promise<T> = <T>(
  promise: Promise<T>,
  ms: number,
): Promise<T> => {
  let timer: ReturnType<typeof setTimeout> | null = null;

  const timeout: Promise<T> = new Promise<T>(
    (_resolve: (value: T) => void, reject: (reason: Error) => void) => {
      timer = setTimeout(() => {
        reject(new Error(`Valkey did not answer within ${ms} ms`));
      }, ms);

      // Never what keeps the process from exiting.
      if (typeof (timer as NodeJS.Timeout).unref === "function") {
        (timer as NodeJS.Timeout).unref();
      }
    },
  );

  return Promise.race([promise, timeout]).finally(() => {
    if (timer) {
      clearTimeout(timer);
    }
  });
};

const parseJson: (text: string | null | undefined) => unknown = (
  text: string | null | undefined,
): unknown => {
  if (!text) {
    return null;
  }

  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
};

/*
 * What every fingerprint is made over, with the setting's name: fixed, so
 * the same value gives the same fingerprint in every process.
 */
export const SETTINGS_FINGERPRINT_CONTEXT: string =
  "oneuptime:process-settings:v1:";

// The settings that are secrets: each one's fingerprint is keyed with the secret itself.
const SECRET_SETTINGS: ReadonlyArray<string> = [
  "ENCRYPTION_SECRET",
  "ONEUPTIME_SECRET",
];

/*
 * Each compared setting as the process reads it (EnvironmentConfig), its
 * default included, so a setting left unset and one set to its default
 * agree.
 */
const readSetting: (env: NodeJS.ProcessEnv, name: string) => string = (
  env: NodeJS.ProcessEnv,
  name: string,
): string => {
  const value: string = env[name] || "";

  switch (name) {
    case "ENCRYPTION_SECRET":
      return value || "secret";
    case "DATABASE_NAME":
      return value || "oneuptimedb";
    case "CLICKHOUSE_DATABASE":
      return value || "oneuptime";
    case "HTTP_PROTOCOL":
      return value === "https" ? "https" : "http";
    case "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY":
      return value.trim();
    default:
      return value;
  }
};

/*
 * A fingerprint of each setting every process must share
 * (PROCESS_COMPARED_SETTINGS), 64 bits of an HMAC-SHA256: equal in two
 * processes when the setting is. A secret's is keyed with the secret itself,
 * over a fixed text and the setting's name: it says nothing of the secret
 * to whoever does not hold it, and is no hash of it anyone can look up.
 * Neither a value nor an unkeyed hash of a secret is ever in it.
 */
export const getSettingsFingerprints: (
  env: NodeJS.ProcessEnv,
) => Record<string, string> = (
  env: NodeJS.ProcessEnv,
): Record<string, string> => {
  const fingerprints: Record<string, string> = {};

  for (const name of Object.keys(PROCESS_COMPARED_SETTINGS)) {
    const value: string = readSetting(env, name);
    const context: string = `${SETTINGS_FINGERPRINT_CONTEXT}${name}`;
    const hmac: crypto.Hmac = SECRET_SETTINGS.includes(name)
      ? crypto.createHmac("sha256", value).update(context)
      : crypto.createHmac("sha256", context).update(value);

    fingerprints[name] = hmac.digest("hex").slice(0, 16);
  }

  return fingerprints;
};

// The process's host: its pod's name on Kubernetes, its container's id on Docker Compose.
export const getProcessHostname: () => string = (): string => {
  return (process.env["POD_NAME"] || "").trim() || os.hostname();
};

export default class ProcessRegistry {
  private static identity: ProcessIdentity | null = null;
  private static client: ProcessRegistryClient | null = null;
  private static timer: ReturnType<typeof setInterval> | null = null;
  private static gcObserver: PerformanceObserver | null = null;
  private static samples: Array<ProcessSample> = [];
  private static lastSampleAtMs: number = 0;
  private static longestGcPauseMs: number = 0;
  private static lastGcPauseMs: number | null = null;
  private static memoryLimitBytes: number | null | undefined = undefined;
  private static isWriting: boolean = false;
  // Set once this process is asked to stop: its view is no longer written.
  private static stopping: Promise<void> | null = null;
  // The last uncaught exception, and when, for a shutdown it starts (#12922).
  private static lastUncaught: { error: unknown; atMs: number } | null = null;

  /*
   * Only watches: a monitor changes nothing of what Node or ProcessFaults
   * does with the exception.
   */
  private static readonly onUncaughtException: (error: unknown) => void = (
    error: unknown,
  ): void => {
    ProcessRegistry.lastUncaught = { error: error, atMs: Date.now() };
  };

  // Who this process is, made once: a new boot id each time the process starts.
  public static getIdentity(role: string): ProcessIdentity {
    if (!ProcessRegistry.identity || ProcessRegistry.identity.role !== role) {
      ProcessRegistry.identity = {
        bootId:
          ProcessRegistry.identity?.bootId ||
          crypto.randomBytes(8).toString("hex"),
        hostname: getProcessHostname(),
        role: role,
        version: AppVersion || "unknown",
        build: GitSha && GitSha !== "unknown" ? GitSha.slice(0, 100) : null,
        startedAt: new Date(
          Date.now() - Math.round(process.uptime() * 1000),
        ).toISOString(),
      };
    }

    return ProcessRegistry.identity;
  }

  /*
   * Starts reporting, once: the start, then the view every
   * PROCESS_REPORT_EVERY_MS. Returns at once; the writes go on in the
   * background.
   */
  public static start(options: {
    role: string;
    client?: ProcessRegistryClient | undefined;
  }): void {
    if (ProcessRegistry.timer) {
      return;
    }

    ProcessRegistry.client = options.client || null;
    ProcessRegistry.stopping = null;

    const identity: ProcessIdentity = ProcessRegistry.getIdentity(options.role);

    EventLoopStalls.start();
    ProcessRegistry.lastSampleAtMs = Date.now();
    ProcessRegistry.startGcObserver();
    process.on("uncaughtExceptionMonitor", ProcessRegistry.onUncaughtException);

    ProcessRegistry.timer = setInterval(() => {
      void ProcessRegistry.report();
    }, PROCESS_REPORT_EVERY_MS);

    // Never what keeps the process from exiting.
    if (typeof ProcessRegistry.timer.unref === "function") {
      ProcessRegistry.timer.unref();
    }

    void ProcessRegistry.announceStart(identity).then(() => {
      return ProcessRegistry.report();
    });

    /*
     * Asked to stop: said at once, before the first handler runs, so a slow
     * shutdown is never read as a crash - and waited for with the HTTP
     * server, well before Valkey's connection closes.
     */
    void GracefulShutdown.whenStarted().then(() => {
      return ProcessRegistry.recordStopped();
    });
    GracefulShutdown.registerHandler(
      "process-registry",
      ShutdownPriority.HttpServer,
      (): Promise<void> => {
        return ProcessRegistry.recordStopped();
      },
    );
  }

  // Stops reporting and forgets everything (for tests).
  public static stop(): void {
    if (ProcessRegistry.timer) {
      clearInterval(ProcessRegistry.timer);
    }

    if (ProcessRegistry.gcObserver) {
      try {
        ProcessRegistry.gcObserver.disconnect();
      } catch {
        // Never fails anything.
      }
    }

    process.off(
      "uncaughtExceptionMonitor",
      ProcessRegistry.onUncaughtException,
    );

    ProcessRegistry.timer = null;
    ProcessRegistry.gcObserver = null;
    ProcessRegistry.lastUncaught = null;
    ProcessRegistry.identity = null;
    ProcessRegistry.client = null;
    ProcessRegistry.samples = [];
    ProcessRegistry.lastSampleAtMs = 0;
    ProcessRegistry.longestGcPauseMs = 0;
    ProcessRegistry.lastGcPauseMs = null;
    ProcessRegistry.memoryLimitBytes = undefined;
    ProcessRegistry.isWriting = false;
    ProcessRegistry.stopping = null;
  }

  public static isStarted(): boolean {
    return ProcessRegistry.timer !== null;
  }

  // The field of a host's view: its name and its role.
  public static getViewField(identity: {
    hostname: string;
    role: string;
  }): string {
    return `${identity.hostname}|${identity.role}`;
  }

  /*
   * This process's view as it stands: the reports taken so far, and its
   * memory now. Null before it starts.
   */
  public static getOwnView(nowMs: number = Date.now()): ProcessView | null {
    const identity: ProcessIdentity | null = ProcessRegistry.identity;

    if (!identity || !ProcessRegistry.timer) {
      return null;
    }

    const memory: NodeJS.MemoryUsage = process.memoryUsage();

    return {
      bootId: identity.bootId,
      hostname: identity.hostname,
      role: identity.role,
      version: identity.version,
      startedAt: identity.startedAt,
      reportedAt: new Date(nowMs).toISOString(),
      heapUsedBytes: memory.heapUsed,
      heapLimitBytes: ProcessRegistry.getHeapLimitBytes(),
      rssBytes: memory.rss,
      memoryLimitBytes: ProcessRegistry.getMemoryLimitBytes(),
      longestGcPauseMs: ProcessRegistry.lastGcPauseMs,
      samples: [...ProcessRegistry.samples],
      build: identity.build,
      config: ProcessRegistry.getConfig(),
    };
  }

  /*
   * What this process reads of its own settings, as OneUptime Health's
   * runtime checks read them (AdminHealth's runtimeConfig), with a
   * fingerprint of each setting every process must share. Read at every
   * report: a setting found invalid later is in the next one.
   */
  public static getConfig(env: NodeJS.ProcessEnv = process.env): ProcessConfig {
    const nodeEnv: string = (env["NODE_ENV"] || "").trim().toLowerCase();
    const invalidEnvVars: Array<string> = [];

    for (const warning of getEnvironmentConfigWarnings()) {
      const name: string = (warning.envVar || "").trim();

      if (name && !invalidEnvVars.includes(name)) {
        invalidEnvVars.push(name);
      }
    }

    return {
      isTlsVerifyDisabled: env["NODE_TLS_REJECT_UNAUTHORIZED"] === "0",
      isEncryptionSecretShipped: IsEncryptionSecretInsecure,
      isDevelopment:
        IsDevelopment ||
        IsTest ||
        nodeEnv === "development" ||
        nodeEnv === "test",
      invalidEnvVars: invalidEnvVars,
      fingerprints: getSettingsFingerprints(env),
      // What it runs with, for Settings > Configuration (#12880).
      settings: getProcessSettings(env),
    };
  }

  /*
   * Records a boot that failed (App/Index.ts's init().catch), with the
   * error's first line: through this process's Valkey connection, or one of
   * its own when it failed before connecting. At most FATAL_END_TIMEOUT_MS,
   * and never throws.
   */
  public static async recordFailedStart(options: {
    role: string;
    error: unknown;
    client?: ProcessRegistryClient | undefined;
  }): Promise<void> {
    await ProcessRegistry.recordFatalEnd({
      ...options,
      event: ProcessEnd.FailedToStart,
    });
  }

  /*
   * Records that this process is about to end on an error it threw, with
   * the error's first line: for a fatal path to call before it exits. At
   * most FATAL_END_TIMEOUT_MS, and never throws.
   */
  public static async recordCrash(options: {
    role: string;
    error: unknown;
    client?: ProcessRegistryClient | undefined;
  }): Promise<void> {
    await ProcessRegistry.recordFatalEnd({
      ...options,
      event: ProcessEnd.Crashed,
    });
  }

  /*
   * Every process, as Valkey holds them, with this process's own view taken
   * live; null when Valkey cannot be read.
   */
  public static async read(options?: {
    client?: ProcessRegistryClient | undefined;
    nowMs?: number | undefined;
    installKind?: string | undefined;
  }): Promise<ProcessFleet | null> {
    const client: ProcessRegistryClient | null =
      options?.client || ProcessRegistry.getClient();

    if (!client) {
      return null;
    }

    const nowMs: number = options?.nowMs ?? Date.now();

    try {
      const [storedViews, storedBoots]: [
        Record<string, string> | null,
        Array<string>,
      ] = await within(
        Promise.all([
          client.hgetall(PROCESS_VIEWS_KEY),
          client.lrange(PROCESS_BOOTS_KEY, 0, BOOTS_KEPT_AT_MOST - 1),
        ]),
        COMMAND_TIMEOUT_MS,
      );

      const ownView: ProcessView | null = ProcessRegistry.getOwnView(nowMs);
      const views: Array<ProcessView> = [];
      const forgotten: Array<string> = [];

      for (const [field, value] of Object.entries(storedViews || {})) {
        const view: ProcessView | null = ProcessHealthUtil.readView(
          parseJson(value),
        );

        if (
          !view ||
          Date.parse(view.reportedAt) < nowMs - PROCESS_VIEW_KEPT_FOR_MS
        ) {
          forgotten.push(field);
          continue;
        }

        if (ownView && view.bootId === ownView.bootId) {
          continue;
        }

        views.push(view);
      }

      if (ownView) {
        views.push(ownView);
      }

      // Views no process rewrote for an hour go, without holding the read up.
      if (forgotten.length > 0) {
        within(
          Promise.resolve(client.hdel(PROCESS_VIEWS_KEY, ...forgotten)),
          COMMAND_TIMEOUT_MS,
        ).catch(() => {
          // Tried again on the next read.
        });
      }

      const records: Array<ProcessBootRecord> = [];

      for (const value of storedBoots || []) {
        const record: ProcessBootRecord | null =
          ProcessHealthUtil.readBootRecord(parseJson(value));

        if (record) {
          records.push(record);
        }
      }

      return ProcessHealthUtil.getFleet({
        views,
        records,
        nowMs,
        installKind:
          options?.installKind || getServerInstallKind(process.env).toString(),
      });
    } catch (err) {
      logger.debug("ProcessRegistry: could not read the processes");
      logger.debug(err);
      return null;
    }
  }

  // One report: the samples since the last one, then the view, written.
  public static async report(nowMs: number = Date.now()): Promise<void> {
    if (!ProcessRegistry.identity || ProcessRegistry.stopping) {
      return;
    }

    ProcessRegistry.takeSample(nowMs);

    const client: ProcessRegistryClient | null = ProcessRegistry.getClient();
    const view: ProcessView | null = ProcessRegistry.getOwnView(nowMs);

    if (!client || !view || ProcessRegistry.isWriting) {
      return;
    }

    ProcessRegistry.isWriting = true;

    try {
      await within(
        (async (): Promise<void> => {
          await client.hset(
            PROCESS_VIEWS_KEY,
            ProcessRegistry.getViewField(view),
            JSON.stringify(view),
          );
          await client.expire(PROCESS_VIEWS_KEY, VIEWS_KEY_TTL_SECONDS);
        })(),
        COMMAND_TIMEOUT_MS,
      );
    } catch (err) {
      logger.debug("ProcessRegistry: could not write this process's view");
      logger.debug(err);
    } finally {
      ProcessRegistry.isWriting = false;
    }
  }

  /*
   * Asked to stop: "stopped", and the view taken away, once - a second call
   * waits for the first. Never throws. A shutdown that will exit with a
   * failing code - ProcessFaults sets it before the shutdown begins, after
   * an uncaught exception (#12922) - is "crashed" instead, with that
   * exception's first line when it was one.
   */
  public static recordStopped(): Promise<void> {
    if (!ProcessRegistry.stopping) {
      ProcessRegistry.stopping = ProcessRegistry.writeStopped();
    }

    return ProcessRegistry.stopping;
  }

  private static async writeStopped(): Promise<void> {
    const identity: ProcessIdentity | null = ProcessRegistry.identity;
    const client: ProcessRegistryClient | null = ProcessRegistry.getClient();

    if (!identity || !client) {
      return;
    }

    const isFault: boolean = Number(process.exitCode || 0) !== 0;
    const uncaught: { error: unknown; atMs: number } | null =
      ProcessRegistry.lastUncaught;
    const firstLine: string | null =
      isFault && uncaught && Date.now() - uncaught.atMs <= FAULT_ERROR_FRESH_MS
        ? ProcessHealthUtil.getFirstLine(uncaught.error)
        : null;

    try {
      await within(
        (async (): Promise<void> => {
          await ProcessRegistry.pushRecord(client, {
            ...identity,
            at: new Date().toISOString(),
            event: isFault ? ProcessEnd.Crashed : ProcessEnd.Stopped,
            error: firstLine ? redactLogString(firstLine) : null,
            previous: null,
          });
          await client.hdel(
            PROCESS_VIEWS_KEY,
            ProcessRegistry.getViewField(identity),
          );
        })(),
        COMMAND_TIMEOUT_MS,
      );
    } catch (err) {
      logger.debug("ProcessRegistry: could not record that this process stops");
      logger.debug(err);
    }
  }

  // A fatal end, with the error's first line, redacted as a log line is.
  private static async recordFatalEnd(options: {
    role: string;
    error: unknown;
    event: ProcessEnd.FailedToStart | ProcessEnd.Crashed;
    client?: ProcessRegistryClient | undefined;
  }): Promise<void> {
    const identity: ProcessIdentity = ProcessRegistry.getIdentity(options.role);
    const firstLine: string | null = ProcessHealthUtil.getFirstLine(
      options.error,
    );
    const record: ProcessBootRecord = {
      ...identity,
      at: new Date().toISOString(),
      event: options.event,
      error: firstLine ? redactLogString(firstLine) : null,
      previous: null,
    };
    // A connection of its own, when this process has none: closed after.
    const own: { client: RedisClient | null } = { client: null };

    try {
      await within(
        (async (): Promise<void> => {
          let client: ProcessRegistryClient | null =
            options.client || ProcessRegistry.getClient();

          if (!client) {
            own.client = ProcessRegistry.createOwnClient();
            await own.client.connect();
            client = own.client as unknown as ProcessRegistryClient;
          }

          await ProcessRegistry.pushRecord(client, record);
        })(),
        FATAL_END_TIMEOUT_MS,
      );
    } catch (err) {
      logger.debug(`ProcessRegistry: could not record the ${options.event}`);
      logger.debug(err);
    } finally {
      if (own.client) {
        try {
          own.client.disconnect();
        } catch {
          // Never what fails the exit.
        }
      }
    }
  }

  /*
   * The start, with what the boot before it on this host last reported: the
   * view it is about to replace. Never throws.
   */
  private static async announceStart(identity: ProcessIdentity): Promise<void> {
    const client: ProcessRegistryClient | null = ProcessRegistry.getClient();

    if (!client) {
      return;
    }

    try {
      await within(
        (async (): Promise<void> => {
          const before: ProcessView | null = ProcessHealthUtil.readView(
            parseJson(
              await client.hget(
                PROCESS_VIEWS_KEY,
                ProcessRegistry.getViewField(identity),
              ),
            ),
          );
          const previous: ProcessPreviousBoot | null =
            before && before.bootId !== identity.bootId
              ? {
                  bootId: before.bootId,
                  version: before.version,
                  startedAt: before.startedAt,
                  reportedAt: before.reportedAt,
                  memoryPercent: ProcessHealthUtil.getMemoryPercent(before),
                }
              : null;

          await ProcessRegistry.pushRecord(client, {
            ...identity,
            at: new Date().toISOString(),
            event: "started",
            error: null,
            previous: previous,
          });
        })(),
        COMMAND_TIMEOUT_MS,
      );
    } catch (err) {
      logger.debug("ProcessRegistry: could not record this process's start");
      logger.debug(err);
    }
  }

  private static async pushRecord(
    client: ProcessRegistryClient,
    record: ProcessBootRecord,
  ): Promise<void> {
    await client.lpush(PROCESS_BOOTS_KEY, JSON.stringify(record));
    await client.ltrim(PROCESS_BOOTS_KEY, 0, BOOTS_KEPT_AT_MOST - 1);
    await client.expire(PROCESS_BOOTS_KEY, BOOTS_KEY_TTL_SECONDS);
  }

  // The client to use: the one handed in, or this process's Valkey connection.
  private static getClient(): ProcessRegistryClient | null {
    if (ProcessRegistry.client) {
      return ProcessRegistry.client;
    }

    if (!Redis.isConnected()) {
      return null;
    }

    return Redis.getClient() as unknown as ProcessRegistryClient | null;
  }

  // A connection of its own, for a boot that failed before it connected: one try, briefly.
  private static createOwnClient(): RedisClient {
    const options: RedisOptions = {
      ...Redis.getRedisOptions(),
      lazyConnect: true,
      connectTimeout: FATAL_END_TIMEOUT_MS,
      maxRetriesPerRequest: 0,
      enableOfflineQueue: false,
      retryStrategy: (): null => {
        return null;
      },
      sentinelRetryStrategy: (): null => {
        return null;
      },
    };
    const client: RedisClient = new RedisClient(options);

    client.on("error", (): void => {
      // The record is not written: never an unhandled error event.
    });

    return client;
  }

  // What this report adds: the heap's use, and the longest stall since the last.
  private static takeSample(nowMs: number): void {
    const since: number = ProcessRegistry.lastSampleAtMs || nowMs;
    let longestStallMs: number = 0;

    for (const stall of EventLoopStalls.getStalls()) {
      if (stall.endMs > since && stall.endMs <= nowMs) {
        longestStallMs = Math.max(
          longestStallMs,
          ProcessRegistry.stallLength(stall),
        );
      }
    }

    const heapLimitBytes: number | null = ProcessRegistry.getHeapLimitBytes();
    const heapUsedBytes: number = process.memoryUsage().heapUsed;

    ProcessRegistry.samples = [
      ...ProcessRegistry.samples,
      {
        heapPercent: heapLimitBytes
          ? Math.round((heapUsedBytes / heapLimitBytes) * 1000) / 10
          : null,
        longestStallMs: Math.round(longestStallMs),
      },
    ].slice(-PROCESS_SAMPLES_KEPT);
    ProcessRegistry.lastSampleAtMs = nowMs;
    ProcessRegistry.lastGcPauseMs =
      Math.round(ProcessRegistry.longestGcPauseMs * 10) / 10;
    ProcessRegistry.longestGcPauseMs = 0;
  }

  private static stallLength(stall: EventLoopStall): number {
    return Math.max(0, stall.endMs - stall.startMs);
  }

  private static getHeapLimitBytes(): number | null {
    try {
      return v8.getHeapStatistics().heap_size_limit || null;
    } catch {
      return null;
    }
  }

  // The container's memory limit, read once: it does not change while the process runs.
  private static getMemoryLimitBytes(): number | null {
    if (ProcessRegistry.memoryLimitBytes === undefined) {
      try {
        ProcessRegistry.memoryLimitBytes =
          MemoryUtil.getContainerMemoryLimitInBytes();
      } catch {
        ProcessRegistry.memoryLimitBytes = null;
      }
    }

    return ProcessRegistry.memoryLimitBytes;
  }

  // The longest garbage collection pause between reports; best effort.
  private static startGcObserver(): void {
    if (
      ProcessRegistry.gcObserver ||
      typeof PerformanceObserver !== "function"
    ) {
      return;
    }

    try {
      const observer: PerformanceObserver = new PerformanceObserver(
        (list: PerformanceObserverEntryList): void => {
          for (const entry of list.getEntries() as Array<PerformanceEntry>) {
            ProcessRegistry.longestGcPauseMs = Math.max(
              ProcessRegistry.longestGcPauseMs,
              entry.duration,
            );
          }
        },
      );

      observer.observe({ entryTypes: ["gc"] });
      ProcessRegistry.gcObserver = observer;
    } catch {
      // No garbage collection entries here: the pause is left out.
    }
  }
}
