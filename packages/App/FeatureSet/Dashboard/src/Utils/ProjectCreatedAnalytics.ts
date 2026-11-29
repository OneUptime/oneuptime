import SubscriptionPlan from "Common/Types/Billing/SubscriptionPlan";
import { getAllEnvVars } from "Common/UI/Config";
import LocalStorage from "Common/UI/Utils/LocalStorage";
import UiAnalytics from "Common/UI/Utils/Analytics";
import Analytics, { PurchaseData } from "Common/Utils/Analytics";
import {
  RevenueEventName,
  RevenueFunnelStage,
} from "Common/Types/Analytics/RevenueEvent";
import Project from "Common/Models/DatabaseModels/Project";

export const recordProjectCreated: (project: Project | null) => void = (
  project: Project | null,
): void => {
  LocalStorage.removeItem("promoCode");

  if (!project) {
    return;
  }

  UiAnalytics.captureRevenueEvent(RevenueEventName.WorkspaceCreated, {
    funnel_stage: RevenueFunnelStage.Activation,
    project_id: project.id?.toString() || "",
    plan_id: project.paymentProviderPlanId || "",
  });

  /*
   * A project created straight onto a paid plan is a revenue
   * conversion, not just an activation — and it never reaches the
   * plan-change path in Settings > Billing that reports the rest.
   * The server emits the authoritative event; this is the browser
   * mirror GA4 and Google Ads can bid on.
   */
  const planId: string = project.paymentProviderPlanId || "";
  const plan: SubscriptionPlan | undefined = planId
    ? SubscriptionPlan.getSubscriptionPlanById(planId, getAllEnvVars())
    : undefined;

  if (!plan) {
    return;
  }

  const monthlyAmountInUSD: number | null = plan.isCustomPricing()
    ? null
    : plan.getYearlyPlanId() === planId
      ? plan.getYearlySubscriptionAmountInUSD()
      : plan.getMonthlySubscriptionAmountInUSD();

  const planIsPaid: boolean =
    plan.isCustomPricing() ||
    (monthlyAmountInUSD !== null && monthlyAmountInUSD > 0);

  if (!planIsPaid) {
    return;
  }

  UiAnalytics.captureRevenueEvent(RevenueEventName.SubscriptionStarted, {
    funnel_stage: RevenueFunnelStage.Revenue,
    plan: plan.getName(),
    project_id: project.id?.toString() || "",
    is_paid_conversion: true,
    has_custom_pricing: plan.isCustomPricing(),
    ...(monthlyAmountInUSD !== null
      ? {
          value: monthlyAmountInUSD,
          currency: "USD",
        }
      : {}),
  });

  const purchase: PurchaseData | null = Analytics.purchaseForNewProject({
    projectId: project.id?.toString() || "",
    planName: plan.getName(),
    monthlyAmountInUSD: monthlyAmountInUSD,
    isOnFreeTrial: plan.getTrialPeriod() > 0,
  });

  if (purchase) {
    UiAnalytics.capturePurchase(purchase);
  }
};
