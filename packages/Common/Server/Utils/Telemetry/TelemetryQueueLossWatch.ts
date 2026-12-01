import Redis from "../../Infrastructure/Redis";
import logger from "../Logger";
import TelemetryIngestBacklog from "./TelemetryIngestBacklog";
import TelemetryIngestLoss, {
  TelemetryIngestLossReason,
} from "./TelemetryIngestLoss";
import ObjectID from "../../../Types/ObjectID";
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
  recordLoss: (data: {
    receivedAt: Date;
    reason: TelemetryIngestLossReason;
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
}

interface SeenQueue {
  epoch: string;
  oldestUnstored: Date | null;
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
  private readonly recordLoss: TelemetryQueueLossWatchOptions["recordLoss"];
  private readonly newEpoch: (now: Date) => string;
  private readonly lookTimeoutMs: number;

  public constructor(options: TelemetryQueueLossWatchOptions) {
    this.store = options.store;
    this.readOldestUnstored = options.readOldestUnstored;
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
      });

      logger.error(
        `TelemetryQueueLossWatch: the ingest queue lost what it held. Its Valkey restarted without its data, was flushed, or failed over to an empty replica: the epoch this process saw at ${last.lookedAt.toISOString()} ("${last.epoch}") is gone, and "${seen.epoch}" is in place now. Telemetry that reached OneUptime from ${new Date(
          lostFromMs,
        ).toISOString()} on and was still queued is lost. That time is recorded as time OneUptime was not receiving, so checks that rest on silence do not hold it against any resource.`,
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
     * for.
     */
    const oldestUnstored: Date | null = await this.readOldestUnstored(now);

    let epoch: string | null = await this.store.read();

    if (epoch === null) {
      epoch = await this.store.arm(this.newEpoch(now));
    }

    if (epoch === null) {
      throw new Error("The ingest queue's epoch could not be set.");
    }

    return { epoch, oldestUnstored };
  }
}

export default new TelemetryQueueLossWatch({
  store: QueueEpochInValkey,
  readOldestUnstored: (now: Date): Promise<Date | null> => {
    return TelemetryIngestBacklog.getOldestWaitingSince(now);
  },
  recordLoss: (data: {
    receivedAt: Date;
    reason: TelemetryIngestLossReason;
  }): void => {
    TelemetryIngestLoss.record(data);
  },
});
