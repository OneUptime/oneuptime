import Redis from "../../../../Server/Infrastructure/Redis";
import {
  BATCHED_BROADCAST_MESSAGE_TYPE,
  ClusterBusHandler,
  SOCKET_IO_CLUSTER_CHANNEL,
  SocketIOClusterAdapter,
  SocketIOClusterBus,
} from "../../../../Server/Infrastructure/SocketIOCluster";
import Realtime from "../../../../Server/Utils/Realtime";
import ModelEventType from "../../../../Types/Realtime/ModelEventType";
import RealtimeUtil from "../../../../Utils/Realtime";
import { useNodeTimers } from "../../TestingUtils/Realtime/RealtimeClusterHarness";
import {
  afterAll,
  afterEach,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { EventEmitter } from "events";
import { MessageType } from "socket.io-adapter";

interface PublishedRecord {
  channel: string;
  raw: string;
}

class RecordingClusterHub {
  private readonly subscribers: Map<string, Set<ClusterBusHandler>> = new Map();
  public readonly subscribedChannelsByBus: Map<
    SocketIOClusterBus,
    Array<string>
  > = new Map();
  public readonly published: Array<PublishedRecord> = [];
  public readonly ingressMembers: Map<string, number> = new Map();

  public createBus(options?: {
    withIngressRegistry?: boolean;
  }): SocketIOClusterBus {
    let listening: boolean = false;

    const bus: SocketIOClusterBus = {
      publish: async (channel: string, message: string): Promise<void> => {
        this.published.push({ channel, raw: message });
        const handlers: Set<ClusterBusHandler> | undefined =
          this.subscribers.get(channel);
        if (!handlers) {
          return;
        }
        for (const handler of Array.from(handlers)) {
          handler(channel, message);
        }
      },
      subscribe: async (
        channels: Array<string>,
        onMessage: ClusterBusHandler,
      ): Promise<void> => {
        const existing: Array<string> =
          this.subscribedChannelsByBus.get(bus) || [];
        this.subscribedChannelsByBus.set(bus, [...existing, ...channels]);

        for (const ch of channels) {
          let set: Set<ClusterBusHandler> | undefined =
            this.subscribers.get(ch);
          if (!set) {
            set = new Set();
            this.subscribers.set(ch, set);
          }
          set.add(onMessage);
        }
        listening = true;
      },
      unsubscribe: async (
        channels: Array<string>,
        onMessage: ClusterBusHandler,
      ): Promise<void> => {
        for (const ch of channels) {
          this.subscribers.get(ch)?.delete(onMessage);
        }
      },
      isListening: (): boolean => {
        return listening;
      },
      onListeningAgain: (): void => {
        return;
      },
      ...(options?.withIngressRegistry
        ? {
            registerIngressMember: async (
              _channel: string,
              uid: string,
            ): Promise<void> => {
              this.ingressMembers.set(uid, Date.now());
            },
            unregisterIngressMember: async (
              _channel: string,
              uid: string,
            ): Promise<void> => {
              this.ingressMembers.delete(uid);
            },
            getActiveIngressMembers: async (
              _channel: string,
              maxAgeMs: number,
            ): Promise<Array<string>> => {
              const now: number = Date.now();
              const active: Array<string> = [];
              for (const [uid, ts] of this.ingressMembers.entries()) {
                if (now - ts <= maxAgeMs) {
                  active.push(uid);
                }
              }
              return active;
            },
          }
        : {}),
    };

    return bus;
  }
}

interface MockSocket {
  id: string;
  rooms: Set<string>;
  client: {
    writeToEngine: ReturnType<typeof jest.fn>;
    encoder: { encode: (packet: unknown) => Array<unknown> };
  };
}

interface MockNamespace {
  name: string;
  server: {
    _onServerSideEmit: ReturnType<typeof jest.fn>;
    opts: Record<string, unknown>;
    encoder: { encode: (packet: unknown) => Array<unknown> };
  };
  sockets: Map<string, MockSocket>;
  _onServerSideEmit: (args: Array<unknown>) => void;
}

function createMockNamespace(
  onServerSideEmit?: (event: string, ...args: Array<unknown>) => void,
): MockNamespace {
  const emitter: EventEmitter = new EventEmitter();
  if (onServerSideEmit) {
    emitter.on("listeners-req", (...args: Array<unknown>) => {
      onServerSideEmit("listeners-req", ...args);
    });
  }

  return {
    name: "/",
    server: {
      _onServerSideEmit: jest.fn(),
      opts: {},
      encoder: {
        encode: (packet: unknown): Array<unknown> => {
          return [packet];
        },
      },
    },
    sockets: new Map<string, MockSocket>(),
    _onServerSideEmit: (args: Array<unknown>): void => {
      const [event, ...rest] = args as [string, ...Array<unknown>];
      emitter.emit(event, ...rest);
    },
  };
}

function attachMockSocket(
  adapter: SocketIOClusterAdapter,
  nsp: MockNamespace,
  socketId: string,
): MockSocket {
  const sock: MockSocket = {
    id: socketId,
    rooms: new Set<string>([socketId]),
    client: {
      writeToEngine: jest.fn(),
      encoder: {
        encode: (packet: unknown): Array<unknown> => {
          return [packet];
        },
      },
    },
  };
  nsp.sockets.set(socketId, sock);
  adapter.addAll(socketId, new Set<string>([socketId]));
  return sock;
}

describe("Realtime Pub/Sub scoping, active-room short-circuit, and batched broadcast (#11749)", () => {
  let restoreTimers: (() => void) | null = null;

  beforeAll(() => {
    restoreTimers = useNodeTimers();
  });

  afterAll(() => {
    restoreTimers?.();
  });

  afterEach(() => {
    Realtime.clearActiveRoomPresenceForTests();
    jest.restoreAllMocks();
  });

  test("non-ingress pod subscribes ONLY to its private response channel, never SOCKET_IO_CLUSTER_CHANNEL, and stays synced via ingress registry", async () => {
    const hub: RecordingClusterHub = new RecordingClusterHub();
    const ingressBus: SocketIOClusterBus = hub.createBus({
      withIngressRegistry: true,
    });
    const workerBus: SocketIOClusterBus = hub.createBus({
      withIngressRegistry: true,
    });

    const ingressNsp: MockNamespace = createMockNamespace(
      (_event: string, _payload: unknown, ack: unknown) => {
        if (typeof ack === "function") {
          (ack as (res: unknown) => void)([
            { id: "sock-ingress-1", rooms: [], session: {} },
          ]);
        }
      },
    );
    const workerNsp: MockNamespace = createMockNamespace();

    const ingressAdapter: SocketIOClusterAdapter = new SocketIOClusterAdapter(
      ingressNsp,
      {
        bus: ingressBus,
        channel: SOCKET_IO_CLUSTER_CHANNEL,
        advertiseMember: true,
        heartbeatInterval: 60_000,
        heartbeatTimeout: 120_000,
      },
    );
    await ingressAdapter.init();

    const workerAdapter: SocketIOClusterAdapter = new SocketIOClusterAdapter(
      workerNsp,
      {
        bus: workerBus,
        channel: SOCKET_IO_CLUSTER_CHANNEL,
        advertiseMember: false,
        heartbeatInterval: 60_000,
        heartbeatTimeout: 120_000,
      },
    );
    await workerAdapter.init();

    // Non-ingress worker MUST subscribe only to its own reply channel — never the global broadcast channel!
    const workerChannels: Array<string> =
      hub.subscribedChannelsByBus.get(workerBus) || [];
    expect(workerChannels).toEqual([
      SocketIOClusterAdapter.responseChannelOf(
        SOCKET_IO_CLUSTER_CHANNEL,
        workerAdapter.getUid(),
      ),
    ]);
    expect(workerChannels).not.toContain(SOCKET_IO_CLUSTER_CHANNEL);

    // Ingress pod subscribes to both cluster and reply channels.
    const ingressChannels: Array<string> =
      hub.subscribedChannelsByBus.get(ingressBus) || [];
    expect(ingressChannels).toContain(SOCKET_IO_CLUSTER_CHANNEL);

    // Worker still discovers the ingress pod without entering ingressAdapter's nodesMap.
    expect(await workerAdapter.serverCount()).toBe(2);
    expect(await ingressAdapter.serverCount()).toBe(1);

    // Ingress pod's global heartbeat is NOT delivered to worker.
    const receiveSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      workerAdapter as unknown as { receive: () => void },
      "receive",
    );
    await ingressBus.publish(
      SOCKET_IO_CLUSTER_CHANNEL,
      JSON.stringify({
        uid: ingressAdapter.getUid(),
        nsp: "/",
        type: MessageType.HEARTBEAT,
      }),
    );
    expect(receiveSpy).not.toHaveBeenCalled();

    ingressAdapter.close();
    workerAdapter.close();
  });

  test("coalesces 50 per-record broadcasts into 1 targeted BATCHED_BROADCAST directly to the owning ingress pod, and publishes 0 messages for local-only sockets", async () => {
    const hub: RecordingClusterHub = new RecordingClusterHub();
    const ingressB_Nsp: MockNamespace = createMockNamespace(
      (_event: string, _payload: unknown, ack: unknown) => {
        if (typeof ack === "function") {
          (ack as (res: unknown) => void)([
            { id: "sock-on-B", rooms: ["r1"], session: {} },
          ]);
        }
      },
    );
    const ingressC_Nsp: MockNamespace = createMockNamespace(
      (_event: string, _payload: unknown, ack: unknown) => {
        if (typeof ack === "function") {
          (ack as (res: unknown) => void)([]);
        }
      },
    );
    const workerNsp: MockNamespace = createMockNamespace();

    const adapterB: SocketIOClusterAdapter = new SocketIOClusterAdapter(
      ingressB_Nsp,
      {
        bus: hub.createBus(),
        channel: SOCKET_IO_CLUSTER_CHANNEL,
        advertiseMember: true,
        heartbeatInterval: 60_000,
        heartbeatTimeout: 120_000,
      },
    );
    await adapterB.init();

    const adapterC: SocketIOClusterAdapter = new SocketIOClusterAdapter(
      ingressC_Nsp,
      {
        bus: hub.createBus(),
        channel: SOCKET_IO_CLUSTER_CHANNEL,
        advertiseMember: true,
        heartbeatInterval: 60_000,
        heartbeatTimeout: 120_000,
      },
    );
    await adapterC.init();

    const workerAdapter: SocketIOClusterAdapter = new SocketIOClusterAdapter(
      workerNsp,
      {
        bus: hub.createBus(),
        channel: SOCKET_IO_CLUSTER_CHANNEL,
        advertiseMember: false,
        heartbeatInterval: 60_000,
        heartbeatTimeout: 120_000,
      },
    );
    await workerAdapter.init();

    const sockOnB: MockSocket = attachMockSocket(
      adapterB,
      ingressB_Nsp,
      "sock-on-B",
    );
    const localSockOnWorker: MockSocket = attachMockSocket(
      workerAdapter,
      workerNsp,
      "local-sock",
    );

    // Query listeners so workerAdapter learns that sock-on-B lives on adapterB.
    await new Promise<void>(
      (resolve: () => void, reject: (err: Error) => void) => {
        void workerAdapter.serverSideEmit([
          "listeners-req",
          { roomIds: ["r1"] },
          (err: Error | null) => {
            if (err) {
              reject(err);
              return;
            }
            resolve();
          },
        ]);
      },
    );

    const publishedBefore: number = hub.published.length;

    // Emit 50 separate per-record broadcasts in the same synchronous turn to sock-on-B.
    for (let i: number = 0; i < 50; i++) {
      void workerAdapter.broadcast(
        { type: 2, data: ["event-name", { modelId: `rec-${i}` }], nsp: "/" },
        { rooms: new Set<string>(["sock-on-B"]), except: new Set<string>() },
      );
    }

    // Also emit 5 local-only broadcasts that should publish ZERO cluster messages.
    for (let i: number = 0; i < 5; i++) {
      void workerAdapter.broadcast(
        { type: 2, data: ["event-name", { modelId: `local-${i}` }], nsp: "/" },
        { rooms: new Set<string>(["local-sock"]), except: new Set<string>() },
      );
    }

    // Allow the single microtask flush to execute.
    await Promise.resolve();
    await Promise.resolve();

    const newPublishes: Array<PublishedRecord> =
      hub.published.slice(publishedBefore);

    // Exactly ONE batched publish, addressed directly to pod B's private channel (0 to pod C, 0 to global channel!).
    expect(newPublishes).toHaveLength(1);
    expect(newPublishes[0]!.channel).toBe(
      SocketIOClusterAdapter.responseChannelOf(
        SOCKET_IO_CLUSTER_CHANNEL,
        adapterB.getUid(),
      ),
    );

    const parsed: {
      type: number;
      data: { broadcasts: Array<unknown> };
    } = JSON.parse(newPublishes[0]!.raw) as {
      type: number;
      data: { broadcasts: Array<unknown> };
    };
    expect(parsed.type).toBe(BATCHED_BROADCAST_MESSAGE_TYPE);
    expect(parsed.data.broadcasts).toHaveLength(50);

    // Pod B delivered all 50 individual events to sock-on-B, and localSockOnWorker got all 5 locally.
    expect(sockOnB.client.writeToEngine).toHaveBeenCalledTimes(50);
    expect(localSockOnWorker.client.writeToEngine).toHaveBeenCalledTimes(5);

    adapterB.close();
    adapterC.close();
    workerAdapter.close();
  });

  describe("Realtime active-room presence in Redis", () => {
    const TENANT_ID: string = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";

    test("parseRoomScope normalizes model and record rooms and ignores socket and usage rooms", () => {
      const modelRoom: string = RealtimeUtil.getRoomId(
        TENANT_ID.toUpperCase(),
        "Incident",
        ModelEventType.Create,
      );
      const recordRoom: string = RealtimeUtil.getRecordRoomId(
        TENANT_ID,
        "Alert",
        "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
      );
      const usageRoom: string = RealtimeUtil.getProjectUsageRoomId(TENANT_ID);

      expect(Realtime.parseRoomScope(modelRoom)).toBe(`${TENANT_ID}:Incident`);
      expect(Realtime.parseRoomScope(recordRoom)).toBe(`${TENANT_ID}:Alert`);
      expect(Realtime.parseRoomScope(usageRoom)).toBeNull();
      expect(Realtime.parseRoomScope("random-socket-id")).toBeNull();
    });

    test("short-circuits when Redis confirms 0 remote ingress pods are listening, and passes when another pod has a fresh entry", async () => {
      const store: Map<string, Record<string, string>> = new Map<
        string,
        Record<string, string>
      >();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(Redis, "getClient").mockReturnValue({
        hgetall: jest.fn(async (key: string) => {
          return store.get(key) || {};
        }),
      } as never);

      // 0 listeners in Redis -> false (short-circuit cluster RPC).
      await expect(
        Realtime.hasActiveRemoteListeners(TENANT_ID, "Incident"),
      ).resolves.toBe(false);

      // Stale entry older than TTL -> still false.
      const key: string = Realtime.getActiveRoomScopeKey(TENANT_ID, "Incident");
      store.set(key, {
        "remote-pod-stale": (
          Date.now() -
          Realtime.ACTIVE_ROOM_PRESENCE_TTL_SECONDS * 1000 -
          5_000
        ).toString(),
      });
      await expect(
        Realtime.hasActiveRemoteListeners(TENANT_ID, "Incident"),
      ).resolves.toBe(false);

      // Fresh remote ingress pod entry -> true (proceed with cluster RPC).
      store.set(key, {
        "remote-pod-live": Date.now().toString(),
      });
      await expect(
        Realtime.hasActiveRemoteListeners(TENANT_ID, "Incident"),
      ).resolves.toBe(true);
    });

    test("fails open (returns true) when Redis is disconnected or errors", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(false);
      await expect(
        Realtime.hasActiveRemoteListeners(TENANT_ID, "Incident"),
      ).resolves.toBe(true);

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(Redis, "getClient").mockReturnValue({
        hgetall: jest.fn(async () => {
          throw new Error("Valkey unreachable");
        }),
      } as never);
      await expect(
        Realtime.hasActiveRemoteListeners(TENANT_ID, "Incident"),
      ).resolves.toBe(true);
    });

    test("waitForActiveRoomPresence waits for the pod's HSET and serializes rapid leave/join writes", async () => {
      const operations: Array<string> = [];
      let releaseFirstHset: (() => void) | null = null;
      let markFirstHsetStarted: (() => void) | null = null;
      const firstHsetStarted: Promise<void> = new Promise<void>(
        (resolve: () => void) => {
          markFirstHsetStarted = resolve;
        },
      );
      let blockedOnce: boolean = false;
      const store: Map<string, Record<string, string>> = new Map<
        string,
        Record<string, string>
      >();

      jest.spyOn(Redis, "isConnected").mockReturnValue(true);
      jest.spyOn(Redis, "getClient").mockReturnValue({
        hset: jest.fn(async (key: string, field: string, value: string) => {
          operations.push("hset:start");
          if (!blockedOnce) {
            blockedOnce = true;
            await new Promise<void>((resolve: () => void) => {
              releaseFirstHset = resolve;
              markFirstHsetStarted?.();
            });
          }
          const hash: Record<string, string> = store.get(key) || {};
          hash[field] = value;
          store.set(key, hash);
          operations.push("hset:done");
        }),
        expire: jest.fn(async () => {
          operations.push("expire");
          return 1;
        }),
        hdel: jest.fn(async (key: string, field: string) => {
          operations.push("hdel");
          const hash: Record<string, string> | undefined = store.get(key);
          if (hash) {
            delete hash[field];
          }
          return 1;
        }),
      } as never);

      const room: string = RealtimeUtil.getRoomId(
        TENANT_ID,
        "Incident",
        ModelEventType.Create,
      );
      const realtimeInternals: {
        recordRoomScopeJoin: (r: string) => void;
        recordRoomScopeLeave: (r: string) => void;
      } = Realtime as unknown as {
        recordRoomScopeJoin: (r: string) => void;
        recordRoomScopeLeave: (r: string) => void;
      };

      // Trigger first join: HSET is in flight.
      realtimeInternals.recordRoomScopeJoin(room);
      let waited: boolean = false;
      const waitPromise: Promise<void> = Realtime.waitForActiveRoomPresence(
        room,
      ).then(() => {
        waited = true;
      });

      await firstHsetStarted;
      expect(waited).toBe(false);

      // Complete the HSET: waitForActiveRoomPresence now resolves after HSET+EXPIRE.
      releaseFirstHset!();
      await waitPromise;
      expect(waited).toBe(true);
      expect(operations).toEqual(["hset:start", "hset:done", "expire"]);

      // Rapid leave followed immediately by re-join must NOT delete the active pod entry.
      realtimeInternals.recordRoomScopeLeave(room);
      realtimeInternals.recordRoomScopeJoin(room);
      await Realtime.waitForActiveRoomPresence(room);

      const key: string = Realtime.getActiveRoomScopeKey(TENANT_ID, "Incident");
      expect(Object.keys(store.get(key) || {}).length).toBe(1);
      expect(operations).not.toContain("hdel");
    });
  });
});
