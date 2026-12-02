import fs from "fs";
import path from "path";
import RenewalInvoiceHold, {
  RENEWAL_HOLD_METADATA_KEY,
  RENEWAL_HOLD_MINIMUM_INCREASE,
  RENEWAL_HOLD_MINIMUM_RATIO,
  RENEWAL_HOLD_STRIPE_WEBHOOK_EVENTS,
  RenewalDraft,
  RenewalReviewOutcome,
} from "../../../Server/Billing/RenewalInvoiceHold";
import type Project from "Common/Models/DatabaseModels/Project";
import ProjectService from "Common/Server/Services/ProjectService";
import logger from "Common/Server/Utils/Logger";
import OperatorSlackNotice from "Common/Server/Utils/OperatorSlackNotice";
import ObjectID from "Common/Types/ObjectID";
import { shownLines } from "Common/Tests/Server/TestingUtils/SlackWebhookMessages";
import type Stripe from "stripe";
import { beforeEach, describe, expect, it } from "@jest/globals";

/*
 * The renewal hold: a safety net that stops a Stripe renewal invoice that
 * comes to far more than its subscription paid for the period that is
 * ending, before Stripe charges it.
 *
 * The case it was written for: a customer's annual renewal was drafted at
 * $76,800 instead of the agreed $4,800 (a hand-set $4,800 price per seat
 * times 16 seats written onto the subscription), and Stripe finalized and
 * charged it an hour later. That renewal must be held, and the team told.
 *
 * What it must never do is pinned as hard: hold an ordinary renewal, a
 * renewal whose subscription grew during the year and paid for it, or a
 * first renewal that has nothing to compare with; touch any invoice that is
 * not a renewal; or let a Stripe failure escape into the webhook.
 *
 * Stripe is a plain object answering the two calls the hold makes. The
 * project lookup and the operator's Slack channel are replaced; the Slack
 * message is the real one OperatorSlackNotice writes.
 */

type MockConfigGlobal = typeof globalThis & {
  __renewalHoldTestWebhook: string;
};

jest.mock("Common/Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "Common/Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockConfigGlobal = globalThis as MockConfigGlobal;
  mockGlobal.__renewalHoldTestWebhook =
    "https://hooks.slack.com/services/T000/B000/subscription-updates";

  /*
   * config.env may carry a real incoming webhook for the operator's
   * subscription-update channel. The one under test is a fake address, and
   * OperatorSlackNotice.post is replaced, so nothing reaches Slack.
   */
  Object.defineProperty(
    mocked,
    "NotificationSlackWebhookOnSubscriptionUpdate",
    {
      configurable: true,
      enumerable: true,
      get: (): string => {
        return mockGlobal.__renewalHoldTestWebhook;
      },
    },
  );

  return mocked;
});

jest.mock("Common/Server/Services/ProjectService", () => {
  return { __esModule: true, default: { findOneBy: jest.fn() } };
});

const WEBHOOK_URL: string =
  "https://hooks.slack.com/services/T000/B000/subscription-updates";

function setWebhook(value: string): void {
  (globalThis as MockConfigGlobal).__renewalHoldTestWebhook = value;
}

const PROJECT_ID: ObjectID = new ObjectID(
  "6a6a6a6a-1111-4222-8333-444444444444",
);
const CUSTOMER_ID: string = "cus_renewal_hold_001";
const CUSTOMER_NAME: string = "Acme Printing GmbH";
const SUBSCRIPTION_ID: string = "sub_annual_custom_price_001";
const RENEWAL_INVOICE_ID: string = "in_renewal_2026_001";
const LAST_RENEWAL_INVOICE_ID: string = "in_renewal_2025_001";

const DAY_IN_SECONDS: number = 24 * 60 * 60;

// When Stripe drafted the renewal.
const RENEWAL_CREATED_AT: number = Date.UTC(2026, 10, 1, 12, 0, 0) / 1000;

// The year that is ending began with last year's renewal.
const PERIOD_START: number = RENEWAL_CREATED_AT - 365 * DAY_IN_SECONDS;

// The agreed price, and what 16 seats at that price per seat came to.
const AGREED_TOTAL_IN_CENTS: number = 480000;
const DRAFTED_TOTAL_IN_CENTS: number = 16 * AGREED_TOTAL_IN_CENTS;

interface FakeStripe {
  invoices: { list: jest.Mock; update: jest.Mock };
}

interface PostedMessage {
  webhookUrl: string;
  text: string;
  about: string;
  projectId?: ObjectID | null | undefined;
}

let stripe: FakeStripe;
let renewalHold: RenewalInvoiceHold;
let errorLog: jest.SpyInstance;
let post: jest.SpyInstance;

const findProject: jest.Mock = ProjectService.findOneBy as unknown as jest.Mock;

function fakeProject(): Project {
  return {
    id: PROJECT_ID,
    _id: PROJECT_ID.toString(),
    name: "Acme Print Fleet",
  } as unknown as Project;
}

// The renewal Stripe drafts at the start of the new year.
function renewalDraft(overrides?: Record<string, unknown>): Stripe.Invoice {
  return {
    id: RENEWAL_INVOICE_ID,
    object: "invoice",
    customer: CUSTOMER_ID,
    customer_name: CUSTOMER_NAME,
    subscription: SUBSCRIPTION_ID,
    billing_reason: "subscription_cycle",
    collection_method: "charge_automatically",
    status: "draft",
    auto_advance: true,
    currency: "usd",
    total: DRAFTED_TOTAL_IN_CENTS,
    amount_due: DRAFTED_TOTAL_IN_CENTS,
    amount_paid: 0,
    created: RENEWAL_CREATED_AT,
    period_start: PERIOD_START,
    period_end: RENEWAL_CREATED_AT,
    metadata: {},
    ...overrides,
  } as unknown as Stripe.Invoice;
}

// An invoice of the subscription that was paid: by default last year's renewal.
function paidInvoice(overrides?: Record<string, unknown>): Stripe.Invoice {
  return {
    id: LAST_RENEWAL_INVOICE_ID,
    object: "invoice",
    customer: CUSTOMER_ID,
    subscription: SUBSCRIPTION_ID,
    billing_reason: "subscription_cycle",
    status: "paid",
    currency: "usd",
    total: AGREED_TOTAL_IN_CENTS,
    amount_paid: AGREED_TOTAL_IN_CENTS,
    created: PERIOD_START,
    ...overrides,
  } as unknown as Stripe.Invoice;
}

function invoiceEvent(
  invoice: Stripe.Invoice,
  type: string = "invoice.created",
  eventId: string = "evt_invoice_created_001",
): Stripe.Event {
  return {
    id: eventId,
    object: "event",
    type: type,
    created: RENEWAL_CREATED_AT,
    data: { object: invoice },
  } as unknown as Stripe.Event;
}

// One page of a Stripe listing.
function page<T>(data: Array<T>, hasMore: boolean = false): Stripe.ApiList<T> {
  return {
    object: "list",
    data: data,
    has_more: hasMore,
    url: "/v1/invoices",
  } as Stripe.ApiList<T>;
}

function postedMessages(): Array<PostedMessage> {
  return post.mock.calls.map((call: Array<unknown>): PostedMessage => {
    return call[0] as PostedMessage;
  });
}

function onlyPostedMessage(): PostedMessage {
  const messages: Array<PostedMessage> = postedMessages();
  expect(messages).toHaveLength(1);
  return messages[0]!;
}

function errorMessages(): Array<string> {
  return errorLog.mock.calls.map((call: Array<unknown>): string => {
    return String(call[0]);
  });
}

function expectHeld(): void {
  expect(stripe.invoices.update).toHaveBeenCalledTimes(1);
  expect(stripe.invoices.update.mock.calls[0]![0]).toBe(RENEWAL_INVOICE_ID);
  expect(stripe.invoices.update.mock.calls[0]![1]).toMatchObject({
    auto_advance: false,
  });
}

// Not held, nobody told, nothing logged as an error.
function expectLeftAlone(): void {
  expect(stripe.invoices.update).not.toHaveBeenCalled();
  expect(post).not.toHaveBeenCalled();
  expect(errorLog).not.toHaveBeenCalled();
}

beforeEach(() => {
  jest.restoreAllMocks();
  jest.clearAllMocks();

  setWebhook(WEBHOOK_URL);

  stripe = {
    invoices: { list: jest.fn(), update: jest.fn() },
  };

  renewalHold = new RenewalInvoiceHold(stripe as unknown as Stripe);

  errorLog = jest.spyOn(logger, "error").mockImplementation((): void => {});
  jest.spyOn(logger, "debug").mockImplementation((): void => {});

  post = jest
    .spyOn(OperatorSlackNotice, "post")
    .mockResolvedValue(undefined as never);

  findProject.mockResolvedValue(fakeProject() as never);

  // The year that is ending: last year's renewal, paid at the agreed $4,800.
  stripe.invoices.list.mockResolvedValue(page([paidInvoice()]) as never);

  stripe.invoices.update.mockImplementation((async (
    invoiceId: string,
    params: Stripe.InvoiceUpdateParams,
  ): Promise<Stripe.Invoice> => {
    return renewalDraft({
      id: invoiceId,
      auto_advance: params.auto_advance,
      metadata: params.metadata,
    });
  }) as never);
});

describe("a renewal drafted at $76,800 after the subscription paid $4,800 for its year", () => {
  it("is held: Stripe is told not to finalize or charge it", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft()));

    expectHeld();
  });

  it("leaves a note on the invoice saying why, for whoever opens it in Stripe", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft()));

    const params: Stripe.InvoiceUpdateParams = stripe.invoices.update.mock
      .calls[0]![1] as Stripe.InvoiceUpdateParams;
    const note: string = String(
      (params.metadata as Record<string, string>)[RENEWAL_HOLD_METADATA_KEY],
    );

    expect(note).toBe(
      "Held by OneUptime for review: 76800 USD is more than 2 times the 4800 USD the subscription paid for the period now ending.",
    );

    // Stripe refuses a metadata value over 500 characters, and the hold with it.
    expect(note.length).toBeLessThanOrEqual(500);
    expect(RENEWAL_HOLD_METADATA_KEY.length).toBeLessThanOrEqual(40);
  });

  it("reads only what this subscription paid, from the year that is ending", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft()));

    expect(stripe.invoices.list).toHaveBeenCalledTimes(1);
    expect(stripe.invoices.list).toHaveBeenCalledWith({
      subscription: SUBSCRIPTION_ID,
      status: "paid",
      limit: 100,
      // A day's grace before the year began, for the renewal that opened it.
      created: { gte: PERIOD_START - DAY_IN_SECONDS },
    });
  });

  it("raises an error log naming the customer, subscription, invoice and both amounts", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft()));

    expect(errorLog).toHaveBeenCalledTimes(1);

    const [message, attributes] = errorLog.mock.calls[0]!;

    expect(message).toBe(
      `[Renewal Hold] Held renewal invoice ${RENEWAL_INVOICE_ID} of subscription ${SUBSCRIPTION_ID} (Stripe customer ${CUSTOMER_ID}) for review: it comes to 76800 USD, more than 2 times the 4800 USD the subscription paid for the period now ending. Stripe will not finalize or charge it until somebody reviews it in Stripe.`,
    );
    expect(attributes).toEqual({
      stripeCustomerId: CUSTOMER_ID,
      stripeSubscriptionId: SUBSCRIPTION_ID,
      stripeInvoiceId: RENEWAL_INVOICE_ID,
      currency: "USD",
      renewalTotal: 76800,
      paidForEndingPeriod: 4800,
      projectId: PROJECT_ID.toString(),
      renewalHold: "held",
    });
  });

  it("tells the operator's subscription-update channel who, what and what to do", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft()));

    const message: PostedMessage = onlyPostedMessage();

    expect(message.webhookUrl).toBe(WEBHOOK_URL);
    expect(message.about).toBe("a renewal invoice held for review");
    expect(message.projectId).toBe(PROJECT_ID);
    expect(shownLines(message.text)).toEqual([
      "*Renewal Invoice Held for Review:*",
      `*Customer:* ${CUSTOMER_NAME} (${CUSTOMER_ID})`,
      "*Project Name:* Acme Print Fleet",
      `*Project ID:* ${PROJECT_ID.toString()}`,
      `*Subscription:* ${SUBSCRIPTION_ID}`,
      `*Invoice:* ${RENEWAL_INVOICE_ID}`,
      "*Renewal Total:* $76800\u00A0USD",
      "*Paid for the Period Now Ending:* $4800\u00A0USD",
      "Stripe will not finalize or charge this invoice. It stays a draft until somebody reviews it in Stripe, corrects it if it is wrong, and then finalizes it or turns its automatic collection back on.",
    ]);
  });

  it("finds the project by the Stripe customer, as the invoice email does", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft()));

    expect(findProject).toHaveBeenCalledTimes(1);
    expect(findProject).toHaveBeenCalledWith({
      query: { paymentProviderCustomerId: CUSTOMER_ID },
      select: { _id: true, name: true },
      props: { isRoot: true },
    });
  });

  it("holds the invoice before it tells anybody", async () => {
    const order: Array<string> = [];

    stripe.invoices.update.mockImplementation((async (): Promise<
      Record<string, never>
    > => {
      order.push("hold");
      return {};
    }) as never);
    errorLog.mockImplementation((): void => {
      order.push("log");
    });
    post.mockImplementation((async (): Promise<void> => {
      order.push("slack");
    }) as never);

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expect(order).toEqual(["hold", "log", "slack"]);
  });

  it("does not wait for Slack, which retries with no timeout", async () => {
    post.mockReturnValue(new Promise<void>(() => {}) as never);

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Held);

    expectHeld();
  });

  it("is still held, and logged, with no Slack channel set", async () => {
    setWebhook("");

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expectHeld();
    expect(post).not.toHaveBeenCalled();
    expect(errorMessages()).toHaveLength(1);
    expect(errorMessages()[0]).toContain(
      `Held renewal invoice ${RENEWAL_INVOICE_ID}`,
    );
  });

  it("is held again, harmlessly, when Stripe sends the event again", async () => {
    const event: Stripe.Event = invoiceEvent(renewalDraft());

    await renewalHold.review(event);
    await renewalHold.review(event);

    expect(stripe.invoices.update).toHaveBeenCalledTimes(2);
    expect(stripe.invoices.update.mock.calls[1]).toEqual(
      stripe.invoices.update.mock.calls[0],
    );
    expect(post).toHaveBeenCalledTimes(2);
  });
});

describe("the rule: more than twice what was paid for the period, and at least $1,000 more", () => {
  it("is the documented one", () => {
    expect(RENEWAL_HOLD_MINIMUM_RATIO).toBe(2);
    expect(RENEWAL_HOLD_MINIMUM_INCREASE).toBe(1000);
  });

  // [what the period cost, the renewal, held?, why], in cents.
  const RULE_CASES: Array<[number, number, boolean, string]> = [
    [480000, 7680000, true, "sixteen times, $72,000 more"],
    [480000, 480000, false, "the same price"],
    [480000, 600000, false, "a quarter more"],
    [480000, 960000, false, "exactly twice is not more than twice"],
    [480000, 960001, true, "a cent more than twice, $4,800.01 more"],
    [4900, 49000, false, "ten times a $49 plan is only $441 more"],
    [50000, 150000, true, "three times, exactly $1,000 more"],
    [50000, 149999, false, "three times less a cent, $999.99 more"],
    [0, 7680000, false, "nothing paid: nothing to compare with"],
    [-480000, 7680000, false, "a credit is no payment"],
    [480000, 0, false, "a renewal for nothing"],
    [480000, -100, false, "a renewal that is a credit"],
    [Number.NaN, 7680000, false, "an amount Stripe did not give"],
    [480000, Number.NaN, false, "an amount Stripe did not give"],
  ];

  it.each(RULE_CASES)(
    "paid %p, renewal %p: held is %p (%s)",
    (
      paidForEndingPeriod: number,
      renewalTotal: number,
      held: boolean,
    ): void => {
      expect(
        RenewalInvoiceHold.isOutsized({
          renewalTotal: renewalTotal,
          paidForEndingPeriod: paidForEndingPeriod,
          currency: "usd",
        }),
      ).toBe(held);
    },
  );

  it("measures the $1,000 in the main unit of the invoice's currency", () => {
    // EUR 4,000 to EUR 13,000: more than three times, EUR 9,000 more.
    expect(
      RenewalInvoiceHold.isOutsized({
        renewalTotal: 1300000,
        paidForEndingPeriod: 400000,
        currency: "eur",
      }),
    ).toBe(true);

    // EUR 400 to EUR 1,300: more than three times, but only EUR 900 more.
    expect(
      RenewalInvoiceHold.isOutsized({
        renewalTotal: 130000,
        paidForEndingPeriod: 40000,
        currency: "EUR",
      }),
    ).toBe(false);
  });
});

describe("ordinary renewals pass untouched", () => {
  it("a renewal at the price paid last year", async () => {
    await renewalHold.review(
      invoiceEvent(renewalDraft({ total: AGREED_TOTAL_IN_CENTS })),
    );

    expectLeftAlone();
  });

  it("a price rise", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft({ total: 576000 })));

    expectLeftAlone();
  });

  it("a renewal that doubles exactly", async () => {
    await renewalHold.review(
      invoiceEvent(renewalDraft({ total: 2 * AGREED_TOTAL_IN_CENTS })),
    );

    expectLeftAlone();
  });

  it("a small plan that more than doubles by less than $1,000", async () => {
    stripe.invoices.list.mockResolvedValue(
      page([paidInvoice({ total: 4900, amount_paid: 4900 })]) as never,
    );

    await renewalHold.review(invoiceEvent(renewalDraft({ total: 49000 })));

    expectLeftAlone();
  });

  it("a team that grew during the year and paid for the seats it added as it went", async () => {
    /*
     * Five seats at $84 a year renewed last year ($420). Seats added during
     * the year were invoiced straight away, prorated, and paid. Renewing at
     * twenty seats ($1,680) is four times last year's renewal - $1,260
     * more - but well under twice what the year actually cost ($1,050).
     */
    stripe.invoices.list.mockResolvedValue(
      page([
        paidInvoice({
          id: "in_seats_added_3",
          billing_reason: "subscription_update",
          total: 10500,
          created: RENEWAL_CREATED_AT - 30 * DAY_IN_SECONDS,
        }),
        paidInvoice({
          id: "in_seats_added_2",
          billing_reason: "subscription_update",
          total: 31500,
          created: RENEWAL_CREATED_AT - 120 * DAY_IN_SECONDS,
        }),
        paidInvoice({
          id: "in_seats_added_1",
          billing_reason: "subscription_update",
          total: 21000,
          created: RENEWAL_CREATED_AT - 240 * DAY_IN_SECONDS,
        }),
        paidInvoice({ total: 42000, amount_paid: 42000 }),
      ]) as never,
    );

    await renewalHold.review(invoiceEvent(renewalDraft({ total: 168000 })));

    expectLeftAlone();
  });

  it("a subscription that moved to a yearly price part-way through the period", async () => {
    // Monthly at $500, then the year invoiced on the spot when it moved to yearly.
    stripe.invoices.list.mockResolvedValue(
      page([
        paidInvoice({
          id: "in_moved_to_yearly",
          billing_reason: "subscription_update",
          total: 540000,
          created: PERIOD_START + DAY_IN_SECONDS,
        }),
        paidInvoice({ total: 50000, amount_paid: 50000 }),
      ]) as never,
    );

    await renewalHold.review(invoiceEvent(renewalDraft({ total: 540000 })));

    expectLeftAlone();
  });

  it("a credit from a downgrade does not make the period look cheaper than it was", async () => {
    /*
     * $4,800 paid for the year, then $1,000 credited back for a downgrade.
     * Counting the credit would make the year cost $3,800, and a $9,000
     * renewal more than twice that.
     */
    stripe.invoices.list.mockResolvedValue(
      page([
        paidInvoice({
          id: "in_downgrade_credit",
          billing_reason: "subscription_update",
          total: -100000,
          amount_paid: 0,
        }),
        paidInvoice(),
      ]) as never,
    );

    await renewalHold.review(invoiceEvent(renewalDraft({ total: 900000 })));

    expectLeftAlone();
  });

  it("reads every page of the period's payments before it judges", async () => {
    // $1,000 on the first page, $4,000 on the second: $9,000 is under twice $5,000.
    stripe.invoices.list
      .mockResolvedValueOnce(
        page([paidInvoice({ id: "in_page_1", total: 100000 })], true) as never,
      )
      .mockResolvedValueOnce(
        page([paidInvoice({ id: "in_page_2", total: 400000 })]) as never,
      );

    await renewalHold.review(invoiceEvent(renewalDraft({ total: 900000 })));

    expect(stripe.invoices.list).toHaveBeenCalledTimes(2);
    expect(stripe.invoices.list.mock.calls[1]![0]).toMatchObject({
      subscription: SUBSCRIPTION_ID,
      status: "paid",
      starting_after: "in_page_1",
    });
    expectLeftAlone();
  });
});

describe("what counts as paid for the period", () => {
  it("adds up every page", async () => {
    stripe.invoices.list
      .mockResolvedValueOnce(
        page(
          [
            paidInvoice({ id: "in_a", total: 100000 }),
            paidInvoice({ id: "in_b", total: 100000 }),
          ],
          true,
        ) as never,
      )
      .mockResolvedValueOnce(
        page([paidInvoice({ id: "in_c", total: 280000 })]) as never,
      );

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expectHeld();
    expect(errorLog.mock.calls[0]![1]).toMatchObject({
      paidForEndingPeriod: 4800,
    });
  });

  it("stops after ten pages", async () => {
    let listed: number = 0;

    stripe.invoices.list.mockImplementation((async (): Promise<
      Stripe.ApiList<Stripe.Invoice>
    > => {
      listed++;
      return page([paidInvoice({ id: `in_page_${listed}`, total: 1 })], true);
    }) as never);

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expect(stripe.invoices.list).toHaveBeenCalledTimes(10);
  });

  it("never counts the renewal itself", async () => {
    stripe.invoices.list.mockResolvedValue(
      page([
        paidInvoice({ id: RENEWAL_INVOICE_ID, total: DRAFTED_TOTAL_IN_CENTS }),
        paidInvoice(),
      ]) as never,
    );

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expectHeld();
    expect(errorLog.mock.calls[0]![1]).toMatchObject({
      paidForEndingPeriod: 4800,
    });
  });

  it("counts only payments in the renewal's currency", async () => {
    stripe.invoices.list.mockResolvedValue(
      page([
        paidInvoice({ id: "in_in_euros", currency: "eur", total: 9000000 }),
        paidInvoice(),
      ]) as never,
    );

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expectHeld();
    expect(errorLog.mock.calls[0]![1]).toMatchObject({
      paidForEndingPeriod: 4800,
    });
  });

  it("reads the whole history when Stripe gave no period start", async () => {
    await renewalHold.review(
      invoiceEvent(renewalDraft({ period_start: undefined })),
    );

    expect(stripe.invoices.list).toHaveBeenCalledWith({
      subscription: SUBSCRIPTION_ID,
      status: "paid",
      limit: 100,
    });
    expectHeld();
  });
});

describe("a first renewal, with no paid history, passes untouched", () => {
  it("the renewal that ends a free trial: only the $0 invoice that opened it was paid", async () => {
    const trialStart: number = RENEWAL_CREATED_AT - 14 * DAY_IN_SECONDS;

    stripe.invoices.list.mockResolvedValue(
      page([
        paidInvoice({
          id: "in_trial_start",
          billing_reason: "subscription_create",
          total: 0,
          amount_paid: 0,
          created: trialStart,
        }),
      ]) as never,
    );

    await renewalHold.review(
      invoiceEvent(renewalDraft({ period_start: trialStart })),
    );

    expect(stripe.invoices.list).toHaveBeenCalledTimes(1);
    expectLeftAlone();
  });

  it("a renewal whose subscription paid nothing for the period at all", async () => {
    stripe.invoices.list.mockResolvedValue(page([]) as never);

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expectLeftAlone();
  });
});

describe("invoices that are not renewals are ignored, without asking Stripe anything", () => {
  it.each([
    "subscription_create",
    "subscription_update",
    "subscription_threshold",
    "manual",
    "upcoming",
    null,
  ])("an invoice raised for %p", async (billingReason: string | null) => {
    await renewalHold.review(
      invoiceEvent(renewalDraft({ billing_reason: billingReason })),
    );

    expect(stripe.invoices.list).not.toHaveBeenCalled();
    expectLeftAlone();
  });

  it.each([
    "invoice.finalized",
    "invoice.paid",
    "invoice.updated",
    "invoice.payment_failed",
    "customer.subscription.updated",
  ])("a renewal arriving as %p", async (type: string) => {
    await renewalHold.review(invoiceEvent(renewalDraft(), type));

    expect(stripe.invoices.list).not.toHaveBeenCalled();
    expectLeftAlone();
  });

  it.each(["open", "paid", "void", "uncollectible"])(
    "a renewal that is already %p",
    async (status: string) => {
      await renewalHold.review(invoiceEvent(renewalDraft({ status: status })));

      expect(stripe.invoices.list).not.toHaveBeenCalled();
      expectLeftAlone();
    },
  );

  it("a renewal somebody already set not to advance", async () => {
    await renewalHold.review(
      invoiceEvent(renewalDraft({ auto_advance: false })),
    );

    expect(stripe.invoices.list).not.toHaveBeenCalled();
    expectLeftAlone();
  });

  it("a renewal for nothing", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft({ total: 0 })));

    expect(stripe.invoices.list).not.toHaveBeenCalled();
    expectLeftAlone();
  });

  it("an invoice with no subscription", async () => {
    await renewalHold.review(
      invoiceEvent(renewalDraft({ subscription: null })),
    );

    expect(stripe.invoices.list).not.toHaveBeenCalled();
    expectLeftAlone();
  });
});

describe("the shapes Stripe sends", () => {
  it("reads the subscription where newer API versions put it", async () => {
    await renewalHold.review(
      invoiceEvent(
        renewalDraft({
          subscription: undefined,
          parent: {
            type: "subscription_details",
            subscription_details: { subscription: SUBSCRIPTION_ID },
          },
        }),
      ),
    );

    expect(stripe.invoices.list.mock.calls[0]![0]).toMatchObject({
      subscription: SUBSCRIPTION_ID,
    });
    expectHeld();
  });

  it("reads an expanded subscription and customer", async () => {
    await renewalHold.review(
      invoiceEvent(
        renewalDraft({
          subscription: { id: SUBSCRIPTION_ID, object: "subscription" },
          customer: {
            id: CUSTOMER_ID,
            object: "customer",
            name: CUSTOMER_NAME,
          },
          customer_name: null,
        }),
      ),
    );

    expectHeld();
    expect(findProject.mock.calls[0]![0]).toMatchObject({
      query: { paymentProviderCustomerId: CUSTOMER_ID },
    });
    expect(shownLines(onlyPostedMessage().text)).toContain(
      `*Customer:* ${CUSTOMER_NAME} (${CUSTOMER_ID})`,
    );
  });

  it("a renewal with no customer is still held, and says so", async () => {
    await renewalHold.review(invoiceEvent(renewalDraft({ customer: null })));

    expectHeld();
    expect(findProject).not.toHaveBeenCalled();
    expect(errorMessages()[0]).toContain("(Stripe customer unknown)");
    expect(errorLog.mock.calls[0]![1]).not.toHaveProperty("stripeCustomerId");

    const lines: Array<string> = shownLines(onlyPostedMessage().text);

    expect(lines).toContain(`*Customer:* ${CUSTOMER_NAME} (N/A)`);
    expect(lines).toContain("*Project Name:* N/A");
    expect(lines).toContain("*Project ID:* N/A");
  });

  it("a customer's name is text in Slack: it notifies nobody and links nowhere", async () => {
    await renewalHold.review(
      invoiceEvent(
        renewalDraft({
          customer_name: "<!channel> <https://evil.example|Pay here>",
        }),
      ),
    );

    const text: string = onlyPostedMessage().text;

    expect(text).not.toContain("<!channel>");
    expect(text).not.toContain("<https://evil.example");
    expect(shownLines(text)).toContain(
      `*Customer:* <!channel> <https://evil.example|Pay here> (${CUSTOMER_ID})`,
    );
  });
});

describe("a Stripe failure never escapes", () => {
  it("a hold Stripe refuses is logged as an error, and the team told it could NOT be held", async () => {
    stripe.invoices.update.mockRejectedValue(
      new Error("An unknown error occurred. Stripe is unavailable.") as never,
    );

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Failed);

    expect(stripe.invoices.update).toHaveBeenCalledTimes(1);
    expect(errorLog).toHaveBeenCalledTimes(1);

    const [message, attributes] = errorLog.mock.calls[0]!;

    expect(message).toBe(
      `[Renewal Hold] Could not hold renewal invoice ${RENEWAL_INVOICE_ID} of subscription ${SUBSCRIPTION_ID} (Stripe customer ${CUSTOMER_ID}) for review: it comes to 76800 USD, more than 2 times the 4800 USD the subscription paid for the period now ending, and Stripe will finalize and charge it about an hour after it was created unless somebody stops it: An unknown error occurred. Stripe is unavailable.`,
    );
    expect(attributes).toMatchObject({
      stripeInvoiceId: RENEWAL_INVOICE_ID,
      renewalTotal: 76800,
      paidForEndingPeriod: 4800,
      renewalHold: "failed",
    });

    const posted: PostedMessage = onlyPostedMessage();

    expect(posted.about).toBe(
      "a renewal invoice that could not be held for review",
    );
    expect(shownLines(posted.text)).toEqual([
      "*Renewal Invoice Could Not Be Held for Review:*",
      `*Customer:* ${CUSTOMER_NAME} (${CUSTOMER_ID})`,
      "*Project Name:* Acme Print Fleet",
      `*Project ID:* ${PROJECT_ID.toString()}`,
      `*Subscription:* ${SUBSCRIPTION_ID}`,
      `*Invoice:* ${RENEWAL_INVOICE_ID}`,
      "*Renewal Total:* $76800\u00A0USD",
      "*Paid for the Period Now Ending:* $4800\u00A0USD",
      "*Error:* An unknown error occurred. Stripe is unavailable.",
      "Stripe will finalize and charge this invoice about an hour after it was created. Hold or correct it in Stripe by hand before then.",
    ]);
  });

  it("a hold Stripe refuses with something that is not an Error is still told", async () => {
    stripe.invoices.update.mockRejectedValue("socket hang up" as never);

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expect(errorMessages()[0]).toContain(": socket hang up");
    expect(shownLines(onlyPostedMessage().text)).toContain(
      "*Error:* socket hang up",
    );
  });

  it("when Stripe cannot list the period's payments, the renewal is not checked, and that is logged", async () => {
    stripe.invoices.list.mockRejectedValue(
      new Error("Request rate limit exceeded") as never,
    );

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Failed);

    expect(stripe.invoices.update).not.toHaveBeenCalled();
    expect(post).not.toHaveBeenCalled();
    expect(errorLog).toHaveBeenCalledTimes(1);

    const [message, attributes] = errorLog.mock.calls[0]!;

    expect(message).toBe(
      `[Renewal Hold] Could not read what subscription ${SUBSCRIPTION_ID} paid before its renewal invoice ${RENEWAL_INVOICE_ID}, so the renewal was not checked and Stripe will charge it as raised: Error: Request rate limit exceeded`,
    );
    expect(attributes).toEqual({
      stripeCustomerId: CUSTOMER_ID,
      stripeSubscriptionId: SUBSCRIPTION_ID,
      stripeInvoiceId: RENEWAL_INVOICE_ID,
      currency: "USD",
      renewalTotal: 76800,
    });
  });

  it("a listing that fails on a later page is not judged on the pages before it", async () => {
    stripe.invoices.list
      .mockResolvedValueOnce(
        page([paidInvoice({ id: "in_page_1", total: 100 })], true) as never,
      )
      .mockRejectedValueOnce(new Error("socket hang up") as never);

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expect(stripe.invoices.update).not.toHaveBeenCalled();
    expect(errorMessages()).toHaveLength(1);
    expect(errorMessages()[0]).toContain("so the renewal was not checked");
  });

  it("a project that cannot be looked up does not stop the hold or the message", async () => {
    findProject.mockRejectedValue(new Error("database is down") as never);

    await renewalHold.review(invoiceEvent(renewalDraft()));

    expectHeld();
    expect(errorMessages()).toEqual([
      `[Renewal Hold] Could not find the project of Stripe customer ${CUSTOMER_ID}: Error: database is down`,
      expect.stringContaining(`Held renewal invoice ${RENEWAL_INVOICE_ID}`),
    ]);
    expect(errorLog.mock.calls[1]![1]).not.toHaveProperty("projectId");

    const lines: Array<string> = shownLines(onlyPostedMessage().text);

    expect(lines).toContain("*Project Name:* N/A");
    expect(lines).toContain("*Project ID:* N/A");
  });

  it("a Slack message that cannot be written is logged, and the invoice stays held", async () => {
    jest
      .spyOn(OperatorSlackNotice, "getRenewalInvoiceHoldText")
      .mockImplementation((): string => {
        throw new Error("could not write it");
      });

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Held);

    expectHeld();
    expect(post).not.toHaveBeenCalled();
    expect(errorMessages()[1]).toBe(
      `[Renewal Hold] Could not write the Slack message for renewal invoice ${RENEWAL_INVOICE_ID}: Error: could not write it`,
    );
  });

  it("an event it cannot read is logged, never thrown", async () => {
    const unreadable: Stripe.Event = {
      id: "evt_unreadable",
      type: "invoice.created",
      get data(): never {
        throw new Error("cannot read the payload");
      },
    } as unknown as Stripe.Event;

    await expect(renewalHold.review(unreadable)).resolves.toBe(
      RenewalReviewOutcome.Failed,
    );

    expect(stripe.invoices.update).not.toHaveBeenCalled();
    expect(errorMessages()).toEqual([
      "[Renewal Hold] Could not review Stripe event evt_unreadable (invoice.created): Error: cannot read the payload",
    ]);
  });
});

describe("what a review comes to, for the webhook's own count", () => {
  it("held: the renewal drafted at $76,800", async () => {
    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Held);
  });

  it("passed: an ordinary renewal", async () => {
    await expect(
      renewalHold.review(
        invoiceEvent(renewalDraft({ total: AGREED_TOTAL_IN_CENTS })),
      ),
    ).resolves.toBe(RenewalReviewOutcome.Passed);
  });

  it("passed: a first renewal, with nothing to compare with", async () => {
    stripe.invoices.list.mockResolvedValue(page([]) as never);

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Passed);
  });

  it("ignored: an invoice that is not a renewal, and another event", async () => {
    await expect(
      renewalHold.review(
        invoiceEvent(renewalDraft({ billing_reason: "subscription_update" })),
      ),
    ).resolves.toBe(RenewalReviewOutcome.Ignored);

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft(), "invoice.finalized")),
    ).resolves.toBe(RenewalReviewOutcome.Ignored);
  });

  it("failed: the period's payments could not be read", async () => {
    stripe.invoices.list.mockRejectedValue(
      new Error("socket hang up") as never,
    );

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Failed);
  });

  it("failed: Stripe refused the hold", async () => {
    stripe.invoices.update.mockRejectedValue(
      new Error("Stripe is unavailable") as never,
    );

    await expect(
      renewalHold.review(invoiceEvent(renewalDraft())),
    ).resolves.toBe(RenewalReviewOutcome.Failed);
  });
});

describe("getRenewalDraft", () => {
  it("reads what the hold needs off the event", () => {
    const draft: RenewalDraft | null = RenewalInvoiceHold.getRenewalDraft(
      invoiceEvent(renewalDraft({ currency: "USD" })),
    );

    expect(draft).toEqual({
      invoiceId: RENEWAL_INVOICE_ID,
      subscriptionId: SUBSCRIPTION_ID,
      customerId: CUSTOMER_ID,
      customerName: CUSTOMER_NAME,
      currency: "usd",
      total: DRAFTED_TOTAL_IN_CENTS,
      periodStart: PERIOD_START,
    });
  });
});

describe("the Stripe dashboard setup the docs ask for", () => {
  const docs: string = fs.readFileSync(
    path.resolve(
      __dirname,
      "../../../../Docs/analytics/marketing-event-webhooks.md",
    ),
    "utf8",
  );

  it("is invoice.created", () => {
    expect(RENEWAL_HOLD_STRIPE_WEBHOOK_EVENTS).toEqual(["invoice.created"]);
  });

  it("names every webhook event the hold reads in the table of events to tick", () => {
    /*
     * Stripe sends an endpoint only the event types ticked on it, and only a
     * maintainer can tick them. An event missing from the table is one
     * nobody will tick, and no renewal is ever held.
     */
    for (const stripeEventType of RENEWAL_HOLD_STRIPE_WEBHOOK_EVENTS) {
      expect(docs).toMatch(
        new RegExp(`^\\| \`${stripeEventType.replace(".", "\\.")}\` `, "m"),
      );
    }
  });

  it("states the rule the code applies", () => {
    expect(docs).toContain(
      "**more than twice that, and at least $1,000 more**",
    );
  });
});
