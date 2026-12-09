import Redis, { ClientType } from "./Redis";
import Queue, { QueueName } from "./Queue";
import logger from "../Utils/Logger";
import GracefulShutdown, { ShutdownPriority } from "../Utils/GracefulShutdown";
import ObjectID from "../../Types/ObjectID";
import { Queue as BullQueue, Job, JobsOptions, JobType } from "bullmq";
import { Redis as RedisClient } from "ioredis";

/*
 * HANDING THE QUEUES OVER WHEN THE QUEUE VALKEY IS SPLIT OFF.
 *
 * An install can keep its BullMQ queues on a Valkey of their own
 * (VALKEY_QUEUE_HOST / _SENTINELS / _DB, Redis.isQueueValkeySeparate), so
 * queued work survives a restart of the cache Valkey. Its workers then read
 * only the queue Valkey. Turning the split on for an install that already
 * runs would strand every job still waiting in the cache Valkey's queues -
 * and while the rolling update goes on, the old pods, on the old settings,
 * keep queueing there. This hands that work over, a pass at a time, once no
 * worker of the old settings takes jobs from the cache Valkey any more:
 *
 *   0. While one does - an old pod, still running the rollout's other half -
 *      nothing is handed over, not even the data the jobs read: its worker
 *      reads its jobs' data on the cache Valkey, so a key moved under it, or
 *      a job of its moved away, would be a batch dropped. The old pods drain
 *      their own work, and the new pods queue on the queue Valkey, so nothing
 *      is lost by waiting. A worker is told by the connection name BullMQ
 *      gives it (Queue.getWorkers, CLIENT LIST): the hand-over's own queues
 *      and connections have none, and a worker on the queue Valkey - on
 *      another database of the same server - is told by its database. Where
 *      the cache Valkey refuses CLIENT LIST, the hand-over cannot tell, says
 *      so once, and hands over what waits regardless, leaving running jobs
 *      alone.
 *   1. The data the jobs read: every key under a job-bound prefix
 *      (JobDataRedis's stores - telemetry bodies, incoming requests, SNMP
 *      traps, ...) is copied to the queue Valkey (DUMP + PTTL, then RESTORE
 *      without REPLACE) and deleted from the cache Valkey once it is there.
 *      A key the queue Valkey already has (BUSYKEY) holds newer data: it is
 *      left on both. A key the queue Valkey cannot take (an RDB version it
 *      cannot read, no memory left) stays on the cache Valkey, said once;
 *      the body stores still read it there.
 *   2. Then the jobs: each job waiting in a cache Valkey queue - wait,
 *      paused, prioritized and delayed - is removed there FIRST, through
 *      BullMQ, whose removal refuses a job a worker holds the lock of, in the
 *      same script: such a job is an old pod's, running, and is left to it.
 *      Only a job that was removed is added to the queue Valkey's queue
 *      (Queue.getQueue, so its default job options apply), with its name,
 *      its data and its options - its id, attempts, backoff, priority and
 *      deduplication - and, for a delayed one, the delay it had left. A job
 *      the queue Valkey refused goes back where it was, for the next pass.
 *      The jobs a job scheduler or a repeatable job makes are not moved: the
 *      queue Valkey's schedulers make their own. And, once no worker of the
 *      old settings is left, the active jobs whose lock is gone: their worker
 *      died with them, and with no worker left on the cache Valkey nothing
 *      runs BullMQ's stalled-job check there, so they would stay active for
 *      good. One whose lock has not run out yet is moved by a later pass.
 *
 * A pass runs at start and then every QUEUE_HANDOVER_INTERVAL_MS, on every
 * process that runs queue workers, under a short lock on the queue Valkey,
 * so one process at a time does it. It does at most so much (a bound of
 * keys, bytes and jobs a queue), and when it stops at a bound the next pass
 * comes sooner. A pass with nothing to do costs a few commands: how many
 * jobs each cache Valkey queue holds (LLEN / ZCARD), and, where that is
 * only a few, their ids, to tell a scheduler's from work.
 *
 * What it cannot do. Turning the split OFF again is not handed back: a
 * process that is not split knows no queue Valkey to read the jobs from - the
 * address is gone with the setting - so jobs left in the queue Valkey stay
 * there. Drain the queues before turning it off. And where the cache Valkey
 * refuses CLIENT LIST, a pass that runs while an old pod's worker still does
 * may move data that worker's job reads.
 */

export const QUEUE_HANDOVER_INTERVAL_MS: number = 60_000;

// A pass that stopped at a bound runs again this soon, to move a backlog in minutes.
export const QUEUE_HANDOVER_CATCH_UP_DELAY_MS: number = 1_000;

// A pass that found a Valkey not connected (at startup, say) tries again this soon.
export const QUEUE_HANDOVER_NOT_CONNECTED_RETRY_MS: number = 5_000;

export const QUEUE_HANDOVER_LOCK_KEY: string = "queue-handover:lock";

/*
 * Short, and kept while a pass runs (it refreshes it between steps), so a
 * process that dies holding it holds up the next pass by a minute at most.
 */
export const QUEUE_HANDOVER_LOCK_TTL_MS: number = 60_000;
const LOCK_REFRESH_AFTER_MS: number = 15_000;

// A pass starts no new step after this long.
export const QUEUE_HANDOVER_PASS_BUDGET_MS: number = 40_000;

export const MAX_JOBS_PER_QUEUE_PER_PASS: number = 1000;
export const MAX_KEYS_PER_PASS: number = 5000;
export const MAX_KEY_BYTES_PER_PASS: number = 256 * 1024 * 1024;

/*
 * A key the queue Valkey refuses for a reason of its own (an RDB version it
 * cannot read, no memory left) is refused alike for every key: the copy
 * stops for the pass after this many.
 */
export const MAX_RESTORE_FAILURES_PER_PASS: number = 20;

export const QUEUE_HANDOVER_SCAN_COUNT: number = 1000;

// While old pods' workers take jobs from the cache Valkey, a pass says so at most this often.
export const QUEUE_HANDOVER_OLD_WORKERS_LOG_EVERY_MS: number = 5 * 60 * 1000;

/*
 * What BullMQ's getWorkers answers where CLIENT LIST is not a command at all
 * (QueueGetters.baseGetClients): one made-up client by this name.
 */
export const CLIENT_LIST_UNSUPPORTED_NAME: string =
  "GCP does not support client list";

/*
 * A queue state holding at most this many jobs has its ids read in the cheap
 * check, so one that holds only a scheduler's jobs is not taken for work.
 */
const PEEK_IDS_UP_TO: number = 1000;

// BullMQ's default prefix: Queue.ts sets none.
const BULLMQ_PREFIX: string = "bull";

/*
 * BullMQ keeps the jobs of a delayed set by score: the time a job is due,
 * in ms, times 0x1000, plus a counter (getDelayedScore).
 */
const DELAYED_SCORE_MULTIPLIER: number = 0x1000;

/*
 * Where a job waits for a worker - or, "active", where a worker took it. An
 * active job is moved only once no worker of the old settings is left, and
 * only when its lock is gone.
 */
export type QueueHandoverState =
  | "wait"
  | "paused"
  | "prioritized"
  | "delayed"
  | "active";

export const QUEUE_HANDOVER_STATES: ReadonlyArray<QueueHandoverState> = [
  "wait",
  "paused",
  "prioritized",
  "delayed",
  "active",
];

const REFRESH_LOCK_SCRIPT: string =
  "if redis.call('GET', KEYS[1]) == ARGV[1] then " +
  "return redis.call('PEXPIRE', KEYS[1], ARGV[2]) end " +
  "return 0";

const RELEASE_LOCK_SCRIPT: string =
  "if redis.call('GET', KEYS[1]) == ARGV[1] then " +
  "return redis.call('DEL', KEYS[1]) end " +
  "return 0";

/*
 * The options of a job that are its own and carry over. Not its delay
 * (worked out again), its timestamp (BullMQ dates a delay from it), its
 * repeat or parent (such jobs are not moved), or its telemetry.
 */
const CARRIED_JOB_OPTIONS: ReadonlyArray<keyof JobsOptions> = [
  "attempts",
  "backoff",
  "deduplication",
  "removeOnComplete",
  "removeOnFail",
  "lifo",
  "keepLogs",
  "stackTraceLimit",
  "sizeLimit",
];

// The cache Valkey's queue, as far as a hand-over reads and empties it.
export interface QueueHandoverSourceQueue {
  getRanges(
    types: Array<JobType>,
    start?: number,
    end?: number,
    asc?: boolean,
  ): Promise<Array<string>>;
  getJob(jobId: string): Promise<Job | undefined>;
  add(name: string, data: unknown, opts?: JobsOptions): Promise<unknown>;
  // The workers connected to it: CLIENT LIST, by BullMQ's connection names.
  getWorkers(): Promise<Array<Record<string, string>>>;
}

// The queue Valkey's queue, as far as a hand-over adds to it.
export interface QueueHandoverTargetQueue {
  add(name: string, data: unknown, opts?: JobsOptions): Promise<unknown>;
}

// What a pass works with; QueueHandover.getDefaultEnvironment() is the server's.
export interface QueueHandoverEnvironment {
  isQueueValkeySeparate: () => boolean;
  // The cache Valkey, while it is connected.
  getSourceClient: () => ClientType | null;
  // The queue Valkey, while it is connected.
  getTargetClient: () => ClientType | null;
  getSourceQueue: (queueName: QueueName) => QueueHandoverSourceQueue;
  getTargetQueue: (queueName: QueueName) => QueueHandoverTargetQueue;
  queueNames: ReadonlyArray<QueueName>;
  /*
   * The cache Valkey's database. CLIENT LIST lists every client of a
   * server, and a queue Valkey on another database of the same server has
   * the new pods' workers there, under the same names.
   */
  sourceDb?: number | undefined;
  // The prefixes of the keys queued jobs read, in the order they are copied.
  keyPrefixes: ReadonlyArray<string>;
  now: () => number;
  // True once the process is shutting down: the pass stops.
  isStopping?: (() => boolean) | undefined;
}

export interface QueueHandoverPassResult {
  /*
   * Why it did nothing, when it did nothing: "not-separate", "not-connected",
   * "locked" (another process holds the lock), "nothing-to-do", or
   * "old-workers" (a worker of the old settings still takes jobs from the
   * cache Valkey).
   */
  skippedBecause?:
    | "not-separate"
    | "not-connected"
    | "locked"
    | "nothing-to-do"
    | "old-workers"
    | undefined;
  // The queue a worker of the old settings was found on, when that stopped the pass.
  oldWorkersOn?: QueueName | undefined;
  /*
   * The cache Valkey would not list its clients, so the pass could not tell
   * whether old pods' workers remain: it moved what waits, and left running
   * jobs alone.
   */
  oldWorkersUnknown?: boolean | undefined;
  copiedKeys: number;
  copiedBytes: number;
  // Keys the queue Valkey already had: left on both.
  keysAlreadyThere: number;
  // Keys the queue Valkey refused: left on the cache Valkey.
  keysNotCopied: number;
  // Jobs added to the queue Valkey, by queue.
  movedJobs: Partial<Record<QueueName, number>>;
  /*
   * Jobs BullMQ would not remove: a worker holds their lock - an old pod
   * runs them, or one that stopped held it until it runs out.
   */
  jobsLeftToOldPods: number;
  // Jobs a job scheduler or a repeatable job made: the queue Valkey makes its own.
  schedulerJobsSkipped: number;
  // Jobs the queue Valkey refused, put back on the cache Valkey.
  jobsPutBack: number;
  // Jobs neither Valkey took back: logged one by one.
  jobsLost: number;
  // It stopped at a bound, or ran out of time: more may be left.
  hitBound: boolean;
}

export interface QueueHandoverStartOptions {
  jobDataKeyPrefixes: ReadonlyArray<string>;
}

interface PassContext {
  environment: QueueHandoverEnvironment;
  source: ClientType;
  target: ClientType;
  lockToken: string;
  startedAtMs: number;
  lockRefreshedAtMs: number;
  lockLost: boolean;
  restoreFailures: number;
  result: QueueHandoverPassResult;
}

interface WaitingEntry {
  jobId: string;
  // When a delayed job is due, from its score in the delayed set.
  dueAtMs?: number | undefined;
}

// What CLIENT LIST says of the workers on the cache Valkey.
interface OldWorkers {
  // The first queue a worker of the old settings takes jobs from, if any.
  queueName?: QueueName | undefined;
  // CLIENT LIST was refused: whether any remain cannot be told.
  unknown: boolean;
}

// A list in BullMQ's keys, where the other states are sorted sets.
function isListState(state: QueueHandoverState): boolean {
  return state === "wait" || state === "paused" || state === "active";
}

export function getQueueStateKey(
  queueName: QueueName,
  state: QueueHandoverState,
): string {
  return `${BULLMQ_PREFIX}:${queueName}:${state}`;
}

/*
 * Whether an id in a wait list or delayed set can be a job to move: the jobs
 * of a job scheduler or a repeatable job are "repeat:<key>:<millis>", and
 * "0:..." is a marker an older BullMQ left in wait lists.
 */
export function isMovableJobId(jobId: string): boolean {
  return !jobId.startsWith("repeat:") && !jobId.startsWith("0:");
}

export function isSchedulerJob(job: Job): boolean {
  return (
    Boolean(job.repeatJobKey) ||
    Boolean(job.opts?.repeat) ||
    String(job.id || "").startsWith("repeat:")
  );
}

/*
 * The options a moved job is added with: its own (CARRIED_JOB_OPTIONS), its
 * id, its priority, and - for a delayed job - the delay it had left, from
 * when it is due: its score in the delayed set, else its timestamp plus its
 * delay. A job that was waiting has waited its delay out already.
 */
export function buildMovedJobOptions(data: {
  job: Job;
  state: QueueHandoverState;
  dueAtMs?: number | undefined;
  nowMs: number;
}): JobsOptions {
  const sourceOptions: JobsOptions = data.job.opts || {};
  const options: JobsOptions = {};

  const jobId: string = String(data.job.id || "");

  /*
   * An id BullMQ made (a number) is not carried: BullMQ refuses one as a
   * custom id, and the queue Valkey gives the job one of its own.
   */
  if (jobId && `${parseInt(jobId, 10)}` !== jobId && !jobId.includes(":")) {
    options.jobId = jobId;
  }

  for (const name of CARRIED_JOB_OPTIONS) {
    if (sourceOptions[name] !== undefined) {
      (options as Record<string, unknown>)[name] = sourceOptions[name];
    }
  }

  // "debounce" is what an older BullMQ called deduplication.
  const legacyDebounce: unknown = (sourceOptions as Record<string, unknown>)[
    "debounce"
  ];

  if (!options.deduplication && legacyDebounce) {
    options.deduplication = legacyDebounce as NonNullable<
      JobsOptions["deduplication"]
    >;
  }

  const priority: number = Number(sourceOptions.priority || data.job.priority);

  if (Number.isInteger(priority) && priority > 0) {
    options.priority = priority;
  }

  if (data.state === "delayed") {
    const dueAtMs: number =
      data.dueAtMs !== undefined && Number.isFinite(data.dueAtMs)
        ? data.dueAtMs
        : Number(data.job.timestamp || data.nowMs) +
          Number(sourceOptions.delay || 0);
    const remainingMs: number = Math.max(0, Math.round(dueAtMs - data.nowMs));

    if (remainingMs > 0) {
      options.delay = remainingMs;
    }
  }

  return options;
}

function emptyResult(): QueueHandoverPassResult {
  return {
    copiedKeys: 0,
    copiedBytes: 0,
    keysAlreadyThere: 0,
    keysNotCopied: 0,
    movedJobs: {},
    jobsLeftToOldPods: 0,
    schedulerJobsSkipped: 0,
    jobsPutBack: 0,
    jobsLost: 0,
    hitBound: false,
  };
}

function escapeGlob(text: string): string {
  return text.replace(/[*?[\]\\]/g, "\\$&");
}

function isBusyKeyError(err: unknown): boolean {
  return String((err as Error)?.message || err).startsWith("BUSYKEY");
}

// The replies of a pipeline, or the first error any of its commands met.
function unwrapPipeline(
  replies: Array<[Error | null, unknown]> | null,
): Array<unknown> {
  if (!replies) {
    throw new Error("Valkey returned no replies to a pipeline.");
  }

  return replies.map(([error, reply]: [Error | null, unknown]): unknown => {
    if (error) {
      throw error;
    }

    return reply;
  });
}

export default class QueueHandover {
  private static started: boolean = false;
  private static stopping: boolean = false;
  private static timer: ReturnType<typeof setTimeout> | null = null;
  private static runningPass: Promise<void> | null = null;
  private static keyPrefixes: ReadonlyArray<string> = [];

  // The cache Valkey's queues, read and emptied through BullMQ.
  private static sourceConnection: RedisClient | null = null;
  private static sourceQueues: Map<QueueName, BullQueue> = new Map();

  // Each different reason the queue Valkey refused a key, said once.
  private static restoreFailuresLogged: Set<string> = new Set<string>();

  // When a pass last said old pods' workers still take jobs from the cache Valkey.
  private static oldWorkersLoggedAtMs: number | null = null;

  // Whether a pass said it cannot tell, CLIENT LIST being refused.
  private static oldWorkersUnknownLogged: boolean = false;

  /*
   * Starts the passes on a process that runs queue workers, when the queue
   * Valkey is separate; does nothing otherwise. The first pass runs now.
   */
  public static start(options: QueueHandoverStartOptions): void {
    if (!Redis.isQueueValkeySeparate() || this.started) {
      return;
    }

    this.started = true;
    this.stopping = false;
    this.keyPrefixes = [...options.jobDataKeyPrefixes];

    GracefulShutdown.registerHandler(
      "QueueHandover",
      ShutdownPriority.Workers,
      () => {
        return this.stop();
      },
    );

    this.schedule(0);
  }

  // Stops the passes, lets a running one end, and closes the cache Valkey's queues.
  public static async stop(): Promise<void> {
    this.stopping = true;

    if (this.timer) {
      clearTimeout(this.timer);
      this.timer = null;
    }

    if (this.runningPass) {
      await this.runningPass;
    }

    await this.closeSourceQueues();
    this.started = false;
  }

  public static isRunning(): boolean {
    return this.started && !this.stopping;
  }

  /*
   * One pass. Never throws: a pass that fails is logged, and the next one
   * tries again.
   */
  public static async runPass(
    environment: QueueHandoverEnvironment,
  ): Promise<QueueHandoverPassResult> {
    const result: QueueHandoverPassResult = emptyResult();

    if (!environment.isQueueValkeySeparate()) {
      result.skippedBecause = "not-separate";
      return result;
    }

    const source: ClientType | null = environment.getSourceClient();
    const target: ClientType | null = environment.getTargetClient();

    if (!source || !target) {
      result.skippedBecause = "not-connected";
      return result;
    }

    const lockToken: string = ObjectID.generate().toString();

    try {
      const locked: string | null = await target.set(
        QUEUE_HANDOVER_LOCK_KEY,
        lockToken,
        "PX",
        QUEUE_HANDOVER_LOCK_TTL_MS,
        "NX",
      );

      if (locked !== "OK") {
        result.skippedBecause = "locked";
        return result;
      }
    } catch (err) {
      logger.warn("Queue hand-over: could not take its lock; trying later.");
      logger.warn(err);
      result.skippedBecause = "not-connected";
      return result;
    }

    const context: PassContext = {
      environment: environment,
      source: source,
      target: target,
      lockToken: lockToken,
      startedAtMs: environment.now(),
      lockRefreshedAtMs: environment.now(),
      lockLost: false,
      restoreFailures: 0,
      result: result,
    };

    try {
      const waiting: Map<
        QueueName,
        Array<QueueHandoverState>
      > = await this.findWaitingWork(context);

      if (waiting.size === 0) {
        result.skippedBecause = "nothing-to-do";
        return result;
      }

      /*
       * Nothing moves while a worker of the old settings still takes jobs
       * from the cache Valkey: it reads its jobs' data there, and a key moved
       * under it, or its job moved away, would be a batch dropped.
       */
      const oldWorkers: OldWorkers = await this.findOldWorkers(context);

      if (oldWorkers.queueName) {
        result.skippedBecause = "old-workers";
        result.oldWorkersOn = oldWorkers.queueName;
        this.logOldWorkers(context, oldWorkers.queueName);
        return result;
      }

      if (oldWorkers.unknown) {
        result.oldWorkersUnknown = true;

        // As before the check: what waits moves, what runs is left alone.
        for (const [queueName, states] of Array.from(waiting.entries())) {
          const waitingStates: Array<QueueHandoverState> = states.filter(
            (state: QueueHandoverState) => {
              return state !== "active";
            },
          );

          if (waitingStates.length === 0) {
            waiting.delete(queueName);
          } else {
            waiting.set(queueName, waitingStates);
          }
        }

        if (waiting.size === 0) {
          result.skippedBecause = "nothing-to-do";
          return result;
        }
      }

      // The data first, so a job finds what it reads once it is moved.
      await this.copyJobData(context);

      for (const [queueName, states] of waiting) {
        if (await this.shouldStop(context)) {
          result.hitBound = true;
          break;
        }

        await this.moveJobs(context, queueName, states);
      }
    } catch (err) {
      logger.error(
        "Queue hand-over: a pass failed; the next one tries again in a minute.",
      );
      logger.error(err);
    } finally {
      // What moved, even when the pass failed part-way.
      this.logPass(result);

      await target
        .eval(RELEASE_LOCK_SCRIPT, 1, QUEUE_HANDOVER_LOCK_KEY, lockToken)
        .catch((err: unknown) => {
          logger.warn(
            "Queue hand-over: could not release its lock; it expires on its own.",
          );
          logger.warn(err);
        });
    }

    return result;
  }

  // The server's: the cache and queue Valkeys this process is connected to.
  public static getDefaultEnvironment(): QueueHandoverEnvironment {
    return {
      isQueueValkeySeparate: (): boolean => {
        return Redis.isQueueValkeySeparate();
      },
      getSourceClient: (): ClientType | null => {
        return Redis.isConnected() ? Redis.getClient() : null;
      },
      getTargetClient: (): ClientType | null => {
        return Redis.isJobDataConnected() ? Redis.getJobDataClient() : null;
      },
      getSourceQueue: (queueName: QueueName): QueueHandoverSourceQueue => {
        return this.getSourceQueue(queueName);
      },
      getTargetQueue: (queueName: QueueName): QueueHandoverTargetQueue => {
        return Queue.getQueue(queueName);
      },
      queueNames: Object.values(QueueName),
      sourceDb: Redis.getRedisOptions().db,
      keyPrefixes: this.keyPrefixes,
      now: (): number => {
        return Date.now();
      },
      isStopping: (): boolean => {
        return this.stopping;
      },
    };
  }

  private static schedule(delayMs: number): void {
    if (this.stopping) {
      return;
    }

    this.timer = setTimeout(() => {
      this.timer = null;
      this.runningPass = this.runScheduledPass().finally(() => {
        this.runningPass = null;
      });
    }, delayMs);

    // A hand-over is no reason to keep a process alive.
    this.timer.unref?.();
  }

  private static async runScheduledPass(): Promise<void> {
    let nextDelayMs: number = QUEUE_HANDOVER_INTERVAL_MS;

    try {
      const result: QueueHandoverPassResult = await this.runPass(
        this.getDefaultEnvironment(),
      );

      if (result.hitBound) {
        nextDelayMs = QUEUE_HANDOVER_CATCH_UP_DELAY_MS;
      } else if (result.skippedBecause === "not-connected") {
        nextDelayMs = QUEUE_HANDOVER_NOT_CONNECTED_RETRY_MS;
      }
    } catch (err) {
      logger.error("Queue hand-over: a pass failed.");
      logger.error(err);
    }

    this.schedule(nextDelayMs);
  }

  /*
   * Which cache Valkey queues hold jobs to move, and in which states: their
   * sizes in one round trip and, for a state of only a few, its ids in a
   * second, so a state that holds only a scheduler's jobs is left alone.
   */
  private static async findWaitingWork(
    context: PassContext,
  ): Promise<Map<QueueName, Array<QueueHandoverState>>> {
    const queueNames: ReadonlyArray<QueueName> = context.environment.queueNames;
    const sizes: ReturnType<ClientType["pipeline"]> = context.source.pipeline();

    for (const queueName of queueNames) {
      for (const state of QUEUE_HANDOVER_STATES) {
        const key: string = getQueueStateKey(queueName, state);

        if (isListState(state)) {
          sizes.llen(key);
        } else {
          sizes.zcard(key);
        }
      }
    }

    const counts: Array<unknown> = unwrapPipeline(await sizes.exec());

    const toPeek: Array<{ queueName: QueueName; state: QueueHandoverState }> =
      [];
    const waiting: Map<QueueName, Array<QueueHandoverState>> = new Map();

    const addWaiting: (
      queueName: QueueName,
      state: QueueHandoverState,
    ) => void = (queueName: QueueName, state: QueueHandoverState): void => {
      const states: Array<QueueHandoverState> = waiting.get(queueName) || [];
      states.push(state);
      waiting.set(queueName, states);
    };

    queueNames.forEach((queueName: QueueName, queueIndex: number) => {
      QUEUE_HANDOVER_STATES.forEach(
        (state: QueueHandoverState, stateIndex: number) => {
          const count: number =
            Number(
              counts[queueIndex * QUEUE_HANDOVER_STATES.length + stateIndex],
            ) || 0;

          if (count > PEEK_IDS_UP_TO) {
            addWaiting(queueName, state);
          } else if (count > 0) {
            toPeek.push({ queueName: queueName, state: state });
          }
        },
      );
    });

    if (toPeek.length > 0) {
      const peek: ReturnType<ClientType["pipeline"]> =
        context.source.pipeline();

      for (const entry of toPeek) {
        const key: string = getQueueStateKey(entry.queueName, entry.state);

        if (isListState(entry.state)) {
          peek.lrange(key, 0, -1);
        } else {
          peek.zrange(key, 0, -1);
        }
      }

      const idLists: Array<unknown> = unwrapPipeline(await peek.exec());

      toPeek.forEach(
        (
          entry: { queueName: QueueName; state: QueueHandoverState },
          index: number,
        ) => {
          const ids: Array<string> = (idLists[index] as Array<string>) || [];

          if (ids.some(isMovableJobId)) {
            addWaiting(entry.queueName, entry.state);
          }
        },
      );
    }

    // In the order of the queue names, whichever way the counts came back.
    const ordered: Map<QueueName, Array<QueueHandoverState>> = new Map();

    for (const queueName of queueNames) {
      const states: Array<QueueHandoverState> | undefined =
        waiting.get(queueName);

      if (states) {
        ordered.set(
          queueName,
          QUEUE_HANDOVER_STATES.filter((state: QueueHandoverState) => {
            return states.includes(state);
          }),
        );
      }
    }

    return ordered;
  }

  // Step 1: the keys queued jobs read, from the cache Valkey to the queue Valkey.
  private static async copyJobData(context: PassContext): Promise<void> {
    const result: QueueHandoverPassResult = context.result;

    for (const prefix of context.environment.keyPrefixes) {
      let cursor: string = "0";

      do {
        if (await this.shouldStop(context)) {
          result.hitBound = true;
          return;
        }

        const [nextCursor, keys]: [string, Array<string>] =
          await context.source.scan(
            cursor,
            "MATCH",
            `${escapeGlob(prefix)}*`,
            "COUNT",
            QUEUE_HANDOVER_SCAN_COUNT,
          );

        cursor = nextCursor;

        if (keys.length === 0) {
          continue;
        }

        // A key the queue Valkey has already holds newer data: not even read.
        const existing: ReturnType<ClientType["pipeline"]> =
          context.target.pipeline();

        for (const key of keys) {
          existing.exists(key);
        }

        const isOnTarget: Array<unknown> = unwrapPipeline(
          await existing.exec(),
        );

        for (let index: number = 0; index < keys.length; index++) {
          if (Number(isOnTarget[index]) > 0) {
            result.keysAlreadyThere++;
            continue;
          }

          if (
            result.copiedKeys >= MAX_KEYS_PER_PASS ||
            result.copiedBytes >= MAX_KEY_BYTES_PER_PASS
          ) {
            result.hitBound = true;
            return;
          }

          if (context.restoreFailures >= MAX_RESTORE_FAILURES_PER_PASS) {
            return;
          }

          if (await this.shouldStop(context)) {
            result.hitBound = true;
            return;
          }

          await this.copyKey(context, keys[index]!);
        }
      } while (cursor !== "0");
    }
  }

  private static async copyKey(
    context: PassContext,
    key: string,
  ): Promise<void> {
    const result: QueueHandoverPassResult = context.result;

    const [dumped, pttl]: Array<unknown> = unwrapPipeline(
      await context.source.pipeline().dumpBuffer(key).pttl(key).exec(),
    );

    // Gone meanwhile, or about to be: nothing to copy.
    if (!dumped || Number(pttl) === -2 || Number(pttl) === 0) {
      return;
    }

    const payload: Buffer = dumped as Buffer;
    // -1: no expiry, which RESTORE spells 0.
    const ttlMs: number = Number(pttl) > 0 ? Number(pttl) : 0;

    try {
      await context.target.restore(key, ttlMs, payload);
    } catch (err) {
      if (isBusyKeyError(err)) {
        // The queue Valkey has it already, newer: leave both.
        result.keysAlreadyThere++;
        return;
      }

      result.keysNotCopied++;
      context.restoreFailures++;
      this.logRestoreFailureOnce(key, err);
      return;
    }

    result.copiedKeys++;
    result.copiedBytes += payload.length;

    await context.source.del(key);
  }

  // Step 2: the jobs waiting in one cache Valkey queue.
  private static async moveJobs(
    context: PassContext,
    queueName: QueueName,
    states: Array<QueueHandoverState>,
  ): Promise<void> {
    const result: QueueHandoverPassResult = context.result;
    const sourceQueue: QueueHandoverSourceQueue =
      context.environment.getSourceQueue(queueName);
    const targetQueue: QueueHandoverTargetQueue =
      context.environment.getTargetQueue(queueName);

    let examined: number = 0;

    for (const state of states) {
      const room: number = MAX_JOBS_PER_QUEUE_PER_PASS - examined;

      if (room <= 0) {
        result.hitBound = true;
        return;
      }

      const entries: Array<WaitingEntry> = await this.readWaiting(
        context,
        sourceQueue,
        queueName,
        state,
        room,
      );

      if (entries.length >= room) {
        result.hitBound = true;
      }

      for (const entry of entries) {
        if (await this.shouldStop(context)) {
          result.hitBound = true;
          return;
        }

        examined++;

        if (!isMovableJobId(entry.jobId)) {
          result.schedulerJobsSkipped++;
          continue;
        }

        const job: Job | undefined = await sourceQueue.getJob(entry.jobId);

        // Taken by an old pod's worker, or done, since the ids were read.
        if (!job) {
          continue;
        }

        if (isSchedulerJob(job)) {
          result.schedulerJobsSkipped++;
          continue;
        }

        // A job of a flow stays with its parent.
        if (job.parentKey) {
          continue;
        }

        await this.moveJob({
          context: context,
          queueName: queueName,
          sourceQueue: sourceQueue,
          targetQueue: targetQueue,
          job: job,
          state: state,
          dueAtMs: entry.dueAtMs,
        });
      }
    }
  }

  private static async moveJob(data: {
    context: PassContext;
    queueName: QueueName;
    sourceQueue: QueueHandoverSourceQueue;
    targetQueue: QueueHandoverTargetQueue;
    job: Job;
    state: QueueHandoverState;
    dueAtMs?: number | undefined;
  }): Promise<void> {
    const result: QueueHandoverPassResult = data.context.result;
    const job: Job = data.job;

    /*
     * Removed from the cache Valkey first. BullMQ's removal refuses a job a
     * worker holds the lock of, in the script that removes it: an old pod
     * took this one since its id was read, and it is left to that pod.
     */
    try {
      await job.remove();
    } catch {
      result.jobsLeftToOldPods++;
      return;
    }

    const options: JobsOptions = buildMovedJobOptions({
      job: job,
      state: data.state,
      dueAtMs: data.dueAtMs,
      nowMs: data.context.environment.now(),
    });

    try {
      await data.targetQueue.add(job.name, job.data, options);
      result.movedJobs[data.queueName] =
        (result.movedJobs[data.queueName] || 0) + 1;
      return;
    } catch (err) {
      logger.warn(
        `Queue hand-over: the queue Valkey refused job ${job.id} (${data.queueName}/${job.name}); it goes back to the cache Valkey for the next pass.`,
      );
      logger.warn(err);
    }

    try {
      await data.sourceQueue.add(job.name, job.data, options);
      result.jobsPutBack++;
    } catch (err) {
      result.jobsLost++;
      logger.error(
        `Queue hand-over: job ${job.id} (${data.queueName}/${job.name}) could be added to neither Valkey and is lost.`,
      );
      logger.error(err);
    }
  }

  /*
   * The ids waiting in one state, oldest first, at most `limit`: through
   * BullMQ, or for the delayed set with the time each is due.
   */
  private static async readWaiting(
    context: PassContext,
    sourceQueue: QueueHandoverSourceQueue,
    queueName: QueueName,
    state: QueueHandoverState,
    limit: number,
  ): Promise<Array<WaitingEntry>> {
    if (state !== "delayed") {
      const jobIds: Array<string> = await sourceQueue.getRanges(
        [state],
        0,
        limit - 1,
        true,
      );

      return jobIds.map((jobId: string): WaitingEntry => {
        return { jobId: jobId };
      });
    }

    const reply: Array<string> = await context.source.zrange(
      getQueueStateKey(queueName, "delayed"),
      0,
      limit - 1,
      "WITHSCORES",
    );

    const entries: Array<WaitingEntry> = [];

    for (let index: number = 0; index + 1 < reply.length; index += 2) {
      const score: number = Number(reply[index + 1]);

      entries.push({
        jobId: reply[index]!,
        dueAtMs: Number.isFinite(score)
          ? Math.floor(score / DELAYED_SCORE_MULTIPLIER)
          : undefined,
      });
    }

    return entries;
  }

  /*
   * Whether the pass should start no new step: the process is stopping,
   * its time is up, or another process has the lock now. Keeps the lock
   * while the pass goes on.
   */
  private static async shouldStop(context: PassContext): Promise<boolean> {
    if (context.lockLost || context.environment.isStopping?.()) {
      return true;
    }

    const nowMs: number = context.environment.now();

    if (nowMs - context.startedAtMs >= QUEUE_HANDOVER_PASS_BUDGET_MS) {
      return true;
    }

    if (nowMs - context.lockRefreshedAtMs >= LOCK_REFRESH_AFTER_MS) {
      const refreshed: unknown = await context.target.eval(
        REFRESH_LOCK_SCRIPT,
        1,
        QUEUE_HANDOVER_LOCK_KEY,
        context.lockToken,
        String(QUEUE_HANDOVER_LOCK_TTL_MS),
      );

      if (Number(refreshed) !== 1) {
        logger.warn(
          "Queue hand-over: its lock ran out during a pass; the pass stops.",
        );
        context.lockLost = true;
        return true;
      }

      context.lockRefreshedAtMs = nowMs;
    }

    return false;
  }

  /*
   * Whether a worker of the old settings still takes jobs from the cache
   * Valkey, queue by queue (BullMQ's getWorkers: CLIENT LIST, by the name
   * BullMQ gives a worker's connection - the hand-over's own queues and
   * connections have none). A worker on another database of the server is
   * the queue Valkey's, a new pod's. Stops at the first queue that has one.
   */
  private static async findOldWorkers(
    context: PassContext,
  ): Promise<OldWorkers> {
    const sourceDb: number | undefined = context.environment.sourceDb;

    for (const queueName of context.environment.queueNames) {
      let workers: Array<Record<string, string>>;

      try {
        workers = await context.environment
          .getSourceQueue(queueName)
          .getWorkers();
      } catch (err) {
        this.logOldWorkersUnknown(err);
        return { unknown: true };
      }

      for (const worker of workers) {
        // What BullMQ answers where CLIENT LIST is not a command at all.
        if (
          !worker["rawname"] ||
          worker["name"] === CLIENT_LIST_UNSUPPORTED_NAME
        ) {
          this.logOldWorkersUnknown(worker["name"]);
          return { unknown: true };
        }

        const workerDb: number = Number(worker["db"]);

        if (
          sourceDb !== undefined &&
          Number.isFinite(workerDb) &&
          workerDb !== sourceDb
        ) {
          continue;
        }

        return { queueName: queueName, unknown: false };
      }
    }

    return { unknown: false };
  }

  private static logOldWorkers(
    context: PassContext,
    queueName: QueueName,
  ): void {
    const nowMs: number = context.environment.now();

    if (
      this.oldWorkersLoggedAtMs !== null &&
      nowMs - this.oldWorkersLoggedAtMs <
        QUEUE_HANDOVER_OLD_WORKERS_LOG_EVERY_MS
    ) {
      return;
    }

    this.oldWorkersLoggedAtMs = nowMs;

    logger.info(
      `Queue hand-over: a worker of the old settings still takes jobs from queue ${queueName} on the cache Valkey, so nothing is handed over yet, not even the data its jobs read there. The old pods drain their own work and new pods queue on the queue Valkey meanwhile; the hand-over looks again every minute.`,
    );
  }

  private static logOldWorkersUnknown(reason: unknown): void {
    if (this.oldWorkersUnknownLogged) {
      return;
    }

    this.oldWorkersUnknownLogged = true;

    logger.warn(
      `Queue hand-over: the cache Valkey would not list its clients (CLIENT LIST: ${String(
        (reason as Error)?.message || reason,
      ).slice(
        0,
        200,
      )}), so the hand-over cannot tell whether old pods' workers still take jobs from it. It hands over what waits all the same, and leaves running jobs alone. Said once.`,
    );
  }

  private static logRestoreFailureOnce(key: string, err: unknown): void {
    const reason: string = String((err as Error)?.message || err).slice(0, 200);

    if (this.restoreFailuresLogged.has(reason)) {
      return;
    }

    if (this.restoreFailuresLogged.size < 100) {
      this.restoreFailuresLogged.add(reason);
    }

    logger.error(
      `Queue hand-over: the queue Valkey would not take ${key} (${reason}). It stays on the cache Valkey, where its job still reads it. Each different reason is said once.`,
    );
  }

  private static logPass(result: QueueHandoverPassResult): void {
    const moved: Array<string> = Object.entries(result.movedJobs).map(
      ([queueName, count]: [string, number | undefined]): string => {
        return `${queueName}: ${count}`;
      },
    );
    const movedTotal: number = Object.values(result.movedJobs).reduce(
      (total: number, count: number | undefined): number => {
        return total + (count || 0);
      },
      0,
    );

    if (
      movedTotal === 0 &&
      result.copiedKeys === 0 &&
      result.jobsLeftToOldPods === 0 &&
      result.jobsPutBack === 0 &&
      result.jobsLost === 0
    ) {
      return;
    }

    logger.info(
      `Queue hand-over: moved ${movedTotal} job(s) from the cache Valkey to the queue Valkey${
        moved.length > 0 ? ` (${moved.join(", ")})` : ""
      }, and ${result.copiedKeys} key(s) of their data (${Math.round(
        result.copiedBytes / 1024,
      )}\u00A0KB). Left ${result.jobsLeftToOldPods} job(s) to the old pods running them; ${
        result.keysAlreadyThere
      } key(s) were on the queue Valkey already; ${
        result.keysNotCopied
      } key(s) stay on the cache Valkey; ${result.jobsPutBack} job(s) went back for the next pass.${
        result.hitBound ? " More is left: the next pass comes in a second." : ""
      }`,
    );
  }

  // A cache Valkey queue, on one connection made for the hand-over.
  private static getSourceQueue(queueName: QueueName): BullQueue {
    const existing: BullQueue | undefined = this.sourceQueues.get(queueName);

    if (existing) {
      return existing;
    }

    if (!this.sourceConnection) {
      // The cache Valkey, as BullMQ wants a connection: no retry limit.
      this.sourceConnection = new RedisClient({
        ...Redis.getRedisOptions(),
        maxRetriesPerRequest: null,
      });

      this.sourceConnection.on("error", (error: Error) => {
        logger.error("Queue hand-over: cache Valkey connection error:");
        logger.error(error);
      });
    }

    const queue: BullQueue = new BullQueue(queueName, {
      connection: this.sourceConnection,
      skipVersionCheck: true,
    });

    queue.on("error", (error: Error) => {
      logger.error(`Queue hand-over: cache Valkey queue ${queueName} error:`);
      logger.error(error);
    });

    this.sourceQueues.set(queueName, queue);

    return queue;
  }

  private static async closeSourceQueues(): Promise<void> {
    const queues: Array<BullQueue> = Array.from(this.sourceQueues.values());
    this.sourceQueues.clear();

    await Promise.all(
      queues.map(async (queue: BullQueue): Promise<void> => {
        try {
          await queue.close();
        } catch (err) {
          logger.debug(
            "Queue hand-over: could not close a cache Valkey queue.",
          );
          logger.debug(err);
        }
      }),
    );

    if (this.sourceConnection) {
      this.sourceConnection.disconnect();
      this.sourceConnection = null;
    }
  }
}
