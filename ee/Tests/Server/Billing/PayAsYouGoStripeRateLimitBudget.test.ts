import StripeBillingProvider, {
  METERED_BILLING_START_METADATA_KEY,
} from "../../../Server/Billing/StripeBillingProvider";
import { reportMeteredPlansOfProject } from "../../../Server/Billing/MeteredReportPass";
import type { LiveUsageAuthorization } from "Common/Server/Types/Billing/LiveUsageAuthorization";
import BillingService from "Common/Server/Services/BillingService";
import type BillingProvider from "Common/Server/Types/Billing/BillingProvider";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "Common/Tests/Server/Enterprise/FakeEnterpriseModule";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import MonitorService from "Common/Server/Services/MonitorService";
import MonitorStatusService from "Common/Server/Services/MonitorStatusService";
import ProjectService from "Common/Server/Services/ProjectService";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
} from "Common/Server/Services/TelemetryUsageBillingService";
import LogService from "Common/Server/Services/LogService";
import MetricService from "Common/Server/Services/MetricService";
import SpanService from "Common/Server/Services/SpanService";
import ExceptionInstanceService from "Common/Server/Services/ExceptionInstanceService";
import ProfileService from "Common/Server/Services/ProfileService";
import ProfileSampleService from "Common/Server/Services/ProfileSampleService";
import RumSessionService from "Common/Server/Services/RumSessionService";
import SecurityEventService from "Common/Server/Services/SecurityEventService";
import {
  ActiveMonitoringMeteredPlan,
  LogDataIngestMeteredPlan,
  MeteredPlanUtil,
  MetricsDataIngestMeteredPlan,
  ProfilesDataIngestMeteredPlan,
  SecurityEventsDataIngestMeteredPlan,
  SessionReplayDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
} from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import CreateBy from "Common/Server/Types/Database/CreateBy";
import MonitorStepsProjectValidator from "Common/Server/Utils/Monitor/MonitorStepsProjectValidator";
import ActiveMonitorLimit from "Common/Server/Utils/Billing/ActiveMonitorLimit";
import Monitor from "Common/Models/DatabaseModels/Monitor";
import MonitorStatus from "Common/Models/DatabaseModels/MonitorStatus";
import Project from "Common/Models/DatabaseModels/Project";
import TelemetryUsageBilling from "Common/Models/DatabaseModels/TelemetryUsageBilling";
import SubscriptionPlan, {
  PlanType,
} from "Common/Types/Billing/SubscriptionPlan";
import Decimal from "Common/Types/Decimal";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import MonitorType from "Common/Types/Monitor/MonitorType";
import ObjectID from "Common/Types/ObjectID";
import * as EnvironmentConfig from "Common/Server/EnvironmentConfig";
import { getJestSpyOn } from "Common/Tests/Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import Stripe from "stripe";

jest.mock("Common/Server/EnvironmentConfig", () => {
  return {
    __esModule: true,
    ...(jest.requireActual(
      "Common/Server/EnvironmentConfig",
    ) as typeof EnvironmentConfig),
    IsBillingEnabled: true,
  };
});

/*
 * Stripe rate-limits GET /v1/subscriptions/:id per endpoint, on top of the
 * account-wide limit. When the pay-as-you-go check read the project's
 * subscription before its card, a non-manual monitor create went from one
 * subscription read to four - and the SaaS E2E job, whose Stripe test account
 * every other environment running this code shares, failed on 429
 * endpoint-rate for exactly that endpoint.
 *
 * These tests are the budget. They drive the real billing services against a
 * recording Stripe client and count what reaches it. A number going up here
 * is a regression in how often production calls Stripe, not a detail to
 * update.
 */

const CUSTOMER_ID: string = "cus_budget";
const SUBSCRIPTION_ID: string = "sub_flat_fee";
const METERED_SUBSCRIPTION_ID: string = "sub_metered";

// Whether the customer has a card on file: what paymentMethods.list finds.
let cardOnFile: boolean = true;

const FREE_PLAN: SubscriptionPlan = new SubscriptionPlan(
  "free",
  "free_yearly",
  PlanType.Free,
  0,
  0,
  0,
  0,
);

const GROWTH_PLAN: SubscriptionPlan = new SubscriptionPlan(
  "growth",
  "growth_yearly",
  PlanType.Growth,
  20,
  200,
  1,
  14,
);

type MonitorHooks = {
  onBeforeCreate: (input: CreateBy<Monitor>) => Promise<unknown>;
};

interface RecordingStripe {
  calls: Array<string>;
  retrieveSubscription: jest.Mock;
  createUsageRecord: jest.Mock;
}

/*
 * Installed on the Stripe billing provider core's BillingService hands every
 * call to (the enterprise module's, as on OneUptime Cloud), so every Stripe
 * request any billing service makes is recorded here in order.
 */
function installRecordingStripe(
  provider: StripeBillingProvider,
): RecordingStripe {
  const calls: Array<string> = [];

  const recorded: (
    name: string,
    answer: (...args: Array<any>) => unknown,
  ) => jest.Mock = (
    name: string,
    answer: (...args: Array<any>) => unknown,
  ): jest.Mock => {
    return jest.fn(async (...args: Array<any>): Promise<unknown> => {
      calls.push(name);
      return answer(...args);
    });
  };

  /*
   * One item per priced metered product, matching subscribeToMeteredPlan so
   * plans whose Stripe price is configured per-install (e.g. Watched Tables)
   * are skipped when unset instead of failing the test setup (#8976).
   */
  const meteredItems: Array<{ id: string; price: { id: string } }> =
    MeteredPlanUtil.getAllMeteredPlans()
      .filter((plan: ServerMeteredPlan): boolean => {
        return plan.hasPriceId();
      })
      .map((plan: ServerMeteredPlan): { id: string; price: { id: string } } => {
        return {
          id: `si_${plan.getProductType()}`,
          price: { id: plan.getPriceId() },
        };
      });

  const retrieveSubscription: jest.Mock = recorded(
    "subscriptions.retrieve",
    (subscriptionId: string): Partial<Stripe.Subscription> => {
      return {
        id: subscriptionId,
        customer: CUSTOMER_ID,
        status: "active",
        collection_method: "charge_automatically",
        items: {
          data: subscriptionId === METERED_SUBSCRIPTION_ID ? meteredItems : [],
        } as unknown as Stripe.ApiList<Stripe.SubscriptionItem>,
      };
    },
  );

  const createUsageRecord: jest.Mock = recorded(
    "subscriptionItems.createUsageRecord",
    (): Record<string, unknown> => {
      return {};
    },
  );

  (provider as unknown as { stripe: unknown }).stripe = {
    paymentMethods: {
      list: recorded(
        "paymentMethods.list",
        (
          params: Stripe.PaymentMethodListParams,
        ): { data: Array<Partial<Stripe.PaymentMethod>> } => {
          return {
            data:
              cardOnFile && params.type === "card" ? [{ id: "pm_card" }] : [],
          };
        },
      ),
    },
    subscriptions: { retrieve: retrieveSubscription },
    subscriptionItems: {
      create: recorded(
        "subscriptionItems.create",
        (): Partial<Stripe.SubscriptionItem> => {
          return { id: "si_new" };
        },
      ),
      createUsageRecord: createUsageRecord,
    },
    customers: {
      retrieve: recorded("customers.retrieve", (): Partial<Stripe.Customer> => {
        return {
          id: CUSTOMER_ID,
          metadata: {
            [METERED_BILLING_START_METADATA_KEY]: "2020-01-01T00:00:00.000Z",
          },
        };
      }),
      update: recorded("customers.update", (): Record<string, unknown> => {
        return {};
      }),
    },
  };

  return { calls, retrieveSubscription, createUsageRecord };
}

function subscriptionReadsOf(
  stripe: RecordingStripe,
  subscriptionId: string,
): number {
  return stripe.retrieveSubscription.mock.calls.filter(
    (call: Array<unknown>): boolean => {
      return call[0] === subscriptionId;
    },
  ).length;
}

function callsTo(stripe: RecordingStripe, name: string): number {
  return stripe.calls.filter((call: string): boolean => {
    return call === name;
  }).length;
}

// The order ReportTelemetryMeteredPlan walks a project's plans in.
const BILLING_PASS: Array<ServerMeteredPlan> = [
  LogDataIngestMeteredPlan,
  MetricsDataIngestMeteredPlan,
  TracesDataIngestMetredPlan,
  ActiveMonitoringMeteredPlan,
  ProfilesDataIngestMeteredPlan,
  SessionReplayDataIngestMeteredPlan,
  SecurityEventsDataIngestMeteredPlan,
];

/*
 * The catch-up window has nothing staged yet and every product has
 * telemetry yesterday only, so each plan stages that one day, as a regular
 * daily pass does, and has $1.25 of it to bill.
 */
function stageYesterdayOfEveryProduct(): void {
  const now: Date = new Date();
  const yesterday: string = new Date(
    Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate() - 1),
  )
    .toISOString()
    .slice(0, 10);
  getJestSpyOn(TelemetryUsageBillingService, "findBy").mockResolvedValue([]);

  for (const service of [
    LogService,
    MetricService,
    SpanService,
    ExceptionInstanceService,
    ProfileService,
    ProfileSampleService,
    SecurityEventService,
  ]) {
    getJestSpyOn(service, "groupTelemetryUsageByService").mockResolvedValue([]);
    getJestSpyOn(service, "getDaysWithRows").mockResolvedValue([yesterday]);
  }
  getJestSpyOn(
    RumSessionService,
    "groupSessionReplayUsageByEntity",
  ).mockResolvedValue([]);
  getJestSpyOn(RumSessionService, "getDaysWithRows").mockResolvedValue([
    yesterday,
  ]);
  getJestSpyOn(
    TelemetryUsageBillingService,
    "waiveUnreportedUsageBilling",
  ).mockResolvedValue(undefined);
  getJestSpyOn(
    TelemetryUsageBillingService,
    "getUnreportedUsageBilling",
  ).mockResolvedValue([
    Object.assign(new TelemetryUsageBilling(), {
      id: ObjectID.generate(),
      totalCostInUSD: new Decimal(1.25),
    }),
  ]);
  // Each report claims the rows it charges before it writes (#12373).
  getJestSpyOn(
    TelemetryUsageBillingService,
    "claimUnreportedUsageBilling",
  ).mockImplementation((async (data: {
    ids: Array<ObjectID>;
  }): Promise<Array<ClaimedUsageBilling>> => {
    return data.ids.map((id: ObjectID): ClaimedUsageBilling => {
      return { id: id, totalCostInUSD: 1.25 };
    });
  }) as never);
  getJestSpyOn(
    TelemetryUsageBillingService,
    "releaseClaimedUsageBilling",
  ).mockResolvedValue(1);
}

describe("Stripe rate-limit budget for pay-as-you-go billing", () => {
  let projectId: ObjectID;
  let stripe: RecordingStripe;
  // The project's billing setup, as its row holds it.
  let billingSetup: Project;
  // The writes of the row's copy of its billing start.
  let keepBillingStart: jest.SpyInstance;

  beforeEach(() => {
    jest.restoreAllMocks();
    cardOnFile = true;

    /*
     * The billing services are process-wide singletons with their own caches.
     * A project nobody has asked about yet starts every one of them cold.
     */
    projectId = ObjectID.generate();

    const owner: Project = new Project();
    owner.id = projectId;

    billingSetup = Object.assign(new Project(), {
      paymentProviderPlanId: "growth",
      paymentProviderCustomerId: CUSTOMER_ID,
      paymentProviderSubscriptionId: SUBSCRIPTION_ID,
      paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
    });
    getJestSpyOn(ProjectService, "findOneById").mockResolvedValue(billingSetup);
    // Written as the real statement writes it: only while the row has none.
    keepBillingStart = getJestSpyOn(
      ProjectService,
      "updateColumnsByIdWithoutHooks",
    ).mockImplementation((async (input: {
      data: { meteredBillingStartsAt: Date };
    }): Promise<void> => {
      if (!billingSetup.meteredBillingStartsAt) {
        billingSetup.meteredBillingStartsAt = input.data.meteredBillingStartsAt;
      }
    }) as never);
    getJestSpyOn(ProjectService, "findOneBy").mockResolvedValue(owner);
    getJestSpyOn(ProjectService, "updateOneById").mockResolvedValue(1);
    getJestSpyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
      plan: PlanType.Growth,
      isSubscriptionUnpaid: false,
    });
    getJestSpyOn(SubscriptionPlan, "getSubscriptionPlanById").mockReturnValue(
      GROWTH_PLAN,
    );
    getJestSpyOn(BillingService, "isBillingEnabled").mockReturnValue(true);
    getJestSpyOn(BillingService, "isTestEnvironment").mockReturnValue(true);
    /*
     * The project's one active monitor, counted and written on the project
     * under the active monitor limit's lock (ActiveMonitorLimit, which reads
     * Postgres): what the usage write reports.
     */
    getJestSpyOn(ActiveMonitorLimit, "refreshCount").mockResolvedValue(1);

    const provider: StripeBillingProvider = new StripeBillingProvider();
    installFakeEnterpriseModule({
      billingProvider: provider as BillingProvider,
    });
    stripe = installRecordingStripe(provider);
  });

  afterEach(() => {
    uninstallEnterpriseModule();
    jest.restoreAllMocks();
  });

  it("answers a paid plan's pay-as-you-go allow check without payment-provider reads", async () => {
    await expect(
      PayAsYouGoBillingService.canUsePayAsYouGo(projectId),
    ).resolves.toBe(true);
    await expect(
      PayAsYouGoBillingService.canUsePayAsYouGo(projectId, {
        useCache: false,
      }),
    ).resolves.toBe(true);

    expect(stripe.retrieveSubscription).not.toHaveBeenCalled();
    expect(stripe.calls).toEqual([]);
  });

  it("creates a non-manual monitor on a card-holding Growth project with at most one subscription read", async () => {
    getJestSpyOn(
      MonitorStepsProjectValidator,
      "validateMonitorStepsBelongToProject",
    ).mockResolvedValue(undefined);
    getJestSpyOn(
      MonitorService,
      "validateDependencyConfiguration",
    ).mockResolvedValue(undefined);
    const operational: MonitorStatus = new MonitorStatus();
    operational.id = ObjectID.generate();
    getJestSpyOn(MonitorStatusService, "findOneBy").mockResolvedValue(
      operational,
    );

    const monitor: Monitor = new Monitor();
    monitor.monitorType = MonitorType.Website;
    await (MonitorService as unknown as MonitorHooks).onBeforeCreate({
      data: monitor,
      props: { isRoot: true, tenantId: projectId },
    });

    // The billing step of MonitorService.onCreateSuccess.
    await ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider(
      projectId,
    );

    expect(callsTo(stripe, "subscriptions.retrieve")).toBeLessThanOrEqual(1);

    /*
     * The one read left is the metered subscription's items, which the usage
     * write cannot do without - the same read 13.0.0 made.
     */
    expect(stripe.retrieveSubscription.mock.calls).toEqual([
      [METERED_SUBSCRIPTION_ID],
    ]);
    expect(stripe.createUsageRecord).toHaveBeenCalledWith(
      `si_${ProductType.ActiveMonitoring}`,
      { quantity: 1 },
    );
    expect(stripe.calls).toEqual([
      "subscriptions.retrieve", // the metered subscription's items
      "subscriptionItems.createUsageRecord",
    ]);
  });

  it("reads the flat-fee subscription once in a whole metered billing pass over one project", async () => {
    stageYesterdayOfEveryProduct();

    // Each plan reported on its own, as a plan change reports them.
    for (const plan of BILLING_PASS) {
      await plan.reportQuantityToBillingProvider(projectId, {});
    }

    // Only the telemetry cutoff asks about an invoice agreement, and only once.
    expect(subscriptionReadsOf(stripe, SUBSCRIPTION_ID)).toBe(1);

    // Paid plans authorize usage without reading payment methods.
    expect(callsTo(stripe, "paymentMethods.list")).toBe(0);

    // The billing start is read from Stripe once, and from the project after.
    expect(callsTo(stripe, "customers.retrieve")).toBe(1);

    // Every usage write still reads the metered items it writes against.
    expect(subscriptionReadsOf(stripe, METERED_SUBSCRIPTION_ID)).toBe(
      BILLING_PASS.length,
    );
    expect(stripe.createUsageRecord).toHaveBeenCalledTimes(BILLING_PASS.length);
  });

  /*
   * The daily usage report (MeteredReportPass) checks a project's payment
   * setup once for all seven of its plans, with its billing cutoff. Each
   * plan used to check on its own, and read the cutoff from Stripe on its
   * own and again for every day it staged (#12351).
   */
  describe("the daily usage report of one project", () => {
    const report: () => Promise<boolean> = (): Promise<boolean> => {
      return reportMeteredPlansOfProject({
        projectId: projectId,
        plans: BILLING_PASS,
        shouldStop: (): boolean => {
          return false;
        },
      });
    };

    it("makes one live check's reads of a card-less Free project: at most 4, down from 28", async () => {
      getJestSpyOn(SubscriptionPlan, "getSubscriptionPlanById").mockReturnValue(
        FREE_PLAN,
      );
      cardOnFile = false;
      const waive: jest.SpyInstance = getJestSpyOn(
        TelemetryUsageBillingService,
        "waiveUnreportedUsageBilling",
      ).mockResolvedValue(undefined);

      await expect(report()).resolves.toBe(true);

      // A card, a SEPA debit, a US bank account, a Bacs debit: none.
      expect(stripe.calls).toEqual([
        "paymentMethods.list",
        "paymentMethods.list",
        "paymentMethods.list",
        "paymentMethods.list",
      ]);
      expect(stripe.calls.length).toBeLessThanOrEqual(4);

      // Its unreported usage of every product, waived in one statement.
      expect(waive).toHaveBeenCalledTimes(1);
      expect(waive).toHaveBeenCalledWith({ projectId: projectId });

      // Its monitors are still counted.
      expect(ActiveMonitorLimit.refreshCount).toHaveBeenCalledWith(projectId);
    });

    it("hands one live authorization to all seven plans' usage writes", async () => {
      getJestSpyOn(SubscriptionPlan, "getSubscriptionPlanById").mockReturnValue(
        FREE_PLAN,
      );
      stageYesterdayOfEveryProduct();
      const authorizeUsageNow: jest.SpyInstance = getJestSpyOn(
        PayAsYouGoBillingService,
        "authorizeUsageNow",
      );
      const usageWrite: jest.SpyInstance = getJestSpyOn(
        BillingService,
        "addOrUpdateMeteredPricingOnSubscription",
      );

      await report();

      expect(authorizeUsageNow).toHaveBeenCalledTimes(1);
      const token: LiveUsageAuthorization =
        await authorizeUsageNow.mock.results[0]!.value;
      expect(token).not.toBeNull();

      expect(usageWrite).toHaveBeenCalledTimes(BILLING_PASS.length);
      for (const call of usageWrite.mock.calls) {
        expect(
          (call[3] as { liveAuthorization: LiveUsageAuthorization })
            .liveAuthorization,
        ).toBe(token);
      }

      // One card read: the check. The writes take its word for it.
      expect(callsTo(stripe, "paymentMethods.list")).toBe(1);
      // A Free project has no agreement to read.
      expect(subscriptionReadsOf(stripe, SUBSCRIPTION_ID)).toBe(0);
      expect(callsTo(stripe, "customers.retrieve")).toBe(1);
      expect(stripe.createUsageRecord).toHaveBeenCalledTimes(
        BILLING_PASS.length,
      );
    });

    it("reads a paying project's billing start from Stripe once, the first time, and keeps it", async () => {
      stageYesterdayOfEveryProduct();

      await report();

      expect(callsTo(stripe, "customers.retrieve")).toBe(1);
      expect(keepBillingStart).toHaveBeenCalledTimes(1);
      expect(keepBillingStart).toHaveBeenCalledWith({
        id: projectId,
        data: {
          meteredBillingStartsAt: new Date("2020-01-01T00:00:00.000Z"),
        },
        expectedData: { meteredBillingStartsAt: null },
        skipUpdateDateColumn: true,
      });

      // The next day's report reads it from the project.
      await report();

      expect(callsTo(stripe, "customers.retrieve")).toBe(1);
      expect(keepBillingStart).toHaveBeenCalledTimes(1);
    });

    it("makes no customers.retrieve for a paying project whose billing start is kept", async () => {
      stageYesterdayOfEveryProduct();
      billingSetup.meteredBillingStartsAt = new Date(
        "2020-01-01T00:00:00.000Z",
      );

      await report();

      expect(callsTo(stripe, "customers.retrieve")).toBe(0);
      expect(callsTo(stripe, "customers.update")).toBe(0);
      expect(keepBillingStart).not.toHaveBeenCalled();
      // And still bills every product.
      expect(stripe.createUsageRecord).toHaveBeenCalledTimes(
        BILLING_PASS.length,
      );
    });
  });
});
