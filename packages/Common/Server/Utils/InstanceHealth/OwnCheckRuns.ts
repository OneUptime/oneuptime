import QueueValkeyCache, {
  ValkeyStringStore,
} from "../../Infrastructure/QueueValkeyCache";
import logger from "../Logger";
import QueueWorkersHealthUtil, {
  InstallationHealthOwnChecks,
} from "../../../Types/InstallationHealth/QueueWorkersHealth";

/*
 * WHEN ONEUPTIME'S OWN CHECKS LAST RAN (#12927).
 *
 * Master admins hear that email, the probes, Valkey or PostgreSQL fail from
 * a scheduled job (ServerAlerts:TellMasterAdmins), and that the server runs
 * out of room from another (InstanceHealth:EvaluateInstanceCapacity). Both
 * run as background jobs, every five minutes: when they stop, nothing tells
 * anyone - not even that they stopped. So each run that finishes records
 * its time here, in Valkey, and OneUptime Health says when one has not run
 * for 15 minutes (QueueWorkersHealth): a dead man's switch.
 *
 * The record is a timestamp, the same for every server, and outlives a
 * restart of any of them. With none recorded - a Valkey that was emptied,
 * or a job that never ran - a check is late once the server that reads it
 * has run for 15 minutes without one.
 *
 * It is kept in every Valkey OneUptime uses (QueueValkeyCache): with the
 * queues on a Valkey of their own, these jobs go on while the cache Valkey
 * is down, and the standby timer (ServerAlertsStandby) has to read it while
 * the queue Valkey is down instead (#13051). The newest record that any of
 * them gives is the last run.
 */

export enum OwnCheck {
  // ServerAlerts:TellMasterAdmins.
  ServerAlerts = "server-alerts",
  // InstanceHealth:EvaluateInstanceCapacity.
  InstanceCapacity = "instance-capacity",
}

const OWN_CHECK_RUNS_NAMESPACE: string = "own-check-last-run";

// Long past anything late: only so a check no release runs any more is not kept for good.
const OWN_CHECK_RUN_TTL_IN_SECONDS: number = 7 * 24 * 60 * 60;

// When this process started: the earliest time it can say a check did not run.
const PROCESS_STARTED_AT: Date = new Date(
  Date.now() - Math.round(process.uptime() * 1000),
);

export default class OwnCheckRuns {
  /*
   * Records that `check` ran just now, in every Valkey that takes it. Never
   * throws: a run is never failed by its record. Says so only when no
   * Valkey took it, as one that did is read.
   */
  public static async record(
    check: OwnCheck,
    at: Date = new Date(),
  ): Promise<void> {
    const stores: Array<ValkeyStringStore> =
      QueueValkeyCache.getStoresQueueFirst();

    const failures: Array<string> = [];

    for (const store of stores) {
      try {
        await store.setString(
          OWN_CHECK_RUNS_NAMESPACE,
          check,
          at.toISOString(),
          { expiresInSeconds: OWN_CHECK_RUN_TTL_IN_SECONDS },
        );
      } catch (err) {
        failures.push(describeFailure(stores, store, err));
      }
    }

    if (failures.length === stores.length) {
      logger.warn(
        `Could not record that OneUptime's own check ${check} ran: ${failures.join("; ")}`,
      );
    }
  }

  /*
   * When `check` last ran: the newest record any Valkey gives; null when
   * none is recorded. Throws when no Valkey could be read.
   */
  public static async getLastRun(check: OwnCheck): Promise<Date | null> {
    const stores: Array<ValkeyStringStore> =
      QueueValkeyCache.getStoresQueueFirst();

    const reads: Array<PromiseSettledResult<string | null>> =
      await Promise.allSettled(
        stores.map((store: ValkeyStringStore): Promise<string | null> => {
          return store.getString(OWN_CHECK_RUNS_NAMESPACE, check);
        }),
      );

    const records: Array<string | null> = [];
    const failures: Array<string> = [];

    for (let index: number = 0; index < reads.length; index++) {
      const read: PromiseSettledResult<string | null> = reads[index]!;

      if (read.status === "fulfilled") {
        records.push(read.value);
      } else {
        failures.push(describeFailure(stores, stores[index]!, read.reason));
      }
    }

    if (records.length === 0) {
      const onlyRead: PromiseSettledResult<string | null> | undefined =
        reads.length === 1 ? reads[0] : undefined;

      // One Valkey: its own error, as before. More: why each could not be read.
      throw onlyRead?.status === "rejected"
        ? onlyRead.reason
        : new Error(failures.join("; "));
    }

    let lastRun: Date | null = null;

    for (const record of records) {
      const at: Date | null = parseRecord(record);

      if (at && (!lastRun || at.getTime() > lastRun.getTime())) {
        lastRun = at;
      }
    }

    return lastRun;
  }

  /*
   * Which of OneUptime's own checks are late, for OneUptime Health; null
   * while no Valkey is connected, so the check is not counted as made. A
   * read that fails everywhere throws, so OneUptime Health says why it
   * could not check (#12759).
   */
  public static async getOwnChecks(
    data: { now?: Date | undefined; watchingSince?: Date | undefined } = {},
  ): Promise<InstallationHealthOwnChecks | null> {
    const isAnyConnected: boolean = QueueValkeyCache.getStoresQueueFirst().some(
      (store: ValkeyStringStore): boolean => {
        return store.isConnected();
      },
    );

    if (!isAnyConnected) {
      return null;
    }

    const [alertsLastRunAt, capacityLastRunAt]: [Date | null, Date | null] =
      await Promise.all([
        OwnCheckRuns.getLastRun(OwnCheck.ServerAlerts),
        OwnCheckRuns.getLastRun(OwnCheck.InstanceCapacity),
      ]);

    return QueueWorkersHealthUtil.getOwnChecks({
      alertsLastRunAt,
      capacityLastRunAt,
      watchingSince: data.watchingSince || PROCESS_STARTED_AT,
      now: data.now || new Date(),
    });
  }
}

function parseRecord(value: string | null): Date | null {
  if (!value) {
    return null;
  }

  const at: Date = new Date(value);

  return Number.isNaN(at.getTime()) ? null : at;
}

// Why a Valkey did not take or give a record; which Valkey, when there are more.
function describeFailure(
  stores: Array<ValkeyStringStore>,
  store: ValkeyStringStore,
  error: unknown,
): string {
  const message: string = (error as Error)?.message || String(error);

  return stores.length > 1 ? `${store.name}: ${message}` : message;
}
