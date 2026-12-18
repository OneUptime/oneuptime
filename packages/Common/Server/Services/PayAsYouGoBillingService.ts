import Project from "../../Models/DatabaseModels/Project";
import PromoCode from "../../Models/DatabaseModels/PromoCode";
import SubscriptionPlan, {
  PlanType,
} from "../../Types/Billing/SubscriptionPlan";
import SubscriptionStatus, {
  SubscriptionStatusUtil,
} from "../../Types/Billing/SubscriptionStatus";
import PaymentRequiredException from "../../Types/Exception/PaymentRequiredException";
import ObjectID from "../../Types/ObjectID";
import { getAllEnvVars } from "../EnvironmentConfig";
import GlobalCache from "../Infrastructure/GlobalCache";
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

const VERDICTS: ReadonlyArray<PaymentAuthorization | NotAuthorized> = [
  "payment-method",
  "paid-plan",
  "reseller",
  "marketplace",
  NOT_AUTHORIZED,
];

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
 * EVERY SERVER SHARES ONE ANSWER PER PROJECT (#12353).
 *
 * The caches above are each server's own, and so is the single-flight
 * check behind them: every ingest server a project's telemetry reaches
 * asked Postgres - and, for a Free project, Stripe - again every minute
 * (every ten seconds for a refusal). Twenty servers and a thousand Free
 * projects with a card were over three hundred Stripe reads a second,
 * past Stripe's limit for the whole account.
 *
 * So the answer is also kept in Valkey, for every server: the cached path
 * reads it there before working it out, and keeps what it worked out
 * there. A project's answer changes when its payment setup does, and what
 * changes it says so (invalidate): it moves the project's generation on,
 * and an answer is believed only under the generation it was worked out
 * in. An answer worked out while the setup was changing is kept under the
 * generation before, so it is never believed after - where deleting the
 * answer alone would let a check that started before the change put its
 * old answer back.
 *
 * A refusal is kept a minute, an approval ten: what turns a refusal into
 * an approval - a card added, a plan bought, a reseller license or a
 * marketplace purchase - says so, and the minute covers anything that
 * does not. Each server still keeps its own copy (AUTHORIZATION_CACHE_TTL
 * _IN_MS, DENIAL_CACHE_TTL_IN_MS above) in front of Valkey, so a card added
 * on one server is honoured by the others within the ten seconds a refusal
 * is kept there.
 */
const SHARED_VERDICT_NAMESPACE: string = "billing-admission";
export const SHARED_APPROVAL_TTL_IN_SECONDS: number = 10 * 60;
export const SHARED_DENIAL_TTL_IN_SECONDS: number = 60;
/*
 * Longer than any answer is kept: an answer is never older than the
 * generation it was worked out in, so one kept before a generation that
 * since lapsed reads as another generation, and is worked out again.
 */
const SHARED_GENERATION_TTL_IN_SECONDS: number = 24 * 60 * 60;
const SHARED_VERDICT_SEPARATOR: string = "|";

/*
 * THE PROVIDER'S LAST ANSWER TO "HAS THIS CUSTOMER A PAYMENT METHOD?",
 * KEPT ON THE PROJECT (#12353).
 *
 * Project.paymentProviderHasPaymentMethod, and when the read that answered
 * it started (paymentProviderPaymentMethodReadAt). Every read of the
 * provider's keeps it - the billing page's, the live checks before usage is
 * charged, Stripe's payment method webhooks, and the cached path's own when
 * it had none to go on - and a read that started earlier never overwrites
 * one that started later (keepPaymentMethod).
 *
 * The admission check (allowStaleDenial) answers from it either way; any
 * other cached check only from a card on file, reading a refusal through as
 * it always has; a live check never. A card is only ever added on the
 * billing page, which reads the methods again at once, and OneUptime never
 * removes the last one (BillingService.deletePaymentMethod): what it does
 * not see is a change made in Stripe's own dashboard, which its webhook
 * reports, or a page closed before it read the new card. The ages below are
 * for those: a card on file is read again after a day - the daily usage
 * report's live check reads it every day anyway - and none on file after an
 * hour.
 */
export const KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS: number = 24 * 60 * 60 * 1000;
export const KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS: number = 60 * 60 * 1000;

// Which of the kept answers a check may answer from.
type KeptPaymentMethodUse =
  // A live check: none, it reads the provider.
  | "none"
  // Any other cached check: a card on file, but a refusal is read through.
  | "card-on-file"
  // The admission check: either.
  | "either";

// The kept answer, as the project row holds it.
export interface KeptPaymentMethod {
  hasPaymentMethod: boolean | null;
  readAt: Date | null;
}

/*
 * A check under way for a project, which a cached check arriving meanwhile
 * waits for rather than starting its own - unless the one under way may
 * answer a refusal from what is kept and the arrival may not.
 */
interface AuthorizationCheck {
  promise: Promise<boolean>;
  mayAnswerFromKeptDenial: boolean;
}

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
  private inFlightAuthorizationChecks: Map<string, AuthorizationCheck> =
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
   *
   * A cached check reads this server's copy, then the one every server
   * shares (SHARED_VERDICT_NAMESPACE), then works the answer out, from the
   * payment method kept on the project where it may (KEPT_PAYMENT_METHOD_*).
   * `useCache: false` reads none of them, and asks the provider.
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
    const allowStaleDenial: boolean =
      useCache && Boolean(options?.allowStaleDenial);

    if (useCache) {
      const cached: PaymentAuthorization | NotAuthorized | undefined =
        this.authorizedProjects.get(cacheKey);

      if (cached && cached !== NOT_AUTHORIZED) {
        return true;
      }

      if (cached === NOT_AUTHORIZED && allowStaleDenial) {
        return false;
      }

      const inFlight: AuthorizationCheck | undefined =
        this.inFlightAuthorizationChecks.get(cacheKey);

      if (inFlight) {
        const isAuthorized: boolean = await inFlight.promise;

        /*
         * An admission check's refusal may come from what was kept, which a
         * caller that has to read a refusal through cannot take: it checks
         * for itself below.
         */
        if (
          isAuthorized ||
          allowStaleDenial ||
          !inFlight.mayAnswerFromKeptDenial
        ) {
          return isAuthorized;
        }
      }
    }

    const check: AuthorizationCheck = {
      promise: Promise.resolve(false),
      mayAnswerFromKeptDenial: allowStaleDenial,
    };

    check.promise = (async (): Promise<boolean> => {
      const authorization: PaymentAuthorization | null = useCache
        ? await this.checkThroughSharedVerdict(projectId, {
            allowStaleDenial: allowStaleDenial,
          })
        : await this.checkPaymentAuthorization(projectId, {
            keptPaymentMethod: "none",
          });

      /*
       * Only cache the answer if this lookup is still the active single-flight
       * check for this project (i.e. not invalidated or superseded by a fresh
       * live check while in flight).
       */
      if (this.inFlightAuthorizationChecks.get(cacheKey) === check) {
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
      if (this.inFlightAuthorizationChecks.get(cacheKey) === check) {
        this.inFlightAuthorizationChecks.delete(cacheKey);
      }
    });

    this.inFlightAuthorizationChecks.set(cacheKey, check);

    return await check.promise;
  }

  /*
   * The answer every server shares (SHARED_VERDICT_NAMESPACE), when there is
   * one under the project's generation that this check may take; otherwise
   * worked out, and kept there for the others. Valkey being out of reach
   * costs the check its shortcut, never its answer: it is worked out, and
   * nothing is kept.
   */
  private async checkThroughSharedVerdict(
    projectId: ObjectID,
    options: { allowStaleDenial: boolean },
  ): Promise<PaymentAuthorization | null> {
    const key: string = projectId.toString();

    // Null when Valkey could not be read: nothing is kept there then.
    let generation: string | null = null;

    try {
      // The answer and the generation in one round trip.
      const kept: Array<string | null> = await GlobalCache.getStrings(
        SHARED_VERDICT_NAMESPACE,
        [key, this.getSharedGenerationKey(key)],
      );

      generation = kept[1] || "0";

      const verdict: PaymentAuthorization | NotAuthorized | null =
        this.parseSharedVerdict(kept[0] || null, generation);

      if (verdict && verdict !== NOT_AUTHORIZED) {
        return verdict;
      }

      if (verdict === NOT_AUTHORIZED && options.allowStaleDenial) {
        return null;
      }
    } catch (err) {
      logger.debug(
        `Could not read project ${key}'s shared pay-as-you-go answer; working it out: ${err}`,
      );
    }

    const authorization: PaymentAuthorization | null =
      await this.checkPaymentAuthorization(projectId, {
        keptPaymentMethod: options.allowStaleDenial ? "either" : "card-on-file",
      });

    if (generation !== null) {
      try {
        await GlobalCache.setString(
          SHARED_VERDICT_NAMESPACE,
          key,
          `${authorization || NOT_AUTHORIZED}${SHARED_VERDICT_SEPARATOR}${generation}`,
          {
            expiresInSeconds: authorization
              ? SHARED_APPROVAL_TTL_IN_SECONDS
              : SHARED_DENIAL_TTL_IN_SECONDS,
          },
        );
      } catch (err) {
        logger.debug(
          `Could not share project ${key}'s pay-as-you-go answer: ${err}`,
        );
      }
    }

    return authorization;
  }

  private getSharedGenerationKey(key: string): string {
    return `${key}-generation`;
  }

  // A shared answer, when it was worked out under `generation`.
  private parseSharedVerdict(
    value: string | null,
    generation: string,
  ): PaymentAuthorization | NotAuthorized | null {
    if (!value) {
      return null;
    }

    const separatorAt: number = value.lastIndexOf(SHARED_VERDICT_SEPARATOR);

    if (separatorAt < 0 || value.slice(separatorAt + 1) !== generation) {
      return null;
    }

    const verdict: string = value.slice(0, separatorAt);

    return VERDICTS.includes(verdict as PaymentAuthorization | NotAuthorized)
      ? (verdict as PaymentAuthorization | NotAuthorized)
      : null;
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
   * once the last check has aged out. A provider failure of the live check
   * propagates, as authorizeUsageNow's does.
   *
   * A failure to read the cutoff does not: it is kept on the answer
   * (telemetryBillingStartError), so the project's usage is still staged and
   * nothing of it is charged. It used to end the project's report before any
   * day was staged, every day, so a project whose payment provider records
   * had gone - a subscription the provider no longer has - sent telemetry
   * that no usage page ever showed.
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

    if (!liveAuthorization) {
      return {
        projectId: projectId.toString(),
        decidedAt: decidedAt,
        liveAuthorization: null,
        telemetryBillingStartsAt: undefined,
      };
    }

    try {
      return {
        projectId: projectId.toString(),
        decidedAt: decidedAt,
        liveAuthorization: liveAuthorization,
        telemetryBillingStartsAt:
          await this.getTelemetryBillingStartDate(projectId),
      };
    } catch (error) {
      logger.warn(
        `Could not read the telemetry billing cutoff of project ${projectId.toString()}; its usage is staged, and none of it is charged until the cutoff can be read: ${error}`,
      );

      return {
        projectId: projectId.toString(),
        decidedAt: decidedAt,
        liveAuthorization: liveAuthorization,
        telemetryBillingStartsAt: undefined,
        telemetryBillingStartError: error,
      };
    }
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
   *
   * On this server at once, and on every other through the shared answer:
   * the project's generation moves on, so no server believes an answer
   * worked out before now (SHARED_VERDICT_NAMESPACE), and each drops its
   * own copy within the time it keeps one. Never throws: Valkey out of reach
   * leaves the shared answer to lapse on its own, and is logged.
   */
  public async invalidate(projectId: ObjectID): Promise<void> {
    const cacheKey: string = projectId.toString();
    this.authorizedProjects.delete(cacheKey);
    this.inFlightAuthorizationChecks.delete(cacheKey);
    this.noCutoffAgreements.delete(cacheKey);
    this.inFlightNoCutoffChecks.delete(cacheKey);

    if (!BillingService.isBillingEnabled()) {
      return;
    }

    try {
      await GlobalCache.incrementWithExpiry(
        SHARED_VERDICT_NAMESPACE,
        this.getSharedGenerationKey(cacheKey),
        { expiresInSeconds: SHARED_GENERATION_TTL_IN_SECONDS },
      );
      await GlobalCache.deleteKey(SHARED_VERDICT_NAMESPACE, cacheKey);
    } catch (err) {
      logger.warn(
        `Could not tell every server that project ${cacheKey}'s payment setup changed; their shared answer lapses within ${SHARED_APPROVAL_TTL_IN_SECONDS} seconds: ${err}`,
      );
    }
  }

  /**
   * Keeps the provider's answer to "has the project's customer a payment
   * method?" on the project, from a read that started at `readStartedAt`
   * (KEPT_PAYMENT_METHOD_* above) - unless a read that started later is kept
   * already. `kept` is what the caller read from the row before asking the
   * provider; without it the row is read here. Tells every server when the
   * answer changed (invalidate). Never throws: what could not be kept is
   * read from the provider again next time.
   */
  public async keepPaymentMethod(data: {
    projectId: ObjectID;
    hasPaymentMethod: boolean;
    readStartedAt: Date;
    kept?: KeptPaymentMethod | undefined;
  }): Promise<void> {
    try {
      let kept: KeptPaymentMethod | null =
        data.kept || (await this.readKeptPaymentMethod(data.projectId));

      /*
       * A compare-and-set on when the kept answer's read started: another
       * writer between this one's read of the row and its write makes it
       * look again, and give way if that read started later.
       */
      for (let attempt: number = 0; attempt < 3 && kept; attempt++) {
        if (
          kept.readAt &&
          kept.readAt.getTime() >= data.readStartedAt.getTime()
        ) {
          return;
        }

        const written: boolean =
          await ProjectService.compareAndSetColumnsByIdWithoutHooks({
            id: data.projectId,
            data: {
              paymentProviderHasPaymentMethod: data.hasPaymentMethod,
              paymentProviderPaymentMethodReadAt: data.readStartedAt,
            },
            expectedData: {
              paymentProviderPaymentMethodReadAt: kept.readAt,
            } as never,
            // Bookkeeping, not a change anyone made to the project.
            skipUpdateDateColumn: true,
          });

        if (written) {
          if (kept.hasPaymentMethod !== data.hasPaymentMethod) {
            await this.invalidate(data.projectId);
          }

          return;
        }

        kept = await this.readKeptPaymentMethod(data.projectId);
      }
    } catch (err) {
      logger.warn(
        `Could not keep whether project ${data.projectId.toString()} has a payment method; it is read from the payment provider again next time: ${err}`,
      );
    }
  }

  /**
   * Reads whether the customer has a payment method from the provider, and
   * keeps it on its project (keepPaymentMethod): what Stripe's payment method
   * webhooks do, so a card added or removed in Stripe's own dashboard is
   * honoured at once. False when no project has that customer. A provider
   * failure propagates.
   */
  public async refreshKeptPaymentMethod(customerId: string): Promise<boolean> {
    const project: Project | null = await ProjectService.findOneBy({
      query: { paymentProviderCustomerId: customerId },
      select: {
        _id: true,
        paymentProviderHasPaymentMethod: true,
        paymentProviderPaymentMethodReadAt: true,
      },
      props: { isRoot: true, ignoreHooks: true },
    });

    if (!project?.id) {
      return false;
    }

    const readStartedAt: Date = new Date(Date.now());

    const hasPaymentMethod: boolean =
      await BillingService.hasPaymentMethods(customerId);

    await this.keepPaymentMethod({
      projectId: project.id,
      hasPaymentMethod: hasPaymentMethod,
      readStartedAt: readStartedAt,
      kept: this.toKeptPaymentMethod(project),
    });

    return true;
  }

  /*
   * WHETHER A PROJECT PAYS, FOR THE FEATURES A TRIAL WITHOUT A CARD IS HELD
   * BACK FROM (Server/Utils/Billing/TrialFeatureGate).
   *
   * True off OneUptime Cloud, and for a project that pays: a paid plan whose
   * subscription is active, not trialing (by card or by invoice); a verified
   * reseller agreement; a cloud marketplace purchase in force; or a payment
   * method on file with the payment provider, on any plan. A trial, the Free
   * plan and a project without a plan pay nothing until a card is on file.
   *
   * The card is answered from the one kept on the project while it is
   * fresh, either way (KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS,
   * KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS): a card added on the billing page
   * is kept at once, so a refusal kept for the hour never outlasts one.
   * Otherwise the provider is asked, and its answer kept. A provider failure
   * propagates: it is no answer either way.
   */
  public async paysForHeldBackFeatures(projectId: ObjectID): Promise<boolean> {
    if (!BillingService.isBillingEnabled()) {
      return true;
    }

    const project: Project | null = await this.findBillingSetup(projectId);

    if (!project) {
      return false;
    }

    if (
      project.paymentProviderSubscriptionStatus === SubscriptionStatus.Active &&
      project.paymentProviderPlanId
    ) {
      const plan: SubscriptionPlan | undefined =
        SubscriptionPlan.getSubscriptionPlanById(
          project.paymentProviderPlanId,
          getAllEnvVars(),
        );

      if (plan && plan.getName() !== PlanType.Free) {
        return true;
      }
    }

    if (await this.hasResellerAgreement(projectId, project)) {
      return true;
    }

    if (project.billingMarketplace) {
      return SubscriptionStatusUtil.isSubscriptionActive(
        project.paymentProviderSubscriptionStatus,
      );
    }

    if (!project.paymentProviderCustomerId) {
      return false;
    }

    const kept: KeptPaymentMethod = this.toKeptPaymentMethod(project);

    const keptAnswer: boolean | undefined = this.getUsableKeptPaymentMethod(
      kept,
      "either",
    );

    if (keptAnswer !== undefined) {
      return keptAnswer;
    }

    const readStartedAt: Date = new Date(Date.now());

    const hasPaymentMethod: boolean = await BillingService.hasPaymentMethods(
      project.paymentProviderCustomerId,
    );

    await this.keepPaymentMethod({
      projectId: projectId,
      hasPaymentMethod: hasPaymentMethod,
      readStartedAt: readStartedAt,
      kept: kept,
    });

    return hasPaymentMethod;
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
    options: { keptPaymentMethod: KeptPaymentMethodUse },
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

    const kept: KeptPaymentMethod = this.toKeptPaymentMethod(project);

    const keptAnswer: boolean | undefined = this.getUsableKeptPaymentMethod(
      kept,
      options.keptPaymentMethod,
    );

    if (keptAnswer !== undefined) {
      return keptAnswer ? "payment-method" : null;
    }

    const readStartedAt: Date = new Date(Date.now());

    const hasPaymentMethod: boolean = await BillingService.hasPaymentMethods(
      project.paymentProviderCustomerId,
    );

    await this.keepPaymentMethod({
      projectId: projectId,
      hasPaymentMethod: hasPaymentMethod,
      readStartedAt: readStartedAt,
      kept: kept,
    });

    return hasPaymentMethod ? "payment-method" : null;
  }

  // The kept answer a check may take, or undefined when it has to ask.
  private getUsableKeptPaymentMethod(
    kept: KeptPaymentMethod,
    use: KeptPaymentMethodUse,
  ): boolean | undefined {
    if (use === "none" || kept.hasPaymentMethod === null || !kept.readAt) {
      return undefined;
    }

    const ageInMs: number = Date.now() - kept.readAt.getTime();

    if (kept.hasPaymentMethod) {
      return ageInMs <= KEPT_PAYMENT_METHOD_MAX_AGE_IN_MS ? true : undefined;
    }

    if (use !== "either") {
      return undefined;
    }

    return ageInMs <= KEPT_NO_PAYMENT_METHOD_MAX_AGE_IN_MS ? false : undefined;
  }

  private toKeptPaymentMethod(project: Project): KeptPaymentMethod {
    const hasPaymentMethod: unknown = project.paymentProviderHasPaymentMethod;

    return {
      hasPaymentMethod:
        typeof hasPaymentMethod === "boolean" ? hasPaymentMethod : null,
      readAt:
        this.toStoredDate(
          project.paymentProviderPaymentMethodReadAt as
            | Date
            | string
            | undefined,
        ) || null,
    };
  }

  private async readKeptPaymentMethod(
    projectId: ObjectID,
  ): Promise<KeptPaymentMethod | null> {
    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        paymentProviderHasPaymentMethod: true,
        paymentProviderPaymentMethodReadAt: true,
      },
      props: { isRoot: true, ignoreHooks: true },
    });

    return project ? this.toKeptPaymentMethod(project) : null;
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
        paymentProviderHasPaymentMethod: true,
        paymentProviderPaymentMethodReadAt: true,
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
