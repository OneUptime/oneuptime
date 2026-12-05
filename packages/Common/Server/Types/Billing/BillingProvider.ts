/*
 * Stripe's types only: nothing in core loads the stripe package. The
 * implementation that calls Stripe is OneUptime Cloud's and lives in the
 * enterprise module (ee/Server/Billing).
 */
import type Stripe from "stripe";
import type { LiveUsageAuthorization } from "./LiveUsageAuthorization";
import type { MeteredReportAuthorization } from "./MeteredReportAuthorization";
import type SubscriptionPlan from "../../../Types/Billing/SubscriptionPlan";
import type SubscriptionStatus from "../../../Types/Billing/SubscriptionStatus";
import type Dictionary from "../../../Types/Dictionary";
import type Email from "../../../Types/Email";
import type ProductType from "../../../Types/MeteredPlan/ProductType";
import type ObjectID from "../../../Types/ObjectID";

/*
 * Import types here only from files that import no service. EnterpriseEdition
 * reads this contract, and every server reaches EnterpriseEdition - each
 * frontend's too, through StartServer - and TypeScript reads the file a type
 * comes from even through `import type`. So a type taken from a service
 * brings that service, and every service it imports, into every one of those
 * programs. Two did (LiveUsageAuthorization, read from
 * PayAsYouGoBillingService, and ServerMeteredPlan, which reads its price ids
 * from BillingService): they held the Public Dashboard's type check to nearly
 * all of Common/Server, 10,735 files, until it ran out of Node's default heap
 * on the 17.3.0 release. Without them it reads under 4,000.
 * Tests/Server/Enterprise/FrontendServersReadNoService.test.ts keeps it so.
 */

/*
 * Awaited right before each usage write to the payment provider: never
 * before a read, and never by a report that writes nothing. The daily usage
 * report (MeteredPlan:ReportTelemetryMeteredPlan) spaces its writes with it;
 * a report made for a request - a monitor created or deleted - passes none
 * and is never held back.
 */
export type BeforeUsageWrite = () => Promise<void>;

// What a metered plan's report is handed.
export interface MeteredPlanReportOptions {
  // The metered subscription to report to, when it is not the project's yet.
  meteredPlanSubscriptionId?: string | undefined;
  beforeUsageWrite?: BeforeUsageWrite | undefined;
  /*
   * The daily report's live check of the project's payment setup, made once
   * for all of the project's plans. A plan handed one for this project, and
   * still inside the live check's reuse window, acts on it instead of
   * checking again (PayAsYouGoBillingService.isMeteredReportAuthorizationFor);
   * without one, it checks live, as it always did.
   */
  authorization?: MeteredReportAuthorization | undefined;
}

// What a usage write to the payment provider is handed.
export interface MeteredUsageWriteOptions {
  /*
   * The live authorization the reporting plan made for this usage a moment
   * ago. requireMeteredSubscriptionPayment still ties it to the project that
   * owns the subscription's customer, and checks live without one.
   */
  liveAuthorization?: LiveUsageAuthorization | undefined;
  beforeUsageWrite?: BeforeUsageWrite | undefined;
  /*
   * The usage record's idempotency key at the provider: the id of the
   * report whose usage rows it charges (TelemetryUsageBilling
   * .billingReportId). The provider counts a record sent again under the
   * same key once, and the key names the rows a record charged.
   */
  idempotencyKey?: string | undefined;
}

/*
 * A metered plan, as the payment provider is handed one: what it calls on
 * one. ServerMeteredPlan, and every plan in MeteredPlan/ that extends it,
 * implements it.
 */
export interface BillingProviderMeteredPlan {
  getProductType(): ProductType;
  getPriceId(): string;
  hasPriceId(): boolean;
  reportQuantityToBillingProvider(
    projectId: ObjectID,
    options: MeteredPlanReportOptions,
  ): Promise<void>;
}

export type SubscriptionItem = Stripe.SubscriptionItem;

export type Coupon = Stripe.Coupon;

export interface PaymentMethod {
  id: string;
  type: string;
  last4Digits: string;
  isDefault: boolean;
}

export interface Invoice {
  id: string;
  amount: number;
  currencyCode: string;
  subscriptionId?: string | undefined;
  status: string;
  downloadableLink: string;
  customerId: string | undefined;
  invoiceDate: Date;
  invoiceNumber: string | undefined;
  paymentIntentId?: string | undefined;
}

export interface PaymentIntentState {
  id: string;
  status: Stripe.PaymentIntent.Status;
  clientSecret: string | undefined;
  paymentMethodId: string | undefined;
  lastPaymentErrorMessage: string | undefined;
}

/*
 * Stripe rejects a trial_end more than two years past the billing cycle
 * anchor. Enforce the same ceiling here so an admin gets a readable error
 * instead of a raw payment-provider failure.
 */
export const MAX_TRIAL_LENGTH_IN_DAYS: number = 730;

/*
 * The payment provider OneUptime Cloud bills cards through: Stripe, in the
 * enterprise module. Core never talks to it directly. BillingService (core)
 * keeps the public methods every caller uses and hands each call to the
 * provider the enterprise module registers
 * (EnterpriseServerModule.getBillingProvider); without one - the Community
 * Edition, or billing off - BillingService answers as a server without
 * billing does and never reaches a payment provider.
 *
 * The methods mirror BillingService's methods that reach the payment
 * provider, one for one, with the same signatures and the same meaning.
 */
export default interface BillingProvider {
  // Returns the billing id of the customer.
  createCustomer(data: {
    name: string;
    id: ObjectID;
    email: Email;
  }): Promise<string>;

  updateCustomerName(id: string, newName: string): Promise<void>;

  updateCustomerBusinessDetails(
    id: string,
    businessDetails: string,
    countryCode?: string | null,
    financeAccountingEmail?: string | null,
    sendInvoicesByEmail?: boolean | null,
  ): Promise<void>;

  deleteCustomer(id: string): Promise<void>;

  subscribeToMeteredPlan(data: {
    projectId: ObjectID;
    customerId: string;
    serverMeteredPlans: Array<BillingProviderMeteredPlan>;
    trialDate: Date | null;
    defaultPaymentMethodId?: string | undefined;
    promoCode?: string | undefined;
    metadata?: Dictionary<string> | undefined;
  }): Promise<{
    meteredSubscriptionId: string;
    trialEndsAt: Date | null;
  }>;

  generateCouponCode(data: {
    name: string;
    metadata?: Dictionary<string> | undefined;
    percentOff: number;
    durationInMonths: number;
    maxRedemptions: number;
  }): Promise<string>;

  subscribeToPlan(data: {
    projectId: ObjectID;
    customerId: string;
    serverMeteredPlans: Array<BillingProviderMeteredPlan>;
    plan: SubscriptionPlan;
    quantity: number;
    isYearly: boolean;
    trial: boolean | Date | undefined;
    defaultPaymentMethodId?: string | undefined;
    promoCode?: string | undefined;
  }): Promise<{
    subscriptionId: string;
    meteredSubscriptionId: string;
    trialEndsAt: Date | null;
  }>;

  /*
   * Puts the project's seat count on its flat-fee subscription.
   *
   * planPriceId is the plan price OneUptime put on that subscription - the
   * project's paymentProviderPlanId. Only the item carrying it is billed per
   * seat. A subscription whose price was replaced by hand (a negotiated deal)
   * has no such item, and its quantity is left as it is: multiplying a
   * hand-set price by the seat count is what once raised a renewal of 16
   * times a customer's agreed annual price.
   */
  changeQuantity(
    subscriptionId: string,
    quantity: number,
    planPriceId: string,
  ): Promise<void>;

  addOrUpdateMeteredPricingOnSubscription(
    subscriptionId: string,
    serverMeteredPlan: BillingProviderMeteredPlan,
    quantity: number,
    options?: MeteredUsageWriteOptions,
  ): Promise<void>;

  isPromoCodeValid(promoCode: string): Promise<boolean>;

  removeSubscriptionItem(
    subscriptionId: string,
    subscriptionItemId: string,
    isMeteredSubscriptionItem: boolean,
  ): Promise<void>;

  getSubscriptionItems(
    subscriptionId: string,
  ): Promise<Array<SubscriptionItem>>;

  changePlan(data: {
    projectId: ObjectID;
    subscriptionId: string;
    meteredSubscriptionId: string;
    serverMeteredPlans: Array<BillingProviderMeteredPlan>;
    newPlan: SubscriptionPlan;
    quantity: number;
    isYearly: boolean;
    endTrialAt?: Date | undefined;
    /*
     * False only for a master admin moving a project from the Admin
     * Dashboard: the customer need not have a payment method on file.
     */
    requirePaymentMethod?: boolean | undefined;
  }): Promise<{
    subscriptionId: string;
    meteredSubscriptionId: string;
    trialEndsAt?: Date | undefined;
    subscriptionIdsPendingCancellation: Array<string>;
  }>;

  deletePaymentMethod(
    customerId: string,
    paymentMethodId: string,
  ): Promise<void>;

  makePaymentMethodDefault(
    customerId: string,
    paymentMethodId: string,
  ): Promise<void>;

  hasPaymentMethods(customerId: string): Promise<boolean>;

  getMeteredBillingStartDate(customerId: string): Promise<Date>;

  setDefaultPaymentMethod(
    customerId: string,
    paymentMethodId: string,
  ): Promise<void>;

  syncSubscriptionPaymentMethodsWithCustomerDefault(
    customerId: string,
  ): Promise<Array<string>>;

  getPaymentMethods(customerId: string): Promise<Array<PaymentMethod>>;

  getSetupIntentSecret(customerId: string): Promise<string>;

  getCustomerBalance(customerId: string): Promise<number>;

  cancelSubscription(subscriptionId: string): Promise<void>;

  cancelSubscriptionWithFinalInvoice(subscriptionId: string): Promise<void>;

  extendTrial(data: {
    subscriptionId: string;
    meteredSubscriptionId?: string | undefined;
    trialEndsAt: Date;
  }): Promise<void>;

  getSubscriptionStatus(subscriptionId: string): Promise<SubscriptionStatus>;

  getSubscription(subscriptionId: string): Promise<Stripe.Subscription>;

  getInvoice(customerId: string, invoiceId: string): Promise<Invoice>;

  getPaymentIntentClientSecret(paymentIntentId: string): Promise<string>;

  getPaymentIntent(paymentIntentId: string): Promise<PaymentIntentState>;

  getPaymentIntentIdFromInvoice(invoiceId: string): Promise<string>;

  getInvoices(customerId: string): Promise<Array<Invoice>>;

  sendInvoiceByEmail(
    invoiceId: string,
    recipientEmails?: Array<Email>,
    projectId?: ObjectID,
  ): Promise<void>;

  shouldSendInvoicesByEmail(customerId: string): Promise<boolean>;

  generateInvoiceAndChargeCustomer(
    customerId: string,
    itemText: string,
    amountInUsd: number,
    options?: {
      sendInvoiceByEmail?: boolean | undefined;
      recipientEmails?: Array<Email> | undefined;
      projectId?: ObjectID | undefined;
    },
  ): Promise<void>;

  voidInvoice(invoiceId: string): Promise<Stripe.Invoice>;

  payInvoice(
    customerId: string,
    invoiceId: string,
    options?: { canSurfaceAuthenticationPrompt?: boolean | undefined },
  ): Promise<Invoice>;

  verifyWebhookSignature(
    payload: string | Buffer,
    signature: string,
  ): Stripe.Event;

  handleWebhookEvent(event: Stripe.Event): Promise<void>;
}
