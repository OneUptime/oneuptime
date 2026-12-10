import { AwarenessEntry } from "../../../../Server/Utils/Realtime/PostmortemAwareness";
import PostmortemAwarenessOwnershipStore, {
  CLAIM_AWARENESS_CLIENTS_SCRIPT,
  MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT,
  POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX,
  POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS,
  POSTMORTEM_AWARENESS_CLAIM_TTL_MS,
  REFRESH_AWARENESS_CLIENTS_SCRIPT,
  RELEASE_AWARENESS_CLIENTS_SCRIPT,
} from "../../../../Server/Utils/Realtime/PostmortemAwarenessOwnership";
import logger from "../../../../Server/Utils/Logger";
import RealtimeUtil from "../../../../Utils/Realtime";
import FakePostmortemAwarenessValkey, {
  FakeAwarenessValkeyEvalCall,
} from "../../TestingUtils/Redis/FakePostmortemAwarenessValkey";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * POSTMORTEM CURSOR OWNERSHIP ACROSS APP SERVERS (#12109).
 *
 * Two (or more) independent PostmortemAwarenessOwnershipStore instances
 * simulate separate App servers behind the Socket.IO cluster adapter sharing
 * one Valkey. Covers cross-server rejection, atomic concurrent claim races,
 * TTL renewal on awareness updates and periodic refresh, owner-checked
 * release, abrupt server crash TTL expiry, Valkey restart recovery,
 * multi-clientId partial acceptance, multi-room isolation, Redis Cluster
 * hash-tag compliance, and graceful fallback when Valkey is down or failing.
 */

const TENANT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const INCIDENT_A: string = "bbbbbbbb-bbbb-4bbb-8bbb-000000000001";
const INCIDENT_B: string = "bbbbbbbb-bbbb-4bbb-8bbb-000000000002";

const ROOM_A: string = RealtimeUtil.getPostmortemDocumentRoomId(
  TENANT_ID,
  INCIDENT_A,
);
const ROOM_B: string = RealtimeUtil.getPostmortemDocumentRoomId(
  TENANT_ID,
  INCIDENT_B,
);

const NOW: number = Date.parse("2026-12-10T06:00:00.000Z");

const activeEntry: (
  clientId: number,
  clock?: number,
  cursor?: number,
) => AwarenessEntry = (
  clientId: number,
  clock: number = 1,
  cursor: number = 0,
): AwarenessEntry => {
  return {
    clientId: clientId,
    clock: clock,
    state: { cursor: cursor },
  };
};

const leavingEntry: (clientId: number, clock?: number) => AwarenessEntry = (
  clientId: number,
  clock: number = 2,
): AwarenessEntry => {
  return {
    clientId: clientId,
    clock: clock,
    state: null,
  };
};

const flushMicrotasks: () => Promise<void> = async (): Promise<void> => {
  for (let index: number = 0; index < 10; index++) {
    await Promise.resolve();
  }
};

describe("PostmortemAwarenessOwnershipStore", () => {
  let valkey: FakePostmortemAwarenessValkey;
  let stores: Array<PostmortemAwarenessOwnershipStore>;

  const createStore: (options?: {
    connected?: () => boolean;
    ttlMs?: number;
    refreshIntervalMs?: number;
    keyPrefix?: string;
  }) => PostmortemAwarenessOwnershipStore = (
    options: {
      connected?: () => boolean;
      ttlMs?: number;
      refreshIntervalMs?: number;
      keyPrefix?: string;
    } = {},
  ): PostmortemAwarenessOwnershipStore => {
    const store: PostmortemAwarenessOwnershipStore =
      new PostmortemAwarenessOwnershipStore({
        getClient: () => {
          if (options.connected && !options.connected()) {
            return null;
          }

          return valkey;
        },
        ttlMs: options.ttlMs,
        refreshIntervalMs: options.refreshIntervalMs,
        keyPrefix: options.keyPrefix,
      });
    stores.push(store);
    return store;
  };

  beforeEach(() => {
    jest.useFakeTimers({ now: NOW, doNotFake: ["nextTick", "setImmediate"] });
    valkey = new FakePostmortemAwarenessValkey();
    stores = [];

    for (const level of ["debug", "info", "warn", "error"] as const) {
      jest.spyOn(logger, level).mockImplementation((() => {
        return undefined;
      }) as never);
    }
  });

  afterEach(() => {
    for (const store of stores) {
      store.reset();
    }

    stores = [];
    jest.useRealTimers();
    jest.restoreAllMocks();
  });

  test("keys carry a {roomId} hash tag so every multi-key room script hashes to one cluster slot", () => {
    const store: PostmortemAwarenessOwnershipStore = createStore();
    const key: string = store.getClaimKey(ROOM_A, 42);

    expect(key).toBe(`${POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX}:{${ROOM_A}}:42`);
  });

  test("refuses a page on App server B from moving or removing a cursor owned by App server A", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    const claimedByA: Array<AwarenessEntry> = await serverA.claim(
      ROOM_A,
      "socket-a",
      [activeEntry(7, 1, 10)],
    );
    expect(claimedByA).toEqual([activeEntry(7, 1, 10)]);
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-a",
    );

    // Server B tries to move client 7.
    const moveAttempt: Array<AwarenessEntry> = await serverB.claim(
      ROOM_A,
      "socket-b",
      [activeEntry(7, 2, 99)],
    );
    expect(moveAttempt).toEqual([]);
    expect(serverB.getLocalSpeaker(ROOM_A, 7)).toBeUndefined();

    // Server B tries to announce client 7 left (state: null).
    const leaveAttempt: Array<AwarenessEntry> = await serverB.claim(
      ROOM_A,
      "socket-b",
      [leavingEntry(7, 3)],
    );
    expect(leaveAttempt).toEqual([]);
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-a",
    );
    expect(serverA.getLocalSpeaker(ROOM_A, 7)).toBe("socket-a");
  });

  test("renews owner TTL on subsequent awareness updates from the same socket", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore({
      ttlMs: 10_000,
      refreshIntervalMs: 0,
    });
    const serverB: PostmortemAwarenessOwnershipStore = createStore({
      ttlMs: 10_000,
      refreshIntervalMs: 0,
    });

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);
    expect(
      valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.expiresAtMs,
    ).toBe(NOW + 10_000);

    // Advance 7s (still alive), owner sends another cursor move -> TTL resets to +10s.
    jest.advanceTimersByTime(7_000);
    const renewed: Array<AwarenessEntry> = await serverA.claim(
      ROOM_A,
      "socket-a",
      [activeEntry(7, 2, 5)],
    );
    expect(renewed).toEqual([activeEntry(7, 2, 5)]);
    expect(
      valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.expiresAtMs,
    ).toBe(NOW + 17_000);

    // Past original 10s expiry, Server B is still refused because TTL was renewed.
    jest.advanceTimersByTime(6_000);
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 3, 9)]),
    ).resolves.toEqual([]);
  });

  test("releases ownership immediately when the owning socket sends state: null", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);
    const left: Array<AwarenessEntry> = await serverA.claim(
      ROOM_A,
      "socket-a",
      [leavingEntry(7, 2)],
    );

    expect(left).toEqual([leavingEntry(7, 2)]);
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))).toBeNull();
    expect(serverA.getLocalSpeaker(ROOM_A, 7)).toBeUndefined();
    expect(serverA.hasActiveRefreshTimer()).toBe(false);

    // Now a page on Server B can claim client 7.
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 3, 2)]),
    ).resolves.toEqual([activeEntry(7, 3, 2)]);
    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-b",
    );
  });

  test("releases ownership on disconnect/leave so another App server can claim the client id", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    await serverA.claim(ROOM_A, "socket-a", [
      activeEntry(7, 1, 1),
      activeEntry(8, 1, 2),
    ]);
    await serverA.release(ROOM_A, "socket-a", [7, 8]);

    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))).toBeNull();
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 8))).toBeNull();
    expect(serverA.hasActiveRefreshTimer()).toBe(false);

    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 2, 3)]),
    ).resolves.toEqual([activeEntry(7, 2, 3)]);
  });

  test("concurrent claim race between two App servers awards ownership to exactly one socket", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    // Hold both eval calls at a barrier until both have entered Valkey concurrently.
    const releases: Array<() => void> = [];
    valkey.beforeEval = async (): Promise<void> => {
      await new Promise<void>((resolve: () => void): void => {
        releases.push(resolve);

        if (releases.length === 2) {
          // Release both in the same turn to exercise atomic script ordering.
          for (const release of releases) {
            release();
          }
        }
      });
    };

    const [resultA, resultB]: [Array<AwarenessEntry>, Array<AwarenessEntry>] =
      await Promise.all([
        serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]),
        serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 1, 2)]),
      ]);

    expect(resultA.length + resultB.length).toBe(1);

    const winnerSocket: string = resultA.length === 1 ? "socket-a" : "socket-b";
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      winnerSocket,
    );
  });

  test("owner-checked release never deletes a claim now held by another socket", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore({
      ttlMs: 10_000,
      refreshIntervalMs: 0,
    });
    const serverB: PostmortemAwarenessOwnershipStore = createStore({
      ttlMs: 10_000,
      refreshIntervalMs: 0,
    });
    const serverC: PostmortemAwarenessOwnershipStore = createStore({
      ttlMs: 10_000,
      refreshIntervalMs: 0,
    });

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);

    // Simulate Server A partitioned past TTL; Server B legitimately takes over client 7.
    jest.advanceTimersByTime(10_001);
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 2, 2)]),
    ).resolves.toEqual([activeEntry(7, 2, 2)]);

    // Server A's stale disconnect release arrives late -> must NOT delete socket-b's claim.
    await serverA.release(ROOM_A, "socket-a", [7]);

    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-b",
    );
    await expect(
      serverC.claim(ROOM_A, "socket-c", [activeEntry(7, 3, 3)]),
    ).resolves.toEqual([]);
  });

  test("abrupt App server crash expires claims automatically after TTL so client ids are never stuck", async () => {
    const crashedServer: PostmortemAwarenessOwnershipStore = createStore({
      refreshIntervalMs: 0,
    });
    const healthyServer: PostmortemAwarenessOwnershipStore = createStore({
      refreshIntervalMs: 0,
    });

    await crashedServer.claim(ROOM_A, "socket-crashed", [activeEntry(7, 1, 1)]);

    // 1ms before TTL: still held by the crashed socket.
    jest.advanceTimersByTime(POSTMORTEM_AWARENESS_CLAIM_TTL_MS - 1);
    await expect(
      healthyServer.claim(ROOM_A, "socket-reconnected", [activeEntry(7, 2, 1)]),
    ).resolves.toEqual([]);

    // At TTL: key expires automatically without any release call from crashedServer.
    jest.advanceTimersByTime(1);
    await expect(
      healthyServer.claim(ROOM_A, "socket-reconnected", [activeEntry(7, 3, 1)]),
    ).resolves.toEqual([activeEntry(7, 3, 1)]);
    expect(
      valkey.getLiveEntry(healthyServer.getClaimKey(ROOM_A, 7))?.value,
    ).toBe("socket-reconnected");
  });

  test("periodic refresh keeps live connected sockets' claims alive past TTL even without client updates", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);
    expect(serverA.hasActiveRefreshTimer()).toBe(true);

    // Advance 5x the TTL with ZERO awareness updates from socket-a (e.g. backgrounded tab).
    for (let step: number = 0; step < 15; step++) {
      jest.advanceTimersByTime(POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS);
      await flushMicrotasks();
    }

    // Server A's claim is still live in Valkey; Server B is still refused.
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-a",
    );
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 2, 2)]),
    ).resolves.toEqual([]);

    // Once socket-a leaves, refresh timer stops so idle servers do no background work.
    await serverA.release(ROOM_A, "socket-a", [7]);
    expect(serverA.hasActiveRefreshTimer()).toBe(false);
  });

  test("re-establishes unclaimed local sockets in Valkey after a Valkey restart", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);

    // Valkey restarts and loses all ephemeral keys.
    valkey.flushAll();
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))).toBeNull();

    // Next refresh tick re-claims socket-a in Valkey.
    jest.advanceTimersByTime(POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS);
    await flushMicrotasks();

    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-a",
    );
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 2, 2)]),
    ).resolves.toEqual([]);
  });

  test("refresh never overwrites a remote owner and forgets the lost claim locally", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore({
      ttlMs: 10_000,
      refreshIntervalMs: 0,
    });
    const serverB: PostmortemAwarenessOwnershipStore = createStore({
      ttlMs: 10_000,
      refreshIntervalMs: 0,
    });

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);

    // Claim expires and Server B takes over client 7.
    jest.advanceTimersByTime(10_001);
    await serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 2, 2)]);

    // Server A runs refresh -> must NOT overwrite socket-b and drops local record.
    await serverA.refresh();

    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-b",
    );
    expect(serverA.getLocalSpeaker(ROOM_A, 7)).toBeUndefined();
  });

  test("refresh skips keys with an in-flight leave so a leaving claim is never resurrected", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore({
      refreshIntervalMs: 0,
    });

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);

    // Pause the leaving claim in flight.
    let resumeLeave: (() => void) | null = null;
    valkey.beforeEval = async (
      call: FakeAwarenessValkeyEvalCall,
    ): Promise<void> => {
      if (call.script === CLAIM_AWARENESS_CLIENTS_SCRIPT) {
        await new Promise<void>((resolve: () => void): void => {
          resumeLeave = resolve;
        });
      }
    };

    const leavePromise: Promise<Array<AwarenessEntry>> = serverA.claim(
      ROOM_A,
      "socket-a",
      [leavingEntry(7, 2)],
    );
    await flushMicrotasks();

    // Refresh runs while leave is in flight -> must NOT issue a refresh eval for key 7.
    const evalsBeforeRefresh: number = valkey.evals.length;
    await serverA.refresh();
    expect(
      valkey.evals
        .slice(evalsBeforeRefresh)
        .filter((call: FakeAwarenessValkeyEvalCall): boolean => {
          return call.script === REFRESH_AWARENESS_CLIENTS_SCRIPT;
        }),
    ).toEqual([]);

    resumeLeave!();
    await leavePromise;

    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))).toBeNull();
    expect(serverA.getLocalSpeaker(ROOM_A, 7)).toBeUndefined();
  });

  test("handles multi-clientId batch updates atomically with partial acceptance", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);
    await serverB.claim(ROOM_A, "socket-b", [activeEntry(9, 1, 2)]);

    const evalsBefore: number = valkey.evals.length;
    const kept: Array<AwarenessEntry> = await serverB.claim(
      ROOM_A,
      "socket-b",
      [activeEntry(7, 2, 10), activeEntry(8, 1, 20), activeEntry(9, 2, 30)],
    );

    // One atomic eval checked all three entries.
    expect(valkey.evals.length - evalsBefore).toBe(1);
    expect(kept).toEqual([activeEntry(8, 1, 20), activeEntry(9, 2, 30)]);
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-a",
    );
    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_A, 8))?.value).toBe(
      "socket-b",
    );
    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_A, 9))?.value).toBe(
      "socket-b",
    );
  });

  test("handles duplicate clientIds within a single batch in entry order", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    // Claim then leave in the same batch -> ends released everywhere.
    const seqA: Array<AwarenessEntry> = await serverA.claim(
      ROOM_A,
      "socket-a",
      [activeEntry(7, 1, 1), leavingEntry(7, 2)],
    );
    expect(seqA).toEqual([activeEntry(7, 1, 1), leavingEntry(7, 2)]);
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))).toBeNull();
    expect(serverA.getLocalSpeaker(ROOM_A, 7)).toBeUndefined();

    // Now serverA holds 7; serverB sends [leave 7, active 7] -> both refused.
    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 3, 1)]);
    const seqB: Array<AwarenessEntry> = await serverB.claim(
      ROOM_A,
      "socket-b",
      [leavingEntry(7, 4), activeEntry(7, 5, 2)],
    );
    expect(seqB).toEqual([]);
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-a",
    );
  });

  test("isolates clientId ownership across different postmortem rooms", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();
    const serverB: PostmortemAwarenessOwnershipStore = createStore();

    await expect(
      serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]),
    ).resolves.toEqual([activeEntry(7, 1, 1)]);
    await expect(
      serverB.claim(ROOM_B, "socket-b", [activeEntry(7, 1, 2)]),
    ).resolves.toEqual([activeEntry(7, 1, 2)]);

    // Releasing room A leaves room B untouched.
    await serverA.release(ROOM_A, "socket-a", [7]);
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))).toBeNull();
    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_B, 7))?.value).toBe(
      "socket-b",
    );

    // Refreshing multi-room local claims issues separate same-slot evals per room.
    await serverB.claim(ROOM_A, "socket-b", [activeEntry(8, 1, 3)]);
    await serverB.refresh();
    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_A, 8))?.value).toBe(
      "socket-b",
    );
    expect(valkey.getLiveEntry(serverB.getClaimKey(ROOM_B, 7))?.value).toBe(
      "socket-b",
    );
  });

  test("chunks large release and refresh batches past MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT", async () => {
    const store: PostmortemAwarenessOwnershipStore = createStore({
      refreshIntervalMs: 0,
    });
    const total: number = MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT + 25;
    const clientIds: Array<number> = [];

    for (let clientId: number = 1; clientId <= total; clientId++) {
      clientIds.push(clientId);
      await store.claim(ROOM_A, "socket-big", [activeEntry(clientId, 1, 0)]);
    }

    const evalsBeforeRefresh: number = valkey.evals.length;
    await store.refresh();
    const refreshCalls: Array<FakeAwarenessValkeyEvalCall> = valkey.evals
      .slice(evalsBeforeRefresh)
      .filter((call: FakeAwarenessValkeyEvalCall): boolean => {
        return call.script === REFRESH_AWARENESS_CLIENTS_SCRIPT;
      });
    expect(refreshCalls).toHaveLength(2);
    expect(refreshCalls[0]!.keys).toHaveLength(
      MAX_AWARENESS_CLAIM_KEYS_PER_SCRIPT,
    );
    expect(refreshCalls[1]!.keys).toHaveLength(25);

    const evalsBeforeRelease: number = valkey.evals.length;
    await store.release(ROOM_A, "socket-big", clientIds);
    const releaseCalls: Array<FakeAwarenessValkeyEvalCall> = valkey.evals
      .slice(evalsBeforeRelease)
      .filter((call: FakeAwarenessValkeyEvalCall): boolean => {
        return call.script === RELEASE_AWARENESS_CLIENTS_SCRIPT;
      });
    expect(releaseCalls).toHaveLength(2);
    expect(valkey.getLiveEntries().size).toBe(0);
  });

  test("short-circuits same-server spoofing locally without hitting Valkey", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();

    await serverA.claim(ROOM_A, "socket-1", [activeEntry(7, 1, 1)]);
    const evalsBefore: number = valkey.evals.length;

    const spoof: Array<AwarenessEntry> = await serverA.claim(
      ROOM_A,
      "socket-2",
      [activeEntry(7, 2, 2)],
    );

    expect(spoof).toEqual([]);
    expect(valkey.evals.length).toBe(evalsBefore);
  });

  test("falls back gracefully to in-memory ownership when Valkey is disconnected", async () => {
    let connected: boolean = false;
    const serverA: PostmortemAwarenessOwnershipStore = createStore({
      connected: (): boolean => {
        return connected;
      },
    });

    await expect(
      serverA.claim(ROOM_A, "socket-1", [activeEntry(7, 1, 1)]),
    ).resolves.toEqual([activeEntry(7, 1, 1)]);
    await expect(
      serverA.claim(ROOM_A, "socket-2", [activeEntry(7, 2, 2)]),
    ).resolves.toEqual([]);
    expect(valkey.evals).toEqual([]);
    expect(logger.error).not.toHaveBeenCalled();

    // Once Valkey reconnects, refresh syncs the locally held claim into Valkey.
    connected = true;
    await serverA.refresh();
    expect(valkey.getLiveEntry(serverA.getClaimKey(ROOM_A, 7))?.value).toBe(
      "socket-1",
    );

    // Disconnecting again still releases locally without throwing or logging errors.
    connected = false;
    await serverA.release(ROOM_A, "socket-1", [7]);
    expect(serverA.getLocalSpeaker(ROOM_A, 7)).toBeUndefined();
    expect(logger.error).not.toHaveBeenCalled();
  });

  test("falls back gracefully when Valkey throws or returns a malformed reply, preserving local mutual exclusion", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = createStore();

    // Two sockets race locally while Valkey throws an error.
    valkey.beforeEval = async (): Promise<void> => {
      throw new Error("Valkey connection timed out");
    };

    const [first, second]: [Array<AwarenessEntry>, Array<AwarenessEntry>] =
      await Promise.all([
        serverA.claim(ROOM_A, "socket-1", [activeEntry(7, 1, 1)]),
        serverA.claim(ROOM_A, "socket-2", [activeEntry(7, 1, 2)]),
      ]);

    expect(first.length + second.length).toBe(1);
    expect(logger.error).toHaveBeenCalled();

    // Release errors are logged and never throw.
    await expect(
      serverA.release(ROOM_A, first.length === 1 ? "socket-1" : "socket-2", [
        7,
      ]),
    ).resolves.toBeUndefined();

    // Malformed reply also falls back cleanly.
    valkey.beforeEval = null;
    valkey.nextReply = { hasValue: true, value: "not-an-array" };

    await expect(
      serverA.claim(ROOM_A, "socket-3", [activeEntry(8, 1, 1)]),
    ).resolves.toEqual([activeEntry(8, 1, 1)]);
    expect(serverA.getLocalSpeaker(ROOM_A, 8)).toBe("socket-3");
  });

  test("reset() stops timers, clears state and discards stale in-flight claims", async () => {
    const store: PostmortemAwarenessOwnershipStore = createStore();

    let resumeClaim: (() => void) | null = null;
    valkey.beforeEval = async (): Promise<void> => {
      await new Promise<void>((resolve: () => void): void => {
        resumeClaim = resolve;
      });
    };

    const pending: Promise<Array<AwarenessEntry>> = store.claim(
      ROOM_A,
      "socket-stale",
      [activeEntry(7, 1, 1)],
    );
    await flushMicrotasks();

    store.reset();
    resumeClaim!();

    await expect(pending).resolves.toEqual([]);
    expect(store.getLocalSpeaker(ROOM_A, 7)).toBeUndefined();
    expect(store.hasActiveRefreshTimer()).toBe(false);
  });
});
