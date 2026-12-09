import MetricType from "../../../Models/DatabaseModels/MetricType";
import Service from "../../../Models/DatabaseModels/Service";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import Queue, { QueueName } from "../../../Server/Infrastructure/Queue";
import Redis from "../../../Server/Infrastructure/Redis";
import {
  ClusterBusHandler,
  SOCKET_IO_CLUSTER_CHANNEL,
  SocketIOClusterAdapter,
  SocketIOClusterBus,
} from "../../../Server/Infrastructure/SocketIOCluster";
import MetricTypeService from "../../../Server/Services/MetricTypeService";
import TelemetryUtil from "../../../Server/Utils/Telemetry/Telemetry";
import ObjectID from "../../../Types/ObjectID";
import { useNodeTimers } from "../TestingUtils/Realtime/RealtimeClusterHarness";
import {
  afterAll,
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { EventEmitter } from "events";
import { MessageType } from "socket.io-adapter";

class LocalMemoryHub {
  private readonly subscribers: Map<string, Set<ClusterBusHandler>> = new Map();
  public readonly published: Array<{ channel: string; raw: string }> = [];

  public createBus(): SocketIOClusterBus {
    let listening: boolean = false;

    return {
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
    };
  }
}

interface FakeNamespace {
  server: { _onServerSideEmit: ReturnType<typeof jest.fn> };
  sockets: Map<string, unknown>;
  _onServerSideEmit: (args: Array<unknown>) => void;
}

function createFakeNamespace(
  onServerSideEmit: (event: string, ...args: Array<unknown>) => void,
): FakeNamespace {
  const emitter: EventEmitter = new EventEmitter();
  emitter.on("listeners-ping", (...args: Array<unknown>) => {
    onServerSideEmit("listeners-ping", ...args);
  });
  return {
    server: { _onServerSideEmit: jest.fn() },
    sockets: new Map(),
    _onServerSideEmit: (args: Array<unknown>): void => {
      const [event, ...rest] = args as [string, ...Array<unknown>];
      emitter.emit(event, ...rest);
    },
  };
}

describe("Valkey, BullMQ, Realtime Cluster, and Telemetry fence scaling optimizations", () => {
  let restoreTimers: (() => void) | null = null;

  beforeAll(() => {
    restoreTimers = useNodeTimers();
  });

  afterAll(() => {
    restoreTimers?.();
  });

  beforeEach(() => {
    TelemetryUtil.clearMetricTypeFenceL1CacheForTests();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("Redis TCP keepalive & shared BullMQ connection", () => {
    test("getRedisOptions enables TCP keepAlive (30s) and getBullMQConnection falls back cleanly when unconnected", () => {
      const options: ReturnType<typeof Redis.getRedisOptions> =
        Redis.getRedisOptions();
      expect(options.keepAlive).toBe(30_000);

      // When Redis is not connected (unit tests), getBullMQConnection returns plain options without opening a socket.
      const bullConn: ReturnType<typeof Redis.getBullMQConnection> =
        Redis.getBullMQConnection();
      expect((bullConn as { keepAlive?: number }).keepAlive).toBe(30_000);
    });
  });

  describe("Queue single-Lua job counts and coalesced getRepeatableJobs", () => {
    test("getQueueStats and getQueueSize use getJobCounts in a single call when supported", async () => {
      const getJobCounts: ReturnType<typeof jest.fn> = jest.fn(async () => {
        return {
          waiting: 5,
          prioritized: 2,
          active: 3,
          completed: 10,
          failed: 1,
          delayed: 4,
        };
      });
      const getJobSchedulersCount: ReturnType<typeof jest.fn> = jest.fn(
        async () => {
          return 3;
        },
      );
      const getWaitingCount: ReturnType<typeof jest.fn> = jest.fn();

      jest.spyOn(Queue, "getQueue").mockReturnValue({
        getJobCounts,
        getJobSchedulersCount,
        getWaitingCount,
      } as never);

      const stats: {
        waiting: number;
        active: number;
        completed: number;
        failed: number;
        delayed: number;
        scheduled: number;
        repeatable: number;
        total: number;
      } = await Queue.getQueueStats(QueueName.Telemetry);

      expect(getJobCounts).toHaveBeenCalledTimes(1);
      expect(getJobSchedulersCount).toHaveBeenCalledTimes(1);
      expect(getWaitingCount).not.toHaveBeenCalled();
      expect(stats).toEqual({
        waiting: 7,
        active: 3,
        completed: 10,
        failed: 1,
        delayed: 1,
        scheduled: 3,
        repeatable: 3,
        total: 25,
      });

      const size: number = await Queue.getQueueSize(QueueName.Telemetry);
      expect(getJobCounts).toHaveBeenCalledTimes(2);
      expect(size).toBe(14);
    });

    test("concurrent scheduled addJob calls coalesce getRepeatableJobs into a single Redis read", async () => {
      let releaseRepeatable: (() => void) | null = null;
      const getRepeatableJobs: ReturnType<typeof jest.fn> = jest.fn(() => {
        return new Promise<Array<unknown>>(
          (resolve: (value: Array<unknown>) => void) => {
            releaseRepeatable = () => {
              resolve([]);
            };
          },
        );
      });

      const fakeClient: {
        pipeline: ReturnType<typeof jest.fn>;
      } = {
        pipeline: jest.fn(() => {
          const chain: {
            set: ReturnType<typeof jest.fn>;
            exec: ReturnType<typeof jest.fn>;
          } = {
            set: jest.fn(),
            exec: jest.fn(async () => {
              return [];
            }),
          };
          chain.set.mockReturnValue(chain);
          return chain;
        }),
      };

      const fakeQueue: Record<string, unknown> = {
        getRepeatableJobs,
        removeRepeatableByKey: jest.fn(async () => {
          return true;
        }),
        getJob: jest.fn(async () => {
          return undefined;
        }),
        add: jest.fn(async () => {
          return {};
        }),
        client: Promise.resolve(fakeClient),
      };

      jest.spyOn(Queue, "getQueue").mockReturnValue(fakeQueue as never);

      const registrations: Array<Promise<unknown>> = [
        Queue.addJob(
          QueueName.Workflow,
          "cron-1",
          "cron-1",
          {},
          { scheduleAt: "* * * * *", skipExistenceCheck: true },
        ),
        Queue.addJob(
          QueueName.Workflow,
          "cron-2",
          "cron-2",
          {},
          { scheduleAt: "* * * * *", skipExistenceCheck: true },
        ),
        Queue.addJob(
          QueueName.Workflow,
          "cron-3",
          "cron-3",
          {},
          { scheduleAt: "* * * * *", skipExistenceCheck: true },
        ),
      ];

      // Allow all three concurrent calls to reach getRepeatableJobs().
      await Promise.resolve();
      await Promise.resolve();

      expect(getRepeatableJobs).toHaveBeenCalledTimes(1);

      releaseRepeatable!();
      await Promise.all(registrations);

      expect(getRepeatableJobs).toHaveBeenCalledTimes(1);
    });
  });

  describe("SocketIOClusterAdapter emitter-only mode for non-ingress pods", () => {
    test("non-ingress Worker discovers ingress App pods without entering App nodesMap or sending heartbeats", async () => {
      const hub: LocalMemoryHub = new LocalMemoryHub();
      const appAnswered: Array<string> = [];
      const workerAnswered: Array<string> = [];

      const appNsp: FakeNamespace = createFakeNamespace(
        (_event: string, payload: unknown, ack: unknown) => {
          appAnswered.push(String(payload));
          if (typeof ack === "function") {
            (ack as (res: string) => void)("from-app");
          }
        },
      );

      const workerNsp: FakeNamespace = createFakeNamespace(
        (_event: string, payload: unknown, ack: unknown) => {
          workerAnswered.push(String(payload));
          if (typeof ack === "function") {
            (ack as (res: string) => void)("from-worker");
          }
        },
      );

      const appAdapter: SocketIOClusterAdapter = new SocketIOClusterAdapter(
        appNsp,
        {
          bus: hub.createBus(),
          channel: SOCKET_IO_CLUSTER_CHANNEL,
          advertiseMember: true,
          heartbeatInterval: 60_000,
          heartbeatTimeout: 120_000,
        },
      );
      await appAdapter.init();

      const workerAdapter: SocketIOClusterAdapter = new SocketIOClusterAdapter(
        workerNsp,
        {
          bus: hub.createBus(),
          channel: SOCKET_IO_CLUSTER_CHANNEL,
          advertiseMember: false,
          heartbeatInterval: 50,
          heartbeatTimeout: 120_000,
        },
      );
      await workerAdapter.init();

      // Let async microtasks settle.
      await new Promise<void>((resolve: () => void) => {
        setTimeout(resolve, 120);
      });

      // Worker sees the App pod (1 self + 1 app = 2), while App does NOT see the Worker (1 self + 0 = 1).
      expect(await workerAdapter.serverCount()).toBe(2);
      expect(await appAdapter.serverCount()).toBe(1);

      // Worker must never publish HEARTBEAT messages.
      const workerHeartbeats: Array<{ channel: string; raw: string }> =
        hub.published.filter((p: { channel: string; raw: string }) => {
          const parsed: { uid?: string; type?: number } = JSON.parse(p.raw) as {
            uid?: string;
            type?: number;
          };
          return (
            parsed.uid === workerAdapter.getUid() &&
            parsed.type === MessageType.HEARTBEAT
          );
        });
      expect(workerHeartbeats).toHaveLength(0);

      // Worker can still run serverSideEmitWithAck against App and get its response!
      const workerAckResult: Array<unknown> = await new Promise(
        (
          resolve: (value: Array<unknown>) => void,
          reject: (err: Error) => void,
        ) => {
          workerAdapter.serverSideEmit([
            "listeners-ping",
            "hello-from-worker",
            (err: Error | null, responses: Array<unknown>) => {
              if (err) {
                reject(err);
                return;
              }
              resolve(responses);
            },
          ]);
        },
      );

      expect(workerAckResult).toEqual(["from-app"]);
      expect(appAnswered).toEqual(["hello-from-worker"]);

      // App still must NOT have added the Worker to its nodesMap after replying!
      expect(await appAdapter.serverCount()).toBe(1);

      // App's own serverSideEmitWithAck resolves immediately with [] (does not wait on Worker).
      const appAckResult: Array<unknown> = await new Promise(
        (
          resolve: (value: Array<unknown>) => void,
          reject: (err: Error) => void,
        ) => {
          appAdapter.serverSideEmit([
            "listeners-ping",
            "hello-from-app",
            (err: Error | null, responses: Array<unknown>) => {
              if (err) {
                reject(err);
                return;
              }
              resolve(responses);
            },
          ]);
        },
      );
      expect(appAckResult).toEqual([]);
      expect(workerAnswered).toEqual([]);

      appAdapter.close();
      workerAdapter.close();
    });
  });

  describe("TelemetryUtil metric-type fence L1 memo", () => {
    test("collapses repeated identical metric batches to zero Valkey calls, invalidates on change or failure", async () => {
      const projectId: ObjectID = ObjectID.generate();
      const service: Service = new Service();
      service._id = ObjectID.generate().toString();

      const metricType: MetricType = new MetricType();
      metricType.name = "cpu.utilization";
      metricType.description = "CPU usage";
      metricType.unit = "%";
      metricType.services = [service];

      const setStringIfChangedSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(GlobalCache, "setStringIfChanged")
        .mockResolvedValue(false);
      const deleteKeySpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(GlobalCache, "deleteKey")
        .mockResolvedValue();

      // Batch 1: misses L1, hits Valkey once.
      await TelemetryUtil.indexMetricNameServiceNameMap({
        projectId,
        metricNameServiceNameMap: { "cpu.utilization": metricType },
      });
      expect(setStringIfChangedSpy).toHaveBeenCalledTimes(1);

      // Batch 2 & 3 with identical metadata: served from L1, 0 Valkey calls!
      await TelemetryUtil.indexMetricNameServiceNameMap({
        projectId,
        metricNameServiceNameMap: { "cpu.utilization": metricType },
      });
      await TelemetryUtil.indexMetricNameServiceNameMap({
        projectId,
        metricNameServiceNameMap: { "cpu.utilization": metricType },
      });
      expect(setStringIfChangedSpy).toHaveBeenCalledTimes(1);

      // Batch 4 with updated description: L1 fingerprint differs -> hits Valkey & reconciles.
      const updatedMetricType: MetricType = new MetricType();
      updatedMetricType.name = "cpu.utilization";
      updatedMetricType.description = "Updated CPU usage";
      updatedMetricType.unit = "%";
      updatedMetricType.services = [service];

      setStringIfChangedSpy.mockResolvedValueOnce(true);
      jest
        .spyOn(MetricTypeService, "findOneBy")
        .mockRejectedValueOnce(new Error("transient db error"));

      await TelemetryUtil.indexMetricNameServiceNameMap({
        projectId,
        metricNameServiceNameMap: { "cpu.utilization": updatedMetricType },
      });
      expect(setStringIfChangedSpy).toHaveBeenCalledTimes(2);
      // Failure clears both L1 and L2 fence so the next batch retries.
      expect(deleteKeySpy).toHaveBeenCalledTimes(1);

      setStringIfChangedSpy.mockResolvedValueOnce(false);
      await TelemetryUtil.indexMetricNameServiceNameMap({
        projectId,
        metricNameServiceNameMap: { "cpu.utilization": updatedMetricType },
      });
      expect(setStringIfChangedSpy).toHaveBeenCalledTimes(3);
    });
  });
});
