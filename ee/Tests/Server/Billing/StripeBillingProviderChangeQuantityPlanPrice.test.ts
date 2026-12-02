import getJestMockFunction from "Common/Tests/MockType";
import StripeBillingProvider from "../../../Server/Billing/StripeBillingProvider";
import Errors from "Common/Server/Utils/Errors";
import logger from "Common/Server/Utils/Logger";
import {
  getStripeSubscription,
  mockIsBillingEnabled,
} from "./Helpers/StripeBillingProviderHelper";
import { Stripe, mockStripe } from "./Helpers/Stripe.mock";
import {
  describe,
  expect,
  beforeAll,
  beforeEach,
  afterEach,
  it,
} from "@jest/globals";

/*
 * Which item a seat change lands on.
 *
 * A customer's renewal came to $76,800 instead of the agreed $4,800. Their
 * Enterprise deal - 20 seats at $240 a seat per year - had been entered in
 * Stripe as a $4,800 yearly price per unit, by hand, on the subscription
 * OneUptime keeps in step with the project's people. Seat sync then wrote the
 * 16 people SCIM provisioned onto that price's quantity, and the renewal
 * billed 16 x $4,800.
 *
 * changeQuantity now puts the seats only on the item that carries the plan's
 * own price - the price OneUptime put there, the project's
 * paymentProviderPlanId. A subscription without that item had its price set
 * outside OneUptime: its quantity means whatever its deal says, so it is
 * left alone and the skip is logged.
 *
 * Everything below asserts on what is handed to Stripe and on the log line,
 * because those are the only things the change can do.
 */
describe("StripeBillingProvider.changeQuantity - only the plan's item carries seats", () => {
  let billingService: StripeBillingProvider;

  const SUBSCRIPTION_ID: string = "sub_seats_plan_price";
  const PLAN_ITEM_ID: string = "si_plan_item";

  // Growth: what the project row says it is on, monthly and yearly.
  const MONTHLY_PLAN_PRICE_ID: string = "price_growth_monthly";
  const YEARLY_PLAN_PRICE_ID: string = "price_growth_yearly";

  // The deal: a $4,800 yearly price per unit, entered by hand.
  const HAND_SET_PRICE_ID: string = "price_hand_set_4800_per_year";

  type UpdateCallsFunction = () => Array<
    [string, Stripe.SubscriptionUpdateParams]
  >;

  const updateCalls: UpdateCallsFunction = (): Array<
    [string, Stripe.SubscriptionUpdateParams]
  > => {
    return (
      mockStripe.subscriptions.update as unknown as {
        mock: {
          calls: Array<[string, Stripe.SubscriptionUpdateParams]>;
        };
      }
    ).mock.calls;
  };

  type GivenSubscriptionFunction = (options: {
    status?: Stripe.Subscription.Status | undefined;
    trialEnd?: number | null | undefined;
    items: Array<{
      id: string;
      priceId?: string | undefined;
      quantity?: number | undefined;
    }>;
  }) => void;

  const givenSubscription: GivenSubscriptionFunction = (options: {
    status?: Stripe.Subscription.Status | undefined;
    trialEnd?: number | null | undefined;
    items: Array<{
      id: string;
      priceId?: string | undefined;
      quantity?: number | undefined;
    }>;
  }): void => {
    mockStripe.subscriptions.retrieve = getJestMockFunction().mockResolvedValue(
      getStripeSubscription({
        id: SUBSCRIPTION_ID,
        status: options.status || "active",
        trialEnd: options.trialEnd ?? null,
        items: options.items,
      }),
    );
  };

  type ExpectNothingSentFunction = () => void;

  // No update, no invoice, no item touched on its own.
  const expectNothingSent: ExpectNothingSentFunction = (): void => {
    expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    expect(mockStripe.subscriptionItems.update).not.toHaveBeenCalled();
    expect(mockStripe.invoices.create).not.toHaveBeenCalled();
    expect(mockStripe.invoices.pay).not.toHaveBeenCalled();
  };

  let warnSpy: jest.SpyInstance;

  /*
   * The logger the provider writes to. mockIsBillingEnabled reloads the module
   * graph, so the provider holds a different Logger than this file's import:
   * spying on that one would see nothing.
   */
  let providerLogger: typeof logger;

  /*
   * Built once: mockIsBillingEnabled resets the module registry and re-imports
   * the whole service graph, which costs seconds. Nothing here toggles billing
   * off, so one instance serves every test - the per-test mocks are reset in
   * beforeEach instead.
   */
  beforeAll(
    async () => {
      billingService = await mockIsBillingEnabled(true);
      providerLogger = (await import("Common/Server/Utils/Logger")).default;
    },
    30 * 1000, // 30 second timeout because setting up the module graph is slow
  );

  beforeEach(() => {
    jest.clearAllMocks();

    mockStripe.subscriptions.update = getJestMockFunction().mockResolvedValue(
      {},
    );

    warnSpy = jest
      .spyOn(providerLogger, "warn")
      .mockImplementation((): void => {
        return undefined;
      });
  });

  afterEach(() => {
    warnSpy.mockRestore();
  });

  describe("a subscription on the plan's own price", () => {
    it("should put the seats on the item that carries the plan's price", async () => {
      givenSubscription({
        items: [
          { id: PLAN_ITEM_ID, priceId: MONTHLY_PLAN_PRICE_ID, quantity: 3 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        4,
        MONTHLY_PLAN_PRICE_ID,
      );

      expect(updateCalls()).toEqual([
        [
          SUBSCRIPTION_ID,
          {
            items: [{ id: PLAN_ITEM_ID, quantity: 4 }],
            proration_behavior: "always_invoice",
          },
        ],
      ]);
      expect(warnSpy).not.toHaveBeenCalled();
    });

    it("should find the plan's item when another item is listed first", async () => {
      givenSubscription({
        items: [
          { id: "si_addon", priceId: "price_addon", quantity: 1 },
          { id: PLAN_ITEM_ID, priceId: MONTHLY_PLAN_PRICE_ID, quantity: 3 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        5,
        MONTHLY_PLAN_PRICE_ID,
      );

      expect(updateCalls()).toEqual([
        [
          SUBSCRIPTION_ID,
          {
            items: [{ id: PLAN_ITEM_ID, quantity: 5 }],
            proration_behavior: "always_invoice",
          },
        ],
      ]);
    });

    it("should find the plan's item when it is the last of several", async () => {
      givenSubscription({
        items: [
          { id: "si_addon_1", priceId: "price_addon_1", quantity: 1 },
          { id: "si_addon_2", priceId: "price_addon_2", quantity: 7 },
          { id: PLAN_ITEM_ID, priceId: YEARLY_PLAN_PRICE_ID, quantity: 2 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        3,
        YEARLY_PLAN_PRICE_ID,
      );

      expect(updateCalls()).toHaveLength(1);
      expect(updateCalls()[0]![1].items).toEqual([
        { id: PLAN_ITEM_ID, quantity: 3 },
      ]);
    });

    it("should never send the other items, nor a price", async () => {
      givenSubscription({
        items: [
          { id: "si_addon", priceId: "price_addon", quantity: 1 },
          { id: PLAN_ITEM_ID, priceId: MONTHLY_PLAN_PRICE_ID, quantity: 3 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        4,
        MONTHLY_PLAN_PRICE_ID,
      );

      const items: Array<Stripe.SubscriptionUpdateParams.Item> =
        updateCalls()[0]![1].items || [];

      expect(items).toHaveLength(1);
      expect(items[0]!.id).toBe(PLAN_ITEM_ID);
      expect(items[0]!).not.toHaveProperty("price");
      expect(mockStripe.subscriptionItems.update).not.toHaveBeenCalled();
    });

    it("should follow whichever plan price the project is on - yearly here", async () => {
      givenSubscription({
        items: [
          { id: PLAN_ITEM_ID, priceId: YEARLY_PLAN_PRICE_ID, quantity: 1 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        2,
        YEARLY_PLAN_PRICE_ID,
      );

      expect(updateCalls()[0]![1].items).toEqual([
        { id: PLAN_ITEM_ID, quantity: 2 },
      ]);
    });

    it("should not touch the plan's item when it already has the seats, whatever another item holds", async () => {
      givenSubscription({
        items: [
          { id: "si_addon", priceId: "price_addon", quantity: 9 },
          { id: PLAN_ITEM_ID, priceId: MONTHLY_PLAN_PRICE_ID, quantity: 4 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        4,
        MONTHLY_PLAN_PRICE_ID,
      );

      expectNothingSent();
      expect(warnSpy).not.toHaveBeenCalled();
    });

    it("should still spare a trialing subscription its invoice", async () => {
      givenSubscription({
        status: "trialing",
        items: [
          { id: PLAN_ITEM_ID, priceId: MONTHLY_PLAN_PRICE_ID, quantity: 1 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        2,
        MONTHLY_PLAN_PRICE_ID,
      );

      expect(updateCalls()[0]![1].proration_behavior).toBe("none");
    });
  });

  describe("a subscription whose price was set outside OneUptime", () => {
    it("should leave a hand-priced deal alone when a 17th person joins", async () => {
      // The renewal that billed 16 x $4,800: one more seat must not follow.
      givenSubscription({
        items: [{ id: "si_deal", priceId: HAND_SET_PRICE_ID, quantity: 16 }],
      });

      await expect(
        billingService.changeQuantity(
          SUBSCRIPTION_ID,
          17,
          YEARLY_PLAN_PRICE_ID,
        ),
      ).resolves.toBeUndefined();

      expectNothingSent();
    });

    it("should leave the deal alone when people leave too", async () => {
      givenSubscription({
        items: [{ id: "si_deal", priceId: HAND_SET_PRICE_ID, quantity: 16 }],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        12,
        YEARLY_PLAN_PRICE_ID,
      );

      expectNothingSent();
    });

    it("should leave the deal alone even when the count happens to match", async () => {
      givenSubscription({
        items: [{ id: "si_deal", priceId: HAND_SET_PRICE_ID, quantity: 16 }],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        16,
        YEARLY_PLAN_PRICE_ID,
      );

      expectNothingSent();
    });

    const statuses: Array<Stripe.Subscription.Status> = [
      "active",
      "trialing",
      "past_due",
      "unpaid",
      "incomplete",
    ];

    it.each(statuses)(
      "should leave the deal alone on a %s subscription",
      async (status: Stripe.Subscription.Status) => {
        givenSubscription({
          status: status,
          items: [{ id: "si_deal", priceId: HAND_SET_PRICE_ID, quantity: 16 }],
        });

        await billingService.changeQuantity(
          SUBSCRIPTION_ID,
          20,
          YEARLY_PLAN_PRICE_ID,
        );

        expectNothingSent();
      },
    );

    it("should not mistake the plan's monthly price for its yearly one", async () => {
      // A swap made outside OneUptime: the item is not the price the row names.
      givenSubscription({
        items: [
          { id: PLAN_ITEM_ID, priceId: MONTHLY_PLAN_PRICE_ID, quantity: 2 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        3,
        YEARLY_PLAN_PRICE_ID,
      );

      expectNothingSent();
    });

    it("should match the price exactly, not by its beginning", async () => {
      givenSubscription({
        items: [
          {
            id: PLAN_ITEM_ID,
            priceId: `${MONTHLY_PLAN_PRICE_ID}_custom`,
            quantity: 2,
          },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        3,
        MONTHLY_PLAN_PRICE_ID,
      );

      expectNothingSent();
    });

    it("should not take an item without a price for the plan's", async () => {
      mockStripe.subscriptions.retrieve =
        getJestMockFunction().mockResolvedValue({
          id: SUBSCRIPTION_ID,
          status: "active",
          trial_end: null,
          items: {
            data: [{ id: "si_no_price", price: null, quantity: 1 }],
          },
        } as unknown as Stripe.Subscription);

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        2,
        MONTHLY_PLAN_PRICE_ID,
      );

      expectNothingSent();
    });

    it("should say which subscription it left alone, with what, and why", async () => {
      givenSubscription({
        items: [
          { id: "si_addon", priceId: "price_addon", quantity: 1 },
          { id: "si_deal", priceId: HAND_SET_PRICE_ID, quantity: 16 },
        ],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        17,
        YEARLY_PLAN_PRICE_ID,
      );

      expect(warnSpy).toHaveBeenCalledTimes(1);

      const [message, attributes] = warnSpy.mock.calls[0] as unknown as [
        string,
        Record<string, unknown>,
      ];

      expect(message).toContain(SUBSCRIPTION_ID);
      expect(message).toContain(YEARLY_PLAN_PRICE_ID);
      expect(message).toContain("price_addon x 1");
      expect(message).toContain(`${HAND_SET_PRICE_ID} x 16`);
      expect(message).toContain("17 seats");
      expect(attributes).toEqual({
        subscriptionId: SUBSCRIPTION_ID,
        planPriceId: YEARLY_PLAN_PRICE_ID,
        seats: 17,
      });
    });

    it("should read the subscription it leaves alone, and nothing else", async () => {
      givenSubscription({
        items: [{ id: "si_deal", priceId: HAND_SET_PRICE_ID, quantity: 16 }],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        17,
        YEARLY_PLAN_PRICE_ID,
      );

      expect(mockStripe.subscriptions.retrieve).toHaveBeenCalledTimes(1);
      expect(mockStripe.subscriptions.retrieve).toHaveBeenCalledWith(
        SUBSCRIPTION_ID,
      );
    });
  });

  describe("what has not changed", () => {
    it("should still refuse a subscription with no items at all, so the seat sync retries", async () => {
      givenSubscription({ items: [] });

      await expect(
        billingService.changeQuantity(
          SUBSCRIPTION_ID,
          2,
          MONTHLY_PLAN_PRICE_ID,
        ),
      ).rejects.toThrow(Errors.BillingService.SUBSCRIPTION_ITEM_NOT_FOUND);

      expectNothingSent();
      expect(warnSpy).not.toHaveBeenCalled();
    });

    it("should still pass over a canceled subscription quietly, deal or not", async () => {
      givenSubscription({
        status: "canceled",
        items: [{ id: "si_deal", priceId: HAND_SET_PRICE_ID, quantity: 16 }],
      });

      await billingService.changeQuantity(
        SUBSCRIPTION_ID,
        17,
        YEARLY_PLAN_PRICE_ID,
      );

      expectNothingSent();
      expect(warnSpy).not.toHaveBeenCalled();
    });

    it("should still throw when the subscription cannot be found", async () => {
      mockStripe.subscriptions.retrieve =
        getJestMockFunction().mockResolvedValue(null);

      await expect(
        billingService.changeQuantity(
          SUBSCRIPTION_ID,
          2,
          MONTHLY_PLAN_PRICE_ID,
        ),
      ).rejects.toThrow(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);

      expectNothingSent();
    });

    it("should still let a Stripe failure on the plan's item reach the caller", async () => {
      givenSubscription({
        items: [
          { id: PLAN_ITEM_ID, priceId: MONTHLY_PLAN_PRICE_ID, quantity: 1 },
        ],
      });
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        new Error("Stripe is unavailable"),
      );

      await expect(
        billingService.changeQuantity(
          SUBSCRIPTION_ID,
          2,
          MONTHLY_PLAN_PRICE_ID,
        ),
      ).rejects.toThrow("Stripe is unavailable");
    });
  });
});
