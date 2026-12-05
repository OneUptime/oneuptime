// First, so the Stripe client the provider builds is the mocked one.
import { mockStripe, resetStripeMock } from "./Helpers/Stripe.mock";
import StripeBillingProvider, {
  PAYMENT_METHOD_STRIPE_WEBHOOK_EVENTS,
} from "../../../Server/Billing/StripeBillingProvider";
import type BillingMarketingEvents from "../../../Server/Billing/BillingMarketingEvents";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import ProjectService from "Common/Server/Services/ProjectService";
import logger from "Common/Server/Utils/Logger";
import type Stripe from "stripe";
import fs from "fs";
import path from "path";
import { beforeEach, describe, expect, it } from "@jest/globals";

/*
 * Stripe's payment method webhooks (#12353): a card attached to or detached
 * from a customer in Stripe's own dashboard - which OneUptime's billing page
 * never sees - has the customer's project's kept answer to "has it a payment
 * method?" read again, so telemetry admission honours it at once rather than
 * when the kept answer ages out. Signed as Stripe signs them, with the
 * endpoint's secret, and verified by Stripe's own library; Stripe's API is
 * the mocked client (Helpers/Stripe.mock), and the read itself
 * (PayAsYouGoBillingService.refreshKeptPaymentMethod, tested with the
 * admission check in Common) is watched here, not run.
 */

jest.mock("Common/Server/BillingConfig", () => {
  return {
    IsBillingEnabled: true,
    BillingPublicKey: "",
    BillingPrivateKey: "",
    BillingWebhookSecret: "whsec_lane_a_12353_test_secret",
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

const WEBHOOK_SECRET: string = "whsec_lane_a_12353_test_secret";
const CUSTOMER_ID: string = "cus_webhook_12353";

// The real library, for what Stripe itself does: signing a webhook.
const RealStripe: typeof Stripe = jest.requireActual("stripe");
const realStripe: Stripe = new RealStripe("sk_test_lane_a_12353", {
  apiVersion: "2022-08-01",
});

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

// A payment method event as Stripe sends one.
const paymentMethodEvent: (data: {
  type: string;
  customer: unknown;
  previousCustomer?: unknown;
}) => Record<string, unknown> = (data: {
  type: string;
  customer: unknown;
  previousCustomer?: unknown;
}): Record<string, unknown> => {
  return {
    id: `evt_1Q12353${data.type.replace(/[^a-z]/g, "")}`,
    object: "event",
    api_version: "2022-08-01",
    created: 1796289600,
    livemode: false,
    pending_webhooks: 1,
    type: data.type,
    data: {
      object: {
        id: "pm_12353",
        object: "payment_method",
        type: "card",
        customer: data.customer,
      },
      ...(data.previousCustomer !== undefined
        ? { previous_attributes: { customer: data.previousCustomer } }
        : {}),
    },
  };
};

describe("Stripe's payment method webhooks keep whether the project has a payment method", () => {
  let provider: StripeBillingProvider;
  let metricOutcomes: Array<[string, string]>;
  let refreshKeptPaymentMethod: jest.SpyInstance;
  let report: jest.SpyInstance;

  const handle: (event: Record<string, unknown>) => Promise<void> = async (
    event: Record<string, unknown>,
  ): Promise<void> => {
    const { payload, signature } = signed(event);

    await provider.handleWebhookEvent(
      provider.verifyWebhookSignature(payload, signature),
    );
  };

  beforeEach(() => {
    jest.restoreAllMocks();
    jest.clearAllMocks();

    resetStripeMock();
    provider = new StripeBillingProvider();

    // Stripe's own verification of what it signed.
    (mockStripe as unknown as { webhooks: unknown }).webhooks =
      realStripe.webhooks;

    report = jest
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

    refreshKeptPaymentMethod = jest
      .spyOn(PayAsYouGoBillingService, "refreshKeptPaymentMethod")
      .mockResolvedValue(true);

    jest.spyOn(logger, "error").mockReturnValue(undefined);
  });

  it("a signed payment_method.attached reads the customer's payment methods again before the webhook answers", async () => {
    await handle(
      paymentMethodEvent({
        type: "payment_method.attached",
        customer: CUSTOMER_ID,
      }),
    );

    expect(refreshKeptPaymentMethod).toHaveBeenCalledTimes(1);
    expect(refreshKeptPaymentMethod).toHaveBeenCalledWith(CUSTOMER_ID);
    expect(metricOutcomes).toEqual([["payment_method.attached", "processed"]]);
  });

  it("a signed payment_method.detached finds its customer in what the method was before", async () => {
    // A detached method names no customer any more: the event says whose it was.
    await handle(
      paymentMethodEvent({
        type: "payment_method.detached",
        customer: null,
        previousCustomer: CUSTOMER_ID,
      }),
    );

    expect(refreshKeptPaymentMethod).toHaveBeenCalledWith(CUSTOMER_ID);
    expect(metricOutcomes).toEqual([["payment_method.detached", "processed"]]);
  });

  it("takes the customer's id when the event carries the customer itself", async () => {
    await handle(
      paymentMethodEvent({
        type: "payment_method.attached",
        customer: { id: CUSTOMER_ID, object: "customer" },
      }),
    );

    expect(refreshKeptPaymentMethod).toHaveBeenCalledWith(CUSTOMER_ID);
  });

  it("reads nothing for a payment method of no customer", async () => {
    await handle(
      paymentMethodEvent({
        type: "payment_method.detached",
        customer: null,
      }),
    );

    expect(refreshKeptPaymentMethod).not.toHaveBeenCalled();
    expect(metricOutcomes).toEqual([["payment_method.detached", "ignored"]]);
  });

  it("counts a customer of no project as ignored", async () => {
    refreshKeptPaymentMethod.mockResolvedValue(false);

    await handle(
      paymentMethodEvent({
        type: "payment_method.attached",
        customer: "cus_of_no_project",
      }),
    );

    expect(metricOutcomes).toEqual([["payment_method.attached", "ignored"]]);
  });

  it("still answers Stripe when the read fails, and says so", async () => {
    refreshKeptPaymentMethod.mockRejectedValue(new Error("Stripe is down"));

    await expect(
      handle(
        paymentMethodEvent({
          type: "payment_method.attached",
          customer: CUSTOMER_ID,
        }),
      ),
    ).resolves.toBeUndefined();

    expect(metricOutcomes).toEqual([["payment_method.attached", "error"]]);
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining(CUSTOMER_ID),
    );
    expect(logger.error).toHaveBeenCalledWith(
      expect.stringContaining("Stripe is down"),
    );
  });

  it("is not read for a subscription or invoice event", async () => {
    (ProjectService.findBy as unknown as jest.Mock).mockResolvedValue([]);
    mockStripe.invoices.sendInvoice = jest.fn() as never;

    await handle({
      id: "evt_1Q12353finalized",
      object: "event",
      type: "invoice.finalized",
      created: 1796289600,
      data: {
        object: { id: "in_12353", object: "invoice", customer: null },
      },
    });

    await handle({
      id: "evt_1Q12353updated",
      object: "event",
      type: "customer.subscription.updated",
      created: 1796289600,
      data: {
        object: {
          id: "sub_12353",
          object: "subscription",
          customer: CUSTOMER_ID,
          status: "active",
        },
      },
    });

    expect(refreshKeptPaymentMethod).not.toHaveBeenCalled();
  });

  it("still hands the event to the marketing events, as every event", async () => {
    await handle(
      paymentMethodEvent({
        type: "payment_method.attached",
        customer: CUSTOMER_ID,
      }),
    );

    // In the background: let it run.
    await new Promise<void>((resolve: () => void) => {
      setTimeout(resolve, 0);
    });
    expect(report).toHaveBeenCalledTimes(1);
  });

  it("a payload changed after Stripe signed it is refused, and nothing is read", () => {
    const { payload, signature } = signed(
      paymentMethodEvent({
        type: "payment_method.attached",
        customer: CUSTOMER_ID,
      }),
    );

    expect(() => {
      return provider.verifyWebhookSignature(
        payload.replace(CUSTOMER_ID, "cus_someone_else"),
        signature,
      );
    }).toThrow();
    expect(refreshKeptPaymentMethod).not.toHaveBeenCalled();
  });
});

describe("PAYMENT_METHOD_STRIPE_WEBHOOK_EVENTS", () => {
  it("are the two events that add or remove a customer's payment method", () => {
    expect([...PAYMENT_METHOD_STRIPE_WEBHOOK_EVENTS].sort()).toEqual([
      "payment_method.attached",
      "payment_method.detached",
    ]);
  });

  it("are each named in the Stripe dashboard setup the docs ask for", () => {
    /*
     * Stripe sends an endpoint only the event types ticked on it, and only a
     * maintainer can tick them. One read here and missing from the docs is
     * one nobody will enable, and a card added in Stripe's dashboard waits
     * for the kept answer to age out.
     */
    const docs: string = fs.readFileSync(
      path.resolve(
        __dirname,
        "../../../../Docs/analytics/marketing-event-webhooks.md",
      ),
      "utf8",
    );

    for (const eventType of PAYMENT_METHOD_STRIPE_WEBHOOK_EVENTS) {
      expect(docs).toContain(`\`${eventType}\``);
    }
    expect(docs).toContain("PAYMENT_METHOD_STRIPE_WEBHOOK_EVENTS");
  });
});
