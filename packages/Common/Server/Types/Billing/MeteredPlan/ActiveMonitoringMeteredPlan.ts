import BillingService from "../../../Services/BillingService";
import ProjectService from "../../../Services/ProjectService";
import ActiveMonitorLimit from "../../../Utils/Billing/ActiveMonitorLimit";
import ServerMeteredPlan from "./ServerMeteredPlan";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import ObjectID from "../../../../Types/ObjectID";
import Project from "../../../../Models/DatabaseModels/Project";
import CaptureSpan from "../../../Utils/Telemetry/CaptureSpan";
import logger from "../../../Utils/Logger";
import PayAsYouGoBillingService, {
  LiveUsageAuthorization,
} from "../../../Services/PayAsYouGoBillingService";
import type { MeteredPlanReportOptions } from "../BillingProvider";

export default class ActiveMonitoringMeteredPlan extends ServerMeteredPlan {
  @CaptureSpan()
  public override getProductType(): ProductType {
    return ProductType.ActiveMonitoring;
  }

  @CaptureSpan()
  public override async reportQuantityToBillingProvider(
    projectId: ObjectID,
    options?: MeteredPlanReportOptions,
  ): Promise<void> {
    /*
     * Every monitor but a Manual one, counted and written on the project
     * (Project.currentActiveMonitorsCount) under the active monitor limit's
     * lock, so the count the project shows is what the Monitor table holds
     * - the same count the plan's limit is held to. See
     * ActiveMonitorLimit.refreshCount.
     */
    const count: number = await ActiveMonitorLimit.refreshCount(projectId);

    /*
     * This runs after monitors are created or deleted - once for a burst of
     * them, a little later (ActiveMonitorUsageReportJob, #12372), or at once
     * where the job could not be queued - so each live check here is a
     * payment-provider read. Check once, and hand the answer to the usage
     * write instead of letting it read the same payment setup again a
     * moment later. The daily report has checked already, for all of the
     * project's plans, and hands that check in.
     */
    const liveAuthorization: LiveUsageAuthorization | null =
      await PayAsYouGoBillingService.authorizeUsageForReport(
        projectId,
        options?.authorization,
      );

    const project: Project | null = await ProjectService.findOneById({
      id: projectId,
      select: {
        paymentProviderMeteredSubscriptionId: true,
        paymentProviderPlanId: true,
        paymentProviderActiveMonitorsCount: true,
      },
      props: {
        isRoot: true,
      },
    });

    if (!project) {
      return;
    }

    const subscriptionId: string | undefined =
      options?.meteredPlanSubscriptionId ||
      project.paymentProviderMeteredSubscriptionId;

    if (!liveAuthorization || !subscriptionId) {
      await this.withdrawHeldCount({
        projectId: projectId,
        heldCount: project.paymentProviderActiveMonitorsCount,
        subscriptionId: subscriptionId,
        options: options,
      });
      return;
    }

    if (!project.paymentProviderPlanId) {
      return;
    }

    await BillingService.addOrUpdateMeteredPricingOnSubscription(
      subscriptionId,
      this,
      count,
      {
        liveAuthorization: liveAuthorization,
        beforeUsageWrite: options?.beforeUsageWrite,
      },
    );

    await this.keepReportedCount(projectId, count);
  }

  /*
   * A count the payment provider holds for a project that is not billed
   * for its monitors (Project.paymentProviderActiveMonitorsCount above 0),
   * taken back, once.
   *
   * A project that may not incur usage charges is billed nothing for its
   * monitors, but the provider kept the count it was last told: told while
   * the project was on a paid plan, or had a card, before a master admin
   * moved it onto Free, or its card was removed in the provider's own
   * dashboard. A plan change keeps the metered subscription and the usage
   * reported to it, and nothing told it less, so the daily usage report
   * visited the project every day for that count, to write nothing. It is
   * told 0 now, which needs no payment check (the provider's
   * addOrUpdateMeteredPricingOnSubscription asks for one only above 0),
   * and 0 is kept: the report no longer visits the project for it (ee
   * MeteredReportVisits). Once the project may be charged again, its next
   * report writes its count.
   *
   * A project with no metered subscription left (its billing moved to a
   * cloud marketplace, which cancelled its subscriptions) has nothing at
   * the provider to tell: 0 is only kept.
   */
  private async withdrawHeldCount(data: {
    projectId: ObjectID;
    heldCount: number | undefined;
    subscriptionId: string | undefined;
    options: MeteredPlanReportOptions | undefined;
  }): Promise<void> {
    if (!data.heldCount || data.heldCount <= 0) {
      return;
    }

    if (data.subscriptionId) {
      await BillingService.addOrUpdateMeteredPricingOnSubscription(
        data.subscriptionId,
        this,
        0,
        {
          beforeUsageWrite: data.options?.beforeUsageWrite,
        },
      );
    }

    await this.keepReportedCount(data.projectId, 0);
  }

  /*
   * What the payment provider now holds, kept on the project: the daily
   * usage report visits a project it may still bill monitors for. If this
   * fails, the write still stands and the kept count is one write behind:
   * the report visits the project once more than it needed to. It misses
   * one only if a later write of 0 fails as well; the project's next
   * monitor change writes its count again.
   */
  private async keepReportedCount(
    projectId: ObjectID,
    count: number,
  ): Promise<void> {
    try {
      await ActiveMonitorLimit.keepReportedCount({
        projectId: projectId,
        count: count,
      });
    } catch (err) {
      logger.warn(
        `The active monitor count of project ${projectId.toString()} was written to the payment provider, but could not be kept on the project.`,
      );
      logger.warn(err);
    }
  }
}

/*
 * The active monitoring plan: AllMeteredPlans' ActiveMonitoringMeteredPlan.
 * Made here, where its class is, and not where AllMeteredPlans lists it:
 * this module imported first, for its class, left AllMeteredPlans to load
 * while it was still loading, through the services it reads, and `new` of
 * a class still loading threw ("is not a constructor") (#11566).
 */
export const ACTIVE_MONITORING_METERED_PLAN: ActiveMonitoringMeteredPlan =
  new ActiveMonitoringMeteredPlan();
