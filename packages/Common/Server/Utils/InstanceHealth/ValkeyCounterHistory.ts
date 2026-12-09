import Redis, { ClientType } from "../../Infrastructure/Redis";
import JobDataRedis from "../../Infrastructure/JobDataRedis";
import logger from "../Logger";
import { RedisInfoSnapshot } from "./RedisHealth";
import ValkeyCountersUtil, {
  ValkeyCounterHistory,
  ValkeyCounterWindow,
  VALKEY_COUNTER_WINDOW_SECONDS,
} from "../../../Types/InstanceHealth/ValkeyCounters";

/*
 * THE READINGS OF ITS COUNTERS EACH VALKEY KEEPS FOR ONEUPTIME HEALTH
 * (#12769).
 *
 * Valkey's evicted_keys and rejected_connections count from its start.
 * What they grew by lately is what OneUptime Health speaks of
 * (ValkeyCounters): on the card and in `npm run doctor` (AdminHealth's
 * readers of each Valkey), and in the Master Admin Alert on Valkey
 * (TellMasterAdmins). Each adds the window to its snapshot here
 * (addValkeyCounterWindow), which keeps the readings of the last half hour
 * in that Valkey under VALKEY_COUNTER_HISTORY_KEY, a minute apart at most.
 * The Workers read every Valkey every five minutes (RecordFindings,
 * TellMasterAdmins), so the readings are there when the page is opened.
 *
 * Kept in the Valkey they describe, so a restart that empties it empties
 * them too; one that keeps its data (an append-only file) changes its
 * run_id, and the readings of the run before are dropped then.
 *
 * Its own key, not the Enterprise check's: that check measures a window of
 * its own (ee/Server/Workers/InstanceHealth/RedisHealth.ts), and neither
 * moves the other's.
 *
 * A reading that cannot be kept - a full Valkey with noeviction refuses
 * writes - keeps the readings there alive (EXPIRE still runs), and
 * readings that cannot be read are no window, never a window of nothing.
 */

// Where a Valkey keeps the readings of its own counters.
export const VALKEY_COUNTER_HISTORY_KEY: string =
  "oneuptime-health:valkey-counter-readings";

// Readings older than the window are dropped at the next reading anyway.
export const VALKEY_COUNTER_HISTORY_TTL_SECONDS: number =
  2 * VALKEY_COUNTER_WINDOW_SECONDS;

// Which of OneUptime's Valkeys a snapshot is of.
export enum ValkeyInstance {
  // The primary Valkey: the cache, and the queues unless they are apart.
  Primary = "primary",
  // The queue Valkey, when it is apart from the primary (VALKEY_QUEUE_*).
  Queue = "queue",
}

// One Valkey's INFO, and what its counters grew by lately.
export interface ValkeyInfoReading extends RedisInfoSnapshot {
  // Null when there is no earlier reading of this run to measure from.
  counterWindow: ValkeyCounterWindow | null;
}

/*
 * Reads the readings `client`'s Valkey keeps, adds `snapshot`'s, and says
 * what its counters grew by since the oldest of the last half hour. Null
 * when there is none, or the readings could not be read.
 */
export async function readValkeyCounterWindow(
  client: ClientType | null,
  snapshot: RedisInfoSnapshot,
): Promise<ValkeyCounterWindow | null> {
  // No client, or an INFO with no uptime to place a reading by.
  if (!client || !(snapshot.uptimeInSeconds > 0)) {
    return null;
  }

  try {
    const advanced: ReturnType<typeof ValkeyCountersUtil.advance> =
      ValkeyCountersUtil.advance({
        history: ValkeyCountersUtil.parseHistory(
          await client.get(VALKEY_COUNTER_HISTORY_KEY),
        ),
        runId: snapshot.runId || "",
        now: {
          uptimeInSeconds: snapshot.uptimeInSeconds,
          evictedKeys: snapshot.evictedKeys,
          rejectedConnections: snapshot.rejectedConnections,
        },
      });

    await keepHistory(client, advanced.isChanged ? advanced.history : null);

    return advanced.window;
  } catch (err) {
    logger.debug(
      "Could not read the readings Valkey keeps of its counters; its evictions and refused connections are judged by its uptime this time.",
    );
    logger.debug(err);
    return null;
  }
}

/*
 * Writes `history`, or only keeps the readings there alive when it is
 * null or cannot be written.
 */
async function keepHistory(
  client: ClientType,
  history: ValkeyCounterHistory | null,
): Promise<void> {
  if (history) {
    try {
      await client.set(
        VALKEY_COUNTER_HISTORY_KEY,
        JSON.stringify(history),
        "EX",
        VALKEY_COUNTER_HISTORY_TTL_SECONDS,
      );
      return;
    } catch {
      // A full Valkey refuses the write, and still serves EXPIRE.
    }
  }

  try {
    await client.expire(
      VALKEY_COUNTER_HISTORY_KEY,
      VALKEY_COUNTER_HISTORY_TTL_SECONDS,
    );
  } catch {
    // The window read stands; the readings may lapse.
  }
}

// The client getRedisInfoSnapshot reads the primary Valkey through.
function getPrimaryClient(): ClientType | null {
  const client: ClientType | null = Redis.getClient();

  return client && Redis.isConnected() ? client : null;
}

/*
 * The client getQueueRedisInfoSnapshot reads the separate queue Valkey
 * through: the job-data client, which has a command timeout, else BullMQ's.
 */
function getQueueClient(): ClientType | null {
  if (!Redis.isQueueValkeySeparate()) {
    return null;
  }

  const jobDataClient: ClientType | null = JobDataRedis.getConnectedClient();

  if (jobDataClient) {
    return jobDataClient;
  }

  const bullMqClient: ClientType | null = Redis.getBullMqClient();

  if (
    !bullMqClient ||
    (typeof bullMqClient.status === "string" && bullMqClient.status !== "ready")
  ) {
    return null;
  }

  return bullMqClient;
}

/*
 * A snapshot of one of OneUptime's Valkeys (getRedisInfoSnapshot,
 * getQueueRedisInfoSnapshot), with what its counters grew by lately: its
 * readings are read and kept in that Valkey. Null for no snapshot.
 */
export async function addValkeyCounterWindow(
  snapshot: RedisInfoSnapshot | null,
  instance: ValkeyInstance,
): Promise<ValkeyInfoReading | null> {
  if (!snapshot) {
    return null;
  }

  return {
    ...snapshot,
    counterWindow: await readValkeyCounterWindow(
      instance === ValkeyInstance.Queue ? getQueueClient() : getPrimaryClient(),
      snapshot,
    ),
  };
}
