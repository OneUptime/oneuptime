import { ProjectProductsPreset } from "Common/Types/Product/ProjectProducts";
import { PluralTemplate } from "Common/Types/Translator";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * THE WORDS OF PRODUCTS THAT FIT THE PROJECT (issue #6814): Project
 * Settings > Products, the products menu's More products row, Home's line
 * about a hidden product with data, and the pin beside a product page's
 * title.
 *
 * Kept free of React so the components and App/Tests read these exact
 * strings. Every sentence is wrapped in translationKey() so npm run
 * i18n:extract finds it.
 */

export const ProductsSettingsCopy: {
  cardTitle: string;
  cardDescription: string;
  hiddenExplanation: string;
  presetsHeading: string;
  presetsDescription: string;
  presetCurrent: string;
  applyPreset: string;
  presetProductCount: PluralTemplate;
  presetAppliedToast: string;
  hideUnusedProducts: string;
  unusedHiddenToast: PluralTemplate;
  categoryToggleLabel: string;
  showEveryProduct: string;
  shownCount: PluralTemplate;
  alwaysShown: string;
  inUse: string;
  notSetUp: string;
  lockedReason: string;
  searchPlaceholder: string;
  searchLabel: string;
  filterByStatusLabel: string;
  filterAll: string;
  filterShown: string;
  filterHidden: string;
  filterInUse: string;
  noMatchingProducts: string;
  noMatchingProductsDescription: string;
  clearFilters: string;
  undoAction: string;
  undoRestoredToast: string;
  allProductsShownToast: string;
} = {
  cardTitle: translationKey("Products"),
  cardDescription: translationKey(
    "Choose the products this project shows in its Products menu, on Home and in Search's list. A switch on shows the product.",
  ),
  hiddenExplanation: translationKey(
    "A hidden product is not switched off: it moves under More products at the foot of the menu, Search still finds it, its pages keep working and its data keeps arriving.",
  ),
  presetsHeading: translationKey("Workspace Presets"),
  presetsDescription: translationKey(
    "Focus this project in one click. Everything else stays one click away under More products and Search.",
  ),
  presetCurrent: translationKey("Current"),
  applyPreset: translationKey("Apply"),
  presetProductCount: {
    one: "{{count}} product",
    other: "{{count}} products",
  },
  presetAppliedToast: translationKey("Workspace updated to {{preset}}."),
  hideUnusedProducts: translationKey("Hide Unused Products"),
  unusedHiddenToast: {
    one: "{{count}} unused product hidden. Everything stays under More products and Search.",
    other:
      "{{count}} unused products hidden. Everything stays under More products and Search.",
  },
  categoryToggleLabel: translationKey("Show all products in {{category}}"),
  showEveryProduct: translationKey("Show Every Product"),
  shownCount: {
    one: "{{shown}} of {{count}} shown",
    other: "{{shown}} of {{count}} shown",
  },
  alwaysShown: translationKey("Always shown"),
  inUse: translationKey("In use"),
  notSetUp: translationKey("Not set up"),
  lockedReason: translationKey(
    "Only someone who may edit the project can choose the products it shows.",
  ),
  searchPlaceholder: translationKey("Search products…"),
  searchLabel: translationKey("Search products"),
  filterByStatusLabel: translationKey("Filter products by status"),
  filterAll: translationKey("All"),
  filterShown: translationKey("Shown"),
  filterHidden: translationKey("Hidden"),
  filterInUse: translationKey("In use"),
  noMatchingProducts: translationKey("No matching products"),
  noMatchingProductsDescription: translationKey(
    "Try a different search term or clear your status filter.",
  ),
  clearFilters: translationKey("Clear filters"),
  undoAction: translationKey("Undo"),
  undoRestoredToast: translationKey("Product visibility restored."),
  allProductsShownToast: translationKey("All products are now shown."),
};

export const PROJECT_PRESET_LABELS: Readonly<
  Record<ProjectProductsPreset, string>
> = {
  [ProjectProductsPreset.UptimeAndStatusPages]: translationKey(
    "Uptime & Status Pages",
  ),
  [ProjectProductsPreset.IncidentAndOnCall]:
    translationKey("Incident & On-Call"),
  [ProjectProductsPreset.FullStackObservability]: translationKey(
    "Full-Stack Observability",
  ),
  [ProjectProductsPreset.InfrastructureAndCloud]: translationKey(
    "Infrastructure & Cloud",
  ),
  [ProjectProductsPreset.SecurityAndData]: translationKey("Security & Data"),
  [ProjectProductsPreset.Everything]: translationKey("Everything"),
};

export const PROJECT_PRESET_DESCRIPTIONS: Readonly<
  Record<ProjectProductsPreset, string>
> = {
  [ProjectProductsPreset.UptimeAndStatusPages]: translationKey(
    "Monitors, incidents, on-call, status pages and scheduled maintenance.",
  ),
  [ProjectProductsPreset.IncidentAndOnCall]: translationKey(
    "Essentials plus workflows, runbooks and forms for teams on call.",
  ),
  [ProjectProductsPreset.FullStackObservability]: translationKey(
    "Essentials plus logs, metrics, traces, profiles, exceptions, services and dashboards.",
  ),
  [ProjectProductsPreset.InfrastructureAndCloud]: translationKey(
    "Essentials plus every server, container, hypervisor, network and cloud platform.",
  ),
  [ProjectProductsPreset.SecurityAndData]: translationKey(
    "Security events, data security, data observability, logs, databases and automation.",
  ),
  [ProjectProductsPreset.Everything]: translationKey(
    "Every product, as a new project starts.",
  ),
};

export const HiddenProductsWithDataCopy: {
  sentence: PluralTemplate;
  description: PluralTemplate;
  showOne: string;
  showSeveral: string;
  keepHidden: string;
} = {
  sentence: {
    one: "{{products}} is hidden in this project and has data.",
    other: "{{products}} are hidden in this project and have data.",
  },
  description: {
    one: "Data started arriving after it was hidden. Show it in the menu, or keep it hidden: it works either way.",
    other:
      "Data started arriving after they were hidden. Show them in the menu, or keep them hidden: they work either way.",
  },
  showOne: translationKey("Show It"),
  showSeveral: translationKey("Show Them"),
  keepHidden: translationKey("Keep Hidden"),
};

export const HiddenProductsMenuCopy: {
  note: string;
  chooseProducts: string;
} = {
  note: translationKey(
    "Hidden in this project. Search still finds them, and their pages work.",
  ),
  chooseProducts: translationKey("Choose products"),
};

// The data-testids, for the components and their suites.
export const PRODUCTS_SETTINGS_TEST_ID: string = "products-settings";
// Monitors' row with the Monitor Groups switch under it (#7324).
export const MONITORS_WITH_GROUPS_TEST_ID: string =
  "products-settings-monitors-with-groups";
export const SHOW_EVERY_PRODUCT_TEST_ID: string = "products-settings-show-all";
export const HIDE_UNUSED_PRODUCTS_TEST_ID: string =
  "products-settings-hide-unused";
export const getProjectPresetTestId: (preset: string) => string = (
  preset: string,
): string => {
  return `products-settings-preset-${preset}`;
};
export const getCategorySwitchTestId: (categorySlug: string) => string = (
  categorySlug: string,
): string => {
  return `product-category-switch-${categorySlug}`;
};
export const HIDDEN_PRODUCTS_WITH_DATA_TEST_ID: string =
  "home-hidden-products-with-data";
export const getProductSwitchTestId: (product: string) => string = (
  product: string,
): string => {
  return `product-switch-${product}`;
};
