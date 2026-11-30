import Monitor from "../../../../Models/DatabaseModels/Monitor";
import MetricType from "../../../../Models/DatabaseModels/MetricType";
import Probe, {
  ProbeConnectionStatus,
} from "../../../../Models/DatabaseModels/Probe";
import ScheduledMaintenance from "../../../../Models/DatabaseModels/ScheduledMaintenance";
import TelemetryException from "../../../../Models/DatabaseModels/TelemetryException";
import DataMigration from "../../../../Models/DatabaseModels/DataMigration";
import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../../Server/Infrastructure/Redis";
import CacheGenerations from "../../../../Server/Infrastructure/CacheGenerations";
import DataMigrationService from "../../../../Server/Services/DataMigrationService";
import DatabaseService from "../../../../Server/Services/DatabaseService";
import MetricService, {
  MetricService as MetricServiceClass,
  MonitorWindowAggregate,
} from "../../../../Server/Services/MetricService";
import MetricTypeService from "../../../../Server/Services/MetricTypeService";
import MonitorProbeService from "../../../../Server/Services/MonitorProbeService";
import MonitorService from "../../../../Server/Services/MonitorService";
import MonitorStatusTimelineService, {
  FIRST_MEASURED_AT_UPTIME_HISTORY_MIGRATION_NAME,
  Service as MonitorStatusTimelineServiceClass,
} from "../../../../Server/Services/MonitorStatusTimelineService";
import ProbeService from "../../../../Server/Services/ProbeService";
import ScheduledMaintenanceService from "../../../../Server/Services/ScheduledMaintenanceService";
import ScheduledMaintenanceStateService from "../../../../Server/Services/ScheduledMaintenanceStateService";
import TelemetryExceptionService from "../../../../Server/Services/TelemetryExceptionService";
import { Statement } from "../../../../Server/Utils/AnalyticsDatabase/Statement";
import CompareCriteria from "../../../../Server/Utils/Monitor/Criteria/CompareCriteria";
import EvaluateOverTime, {
  OverTimeEvaluation,
  OverTimeEvaluationStatus,
} from "../../../../Server/Utils/Monitor/Criteria/EvaluateOverTime";
import LazyPlatformResourceBreakdownLoader from "../../../../Server/Utils/Monitor/LazyPlatformResourceBreakdownLoader";
import MonitorEvaluationConfigCache from "../../../../Server/Utils/Monitor/MonitorEvaluationConfigCache";
import MonitorMaintenanceSuppression from "../../../../Server/Utils/Monitor/MonitorMaintenanceSuppression";
import MonitorProbeLastResults from "../../../../Server/Utils/Monitor/MonitorProbeLastResults";
import MonitorProbeVerdictStore, {
  CompactProbeVerdict,
} from "../../../../Server/Utils/Monitor/MonitorProbeVerdictStore";
import { AggregationTemporality } from "../../../../Models/AnalyticsModels/Metric";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "../../../../Types/Monitor/CriteriaFilter";
import MonitorCriteria from "../../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import { PerSeriesCriteriaMatch } from "../../../../Types/Probe/ProbeApiIngestResponse";
import ProbeMonitorResponse from "../../../../Types/Probe/ProbeMonitorResponse";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

const PROJECT_ID: ObjectID = new ObjectID(
  "11111111-1111-4111-8111-111111111111",
);
const MONITOR_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-222222222222",
);
const PROBE_ID: ObjectID = new ObjectID("33333333-3333-4333-8333-333333333333");
const STEP_ID: ObjectID = new ObjectID("44444444-4444-4444-8444-444444444444");

function buildStep(filterOverrides?: Partial<CriteriaFilter>): MonitorStep {
  const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
  instance.data = {
    id: "crit-1",
    name: "Offline",
    description: "",
    filterCondition: "All" as never,
    filters: [
      {
        checkOn: CheckOn.IsOnline,
        filterType: FilterType.False,
        value: undefined,
        ...(filterOverrides || {}),
      },
    ],
    changeMonitorStatus: true,
    monitorStatusId: undefined,
    createIncidents: true,
    createAlerts: false,
    incidents: [],
    alerts: [],
  };

  const criteria: MonitorCriteria = new MonitorCriteria();
  criteria.data = {
    monitorCriteriaInstanceArray: [instance],
  };

  const step: MonitorStep = new MonitorStep();
  step.data = {
    id: STEP_ID.toString(),
    monitorCriteria: criteria,
  } as MonitorStep["data"];

  return step;
}

describe("Monitor Evaluation 1M+ Scale Optimizations (#11746)", () => {
  beforeEach(() => {
    MonitorEvaluationConfigCache.clear();
    MonitorMaintenanceSuppression.clearCache();
    MetricTypeService.clearCatalogCache();
    TelemetryExceptionService.clearGroupFingerprints();
    MonitorStatusTimelineServiceClass.resetFirstMeasuredAtMigrationCache();
  });

  afterEach(() => {
    jest.restoreAllMocks();
    MonitorEvaluationConfigCache.clear();
    MonitorMaintenanceSuppression.clearCache();
    MetricTypeService.clearCatalogCache();
    TelemetryExceptionService.clearGroupFingerprints();
    MonitorStatusTimelineServiceClass.resetFirstMeasuredAtMigrationCache();
  });

  describe("1. MonitorEvaluationConfigCache", () => {
    test("serves shallow clones from L1 cache and reloads after invalidation", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);

      let genCounter: number = 1;
      jest
        .spyOn(CacheGenerations.prototype, "get")
        .mockImplementation(async (): Promise<string> => {
          return `gen-${genCounter}`;
        });
      jest
        .spyOn(CacheGenerations.prototype, "bump")
        .mockImplementation(async (): Promise<void> => {
          genCounter += 1;
        });

      let readCount: number = 0;
      const read: () => Promise<Monitor | null> =
        async (): Promise<Monitor | null> => {
          readCount += 1;
          const monitor: Monitor = new Monitor(MONITOR_ID);
          monitor.name = `Monitor v${readCount}`;
          monitor.projectId = PROJECT_ID;
          return monitor;
        };

      const first: Monitor | null =
        await MonitorEvaluationConfigCache.getOrLoad({
          monitorId: MONITOR_ID,
          read: read,
        });
      const second: Monitor | null =
        await MonitorEvaluationConfigCache.getOrLoad({
          monitorId: MONITOR_ID,
          read: read,
        });

      expect(readCount).toBe(1);
      expect(first?.name).toBe("Monitor v1");
      expect(second?.name).toBe("Monitor v1");
      // Shallow clone isolation: mutating one caller's copy does not poison the cache.
      expect(first).not.toBe(second);
      first!.name = "Mutated";
      const third: Monitor | null =
        await MonitorEvaluationConfigCache.getOrLoad({
          monitorId: MONITOR_ID,
          read: read,
        });
      expect(third?.name).toBe("Monitor v1");

      // Invalidating bumps generation and reloads cleanly.
      await MonitorEvaluationConfigCache.invalidateMonitors([MONITOR_ID]);
      const reloaded: Monitor | null =
        await MonitorEvaluationConfigCache.getOrLoad({
          monitorId: MONITOR_ID,
          read: read,
        });
      expect(readCount).toBe(2);
      expect(reloaded?.name).toBe("Monitor v2");
    });

    test("bypasses cache completely when Redis is disconnected", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(false);

      let readCount: number = 0;
      const read: () => Promise<Monitor | null> =
        async (): Promise<Monitor | null> => {
          readCount += 1;
          return new Monitor(MONITOR_ID);
        };

      await MonitorEvaluationConfigCache.getOrLoad({
        monitorId: MONITOR_ID,
        read: read,
      });
      await MonitorEvaluationConfigCache.getOrLoad({
        monitorId: MONITOR_ID,
        read: read,
      });

      expect(readCount).toBe(2);
    });

    test("touchesCachedColumn distinguishes config columns from high-churn heartbeat columns", () => {
      expect(
        MonitorEvaluationConfigCache.touchesCachedColumn({
          monitorSteps: {},
        }),
      ).toBe(true);
      expect(
        MonitorEvaluationConfigCache.touchesCachedColumn({
          currentMonitorStatusId: ObjectID.generate(),
        }),
      ).toBe(true);
      expect(
        MonitorEvaluationConfigCache.touchesCachedColumn({
          incomingRequestMonitorHeartbeatCheckedAt: new Date(),
          telemetryMonitorNextMonitorAt: new Date(),
        }),
      ).toBe(false);
    });

    test("MonitorService direct column updates invalidate cached config when a cached column changes", async () => {
      const invalidateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(MonitorEvaluationConfigCache, "invalidateMonitor")
        .mockResolvedValue(undefined);
      const updateUnlockedSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(
          DatabaseService.prototype,
          "updateColumnsByIdIfUnlockedWithoutHooks",
        )
        .mockResolvedValue(true);
      const compareAndSetSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(
          DatabaseService.prototype,
          "compareAndSetColumnsByIdWithoutHooks",
        )
        .mockResolvedValue(true);

      await MonitorService.updateColumnsByIdIfUnlockedWithoutHooks({
        id: MONITOR_ID,
        data: { firstMeasuredAt: new Date() },
      });
      expect(invalidateSpy).toHaveBeenCalledTimes(1);
      expect(invalidateSpy).toHaveBeenCalledWith(MONITOR_ID);

      // Non-cached heartbeat column writes do not invalidate.
      await MonitorService.updateColumnsByIdIfUnlockedWithoutHooks({
        id: MONITOR_ID,
        data: { incomingRequestMonitorHeartbeatCheckedAt: new Date() },
      });
      expect(invalidateSpy).toHaveBeenCalledTimes(1);

      // Failed conditional write (updated === false) does not invalidate.
      updateUnlockedSpy.mockResolvedValueOnce(false);
      await MonitorService.updateColumnsByIdIfUnlockedWithoutHooks({
        id: MONITOR_ID,
        data: { firstMeasuredAt: new Date() },
      });
      expect(invalidateSpy).toHaveBeenCalledTimes(1);

      await MonitorService.compareAndSetColumnsByIdWithoutHooks({
        id: MONITOR_ID,
        expectedData: { currentMonitorStatusId: ObjectID.generate() },
        data: { currentMonitorStatusId: ObjectID.generate() },
      });
      expect(invalidateSpy).toHaveBeenCalledTimes(2);

      compareAndSetSpy.mockResolvedValueOnce(false);
      await MonitorService.compareAndSetColumnsByIdWithoutHooks({
        id: MONITOR_ID,
        expectedData: { currentMonitorStatusId: ObjectID.generate() },
        data: { currentMonitorStatusId: ObjectID.generate() },
      });
      expect(invalidateSpy).toHaveBeenCalledTimes(2);
    });
  });

  describe("2. MonitorProbeVerdictStore & MonitorProbeLastResults TOAST throttling", () => {
    test("canReuseCompactVerdict allows stateless steps and rejects time-dependent/stateful steps", () => {
      expect(MonitorProbeVerdictStore.canReuseCompactVerdict(buildStep())).toBe(
        true,
      );

      expect(
        MonitorProbeVerdictStore.canReuseCompactVerdict(
          buildStep({ evaluateOverTime: true }),
        ),
      ).toBe(false);

      expect(
        MonitorProbeVerdictStore.canReuseCompactVerdict(
          buildStep({ checkOn: CheckOn.ExpiresInDays }),
        ),
      ).toBe(false);

      const stepWithRecovery: MonitorStep = buildStep();
      stepWithRecovery.data!.monitorCriteria.data!.monitorCriteriaInstanceArray[0]!.data!.recoveryFilters =
        [
          {
            checkOn: CheckOn.IsOnline,
            filterType: FilterType.True,
            value: undefined,
          },
        ];
      expect(
        MonitorProbeVerdictStore.canReuseCompactVerdict(stepWithRecovery),
      ).toBe(false);
    });

    test("getVerdicts uses one batch MGET and filters out stale criteriaHash entries", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);

      const step: MonitorStep = buildStep();
      const currentHash: string =
        MonitorProbeVerdictStore.getCriteriaHash(step);
      const probeA: ObjectID = ObjectID.generate();
      const probeB: ObjectID = ObjectID.generate();

      const freshVerdict: CompactProbeVerdict = {
        probeId: probeA.toString(),
        monitorId: MONITOR_ID.toString(),
        stepId: STEP_ID.toString(),
        criteriaHash: currentHash,
        hasResult: true,
        criteriaMetId: "crit-1",
        statusCriteriaId: "crit-1",
        rootCause: "Offline",
        statusRootCause: "Offline",
        checkedAt: Date.now(),
      };
      const staleVerdict: CompactProbeVerdict = {
        ...freshVerdict,
        probeId: probeB.toString(),
        criteriaHash: "outdated-hash",
      };

      const getStringsSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(GlobalCache, "getStrings")
        .mockResolvedValue([
          JSON.stringify(freshVerdict),
          JSON.stringify(staleVerdict),
        ]);

      const verdicts: Map<string, CompactProbeVerdict> =
        await MonitorProbeVerdictStore.getVerdicts({
          monitorId: MONITOR_ID,
          stepId: STEP_ID.toString(),
          expectedCriteriaHash: currentHash,
          probeIds: [probeA, probeB],
        });

      expect(getStringsSpy).toHaveBeenCalledTimes(1);
      expect(verdicts.size).toBe(1);
      expect(verdicts.get(probeA.toString().toLowerCase())?.criteriaMetId).toBe(
        "crit-1",
      );
      expect(verdicts.has(probeB.toString().toLowerCase())).toBe(false);
    });

    test("computeStateFingerprint ignores jittery latency while detecting outcome flips", () => {
      const base: ProbeMonitorResponse = {
        projectId: PROJECT_ID,
        monitorId: MONITOR_ID,
        monitorStepId: STEP_ID,
        probeId: PROBE_ID,
        isOnline: true,
        responseCode: 200,
        responseTimeInMs: 42,
        failureCause: "",
        monitoredAt: new Date("2026-11-29T10:00:00.000Z"),
      };
      const steadyNext: ProbeMonitorResponse = {
        ...base,
        responseTimeInMs: 87,
        monitoredAt: new Date("2026-11-29T10:01:00.000Z"),
      };
      const statusFlip: ProbeMonitorResponse = {
        ...base,
        isOnline: false,
        responseCode: 503,
      };

      expect(MonitorProbeLastResults.computeStateFingerprint(base)).toBe(
        MonitorProbeLastResults.computeStateFingerprint(steadyNext),
      );
      expect(MonitorProbeLastResults.computeStateFingerprint(base)).not.toBe(
        MonitorProbeLastResults.computeStateFingerprint(statusFlip),
      );
    });

    test("shouldPersistLastMonitoringLog throttles identical steady-state writes via atomic Redis fence", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);

      const seen: Map<string, string> = new Map<string, string>();
      jest
        .spyOn(GlobalCache, "setStringIfChanged")
        .mockImplementation(
          async (
            namespace: string,
            key: string,
            value: string,
          ): Promise<boolean> => {
            const fullKey: string = `${namespace}:${key}`;
            if (seen.get(fullKey) === value) {
              return false;
            }
            seen.set(fullKey, value);
            return true;
          },
        );

      const first: boolean =
        await MonitorProbeLastResults.shouldPersistLastMonitoringLog({
          monitorId: MONITOR_ID,
          probeId: PROBE_ID,
          reportedStepId: STEP_ID.toString(),
          stateFingerprint: "fp-healthy",
        });
      const secondSteady: boolean =
        await MonitorProbeLastResults.shouldPersistLastMonitoringLog({
          monitorId: MONITOR_ID,
          probeId: PROBE_ID,
          reportedStepId: STEP_ID.toString(),
          stateFingerprint: "fp-healthy",
        });
      const thirdChanged: boolean =
        await MonitorProbeLastResults.shouldPersistLastMonitoringLog({
          monitorId: MONITOR_ID,
          probeId: PROBE_ID,
          reportedStepId: STEP_ID.toString(),
          stateFingerprint: "fp-offline",
        });

      expect(first).toBe(true);
      expect(secondSteady).toBe(false);
      expect(thirdChanged).toBe(true);
    });
  });

  describe("3. MonitorProbeService claim lock scope & flags CTE short-circuit", () => {
    test("fetches monitorSteps outside FOR NO KEY UPDATE lock and gates flags CTE on short batches", async () => {
      const queries: Array<{ sql: string; params: Array<unknown> }> = [];
      const claimedMonitorId: string = MONITOR_ID.toString();

      jest.spyOn(MonitorProbeService, "getRepository").mockReturnValue({
        manager: {
          query: async (
            sql: string,
            params: Array<unknown>,
          ): Promise<Array<unknown>> => {
            queries.push({ sql, params });
            if (sql.includes("FOR NO KEY UPDATE")) {
              return [
                {
                  _id: ObjectID.generate().toString(),
                  monitorId: claimedMonitorId,
                  projectId: PROJECT_ID.toString(),
                  monitoringInterval: "* * * * *",
                  monitorType: MonitorType.Website,
                  hasDisabledOrDisconnected: false,
                  hasOtherEnabledConnected: false,
                },
              ];
            }
            if (sql.includes('m."monitorSteps"')) {
              return [
                {
                  monitorId: claimedMonitorId,
                  monitorSteps: { data: { monitorStepsInstanceArray: [] } },
                },
              ];
            }
            return [];
          },
        },
      } as never);

      await MonitorProbeService.claimMonitorProbesForProbing({
        probeId: PROBE_ID,
        limit: 1,
      });

      expect(queries.length).toBeGreaterThanOrEqual(2);
      const claimSql: string = queries[0]!.sql;
      expect(claimSql).not.toContain('m."monitorSteps"');
      expect(claimSql).toContain('(SELECT count(*) FROM "claimable") < $3');

      const stepsSql: string = queries[1]!.sql;
      expect(stepsSql).toContain('m."monitorSteps"');
      expect(stepsSql).not.toContain("FOR NO KEY UPDATE");
    });
  });

  describe("4. MonitorMaintenanceSuppression per-project cache", () => {
    test("caches active maintenance windows per project and invalidates on state transition", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);

      let genCounter: number = 1;
      jest
        .spyOn(CacheGenerations.prototype, "get")
        .mockImplementation(async (): Promise<string> => {
          return `maint-gen-${genCounter}`;
        });
      jest
        .spyOn(CacheGenerations.prototype, "bump")
        .mockImplementation(async (): Promise<void> => {
          genCounter += 1;
        });

      jest
        .spyOn(
          ScheduledMaintenanceStateService,
          "getInProgressScheduledMaintenanceStateIds",
        )
        .mockResolvedValue([ObjectID.generate()]);

      const findBySpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(ScheduledMaintenanceService, "findBy")
        .mockResolvedValue([] as Array<ScheduledMaintenance>);

      const testMonitor: Monitor = new Monitor(MONITOR_ID);
      testMonitor.projectId = PROJECT_ID;
      testMonitor.monitorType = MonitorType.Metrics;
      testMonitor.labels = [];

      const matchesPerSeries: Array<PerSeriesCriteriaMatch> = [
        {
          fingerprint: "host:web-01",
          labels: { "host.name": "web-01" },
          criteriaId: "crit-1",
          criteriaInstance: {} as MonitorCriteriaInstance,
          rootCause: "High CPU",
        } as unknown as PerSeriesCriteriaMatch,
      ];

      await MonitorMaintenanceSuppression.getMaintenanceSuppression({
        monitor: testMonitor,
        matchesPerSeries,
      });
      await MonitorMaintenanceSuppression.getMaintenanceSuppression({
        monitor: testMonitor,
        matchesPerSeries,
      });

      expect(findBySpy).toHaveBeenCalledTimes(1);

      await MonitorMaintenanceSuppression.invalidateProject(PROJECT_ID);

      await MonitorMaintenanceSuppression.getMaintenanceSuppression({
        monitor: testMonitor,
        matchesPerSeries,
      });

      expect(findBySpy).toHaveBeenCalledTimes(2);
    });
  });

  describe("5. ClickHouse SQL pushdown for EvaluateOverTime (#10823)", () => {
    test("MetricService.aggregateMonitorWindow builds 1-row SQL with quantileExactInclusive, countIf, minIf, maxIf, and arrayDifference", async () => {
      const captured: Array<Statement> = [];
      const service: MetricServiceClass = new MetricServiceClass();

      jest.spyOn(service, "executeQuery").mockImplementation((async (
        statement: Statement,
      ) => {
        captured.push(statement);
        return {
          json: async () => {
            return {
              data: [
                {
                  sampleCount: "50000",
                  avgValue: 250.5,
                  sumValue: 12525000,
                  minValue: 10,
                  maxValue: 9500,
                  quantileValue: 8200,
                  matchCount: "1",
                  matchMinValue: 9500,
                  matchMaxValue: 9500,
                  firstAt: "2026-11-29 10:00:00.000",
                  lastAt: "2026-11-29 10:05:00.000",
                  widestGapMs: "60000",
                },
              ],
            };
          },
        };
      }) as never);

      // Stub database name so aggregateMonitorWindow does not require live ClickHouse.
      (service as unknown as { database: unknown }).database = {
        getDatasourceOptions: () => {
          return { database: "oneuptime" };
        },
      };

      const agg: MonitorWindowAggregate = await service.aggregateMonitorWindow({
        projectId: PROJECT_ID,
        monitorId: MONITOR_ID,
        metricName: "response_time",
        windowStart: new Date("2026-11-29T10:00:00.000Z"),
        windowEnd: new Date("2026-11-29T10:05:00.000Z"),
        percentile: 95,
        condition: { comparison: "gt", threshold: 8000 },
        includeWidestGap: true,
      });

      expect(captured).toHaveLength(1);
      const sql: string = captured[0]!.query;
      expect(sql).toContain("count() AS sampleCount");
      expect(sql).toContain("avg(assumeNotNull(value)) AS avgValue");
      expect(sql).toContain(
        "quantileExactInclusive(0.95)(assumeNotNull(value)) AS quantileValue",
      );
      expect(sql).toContain("countIf(assumeNotNull(value) >");
      expect(sql).toContain("minIf(assumeNotNull(value)");
      expect(sql).toContain("maxIf(assumeNotNull(value)");
      expect(sql).toContain("arrayMax(arrayDifference(arraySort(");

      expect(agg.sampleCount).toBe(50000);
      expect(agg.avgValue).toBe(250.5);
      expect(agg.quantileValue).toBe(8200);
      expect(agg.matchCount).toBe(1);
      expect(agg.matchMinValue).toBe(9500);
      expect(agg.matchMaxValue).toBe(9500);
      expect(agg.widestGapMs).toBe(60000);
    });

    test("handles 50,000+ samples without stack overflow and preserves exact reading counts in messages", async () => {
      // Directly exercise loop-based min/max in CompareCriteria.reduceWindow with 150,000 elements.
      const hugeArray: Array<number> = new Array<number>(150_000);
      for (let i: number = 0; i < hugeArray.length; i++) {
        hugeArray[i] = i + 1;
      }
      expect(
        CompareCriteria.reduceWindow({
          values: hugeArray,
          evaluationType: EvaluateOverTimeType.MaximumValue,
        }),
      ).toEqual([150_000]);
      expect(
        CompareCriteria.reduceWindow({
          values: hugeArray,
          evaluationType: EvaluateOverTimeType.MunimumValue,
        }),
      ).toEqual([1]);

      // Exercise EvaluateOverTime + CompareCriteria formatting with 50,000-sample SQL aggregate.
      const now: Date = new Date("2026-11-29T10:05:00.000Z");
      jest.useFakeTimers();
      jest.setSystemTime(now);

      try {
        jest.spyOn(MetricService, "aggregateMonitorWindow").mockResolvedValue({
          sampleCount: 50000,
          avgValue: 250,
          sumValue: 12500000,
          minValue: 10,
          maxValue: 9500,
          quantileValue: null,
          matchCount: 1,
          matchMinValue: 9500,
          matchMaxValue: 9500,
          firstAt: new Date("2026-11-29T10:00:00.000Z"),
          lastAt: now,
          widestGapMs: null,
        });

        const filter: CriteriaFilter = {
          checkOn: CheckOn.ResponseTime,
          filterType: FilterType.GreaterThan,
          value: 8000,
          evaluateOverTime: true,
          evaluateOverTimeOptions: {
            timeValueInMinutes: 5,
            evaluateOverTimeType: EvaluateOverTimeType.AnyValue,
          },
        };

        const evaluation: OverTimeEvaluation =
          await EvaluateOverTime.evaluateOverTime({
            projectId: PROJECT_ID,
            monitorId: MONITOR_ID,
            criteriaFilter: filter,
            monitoringInterval: "* * * * *",
          });

        expect(evaluation.status).toBe(OverTimeEvaluationStatus.Evaluated);
        expect(evaluation.sampleCount).toBe(50000);

        const message: string | null = CompareCriteria.compareCriteriaNumbers({
          value: evaluation.value as Array<number>,
          threshold: 8000,
          criteriaFilter: filter,
        });

        expect(message).toContain("was 9500 in 1 of 50000 readings");
      } finally {
        jest.useRealTimers();
      }
    });
  });

  describe("6. Cached MetricType catalog & TelemetryException excluded fingerprints", () => {
    test("MetricTypeService.getCatalogByNames caches hits and misses in L1/Redis and invalidates on write", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);

      let gen: number = 1;
      jest
        .spyOn(CacheGenerations.prototype, "get")
        .mockImplementation(async (): Promise<string> => {
          return `mt-gen-${gen}`;
        });
      jest
        .spyOn(CacheGenerations.prototype, "bump")
        .mockImplementation(async (): Promise<void> => {
          gen += 1;
        });

      const redisStore: Map<string, string> = new Map<string, string>();
      jest
        .spyOn(GlobalCache, "getStrings")
        .mockImplementation(
          async (
            namespace: string,
            keys: Array<string>,
          ): Promise<Array<string | null>> => {
            return keys.map((key: string): string | null => {
              return redisStore.get(`${namespace}:${key}`) ?? null;
            });
          },
        );
      jest
        .spyOn(GlobalCache, "setStrings")
        .mockImplementation(
          async (
            namespace: string,
            entries: Array<{ key: string; value: string }>,
          ): Promise<void> => {
            for (const entry of entries) {
              redisStore.set(`${namespace}:${entry.key}`, entry.value);
            }
          },
        );

      const cpuMetric: MetricType = new MetricType();
      cpuMetric.name = "system.cpu.utilization";
      cpuMetric.unit = "%";
      cpuMetric.isMonotonic = false;
      cpuMetric.aggregationTemporality = AggregationTemporality.Cumulative;

      const findBySpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(MetricTypeService, "findBy")
        .mockResolvedValue([cpuMetric]);

      const first: Array<MetricType> =
        await MetricTypeService.getCatalogByNames({
          projectId: PROJECT_ID,
          names: ["system.cpu.utilization", "nonexistent.metric"],
        });
      expect(first).toHaveLength(1);
      expect(first[0]!.unit).toBe("%");
      expect(findBySpy).toHaveBeenCalledTimes(1);

      // Second read hits L1 for both present and negative-cached missing metric.
      const second: Array<MetricType> =
        await MetricTypeService.getCatalogByNames({
          projectId: PROJECT_ID,
          names: ["system.cpu.utilization", "nonexistent.metric"],
        });
      expect(second).toHaveLength(1);
      expect(findBySpy).toHaveBeenCalledTimes(1);

      // Invalidation bumps generation and reloads from Postgres.
      await MetricTypeService.invalidateCatalogCacheForProjects([PROJECT_ID]);
      await MetricTypeService.getCatalogByNames({
        projectId: PROJECT_ID,
        names: ["system.cpu.utilization"],
      });
      expect(findBySpy).toHaveBeenCalledTimes(2);
    });

    test("TelemetryExceptionService.getResolvedOrArchivedFingerprints caches by generation and invalidates on forgetGroupFingerprints", async () => {
      jest.spyOn(Redis, "isConnected").mockReturnValue(true);

      let gen: number = 1;
      jest
        .spyOn(CacheGenerations.prototype, "get")
        .mockImplementation(async (): Promise<string> => {
          return `ex-gen-${gen}`;
        });
      jest
        .spyOn(CacheGenerations.prototype, "bump")
        .mockImplementation(async (): Promise<void> => {
          gen += 1;
        });

      const redisStore: Map<string, string> = new Map<string, string>();
      jest
        .spyOn(GlobalCache, "getString")
        .mockImplementation(
          async (namespace: string, key: string): Promise<string | null> => {
            return redisStore.get(`${namespace}:${key}`) ?? null;
          },
        );
      jest
        .spyOn(GlobalCache, "setString")
        .mockImplementation(
          async (
            namespace: string,
            key: string,
            value: string,
          ): Promise<void> => {
            redisStore.set(`${namespace}:${key}`, value);
          },
        );

      const ex: TelemetryException = new TelemetryException(
        ObjectID.generate(),
      );
      ex.fingerprint = "fp-resolved-1";
      ex.lastSeenAt = new Date();

      const findBySpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(TelemetryExceptionService, "findBy")
        .mockResolvedValue([ex]);
      jest
        .spyOn(TelemetryExceptionService, "getMergedFingerprintsBySurvivor")
        .mockResolvedValue(new Map());

      const first: Array<string> =
        await TelemetryExceptionService.getResolvedOrArchivedFingerprints({
          projectId: PROJECT_ID,
          resolved: true,
          archived: false,
        });
      expect(first).toEqual(["fp-resolved-1"]);
      expect(findBySpy).toHaveBeenCalledTimes(1);

      // Cached in L1 on second call: zero DB reads.
      const second: Array<string> =
        await TelemetryExceptionService.getResolvedOrArchivedFingerprints({
          projectId: PROJECT_ID,
          resolved: true,
          archived: false,
        });
      expect(second).toEqual(["fp-resolved-1"]);
      expect(findBySpy).toHaveBeenCalledTimes(1);

      // Bumping generation invalidates immediately.
      await TelemetryExceptionService.forgetGroupFingerprints([PROJECT_ID]);
      await TelemetryExceptionService.getResolvedOrArchivedFingerprints({
        projectId: PROJECT_ID,
        resolved: true,
        archived: false,
      });
      expect(findBySpy).toHaveBeenCalledTimes(2);
    });
  });

  describe("7. Set-based refreshProbeStatus past 10,000 monitors & LazyPlatformResourceBreakdownLoader", () => {
    test("refreshProbeStatus keyset-paginates 12,500 monitors in 5,000-row chunks with set-based SQL and zero N+1 syncMonitorProbeFlags", async () => {
      const totalMonitors: number = 12_500;
      const allIds: Array<string> = Array.from(
        { length: totalMonitors },
        (_v: unknown, idx: number): string => {
          return `00000000-0000-4000-8000-${String(idx + 1).padStart(12, "0")}`;
        },
      );

      let selectPages: number = 0;
      let updateBatches: number = 0;
      const flippedId: string = allIds[totalMonitors - 1]!; // monitor #12,500 (past 10k!)

      jest.spyOn(MonitorService, "getRepository").mockReturnValue({
        manager: {
          query: async (
            sql: string,
            params: Array<unknown>,
          ): Promise<Array<unknown>> => {
            if (sql.includes('UPDATE "Monitor" AS m')) {
              updateBatches += 1;
              const batchIds: Array<string> = params[0] as Array<string>;
              if (batchIds.includes(flippedId)) {
                return [
                  {
                    monitorId: flippedId,
                    oldNoProbe: false,
                    newNoProbe: false,
                    oldAllDisconnected: false,
                    newAllDisconnected: true,
                    hasEnabled: true,
                    skipGlobalDisconnected: false,
                  },
                ];
              }
              return [];
            }

            if (sql.includes('FROM "MonitorProbe" mp')) {
              selectPages += 1;
              const cursor: string | null = params[1] as string | null;
              const limit: number = params[2] as number;
              const startIdx: number = cursor ? allIds.indexOf(cursor) + 1 : 0;
              return allIds
                .slice(startIdx, startIdx + limit)
                .map((id: string) => {
                  return { monitorId: id, isEnabled: true };
                });
            }

            return [];
          },
        },
      } as never);

      const syncOneSpy: ReturnType<typeof jest.spyOn> = jest.spyOn(
        MonitorService,
        "syncMonitorProbeFlags",
      );
      const invalidateSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(MonitorEvaluationConfigCache, "invalidateMonitors")
        .mockResolvedValue(undefined);
      const probe: Probe = new Probe(PROBE_ID);
      probe.name = "EU-West Probe";
      probe.connectionStatus = ProbeConnectionStatus.Disconnected;
      jest.spyOn(ProbeService, "findOneById").mockResolvedValue(probe);

      const groupedNotifySpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(
          MonitorService,
          "notifyOwnersOfMonitorsAffectedByProbeStatusChange",
        )
        .mockResolvedValue(undefined);

      await MonitorService.refreshProbeStatus(PROBE_ID);

      // 12,500 monitors = 3 chunks (5000 + 5000 + 2500), past old 10,000 LIMIT_PER_PROJECT cap!
      expect(selectPages).toBe(3);
      expect(updateBatches).toBe(3);
      expect(syncOneSpy).not.toHaveBeenCalled();
      expect(invalidateSpy).toHaveBeenCalledTimes(1);
      expect(groupedNotifySpy).toHaveBeenCalledTimes(1);
      expect(
        (
          groupedNotifySpy.mock.calls[0]![0] as {
            monitorIds: Array<ObjectID>;
          }
        ).monitorIds.map((id: ObjectID): string => {
          return id.toString();
        }),
      ).toEqual([flippedId]);
    });

    test("LazyPlatformResourceBreakdownLoader executes deferred loader once and memoizes", async () => {
      const target: { loaded?: boolean } = {};
      let runs: number = 0;

      LazyPlatformResourceBreakdownLoader.register(
        target,
        async (): Promise<void> => {
          runs += 1;
          target.loaded = true;
        },
      );

      expect(LazyPlatformResourceBreakdownLoader.hasPendingLoader(target)).toBe(
        true,
      );
      expect(runs).toBe(0);

      await LazyPlatformResourceBreakdownLoader.ensureLoaded(target);
      await LazyPlatformResourceBreakdownLoader.ensureLoaded(target);

      expect(runs).toBe(1);
      expect(target.loaded).toBe(true);
    });
  });

  describe("8. MonitorStatusTimelineService cached DataMigrations check", () => {
    test("latches FIRST_MEASURED_AT_UPTIME_HISTORY_MIGRATION_NAME in memory and omits DataMigrations subquery from SQL", async () => {
      const migrationRow: DataMigration = new DataMigration(
        ObjectID.generate(),
      );
      migrationRow.name = FIRST_MEASURED_AT_UPTIME_HISTORY_MIGRATION_NAME;
      migrationRow.executed = true;

      const findOneSpy: ReturnType<typeof jest.spyOn> = jest
        .spyOn(DataMigrationService, "findOneBy")
        .mockResolvedValue(migrationRow);

      const capturedSql: Array<string> = [];
      jest
        .spyOn(MonitorStatusTimelineService, "getRepository")
        .mockReturnValue({
          manager: {
            query: async (sql: string): Promise<Array<unknown>> => {
              capturedSql.push(sql);
              return [];
            },
          },
        } as never);

      await MonitorStatusTimelineService.getDailyUptimeAggregate({
        monitorIds: [MONITOR_ID],
        startDate: new Date("2026-11-28T00:00:00.000Z"),
        endDate: new Date("2026-11-29T00:00:00.000Z"),
      });
      await MonitorStatusTimelineService.getDailyUptimeAggregate({
        monitorIds: [MONITOR_ID],
        startDate: new Date("2026-11-28T00:00:00.000Z"),
        endDate: new Date("2026-11-29T00:00:00.000Z"),
      });

      // Checked DataMigrations ONCE and latched true forever in this process.
      expect(findOneSpy).toHaveBeenCalledTimes(1);
      expect(capturedSql).toHaveLength(2);
      expect(capturedSql[0]!).not.toContain('"DataMigrations"');
      expect(capturedSql[1]!).not.toContain('"DataMigrations"');
      expect(capturedSql[0]!).toContain(
        "COALESCE(m.\"firstMeasuredAt\", 'infinity'::timestamptz)",
      );
    });
  });
});
