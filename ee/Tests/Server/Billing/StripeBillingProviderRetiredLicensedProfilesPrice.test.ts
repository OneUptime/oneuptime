import StripeBillingProvider, {
  RETIRED_LICENSED_METERED_PRICE_IDS,
} from "../../../Server/Billing/StripeBillingProvider";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import ProductType from "Common/Types/MeteredPlan/ProductType";
import { getJestSpyOn } from "Common/Tests/Spy";
import { afterEach, beforeEach, describe, expect, it } from "@jest/globals";
import Stripe from "stripe";

jest.mock("stripe", () => {
  return jest.fn(() => {
    return {};
  });
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/Server/Services/MailService", () => {
  return { __esModule: true, default: {} };
});

jest.mock("Common/Server/Services/PayAsYouGoBillingService", () => {
  return {
    __esModule: true,
    default: {
      requireMeteredSubscriptionPayment: jest.fn(async (): Promise<void> => {
        return;
      }),
    },
  };
});

const NEW_LIVE_PROFILES_PRICE_ID: string = "price_1UlTYIANuQdJ93r72wmKNWNQ";
const RETIRED_LIVE_PROFILES_PRICE_ID: string = "price_1TGwTDANuQdJ93r7s0jKRxaT";
const LOGS_PRICE_ID: string = "price_1OQ8gwANuQdJ93r74Pi85UQq";

function makeMockPlan(priceId: string): ServerMeteredPlan {
  return {
    getProductType: (): ProductType => {
      return ProductType.Profiles;
    },
    getPriceId: (): string => {
      return priceId;
    },
    hasPriceId: (): boolean => {
      return true;
    },
  } as unknown as ServerMeteredPlan;
}

describe("StripeBillingProvider retired licensed Profiles Ingest price cleanup", () => {
  let service: StripeBillingProvider;
  let retrieveSubscriptionMock: jest.Mock;
  let createItemMock: jest.Mock;
  let deleteItemMock: jest.Mock;
  let createUsageRecordMock: jest.Mock;

  beforeEach(() => {
    service = new StripeBillingProvider();
    retrieveSubscriptionMock = jest.fn();
    createItemMock = jest.fn().mockResolvedValue({ id: "si_new_metered" });
    deleteItemMock = jest.fn().mockResolvedValue({ deleted: true });
    createUsageRecordMock = jest.fn().mockResolvedValue({ id: "mbur_1" });

    (service as unknown as { stripe: unknown }).stripe = {
      subscriptions: {
        retrieve: retrieveSubscriptionMock,
      },
      subscriptionItems: {
        create: createItemMock,
        del: deleteItemMock,
        createUsageRecord: createUsageRecordMock,
      },
    };

    getJestSpyOn(service, "isBillingEnabled").mockReturnValue(true);
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  it("adds the new metered Profiles price, records usage, and strips the retired licensed Profiles item without proration", async () => {
    retrieveSubscriptionMock.mockResolvedValue({
      id: "sub_metered_1",
      items: {
        data: [
          {
            id: "si_logs",
            price: { id: LOGS_PRICE_ID },
          },
          {
            id: "si_retired_licensed_profiles",
            price: { id: RETIRED_LIVE_PROFILES_PRICE_ID },
          },
        ],
      },
    } as Partial<Stripe.Subscription>);

    const beforeUsageWrite: jest.Mock = jest.fn(async (): Promise<void> => {
      return;
    });

    await service.addOrUpdateMeteredPricingOnSubscription(
      "sub_metered_1",
      makeMockPlan(NEW_LIVE_PROFILES_PRICE_ID),
      250,
      {
        beforeUsageWrite,
        idempotencyKey: "report-1",
      },
    );

    expect(createItemMock).toHaveBeenCalledWith({
      subscription: "sub_metered_1",
      price: NEW_LIVE_PROFILES_PRICE_ID,
    });
    expect(createUsageRecordMock).toHaveBeenCalledWith(
      "si_new_metered",
      { quantity: 250 },
      { idempotencyKey: "report-1" },
    );
    expect(deleteItemMock).toHaveBeenCalledWith(
      "si_retired_licensed_profiles",
      { proration_behavior: "none" },
    );
    // create item + createUsageRecord + delete retired item
    expect(beforeUsageWrite).toHaveBeenCalledTimes(3);
  });

  it("also strips the retired licensed Profiles item when reporting usage on another metered plan (e.g. Logs)", async () => {
    retrieveSubscriptionMock.mockResolvedValue({
      id: "sub_metered_2",
      items: {
        data: [
          {
            id: "si_logs",
            price: { id: LOGS_PRICE_ID },
          },
          {
            id: "si_retired_licensed_profiles",
            price: { id: RETIRED_LIVE_PROFILES_PRICE_ID },
          },
        ],
      },
    } as Partial<Stripe.Subscription>);

    await service.addOrUpdateMeteredPricingOnSubscription(
      "sub_metered_2",
      makeMockPlan(LOGS_PRICE_ID),
      500,
    );

    expect(createItemMock).not.toHaveBeenCalled();
    expect(createUsageRecordMock).toHaveBeenCalledWith("si_logs", {
      quantity: 500,
    });
    expect(deleteItemMock).toHaveBeenCalledWith(
      "si_retired_licensed_profiles",
      { proration_behavior: "none" },
    );
  });

  it("does not fail metered usage reporting if deleting the retired item throws", async () => {
    retrieveSubscriptionMock.mockResolvedValue({
      id: "sub_metered_3",
      items: {
        data: [
          {
            id: "si_logs",
            price: { id: LOGS_PRICE_ID },
          },
          {
            id: "si_retired_licensed_profiles",
            price: { id: RETIRED_LIVE_PROFILES_PRICE_ID },
          },
        ],
      },
    } as Partial<Stripe.Subscription>);
    deleteItemMock.mockRejectedValue(new Error("transient Stripe error"));

    await expect(
      service.addOrUpdateMeteredPricingOnSubscription(
        "sub_metered_3",
        makeMockPlan(LOGS_PRICE_ID),
        100,
      ),
    ).resolves.toBeUndefined();

    expect(createUsageRecordMock).toHaveBeenCalledTimes(1);
    expect(deleteItemMock).toHaveBeenCalledTimes(1);
  });

  it("never calls subscriptionItems.del when no retired licensed price is present", async () => {
    retrieveSubscriptionMock.mockResolvedValue({
      id: "sub_metered_4",
      items: {
        data: [
          {
            id: "si_logs",
            price: { id: LOGS_PRICE_ID },
          },
          {
            id: "si_new_profiles",
            price: { id: NEW_LIVE_PROFILES_PRICE_ID },
          },
        ],
      },
    } as Partial<Stripe.Subscription>);

    await service.addOrUpdateMeteredPricingOnSubscription(
      "sub_metered_4",
      makeMockPlan(NEW_LIVE_PROFILES_PRICE_ID),
      300,
    );

    expect(createUsageRecordMock).toHaveBeenCalledTimes(1);
    expect(deleteItemMock).not.toHaveBeenCalled();
    expect(
      RETIRED_LICENSED_METERED_PRICE_IDS.has(NEW_LIVE_PROFILES_PRICE_ID),
    ).toBe(false);
  });

  it("never deletes the sole remaining item on a subscription", async () => {
    retrieveSubscriptionMock.mockResolvedValue({
      id: "sub_metered_single",
      items: {
        data: [
          {
            id: "si_only_item",
            price: { id: RETIRED_LIVE_PROFILES_PRICE_ID },
          },
        ],
      },
    } as Partial<Stripe.Subscription>);

    await service.addOrUpdateMeteredPricingOnSubscription(
      "sub_metered_single",
      makeMockPlan(RETIRED_LIVE_PROFILES_PRICE_ID),
      10,
    );

    expect(deleteItemMock).not.toHaveBeenCalled();
  });
});
