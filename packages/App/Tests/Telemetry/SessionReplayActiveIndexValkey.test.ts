/*
 * THE FINALIZER'S INDEX OF A JOB'S TABS, WRITTEN IN ONE CALL, ON A REAL
 * VALKEY (#12294).
 *
 * Once a job's chunk rows have landed, the ingest worker lists its tabs for
 * the finalizer: every tab in the project's active set, the project in the
 * finalizer's project index, and the tabs a chunk ended in the ended set,
 * under one score. That was five commands awaited in turn, and is one
 * script now (SessionReplayActiveIndex), which runs the same commands in
 * the same order and goes on or stops where the awaited commands did.
 * SessionReplayIngestService.test.ts pins those stops through its own
 * stand-in for the script; here the script itself runs, through the same
 * cases. A command is made to fail as Valkey fails it: its key holds a
 * value of another type, or EXPIRE is given a TTL it refuses.
 *
 * It needs Valkey, as the other *Valkey suites do: CI's test-setup.sh
 * starts one and `npm test` exports its settings from config.env. Locally:
 *
 *   docker run -d --rm -p 16294:6379 valkey/valkey:9.1-alpine \
 *     valkey-server --requirepass please-change-this-to-random-value
 *   VALKEY_HOST=localhost VALKEY_PORT=16294 \
 *     VALKEY_PASSWORD=please-change-this-to-random-value \
 *     npx jest Tests/Telemetry/SessionReplayActiveIndexValkey.test.ts
 *
 * Every key it writes is its own, named for a project made up for it, and
 * is deleted afterwards. The finalizer's real project index is never
 * touched: each case names an index of its own.
 */

import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import ObjectID from "Common/Types/ObjectID";
import SessionReplayActiveIndex, {
  SessionReplayActiveIndexWrite,
} from "../../FeatureSet/Telemetry/Utils/SessionReplayActiveIndex";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.setTimeout(60_000);

const TTL_SECONDS: number = 6 * 60 * 60;

let client: ClientType;

const written: Array<string> = [];

interface Index {
  projectId: string;
  activeKey: string;
  projectsKey: string;
  endedKey: string;
}

// A project's keys, all of this suite's own.
function newIndex(): Index {
  const projectId: string = ObjectID.generate().toString();

  const index: Index = {
    projectId: projectId,
    activeKey: `test:replay-active-index:active:${projectId}`,
    projectsKey: `test:replay-active-index:projects:${projectId}`,
    endedKey: `test:replay-active-index:ended:${projectId}`,
  };

  written.push(index.activeKey, index.projectsKey, index.endedKey);

  return index;
}

async function record(
  index: Index,
  data: {
    score: number;
    activeMembers: Array<string>;
    endedMembers: Array<string>;
    ttlSeconds?: number | undefined;
  },
): Promise<SessionReplayActiveIndexWrite> {
  return await SessionReplayActiveIndex.record({
    client: client,
    activeKey: index.activeKey,
    projectsKey: index.projectsKey,
    endedKey: index.endedKey,
    projectId: index.projectId,
    score: data.score,
    ttlSeconds: data.ttlSeconds ?? TTL_SECONDS,
    activeMembers: data.activeMembers,
    endedMembers: data.endedMembers,
  });
}

// A sorted set as [member, score] pairs, by member.
async function membersOf(key: string): Promise<Array<[string, number]>> {
  const flat: Array<string> = await client.zrange(key, 0, -1, "WITHSCORES");
  const pairs: Array<[string, number]> = [];

  for (let i: number = 0; i + 1 < flat.length; i += 2) {
    pairs.push([flat[i]!, Number(flat[i + 1])]);
  }

  return pairs.sort((a: [string, number], b: [string, number]): number => {
    return a[0].localeCompare(b[0]);
  });
}

function commandsSent(
  sent: SpyInstance<ClientType["sendCommand"]>,
): Array<string> {
  return sent.mock.calls.map(
    (call: Parameters<ClientType["sendCommand"]>): string => {
      return String(call[0].name).toLowerCase();
    },
  );
}

beforeAll(async () => {
  await Redis.connect();
  client = Redis.getClient()!;
});

afterEach(() => {
  jest.restoreAllMocks();
});

afterAll(async () => {
  if (written.length > 0) {
    await client.del(...written);
  }

  await Redis.disconnect();
});

describe("a job's tabs, listed in one call", () => {
  test("the active tabs, the project and the ended tabs: one score, both TTLs, one command", async () => {
    const index: Index = newIndex();
    const score: number = 1_790_000_000_123;

    // Once, so the script is known to the server and the call is one EVALSHA.
    await record(newIndex(), {
      score: score,
      activeMembers: ["warm:tab"],
      endedMembers: [],
    });

    const sent: SpyInstance<ClientType["sendCommand"]> = jest.spyOn(
      client,
      "sendCommand",
    );

    const answer: SessionReplayActiveIndexWrite = await record(index, {
      score: score,
      activeMembers: ["s1:tab-1", "s1:tab-2", "s2:tab-1"],
      endedMembers: ["s1:tab-2"],
    });

    expect(commandsSent(sent)).toEqual(["evalsha"]);
    expect(answer).toEqual({
      isActiveRegistered: true,
      activeFailure: null,
      endedFailure: null,
    });

    expect(await membersOf(index.activeKey)).toEqual([
      ["s1:tab-1", score],
      ["s1:tab-2", score],
      ["s2:tab-1", score],
    ]);
    expect(await membersOf(index.endedKey)).toEqual([["s1:tab-2", score]]);
    expect(await client.smembers(index.projectsKey)).toEqual([index.projectId]);

    for (const key of [index.activeKey, index.endedKey]) {
      const ttl: number = await client.ttl(key);

      expect(ttl).toBeGreaterThan(TTL_SECONDS - 10);
      expect(ttl).toBeLessThanOrEqual(TTL_SECONDS);
    }
  });

  test("with no ended tab, the ended set is not written", async () => {
    const index: Index = newIndex();

    const answer: SessionReplayActiveIndexWrite = await record(index, {
      score: 1_790_000_000_000,
      activeMembers: ["s1:tab-1"],
      endedMembers: [],
    });

    expect(answer).toEqual({
      isActiveRegistered: true,
      activeFailure: null,
      endedFailure: null,
    });
    expect(await client.exists(index.endedKey)).toBe(0);
    expect(await client.smembers(index.projectsKey)).toEqual([index.projectId]);
  });

  test("a later job moves its tabs' score on, and adds the project again after the finalizer took it out", async () => {
    const index: Index = newIndex();

    await record(index, {
      score: 1_000,
      activeMembers: ["s1:tab-1"],
      endedMembers: [],
    });

    // The finalizer drained the project.
    await client.srem(index.projectsKey, index.projectId);

    await record(index, {
      score: 2_000,
      activeMembers: ["s1:tab-1"],
      endedMembers: [],
    });

    expect(await membersOf(index.activeKey)).toEqual([["s1:tab-1", 2_000]]);
    expect(await client.smembers(index.projectsKey)).toEqual([index.projectId]);
  });
});

describe("a command that fails stops the commands after it where the awaited commands stopped", () => {
  test("a failed active ZADD: no TTL, no project in the index, and no ended member without its active one", async () => {
    const index: Index = newIndex();

    await client.set(index.activeKey, "not a sorted set");

    const answer: SessionReplayActiveIndexWrite = await record(index, {
      score: 1_790_000_000_000,
      activeMembers: ["s1:tab-1"],
      endedMembers: ["s1:tab-1"],
    });

    expect(answer.isActiveRegistered).toBe(false);
    expect(answer.activeFailure?.message).toContain("WRONGTYPE");
    expect(answer.endedFailure).toBeNull();

    // Its EXPIRE was not attempted: the string it could not write has none.
    expect(await client.ttl(index.activeKey)).toBe(-1);
    expect(await client.exists(index.projectsKey)).toBe(0);
    expect(await client.exists(index.endedKey)).toBe(0);
  });

  test("a failed active EXPIRE skips the SADD after it, and the ended tabs are still listed", async () => {
    const index: Index = newIndex();

    /*
     * A TTL EXPIRE refuses. The ended set's EXPIRE is given the same one,
     * so it fails too: the case below of an ended EXPIRE that fails.
     */
    const answer: SessionReplayActiveIndexWrite = await record(index, {
      score: 1_790_000_000_000,
      activeMembers: ["s1:tab-1"],
      endedMembers: ["s1:tab-1"],
      ttlSeconds: 1.5,
    });

    expect(answer.isActiveRegistered).toBe(true);
    expect(answer.activeFailure?.message).toContain("not an integer");
    expect(answer.endedFailure?.message).toContain("not an integer");

    expect(await membersOf(index.activeKey)).toEqual([
      ["s1:tab-1", 1_790_000_000_000],
    ]);
    expect(await client.exists(index.projectsKey)).toBe(0);
    expect(await membersOf(index.endedKey)).toEqual([
      ["s1:tab-1", 1_790_000_000_000],
    ]);
    expect(await client.ttl(index.endedKey)).toBe(-1);
  });

  test("a failed SADD does not stop the ended tabs", async () => {
    const index: Index = newIndex();

    await client.set(index.projectsKey, "not a set");

    const answer: SessionReplayActiveIndexWrite = await record(index, {
      score: 1_790_000_000_000,
      activeMembers: ["s1:tab-1", "s1:tab-2"],
      endedMembers: ["s1:tab-2"],
    });

    expect(answer.isActiveRegistered).toBe(true);
    expect(answer.activeFailure?.message).toContain("WRONGTYPE");
    expect(answer.endedFailure).toBeNull();

    expect(await membersOf(index.endedKey)).toEqual([
      ["s1:tab-2", 1_790_000_000_000],
    ]);
    expect(await client.ttl(index.endedKey)).toBeGreaterThan(TTL_SECONDS - 10);
    expect(await client.ttl(index.activeKey)).toBeGreaterThan(TTL_SECONDS - 10);
  });

  test("a failed ended ZADD skips its EXPIRE, and the active tabs stand", async () => {
    const index: Index = newIndex();

    await client.set(index.endedKey, "not a sorted set");

    const answer: SessionReplayActiveIndexWrite = await record(index, {
      score: 1_790_000_000_000,
      activeMembers: ["s1:tab-1"],
      endedMembers: ["s1:tab-1"],
    });

    expect(answer).toEqual({
      isActiveRegistered: true,
      activeFailure: null,
      endedFailure: expect.any(Error),
    });
    expect(answer.endedFailure?.message).toContain("WRONGTYPE");

    // Its EXPIRE was not attempted: the string it could not write has none.
    expect(await client.ttl(index.endedKey)).toBe(-1);
    expect(await membersOf(index.activeKey)).toEqual([
      ["s1:tab-1", 1_790_000_000_000],
    ]);
    expect(await client.smembers(index.projectsKey)).toEqual([index.projectId]);
  });
});

describe("the script's text crosses the wire once per server", () => {
  test("after a SCRIPT FLUSH it is sent once more, then run by its SHA", async () => {
    const index: Index = newIndex();

    await record(index, {
      score: 1,
      activeMembers: ["s1:tab-1"],
      endedMembers: [],
    });
    await client.script("FLUSH");

    const sent: SpyInstance<ClientType["sendCommand"]> = jest.spyOn(
      client,
      "sendCommand",
    );

    await record(index, {
      score: 2,
      activeMembers: ["s1:tab-1"],
      endedMembers: [],
    });
    await record(index, {
      score: 3,
      activeMembers: ["s1:tab-1"],
      endedMembers: [],
    });

    expect(commandsSent(sent)).toEqual(["evalsha", "eval", "evalsha"]);
    expect(await membersOf(index.activeKey)).toEqual([["s1:tab-1", 3]]);
  });
});

describe("a call that fails as a whole", () => {
  test("throws, so the worker logs the registration as lost, as a ZADD that threw was", async () => {
    const failing: ClientType = {
      evalsha: async (): Promise<unknown> => {
        throw new Error("Connection is closed.");
      },
    } as unknown as ClientType;

    await expect(
      SessionReplayActiveIndex.record({
        client: failing,
        activeKey: "unused",
        projectsKey: "unused",
        endedKey: "unused",
        projectId: "unused",
        score: 1,
        ttlSeconds: TTL_SECONDS,
        activeMembers: ["s1:tab-1"],
        endedMembers: [],
      }),
    ).rejects.toThrow("Connection is closed.");
  });

  test("an answer that is not the script's throws rather than being read as a registration", async () => {
    const odd: ClientType = {
      evalsha: async (): Promise<unknown> => {
        return "OK";
      },
    } as unknown as ClientType;

    await expect(
      SessionReplayActiveIndex.record({
        client: odd,
        activeKey: "unused",
        projectsKey: "unused",
        endedKey: "unused",
        projectId: "unused",
        score: 1,
        ttlSeconds: TTL_SECONDS,
        activeMembers: ["s1:tab-1"],
        endedMembers: [],
      }),
    ).rejects.toThrow("answered");
  });
});
