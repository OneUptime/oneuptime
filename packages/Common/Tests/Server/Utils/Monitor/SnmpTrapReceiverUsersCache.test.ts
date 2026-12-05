import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import SnmpTrapReceiverUsersCache, {
  MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS,
  MAX_SNMP_TRAP_RECEIVER_USERS_KEPT_BYTES,
  SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS,
  SnmpTrapReceiverUsersRead,
} from "../../../../Server/Utils/Monitor/SnmpTrapReceiverUsersCache";
import logger from "../../../../Server/Utils/Logger";
import SnmpAuthProtocol from "../../../../Types/Monitor/SnmpMonitor/SnmpAuthProtocol";
import SnmpPrivProtocol from "../../../../Types/Monitor/SnmpMonitor/SnmpPrivProtocol";
import SnmpSecurityLevel from "../../../../Types/Monitor/SnmpMonitor/SnmpSecurityLevel";
import { SnmpTrapReceiverUser } from "../../../../Types/Probe/SnmpTrapReceiver";
import ObjectID from "../../../../Types/ObjectID";

/*
 * ONE READ OF A PROBE'S SNMPv3 USERS FOR ALL OF ITS REPLICAS.
 *
 * Every replica of a probe asks for its trap receiver's users every thirty
 * seconds, all at the same moment, and each read of them is up to 20,000
 * devices and 5,000 sites with their credentials decrypted. Within one App
 * process the requests for a probe now share one read: those that come
 * while it runs wait for it, its users answer for twenty seconds from its
 * start, a failure is kept for nobody, probes never answer for each other,
 * what is handed out is frozen, and the memory it takes is bounded. The
 * clock is the test's own, and every read is answered by hand.
 *
 * With a generation of what the users are read from (#12308), a read
 * answers for as long as that stands and the read's own time lasts: a
 * change is read again at once, and with no generation to trust, the
 * twenty seconds above hold.
 */

const PROBE_A: ObjectID = new ObjectID("11050000-0000-4000-8000-0000000000a1");
const PROBE_B: ObjectID = new ObjectID("11050000-0000-4000-8000-0000000000b1");
const PROBE_C: ObjectID = new ObjectID("11050000-0000-4000-8000-0000000000c1");
const PROJECT: string = "11050000-0000-4000-8000-0000000000d1";
const DEVICE: string = "11050000-0000-4000-8000-0000000000e1";
const SITE: string = "11050000-0000-4000-8000-0000000000f1";

const WINDOW_MS: number = SNMP_TRAP_RECEIVER_USERS_SHARED_FOR_MS;

const HOUR_MS: number = 60 * 60 * 1000;
const FIVE_MINUTES_MS: number = 5 * 60 * 1000;

// One read asked for, answered when a test says so.
interface ReadCall {
  probeId: string;
  resolve: (users: Array<SnmpTrapReceiverUser>) => void;
  reject: (error: unknown) => void;
}

let calls: Array<ReadCall>;
let nowMs: number;
// How long each read says it may be kept for, while its generation stands.
let readKeepForMs: number;

function read(probeId: ObjectID): Promise<SnmpTrapReceiverUsersRead> {
  return new Promise<SnmpTrapReceiverUsersRead>(
    (
      resolve: (read: SnmpTrapReceiverUsersRead) => void,
      reject: (error: unknown) => void,
    ): void => {
      const keepForMs: number = readKeepForMs;

      calls.push({
        probeId: probeId.toString(),
        resolve: (users: Array<SnmpTrapReceiverUser>): void => {
          resolve({ users: users, keepForMs: keepForMs });
        },
        reject: reject,
      });
    },
  );
}

function cache(options?: {
  sharedForMs?: number;
  maxProbes?: number;
  maxBytes?: number;
  generation?: (probeId: ObjectID) => Promise<string | null>;
}): SnmpTrapReceiverUsersCache {
  return new SnmpTrapReceiverUsersCache({
    read: read,
    now: (): number => {
      return nowMs;
    },
    ...options,
  });
}

// The generation of each probe's users, as a test sets it; null, none to trust.
let generations: Map<string, string | null>;

async function generationOf(probeId: ObjectID): Promise<string | null> {
  const generation: string | null | undefined = generations.get(
    probeId.toString(),
  );

  return generation === undefined ? "first" : generation;
}

// A probe's users, each probe's with its own passphrases.
function usersOf(
  probe: ObjectID,
  version: string = "1",
): Array<SnmpTrapReceiverUser> {
  const name: string = `${probe.toString().slice(-2)}-${version}`;

  return [
    {
      userName: `monitor-${name}`,
      securityLevel: SnmpSecurityLevel.AuthPriv,
      authProtocol: SnmpAuthProtocol.SHA,
      authKey: `auth-passphrase-${name}`,
      privProtocol: SnmpPrivProtocol.AES,
      privKey: `priv-passphrase-${name}`,
      addresses: ["10.20.0.5", "10.20.0.6"],
      heldBy: { projectIds: [PROJECT], deviceIds: [DEVICE], siteIds: [SITE] },
    },
  ];
}

function probeIdsRead(): Array<string> {
  return calls.map((call: ReadCall): string => {
    return call.probeId;
  });
}

/*
 * Lets every promise that can move, move: a read asked for is in `calls`.
 * A timer, not setImmediate, which this suite's jsdom does not have.
 */
async function settle(): Promise<void> {
  await new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, 0);
  });
}

// A probe's users asked for, read, and answered with `users`.
async function answered(
  users: SnmpTrapReceiverUsersCache,
  probe: ObjectID,
  answer: Array<SnmpTrapReceiverUser>,
): Promise<ReadonlyArray<SnmpTrapReceiverUser>> {
  const asked: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
    users.getUsers(probe);
  const readsBefore: number = calls.length;

  await settle();

  expect(calls.length).toBe(readsBefore + 1);
  calls[calls.length - 1]!.resolve(answer);

  return asked;
}

// What a request ended in: its users, or its error.
function outcome(
  asked: Promise<ReadonlyArray<SnmpTrapReceiverUser>>,
): Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error> {
  return asked.then(
    (
      users: ReadonlyArray<SnmpTrapReceiverUser>,
    ): ReadonlyArray<SnmpTrapReceiverUser> => {
      return users;
    },
    (error: Error): Error => {
      return error;
    },
  );
}

beforeEach(() => {
  calls = [];
  nowMs = Date.UTC(2026, 11, 2, 12, 0, 0);
  readKeepForMs = HOUR_MS;
  generations = new Map();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("the window", () => {
  test("is twenty seconds: under the thirty between a replica's asks, and within the 25 that keep a change reaching the probe within a minute", () => {
    expect(WINDOW_MS).toBe(20 * 1000);
    expect(WINDOW_MS).toBeLessThanOrEqual(25 * 1000);
    expect(WINDOW_MS).toBeLessThan(30 * 1000);
  });

  test("a probe's replicas asking every thirty seconds: one read an ask, each newer than the one before", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const startedAt: number = nowMs;

    for (let ask: number = 0; ask < 3; ask++) {
      const asked: Array<Promise<ReadonlyArray<SnmpTrapReceiverUser>>> = [];

      // Ten replicas, the last a second and a half behind the first.
      for (let replica: number = 0; replica < 10; replica++) {
        nowMs = startedAt + ask * 30 * 1000 + replica * 150;
        asked.push(users.getUsers(PROBE_A));

        if (replica === 0) {
          await settle();
          calls[ask]!.resolve(usersOf(PROBE_A, String(ask)));
        }
      }

      for (const answer of await Promise.all(asked)) {
        expect(answer).toEqual(usersOf(PROBE_A, String(ask)));
      }

      expect(calls).toHaveLength(ask + 1);
    }
  });
});

describe("requests for a probe while its users are read", () => {
  test("share that one read, and each is handed its users", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const asked: Array<Promise<ReadonlyArray<SnmpTrapReceiverUser>>> = [];

    for (let replica: number = 0; replica < 20; replica++) {
      asked.push(users.getUsers(PROBE_A));
    }

    await settle();

    expect(probeIdsRead()).toEqual([PROBE_A.toString()]);

    calls[0]!.resolve(usersOf(PROBE_A));

    const answers: Array<ReadonlyArray<SnmpTrapReceiverUser>> =
      await Promise.all(asked);

    for (const answer of answers) {
      expect(answer).toEqual(usersOf(PROBE_A));
      // One copy for all of them, frozen: nothing is copied per request.
      expect(answer).toBe(answers[0]);
    }

    expect(calls).toHaveLength(1);
  });

  test("a request that comes well into a slow read waits for it too", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const first: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    nowMs += WINDOW_MS - 1;

    const later: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();

    expect(calls).toHaveLength(1);

    calls[0]!.resolve(usersOf(PROBE_A));

    expect(await later).toBe(await first);
  });
});

describe("a read that fails", () => {
  test("fails every request waiting for it, each with its error", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const asked: Array<Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error>> =
      [];

    for (let replica: number = 0; replica < 5; replica++) {
      asked.push(outcome(users.getUsers(PROBE_A)));
    }

    await settle();

    const failure: Error = new Error("database unavailable");
    calls[0]!.reject(failure);

    for (const answer of await Promise.all(asked)) {
      expect(answer).toBe(failure);
    }

    expect(calls).toHaveLength(1);
    expect(users.getKeptProbeCount()).toBe(0);
  });

  test("is kept for nobody: the next request reads again, and is answered by that read", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const failed: Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error> =
      outcome(users.getUsers(PROBE_A));

    await settle();
    calls[0]!.reject(new Error("database unavailable"));
    expect(await failed).toBeInstanceOf(Error);

    // At once, well inside the window the read would have had.
    expect(await answered(users, PROBE_A, usersOf(PROBE_A))).toEqual(
      usersOf(PROBE_A),
    );
    expect(probeIdsRead()).toEqual([PROBE_A.toString(), PROBE_A.toString()]);
    expect(users.getKeptProbeCount()).toBe(1);
  });

  test("so is a read that throws before it is a promise at all", async () => {
    const readThatThrows: Mock<
      (probeId: ObjectID) => Promise<SnmpTrapReceiverUsersRead>
    > = jest.fn((): Promise<SnmpTrapReceiverUsersRead> => {
      throw new Error("no connection to read with");
    });
    const users: SnmpTrapReceiverUsersCache = new SnmpTrapReceiverUsersCache({
      read: readThatThrows,
      now: (): number => {
        return nowMs;
      },
    });

    const together: Array<
      Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error>
    > = [outcome(users.getUsers(PROBE_A)), outcome(users.getUsers(PROBE_A))];

    for (const answer of await Promise.all(together)) {
      expect((answer as Error).message).toBe("no connection to read with");
    }

    expect(readThatThrows).toHaveBeenCalledTimes(1);

    await expect(users.getUsers(PROBE_A)).rejects.toThrow(
      "no connection to read with",
    );
    expect(readThatThrows).toHaveBeenCalledTimes(2);
    expect(users.getKeptProbeCount()).toBe(0);
  });

  test("of one probe fails none of another's requests", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const a: Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error> = outcome(
      users.getUsers(PROBE_A),
    );
    const b: Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error> = outcome(
      users.getUsers(PROBE_B),
    );

    await settle();
    calls[0]!.reject(new Error("database unavailable"));
    calls[1]!.resolve(usersOf(PROBE_B));

    expect(await a).toBeInstanceOf(Error);
    expect(await b).toEqual(usersOf(PROBE_B));
    expect(await users.getUsers(PROBE_B)).toEqual(usersOf(PROBE_B));
    expect(calls).toHaveLength(2);
  });
});

describe("a finished read", () => {
  test("answers the probe's requests until twenty seconds after it began, then a new read does", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const first: ReadonlyArray<SnmpTrapReceiverUser> = await answered(
      users,
      PROBE_A,
      usersOf(PROBE_A, "old"),
    );

    nowMs += WINDOW_MS - 1;
    expect(await users.getUsers(PROBE_A)).toBe(first);
    expect(calls).toHaveLength(1);

    nowMs += 1;
    expect(await answered(users, PROBE_A, usersOf(PROBE_A, "new"))).toEqual(
      usersOf(PROBE_A, "new"),
    );
    expect(calls).toHaveLength(2);
  });

  test("counts its twenty seconds from when it began, not when it ended: a slow read answers only for what is left", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const startedAt: number = nowMs;
    const first: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    nowMs = startedAt + 15 * 1000;
    calls[0]!.resolve(usersOf(PROBE_A));
    await first;

    nowMs = startedAt + WINDOW_MS - 1;
    await users.getUsers(PROBE_A);
    expect(calls).toHaveLength(1);

    nowMs = startedAt + WINDOW_MS;
    await answered(users, PROBE_A, usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("slower than twenty seconds answers the requests that waited for it, and is not kept", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const startedAt: number = nowMs;
    const waited: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    nowMs = startedAt + WINDOW_MS + 5 * 1000;
    calls[0]!.resolve(usersOf(PROBE_A));

    expect(await waited).toEqual(usersOf(PROBE_A));
    expect(users.getKeptProbeCount()).toBe(0);

    await answered(users, PROBE_A, usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("still running twenty seconds after it began is not waited for: a new read starts, and the older never replaces it", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const startedAt: number = nowMs;
    const early: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    nowMs = startedAt + WINDOW_MS;

    const late: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    expect(calls).toHaveLength(2);

    calls[1]!.resolve(usersOf(PROBE_A, "new"));
    expect(await late).toEqual(usersOf(PROBE_A, "new"));

    // The older read ends last: its own requests get it, nobody else.
    calls[0]!.resolve(usersOf(PROBE_A, "old"));
    expect(await early).toEqual(usersOf(PROBE_A, "old"));

    nowMs = startedAt + WINDOW_MS + 1000;
    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("is not trusted once the clock went back: a fresh read answers", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();

    await answered(users, PROBE_A, usersOf(PROBE_A, "old"));

    nowMs -= 60 * 60 * 1000;
    expect(await answered(users, PROBE_A, usersOf(PROBE_A, "new"))).toEqual(
      usersOf(PROBE_A, "new"),
    );
    expect(calls).toHaveLength(2);
  });
});

describe("probes", () => {
  test("each is read with its own ID and handed its own users, never another's", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const a: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);
    const b: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_B);

    await settle();
    expect(probeIdsRead()).toEqual([PROBE_A.toString(), PROBE_B.toString()]);

    // Answered out of order.
    calls[1]!.resolve(usersOf(PROBE_B));
    calls[0]!.resolve(usersOf(PROBE_A));

    expect(await a).toEqual(usersOf(PROBE_A));
    expect(await b).toEqual(usersOf(PROBE_B));

    // And from what is kept: still each its own.
    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A));
    expect(await users.getUsers(PROBE_B)).toEqual(usersOf(PROBE_B));
    expect(calls).toHaveLength(2);
  });

  test("a probe whose users are kept, or being read, answers for no other: that one is read for itself", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();

    await answered(users, PROBE_A, usersOf(PROBE_A));

    const running: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_B);
    await settle();

    const c: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_C);
    await settle();

    expect(probeIdsRead()).toEqual([
      PROBE_A.toString(),
      PROBE_B.toString(),
      PROBE_C.toString(),
    ]);

    calls[1]!.resolve(usersOf(PROBE_B));
    calls[2]!.resolve(usersOf(PROBE_C));

    expect(await running).toEqual(usersOf(PROBE_B));
    expect(await c).toEqual(usersOf(PROBE_C));
  });

  test("the read is made with the ID its users are kept under, whatever becomes of the object a caller passed", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const passed: ObjectID = new ObjectID(PROBE_A.toString());
    const asked: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(passed);

    // The caller's own object, changed before the read begins.
    passed.id = PROBE_B.toString();

    await settle();
    expect(probeIdsRead()).toEqual([PROBE_A.toString()]);

    calls[0]!.resolve(usersOf(PROBE_A));
    expect(await asked).toEqual(usersOf(PROBE_A));

    // Probe B was never read, so nothing of it is kept.
    await answered(users, PROBE_B, usersOf(PROBE_B));
    expect(probeIdsRead()).toEqual([PROBE_A.toString(), PROBE_B.toString()]);
  });
});

describe("what each request is handed", () => {
  test("is frozen all the way down: no request can change what another is handed", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const handed: ReadonlyArray<SnmpTrapReceiverUser> = await answered(
      users,
      PROBE_A,
      usersOf(PROBE_A),
    );
    const user: SnmpTrapReceiverUser = handed[0]!;

    for (const part of [
      handed,
      user,
      user.addresses,
      user.heldBy,
      user.heldBy!.projectIds,
      user.heldBy!.deviceIds,
      user.heldBy!.siteIds,
    ]) {
      expect(part).toBeTruthy();
      expect(Object.isFrozen(part)).toBe(true);
    }

    const attempts: Array<() => void> = [
      (): void => {
        (handed as Array<SnmpTrapReceiverUser>).push(usersOf(PROBE_B)[0]!);
      },
      (): void => {
        (handed as Array<SnmpTrapReceiverUser>).length = 0;
      },
      (): void => {
        user.authKey = "a passphrase of the caller's choosing";
      },
      (): void => {
        delete user.privKey;
      },
      (): void => {
        user.addresses.push("192.0.2.1");
      },
      (): void => {
        user.heldBy!.projectIds.push("11050000-0000-4000-8000-0000000000ff");
      },
      (): void => {
        user.heldBy = { projectIds: [] };
      },
    ];

    for (const attempt of attempts) {
      expect(attempt).toThrow(TypeError);
    }

    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A));
  });

  test("is a copy: the read's own objects stay its own, and changing them changes nothing handed out", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const readUsers: Array<SnmpTrapReceiverUser> = usersOf(PROBE_A);
    const handed: ReadonlyArray<SnmpTrapReceiverUser> = await answered(
      users,
      PROBE_A,
      readUsers,
    );

    expect(Object.isFrozen(readUsers)).toBe(false);
    expect(Object.isFrozen(readUsers[0])).toBe(false);

    readUsers[0]!.authKey = "changed after the read";
    readUsers[0]!.addresses.push("192.0.2.1");
    readUsers.push(usersOf(PROBE_B)[0]!);

    expect(handed).toEqual(usersOf(PROBE_A));
    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A));
  });

  test("is what the probe is sent, as JSON carries it", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();
    const readUsers: Array<SnmpTrapReceiverUser> = [
      { ...usersOf(PROBE_A)[0]!, authProtocol: undefined },
    ];

    const handed: ReadonlyArray<SnmpTrapReceiverUser> = await answered(
      users,
      PROBE_A,
      readUsers,
    );

    expect(handed).toEqual(JSON.parse(JSON.stringify(readUsers)));
    expect(Object.keys(handed[0]!)).not.toContain("authProtocol");
  });
});

describe("memory", () => {
  test("at most maxProbes probes' users are kept, the oldest let go of first", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({ maxProbes: 2 });

    await answered(users, PROBE_A, usersOf(PROBE_A));
    await answered(users, PROBE_B, usersOf(PROBE_B));
    await answered(users, PROBE_C, usersOf(PROBE_C));

    expect(users.getKeptProbeCount()).toBe(2);

    // B and C still answer; A, the oldest, was let go of.
    expect(await users.getUsers(PROBE_B)).toEqual(usersOf(PROBE_B));
    expect(await users.getUsers(PROBE_C)).toEqual(usersOf(PROBE_C));
    expect(calls).toHaveLength(3);

    await answered(users, PROBE_A, usersOf(PROBE_A));
    expect(users.getKeptProbeCount()).toBe(2);

    // Now B is the oldest, and let go of for A.
    expect(await users.getUsers(PROBE_C)).toEqual(usersOf(PROBE_C));
    await answered(users, PROBE_B, usersOf(PROBE_B));
    expect(probeIdsRead()).toEqual([
      PROBE_A.toString(),
      PROBE_B.toString(),
      PROBE_C.toString(),
      PROBE_A.toString(),
      PROBE_B.toString(),
    ]);
  });

  test("users past their window are let go of before any that still answer", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({ maxProbes: 2 });
    const startedAt: number = nowMs;

    await answered(users, PROBE_A, usersOf(PROBE_A));

    nowMs = startedAt + 15 * 1000;
    await answered(users, PROBE_B, usersOf(PROBE_B));

    // A's twenty seconds are over, B's are not.
    nowMs = startedAt + WINDOW_MS + 1000;
    await answered(users, PROBE_C, usersOf(PROBE_C));

    expect(users.getKeptProbeCount()).toBe(2);
    expect(await users.getUsers(PROBE_B)).toEqual(usersOf(PROBE_B));
    expect(await users.getUsers(PROBE_C)).toEqual(usersOf(PROBE_C));
    expect(calls).toHaveLength(3);
  });

  test("a probe that stops asking keeps nothing past its window: its users are let go of at the next request", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();

    await answered(users, PROBE_A, usersOf(PROBE_A));
    expect(users.getKeptProbeCount()).toBe(1);

    nowMs += WINDOW_MS;

    // Any probe's request: here another probe's.
    const b: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_B);
    expect(users.getKeptProbeCount()).toBe(0);

    await settle();
    calls[1]!.resolve(usersOf(PROBE_B));
    await b;
    expect(users.getKeptProbeCount()).toBe(1);
  });

  test("by default the users of twenty thousand probes at most, and 64 MiB of them", async () => {
    expect(MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS).toBe(20000);
    expect(MAX_SNMP_TRAP_RECEIVER_USERS_KEPT_BYTES).toBe(64 * 1024 * 1024);

    const users: SnmpTrapReceiverUsersCache = cache();
    const probes: Array<ObjectID> = Array.from(
      { length: MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS + 1 },
      (_: unknown, index: number): ObjectID => {
        return new ObjectID(
          `11050000-0000-4000-8001-${String(index).padStart(12, "0")}`,
        );
      },
    );

    const asked: Array<Promise<ReadonlyArray<SnmpTrapReceiverUser>>> =
      probes.map(
        (probe: ObjectID): Promise<ReadonlyArray<SnmpTrapReceiverUser>> => {
          return users.getUsers(probe);
        },
      );

    await settle();

    for (const call of calls) {
      call.resolve([]);
    }

    await Promise.all(asked);

    expect(users.getKeptProbeCount()).toBe(
      MAX_PROBES_SHARING_SNMP_TRAP_RECEIVER_USERS,
    );

    // The last kept still answers; the first, the oldest, is read again.
    await users.getUsers(probes[probes.length - 1]!);
    expect(calls).toHaveLength(probes.length);

    await answered(users, probes[0]!, []);
    expect(calls).toHaveLength(probes.length + 1);
  });

  test("with room for none, only the reads running are shared", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({ maxProbes: 0 });
    const together: Array<Promise<ReadonlyArray<SnmpTrapReceiverUser>>> = [
      users.getUsers(PROBE_A),
      users.getUsers(PROBE_A),
    ];

    await settle();
    calls[0]!.resolve(usersOf(PROBE_A));
    await Promise.all(together);

    expect(users.getKeptProbeCount()).toBe(0);

    await answered(users, PROBE_A, usersOf(PROBE_A));
    expect(calls).toHaveLength(2);
  });

  test("clear lets go of everything, and a read begun before it keeps nothing", async () => {
    const users: SnmpTrapReceiverUsersCache = cache();

    await answered(users, PROBE_A, usersOf(PROBE_A));

    const running: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_B);
    await settle();

    users.clear();
    expect(users.getKeptProbeCount()).toBe(0);

    // Its own request still gets it; it is kept for nobody after.
    calls[1]!.resolve(usersOf(PROBE_B));
    expect(await running).toEqual(usersOf(PROBE_B));
    expect(users.getKeptProbeCount()).toBe(0);

    await answered(users, PROBE_A, usersOf(PROBE_A));
    await answered(users, PROBE_B, usersOf(PROBE_B));
    expect(calls).toHaveLength(4);
  });
});

describe("with a generation of what the users are read from (#12308)", () => {
  test("a read answers past twenty seconds while its generation stands, for the hour it gave, then a new read does", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const startedAt: number = nowMs;
    const first: ReadonlyArray<SnmpTrapReceiverUser> = await answered(
      users,
      PROBE_A,
      usersOf(PROBE_A, "old"),
    );

    // A probe's asks, thirty seconds apart: none reads.
    for (const atMs of [30 * 1000, 10 * 60 * 1000, HOUR_MS - 1]) {
      nowMs = startedAt + atMs;
      expect(await users.getUsers(PROBE_A)).toBe(first);
    }
    expect(calls).toHaveLength(1);

    nowMs = startedAt + HOUR_MS;
    expect(await answered(users, PROBE_A, usersOf(PROBE_A, "new"))).toEqual(
      usersOf(PROBE_A, "new"),
    );
    expect(calls).toHaveLength(2);
  });

  test("a new generation is read again at once, within the twenty seconds too, and the new read is kept under it", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });

    await answered(users, PROBE_A, usersOf(PROBE_A, "old"));

    generations.set(PROBE_A.toString(), "second");
    nowMs += 1000;
    expect(await answered(users, PROBE_A, usersOf(PROBE_A, "new"))).toEqual(
      usersOf(PROBE_A, "new"),
    );

    nowMs += 10 * 60 * 1000;
    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("another probe's new generation reads nothing of this one's", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });

    await answered(users, PROBE_A, usersOf(PROBE_A));
    await answered(users, PROBE_B, usersOf(PROBE_B));

    generations.set(PROBE_B.toString(), "second");
    nowMs += 60 * 1000;

    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A));
    await answered(users, PROBE_B, usersOf(PROBE_B, "new"));
    expect(probeIdsRead()).toEqual([
      PROBE_A.toString(),
      PROBE_B.toString(),
      PROBE_B.toString(),
    ]);
  });

  test("with none to trust now, a read answers for its twenty seconds only, as without generations", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const startedAt: number = nowMs;

    await answered(users, PROBE_A, usersOf(PROBE_A, "old"));

    generations.set(PROBE_A.toString(), null);
    nowMs = startedAt + WINDOW_MS - 1;
    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A, "old"));
    expect(calls).toHaveLength(1);

    nowMs = startedAt + WINDOW_MS;
    await answered(users, PROBE_A, usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("a read made with none to trust is read again once there is one", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });

    generations.set(PROBE_A.toString(), null);
    await answered(users, PROBE_A, usersOf(PROBE_A, "old"));

    generations.delete(PROBE_A.toString());
    nowMs += 1000;
    await answered(users, PROBE_A, usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("the generation is taken before the read begins: a change made while it runs is read again by the next request", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const asked: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    // The write lands while the read runs; the read may or may not see it.
    generations.set(PROBE_A.toString(), "second");
    calls[0]!.resolve(usersOf(PROBE_A, "old"));
    expect(await asked).toEqual(usersOf(PROBE_A, "old"));

    nowMs += 1000;
    await answered(users, PROBE_A, usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("a probe's replicas asking together under one generation share one read", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const asked: Array<Promise<ReadonlyArray<SnmpTrapReceiverUser>>> = [];

    for (let replica: number = 0; replica < 10; replica++) {
      asked.push(users.getUsers(PROBE_A));
    }

    await settle();
    expect(calls).toHaveLength(1);
    calls[0]!.resolve(usersOf(PROBE_A));

    for (const answer of await Promise.all(asked)) {
      expect(answer).toEqual(usersOf(PROBE_A));
    }
  });

  test("a read that holds a DNS name's answer answers for the five minutes it gave", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const startedAt: number = nowMs;

    readKeepForMs = FIVE_MINUTES_MS;
    await answered(users, PROBE_A, usersOf(PROBE_A, "old"));

    nowMs = startedAt + FIVE_MINUTES_MS - 1;
    await users.getUsers(PROBE_A);
    expect(calls).toHaveLength(1);

    nowMs = startedAt + FIVE_MINUTES_MS;
    await answered(users, PROBE_A, usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("a read slower than twenty seconds is kept under its generation, from when it began", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const startedAt: number = nowMs;
    const asked: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    nowMs = startedAt + WINDOW_MS + 5 * 1000;
    calls[0]!.resolve(usersOf(PROBE_A));
    await asked;

    expect(users.getKeptProbeCount()).toBe(1);
    nowMs = startedAt + 2 * 60 * 1000;
    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A));
    expect(calls).toHaveLength(1);
  });

  test("a read still running twenty seconds after it began is not waited for, under the same generation too", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const startedAt: number = nowMs;
    const early: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    nowMs = startedAt + WINDOW_MS;
    const late: Promise<ReadonlyArray<SnmpTrapReceiverUser>> =
      users.getUsers(PROBE_A);

    await settle();
    expect(calls).toHaveLength(2);

    calls[1]!.resolve(usersOf(PROBE_A, "new"));
    calls[0]!.resolve(usersOf(PROBE_A, "old"));
    expect(await late).toEqual(usersOf(PROBE_A, "new"));
    expect(await early).toEqual(usersOf(PROBE_A, "old"));

    nowMs = startedAt + 10 * 60 * 1000;
    expect(await users.getUsers(PROBE_A)).toEqual(usersOf(PROBE_A, "new"));
    expect(calls).toHaveLength(2);
  });

  test("a read that fails is kept for nobody under a generation either", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const failed: Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error> =
      outcome(users.getUsers(PROBE_A));

    await settle();
    calls[0]!.reject(new Error("connection reset"));
    expect(await failed).toEqual(new Error("connection reset"));

    nowMs += 1000;
    await answered(users, PROBE_A, usersOf(PROBE_A));
    expect(calls).toHaveLength(2);
  });

  test("users past their time are let go of within twenty seconds of it, whichever was kept first", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });
    const startedAt: number = nowMs;

    // A, for five minutes; B, kept after it, for the hour.
    readKeepForMs = FIVE_MINUTES_MS;
    await answered(users, PROBE_A, usersOf(PROBE_A));
    readKeepForMs = HOUR_MS;
    nowMs = startedAt + 1000;
    await answered(users, PROBE_B, usersOf(PROBE_B));

    nowMs = startedAt + FIVE_MINUTES_MS + WINDOW_MS;
    // Any probe's request: here B's, answered from what is kept.
    expect(await users.getUsers(PROBE_B)).toEqual(usersOf(PROBE_B));
    expect(users.getKeptProbeCount()).toBe(1);
  });

  test("at most maxBytes of users are kept, the oldest let go of first, and a read larger than all of it is shared only", async () => {
    const oneProbeBytes: number = JSON.stringify(usersOf(PROBE_A)).length;
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
      maxBytes: 2 * oneProbeBytes,
    });

    await answered(users, PROBE_A, usersOf(PROBE_A));
    await answered(users, PROBE_B, usersOf(PROBE_B));
    expect(users.getKeptBytes()).toBe(2 * oneProbeBytes);

    await answered(users, PROBE_C, usersOf(PROBE_C));
    expect(users.getKeptProbeCount()).toBe(2);
    expect(users.getKeptBytes()).toBe(2 * oneProbeBytes);

    // A, the oldest, went for C.
    expect(await users.getUsers(PROBE_B)).toEqual(usersOf(PROBE_B));
    expect(await users.getUsers(PROBE_C)).toEqual(usersOf(PROBE_C));
    await answered(users, PROBE_A, usersOf(PROBE_A));

    // A read larger than everything kept may be: its requests get it, nobody keeps it.
    const large: Array<SnmpTrapReceiverUser> = [
      ...usersOf(PROBE_A, "1"),
      ...usersOf(PROBE_A, "2"),
      ...usersOf(PROBE_A, "3"),
    ];
    generations.set(PROBE_A.toString(), "second");
    expect(await answered(users, PROBE_A, large)).toEqual(large);
    expect(users.getKeptBytes()).toBeLessThanOrEqual(2 * oneProbeBytes);
    await answered(users, PROBE_A, large);
  });

  test("clear lets go of what is kept, and its size", async () => {
    const users: SnmpTrapReceiverUsersCache = cache({
      generation: generationOf,
    });

    await answered(users, PROBE_A, usersOf(PROBE_A));
    users.clear();

    expect(users.getKeptProbeCount()).toBe(0);
    expect(users.getKeptBytes()).toBe(0);
  });
});

test("nothing is logged on the way: not the users, nor their passphrases", async () => {
  const levels: Array<"debug" | "info" | "warn" | "error"> = [
    "debug",
    "info",
    "warn",
    "error",
  ];
  const spies: Array<ReturnType<typeof jest.spyOn>> = levels.map(
    (level: "debug" | "info" | "warn" | "error") => {
      return jest.spyOn(logger, level).mockImplementation(() => {});
    },
  );

  const users: SnmpTrapReceiverUsersCache = cache({ maxProbes: 1 });

  // Shared, kept, let go of to make room, failed and read again.
  await answered(users, PROBE_A, usersOf(PROBE_A));
  await users.getUsers(PROBE_A);
  await answered(users, PROBE_B, usersOf(PROBE_B));

  const failed: Promise<ReadonlyArray<SnmpTrapReceiverUser> | Error> = outcome(
    users.getUsers(PROBE_C),
  );
  await settle();
  calls[2]!.reject(new Error("database unavailable"));
  await failed;

  for (const spy of spies) {
    expect(spy).not.toHaveBeenCalled();
  }
});
