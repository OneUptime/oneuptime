import SubscriptionStatus from "Common/Types/Billing/SubscriptionStatus";
import CloudMarketplace, {
  CloudMarketplaceUtil,
} from "Common/Types/Marketplace/CloudMarketplace";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * A project whose cloud marketplace purchase has ended: the buyer cancelled
 * it, so nobody pays for the project and it is not served. Its owner has it
 * paid for again by card, on the Billing page, or with a new purchase, which
 * the project is chosen for when that one is set up.
 *
 * Kept free of React so the pages and the tests read these exact strings.
 * Every sentence is wrapped in translationKey() so npm run i18n:extract
 * finds it.
 */

export const MarketplacePurchaseEndedCopy: {
  readonly title: string;
  readonly buyAgainOrPayByCard: string;
  readonly payByCardOnly: string;
  readonly payByCard: string;
  readonly billedToCardTitle: string;
  readonly billedToCardDescription: string;
  readonly bannerTitle: string;
  readonly bannerLink: string;
} = {
  title: translationKey("Your purchase on {{marketplace}} has ended"),
  buyAgainOrPayByCard: translationKey(
    "This project is not active, so nothing is monitored. Everything in it is still here. To use it again, pay by card under Current Plan, or buy OneUptime on {{marketplace}} again and choose this project.",
  ),
  // A purchase on Vercel makes a project of its own.
  payByCardOnly: translationKey(
    "This project is not active, so nothing is monitored. Everything in it is still here. To use it again, pay by card under Current Plan.",
  ),
  payByCard: translationKey("Pay by Card"),
  // Under the plans, where Change Plan says what a change bills.
  billedToCardTitle: translationKey(
    "A paid plan is billed to your card as soon as you save",
  ),
  billedToCardDescription: translationKey(
    "It is billed for every user in this project, and no free trial starts. What the project used before is not charged to your card.",
  ),
  bannerTitle: translationKey(
    "Your project is not active because its purchase on {{marketplace}} has ended.",
  ),
  bannerLink: translationKey("Click here to choose how to pay for it."),
};

export interface MarketplaceProject {
  billingMarketplace?: CloudMarketplace | undefined;
  paymentProviderSubscriptionStatus?: SubscriptionStatus | undefined;
}

/*
 * The marketplace whose purchase paid for the project and has ended, or
 * null. A purchase that is only suspended leaves the project unpaid, and is
 * settled on the marketplace.
 */
export const getEndedPurchaseMarketplace: (
  project: MarketplaceProject | null | undefined,
) => CloudMarketplace | null = (
  project: MarketplaceProject | null | undefined,
): CloudMarketplace | null => {
  const marketplace: CloudMarketplace | undefined = project?.billingMarketplace;

  return CloudMarketplaceUtil.isCloudMarketplace(marketplace) &&
    project?.paymentProviderSubscriptionStatus === SubscriptionStatus.Canceled
    ? marketplace
    : null;
};
