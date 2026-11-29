import Monitor from "Common/Models/DatabaseModels/Monitor";
import Probe, {
  ProbeConnectionStatus,
} from "Common/Models/DatabaseModels/Probe";
import Metric from "Common/Models/AnalyticsModels/Metric";
import AggregatedResult from "Common/Types/BaseDatabase/AggregatedResult";
import LIMIT_MAX from "Common/Types/Database/LimitMax";
import RollingTime from "Common/Types/RollingTime/RollingTime";
import MonitorStep from "Common/Types/Monitor/MonitorStep";
import MetricMonitorResponse from "Common/Types/Monitor/MetricMonitor/MetricMonitorResponse";
import ObjectID from "Common/Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const mockAddBulk: ReturnType<typeof jest.fn> = jest.fn();

jest.mock("Common/Server/Infrastructure/Queue", () => {
  return {
    __esModule: true,
    QueueName: {
      Telemetry: "Telemetry",
      MonitorIngest: "MonitorIngest",
      TelemetryMonitorEvaluation: "TelemetryMonitorEvaluation",
      SessionReplay: "SessionReplay",
    },
    default: {
      addJob: jest.fn(),
      getQueue: jest.fn(() => {
        return {
          addBulk: mockAddBulk,
        };
      }),
    },
  };
});

jest.mock("Common/Server/Utils/VM/VMRunner", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("../../../FeatureSet/Workers/Utils/Cron", () => {
  return {
    __esModule: true,
    default: jest.fn(),
  };
});

import Queue, { QueueName } from "Common/Server/Infrastructure/Queue";
import MetricService from "Common/Server/Services/MetricService";
import MetricTypeService from "Common/Server/Services/MetricTypeService";
import MonitorProbeService from "Common/Server/Services/MonitorProbeService";
import MonitorService from "Common/Server/Services/MonitorService";
import NetworkDeviceService from "Common/Server/Services/NetworkDeviceService";
import ProbeService from "Common/Server/Services/ProbeService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import LazyPlatformResourceBreakdownLoader from "Common/Server/Utils/Monitor/LazyPlatformResourceBreakdownLoader";
import MonitorResourceUtil from "Common/Server/Utils/Monitor/MonitorResource";
import ProbeStatusMonitorEvaluator from "Common/Server/Utils/Monitor/ProbeStatusMonitorEvaluator";
import TelemetryQueueService from "../../../FeatureSet/Telemetry/Services/Queue/TelemetryQueueService";
import {
  TELEMETRY_SCHEDULE_PAGE_SIZE,
  enqueueDueTelemetryMonitorEvaluationJobs,
  monitorKubernetes,
} from "../../../FeatureSet/Workers/Jobs/TelemetryMonitor/MonitorTelemetryMonitor";
import { updateProbesBehind } from "../../../FeatureSet/Workers/Jobs/Probe/UpdateBehind";
import { processMonitorSweepEvaluationFromQueue } from "../../../FeatureSet/Workers/Utils/ProcessMonitorSweepEvaluation";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);

describe("App Worker Scale Optimizations for 1M+ Monitors (#11746)", () => {
  beforeEach(() => {
    jest.clearAllMocks();
    mockAddBulk.mockResolvedValue([]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("1. Telemetry monitor streaming page dispatch & BullMQ addBulk", () => {
    test("stream-stamps and bulk-dispatches Page 1 via addBulk even when deadline fires on Page 2 (no livelock cliff)", async () => {
      const page1Monitors: Array<Monitor> = Array.from(
        { length: TELEMETRY_SCHEDULE_PAGE_SIZE },
        (_v: unknown, idx: number): Monitor => {
          const monitor: Monitor = new Monitor(
            new ObjectID(
              `00000000-0000-4000-8000-${String(idx + 1).padStart(12, "0")}`,
            ),
          );
          monitor.projectId = PROJECT_ID;
          return monitor;
        },
      );

      const deadline: JobDeadline = new JobDeadline();
      let pageReadCount: number = 0;

      jest.spyOn(MonitorService, "getEnabledMonitorQuery").mockReturnValue({
        disableActiveMonitoring: false,
      });
      jest.spyOn(MonitorService, "findBy").mockImplementation((async () => {
        pageReadCount += 1;
        if (pageReadCount === 1) {
          return page1Monitors;
        }
        // Deadline fires while reading page 2!
        deadline.end();
        return [];
      }) as never);

      jest.spyOn(MonitorService, "getRepository").mockReturnValue({
        manager: {
          query: async (
            _sql: string,
            params: Array<unknown>,
          ): Promise<Array<{ _id: string }>> => {
            return (params[1] as Array<string>).map((id: string) => {
              return { _id: id };
            });
          },
        },
      } as never);

      await enqueueDueTelemetryMonitorEvaluationJobs(deadline);

      // Page 1 made forward progress before Page 2 hit the deadline!
      expect(pageReadCount).toBe(2);
      expect(Queue.getQueue).toHaveBeenCalledWith(
        QueueName.TelemetryMonitorEvaluation,
      );
      expect(mockAddBulk).toHaveBeenCalledTimes(1);
      expect((mockAddBulk.mock.calls[0]![0] as Array<unknown>).length).toBe(
        TELEMETRY_SCHEDULE_PAGE_SIZE,
      );
    });
  });

  describe("2. Lazy scanAffectedResources on platform telemetry monitors", () => {
    test("skips raw ClickHouse scan on healthy evaluation and runs it once on breach via LazyPlatformResourceBreakdownLoader", async () => {
      const metricName: string = "k8s.pod.cpu.utilization";
      const step: MonitorStep = new MonitorStep();
      step.data = {
        id: ObjectID.generate().toString(),
        kubernetesMonitor: {
          clusterIdentifier: "prod-us-east",
          rollingTime: RollingTime.Past5Minutes,
          metricViewConfig: {
            queryConfigs: [
              {
                metricQueryData: {
                  filterData: {
                    metricName: metricName,
                    aggegationType: "Avg",
                  },
                },
                metricAliasData: {
                  metricVariable: "a",
                },
              },
            ],
            formulaConfigs: [],
          },
        },
      } as unknown as MonitorStep["data"];

      const aggregated: AggregatedResult = {
        data: [
          {
            timestamp: new Date("2026-11-29T10:00:00.000Z"),
            value: 0.92,
          },
        ],
      };

      jest
        .spyOn(MetricService, "aggregateBy")
        .mockResolvedValue(aggregated as never);
      jest.spyOn(MetricTypeService, "getCatalogByNames").mockResolvedValue([]);

      const rawMetric: Metric = new Metric();
      rawMetric.value = 0.92;
      rawMetric.time = new Date("2026-11-29T10:00:00.000Z");
      rawMetric.attributes = {
        "resource.k8s.cluster.name": "prod-us-east",
        "resource.k8s.namespace.name": "payments",
        "resource.k8s.pod.name": "checkout-abc",
      };

      const rawFindBySpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(MetricService, "findBy")
        .mockResolvedValue([rawMetric]);

      const response: MetricMonitorResponse = await monitorKubernetes({
        monitorStep: step,
        monitorId: MONITOR_ID,
        projectId: PROJECT_ID,
        evaluateUntil: new Date("2026-11-29T10:05:00.000Z"),
        lazyAffectedResources: true,
      });

      // Zero raw scans executed during evaluation (healthy fast path)!
      expect(rawFindBySpy).not.toHaveBeenCalled();
      expect(response.kubernetesResourceBreakdowns).toBeUndefined();
      expect(
        LazyPlatformResourceBreakdownLoader.hasPendingLoader(response),
      ).toBe(true);

      // When a criterion breaches, ensureLoaded runs the scan ONCE and populates breakdowns.
      await LazyPlatformResourceBreakdownLoader.ensureLoaded(response);
      await LazyPlatformResourceBreakdownLoader.ensureLoaded(response);

      expect(rawFindBySpy).toHaveBeenCalledTimes(1);
      expect(response.kubernetesResourceBreakdowns).toHaveLength(1);
      expect(
        response.kubernetesResourceBreakdowns![0]!.affectedResources[0]!
          .podName,
      ).toBe("checkout-abc");
    });
  });

  describe("3. Probe UpdateBehind pagination past LIMIT_MAX and bulk SQL update", () => {
    test("paginates >LIMIT_MAX connected probes and writes changed probes via bulk SQL UPDATE", async () => {
      const now: Date = new Date("2026-11-29T10:05:00.000Z");
      const lateDueAt: Date = new Date(now.getTime() - 5 * 60 * 1000);
      const totalConnected: number = LIMIT_MAX + 50;

      const allProbes: Array<Probe> = Array.from(
        { length: totalConnected },
        (_v: unknown, idx: number): Probe => {
          const probe: Probe = new Probe(
            new ObjectID(
              `10000000-0000-4000-8000-${String(idx + 1).padStart(12, "0")}`,
            ),
          );
          probe.connectionStatus = ProbeConnectionStatus.Connected;
          return probe;
        },
      );

      let connectedPagesRead: number = 0;
      jest.spyOn(ProbeService, "findBy").mockImplementation((async (args: {
        query: Record<string, unknown>;
      }): Promise<Array<Probe>> => {
        if (
          args.query["connectionStatus"] === ProbeConnectionStatus.Connected
        ) {
          connectedPagesRead += 1;
          const start: number = (connectedPagesRead - 1) * LIMIT_MAX;
          return allProbes.slice(start, start + LIMIT_MAX);
        }
        return [];
      }) as never);

      jest
        .spyOn(MonitorProbeService, "getOldestWaitingCheckDueAt")
        .mockImplementation(
          async (input: {
            probeIds: Array<ObjectID>;
          }): Promise<Map<string, Date | null>> => {
            const map: Map<string, Date | null> = new Map();
            for (const id of input.probeIds) {
              // Mark the very last probe (past LIMIT_MAX!) as late.
              if (
                id.toString() === allProbes[totalConnected - 1]!.id!.toString()
              ) {
                map.set(id.toString(), lateDueAt);
              } else {
                map.set(id.toString(), null);
              }
            }
            return map;
          },
        );

      jest
        .spyOn(NetworkDeviceService, "getOldestWaitingPollDueAt")
        .mockResolvedValue(new Map());

      const bulkQueries: Array<{ sql: string; params: Array<unknown> }> = [];
      jest.spyOn(ProbeService, "getRepository").mockReturnValue({
        manager: {
          query: async (
            sql: string,
            params: Array<unknown>,
          ): Promise<Array<unknown>> => {
            bulkQueries.push({ sql, params });
            return [];
          },
        },
      } as never);

      const perProbeUpdateSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        ProbeService,
        "updateColumnsByIdWithoutHooks",
      );

      await updateProbesBehind({ now: now });

      // Paginated across 2 pages past LIMIT_MAX!
      expect(connectedPagesRead).toBe(2);
      // Bulk SQL UPDATE executed instead of per-probe UPDATE loop!
      expect(bulkQueries).toHaveLength(1);
      expect(bulkQueries[0]!.sql).toContain('UPDATE "Probe" AS p');
      expect(bulkQueries[0]!.params[0]).toEqual([
        allProbes[totalConnected - 1]!.id!.toString(),
      ]);
      expect(perProbeUpdateSpy).not.toHaveBeenCalled();
    });
  });

  describe("4. MonitorSweep bulk enqueue to QueueName.MonitorIngest and queue processor", () => {
    test("TelemetryQueueService.addMonitorSweepEvaluationJobsBulk enqueues via queue.addBulk onto QueueName.MonitorIngest", async () => {
      await TelemetryQueueService.addMonitorSweepEvaluationJobsBulk([
        {
          kind: "server-monitor",
          monitorId: MONITOR_ID.toString(),
          projectId: PROJECT_ID.toString(),
          payload: {
            hostname: "web-01",
            requestReceivedAt: "2026-11-29T10:00:00.000Z",
            timeNow: "2026-11-29T10:05:00.000Z",
          },
        },
      ]);

      expect(Queue.getQueue).toHaveBeenCalledWith(QueueName.MonitorIngest);
      expect(mockAddBulk).toHaveBeenCalledTimes(1);
      const jobs: Array<{
        name: string;
        data: { probeIngest: { jobType: string } };
        opts: { deduplication: { id: string; keepLastIfActive: boolean } };
      }> = mockAddBulk.mock.calls[0]![0] as never;
      expect(jobs).toHaveLength(1);
      expect(jobs[0]!.data.probeIngest.jobType).toBe(
        "monitor-sweep-evaluation",
      );
      expect(jobs[0]!.opts.deduplication.keepLastIfActive).toBe(true);
    });

    test("processMonitorSweepEvaluationFromQueue re-hydrates Dates and ObjectIDs for server, incoming-request, incoming-email, and probe-status jobs", async () => {
      const monitorResourceSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(MonitorResourceUtil, "monitorResource")
        .mockResolvedValue({} as never);
      const probeStatusEvalSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ProbeStatusMonitorEvaluator, "evaluateMonitor")
        .mockResolvedValue(undefined);
      jest
        .spyOn(MonitorService, "findOneById")
        .mockResolvedValue(new Monitor(MONITOR_ID));

      await processMonitorSweepEvaluationFromQueue({
        kind: "server-monitor",
        monitorId: MONITOR_ID.toString(),
        projectId: PROJECT_ID.toString(),
        payload: {
          hostname: "web-01",
          requestReceivedAt: "2026-11-29T10:00:00.000Z",
          timeNow: "2026-11-29T10:05:00.000Z",
        },
      });

      await processMonitorSweepEvaluationFromQueue({
        kind: "incoming-request",
        monitorId: MONITOR_ID.toString(),
        projectId: PROJECT_ID.toString(),
        payload: {
          incomingRequestReceivedAt: "2026-11-29T10:00:00.000Z",
          checkedAt: "2026-11-29T10:05:00.000Z",
        },
      });

      await processMonitorSweepEvaluationFromQueue({
        kind: "incoming-email",
        monitorId: MONITOR_ID.toString(),
        projectId: PROJECT_ID.toString(),
        payload: {
          emailReceivedAt: "2026-11-29T10:00:00.000Z",
          checkedAt: "2026-11-29T10:05:00.000Z",
          emailFrom: "ops@example.com",
          emailTo: "monitor@example.com",
          emailSubject: "Heartbeat",
          emailBody: "OK",
        },
      });

      await processMonitorSweepEvaluationFromQueue({
        kind: "probe-status",
        monitorId: MONITOR_ID.toString(),
        projectId: PROJECT_ID.toString(),
      });

      expect(monitorResourceSpy).toHaveBeenCalledTimes(3);
      const serverArg: {
        monitorId: ObjectID;
        requestReceivedAt: Date;
        onlyCheckRequestReceivedAt: boolean;
      } = monitorResourceSpy.mock.calls[0]![0] as never;
      expect(serverArg.monitorId).toBeInstanceOf(ObjectID);
      expect(serverArg.requestReceivedAt).toBeInstanceOf(Date);
      expect(serverArg.onlyCheckRequestReceivedAt).toBe(true);

      expect(probeStatusEvalSpy).toHaveBeenCalledTimes(1);
    });
  });
});
