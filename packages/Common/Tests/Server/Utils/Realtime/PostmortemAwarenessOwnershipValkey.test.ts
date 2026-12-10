import {
  AwarenessEntry,
  writeAwarenessUpdate,
} from "../../../../Server/Utils/Realtime/PostmortemAwareness";
import PostmortemAwarenessOwnershipStore from "../../../../Server/Utils/Realtime/PostmortemAwarenessOwnership";
import type PostmortemCollaborationType from "../../../../Server/Utils/Realtime/PostmortemCollaboration";
import type { PostmortemDocumentMembership } from "../../../../Server/Utils/Realtime/PostmortemDocumentRealtime";
import type RedisType from "../../../../Server/Infrastructure/Redis";
import ObjectID from "../../../../Types/ObjectID";
import RealtimeUtil from "../../../../Utils/Realtime";
import getTestRedisConnectionOptions from "../../TestingUtils/Redis/TestRedisOptions";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Redis as RedisClient } from "ioredis";
import * as Y from "yjs";

/*
 * REAL VALKEY INTEGRATION TESTS FOR POSTMORTEM CURSOR OWNERSHIP (#12109).
 *
 * Exercises the actual Lua scripts against a live Valkey instance across two
 * independent Redis connections (simulating two App servers behind the cluster
 * adapter): atomic concurrent claim races, cross-server rejection, partial
 * batches, owner-checked release, real millisecond PX TTL expiry after a
 * server crash, periodic TTL refresh, and two isolated PostmortemCollaboration
 * server instances.
 *
 * Every key lives under a unique run-scoped prefix and is cleaned up after
 * each test so concurrent suites sharing one Valkey stay isolated.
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

const KEY_PREFIX: string = `oneuptime:realtime:postmortem:awareness-claim:test:${ObjectID.generate().toString()}`;

const redisUrl: string | undefined =
  process.env["POSTMORTEM_AWARENESS_TEST_REDIS_URL"];

function createConnection(): RedisClient {
  return redisUrl
    ? new RedisClient(redisUrl, { lazyConnect: true })
    : new RedisClient(getTestRedisConnectionOptions());
}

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

const sleep: (ms: number) => Promise<void> = (ms: number): Promise<void> => {
  return new Promise<void>((resolve: () => void): void => {
    setTimeout(resolve, ms);
  });
};

describe("PostmortemAwarenessOwnershipStore (real Valkey)", () => {
  let clientA: RedisClient;
  let clientB: RedisClient;
  let stores: Array<PostmortemAwarenessOwnershipStore> = [];

  const cleanupKeys: () => Promise<void> = async (): Promise<void> => {
    let cursor: string = "0";

    do {
      const [nextCursor, keys]: [string, Array<string>] = await clientA.scan(
        cursor,
        "MATCH",
        `${KEY_PREFIX}:*`,
        "COUNT",
        200,
      );
      cursor = nextCursor;

      if (keys.length > 0) {
        await clientA.del(...keys);
      }
    } while (cursor !== "0");
  };

  const makeStore: (
    client: RedisClient,
    options?: { ttlMs?: number; refreshIntervalMs?: number },
  ) => PostmortemAwarenessOwnershipStore = (
    client: RedisClient,
    options: { ttlMs?: number; refreshIntervalMs?: number } = {},
  ): PostmortemAwarenessOwnershipStore => {
    const store: PostmortemAwarenessOwnershipStore =
      new PostmortemAwarenessOwnershipStore({
        getClient: () => {
          return client;
        },
        keyPrefix: KEY_PREFIX,
        ttlMs: options.ttlMs,
        refreshIntervalMs: options.refreshIntervalMs,
      });
    stores.push(store);
    return store;
  };

  beforeAll(async () => {
    clientA = createConnection();
    clientB = createConnection();
    await Promise.all([clientA.connect(), clientB.connect()]);
  }, 30_000);

  afterEach(async () => {
    for (const store of stores) {
      store.reset();
    }

    stores = [];
    await cleanupKeys();
    jest.restoreAllMocks();
  });

  afterAll(async () => {
    await cleanupKeys();

    for (const client of [clientA, clientB]) {
      try {
        await client.quit();
      } catch {
        client.disconnect();
      }
    }
  }, 30_000);

  test("enforces ownership across two separate Valkey connections and handles partial batches", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = makeStore(clientA, {
      refreshIntervalMs: 0,
    });
    const serverB: PostmortemAwarenessOwnershipStore = makeStore(clientB, {
      refreshIntervalMs: 0,
    });

    await expect(
      serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 10)]),
    ).resolves.toEqual([activeEntry(7, 1, 10)]);

    // Server B cannot move or remove client 7, but can claim client 8 in the same batch.
    await expect(
      serverB.claim(ROOM_A, "socket-b", [
        activeEntry(7, 2, 99),
        activeEntry(8, 1, 5),
      ]),
    ).resolves.toEqual([activeEntry(8, 1, 5)]);

    await expect(
      serverB.claim(ROOM_A, "socket-b", [leavingEntry(7, 3)]),
    ).resolves.toEqual([]);

    expect(await clientA.get(serverA.getClaimKey(ROOM_A, 7))).toBe("socket-a");
    expect(await clientB.get(serverB.getClaimKey(ROOM_A, 8))).toBe("socket-b");
    expect(await clientA.pttl(serverA.getClaimKey(ROOM_A, 7))).toBeGreaterThan(
      0,
    );

    // Server B can claim client 7 in a different room without conflict.
    await expect(
      serverB.claim(ROOM_B, "socket-b", [activeEntry(7, 1, 1)]),
    ).resolves.toEqual([activeEntry(7, 1, 1)]);

    // Server A releases client 7 -> Server B can now claim it in ROOM_A.
    await serverA.release(ROOM_A, "socket-a", [7]);
    expect(await clientA.get(serverA.getClaimKey(ROOM_A, 7))).toBeNull();
    expect(await clientB.get(serverB.getClaimKey(ROOM_B, 7))).toBe("socket-b");

    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 4, 2)]),
    ).resolves.toEqual([activeEntry(7, 4, 2)]);
  });

  test("concurrent claim race over two real Valkey connections awards ownership to exactly one server", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = makeStore(clientA, {
      refreshIntervalMs: 0,
    });
    const serverB: PostmortemAwarenessOwnershipStore = makeStore(clientB, {
      refreshIntervalMs: 0,
    });

    for (let round: number = 1; round <= 10; round++) {
      const clientId: number = 100 + round;
      const [resA, resB]: [Array<AwarenessEntry>, Array<AwarenessEntry>] =
        await Promise.all([
          serverA.claim(ROOM_A, `socket-a-${round}`, [
            activeEntry(clientId, 1, 1),
          ]),
          serverB.claim(ROOM_A, `socket-b-${round}`, [
            activeEntry(clientId, 1, 2),
          ]),
        ]);

      expect(resA.length + resB.length).toBe(1);
      const expectedOwner: string =
        resA.length === 1 ? `socket-a-${round}` : `socket-b-${round}`;
      expect(await clientA.get(serverA.getClaimKey(ROOM_A, clientId))).toBe(
        expectedOwner,
      );
    }
  });

  test("real PX TTL expires after an abrupt crash and owner-checked release never deletes a newer owner", async () => {
    const crashedServer: PostmortemAwarenessOwnershipStore = makeStore(
      clientA,
      {
        ttlMs: 250,
        refreshIntervalMs: 0,
      },
    );
    const serverB: PostmortemAwarenessOwnershipStore = makeStore(clientB, {
      ttlMs: 5_000,
      refreshIntervalMs: 0,
    });

    await crashedServer.claim(ROOM_A, "socket-crashed", [activeEntry(7, 1, 1)]);

    // Immediately refused on server B while TTL is live.
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 2, 2)]),
    ).resolves.toEqual([]);

    // Wait for real Valkey PX TTL to expire.
    await sleep(320);

    // Server B can now claim client 7.
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 3, 2)]),
    ).resolves.toEqual([activeEntry(7, 3, 2)]);

    // A stale release from socket-crashed must NOT delete socket-b's key in Valkey.
    await crashedServer.release(ROOM_A, "socket-crashed", [7]);
    expect(await clientB.get(serverB.getClaimKey(ROOM_A, 7))).toBe("socket-b");
  });

  test("periodic refresh keeps a live socket's claim alive past TTL in real Valkey", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = makeStore(clientA, {
      ttlMs: 300,
      refreshIntervalMs: 80,
    });
    const serverB: PostmortemAwarenessOwnershipStore = makeStore(clientB, {
      ttlMs: 300,
      refreshIntervalMs: 0,
    });

    await serverA.claim(ROOM_A, "socket-a", [activeEntry(7, 1, 1)]);

    // Wait longer than the 300ms TTL while server A's refresh timer renews it.
    await sleep(480);

    expect(await clientA.get(serverA.getClaimKey(ROOM_A, 7))).toBe("socket-a");
    await expect(
      serverB.claim(ROOM_A, "socket-b", [activeEntry(7, 2, 2)]),
    ).resolves.toEqual([]);
  });

  test("refresh re-establishes keys lost on Valkey flush and drops claims taken over by another server", async () => {
    const serverA: PostmortemAwarenessOwnershipStore = makeStore(clientA, {
      ttlMs: 5_000,
      refreshIntervalMs: 0,
    });
    const serverB: PostmortemAwarenessOwnershipStore = makeStore(clientB, {
      ttlMs: 5_000,
      refreshIntervalMs: 0,
    });

    await serverA.claim(ROOM_A, "socket-a", [
      activeEntry(7, 1, 1),
      activeEntry(8, 1, 2),
    ]);

    // Simulate Valkey losing both keys; server B claims client 8 before server A refreshes.
    await clientA.del(
      serverA.getClaimKey(ROOM_A, 7),
      serverA.getClaimKey(ROOM_A, 8),
    );
    await serverB.claim(ROOM_A, "socket-b", [activeEntry(8, 2, 3)]);

    // Server A refreshes: client 7 is re-established, client 8 stays socket-b and is dropped locally on A.
    await serverA.refresh();

    expect(await clientA.get(serverA.getClaimKey(ROOM_A, 7))).toBe("socket-a");
    expect(await clientB.get(serverB.getClaimKey(ROOM_A, 8))).toBe("socket-b");
    expect(serverA.getLocalSpeaker(ROOM_A, 7)).toBe("socket-a");
    expect(serverA.getLocalSpeaker(ROOM_A, 8)).toBeUndefined();
  });

  test("two isolated PostmortemCollaboration instances share cursor ownership through real Valkey", async () => {
    interface IsolatedServer {
      collaboration: typeof PostmortemCollaborationType;
      delivered: Array<unknown>;
    }

    const loadServer: (client: RedisClient) => IsolatedServer = (
      client: RedisClient,
    ): IsolatedServer => {
      const delivered: Array<unknown> = [];
      let loadedCollaboration: typeof PostmortemCollaborationType | null = null;

      jest.isolateModules((): void => {
        jest.doMock("yjs", () => {
          return Y;
        });
        jest.doMock("../../../../Server/Utils/Realtime", () => {
          return {
            __esModule: true,
            default: {
              setPostmortemDocuments: jest.fn(),
              deliverPostmortemDocumentEvents: async (
                delivery: unknown,
              ): Promise<void> => {
                delivered.push(delivery);
              },
            },
          };
        });
        jest.doMock(
          "../../../../Server/Utils/Realtime/RealtimeAudience",
          () => {
            return { __esModule: true, default: {} };
          },
        );
        jest.doMock("../../../../Server/Utils/Realtime/RealtimeReaders", () => {
          return { __esModule: true, default: {} };
        });
        jest.doMock(
          "../../../../Server/Types/Database/Permissions/Index",
          () => {
            return { __esModule: true, default: {} };
          },
        );
        jest.doMock("../../../../Server/Services/IncidentService", () => {
          return { __esModule: true, default: {} };
        });
        jest.doMock(
          "../../../../Server/Services/IncidentPostmortemDocumentService",
          () => {
            return {
              __esModule: true,
              default: {},
              POSTMORTEM_EDITING_SESSION_IDLE_MS: 120_000,
              POSTMORTEM_WRITE_BACK_MAX_WAIT_MS: 20_000,
              POSTMORTEM_WRITE_BACK_QUIET_MS: 3_000,
            };
          },
        );
        jest.doMock("../../../../Server/Services/UserService", () => {
          return { __esModule: true, default: {} };
        });
        jest.doMock(
          "../../../../Server/Services/IncidentPostmortemVersionService",
          () => {
            return { __esModule: true, default: {} };
          },
        );
        jest.doMock(
          "../../../../Server/Utils/Incident/PostmortemMentionNotifications",
          () => {
            return {
              __esModule: true,
              default: {},
              PostmortemMentionPlace: {},
            };
          },
        );

        /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
        const redis: typeof RedisType =
          require("../../../../Server/Infrastructure/Redis").default;
        const collaboration: typeof PostmortemCollaborationType =
          require("../../../../Server/Utils/Realtime/PostmortemCollaboration").default;
        /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

        jest.spyOn(redis, "isConnected").mockReturnValue(true);
        jest
          .spyOn(redis, "getClient")
          .mockReturnValue(client as ReturnType<typeof redis.getClient>);

        collaboration.setAwarenessOwnershipStoreForTests(
          new PostmortemAwarenessOwnershipStore({
            getClient: () => {
              return client;
            },
            keyPrefix: KEY_PREFIX,
            refreshIntervalMs: 0,
          }),
        );

        loadedCollaboration = collaboration;
      });

      return {
        collaboration: loadedCollaboration!,
        delivered: delivered,
      };
    };

    const serverA: IsolatedServer = loadServer(clientA);
    const serverB: IsolatedServer = loadServer(clientB);

    const membershipA: PostmortemDocumentMembership = {
      tenantId: TENANT_ID,
      incidentId: INCIDENT_A,
      roomId: ROOM_A,
      canEdit: true,
      person: {
        id: "11111111-1111-4111-8111-111111111111",
        name: "Alice",
        color: "#2563eb",
      },
      awarenessClients: new Map<number, number>(),
    };
    const membershipB: PostmortemDocumentMembership = {
      tenantId: TENANT_ID,
      incidentId: INCIDENT_A,
      roomId: ROOM_A,
      canEdit: true,
      person: {
        id: "22222222-2222-4222-8222-222222222222",
        name: "Bob",
        color: "#16a34a",
      },
      awarenessClients: new Map<number, number>(),
    };

    const socketA: { id: string } = { id: "socket-server-a" };
    serverA.collaboration.addMembership(socketA, membershipA);

    try {
      await serverA.collaboration.applyAwareness({
        socketId: socketA.id,
        membership: membershipA,
        update: writeAwarenessUpdate([activeEntry(7, 1, 5)]),
      });

      // Bob on Server B tries to spoof Alice's clientId 7 -> refused.
      await serverB.collaboration.applyAwareness({
        socketId: "socket-server-b",
        membership: membershipB,
        update: writeAwarenessUpdate([leavingEntry(7, 9)]),
      });

      await serverA.collaboration.flushAll();
      await serverB.collaboration.flushAll();

      expect(serverA.delivered).toHaveLength(1);
      expect(serverB.delivered).toEqual([]);
      expect(membershipB.awarenessClients.size).toBe(0);

      // Alice leaves on Server A -> claim released in Valkey -> Bob on Server B can claim 7.
      serverA.collaboration.removeMembership(socketA, ROOM_A);
      await serverA.collaboration.waitForAwarenessOperations();

      await serverB.collaboration.applyAwareness({
        socketId: "socket-server-b",
        membership: membershipB,
        update: writeAwarenessUpdate([activeEntry(7, 10, 1)]),
      });
      await serverB.collaboration.flushAll();

      expect(serverB.delivered).toHaveLength(1);
      expect(Array.from(membershipB.awarenessClients.keys())).toEqual([7]);
    } finally {
      serverA.collaboration.resetForTests();
      serverB.collaboration.resetForTests();
    }
  });
});
