import Project from "../../Models/DatabaseModels/Project";
import PromoCode from "../../Models/DatabaseModels/PromoCode";
import SubscriptionPlan, {
  PlanType,
} from "../../Types/Billing/SubscriptionPlan";
import { SubscriptionStatusUtil } from "../../Types/Billing/SubscriptionStatus";
import PaymentRequiredException from "../../Types/Exception/PaymentRequiredException";
import ObjectID from "../../Types/ObjectID";
import { getAllEnvVars } from "../EnvironmentConfig";
import InMemoryTTLCache from "../Infrastructure/InMemoryTTLCache";
import type { LiveUsageAuthorization } from "../Types/Billing/LiveUsageAuthorization";
import type { MeteredReportAuthorization } from "../Types/Billing/MeteredReportAuthorization";
import logger from "../Utils/Logger";
import BillingService from "./BillingService";
import ProjectService from "./ProjectService";
import PromoCodeService from "./PromoCodeService";
import type Stripe from "stripe";

export const PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE: string =
  "Add a payment method in Project Settings > Billing and Invoices > Billing before using paid monitoring or telemetry. These features have usage charges even on the Free plan. Manual monitors remain free.";

/*
 * Why a project may incur usage charges: a card on file (Free plan), a paid
 * plan, a reseller agreement, or a cloud marketplace that bills it.
 */
type PaymentAuthorization =
  | "payment-method"
  | "paid-plan"
  | "reseller"
  | "marketplace";

type NotAuthorized = "none";
const NOT_AUTHORIZED: NotAuthorized = "none";

/*
 * A denial is the expensive answer. An authorized project answers from the
 * positive cache and costs one provider read a minute; an unauthorized one
 * re-ran the full check every time, and that check costs a payment-method
 * read per supported type on the Free plan. On the telemetry admission path -
 * which runs for every ingested batch over OTLP, gRPC, MQTT and session replay, and
 * which deliberately re-checks even on a key-cache hit - that is a provider
 * read storm proportional to ingest traffic, for exactly the projects that
 * are not paying. It is enough on its own to hold a Stripe account at its
 * rate limit indefinitely, which then breaks the billing page for every other
 * project.
 *
 * So denials are cacheable, but only where a few seconds of staleness is
 * harmless: admission control, which the client retries anyway. Every
 * user-facing check - the billing page's own gate, creating a monitor -
 * still reads through, so "add a card and it works" keeps meaning that.
 */
const DENIAL_CACHE_TTL_IN_MS: number = 10_000;
const AUTHORIZATION_CACHE_TTL_IN_MS: number = 60_000;

/*
 * How long a live authorization from authorizeUsageNow may stand in for the
 * next live check of the same project. One metered report used to read the
 * owner's payment setup three times in as many seconds - to decide, again
 * while staging, and again before the usage write - and every one of those
 * reads repeated the provider calls the first had just made.
 *
 * Equal to AUTHORIZATION_CACHE_TTL_IN_MS on purpose: it is never looser than
 * the positive cache every other caller already accepts. Nothing stores a
 * token, so it lives only as long as the report that asked for it.
 */
const LIVE_AUTHORIZATION_REUSE_WINDOW_IN_MS: number =
  AUTHORIZATION_CACHE_TTL_IN_MS;

/*
 * The token authorizeUsageNow mints (Types/Billing/LiveUsageAuthorization):
 * exported here as it always was, for the services, plans and tests that
 * read it from this service.
 */
export type { LiveUsageAuthorization, MeteredReportAuthorization };

export class Service {
  private authorizedProjects: InMemoryTTLCache<
    PaymentAuthorization | NotAuthorized
  > = new InMemoryTTLCache(10_000);

  /*
   * Single-flight map of in-progress payment-authorization lookups per
   * project. When a project's 60s positive TTL or 10s denial TTL expires
   * under concurrent telemetry ingest, every arrival shares one Postgres +
   * Stripe round trip instead of stampeding both backends.
   */
  private inFlightAuthorizationChecks: Map<string, Promise<boolean>> =
    new Map();

  /*
   * Whether a project bills under an agreement that already covers its earlier
   * telemetry, and so takes no cutoff. Kept apart from authorizedProjects,
   * which records plan eligibility separately from payment and invoice terms.
   */
  private noCutoffAgreements: InMemoryTTLCache<boolean> = new InMemoryTTLCache(
    10_000,
  );

  private inFlightNoCutoffChecks: Map<string, Promise<boolean>> = new Map();

  /**
   * Free projects need a payment method before incurring usage charges.
   * Paid plans and verified reseller agreements already authorize usage.
   * Short positive caching keeps the telemetry admission path affordable.
   *
   * `allowStaleDenial` additionally lets a recent denial answer without going
   * back to the provider. Only admission control should pass it - see
   * DENIAL_CACHE_TTL_IN_MS above.
   */
  public async canUsePayAsYouGo(
    projectId: ObjectID,
    options?: { useCache?: boolean; allowStaleDenial?: boolean },
  ): Promise<boolean> {
    if (!BillingService.isBillingEnabled()) {
      return true;
    }

    const cacheKey: string = projectId.toString();
    const useCache: boolean = options?.useCache !== false;

    if (useCache) {
      const cached: PaymentAuthorization | NotAuthorized | undefined =
        this.authorizedProjects.get(cacheKey);

      if (cached && cached !== NOT_AUTHORIZED) {
        return true;
      }

      if (cached === NOT_AUTHORIZED && options?.allowStaleDenial) {
        return false;
      }

      const inFlight: Promise<boolean> | undefined =
        this.inFlightAuthorizationChecks.get(cacheKey);

      if (inFlight) {
        return await inFlight;
      }
    }

    let checkPromise: Promise<boolean> | undefined = undefined;
    const runPromise: Promise<boolean> = (async (): Promise<boolean> => {
      const authorization: PaymentAuthorization | null =
        await this.checkPaymentAuthorization(projectId);

      /*
       * Only cache the answer if this lookup is still the active single-flight
       * check for this project (i.e. not invalidated or superseded by a fresh
       * live check while in flight).
       */
      if (this.inFlightAuthorizationChecks.get(cacheKey) === checkPromise) {
        if (authorization) {
          this.authorizedProjects.set(
            cacheKey,
            authorization,
            AUTHORIZATION_CACHE_TTL_IN_MS,
          );
        } else {
          this.authorizedProjects.set(
            cacheKey,
            NOT_AUTHORIZED,
            DENIAL_CACHE_TTL_IN_MS,
          );
        }
      }

      return Boolean(authorization);
    })().finally(() => {
      if (this.inFlightAuthorizationChecks.get(cacheKey) === checkPromise) {
        this.inFlightAuthorizationChecks.delete(cacheKey);
      }
    });

    checkPromise = runPromise;
    this.inFlightAuthorizationChecks.set(cacheKey, checkPromise);

    return await checkPromise;
  }

  /**
   * A live check of the project's payment setup, as a token the rest of one
   * metered report hands on instead of repeating the check - see
   * LIVE_AUTHORIZATION_REUSE_WINDOW_IN_MS. Null when the project may not
   * incur usage charges. A provider failure propagates like any other live
   * check: it becomes neither a token nor a denial.
   */
  public async authorizeUsageNow(
    projectId: ObjectID,
  ): Promise<LiveUsageAuthorization | null> {
    // Stamped before the read, so a token never outlives the answer it carries.
    const decidedAt: number = Date.now();

    if (!(await this.canUsePayAsYouGo(projectId, { useCache: false }))) {
      return null;
    }

    return {
      projectId: projectId.toString(),
      decidedAt: decidedAt,
    } as LiveUsageAuthorization;
  }

  /**
   * Whether a token from authorizeUsageNow still vouches for this project.
   * No token, another project's token, or one past the reuse window is not an
   * answer at all, and the caller has to check live.
   */
  public isLiveAuthorizationFor(
    authorization: LiveUsageAuthorization | undefined,
    projectId: ObjectID,
  ): boolean {
    if (!authorization || authorization.projectId !== projectId.toString()) {
      return false;
    }

    const ageInMs: number = Date.now() - authorization.decidedAt;

    return ageInMs >= 0 && ageInMs <= LIVE_AUTHORIZATION_REUSE_WINDOW_IN_MS;
  }

  /**
   * The daily metered report's one live check of a project, for all of its
   * plans: whether it may incur usage charges and, when it may, its
   * telemetry billing cutoff. The plans act on it instead of each checking
   * again (MeteredReportAuthorization says why).
   *
   * Handed one that still answers for the project, it returns that one and
   * reads nothing, so a report asks before each plan and checks again only
   * once the last check has aged out. A provider failure propagates, as
   * authorizeUsageNow's does.
   */
  public async authorizeMeteredReport(
    projectId: ObjectID,
    handed?: MeteredReportAuthorization | undefined,
  ): Promise<MeteredReportAuthorization> {
    if (this.isMeteredReportAuthorizationFor(handed, projectId)) {
      return handed;
    }

    const decidedAt: number = Date.now();

    const liveAuthorization: LiveUsageAuthorization | null =
      await this.authorizeUsageNow(projectId);

    return {
      projectId: projectId.toString(),
      decidedAt: decidedAt,
      liveAuthorization: liveAuthorization,
      telemetryBillingStartsAt: liveAuthorization
        ? await this.getTelemetryBillingStartDate(projectId)
        : undefined,
    };
  }

  /**
   * Whether a report's authorization still answers for this project: made
   * for it, and inside the live check's reuse window. A refusal ages out the
   * same way, so a card added a minute ago is honoured by the project's next
   * plan rather than at the next day's report.
   */
  public isMeteredReportAuthorizationFor(
    authorization: MeteredReportAuthorization | undefined,
    projectId: ObjectID,
  ): authorization is MeteredReportAuthorization {
    if (!authorization || authorization.projectId !== projectId.toString()) {
      return false;
    }

    if (
      authorization.liveAuthorization &&
      !this.isLiveAuthorizationFor(authorization.liveAuthorization, projectId)
    ) {
      return false;
    }

    const ageInMs: number = Date.now() - authorization.decidedAt;

    return ageInMs >= 0 && ageInMs <= LIVE_AUTHORIZATION_REUSE_WINDOW_IN_MS;
  }

  /**
   * The live check a plan's usage write is made on: the report's, when the
   * plan was handed one that still answers for the project, or a new one.
   * Unlike authorizeMeteredReport, it reads no billing cutoff: a plan that
   * bills no telemetry - active monitors, on every monitor create and delete
   * - has no use for one.
   */
  public async authorizeUsageForReport(
    projectId: ObjectID,
    handed?: MeteredReportAuthorization | undefined,
  ): Promise<LiveUsageAuthorization | null> {
    if (this.isMeteredReportAuthorizationFor(handed, projectId)) {
      return handed.liveAuthorization;
    }

    return await this.authorizeUsageNow(projectId);
  }

  /**
   * Forget everything cached about a project's authorization and billing
   * agreement. Called when the payment methods on file are re-read and when
   * one is removed, so a card added a moment ago is honoured on the next
   * admission check rather than at the end of the denial TTL.
   */
  public invalidate(projectId: ObjectID): void {
    const cacheKey: string = projectId.toString();
    this.authorizedProjects.delete(cacheKey);
    this.inFlightAuthorizationChecks.delete(cacheKey);
    this.noCutoffAgreements.delete(cacheKey);
    this.inFlightNoCutoffChecks.delete(cacheKey);
  }

  public async requirePayAsYouGo(
    projectId: ObjectID,
    options?: { allowStaleDenial?: boolean },
  ): Promise<void> {
    if (!(await this.canUsePayAsYouGo(projectId, options))) {
      throw new PaymentRequiredException(
        PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
      );
    }
  }

  public async getTelemetryBillingStartDate(
    projectId: ObjectID,
  ): Promise<Date | undefined> {
    await this.requirePayAsYouGo(projectId);
    if (!BillingService.isBillingEnabled()) {
      return undefined;
    }

    const authorization: PaymentAuthorization | NotAuthorized | undefined =
      this.authorizedProjects.get(projectId.toString());
    if (authorization === "reseller" || authorization === "marketplace") {
      return undefined;
    }

    /*
     * Plan eligibility does not determine billing history. A cutoff stamped
     * for an invoice customer would waive telemetry their contract already
     * bills, so verify the agreement before writing a marker.
     */
    if (await this.hasNoCutoffAgreement(projectId)) {
      return undefined;
    }

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        paymentProviderCustomerId: true,
        meteredBillingStartsAt: true,
      },
      props: { isRoot: true, ignoreHooks: true },
    });
    if (!project?.paymentProviderCustomerId) {
      throw new PaymentRequiredException(
        PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
      );
    }

    const authorizedAt: Date =
      this.toStoredDate(project.meteredBillingStartsAt) ||
      (await this.readAndKeepMeteredBillingStartDate({
        projectId: projectId,
        customerId: project.paymentProviderCustomerId,
      }));

    /*
     * Daily aggregates cannot separate pre-card and post-card usage. Forgive
     * the partial authorization day and begin with the next complete UTC day.
     */
    return new Date(
      Date.UTC(
        authorizedAt.getUTCFullYear(),
        authorizedAt.getUTCMonth(),
        authorizedAt.getUTCDate() + 1,
      ),
    );
  }

  public async requireMeteredSubscriptionPayment(
    subscription: Stripe.Subscription,
    options?: { liveAuthorization?: LiveUsageAuthorization | undefined },
  ): Promise<void> {
    const customerId: string =
      typeof subscription.customer === "string"
        ? subscription.customer
        : subscription.customer.id;
    const project: Project | null = await ProjectService.findOneBy({
      query: { paymentProviderCustomerId: customerId },
      select: { _id: true },
      props: { isRoot: true, ignoreHooks: true },
    });
    if (!project?.id) {
      throw new PaymentRequiredException(
        PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
      );
    }

    /*
     * The owner comes from the subscription's own customer, never from the
     * caller, so a token only spares the read when it was made for the
     * project this usage is about to be charged to.
     */
    if (this.isLiveAuthorizationFor(options?.liveAuthorization, project.id)) {
      return;
    }

    if (!(await this.canUsePayAsYouGo(project.id, { useCache: false }))) {
      throw new PaymentRequiredException(
        PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
      );
    }
  }

  private async checkPaymentAuthorization(
    projectId: ObjectID,
  ): Promise<PaymentAuthorization | null> {
    const project: Project | null = await this.findBillingSetup(projectId);

    if (!project) {
      return null;
    }

    if (await this.hasResellerAgreement(projectId, project)) {
      return "reseller";
    }

    /*
     * A cloud marketplace bills the project's usage on the buyer's cloud bill
     * (MarketplaceUsageReporter), for as long as the purchase is in force.
     * Once it is suspended or cancelled the project's status says so, and
     * the project may no longer incur usage - whatever its plan.
     */
    if (project.billingMarketplace) {
      return SubscriptionStatusUtil.isSubscriptionActive(
        project.paymentProviderSubscriptionStatus,
      )
        ? "marketplace"
        : null;
    }

    if (!project.paymentProviderPlanId) {
      return null;
    }

    const plan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlanById(
        project.paymentProviderPlanId,
        getAllEnvVars(),
      );

    if (!plan) {
      return null;
    }

    // The payment-method requirement applies only to the Free plan.
    if (plan.getName() !== PlanType.Free) {
      return "paid-plan";
    }

    if (!project.paymentProviderCustomerId) {
      return null;
    }

    if (
      await BillingService.hasPaymentMethods(project.paymentProviderCustomerId)
    ) {
      return "payment-method";
    }

    return null;
  }

  /*
   * Cached per project because a telemetry billing pass asks for every product
   * type, twice each, seconds apart - one subscription read a pass rather than
   * fourteen. A failure is never cached and never read as "no agreement": that
   * answer stamps a cutoff, and a cutoff waives usage.
   */
  private async hasNoCutoffAgreement(projectId: ObjectID): Promise<boolean> {
    const cacheKey: string = projectId.toString();
    const cached: boolean | undefined = this.noCutoffAgreements.get(cacheKey);

    if (cached !== undefined) {
      return cached;
    }

    const inFlight: Promise<boolean> | undefined =
      this.inFlightNoCutoffChecks.get(cacheKey);

    if (inFlight) {
      return await inFlight;
    }

    let checkPromise: Promise<boolean> | undefined = undefined;
    const runPromise: Promise<boolean> = (async (): Promise<boolean> => {
      const project: Project | null = await this.findBillingSetup(projectId);

      const hasAgreement: boolean = project
        ? Boolean(project.billingMarketplace) ||
          (await this.hasResellerAgreement(projectId, project)) ||
          (await this.hasInvoiceAgreement(project))
        : false;

      if (this.inFlightNoCutoffChecks.get(cacheKey) === checkPromise) {
        this.noCutoffAgreements.set(
          cacheKey,
          hasAgreement,
          AUTHORIZATION_CACHE_TTL_IN_MS,
        );
      }

      return hasAgreement;
    })().finally(() => {
      if (this.inFlightNoCutoffChecks.get(cacheKey) === checkPromise) {
        this.inFlightNoCutoffChecks.delete(cacheKey);
      }
    });

    checkPromise = runPromise;
    this.inFlightNoCutoffChecks.set(cacheKey, checkPromise);

    return await checkPromise;
  }

  /*
   * The moment of a project's first authorized billing pass: write-once
   * metadata on its payment-provider customer, which getMeteredBillingStartDate
   * stamps the first time and reads every time after. Every report of every
   * paying project used to ask the provider for it again, six times and once
   * more per staged day (#12351). Kept on the project once read, so only the
   * first read, or one whose copy could not be written, goes to the provider.
   *
   * Written only while the project has none, as the provider's is, so two
   * first reads at once keep the first.
   */
  private async readAndKeepMeteredBillingStartDate(data: {
    projectId: ObjectID;
    customerId: string;
  }): Promise<Date> {
    const startsAt: Date = await BillingService.getMeteredBillingStartDate(
      data.customerId,
    );

    try {
      await ProjectService.updateColumnsByIdWithoutHooks({
        id: data.projectId,
        data: {
          meteredBillingStartsAt: startsAt,
        },
        // Once: a project another report kept the start of keeps that one.
        expectedData: {
          meteredBillingStartsAt: null,
        } as any,
        // Bookkeeping, not a change anyone made to the project.
        skipUpdateDateColumn: true,
      });
    } catch (err) {
      logger.warn(
        `Could not keep the metered billing start of project ${data.projectId.toString()}; it is read from the payment provider again next time.`,
      );
      logger.warn(err);
    }

    return startsAt;
  }

  private toStoredDate(value: Date | string | undefined): Date | undefined {
    if (!value) {
      return undefined;
    }

    const date: Date = value instanceof Date ? value : new Date(value);

    return Number.isFinite(date.getTime()) ? date : undefined;
  }

  private async findBillingSetup(projectId: ObjectID): Promise<Project | null> {
    return await ProjectService.findOneById({
      id: projectId,
      select: {
        paymentProviderPlanId: true,
        paymentProviderCustomerId: true,
        paymentProviderSubscriptionId: true,
        paymentProviderSubscriptionStatus: true,
        billingMarketplace: true,
        resellerId: true,
        resellerPlanId: true,
      },
      props: { isRoot: true, ignoreHooks: true },
    });
  }

  private async hasResellerAgreement(
    projectId: ObjectID,
    project: Project,
  ): Promise<boolean> {
    if (!project.resellerId || !project.resellerPlanId) {
      return false;
    }

    /*
     * The redeemed license is bound to the project and reseller. Its
     * original plan can differ after an authenticated reseller tier change.
     */
    const redeemedLicense: PromoCode | null = await PromoCodeService.findOneBy({
      query: {
        projectId: projectId,
        resellerId: project.resellerId,
        isPromoCodeUsed: true,
      },
      select: { _id: true },
      props: { isRoot: true, ignoreHooks: true },
    });

    return Boolean(redeemedLicense);
  }

  /*
   * A paid plan whose own subscription, billed to this project's own customer,
   * is active and collected by invoice. This determines the telemetry cutoff
   * exemption independently of the project's eligibility to use paid features.
   */
  private async hasInvoiceAgreement(project: Project): Promise<boolean> {
    if (
      !project.paymentProviderPlanId ||
      !project.paymentProviderCustomerId ||
      !project.paymentProviderSubscriptionId
    ) {
      return false;
    }

    const plan: SubscriptionPlan | undefined =
      SubscriptionPlan.getSubscriptionPlanById(
        project.paymentProviderPlanId,
        getAllEnvVars(),
      );

    if (!plan || plan.getName() === PlanType.Free) {
      return false;
    }

    const subscription: Stripe.Subscription =
      await BillingService.getSubscription(
        project.paymentProviderSubscriptionId,
      );
    const customerId: string =
      typeof subscription.customer === "string"
        ? subscription.customer
        : subscription.customer.id;

    return (
      customerId === project.paymentProviderCustomerId &&
      subscription.collection_method === "send_invoice" &&
      subscription.status === "active"
    );
  }
}

export default new Service();
