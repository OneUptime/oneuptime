import { NotificationSlackWebhookOnSubscriptionUpdate } from "Common/Server/EnvironmentConfig";
import Project from "Common/Models/DatabaseModels/Project";
import ProjectService from "Common/Server/Services/ProjectService";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import OperatorSlackNotice from "Common/Server/Utils/OperatorSlackNotice";
import Stripe from "stripe";
import BillingMarketingEvents from "./BillingMarketingEvents";

/*
 * The Stripe webhook event the hold is read from. It has to be ticked on
 * OneUptime Cloud's webhook endpoint in the Stripe dashboard (Developers >
 * Webhooks), next to invoice.finalized and the marketing events
 * (MARKETING_STRIPE_WEBHOOK_EVENTS): Stripe sends an endpoint only the
 * events it was set up with, nothing in this repository can change that,
 * and until invoice.created is ticked no renewal is ever held.
 */
export const RENEWAL_HOLD_STRIPE_WEBHOOK_EVENTS: ReadonlyArray<string> = [
  "invoice.created",
];

/*
 * The rule. A renewal invoice is held when its total is MORE than this many
 * times what its subscription paid for the period that is ending...
 */
export const RENEWAL_HOLD_MINIMUM_RATIO: number = 2;

/*
 * ...AND at least this much more than that, in the main unit of the
 * invoice's currency. OneUptime Cloud bills in US dollars, so $1,000:
 * a $49 plan doubling is not worth stopping a renewal for.
 */
export const RENEWAL_HOLD_MINIMUM_INCREASE: number = 1000;

// The note the hold leaves on the invoice, for whoever opens it in Stripe.
export const RENEWAL_HOLD_METADATA_KEY: string = "oneuptime_renewal_hold";

/*
 * How long before the start of the period that is ending a payment still
 * counts toward it. Stripe raises the renewal that opened the period at its
 * start or just after, never a day before.
 */
const PERIOD_START_GRACE_IN_SECONDS: number = 24 * 60 * 60;

const INVOICE_PAGE_SIZE: number = 100;

// Bounds the listing: 1,000 paid invoices of one subscription in one period.
const MAX_LIST_PAGES: number = 10;

// What reviewing an event came to.
export enum RenewalReviewOutcome {
  // Not a renewal draft the hold looks at: Stripe was asked nothing.
  Ignored = "ignored",
  // A renewal inside the rule, or with nothing to compare it with: left to Stripe.
  Passed = "passed",
  // Held for review.
  Held = "held",
  /*
   * Something failed: the period's payments could not be read, Stripe
   * refused the hold, or the event could not be read. Logged, and told to
   * the team when the hold itself was refused.
   */
  Failed = "failed",
}

// A renewal draft an invoice.created event is about, as the hold reads it.
export interface RenewalDraft {
  invoiceId: string;
  subscriptionId: string;
  customerId: string | null;
  customerName: string | null;
  // Lower case, as Stripe names it: "usd".
  currency: string;
  // In the currency's smallest unit, as Stripe counts: 7680000 for $76,800.
  total: number;
  // When the period that is ending began (unix seconds), or 0 if unknown.
  periodStart: number;
}

/*
 * A safety net for OneUptime Cloud's Stripe renewals. When Stripe raises a
 * subscription's renewal invoice (invoice.created, billing reason
 * subscription_cycle, still a draft) and the invoice comes to far more than
 * the subscription paid for the period that is ending, the draft is held:
 * auto_advance is set to false, so Stripe neither finalizes nor charges it
 * until a person has looked at it. The OneUptime team is told - an error log
 * with the customer, subscription, invoice and both amounts as attributes,
 * and a message to the operator's subscription-update Slack channel
 * (NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE) when one is set.
 *
 * Why: a customer's annual renewal was drafted at $76,800 instead of the
 * agreed $4,800 - a hand-set price per seat multiplied by the seats a seat
 * sync had written onto the subscription - and Stripe finalized and charged
 * it an hour later.
 *
 * The rule, all of it:
 *
 *   held  when  total > RENEWAL_HOLD_MINIMUM_RATIO (2) x paid
 *         and   total - paid >= RENEWAL_HOLD_MINIMUM_INCREASE ($1,000)
 *
 * where `total` is the renewal draft's total and `paid` is what the
 * subscription's paid invoices from the period that is ending came to: the
 * renewal that opened the period and anything invoiced since, such as the
 * seats added part-way through it, which OneUptime invoices straight away
 * (StripeBillingProvider.changeQuantity). Counting those keeps a team that
 * grew during the year, and already paid for the seats it added, from being
 * held when it renews at its new size. Only invoices that came to more than
 * nothing count, so a credit from a downgrade never makes the period look
 * cheaper than it was.
 *
 * Left untouched, with no call to Stripe at all: every other event, every
 * invoice that is not a renewal (a subscription's first invoice, a plan or
 * seat change, a one-off charge), a renewal that is no longer a draft or
 * that somebody already set not to advance. Left untouched after reading
 * the period's payments: a renewal whose subscription paid nothing for the
 * period that is ending - its first renewal, such as the one that ends a
 * free trial - because there is nothing to compare it with, and every
 * renewal inside the rule.
 *
 * Stripe finalizes a renewal draft about an hour after this webhook is
 * answered, so the webhook waits for the hold (StripeBillingProvider
 * .handleWebhookEvent). Nothing here throws: a failure is logged, and the
 * webhook is still answered - an answer Stripe never gets would hold back
 * every renewal for up to three days. When reading the period's payments
 * fails the renewal is not checked and the error is logged; when the hold
 * itself fails, the team is told the invoice could NOT be held, so that
 * somebody stops it by hand before Stripe charges it.
 *
 * Nothing is stored. Stripe sending the event again holds the invoice again,
 * which changes nothing, and tells the team again.
 */
export default class RenewalInvoiceHold {
  private stripe: Stripe;

  public constructor(stripe: Stripe) {
    this.stripe = stripe;
  }

  // Never throws.
  public async review(event: Stripe.Event): Promise<RenewalReviewOutcome> {
    try {
      return await this.reviewEvent(event);
    } catch (err) {
      logger.error(
        `[Renewal Hold] Could not review Stripe event ${event?.id} (${event?.type}): ${err}`,
      );
      return RenewalReviewOutcome.Failed;
    }
  }

  private async reviewEvent(
    event: Stripe.Event,
  ): Promise<RenewalReviewOutcome> {
    const renewal: RenewalDraft | null =
      RenewalInvoiceHold.getRenewalDraft(event);

    if (!renewal) {
      return RenewalReviewOutcome.Ignored;
    }

    let paidForEndingPeriod: number;

    try {
      paidForEndingPeriod = await this.getPaidForEndingPeriod(renewal);
    } catch (err) {
      logger.error(
        `[Renewal Hold] Could not read what subscription ${renewal.subscriptionId} paid before its renewal invoice ${renewal.invoiceId}, so the renewal was not checked and Stripe will charge it as raised: ${err}`,
        RenewalInvoiceHold.getLogAttributes({
          renewal: renewal,
          paidForEndingPeriod: null,
        }),
      );
      return RenewalReviewOutcome.Failed;
    }

    if (
      !RenewalInvoiceHold.isOutsized({
        renewalTotal: renewal.total,
        paidForEndingPeriod: paidForEndingPeriod,
        currency: renewal.currency,
      })
    ) {
      logger.debug(
        `[Renewal Hold] Renewal invoice ${renewal.invoiceId} of subscription ${renewal.subscriptionId} comes to ${BillingMarketingEvents.toMajorUnits(
          renewal.total,
          renewal.currency,
        )} ${renewal.currency.toUpperCase()} against ${BillingMarketingEvents.toMajorUnits(
          paidForEndingPeriod,
          renewal.currency,
        )} paid for the period now ending: not held`,
      );
      return RenewalReviewOutcome.Passed;
    }

    return await this.hold({
      renewal: renewal,
      paidForEndingPeriod: paidForEndingPeriod,
    });
  }

  /*
   * Sets the draft not to advance, then tells the team whether that worked.
   * The note in its metadata says why, to whoever opens it in Stripe.
   */
  private async hold(data: {
    renewal: RenewalDraft;
    paidForEndingPeriod: number;
  }): Promise<RenewalReviewOutcome> {
    const renewal: RenewalDraft = data.renewal;
    const customer: string = renewal.customerId || "unknown";
    const currency: string = renewal.currency.toUpperCase();
    const renewalTotal: number = BillingMarketingEvents.toMajorUnits(
      renewal.total,
      renewal.currency,
    );
    const paidForEndingPeriod: number = BillingMarketingEvents.toMajorUnits(
      data.paidForEndingPeriod,
      renewal.currency,
    );

    let holdError: string | null = null;

    try {
      await this.stripe.invoices.update(renewal.invoiceId, {
        auto_advance: false,
        metadata: {
          [RENEWAL_HOLD_METADATA_KEY]: `Held by OneUptime for review: ${renewalTotal} ${currency} is more than ${RENEWAL_HOLD_MINIMUM_RATIO} times the ${paidForEndingPeriod} ${currency} the subscription paid for the period now ending.`,
        },
      });
    } catch (err) {
      holdError = RenewalInvoiceHold.describeError(err);
    }

    const project: Project | null = await this.findProject(renewal.customerId);

    const logAttributes: LogAttributes = {
      ...RenewalInvoiceHold.getLogAttributes({
        renewal: renewal,
        paidForEndingPeriod: data.paidForEndingPeriod,
      }),
      ...(project?.id ? { projectId: project.id.toString() } : {}),
      renewalHold: holdError === null ? "held" : "failed",
    };

    if (holdError === null) {
      logger.error(
        `[Renewal Hold] Held renewal invoice ${renewal.invoiceId} of subscription ${renewal.subscriptionId} (Stripe customer ${customer}) for review: it comes to ${renewalTotal} ${currency}, more than ${RENEWAL_HOLD_MINIMUM_RATIO} times the ${paidForEndingPeriod} ${currency} the subscription paid for the period now ending. Stripe will not finalize or charge it until somebody reviews it in Stripe.`,
        logAttributes,
      );
    } else {
      logger.error(
        `[Renewal Hold] Could not hold renewal invoice ${renewal.invoiceId} of subscription ${renewal.subscriptionId} (Stripe customer ${customer}) for review: it comes to ${renewalTotal} ${currency}, more than ${RENEWAL_HOLD_MINIMUM_RATIO} times the ${paidForEndingPeriod} ${currency} the subscription paid for the period now ending, and Stripe will finalize and charge it about an hour after it was created unless somebody stops it: ${holdError}`,
        logAttributes,
      );
    }

    this.tellOperator({
      renewal: renewal,
      project: project,
      renewalTotal: renewalTotal,
      paidForEndingPeriod: paidForEndingPeriod,
      holdError: holdError,
      logAttributes: logAttributes,
    });

    return holdError === null
      ? RenewalReviewOutcome.Held
      : RenewalReviewOutcome.Failed;
  }

  /*
   * The message to the operator's subscription-update Slack channel, when
   * one is set. Not waited for: SlackUtil retries with backoff and sets no
   * timeout, and a webhook Stripe sees no answer to is sent again.
   * Everything the message says is in the error log already. Posting never
   * throws (OperatorSlackNotice.post); writing the message is kept from
   * throwing here too.
   */
  private tellOperator(data: {
    renewal: RenewalDraft;
    project: Project | null;
    // In the currency's main unit.
    renewalTotal: number;
    paidForEndingPeriod: number;
    holdError: string | null;
    logAttributes: LogAttributes;
  }): void {
    if (!NotificationSlackWebhookOnSubscriptionUpdate) {
      return;
    }

    const renewal: RenewalDraft = data.renewal;

    try {
      void OperatorSlackNotice.post({
        webhookUrl: NotificationSlackWebhookOnSubscriptionUpdate,
        text: OperatorSlackNotice.getRenewalInvoiceHoldText({
          isHeld: data.holdError === null,
          customerId: renewal.customerId || "N/A",
          customerName: renewal.customerName,
          project: data.project,
          subscriptionId: renewal.subscriptionId,
          invoiceId: renewal.invoiceId,
          currency: renewal.currency,
          renewalTotal: data.renewalTotal,
          paidForEndingPeriod: data.paidForEndingPeriod,
          ...(data.holdError === null ? {} : { holdError: data.holdError }),
        }),
        about:
          data.holdError === null
            ? "a renewal invoice held for review"
            : "a renewal invoice that could not be held for review",
        projectId: data.project?.id || null,
      });
    } catch (err) {
      logger.error(
        `[Renewal Hold] Could not write the Slack message for renewal invoice ${renewal.invoiceId}: ${err}`,
        data.logAttributes,
      );
    }
  }

  /*
   * What the subscription's paid invoices from the period that is ending
   * came to, in the currency's smallest unit: those raised since the period
   * began (with a day's grace), in the renewal's currency, each counted when
   * it came to more than nothing. The renewal itself is a draft, so it is
   * never among them.
   */
  private async getPaidForEndingPeriod(renewal: RenewalDraft): Promise<number> {
    const since: number =
      renewal.periodStart > 0
        ? Math.max(0, renewal.periodStart - PERIOD_START_GRACE_IN_SECONDS)
        : 0;

    let paid: number = 0;
    let startingAfter: string | undefined = undefined;

    for (let page: number = 0; page < MAX_LIST_PAGES; page++) {
      const invoices: Stripe.ApiList<Stripe.Invoice> =
        await this.stripe.invoices.list({
          subscription: renewal.subscriptionId,
          status: "paid",
          limit: INVOICE_PAGE_SIZE,
          ...(since > 0 ? { created: { gte: since } } : {}),
          ...(startingAfter ? { starting_after: startingAfter } : {}),
        });

      for (const invoice of invoices?.data || []) {
        if (
          invoice.id === renewal.invoiceId ||
          (invoice.currency || "").toLowerCase() !== renewal.currency ||
          typeof invoice.total !== "number" ||
          !(invoice.total > 0)
        ) {
          continue;
        }

        paid += invoice.total;
      }

      const lastInvoice: Stripe.Invoice | undefined =
        invoices?.data?.[invoices.data.length - 1];

      if (!invoices?.has_more || !lastInvoice?.id) {
        break;
      }

      startingAfter = lastInvoice.id;
    }

    return paid;
  }

  // The project billed through the customer, for the message. Never throws.
  private async findProject(
    customerId: string | null,
  ): Promise<Project | null> {
    if (!customerId) {
      return null;
    }

    try {
      return await ProjectService.findOneBy({
        query: {
          paymentProviderCustomerId: customerId,
        },
        select: {
          _id: true,
          name: true,
        },
        props: {
          isRoot: true,
        },
      });
    } catch (err) {
      logger.error(
        `[Renewal Hold] Could not find the project of Stripe customer ${customerId}: ${err}`,
        { stripeCustomerId: customerId } as LogAttributes,
      );
      return null;
    }
  }

  /*
   * The rule (see the class). Amounts are in the currency's smallest unit;
   * a subscription that paid nothing for the period has nothing to compare
   * its renewal with, so the renewal is never outsized.
   */
  public static isOutsized(data: {
    renewalTotal: number;
    paidForEndingPeriod: number;
    currency: string;
  }): boolean {
    if (
      !Number.isFinite(data.renewalTotal) ||
      !Number.isFinite(data.paidForEndingPeriod) ||
      !(data.paidForEndingPeriod > 0)
    ) {
      return false;
    }

    if (
      !(
        data.renewalTotal >
        data.paidForEndingPeriod * RENEWAL_HOLD_MINIMUM_RATIO
      )
    ) {
      return false;
    }

    return (
      BillingMarketingEvents.toMajorUnits(
        data.renewalTotal - data.paidForEndingPeriod,
        data.currency,
      ) >= RENEWAL_HOLD_MINIMUM_INCREASE
    );
  }

  /*
   * The renewal draft an event is about, or null when there is nothing to
   * hold: another event, an invoice that is not a renewal, one that is no
   * longer a draft or is already set not to advance, one with nothing to
   * charge or no subscription.
   */
  public static getRenewalDraft(event: Stripe.Event): RenewalDraft | null {
    if (event?.type !== "invoice.created") {
      return null;
    }

    const invoice: Stripe.Invoice | undefined = event.data?.object as
      | Stripe.Invoice
      | undefined;

    if (
      !invoice ||
      invoice.billing_reason !== "subscription_cycle" ||
      invoice.status !== "draft" ||
      invoice.auto_advance === false ||
      !invoice.id ||
      typeof invoice.total !== "number" ||
      !(invoice.total > 0)
    ) {
      return null;
    }

    const subscriptionId: string | null =
      RenewalInvoiceHold.getSubscriptionId(invoice);

    if (!subscriptionId) {
      return null;
    }

    return {
      invoiceId: invoice.id,
      subscriptionId: subscriptionId,
      customerId: RenewalInvoiceHold.getId(invoice.customer),
      customerName: RenewalInvoiceHold.getCustomerName(invoice),
      currency: (invoice.currency || "usd").toLowerCase(),
      total: invoice.total,
      periodStart:
        typeof invoice.period_start === "number" && invoice.period_start > 0
          ? invoice.period_start
          : 0,
    };
  }

  /*
   * The invoice's subscription. Stripe renders a webhook in the webhook
   * endpoint's API version, and versions since 2025-03-31 carry it under
   * parent.subscription_details rather than on the invoice, so both are read.
   */
  private static getSubscriptionId(invoice: Stripe.Invoice): string | null {
    const fromParent: string | { id?: string } | null | undefined = (
      invoice as unknown as {
        parent?: {
          subscription_details?: {
            subscription?: string | { id?: string } | null;
          } | null;
        } | null;
      }
    ).parent?.subscription_details?.subscription;

    return (
      RenewalInvoiceHold.getId(invoice.subscription) ||
      RenewalInvoiceHold.getId(fromParent)
    );
  }

  private static getCustomerName(invoice: Stripe.Invoice): string | null {
    if (invoice.customer_name) {
      return invoice.customer_name;
    }

    const customer: unknown = invoice.customer;

    if (customer && typeof customer === "object") {
      const name: unknown = (customer as { name?: unknown }).name;

      if (typeof name === "string" && name) {
        return name;
      }
    }

    return null;
  }

  private static getId(
    value: string | { id?: string | null | undefined } | null | undefined,
  ): string | null {
    if (!value) {
      return null;
    }

    if (typeof value === "string") {
      return value;
    }

    return typeof value.id === "string" && value.id ? value.id : null;
  }

  private static getLogAttributes(data: {
    renewal: RenewalDraft;
    paidForEndingPeriod: number | null;
  }): LogAttributes {
    return {
      ...(data.renewal.customerId
        ? { stripeCustomerId: data.renewal.customerId }
        : {}),
      stripeSubscriptionId: data.renewal.subscriptionId,
      stripeInvoiceId: data.renewal.invoiceId,
      currency: data.renewal.currency.toUpperCase(),
      renewalTotal: BillingMarketingEvents.toMajorUnits(
        data.renewal.total,
        data.renewal.currency,
      ),
      ...(data.paidForEndingPeriod === null
        ? {}
        : {
            paidForEndingPeriod: BillingMarketingEvents.toMajorUnits(
              data.paidForEndingPeriod,
              data.renewal.currency,
            ),
          }),
    } as LogAttributes;
  }

  private static describeError(err: unknown): string {
    if (err instanceof Error && err.message) {
      return err.message;
    }

    return String(err);
  }
}
