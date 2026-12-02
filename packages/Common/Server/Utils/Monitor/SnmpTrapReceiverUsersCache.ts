import ObjectID from "../../../Types/ObjectID";
import { SnmpTrapReceiverUser } from "../../../Types/Probe/SnmpTrapReceiver";
import OldestKeyMap from "../../../Utils/OldestKeyMap";

/*
 * ONE READ OF A PROBE'S SNMPv3 USERS FOR ALL OF ITS REPLICAS
 * (SnmpTrapReceiverUsers.getSharedUsersForProbe).
 *
 * Every replica of a probe posts POST /probe/snmp-trap/receiver every
 * thirty seconds, and all of them at the same moment: the cron's jitter
 * comes from the probe's ID and the job's name (ProbeCronJitter). Each is
 * handed the same users, and reading them is the heavy part of the route:
 * up to 20,000 devices and 5,000 sites read, their SNMPv3 credentials
 * decrypted and their DNS names resolved (getUsersForProbe). A probe with
 * twenty replicas cost forty such reads a minute, on App processes that
 * handle one request at a time. Within one App process, now:
 *
 *   - the requests for a probe that come while its users are being read
 *     wait for that read, and each gets what it gets: the users, or its
 *     error;
 *   - a read's users answer the probe's requests until
 *     SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS after the read began, and a
 *     read still running by then is not waited for: a new one starts. So
 *     every request is answered by a read that began at most twenty
 *     seconds before it;
 *   - a read that failed answers nobody else: the next request reads again;
 *   - the users of at most MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS
 *     probes are kept, the oldest let go of first to make room, and users
 *     past their twenty seconds are let go of at the next request.
 *
 * Keyed by the probe's ID as it was authenticated, and read with that same
 * ID, never with the object a caller passed: a probe is only ever handed a
 * read of its own users. The users carry their passphrases, so they stay in
 * this process's memory - never in Valkey, never logged - and every request
 * is handed one copy, frozen all the way down: no request can change what
 * another is handed, and the read's own objects are never shared.
 *
 * Each App process still reads for itself: nothing here crosses processes.
 */

/*
 * How long after a read began its users answer a probe's requests. Under
 * the thirty seconds between a replica's asks, so each ask is answered by
 * a newer read than the one before it; and at most 25 seconds, so a
 * credential, a credential profile or a device's probe changed reaches
 * the probe within about a minute - at most twenty seconds until a read
 * that sees it, then the probe's next ask.
 */
export const SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS: number = 20 * 1000;

/*
 * The most probes whose users one App process keeps at once. A probe let
 * go of to make room is read again at its next request, as every request
 * was before reads were shared.
 */
export const MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS: number = 1000;

export interface SnmpTrapReceiverUsersCacheOptions {
  // A probe's users, read afresh with its ID.
  read: (probeId: ObjectID) => Promise<Array<SnmpTrapReceiverUser>>;
  sharedForMs?: number | undefined;
  maxProbes?: number | undefined;
  // The clock, in milliseconds: for tests.
  now?: (() => number) | undefined;
}

// One probe's users being read, from when the read began.
interface RunningRead {
  startedAtMs: number;
  users: Promise<ReadonlyArray<SnmpTrapReceiverUser>>;
}

// The users a finished read gave, and when that read began.
interface KeptUsers {
  startedAtMs: number;
  users: ReadonlyArray<SnmpTrapReceiverUser>;
}

export default class SnmpTrapReceiverUsersCache {
  private readonly read: (
    probeId: ObjectID,
  ) => Promise<Array<SnmpTrapReceiverUser>>;
  private readonly sharedForMs: number;
  private readonly maxProbes: number;
  private readonly now: () => number;

  // The reads running now, by probe ID: one a probe at most.
  private readonly running: Map<string, RunningRead> = new Map();

  // What the finished reads gave, by probe ID, the oldest kept first.
  private readonly kept: OldestKeyMap<string, KeptUsers> = new OldestKeyMap<
    string,
    KeptUsers
  >();

  public constructor(options: SnmpTrapReceiverUsersCacheOptions) {
    this.read = options.read;
    this.sharedForMs =
      options.sharedForMs ?? SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS;
    this.maxProbes =
      options.maxProbes ?? MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS;
    /*
     * Date.now read at each call rather than kept: a test that spies on it
     * steers the instance made when this module was imported.
     */
    this.now =
      options.now ??
      ((): number => {
        return Date.now();
      });
  }

  // A probe's users, from the read every request for them shares.
  public async getUsers(
    probeId: ObjectID,
  ): Promise<ReadonlyArray<SnmpTrapReceiverUser>> {
    const key: string = probeId.toString();
    const nowMs: number = this.now();

    this.letGoOfExpired(nowMs);

    const kept: KeptUsers | undefined = this.kept.get(key);

    if (kept) {
      if (this.answers(kept.startedAtMs, nowMs)) {
        return kept.users;
      }

      this.kept.delete(key);
    }

    const running: RunningRead | undefined = this.running.get(key);

    if (running && this.answers(running.startedAtMs, nowMs)) {
      return running.users;
    }

    return this.startRead(key, nowMs).users;
  }

  // Lets go of every probe's users and of the reads running: for tests.
  public clear(): void {
    this.kept.clear();
    this.running.clear();
  }

  // How many probes' users are kept: for tests.
  public getKeptProbeCount(): number {
    return this.kept.size;
  }

  private startRead(key: string, startedAtMs: number): RunningRead {
    const read: RunningRead = {
      startedAtMs: startedAtMs,
      /*
       * Begun once the read is registered below, so a read that throws at
       * once still settles through the bookkeeping, and every request that
       * comes meanwhile waits for it.
       */
      users: Promise.resolve()
        .then(async (): Promise<ReadonlyArray<SnmpTrapReceiverUser>> => {
          // With the key itself: what is kept under a probe's ID is its own.
          return SnmpTrapReceiverUsersCache.toShared(
            await this.read(new ObjectID(key)),
          );
        })
        .then(
          (
            users: ReadonlyArray<SnmpTrapReceiverUser>,
          ): ReadonlyArray<SnmpTrapReceiverUser> => {
            this.finish(key, read, users);
            return users;
          },
          (error: unknown): never => {
            this.finish(key, read, null);
            throw error;
          },
        ),
    };

    this.running.set(key, read);

    return read;
  }

  /*
   * A read done: no longer waited for, and its users kept for what is left
   * of its window - unless it failed, its window has passed, or a newer
   * read (or clear) took its place meanwhile, whose own outcome stands.
   */
  private finish(
    key: string,
    read: RunningRead,
    users: ReadonlyArray<SnmpTrapReceiverUser> | null,
  ): void {
    if (this.running.get(key) !== read) {
      return;
    }

    this.running.delete(key);

    const nowMs: number = this.now();

    if (!users || !this.answers(read.startedAtMs, nowMs)) {
      return;
    }

    this.keep(key, { startedAtMs: read.startedAtMs, users: users }, nowMs);
  }

  private keep(key: string, users: KeptUsers, nowMs: number): void {
    if (this.maxProbes < 1) {
      return;
    }

    // Users past their window go first, so none that still answers is let go of for them.
    this.letGoOfExpired(nowMs);
    this.kept.delete(key);

    while (this.kept.size >= this.maxProbes) {
      const oldest: string | undefined = this.kept.oldestKey();

      if (oldest === undefined) {
        break;
      }

      this.kept.delete(oldest);
    }

    this.kept.set(key, users);
  }

  /*
   * Lets go of the users past their window, from the oldest kept to the
   * first that still answers: a probe that stopped asking keeps no
   * passphrases here much past its twenty seconds.
   */
  private letGoOfExpired(nowMs: number): void {
    let oldest: string | undefined = this.kept.oldestKey();

    while (oldest !== undefined) {
      const kept: KeptUsers | undefined = this.kept.get(oldest);

      if (kept && this.answers(kept.startedAtMs, nowMs)) {
        return;
      }

      this.kept.delete(oldest);
      oldest = this.kept.oldestKey();
    }
  }

  /*
   * Whether a read that began at startedAtMs answers a request at nowMs. A
   * clock that went back answers nothing: a fresh read is the safe side.
   */
  private answers(startedAtMs: number, nowMs: number): boolean {
    const ageMs: number = nowMs - startedAtMs;

    return ageMs >= 0 && ageMs < this.sharedForMs;
  }

  /*
   * The users as every request is handed them: one copy, as the probe reads
   * them (through JSON), frozen all the way down.
   */
  private static toShared(
    users: Array<SnmpTrapReceiverUser>,
  ): ReadonlyArray<SnmpTrapReceiverUser> {
    return SnmpTrapReceiverUsersCache.freeze(
      JSON.parse(JSON.stringify(users)) as Array<SnmpTrapReceiverUser>,
    );
  }

  private static freeze<T>(value: T): T {
    if (value && typeof value === "object") {
      for (const child of Object.values(value)) {
        SnmpTrapReceiverUsersCache.freeze(child);
      }

      Object.freeze(value);
    }

    return value;
  }
}
