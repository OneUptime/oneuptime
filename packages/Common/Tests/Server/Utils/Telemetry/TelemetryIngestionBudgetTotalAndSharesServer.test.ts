import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import GlobalConfig from "../../../../Models/DatabaseModels/GlobalConfig";
import Project from "../../../../Models/DatabaseModels/Project";
import BillingService from "../../../../Server/Services/BillingService";
import GlobalConfigService, {
  Service as GlobalConfigServiceClass,
} from "../../../../Server/Services/GlobalConfigService";
import NotificationService from "../../../../Server/Services/NotificationService";
import ProjectService from "../../../../Server/Services/ProjectService";
import UpdateBy from "../../../../Server/Types/Database/UpdateBy";
import TelemetryIngestionBudget, {
  TelemetryIngestionBudgetAdmission,
  TelemetryIngestionBudgetAdmissionMode,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudget";
import TelemetryIngestionBudgetCounter, {
  TelemetryIngestionBudgetCounterOutcome,
  TelemetryIngestionBudgetCounterRequest,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetCounter";
import TelemetryIngestionBudgetSettings, {
  TelemetryIngestionBudgetInstanceSettings,
  TelemetryIngestionBudgetProjectOverrides,
} from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetSettings";
import TelemetryIngestionBudgetStatusReader from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetStatusReader";
import TelemetryIngestionBudgetValidation from "../../../../Server/Utils/Telemetry/TelemetryIngestionBudgetValidation";
import TelemetryIngestionKeyService from "../../../../Server/Services/TelemetryIngestionKeyService";
import TelemetryIngestionTeamLabelBudgetService from "../../../../Server/Services/TelemetryIngestionTeamLabelBudgetService";
import BadDataException from "../../../../Types/Exception/BadDataException";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../../Types/ObjectID";
import {
  TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB,
  TELEMETRY_INGESTION_BUDGET_TOTAL_SIGNAL_SLUG,
  TelemetryIngestionBudgetLimitSource,
  TelemetryIngestionBudgetProjectSignalShares,
  TelemetryIngestionBudgetSignalStatus,
  TelemetryIngestionBudgetState,
  TelemetryIngestionBudgetStatus,
  getEmptyTelemetryIngestionBudgetProjectSignalShares,
  getEmptyTelemetryIngestionBudgetStoredSettings,
} from "../../../../Types/Telemetry/TelemetryIngestionBudget";
import { getJestSpyOn } from "../../../Spy";

const PROJECT_ID: ObjectID = new ObjectID(
  "22222222-2222-4222-8222-2222222222a1",
);
const GB: number = TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB;

const emptyInstance: (
  overrides?: Partial<TelemetryIngestionBudgetInstanceSettings>,
) => TelemetryIngestionBudgetInstanceSettings = (
  overrides: Partial<TelemetryIngestionBudgetInstanceSettings> = {},
): TelemetryIngestionBudgetInstanceSettings => {
  return {
    budgets: getEmptyTelemetryIngestionBudgetStoredSettings(),
    total: { dailyBudgetInGB: null, rateLimitInMBPerSecond: null },
    warningPercent: 80,
    resetTime: "00:00",
    timezone: "UTC",
    ...overrides,
  };
};

beforeEach(() => {
  TelemetryIngestionBudgetSettings.clearInstanceCache();
  TelemetryIngestionBudgetSettings.clearProjectCache();

  getJestSpyOn(
    BillingService,
    "updateCustomerBusinessDetails",
  ).mockResolvedValue(undefined as never);
  getJestSpyOn(NotificationService, "rechargeIfBalanceIsLow").mockResolvedValue(
    undefined as never,
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("Total budget & project signal share validation", () => {
  test("GlobalConfig refuses 0 for total budgets while Project allows 0 as exemption", () => {
    expect(() => {
      GlobalConfigServiceClass.applyTelemetryIngestionBudgetRules({
        totalDailyIngestionBudgetInGB: 0,
      });
    }).toThrow(BadDataException);

    const projectPatch: Record<string, unknown> = {
      totalDailyIngestionBudgetInGB: 0,
      totalIngestionRateLimitInMBPerSecond: "5",
    };
    TelemetryIngestionBudgetValidation.applyBudgetColumnRules(projectPatch, {
      allowZero: true,
    });
    expect(projectPatch["totalDailyIngestionBudgetInGB"]).toBe(0);
    expect(projectPatch["totalIngestionRateLimitInMBPerSecond"]).toBe(5);
  });

  test("project signal shares refuse 0 and negative values, and normalize strings", () => {
    expect(() => {
      TelemetryIngestionBudgetValidation.applyProjectSignalShareColumnRules({
        projectLogsDailyIngestionBudgetInGB: 0,
      });
    }).toThrow(BadDataException);

    expect(() => {
      TelemetryIngestionBudgetValidation.applyProjectSignalShareColumnRules({
        projectTracesDailyIngestionBudgetInGB: -2,
      });
    }).toThrow(BadDataException);

    const patch: Record<string, unknown> = {
      projectLogsDailyIngestionBudgetInGB: "6.5",
      projectMetricsDailyIngestionBudgetInGB: "",
    };
    TelemetryIngestionBudgetValidation.applyProjectSignalShareColumnRules(
      patch,
    );
    expect(patch["projectLogsDailyIngestionBudgetInGB"]).toBe(6.5);
    expect(patch["projectMetricsDailyIngestionBudgetInGB"]).toBeNull();
  });

  test("assertProjectSignalSharesWithinProject enforces tighter of project total and admin signal cap, while allowing sum > total", async () => {
    const projectSignals: TelemetryIngestionBudgetProjectOverrides = {
      ...getEmptyTelemetryIngestionBudgetStoredSettings(),
      total: { dailyBudgetInGB: 10, rateLimitInMBPerSecond: null },
      projectSignalShares:
        getEmptyTelemetryIngestionBudgetProjectSignalShares(),
    };
    projectSignals[ProductType.Logs].dailyBudgetInGB = 6;

    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getInstanceSettings")
      .mockResolvedValue(emptyInstance());
    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getProjectOverrides")
      .mockResolvedValue(projectSignals);

    // Sum of shares (6 + 8 + 8 = 22 GB) exceeds total (10 GB), which IS allowed as long as each <= its cap!
    await expect(
      TelemetryIngestionBudgetValidation.assertProjectSignalSharesWithinProject(
        {
          projectId: PROJECT_ID,
          patch: {
            projectLogsDailyIngestionBudgetInGB: 6,
            projectTracesDailyIngestionBudgetInGB: 8,
            projectMetricsDailyIngestionBudgetInGB: 8,
          },
        },
      ),
    ).resolves.toBeUndefined();

    // Logs share 7 GB exceeds admin logs cap (6 GB).
    await expect(
      TelemetryIngestionBudgetValidation.assertProjectSignalSharesWithinProject(
        {
          projectId: PROJECT_ID,
          patch: { projectLogsDailyIngestionBudgetInGB: 7 },
        },
      ),
    ).rejects.toThrow("logs budget");

    // Traces share 11 GB exceeds project total (10 GB).
    await expect(
      TelemetryIngestionBudgetValidation.assertProjectSignalSharesWithinProject(
        {
          projectId: PROJECT_ID,
          patch: { projectTracesDailyIngestionBudgetInGB: 11 },
        },
      ),
    ).rejects.toThrow("total daily budget");
  });

  test("assertIngestionKeyBudgetsWithinProject holds key budget to project total", async () => {
    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getInstanceSettings")
      .mockResolvedValue(
        emptyInstance({
          total: { dailyBudgetInGB: 10, rateLimitInMBPerSecond: 4 },
        }),
      );
    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getProjectOverrides")
      .mockResolvedValue(null);

    await expect(
      TelemetryIngestionBudgetValidation.assertIngestionKeyBudgetsWithinProject(
        {
          projectId: PROJECT_ID,
          patch: { logsDailyIngestionBudgetInGB: 12 },
        },
      ),
    ).rejects.toThrow(BadDataException);

    await expect(
      TelemetryIngestionBudgetValidation.assertIngestionKeyBudgetsWithinProject(
        {
          projectId: PROJECT_ID,
          patch: { logsIngestionRateLimitInMBPerSecond: 5 },
        },
      ),
    ).rejects.toThrow(BadDataException);
  });

  test("ProjectService hooks clear cache on total & share writes and validate shares on update", async () => {
    const clearProjectCache: ReturnType<typeof jest.spyOn> = jest.spyOn(
      TelemetryIngestionBudgetSettings,
      "clearProjectCache",
    );
    const projectHooks: {
      onBeforeUpdate(updateBy: UpdateBy<Project>): Promise<unknown>;
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<Project>; carryForward: unknown },
        updatedItemIds: Array<ObjectID>,
      ): Promise<unknown>;
    } = ProjectService as unknown as {
      onBeforeUpdate(updateBy: UpdateBy<Project>): Promise<unknown>;
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<Project>; carryForward: unknown },
        updatedItemIds: Array<ObjectID>,
      ): Promise<unknown>;
    };

    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getInstanceSettings")
      .mockResolvedValue(
        emptyInstance({
          total: { dailyBudgetInGB: 10, rateLimitInMBPerSecond: null },
        }),
      );
    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getProjectOverrides")
      .mockResolvedValue(null);
    getJestSpyOn(
      ProjectService as unknown as {
        findRowsAndHoldUpdateToThem: () => Promise<Array<Project>>;
      },
      "findRowsAndHoldUpdateToThem",
    ).mockResolvedValue([{ id: PROJECT_ID } as Project] as never);

    await expect(
      projectHooks.onBeforeUpdate({
        query: { _id: PROJECT_ID.toString() },
        data: { projectLogsDailyIngestionBudgetInGB: 12 },
        props: { isMasterAdmin: true },
      } as unknown as UpdateBy<Project>),
    ).rejects.toThrow(BadDataException);

    await projectHooks.onUpdateSuccess(
      {
        updateBy: {
          query: { _id: PROJECT_ID.toString() },
          data: { totalDailyIngestionBudgetInGB: 20 },
          props: { isMasterAdmin: true },
        } as unknown as UpdateBy<Project>,
        carryForward: [],
      },
      [PROJECT_ID],
    );

    await projectHooks.onUpdateSuccess(
      {
        updateBy: {
          query: { _id: PROJECT_ID.toString() },
          data: { projectLogsDailyIngestionBudgetInGB: 5 },
          props: { isMasterAdmin: true },
        } as unknown as UpdateBy<Project>,
        carryForward: [],
      },
      [PROJECT_ID],
    );

    expect(clearProjectCache).toHaveBeenCalledTimes(2);
  });

  test("GlobalConfigService clears instance cache when total budget changes", async () => {
    const clearInstanceCache: ReturnType<typeof jest.spyOn> = jest.spyOn(
      TelemetryIngestionBudgetSettings,
      "clearInstanceCache",
    );
    const globalHooks: {
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<GlobalConfig>; carryForward: null },
        ids: Array<ObjectID>,
      ): Promise<unknown>;
    } = GlobalConfigService as unknown as {
      onUpdateSuccess(
        onUpdate: { updateBy: UpdateBy<GlobalConfig>; carryForward: null },
        ids: Array<ObjectID>,
      ): Promise<unknown>;
    };

    await globalHooks.onUpdateSuccess(
      {
        updateBy: {
          query: { _id: ObjectID.getZeroObjectID().toString() },
          data: { totalDailyIngestionBudgetInGB: 50 },
          props: { isMasterAdmin: true },
        } as unknown as UpdateBy<GlobalConfig>,
        carryForward: null,
      },
      [ObjectID.getZeroObjectID()],
    );

    expect(clearInstanceCache).toHaveBeenCalledTimes(1);
  });
});

describe("TelemetryIngestionBudget orchestrator & status reader with total + shares", () => {
  test("admits with both total and signal scopes in one atomic counter call, and refuses with isTotal=true when total exhausts", async () => {
    const shares: TelemetryIngestionBudgetProjectSignalShares =
      getEmptyTelemetryIngestionBudgetProjectSignalShares();
    shares[ProductType.Logs] = 8;

    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getInstanceSettings")
      .mockResolvedValue(
        emptyInstance({
          total: { dailyBudgetInGB: 20, rateLimitInMBPerSecond: null },
        }),
      );
    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getProjectOverrides")
      .mockResolvedValue({
        ...getEmptyTelemetryIngestionBudgetStoredSettings(),
        total: { dailyBudgetInGB: null, rateLimitInMBPerSecond: null },
        projectSignalShares: shares,
      });

    const consumeSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(TelemetryIngestionBudgetCounter, "consume")
      .mockResolvedValueOnce({
        outcome: TelemetryIngestionBudgetCounterOutcome.Admitted,
      });

    const admitted: TelemetryIngestionBudgetAdmission =
      await TelemetryIngestionBudget.admit({
        projectId: PROJECT_ID,
        signal: ProductType.Logs,
        mode: TelemetryIngestionBudgetAdmissionMode.Refuse,
        measure: () => {
          return { bytes: 1000, isCompressed: false, isExact: true };
        },
      });

    expect(admitted.refusal).toBeNull();
    expect(admitted.charge).not.toBeNull();
    expect(consumeSpy).toHaveBeenCalledTimes(1);
    const consumeReq: TelemetryIngestionBudgetCounterRequest = consumeSpy.mock
      .calls[0]![0] as TelemetryIngestionBudgetCounterRequest;
    expect(consumeReq.scopes).toHaveLength(2);
    expect(consumeReq.scopes[0]?.signalSlug).toBe(
      TELEMETRY_INGESTION_BUDGET_TOTAL_SIGNAL_SLUG,
    );
    expect(consumeReq.scopes[0]?.dailyBudgetBytes).toBe(20 * GB);
    expect(consumeReq.scopes[1]?.signalSlug).toBeUndefined();
    expect(consumeReq.scopes[1]?.dailyBudgetBytes).toBe(8 * GB);

    // Now simulate total exhaustion (scope index 0 refused).
    consumeSpy.mockResolvedValueOnce({
      outcome: TelemetryIngestionBudgetCounterOutcome.DailyBudgetExhausted,
      scopeIndex: 0,
    });

    const refused: TelemetryIngestionBudgetAdmission =
      await TelemetryIngestionBudget.admit({
        projectId: PROJECT_ID,
        signal: ProductType.Traces,
        mode: TelemetryIngestionBudgetAdmissionMode.Refuse,
        measure: () => {
          return { bytes: 1000, isCompressed: false, isExact: true };
        },
      });

    expect(refused.refusal).not.toBeNull();
    expect(refused.refusal?.isTotal).toBe(true);
    expect(refused.refusal?.message).toContain("total daily ingestion budget");
  });

  test("StatusReader populates projectTotal and adminDailyBudgetBytes", async () => {
    const shares: TelemetryIngestionBudgetProjectSignalShares =
      getEmptyTelemetryIngestionBudgetProjectSignalShares();
    shares[ProductType.Logs] = 5;

    const projectOverrides: TelemetryIngestionBudgetProjectOverrides = {
      ...getEmptyTelemetryIngestionBudgetStoredSettings(),
      total: { dailyBudgetInGB: 10, rateLimitInMBPerSecond: null },
      projectSignalShares: shares,
    };
    projectOverrides[ProductType.Logs].dailyBudgetInGB = 8;

    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getInstanceSettings")
      .mockResolvedValue(emptyInstance());
    jest
      .spyOn(TelemetryIngestionBudgetSettings, "getProjectOverrides")
      .mockResolvedValue(projectOverrides);
    jest.spyOn(TelemetryIngestionKeyService, "findBy").mockResolvedValue([]);
    jest
      .spyOn(TelemetryIngestionTeamLabelBudgetService, "findBy")
      .mockResolvedValue([]);
    jest
      .spyOn(TelemetryIngestionBudgetCounter, "readDayCounters")
      .mockResolvedValue([
        // 5 project signals + 1 total
        {
          usedBytes: 4 * GB,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          warningCrossedAt: null,
          exhaustedAt: null,
          warningNoticeSentAt: null,
          exhaustedNoticeSentAt: null,
        },
        {
          usedBytes: 0,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          warningCrossedAt: null,
          exhaustedAt: null,
          warningNoticeSentAt: null,
          exhaustedNoticeSentAt: null,
        },
        {
          usedBytes: 0,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          warningCrossedAt: null,
          exhaustedAt: null,
          warningNoticeSentAt: null,
          exhaustedNoticeSentAt: null,
        },
        {
          usedBytes: 0,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          warningCrossedAt: null,
          exhaustedAt: null,
          warningNoticeSentAt: null,
          exhaustedNoticeSentAt: null,
        },
        {
          usedBytes: 0,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          warningCrossedAt: null,
          exhaustedAt: null,
          warningNoticeSentAt: null,
          exhaustedNoticeSentAt: null,
        },
        {
          usedBytes: 9 * GB,
          droppedBytes: 0,
          droppedRequests: 0,
          throttledRequests: 0,
          warningCrossedAt: null,
          exhaustedAt: null,
          warningNoticeSentAt: null,
          exhaustedNoticeSentAt: null,
        },
      ]);

    const status: TelemetryIngestionBudgetStatus =
      await TelemetryIngestionBudgetStatusReader.getProjectStatus({
        projectId: PROJECT_ID,
        readsSettingsAsIngestDoes: true,
      });

    expect(status.projectTotal).not.toBeNull();
    expect(status.projectTotal?.dailyBudgetBytes).toBe(10 * GB);
    expect(status.projectTotal?.usedBytes).toBe(9 * GB);
    expect(status.projectTotal?.state).toBe(
      TelemetryIngestionBudgetState.Warning,
    );

    const logs: TelemetryIngestionBudgetSignalStatus | undefined =
      status.project.signals.find(
        (s: TelemetryIngestionBudgetSignalStatus): boolean => {
          return s.signal === ProductType.Logs;
        },
      );
    expect(logs?.dailyBudgetBytes).toBe(5 * GB);
    expect(logs?.dailyBudgetSource).toBe(
      TelemetryIngestionBudgetLimitSource.ProjectShare,
    );
    expect(logs?.adminDailyBudgetBytes).toBe(8 * GB);
  });
});
