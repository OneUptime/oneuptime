import getJestMockFunction from "Common/Tests/MockType";
import StripeBillingProvider from "../../../Server/Billing/StripeBillingProvider";
import {
  getStripeSubscription,
  mockIsBillingEnabled,
} from "./Helpers/StripeBillingProviderHelper";
import { Stripe, mockStripe } from "./Helpers/Stripe.mock";
import { describe, expect, beforeEach, jest } from "@jest/globals";
import OneUptimeDate from "Common/Types/Date";
import ExceptionCode from "Common/Types/Exception/ExceptionCode";

/*
 * extendTrial against a stand-in for how Stripe bills the billing period that
 * moving a trial closes - the behaviour behind a trial extension that the
 * Admin Dashboard could not complete for a customer with no card, and that
 * charged a customer with one for the usage it set out to waive.
 *
 * Measured in Stripe's test mode on API version 2022-08-01 (the version
 * StripeBillingProvider pins), with OneUptime's own test prices, on a
 * subscription past its trial with usage recorded:
 *
 *   trial_end + clear_usage items, one update, no card     400 resource_missing
 *   the same, with a card on file                          200, card charged
 *                                                          for the usage
 *   trial_end alone, no card                               400 resource_missing
 *   the same with payment_behavior=allow_incomplete        400 resource_missing
 *   trial_end + clear_usage items, no usage recorded       200, invoice 0
 *   clear_usage items alone                                200, no invoice
 *   clear_usage items, THEN trial_end (two updates),       200 + 200,
 *   card or no card, active or past_due                    invoice 0
 *
 * resource_missing is "This customer has no attached payment source or
 * default payment method". So Stripe bills the period a trial move closes
 * from the usage recorded BEFORE the request - item deletions in the same
 * request notwithstanding - and takes payment for it on the spot. The stand-in
 * below does exactly that, and nothing more.
 */
describe("StripeBillingProvider.extendTrial and the invoice that closes the billing period", () => {
  let billingService: StripeBillingProvider;

  const PLAN_SUBSCRIPTION_ID: string = "sub_plan";
  const USAGE_SUBSCRIPTION_ID: string = "sub_usage";

  const NO_PAYMENT_METHOD_MESSAGE: string =
    "This customer has no attached payment source or default payment method. Please consider adding a default payment method.";

  type StandInItem = {
    id: string;
    priceId: string;
    usageType: "metered" | "licensed";
    // What the item's recorded usage bills for the current period, in cents.
    usageInCents: number;
  };

  type StandInSubscription = {
    id: string;
    status: Stripe.Subscription.Status;
    trialEnd: number | null;
    items: Array<StandInItem>;
  };

  type Charge = {
    subscriptionId: string;
    amountInCents: number;
  };

  type StandIn = {
    subscriptions: Map<string, StandInSubscription>;
    // Closing invoices Stripe took payment for from the card on file.
    charges: Array<Charge>;
    // Each update Stripe was sent, accepted or not, in order.
    requests: Array<{
      subscriptionId: string;
      params: Stripe.SubscriptionUpdateParams;
      accepted: boolean;
    }>;
  };

  type PastDateFunction = (daysAgo: number) => Date;

  // getSomeDaysAfter goes through PositiveNumber, so it cannot count backwards.
  const pastDate: PastDateFunction = (daysAgo: number): Date => {
    return OneUptimeDate.addRemoveDays(
      OneUptimeDate.getCurrentDate(),
      -daysAgo,
    );
  };

  // A trial that ended weeks before anyone asked for more time.
  const LAPSED_TRIAL_END: number = OneUptimeDate.toUnixTimestamp(pastDate(44));

  type ProjectSubscriptionsFunction = (data: {
    planStatus?: Stripe.Subscription.Status | undefined;
    usageStatus?: Stripe.Subscription.Status | undefined;
    trialEnd?: number | null | undefined;
  }) => Array<StandInSubscription>;

  /*
   * A project's pair, shaped like OneUptime's: the plan, billed in advance,
   * and a usage subscription carrying each metered plan, with usage recorded
   * this period on two of them, plus Profiles, which is licensed.
   */
  const projectSubscriptions: ProjectSubscriptionsFunction = (data: {
    planStatus?: Stripe.Subscription.Status | undefined;
    usageStatus?: Stripe.Subscription.Status | undefined;
    trialEnd?: number | null | undefined;
  }): Array<StandInSubscription> => {
    const trialEnd: number | null =
      data.trialEnd === undefined ? LAPSED_TRIAL_END : data.trialEnd;

    return [
      {
        id: PLAN_SUBSCRIPTION_ID,
        status: data.planStatus || "active",
        trialEnd: trialEnd,
        items: [
          {
            id: "si_enterprise",
            priceId: "price_enterprise_year",
            usageType: "licensed",
            usageInCents: 0,
          },
        ],
      },
      {
        id: USAGE_SUBSCRIPTION_ID,
        status: data.usageStatus || "active",
        trialEnd: trialEnd,
        items: [
          {
            id: "si_monitors",
            priceId: "price_active_monitors",
            usageType: "metered",
            usageInCents: 100,
          },
          {
            id: "si_logs",
            priceId: "price_logs_ingest",
            usageType: "metered",
            usageInCents: 250,
          },
          {
            id: "si_traces",
            priceId: "price_traces_ingest",
            usageType: "metered",
            usageInCents: 0,
          },
          {
            id: "si_profiles",
            priceId: "price_profiles_ingest",
            usageType: "licensed",
            usageInCents: 0,
          },
        ],
      },
    ];
  };

  type StripeErrorFunction = (data: {
    message: string;
    code: string;
    statusCode: number;
  }) => Error;

  const stripeError: StripeErrorFunction = (data: {
    message: string;
    code: string;
    statusCode: number;
  }): Error => {
    return Object.assign(new Error(data.message), {
      type: "StripeInvalidRequestError",
      code: data.code,
      statusCode: data.statusCode,
    });
  };

  type ToStripeSubscriptionFunction = (
    subscription: StandInSubscription,
  ) => Stripe.Subscription;

  // A fresh copy every time, so nothing the service holds can change the stand-in.
  const toStripeSubscription: ToStripeSubscriptionFunction = (
    subscription: StandInSubscription,
  ): Stripe.Subscription => {
    return {
      ...getStripeSubscription({
        id: subscription.id,
        status: subscription.status,
        trialEnd: subscription.trialEnd,
      }),
      items: {
        data: subscription.items.map(
          (item: StandInItem): Stripe.SubscriptionItem => {
            return {
              id: item.id,
              price: {
                id: item.priceId,
                recurring: { usage_type: item.usageType },
              },
              metadata: {},
              tax_rates: [],
            } as unknown as Stripe.SubscriptionItem;
          },
        ),
      },
    } as unknown as Stripe.Subscription;
  };

  type InstallStandInFunction = (data: {
    customerHasCard: boolean;
    subscriptions: Array<StandInSubscription>;
    // Runs after each accepted update - how usage arrives mid-extension.
    afterAcceptedUpdate?:
      | ((data: {
          standIn: StandIn;
          subscriptionId: string;
          params: Stripe.SubscriptionUpdateParams;
        }) => void)
      | undefined;
  }) => StandIn;

  const installStandIn: InstallStandInFunction = (data: {
    customerHasCard: boolean;
    subscriptions: Array<StandInSubscription>;
    afterAcceptedUpdate?:
      | ((data: {
          standIn: StandIn;
          subscriptionId: string;
          params: Stripe.SubscriptionUpdateParams;
        }) => void)
      | undefined;
  }): StandIn => {
    const standIn: StandIn = {
      subscriptions: new Map(
        data.subscriptions.map(
          (
            subscription: StandInSubscription,
          ): [string, StandInSubscription] => {
            return [subscription.id, subscription];
          },
        ),
      ),
      charges: [],
      requests: [],
    };

    const usageTypeByPriceId: Map<string, "metered" | "licensed"> = new Map();

    for (const subscription of data.subscriptions) {
      for (const item of subscription.items) {
        usageTypeByPriceId.set(item.priceId, item.usageType);
      }
    }

    let createdItemCount: number = 0;

    mockStripe.subscriptions.retrieve =
      getJestMockFunction().mockImplementation((id: unknown): unknown => {
        const subscription: StandInSubscription | undefined =
          standIn.subscriptions.get(String(id));

        if (!subscription) {
          return Promise.reject(
            stripeError({
              message: `No such subscription: '${String(id)}'`,
              code: "resource_missing",
              statusCode: 404,
            }),
          );
        }

        return Promise.resolve(toStripeSubscription(subscription));
      });

    mockStripe.subscriptions.update = getJestMockFunction().mockImplementation(
      (id: unknown, rawParams: unknown): unknown => {
        const subscriptionId: string = String(id);
        const params: Stripe.SubscriptionUpdateParams =
          rawParams as Stripe.SubscriptionUpdateParams;
        const subscription: StandInSubscription | undefined =
          standIn.subscriptions.get(subscriptionId);

        if (!subscription) {
          return Promise.reject(
            stripeError({
              message: `No such subscription: '${subscriptionId}'`,
              code: "resource_missing",
              statusCode: 404,
            }),
          );
        }

        const refuse: (error: Error) => Promise<never> = (
          error: Error,
        ): Promise<never> => {
          standIn.requests.push({
            subscriptionId: subscriptionId,
            params: params,
            accepted: false,
          });

          return Promise.reject(error);
        };

        // Every check runs before anything changes: Stripe refuses a request whole.
        if (params.items) {
          for (const item of params.items) {
            if (!item.deleted) {
              continue;
            }

            const existing: StandInItem | undefined = subscription.items.find(
              (candidate: StandInItem): boolean => {
                return candidate.id === item.id;
              },
            );

            if (!existing) {
              return refuse(
                stripeError({
                  message: `No such subscription item: '${String(item.id)}'`,
                  code: "resource_missing",
                  statusCode: 400,
                }),
              );
            }

            if (existing.usageType === "metered" && !item.clear_usage) {
              return refuse(
                stripeError({
                  message:
                    "You must pass clear_usage when deleting a usage records subscription item.",
                  code: "parameter_missing",
                  statusCode: 400,
                }),
              );
            }
          }
        }

        const nowInSeconds: number = OneUptimeDate.toUnixTimestamp(
          OneUptimeDate.getCurrentDate(),
        );

        const isTrialing: boolean =
          subscription.status === "trialing" ||
          (subscription.trialEnd !== null &&
            subscription.trialEnd > nowInSeconds);

        const closesBillingPeriod: boolean =
          params.trial_end !== undefined && !isTrialing;

        /*
         * The rule this file exists for: the period a trial move closes is
         * billed from the usage recorded BEFORE this request, whatever its
         * items do, and paid on the spot.
         */
        const closingInvoiceInCents: number = closesBillingPeriod
          ? subscription.items
              .filter((item: StandInItem): boolean => {
                return item.usageType === "metered";
              })
              .reduce((total: number, item: StandInItem): number => {
                return total + item.usageInCents;
              }, 0)
          : 0;

        if (closingInvoiceInCents > 0 && !data.customerHasCard) {
          return refuse(
            stripeError({
              message: NO_PAYMENT_METHOD_MESSAGE,
              code: "resource_missing",
              statusCode: 400,
            }),
          );
        }

        if (closingInvoiceInCents > 0) {
          standIn.charges.push({
            subscriptionId: subscriptionId,
            amountInCents: closingInvoiceInCents,
          });
        }

        if (closesBillingPeriod) {
          // The closed period took its usage with it.
          for (const item of subscription.items) {
            item.usageInCents = 0;
          }
        }

        for (const item of params.items || []) {
          if (item.deleted) {
            subscription.items = subscription.items.filter(
              (candidate: StandInItem): boolean => {
                return candidate.id !== item.id;
              },
            );
            continue;
          }

          if (item.price) {
            createdItemCount++;
            subscription.items.push({
              id: `si_put_back_${createdItemCount}`,
              priceId: item.price,
              usageType: usageTypeByPriceId.get(item.price) || "licensed",
              usageInCents: 0,
            });
          }
        }

        if (params.trial_end !== undefined) {
          subscription.status = "trialing";
          subscription.trialEnd = params.trial_end as number;
        }

        standIn.requests.push({
          subscriptionId: subscriptionId,
          params: params,
          accepted: true,
        });

        data.afterAcceptedUpdate?.({
          standIn: standIn,
          subscriptionId: subscriptionId,
          params: params,
        });

        return Promise.resolve(toStripeSubscription(subscription));
      },
    );

    return standIn;
  };

  type RecordUsageFunction = (data: {
    standIn: StandIn;
    subscriptionId: string;
    priceId: string;
    amountInCents: number;
  }) => void;

  // The daily usage report adding to an item, the way Stripe would see it.
  const recordUsage: RecordUsageFunction = (data: {
    standIn: StandIn;
    subscriptionId: string;
    priceId: string;
    amountInCents: number;
  }): void => {
    const item: StandInItem | undefined = data.standIn.subscriptions
      .get(data.subscriptionId)
      ?.items.find((candidate: StandInItem): boolean => {
        return candidate.priceId === data.priceId;
      });

    if (!item) {
      throw new Error(`No item for ${data.priceId}`);
    }

    item.usageInCents += data.amountInCents;
  };

  const newTrialEndDate: Date = OneUptimeDate.getSomeDaysAfter(30);
  const newTrialEnd: number = OneUptimeDate.toUnixTimestamp(newTrialEndDate);

  type ExtendFunction = (trialEndsAt?: Date | undefined) => Promise<void>;

  const extend: ExtendFunction = async (
    trialEndsAt?: Date | undefined,
  ): Promise<void> => {
    await billingService.extendTrial({
      subscriptionId: PLAN_SUBSCRIPTION_ID,
      meteredSubscriptionId: USAGE_SUBSCRIPTION_ID,
      trialEndsAt: trialEndsAt || newTrialEndDate,
    });
  };

  type SubscriptionOfFunction = (
    standIn: StandIn,
    subscriptionId: string,
  ) => StandInSubscription;

  const subscriptionOf: SubscriptionOfFunction = (
    standIn: StandIn,
    subscriptionId: string,
  ): StandInSubscription => {
    return standIn.subscriptions.get(subscriptionId)!;
  };

  type PriceIdsOfFunction = (
    subscription: StandInSubscription,
  ) => Array<string>;

  const priceIdsOf: PriceIdsOfFunction = (
    subscription: StandInSubscription,
  ): Array<string> => {
    return subscription.items
      .map((item: StandInItem): string => {
        return item.priceId;
      })
      .sort();
  };

  beforeEach(
    async () => {
      jest.clearAllMocks();
      billingService = await mockIsBillingEnabled(true);
    },
    10 * 1000, // 10 second timeout because setting up the DB is slow
  );

  /*
   * The stand-in on its own, sent the single update extendTrial used to send.
   * If these stop holding, the tests below stop proving anything.
   */
  describe("the stand-in, for the update the fix replaced", () => {
    const COMBINED_UPDATE: Stripe.SubscriptionUpdateParams = {
      trial_end: newTrialEnd,
      proration_behavior: "none",
      items: [
        { id: "si_monitors", deleted: true, clear_usage: true },
        { id: "si_logs", deleted: true, clear_usage: true },
        { id: "si_traces", deleted: true, clear_usage: true },
        { price: "price_active_monitors" },
        { price: "price_logs_ingest" },
        { price: "price_traces_ingest" },
      ],
    };

    it("should refuse it for a customer with no card, changing nothing", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await expect(
        mockStripe.subscriptions.update(USAGE_SUBSCRIPTION_ID, COMBINED_UPDATE),
      ).rejects.toThrow(NO_PAYMENT_METHOD_MESSAGE);

      expect(subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).status).toBe(
        "active",
      );
      expect(
        subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).items.map(
          (item: StandInItem): string => {
            return item.id;
          },
        ),
      ).toEqual(["si_monitors", "si_logs", "si_traces", "si_profiles"]);
    });

    it("should charge a card for the usage it was meant to waive", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: true,
        subscriptions: projectSubscriptions({}),
      });

      await mockStripe.subscriptions.update(
        USAGE_SUBSCRIPTION_ID,
        COMBINED_UPDATE,
      );

      expect(standIn.charges).toEqual([
        { subscriptionId: USAGE_SUBSCRIPTION_ID, amountInCents: 350 },
      ]);
    });

    it("should bill nothing when the usage is cleared in an update of its own first", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await mockStripe.subscriptions.update(USAGE_SUBSCRIPTION_ID, {
        items: COMBINED_UPDATE.items!,
        proration_behavior: "none",
      });
      await mockStripe.subscriptions.update(USAGE_SUBSCRIPTION_ID, {
        trial_end: newTrialEnd,
        proration_behavior: "none",
      });

      expect(standIn.charges).toEqual([]);
      expect(subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).status).toBe(
        "trialing",
      );
    });
  });

  // The case in the report: trial over, no card, usage still recorded.
  describe("extending a lapsed trial for a customer with no card on file", () => {
    it("should extend it", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      for (const subscriptionId of [
        PLAN_SUBSCRIPTION_ID,
        USAGE_SUBSCRIPTION_ID,
      ]) {
        expect(subscriptionOf(standIn, subscriptionId).status).toBe("trialing");
        expect(subscriptionOf(standIn, subscriptionId).trialEnd).toBe(
          newTrialEnd,
        );
      }
    });

    it("should have every update accepted", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      expect(
        standIn.requests.every((request: { accepted: boolean }): boolean => {
          return request.accepted;
        }),
      ).toBe(true);
    });

    it("should charge nothing", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      expect(standIn.charges).toEqual([]);
    });

    it("should extend a usage subscription that went past_due when its trial ended", async () => {
      // The first usage invoice after the trial went unpaid.
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({ usageStatus: "past_due" }),
      });

      await extend();

      expect(subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).status).toBe(
        "trialing",
      );
      expect(standIn.charges).toEqual([]);
    });

    it("should extend a project whose plan went past_due as well", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({
          planStatus: "past_due",
          usageStatus: "past_due",
        }),
      });

      await extend();

      expect(subscriptionOf(standIn, PLAN_SUBSCRIPTION_ID).status).toBe(
        "trialing",
      );
      expect(subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).status).toBe(
        "trialing",
      );
    });

    it("should keep every price on the usage subscription, with no usage on it", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      const usageSubscription: StandInSubscription = subscriptionOf(
        standIn,
        USAGE_SUBSCRIPTION_ID,
      );

      expect(priceIdsOf(usageSubscription)).toEqual([
        "price_active_monitors",
        "price_logs_ingest",
        "price_profiles_ingest",
        "price_traces_ingest",
      ]);
      expect(
        usageSubscription.items.every((item: StandInItem): boolean => {
          return item.usageInCents === 0;
        }),
      ).toBe(true);
    });

    it("should leave the licensed Profiles item and the plan item where they are", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      expect(
        subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).items.some(
          (item: StandInItem): boolean => {
            return item.id === "si_profiles";
          },
        ),
      ).toBe(true);
      expect(
        subscriptionOf(standIn, PLAN_SUBSCRIPTION_ID).items.map(
          (item: StandInItem): string => {
            return item.id;
          },
        ),
      ).toEqual(["si_enterprise"]);
    });
  });

  describe("extending a lapsed trial for a customer with a card on file", () => {
    it("should not charge the card for the usage", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: true,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      expect(standIn.charges).toEqual([]);
    });

    it("should extend both trials", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: true,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      expect(subscriptionOf(standIn, PLAN_SUBSCRIPTION_ID).trialEnd).toBe(
        newTrialEnd,
      );
      expect(subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).trialEnd).toBe(
        newTrialEnd,
      );
    });
  });

  describe("extending a trial that is still running", () => {
    it("should move both trials without clearing anything", async () => {
      // Usage in a trial is never billed, so there is nothing to take off.
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({
          planStatus: "trialing",
          usageStatus: "trialing",
          trialEnd: OneUptimeDate.toUnixTimestamp(
            OneUptimeDate.getSomeDaysAfter(5),
          ),
        }),
      });

      await extend();

      expect(
        standIn.requests.some(
          (request: { params: Stripe.SubscriptionUpdateParams }): boolean => {
            return request.params.items !== undefined;
          },
        ),
      ).toBe(false);
      expect(standIn.charges).toEqual([]);
      expect(subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).trialEnd).toBe(
        newTrialEnd,
      );
      // The usage recorded during the trial stays, to be billed only if it ever ends.
      expect(
        subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).items.find(
          (item: StandInItem): boolean => {
            return item.id === "si_monitors";
          },
        )?.usageInCents,
      ).toBe(100);
    });
  });

  describe("usage reported between the clearing and the trial move", () => {
    type InstallRacingStandInFunction = () => StandIn;

    // The daily usage report lands right after the usage was cleared.
    const installRacingStandIn: InstallRacingStandInFunction = (): StandIn => {
      let hasRaced: boolean = false;

      return installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
        afterAcceptedUpdate: (data: {
          standIn: StandIn;
          subscriptionId: string;
          params: Stripe.SubscriptionUpdateParams;
        }): void => {
          if (
            hasRaced ||
            data.subscriptionId !== USAGE_SUBSCRIPTION_ID ||
            !data.params.items
          ) {
            return;
          }

          hasRaced = true;

          recordUsage({
            standIn: data.standIn,
            subscriptionId: USAGE_SUBSCRIPTION_ID,
            priceId: "price_active_monitors",
            amountInCents: 100,
          });
        },
      });
    };

    it("should tell the admin the provider's reason, as bad data rather than a 500", async () => {
      installRacingStandIn();

      let error: { message: string; code?: ExceptionCode | undefined } = {
        message: "",
      };

      try {
        await extend();
      } catch (err) {
        error = err as { message: string; code?: ExceptionCode | undefined };
      }

      /*
       * By code, not class: mockIsBillingEnabled loads the provider in a
       * module registry of its own, so its exception classes are not the ones
       * this file would import.
       */
      expect(error.code).toBe(ExceptionCode.BadDataException);
      expect(error.message).toBe(NO_PAYMENT_METHOD_MESSAGE);
    });

    it("should leave the plan's trial where it was", async () => {
      // The usage subscription's trial moves first, so its refusal stops everything.
      const standIn: StandIn = installRacingStandIn();

      await expect(extend()).rejects.toThrow(NO_PAYMENT_METHOD_MESSAGE);

      expect(subscriptionOf(standIn, PLAN_SUBSCRIPTION_ID).status).toBe(
        "active",
      );
      expect(subscriptionOf(standIn, PLAN_SUBSCRIPTION_ID).trialEnd).toBe(
        LAPSED_TRIAL_END,
      );
    });

    it("should be finished by extending again", async () => {
      const standIn: StandIn = installRacingStandIn();

      await expect(extend()).rejects.toThrow(NO_PAYMENT_METHOD_MESSAGE);

      await extend();

      expect(subscriptionOf(standIn, PLAN_SUBSCRIPTION_ID).trialEnd).toBe(
        newTrialEnd,
      );
      expect(subscriptionOf(standIn, USAGE_SUBSCRIPTION_ID).trialEnd).toBe(
        newTrialEnd,
      );
      expect(standIn.charges).toEqual([]);
    });
  });

  describe("extending a trial that was already extended", () => {
    it("should move both trials again and charge nothing", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      const laterTrialEndDate: Date = OneUptimeDate.getSomeDaysAfter(700);

      await extend(laterTrialEndDate);

      for (const subscriptionId of [
        PLAN_SUBSCRIPTION_ID,
        USAGE_SUBSCRIPTION_ID,
      ]) {
        expect(subscriptionOf(standIn, subscriptionId).trialEnd).toBe(
          OneUptimeDate.toUnixTimestamp(laterTrialEndDate),
        );
      }
      expect(standIn.charges).toEqual([]);
    });

    it("should clear nothing the second time", async () => {
      const standIn: StandIn = installStandIn({
        customerHasCard: false,
        subscriptions: projectSubscriptions({}),
      });

      await extend();

      const requestsBeforeSecondExtension: number = standIn.requests.length;

      await extend(OneUptimeDate.getSomeDaysAfter(60));

      expect(
        standIn.requests
          .slice(requestsBeforeSecondExtension)
          .some(
            (request: { params: Stripe.SubscriptionUpdateParams }): boolean => {
              return request.params.items !== undefined;
            },
          ),
      ).toBe(false);
    });
  });
});
