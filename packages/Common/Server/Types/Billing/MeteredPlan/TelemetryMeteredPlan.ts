import BillingService from "../../../Services/BillingService";
import ProjectService from "../../../Services/ProjectService";
import TelemetryUsageBillingService, {
  ClaimedUsageBilling,
} from "../../../Services/TelemetryUsageBillingService";
import ServerMeteredPlan from "./ServerMeteredPlan";
import UsageWriteOutcomeUnknownException from "../../../../Types/Exception/UsageWriteOutcomeUnknownException";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../../Types/ObjectID";
import Project from "../../../../Models/DatabaseModels/Project";
import TelemetryUsageBilling from "../../../../Models/DatabaseModels/TelemetryUsageBilling";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import logger from "../../../Utils/Logger";
import {
  SESSION_REPLAY_PRICE_IN_USD_PER_GB,
  TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
  TELEMETRY_PRICE_IN_USD_PER_GB,
  TELEMETRY_PRICE_RETENTION_IN_DAYS,
} from "../../../../Types/Billing/PayAsYouGoPricing";
import PayAsYouGoBillingService, {
  LiveUsageAuthorization,
} from "../../../Services/PayAsYouGoBillingService";
import type { MeteredPlanReportOptions } from "../BillingProvider";
import type { MeteredReportAuthorization } from "../MeteredReportAuthorization";

export default class TelemetryMeteredPlan extends ServerMeteredPlan {
  private _productType!: ProductType;
  public get productType(): ProductType {
    return this._productType;
  }
  public set productType(v: ProductType) {
    this._productType = v;
  }

  private _unitCostInUSD: number = 0;
  public get unitCostInUSD(): number {
    return this._unitCostInUSD;
  }
  public set unitCostInUSD(v: number) {
    this._unitCostInUSD = v;
  }

  /*
   * The fewest days a GB is billed for, however soon it is deleted. Zero
   * bills exactly the days it is kept.
   */
  private _minimumBillableRetentionInDays: number = 0;
  public get minimumBillableRetentionInDays(): number {
    return this._minimumBillableRetentionInDays;
  }
  public set minimumBillableRetentionInDays(v: number) {
    this._minimumBillableRetentionInDays = v;
  }

  public constructor(data: {
    productType: ProductType;
    unitCostInUSD: number;
    minimumBillableRetentionInDays?: number | undefined;
  }) {
    super();
    this.productType = data.productType;
    this.unitCostInUSD = data.unitCostInUSD;
    this.minimumBillableRetentionInDays =
      data.minimumBillableRetentionInDays || 0;
  }

  /*
   * The days a GB kept this long is billed for. Usage History still shows
   * the days it is kept: only the cost is floored.
   */
  public getBillableRetentionInDays(retentionInDays: number): number {
    return Math.max(retentionInDays, this.minimumBillableRetentionInDays);
  }

  public getTotalCostInUSD(data: {
    dataIngestedInGB: number;
    retentionInDays: number;
  }): number {
    return (
      data.dataIngestedInGB *
      this.getBillableRetentionInDays(data.retentionInDays) *
      this.unitCostInUSD
    );
  }

  @CaptureSpan()
  public override getProductType(): ProductType {
    return this.productType;
  }

  @CaptureSpan()
  public override async reportQuantityToBillingProvider(
    projectId: ObjectID,
    options?: MeteredPlanReportOptions,
  ): Promise<void> {
    /*
     * One live read of the payment setup, and of the billing cutoff, for the
     * whole report. The daily report reads them once for all of a project's
     * plans and hands them to each (MeteredReportAuthorization); handed none,
     * or one that no longer answers for this project, the plan reads its
     * own. Staging and the usage write are handed the same answer, and still
     * check live once it is not for this project or has aged out.
     */
    const authorization: MeteredReportAuthorization =
      await PayAsYouGoBillingService.authorizeMeteredReport(
        projectId,
        options?.authorization,
      );
    const liveAuthorization: LiveUsageAuthorization | null =
      authorization.liveAuthorization;

    if (!liveAuthorization) {
      await TelemetryUsageBillingService.waiveUnreportedUsageBilling({
        projectId: projectId,
        productType: this.productType,
      });
      return;
    }

    const billingStartsAt: Date | undefined =
      authorization.telemetryBillingStartsAt;
    if (billingStartsAt) {
      await TelemetryUsageBillingService.waiveUnreportedUsageBilling({
        projectId: projectId,
        productType: this.productType,
        before: billingStartsAt,
      });
    }

    /*
     * Every day of the catch-up window that was never staged, not only
     * yesterday. A day that fails to stage must not keep the days that did
     * from being billed, so its error waits until they are reported.
     */
    let stagingError: unknown = null;

    try {
      await TelemetryUsageBillingService.stageUnstagedTelemetryUsageForProject({
        projectId: projectId,
        productType: this.productType,
        authorization: authorization,
      });
    } catch (error) {
      stagingError = error;
    }

    /*
     * The cutoff could not be read: the days are staged (every day of the
     * window, as none is known to be before it), so the usage pages show
     * them, and nothing is charged. A later report that reads the cutoff
     * waives the days before it above, and only then charges the rest. A
     * day that failed to stage was logged where it failed; the cutoff is
     * what keeps the whole product from being charged, so it is what the
     * report is told.
     */
    if (authorization.telemetryBillingStartError !== undefined) {
      throw authorization.telemetryBillingStartError;
    }

    await this.reportUnreportedUsage(projectId, liveAuthorization, options);

    if (stagingError) {
      throw stagingError;
    }
  }

  /*
   * Charges the project's unreported usage of this product, once it comes
   * to a dollar or more: the rows are claimed first (one statement, under a
   * new report id), and only then is the usage record written to the
   * payment provider, with that id as its idempotency key. A crash after
   * the write leaves the rows claimed, so the next report never charges
   * them again (#12373).
   *
   * A write the provider refused gives the rows back, to be charged by the
   * next report. One whose outcome is not known
   * (UsageWriteOutcomeUnknownException) keeps them claimed: they are
   * charged at most once, and the report id finds the record at the
   * provider.
   */
  private async reportUnreportedUsage(
    projectId: ObjectID,
    liveAuthorization: LiveUsageAuthorization,
    options?: MeteredPlanReportOptions,
  ): Promise<void> {
    /*
     * A product without a price yet is never written to the provider
     * (addOrUpdateMeteredPricingOnSubscription skips it): its usage waits,
     * unreported, for the price - it is not marked reported uncharged.
     */
    if (!this.hasPriceId()) {
      return;
    }

    const usageBillings: Array<TelemetryUsageBilling> =
      await TelemetryUsageBillingService.getUnreportedUsageBilling({
        projectId: projectId,
        productType: this.productType,
      });

    if (usageBillings.length === 0) {
      return;
    }

    const unreportedCostInUSD: number = TelemetryMeteredPlan.sumCostInUSD(
      usageBillings.map((usageBilling: TelemetryUsageBilling): number => {
        return usageBilling?.totalCostInUSD?.value || 0;
      }),
    );

    if (unreportedCostInUSD < 1) {
      return; // too low to report.
    }

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        paymentProviderMeteredSubscriptionId: true,
        paymentProviderPlanId: true,
      },
      props: {
        isRoot: true,
      },
    });

    const subscriptionId: string | undefined =
      options?.meteredPlanSubscriptionId ||
      project?.paymentProviderMeteredSubscriptionId ||
      undefined;

    if (!project || !subscriptionId || !project.paymentProviderPlanId) {
      return;
    }

    const billingReportId: ObjectID = ObjectID.generate();

    const claimed: Array<ClaimedUsageBilling> =
      await TelemetryUsageBillingService.claimUnreportedUsageBilling({
        projectId: projectId,
        ids: usageBillings
          .map((usageBilling: TelemetryUsageBilling): ObjectID | null => {
            return usageBilling.id || null;
          })
          .filter((id: ObjectID | null): id is ObjectID => {
            return Boolean(id);
          }),
        billingReportId: billingReportId,
      });

    if (claimed.length === 0) {
      return; // another report has them.
    }

    const claimedIds: Array<ObjectID> = claimed.map(
      (row: ClaimedUsageBilling): ObjectID => {
        return row.id;
      },
    );

    // What this report holds: another may have claimed some rows meanwhile.
    const totalCostInUSD: number = TelemetryMeteredPlan.sumCostInUSD(
      claimed.map((row: ClaimedUsageBilling): number => {
        return row.totalCostInUSD;
      }),
    );

    if (totalCostInUSD < 1) {
      await TelemetryUsageBillingService.releaseClaimedUsageBilling({
        projectId: projectId,
        ids: claimedIds,
        billingReportId: billingReportId,
      });
      return; // too low to report.
    }

    // In cents, rounded up to a whole one.
    const totalCostInCents: number = Math.ceil(totalCostInUSD * 100);

    try {
      await BillingService.addOrUpdateMeteredPricingOnSubscription(
        subscriptionId,
        this,
        totalCostInCents,
        {
          liveAuthorization: liveAuthorization,
          beforeUsageWrite: options?.beforeUsageWrite,
          idempotencyKey: billingReportId.toString(),
        },
      );
    } catch (error) {
      if (UsageWriteOutcomeUnknownException.isOutcomeUnknown(error)) {
        logger.error(
          `${this.productType} usage of project ${projectId.toString()} worth ${totalCostInCents} cents may or may not have been counted by the payment provider. Its ${claimed.length} usage row(s) stay claimed under report ${billingReportId.toString()}, the usage record's idempotency key, and are not charged again: check the record there.`,
        );
        throw error;
      }

      await this.releaseClaim({
        projectId: projectId,
        ids: claimedIds,
        billingReportId: billingReportId,
      });
      throw error;
    }
  }

  /*
   * Gives back the rows of a report the provider refused. A release that
   * fails leaves them claimed - never charged, rather than charged twice -
   * and is logged with the report id; the provider's refusal is what the
   * caller is told.
   */
  private async releaseClaim(data: {
    projectId: ObjectID;
    ids: Array<ObjectID>;
    billingReportId: ObjectID;
  }): Promise<void> {
    try {
      await TelemetryUsageBillingService.releaseClaimedUsageBilling(data);
    } catch (releaseError) {
      logger.error(
        `Could not give back the ${data.ids.length} ${this.productType} usage row(s) of project ${data.projectId.toString()} claimed under report ${data.billingReportId.toString()}, which the payment provider refused: they stay claimed, uncharged, until they are given back by hand.`,
      );
      logger.error(releaseError);
    }
  }

  // A sum of costs in USD, counting only what is a positive number.
  private static sumCostInUSD(costs: Array<number>): number {
    let total: number = 0;

    for (const cost of costs) {
      if (Number.isFinite(cost) && cost > 0) {
        total += cost;
      }
    }

    return total;
  }
}

/*
 * The telemetry plans, one a product: AllMeteredPlans' LogDataIngestMeteredPlan
 * and the rest. Made here, where their class is, and not where
 * AllMeteredPlans lists them: this module imported first, for its class,
 * left AllMeteredPlans to load while it was still loading, through the
 * services it reads, and `new` of a class still loading threw
 * ("TelemetryMeteredPlan_1.default is not a constructor") (#11566).
 */

/*
 * Per GB per day, derived from the advertised per-GB-per-15-days rate so the
 * price the dashboard quotes a Free plan user and the price we actually meter
 * cannot drift apart.
 */
const TELEMETRY_UNIT_COST_IN_USD: number =
  TELEMETRY_PRICE_IN_USD_PER_GB / TELEMETRY_PRICE_RETENTION_IN_DAYS;

export const LOG_DATA_INGEST_METERED_PLAN: TelemetryMeteredPlan =
  new TelemetryMeteredPlan({
    productType: ProductType.Logs,
    unitCostInUSD: TELEMETRY_UNIT_COST_IN_USD, // 0.10 per 15 days per GB
    minimumBillableRetentionInDays:
      TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
  });

export const METRICS_DATA_INGEST_METERED_PLAN: TelemetryMeteredPlan =
  new TelemetryMeteredPlan({
    productType: ProductType.Metrics,
    unitCostInUSD: TELEMETRY_UNIT_COST_IN_USD, // 0.10 per 15 days per GB
    minimumBillableRetentionInDays:
      TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
  });

export const TRACES_DATA_INGEST_METERED_PLAN: TelemetryMeteredPlan =
  new TelemetryMeteredPlan({
    productType: ProductType.Traces,
    unitCostInUSD: TELEMETRY_UNIT_COST_IN_USD, // 0.10 per 15 days per GB
    minimumBillableRetentionInDays:
      TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
  });

export const PROFILES_DATA_INGEST_METERED_PLAN: TelemetryMeteredPlan =
  new TelemetryMeteredPlan({
    productType: ProductType.Profiles,
    unitCostInUSD: TELEMETRY_UNIT_COST_IN_USD, // 0.10 per 15 days per GB
    minimumBillableRetentionInDays:
      TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
  });

/*
 * Session replay is priced above the other pillars on purpose.
 *
 * At telemetry parity (0.1 / 15) a project recording 100k sessions a month
 * bills well under a dollar, which does not cover the cost and mis-signals the
 * value of the feature. This rate is still far below comparable products while
 * scaling with the actual driver, which is bytes of recording retained.
 *
 * It has no minimum billable retention, unlike the other pillars: at twenty
 * times their rate, an application may keep its recordings for one day.
 */
export const SESSION_REPLAY_DATA_INGEST_METERED_PLAN: TelemetryMeteredPlan =
  new TelemetryMeteredPlan({
    productType: ProductType.SessionReplay,
    unitCostInUSD:
      SESSION_REPLAY_PRICE_IN_USD_PER_GB / TELEMETRY_PRICE_RETENTION_IN_DAYS, // 2.00 per 15 days per GB
  });

/*
 * Security events are priced at telemetry parity: they ride the same
 * ingest/storage machinery as logs and the driver is the same (bytes of
 * events retained).
 */
export const SECURITY_EVENTS_DATA_INGEST_METERED_PLAN: TelemetryMeteredPlan =
  new TelemetryMeteredPlan({
    productType: ProductType.SecurityEvents,
    unitCostInUSD: TELEMETRY_UNIT_COST_IN_USD, // 0.10 per 15 days per GB
    minimumBillableRetentionInDays:
      TELEMETRY_MINIMUM_BILLABLE_RETENTION_IN_DAYS,
  });
