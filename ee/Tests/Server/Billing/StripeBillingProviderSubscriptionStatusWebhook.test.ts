// First, so the Stripe client the provider builds is the mocked one.
import { mockStripe, resetStripeMock } from "./Helpers/Stripe.mock";
import StripeBillingProvider from "../../../Server/Billing/StripeBillingProvider";
import type BillingMarketingEvents from "../../../Server/Billing/BillingMarketingEvents";
import type SubscriptionStatusSync from "../../../Server/Billing/SubscriptionStatusSync";
import {
  SubscriptionStatusCursorMissingError,
  type SubscriptionStatusPage,
} from "../../../Server/Billing/SubscriptionStatusReconciliation";
import ProjectService from "Common/Server/Services/ProjectService";
import logger from "Common/Server/Utils/Logger";
import SubscriptionStatus from "Common/Types/Billing/SubscriptionStatus";
import ObjectID from "Common/Types/ObjectID";
import type Stripe from "stripe";
import { beforeEach, describe, expect, it } from "@jest/globals";

/*
 * Stripe's webhook, end to end on this side of it: a payload signed as
 * Stripe signs one, with the endpoint's secret, verified by the provider
 * (Stripe's own verification, not a fake) and handled. The acceptance test of
 * #12352: a subscription that went past_due is stored past_due on its project
 * by the time the webhook answers - not by tomorrow's job, if it reached the
 * project at all.
 *
 * Stripe's API is the mocked client (Helpers/Stripe.mock); only its webhook
 * signing is the real library's. ProjectService is replaced.
 */

jest.mock("Common/Server/BillingConfig", () => {
  return {
    IsBillingEnabled: true,
    BillingPublicKey: "",
    BillingPrivateKey: "",
    BillingWebhookSecret: "whsec_lane_a_12352_test_secret",
  };
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return {
    __esModule: true,
    default: {
      findBy: jest.fn(),
      findOneBy: jest.fn(),
      compareAndSetColumnsByIdWithoutHooks: jest.fn(),
      forgetCurrentPlan: jest.fn(),
    },
  };
});

const WEBHOOK_SECRET: string = "whsec_lane_a_12352_test_secret";
const PROJECT_ID: ObjectID = new ObjectID(
  "12352000-0000-4000-8000-0000000000aa",
);
const CUSTOMER_ID: string = "cus_webhook_12352";
const PLAN_SUBSCRIPTION_ID: string = "sub_webhook_plan_12352";
const METERED_SUBSCRIPTION_ID: string = "sub_webhook_metered_12352";

// The real library, for what Stripe itself does: signing a webhook.
const RealStripe: typeof Stripe = jest.requireActual("stripe");
const realStripe: Stripe = new RealStripe("sk_test_lane_a_12352", {
  apiVersion: "2022-08-01",
});

const findBy: jest.Mock = ProjectService.findBy as unknown as jest.Mock;
const compareAndSet: jest.Mock =
  ProjectService.compareAndSetColumnsByIdWithoutHooks as unknown as jest.Mock;
const forgetCurrentPlan: jest.Mock =
  ProjectService.forgetCurrentPlan as unknown as jest.Mock;

const projectRow: (data: {
  planStatus: SubscriptionStatus | null;
  meteredStatus: SubscriptionStatus | null;
}) => Record<string, unknown> = (data: {
  planStatus: SubscriptionStatus | null;
  meteredStatus: SubscriptionStatus | null;
}): Record<string, unknown> => {
  return {
    id: PROJECT_ID,
    paymentProviderCustomerId: CUSTOMER_ID,
    paymentProviderSubscriptionId: PLAN_SUBSCRIPTION_ID,
    paymentProviderSubscriptionStatus: data.planStatus,
    paymentProviderMeteredSubscriptionId: METERED_SUBSCRIPTION_ID,
    paymentProviderMeteredSubscriptionStatus: data.meteredStatus,
  };
};

// The Project rows as the store reads them: by subscription id, or customer.
const keepProjectRow: (row: Record<string, unknown>) => void = (
  row: Record<string, unknown>,
): void => {
  findBy.mockImplementation(
    async (input: { query: Record<string, unknown> }) => {
      const column: string = Object.keys(input.query)[0]!;
      const condition: unknown = input.query[column];

      if (column === "paymentProviderCustomerId") {
        return condition === row["paymentProviderCustomerId"] ? [row] : [];
      }

      const ids: Array<string> = Object.values(
        (condition as { objectLiteralParameters: Record<string, unknown> })
          .objectLiteralParameters,
      )[0] as Array<string>;

      return ids.includes(row[column] as string) ? [row] : [];
    },
  );
};

const signed: (event: Record<string, unknown>) => {
  payload: string;
  signature: string;
} = (
  event: Record<string, unknown>,
): { payload: string; signature: string } => {
  const payload: string = JSON.stringify(event, null, 2);

  return {
    payload: payload,
    signature: realStripe.webhooks.generateTestHeaderString({
      payload: payload,
      secret: WEBHOOK_SECRET,
    }),
  };
};

const subscriptionUpdated: (status: string) => Record<string, unknown> = (
  status: string,
): Record<string, unknown> => {
  return {
    id: "evt_1Q12352pastdue",
    object: "event",
    api_version: "2022-08-01",
    created: 1796289600,
    livemode: false,
    pending_webhooks: 1,
    type: "customer.subscription.updated",
    data: {
      object: {
        id: PLAN_SUBSCRIPTION_ID,
        object: "subscription",
        customer: CUSTOMER_ID,
        status: status,
      },
      previous_attributes: { status: "active" },
    },
  };
};

describe("Stripe's webhook keeps the project's subscription statuses", () => {
  let provider: StripeBillingProvider;
  let metricOutcomes: Array<[string, string]>;

  beforeEach(() => {
    jest.clearAllMocks();
    findBy.mockReset();
    compareAndSet.mockReset();

    resetStripeMock();
    provider = new StripeBillingProvider();

    // Stripe's own verification of what it signed.
    (mockStripe as unknown as { webhooks: unknown }).webhooks =
      realStripe.webhooks;

    jest
      .spyOn(
        (provider as unknown as { marketingEvents: BillingMarketingEvents })
          .marketingEvents,
        "report",
      )
      .mockResolvedValue(undefined);

    metricOutcomes = [];
    jest
      .spyOn(
        provider as unknown as {
          recordBillingWebhookMetric: (type: string, outcome: string) => void;
        },
        "recordBillingWebhookMetric",
      )
      .mockImplementation((type: string, outcome: string): void => {
        metricOutcomes.push([type, outcome]);
      });

    jest.spyOn(logger, "error").mockReturnValue(undefined);
  });

  it("a signed customer.subscription.updated to past_due stores past_due on the project before the webhook answers", async () => {
    keepProjectRow(
      projectRow({
        planStatus: SubscriptionStatus.Active,
        meteredStatus: SubscriptionStatus.Active,
      }),
    );
    mockStripe.subscriptions.retrieve = jest.fn().mockResolvedValue({
      id: PLAN_SUBSCRIPTION_ID,
      object: "subscription",
      status: "past_due",
    }) as never;
    compareAndSet.mockResolvedValue(true);

    const { payload, signature } = signed(subscriptionUpdated("past_due"));

    const startedAt: number = Date.now();

    const event: Stripe.Event = provider.verifyWebhookSignature(
      payload,
      signature,
    );
    await provider.handleWebhookEvent(event);

    // Written by the time the webhook answers Stripe: within seconds.
    expect(Date.now() - startedAt).toBeLessThan(5000);
    expect(compareAndSet).toHaveBeenCalledTimes(1);
    expect(compareAndSet).toHaveBeenCalledWith({
      id: PROJECT_ID,
      data: {
        paymentProviderSubscriptionStatus: SubscriptionStatus.PastDue,
      },
      expectedData: {
        paymentProviderSubscriptionId: PLAN_SUBSCRIPTION_ID,
        paymentProviderSubscriptionStatus: SubscriptionStatus.Active,
      },
    });
    expect(forgetCurrentPlan).toHaveBeenCalledWith(PROJECT_ID);

    // Read again from Stripe, not taken from the event; past_due owes no check of invoices.
    expect(mockStripe.subscriptions.retrieve).toHaveBeenCalledWith(
      PLAN_SUBSCRIPTION_ID,
    );
    expect(mockStripe.invoices.list).not.toHaveBeenCalled();
    expect(metricOutcomes).toEqual([
      ["customer.subscription.updated", "processed"],
    ]);
  });

  it("a payload changed after Stripe signed it is refused, and nothing is written", async () => {
    keepProjectRow(
      projectRow({
        planStatus: SubscriptionStatus.Active,
        meteredStatus: SubscriptionStatus.Active,
      }),
    );

    const { payload, signature } = signed(subscriptionUpdated("active"));

    expect(() => {
      return provider.verifyWebhookSignature(
        payload.replace(`"active"`, `"canceled"`),
        signature,
      );
    }).toThrow();
    expect(findBy).not.toHaveBeenCalled();
    expect(compareAndSet).not.toHaveBeenCalled();
  });

  it("a payload signed with another secret is refused", () => {
    const payload: string = JSON.stringify(subscriptionUpdated("past_due"));
    const signature: string = realStripe.webhooks.generateTestHeaderString({
      payload: payload,
      secret: "whsec_someone_else",
    });

    expect(() => {
      return provider.verifyWebhookSignature(payload, signature);
    }).toThrow();
  });

  it("an event that leaves the status as stored costs no Stripe read and no write", async () => {
    keepProjectRow(
      projectRow({
        planStatus: SubscriptionStatus.PastDue,
        meteredStatus: SubscriptionStatus.Active,
      }),
    );
    mockStripe.subscriptions.retrieve = jest.fn() as never;

    const { payload, signature } = signed(subscriptionUpdated("past_due"));

    await provider.handleWebhookEvent(
      provider.verifyWebhookSignature(payload, signature),
    );

    expect(mockStripe.subscriptions.retrieve).not.toHaveBeenCalled();
    expect(compareAndSet).not.toHaveBeenCalled();
  });

  it("a signed invoice.paid serves a project that was unpaid again, reading both its subscriptions and its invoices once", async () => {
    keepProjectRow(
      projectRow({
        planStatus: SubscriptionStatus.Unpaid,
        meteredStatus: SubscriptionStatus.Unpaid,
      }),
    );
    mockStripe.subscriptions.retrieve = jest
      .fn()
      .mockImplementation(async (id: string) => {
        return {
          id: id,
          status: id === PLAN_SUBSCRIPTION_ID ? "active" : "unpaid",
        };
      }) as never;
    mockStripe.invoices.list = jest.fn().mockResolvedValue({
      data: [{ id: "in_paid", status: "paid" }],
      has_more: false,
    }) as never;
    compareAndSet.mockResolvedValue(true);

    const { payload, signature } = signed({
      id: "evt_1Q12352paid",
      object: "event",
      type: "invoice.paid",
      created: 1796289600,
      data: {
        object: {
          id: "in_paid",
          object: "invoice",
          customer: CUSTOMER_ID,
          status: "paid",
        },
      },
    });

    await provider.handleWebhookEvent(
      provider.verifyWebhookSignature(payload, signature),
    );

    expect(mockStripe.subscriptions.retrieve).toHaveBeenCalledTimes(2);
    expect(mockStripe.invoices.list).toHaveBeenCalledTimes(1);
    expect(mockStripe.invoices.list).toHaveBeenCalledWith({
      customer: CUSTOMER_ID,
      limit: 100,
    });
    expect(
      compareAndSet.mock.calls.map((call: Array<unknown>) => {
        return (call[0] as { data: unknown }).data;
      }),
    ).toEqual([
      { paymentProviderSubscriptionStatus: SubscriptionStatus.Active },
      { paymentProviderMeteredSubscriptionStatus: SubscriptionStatus.Active },
    ]);
  });

  it("answers Stripe when Stripe cannot be read, logs it, and counts the event as an error", async () => {
    keepProjectRow(
      projectRow({
        planStatus: SubscriptionStatus.Active,
        meteredStatus: SubscriptionStatus.Active,
      }),
    );
    mockStripe.subscriptions.retrieve = jest
      .fn()
      .mockRejectedValue(new Error("No such subscription")) as never;

    const { payload, signature } = signed(subscriptionUpdated("past_due"));

    await expect(
      provider.handleWebhookEvent(
        provider.verifyWebhookSignature(payload, signature),
      ),
    ).resolves.toBeUndefined();

    expect(compareAndSet).not.toHaveBeenCalled();
    expect(metricOutcomes).toEqual([
      ["customer.subscription.updated", "error"],
    ]);
    expect(logger.error).toHaveBeenCalled();
  });

  it("answers Stripe when the projects cannot be read", async () => {
    findBy.mockRejectedValue(new Error("Database not connected"));

    const { payload, signature } = signed(subscriptionUpdated("past_due"));

    await expect(
      provider.handleWebhookEvent(
        provider.verifyWebhookSignature(payload, signature),
      ),
    ).resolves.toBeUndefined();

    expect(metricOutcomes).toEqual([
      ["customer.subscription.updated", "error"],
    ]);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("the daily reconciliation will"),
    );
  });

  it("counts an event for a subscription no project holds as ignored", async () => {
    findBy.mockResolvedValue([]);

    const { payload, signature } = signed(subscriptionUpdated("canceled"));

    await provider.handleWebhookEvent(
      provider.verifyWebhookSignature(payload, signature),
    );

    expect(metricOutcomes).toEqual([
      ["customer.subscription.updated", "ignored"],
    ]);
  });

  it("still hands every status event to the marketing events", async () => {
    findBy.mockResolvedValue([]);
    const report: jest.SpyInstance = jest.spyOn(
      (provider as unknown as { marketingEvents: BillingMarketingEvents })
        .marketingEvents,
      "report",
    );

    const event: Stripe.Event = subscriptionUpdated(
      "unpaid",
    ) as unknown as Stripe.Event;

    await provider.handleWebhookEvent(event);

    expect(report).toHaveBeenCalledWith(event);
  });

  it("leaves invoice.finalized to the invoice email, without the status sync", async () => {
    const sync: jest.SpyInstance = jest.spyOn(
      (
        provider as unknown as {
          subscriptionStatusSync: SubscriptionStatusSync;
        }
      ).subscriptionStatusSync,
      "syncFromWebhookEvent",
    );
    const shouldSend: jest.SpyInstance = jest
      .spyOn(provider, "shouldSendInvoicesByEmail")
      .mockResolvedValue(false);

    await provider.handleWebhookEvent({
      id: "evt_finalized",
      type: "invoice.finalized",
      data: {
        object: { id: "in_finalized", customer: CUSTOMER_ID },
      },
    } as unknown as Stripe.Event);

    expect(sync).not.toHaveBeenCalled();
    expect(shouldSend).toHaveBeenCalledWith(CUSTOMER_ID);
  });
});

describe("what the daily reconciliation reads from Stripe", () => {
  let provider: StripeBillingProvider;

  beforeEach(() => {
    resetStripeMock();
    provider = new StripeBillingProvider();
  });

  it("a page is every status of subscription, a hundred at a time, newest first, from the start", async () => {
    mockStripe.subscriptions.list = jest.fn().mockResolvedValue({
      data: [
        { id: "sub_3", status: "active" },
        { id: "sub_2", status: "canceled" },
        { id: "sub_1", status: "past_due" },
      ],
      has_more: true,
    }) as never;

    const page: SubscriptionStatusPage =
      await provider.listSubscriptionStatuses({
        startingAfter: null,
        limit: 100,
      });

    expect(mockStripe.subscriptions.list).toHaveBeenCalledWith({
      status: "all",
      limit: 100,
    });
    expect(page).toEqual({
      subscriptions: [
        { id: "sub_3", status: SubscriptionStatus.Active },
        { id: "sub_2", status: SubscriptionStatus.Canceled },
        { id: "sub_1", status: SubscriptionStatus.PastDue },
      ],
      hasMore: true,
    });
  });

  it("the next page starts after the last subscription read", async () => {
    mockStripe.subscriptions.list = jest.fn().mockResolvedValue({
      data: [],
      has_more: false,
    }) as never;

    await expect(
      provider.listSubscriptionStatuses({
        startingAfter: "sub_1",
        limit: 100,
      }),
    ).resolves.toEqual({ subscriptions: [], hasMore: false });

    expect(mockStripe.subscriptions.list).toHaveBeenCalledWith({
      status: "all",
      limit: 100,
      starting_after: "sub_1",
    });
  });

  /*
   * What Stripe answers a list whose starting_after names a subscription it
   * does not have (as its SDK raises it: a 404 invalid request).
   */
  const resourceMissing: (param: string | undefined) => Error = (
    param: string | undefined,
  ): Error => {
    return Object.assign(new Error("No such subscription: 'sub_gone'"), {
      type: "StripeInvalidRequestError",
      code: "resource_missing",
      param: param,
      statusCode: 404,
    });
  };

  it.each([["starting_after"], [undefined]])(
    "a page to start after a subscription Stripe does not have (param %s) is the pass's to start over, not a failed read",
    async (param: string | undefined) => {
      mockStripe.subscriptions.list = jest
        .fn()
        .mockRejectedValue(resourceMissing(param)) as never;

      const read: Promise<SubscriptionStatusPage> =
        provider.listSubscriptionStatuses({
          startingAfter: "sub_gone",
          limit: 100,
        });

      await expect(read).rejects.toThrow(SubscriptionStatusCursorMissingError);
      await expect(read).rejects.toEqual(
        expect.objectContaining({ startingAfter: "sub_gone" }),
      );
      // Not retried: the answer will not change.
      expect(mockStripe.subscriptions.list).toHaveBeenCalledTimes(1);
    },
  );

  it("any other failure of a page comes through as Stripe raised it", async () => {
    const otherParam: Error = resourceMissing("customer");
    mockStripe.subscriptions.list = jest
      .fn()
      .mockRejectedValue(otherParam) as never;

    await expect(
      provider.listSubscriptionStatuses({
        startingAfter: "sub_1",
        limit: 100,
      }),
    ).rejects.toBe(otherParam);

    // With no cursor, nothing to start over from.
    const firstPage: Error = resourceMissing("starting_after");
    mockStripe.subscriptions.list = jest
      .fn()
      .mockRejectedValue(firstPage) as never;

    await expect(
      provider.listSubscriptionStatuses({ startingAfter: null, limit: 100 }),
    ).rejects.toBe(firstPage);
  });

  it.each([
    [["paid", "void", "draft"], false],
    [["paid", "open"], true],
    [["uncollectible"], true],
    [[], false],
  ])(
    "a customer with invoices %j has an invoice to pay: %s",
    async (statuses: Array<string>, expected: boolean) => {
      mockStripe.invoices.list = jest.fn().mockResolvedValue({
        data: statuses.map((status: string, index: number) => {
          return { id: `in_${index}`, status: status };
        }),
        has_more: false,
      }) as never;

      await expect(provider.hasUnpaidInvoices(CUSTOMER_ID)).resolves.toBe(
        expected,
      );
      expect(mockStripe.invoices.list).toHaveBeenCalledWith({
        customer: CUSTOMER_ID,
        limit: 100,
      });
    },
  );
});
