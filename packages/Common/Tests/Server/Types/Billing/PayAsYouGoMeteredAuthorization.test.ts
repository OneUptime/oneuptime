import "../../../../Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import ActiveMonitoringMeteredPlan from "../../../../Server/Types/Billing/MeteredPlan/ActiveMonitoringMeteredPlan";
import TelemetryMeteredPlan from "../../../../Server/Types/Billing/MeteredPlan/TelemetryMeteredPlan";
import PayAsYouGoBillingService, {
  MeteredReportAuthorization,
} from "../../../../Server/Services/PayAsYouGoBillingService";
import BillingService from "../../../../Server/Services/BillingService";
import ProjectService from "../../../../Server/Services/ProjectService";
import ActiveMonitorLimit from "../../../../Server/Utils/Billing/ActiveMonitorLimit";
import logger from "../../../../Server/Utils/Logger";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
} from "../../../../Server/Services/TelemetryUsageBillingService";
import LogService from "../../../../Server/Services/LogService";
import ExceptionInstanceService from "../../../../Server/Services/ExceptionInstanceService";
import Project from "../../../../Models/DatabaseModels/Project";
import TelemetryUsageBilling from "../../../../Models/DatabaseModels/TelemetryUsageBilling";
import Decimal from "../../../../Types/Decimal";
import ObjectID from "../../../../Types/ObjectID";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import OneUptimeDate from "../../../../Types/Date";
import ServiceType from "../../../../Types/Telemetry/ServiceType";
import UsageWriteOutcomeUnknownException from "../../../../Types/Exception/UsageWriteOutcomeUnknownException";
import {
  StagedDayKey,
  UsageStagingFakes,
  installUsageStagingFakes,
} from "../../Services/TelemetryUsageStagingFakes";
import { getJestSpyOn } from "../../../Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

jest.mock("../../../../Server/EnvironmentConfig", () => {
  return {
    ...jest.requireActual("../../../../Server/EnvironmentConfig"),
    IsBillingEnabled: true,
  };
});

/*
 * PayAsYouGoBillingService is the real one, with canUsePayAsYouGo and
 * getTelemetryBillingStartDate stubbed per test. A metered report takes one
 * live authorization and hands it to staging and to the usage write, so
 * whether a second provider read happens is decided by the real token
 * handling - stubbing that too would leave nothing here to prove it.
 */
jest.mock("../../../../Server/Services/BillingService", () => {
  return {
    __esModule: true,
    default: {
      addOrUpdateMeteredPricingOnSubscription: jest.fn(),
      getMeteredPlanPriceId: jest.fn(),
      hasMeteredPlanPriceId: jest.fn(),
    },
  };
});
jest.mock("../../../../Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: { findOneById: jest.fn(), updateOneById: jest.fn() },
  };
});
jest.mock("../../../../Server/Services/LogService", () => {
  return {
    __esModule: true,
    default: {
      groupTelemetryUsageByService: jest.fn(),
      getDaysWithRows: jest.fn(),
    },
  };
});
jest.mock("../../../../Server/Services/ServiceService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/SpanService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/SecurityEventService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/MetricService", () => {
  return { __esModule: true, default: {} };
});
/*
 * The exceptions found in logs are billed with the logs they were found in
 * (issue #6590), so a Logs report reads their days and usage too.
 */
jest.mock("../../../../Server/Services/ExceptionInstanceService", () => {
  return {
    __esModule: true,
    default: {
      groupTelemetryUsageByService: jest.fn(),
      getDaysWithRows: jest.fn(),
    },
  };
});
jest.mock("../../../../Server/Services/ProfileService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/RumSessionService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/ProfileSampleService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/HostService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/DockerHostService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/PodmanHostService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/KubernetesClusterService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/ProxmoxClusterService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/VMwareVCenterService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/CephClusterService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/StorageArrayService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/DatabaseServerService", () => {
  return { __esModule: true, default: {} };
});
jest.mock("../../../../Server/Services/IoTFleetService", () => {
  return { __esModule: true, default: {} };
});

const PROJECT_ID: ObjectID = ObjectID.generate();
const OTHER_PROJECT_ID: ObjectID = ObjectID.generate();
const CUTOFF: Date = new Date("2026-09-09T00:00:00Z");

describe("metered billing payment protection", () => {
  let canUse: jest.SpyInstance;
  let report: jest.SpyInstance;

  beforeEach(() => {
    jest.clearAllMocks();
    canUse = getJestSpyOn(
      PayAsYouGoBillingService,
      "canUsePayAsYouGo",
    ).mockResolvedValue(true);
    getJestSpyOn(
      PayAsYouGoBillingService,
      "getTelemetryBillingStartDate",
    ).mockResolvedValue(CUTOFF);
    report = getJestSpyOn(
      BillingService,
      "addOrUpdateMeteredPricingOnSubscription",
    ).mockResolvedValue(undefined);
    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
      Object.assign(new Project(), {
        paymentProviderMeteredSubscriptionId: "sub_metered",
        paymentProviderPlanId: "free",
      }),
    );
    // No exception was found in the logs, unless a test says otherwise.
    getJestSpyOn(
      ExceptionInstanceService,
      "groupTelemetryUsageByService",
    ).mockResolvedValue([]);
    getJestSpyOn(ExceptionInstanceService, "getDaysWithRows").mockResolvedValue(
      [],
    );
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  describe("active monitors", () => {
    let refreshCount: jest.SpyInstance;
    let keepReportedCount: jest.SpyInstance;

    beforeEach(() => {
      /*
       * The count, and the project's stored copy of it, are made under the
       * active monitor limit's lock (ActiveMonitorLimit.refreshCount, held
       * to the table by ActiveMonitorLimitPostgres); what is billed is what
       * it counted.
       */
      refreshCount = getJestSpyOn(
        ActiveMonitorLimit,
        "refreshCount",
      ).mockResolvedValue(3);
      keepReportedCount = getJestSpyOn(
        ActiveMonitorLimit,
        "keepReportedCount",
      ).mockResolvedValue(undefined);
    });

    /*
     * What the payment provider holds is kept on the project once it was
     * written (#12340): the daily usage report visits a project the
     * provider may still bill monitors for.
     */
    it("keeps the count it wrote to the payment provider on the project, once the write succeeded", async () => {
      refreshCount.mockResolvedValue(0);

      await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
        PROJECT_ID,
      );

      expect(report).toHaveBeenCalledTimes(1);
      expect(keepReportedCount).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        count: 0,
      });
      expect(report.mock.invocationCallOrder[0]).toBeLessThan(
        keepReportedCount.mock.invocationCallOrder[0]!,
      );
    });

    it("keeps nothing for a project it may not charge, as it wrote nothing", async () => {
      canUse.mockResolvedValue(false);

      await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
        PROJECT_ID,
      );

      expect(keepReportedCount).not.toHaveBeenCalled();
    });

    /*
     * A project the payment provider was told a count for, which may no
     * longer be charged - a master admin moved it onto Free, or its card was
     * removed in the provider's own dashboard - is told 0, once. A plan
     * change keeps the metered subscription and what was reported to it, so
     * nothing else ever told the provider less, and the daily usage report
     * visited the project every day for that count, to write nothing.
     */
    describe("a project it may no longer charge, whose provider still holds a count", () => {
      const heldCount: (count: number | undefined) => void = (
        count: number | undefined,
      ): void => {
        getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
          Object.assign(new Project(), {
            paymentProviderMeteredSubscriptionId: "sub_metered",
            paymentProviderPlanId: "free",
            paymentProviderActiveMonitorsCount: count,
          }),
        );
      };

      beforeEach(() => {
        canUse.mockResolvedValue(false);
      });

      it("tells the payment provider 0 and keeps 0, with no payment check for the write", async () => {
        heldCount(3);
        const plan: ActiveMonitoringMeteredPlan =
          new ActiveMonitoringMeteredPlan();

        await plan.reportQuantityToBillingProvider(PROJECT_ID);

        expect(report).toHaveBeenCalledTimes(1);
        expect(report).toHaveBeenCalledWith("sub_metered", plan, 0, {
          beforeUsageWrite: undefined,
        });
        expect(
          (report.mock.calls[0]![3] as { liveAuthorization?: unknown })
            .liveAuthorization,
        ).toBeUndefined();
        expect(keepReportedCount).toHaveBeenCalledWith({
          projectId: PROJECT_ID,
          count: 0,
        });
        expect(report.mock.invocationCallOrder[0]).toBeLessThan(
          keepReportedCount.mock.invocationCallOrder[0]!,
        );
      });

      it("does it once: with 0 kept, the next report writes nothing", async () => {
        heldCount(3);
        await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
          PROJECT_ID,
        );

        heldCount(0);
        await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
          PROJECT_ID,
        );

        expect(report).toHaveBeenCalledTimes(1);
        expect(keepReportedCount).toHaveBeenCalledTimes(1);
      });

      it("acts on the daily report's refusal, with no live check of its own", async () => {
        heldCount(2);
        const refusal: MeteredReportAuthorization =
          await PayAsYouGoBillingService.authorizeMeteredReport(PROJECT_ID);
        canUse.mockClear();
        const beforeUsageWrite: () => Promise<void> = jest.fn(
          async (): Promise<void> => {
            return undefined;
          },
        );
        const plan: ActiveMonitoringMeteredPlan =
          new ActiveMonitoringMeteredPlan();

        await plan.reportQuantityToBillingProvider(PROJECT_ID, {
          authorization: refusal,
          beforeUsageWrite: beforeUsageWrite,
        });

        expect(canUse).not.toHaveBeenCalled();
        // Paced with the report's other writes.
        expect(report).toHaveBeenCalledWith("sub_metered", plan, 0, {
          beforeUsageWrite: beforeUsageWrite,
        });
      });

      it("writes to a replacement subscription it is handed", async () => {
        heldCount(2);
        const plan: ActiveMonitoringMeteredPlan =
          new ActiveMonitoringMeteredPlan();

        await plan.reportQuantityToBillingProvider(PROJECT_ID, {
          meteredPlanSubscriptionId: "sub_replacement",
        });

        expect(report.mock.calls[0]![0]).toBe("sub_replacement");
        expect(report.mock.calls[0]![2]).toBe(0);
      });

      it("writes nothing when the provider was told nothing, or 0", async () => {
        for (const count of [undefined, 0]) {
          heldCount(count);

          await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
            PROJECT_ID,
          );
        }

        expect(report).not.toHaveBeenCalled();
        expect(keepReportedCount).not.toHaveBeenCalled();
      });

      it("keeps the count when the write of 0 fails, so the next report tries again", async () => {
        heldCount(3);
        report.mockRejectedValueOnce(new Error("Stripe is unavailable"));

        await expect(
          new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
            PROJECT_ID,
          ),
        ).rejects.toThrow("Stripe is unavailable");
        expect(keepReportedCount).not.toHaveBeenCalled();
      });

      /*
       * Its billing moved to a cloud marketplace, which cancelled its
       * subscriptions (ProjectService.moveBillingToMarketplace): nothing at
       * the provider holds the count any more, or can be told 0.
       */
      it.each([
        ["may not be charged", false],
        ["is charged through its marketplace", true],
      ])(
        "keeps 0, with nothing to write, for a project with no metered subscription left that %s",
        async (_label: string, mayBeCharged: boolean) => {
          canUse.mockResolvedValue(mayBeCharged);
          getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(
            Object.assign(new Project(), {
              paymentProviderPlanId: "free",
              paymentProviderActiveMonitorsCount: 3,
            }),
          );

          await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
            PROJECT_ID,
          );

          expect(report).not.toHaveBeenCalled();
          expect(keepReportedCount).toHaveBeenCalledWith({
            projectId: PROJECT_ID,
            count: 0,
          });
        },
      );

      it("a 0 it could not keep leaves the write standing, warned of", async () => {
        heldCount(3);
        keepReportedCount.mockRejectedValue(new Error("Connection terminated"));
        const warn: jest.SpyInstance = getJestSpyOn(logger, "warn");

        await expect(
          new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
            PROJECT_ID,
          ),
        ).resolves.toBeUndefined();
        expect(report).toHaveBeenCalledTimes(1);
        expect(warn).toHaveBeenCalledWith(
          `The active monitor count of project ${PROJECT_ID.toString()} was written to the payment provider, but could not be kept on the project.`,
        );
      });
    });

    it("keeps nothing when the write failed, and the failure is the report's", async () => {
      report.mockRejectedValueOnce(new Error("Stripe is unavailable"));

      await expect(
        new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
          PROJECT_ID,
        ),
      ).rejects.toThrow("Stripe is unavailable");
      expect(keepReportedCount).not.toHaveBeenCalled();
    });

    it("a count it could not keep leaves the write standing, warned of", async () => {
      keepReportedCount.mockRejectedValue(new Error("Connection terminated"));
      const warn: jest.SpyInstance = getJestSpyOn(logger, "warn");

      await expect(
        new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
          PROJECT_ID,
        ),
      ).resolves.toBeUndefined();
      expect(report).toHaveBeenCalledTimes(1);
      expect(warn).toHaveBeenCalledWith(
        `The active monitor count of project ${PROJECT_ID.toString()} was written to the payment provider, but could not be kept on the project.`,
      );
    });

    it("updates visible monitor counts without charging a no-card project", async () => {
      canUse.mockResolvedValue(false);
      await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
        PROJECT_ID,
      );
      expect(refreshCount).toHaveBeenCalledTimes(1);
      expect(refreshCount).toHaveBeenCalledWith(PROJECT_ID);
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
      expect(report).not.toHaveBeenCalled();
    });

    it("reports authorized monitors and honors a replacement subscription", async () => {
      const plan: ActiveMonitoringMeteredPlan =
        new ActiveMonitoringMeteredPlan();
      await plan.reportQuantityToBillingProvider(PROJECT_ID, {
        meteredPlanSubscriptionId: "sub_replacement",
      });
      expect(report).toHaveBeenCalledWith("sub_replacement", plan, 3, {
        liveAuthorization: expect.objectContaining({
          projectId: PROJECT_ID.toString(),
        }),
      });
    });

    it("checks payment once per report and hands that answer to the usage write", async () => {
      const plan: ActiveMonitoringMeteredPlan =
        new ActiveMonitoringMeteredPlan();
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(canUse).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
      expect(report).toHaveBeenCalledTimes(1);
      expect(report.mock.calls[0]![3]).toEqual({
        liveAuthorization: expect.objectContaining({
          projectId: PROJECT_ID.toString(),
        }),
      });
    });

    it("writes the visible monitor count before deciding whether to bill it", async () => {
      canUse.mockResolvedValue(false);
      await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
        PROJECT_ID,
      );
      expect(refreshCount.mock.invocationCallOrder[0]).toBeLessThan(
        canUse.mock.invocationCallOrder[0]!,
      );
      expect(report).not.toHaveBeenCalled();
    });

    it("bills the count it wrote, not one read again", async () => {
      refreshCount.mockResolvedValue(2881);
      const plan: ActiveMonitoringMeteredPlan =
        new ActiveMonitoringMeteredPlan();
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(report).toHaveBeenCalledWith("sub_metered", plan, 2881, {
        liveAuthorization: expect.objectContaining({
          projectId: PROJECT_ID.toString(),
        }),
      });
    });

    it("acts on the report's check, with no live check of its own", async () => {
      const authorization: MeteredReportAuthorization =
        await PayAsYouGoBillingService.authorizeMeteredReport(PROJECT_ID);
      canUse.mockClear();
      const plan: ActiveMonitoringMeteredPlan =
        new ActiveMonitoringMeteredPlan();

      await plan.reportQuantityToBillingProvider(PROJECT_ID, {
        authorization,
      });

      expect(canUse).not.toHaveBeenCalled();
      expect(report).toHaveBeenCalledTimes(1);
      expect(
        (report.mock.calls[0]![3] as { liveAuthorization: unknown })
          .liveAuthorization,
      ).toBe(authorization.liveAuthorization);
    });

    it("still counts the monitors of a project the report was refused for, and bills none", async () => {
      canUse.mockResolvedValue(false);
      const refusal: MeteredReportAuthorization =
        await PayAsYouGoBillingService.authorizeMeteredReport(PROJECT_ID);
      canUse.mockClear();

      await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
        PROJECT_ID,
        { authorization: refusal },
      );

      expect(refreshCount).toHaveBeenCalledWith(PROJECT_ID);
      expect(canUse).not.toHaveBeenCalled();
      expect(report).not.toHaveBeenCalled();
    });

    it("checks live once the report's check has aged out", async () => {
      const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
        100_000,
      );
      const authorization: MeteredReportAuthorization =
        await PayAsYouGoBillingService.authorizeMeteredReport(PROJECT_ID);
      canUse.mockClear();
      now.mockReturnValue(160_001);

      await new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
        PROJECT_ID,
        { authorization },
      );

      expect(canUse).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
      expect(
        (report.mock.calls[0]![3] as { liveAuthorization: unknown })
          .liveAuthorization,
      ).not.toBe(authorization.liveAuthorization);
    });

    it("propagates a payment-provider outage without reporting monitors", async () => {
      canUse.mockRejectedValue(new Error("Provider unavailable"));
      await expect(
        new ActiveMonitoringMeteredPlan().reportQuantityToBillingProvider(
          PROJECT_ID,
        ),
      ).rejects.toThrow("Provider unavailable");
      expect(report).not.toHaveBeenCalled();
    });
  });

  describe("telemetry reports", () => {
    let stage: jest.SpyInstance;
    let waive: jest.SpyInstance;
    let readUsage: jest.SpyInstance;
    let claim: jest.SpyInstance;
    let release: jest.SpyInstance;
    let plan: TelemetryMeteredPlan;

    beforeEach(() => {
      // The product has its price: its usage can be written.
      getJestSpyOn(BillingService, "hasMeteredPlanPriceId").mockReturnValue(
        true,
      );
      stage = getJestSpyOn(
        TelemetryUsageBillingService,
        "stageUnstagedTelemetryUsageForProject",
      ).mockResolvedValue(undefined);
      waive = getJestSpyOn(
        TelemetryUsageBillingService,
        "waiveUnreportedUsageBilling",
      ).mockResolvedValue(undefined);
      readUsage = getJestSpyOn(
        TelemetryUsageBillingService,
        "getUnreportedUsageBilling",
      ).mockResolvedValue([
        Object.assign(new TelemetryUsageBilling(), {
          id: ObjectID.generate(),
          totalCostInUSD: new Decimal(1.25),
        }),
      ]);
      // A report claims its rows before it writes (#12373): all of them here.
      claim = getJestSpyOn(
        TelemetryUsageBillingService,
        "claimUnreportedUsageBilling",
      ).mockImplementation((async (data: {
        ids: Array<ObjectID>;
      }): Promise<Array<ClaimedUsageBilling>> => {
        return data.ids.map((id: ObjectID): ClaimedUsageBilling => {
          return { id: id, totalCostInUSD: 1.25 };
        });
      }) as never);
      release = getJestSpyOn(
        TelemetryUsageBillingService,
        "releaseClaimedUsageBilling",
      ).mockResolvedValue(1);
      plan = new TelemetryMeteredPlan({
        productType: ProductType.Logs,
        unitCostInUSD: 0.1,
      });
    });

    it.each([
      ProductType.Logs,
      ProductType.Metrics,
      ProductType.Traces,
      ProductType.Profiles,
      ProductType.SessionReplay,
      ProductType.SecurityEvents,
    ])(
      "waives unapproved %s debt and does not stage or report it",
      async (productType: ProductType) => {
        canUse.mockResolvedValue(false);
        plan.productType = productType;
        await plan.reportQuantityToBillingProvider(PROJECT_ID);
        expect(waive).toHaveBeenCalledWith({
          projectId: PROJECT_ID,
          productType,
        });
        expect(stage).not.toHaveBeenCalled();
        expect(readUsage).not.toHaveBeenCalled();
        expect(report).not.toHaveBeenCalled();
        expect(claim).not.toHaveBeenCalled();
      },
    );

    it("waives historical costs before reporting only authorized usage", async () => {
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(waive).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        before: CUTOFF,
      });
      expect(waive.mock.invocationCallOrder[0]).toBeLessThan(
        stage.mock.invocationCallOrder[0]!,
      );
      // The cutoff read once here spares staging a read per day.
      expect(stage).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        authorization: expect.objectContaining({
          projectId: PROJECT_ID.toString(),
          liveAuthorization: expect.objectContaining({
            projectId: PROJECT_ID.toString(),
          }),
          telemetryBillingStartsAt: CUTOFF,
        }),
      });
      expect(report).toHaveBeenCalledWith("sub_metered", plan, 125, {
        liveAuthorization: expect.objectContaining({
          projectId: PROJECT_ID.toString(),
        }),
        idempotencyKey: expect.any(String),
      });
      // Claimed once, before the write, under the record's idempotency key.
      expect(claim).toHaveBeenCalledTimes(1);
      expect(claim.mock.invocationCallOrder[0]).toBeLessThan(
        report.mock.invocationCallOrder[0]!,
      );
      expect(claim.mock.calls[0]![0].billingReportId.toString()).toBe(
        report.mock.calls[0]![3].idempotencyKey,
      );
      expect(release).not.toHaveBeenCalled();
    });

    it("shares one live payment check between staging and the usage write", async () => {
      stage.mockRestore();
      const staging: jest.SpyInstance = getJestSpyOn(
        TelemetryUsageBillingService,
        "stageTelemetryUsageForProject",
      );
      getJestSpyOn(
        PayAsYouGoBillingService,
        "getTelemetryBillingStartDate",
      ).mockResolvedValue(undefined);
      const aggregation: jest.SpyInstance = getJestSpyOn(
        LogService,
        "groupTelemetryUsageByService",
      ).mockResolvedValue([]);
      // Nothing staged yet in the catch-up window, and logs only yesterday.
      getJestSpyOn(TelemetryUsageBillingService, "findBy").mockResolvedValue(
        [],
      );
      const now: Date = new Date();
      getJestSpyOn(LogService, "getDaysWithRows").mockResolvedValue([
        new Date(
          Date.UTC(
            now.getUTCFullYear(),
            now.getUTCMonth(),
            now.getUTCDate() - 1,
          ),
        )
          .toISOString()
          .slice(0, 10),
      ]);

      await plan.reportQuantityToBillingProvider(PROJECT_ID);

      // Staging ran past its own payment gate without a second check.
      expect(aggregation).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });

      const liveAuthorization: unknown =
        staging.mock.calls[0]![0].authorization.liveAuthorization;
      expect(liveAuthorization).toEqual(
        expect.objectContaining({ projectId: PROJECT_ID.toString() }),
      );
      expect(report).toHaveBeenCalledWith("sub_metered", plan, 125, {
        liveAuthorization,
        idempotencyKey: expect.any(String),
      });
    });

    it("acts on the report's check and cutoff, with no read of its own", async () => {
      const billingStart: jest.SpyInstance = getJestSpyOn(
        PayAsYouGoBillingService,
        "getTelemetryBillingStartDate",
      ).mockResolvedValue(CUTOFF);
      const authorization: MeteredReportAuthorization =
        await PayAsYouGoBillingService.authorizeMeteredReport(PROJECT_ID);
      canUse.mockClear();
      billingStart.mockClear();

      await plan.reportQuantityToBillingProvider(PROJECT_ID, {
        authorization,
      });

      expect(canUse).not.toHaveBeenCalled();
      expect(billingStart).not.toHaveBeenCalled();
      expect(waive).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        before: CUTOFF,
      });
      expect(stage).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        authorization: authorization,
      });
      expect(
        (report.mock.calls[0]![3] as { liveAuthorization: unknown })
          .liveAuthorization,
      ).toBe(authorization.liveAuthorization);
    });

    it("waives only its own product when handed the report's refusal", async () => {
      canUse.mockResolvedValue(false);
      const refusal: MeteredReportAuthorization =
        await PayAsYouGoBillingService.authorizeMeteredReport(PROJECT_ID);
      canUse.mockClear();
      plan.productType = ProductType.Traces;

      await plan.reportQuantityToBillingProvider(PROJECT_ID, {
        authorization: refusal,
      });

      expect(canUse).not.toHaveBeenCalled();
      expect(waive).toHaveBeenCalledTimes(1);
      expect(waive).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        productType: ProductType.Traces,
      });
      expect(stage).not.toHaveBeenCalled();
      expect(report).not.toHaveBeenCalled();
    });

    it("checks for itself when handed another project's check", async () => {
      const authorization: MeteredReportAuthorization =
        await PayAsYouGoBillingService.authorizeMeteredReport(OTHER_PROJECT_ID);
      canUse.mockClear();

      await plan.reportQuantityToBillingProvider(PROJECT_ID, {
        authorization,
      });

      expect(canUse).toHaveBeenCalledTimes(1);
      expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
      expect(stage).toHaveBeenCalledWith(
        expect.objectContaining({
          authorization: expect.objectContaining({
            projectId: PROJECT_ID.toString(),
          }),
        }),
      );
    });

    it("bills the usage that did stage when a day fails to stage, then reports the failure", async () => {
      stage.mockRejectedValue(
        new Error("Timeout exceeded: elapsed 120 seconds"),
      );

      await expect(
        plan.reportQuantityToBillingProvider(PROJECT_ID),
      ).rejects.toThrow("Timeout exceeded: elapsed 120 seconds");

      expect(report).toHaveBeenCalledWith("sub_metered", plan, 125, {
        liveAuthorization: expect.objectContaining({
          projectId: PROJECT_ID.toString(),
        }),
        idempotencyKey: expect.any(String),
      });
      expect(claim).toHaveBeenCalledTimes(1);
    });

    it("still reports a staging failure when nothing is left to bill", async () => {
      stage.mockRejectedValue(
        new Error("Timeout exceeded: elapsed 120 seconds"),
      );
      readUsage.mockResolvedValue([]);

      await expect(
        plan.reportQuantityToBillingProvider(PROJECT_ID),
      ).rejects.toThrow("Timeout exceeded: elapsed 120 seconds");
      expect(report).not.toHaveBeenCalled();
    });

    it("preserves prior usage for invoice and reseller contracts without a cutoff", async () => {
      getJestSpyOn(
        PayAsYouGoBillingService,
        "getTelemetryBillingStartDate",
      ).mockResolvedValue(undefined);
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(waive).not.toHaveBeenCalled();
      expect(report).toHaveBeenCalled();
    });

    /*
     * A project whose subscription the payment provider no longer has: its
     * cutoff cannot be read. Its usage used to go unstaged every day, so the
     * usage pages never showed what it sent.
     */
    it("stages usage, and charges none, when the billing cutoff cannot be read", async () => {
      getJestSpyOn(
        PayAsYouGoBillingService,
        "getTelemetryBillingStartDate",
      ).mockRejectedValue(new Error("No such subscription: 'sub_gone'"));
      getJestSpyOn(logger, "warn").mockImplementation((() => {
        return undefined;
      }) as never);

      await expect(
        plan.reportQuantityToBillingProvider(PROJECT_ID),
      ).rejects.toThrow("No such subscription: 'sub_gone'");

      expect(stage).toHaveBeenCalledWith({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        authorization: expect.objectContaining({
          liveAuthorization: expect.objectContaining({
            projectId: PROJECT_ID.toString(),
          }),
          telemetryBillingStartsAt: undefined,
          telemetryBillingStartError: expect.any(Error),
        }),
      });
      expect(waive).not.toHaveBeenCalled();
      expect(readUsage).not.toHaveBeenCalled();
      expect(claim).not.toHaveBeenCalled();
      expect(report).not.toHaveBeenCalled();
    });

    it("reports the unreadable cutoff, not a day that failed to stage", async () => {
      getJestSpyOn(
        PayAsYouGoBillingService,
        "getTelemetryBillingStartDate",
      ).mockRejectedValue(new Error("No such subscription: 'sub_gone'"));
      getJestSpyOn(logger, "warn").mockImplementation((() => {
        return undefined;
      }) as never);
      stage.mockRejectedValue(
        new Error("Timeout exceeded: elapsed 120 seconds"),
      );

      await expect(
        plan.reportQuantityToBillingProvider(PROJECT_ID),
      ).rejects.toThrow("No such subscription: 'sub_gone'");
      expect(report).not.toHaveBeenCalled();
    });

    it("does not waive debt or stage usage during a payment-provider outage", async () => {
      canUse.mockRejectedValue(new Error("Provider unavailable"));
      await expect(
        plan.reportQuantityToBillingProvider(PROJECT_ID),
      ).rejects.toThrow("Provider unavailable");
      expect(waive).not.toHaveBeenCalled();
      expect(stage).not.toHaveBeenCalled();
    });

    it("gives the usage back, unreported, if the final billing guard refuses it", async () => {
      report.mockRejectedValue(new Error("Payment method was removed"));
      await expect(
        plan.reportQuantityToBillingProvider(PROJECT_ID),
      ).rejects.toThrow("Payment method was removed");
      expect(claim).toHaveBeenCalledTimes(1);
      expect(release).toHaveBeenCalledTimes(1);
      expect(release.mock.calls[0]![0]).toEqual({
        projectId: PROJECT_ID,
        ids: claim.mock.calls[0]![0].ids,
        billingReportId: claim.mock.calls[0]![0].billingReportId,
      });
    });

    it("keeps the usage claimed when the provider may have counted it, and is never charged twice", async () => {
      report.mockRejectedValue(
        new UsageWriteOutcomeUnknownException("socket hang up"),
      );
      await expect(
        plan.reportQuantityToBillingProvider(PROJECT_ID),
      ).rejects.toThrow("socket hang up");
      expect(claim).toHaveBeenCalledTimes(1);
      expect(release).not.toHaveBeenCalled();
    });

    it("leaves a product without a price unreported, not marked reported uncharged", async () => {
      getJestSpyOn(BillingService, "hasMeteredPlanPriceId").mockReturnValue(
        false,
      );
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(readUsage).not.toHaveBeenCalled();
      expect(claim).not.toHaveBeenCalled();
      expect(report).not.toHaveBeenCalled();
    });

    it("gives back what it claimed when another report took enough of it to leave less than a dollar", async () => {
      claim.mockImplementation((async (data: {
        ids: Array<ObjectID>;
      }): Promise<Array<ClaimedUsageBilling>> => {
        return [{ id: data.ids[0]!, totalCostInUSD: 0.4 }];
      }) as never);
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(report).not.toHaveBeenCalled();
      expect(release).toHaveBeenCalledTimes(1);
    });

    it("charges only what it claimed, when another report took some rows meanwhile", async () => {
      readUsage.mockResolvedValue([
        Object.assign(new TelemetryUsageBilling(), {
          id: ObjectID.generate(),
          totalCostInUSD: new Decimal(1.25),
        }),
        Object.assign(new TelemetryUsageBilling(), {
          id: ObjectID.generate(),
          totalCostInUSD: new Decimal(4),
        }),
      ]);
      claim.mockImplementation((async (data: {
        ids: Array<ObjectID>;
      }): Promise<Array<ClaimedUsageBilling>> => {
        return [{ id: data.ids[1]!, totalCostInUSD: 4 }];
      }) as never);
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(report).toHaveBeenCalledWith(
        "sub_metered",
        plan,
        400,
        expect.anything(),
      );
    });

    it("writes nothing when another report claimed every row first", async () => {
      claim.mockResolvedValue([] as never);
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(report).not.toHaveBeenCalled();
      expect(release).not.toHaveBeenCalled();
    });

    it("retains the minimum reporting threshold after authorization", async () => {
      readUsage.mockResolvedValue([
        Object.assign(new TelemetryUsageBilling(), {
          totalCostInUSD: new Decimal(0.99),
        }),
      ]);
      await plan.reportQuantityToBillingProvider(PROJECT_ID);
      expect(report).not.toHaveBeenCalled();
    });
  });

  describe("daily staging", () => {
    let aggregation: jest.SpyInstance;
    // The exceptions found in the logs, staged with them (issue #6590).
    let exceptionAggregation: jest.SpyInstance;

    beforeEach(() => {
      aggregation = getJestSpyOn(
        LogService,
        "groupTelemetryUsageByService",
      ).mockResolvedValue([]);
      exceptionAggregation = getJestSpyOn(
        ExceptionInstanceService,
        "groupTelemetryUsageByService",
      );
    });

    it("blocks direct staging for no-card projects", async () => {
      canUse.mockResolvedValue(false);
      const waive: jest.SpyInstance = getJestSpyOn(
        TelemetryUsageBillingService,
        "waiveUnreportedUsageBilling",
      ).mockResolvedValue(undefined);
      await TelemetryUsageBillingService.stageTelemetryUsageForProject({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
      });
      expect(waive).toHaveBeenCalled();
      expect(aggregation).not.toHaveBeenCalled();
      expect(exceptionAggregation).not.toHaveBeenCalled();
    });

    it.each(["2026-09-07T12:00:00Z", "2026-09-08T23:59:59Z"])(
      "never backfills usage from before authorization or its partial day (%s)",
      async (usageDate: string) => {
        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
          usageDate: new Date(usageDate),
        });
        expect(aggregation).not.toHaveBeenCalled();
        expect(exceptionAggregation).not.toHaveBeenCalled();
      },
    );

    it("stages the first complete authorized UTC day", async () => {
      await TelemetryUsageBillingService.stageTelemetryUsageForProject({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        usageDate: CUTOFF,
      });
      expect(aggregation).toHaveBeenCalledWith(
        expect.objectContaining({ projectId: PROJECT_ID, startDate: CUTOFF }),
      );
      expect(exceptionAggregation).toHaveBeenCalledWith(
        expect.objectContaining({ projectId: PROJECT_ID, startDate: CUTOFF }),
      );
    });

    describe("with the report's authorization", () => {
      let billingStart: jest.SpyInstance;

      const authorize: (
        projectId: ObjectID,
      ) => Promise<MeteredReportAuthorization> = async (
        projectId: ObjectID,
      ): Promise<MeteredReportAuthorization> => {
        const authorization: MeteredReportAuthorization =
          await PayAsYouGoBillingService.authorizeMeteredReport(projectId);
        expect(authorization.liveAuthorization).not.toBeNull();
        canUse.mockClear();
        billingStart.mockClear();
        return authorization;
      };

      beforeEach(() => {
        billingStart = getJestSpyOn(
          PayAsYouGoBillingService,
          "getTelemetryBillingStartDate",
        ).mockResolvedValue(CUTOFF);
      });

      it("skips its own live check and cutoff read for this project's fresh authorization", async () => {
        const authorization: MeteredReportAuthorization =
          await authorize(PROJECT_ID);
        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
          usageDate: CUTOFF,
          authorization,
        });
        expect(canUse).not.toHaveBeenCalled();
        expect(billingStart).not.toHaveBeenCalled();
        expect(aggregation).toHaveBeenCalledTimes(1);
      });

      it("stages every day, reading no cutoff, when the report could not read one", async () => {
        billingStart.mockRejectedValue(
          new Error("No such subscription: 'sub_gone'"),
        );
        getJestSpyOn(logger, "warn").mockImplementation((() => {
          return undefined;
        }) as never);
        const authorization: MeteredReportAuthorization =
          await authorize(PROJECT_ID);
        expect(authorization.telemetryBillingStartError).toBeInstanceOf(Error);

        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
          usageDate: new Date("2026-09-07T12:00:00Z"),
          authorization,
        });
        expect(canUse).not.toHaveBeenCalled();
        expect(billingStart).not.toHaveBeenCalled();
        expect(aggregation).toHaveBeenCalledTimes(1);
      });

      it.each(["2026-09-07T12:00:00Z", "2026-09-08T23:59:59Z"])(
        "stages nothing before the cutoff it is handed, reading none (%s)",
        async (usageDate: string) => {
          const authorization: MeteredReportAuthorization =
            await authorize(PROJECT_ID);
          await TelemetryUsageBillingService.stageTelemetryUsageForProject({
            projectId: PROJECT_ID,
            productType: ProductType.Logs,
            usageDate: new Date(usageDate),
            authorization,
          });
          expect(billingStart).not.toHaveBeenCalled();
          expect(aggregation).not.toHaveBeenCalled();
          expect(exceptionAggregation).not.toHaveBeenCalled();
        },
      );

      it("waives, with no live check, when the report was refused", async () => {
        canUse.mockResolvedValue(false);
        const refusal: MeteredReportAuthorization =
          await PayAsYouGoBillingService.authorizeMeteredReport(PROJECT_ID);
        expect(refusal.liveAuthorization).toBeNull();
        canUse.mockClear();
        const waive: jest.SpyInstance = getJestSpyOn(
          TelemetryUsageBillingService,
          "waiveUnreportedUsageBilling",
        ).mockResolvedValue(undefined);

        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
          usageDate: CUTOFF,
          authorization: refusal,
        });

        expect(canUse).not.toHaveBeenCalled();
        expect(waive).toHaveBeenCalledWith({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
        });
        expect(aggregation).not.toHaveBeenCalled();
      });

      it("checks live when called without one", async () => {
        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
          usageDate: CUTOFF,
        });
        expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
      });

      it("checks live, and waives, when handed another project's authorization", async () => {
        const authorization: MeteredReportAuthorization =
          await authorize(OTHER_PROJECT_ID);
        canUse.mockResolvedValue(false);
        const waive: jest.SpyInstance = getJestSpyOn(
          TelemetryUsageBillingService,
          "waiveUnreportedUsageBilling",
        ).mockResolvedValue(undefined);
        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
          usageDate: CUTOFF,
          authorization,
        });
        expect(canUse).toHaveBeenCalledTimes(1);
        expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
        expect(waive).toHaveBeenCalled();
        expect(aggregation).not.toHaveBeenCalled();
        expect(exceptionAggregation).not.toHaveBeenCalled();
      });

      it("checks live once the authorization has aged past the reuse window", async () => {
        const now: jest.SpyInstance = getJestSpyOn(Date, "now").mockReturnValue(
          100_000,
        );
        const authorization: MeteredReportAuthorization =
          await authorize(PROJECT_ID);
        now.mockReturnValue(160_001);
        await TelemetryUsageBillingService.stageTelemetryUsageForProject({
          projectId: PROJECT_ID,
          productType: ProductType.Logs,
          usageDate: CUTOFF,
          authorization,
        });
        expect(canUse).toHaveBeenCalledWith(PROJECT_ID, { useCache: false });
        expect(billingStart).toHaveBeenCalledWith(PROJECT_ID);
      });
    });

    it("uses the same UTC day key for staging and writes across timezone changes and retries", async () => {
      const resourceId: ObjectID = ObjectID.generate();
      const stored: Array<TelemetryUsageBilling> = [];
      aggregation.mockResolvedValue([
        {
          primaryEntityId: resourceId.toString(),
          primaryEntityType: ServiceType.OpenTelemetry,
          rowCount: 1,
          estimatedBytes: 1024,
        },
      ]);
      getJestSpyOn(
        TelemetryUsageBillingService,
        "buildTelemetryRetentionMap",
      ).mockResolvedValue(new Map());
      getJestSpyOn(
        TelemetryUsageBillingService,
        "getProjectDefaultRetentionInDays",
      ).mockResolvedValue(15);
      getJestSpyOn(TelemetryUsageBillingService, "findBy").mockImplementation(
        async (args: any): Promise<Array<TelemetryUsageBilling>> => {
          return stored.filter((row: TelemetryUsageBilling) => {
            return row.day === args.query.day;
          });
        },
      );
      const staging: UsageStagingFakes = installUsageStagingFakes({
        stagedResourceIdsOf: (key: StagedDayKey): Array<string> => {
          return stored
            .filter((row: TelemetryUsageBilling): boolean => {
              return row.day === key.day;
            })
            .map((row: TelemetryUsageBilling): string => {
              return row.primaryEntityId!.toString();
            });
        },
        addRows: (rows: Array<TelemetryUsageBilling>): void => {
          stored.push(...rows);
        },
      });
      const timezone: jest.SpyInstance = getJestSpyOn(
        OneUptimeDate,
        "getCurrentTimezone",
      ).mockReturnValue("America/Los_Angeles");
      await TelemetryUsageBillingService.stageTelemetryUsageForProject({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        usageDate: new Date("2026-09-09T00:30:00Z"),
      });
      timezone.mockReturnValue("Asia/Tokyo");
      await TelemetryUsageBillingService.stageTelemetryUsageForProject({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        usageDate: new Date("2026-09-09T23:30:00Z"),
      });
      expect(stored[0]?.day).toBe("Sep 09, 2026");
      expect(stored).toHaveLength(1);
      expect(staging.createMany).toHaveBeenCalledTimes(1);
      // Both runs looked for the day under the same key, under the lock.
      expect(
        staging.stagedReads.map((key: StagedDayKey): string => {
          return key.day;
        }),
      ).toEqual(["Sep 09, 2026", "Sep 09, 2026"]);
      for (const call of aggregation.mock.calls) {
        expect(call[0].startDate).toEqual(CUTOFF);
        expect(call[0].endDate).toEqual(new Date("2026-09-09T23:59:59.999Z"));
      }
    });
  });

  describe("waiving unapproved usage", () => {
    it("preserves recorded volume and invoice history while zeroing every unreported positive cost", async () => {
      const update: jest.SpyInstance = getJestSpyOn(
        TelemetryUsageBillingService,
        "updateBy",
      )
        .mockResolvedValueOnce(10000)
        .mockResolvedValueOnce(3);
      await TelemetryUsageBillingService.waiveUnreportedUsageBilling({
        projectId: PROJECT_ID,
        productType: ProductType.Logs,
        before: CUTOFF,
      });
      expect(update).toHaveBeenCalledTimes(2);
      const args: any = update.mock.calls[0]![0];
      expect(args.query.projectId).toEqual(PROJECT_ID);
      expect(args.query.isReportedToBillingProvider).toBe(false);
      expect(args.query.createdAt).toBeDefined();
      expect(args.query.totalCostInUSD).toBeDefined();
      expect(Object.keys(args.data)).toEqual(["totalCostInUSD"]);
      expect(args.data.totalCostInUSD.value).toBe(0);
      expect(args.skip).toBe(0);
      expect(args.query.productType).toBe(ProductType.Logs);
    });

    it("zeroes every product's unreported cost in one statement when no product is named", async () => {
      const update: jest.SpyInstance = getJestSpyOn(
        TelemetryUsageBillingService,
        "updateBy",
      ).mockResolvedValueOnce(42);
      await TelemetryUsageBillingService.waiveUnreportedUsageBilling({
        projectId: PROJECT_ID,
      });
      expect(update).toHaveBeenCalledTimes(1);
      const args: any = update.mock.calls[0]![0];
      expect(Object.keys(args.query).sort()).toEqual(
        ["isReportedToBillingProvider", "projectId", "totalCostInUSD"].sort(),
      );
      expect(args.query.projectId).toEqual(PROJECT_ID);
      expect(args.query.isReportedToBillingProvider).toBe(false);
      expect(args.data.totalCostInUSD.value).toBe(0);
    });
  });
});
