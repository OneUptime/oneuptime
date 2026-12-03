import StripeBillingProvider, {
  METERED_BILLING_START_METADATA_KEY,
} from "../../../Server/Billing/StripeBillingProvider";
// Requiring it registers the usage report with the Worker, as the Billing area does.
import "../../../Server/Billing/Jobs/ReportActiveMonitorUsage";
import BillingService from "Common/Server/Services/BillingService";
import type BillingProvider from "Common/Server/Types/Billing/BillingProvider";
import {
  installFakeEnterpriseModule,
  uninstallEnterpriseModule,
} from "Common/Tests/Server/Enterprise/FakeEnterpriseModule";
import Queue, { QueueJob } from "Common/Server/Infrastructure/Queue";
import Redis, { ClientType } from "Common/Server/Infrastructure/Redis";
import MonitorService from "Common/Server/Services/MonitorService";
import ProjectService from "Common/Server/Services/ProjectService";
import { MeteredPlanUtil } from "Common/Server/Types/Billing/MeteredPlan/AllMeteredPlans";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import ActiveMonitorLimit from "Common/Server/Utils/Billing/ActiveMonitorLimit";
import { ACTIVE_MONITOR_USAGE_REPORT_JOB } from "Common/Server/Utils/Billing/ActiveMonitorUsageReportJob";
import logger from "Common/Server/Utils/Logger";
import Project from "Common/Models/DatabaseModels/Project";
import SubscriptionPlan, {
  PlanType,
} from "Common/Types/Billing/SubscriptionPlan";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import ObjectID from "Common/Types/ObjectID";
import * as EnvironmentConfig from "Common/Server/EnvironmentConfig";
import DeduplicatedQueueInMemory, {
  AddJobOptionsInMemory,
  QueuedJobInMemory,
} from "Common/Tests/Server/TestingUtils/DeduplicatedQueueInMemory";
import { getJestSpyOn } from "Common/Tests/Spy";
import JobDictionary from "App/FeatureSet/Workers/Utils/JobDictionary";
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
 * "Our Terraform apply made 1,000 monitors, and Stripe answered 429."
 *
 * Each monitor created, and each delete, counted the project's active
 * monitors under the limit's lock and reported them to Stripe there and
 * then: a live check of the project's payment setup (on the Free plan, a
 * read of its payment methods), a read of the metered subscription and a
 * usage record - up to three Stripe calls a monitor, for one number. Now a
 * create or delete queues the project's usage report
 * (ActiveMonitorUsageReportJob, #12372), and the Worker runs it
 * (Billing/Jobs/ReportActiveMonitorUsage) once the burst is over, with the
 * count it ends at.
 *
 * Here MonitorService's report step, the job, the usage report and the
 * enterprise module's Stripe provider are the real ones; Stripe, the
 * project row, the locked count and BullMQ (its deduplication, in memory:
 * DeduplicatedQueueInMemory) are stand-ins. That BullMQ itself coalesces
 * the jobs so, within the window, is shown on a real Valkey in Common's
 * ActiveMonitorUsageReportValkey.test.ts.
 */

const CUSTOMER_ID: string = "cus_monitors_12372";
const SUBSCRIPTION_ID: string = "sub_flat_fee_12372";
const METERED_SUBSCRIPTION_ID: string = "sub_metered_12372";
const ACTIVE_MONITORING_ITEM_ID: string = `si_${ProductType.ActiveMonitoring}`;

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

interface RecordingStripe {
  // Every Stripe call, by name, in order.
  calls: Array<string>;
  createUsageRecord: jest.Mock;
}

let projectId: ObjectID;
let billingSetup: Project;
let stripe: RecordingStripe;
let queue: DeduplicatedQueueInMemory;
let isValkeyConnected: boolean;

// The project's active monitors, as the locked count reads them.
let monitors: number;

// Project.currentActiveMonitorsCount, as the locked count writes it.
let currentActiveMonitorsCount: number | null;

// Run while Stripe writes a usage record: where a test makes monitors.
let whileStripeWrites: (() => Promise<void>) | null;

let refreshCount: jest.SpyInstance;
let errorSpy: jest.SpyInstance;

/*
 * The Stripe client of the enterprise module's provider, recording every
 * call: the payment methods, the metered subscription's items and the usage
 * records. The customer is recorded too, so a read of its billing start
 * would show.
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
      return await answer(...args);
    });
  };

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

  const createUsageRecord: jest.Mock = recorded(
    "subscriptionItems.createUsageRecord",
    async (): Promise<Record<string, unknown>> => {
      if (whileStripeWrites) {
        const during: () => Promise<void> = whileStripeWrites;
        whileStripeWrites = null;
        await during();
      }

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
          return { data: params.type === "card" ? [{ id: "pm_card" }] : [] };
        },
      ),
    },
    subscriptions: {
      retrieve: recorded(
        "subscriptions.retrieve",
        (subscriptionId: string): Partial<Stripe.Subscription> => {
          return {
            id: subscriptionId,
            customer: CUSTOMER_ID,
            status: "active",
            collection_method: "charge_automatically",
            items: {
              data:
                subscriptionId === METERED_SUBSCRIPTION_ID ? meteredItems : [],
            } as unknown as Stripe.ApiList<Stripe.SubscriptionItem>,
          };
        },
      ),
    },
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

  return { calls, createUsageRecord };
}

function callsTo(name: string): number {
  return stripe.calls.filter((call: string): boolean => {
    return call === name;
  }).length;
}

// The quantity of each active monitoring usage record, in order.
function activeMonitorUsageRecords(): Array<number> {
  return stripe.createUsageRecord.mock.calls
    .filter((call: Array<unknown>): boolean => {
      return call[0] === ACTIVE_MONITORING_ITEM_ID;
    })
    .map((call: Array<unknown>): number => {
      return (call[1] as { quantity: number }).quantity;
    });
}

// Monitors created (or, below 0, deleted), as MonitorService follows each.
async function monitorsChange(count: number): Promise<void> {
  const step: number = count < 0 ? -1 : 1;

  for (let made: number = 0; made < Math.abs(count); made++) {
    monitors += step;
    await MonitorService.reportActiveMonitorsOf(projectId);
  }
}

// The Worker: each job by its name, as RunWorkerJob looks it up.
async function runWorker(): Promise<number> {
  return await queue.drain(async (job: QueuedJobInMemory): Promise<void> => {
    await JobDictionary.getJobFunction(job.name)({
      id: job.id,
      name: job.name,
      data: job.data,
    } as unknown as QueueJob);
  });
}

function onPlan(plan: SubscriptionPlan): void {
  billingSetup.paymentProviderPlanId = plan.getMonthlyPlanId();
  getJestSpyOn(ProjectService, "getCurrentPlan").mockResolvedValue({
    plan: plan.getName() as PlanType,
    isSubscriptionUnpaid: false,
  });
  getJestSpyOn(SubscriptionPlan, "getSubscriptionPlanById").mockReturnValue(
    plan,
  );
}

beforeEach(() => {
  jest.restoreAllMocks();

  // A project no billing cache has heard of.
  projectId = ObjectID.generate();
  monitors = 0;
  currentActiveMonitorsCount = 0;
  queue = new DeduplicatedQueueInMemory();
  isValkeyConnected = true;
  whileStripeWrites = null;

  billingSetup = Object.assign(new Project(), {
    paymentProviderCustomerId: CUSTOMER_ID,
    paymentProviderSubscriptionId: SUBSCRIPTION_ID,
    paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
  });
  getJestSpyOn(ProjectService, "findOneById").mockImplementation((async () => {
    return billingSetup;
  }) as never);
  getJestSpyOn(ProjectService, "findOneBy").mockResolvedValue(
    Object.assign(new Project(), { id: projectId }),
  );
  getJestSpyOn(ProjectService, "updateOneById").mockResolvedValue(1);
  getJestSpyOn(BillingService, "isBillingEnabled").mockReturnValue(true);
  onPlan(GROWTH_PLAN);

  // The count under the active monitor limit's lock, and its write.
  refreshCount = getJestSpyOn(
    ActiveMonitorLimit,
    "refreshCount",
  ).mockImplementation((async (): Promise<number> => {
    currentActiveMonitorsCount = monitors;
    return monitors;
  }) as never);
  getJestSpyOn(ActiveMonitorLimit, "keepReportedCount").mockResolvedValue(
    undefined,
  );

  const provider: StripeBillingProvider = new StripeBillingProvider();
  installFakeEnterpriseModule({
    billingProvider: provider as BillingProvider,
  });
  stripe = installRecordingStripe(provider);

  errorSpy = getJestSpyOn(logger, "error").mockImplementation(() => {});
  getJestSpyOn(logger, "warn").mockImplementation(() => {});

  // Valkey and the Worker queue, BullMQ's deduplication in memory.
  getJestSpyOn(Redis, "getClient").mockImplementation(
    ((): ClientType | null => {
      return isValkeyConnected ? ({} as ClientType) : null;
    }) as never,
  );
  getJestSpyOn(Redis, "isConnected").mockImplementation(((): boolean => {
    return isValkeyConnected;
  }) as never);
  getJestSpyOn(Queue, "addJob").mockImplementation((async (
    _queueName: string,
    jobId: string,
    jobName: string,
    data: QueuedJobInMemory["data"],
    options?: AddJobOptionsInMemory,
  ): Promise<never> => {
    queue.add(jobId, jobName, data, options);
    return {} as never;
  }) as never);
});

afterEach(() => {
  uninstallEnterpriseModule();
  jest.restoreAllMocks();
});

describe("a burst of monitors made in a project", () => {
  it("1,000 monitors created in a burst are counted once and reported once, with the 1,000: one usage record, not 1,000", async () => {
    await monitorsChange(1000);

    // Nothing was counted, or reached Stripe, while they were made.
    expect(refreshCount).not.toHaveBeenCalled();
    expect(stripe.calls).toEqual([]);
    expect(queue.added).toHaveLength(1000);
    expect(queue.dropped).toHaveLength(999);
    expect(
      queue.added.every((job: QueuedJobInMemory): boolean => {
        return job.name === ACTIVE_MONITOR_USAGE_REPORT_JOB;
      }),
    ).toBe(true);

    await expect(runWorker()).resolves.toBe(1);

    expect(refreshCount).toHaveBeenCalledTimes(1);
    expect(refreshCount).toHaveBeenCalledWith(projectId);
    expect(activeMonitorUsageRecords()).toEqual([1000]);
    expect(currentActiveMonitorsCount).toBe(1000);
    expect(ActiveMonitorLimit.keepReportedCount).toHaveBeenCalledWith({
      projectId: projectId,
      count: 1000,
    });
    /*
     * The metered items and the record. Active monitors bill no telemetry,
     * so the report reads no billing start from the customer
     * (PayAsYouGoBillingService.authorizeUsageForReport).
     */
    expect(stripe.calls).toEqual([
      "subscriptions.retrieve",
      "subscriptionItems.createUsageRecord",
    ]);
    expect(errorSpy).not.toHaveBeenCalled();
  });

  it("on the Free plan, the burst reads the payment methods once, not 1,000 times", async () => {
    onPlan(FREE_PLAN);

    await monitorsChange(1000);
    await runWorker();

    expect(callsTo("paymentMethods.list")).toBe(1);
    expect(callsTo("subscriptions.retrieve")).toBe(1);
    expect(activeMonitorUsageRecords()).toEqual([1000]);
    expect(refreshCount).toHaveBeenCalledTimes(1);
  });

  it("monitors made while the report is with Stripe are followed by one more report, which counts them", async () => {
    await monitorsChange(10);

    // Five more, and then two deleted, while the first record is written.
    whileStripeWrites = async (): Promise<void> => {
      await monitorsChange(5);
      await monitorsChange(-2);
    };

    await expect(runWorker()).resolves.toBe(2);

    expect(activeMonitorUsageRecords()).toEqual([10, 13]);
    expect(refreshCount).toHaveBeenCalledTimes(2);
    expect(currentActiveMonitorsCount).toBe(13);
  });

  it("a report Stripe refuses is run again by the queue, and the usage ends at the count", async () => {
    await monitorsChange(7);

    stripe.createUsageRecord.mockImplementationOnce(async () => {
      stripe.calls.push("subscriptionItems.createUsageRecord");
      throw Object.assign(new Error("Too many requests"), {
        statusCode: 429,
        type: "StripeRateLimitError",
      });
    });

    await expect(runWorker()).resolves.toBe(2);

    expect(queue.failed).toEqual([]);
    expect(activeMonitorUsageRecords()).toEqual([7, 7]);
    expect(currentActiveMonitorsCount).toBe(7);
    expect(ActiveMonitorLimit.keepReportedCount).toHaveBeenCalledTimes(1);
  });

  it("monitors deleted in a burst are reported once too, with the count they leave", async () => {
    monitors = 300;

    await monitorsChange(-250);
    await runWorker();

    expect(activeMonitorUsageRecords()).toEqual([50]);
    expect(refreshCount).toHaveBeenCalledTimes(1);
  });

  it("with Valkey down each monitor is reported as it is made, as before: 1,000 locked counts and 3,000 Stripe calls on the Free plan", async () => {
    isValkeyConnected = false;
    onPlan(FREE_PLAN);

    await monitorsChange(1000);

    expect(queue.added).toEqual([]);
    expect(refreshCount).toHaveBeenCalledTimes(1000);
    expect(callsTo("paymentMethods.list")).toBe(1000);
    expect(callsTo("subscriptions.retrieve")).toBe(1000);
    expect(activeMonitorUsageRecords()).toHaveLength(1000);
    expect(activeMonitorUsageRecords()[999]).toBe(1000);
  });
});
