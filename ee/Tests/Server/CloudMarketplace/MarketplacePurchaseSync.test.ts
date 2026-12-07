import MarketplaceSubscription from "Common/Models/DatabaseModels/MarketplaceSubscription";
import CloudMarketplace from "Common/Types/Marketplace/CloudMarketplace";
import MarketplaceSubscriptionStatus from "Common/Types/Marketplace/MarketplaceSubscriptionStatus";
import Sleep from "Common/Types/Sleep";
import GlobalCache from "Common/Server/Infrastructure/GlobalCache";
import MarketplaceSubscriptionService from "Common/Server/Services/MarketplaceSubscriptionService";
import JobDeadline from "Common/Server/Utils/JobDeadline";
import { JOB_ROTATION_CURSOR_NAMESPACE } from "Common/Server/Utils/JobRotation";
import logger from "Common/Server/Utils/Logger";
import MarketplaceAdapters from "../../../Server/CloudMarketplace/MarketplaceAdapters";
import MarketplacePurchases from "../../../Server/CloudMarketplace/MarketplacePurchases";
import MarketplacePurchaseSync from "../../../Server/CloudMarketplace/MarketplacePurchaseSync";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";

/*
 * The daily read of every purchase that has not ended back from its
 * marketplace (Marketplace:SyncPurchases). One purchase's failure never
 * stops the others, and each is followed by a pause for the marketplace's
 * rate limit.
 *
 * The job's run starts no purchase once its deadline has passed, and its
 * next run starts with the ones it did not reach (#12556). The run's place
 * is kept in memory here, in place of Valkey.
 */

jest.mock("Common/Server/Services/MarketplaceSubscriptionService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      getPurchaseSelect: jest.fn().mockReturnValue({ _id: true }),
    },
  };
});

jest.mock("../../../Server/CloudMarketplace/MarketplaceAdapters", () => {
  return {
    __esModule: true,
    default: { get: jest.fn() },
  };
});

jest.mock("../../../Server/CloudMarketplace/MarketplacePurchases", () => {
  return {
    __esModule: true,
    default: { updatePurchase: jest.fn() },
  };
});

jest.mock("../../../Server/CloudMarketplace/MarketplaceUsageReporter", () => {
  return {
    __esModule: true,
    default: { reportFinalUsage: jest.fn() },
  };
});

jest.mock("Common/Types/Sleep", () => {
  return {
    __esModule: true,
    default: { sleep: jest.fn().mockResolvedValue(undefined) },
  };
});

const mocked: (fn: unknown) => jest.Mock = (fn: unknown): jest.Mock => {
  return fn as jest.Mock;
};

const JOB: string = "Marketplace:SyncPurchases";

// Purchase ids in the order a run goes through them.
const ID_1: string = "10000000-0000-4000-8000-000000012556";
const ID_2: string = "20000000-0000-4000-8000-000000012556";
const ID_3: string = "30000000-0000-4000-8000-000000012556";

const purchase: (id: string) => MarketplaceSubscription = (
  id: string,
): MarketplaceSubscription => {
  return Object.assign(new MarketplaceSubscription(), {
    _id: id,
    marketplace: CloudMarketplace.AWS,
    externalSubscriptionId: `agreement-${id.slice(0, 1)}`,
    status: MarketplaceSubscriptionStatus.Active,
  });
};

describe("MarketplacePurchaseSync.syncAll", () => {
  let fetchStatus: jest.Mock;
  // Where each job's last run was: Valkey's job, kept in memory here.
  let cursors: Map<string, string>;

  // The purchases read back from their marketplace, in order.
  const readBack: () => Array<string> = (): Array<string> => {
    return fetchStatus.mock.calls.map((call: Array<unknown>): string => {
      return (call[0] as MarketplaceSubscription).id!.toString();
    });
  };

  beforeEach(() => {
    jest.clearAllMocks();
    cursors = new Map<string, string>();

    fetchStatus = jest.fn().mockResolvedValue({
      status: MarketplaceSubscriptionStatus.Active,
    });
    mocked(MarketplaceAdapters.get).mockReturnValue({
      isConfigured: (): boolean => {
        return true;
      },
      fetchStatus: fetchStatus,
    });

    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(
        async (namespace: string, key: string): Promise<string | null> => {
          expect(namespace).toBe(JOB_ROTATION_CURSOR_NAMESPACE);
          return cursors.get(key) || null;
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
          expect(namespace).toBe(JOB_ROTATION_CURSOR_NAMESPACE);
          cursors.set(key, value);
        },
      );
    jest.spyOn(logger, "error").mockImplementation((): void => {});
    jest.spyOn(logger, "warn").mockImplementation((): void => {});

    mocked(MarketplaceSubscriptionService.findBy).mockResolvedValue([
      purchase(ID_3),
      purchase(ID_1),
      purchase(ID_2),
    ]);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("reads every purchase back in the order read, and keeps no place, when called without a job's run", async () => {
    await MarketplacePurchaseSync.syncAll();

    expect(readBack()).toEqual([ID_3, ID_1, ID_2]);
    expect(MarketplacePurchases.updatePurchase).toHaveBeenCalledTimes(3);
    expect(Sleep.sleep).toHaveBeenCalledTimes(3);
    expect(Sleep.sleep).toHaveBeenCalledWith(250);
    expect(GlobalCache.getString).not.toHaveBeenCalled();
    expect(GlobalCache.setString).not.toHaveBeenCalled();
  });

  it("goes on past a purchase its marketplace failed to answer for, after the same pause", async () => {
    fetchStatus.mockImplementation(
      async (each: MarketplaceSubscription): Promise<unknown> => {
        if (each.id!.toString() === ID_1) {
          throw new Error("throttled");
        }

        return { status: MarketplaceSubscriptionStatus.Active };
      },
    );

    await MarketplacePurchaseSync.syncAll({
      jobName: JOB,
      deadline: new JobDeadline(),
    });

    // By id, each once.
    expect(readBack()).toEqual([ID_1, ID_2, ID_3]);
    expect(MarketplacePurchases.updatePurchase).toHaveBeenCalledTimes(2);
    expect(Sleep.sleep).toHaveBeenCalledTimes(3);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(`Could not read marketplace purchase ${ID_1}`),
    );
  });

  it("starts no purchase once its deadline has passed, and the next run starts with the purchases it did not reach", async () => {
    const stopped: JobDeadline = new JobDeadline();
    fetchStatus.mockImplementationOnce(async (): Promise<unknown> => {
      // The time limit runs out while the first purchase is read back.
      stopped.end();
      return { status: MarketplaceSubscriptionStatus.Active };
    });

    await MarketplacePurchaseSync.syncAll({ jobName: JOB, deadline: stopped });

    // The purchase in flight is finished, pause and all.
    expect(readBack()).toEqual([ID_1]);
    expect(MarketplacePurchases.updatePurchase).toHaveBeenCalledTimes(1);
    expect(Sleep.sleep).toHaveBeenCalledTimes(1);

    fetchStatus.mockClear();

    await MarketplacePurchaseSync.syncAll({
      jobName: JOB,
      deadline: new JobDeadline(),
    });

    // From the purchase after the one the stopped run started, round to it.
    expect(readBack()).toEqual([ID_2, ID_3, ID_1]);
  });

  it("reads no purchase back when its deadline passed before it began", async () => {
    const deadline: JobDeadline = new JobDeadline();
    deadline.end();

    await MarketplacePurchaseSync.syncAll({ jobName: JOB, deadline: deadline });

    expect(readBack()).toEqual([]);
    expect(Sleep.sleep).not.toHaveBeenCalled();
    expect(cursors.size).toBe(0);
  });
});
