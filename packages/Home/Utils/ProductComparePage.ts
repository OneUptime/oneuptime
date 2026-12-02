import { getCompareMark } from "./CompareMark";
import ProductCompare, {
  CompareCardSummary,
  CompareIndexGroup,
  getCompareIndexGroups,
  getProductCompareSlugs,
  getRelatedComparisons,
  Product,
} from "./ProductCompare";
import {
  CompareExperience,
  getCompareExperience,
} from "./ProductCompareExperience";
import { GuideMark } from "./Integrations/OpenTelemetry/GuidePage";

/*
 * Unlimited status pages and subscribers are on the paid plans (the Free
 * plan has one status page and 100 subscribers: Views/pricing.ejs). A
 * comparison that claims "unlimited" says so once, under its feature matrix
 * and in its Markdown.
 */
export const UNLIMITED_PLANS_NOTE: string =
  "Unlimited status pages and subscribers are on OneUptime's Growth, Scale and Enterprise plans. The Free plan includes one status page and 100 subscribers.";

export const getUnlimitedPlansNote: (product: Product) => string | null = (
  product: Product,
): string | null => {
  return JSON.stringify(product).toLowerCase().includes("unlimited")
    ? UNLIMITED_PLANS_NOTE
    : null;
};

/*
 * What /compare/<tool> hands product-compare.ejs about the tool, in one
 * place: Routes.ts renders the page with it, and the tests render the page
 * with exactly the same locals, so a section a test reads is the section a
 * visitor sees.
 */
export interface ProductComparePageLocals {
  productConfig: Product;
  productSlug: string;
  productMark: GuideMark;
  allComparisonGroups: Array<CompareIndexGroup>;
  relatedComparisons: Array<CompareCardSummary>;
  compareExperience: CompareExperience;
  unlimitedPlansNote: string | null;
}

export const getProductComparePageLocals: (
  slug: string,
) => ProductComparePageLocals | null = (
  slug: string,
): ProductComparePageLocals | null => {
  const productConfig: Product | undefined = ProductCompare(slug);

  if (!productConfig) {
    return null;
  }

  return {
    productConfig,
    productSlug: slug,
    productMark: getCompareMark(productConfig),
    allComparisonGroups: getCompareIndexGroups(getProductCompareSlugs()),
    relatedComparisons: getRelatedComparisons(slug),
    compareExperience: getCompareExperience(slug, productConfig),
    unlimitedPlansNote: getUnlimitedPlansNote(productConfig),
  };
};
