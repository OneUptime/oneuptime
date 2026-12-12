import {
  BillingPrivateKey,
  BillingWebhookSecret,
  IsBillingEnabled,
  DashboardClientUrl,
} from "Common/Server/EnvironmentConfig";
import Project from "Common/Models/DatabaseModels/Project";
import BillingProvider, {
  Coupon,
  Invoice,
  MAX_TRIAL_LENGTH_IN_DAYS,
  MeteredUsageWriteOptions,
  PaymentIntentState,
  PaymentMethod,
  SubscriptionItem,
} from "Common/Server/Types/Billing/BillingProvider";
import ServerMeteredPlan from "Common/Server/Types/Billing/MeteredPlan/ServerMeteredPlan";
import Errors from "Common/Server/Utils/Errors";
import logger, { LogAttributes } from "Common/Server/Utils/Logger";
import MailService from "Common/Server/Services/MailService";
import ProjectService from "Common/Server/Services/ProjectService";
import SubscriptionPlan from "Common/Types/Billing/SubscriptionPlan";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "Common/Types/Billing/SubscriptionStatus";
import OneUptimeDate from "Common/Types/Date";
import Dictionary from "Common/Types/Dictionary";
import Email from "Common/Types/Email";
import EmailTemplateType from "Common/Types/Email/EmailTemplateType";
import APIException from "Common/Types/Exception/ApiException";
import BadDataException from "Common/Types/Exception/BadDataException";
import Exception from "Common/Types/Exception/Exception";
import ServiceUnavailableException from "Common/Types/Exception/ServiceUnavailableException";
import UsageWriteOutcomeUnknownException from "Common/Types/Exception/UsageWriteOutcomeUnknownException";
import ObjectID from "Common/Types/ObjectID";
import Sleep from "Common/Types/Sleep";
import RetryAfter from "Common/Utils/RetryAfter";
import Stripe from "stripe";
import CaptureSpan from "Common/Server/Utils/Telemetry/CaptureSpan";
import Telemetry from "Common/Server/Utils/Telemetry";
import AppMetrics from "Common/Server/Utils/Telemetry/AppMetrics";
import PayAsYouGoBillingService from "Common/Server/Services/PayAsYouGoBillingService";
import BillingMarketingEvents from "./BillingMarketingEvents";
import SubscriptionStatusSync, {
  SubscriptionStatusSyncResult,
} from "./SubscriptionStatusSync";
import {
  SubscriptionStatusCursorMissingError,
  type SubscriptionStatusPage,
} from "./SubscriptionStatusReconciliation";

/*
 * OneUptime Cloud's payment provider: Stripe. Core's BillingService hands it
 * every call that reads or changes a payment provider's records
 * (EnterpriseEdition.getBillingProvider), and the Billing area builds it only
 * with billing on (Index.ts), so a self-hosted installation never builds a
 * Stripe client. What core answers itself - whether billing is on, whether a
 * subscription status is active, the metered price ids - stays in
 * BillingService.
 */

export const METERED_BILLING_START_METADATA_KEY: string =
  "oneuptime_pay_as_you_go_started_at";

/*
 * How long to wait before trying a cancel again, per retry.
 *
 * The errors that lose a cancel - a rate limit, a dropped connection, a
 * transient 5xx - are the ones a second attempt fixes, and a cancel that never
 * lands leaves an open subscription nothing in OneUptime points at any more.
 * Kept short and finite because this runs inside the plan change request.
 */
const CANCEL_RETRY_DELAYS_IN_MS: Array<number> = [1000, 3000];

const PAYMENT_METHOD_TYPES: Array<Stripe.PaymentMethodListParams.Type> = [
  "card",
  "sepa_debit",
  "us_bank_account",
  "bacs_debit",
];

/*
 * The Stripe events that add or remove one of a customer's payment methods.
 * Each has its project's kept answer to "has it a payment method?" read
 * again (PayAsYouGoBillingService.refreshKeptPaymentMethod), so a card added
 * or removed in Stripe's own dashboard is honoured by every server at once
 * rather than when the kept answer ages out (#12353). Stripe sends only the
 * events ticked on the endpoint: the docs list these
 * (Docs/analytics/marketing-event-webhooks.md), and a test fails if one is
 * missing there.
 */
export const PAYMENT_METHOD_STRIPE_WEBHOOK_EVENTS: ReadonlyArray<string> = [
  "payment_method.attached",
  "payment_method.detached",
];
/*
 * Four attempts spread over 1s+2s+4s was the whole budget, and CI showed it
 * spent: every failing read took 9-10s and then 500'd, which is this ladder
 * running out while Stripe was still rate-limiting. One more attempt roughly
 * doubles the window without making a user-facing request pathological.
 */
const PAYMENT_READ_MAX_RETRIES: number = 4;

// Ceiling for a single wait, so a large Retry-After cannot hang the request.
const PAYMENT_READ_MAX_RETRY_DELAY_IN_MS: number = 8000;

/*
 * stripe-node defaults maxNetworkRetries to 0, so out of the box a dropped
 * socket, a 409, a Stripe-side 5xx, or a 400 that Stripe itself marks retryable
 * with `Stripe-Should-Retry: true` (lock_timeout is the common one) is not
 * retried at all - it surfaces as a raw StripeError, which is not an
 * OneUptime Exception, so the express handler answers an opaque
 * 500 {"error":"Server Error"}. That is a user-visible failure of the billing
 * page on a single upstream hiccup. The SDK's own retry generates an
 * idempotency key per attempt, so it is safe for writes as well as reads.
 *
 * It does NOT cover a plain 429: stripe-node's _shouldRetry
 * (node_modules/stripe/lib/StripeResource.js) retries connection-closed codes,
 * 409 and >=500 only. Rate limits are handled by readPaymentProvider's own
 * ladder and, more importantly, by not making the calls in the first place.
 */
const STRIPE_MAX_NETWORK_RETRIES: number = 2;

/*
 * The SDK default is 80s. A request holding a worker for 80s on a hung socket
 * outlives every caller that waits on it, so fail fast enough to retry.
 */
const STRIPE_REQUEST_TIMEOUT_IN_MS: number = 20000;

/*
 * Node's socket-level failures, which reach us with no HTTP status. Mirrors
 * stripe-node's own CONNECTION_CLOSED_ERROR_CODES plus the timeout cases.
 */
const RETRYABLE_CONNECTION_ERROR_CODES: Array<string> = [
  "ECONNRESET",
  "EPIPE",
  "ETIMEDOUT",
  "ECONNREFUSED",
  "EAI_AGAIN",
  "ENOTFOUND",
];

/*
 * Stripe's refusal to charge an invoice while its PaymentIntent is waiting on
 * the cardholder. Another card cannot help anywhere: the invoice already has a
 * payment in flight, and a second charge would be a second debit.
 */
const INVOICE_REQUIRES_ACTION_ERROR_CODE: string =
  "invoice_payment_intent_requires_action";

/*
 * Stripe declines that mean "the card is fine, the cardholder has to
 * authenticate". They arrive as a StripeCardError. Whether a backup card
 * should be charged instead depends on who is watching - see
 * canRetryWithDifferentPaymentMethod.
 */
const AUTHENTICATION_REQUIRED_ERROR_CODES: Array<string> = [
  "authentication_required",
];

/*
 * Subscriptions that will never raise another invoice. Their payment method
 * is irrelevant, and Stripe refuses updates to a canceled subscription.
 */
const FINISHED_SUBSCRIPTION_STATUSES: Array<Stripe.Subscription.Status> = [
  "canceled",
  "incomplete_expired",
];

/*
 * Statuses where Stripe refuses a default_payment_method update outright.
 *
 * An `incomplete` subscription is one whose very first invoice has not been
 * paid; the API reference is explicit that such a subscription "can only have
 * metadata and default_source updated", and answers anything else with a 400.
 * Attempting it would fail the whole repair for the customer whose pin we are
 * trying to clear, so the pin is left where it is: within 23 hours the
 * subscription either becomes active - and the next card change syncs it - or
 * turns into incomplete_expired, with its open invoice voided and no further
 * invoice ever raised. default_source is still cleared, because Stripe allows
 * that one even here.
 */
const STATUSES_REFUSING_PAYMENT_METHOD_UPDATE: Array<Stripe.Subscription.Status> =
  ["incomplete"];

/*
 * Default footer printed on Stripe PDF invoices so metered telemetry line items
 * billed in $0.01 units are self-explanatory and point straight to the in-app
 * Usage & Budgets page.
 */
export const DEFAULT_STRIPE_INVOICE_FOOTER: string =
  "Telemetry ingest is billed in $0.01 units based on GB ingested and retention days (pro-rated from $0.10/GB for 15-day retention, 7-day minimum). View daily usage by service or host and set daily ingestion caps in Project Settings > Telemetry & APM > Usage.";

/*
 * Retired flat-rate (licensed) Profiles Ingest Stripe prices created before
 * Profiles moved to legacy usage-based (metered) prices. Existing metered
 * subscriptions still carrying one of these items get a flat $0.01/month
 * charge even with zero usage and fail createUsageRecord; strip it without
 * proration whenever we touch the subscription.
 */
export const RETIRED_LICENSED_METERED_PRICE_IDS: ReadonlySet<string> =
  new Set<string>([
    "price_1TGwTDANuQdJ93r7s0jKRxaT", // Live Profiles Ingest (licensed)
    "price_1TGwUpANuQdJ93r7b9qxa5Se", // Test Profiles Ingest (licensed)
  ]);

export class StripeBillingProvider implements BillingProvider {
  private stripe: Stripe = new Stripe(BillingPrivateKey, {
    apiVersion: "2022-08-01",
    maxNetworkRetries: STRIPE_MAX_NETWORK_RETRIES,
    timeout: STRIPE_REQUEST_TIMEOUT_IN_MS,
  });

  private marketingEvents: BillingMarketingEvents = new BillingMarketingEvents(
    this.stripe,
  );

  // Keeps projects' subscription statuses in step with Stripe's webhook.
  private subscriptionStatusSync: SubscriptionStatusSync =
    new SubscriptionStatusSync(this);

  // returns billing id of the customer.
  @CaptureSpan()
  public async createCustomer(data: {
    name: string;
    id: ObjectID;
    email: Email;
  }): Promise<string> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }
    const customer: Stripe.Response<Stripe.Customer> =
      await this.stripe.customers.create({
        name: data.name,
        email: data.email.toString(),
        metadata: {
          id: data.id.toString(),
        },
        invoice_settings: {
          footer: DEFAULT_STRIPE_INVOICE_FOOTER,
        },
      });
    return customer.id;
  }

  @CaptureSpan()
  public async updateCustomerName(id: string, newName: string): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    await this.stripe.customers.update(id, { name: newName });
  }

  @CaptureSpan()
  public async updateCustomerBusinessDetails(
    id: string,
    businessDetails: string,
    countryCode?: string | null,
    financeAccountingEmail?: string | null,
    sendInvoicesByEmail?: boolean | null,
  ): Promise<void> {
    logger.debug(
      `[Invoice Email] updateCustomerBusinessDetails called - customerId: ${id}, sendInvoicesByEmail: ${sendInvoicesByEmail}`,
    );

    if (!this.isBillingEnabled()) {
      logger.debug(
        `[Invoice Email] Billing not enabled, skipping updateCustomerBusinessDetails for customer ${id}`,
      );
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }
    /*
     * Goal: Update Stripe Customer "Billing details" (address fields) rather than invoice footer.
     * We only have a single free-form textarea. We'll map:
     *   First non-empty line -> address.line1
     *   Second non-empty line (if any) and remaining (joined, truncated) -> address.line2
     * We also persist full text in metadata so we can reconstruct or improve parsing later.
     * NOTE: Because Stripe requires structured address, any city/state/postal/country detection
     * would be heuristic; we keep it simple unless we later add structured fields.
     */

    const lines: Array<string> = businessDetails
      .split(/\r?\n/)
      .map((l: string) => {
        return l.trim();
      })
      .filter((l: string) => {
        return l.length > 0;
      });

    let line1: string | undefined = undefined;
    let line2: string | undefined = undefined;

    if (lines && lines.length > 0) {
      const first: string = lines[0]!; // non-null
      line1 = first.substring(0, 200); // Stripe typical limit safeguard.
    }
    if (lines && lines.length > 1) {
      const rest: string = lines.slice(1).join(", ");
      line2 = rest.substring(0, 200);
    }

    /*
     * financeAccountingEmail may be a comma/semicolon-separated list. Parse the first
     * valid address for Stripe (which stores a single email), and keep the full list
     * in metadata so OneUptime can fan out invoice emails to every recipient.
     */
    const parsedEmails: Array<Email> = financeAccountingEmail
      ? (() => {
          try {
            return Email.parseList(financeAccountingEmail);
          } catch (err) {
            logger.error(
              `[Invoice Email] Failed to parse financeAccountingEmail for customer ${id}: ${err}`,
            );
            return [];
          }
        })()
      : [];

    const normalizedEmailList: string = parsedEmails
      .map((e: Email): string => {
        return e.toString();
      })
      .join(", ");

    const metadata: Record<string, string> = {
      business_details_full: businessDetails.substring(0, 5000),
    };
    if (normalizedEmailList) {
      metadata["finance_accounting_email"] = normalizedEmailList.substring(
        0,
        500,
      );
    } else {
      // Remove if cleared
      metadata["finance_accounting_email"] = "";
    }
    if (sendInvoicesByEmail !== undefined && sendInvoicesByEmail !== null) {
      metadata["send_invoices_by_email"] = sendInvoicesByEmail
        ? "true"
        : "false";
      logger.debug(
        `[Invoice Email] Setting send_invoices_by_email metadata to "${metadata["send_invoices_by_email"]}" for customer ${id}`,
      );
    }

    const updateParams: Stripe.CustomerUpdateParams = {
      metadata,
      address: {},
    };

    /*
     * Stripe's customer.email only accepts one address. Use the first parsed email;
     * the rest are delivered by OneUptime's own webhook-driven invoice email path.
     */
    if (parsedEmails.length > 0) {
      updateParams.email = parsedEmails[0]!.toString();
    }

    if (line1) {
      updateParams.address = updateParams.address || {};
      updateParams.address.line1 = line1;
    }
    if (line2) {
      updateParams.address = updateParams.address || {};
      updateParams.address.line2 = line2;
    }
    if (countryCode) {
      updateParams.address = updateParams.address || {};
      // Stripe expects uppercase 2-letter ISO code
      updateParams.address.country = countryCode.toUpperCase();
    }

    if (!line1 && !line2 && !countryCode) {
      // Clear address if empty details submitted.
      updateParams.address = {
        line1: "",
        line2: "",
      } as any;
    }

    logger.debug(
      `[Invoice Email] Updating Stripe customer ${id} with metadata: ${JSON.stringify(metadata)}`,
    );
    await this.stripe.customers.update(id, updateParams);
    logger.debug(`[Invoice Email] Successfully updated Stripe customer ${id}`);
  }

  @CaptureSpan()
  public async deleteCustomer(id: string): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    await this.stripe.customers.del(id);
  }

  public isBillingEnabled(): boolean {
    return IsBillingEnabled;
  }

  @CaptureSpan()
  public async subscribeToMeteredPlan(data: {
    projectId: ObjectID;
    customerId: string;
    serverMeteredPlans: Array<ServerMeteredPlan>;
    trialDate: Date | null;

    /*
     * Pins the subscription to one card, ahead of the customer's default, for
     * as long as the subscription lives. Leave it out unless that is really
     * wanted - see changePlan for the autopay failure a pin caused.
     */
    defaultPaymentMethodId?: string | undefined;
    promoCode?: string | undefined;
    metadata?: Dictionary<string> | undefined;
  }): Promise<{
    meteredSubscriptionId: string;
    trialEndsAt: Date | null;
  }> {
    /*
     * Only plans with a Stripe price can become subscription items. A plan
     * without one yet would make getPriceId throw and abort project
     * creation, so we skip them here - their usage still stages
     * into TelemetryUsageBilling and is pushed once the price ids exist.
     */
    const priceableMeteredPlans: Array<ServerMeteredPlan> =
      data.serverMeteredPlans.filter((plan: ServerMeteredPlan) => {
        return plan.hasPriceId();
      });

    const meteredPlanSubscriptionParams: Stripe.SubscriptionCreateParams = {
      customer: data.customerId,

      proration_behavior: "always_invoice",

      items: priceableMeteredPlans.map((item: ServerMeteredPlan) => {
        return {
          price: item.getPriceId(),
        };
      }),

      trial_end:
        data.trialDate && OneUptimeDate.isInTheFuture(data.trialDate)
          ? OneUptimeDate.toUnixTimestamp(data.trialDate)
          : "now",
    };

    if (data.promoCode) {
      meteredPlanSubscriptionParams.coupon = data.promoCode;
    }

    if (data.defaultPaymentMethodId) {
      meteredPlanSubscriptionParams.default_payment_method =
        data.defaultPaymentMethodId;
    }

    if (data.metadata) {
      meteredPlanSubscriptionParams.metadata = data.metadata;
    }

    // Create metered subscriptions
    const meteredSubscription: Stripe.Response<Stripe.Subscription> =
      await this.stripe.subscriptions.create(meteredPlanSubscriptionParams);

    for (const serverMeteredPlan of data.serverMeteredPlans) {
      await serverMeteredPlan.reportQuantityToBillingProvider(data.projectId, {
        meteredPlanSubscriptionId: meteredSubscription.id,
      });
    }

    return {
      meteredSubscriptionId: meteredSubscription.id,
      trialEndsAt: data.trialDate,
    };
  }

  @CaptureSpan()
  public async generateCouponCode(data: {
    name: string;
    metadata?: Dictionary<string> | undefined;
    percentOff: number;
    durationInMonths: number;
    maxRedemptions: number;
  }): Promise<string> {
    const coupon: Coupon = await this.stripe.coupons.create({
      name: data.name,
      percent_off: data.percentOff,
      duration: "repeating",
      duration_in_months: data.durationInMonths,
      max_redemptions: data.maxRedemptions,
      metadata: data.metadata || null,
    });

    return coupon.id;
  }

  @CaptureSpan()
  public async subscribeToPlan(data: {
    projectId: ObjectID;
    customerId: string;
    serverMeteredPlans: Array<ServerMeteredPlan>;
    plan: SubscriptionPlan;
    quantity: number;
    isYearly: boolean;
    trial: boolean | Date | undefined;

    // Pins both subscriptions to one card - see subscribeToMeteredPlan.
    defaultPaymentMethodId?: string | undefined;
    promoCode?: string | undefined;
  }): Promise<{
    subscriptionId: string;
    meteredSubscriptionId: string;
    trialEndsAt: Date | null;
  }> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    let trialDate: Date | null = null;

    if (typeof data.trial === "boolean") {
      if (data.trial) {
        trialDate = OneUptimeDate.getSomeDaysAfter(data.plan.getTrialPeriod());
      } else {
        trialDate = null;
      }
    } else if (data.trial instanceof Date) {
      trialDate = data.trial;
    }

    /*
     * A trial is live when its end date is still ahead of us - nothing else
     * decides it.
     *
     * The new plan's configured trial length is an input to how long a *fresh*
     * trial runs (the boolean branch above). It must not decide whether an
     * already-running trial handed over by changePlan survives: gating on it
     * meant a project that changed plan mid-trial onto a plan configured with
     * 0 trial days got trial_end "now", and Stripe invoiced the full plan on
     * the spot. That is the upgrade-during-trial charge customers reported.
     *
     * Same predicate as subscribeToMeteredPlan, so the flat-fee and the
     * metered subscription always end their trial on the same date.
     */
    const isTrialing: boolean = Boolean(
      trialDate && OneUptimeDate.isInTheFuture(trialDate),
    );

    const subscriptionId: string = await this.createFlatFeeSubscription({
      customerId: data.customerId,
      plan: data.plan,
      quantity: data.quantity,
      isYearly: data.isYearly,
      trialDate: isTrialing ? trialDate : null,
      defaultPaymentMethodId: data.defaultPaymentMethodId,
      promoCode: data.promoCode,
    });

    // Create metered subscriptions
    const meteredSubscription: {
      meteredSubscriptionId: string;
      trialEndsAt: Date | null;
    } = await this.subscribeToMeteredPlan({
      ...data,

      /*
       * The resolved trial, not the raw one: both subscriptions have to answer
       * "is this project trialing" the same way, or usage starts being invoiced
       * while the flat fee is still waived.
       */
      trialDate: isTrialing ? trialDate : null,
    });

    return {
      subscriptionId: subscriptionId,
      meteredSubscriptionId: meteredSubscription.meteredSubscriptionId,

      /*
       * Reported with the same predicate that built trial_end. Callers persist
       * this onto the project row, so a mismatch would leave the project
       * showing no trial while Stripe has the subscription trialing (or the
       * reverse) - and the project row is what gates the in-app trial banner.
       */
      trialEndsAt: isTrialing ? trialDate : null,
    };
  }

  /*
   * Creates the flat-fee subscription that carries the plan's price.
   *
   * Split out of subscribeToPlan so a plan change can rebuild the flat-fee
   * subscription on its own. The metered subscription is not part of a plan
   * change - it carries the usage already reported for the current period -
   * and is only ever rebuilt when it is itself dead.
   *
   * The trial is passed in already resolved. Whether one is running is the
   * caller's decision, and it has to be the same decision the metered
   * subscription is created with, or usage starts being invoiced while the
   * flat fee is still waived.
   */
  private async createFlatFeeSubscription(data: {
    customerId: string;
    plan: SubscriptionPlan;
    quantity: number;
    isYearly: boolean;
    trialDate: Date | null;

    // Pins the subscription to one card - see subscribeToMeteredPlan.
    defaultPaymentMethodId?: string | undefined;
    promoCode?: string | undefined;
    metadata?: Dictionary<string> | undefined;
  }): Promise<string> {
    const subscriptionParams: Stripe.SubscriptionCreateParams = {
      customer: data.customerId,

      items: [
        {
          price: data.isYearly
            ? data.plan.getYearlyPlanId()
            : data.plan.getMonthlyPlanId(),
          quantity: data.quantity,
        },
      ],

      proration_behavior: "always_invoice",

      // Same predicate as subscribeToMeteredPlan, so the pair trials together.
      trial_end:
        data.trialDate && OneUptimeDate.isInTheFuture(data.trialDate)
          ? OneUptimeDate.toUnixTimestamp(data.trialDate)
          : "now",
    };

    if (data.promoCode) {
      subscriptionParams.coupon = data.promoCode;
    }

    if (data.defaultPaymentMethodId) {
      subscriptionParams.default_payment_method = data.defaultPaymentMethodId;
    }

    if (data.metadata) {
      subscriptionParams.metadata = data.metadata;
    }

    const subscription: Stripe.Response<Stripe.Subscription> =
      await this.stripe.subscriptions.create(subscriptionParams);

    return subscription.id;
  }

  @CaptureSpan()
  public async changeQuantity(
    subscriptionId: string,
    quantity: number,
    planPriceId: string,
  ): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const subscription: Stripe.Response<Stripe.Subscription> =
      await this.stripe.subscriptions.retrieve(subscriptionId);

    if (!subscription) {
      throw new BadDataException(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);
    }
    if (subscription.status === "canceled") {
      // subscription is canceled.
      return;
    }

    const subscriptionItems: Array<SubscriptionItem> =
      subscription.items?.data || [];

    if (subscriptionItems.length === 0) {
      throw new BadDataException(
        Errors.BillingService.SUBSCRIPTION_ITEM_NOT_FOUND,
      );
    }

    /*
     * The seats go on the item that carries the plan's own price, never on
     * whichever item happens to come first.
     *
     * A subscription with no such item had its price replaced by hand - a
     * negotiated deal, such as a flat yearly fee for a block of seats. Its
     * quantity means whatever that deal says, not the number of people in
     * the project: a flat $4,800 entered as a per-unit price and synced to
     * 16 people renewed at $76,800. Leave it alone and say so, so the deal
     * can be adjusted by hand if the team outgrows it.
     */
    const subscriptionItem: SubscriptionItem | undefined =
      subscriptionItems.find((item: SubscriptionItem) => {
        return Boolean(item.id) && item.price?.id === planPriceId;
      });

    if (!subscriptionItem) {
      const itemsOnSubscription: string = subscriptionItems
        .map((item: SubscriptionItem) => {
          return `${item.price?.id || "no price"} x ${item.quantity ?? "?"}`;
        })
        .join(", ");

      logger.warn(
        `Seat sync skipped subscription ${subscriptionId}: none of its items (${itemsOnSubscription}) is on the plan price ${planPriceId}, so its price was set outside OneUptime. The project has ${quantity} seats now; change the subscription by hand if its deal should follow them.`,
        {
          subscriptionId: subscriptionId,
          planPriceId: planPriceId,
          seats: quantity,
        } as LogAttributes,
      );

      return;
    }

    // The seats are already what they should be: there is nothing to update.
    if (subscriptionItem.quantity === quantity) {
      return;
    }

    /*
     * One update, so the new quantity and the decision about invoicing it
     * cannot be separated. Updating the item first left its prorations
     * pending, and a second, empty update with "always_invoice" then
     * invoiced them - with nothing in either call asking whether the
     * subscription was still in its trial.
     *
     * A trialing subscription asks for no prorations, as a plan change
     * during a trial does (swapPlanPriceOnSubscription): seats added during
     * the trial are billed by the invoice that ends it, at the quantity the
     * subscription has then. Inviting a team mid-trial must not raise an
     * invoice - not even one for nothing, which is still mailed to a
     * customer who opted in to invoice emails.
     *
     * Outside a trial the added seats are prorated over the rest of the
     * billing period and invoiced straight away, so a seat is paid for from
     * the day it is added.
     */
    await this.stripe.subscriptions.update(subscriptionId, {
      items: [
        {
          id: subscriptionItem.id,
          quantity: quantity,
        },
      ],
      proration_behavior: this.isSubscriptionTrialing(subscription)
        ? "none"
        : "always_invoice",
    });
  }

  @CaptureSpan()
  public async addOrUpdateMeteredPricingOnSubscription(
    subscriptionId: string,
    serverMeteredPlan: ServerMeteredPlan,
    quantity: number,
    options?: MeteredUsageWriteOptions,
  ): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    /*
     * A plan without a Stripe price yet cannot be pushed
     * to a subscription - getPriceId would throw. Usage has already been staged
     * into TelemetryUsageBilling by the caller, so skipping here loses nothing;
     * the push happens once the price ids are created.
     */
    if (!serverMeteredPlan.hasPriceId()) {
      return;
    }

    // get subscription.
    const subscription: Stripe.Subscription = await this.getSubscription(
      subscriptionId.toString(),
    );

    if (!subscription) {
      throw new BadDataException(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);
    }

    // check if this pricing exists

    if (quantity > 0) {
      await PayAsYouGoBillingService.requireMeteredSubscriptionPayment(
        subscription,
        options,
      );
    }

    const pricingExists: boolean = subscription.items.data.some(
      (item: SubscriptionItem) => {
        return item.price?.id === serverMeteredPlan.getPriceId();
      },
    );

    if (pricingExists) {
      // update the quantity.
      const subscriptionItemId: string | undefined =
        subscription.items.data.find((item: SubscriptionItem) => {
          return item.price?.id === serverMeteredPlan.getPriceId();
        })?.id;

      if (!subscriptionItemId) {
        throw new BadDataException(
          Errors.BillingService.SUBSCRIPTION_ITEM_NOT_FOUND,
        );
      }

      /*
       * Each write waits its turn when the daily report paces its writes
       * (MeteredUsageWriteOptions.beforeUsageWrite); one made for a request
       * is never held back.
       */
      await options?.beforeUsageWrite?.();

      // use stripe usage based api to update the quantity.
      await this.createUsageRecord(
        subscriptionItemId,
        quantity,
        options?.idempotencyKey,
      );
    } else {
      // add the pricing.
      await options?.beforeUsageWrite?.();
      const subscriptionItem: SubscriptionItem =
        await this.stripe.subscriptionItems.create({
          subscription: subscriptionId,
          price: serverMeteredPlan.getPriceId(),
        });

      // use stripe usage based api to update the quantity.
      await options?.beforeUsageWrite?.();
      await this.createUsageRecord(
        subscriptionItem.id,
        quantity,
        options?.idempotencyKey,
      );
    }

    await this.removeRetiredLicensedItemsFromMeteredSubscription(subscription, {
      addedNewItem: !pricingExists,
      beforeUsageWrite: options?.beforeUsageWrite,
    });

    // complete.
  }

  private async removeRetiredLicensedItemsFromMeteredSubscription(
    subscription: Stripe.Subscription,
    options: {
      addedNewItem: boolean;
      beforeUsageWrite?: (() => Promise<void>) | undefined;
    },
  ): Promise<void> {
    const items: Array<Stripe.SubscriptionItem> =
      subscription.items?.data || [];
    const retiredItems: Array<Stripe.SubscriptionItem> = items.filter(
      (item: Stripe.SubscriptionItem): boolean => {
        const priceId: string | undefined = item.price?.id;
        return Boolean(
          priceId && RETIRED_LICENSED_METERED_PRICE_IDS.has(priceId),
        );
      },
    );

    if (retiredItems.length === 0) {
      return;
    }

    let remainingItemCount: number =
      items.length + (options.addedNewItem ? 1 : 0);

    for (const retiredItem of retiredItems) {
      // Never delete the last remaining item on a subscription.
      if (remainingItemCount <= 1) {
        break;
      }

      try {
        await options.beforeUsageWrite?.();
        await this.stripe.subscriptionItems.del(retiredItem.id, {
          proration_behavior: "none",
        });
        remainingItemCount -= 1;
      } catch (err) {
        logger.warn(
          `StripeBillingProvider: could not remove retired licensed item ${retiredItem.id} (${retiredItem.price?.id}) from metered subscription ${subscription.id}: ${err}`,
        );
      }
    }
  }

  /*
   * Writes a usage record, under the idempotency key it is handed: Stripe
   * counts a record sent again under the same key once (for 24 hours).
   * Without one, stripe-node makes a key for the call, which its own
   * retries share.
   *
   * A failure whose outcome is not known - no answer came back, Stripe
   * answered with a 5xx, or a request under the same key was still being
   * worked on (409) - is thrown as UsageWriteOutcomeUnknownException: Stripe
   * may have counted the record, so its usage must not be charged again.
   * Any other answer - a 4xx, a rate limit (429) included - is a refusal,
   * and nothing was counted.
   */
  private async createUsageRecord(
    subscriptionItemId: string,
    quantity: number,
    idempotencyKey: string | undefined,
  ): Promise<void> {
    const params: Stripe.UsageRecordCreateParams = {
      quantity: quantity,
    };

    try {
      if (idempotencyKey) {
        await this.stripe.subscriptionItems.createUsageRecord(
          subscriptionItemId,
          params,
          { idempotencyKey: idempotencyKey },
        );
      } else {
        await this.stripe.subscriptionItems.createUsageRecord(
          subscriptionItemId,
          params,
        );
      }
    } catch (err) {
      if (!StripeBillingProvider.isUsageWriteOutcomeUnknown(err)) {
        throw err;
      }

      logger.error(err);

      throw new UsageWriteOutcomeUnknownException(
        `Stripe may or may not have counted the usage record of ${quantity} for subscription item ${subscriptionItemId}${
          idempotencyKey ? ` (idempotency key ${idempotencyKey})` : ""
        }. Look the record up at Stripe before writing it again under another key. ${(err as Error)?.message || String(err)}`,
      );
    }
  }

  /*
   * Whether a failed usage write may have been counted by Stripe. With an
   * answer: unless it is a 4xx other than 409 - a 5xx can come after the
   * write, and a 409 says a request under the same key is still being
   * worked on. Without one: when the connection failed or the answer could
   * not be read (a reset, a timeout), the request may have reached Stripe;
   * a failure with no answer that names no transport is a programming error
   * before the request left, and counted nothing.
   *
   * Matched by shape, not class: a StripeError can come from a copy of the
   * module other than the one imported here (see isResourceMissingError).
   */
  public static isUsageWriteOutcomeUnknown(err: unknown): boolean {
    const providerError: {
      statusCode?: unknown;
      type?: unknown;
      code?: unknown;
    } = (err ?? {}) as {
      statusCode?: unknown;
      type?: unknown;
      code?: unknown;
    };

    if (typeof providerError.statusCode === "number") {
      return (
        providerError.statusCode === 409 ||
        providerError.statusCode < 400 ||
        providerError.statusCode >= 500
      );
    }

    return (
      providerError.type === "StripeConnectionError" ||
      providerError.type === "StripeAPIError" ||
      (typeof providerError.code === "string" &&
        RETRYABLE_CONNECTION_ERROR_CODES.includes(providerError.code))
    );
  }

  @CaptureSpan()
  public async isPromoCodeValid(promoCode: string): Promise<boolean> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }
    try {
      const promoCodeResponse: Stripe.Response<Stripe.Coupon> =
        await this.stripe.coupons.retrieve(promoCode);

      if (!promoCodeResponse) {
        throw new BadDataException(Errors.BillingService.PROMO_CODE_NOT_FOUND);
      }

      return promoCodeResponse.valid;
    } catch (err) {
      throw new BadDataException(
        (err as Error).message || Errors.BillingService.PROMO_CODE_INVALID,
      );
    }
  }

  @CaptureSpan()
  public async removeSubscriptionItem(
    subscriptionId: string,
    subscriptionItemId: string,
    isMeteredSubscriptionItem: boolean,
  ): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const subscription: Stripe.Response<Stripe.Subscription> =
      await this.stripe.subscriptions.retrieve(subscriptionId);

    if (!subscription) {
      throw new BadDataException(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);
    }

    if (subscription.status === "canceled") {
      // subscription is canceled.
      return;
    }

    const subscriptionItemOptions: Stripe.SubscriptionItemDeleteParams =
      isMeteredSubscriptionItem
        ? {
            proration_behavior: "create_prorations",
            clear_usage: true,
          }
        : {};

    await this.stripe.subscriptionItems.del(
      subscriptionItemId,
      subscriptionItemOptions,
    );
  }

  @CaptureSpan()
  public async getSubscriptionItems(
    subscriptionId: string,
  ): Promise<Array<SubscriptionItem>> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const subscription: Stripe.Response<Stripe.Subscription> =
      await this.stripe.subscriptions.retrieve(subscriptionId);

    if (!subscription) {
      throw new BadDataException(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);
    }

    return subscription.items.data;
  }

  /*
   * The trial a subscription itself carries, as a Date. Null when it carries
   * none - which is also what a subscription that no longer exists reports.
   */
  private getTrialEndOnSubscription(
    subscription: Stripe.Subscription | null,
  ): Date | null {
    return subscription?.trial_end
      ? OneUptimeDate.fromUnixTimestamp(subscription.trial_end)
      : null;
  }

  /*
   * Whether the subscription is still in its free trial, so a change to it
   * has nothing to charge for yet.
   *
   * Stripe reports a subscription in its trial as "trialing". A trial_end
   * still ahead of us is read as well, so the answer does not rest on the
   * status alone: either one means the current period is free.
   */
  private isSubscriptionTrialing(subscription: Stripe.Subscription): boolean {
    if (subscription.status === "trialing") {
      return true;
    }

    const trialEnd: Date | null = this.getTrialEndOnSubscription(subscription);

    return Boolean(trialEnd && OneUptimeDate.isInTheFuture(trialEnd));
  }

  /*
   * Whether a subscription is one the project has to keep.
   *
   * A subscription that still bills the customer - active, trialing, or
   * past_due, the same three the rest of the product counts as active - is
   * kept, and a plan change is applied to it in place. Cancelling one of
   * these and creating a replacement bills the customer for both for as long
   * as the cancel does not land, and Stripe is still collecting on a past_due
   * subscription, so an abandoned one is not harmless either.
   *
   * The rest - cancelled, unpaid, incomplete, incomplete_expired, paused -
   * bill nothing and cannot be revived by an update: swapping a price onto
   * one would leave the project on a subscription that still bills nothing.
   * Those are replaced.
   */
  private isSubscriptionStillBilling(
    subscription: Stripe.Subscription | null,
  ): boolean {
    if (!subscription?.status) {
      return false;
    }

    /*
     * isSubscriptionActive answers "yes" to an absent status - it is written
     * for project rows, where no status means a project that predates the
     * column. A subscription always has one, and the guard above has already
     * dealt with a subscription that is not there at all.
     */
    return SubscriptionStatusUtil.isSubscriptionActive(
      subscription.status as SubscriptionStatus,
    );
  }

  /*
   * Whether a subscription has already finished, and so has nothing left to
   * cancel.
   *
   * Not the negation of isSubscriptionStillBilling: between the two sit the
   * statuses that bill nothing but are not over either - unpaid, incomplete,
   * paused - which are replaced AND still have to be cancelled, because the
   * subscription is still open at the payment provider.
   *
   * A subscription that is already cancelled or expired is not sent to the
   * provider to be cancelled again. The provider rejects that, and the reject
   * is indistinguishable to the retry loop from a cancel that genuinely did
   * not land: it would spend seconds retrying and then raise an alert asking
   * an operator to cancel by hand something that is already cancelled. Null
   * is the same case - findSubscription has already established the provider
   * does not have it.
   */
  private isSubscriptionAlreadyFinished(
    subscription: Stripe.Subscription | null,
  ): boolean {
    return (
      !subscription ||
      subscription.status === "canceled" ||
      subscription.status === "incomplete_expired"
    );
  }

  /*
   * Retrieves a subscription, returning null only when the payment provider
   * says it does not have it.
   *
   * A project row can point at an id the provider has since dropped, and that
   * is a reason to give the project a new subscription rather than to fail its
   * plan change outright.
   *
   * Every other error is thrown. A rate limit, a dropped connection or a
   * transient 5xx says nothing about whether the subscription is live, and
   * reading one as "it is gone" is how a perfectly healthy project got routed
   * onto the path that cancels and recreates its subscriptions. Failing the
   * plan change leaves the project exactly as it was, which is the safe answer
   * when we cannot tell.
   */
  private async findSubscription(
    subscriptionId: string,
  ): Promise<Stripe.Subscription | null> {
    try {
      return (await this.stripe.subscriptions.retrieve(subscriptionId)) || null;
    } catch (err) {
      if (this.isResourceMissingError(err)) {
        logger.debug(
          `Payment provider has no subscription ${subscriptionId}. It will be replaced.`,
        );
        return null;
      }

      logger.error(err, { subscriptionId } as LogAttributes);
      throw err;
    }
  }

  /*
   * A payment provider error saying the object is not there.
   *
   * Matched on the error's shape rather than with instanceof: the error can be
   * raised by a different copy of the stripe package than the one imported
   * here, and instanceof would then quietly say no - turning a subscription
   * that is simply gone into a failed plan change.
   */
  private isResourceMissingError(error: unknown): boolean {
    const providerError: {
      type?: string | undefined;
      rawType?: string | undefined;
      code?: string | undefined;
    } = (error || {}) as {
      type?: string | undefined;
      rawType?: string | undefined;
      code?: string | undefined;
    };

    return (
      providerError.code === "resource_missing" &&
      (providerError.type === "StripeInvalidRequestError" ||
        providerError.rawType === "invalid_request_error")
    );
  }

  /*
   * A list's `starting_after` naming an object Stripe does not have: the
   * only object a list call names, unless the error names another
   * parameter.
   */
  private isMissingListCursor(error: unknown): boolean {
    const param: unknown = ((error || {}) as { param?: unknown }).param;

    return (
      this.isResourceMissingError(error) &&
      (param === undefined || param === null || param === "starting_after")
    );
  }

  @CaptureSpan()
  public async changePlan(data: {
    projectId: ObjectID;
    subscriptionId: string;
    meteredSubscriptionId: string;
    serverMeteredPlans: Array<ServerMeteredPlan>;
    newPlan: SubscriptionPlan;
    quantity: number;
    isYearly: boolean;
    endTrialAt?: Date | undefined;
    // False only for a master admin's move: see the payment method check below.
    requirePaymentMethod?: boolean | undefined;
  }): Promise<{
    subscriptionId: string;
    meteredSubscriptionId: string;
    trialEndsAt?: Date | undefined;
    subscriptionIdsPendingCancellation: Array<string>;
  }> {
    logger.debug("Changing plan");
    logger.debug(data);

    if (!this.isBillingEnabled()) {
      logger.debug(Errors.BillingService.BILLING_NOT_ENABLED);

      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const subscription: Stripe.Response<Stripe.Subscription> =
      await this.stripe.subscriptions.retrieve(data.subscriptionId);

    logger.debug("Subscription");
    logger.debug(subscription);

    if (!subscription) {
      logger.debug(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);
      throw new BadDataException(Errors.BillingService.SUBSCRIPTION_NOT_FOUND);
    }

    logger.debug("Subscription status");
    logger.debug(subscription.status);

    const paymentMethods: Array<PaymentMethod> = await this.getPaymentMethods(
      subscription.customer.toString(),
    );

    logger.debug("Payment methods");
    logger.debug(paymentMethods);

    /*
     * A customer changing their own plan needs a payment method on file, so
     * what the new plan owes can be collected. A master admin moving a
     * project from the Admin Dashboard does not: onto Free or within a
     * trial nothing is owed, and otherwise the change is prorated onto the
     * next invoice (or, for a subscription that has to be replaced, an
     * invoice raised now), which stays open until the customer adds one.
     * The payment methods are still read, for the default getPaymentMethods
     * promotes when there is one.
     */
    if (paymentMethods.length === 0 && data.requirePaymentMethod !== false) {
      logger.debug("No payment methods");

      throw new BadDataException(Errors.BillingService.NO_PAYMENTS_METHODS);
    }

    /*
     * The trial the customer is really on lives on the subscription being
     * changed; endTrialAt is only the caller's copy of it. Resolve both while
     * the old subscription is still readable, and keep whichever runs longer.
     *
     * Changing plan must never shorten a trial. A caller holding a stale
     * project row - or one that does not pass endTrialAt at all - would
     * otherwise be able to end a trial the customer was promised, and Stripe
     * would invoice the full plan on the spot.
     */
    const trialEndOnCurrentSubscription: Date | null =
      this.getTrialEndOnSubscription(subscription);

    let endTrialAt: Date | undefined = data.endTrialAt;

    if (
      trialEndOnCurrentSubscription &&
      (!endTrialAt ||
        OneUptimeDate.isAfter(trialEndOnCurrentSubscription, endTrialAt))
    ) {
      endTrialAt = trialEndOnCurrentSubscription;
    }

    /*
     * A trial that has already lapsed is not revived by a plan change - the
     * customer is billed from now, which is what changing plan off a finished
     * trial is meant to do.
     */
    if (endTrialAt && !OneUptimeDate.isInTheFuture(endTrialAt)) {
      endTrialAt = undefined;
    }

    /*
     * The metered subscription is read but never rebuilt while it is alive.
     * Its items come from the metered plans' own price ids, which have nothing
     * to do with the plan being changed - recreating it would throw away the
     * usage already reported against it for the current period. It is fetched
     * here to find out whether it is one of the two halves that has to be
     * replaced.
     */
    const meteredSubscription: Stripe.Subscription | null =
      await this.findSubscription(data.meteredSubscriptionId);

    const subscriptionItemId: string | undefined =
      subscription.items.data[0]?.id;

    /*
     * A plan change is a price swap, so do exactly that whenever the project's
     * subscription can take one. Cancelling and recreating it means every
     * piece of subscription state - the trial, the billing cycle anchor,
     * discounts, billing anchor history, reported usage - has to be rebuilt by
     * hand, and the window between the create and the cancel is one the
     * customer pays for twice.
     *
     * The two subscriptions are decided separately, because they fail
     * separately: a project can be billing quite happily on its flat-fee
     * subscription while its metered one is dead, and the reverse. Replacing
     * the pair whenever either half was dead is what cancelled a live, billing
     * subscription and left the customer paying for it alongside its
     * replacement. Nothing that still bills is cancelled here.
     *
     * A subscription with no item has no handle to swap a price onto, so it is
     * replaced whatever its status says. It charges nothing either way - the
     * items are what carry the prices - so replacing it bills nobody twice.
     */
    const canSwapPriceOnSubscription: boolean =
      Boolean(subscriptionItemId) &&
      this.isSubscriptionStillBilling(subscription);

    const canKeepMeteredSubscription: boolean =
      this.isSubscriptionStillBilling(meteredSubscription);

    const customerId: string = subscription.customer.toString();

    /*
     * Order matters, and it is: update what is being kept, create what is
     * replacing what is not, cancel what has been replaced.
     *
     * The updates come first because they are the only steps that can fail
     * without leaving anything behind - the project is left on the
     * subscriptions it already had. The creates come before the cancels so
     * that a failure between them leaves the project on the subscriptions it
     * had rather than on none at all.
     */
    const subscriptionIdsToCancel: Array<string> = [];

    let newSubscriptionId: string = data.subscriptionId;
    let newMeteredSubscriptionId: string = data.meteredSubscriptionId;

    if (canSwapPriceOnSubscription) {
      await this.swapPlanPriceOnSubscription({
        subscriptionId: data.subscriptionId,
        subscriptionItemId: subscriptionItemId!,
        priceId: data.isYearly
          ? data.newPlan.getYearlyPlanId()
          : data.newPlan.getMonthlyPlanId(),
        quantity: data.quantity,
        endTrialAt: endTrialAt,
        trialEndOnSubscription: trialEndOnCurrentSubscription,
      });
    }

    if (canKeepMeteredSubscription) {
      await this.moveTrialOnMeteredSubscription({
        meteredSubscriptionId: data.meteredSubscriptionId,
        meteredSubscription: meteredSubscription,
        endTrialAt: endTrialAt,
      });
    }

    /*
     * The replacements are created WITHOUT a subscription-level
     * default_payment_method, on purpose.
     *
     * Stripe charges subscription.default_payment_method ahead of the
     * customer's default. Passing the card that happened to be default on the
     * day of the plan change pinned the new subscriptions to it for good: when
     * that card later started declining and the customer added a new one and
     * made it their default, autopay kept charging the old card, and the
     * project went past_due on a card the customer had already replaced.
     *
     * Left unpinned, every invoice is charged to whatever the customer's
     * default is when the invoice is raised. The paymentMethods.length guard
     * above still applies - getPaymentMethods promotes a default whenever the
     * customer has a payment method but no default, so an unpinned
     * subscription has a card to fall back to.
     */
    if (!canSwapPriceOnSubscription) {
      logger.debug("Replacing the flat-fee subscription");

      newSubscriptionId = await this.createFlatFeeSubscription({
        customerId: customerId,
        plan: data.newPlan,
        quantity: data.quantity,
        isYearly: data.isYearly,
        trialDate: endTrialAt || null,
        metadata: this.getReplacementSubscriptionMetadata({
          projectId: data.projectId,
          replacedSubscriptionId: data.subscriptionId,
        }),
      });

      if (!this.isSubscriptionAlreadyFinished(subscription)) {
        subscriptionIdsToCancel.push(data.subscriptionId);
      }
    }

    if (!canKeepMeteredSubscription) {
      logger.debug("Replacing the metered subscription");

      const replacementMeteredSubscription: {
        meteredSubscriptionId: string;
        trialEndsAt: Date | null;
      } = await this.subscribeToMeteredPlan({
        projectId: data.projectId,
        customerId: customerId,
        serverMeteredPlans: data.serverMeteredPlans,
        trialDate: endTrialAt || null,
        // Unpinned for the same reason as the flat-fee replacement above.
        metadata: this.getReplacementSubscriptionMetadata({
          projectId: data.projectId,
          replacedSubscriptionId: data.meteredSubscriptionId,
        }),
      });

      newMeteredSubscriptionId =
        replacementMeteredSubscription.meteredSubscriptionId;

      if (!this.isSubscriptionAlreadyFinished(meteredSubscription)) {
        subscriptionIdsToCancel.push(data.meteredSubscriptionId);
      }
    }

    const subscriptionIdsPendingCancellation: Array<string> =
      await this.cancelReplacedSubscriptions(subscriptionIdsToCancel);

    return {
      subscriptionId: newSubscriptionId,
      meteredSubscriptionId: newMeteredSubscriptionId,

      /*
       * endTrialAt is the resolved trial: the longer of the caller's and the
       * one the old subscription carried, and undefined once it has lapsed.
       * It is what was sent to the payment provider on both halves, and the
       * caller writes it onto the project row.
       */
      trialEndsAt: endTrialAt,
      subscriptionIdsPendingCancellation: subscriptionIdsPendingCancellation,
    };
  }

  /*
   * The breadcrumb a replacement subscription carries at the payment provider.
   *
   * It is set when the replacement is created, which is before anything is
   * cancelled and before the caller writes the new ids over the old ones. That
   * ordering is the point: if the cancel is lost, or the plan change dies
   * between the two creates, this is what is left to find the abandoned
   * subscription - and the project it belongs to - with.
   */
  private getReplacementSubscriptionMetadata(data: {
    projectId: ObjectID;
    replacedSubscriptionId: string;
  }): Dictionary<string> {
    return {
      projectId: data.projectId.toString(),
      replacedSubscriptionId: data.replacedSubscriptionId,
    };
  }

  /*
   * Puts the new plan's price on the subscription the project already has.
   *
   * The subscription survives, so everything it carries survives with it.
   */
  private async swapPlanPriceOnSubscription(data: {
    subscriptionId: string;
    subscriptionItemId: string;
    priceId: string;
    quantity: number;
    endTrialAt: Date | undefined;
    trialEndOnSubscription: Date | null;
  }): Promise<void> {
    logger.debug("Swapping plan price on subscription");
    logger.debug(data.subscriptionId);

    const isTrialing: boolean = Boolean(data.endTrialAt);

    const updateParams: Stripe.SubscriptionUpdateParams = {
      items: [
        {
          /*
           * The id of the item being replaced. It is not optional: without it
           * Stripe ADDS the new price alongside the old one instead of
           * swapping it, and the customer is billed for both plans.
           */
          id: data.subscriptionItemId,
          price: data.priceId,
          quantity: data.quantity,
        },
      ],

      /*
       * Prorations are recorded and settle on the next invoice. Never
       * "always_invoice" - that raises an invoice on the spot, which is the
       * surprise charge a plan change must not produce. A trialing
       * subscription has nothing to prorate, so it asks for nothing.
       */
      proration_behavior: isTrialing ? "none" : "create_prorations",
    };

    /*
     * trial_end is deliberately absent unless the trial has to move forward.
     * Omitting it is what leaves the subscription trialing on the trial it
     * already has - sending a value re-anchors the billing cycle to it, and
     * sending "now" ends the trial and invoices the plan immediately.
     *
     * It is sent only when the resolved trial outlasts the one the
     * subscription carries: an extension recorded on the project but not yet
     * pushed to the payment provider is still a trial the customer was
     * promised, and the date returned below is written onto the project row,
     * so the two have to agree.
     */
    if (
      data.endTrialAt &&
      (!data.trialEndOnSubscription ||
        OneUptimeDate.isAfter(data.endTrialAt, data.trialEndOnSubscription))
    ) {
      updateParams.trial_end = OneUptimeDate.toUnixTimestamp(data.endTrialAt);
    }

    await this.stripe.subscriptions.update(data.subscriptionId, updateParams);

    logger.debug("Swapped plan price on subscription");
  }

  /*
   * Carries a trial that has moved forward onto the metered subscription.
   *
   * Both subscriptions bill the same customer for the same project, so they
   * have to end their trial on the same date - see subscribeToPlan. The
   * metered one is touched only for that; its plan is not part of a plan
   * change, and its items are the metered plans' own price ids.
   */
  private async moveTrialOnMeteredSubscription(data: {
    meteredSubscriptionId: string;
    meteredSubscription: Stripe.Subscription | null;
    endTrialAt: Date | undefined;
  }): Promise<void> {
    const trialEndOnMeteredSubscription: Date | null =
      this.getTrialEndOnSubscription(data.meteredSubscription);

    if (
      data.endTrialAt &&
      (!trialEndOnMeteredSubscription ||
        OneUptimeDate.isAfter(data.endTrialAt, trialEndOnMeteredSubscription))
    ) {
      await this.stripe.subscriptions.update(data.meteredSubscriptionId, {
        trial_end: OneUptimeDate.toUnixTimestamp(data.endTrialAt),
        proration_behavior: "none",
      });
    }
  }

  /*
   * Cancels the subscriptions a plan change has replaced, and reports back the
   * ones that are still there.
   *
   * Every id handed here belongs to a subscription that was not billing when
   * the plan change read it - changePlan keeps anything that was - so a cancel
   * that does not land is a loose end rather than a second charge. It still
   * must not pass silently: the caller is about to write the replacement ids
   * over these, and after that nothing in OneUptime points at them.
   *
   * The cancel is not allowed to throw, because by this point the replacements
   * already exist. Failing here would mean the caller never records them, and
   * the abandoned subscription would be the new, live pair instead of the dead
   * one - strictly worse than the problem being solved.
   */
  private async cancelReplacedSubscriptions(
    subscriptionIds: Array<string>,
  ): Promise<Array<string>> {
    const subscriptionIdsPendingCancellation: Array<string> = [];

    for (const subscriptionId of subscriptionIds) {
      if (!subscriptionId) {
        continue;
      }

      logger.debug(`Cancelling replaced subscription ${subscriptionId}`);

      const isCancelled: boolean =
        await this.cancelReplacedSubscription(subscriptionId);

      if (!isCancelled) {
        subscriptionIdsPendingCancellation.push(subscriptionId);
      }
    }

    return subscriptionIdsPendingCancellation;
  }

  // Cancels one replaced subscription, retrying. True when it is gone.
  private async cancelReplacedSubscription(
    subscriptionId: string,
  ): Promise<boolean> {
    for (
      let attempt: number = 0;
      attempt <= CANCEL_RETRY_DELAYS_IN_MS.length;
      attempt++
    ) {
      try {
        await this.stripe.subscriptions.del(subscriptionId);

        return true;
      } catch (err) {
        /*
         * Already gone - cancelled by a webhook, by another request, or by an
         * earlier attempt of this one whose response was lost. Gone is the
         * state being asked for.
         */
        if (this.isResourceMissingError(err)) {
          return true;
        }

        logger.error(err, { subscriptionId } as LogAttributes);

        const delayInMs: number | undefined =
          CANCEL_RETRY_DELAYS_IN_MS[attempt];

        if (delayInMs === undefined) {
          return false;
        }

        await Sleep.sleep(delayInMs);
      }
    }

    return false;
  }

  @CaptureSpan()
  public async deletePaymentMethod(
    customerId: string,
    paymentMethodId: string,
  ): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    /*
     * Detaching is by payment method id alone - Stripe does not ask which
     * customer it belongs to - so the caller's customer is checked here rather
     * than trusted to have been checked upstream.
     */
    await this.assertPaymentMethodBelongsToCustomer({
      customerId: customerId,
      paymentMethodId: paymentMethodId,
    });

    const paymentMethods: Array<PaymentMethod> =
      await this.getPaymentMethods(customerId);

    if (paymentMethods.length === 1) {
      throw new BadDataException(
        Errors.BillingService.MIN_REQUIRED_PAYMENT_METHOD_NOT_MET,
      );
    }

    await this.stripe.paymentMethods.detach(paymentMethodId);

    const remainingPaymentMethods: Array<PaymentMethod> = paymentMethods.filter(
      (paymentMethod: PaymentMethod) => {
        return paymentMethod.id !== paymentMethodId;
      },
    );

    /*
     * Everything below repairs state after a detach that has already
     * happened, so none of it is allowed to fail the delete: the card is gone
     * whether or not these land, and reporting the delete as failed would only
     * make the customer try again against a card that no longer exists. A
     * repair that does not land is picked up by the next read of the payment
     * methods, which promotes a default (and re-syncs the subscriptions) when
     * the customer has none.
     */
    try {
      /*
       * Detaching the customer's default leaves the customer with no default
       * at all, and an unpinned subscription with no customer default cannot
       * be charged. Promote the card that getPaymentMethods would have charged
       * next, so autopay has somewhere to go before the next invoice.
       */
      const hasDefaultLeft: boolean = remainingPaymentMethods.some(
        (paymentMethod: PaymentMethod) => {
          return paymentMethod.isDefault;
        },
      );

      if (!hasDefaultLeft && remainingPaymentMethods[0]) {
        await this.setDefaultPaymentMethod(
          customerId,
          remainingPaymentMethods[0].id,
        );
      }

      /*
       * A subscription pinned to the detached card - or to any card other than
       * the default - would otherwise keep trying to charge it. Clear the pin so
       * the (possibly new) customer default decides.
       */
      await this.syncSubscriptionPaymentMethodsWithCustomerDefault(customerId);
    } catch (err) {
      logger.error(
        `Detached payment method ${paymentMethodId} for customer ${customerId}, but could not repair the default payment method or the subscriptions' payment method: ${err}`,
        { customerId } as LogAttributes,
      );
    }
  }

  /*
   * Makes a payment method the customer's default, and makes autopay use it.
   *
   * Setting the customer default alone is not enough: a subscription with its
   * own default_payment_method ignores the customer default entirely, which is
   * how a customer who replaced a declining card kept being charged on the old
   * one. The subscriptions are re-synced here, and a failure to do that is
   * reported rather than swallowed - the customer asked for autopay to move to
   * this card, and a success response would tell them it had.
   */
  @CaptureSpan()
  public async makePaymentMethodDefault(
    customerId: string,
    paymentMethodId: string,
  ): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    await this.assertPaymentMethodBelongsToCustomer({
      customerId: customerId,
      paymentMethodId: paymentMethodId,
    });

    await this.setDefaultPaymentMethod(customerId, paymentMethodId);

    await this.syncSubscriptionPaymentMethodsWithCustomerDefault(customerId);
  }

  /*
   * Refuses a payment method that is not attached to this customer.
   *
   * The payment method id arrives from the browser. Without this, a project
   * could make - or detach - a card attached to another project's customer.
   * A payment method Stripe does not know gets the same answer as one that
   * belongs to someone else, so the response says nothing about which ids
   * exist.
   */
  private async assertPaymentMethodBelongsToCustomer(data: {
    customerId: string;
    paymentMethodId: string;
  }): Promise<void> {
    const notOwnedError: BadDataException = new BadDataException(
      "Payment method does not belong to this project",
    );

    if (!data.paymentMethodId || !data.customerId) {
      throw notOwnedError;
    }

    let paymentMethod: Stripe.PaymentMethod;

    try {
      paymentMethod = await this.readPaymentProvider(() => {
        return this.stripe.paymentMethods.retrieve(data.paymentMethodId);
      });
    } catch (err) {
      if (this.isResourceMissingError(err)) {
        throw notOwnedError;
      }

      throw err;
    }

    const owner: string | Stripe.Customer | null | undefined =
      paymentMethod?.customer;

    const ownerId: string | undefined =
      typeof owner === "string" ? owner : owner?.id || undefined;

    if (!ownerId || ownerId !== data.customerId) {
      throw notOwnedError;
    }
  }

  @CaptureSpan()
  public async hasPaymentMethods(customerId: string): Promise<boolean> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    // Eligibility needs one attached method, without fetching or changing defaults.
    for (const type of PAYMENT_METHOD_TYPES) {
      const methods: Stripe.ApiList<Stripe.PaymentMethod> =
        await this.listPaymentMethods(customerId, type, 1);
      if (methods.data.length > 0) {
        return true;
      }
    }

    return false;
  }

  /**
   * A read that could not be completed is not the same answer as "no payment
   * method", so this never converts a failure into a value - it retries, and
   * then reports the outage as one. Callers stay free to fail closed.
   */
  private async readPaymentProvider<T>(read: () => Promise<T>): Promise<T> {
    for (let attempt: number = 0; ; attempt++) {
      try {
        return await read();
      } catch (err) {
        if (!StripeBillingProvider.isRetryablePaymentProviderRead(err)) {
          /*
           * A 400/401/404 is this request being wrong - a bad key, a customer
           * that is not there. Keep it exactly as it came: renaming it "could
           * not reach the provider" would send the reader somewhere else.
           */
          throw err;
        }

        if (attempt >= PAYMENT_READ_MAX_RETRIES) {
          throw StripeBillingProvider.toPaymentProviderReadFailure(err);
        }

        /*
         * The SDK's own network retries are immediate and few; this is the
         * longer, jittered wait a sustained rate limit needs. An exhausted
         * read still denies paid usage - it never answers "no payment method".
         */
        await Sleep.sleep(
          StripeBillingProvider.getPaymentReadRetryDelay(err, attempt),
        );
      }
    }
  }

  /**
   * Honour Retry-After if it is there, rather than preferring our own doubling
   * over a number the provider gave us.
   *
   * Be clear about what this does NOT buy: Stripe documents only a
   * `Stripe-Rate-Limited-Reason` header on a rate-limited 429
   * (https://docs.stripe.com/rate-limits) and does not document sending
   * Retry-After, so on the failure that actually breaks us this falls through
   * to the exponential backoff. It is kept because it is correct if Stripe
   * ever does send one - not because it is mitigating today's rate limit.
   * Do not count it as mitigation when sizing this.
   *
   * Read as RFC 9110 writes it (Common's RetryAfter): whole seconds or an
   * HTTP-date. Anything else - "1.5", which Number() read as a second and a
   * half - is no Retry-After, and the doubling applies.
   */
  private static getPaymentReadRetryDelay(
    err: unknown,
    attempt: number,
  ): number {
    const backoffInMs: number = Math.round(
      1000 * 2 ** attempt * (1 + Math.random() / 2),
    );

    const retryAfterInMs: number | undefined = RetryAfter.msFromHeaders(
      ((err ?? {}) as { headers?: unknown }).headers,
      { maxMs: PAYMENT_READ_MAX_RETRY_DELAY_IN_MS },
    );

    if (retryAfterInMs === undefined) {
      return backoffInMs;
    }

    return Math.min(
      Math.max(backoffInMs, retryAfterInMs),
      PAYMENT_READ_MAX_RETRY_DELAY_IN_MS,
    );
  }

  /**
   * Rate limits are the documented case, but a read can also fail with no HTTP
   * response at all - a reset or timed-out socket, which arrives with
   * statusCode undefined - or with Stripe's own 5xx. The SDK retries those too
   * now (STRIPE_MAX_NETWORK_RETRIES); this outer loop adds the longer,
   * jittered backoff that a sustained rate limit needs.
   */
  private static isRetryablePaymentProviderRead(err: unknown): boolean {
    const providerError: {
      statusCode?: number;
      type?: string;
      code?: string;
    } = (err ?? {}) as {
      statusCode?: number;
      type?: string;
      code?: string;
    };

    if (typeof providerError.statusCode === "number") {
      return (
        providerError.statusCode === 429 || providerError.statusCode >= 500
      );
    }

    /*
     * No HTTP response was read at all. Retry only the transport failures we
     * can name - a programming error also lands here with no statusCode, and
     * retrying one four times just delays the real report.
     */
    return (
      providerError.type === "StripeConnectionError" ||
      providerError.type === "StripeAPIError" ||
      RETRYABLE_CONNECTION_ERROR_CODES.includes(providerError.code || "")
    );
  }

  /**
   * A raw StripeError is not an OneUptime Exception, so it reaches the express
   * handler's fallback branch and becomes an opaque 500 {"error":"Server
   * Error"} - indistinguishable from a bug in OneUptime, and carrying nothing
   * an operator or an E2E diagnostic can act on. Name the real condition
   * instead: the payment provider could not be reached.
   */
  private static toPaymentProviderReadFailure(err: unknown): unknown {
    if (err instanceof Exception) {
      return err;
    }

    const providerError: { statusCode?: number; code?: string; type?: string } =
      (err ?? {}) as { statusCode?: number; code?: string; type?: string };

    logger.error(err);

    return new ServiceUnavailableException(
      `Could not reach the payment provider to read payment methods${
        providerError.code ? ` (${providerError.code})` : ""
      }. Please try again.`,
    );
  }

  private async listPaymentMethods(
    customerId: string,
    type: Stripe.PaymentMethodListParams.Type,
    limit?: number,
  ): Promise<Stripe.ApiList<Stripe.PaymentMethod>> {
    const params: Stripe.PaymentMethodListParams = {
      customer: customerId,
      type,
    };
    if (limit !== undefined) {
      params.limit = limit;
    }
    return this.readPaymentProvider(() => {
      return this.stripe.paymentMethods.list(params);
    });
  }

  /**
   * Old usage must not become a debt when a customer adds their first card.
   * Establish a durable boundary at the first authorized billing pass. For
   * existing customers without the marker this deliberately forgives older
   * unreported telemetry. Never derive consent from subscription creation:
   * signup creates a subscription even when no payment method exists.
   */
  public async getMeteredBillingStartDate(customerId: string): Promise<Date> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const customer: Stripe.Customer | Stripe.DeletedCustomer =
      await this.stripe.customers.retrieve(customerId);
    if (customer.deleted) {
      throw new BadDataException(Errors.BillingService.CUSTOMER_NOT_FOUND);
    }

    const storedValue: string | undefined =
      customer.metadata[METERED_BILLING_START_METADATA_KEY];
    const storedDate: Date | undefined = storedValue
      ? new Date(storedValue)
      : undefined;

    if (storedDate && Number.isFinite(storedDate.getTime())) {
      return storedDate;
    }

    const startsAt: Date = OneUptimeDate.getCurrentDate();
    await this.stripe.customers.update(customerId, {
      metadata: {
        [METERED_BILLING_START_METADATA_KEY]: startsAt.toISOString(),
      },
    });
    return startsAt;
  }

  @CaptureSpan()
  public async setDefaultPaymentMethod(
    customerId: string,
    paymentMethodId: string,
  ): Promise<void> {
    await this.writePaymentProvider({
      write: () => {
        return this.stripe.customers.update(customerId, {
          invoice_settings: {
            default_payment_method: paymentMethodId,
          },
        });
      },
      actionDescription: "update your default payment method",
    });
  }

  /**
   * A write to the payment provider, reported the way a read is.
   *
   * It is NOT retried: a read that is repeated costs a second lookup, while a
   * write that is repeated can apply the change twice. What this adds is the
   * translation - a raw StripeError is not an OneUptime Exception, so it
   * reaches the express handler's fallback branch and becomes an opaque
   * 500 {"error":"Server Error"}. On the flow that repairs autopay that is the
   * worst possible answer: the customer is told "Server Error" and cannot tell
   * a rate limit they should retry from a card the provider refused.
   */
  private async writePaymentProvider<T>(data: {
    write: () => Promise<T>;
    actionDescription: string;
  }): Promise<T> {
    try {
      return await data.write();
    } catch (err) {
      throw StripeBillingProvider.toPaymentProviderWriteFailure(
        err,
        data.actionDescription,
      );
    }
  }

  /**
   * Names the real condition behind a failed provider write.
   *
   * Anything that is not the provider talking is left exactly as it is: a bug
   * of ours dressed up as a payment error would send the reader looking at
   * Stripe's status page instead of at the stack trace.
   */
  private static toPaymentProviderWriteFailure(
    err: unknown,
    actionDescription: string,
  ): unknown {
    if (err instanceof Exception) {
      return err;
    }

    const providerError: { statusCode?: number; code?: string; type?: string } =
      (err ?? {}) as { statusCode?: number; code?: string; type?: string };

    const isProviderError: boolean =
      typeof providerError.statusCode === "number" ||
      (typeof providerError.type === "string" &&
        providerError.type.startsWith("Stripe"));

    if (!isProviderError) {
      return err;
    }

    logger.error(err);

    /*
     * The same classification the read path uses: a rate limit, a provider
     * 5xx or a dropped connection is the provider being unavailable, and the
     * customer should be told to try again rather than that their card is
     * wrong.
     */
    if (StripeBillingProvider.isRetryablePaymentProviderRead(err)) {
      return new ServiceUnavailableException(
        `Could not reach the payment provider to ${actionDescription}${
          providerError.code ? ` (${providerError.code})` : ""
        }. Please try again.`,
      );
    }

    const providerMessage: string = (
      (err as { message?: string } | null)?.message || ""
    ).trim();

    return new BadDataException(
      providerMessage || `Could not ${actionDescription}. Please try again.`,
    );
  }

  /*
   * Makes every live subscription of the customer charge the customer's
   * default payment method.
   *
   * Stripe picks the card for a subscription invoice in this order:
   * subscription.default_payment_method, subscription.default_source, then
   * customer.invoice_settings.default_payment_method. A subscription created
   * with its own default_payment_method therefore keeps charging that card
   * forever - changing the customer's default, adding a new card, or paying
   * one invoice by hand with another card does not move it. That is how a
   * customer who replaced a declining card kept seeing autopay fail against
   * the old one.
   *
   * The fix is to clear the subscription-level pin so the customer default
   * decides, rather than to copy the default onto the subscription: a copy is
   * a second place that has to be kept in step, and it is that second place
   * going stale that broke autopay.
   *
   * Nothing is cleared while the customer has no default payment method -
   * there is nothing for the subscription to fall back to, and an unpinned
   * subscription with no customer default cannot be charged at all. An
   * `incomplete` subscription keeps its pin too, because Stripe refuses that
   * update outright - see STATUSES_REFUSING_PAYMENT_METHOD_UPDATE.
   *
   * Returns the ids of the subscriptions that were changed.
   */
  @CaptureSpan()
  public async syncSubscriptionPaymentMethodsWithCustomerDefault(
    customerId: string,
  ): Promise<Array<string>> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const customer: Stripe.Response<Stripe.Customer | Stripe.DeletedCustomer> =
      await this.readPaymentProvider(() => {
        return this.stripe.customers.retrieve(customerId);
      });

    if ((customer as Stripe.DeletedCustomer).deleted) {
      return [];
    }

    const customerDefault: string | Stripe.PaymentMethod | null | undefined = (
      customer as Stripe.Customer
    ).invoice_settings?.default_payment_method;

    const customerDefaultId: string | undefined =
      typeof customerDefault === "string"
        ? customerDefault
        : customerDefault?.id || undefined;

    if (!customerDefaultId) {
      return [];
    }

    const subscriptions: Stripe.ApiList<Stripe.Subscription> =
      await this.readPaymentProvider(() => {
        return this.stripe.subscriptions.list({
          customer: customerId,
          status: "all",
          limit: 100,
        });
      });

    const updatedSubscriptionIds: Array<string> = [];

    for (const subscription of subscriptions.data) {
      if (FINISHED_SUBSCRIPTION_STATUSES.includes(subscription.status)) {
        continue;
      }

      const pinnedPaymentMethod: string | Stripe.PaymentMethod | null =
        subscription.default_payment_method;

      const pinnedPaymentMethodId: string | undefined =
        typeof pinnedPaymentMethod === "string"
          ? pinnedPaymentMethod
          : pinnedPaymentMethod?.id || undefined;

      const updateParams: Stripe.SubscriptionUpdateParams = {};

      const isStalePin: boolean = Boolean(
        pinnedPaymentMethodId && pinnedPaymentMethodId !== customerDefaultId,
      );

      const canUpdatePaymentMethod: boolean =
        !STATUSES_REFUSING_PAYMENT_METHOD_UPDATE.includes(subscription.status);

      if (isStalePin && canUpdatePaymentMethod) {
        // An empty string unsets the field, so the customer default applies.
        updateParams.default_payment_method = "";
      }

      if (isStalePin && !canUpdatePaymentMethod) {
        logger.debug(
          `Leaving the payment method of ${subscription.status} subscription ${subscription.id} pinned: the payment provider refuses that update in this state`,
        );
      }

      /*
       * A legacy source outranks the customer default too. It is only
       * consulted when the subscription has no default_payment_method - the
       * state the line above leaves it in - so it is cleared in the same
       * request. Stripe allows this field even on an `incomplete`
       * subscription, so it is cleared there as well.
       */
      if (subscription.default_source) {
        updateParams.default_source = "";
      }

      if (Object.keys(updateParams).length === 0) {
        continue;
      }

      await this.writePaymentProvider({
        write: () => {
          return this.stripe.subscriptions.update(
            subscription.id,
            updateParams,
          );
        },
        actionDescription: "move automatic payments to your default card",
      });

      updatedSubscriptionIds.push(subscription.id);
    }

    if (updatedSubscriptionIds.length > 0) {
      logger.info(
        `Cleared stale subscription-level payment methods for customer ${customerId} on subscriptions ${updatedSubscriptionIds.join(", ")}`,
      );
    }

    return updatedSubscriptionIds;
  }

  @CaptureSpan()
  public async getPaymentMethods(
    customerId: string,
  ): Promise<Array<PaymentMethod>> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const paymentMethods: Array<PaymentMethod> = [];

    const cardPaymentMethods: Stripe.ApiList<Stripe.PaymentMethod> =
      await this.listPaymentMethods(customerId, "card");

    const sepaPaymentMethods: Stripe.ApiList<Stripe.PaymentMethod> =
      await this.listPaymentMethods(customerId, "sepa_debit");

    const usBankPaymentMethods: Stripe.ApiList<Stripe.PaymentMethod> =
      await this.listPaymentMethods(customerId, "us_bank_account");

    const bacsPaymentMethods: Stripe.ApiList<Stripe.PaymentMethod> =
      await this.listPaymentMethods(customerId, "bacs_debit");

    cardPaymentMethods.data.forEach((item: Stripe.PaymentMethod) => {
      paymentMethods.push({
        type: item.card?.brand || "Card",
        last4Digits: item.card?.last4 || "xxxx",
        isDefault: false,
        id: item.id,
      });
    });

    bacsPaymentMethods.data.forEach((item: Stripe.PaymentMethod) => {
      paymentMethods.push({
        type: "UK Bank Account",
        last4Digits: item.bacs_debit?.last4 || "xxxx",
        isDefault: false,
        id: item.id,
      });
    });

    usBankPaymentMethods.data.forEach((item: Stripe.PaymentMethod) => {
      paymentMethods.push({
        type: "US Bank Account",
        last4Digits: item.us_bank_account?.last4 || "xxxx",
        isDefault: false,
        id: item.id,
      });
    });

    sepaPaymentMethods.data.forEach((item: Stripe.PaymentMethod) => {
      paymentMethods.push({
        type: "EU Bank Account",
        last4Digits: item.sepa_debit?.last4 || "xxxx",
        isDefault: false,
        id: item.id,
      });
    });

    // check if there's a default payment method.

    const customer: Stripe.Response<Stripe.Customer | Stripe.DeletedCustomer> =
      await this.readPaymentProvider(() => {
        return this.stripe.customers.retrieve(customerId);
      });

    const defaultPaymentMethod:
      | string
      | Stripe.PaymentMethod
      | null
      | undefined = (customer as Stripe.Customer).invoice_settings
      ?.default_payment_method;

    const defaultPaymentMethodId: string | undefined =
      typeof defaultPaymentMethod === "string"
        ? defaultPaymentMethod
        : defaultPaymentMethod?.id;

    if (defaultPaymentMethodId) {
      for (const paymentMethod of paymentMethods) {
        paymentMethod.isDefault = paymentMethod.id === defaultPaymentMethodId;
      }

      // default payment method first — it's charged first when paying invoices.
      paymentMethods.sort((a: PaymentMethod, b: PaymentMethod) => {
        return Number(b.isDefault) - Number(a.isDefault);
      });
    } else if (
      (customer as Stripe.Customer).invoice_settings &&
      paymentMethods.length > 0 &&
      paymentMethods[0]?.id
    ) {
      // set the first payment method as default.
      await this.setDefaultPaymentMethod(customerId, paymentMethods[0].id);
      paymentMethods[0].isDefault = true;

      /*
       * The customer had no default until now, so any subscription pinned to
       * some other card has been charging that card with nothing to fall back
       * on. Now that there is a default, point the subscriptions at it.
       *
       * Only on this branch. It runs when a customer has no default - their
       * first card, or right after their default was detached - which is rare.
       * The common path of this read stays free of subscription reads: every
       * billing page render goes through here, and extra provider reads per
       * render are what tipped the account into rate limiting before.
       *
       * Best effort: this is a read of the payment methods, and it must still
       * answer if the subscriptions cannot be updated right now. The next time
       * the customer adds a card, changes the default or deletes one, the
       * subscriptions are synced again.
       */
      try {
        await this.syncSubscriptionPaymentMethodsWithCustomerDefault(
          customerId,
        );
      } catch (err) {
        logger.error(
          `Set ${paymentMethods[0].id} as the default payment method for customer ${customerId}, but could not sync the subscriptions' payment method: ${err}`,
          { customerId } as LogAttributes,
        );
      }
    }

    return paymentMethods;
  }

  @CaptureSpan()
  public async getSetupIntentSecret(customerId: string): Promise<string> {
    const setupIntent: Stripe.Response<Stripe.SetupIntent> =
      await this.stripe.setupIntents.create({
        customer: customerId,
      });

    if (!setupIntent.client_secret) {
      throw new APIException(Errors.BillingService.CLIENT_SECRET_MISSING);
    }

    return setupIntent.client_secret;
  }

  @CaptureSpan()
  public async getCustomerBalance(customerId: string): Promise<number> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const customer: Stripe.Response<Stripe.Customer | Stripe.DeletedCustomer> =
      await this.stripe.customers.retrieve(customerId);

    if (!customer || customer.deleted) {
      throw new BadDataException(Errors.BillingService.CUSTOMER_NOT_FOUND);
    }

    // Balance is in cents, convert to dollars
    return ((customer as Stripe.Customer).balance || 0) / 100;
  }

  /*
   * Cancels a subscription, and carries on if it could not be cancelled.
   *
   * The leniency is for deleting a project: the project row goes away either
   * way, and a failed cancel there is a billing loose end to chase, not a
   * reason to leave the project half-deleted. A caller that needs to know the
   * subscription really stopped billing must not use this - a plan change goes
   * through cancelReplacedSubscriptions, which retries and reports what is
   * left.
   */
  @CaptureSpan()
  public async cancelSubscription(subscriptionId: string): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }
    try {
      await this.stripe.subscriptions.del(subscriptionId);
    } catch (err) {
      logger.error(err, { subscriptionId } as LogAttributes);
    }
  }

  /*
   * Ends a subscription now and settles it on one final invoice: the metered
   * usage it has recorded and not yet invoiced, less a credit for the unused
   * part of a period paid in advance. Used when a cloud marketplace takes
   * over a project's billing (ProjectService.moveBillingToMarketplace): the
   * card is charged for what it already owes and nothing after, and the
   * marketplace bills from that moment on.
   *
   * Lenient like cancelSubscription: the marketplace has already started
   * billing by the time this runs, so a failure here is logged for follow-up
   * rather than undoing the move.
   */
  @CaptureSpan()
  public async cancelSubscriptionWithFinalInvoice(
    subscriptionId: string,
  ): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    try {
      await this.stripe.subscriptions.del(subscriptionId, {
        invoice_now: true,
        prorate: true,
      });
    } catch (err) {
      logger.error(
        `Could not cancel subscription ${subscriptionId} with a final invoice after its project moved to marketplace billing.`,
        { subscriptionId } as LogAttributes,
      );
      logger.error(err, { subscriptionId } as LogAttributes);
    }
  }

  /*
   * Moves the trial end of a project's subscriptions to a new date.
   *
   * Both the flat-fee subscription and the metered subscription have to move
   * together: they were created with the same trial_end (see subscribeToPlan),
   * and leaving the metered one behind would start billing usage while the
   * customer still believes they are on trial.
   *
   * Customers usually ask for more time once their trial has already turned
   * into a paid subscription, and the extension is free for them too: the
   * usage accrued in the billing period it closes is cleared rather than
   * invoiced (see getItemsClearingAccruedUsage).
   *
   * Every subscription is checked before any is changed, and then the changes
   * go to Stripe in this order:
   *
   * 1. The accrued usage is cleared, in an update of its own. Moving
   *    trial_end closes the billing period, and Stripe bills the period it
   *    closes from the usage recorded BEFORE the request - deleting the items
   *    with clear_usage in the same request as the trial does not take that
   *    usage off the closing invoice. Sent together, Stripe charged a
   *    customer with a card on file for the usage on the spot, and refused
   *    the whole update for a customer with none ("This customer has no
   *    attached payment source or default payment method"), which is the
   *    usual state of a trial that lapsed. Cleared first, the period closes
   *    empty and its invoice is 0, card or no card.
   * 2. The metered subscription's trial moves. It is the one that can still
   *    fail - usage reported in between, the provider being unavailable - so
   *    it goes first: a refusal leaves both trials where they were.
   * 3. The flat-fee subscription's trial moves.
   *
   * Each step can be sent again, so an extension that stopped part-way is
   * finished by extending again: clearing a subscription with nothing on it
   * changes nothing, and moving a trial to the date it already has neither
   * invoices nor moves anything. A refusal reaches the admin as the
   * provider's own reason rather than an opaque 500 (writePaymentProvider).
   */
  @CaptureSpan()
  public async extendTrial(data: {
    subscriptionId: string;
    meteredSubscriptionId?: string | undefined;
    trialEndsAt: Date;
  }): Promise<void> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    if (!OneUptimeDate.isInTheFuture(data.trialEndsAt)) {
      throw new BadDataException(Errors.BillingService.TRIAL_END_DATE_IN_PAST);
    }

    if (
      OneUptimeDate.isAfter(
        data.trialEndsAt,
        OneUptimeDate.getSomeDaysAfter(MAX_TRIAL_LENGTH_IN_DAYS),
      )
    ) {
      throw new BadDataException(
        Errors.BillingService.TRIAL_END_DATE_TOO_FAR_IN_FUTURE,
      );
    }

    const subscriptionIds: Array<string> = [data.subscriptionId];

    if (data.meteredSubscriptionId) {
      subscriptionIds.push(data.meteredSubscriptionId);
    }

    /*
     * Validate every subscription before touching any of them. Updating the
     * flat-fee subscription and then discovering the metered one is cancelled
     * would leave the project's two subscriptions on different trial dates.
     */
    const subscriptions: Array<{
      subscriptionId: string;
      subscription: Stripe.Subscription;
    }> = [];

    for (const subscriptionId of subscriptionIds) {
      const subscription: Stripe.Subscription =
        await this.getSubscription(subscriptionId);

      if (!subscription) {
        throw new BadDataException(
          Errors.BillingService.SUBSCRIPTION_NOT_FOUND,
        );
      }

      if (
        subscription.status === "canceled" ||
        subscription.status === "incomplete_expired"
      ) {
        throw new BadDataException(
          Errors.BillingService.CANNOT_EXTEND_TRIAL_ON_CANCELLED_SUBSCRIPTION,
        );
      }

      subscriptions.push({
        subscriptionId: subscriptionId,
        subscription: subscription,
      });
    }

    // 1. Clear the accrued usage, before any trial moves.
    for (const { subscriptionId, subscription } of subscriptions) {
      const itemsClearingAccruedUsage: Array<Stripe.SubscriptionUpdateParams.Item> =
        this.getItemsClearingAccruedUsage(subscription);

      if (itemsClearingAccruedUsage.length === 0) {
        continue;
      }

      await this.writePaymentProvider({
        write: () => {
          return this.stripe.subscriptions.update(subscriptionId, {
            items: itemsClearingAccruedUsage,

            /*
             * Nothing here is billed: the deleted items take their usage
             * with them, and the prices put back start empty. Spelled out
             * anyway, so an item change can never raise a proration.
             */
            proration_behavior: "none",
          });
        },
        actionDescription: "clear the usage accrued before extending the trial",
      });

      // Usage waived is free service handed out, so it is logged like the extension itself.
      logger.info(
        `Cleared the usage accrued in the current billing period of subscription ${subscriptionId}, so extending its trial does not invoice it`,
      );
    }

    // 2 and 3. Move the trials, the metered subscription's first.
    const subscriptionIdsInTrialMoveOrder: Array<string> =
      data.meteredSubscriptionId
        ? [data.meteredSubscriptionId, data.subscriptionId]
        : [data.subscriptionId];

    for (const subscriptionId of subscriptionIdsInTrialMoveOrder) {
      await this.writePaymentProvider({
        write: () => {
          return this.stripe.subscriptions.update(subscriptionId, {
            trial_end: OneUptimeDate.toUnixTimestamp(data.trialEndsAt),

            /*
             * Setting trial_end also moves the billing cycle anchor to that
             * date. With the default proration behaviour Stripe raises
             * proration line items for the shifted period, which is exactly
             * the surprise invoice extending a trial is meant to prevent -
             * so prorations are disabled. That covers the flat fee only:
             * usage is never prorated, and was cleared in step 1 instead.
             *
             * No items ride along, ever: Stripe would bill the closing
             * period from the usage they still carry, charging a card or
             * refusing a customer who has none.
             */
            proration_behavior: "none",
          });
        },
        actionDescription: "extend the trial",
      });

      logger.debug(
        `Extended trial for subscription ${subscriptionId} to ${data.trialEndsAt.toISOString()}`,
      );
    }
  }

  /*
   * The item changes that keep a trial extension from invoicing the usage a
   * subscription has accrued in its current billing period.
   *
   * Moving trial_end closes that period, and usage is not subject to
   * proration: Stripe invoices the usage recorded in the closed period on the
   * spot, whatever proration_behavior says. Usage already recorded can only
   * be taken off by deleting its item with clear_usage, so each metered item
   * is deleted that way and its price is put back as a new, empty item, and
   * the subscription keeps every price it had.
   *
   * These changes go to Stripe in an update of their own, BEFORE the update
   * that moves the trial (extendTrial says why). In the same update, Stripe
   * still bills the closing period from the usage recorded before it.
   *
   * A subscription still in its trial has nothing to clear - usage in a trial
   * is never invoiced. Nothing is lost for later either: the daily usage
   * report (MeteredPlan:ReportTelemetryMeteredPlan) fills the new items in
   * again, inside the extended trial, so it is free as well.
   */
  private getItemsClearingAccruedUsage(
    subscription: Stripe.Subscription,
  ): Array<Stripe.SubscriptionUpdateParams.Item> {
    if (this.isSubscriptionTrialing(subscription)) {
      return [];
    }

    const meteredItems: Array<Stripe.SubscriptionItem> =
      subscription.items.data.filter((item: Stripe.SubscriptionItem) => {
        return item.price?.recurring?.usage_type === "metered";
      });

    const deletedItems: Array<Stripe.SubscriptionUpdateParams.Item> =
      meteredItems.map(
        (
          item: Stripe.SubscriptionItem,
        ): Stripe.SubscriptionUpdateParams.Item => {
          return {
            id: item.id,
            deleted: true,
            clear_usage: true,
          };
        },
      );

    const replacementItems: Array<Stripe.SubscriptionUpdateParams.Item> =
      meteredItems.map(
        (
          item: Stripe.SubscriptionItem,
        ): Stripe.SubscriptionUpdateParams.Item => {
          const replacementItem: Stripe.SubscriptionUpdateParams.Item = {
            price: item.price.id,
          };

          // Whatever else was set on the item by hand stays with its price.
          if (item.metadata && Object.keys(item.metadata).length > 0) {
            replacementItem.metadata = item.metadata;
          }

          if (item.tax_rates && item.tax_rates.length > 0) {
            replacementItem.tax_rates = item.tax_rates.map(
              (taxRate: Stripe.TaxRate): string => {
                return taxRate.id;
              },
            );
          }

          return replacementItem;
        },
      );

    return [...deletedItems, ...replacementItems];
  }

  @CaptureSpan()
  public async getSubscriptionStatus(
    subscriptionId: string,
  ): Promise<SubscriptionStatus> {
    const subscription: Stripe.Subscription =
      await this.getSubscription(subscriptionId);
    return subscription.status as SubscriptionStatus;
  }

  @CaptureSpan()
  public async getSubscription(
    subscriptionId: string,
  ): Promise<Stripe.Subscription> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const subscription: Stripe.Response<Stripe.Subscription> =
      await this.readPaymentProvider(() => {
        return this.stripe.subscriptions.retrieve(subscriptionId);
      });

    return subscription;
  }

  /*
   * One page of the account's subscriptions, newest first, of every status
   * (cancelled ones too): what the daily reconciliation of projects'
   * subscription statuses reads, a hundred subscriptions a call
   * (SubscriptionStatusReconciliation, #12352).
   */
  @CaptureSpan()
  public async listSubscriptionStatuses(data: {
    startingAfter: string | null;
    limit: number;
  }): Promise<SubscriptionStatusPage> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const params: Stripe.SubscriptionListParams = {
      status: "all",
      limit: data.limit,
    };

    if (data.startingAfter) {
      params.starting_after = data.startingAfter;
    }

    let page: Stripe.ApiList<Stripe.Subscription>;

    try {
      page = await this.readPaymentProvider(() => {
        return this.stripe.subscriptions.list(params);
      });
    } catch (err) {
      /*
       * Stripe answers resource_missing for a subscription to start after
       * that it does not have: another account's, or gone.
       */
      if (data.startingAfter && this.isMissingListCursor(err)) {
        throw new SubscriptionStatusCursorMissingError(data.startingAfter);
      }

      throw err;
    }

    return {
      subscriptions: page.data.map((subscription: Stripe.Subscription) => {
        return {
          id: subscription.id,
          status: subscription.status as SubscriptionStatus,
        };
      }),
      hasMore: page.has_more,
    };
  }

  /*
   * Whether the customer has an invoice to pay - an open or uncollectible
   * one among its latest hundred: what decides the status kept for an
   * inactive subscription (SubscriptionStatusSync.getStatusToStore).
   */
  @CaptureSpan()
  public async hasUnpaidInvoices(customerId: string): Promise<boolean> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    const invoices: Stripe.ApiList<Stripe.Invoice> =
      await this.readPaymentProvider(() => {
        return this.stripe.invoices.list({
          customer: customerId,
          limit: 100,
        });
      });

    return invoices.data.some((invoice: Stripe.Invoice): boolean => {
      return invoice.status === "open" || invoice.status === "uncollectible";
    });
  }

  @CaptureSpan()
  public async getInvoice(
    customerId: string,
    invoiceId: string,
  ): Promise<Invoice> {
    if (!this.isBillingEnabled()) {
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    logger.debug("Getting invoice");
    logger.debug(invoiceId);
    logger.debug(customerId);

    const invoice: Stripe.Response<Stripe.Invoice> =
      await this.stripe.invoices.retrieve(invoiceId);

    if (!invoice) {
      throw new BadDataException(Errors.BillingService.INVOICE_NOT_FOUND);
    }

    return {
      id: invoice.id!,
      amount: invoice.amount_due,
      currencyCode: invoice.currency,
      subscriptionId: invoice.subscription?.toString() || undefined,
      status: invoice.status?.toString() || "Unknown",
      downloadableLink: invoice.invoice_pdf?.toString() || "",
      customerId: invoice.customer?.toString() || "",
      invoiceDate: invoice.created
        ? new Date(invoice.created * 1000)
        : OneUptimeDate.getCurrentDate(),
      invoiceNumber: invoice.number || undefined,
      paymentIntentId: invoice.payment_intent?.toString() || undefined,
    };
  }

  @CaptureSpan()
  public async getPaymentIntentClientSecret(
    paymentIntentId: string,
  ): Promise<string> {
    const paymentIntent: Stripe.Response<Stripe.PaymentIntent> =
      await this.stripe.paymentIntents.retrieve(paymentIntentId);

    if (!paymentIntent.client_secret) {
      throw new APIException(Errors.BillingService.CLIENT_SECRET_MISSING);
    }

    return paymentIntent.client_secret;
  }

  /*
   * What a PaymentIntent is doing right now. An open invoice's PaymentIntent
   * can be waiting on the cardholder (requires_action), already failed
   * (requires_payment_method), or still with the bank (processing - an India
   * e-mandate card debit sits there for about a day). Only the first can be
   * finished in the browser, so callers have to look before handing a client
   * secret out.
   */
  @CaptureSpan()
  public async getPaymentIntent(
    paymentIntentId: string,
  ): Promise<PaymentIntentState> {
    const paymentIntent: Stripe.Response<Stripe.PaymentIntent> =
      await this.readPaymentProvider(() => {
        return this.stripe.paymentIntents.retrieve(paymentIntentId);
      });

    const paymentMethod: string | Stripe.PaymentMethod | null =
      paymentIntent.payment_method;

    return {
      id: paymentIntent.id,
      status: paymentIntent.status,
      clientSecret: paymentIntent.client_secret || undefined,
      paymentMethodId:
        typeof paymentMethod === "string"
          ? paymentMethod
          : paymentMethod?.id || undefined,
      lastPaymentErrorMessage:
        paymentIntent.last_payment_error?.message || undefined,
    };
  }

  @CaptureSpan()
  public async getPaymentIntentIdFromInvoice(
    invoiceId: string,
  ): Promise<string> {
    const invoice: Stripe.Response<Stripe.Invoice> =
      await this.stripe.invoices.retrieve(invoiceId);

    if (!invoice) {
      throw new BadDataException(Errors.BillingService.INVOICE_NOT_FOUND);
    }

    if (!invoice.payment_intent) {
      throw new BadDataException(
        Errors.BillingService.PAYMENT_INTENT_NOT_FOUND,
      );
    }

    return invoice.payment_intent.toString();
  }

  @CaptureSpan()
  public async getInvoices(customerId: string): Promise<Array<Invoice>> {
    const invoices: Stripe.ApiList<Stripe.Invoice> =
      await this.stripe.invoices.list({
        customer: customerId,
        limit: 100,
      });

    let billingInvoices: Array<Invoice> = invoices.data.map(
      (invoice: Stripe.Invoice) => {
        return {
          id: invoice.id!,
          amount: invoice.amount_due,
          currencyCode: invoice.currency,
          subscriptionId: invoice.subscription?.toString() || undefined,
          status: invoice.status?.toString() || "Unknown",
          downloadableLink: invoice.invoice_pdf?.toString() || "",
          customerId: invoice.customer?.toString() || "",
          invoiceDate: invoice.created
            ? new Date(invoice.created * 1000)
            : OneUptimeDate.getCurrentDate(),
          invoiceNumber: invoice.number || undefined,
          paymentIntent: invoice.payment_intent?.toString() || undefined,
        };
      },
    );

    // sort by date in descending order.
    billingInvoices = billingInvoices.sort((a: Invoice, b: Invoice) => {
      return a.invoiceDate.getTime() - b.invoiceDate.getTime();
    });

    return billingInvoices;
  }

  @CaptureSpan()
  public async sendInvoiceByEmail(
    invoiceId: string,
    recipientEmails?: Array<Email>,
    projectId?: ObjectID,
  ): Promise<void> {
    const recipientsForLog: string = (recipientEmails || [])
      .map((e: Email): string => {
        return e.toString();
      })
      .join(", ");
    logger.debug(
      `[Invoice Email] sendInvoiceByEmail called for invoice: ${invoiceId}, recipients: ${recipientsForLog}`,
    );

    if (!this.isBillingEnabled()) {
      logger.debug(
        `[Invoice Email] Billing not enabled, skipping send for invoice: ${invoiceId}`,
      );
      throw new BadDataException(Errors.BillingService.BILLING_NOT_ENABLED);
    }

    try {
      // Fetch invoice details from Stripe
      logger.debug(
        `[Invoice Email] Fetching invoice ${invoiceId} details from Stripe`,
      );
      const stripeInvoice: Stripe.Invoice =
        await this.stripe.invoices.retrieve(invoiceId);

      if (!stripeInvoice) {
        logger.error(
          `[Invoice Email] Invoice ${invoiceId} not found in Stripe`,
          { projectId: projectId?.toString() } as LogAttributes,
        );
        return;
      }

      /*
       * Determine recipient list. Fall back to the invoice's customer email when no
       * explicit recipients were supplied by the caller.
       */
      let toEmails: Array<Email> = recipientEmails || [];
      if (toEmails.length === 0 && stripeInvoice.customer_email) {
        try {
          toEmails = Email.parseList(stripeInvoice.customer_email);
        } catch (err) {
          logger.error(
            `[Invoice Email] Failed to parse Stripe customer_email "${stripeInvoice.customer_email}" for invoice ${invoiceId}: ${err}`,
          );
        }
      }

      if (toEmails.length === 0) {
        logger.error(
          `[Invoice Email] No recipient email found for invoice ${invoiceId}`,
          { projectId: projectId?.toString() } as LogAttributes,
        );
        return;
      }

      // Format invoice data for email
      const invoiceNumber: string = stripeInvoice.number || invoiceId;
      const invoiceDate: string = stripeInvoice.created
        ? OneUptimeDate.getDateAsFormattedString(
            new Date(stripeInvoice.created * 1000),
          )
        : OneUptimeDate.getDateAsFormattedString(
            OneUptimeDate.getCurrentDate(),
          );
      const amount: string = `${(stripeInvoice.amount_due / 100).toFixed(2)} ${stripeInvoice.currency?.toUpperCase() || "USD"}`;
      const invoicePdfUrl: string | undefined =
        stripeInvoice.invoice_pdf || undefined;
      const description: string | undefined =
        stripeInvoice.description || undefined;

      // Build dashboard links
      let dashboardLink: string | undefined = undefined;
      let usageLink: string | undefined = undefined;
      if (projectId && DashboardClientUrl) {
        dashboardLink = `${DashboardClientUrl.toString()}/dashboard/${projectId.toString()}/settings/billing`;
        usageLink = `${DashboardClientUrl.toString()}/dashboard/${projectId.toString()}/settings/usage-history`;
      }

      for (const toEmail of toEmails) {
        logger.debug(
          `[Invoice Email] Sending invoice email to ${toEmail.toString()} - Invoice #${invoiceNumber}, Amount: ${amount}`,
        );
        try {
          await MailService.sendMail(
            {
              toEmail: toEmail,
              templateType: EmailTemplateType.Invoice,
              vars: {
                invoiceNumber: invoiceNumber,
                invoiceDate: invoiceDate,
                amount: amount,
                description: description || "",
                invoicePdfUrl: invoicePdfUrl || "",
                dashboardLink: dashboardLink || "",
                usageLink: usageLink || "",
              },
              subject: `Invoice #${invoiceNumber} from OneUptime`,
              isSubjectLiteral: true,
            },
            {
              projectId: projectId,
            },
          );

          logger.debug(
            `[Invoice Email] Successfully sent invoice ${invoiceId} email to ${toEmail.toString()}`,
          );
        } catch (perRecipientErr) {
          // Keep going for the remaining recipients if one fails.
          logger.error(
            `[Invoice Email] Failed to send invoice ${invoiceId} to ${toEmail.toString()}: ${perRecipientErr}`,
            { projectId: projectId?.toString() } as LogAttributes,
          );
        }
      }
    } catch (err) {
      logger.error(
        `[Invoice Email] Failed to send invoice ${invoiceId} by email: ${err}`,
        { projectId: projectId?.toString() } as LogAttributes,
      );
      // Don't throw - sending email is not critical
    }
  }

  @CaptureSpan()
  public async shouldSendInvoicesByEmail(customerId: string): Promise<boolean> {
    logger.debug(
      `[Invoice Email] shouldSendInvoicesByEmail called for customer: ${customerId}`,
    );

    if (!this.isBillingEnabled()) {
      logger.debug(
        `[Invoice Email] Billing not enabled, returning false for customer: ${customerId}`,
      );
      return false;
    }

    try {
      logger.debug(
        `[Invoice Email] Retrieving customer ${customerId} from Stripe to check preference`,
      );
      const customer: Stripe.Response<
        Stripe.Customer | Stripe.DeletedCustomer
      > = await this.stripe.customers.retrieve(customerId);

      if (!customer || customer.deleted) {
        logger.debug(
          `[Invoice Email] Customer ${customerId} not found or deleted, returning false`,
        );
        return false;
      }

      const metadata: Stripe.Metadata = (customer as Stripe.Customer).metadata;
      const sendInvoicesByEmail: boolean =
        metadata?.["send_invoices_by_email"] === "true";
      logger.debug(
        `[Invoice Email] Customer ${customerId} metadata.send_invoices_by_email = "${metadata?.["send_invoices_by_email"]}", result: ${sendInvoicesByEmail}`,
      );
      return sendInvoicesByEmail;
    } catch (err) {
      logger.error(
        `[Invoice Email] Failed to check invoice email preference for customer ${customerId}: ${err}`,
        { customerId } as LogAttributes,
      );
      return false;
    }
  }

  @CaptureSpan()
  public async generateInvoiceAndChargeCustomer(
    customerId: string,
    itemText: string,
    amountInUsd: number,
    options?: {
      sendInvoiceByEmail?: boolean | undefined;
      recipientEmails?: Array<Email> | undefined;
      projectId?: ObjectID | undefined;
    },
  ): Promise<void> {
    const sendInvoiceByEmail: boolean = options?.sendInvoiceByEmail || false;
    const recipientEmails: Array<Email> | undefined = options?.recipientEmails;
    const projectId: ObjectID | undefined = options?.projectId;

    const recipientsForLog: string = (recipientEmails || [])
      .map((e: Email): string => {
        return e.toString();
      })
      .join(", ");
    logger.debug(
      `[Invoice Email] generateInvoiceAndChargeCustomer called - customer: ${customerId}, amount: $${amountInUsd}, sendInvoiceByEmail: ${sendInvoiceByEmail}, recipients: ${recipientsForLog}, projectId: ${projectId?.toString()}`,
    );

    /*
     * Prepaid balance top-ups (SMS/call/WhatsApp balance, AI credits, manual
     * and auto-recharge) must never inherit a customer-level Stripe coupon
     * (#11862): staff commonly apply a 100%-off coupon to a Stripe Customer to
     * make a project's subscription free, and without `discounts: ""` Stripe
     * copies that coupon onto every standalone invoice, finalizing the top-up
     * at $0 while OneUptime still credits the balance in full.
     *
     * Note on stripe-node v10 serialization: `discounts: ""` serializes to
     * `discounts=` (Stripe's documented way to clear inherited customer
     * discounts), whereas `discounts: []` is dropped by `qs.stringify` and
     * would silently inherit the customer's coupon.
     */
    const invoice: Stripe.Invoice = await this.stripe.invoices.create({
      customer: customerId,
      auto_advance: true, // do not automatically charge.
      collection_method: "charge_automatically",
      discounts: "",
    });

    if (!invoice || !invoice.id) {
      logger.error(
        `[Invoice Email] Failed to create invoice for customer ${customerId}`,
        { projectId: projectId?.toString() } as LogAttributes,
      );
      throw new APIException(Errors.BillingService.INVOICE_NOT_GENERATED);
    }

    logger.debug(
      `[Invoice Email] Created invoice ${invoice.id} for customer ${customerId}`,
    );

    const amountInCents: number = Math.round(amountInUsd * 100);

    await this.stripe.invoiceItems.create({
      invoice: invoice.id,
      amount: amountInCents,
      description: itemText,
      customer: customerId,
      /*
       * Belt-and-suspenders alongside `discounts: ""` on the invoice: mark the
       * top-up line item non-discountable so no coupon or discount can ever
       * reduce a prepaid balance charge.
       */
      discountable: false,
    });

    logger.debug(
      `[Invoice Email] Added invoice item to invoice ${invoice.id}: ${itemText}, $${amountInUsd}`,
    );

    const finalizedInvoice: Stripe.Invoice =
      await this.stripe.invoices.finalizeInvoice(invoice.id!);
    logger.debug(`[Invoice Email] Finalized invoice ${invoice.id}`);

    /*
     * Defense-in-depth: refuse to pay or credit the balance if a discount was
     * still applied to the finalized top-up invoice (for example, by an
     * external Stripe webhook or an unexpected API behavior). Legitimate
     * customer cash credit balances (`starting_balance` / `ending_balance`)
     * do not appear in `total_discount_amounts` and are unaffected.
     */
    const totalDiscountInCents: number =
      this.getInvoiceTotalDiscountInCents(finalizedInvoice);

    if (totalDiscountInCents > 0) {
      logger.error(
        `[Invoice Email] Refusing top-up invoice ${invoice.id} for customer ${customerId}: unexpected discount of ${totalDiscountInCents} cents was applied to a prepaid balance charge.`,
        { projectId: projectId?.toString() } as LogAttributes,
      );

      if (
        finalizedInvoice.status !== "paid" &&
        finalizedInvoice.status !== "void"
      ) {
        try {
          await this.voidInvoice(invoice.id!);
        } catch (voidErr) {
          logger.error(
            `[Invoice Email] Failed to void unexpectedly discounted invoice ${invoice.id}: ${voidErr}`,
            { projectId: projectId?.toString() } as LogAttributes,
          );
        }
      }

      throw new APIException(
        "A discount was unexpectedly applied to this prepaid balance invoice. The balance was not credited.",
      );
    }

    try {
      await this.payInvoice(customerId, invoice.id!);
      logger.debug(`[Invoice Email] Paid invoice ${invoice.id}`);

      // Send invoice by email if requested
      if (sendInvoiceByEmail) {
        logger.debug(
          `[Invoice Email] sendInvoiceByEmail is true, sending invoice ${invoice.id} by email`,
        );
        await this.sendInvoiceByEmail(invoice.id!, recipientEmails, projectId);
      } else {
        logger.debug(
          `[Invoice Email] sendInvoiceByEmail is false, skipping email for invoice ${invoice.id}`,
        );
      }
    } catch (err) {
      logger.error(
        `[Invoice Email] Failed to pay invoice ${invoice.id}, voiding: ${err}`,
        { projectId: projectId?.toString() } as LogAttributes,
      );
      // mark invoice as failed and do not collect payment.
      await this.voidInvoice(invoice.id!);
      throw err;
    }
  }

  private getInvoiceTotalDiscountInCents(
    invoice: Stripe.Invoice | null | undefined,
  ): number {
    const discountAmounts: Array<Stripe.Invoice.TotalDiscountAmount> =
      invoice?.total_discount_amounts || [];

    return discountAmounts.reduce(
      (
        sum: number,
        discountAmount: Stripe.Invoice.TotalDiscountAmount,
      ): number => {
        return (
          sum +
          (typeof discountAmount?.amount === "number"
            ? discountAmount.amount
            : 0)
        );
      },
      0,
    );
  }

  @CaptureSpan()
  public async voidInvoice(invoiceId: string): Promise<Stripe.Invoice> {
    const invoice: Stripe.Invoice =
      await this.stripe.invoices.voidInvoice(invoiceId);

    return invoice;
  }

  /*
   * Returns true if the error is attributable to the payment method itself
   * (declined, expired, unusable), meaning paying with a different payment
   * method may succeed.
   *
   * Not retryable:
   * - invoice_payment_intent_requires_action (3DS/SCA): the invoice already
   *   has a payment in flight that is waiting on the cardholder. A second
   *   card would be a second debit, wherever the call came from.
   * - authentication_required, but only when the caller can put the
   *   authentication prompt in front of the cardholder. That is the
   *   interactive route, which hands the browser the client secret; charging
   *   a backup card there would move the invoice off the card the customer
   *   chose and leave the prompt unanswered. Unattended callers
   *   (generateInvoiceAndChargeCustomer, behind the SMS/call and AI balance
   *   recharge) have no browser to prompt and no second chance: their invoice
   *   is voided on failure, so the authentication could never be completed
   *   anywhere. There, another card is the only way the balance gets topped
   *   up and paging keeps working.
   * - Invoice-state or connectivity errors: another payment method would
   *   not help, and if the outcome of the attempt is unknown a retry could
   *   double-charge the customer.
   *
   * Note: most bank debit (ACH/SEPA/BACS) failures are asynchronous — the
   * pay call succeeds and the failure arrives days later via webhook — so
   * failover only catches the synchronous ones (unverified/unusable
   * accounts).
   */
  private canRetryWithDifferentPaymentMethod(
    err: unknown,
    options: { canSurfaceAuthenticationPrompt: boolean },
  ): boolean {
    const stripeError: { type?: string; code?: string } = err as {
      type?: string;
      code?: string;
    };

    if (stripeError?.code === INVOICE_REQUIRES_ACTION_ERROR_CODE) {
      return false;
    }

    if (
      options.canSurfaceAuthenticationPrompt &&
      AUTHENTICATION_REQUIRED_ERROR_CODES.includes(stripeError?.code || "")
    ) {
      return false;
    }

    if (stripeError?.type === "StripeCardError") {
      return true;
    }

    return Boolean(
      stripeError?.code?.startsWith("payment_method_") ||
        stripeError?.code?.startsWith("bank_account_"),
    );
  }

  /*
   * Pays an invoice, falling back to the customer's other cards when one is
   * declined.
   *
   * canSurfaceAuthenticationPrompt says whether the caller is able to show the
   * cardholder an authentication prompt - true for the interactive
   * /billing-invoices/pay route, false (the default) for the unattended
   * recharge paths, which have nobody to prompt.
   */
  @CaptureSpan()
  public async payInvoice(
    customerId: string,
    invoiceId: string,
    options?: { canSurfaceAuthenticationPrompt?: boolean | undefined },
  ): Promise<Invoice> {
    // after the invoice is paid, // please fetch subscription and check the status.
    const paymentMethods: Array<PaymentMethod> =
      await this.getPaymentMethods(customerId);

    if (paymentMethods.length === 0) {
      throw new BadDataException(Errors.BillingService.NO_PAYMENTS_METHODS);
    }

    /*
     * getPaymentMethods returns the default payment method first. If it is
     * declined, fall back to the customer's other payment methods before
     * giving up. Attempts are capped to bound decline traffic on unattended
     * retry paths (e.g. recharge-on-low-balance), which create a fresh
     * invoice and retry on every cycle.
     */
    const maxPaymentMethodsToTry: number = 3;
    let lastError: unknown = null;

    for (const paymentMethod of paymentMethods.slice(
      0,
      maxPaymentMethodsToTry,
    )) {
      try {
        const invoice: Stripe.Invoice = await this.stripe.invoices.pay(
          invoiceId,
          {
            payment_method: paymentMethod.id,
          },
        );

        return {
          id: invoice.id!,
          amount: invoice.amount_due,
          currencyCode: invoice.currency,
          subscriptionId: invoice.subscription?.toString() || undefined,
          status: invoice.status?.toString() || "Unknown",
          downloadableLink: invoice.invoice_pdf?.toString() || "",
          customerId: invoice.customer?.toString() || "",
          invoiceDate: invoice.created
            ? new Date(invoice.created * 1000)
            : OneUptimeDate.getCurrentDate(),
          invoiceNumber: invoice.number || undefined,
        };
      } catch (err) {
        logger.error(
          `Failed to pay invoice ${invoiceId} with payment method ${paymentMethod.type} ending in ${paymentMethod.last4Digits}: ${err}`,
        );

        if (
          !this.canRetryWithDifferentPaymentMethod(err, {
            canSurfaceAuthenticationPrompt: Boolean(
              options?.canSurfaceAuthenticationPrompt,
            ),
          })
        ) {
          throw err;
        }

        lastError = err;
      }
    }

    throw lastError;
  }

  @CaptureSpan()
  public verifyWebhookSignature(
    payload: string | Buffer,
    signature: string,
  ): Stripe.Event {
    logger.debug(`[Invoice Email] verifyWebhookSignature called`);

    if (!BillingWebhookSecret) {
      logger.error(`[Invoice Email] Billing webhook secret is not configured`);
      throw new BadDataException("Billing webhook secret is not configured");
    }

    logger.debug(
      `[Invoice Email] Verifying webhook signature with secret (length: ${BillingWebhookSecret.length})`,
    );
    const event: Stripe.Event = this.stripe.webhooks.constructEvent(
      payload,
      signature,
      BillingWebhookSecret,
    );
    logger.debug(
      `[Invoice Email] Webhook signature verified, event type: ${event.type}, event id: ${event.id}`,
    );
    return event;
  }

  private recordBillingWebhookMetric(
    eventType: string,
    outcome: "processed" | "ignored" | "error",
  ): void {
    if (
      typeof Telemetry.isMetricsEnabled !== "function" ||
      !Telemetry.isMetricsEnabled() ||
      typeof AppMetrics.getBillingWebhookCounter !== "function"
    ) {
      return;
    }

    try {
      AppMetrics.getBillingWebhookCounter().add(1, {
        "billing.event.type": eventType || "unknown",
        outcome,
      });
    } catch {
      // Ignore metrics errors.
    }
  }

  /*
   * A subscription's status changed, or whether its customer has an
   * invoice to pay: the statuses of the project that holds it are brought up
   * to date before the webhook answers (SubscriptionStatusSync, #12352).
   * Like every event here, a failure is logged and the webhook still answers
   * Stripe: the daily reconciliation (PaymentProvider:CheckSubscriptionStatus)
   * writes what this could not.
   */
  private async syncSubscriptionStatuses(event: Stripe.Event): Promise<void> {
    try {
      const result: SubscriptionStatusSyncResult =
        await this.subscriptionStatusSync.syncFromWebhookEvent(event);

      this.recordBillingWebhookMetric(
        event.type,
        result.failed > 0
          ? "error"
          : result.subscriptionsFound > 0
            ? "processed"
            : "ignored",
      );
    } catch (err) {
      this.recordBillingWebhookMetric(event.type, "error");
      logger.error(
        `Could not bring the subscription statuses of Stripe event ${event.id} (${event.type}) up to date; the daily reconciliation will: ${err}`,
      );
    }
  }

  /*
   * A payment method attached to or detached from a customer: whether the
   * customer's project has one is read again from Stripe - not taken from
   * the event, which may be older than the last change - and kept on the
   * project (#12353). A detached method no longer names its customer: the
   * event's previous attributes do. Like every event here, a failure is
   * logged and the webhook still answers Stripe; the kept answer is read
   * again once it ages out.
   */
  private async refreshKeptPaymentMethod(event: Stripe.Event): Promise<void> {
    const paymentMethod: Stripe.PaymentMethod | undefined = event.data
      .object as Stripe.PaymentMethod | undefined;
    const previous: { customer?: string | Stripe.Customer | null } = (event.data
      .previous_attributes || {}) as {
      customer?: string | Stripe.Customer | null;
    };

    const customer: string | Stripe.Customer | null =
      paymentMethod?.customer || previous.customer || null;
    const customerId: string | null =
      typeof customer === "string" ? customer : customer?.id || null;

    if (!customerId) {
      this.recordBillingWebhookMetric(event.type, "ignored");
      return;
    }

    try {
      const isProjectCustomer: boolean =
        await PayAsYouGoBillingService.refreshKeptPaymentMethod(customerId);

      this.recordBillingWebhookMetric(
        event.type,
        isProjectCustomer ? "processed" : "ignored",
      );
    } catch (err) {
      this.recordBillingWebhookMetric(event.type, "error");
      logger.error(
        `Could not read again whether customer ${customerId} has a payment method, for Stripe event ${event.id} (${event.type}); it is read again when the kept answer ages out: ${err}`,
      );
    }
  }

  @CaptureSpan()
  public async handleWebhookEvent(event: Stripe.Event): Promise<void> {
    logger.debug(
      `[Invoice Email] handleWebhookEvent called - event type: ${event.type}, event id: ${event.id}`,
    );

    if (!this.isBillingEnabled()) {
      logger.debug(
        `[Invoice Email] Billing not enabled, ignoring webhook event ${event.id}`,
      );
      this.recordBillingWebhookMetric(event.type, "ignored");
      return;
    }

    /*
     * A first payment and a subscription ending, as marketing events
     * (BillingMarketingEvents). In the background: a marketing endpoint,
     * PostHog or Google Analytics being slow or down must neither fail nor
     * hold up the webhook, or Stripe would send it again.
     */
    this.marketingEvents.reportInBackground(event);

    if (SubscriptionStatusSync.isStatusEvent(event.type)) {
      await this.syncSubscriptionStatuses(event);
      return;
    }

    if (PAYMENT_METHOD_STRIPE_WEBHOOK_EVENTS.includes(event.type)) {
      await this.refreshKeptPaymentMethod(event);
      return;
    }

    // Handle invoice.finalized event to send invoice by email if customer has opted in
    if (event.type === "invoice.finalized") {
      logger.debug(
        `[Invoice Email] Processing invoice.finalized event ${event.id}`,
      );
      const invoice: Stripe.Invoice = event.data.object as Stripe.Invoice;

      logger.debug(
        `[Invoice Email] Invoice details - id: ${invoice.id}, number: ${invoice.number}, customer: ${invoice.customer}, status: ${invoice.status}`,
      );

      if (!invoice.customer) {
        logger.debug(
          `[Invoice Email] No customer on invoice ${invoice.id}, skipping`,
        );
        this.recordBillingWebhookMetric(event.type, "ignored");
        return;
      }

      const customerId: string =
        typeof invoice.customer === "string"
          ? invoice.customer
          : invoice.customer.id;

      logger.debug(
        `[Invoice Email] Extracted customer ID: ${customerId} from invoice ${invoice.id}`,
      );

      try {
        logger.debug(
          `[Invoice Email] Checking if customer ${customerId} has invoice emails enabled`,
        );
        const shouldSend: boolean =
          await this.shouldSendInvoicesByEmail(customerId);

        if (shouldSend && invoice.id) {
          logger.debug(
            `[Invoice Email] Customer ${customerId} has invoice emails enabled, looking up project`,
          );

          // Find the project by Stripe customer ID
          const project: Project | null = await ProjectService.findOneBy({
            query: {
              paymentProviderCustomerId: customerId,
            },
            select: {
              _id: true,
              financeAccountingEmail: true,
            },
            props: {
              isRoot: true,
            },
          });

          let recipientEmails: Array<Email> | undefined = undefined;
          let projectId: ObjectID | undefined = undefined;

          if (project) {
            projectId = project.id || undefined;
            if (project.financeAccountingEmail) {
              try {
                recipientEmails = Email.parseList(
                  project.financeAccountingEmail,
                );
              } catch (parseErr) {
                /*
                 * Log and fall back to Stripe customer email rather than dropping
                 * the invoice delivery entirely due to a malformed address.
                 */
                logger.error(
                  `[Invoice Email] Failed to parse financeAccountingEmail for project ${projectId?.toString()}: ${parseErr}`,
                );
              }
            }
            const parsedForLog: string = (recipientEmails || [])
              .map((e: Email): string => {
                return e.toString();
              })
              .join(", ");
            logger.debug(
              `[Invoice Email] Found project ${projectId?.toString()}, financeAccountingEmail recipients: ${parsedForLog}`,
            );
          } else {
            logger.debug(
              `[Invoice Email] No project found for customer ${customerId}, will use Stripe customer email`,
            );
          }

          logger.debug(
            `[Invoice Email] Sending invoice ${invoice.id} by email`,
          );
          await this.sendInvoiceByEmail(invoice.id, recipientEmails, projectId);
          logger.debug(
            `[Invoice Email] Successfully processed invoice.finalized - sent invoice ${invoice.id} by email`,
          );
        } else {
          logger.debug(
            `[Invoice Email] Customer ${customerId} has invoice emails disabled (shouldSend: ${shouldSend}), skipping email for invoice ${invoice.id}`,
          );
        }

        this.recordBillingWebhookMetric(event.type, "processed");
      } catch (err) {
        this.recordBillingWebhookMetric(event.type, "error");
        logger.error(
          `[Invoice Email] Failed to send invoice by email for invoice ${invoice.id}: ${err}`,
          { customerId } as LogAttributes,
        );
        // Don't throw - webhook should still return success
      }
    } else {
      this.recordBillingWebhookMetric(event.type, "ignored");
      logger.debug(
        `[Invoice Email] Ignoring event type ${event.type}, not invoice.finalized`,
      );
    }
  }
}

export default StripeBillingProvider;
