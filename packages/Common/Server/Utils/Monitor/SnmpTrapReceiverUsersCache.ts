import ObjectID from "../../../Types/ObjectID";
import { SnmpTrapReceiverUser } from "../../../Types/Probe/SnmpTrapReceiver";
import OldestKeyMap from "../../../Utils/OldestKeyMap";

/*
 * ONE READ OF A PROBE'S SNMPv3 USERS, FOR ALL OF ITS ASKS
 * (SnmpTrapReceiverUsers.getSharedUsersForProbe).
 *
 * Every replica of a probe posts POST /probe/snmp-trap/receiver every
 * thirty seconds, and all of them at the same moment: the cron's jitter
 * comes from the probe's ID and the job's name (ProbeCronJitter). Each is
 * handed the same users, and reading them is the heavy part of the route:
 * up to 20,000 devices and 5,000 sites read, their SNMPv3 credentials
 * decrypted and their DNS names resolved (getUsersForProbe) - and even a
 * probe with no SNMPv3 device costs two statements. Within one App process:
 *
 *   - the requests for a probe that come while its users are being read
 *     wait for that read, and each gets what it gets: the users, or its
 *     error;
 *   - a read's users answer the probe's requests for as long as what they
 *     were read from has not changed - the probe's generation, read before
 *     the read began, still stands (SnmpTrapReceiverUsersGeneration, #12308)
 *     - and at most the keepForMs the read gave (an hour, or five minutes
 *     where the users carry addresses a DNS name resolves to). A change
 *     starts a new generation, and the next request reads again, so it
 *     reaches the probe at its next ask, as before;
 *   - with no generation to trust (none given, Valkey unreachable, or a
 *     change Valkey did not take), a read answers only until
 *     SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS after it began: the replicas
 *     asking together share it, and every ask after is answered by a read
 *     that began at most twenty seconds before it;
 *   - a read still running past those twenty seconds is not waited for: a
 *     new one starts;
 *   - a read that failed answers nobody else: the next request reads again;
 *   - at most MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS probes' users, and
 *     MAX_SNMP_TRAP_RECEIVER_USERS_KEPT_BYTES of them, are kept, the oldest
 *     let go of first to make room, and users past their time are let go of
 *     within twenty seconds of it, at a request.
 *
 * Keyed by the probe's ID as it was authenticated, and read with that same
 * ID, never with the object a caller passed: a probe is only ever handed a
 * read of its own users. The users carry their passphrases, so they stay in
 * this process's memory - never in Valkey, never logged - and every request
 * is handed one copy, frozen all the way down: no request can change what
 * another is handed, and the read's own objects are never shared.
 *
 * Each App process still reads for itself: nothing here crosses processes
 * but the generations.
 */

/*
 * How long after a read began its users answer a probe's requests when no
 * generation can be trusted. Under the thirty seconds between a replica's
 * asks, so each ask is answered by a newer read than the one before it;
 * and at most 25 seconds, so a credential, a credential profile or a
 * device's probe changed reaches the probe within about a minute - at most
 * twenty seconds until a read that sees it, then the probe's next ask.
 */
export const SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS: number = 20 * 1000;

/*
 * The most probes whose users one App process keeps at once: above the
 * probes one App process hears from, so a probe is not let go of between
 * two of its asks. A probe let go of to make room is read again at its next
 * request.
 */
export const MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS: number = 20000;

/*
 * The most users one App process keeps, as the JSON they are handed out as:
 * a fleet's worth, where a probe with no SNMPv3 device keeps two bytes. A
 * read larger than it all is shared by the requests waiting for it only.
 */
export const MAX_SNMP_TRAP_RECEIVER_USERS_KEPT_BYTES: number = 64 * 1024 * 1024;

// A probe's users as one read gave them.
export interface SnmpTrapReceiverUsersRead {
  users: Array<SnmpTrapReceiverUser>;
  /*
   * How long the read answers the probe's requests while its generation
   * stands: what no write tells - an answer a DNS name resolves to, a
   * project no longer served - is read again after it.
   */
  keepForMs: number;
}

export interface SnmpTrapReceiverUsersCacheOptions {
  // A probe's users, read afresh with its ID.
  read: (probeId: ObjectID) => Promise<SnmpTrapReceiverUsersRead>;
  /*
   * The generation of what a probe's users are read from, or null when it
   * cannot be trusted (SnmpTrapReceiverUsersGeneration.get). Without it,
   * reads are shared for SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS only.
   */
  generation?: ((probeId: ObjectID) => Promise<string | null>) | undefined;
  sharedForMs?: number | undefined;
  maxProbes?: number | undefined;
  maxBytes?: number | undefined;
  // The clock, in milliseconds: for tests.
  now?: (() => number) | undefined;
}

// One probe's users being read, from when the read began.
interface RunningRead {
  startedAtMs: number;
  // The probe's generation when the read began; null, none to trust.
  generation: string | null;
  users: Promise<ReadonlyArray<SnmpTrapReceiverUser>>;
}

// The users a finished read gave, and when that read began.
interface KeptUsers {
  startedAtMs: number;
  generation: string | null;
  keepForMs: number;
  users: ReadonlyArray<SnmpTrapReceiverUser>;
  // Their size as the JSON they are handed out as.
  bytes: number;
}

// The users as every request is handed them, and their size.
interface SharedUsers {
  users: ReadonlyArray<SnmpTrapReceiverUser>;
  keepForMs: number;
  bytes: number;
}

export default class SnmpTrapReceiverUsersCache {
  private readonly read: (
    probeId: ObjectID,
  ) => Promise<SnmpTrapReceiverUsersRead>;
  private readonly generation:
    | ((probeId: ObjectID) => Promise<string | null>)
    | undefined;
  private readonly sharedForMs: number;
  private readonly maxProbes: number;
  private readonly maxBytes: number;
  private readonly now: () => number;

  // The reads running now, by probe ID: one a probe at most.
  private readonly running: Map<string, RunningRead> = new Map();

  // What the finished reads gave, by probe ID, the oldest kept first.
  private readonly kept: OldestKeyMap<string, KeptUsers> = new OldestKeyMap<
    string,
    KeptUsers
  >();

  // The size of everything kept, as JSON.
  private keptBytes: number = 0;

  // When users past their time were last let go of; null, never.
  private lastSweptAtMs: number | null = null;

  public constructor(options: SnmpTrapReceiverUsersCacheOptions) {
    this.read = options.read;
    this.generation = options.generation;
    this.sharedForMs =
      options.sharedForMs ?? SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS;
    this.maxProbes =
      options.maxProbes ?? MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS;
    this.maxBytes = options.maxBytes ?? MAX_SNMP_TRAP_RECEIVER_USERS_KEPT_BYTES;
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
    // Read before anything kept is looked at: a change made after it is seen by the next request.
    const generation: string | null = this.generation
      ? await this.generation(new ObjectID(key))
      : null;
    const nowMs: number = this.now();

    this.letGoOfExpired(nowMs, false);

    const kept: KeptUsers | undefined = this.kept.get(key);

    if (kept) {
      if (this.answers(kept, generation, nowMs)) {
        return kept.users;
      }

      this.forget(key);
    }

    const running: RunningRead | undefined = this.running.get(key);

    if (
      running &&
      this.answers(
        { ...running, keepForMs: this.sharedForMs },
        generation,
        nowMs,
      )
    ) {
      return running.users;
    }

    return this.startRead(key, generation, nowMs).users;
  }

  // Lets go of every probe's users and of the reads running: for tests.
  public clear(): void {
    this.kept.clear();
    this.keptBytes = 0;
    this.running.clear();
    this.lastSweptAtMs = null;
  }

  // How many probes' users are kept: for tests.
  public getKeptProbeCount(): number {
    return this.kept.size;
  }

  // How many bytes of users are kept, as JSON: for tests.
  public getKeptBytes(): number {
    return this.keptBytes;
  }

  private startRead(
    key: string,
    generation: string | null,
    startedAtMs: number,
  ): RunningRead {
    let shared: SharedUsers | null = null;

    const read: RunningRead = {
      startedAtMs: startedAtMs,
      generation: generation,
      /*
       * Begun once the read is registered below, so a read that throws at
       * once still settles through the bookkeeping, and every request that
       * comes meanwhile waits for it.
       */
      users: Promise.resolve()
        .then(async (): Promise<ReadonlyArray<SnmpTrapReceiverUser>> => {
          // With the key itself: what is kept under a probe's ID is its own.
          shared = SnmpTrapReceiverUsersCache.toShared(
            await this.read(new ObjectID(key)),
          );
          return shared.users;
        })
        .then(
          (
            users: ReadonlyArray<SnmpTrapReceiverUser>,
          ): ReadonlyArray<SnmpTrapReceiverUser> => {
            this.finish(key, read, shared);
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
   * of their time - unless it failed, their time has passed, or a newer read
   * (or clear) took its place meanwhile, whose own outcome stands.
   */
  private finish(
    key: string,
    read: RunningRead,
    shared: SharedUsers | null,
  ): void {
    if (this.running.get(key) !== read) {
      return;
    }

    this.running.delete(key);

    if (!shared) {
      return;
    }

    const kept: KeptUsers = {
      startedAtMs: read.startedAtMs,
      generation: read.generation,
      keepForMs: shared.keepForMs,
      users: shared.users,
      bytes: shared.bytes,
    };
    const nowMs: number = this.now();

    if (!this.isCurrent(kept, nowMs)) {
      return;
    }

    this.keep(key, kept, nowMs);
  }

  private keep(key: string, users: KeptUsers, nowMs: number): void {
    this.forget(key);

    if (this.maxProbes < 1 || users.bytes > this.maxBytes) {
      return;
    }

    if (
      this.kept.size >= this.maxProbes ||
      this.keptBytes + users.bytes > this.maxBytes
    ) {
      // Users past their time go first, so none that still answers is let go of for them.
      this.letGoOfExpired(nowMs, true);
    }

    while (
      this.kept.size >= this.maxProbes ||
      this.keptBytes + users.bytes > this.maxBytes
    ) {
      const oldest: string | undefined = this.kept.oldestKey();

      if (oldest === undefined) {
        break;
      }

      this.forget(oldest);
    }

    this.kept.set(key, users);
    this.keptBytes += users.bytes;
  }

  private forget(key: string): void {
    const kept: KeptUsers | undefined = this.kept.get(key);

    if (kept) {
      this.keptBytes -= kept.bytes;
      this.kept.delete(key);
    }
  }

  /*
   * Lets go of the users past their time: a probe that stopped asking keeps
   * no passphrases here much past it. Every user kept is looked at, at most
   * once in SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS unless room is needed
   * now: their times differ, so the oldest kept is not always the first to
   * run out.
   */
  private letGoOfExpired(nowMs: number, isRoomNeeded: boolean): void {
    if (
      !isRoomNeeded &&
      this.lastSweptAtMs !== null &&
      nowMs >= this.lastSweptAtMs &&
      nowMs - this.lastSweptAtMs < this.sharedForMs
    ) {
      return;
    }

    this.lastSweptAtMs = nowMs;

    const expired: Array<string> = [];

    for (const [key, kept] of this.kept) {
      if (!this.isCurrent(kept, nowMs)) {
        expired.push(key);
      }
    }

    for (const key of expired) {
      this.forget(key);
    }
  }

  /*
   * Whether users read under one generation answer a request made under
   * another, at nowMs: for the time they were read for while the generation
   * stands; for the twenty seconds they are shared for, when there is none
   * to trust now; never, once it changed. A clock that went back answers
   * nothing: a fresh read is the safe side.
   */
  private answers(
    entry: {
      startedAtMs: number;
      generation: string | null;
      keepForMs: number;
    },
    generation: string | null,
    nowMs: number,
  ): boolean {
    const ageMs: number = nowMs - entry.startedAtMs;

    if (ageMs < 0) {
      return false;
    }

    if (generation === null) {
      return ageMs < this.sharedForMs;
    }

    return entry.generation === generation && ageMs < entry.keepForMs;
  }

  // Whether kept users still answer anyone: within their time, by the clock now.
  private isCurrent(kept: KeptUsers, nowMs: number): boolean {
    const ageMs: number = nowMs - kept.startedAtMs;
    const forMs: number =
      kept.generation === null
        ? this.sharedForMs
        : Math.max(kept.keepForMs, this.sharedForMs);

    return ageMs >= 0 && ageMs < forMs;
  }

  /*
   * The users as every request is handed them: one copy, as the probe reads
   * them (through JSON), frozen all the way down, with their size.
   */
  private static toShared(read: SnmpTrapReceiverUsersRead): SharedUsers {
    const json: string = JSON.stringify(read.users);

    return {
      users: SnmpTrapReceiverUsersCache.freeze(
        JSON.parse(json) as Array<SnmpTrapReceiverUser>,
      ),
      keepForMs: read.keepForMs,
      bytes: json.length,
    };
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
