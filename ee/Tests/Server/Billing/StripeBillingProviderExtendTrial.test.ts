import getJestMockFunction from "Common/Tests/MockType";
import StripeBillingProvider from "../../../Server/Billing/StripeBillingProvider";
import Errors from "Common/Server/Utils/Errors";
import {
  getStripeSubscription,
  mockIsBillingEnabled,
} from "./Helpers/StripeBillingProviderHelper";
import { Stripe, mockStripe } from "./Helpers/Stripe.mock";
import { describe, expect, beforeEach, jest } from "@jest/globals";
import OneUptimeDate from "Common/Types/Date";
import ExceptionCode from "Common/Types/Exception/ExceptionCode";

/*
 * Extending a trial is the one operation that hands out free service and moves
 * the customer's next invoice, so these tests are mostly about what must NOT
 * happen: no proration, no usage invoiced, no trial moved while the usage is
 * still on the subscription, and no write at all when the input or the
 * subscription state is wrong.
 *
 * StripeBillingProviderExtendTrialClosingInvoice.test.ts runs the same method
 * against a stand-in for how Stripe bills the period a trial move closes.
 */
describe("StripeBillingProvider.extendTrial", () => {
  let billingService: StripeBillingProvider;

  const SUBSCRIPTION_ID: string = "sub_main_123";
  const METERED_SUBSCRIPTION_ID: string = "sub_metered_456";

  // Comfortably inside Stripe's 730 day ceiling and clear of "now".
  const newTrialEndDate: Date = OneUptimeDate.getSomeDaysAfter(30);

  type PastDateFunction = (daysAgo: number) => Date;

  // getSomeDaysAfter goes through PositiveNumber, so it cannot count backwards.
  const pastDate: PastDateFunction = (daysAgo: number): Date => {
    return OneUptimeDate.addRemoveDays(
      OneUptimeDate.getCurrentDate(),
      -daysAgo,
    );
  };

  type MockRetrieveFunction = (statuses: {
    main?: Stripe.Subscription.Status | undefined;
    metered?: Stripe.Subscription.Status | undefined;
    mainSubscription?: Stripe.Subscription | null | undefined;
    meteredSubscription?: Stripe.Subscription | null | undefined;
  }) => void;

  /*
   * Both subscriptions come back from the same mocked retrieve, so key the
   * response off the id the service asked for - otherwise a test cannot tell
   * "main is cancelled" from "metered is cancelled".
   */
  const mockRetrieve: MockRetrieveFunction = (statuses: {
    main?: Stripe.Subscription.Status | undefined;
    metered?: Stripe.Subscription.Status | undefined;
    mainSubscription?: Stripe.Subscription | null | undefined;
    meteredSubscription?: Stripe.Subscription | null | undefined;
  }): void => {
    mockStripe.subscriptions.retrieve =
      getJestMockFunction().mockImplementation((id: unknown): unknown => {
        if (id === METERED_SUBSCRIPTION_ID) {
          if (statuses.meteredSubscription !== undefined) {
            return Promise.resolve(statuses.meteredSubscription);
          }
          return Promise.resolve(
            getStripeSubscription({
              id: METERED_SUBSCRIPTION_ID,
              status: statuses.metered || "trialing",
            }),
          );
        }

        if (statuses.mainSubscription !== undefined) {
          return Promise.resolve(statuses.mainSubscription);
        }

        return Promise.resolve(
          getStripeSubscription({
            id: SUBSCRIPTION_ID,
            status: statuses.main || "trialing",
          }),
        );
      });
  };

  type SentUpdate = {
    subscriptionId: string;
    params: Stripe.SubscriptionUpdateParams;
  };

  // Every update the service sent, in the order it sent them.
  const updatesSent: () => Array<SentUpdate> = (): Array<SentUpdate> => {
    return (
      mockStripe.subscriptions.update as unknown as {
        mock: { calls: Array<Array<unknown>> };
      }
    ).mock.calls.map((call: Array<unknown>): SentUpdate => {
      return {
        subscriptionId: call[0] as string,
        params: call[1] as Stripe.SubscriptionUpdateParams,
      };
    });
  };

  type UpdatesSentForFunction = (
    subscriptionId: string,
  ) => Array<Stripe.SubscriptionUpdateParams>;

  // The updates one subscription received, in order.
  const updatesSentFor: UpdatesSentForFunction = (
    subscriptionId: string,
  ): Array<Stripe.SubscriptionUpdateParams> => {
    return updatesSent()
      .filter((update: SentUpdate): boolean => {
        return update.subscriptionId === subscriptionId;
      })
      .map((update: SentUpdate): Stripe.SubscriptionUpdateParams => {
        return update.params;
      });
  };

  type StripeErrorFunction = (data: {
    message: string;
    type?: string | undefined;
    code?: string | undefined;
    statusCode?: number | undefined;
  }) => Error;

  // The shape the Stripe SDK rejects with: an Error carrying the API's fields.
  const stripeError: StripeErrorFunction = (data: {
    message: string;
    type?: string | undefined;
    code?: string | undefined;
    statusCode?: number | undefined;
  }): Error => {
    return Object.assign(new Error(data.message), {
      type: data.type || "StripeInvalidRequestError",
      ...(data.code ? { code: data.code } : {}),
      ...(data.statusCode !== undefined ? { statusCode: data.statusCode } : {}),
    });
  };

  type CaughtError = {
    message: string;
    code?: ExceptionCode | undefined;
  };

  type ErrorFromFunction = (
    run: () => Promise<unknown>,
  ) => Promise<CaughtError>;

  /*
   * The error a run rejects with. Checked by its code - the HTTP status the
   * admin's request ends with - not by class: mockIsBillingEnabled loads the
   * provider in a module registry of its own, so the exception classes it
   * throws are not the ones this file would import.
   */
  const errorFrom: ErrorFromFunction = async (
    run: () => Promise<unknown>,
  ): Promise<CaughtError> => {
    try {
      await run();
    } catch (err) {
      return err as CaughtError;
    }

    throw new Error("The extension was expected to be refused");
  };

  // What Stripe answered the combined update with, for a customer with no card.
  const NO_PAYMENT_METHOD_MESSAGE: string =
    "This customer has no attached payment source or default payment method. Please consider adding a default payment method.";

  beforeEach(
    async () => {
      jest.clearAllMocks();
      billingService = await mockIsBillingEnabled(true);

      mockRetrieve({});
      mockStripe.subscriptions.update = getJestMockFunction().mockResolvedValue(
        {},
      );
    },
    10 * 1000, // 10 second timeout because setting up the DB is slow
  );

  describe("when billing is not enabled", () => {
    it("should throw BILLING_NOT_ENABLED", async () => {
      billingService = await mockIsBillingEnabled(false);

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(Errors.BillingService.BILLING_NOT_ENABLED);
    });

    it("should check billing is enabled before validating the date", async () => {
      billingService = await mockIsBillingEnabled(false);

      /*
       * A past date would otherwise be rejected with a different error. The
       * billing guard has to win, so self-hosted installs get one consistent
       * message no matter what they submit.
       */
      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          trialEndsAt: pastDate(10),
        }),
      ).rejects.toThrow(Errors.BillingService.BILLING_NOT_ENABLED);
    });

    it("should not call the payment provider at all", async () => {
      billingService = await mockIsBillingEnabled(false);

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(Errors.BillingService.BILLING_NOT_ENABLED);

      expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
      expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    });
  });

  describe("date validation", () => {
    it("should throw TRIAL_END_DATE_IN_PAST when the date is in the past", async () => {
      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: pastDate(1),
        }),
      ).rejects.toThrow(Errors.BillingService.TRIAL_END_DATE_IN_PAST);
    });

    it("should throw TRIAL_END_DATE_IN_PAST for a date one hour ago", async () => {
      const oneHourAgo: Date = OneUptimeDate.addRemoveHours(
        OneUptimeDate.getCurrentDate(),
        -1,
      );

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          trialEndsAt: oneHourAgo,
        }),
      ).rejects.toThrow(Errors.BillingService.TRIAL_END_DATE_IN_PAST);
    });

    it("should throw TRIAL_END_DATE_TOO_FAR_IN_FUTURE beyond 730 days", async () => {
      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: OneUptimeDate.getSomeDaysAfter(740),
        }),
      ).rejects.toThrow(Errors.BillingService.TRIAL_END_DATE_TOO_FAR_IN_FUTURE);
    });

    it("should accept a date just inside the 730 day limit", async () => {
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: OneUptimeDate.getSomeDaysAfter(729),
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(2);
    });

    it("should not touch the payment provider when the date is rejected", async () => {
      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: pastDate(5),
        }),
      ).rejects.toThrow(Errors.BillingService.TRIAL_END_DATE_IN_PAST);

      expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
      expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    });
  });

  describe("subscription state validation", () => {
    it("should throw SUBSCRIPTION_NOT_FOUND when the main subscription is missing", async () => {
      mockRetrieve({ mainSubscription: null });

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);

      expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    });

    it("should throw SUBSCRIPTION_NOT_FOUND when the metered subscription is missing", async () => {
      mockRetrieve({ meteredSubscription: null });

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);

      expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    });

    it("should throw when the main subscription is canceled", async () => {
      mockRetrieve({ main: "canceled" });

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        Errors.BillingService.CANNOT_EXTEND_TRIAL_ON_CANCELLED_SUBSCRIPTION,
      );
    });

    it("should throw when the main subscription is incomplete_expired", async () => {
      mockRetrieve({ main: "incomplete_expired" });

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        Errors.BillingService.CANNOT_EXTEND_TRIAL_ON_CANCELLED_SUBSCRIPTION,
      );
    });

    it("should throw when the metered subscription is canceled", async () => {
      mockRetrieve({ main: "trialing", metered: "canceled" });

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        Errors.BillingService.CANNOT_EXTEND_TRIAL_ON_CANCELLED_SUBSCRIPTION,
      );
    });

    it("should throw when the metered subscription is incomplete_expired", async () => {
      mockRetrieve({ main: "active", metered: "incomplete_expired" });

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        Errors.BillingService.CANNOT_EXTEND_TRIAL_ON_CANCELLED_SUBSCRIPTION,
      );

      expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    });

    it("should not move the main subscription when the metered one is canceled", async () => {
      /*
       * The whole reason validation runs as its own pass: a half-applied
       * extension leaves the two subscriptions on different trial dates and
       * bills the customer for usage during a trial they think they have.
       */
      mockRetrieve({ main: "trialing", metered: "canceled" });

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow(
        Errors.BillingService.CANNOT_EXTEND_TRIAL_ON_CANCELLED_SUBSCRIPTION,
      );

      expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    });

    it("should retrieve both subscriptions before updating either of them", async () => {
      const callOrder: Array<string> = [];

      mockStripe.subscriptions.retrieve =
        getJestMockFunction().mockImplementation((id: unknown): unknown => {
          callOrder.push(`retrieve:${String(id)}`);
          return Promise.resolve(
            getStripeSubscription({
              id: String(id),
              status: "trialing",
            }),
          );
        });

      mockStripe.subscriptions.update =
        getJestMockFunction().mockImplementation((id: unknown): unknown => {
          callOrder.push(`update:${String(id)}`);
          return Promise.resolve({});
        });

      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      // The metered trial moves first - see the trial order tests below.
      expect(callOrder).toEqual([
        `retrieve:${SUBSCRIPTION_ID}`,
        `retrieve:${METERED_SUBSCRIPTION_ID}`,
        `update:${METERED_SUBSCRIPTION_ID}`,
        `update:${SUBSCRIPTION_ID}`,
      ]);
    });
  });

  describe("the update sent to the payment provider", () => {
    it("should update both the main and the metered subscription", async () => {
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(2);
      expect(mockStripe.subscriptions.update).toHaveBeenCalledWith(
        SUBSCRIPTION_ID,
        expect.anything(),
      );
      expect(mockStripe.subscriptions.update).toHaveBeenCalledWith(
        METERED_SUBSCRIPTION_ID,
        expect.anything(),
      );
    });

    it("should send trial_end as the unix timestamp of the requested date", async () => {
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledWith(
        SUBSCRIPTION_ID,
        expect.objectContaining({
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
        }),
      );
      expect(mockStripe.subscriptions.update).toHaveBeenCalledWith(
        METERED_SUBSCRIPTION_ID,
        expect.objectContaining({
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
        }),
      );
    });

    it("should send proration_behavior none so no charge is raised", async () => {
      /*
       * This assertion is the feature. Moving trial_end also moves the billing
       * cycle anchor; with Stripe's default proration behaviour that raises
       * proration line items and invoices the customer mid-trial.
       */
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledWith(
        SUBSCRIPTION_ID,
        expect.objectContaining({ proration_behavior: "none" }),
      );
      expect(mockStripe.subscriptions.update).toHaveBeenCalledWith(
        METERED_SUBSCRIPTION_ID,
        expect.objectContaining({ proration_behavior: "none" }),
      );
    });

    it("should send nothing but the trial and the proration behaviour to a trialing subscription", async () => {
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      for (const update of updatesSent()) {
        expect(update.params).toEqual({
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
          proration_behavior: "none",
        });
      }
    });

    it("should update only the main subscription when no metered id is given", async () => {
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
      expect(mockStripe.subscriptions.update).toHaveBeenCalledWith(
        SUBSCRIPTION_ID,
        expect.objectContaining({ proration_behavior: "none" }),
      );
      expect(mockStripe.subscriptions.retrieve).toHaveBeenCalledTimes(1);
    });

    it("should extend the trial of an active subscription that is no longer trialing", async () => {
      /*
       * Stripe allows introducing a trial on an active subscription - that is
       * how a customer whose trial already lapsed gets more time.
       */
      mockRetrieve({ main: "active", metered: "active" });

      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(2);
    });

    it("should extend the trial of a past_due subscription", async () => {
      mockRetrieve({ main: "past_due", metered: "past_due" });

      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(2);
    });

    it("should extend the trial of an unpaid subscription", async () => {
      // Unpaid still bills nothing until it is paid, but it can be updated.
      mockRetrieve({ main: "unpaid", metered: "unpaid" });

      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(2);
    });

    it("should propagate the error when the payment provider rejects the update", async () => {
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        new Error("Stripe API error"),
      );

      await expect(
        billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        }),
      ).rejects.toThrow("Stripe API error");
    });
  });

  describe("the order the trials move in", () => {
    it("should move the metered subscription's trial before the flat fee's", async () => {
      /*
       * The metered trial is the move that can still be refused - usage
       * reported in between, the provider unavailable. Going first, a refusal
       * leaves both trials where they were.
       */
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      expect(
        updatesSent().map((update: SentUpdate): string => {
          return update.subscriptionId;
        }),
      ).toEqual([METERED_SUBSCRIPTION_ID, SUBSCRIPTION_ID]);
    });

    it("should move both trials to the same instant", async () => {
      mockRetrieve({ main: "active", metered: "past_due" });

      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });

      const trialEnds: Array<unknown> = updatesSent()
        .filter((update: SentUpdate): boolean => {
          return update.params.trial_end !== undefined;
        })
        .map((update: SentUpdate): unknown => {
          return update.params.trial_end;
        });

      expect(trialEnds).toEqual([
        OneUptimeDate.toUnixTimestamp(newTrialEndDate),
        OneUptimeDate.toUnixTimestamp(newTrialEndDate),
      ]);
    });
  });

  /*
   * Customers usually ask for more time after their trial has already turned
   * into a paid subscription. Moving trial_end then closes the billing period
   * they are in, and Stripe invoices the usage recorded in it on the spot -
   * proration_behavior does not reach usage. The extension clears that usage
   * first, in an update of its own, so the customer is never invoiced for it.
   */
  describe("the usage accrued in the billing period the extension closes", () => {
    type ItemShape = {
      id: string;
      priceId: string;
      usageType: "metered" | "licensed";
      metadata?: Record<string, string> | undefined;
      taxRateIds?: Array<string> | undefined;
    };

    const LOGS_ITEM: ItemShape = {
      id: "si_logs",
      priceId: "price_logs",
      usageType: "metered",
    };

    const MONITORS_ITEM: ItemShape = {
      id: "si_monitors",
      priceId: "price_monitors",
      usageType: "metered",
    };

    const FLAT_FEE_ITEM: ItemShape = {
      id: "si_growth",
      priceId: "price_growth_month",
      usageType: "licensed",
    };

    type GetSubscriptionWithItemsFunction = (data: {
      id: string;
      status: Stripe.Subscription.Status;
      items: Array<ItemShape>;
      trialEnd?: number | null | undefined;
    }) => Stripe.Subscription;

    // A subscription whose items carry the price fields extendTrial reads.
    const getSubscriptionWithItems: GetSubscriptionWithItemsFunction = (data: {
      id: string;
      status: Stripe.Subscription.Status;
      items: Array<ItemShape>;
      trialEnd?: number | null | undefined;
    }): Stripe.Subscription => {
      return {
        ...getStripeSubscription({
          id: data.id,
          status: data.status,
          trialEnd: data.trialEnd,
        }),
        items: {
          data: data.items.map((item: ItemShape): Stripe.SubscriptionItem => {
            return {
              id: item.id,
              price: {
                id: item.priceId,
                recurring: { usage_type: item.usageType },
              },
              metadata: item.metadata || {},
              tax_rates: (item.taxRateIds || []).map(
                (taxRateId: string): { id: string } => {
                  return { id: taxRateId };
                },
              ),
            } as unknown as Stripe.SubscriptionItem;
          }),
        },
      } as Stripe.Subscription;
    };

    type MockProjectSubscriptionsFunction = (data: {
      mainStatus: Stripe.Subscription.Status;
      meteredStatus: Stripe.Subscription.Status;
      mainItems?: Array<ItemShape> | undefined;
      meteredItems?: Array<ItemShape> | undefined;
      meteredTrialEnd?: number | null | undefined;
    }) => void;

    // The pair a project has: a flat fee, and its usage on the metered one.
    const mockProjectSubscriptions: MockProjectSubscriptionsFunction = (data: {
      mainStatus: Stripe.Subscription.Status;
      meteredStatus: Stripe.Subscription.Status;
      mainItems?: Array<ItemShape> | undefined;
      meteredItems?: Array<ItemShape> | undefined;
      meteredTrialEnd?: number | null | undefined;
    }): void => {
      mockRetrieve({
        mainSubscription: getSubscriptionWithItems({
          id: SUBSCRIPTION_ID,
          status: data.mainStatus,
          items: data.mainItems || [FLAT_FEE_ITEM],
        }),
        meteredSubscription: getSubscriptionWithItems({
          id: METERED_SUBSCRIPTION_ID,
          status: data.meteredStatus,
          items: data.meteredItems || [LOGS_ITEM, MONITORS_ITEM],
          trialEnd: data.meteredTrialEnd,
        }),
      });
    };

    const extendBothSubscriptions: () => Promise<void> =
      async (): Promise<void> => {
        await billingService.extendTrial({
          subscriptionId: SUBSCRIPTION_ID,
          meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
          trialEndsAt: newTrialEndDate,
        });
      };

    const CLEARING_LOGS_AND_MONITORS: Array<Stripe.SubscriptionUpdateParams.Item> =
      [
        { id: "si_logs", deleted: true, clear_usage: true },
        { id: "si_monitors", deleted: true, clear_usage: true },
        { price: "price_logs" },
        { price: "price_monitors" },
      ];

    it("should clear the usage of an active metered subscription in an update of its own, before its trial moves", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
      });

      await extendBothSubscriptions();

      /*
       * Two updates, compared whole: the usage goes first, and the trial moves
       * only once there is none left for the closing invoice to bill.
       */
      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)).toEqual([
        {
          items: CLEARING_LOGS_AND_MONITORS,
          proration_behavior: "none",
        },
        {
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
          proration_behavior: "none",
        },
      ]);
    });

    it("should never send items and trial_end in the same update", async () => {
      /*
       * The regression itself. Together, Stripe billed the closing period from
       * the usage the items still carried: a card was charged for it, and a
       * customer with no card was refused the extension outright.
       */
      mockProjectSubscriptions({
        mainStatus: "past_due",
        meteredStatus: "past_due",
      });

      await extendBothSubscriptions();

      for (const update of updatesSent()) {
        const carriesItems: boolean = update.params.items !== undefined;
        const movesTrial: boolean = update.params.trial_end !== undefined;

        expect(carriesItems && movesTrial).toBe(false);
      }
    });

    it("should clear the usage before moving any trial", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
      });

      await extendBothSubscriptions();

      expect(
        updatesSent().map((update: SentUpdate): string => {
          return `${update.subscriptionId}:${
            update.params.items ? "clear usage" : "move trial"
          }`;
        }),
      ).toEqual([
        `${METERED_SUBSCRIPTION_ID}:clear usage`,
        `${METERED_SUBSCRIPTION_ID}:move trial`,
        `${SUBSCRIPTION_ID}:move trial`,
      ]);
    });

    it("should not move the trial in the update that clears the usage", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
      });

      await extendBothSubscriptions();

      const clearingUpdate: Stripe.SubscriptionUpdateParams = updatesSentFor(
        METERED_SUBSCRIPTION_ID,
      )[0]!;

      expect(clearingUpdate.trial_end).toBeUndefined();
      expect(clearingUpdate.billing_cycle_anchor).toBeUndefined();
      expect(clearingUpdate.proration_behavior).toBe("none");
    });

    it("should clear the usage of a project whose flat fee went past_due when the trial ended", async () => {
      // The project in the bug report: the flat fee failed, usage kept accruing.
      mockProjectSubscriptions({
        mainStatus: "past_due",
        meteredStatus: "active",
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)[0]!.items).toEqual(
        CLEARING_LOGS_AND_MONITORS,
      );
    });

    it("should clear the usage of a past_due metered subscription", async () => {
      // The first usage invoice after the trial went unpaid: no card on file.
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "past_due",
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)).toEqual([
        {
          items: CLEARING_LOGS_AND_MONITORS,
          proration_behavior: "none",
        },
        {
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
          proration_behavior: "none",
        },
      ]);
    });

    it("should clear the usage of an unpaid metered subscription", async () => {
      mockProjectSubscriptions({
        mainStatus: "unpaid",
        meteredStatus: "unpaid",
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)[0]!.items).toEqual(
        CLEARING_LOGS_AND_MONITORS,
      );
    });

    it("should leave the items of a subscription that is still trialing alone", async () => {
      // Usage in a trial is never invoiced, so there is nothing to clear.
      mockProjectSubscriptions({
        mainStatus: "trialing",
        meteredStatus: "trialing",
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)).toEqual([
        {
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
          proration_behavior: "none",
        },
      ]);
    });

    it("should read a trial_end still ahead as trialing, whatever the status says", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        meteredTrialEnd: OneUptimeDate.toUnixTimestamp(
          OneUptimeDate.getSomeDaysAfter(3),
        ),
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)).toHaveLength(1);
      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)[0]!.items).toBeUndefined();
    });

    it("should clear the usage of a subscription whose trial_end has passed", async () => {
      // A trial_end behind us is a trial that is over, not one still running.
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        meteredTrialEnd: OneUptimeDate.toUnixTimestamp(pastDate(14)),
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)[0]!.items).toEqual(
        CLEARING_LOGS_AND_MONITORS,
      );
    });

    it("should not touch the items of the flat-fee subscription", async () => {
      /*
       * The flat fee is billed in advance and has no usage. Its item is the
       * plan the customer is on, and deleting it would be a plan change.
       */
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(SUBSCRIPTION_ID)).toEqual([
        {
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
          proration_behavior: "none",
        },
      ]);
    });

    it("should clear usage on the flat-fee subscription too when it carries a metered item", async () => {
      // Whichever subscription the usage is on, it is cleared before any trial moves.
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        mainItems: [FLAT_FEE_ITEM, MONITORS_ITEM],
      });

      await extendBothSubscriptions();

      expect(
        updatesSent().map((update: SentUpdate): string => {
          return `${update.subscriptionId}:${
            update.params.items ? "clear usage" : "move trial"
          }`;
        }),
      ).toEqual([
        `${SUBSCRIPTION_ID}:clear usage`,
        `${METERED_SUBSCRIPTION_ID}:clear usage`,
        `${METERED_SUBSCRIPTION_ID}:move trial`,
        `${SUBSCRIPTION_ID}:move trial`,
      ]);
      expect(updatesSentFor(SUBSCRIPTION_ID)[0]!.items).toEqual([
        { id: "si_monitors", deleted: true, clear_usage: true },
        { price: "price_monitors" },
      ]);
    });

    it("should clear only the metered items when a subscription also carries a licensed one", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        meteredItems: [FLAT_FEE_ITEM, LOGS_ITEM],
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)[0]!.items).toEqual([
        { id: "si_logs", deleted: true, clear_usage: true },
        { price: "price_logs" },
      ]);
    });

    it("should send no clearing update for a subscription with no metered items", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        meteredItems: [FLAT_FEE_ITEM],
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)).toEqual([
        {
          trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
          proration_behavior: "none",
        },
      ]);
    });

    it("should send no clearing update for a subscription with no items at all", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        meteredItems: [],
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)).toHaveLength(1);
      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)[0]!.items).toBeUndefined();
    });

    it("should put each price back with the metadata and tax rates its item had", async () => {
      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        meteredItems: [
          {
            ...LOGS_ITEM,
            metadata: { costCentre: "observability" },
            taxRateIds: ["txr_vat"],
          },
          MONITORS_ITEM,
        ],
      });

      await extendBothSubscriptions();

      expect(updatesSentFor(METERED_SUBSCRIPTION_ID)[0]!.items).toEqual([
        { id: "si_logs", deleted: true, clear_usage: true },
        { id: "si_monitors", deleted: true, clear_usage: true },
        {
          price: "price_logs",
          metadata: { costCentre: "observability" },
          tax_rates: ["txr_vat"],
        },
        { price: "price_monitors" },
      ]);
    });

    it("should put every metered price back, so the subscription keeps each one it had", async () => {
      const telemetryItems: Array<ItemShape> = [
        "monitors",
        "logs",
        "metrics",
        "traces",
        "replay",
        "security",
      ].map((name: string): ItemShape => {
        return {
          id: `si_${name}`,
          priceId: `price_${name}`,
          usageType: "metered",
        };
      });

      mockProjectSubscriptions({
        mainStatus: "active",
        meteredStatus: "active",
        meteredItems: [
          ...telemetryItems,
          {
            id: "si_profiles",
            priceId: "price_profiles",
            usageType: "licensed",
          },
        ],
      });

      await extendBothSubscriptions();

      const items: Array<Stripe.SubscriptionUpdateParams.Item> = updatesSentFor(
        METERED_SUBSCRIPTION_ID,
      )[0]!.items!;

      const deletedIds: Array<string | undefined> = items
        .filter((item: Stripe.SubscriptionUpdateParams.Item): boolean => {
          return item.deleted === true;
        })
        .map(
          (item: Stripe.SubscriptionUpdateParams.Item): string | undefined => {
            return item.id;
          },
        );

      const priceIdsPutBack: Array<string | undefined> = items
        .filter((item: Stripe.SubscriptionUpdateParams.Item): boolean => {
          return !item.deleted;
        })
        .map(
          (item: Stripe.SubscriptionUpdateParams.Item): string | undefined => {
            return item.price;
          },
        );

      expect(deletedIds).toEqual(
        telemetryItems.map((item: ItemShape): string => {
          return item.id;
        }),
      );
      expect(priceIdsPutBack).toEqual(
        telemetryItems.map((item: ItemShape): string => {
          return item.priceId;
        }),
      );
      // The licensed item is billed in advance: it has no usage to clear.
      expect(deletedIds).not.toContain("si_profiles");
    });

    it("should clear no usage when the extension is refused before anything is updated", async () => {
      // The flat fee is cancelled: nothing at all may change, usage included.
      mockRetrieve({
        main: "canceled",
        meteredSubscription: getSubscriptionWithItems({
          id: METERED_SUBSCRIPTION_ID,
          status: "active",
          items: [LOGS_ITEM],
        }),
      });

      await expect(extendBothSubscriptions()).rejects.toThrow(
        Errors.BillingService.CANNOT_EXTEND_TRIAL_ON_CANCELLED_SUBSCRIPTION,
      );

      expect(mockStripe.subscriptions.update).not.toHaveBeenCalled();
    });

    describe("when the payment provider refuses part of the extension", () => {
      type FailUpdateFunction = (data: {
        subscriptionId: string;
        kind: "clear usage" | "move trial";
        error: Error;
      }) => void;

      // Refuses one kind of update to one subscription, and accepts the rest.
      const failUpdate: FailUpdateFunction = (data: {
        subscriptionId: string;
        kind: "clear usage" | "move trial";
        error: Error;
      }): void => {
        mockStripe.subscriptions.update =
          getJestMockFunction().mockImplementation(
            (id: unknown, params: unknown): unknown => {
              const update: Stripe.SubscriptionUpdateParams =
                params as Stripe.SubscriptionUpdateParams;
              const kind: string = update.items ? "clear usage" : "move trial";

              if (id === data.subscriptionId && kind === data.kind) {
                return Promise.reject(data.error);
              }

              return Promise.resolve({});
            },
          );
      };

      it("should move no trial when clearing the usage is refused", async () => {
        mockProjectSubscriptions({
          mainStatus: "active",
          meteredStatus: "active",
        });
        failUpdate({
          subscriptionId: METERED_SUBSCRIPTION_ID,
          kind: "clear usage",
          error: stripeError({
            message: "Something went wrong.",
            statusCode: 400,
          }),
        });

        await expect(extendBothSubscriptions()).rejects.toThrow(
          "Something went wrong.",
        );

        // The clearing was the only update sent.
        expect(updatesSent()).toHaveLength(1);
        expect(updatesSent()[0]!.params.trial_end).toBeUndefined();
      });

      it("should leave the flat fee's trial alone when the metered trial move is refused", async () => {
        mockProjectSubscriptions({
          mainStatus: "active",
          meteredStatus: "active",
        });
        failUpdate({
          subscriptionId: METERED_SUBSCRIPTION_ID,
          kind: "move trial",
          error: stripeError({
            message: NO_PAYMENT_METHOD_MESSAGE,
            code: "resource_missing",
            statusCode: 400,
          }),
        });

        await expect(extendBothSubscriptions()).rejects.toThrow(
          NO_PAYMENT_METHOD_MESSAGE,
        );

        expect(updatesSentFor(SUBSCRIPTION_ID)).toEqual([]);
      });

      it("should report a refused flat-fee move after the metered trial moved", async () => {
        mockProjectSubscriptions({
          mainStatus: "active",
          meteredStatus: "active",
        });
        failUpdate({
          subscriptionId: SUBSCRIPTION_ID,
          kind: "move trial",
          error: stripeError({
            message: "Stripe is unavailable",
            type: "StripeAPIError",
            statusCode: 503,
          }),
        });

        expect((await errorFrom(extendBothSubscriptions)).code).toBe(
          ExceptionCode.ServiceUnavailableException,
        );

        expect(updatesSentFor(METERED_SUBSCRIPTION_ID)).toHaveLength(2);
        expect(updatesSentFor(SUBSCRIPTION_ID)).toHaveLength(1);
      });

      it("should finish an extension that stopped part-way when it is sent again", async () => {
        // First attempt: the metered trial moved, then the flat fee's was refused.
        mockProjectSubscriptions({
          mainStatus: "active",
          meteredStatus: "active",
        });
        failUpdate({
          subscriptionId: SUBSCRIPTION_ID,
          kind: "move trial",
          error: stripeError({
            message: "Stripe is unavailable",
            type: "StripeAPIError",
            statusCode: 503,
          }),
        });

        expect((await errorFrom(extendBothSubscriptions)).code).toBe(
          ExceptionCode.ServiceUnavailableException,
        );

        // Second attempt: the metered subscription now reads as trialing.
        mockProjectSubscriptions({
          mainStatus: "active",
          meteredStatus: "trialing",
          meteredTrialEnd: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
        });
        mockStripe.subscriptions.update =
          getJestMockFunction().mockResolvedValue({});

        await extendBothSubscriptions();

        // Nothing left to clear; both trials are (re)sent to the same date.
        expect(updatesSent()).toEqual([
          {
            subscriptionId: METERED_SUBSCRIPTION_ID,
            params: {
              trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
              proration_behavior: "none",
            },
          },
          {
            subscriptionId: SUBSCRIPTION_ID,
            params: {
              trial_end: OneUptimeDate.toUnixTimestamp(newTrialEndDate),
              proration_behavior: "none",
            },
          },
        ]);
      });

      it("should clear again on a retry after the clearing landed but the trial move did not", async () => {
        /*
         * The cleared subscription is still active, so a retry clears it once
         * more. That costs nothing - the items it deletes are the empty ones
         * the first attempt put back - and keeps the step order the same.
         */
        mockProjectSubscriptions({
          mainStatus: "active",
          meteredStatus: "active",
        });
        failUpdate({
          subscriptionId: METERED_SUBSCRIPTION_ID,
          kind: "move trial",
          error: stripeError({
            message: "Stripe is unavailable",
            type: "StripeAPIError",
            statusCode: 503,
          }),
        });

        expect((await errorFrom(extendBothSubscriptions)).code).toBe(
          ExceptionCode.ServiceUnavailableException,
        );

        // The trial did not move, so the subscription still reads as active.
        mockStripe.subscriptions.update =
          getJestMockFunction().mockResolvedValue({});

        await extendBothSubscriptions();

        expect(
          updatesSent().map((update: SentUpdate): string => {
            return `${update.subscriptionId}:${
              update.params.items ? "clear usage" : "move trial"
            }`;
          }),
        ).toEqual([
          `${METERED_SUBSCRIPTION_ID}:clear usage`,
          `${METERED_SUBSCRIPTION_ID}:move trial`,
          `${SUBSCRIPTION_ID}:move trial`,
        ]);
      });
    });
  });

  /*
   * A raw StripeError is not an OneUptime Exception, so it used to reach the
   * express handler's fallback and come back as an opaque 500 - the admin saw
   * "The server ran into a problem it could not explain" and nothing else,
   * while Stripe had a perfectly clear reason.
   */
  describe("what the admin is told when the payment provider refuses", () => {
    const extend: () => Promise<void> = async (): Promise<void> => {
      await billingService.extendTrial({
        subscriptionId: SUBSCRIPTION_ID,
        meteredSubscriptionId: METERED_SUBSCRIPTION_ID,
        trialEndsAt: newTrialEndDate,
      });
    };

    it("should pass the provider's own reason on as bad data, a 400", async () => {
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        stripeError({
          message: NO_PAYMENT_METHOD_MESSAGE,
          code: "resource_missing",
          statusCode: 400,
        }),
      );

      const error: CaughtError = await errorFrom(extend);

      expect(error.code).toBe(ExceptionCode.BadDataException);
      expect(error.message).toBe(NO_PAYMENT_METHOD_MESSAGE);
    });

    it("should say the provider could not be reached when it rate limits", async () => {
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        stripeError({
          message: "Too many requests",
          type: "StripeRateLimitError",
          code: "rate_limit",
          statusCode: 429,
        }),
      );

      const error: CaughtError = await errorFrom(extend);

      expect(error.code).toBe(ExceptionCode.ServiceUnavailableException);
      expect(error.message).toBe(
        "Could not reach the payment provider to extend the trial (rate_limit). Please try again.",
      );
    });

    it("should say the provider could not be reached when it answers with a 5xx", async () => {
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        stripeError({
          message: "An unknown error occurred",
          type: "StripeAPIError",
          statusCode: 500,
        }),
      );

      const error: CaughtError = await errorFrom(extend);

      expect(error.code).toBe(ExceptionCode.ServiceUnavailableException);
      expect(error.message).toBe(
        "Could not reach the payment provider to extend the trial. Please try again.",
      );
    });

    it("should say the provider could not be reached when the connection drops", async () => {
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        stripeError({
          message: "socket hang up",
          type: "StripeConnectionError",
        }),
      );

      expect((await errorFrom(extend)).code).toBe(
        ExceptionCode.ServiceUnavailableException,
      );
    });

    it("should name the clearing step when clearing the usage is what failed", async () => {
      mockRetrieve({
        main: "active",
        meteredSubscription: {
          ...getStripeSubscription({
            id: METERED_SUBSCRIPTION_ID,
            status: "active",
          }),
          items: {
            data: [
              {
                id: "si_logs",
                price: {
                  id: "price_logs",
                  recurring: { usage_type: "metered" },
                },
                metadata: {},
                tax_rates: [],
              },
            ],
          },
        } as unknown as Stripe.Subscription,
      });
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        stripeError({
          message: "Too many requests",
          type: "StripeRateLimitError",
          code: "rate_limit",
          statusCode: 429,
        }),
      );

      await expect(extend()).rejects.toThrow(
        "Could not reach the payment provider to clear the usage accrued before extending the trial (rate_limit). Please try again.",
      );
      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
    });

    it("should leave an error that is not the provider's exactly as it is", async () => {
      // A bug of ours dressed up as a payment error would send the reader to Stripe's status page.
      const ourBug: TypeError = new TypeError(
        "Cannot read properties of undefined",
      );
      mockStripe.subscriptions.update =
        getJestMockFunction().mockRejectedValue(ourBug);

      await expect(extend()).rejects.toBe(ourBug);
    });

    it("should not retry a refused write", async () => {
      // A write that is repeated can apply twice: the admin retries instead.
      mockStripe.subscriptions.update = getJestMockFunction().mockRejectedValue(
        stripeError({
          message: "Too many requests",
          type: "StripeRateLimitError",
          code: "rate_limit",
          statusCode: 429,
        }),
      );

      expect((await errorFrom(extend)).code).toBe(
        ExceptionCode.ServiceUnavailableException,
      );
      expect(mockStripe.subscriptions.update).toHaveBeenCalledTimes(1);
    });
  });
});
