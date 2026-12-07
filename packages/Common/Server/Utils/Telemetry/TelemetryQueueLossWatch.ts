import { QueueName } from "../../Infrastructure/Queue";
import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import TelemetryIngestBacklog from "./TelemetryIngestBacklog";
import TelemetryIngestLoss, {
  TelemetryIngestLossReason,
} from "./TelemetryIngestLoss";
import ObjectID from "../../../Types/ObjectID";
import {
  LostQueueJobs,
  describeLostQueueJobs,
  readLostQueueJobs,
} from "../../../Types/Telemetry/TelemetryIngestLossReason";
import { INGEST_BACKLOG_ALLOWANCE_MS } from "../../../Utils/Telemetry/ReceivingGaps";
import { Redis as RedisClient } from "ioredis";

/*
 * WHEN THE INGEST QUEUE LOSES WHAT IT HELD (#11820).
 *
 * Telemetry that OneUptime has answered 2xx waits in the ingest queues
 * (Telemetry, MonitorIngest) in Valkey until a worker stores it. Valkey can
 * lose those batches: it restarts without its data, someone flushes it, or
 * it fails over to a replica that has none. No worker ever sees them fail,
 * because no job is left to fail. Checks that judge a resource by its
 * silence then blame the missing data on the resource it came from. That is
 * what happened on 2026-11-27, when the queue was restarted with batches
 * still in it.
 *
 * So the queue's Valkey holds an epoch: a key set once (SET NX) and never
 * removed. Every process that takes ingress traffic looks at it on each
 * receiving heartbeat (InstanceReceivingHeartbeat), and also reads how far
 * behind the queue is (TelemetryIngestBacklog).
 *
 * If the epoch is gone, or differs from the one this process saw last, the
 * queue lost what it held since then. The loss is recorded (TelemetryIngestLoss,
 * reason QueueLost) from the oldest batch the queue held at that last look,
 * up to now. If the queue held nothing then, the loss starts at the last look
 * less QUEUE_LOSS_ALLOWANCE_MS. Then the epoch is set again.
 *
 * Every process that saw the old epoch records the loss. The ledger merges
 * what they record into one stretch (InstanceIngestLossPeriodService).
 *
 * Every queue lives in that Valkey, not only the ingest queues: the
 * notifications not yet sent, the workflow runs, the retries waiting their
 * turn. So each look also counts the jobs waiting in each queue
 * (readJobsWaitingByQueue), and a loss names the queues that held any at
 * the last look, with how many (#12773). OneUptime Health then says which
 * work was lost, not only the telemetry.
 *
 * If Valkey cannot be read, or does not answer within QUEUE_LOOK_TIMEOUT_MS,
 * that counts as no look at all, never as a queue that lost what it held.
 *
 * What it cannot see:
 *   - A loss while no process that takes ingress traffic is running, such as
 *     all of OneUptime restarting together with Valkey. No process remembers
 *     the epoch from before. The receiving ledger still records the time
 *     OneUptime was down, but not the batches queued before it.
 *   - A partial loss, where Valkey restarts from a snapshot or an
 *     append-only file that is a little behind. The epoch, set long before,
 *     survives.
 *   - A Valkey that evicts keys under memory pressure. BullMQ needs
 *     `maxmemory-policy noeviction`, under which the epoch is never evicted.
 */

// The key the queue's Valkey keeps its epoch under.
export const QUEUE_EPOCH_KEY: string = "telemetry:ingest-queue-epoch";

/*
 * When a look found the queue empty, a later loss is taken to start this
 * much before that look. This covers producers' clocks, and batches waiting
 * out a retry delay, which the backlog read does not see. It is the pipeline's
 * normal lag (INGEST_BACKLOG_ALLOWANCE_MS).
 */
export const QUEUE_LOSS_ALLOWANCE_MS: number = INGEST_BACKLOG_ALLOWANCE_MS;

/*
 * The longest one look may take. The queue's connection queues commands
 * while Valkey is away (BullMQ's maxRetriesPerRequest: null), so a look
 * without a limit could wait for as long as Valkey is gone.
 */
export const QUEUE_LOOK_TIMEOUT_MS: number = 10_000;

// What one look found.
export enum QueueLook {
  // This process's first look: there is nothing to compare it with yet.
  First = "first",
  // The epoch this process saw last is still in place.
  Unchanged = "unchanged",
  // The epoch is gone or replaced: the queue lost what it held.
  Lost = "lost",
  // The queue could not be read, or did not answer in time.
  Unreadable = "unreadable",
}

/*
 * Where the epoch is kept: the queue's Valkey (QueueEpochInValkey), or a
 * stand-in in tests.
 */
export interface QueueEpochStore {
  // The epoch in place, or null if there is none. Throws if the queue cannot be read.
  read: () => Promise<string | null>;
  // Sets `epoch` unless one is in place (SET NX), and returns the one in place.
  arm: (epoch: string) => Promise<string | null>;
}

export interface TelemetryQueueLossWatchOptions {
  store: QueueEpochStore;
  // When the oldest batch still unstored reached the queue, or null if there is none.
  readOldestUnstored: (now: Date) => Promise<Date | null>;
  /*
   * The jobs waiting in each queue, or null when none waits (#12773). Left
   * out: the queues are not counted, and a loss names none.
   */
  readQueuedJobs?: (() => Promise<LostQueueJobs | null>) | undefined;
  recordLoss: (data: {
    receivedAt: Date;
    reason: TelemetryIngestLossReason;
    // The queues that held jobs at the last look, with how many (#12773).
    lostQueues?: LostQueueJobs | undefined;
  }) => void;
  newEpoch?: ((now: Date) => string) | undefined;
  lookTimeoutMs?: number | undefined;
}

// What this process saw at its last look.
export interface LastQueueLook {
  epoch: string;
  lookedAt: Date;
  // The oldest batch the queue held then, or null if it held none.
  oldestUnstoredAt: Date | null;
  // The jobs waiting in each queue then, when they were counted and any waited (#12773).
  queuedJobs?: LostQueueJobs | undefined;
}

interface SeenQueue {
  epoch: string;
  oldestUnstored: Date | null;
  queuedJobs: LostQueueJobs | null;
}

// The connection the ingest queues use: their own Valkey when REDIS_QUEUE_* points elsewhere.
function getQueueClient(): RedisClient {
  if (!Redis.isConnected()) {
    throw new Error("Valkey is not connected.");
  }

  const connection: ReturnType<typeof Redis.getBullMQConnection> =
    Redis.getBullMQConnection();

  if (!(connection instanceof RedisClient) || connection.status !== "ready") {
    throw new Error("The ingest queue's Valkey is not connected.");
  }

  return connection;
}

export const QueueEpochInValkey: QueueEpochStore = {
  read: async (): Promise<string | null> => {
    return await getQueueClient().get(QUEUE_EPOCH_KEY);
  },
  arm: async (epoch: string): Promise<string | null> => {
    const client: RedisClient = getQueueClient();

    // The first process to set it wins. Every other one reads the winner's.
    await client.set(QUEUE_EPOCH_KEY, epoch, "NX");

    return await client.get(QUEUE_EPOCH_KEY);
  },
};

function newEpochAt(now: Date): string {
  return `${now.toISOString()} ${ObjectID.generate().toString()}`;
}

async function withTimeout<T>(operation: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined = undefined;

  const timeout: Promise<never> = new Promise<never>(
    (_resolve: (value: never) => void, reject: (err: Error) => void) => {
      timer = setTimeout(() => {
        reject(
          new Error(`The ingest queue did not answer within ${ms}\u00a0ms.`),
        );
      }, ms);
    },
  );

  try {
    return await Promise.race([operation, timeout]);
  } finally {
    if (timer) {
      clearTimeout(timer);
    }
  }
}

export class TelemetryQueueLossWatch {
  private lastLook: LastQueueLook | null = null;
  private readonly store: QueueEpochStore;
  private readonly readOldestUnstored: (now: Date) => Promise<Date | null>;
  private readonly readQueuedJobs: TelemetryQueueLossWatchOptions["readQueuedJobs"];
  private readonly recordLoss: TelemetryQueueLossWatchOptions["recordLoss"];
  private readonly newEpoch: (now: Date) => string;
  private readonly lookTimeoutMs: number;

  public constructor(options: TelemetryQueueLossWatchOptions) {
    this.store = options.store;
    this.readOldestUnstored = options.readOldestUnstored;
    this.readQueuedJobs = options.readQueuedJobs;
    this.recordLoss = options.recordLoss;
    this.newEpoch = options.newEpoch || newEpochAt;
    this.lookTimeoutMs = options.lookTimeoutMs ?? QUEUE_LOOK_TIMEOUT_MS;
  }

  /*
   * One look at the queue: whether it lost what it held since this
   * process's last look. Never throws.
   */
  public async check(now: Date = new Date()): Promise<QueueLook> {
    let seen: SeenQueue;

    try {
      seen = await withTimeout(this.look(now), this.lookTimeoutMs);
    } catch (err) {
      logger.warn(
        "TelemetryQueueLossWatch: could not look at the ingest queue. No verdict until the next heartbeat.",
      );
      logger.warn(err);
      return QueueLook.Unreadable;
    }

    const last: LastQueueLook | null = this.lastLook;

    if (last && seen.epoch !== last.epoch) {
      const lostFromMs: number = Math.min(
        last.oldestUnstoredAt
          ? last.oldestUnstoredAt.getTime()
          : Number.POSITIVE_INFINITY,
        last.lookedAt.getTime() - QUEUE_LOSS_ALLOWANCE_MS,
      );

      this.recordLoss({
        receivedAt: new Date(lostFromMs),
        reason: TelemetryIngestLossReason.QueueLost,
        ...(last.queuedJobs ? { lostQueues: last.queuedJobs } : {}),
      });

      logger.error(
        `TelemetryQueueLossWatch: the ingest queue lost what it held. Its Valkey restarted without its data, was flushed, or failed over to an empty replica: the epoch this process saw at ${last.lookedAt.toISOString()} ("${last.epoch}") is gone, and "${seen.epoch}" is in place now. Telemetry that reached OneUptime from ${new Date(
          lostFromMs,
        ).toISOString()} on and was still queued is lost${
          last.queuedJobs
            ? `, and so are the jobs that waited then, by queue: ${describeLostQueueJobs(last.queuedJobs)}`
            : ""
        }. That time is recorded as time OneUptime was not receiving, so checks that rest on silence do not hold it against any resource.`,
      );

      /*
       * What this look read of the backlog may be of what was lost: it was
       * read before the epoch. The next look counts from now.
       */
      this.lastLook = {
        epoch: seen.epoch,
        lookedAt: now,
        oldestUnstoredAt: null,
      };

      return QueueLook.Lost;
    }

    this.lastLook = {
      epoch: seen.epoch,
      lookedAt: now,
      oldestUnstoredAt: seen.oldestUnstored,
      ...(seen.queuedJobs ? { queuedJobs: seen.queuedJobs } : {}),
    };

    return last ? QueueLook.Unchanged : QueueLook.First;
  }

  // For tests: what this process saw at its last look.
  public getLastLook(): LastQueueLook | null {
    return this.lastLook;
  }

  // For tests.
  public reset(): void {
    this.lastLook = null;
  }

  private async look(now: Date): Promise<SeenQueue> {
    /*
     * The backlog first, then the epoch. An epoch that is unchanged after
     * the backlog read proves the read was of the queue the epoch vouches
     * for. The jobs in each queue are read beside the backlog.
     */
    const [oldestUnstored, queuedJobs]: [Date | null, LostQueueJobs | null] =
      await Promise.all([this.readOldestUnstored(now), this.countQueuedJobs()]);

    let epoch: string | null = await this.store.read();

    if (epoch === null) {
      epoch = await this.store.arm(this.newEpoch(now));
    }

    if (epoch === null) {
      throw new Error("The ingest queue's epoch could not be set.");
    }

    return { epoch, oldestUnstored, queuedJobs };
  }

  /*
   * The jobs waiting in each queue, or null: none waits, they are not
   * counted, or they could not be. A count that fails never fails the look.
   */
  private async countQueuedJobs(): Promise<LostQueueJobs | null> {
    if (!this.readQueuedJobs) {
      return null;
    }

    try {
      return readLostQueueJobs(await this.readQueuedJobs());
    } catch (err) {
      logger.debug(
        "TelemetryQueueLossWatch: could not count the jobs waiting in each queue.",
      );
      logger.debug(err);
      return null;
    }
  }
}

// BullMQ's default prefix: Queue.ts sets none.
const BULLMQ_PREFIX: string = "bull";

// The commands the count sends, in one pipeline: those of the queue's connection.
export interface QueuedJobsPipeline {
  llen(key: string): QueuedJobsPipeline;
  zcard(key: string): QueuedJobsPipeline;
  exec(): Promise<Array<[Error | null, unknown]> | null>;
}

export interface QueuedJobsClient {
  pipeline(): QueuedJobsPipeline;
}

// What each queue's count reads, in order (BullMQ's keys).
const QUEUED_JOB_KEYS: ReadonlyArray<{
  key: string;
  command: "llen" | "zcard";
}> = [
  // Waiting for a worker, and waiting while the queue is paused.
  { key: "wait", command: "llen" },
  { key: "paused", command: "llen" },
  // Waiting with a priority.
  { key: "prioritized", command: "zcard" },
  // Due later: retries, delayed jobs, and the next run of each schedule.
  { key: "delayed", command: "zcard" },
  // The schedules, each with its next run in the delayed set.
  { key: "repeat", command: "zcard" },
];

/*
 * The jobs waiting in each queue of the queue's Valkey, by queue, or null
 * when none waits (#12773): what a loss of that Valkey takes with it. Read
 * in one round trip from BullMQ's own keys, so a process that opens no
 * BullMQ queue - an API pod opens only those it adds jobs to (Index.ts) -
 * opens none to count them. A queue's jobs are its wait and paused lists,
 * those waiting with a priority, and its delayed set less one run for each
 * schedule, as Queue.getQueueBacklogSize counts them: a schedule's next run
 * comes back by itself when Valkey does (Queue). Jobs a worker is running
 * are not counted. A queue whose counts cannot be read is left out.
 */
export async function readJobsWaitingByQueue(
  client: QueuedJobsClient,
  queueNames: ReadonlyArray<string> = Object.values(QueueName),
): Promise<LostQueueJobs | null> {
  let pipeline: QueuedJobsPipeline = client.pipeline();

  for (const queueName of queueNames) {
    for (const read of QUEUED_JOB_KEYS) {
      const key: string = `${BULLMQ_PREFIX}:${queueName}:${read.key}`;

      pipeline =
        read.command === "llen" ? pipeline.llen(key) : pipeline.zcard(key);
    }
  }

  const replies: Array<[Error | null, unknown]> = (await pipeline.exec()) || [];
  const jobs: LostQueueJobs = {};

  queueNames.forEach((queueName: string, index: number): void => {
    const counts: Array<number> = [];

    for (let offset: number = 0; offset < QUEUED_JOB_KEYS.length; offset++) {
      const reply: [Error | null, unknown] | undefined =
        replies[index * QUEUED_JOB_KEYS.length + offset];
      const count: number = Number(reply?.[1]);

      if (!reply || reply[0] || !Number.isFinite(count) || count < 0) {
        return;
      }

      counts.push(count);
    }

    const [
      waiting = 0,
      paused = 0,
      prioritized = 0,
      delayed = 0,
      schedules = 0,
    ]: Array<number> = counts;
    const queued: number =
      waiting + paused + prioritized + Math.max(0, delayed - schedules);

    if (queued > 0) {
      jobs[queueName] = queued;
    }
  });

  return readLostQueueJobs(jobs);
}

export default new TelemetryQueueLossWatch({
  store: QueueEpochInValkey,
  readOldestUnstored: (now: Date): Promise<Date | null> => {
    return TelemetryIngestBacklog.getOldestWaitingSince(now);
  },
  readQueuedJobs: (): Promise<LostQueueJobs | null> => {
    return readJobsWaitingByQueue(getQueueClient());
  },
  recordLoss: (data: {
    receivedAt: Date;
    reason: TelemetryIngestLossReason;
    lostQueues?: LostQueueJobs | undefined;
  }): void => {
    TelemetryIngestLoss.record(data);
  },
});
