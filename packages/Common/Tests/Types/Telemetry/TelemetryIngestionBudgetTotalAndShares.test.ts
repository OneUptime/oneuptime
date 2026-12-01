import { describe, expect, test } from "@jest/globals";
import ProductType from "../../../Types/MeteredPlan/ProductType";
import {
  TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB,
  TELEMETRY_INGESTION_BUDGET_BYTES_PER_MB,
  TelemetryIngestionBudgetLimitSource,
  TelemetryIngestionBudgetProjectSignalShares,
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetState,
  TelemetryIngestionBudgetStatus,
  TelemetryIngestionBudgetStoredSettings,
  getEmptyTelemetryIngestionBudgetProjectSignalShares,
  getEmptyTelemetryIngestionBudgetStoredSettings,
  isTelemetryIngestionBudgetLimited,
  readTelemetryIngestionBudgetStatus,
  resolveTelemetryIngestionBudget,
  resolveTelemetryIngestionTotalBudget,
} from "../../../Types/Telemetry/TelemetryIngestionBudget";

const GB: number = TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB;
const MB: number = TELEMETRY_INGESTION_BUDGET_BYTES_PER_MB;

describe("Total project ingestion budgets & project-admin signal shares", () => {
  test("resolveTelemetryIngestionTotalBudget applies instance default, project override, and 0 exemption", () => {
    expect(
      resolveTelemetryIngestionTotalBudget({
        instance: { dailyBudgetInGB: 50, rateLimitInMBPerSecond: 10 },
        project: null,
      }),
    ).toEqual({
      dailyBudget: {
        bytes: 50 * GB,
        source: TelemetryIngestionBudgetLimitSource.Instance,
      },
      rateLimit: {
        bytes: 10 * MB,
        source: TelemetryIngestionBudgetLimitSource.Instance,
      },
    });

    expect(
      resolveTelemetryIngestionTotalBudget({
        instance: { dailyBudgetInGB: 50, rateLimitInMBPerSecond: 10 },
        project: { dailyBudgetInGB: 100, rateLimitInMBPerSecond: 0 },
      }),
    ).toEqual({
      dailyBudget: {
        bytes: 100 * GB,
        source: TelemetryIngestionBudgetLimitSource.Project,
      },
      rateLimit: {
        bytes: null,
        source: TelemetryIngestionBudgetLimitSource.Project,
      },
    });

    expect(
      resolveTelemetryIngestionTotalBudget({
        instance: { dailyBudgetInGB: 50, rateLimitInMBPerSecond: 10 },
        project: { dailyBudgetInGB: 0, rateLimitInMBPerSecond: null },
      }),
    ).toEqual({
      dailyBudget: {
        bytes: null,
        source: TelemetryIngestionBudgetLimitSource.Project,
      },
      rateLimit: {
        bytes: 10 * MB,
        source: TelemetryIngestionBudgetLimitSource.Instance,
      },
    });
  });

  test("project-admin signal share caps a signal inside the project total with ProjectShare source", () => {
    const shares: TelemetryIngestionBudgetProjectSignalShares =
      getEmptyTelemetryIngestionBudgetProjectSignalShares();
    shares[ProductType.Logs] = 8;

    const resolved: ReturnType<typeof resolveTelemetryIngestionBudget> =
      resolveTelemetryIngestionBudget({
        signal: ProductType.Logs,
        instance: getEmptyTelemetryIngestionBudgetStoredSettings(),
        project: null,
        ingestionKey: null,
        instanceTotal: { dailyBudgetInGB: 20, rateLimitInMBPerSecond: null },
        projectTotal: null,
        projectSignalShares: shares,
      });

    expect(resolved.projectTotal?.dailyBudget).toEqual({
      bytes: 20 * GB,
      source: TelemetryIngestionBudgetLimitSource.Instance,
    });
    expect(resolved.project.dailyBudget).toEqual({
      bytes: 8 * GB,
      source: TelemetryIngestionBudgetLimitSource.ProjectShare,
    });
    expect(resolved.adminProjectDailyBudget).toEqual({
      bytes: null,
      source: null,
    });
    expect(isTelemetryIngestionBudgetLimited(resolved)).toBe(true);
  });

  test("lowering project total or admin signal budget clamps an older larger project share without deleting it", () => {
    const shares: TelemetryIngestionBudgetProjectSignalShares =
      getEmptyTelemetryIngestionBudgetProjectSignalShares();
    shares[ProductType.Logs] = 15;

    // Project total lowered to 10 GB: share of 15 GB is clamped to 10 GB.
    const underTotal: ReturnType<typeof resolveTelemetryIngestionBudget> =
      resolveTelemetryIngestionBudget({
        signal: ProductType.Logs,
        instance: getEmptyTelemetryIngestionBudgetStoredSettings(),
        project: null,
        ingestionKey: null,
        instanceTotal: null,
        projectTotal: { dailyBudgetInGB: 10, rateLimitInMBPerSecond: null },
        projectSignalShares: shares,
      });

    expect(underTotal.project.dailyBudget).toEqual({
      bytes: 10 * GB,
      source: TelemetryIngestionBudgetLimitSource.Project,
    });

    // Admin signal budget lowered to 6 GB: admin budget wins and adminProjectDailyBudget reports 6 GB.
    const projectSignals: TelemetryIngestionBudgetStoredSettings =
      getEmptyTelemetryIngestionBudgetStoredSettings();
    projectSignals[ProductType.Logs].dailyBudgetInGB = 6;
    const underAdminSignal: ReturnType<typeof resolveTelemetryIngestionBudget> =
      resolveTelemetryIngestionBudget({
        signal: ProductType.Logs,
        instance: getEmptyTelemetryIngestionBudgetStoredSettings(),
        project: projectSignals,
        ingestionKey: null,
        instanceTotal: null,
        projectTotal: { dailyBudgetInGB: 20, rateLimitInMBPerSecond: null },
        projectSignalShares: shares,
      });

    expect(underAdminSignal.project.dailyBudget).toEqual({
      bytes: 6 * GB,
      source: TelemetryIngestionBudgetLimitSource.Project,
    });
    expect(underAdminSignal.adminProjectDailyBudget).toEqual({
      bytes: 6 * GB,
      source: TelemetryIngestionBudgetLimitSource.Project,
    });
  });

  test("an ingestion key budget is clamped against the project total when tighter", () => {
    const key: TelemetryIngestionBudgetStoredSettings =
      getEmptyTelemetryIngestionBudgetStoredSettings();
    key[ProductType.Traces].dailyBudgetInGB = 30;
    key[ProductType.Traces].rateLimitInMBPerSecond = 20;

    const resolved: ReturnType<typeof resolveTelemetryIngestionBudget> =
      resolveTelemetryIngestionBudget({
        signal: ProductType.Traces,
        instance: getEmptyTelemetryIngestionBudgetStoredSettings(),
        project: null,
        ingestionKey: key,
        instanceTotal: { dailyBudgetInGB: 10, rateLimitInMBPerSecond: 5 },
        projectTotal: null,
        projectSignalShares: null,
      });

    expect(resolved.ingestionKey?.dailyBudget).toEqual({
      bytes: 10 * GB,
      source: TelemetryIngestionBudgetLimitSource.Instance,
    });
    expect(resolved.ingestionKey?.rateLimit).toEqual({
      bytes: 5 * MB,
      source: TelemetryIngestionBudgetLimitSource.Instance,
    });
  });

  test("readTelemetryIngestionBudgetStatus round-trips projectTotal and adminDailyBudgetBytes", () => {
    const raw: TelemetryIngestionBudgetStatus = {
      dayStartsAt: "2026-12-01T00:00:00.000Z",
      resetsAt: "2026-12-02T00:00:00.000Z",
      resetTime: "00:00",
      timezone: "UTC",
      warningPercent: 80,
      countersAvailable: true,
      projectTotal: {
        dailyBudgetBytes: 20 * GB,
        dailyBudgetSource: TelemetryIngestionBudgetLimitSource.Project,
        rateLimitBytesPerSecond: 5 * MB,
        rateLimitSource: TelemetryIngestionBudgetLimitSource.Instance,
        usedBytes: 12 * GB,
        percentUsed: 60,
        droppedBytes: 0,
        droppedRequests: 0,
        throttledRequests: 2,
        state: TelemetryIngestionBudgetState.Ok,
        warningCrossedAt: null,
        exhaustedAt: null,
      },
      project: {
        scope: TelemetryIngestionBudgetScope.Project,
        signals: [
          {
            signal: ProductType.Logs,
            dailyBudgetBytes: 8 * GB,
            dailyBudgetSource: TelemetryIngestionBudgetLimitSource.ProjectShare,
            adminDailyBudgetBytes: 15 * GB,
            rateLimitBytesPerSecond: null,
            rateLimitSource: null,
            usedBytes: 4 * GB,
            percentUsed: 50,
            droppedBytes: 0,
            droppedRequests: 0,
            throttledRequests: 0,
            state: TelemetryIngestionBudgetState.Ok,
            warningCrossedAt: null,
            exhaustedAt: null,
          },
        ],
      },
      ingestionKeys: [],
      teamsAndLabels: [],
    };

    const parsed: TelemetryIngestionBudgetStatus | null =
      readTelemetryIngestionBudgetStatus(raw);

    expect(parsed?.projectTotal).toEqual(raw.projectTotal);
    expect(parsed?.project.signals[0]?.adminDailyBudgetBytes).toBe(15 * GB);
    expect(parsed?.project.signals[0]?.dailyBudgetSource).toBe(
      TelemetryIngestionBudgetLimitSource.ProjectShare,
    );

    // Hostile projectTotal is ignored rather than crashing.
    const withBadTotal: TelemetryIngestionBudgetStatus | null =
      readTelemetryIngestionBudgetStatus({
        ...raw,
        projectTotal: "broken",
      });
    expect(withBadTotal?.projectTotal ?? null).toBeNull();
  });
});
