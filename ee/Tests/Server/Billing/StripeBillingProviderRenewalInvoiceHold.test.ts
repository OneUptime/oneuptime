// First, so the Stripe client the provider builds is the mocked one.
import { mockStripe } from "./Helpers/Stripe.mock";
import { mockIsBillingEnabled } from "./Helpers/StripeBillingProviderHelper";
import type StripeBillingProvider from "../../../Server/Billing/StripeBillingProvider";
import RenewalInvoiceHold, {
  RenewalReviewOutcome,
} from "../../../Server/Billing/RenewalInvoiceHold";
import type BillingMarketingEvents from "../../../Server/Billing/BillingMarketingEvents";
import type Stripe from "stripe";
import { afterEach, describe, expect, it } from "@jest/globals";

/*
 * Stripe's webhook hands invoice.created to the renewal hold
 * (RenewalInvoiceHold), and waits for it: Stripe finalizes a renewal draft
 * about an hour after the webhook is answered, so the hold has to be in
 * place before the answer goes.
 *
 * Whatever happens in the hold, the webhook is answered: a Stripe that
 * refuses the hold, a listing that fails, a hold that throws. An answer
 * Stripe never gets would hold back every renewal for up to three days and
 * send the event again.
 *
 * These run the real provider on the mocked Stripe client, end to end from
 * handleWebhookEvent. The provider is loaded once against a mocked
 * BillingConfig (StripeBillingProviderHelper), so the logger, the project
 * lookup and the operator's Slack poster it uses are taken from that same
 * load, after it, and replaced there.
 */

const CUSTOMER_ID: string = "cus_wiring_renewal_001";
const SUBSCRIPTION_ID: string = "sub_wiring_renewal_001";
const RENEWAL_INVOICE_ID: string = "in_wiring_renewal_2026";

const DAY_IN_SECONDS: number = 24 * 60 * 60;
const RENEWAL_CREATED_AT: number = Date.UTC(2026, 10, 1, 12, 0, 0) / 1000;
const PERIOD_START: number = RENEWAL_CREATED_AT - 365 * DAY_IN_SECONDS;

interface LoadedCore {
  errorLog: jest.SpyInstance;
  slackPost: jest.SpyInstance;
  findProject: jest.SpyInstance;
}

function renewalDraft(overrides?: Record<string, unknown>): Stripe.Invoice {
  return {
    id: RENEWAL_INVOICE_ID,
    object: "invoice",
    customer: CUSTOMER_ID,
    customer_name: "Acme Printing GmbH",
    subscription: SUBSCRIPTION_ID,
    billing_reason: "subscription_cycle",
    status: "draft",
    auto_advance: true,
    currency: "usd",
    // A hand-set $4,800 a seat, times 16 seats.
    total: 7680000,
    created: RENEWAL_CREATED_AT,
    period_start: PERIOD_START,
    period_end: RENEWAL_CREATED_AT,
    ...overrides,
  } as unknown as Stripe.Invoice;
}

function event(
  invoice: Stripe.Invoice,
  type: string = "invoice.created",
): Stripe.Event {
  return {
    id: "evt_wiring_renewal_001",
    object: "event",
    type: type,
    created: RENEWAL_CREATED_AT,
    data: { object: invoice },
  } as unknown as Stripe.Event;
}

// What the subscription paid for the year that is ending: the agreed $4,800.
function lastYearPaid(): Stripe.ApiList<Stripe.Invoice> {
  return {
    object: "list",
    data: [
      {
        id: "in_wiring_renewal_2025",
        object: "invoice",
        subscription: SUBSCRIPTION_ID,
        billing_reason: "subscription_cycle",
        status: "paid",
        currency: "usd",
        total: 480000,
        amount_paid: 480000,
        created: PERIOD_START,
      },
    ],
    has_more: false,
    url: "/v1/invoices",
  } as unknown as Stripe.ApiList<Stripe.Invoice>;
}

function renewalHoldOf(provider: StripeBillingProvider): RenewalInvoiceHold {
  return (provider as unknown as { renewalInvoiceHold: RenewalInvoiceHold })
    .renewalInvoiceHold;
}

function marketingEventsOf(
  provider: StripeBillingProvider,
): BillingMarketingEvents {
  return (provider as unknown as { marketingEvents: BillingMarketingEvents })
    .marketingEvents;
}

/*
 * The logger, the project lookup and the Slack poster of the load the
 * provider came from, replaced: nothing is printed, no database is asked and
 * nothing reaches Slack, whatever config.env says.
 */
async function replaceCore(): Promise<LoadedCore> {
  const { default: logger } = await import("Common/Server/Utils/Logger");
  const { default: ProjectService } = await import(
    "Common/Server/Services/ProjectService"
  );
  const { default: OperatorSlackNotice } = await import(
    "Common/Server/Utils/OperatorSlackNotice"
  );

  jest.spyOn(logger, "debug").mockImplementation((): void => {});

  return {
    errorLog: jest.spyOn(logger, "error").mockImplementation((): void => {}),
    findProject: jest
      .spyOn(ProjectService, "findOneBy")
      .mockResolvedValue(null as never),
    slackPost: jest
      .spyOn(OperatorSlackNotice, "post")
      .mockResolvedValue(undefined as never),
  };
}

async function loadProvider(): Promise<{
  provider: StripeBillingProvider;
  core: LoadedCore;
}> {
  const provider: StripeBillingProvider = await mockIsBillingEnabled(true);
  const core: LoadedCore = await replaceCore();

  (mockStripe.invoices.list as unknown as jest.Mock).mockResolvedValue(
    lastYearPaid() as never,
  );
  (mockStripe.invoices.update as unknown as jest.Mock).mockResolvedValue(
    renewalDraft({ auto_advance: false }) as never,
  );

  return { provider, core };
}

// The provider's count of the webhooks it handled, by event type and outcome.
function webhookCountOf(provider: StripeBillingProvider): jest.SpyInstance {
  return jest.spyOn(
    provider as unknown as {
      recordBillingWebhookMetric: (eventType: string, outcome: string) => void;
    },
    "recordBillingWebhookMetric",
  );
}

function errorMessages(core: LoadedCore): Array<string> {
  return core.errorLog.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("StripeBillingProvider.handleWebhookEvent - renewal hold", () => {
  it("hands invoice.created to the renewal hold, on the provider's own Stripe client", async () => {
    const { provider } = await loadProvider();
    const renewalHold: RenewalInvoiceHold = renewalHoldOf(provider);
    const review: jest.SpyInstance = jest
      .spyOn(renewalHold, "review")
      .mockResolvedValue(RenewalReviewOutcome.Passed);
    const created: Stripe.Event = event(renewalDraft());

    await provider.handleWebhookEvent(created);

    expect(review).toHaveBeenCalledTimes(1);
    expect(review).toHaveBeenCalledWith(created);
    expect((renewalHold as unknown as { stripe: unknown }).stripe).toBe(
      mockStripe,
    );
  });

  it("holds a renewal drafted at $76,800 after its subscription paid $4,800 for the year", async () => {
    const { provider, core } = await loadProvider();

    await expect(
      provider.handleWebhookEvent(event(renewalDraft())),
    ).resolves.toBeUndefined();

    expect(mockStripe.invoices.list).toHaveBeenCalledWith({
      subscription: SUBSCRIPTION_ID,
      status: "paid",
      limit: 100,
      created: { gte: PERIOD_START - DAY_IN_SECONDS },
    });
    expect(mockStripe.invoices.update).toHaveBeenCalledTimes(1);
    expect(mockStripe.invoices.update).toHaveBeenCalledWith(
      RENEWAL_INVOICE_ID,
      expect.objectContaining({ auto_advance: false }),
    );
    expect(errorMessages(core)).toEqual([
      expect.stringContaining(
        `Held renewal invoice ${RENEWAL_INVOICE_ID} of subscription ${SUBSCRIPTION_ID} (Stripe customer ${CUSTOMER_ID})`,
      ),
    ]);
    expect(core.errorLog.mock.calls[0]![1]).toMatchObject({
      stripeCustomerId: CUSTOMER_ID,
      stripeSubscriptionId: SUBSCRIPTION_ID,
      stripeInvoiceId: RENEWAL_INVOICE_ID,
      renewalTotal: 76800,
      paidForEndingPeriod: 4800,
      renewalHold: "held",
    });
  });

  it("holds it before answering Stripe", async () => {
    const { provider } = await loadProvider();
    let holdSettled: boolean = false;

    (mockStripe.invoices.update as unknown as jest.Mock).mockImplementation(
      (async (): Promise<Record<string, never>> => {
        await new Promise<void>((resolve: () => void) => {
          setImmediate(resolve);
        });
        holdSettled = true;
        return {};
      }) as never,
    );

    await provider.handleWebhookEvent(event(renewalDraft()));

    expect(holdSettled).toBe(true);
  });

  it("leaves an ordinary renewal alone", async () => {
    const { provider, core } = await loadProvider();

    await provider.handleWebhookEvent(event(renewalDraft({ total: 480000 })));

    expect(mockStripe.invoices.list).toHaveBeenCalledTimes(1);
    expect(mockStripe.invoices.update).not.toHaveBeenCalled();
    expect(core.errorLog).not.toHaveBeenCalled();
    expect(core.slackPost).not.toHaveBeenCalled();
  });

  it("leaves an invoice that is not a renewal alone, without asking Stripe", async () => {
    const { provider, core } = await loadProvider();

    await provider.handleWebhookEvent(
      event(renewalDraft({ billing_reason: "subscription_update" })),
    );

    expect(mockStripe.invoices.list).not.toHaveBeenCalled();
    expect(mockStripe.invoices.update).not.toHaveBeenCalled();
    expect(core.errorLog).not.toHaveBeenCalled();
  });

  it("answers Stripe when Stripe refuses the hold, and logs that it could not hold it", async () => {
    const { provider, core } = await loadProvider();

    (mockStripe.invoices.update as unknown as jest.Mock).mockRejectedValue(
      new Error("Stripe is unavailable") as never,
    );

    await expect(
      provider.handleWebhookEvent(event(renewalDraft())),
    ).resolves.toBeUndefined();

    expect(errorMessages(core)).toEqual([
      expect.stringContaining(
        `Could not hold renewal invoice ${RENEWAL_INVOICE_ID}`,
      ),
    ]);
    expect(errorMessages(core)[0]).toContain(": Stripe is unavailable");
    expect(core.errorLog.mock.calls[0]![1]).toMatchObject({
      renewalHold: "failed",
    });
  });

  it("answers Stripe when the subscription's payments cannot be listed", async () => {
    const { provider, core } = await loadProvider();

    (mockStripe.invoices.list as unknown as jest.Mock).mockRejectedValue(
      new Error("Request rate limit exceeded") as never,
    );

    await expect(
      provider.handleWebhookEvent(event(renewalDraft())),
    ).resolves.toBeUndefined();

    expect(mockStripe.invoices.update).not.toHaveBeenCalled();
    expect(errorMessages(core)).toEqual([
      expect.stringContaining("so the renewal was not checked"),
    ]);
  });

  it("answers Stripe when the hold fails", async () => {
    const { provider, core } = await loadProvider();

    jest
      .spyOn(renewalHoldOf(provider), "review")
      .mockRejectedValue(new Error("the hold broke") as never);

    await expect(
      provider.handleWebhookEvent(event(renewalDraft())),
    ).resolves.toBeUndefined();

    expect(errorMessages(core)).toEqual([
      "[Renewal Hold] Could not review Stripe event evt_wiring_renewal_001 (invoice.created): Error: the hold broke",
    ]);
  });

  it("answers Stripe when the hold throws before it starts", async () => {
    const { provider } = await loadProvider();

    jest
      .spyOn(renewalHoldOf(provider), "review")
      .mockImplementation((): Promise<RenewalReviewOutcome> => {
        throw new Error("thrown synchronously");
      });

    await expect(
      provider.handleWebhookEvent(event(renewalDraft())),
    ).resolves.toBeUndefined();
  });

  it("still hands invoice.created to the marketing events, which ignore it", async () => {
    const { provider } = await loadProvider();
    const report: jest.SpyInstance = jest
      .spyOn(marketingEventsOf(provider), "report")
      .mockResolvedValue(undefined);
    const created: Stripe.Event = event(renewalDraft());

    await provider.handleWebhookEvent(created);

    expect(report).toHaveBeenCalledWith(created);
  });

  it("sends no invoice email for invoice.created", async () => {
    const { provider } = await loadProvider();
    const shouldSend: jest.SpyInstance = jest.spyOn(
      provider,
      "shouldSendInvoicesByEmail",
    );
    const send: jest.SpyInstance = jest.spyOn(provider, "sendInvoiceByEmail");

    await provider.handleWebhookEvent(event(renewalDraft()));

    expect(shouldSend).not.toHaveBeenCalled();
    expect(send).not.toHaveBeenCalled();
  });

  it("does not review invoice.finalized, which still goes to the invoice email", async () => {
    const { provider } = await loadProvider();
    const review: jest.SpyInstance = jest.spyOn(
      renewalHoldOf(provider),
      "review",
    );
    const shouldSend: jest.SpyInstance = jest
      .spyOn(provider, "shouldSendInvoicesByEmail")
      .mockResolvedValue(false);

    await provider.handleWebhookEvent(
      event(renewalDraft({ status: "open" }), "invoice.finalized"),
    );

    expect(review).not.toHaveBeenCalled();
    expect(shouldSend).toHaveBeenCalledWith(CUSTOMER_ID);
    expect(mockStripe.invoices.update).not.toHaveBeenCalled();
  });

  it("counts a renewal it held as processed", async () => {
    const { provider } = await loadProvider();
    const count: jest.SpyInstance = webhookCountOf(provider);

    await provider.handleWebhookEvent(event(renewalDraft()));

    expect(count.mock.calls).toEqual([["invoice.created", "processed"]]);
  });

  it("counts a renewal it checked and left to Stripe as processed", async () => {
    const { provider } = await loadProvider();
    const count: jest.SpyInstance = webhookCountOf(provider);

    await provider.handleWebhookEvent(event(renewalDraft({ total: 480000 })));

    expect(count.mock.calls).toEqual([["invoice.created", "processed"]]);
  });

  it("counts an invoice that is not a renewal as ignored", async () => {
    const { provider } = await loadProvider();
    const count: jest.SpyInstance = webhookCountOf(provider);

    await provider.handleWebhookEvent(
      event(renewalDraft({ billing_reason: "manual" })),
    );

    expect(count.mock.calls).toEqual([["invoice.created", "ignored"]]);
  });

  it("counts a hold Stripe refused as an error", async () => {
    const { provider } = await loadProvider();
    const count: jest.SpyInstance = webhookCountOf(provider);

    (mockStripe.invoices.update as unknown as jest.Mock).mockRejectedValue(
      new Error("Stripe is unavailable") as never,
    );

    await provider.handleWebhookEvent(event(renewalDraft()));

    expect(count.mock.calls).toEqual([["invoice.created", "error"]]);
  });

  it("counts a hold that threw as an error", async () => {
    const { provider } = await loadProvider();
    const count: jest.SpyInstance = webhookCountOf(provider);

    jest
      .spyOn(renewalHoldOf(provider), "review")
      .mockRejectedValue(new Error("the hold broke") as never);

    await provider.handleWebhookEvent(event(renewalDraft()));

    expect(count.mock.calls).toEqual([["invoice.created", "error"]]);
  });

  /*
   * Last: loading the provider with billing off reloads the modules, and the
   * tests above take the logger and services from the load with billing on.
   */
  it("holds nothing with billing off", async () => {
    const provider: StripeBillingProvider = await mockIsBillingEnabled(false);

    await provider.handleWebhookEvent(event(renewalDraft()));

    expect(mockStripe.invoices.list).not.toHaveBeenCalled();
    expect(mockStripe.invoices.update).not.toHaveBeenCalled();
  });
});
