import Redis, { ClientType } from "../../Infrastructure/Redis";
import JobDataRedis from "../../Infrastructure/JobDataRedis";
import Queue, { QueueName } from "../../Infrastructure/Queue";
import logger from "../Logger";
import { parseRedisInfo } from "../InstanceHealth/RedisHealth";
import TelemetryIngestRefusalsFleet, {
  TelemetryIngestRefusalsWrite,
} from "./TelemetryIngestRefusalsFleet";
import Dictionary from "../../../Types/Dictionary";
import { isTelemetryIngestRefusalSignal } from "../../../Types/Telemetry/TelemetryIngestRefusals";
import ObjectID from "../../../Types/ObjectID";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import TooManyRequestsException from "../../../Types/Exception/TooManyRequestsException";
import { VALKEY_MEMORY_FIX_PERCENT } from "../../../Types/InstanceHealth/HealthThresholds";
import {
  getTelemetryIngestionBudgetSignalSlug,
  getTelemetryIngestionBudgetSignalWords,
  TelemetryIngestionBudgetRefusal,
  TelemetryIngestionBudgetRefusalKind,
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetSignal,
  TelemetryIngestionQueueRefusalKind,
} from "../../../Types/Telemetry/TelemetryIngestionBudget";

/*
 * SHEDDING ONE PROJECT'S FLOOD, NOT EVERYONE'S TELEMETRY (2026-11-27, #11744).
 *
 * Everything sent to OneUptime waits on its telemetry queue in Valkey until a
 * worker stores it: bulk telemetry on QueueName.Telemetry (logs, traces,
 * metrics, profiles, syslog, fluent, security events, product analytics,
 * Kubernetes cost) and session replay chunks on QueueName.SessionReplay.
 * Monitoring work lives on its own isolated queues (QueueName.MonitorIngest
 * and QueueName.TelemetryMonitorEvaluation) and is never refused here.
 *
 * So the ingest refuses, with an answer the sender retries, telemetry that
 * the queue cannot take without harm:
 *
 *   - One project and signal far ahead of the workers. Once about
 *     `projectQueueLimit` (10,000) of a project's batches of one signal wait
 *     in the queue, its next batches of that signal are refused - 429 with a
 *     Retry-After over HTTP, RESOURCE_EXHAUSTED with a RetryInfo over gRPC -
 *     and its exporters send them again later, while every other project,
 *     and the project's other signals, carry on. A healthy queue holds
 *     almost nothing of any project, so only a flood, or ingest stopped for
 *     long, gets there; the project is taken again once it is back under
 *     four fifths of the limit.
 *   - Everyone, as a last resort. Once Valkey uses more than
 *     `valkeyMemoryLimitPercent` (85%) of its maxmemory, every project's
 *     bulk telemetry is refused the same way, so the rest of Valkey is kept
 *     for what must not stop: the probes' check results, incoming requests,
 *     the Worker and Workflow queues, the caches. Monitoring work is never
 *     refused here, and without a maxmemory there is no share to measure.
 *     With a separate queue Valkey (Redis.isQueueValkeySeparate) it is that
 *     one's memory: it holds the queues and the bodies their jobs read
 *     (JobDataRedis), while the cache Valkey holds neither.
 *
 * How it knows. Every queued telemetry job id starts with its type and its
 * project: "metrics-<projectId>-...", "session-replay-<projectId>-...",
 * "product-analytics-events-<projectId>-...", "kubernetes-cost-<projectId>-...".
 * A process that takes telemetry counts QueueName.Telemetry's wait list
 * (LLEN, plus legacy prioritized ZCARD during rolling upgrades) and
 * QueueName.SessionReplay's wait list (LLEN) every REFRESH_INTERVAL_MS, and
 * when a queue holds enough jobs to reach a project's limit, reads a bounded
 * sample of its ids (LRANGE head+tail for wait lists, ZRANDMEMBER for any
 * legacy prioritized set): a project's share of the sample, times the size
 * of the queue, is about how many of its batches wait. With INFO memory, that
 * is at most a handful of O(1) commands per process every ten seconds, never
 * one per request: a request is decided in memory, from the last read.
 *
 * It fails open. While Valkey cannot be read, nothing is refused here - a
 * Valkey that is down refuses the enqueue on its own - and a read older
 * than STALE_AFTER_MS is not used.
 */

export interface TelemetryIngestSheddingSettings {
  // A project's batches of one signal waiting, at which it is refused. 0: never.
  projectQueueLimit: number;
  // Valkey's memory use, in percent of maxmemory, at which all bulk telemetry is refused. 0: never.
  valkeyMemoryLimitPercent: number;
  // Job ids read per sample.
  sampleSize: number;
  // How often a process reads the queue again.
  refreshIntervalMs: number;
  // What a refused sender is told to wait.
  retryAfterSeconds: number;
}

export const DEFAULT_PROJECT_QUEUE_LIMIT: number = 10_000;
/*
 * Where OneUptime Health calls Valkey's memory something to fix, on its
 * card, its Capacity email and its alerts (HealthThresholds, #12768).
 */
export const DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT: number =
  VALKEY_MEMORY_FIX_PERCENT;

const DEFAULT_SAMPLE_SIZE: number = 1000;
const DEFAULT_REFRESH_INTERVAL_MS: number = 10_000;
const DEFAULT_RETRY_AFTER_SECONDS: number = 30;

/*
 * A project refused once stays refused until it is back under this share of
 * the limit, so a sample's noise around the limit does not take it and
 * refuse it by turns.
 */
export const RELEASE_SHARE_OF_LIMIT: number = 0.8;

/*
 * A project is refused only on this many of its ids in the sample. With a
 * very deep queue one id stands for many batches, and a single chance hit
 * would otherwise refuse a project that has few.
 */
export const MIN_SAMPLE_HITS: number = 5;

// A read this old is not used: nothing is refused on it.
export const STALE_AFTER_MS: number = 60_000;

const readWholeNumber: (
  envKey: string,
  defaultValue: number,
  max?: number,
) => number = (envKey: string, defaultValue: number, max?: number): number => {
  const raw: string | undefined = process.env[envKey];

  if (raw === undefined || raw.trim() === "") {
    return defaultValue;
  }

  const parsed: number = Number(raw.trim());

  if (
    !Number.isInteger(parsed) ||
    parsed < 0 ||
    (max !== undefined && parsed > max)
  ) {
    logger.warn(
      `TelemetryIngestShedding: ${envKey}=${raw} is not a whole number${
        max !== undefined ? ` from 0 to ${max}` : ""
      }; using ${defaultValue}.`,
    );
    return defaultValue;
  }

  return parsed;
};

export function readTelemetryIngestSheddingSettingsFromEnv(): TelemetryIngestSheddingSettings {
  return {
    projectQueueLimit: readWholeNumber(
      "TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT",
      DEFAULT_PROJECT_QUEUE_LIMIT,
    ),
    valkeyMemoryLimitPercent: readWholeNumber(
      "TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT",
      DEFAULT_VALKEY_MEMORY_LIMIT_PERCENT,
      100,
    ),
    sampleSize: DEFAULT_SAMPLE_SIZE,
    refreshIntervalMs: DEFAULT_REFRESH_INTERVAL_MS,
    retryAfterSeconds: DEFAULT_RETRY_AFTER_SECONDS,
  };
}

export type TelemetryIngestSheddingSignal =
  | TelemetryIngestionBudgetSignal
  | ProductType.SessionReplay
  | "product-analytics-events"
  | "kubernetes-cost";

const EXTRA_SIGNAL_SLUGS: Dictionary<string> = {
  [ProductType.SessionReplay]: "session-replay",
  "product-analytics-events": "product-analytics-events",
  "kubernetes-cost": "kubernetes-cost",
};

const EXTRA_SIGNAL_WORDS: Dictionary<string> = {
  [ProductType.SessionReplay]: "session replay",
  "product-analytics-events": "product analytics events",
  "kubernetes-cost": "Kubernetes cost reports",
};

export const getTelemetryIngestSheddingSignalSlug: (
  signal: TelemetryIngestSheddingSignal,
) => string = (signal: TelemetryIngestSheddingSignal): string => {
  if (Object.prototype.hasOwnProperty.call(EXTRA_SIGNAL_SLUGS, signal)) {
    return EXTRA_SIGNAL_SLUGS[signal]!;
  }

  return getTelemetryIngestionBudgetSignalSlug(
    signal as TelemetryIngestionBudgetSignal,
  );
};

export const getTelemetryIngestSheddingSignalWords: (
  signal: TelemetryIngestSheddingSignal,
) => string = (signal: TelemetryIngestSheddingSignal): string => {
  if (Object.prototype.hasOwnProperty.call(EXTRA_SIGNAL_WORDS, signal)) {
    return EXTRA_SIGNAL_WORDS[signal]!;
  }

  return getTelemetryIngestionBudgetSignalWords(
    signal as TelemetryIngestionBudgetSignal,
  );
};

/*
 * The signal of each bulk telemetry job type, by the prefix the job id starts
 * with (TelemetryQueueService's job ids and TelemetryType values; the App's
 * TelemetryIngestShedding parity test holds the two together). Covers all
 * bulk signals including SessionReplay, ProductAnalyticsEvents, and
 * KubernetesCostIngest (#11744). A staged batch's job (#12279) is named for
 * the type it was handed in as ("fluentlogs-..."), so a release that knows
 * no staged type counts it all the same; the staged types are here for the
 * parity test, and for any id that ever carries one.
 */
const SIGNAL_BY_JOB_TYPE: Dictionary<TelemetryIngestSheddingSignal> = {
  logs: ProductType.Logs,
  syslog: ProductType.Logs,
  fluentlogs: ProductType.Logs,
  "syslog-staged": ProductType.Logs,
  "fluentlogs-staged": ProductType.Logs,
  traces: ProductType.Traces,
  metrics: ProductType.Metrics,
  profiles: ProductType.Profiles,
  "security-events": ProductType.SecurityEvents,
  "security-events-staged": ProductType.SecurityEvents,
  "session-replay": ProductType.SessionReplay,
  "product-analytics-events": "product-analytics-events",
  "kubernetes-cost": "kubernetes-cost",
  "kubernetes-cost-ingest": "kubernetes-cost",
  "kubernetes-cost-ingest-staged": "kubernetes-cost",
};

export function getTelemetryIngestSheddingSignalForJobType(
  jobType: string,
): TelemetryIngestSheddingSignal | null {
  return Object.prototype.hasOwnProperty.call(SIGNAL_BY_JOB_TYPE, jobType)
    ? SIGNAL_BY_JOB_TYPE[jobType]!
    : null;
}

// "<type>-<projectId>-<the rest>", the type in lower case with dashes.
const QUEUED_JOB_ID_PATTERN: RegExp =
  /^([a-z]+(?:-[a-z]+)*?)-([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12})-/;

export interface QueuedTelemetryJob {
  projectId: string;
  signal: TelemetryIngestSheddingSignal;
}

// The project and signal of a queued job, or null for a job without both.
export function parseQueuedTelemetryJobId(
  jobId: string,
): QueuedTelemetryJob | null {
  const match: RegExpExecArray | null = QUEUED_JOB_ID_PATTERN.exec(jobId);

  if (!match) {
    return null;
  }

  const signal: TelemetryIngestSheddingSignal | null =
    getTelemetryIngestSheddingSignalForJobType(match[1]!);

  if (!signal) {
    return null;
  }

  return { projectId: match[2]!.toLowerCase(), signal: signal };
}

export const getTelemetryIngestSheddingKey: (
  projectId: string,
  signal: TelemetryIngestSheddingSignal,
) => string = (
  projectId: string,
  signal: TelemetryIngestSheddingSignal,
): string => {
  return `${projectId.toLowerCase()}:${getTelemetryIngestSheddingSignalSlug(signal)}`;
};

export interface QueuedBatchesEstimate extends QueuedTelemetryJob {
  sampleHits: number;
  estimatedQueuedBatches: number;
}

/*
 * About how many batches of each project and signal wait, from a random
 * sample of the set's ids and the set's size. A sample as large as the set
 * (ZRANDMEMBER returns the whole set then) counts exactly.
 */
export function estimateQueuedBatches(data: {
  sampledJobIds: Array<string>;
  queuedBatches: number;
}): Array<QueuedBatchesEstimate> {
  const sampleSize: number = data.sampledJobIds.length;

  if (sampleSize === 0 || data.queuedBatches <= 0) {
    return [];
  }

  const hits: Map<string, { job: QueuedTelemetryJob; hits: number }> =
    new Map();

  for (const jobId of data.sampledJobIds) {
    const job: QueuedTelemetryJob | null = parseQueuedTelemetryJobId(jobId);

    if (!job) {
      continue;
    }

    const key: string = getTelemetryIngestSheddingKey(
      job.projectId,
      job.signal,
    );
    const entry: { job: QueuedTelemetryJob; hits: number } | undefined =
      hits.get(key);

    if (entry) {
      entry.hits++;
    } else {
      hits.set(key, { job: job, hits: 1 });
    }
  }

  const scale: number = Math.max(1, data.queuedBatches / sampleSize);

  return Array.from(hits.values()).map(
    (entry: {
      job: QueuedTelemetryJob;
      hits: number;
    }): QueuedBatchesEstimate => {
      return {
        projectId: entry.job.projectId,
        signal: entry.job.signal,
        sampleHits: entry.hits,
        estimatedQueuedBatches: Math.round(entry.hits * scale),
      };
    },
  );
}

/*
 * The projects and signals to refuse, keyed as getTelemetryIngestSheddingKey
 * keys them, each with its estimate: over the limit, or still over four
 * fifths of it when it was refused already - on at least MIN_SAMPLE_HITS
 * ids of the sample either way.
 */
export function decideRefusedProjects(data: {
  estimates: Array<QueuedBatchesEstimate>;
  limit: number;
  // Who the last read refused, by key; only whether a key is in it counts.
  refusedBefore: ReadonlyMap<string, unknown>;
}): Map<string, QueuedBatchesEstimate> {
  const refused: Map<string, QueuedBatchesEstimate> = new Map();

  if (data.limit <= 0) {
    return refused;
  }

  for (const estimate of data.estimates) {
    if (estimate.sampleHits < MIN_SAMPLE_HITS) {
      continue;
    }

    const key: string = getTelemetryIngestSheddingKey(
      estimate.projectId,
      estimate.signal,
    );
    const threshold: number = data.refusedBefore.has(key)
      ? data.limit * RELEASE_SHARE_OF_LIMIT
      : data.limit;

    if (estimate.estimatedQueuedBatches >= threshold) {
      refused.set(key, estimate);
    }
  }

  return refused;
}

// Whether Valkey uses at least `limitPercent` of its maxmemory.
export function isValkeyOverMemoryLimit(data: {
  info: Dictionary<string>;
  limitPercent: number;
}): boolean {
  const maxMemory: number = Number(data.info["maxmemory"]);
  const usedMemory: number = Number(data.info["used_memory"]);

  if (
    data.limitPercent <= 0 ||
    !Number.isFinite(maxMemory) ||
    maxMemory <= 0 ||
    !Number.isFinite(usedMemory)
  ) {
    return false;
  }

  return usedMemory >= (maxMemory * data.limitPercent) / 100;
}

/*
 * Thrown by the enqueue for a batch refused here: a TooManyRequests, so a
 * route that lets it through answers 429. The ingest routes that catch it
 * answer as they answer a request refused before its body is read - 429
 * with a Retry-After, or their protocol's own retryable answer, as Splunk
 * HEC's "Server is busy" - and log nothing of it (#12291): the flood is
 * logged once, where it is decided.
 */
export class TelemetryIngestShedError extends TooManyRequestsException {
  public readonly refusal: TelemetryIngestionBudgetRefusal;

  public constructor(refusal: TelemetryIngestionBudgetRefusal) {
    super(refusal.message);
    this.refusal = refusal;
  }
}

interface SheddingState {
  refusedProjects: Map<string, QueuedBatchesEstimate>;
  isValkeyOverMemoryLimit: boolean;
  // When Valkey was last read, or null before the first read.
  readAtMs: number | null;
}

const formatCount: (count: number) => string = (count: number): string => {
  return Math.round(count).toLocaleString("en-US");
};

/*
 * Sample up to `sampleSize` job ids from a BullMQ wait list (Redis LIST) in
 * O(sampleSize) time: all entries when the list fits within the sample, or
 * half from the head (newest arrivals) and half from the tail (oldest waiting)
 * when larger, so a huge backlog is never scanned end-to-end.
 */
async function sampleWaitListJobIds(data: {
  client: ClientType;
  key: string;
  queuedBatches: number;
  sampleSize: number;
}): Promise<Array<string>> {
  if (
    data.queuedBatches <= 0 ||
    data.sampleSize <= 0 ||
    typeof data.client.lrange !== "function"
  ) {
    return [];
  }

  if (data.queuedBatches <= data.sampleSize) {
    return (await data.client.lrange(data.key, 0, -1)) || [];
  }

  const headCount: number = Math.floor(data.sampleSize / 2);
  const tailCount: number = data.sampleSize - headCount;

  const [head, tail]: [Array<string>, Array<string>] = await Promise.all([
    headCount > 0 ? data.client.lrange(data.key, 0, headCount - 1) : [],
    tailCount > 0 ? data.client.lrange(data.key, -tailCount, -1) : [],
  ]);

  return [...(head || []), ...(tail || [])];
}

// Merge per-(project, signal) estimates collected across multiple queue sources.
function mergeQueuedBatchEstimates(
  lists: Array<Array<QueuedBatchesEstimate>>,
): Array<QueuedBatchesEstimate> {
  const merged: Map<string, QueuedBatchesEstimate> = new Map();

  for (const list of lists) {
    for (const estimate of list) {
      const key: string = getTelemetryIngestSheddingKey(
        estimate.projectId,
        estimate.signal,
      );
      const existing: QueuedBatchesEstimate | undefined = merged.get(key);

      if (existing) {
        existing.sampleHits += estimate.sampleHits;
        existing.estimatedQueuedBatches += estimate.estimatedQueuedBatches;
      } else {
        merged.set(key, { ...estimate });
      }
    }
  }

  return Array.from(merged.values());
}

const readMemoryBytes: (value: string | undefined) => number | null = (
  value: string | undefined,
): number | null => {
  const bytes: number = Number(value);

  return value !== undefined && Number.isFinite(bytes) && bytes >= 0
    ? bytes
    : null;
};

/*
 * What a read decided, as the process writes it for OneUptime Health
 * (TelemetryIngestRefusalsFleet, #12764): the projects and signals it
 * refuses, whether it refuses everyone's, and the memory of the Valkey it
 * read.
 */
export function getTelemetryIngestRefusalsWrite(data: {
  state: {
    refusedProjects: ReadonlyMap<string, QueuedBatchesEstimate>;
    isValkeyOverMemoryLimit: boolean;
    readAtMs: number | null;
  };
  settings: TelemetryIngestSheddingSettings;
  memory: Dictionary<string>;
  isQueueValkeySeparate: boolean;
}): TelemetryIngestRefusalsWrite {
  const projects: TelemetryIngestRefusalsWrite["projects"] = [];

  for (const estimate of data.state.refusedProjects.values()) {
    const signal: string = getTelemetryIngestSheddingSignalSlug(
      estimate.signal,
    );

    if (isTelemetryIngestRefusalSignal(signal)) {
      projects.push({
        projectId: estimate.projectId,
        signal: signal,
        estimatedQueuedBatches: estimate.estimatedQueuedBatches,
      });
    }
  }

  const maxMemoryInBytes: number | null = readMemoryBytes(
    data.memory["maxmemory"],
  );

  return {
    readAt: data.state.readAtMs ?? Date.now(),
    projectQueueLimit: data.settings.projectQueueLimit,
    valkeyMemoryLimitPercent: data.settings.valkeyMemoryLimitPercent,
    isRefusingAll: data.state.isValkeyOverMemoryLimit,
    usedMemoryInBytes: readMemoryBytes(data.memory["used_memory"]),
    // 0 is no maxmemory: no share of it to measure.
    maxMemoryInBytes:
      maxMemoryInBytes !== null && maxMemoryInBytes > 0
        ? maxMemoryInBytes
        : null,
    isQueueValkeySeparate: data.isQueueValkeySeparate,
    projects: projects,
  };
}

export default class TelemetryIngestShedding {
  private static settings: TelemetryIngestSheddingSettings =
    readTelemetryIngestSheddingSettingsFromEnv();

  private static state: SheddingState = {
    refusedProjects: new Map(),
    isValkeyOverMemoryLimit: false,
    readAtMs: null,
  };

  private static refreshing: Promise<void> | null = null;
  private static lastRefreshStartedAtMs: number = 0;

  /*
   * Why this project's batch of this signal is refused, or null to take
   * it. In memory: it reads Valkey again in the background when the last
   * read is due for it, and decides this request from the last read.
   */
  public static getRefusal(data: {
    projectId: ObjectID | string;
    signal: TelemetryIngestSheddingSignal;
    nowMs?: number | undefined;
  }): TelemetryIngestionBudgetRefusal | null {
    const nowMs: number = data.nowMs ?? Date.now();

    this.refreshIfDue(nowMs);

    const state: SheddingState = this.state;

    if (state.readAtMs === null || nowMs - state.readAtMs > STALE_AFTER_MS) {
      return null;
    }

    const words: string = getTelemetryIngestSheddingSignalWords(data.signal);
    const retryAfterSeconds: number = this.settings.retryAfterSeconds;

    if (state.isValkeyOverMemoryLimit) {
      return this.toRefusal({
        kind: TelemetryIngestionBudgetRefusalKind.QueueFull,
        signal: data.signal,
        nowMs: nowMs,
        message: `OneUptime's telemetry queue is nearly full, so it is not taking ${words} for now. Retry in ${retryAfterSeconds} seconds.`,
      });
    }

    const refused: QueuedBatchesEstimate | undefined =
      state.refusedProjects.get(
        getTelemetryIngestSheddingKey(data.projectId.toString(), data.signal),
      );

    if (!refused) {
      return null;
    }

    return this.toRefusal({
      kind: TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
      signal: data.signal,
      nowMs: nowMs,
      message: `OneUptime has not yet stored the ${words} this project already sent: about ${formatCount(
        refused.estimatedQueuedBatches,
      )} batches are waiting, and a project may have ${formatCount(
        this.settings.projectQueueLimit,
      )} waiting. Retry in ${retryAfterSeconds} seconds.`,
    });
  }

  /*
   * Read Valkey and decide again: what getRefusal starts in the background.
   * Never throws; a failed read keeps the last one until it goes stale.
   */
  public static async refresh(nowMs?: number | undefined): Promise<void> {
    const readAtMs: number = nowMs ?? Date.now();
    const settings: TelemetryIngestSheddingSettings = this.settings;

    try {
      const bullMqClient: ClientType | null =
        typeof Redis.getBullMqClient === "function"
          ? Redis.getBullMqClient()
          : null;
      const isBullMqClientReady: boolean = Boolean(
        bullMqClient &&
          (typeof bullMqClient.status !== "string" ||
            bullMqClient.status === "ready"),
      );
      const isSeparateQueueValkey: boolean =
        JobDataRedis.isQueueValkeySeparate();

      let client: ClientType | null = null;

      if (isSeparateQueueValkey) {
        /*
         * The queue Valkey holds the telemetry queue and its batches' bodies
         * (JobDataRedis), so its memory is the one that fills. Read through
         * the job-data client, which has a command timeout, or else BullMQ's.
         * Never the cache Valkey's: it fills with neither.
         */
        client =
          JobDataRedis.getConnectedClient() ||
          (isBullMqClientReady ? bullMqClient : null);
      } else if (isBullMqClientReady) {
        client = bullMqClient;
      } else if (Redis.isConnected()) {
        client = Redis.getClient();
      }

      if (!client) {
        return;
      }

      const telemetryQueue: ReturnType<typeof Queue.getQueue> = Queue.getQueue(
        QueueName.Telemetry,
      );
      const sessionReplayQueue: ReturnType<typeof Queue.getQueue> =
        Queue.getQueue(QueueName.SessionReplay);

      const telemetryWaitKey: string = telemetryQueue.toKey("wait");
      const telemetryPrioritizedKey: string =
        telemetryQueue.toKey("prioritized");
      const sessionReplayWaitKey: string = sessionReplayQueue.toKey("wait");

      const readListLength: (key: string) => Promise<number> = async (
        key: string,
      ): Promise<number> => {
        if (typeof client.llen !== "function") {
          return 0;
        }

        return (await client.llen(key)) || 0;
      };

      const readZsetLength: (key: string) => Promise<number> = async (
        key: string,
      ): Promise<number> => {
        if (typeof client.zcard !== "function") {
          return 0;
        }

        return (await client.zcard(key)) || 0;
      };

      const [
        memoryInfo,
        telemetryWaitCount,
        telemetryPrioritizedCount,
        sessionReplayWaitCount,
      ]: [string, number, number, number] = await Promise.all([
        settings.valkeyMemoryLimitPercent > 0
          ? client.info("memory")
          : Promise.resolve(""),
        settings.projectQueueLimit > 0
          ? readListLength(telemetryWaitKey)
          : Promise.resolve(0),
        settings.projectQueueLimit > 0
          ? readZsetLength(telemetryPrioritizedKey)
          : Promise.resolve(0),
        settings.projectQueueLimit > 0
          ? readListLength(sessionReplayWaitKey)
          : Promise.resolve(0),
      ]);

      const sampleThreshold: number =
        settings.projectQueueLimit * RELEASE_SHARE_OF_LIMIT;
      const estimateGroups: Array<Array<QueuedBatchesEstimate>> = [];

      if (settings.projectQueueLimit > 0) {
        const sampleTasks: Array<Promise<Array<QueuedBatchesEstimate>>> = [];

        /*
         * Bulk telemetry now lives in QueueName.Telemetry's wait list (no
         * priority ZSET overhead), while older pods during a rolling deploy
         * still enqueue into the prioritized ZSET. Sample either (or both)
         * whenever their combined depth reaches the release threshold.
         */
        if (telemetryWaitCount + telemetryPrioritizedCount >= sampleThreshold) {
          if (telemetryWaitCount > 0) {
            sampleTasks.push(
              sampleWaitListJobIds({
                client: client,
                key: telemetryWaitKey,
                queuedBatches: telemetryWaitCount,
                sampleSize: settings.sampleSize,
              }).then((sampledJobIds: Array<string>) => {
                return estimateQueuedBatches({
                  sampledJobIds: sampledJobIds,
                  queuedBatches: telemetryWaitCount,
                });
              }),
            );
          }

          if (telemetryPrioritizedCount > 0) {
            sampleTasks.push(
              client
                .zrandmember(telemetryPrioritizedKey, settings.sampleSize)
                .then((sampledJobIds: Array<string>) => {
                  return estimateQueuedBatches({
                    sampledJobIds: sampledJobIds || [],
                    queuedBatches: telemetryPrioritizedCount,
                  });
                }),
            );
          }
        }

        // Session replay has its own isolated queue (QueueName.SessionReplay).
        if (sessionReplayWaitCount >= sampleThreshold) {
          sampleTasks.push(
            sampleWaitListJobIds({
              client: client,
              key: sessionReplayWaitKey,
              queuedBatches: sessionReplayWaitCount,
              sampleSize: settings.sampleSize,
            }).then((sampledJobIds: Array<string>) => {
              return estimateQueuedBatches({
                sampledJobIds: sampledJobIds,
                queuedBatches: sessionReplayWaitCount,
              });
            }),
          );
        }

        if (sampleTasks.length > 0) {
          estimateGroups.push(...(await Promise.all(sampleTasks)));
        }
      }

      const estimates: Array<QueuedBatchesEstimate> =
        mergeQueuedBatchEstimates(estimateGroups);
      const memory: Dictionary<string> = parseRedisInfo(memoryInfo);

      const next: SheddingState = {
        refusedProjects: decideRefusedProjects({
          estimates: estimates,
          limit: settings.projectQueueLimit,
          refusedBefore: this.state.refusedProjects,
        }),
        isValkeyOverMemoryLimit: isValkeyOverMemoryLimit({
          info: memory,
          limitPercent: settings.valkeyMemoryLimitPercent,
        }),
        readAtMs: readAtMs,
      };

      this.logChanges(this.state, next);
      this.state = next;

      // What OneUptime Health reads of it (#12764). Never throws.
      await TelemetryIngestRefusalsFleet.publish(
        getTelemetryIngestRefusalsWrite({
          state: next,
          settings: settings,
          memory: memory,
          isQueueValkeySeparate: isSeparateQueueValkey,
        }),
      );
    } catch (err) {
      logger.warn(
        "TelemetryIngestShedding: could not read the telemetry queue; deciding on the last read until it is a minute old",
      );
      logger.warn(err);
    }
  }

  // For tests: the settings to decide with, and nothing read yet.
  public static reset(
    settings?: Partial<TelemetryIngestSheddingSettings> | undefined,
  ): void {
    this.settings = {
      ...readTelemetryIngestSheddingSettingsFromEnv(),
      ...(settings || {}),
    };
    this.state = {
      refusedProjects: new Map(),
      isValkeyOverMemoryLimit: false,
      readAtMs: null,
    };
    this.refreshing = null;
    this.lastRefreshStartedAtMs = 0;
  }

  // For tests: the refresh getRefusal started, if one is running.
  public static getRunningRefresh(): Promise<void> | null {
    return this.refreshing;
  }

  private static refreshIfDue(nowMs: number): void {
    const settings: TelemetryIngestSheddingSettings = this.settings;

    if (
      this.refreshing ||
      (settings.projectQueueLimit <= 0 &&
        settings.valkeyMemoryLimitPercent <= 0) ||
      nowMs - this.lastRefreshStartedAtMs < settings.refreshIntervalMs
    ) {
      return;
    }

    this.lastRefreshStartedAtMs = nowMs;
    this.refreshing = this.refresh(nowMs).finally((): void => {
      this.refreshing = null;
    });
  }

  private static toRefusal(data: {
    kind: TelemetryIngestionQueueRefusalKind;
    signal: TelemetryIngestSheddingSignal;
    nowMs: number;
    message: string;
  }): TelemetryIngestionBudgetRefusal {
    const retryAfterSeconds: number = this.settings.retryAfterSeconds;

    return {
      kind: data.kind,
      scope: TelemetryIngestionBudgetScope.Project,
      signal: data.signal as TelemetryIngestionBudgetSignal,
      message: data.message,
      retryAfterSeconds: retryAfterSeconds,
      resetsAt: new Date(data.nowMs + retryAfterSeconds * 1000),
    };
  }

  /*
   * One line when a project starts and stops being refused, and when the
   * queue starts and stops being too full for anyone: an operator needs to
   * know which project floods, and a line per refused request would be a
   * flood of its own. At error level, the line an operator is paged on
   * (Logger.warn is silent at LOG_LEVEL=ERROR); each process that takes
   * telemetry writes its own.
   */
  private static logChanges(
    previous: SheddingState,
    next: SheddingState,
  ): void {
    const settings: TelemetryIngestSheddingSettings = this.settings;

    for (const [key, estimate] of next.refusedProjects) {
      if (!previous.refusedProjects.has(key)) {
        logger.error(
          `TelemetryIngestShedding: refusing ${getTelemetryIngestSheddingSignalWords(
            estimate.signal,
          )} of project ${estimate.projectId}: about ${formatCount(
            estimate.estimatedQueuedBatches,
          )} of its batches wait in the telemetry queue, over the limit of ${formatCount(
            settings.projectQueueLimit,
          )} (TELEMETRY_INGEST_PROJECT_QUEUE_LIMIT). Its senders are told to retry; every other project is taken as before.`,
        );
      }
    }

    for (const [key, estimate] of previous.refusedProjects) {
      if (!next.refusedProjects.has(key)) {
        logger.info(
          `TelemetryIngestShedding: taking ${getTelemetryIngestSheddingSignalWords(
            estimate.signal,
          )} of project ${estimate.projectId} again: the workers caught up with it.`,
        );
      }
    }

    if (next.isValkeyOverMemoryLimit && !previous.isValkeyOverMemoryLimit) {
      logger.error(
        `TelemetryIngestShedding: Valkey uses more than ${settings.valkeyMemoryLimitPercent}% of its maxmemory (TELEMETRY_INGEST_VALKEY_MEMORY_LIMIT_PERCENT), so every project's logs, traces, metrics, profiles and security events are refused for now and their senders told to retry. Monitoring work, the Worker and Workflow queues and the caches keep the rest.`,
      );
    }

    if (!next.isValkeyOverMemoryLimit && previous.isValkeyOverMemoryLimit) {
      logger.info(
        "TelemetryIngestShedding: Valkey is back under its memory limit for telemetry; taking every project's telemetry again.",
      );
    }
  }
}
