import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

jest.mock(
  "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetSettings",
  () => {
    return {
      __esModule: true,
      default: {
        getInstanceSettings: jest.fn(),
        getProjectOverrides: jest.fn(),
      },
    };
  },
);

jest.mock(
  "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetCounter",
  () => {
    const actual: Record<string, unknown> = jest.requireActual(
      "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetCounter",
    ) as Record<string, unknown>;

    return {
      __esModule: true,
      ...actual,
      default: {
        consume: jest.fn(),
        reconcile: jest.fn(),
        readDayCounters: jest.fn(),
      },
    };
  },
);

jest.mock(
  "../../../../Server/Utils/Telemetry/TelemetryIngestAttributionSettings",
  () => {
    return {
      __esModule: true,
      default: {
        getProjectConfig: jest.fn(),
        isAttributedProject: jest.fn(),
      },
    };
  },
);

jest.mock(
  "../../../../Server/Utils/Telemetry/TelemetryIngestAttributionCounter",
  () => {
    const actual: { default: Record<string, unknown> } = jest.requireActual(
      "../../../../Server/Utils/Telemetry/TelemetryIngestAttributionCounter",
    ) as { default: Record<string, unknown> };

    return {
      __esModule: true,
      ...actual,
      default: {
        getUsageField: (
          actual.default["getUsageField"] as (...args: Array<unknown>) => string
        ).bind(actual.default),
        settle: jest.fn(),
      },
    };
  },
);

jest.mock("../../../../Server/Utils/Logger", () => {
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

import TelemetryIngestionBudget, {
  TelemetryIngestionBudgetJobCharge,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionBudgetBatchMeter from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetBatchMeter";
import TelemetryIngestionBudgetCounter, {
  RECONCILE_SCRIPT,
  TelemetryIngestionBudgetDayCounters,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetCounter";
import TelemetryIngestionBudgetSettings from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetSettings";
import TelemetryIngestAttribution from "../../../../Server/Utils/Telemetry/TelemetryIngestAttribution";
import TelemetryIngestAttributionCounter, {
  TelemetryIngestAttributionSettle,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestAttributionCounter";
import TelemetryIngestAttributionSettings, {
  TelemetryIngestAttributionConfig,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestAttributionSettings";
import TelemetryUsageIngestTracker, {
  TRACKER_EXCLUDED_METRIC_NAMES,
} from "../../../../Server/Utils/TelemetryUsage/TelemetryUsageIngestTracker";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import { JSONObject } from "../../../../Types/JSON";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import { TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES } from "../../../../Types/Telemetry/TelemetryBillingExclusions";
import {
  getEmptyTelemetryIngestionBudgetStoredSettings,
  TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB,
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetStoredSettings,
} from "../../../../Types/Telemetry/TelemetryIngestionBudget";

type MockFn = jest.Mock;

const GB: number = TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB;
const PROJECT_ID: string = "7a7a7a7a-0000-4000-8000-000000000001";
const KEY_ID: string = "7a7a7a7a-0000-4000-8000-000000000002";
const TEAM_A: string = "7a7a7a7a-0000-4000-8000-000000000003";
const TEAM_B: string = "7a7a7a7a-0000-4000-8000-000000000004";
const HOST_A: string = "7a7a7a7a-0000-4000-8000-000000000005";
const HOST_B: string = "7a7a7a7a-0000-4000-8000-000000000006";
const NOW: Date = new Date("2026-11-09T12:00:00Z");

const reconcileMock: MockFn =
  TelemetryIngestionBudgetCounter.reconcile as unknown as MockFn;
const readDayCountersMock: MockFn =
  TelemetryIngestionBudgetCounter.readDayCounters as unknown as MockFn;
const settleAttributionMock: MockFn =
  TelemetryIngestAttributionCounter.settle as unknown as MockFn;
const getProjectConfigMock: MockFn =
  TelemetryIngestAttributionSettings.getProjectConfig as unknown as MockFn;
const getInstanceSettingsMock: MockFn =
  TelemetryIngestionBudgetSettings.getInstanceSettings as unknown as MockFn;
const getProjectOverridesMock: MockFn =
  TelemetryIngestionBudgetSettings.getProjectOverrides as unknown as MockFn;

const metricsBudget: (
  gb: number | null,
) => TelemetryIngestionBudgetStoredSettings = (
  gb: number | null,
): TelemetryIngestionBudgetStoredSettings => {
  const stored: TelemetryIngestionBudgetStoredSettings =
    getEmptyTelemetryIngestionBudgetStoredSettings();
  stored[ProductType.Metrics] = {
    dailyBudgetInGB: gb,
    rateLimitInMBPerSecond: null,
  };
  return stored;
};

const emptyDayCounters: (
  usedBytes: number,
) => TelemetryIngestionBudgetDayCounters = (
  usedBytes: number,
): TelemetryIngestionBudgetDayCounters => {
  return {
    usedBytes: usedBytes,
    droppedBytes: 0,
    droppedRequests: 0,
    throttledRequests: 0,
    warningCrossedAt: null,
    exhaustedAt: null,
    warningNoticeSentAt: null,
    exhaustedNoticeSentAt: null,
  };
};

beforeEach(() => {
  jest.clearAllMocks();
  TelemetryIngestAttribution.clearState();
  reconcileMock.mockResolvedValue(true as never);
  getInstanceSettingsMock.mockResolvedValue({
    budgets: getEmptyTelemetryIngestionBudgetStoredSettings(),
    warningPercent: 80,
    resetTime: "00:00",
    timezone: "UTC",
  } as never);
  getProjectOverridesMock.mockResolvedValue(null as never);
  readDayCountersMock.mockImplementation((async (days: Array<unknown>) => {
    return days.map(() => {
      return emptyDayCounters(0);
    });
  }) as never);
  settleAttributionMock.mockImplementation((async (
    data: TelemetryIngestAttributionSettle,
  ) => {
    return data.scopes.map(() => {
      return 1;
    });
  }) as never);
});

afterEach(() => {
  jest.clearAllMocks();
});

describe("TelemetryUsageIngestTracker billable stored row sizing", () => {
  test("matches estimateRowBytes for normal billable rows across all telemetry tables", () => {
    const rowsByTable: Array<[AnalyticsTableName, JSONObject]> = [
      [
        AnalyticsTableName.Metric,
        {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.Host,
          name: "system.cpu.utilization",
          value: 0.42,
          attributes: {
            "resource.host.name": "srv03",
            "resource.host.ip": JSON.stringify(
              Array.from({ length: 40 }, (_v: unknown, idx: number): string => {
                return `10.0.${Math.floor(idx / 256)}.${idx % 256}`;
              }),
            ),
          },
          attributeKeys: ["resource.host.name", "resource.host.ip"],
        },
      ],
      [
        AnalyticsTableName.Log,
        {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.OpenTelemetry,
          body: "request completed",
          attributes: { "resource.service.name": "checkout" },
        },
      ],
      [
        AnalyticsTableName.Span,
        {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.OpenTelemetry,
          name: "GET /checkout",
          attributes: { "http.method": "GET" },
        },
      ],
      [
        AnalyticsTableName.ExceptionInstance,
        {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.OpenTelemetry,
          exceptionType: "TypeError",
          message: "cannot read property",
        },
      ],
      [
        AnalyticsTableName.Profile,
        {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.OpenTelemetry,
          profileType: "cpu",
        },
      ],
      [
        AnalyticsTableName.ProfileSample,
        {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.OpenTelemetry,
          stacktrace: ["main", "handler", "db.query"],
        },
      ],
      [
        AnalyticsTableName.SecurityEvent,
        {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.OpenTelemetry,
          message: "ssh failed login",
        },
      ],
    ];

    for (const [tableName, row] of rowsByTable) {
      const expected: number =
        TelemetryUsageIngestTracker.estimateRowBytes(row);
      expect(
        TelemetryUsageIngestTracker.isBillableRow({ tableName, row }),
      ).toBe(true);
      expect(
        TelemetryUsageIngestTracker.estimateBillableRowBytes({
          tableName,
          row,
        }),
      ).toBe(expected);
      expect(
        TelemetryUsageIngestTracker.estimateBillableRowsBytes({
          tableName,
          rows: [row, row],
        }),
      ).toBe(expected * 2);
    }
  });

  test("excludes OneUptime operational entity types and reserved metric names from billable bytes", () => {
    for (const entityType of TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES) {
      const row: JSONObject = {
        projectId: PROJECT_ID,
        primaryEntityId: HOST_A,
        primaryEntityType: entityType,
        name: "custom.metric",
        value: 1,
      };
      expect(
        TelemetryUsageIngestTracker.isBillableRow({
          tableName: AnalyticsTableName.Metric,
          row,
        }),
      ).toBe(false);
      expect(
        TelemetryUsageIngestTracker.estimateBillableRowBytes({
          tableName: AnalyticsTableName.Metric,
          row,
        }),
      ).toBe(0);
    }

    for (const excludedName of TRACKER_EXCLUDED_METRIC_NAMES) {
      const row: JSONObject = {
        projectId: PROJECT_ID,
        primaryEntityId: HOST_A,
        primaryEntityType: ServiceType.RealUserMonitor,
        name: excludedName,
        value: 1,
      };
      expect(
        TelemetryUsageIngestTracker.estimateBillableRowBytes({
          tableName: AnalyticsTableName.Metric,
          row,
        }),
      ).toBe(0);
    }
  });

  test("captures ClickHouse denormalization expansion when shared resource attributes repeat across metric rows", () => {
    const bulkyHostIps: Array<string> = Array.from(
      { length: 60 },
      (_v: unknown, idx: number): string => {
        return `fe80::250:56ff:fe80:${idx.toString(16).padStart(4, "0")}`;
      },
    );
    const sharedResourceJson: string = JSON.stringify(bulkyHostIps);

    // One OTLP batch sends resource attributes ONCE, with 100 lightweight datapoints.
    const wireEstimateBytes: number =
      Buffer.byteLength(sharedResourceJson, "utf8") + 100 * 64;

    const metricRows: Array<JSONObject> = Array.from(
      { length: 100 },
      (_v: unknown, idx: number): JSONObject => {
        return {
          projectId: PROJECT_ID,
          primaryEntityId: HOST_A,
          primaryEntityType: ServiceType.Host,
          name: `system.metric.${idx}`,
          value: idx,
          attributes: {
            "resource.host.name": "srv03",
            "resource.host.ip": sharedResourceJson,
          },
          attributeKeys: ["resource.host.name", "resource.host.ip"],
        };
      },
    );

    const storedBytes: number =
      TelemetryUsageIngestTracker.estimateBillableRowsBytes({
        tableName: AnalyticsTableName.Metric,
        rows: metricRows,
      });

    // Stored denormalized ClickHouse bytes expand far beyond the wire payload.
    expect(storedBytes).toBeGreaterThan(wireEstimateBytes * 15);
  });
});

describe("TelemetryIngestionBudget.reconcile with storedBytes", () => {
  const exactCharge: TelemetryIngestionBudgetJobCharge = {
    dayId: "20261109T0000Z",
    signalSlug: "metrics",
    countedBytes: 50_000,
    isExact: true,
    scopes: [
      {
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: PROJECT_ID,
        warningBytes: 800_000,
      },
      {
        scope: TelemetryIngestionBudgetScope.IngestionKey,
        scopeId: KEY_ID,
        warningBytes: 400_000,
      },
    ],
  };

  test("reconciles expanded stored ClickHouse bytes even when the wire charge was exact", async () => {
    await TelemetryIngestionBudget.reconcile({
      charge: exactCharge,
      storedBytes: 2_500_000,
      now: NOW,
    });

    expect(reconcileMock).toHaveBeenCalledWith({
      dayId: "20261109T0000Z",
      signalSlug: "metrics",
      scopes: exactCharge.scopes,
      deltaBytes: 2_450_000,
      nowMs: NOW.getTime(),
    });
  });

  test("reconciles downward (negative delta) when drop filters or team budgets discard rows", async () => {
    await TelemetryIngestionBudget.reconcile({
      charge: exactCharge,
      storedBytes: 0,
      now: NOW,
    });

    expect(reconcileMock).toHaveBeenCalledWith({
      dayId: "20261109T0000Z",
      signalSlug: "metrics",
      scopes: exactCharge.scopes,
      deltaBytes: -50_000,
      nowMs: NOW.getTime(),
    });
  });

  test("skips Valkey update when storedBytes equals countedBytes or is invalid", async () => {
    await TelemetryIngestionBudget.reconcile({
      charge: exactCharge,
      storedBytes: 50_000,
    });
    await TelemetryIngestionBudget.reconcile({
      charge: exactCharge,
      storedBytes: Number.NaN,
    });
    await TelemetryIngestionBudget.reconcile({
      charge: exactCharge,
      storedBytes: -5,
    });

    expect(reconcileMock).not.toHaveBeenCalled();
  });

  test("RECONCILE_SCRIPT clamps negative used counters at 0", () => {
    expect(RECONCILE_SCRIPT).toContain("if after < 0 then");
    expect(RECONCILE_SCRIPT).toContain(
      "redis.call('HSET', KEYS[i], 'used', 0)",
    );
  });
});

describe("TelemetryIngestionBudgetBatchMeter and TelemetryIngestAttribution alignment", () => {
  const twoTeamConfig: () => TelemetryIngestAttributionConfig =
    (): TelemetryIngestAttributionConfig => {
      return {
        publishesUsageMetrics: true,
        budgets: [
          {
            scope: TelemetryIngestionBudgetScope.Team,
            scopeId: TEAM_A,
            dailyBudgetsInGB: metricsBudget(5),
          },
          {
            scope: TelemetryIngestionBudgetScope.Team,
            scopeId: TEAM_B,
            dailyBudgetsInGB: metricsBudget(5),
          },
        ],
        budgetsByResourceId: new Map([
          [HOST_A, [0]],
          [HOST_B, [1]],
        ]),
      };
    };

  const gateCharge: TelemetryIngestionBudgetJobCharge = {
    dayId: "20261109T0000Z",
    signalSlug: "metrics",
    countedBytes: 1000,
    isExact: true,
    scopes: [
      {
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: PROJECT_ID,
        warningBytes: null,
      },
      {
        scope: TelemetryIngestionBudgetScope.IngestionKey,
        scopeId: KEY_ID,
        warningBytes: null,
      },
    ],
  };

  test("charges each admitted resource its exact stored ClickHouse row bytes across team budgets and usage metrics", async () => {
    getProjectConfigMock.mockResolvedValue(twoTeamConfig() as never);

    const attribution: TelemetryIngestAttribution =
      (await TelemetryIngestAttribution.forBatch({
        projectId: PROJECT_ID,
        signal: ProductType.Metrics,
        bytes: 1000,
        receivedAt: NOW,
        now: NOW,
        gateCharge: gateCharge,
      }))!;

    const meter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter({
        attribution: attribution,
        reconcilesGateCharge: true,
      });

    expect(
      await attribution.admitResource({
        primaryEntityId: HOST_A,
        primaryEntityType: ServiceType.Host,
        name: "host/srv03",
        records: 1,
      }),
    ).toBe(true);
    expect(
      await attribution.admitResource({
        primaryEntityId: HOST_B,
        primaryEntityType: ServiceType.Host,
        name: "host/srv04",
        records: 1,
      }),
    ).toBe(true);

    const heavyRow: JSONObject = {
      projectId: PROJECT_ID,
      primaryEntityId: HOST_A,
      primaryEntityType: ServiceType.Host,
      name: "system.cpu.time",
      attributes: {
        "resource.host.ip": "10.0.0.1,".repeat(500),
      },
    };
    const lightRow: JSONObject = {
      projectId: PROJECT_ID,
      primaryEntityId: HOST_B,
      primaryEntityType: ServiceType.Host,
      name: "system.cpu.time",
      attributes: {
        "resource.host.name": "srv04",
      },
    };

    const heavyBytes: number = meter.recordRow({
      tableName: AnalyticsTableName.Metric,
      row: heavyRow,
    });
    const lightBytes: number = meter.recordRow({
      tableName: AnalyticsTableName.Metric,
      row: lightRow,
    });

    expect(meter.hasStoredBytesMeasurement()).toBe(true);
    expect(meter.getTotalStoredBytes()).toBe(heavyBytes + lightBytes);
    expect(heavyBytes).toBeGreaterThan(lightBytes * 10);

    await attribution.settle();

    expect(settleAttributionMock).toHaveBeenCalledTimes(1);
    const settled: TelemetryIngestAttributionSettle = settleAttributionMock.mock
      .calls[0]![0] as TelemetryIngestAttributionSettle;

    expect(settled.scopes).toEqual([
      expect.objectContaining({
        scope: TelemetryIngestionBudgetScope.Team,
        scopeId: TEAM_A,
        admittedBytes: heavyBytes,
        droppedBytes: 0,
      }),
      expect.objectContaining({
        scope: TelemetryIngestionBudgetScope.Team,
        scopeId: TEAM_B,
        admittedBytes: lightBytes,
        droppedBytes: 0,
      }),
    ]);
    expect(settled.usage).toEqual([
      {
        field: TelemetryIngestAttributionCounter.getUsageField({
          signalSlug: "metrics",
          resourceType: ServiceType.Host,
          resourceId: HOST_A,
          resourceName: "host/srv03",
        }),
        bytes: heavyBytes,
      },
      {
        field: TelemetryIngestAttributionCounter.getUsageField({
          signalSlug: "metrics",
          resourceType: ServiceType.Host,
          resourceId: HOST_B,
          resourceName: "host/srv04",
        }),
        bytes: lightBytes,
      },
    ]);
    expect(settled.refund).toBeNull();
  });

  test("avoids double-refunding gateCharge when a team budget drops a resource and caller settles stored bytes", async () => {
    getProjectConfigMock.mockResolvedValue(twoTeamConfig() as never);
    // Team A is exhausted (5 GB used); Team B still has room.
    readDayCountersMock.mockResolvedValue([
      emptyDayCounters(5 * GB),
      emptyDayCounters(0),
    ] as never);

    const attribution: TelemetryIngestAttribution =
      (await TelemetryIngestAttribution.forBatch({
        projectId: PROJECT_ID,
        signal: ProductType.Metrics,
        bytes: 1000,
        receivedAt: NOW,
        now: NOW,
        gateCharge: gateCharge,
      }))!;

    const meter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter({
        attribution: attribution,
        reconcilesGateCharge: true,
      });

    expect(
      await attribution.admitResource({
        primaryEntityId: HOST_A,
        primaryEntityType: ServiceType.Host,
        name: "host/srv03",
        records: 3,
      }),
    ).toBe(false);
    meter.recordDroppedRows();

    expect(
      await attribution.admitResource({
        primaryEntityId: HOST_B,
        primaryEntityType: ServiceType.Host,
        name: "host/srv04",
        records: 1,
      }),
    ).toBe(true);

    const storedRow: JSONObject = {
      projectId: PROJECT_ID,
      primaryEntityId: HOST_B,
      primaryEntityType: ServiceType.Host,
      name: "system.cpu.time",
      attributes: { "resource.host.name": "srv04" },
    };
    const storedBytes: number = meter.recordRow({
      tableName: AnalyticsTableName.Metric,
      row: storedRow,
    });

    await attribution.settle();

    const settled: TelemetryIngestAttributionSettle = settleAttributionMock.mock
      .calls[0]![0] as TelemetryIngestAttributionSettle;

    // Team A gets its dropped wire share; Team B gets its exact stored ClickHouse bytes.
    expect(settled.scopes).toEqual([
      expect.objectContaining({
        scopeId: TEAM_A,
        admittedBytes: 0,
        droppedBytes: 750,
        droppedRequests: 1,
      }),
      expect.objectContaining({
        scopeId: TEAM_B,
        admittedBytes: storedBytes,
        droppedBytes: 0,
        droppedRequests: 0,
      }),
    ]);
    // No separate wire-byte gate refund because caller settles gateCharge directly to storedBytes.
    expect(settled.refund).toBeNull();

    // Caller reconciles gateCharge directly from countedBytes (1000) to storedBytes.
    await TelemetryIngestionBudget.reconcile({
      charge: gateCharge,
      storedBytes: meter.getTotalStoredBytes(),
      now: NOW,
    });

    expect(reconcileMock).toHaveBeenCalledWith({
      dayId: "20261109T0000Z",
      signalSlug: "metrics",
      scopes: gateCharge.scopes,
      deltaBytes: storedBytes - 1000,
      nowMs: NOW.getTime(),
    });
  });

  test("records 0 stored bytes when all records are dropped by drop filters or team budgets", () => {
    const meter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();

    expect(meter.hasStoredBytesMeasurement()).toBe(false);
    meter.recordDroppedRows();
    expect(meter.hasStoredBytesMeasurement()).toBe(true);
    expect(meter.getTotalStoredBytes()).toBe(0);
  });

  test("records precomputed stored bytes for pushed security alerts", () => {
    const meter: TelemetryIngestionBudgetBatchMeter =
      new TelemetryIngestionBudgetBatchMeter();

    meter.recordPrecomputedBytes(4321.9);
    expect(meter.hasStoredBytesMeasurement()).toBe(true);
    expect(meter.getTotalStoredBytes()).toBe(4321);
  });
});
