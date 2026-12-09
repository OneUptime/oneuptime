import ProductSwitchRow, { ProductSwitchSaveState } from "./ProductSwitchRow";
import MonitorGroupsSwitchRow from "../MonitorGroup/MonitorGroupsSwitchRow";
import Project from "Common/Models/DatabaseModels/Project";
import {
  getCategorySwitchTestId,
  getProductSwitchTestId,
  getProjectPresetTestId,
  HIDE_UNUSED_PRODUCTS_TEST_ID,
  MONITORS_WITH_GROUPS_TEST_ID,
  PRODUCTS_SETTINGS_TEST_ID,
  PROJECT_PRESET_DESCRIPTIONS,
  PROJECT_PRESET_LABELS,
  ProductsSettingsCopy,
  SHOW_EVERY_PRODUCT_TEST_ID,
} from "./ProjectProductsCopy";
import useDashboardNavigationItems, {
  DashboardNavigationItems,
} from "../../Utils/NavigationItems";
import { getItemProduct } from "../../Utils/ProjectProducts/ProductsMenu";
import ProjectProducts, {
  ProjectProductsState,
} from "../../Utils/ProjectProducts/ProjectProductsStore";
import { useLoadedProjectProducts } from "../../Utils/ProjectProducts/UseProjectProducts";
import { ProductEventName } from "Common/Types/Analytics/ProductEvent";
import IconProp from "Common/Types/Icon/IconProp";
import {
  PRODUCT_CATEGORIES,
  ProductCategory,
} from "Common/Types/Product/ProductCatalog";
import ProductKey from "Common/Types/Product/ProductKey";
import { ProductUsage } from "Common/Types/Product/ProductUsage";
import {
  PROJECT_PRODUCTS_OF_PRESET,
  PROJECT_PRODUCTS_PRESETS,
  ProjectProductsPreset,
  getProjectProductsPresetOf,
  getUnusedShownProducts,
  isHideableProduct,
} from "Common/Types/Product/ProjectProducts";
import { ProjectProductsAnswer } from "Common/Types/Product/ProjectProductsAnswer";
import { getOffProducts } from "Common/Types/Product/ServerProducts";
import { ServerProductOffCopy } from "../ServerProducts/ServerProductsCopy";
import Button, { ButtonStyleType } from "Common/UI/Components/Button/Button";
import Card from "Common/UI/Components/Card/Card";
import ErrorMessage from "Common/UI/Components/ErrorMessage/ErrorMessage";
import Icon from "Common/UI/Components/Icon/Icon";
import { MoreMenuItem } from "Common/UI/Components/Navbar/NavBar";
import {
  groupItemsByCategory,
  MenuCategory,
} from "Common/UI/Components/Navbar/NavBarMenuCatalog";
import Toggle from "Common/UI/Components/Toggle/Toggle";
import API from "Common/UI/Utils/API/API";
import ProductEvents from "Common/UI/Utils/ProductEvents";
import ProjectUtil from "Common/UI/Utils/Project";
import Toast, { ToastAction } from "Common/UI/Utils/Toast";
import {
  translatableTerm,
  Translator,
} from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, { FunctionComponent, ReactElement, useState } from "react";

/*
 * PROJECT SETTINGS > PRODUCTS (issue #6814): the catalog by category, each
 * product with the switch that shows it in this project.
 *
 * Every product is shown until someone hides it here: nothing else hides
 * one, not the project's goals and not a product that is not set up yet.
 * Hidden is not off: a hidden product moves under More products at the
 * foot of the menu, Search still finds it, its pages keep working and its
 * data keeps arriving. Each product says what it is to this project - in
 * use, not set up yet, or the plan it needs - so the choice is made knowing
 * what is in it. Users, Teams and Project Settings are always shown.
 *
 * A product switched off on the whole server (#6815) is listed as off,
 * with why and who can switch it on, instead of with a switch: the project
 * cannot show it.
 *
 * Everyone in the project can read the page; someone who may edit the
 * project changes it (the server checks it too). Each switch saves the
 * moment it is flipped; Show Every Product undoes every choice at once.
 *
 * Under Monitors, the Monitor Groups switch (#7324), which adds Monitor
 * Groups to the Monitors menu: it was the one switch of Settings > Advanced
 * > Feature Flags, the other place that changed what the menus show. See
 * MonitorGroupsSwitchRow. It needs the selected project, which the page
 * hands in; with Monitors off on the server it is not drawn.
 */

export interface ComponentProps {
  // The dashboard's selected project, for the Monitor Groups switch.
  currentProject?: Project | null | undefined;
}

export enum ProductsStatusFilter {
  All = "all",
  Shown = "shown",
  Hidden = "hidden",
  InUse = "in_use",
}

const STATUS_FILTER_OPTIONS: ReadonlyArray<{
  value: ProductsStatusFilter;
  label: string;
}> = [
  { value: ProductsStatusFilter.All, label: ProductsSettingsCopy.filterAll },
  {
    value: ProductsStatusFilter.Shown,
    label: ProductsSettingsCopy.filterShown,
  },
  {
    value: ProductsStatusFilter.Hidden,
    label: ProductsSettingsCopy.filterHidden,
  },
  {
    value: ProductsStatusFilter.InUse,
    label: ProductsSettingsCopy.filterInUse,
  },
];

const getCategorySlug: (items: ReadonlyArray<MoreMenuItem>) => string = (
  items: ReadonlyArray<MoreMenuItem>,
): string => {
  for (const item of items) {
    const product: ProductKey | null = getItemProduct(item);

    if (!product) {
      continue;
    }

    const catalogCategory: ProductCategory | undefined =
      PRODUCT_CATEGORIES.find((category: ProductCategory): boolean => {
        return category.products.includes(product);
      });

    if (catalogCategory) {
      return catalogCategory.title
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")
        .replace(/^-|-$/g, "");
    }
  }

  return "category";
};

const ProductsSettings: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const navigation: DashboardNavigationItems = useDashboardNavigationItems();
  const products: ProjectProductsState = useLoadedProjectProducts();
  const answer: ProjectProductsAnswer = products.answer;

  // A switch shows where it was flipped to while its change is saved.
  const [pendingShown, setPendingShown] = useState<
    Partial<Record<ProductKey, boolean>>
  >({});
  const [saveStates, setSaveStates] = useState<
    Partial<Record<ProductKey, ProductSwitchSaveState>>
  >({});
  const [errors, setErrors] = useState<Partial<Record<ProductKey, string>>>({});
  const [categorySaveStates, setCategorySaveStates] = useState<
    Record<string, ProductSwitchSaveState>
  >({});
  const [categoryErrors, setCategoryErrors] = useState<Record<string, string>>(
    {},
  );
  const [savingPreset, setSavingPreset] =
    useState<ProjectProductsPreset | null>(null);
  const [isHidingUnused, setIsHidingUnused] = useState<boolean>(false);
  const [isShowingAll, setIsShowingAll] = useState<boolean>(false);
  const [showAllError, setShowAllError] = useState<string>("");
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [statusFilter, setStatusFilter] = useState<ProductsStatusFilter>(
    ProductsStatusFilter.All,
  );

  const projectId: string = ProjectUtil.getCurrentProjectId()?.toString() || "";
  const canChoose: boolean = answer.canChooseProducts;
  const lockedReason: string | undefined = canChoose
    ? undefined
    : ProductsSettingsCopy.lockedReason;

  const offProducts: Array<ProductKey> = getOffProducts(
    answer.offOnServer || {},
  );
  const activePreset: ProjectProductsPreset | null = getProjectProductsPresetOf(
    {
      hidden: answer.hidden,
      offOnServer: offProducts,
    },
  );
  const unusedShownProducts: Array<ProductKey> = getUnusedShownProducts({
    usage: answer.usage,
    hidden: answer.hidden,
    offOnServer: answer.offOnServer,
  });
  const isBatchSaving: boolean =
    isShowingAll || isHidingUnused || savingPreset !== null;

  const isShown: (product: ProductKey) => boolean = (
    product: ProductKey,
  ): boolean => {
    const pending: boolean | undefined = pendingShown[product];
    return pending !== undefined ? pending : !answer.hidden.includes(product);
  };

  const change: (product: ProductKey, shown: boolean) => Promise<void> = async (
    product: ProductKey,
    shown: boolean,
  ): Promise<void> => {
    setPendingShown(
      (
        current: Partial<Record<ProductKey, boolean>>,
      ): Partial<Record<ProductKey, boolean>> => {
        return { ...current, [product]: shown };
      },
    );
    setSaveStates(
      (
        current: Partial<Record<ProductKey, ProductSwitchSaveState>>,
      ): Partial<Record<ProductKey, ProductSwitchSaveState>> => {
        return { ...current, [product]: ProductSwitchSaveState.Saving };
      },
    );
    setErrors(
      (
        current: Partial<Record<ProductKey, string>>,
      ): Partial<Record<ProductKey, string>> => {
        const next: Partial<Record<ProductKey, string>> = { ...current };
        delete next[product];
        return next;
      },
    );

    let saved: boolean = false;

    try {
      await ProjectProducts.setProductShown(projectId, {
        product: product,
        isShown: shown,
      });
      saved = true;

      if (shown) {
        ProductEvents.send(ProductEventName.ProductShown, {
          product: product,
          source: "settings",
        });
      } else {
        ProductEvents.send(ProductEventName.ProductHidden, {
          product: product,
          source: "settings",
          has_data: answer.usage[product] === ProductUsage.InUse,
        });
      }
    } catch (err) {
      setErrors(
        (
          current: Partial<Record<ProductKey, string>>,
        ): Partial<Record<ProductKey, string>> => {
          return { ...current, [product]: API.getFriendlyMessage(err) };
        },
      );
    }

    setSaveStates(
      (
        current: Partial<Record<ProductKey, ProductSwitchSaveState>>,
      ): Partial<Record<ProductKey, ProductSwitchSaveState>> => {
        return {
          ...current,
          [product]: saved
            ? ProductSwitchSaveState.Saved
            : ProductSwitchSaveState.Idle,
        };
      },
    );
    setPendingShown(
      (
        current: Partial<Record<ProductKey, boolean>>,
      ): Partial<Record<ProductKey, boolean>> => {
        const next: Partial<Record<ProductKey, boolean>> = { ...current };
        delete next[product];
        return next;
      },
    );
  };

  const createUndoAction: (previousHidden: Array<ProductKey>) => ToastAction = (
    previousHidden: Array<ProductKey>,
  ): ToastAction => {
    return {
      title:
        translator.translateText(ProductsSettingsCopy.undoAction) || "Undo",
      onClick: () => {
        setShowAllError("");
        ProjectProducts.setHiddenProducts(projectId, previousHidden)
          .then(() => {
            Toast.success(
              translator.translateText(
                ProductsSettingsCopy.undoRestoredToast,
              ) || ProductsSettingsCopy.undoRestoredToast,
            );
          })
          .catch((err: unknown) => {
            setShowAllError(API.getFriendlyMessage(err));
          });
      },
    };
  };

  const showEveryProduct: () => Promise<void> = async (): Promise<void> => {
    const previousHidden: Array<ProductKey> = [...answer.hidden];
    const hiddenCount: number = previousHidden.length;

    setIsShowingAll(true);
    setShowAllError("");

    try {
      await ProjectProducts.showEveryProduct(projectId);
      ProductEvents.send(ProductEventName.AllProductsShown, {
        hidden_count: hiddenCount,
      });
      if (hiddenCount > 0) {
        Toast.success(
          translator.translateText(
            ProductsSettingsCopy.allProductsShownToast,
          ) || ProductsSettingsCopy.allProductsShownToast,
          {
            action: createUndoAction(previousHidden),
          },
        );
      }
    } catch (err) {
      setShowAllError(API.getFriendlyMessage(err));
    }

    setIsShowingAll(false);
  };

  const applyPreset: (preset: ProjectProductsPreset) => Promise<void> = async (
    preset: ProjectProductsPreset,
  ): Promise<void> => {
    const previousHidden: Array<ProductKey> = [...answer.hidden];
    const hiddenCount: number = previousHidden.length;

    setSavingPreset(preset);
    setShowAllError("");

    try {
      if (preset === ProjectProductsPreset.Everything) {
        await ProjectProducts.showEveryProduct(projectId);
        if (hiddenCount > 0) {
          ProductEvents.send(ProductEventName.AllProductsShown, {
            hidden_count: hiddenCount,
          });
        }
      } else {
        await ProjectProducts.applyPreset(projectId, preset);
      }

      Toast.success(
        translator.translateTemplate(ProductsSettingsCopy.presetAppliedToast, {
          preset: translatableTerm(PROJECT_PRESET_LABELS[preset]),
        }),
        {
          action: createUndoAction(previousHidden),
        },
      );
    } catch (err) {
      setShowAllError(API.getFriendlyMessage(err));
    }

    setSavingPreset(null);
  };

  const hideUnusedProducts: () => Promise<void> = async (): Promise<void> => {
    if (unusedShownProducts.length === 0) {
      return;
    }

    const previousHidden: Array<ProductKey> = [...answer.hidden];
    const toHide: Array<ProductKey> = [...unusedShownProducts];

    setIsHidingUnused(true);
    setShowAllError("");

    try {
      await ProjectProducts.setProductsShown(projectId, {
        products: toHide,
        isShown: false,
      });
      Toast.success(
        translator.translatePlural(
          ProductsSettingsCopy.unusedHiddenToast,
          toHide.length,
        ),
        {
          action: createUndoAction(previousHidden),
        },
      );
    } catch (err) {
      setShowAllError(API.getFriendlyMessage(err));
    }

    setIsHidingUnused(false);
  };

  const changeCategory: (
    categorySlug: string,
    categoryProducts: Array<ProductKey>,
    shown: boolean,
  ) => Promise<void> = async (
    categorySlug: string,
    categoryProducts: Array<ProductKey>,
    shown: boolean,
  ): Promise<void> => {
    if (categoryProducts.length === 0) {
      return;
    }

    setPendingShown(
      (
        current: Partial<Record<ProductKey, boolean>>,
      ): Partial<Record<ProductKey, boolean>> => {
        const next: Partial<Record<ProductKey, boolean>> = { ...current };

        for (const product of categoryProducts) {
          next[product] = shown;
        }

        return next;
      },
    );
    setCategorySaveStates(
      (
        current: Record<string, ProductSwitchSaveState>,
      ): Record<string, ProductSwitchSaveState> => {
        return { ...current, [categorySlug]: ProductSwitchSaveState.Saving };
      },
    );
    setCategoryErrors(
      (current: Record<string, string>): Record<string, string> => {
        const next: Record<string, string> = { ...current };
        delete next[categorySlug];
        return next;
      },
    );

    let saved: boolean = false;

    try {
      await ProjectProducts.setProductsShown(projectId, {
        products: categoryProducts,
        isShown: shown,
      });
      saved = true;
    } catch (err) {
      setCategoryErrors(
        (current: Record<string, string>): Record<string, string> => {
          return { ...current, [categorySlug]: API.getFriendlyMessage(err) };
        },
      );
    }

    setCategorySaveStates(
      (
        current: Record<string, ProductSwitchSaveState>,
      ): Record<string, ProductSwitchSaveState> => {
        return {
          ...current,
          [categorySlug]: saved
            ? ProductSwitchSaveState.Saved
            : ProductSwitchSaveState.Idle,
        };
      },
    );
    setPendingShown(
      (
        current: Partial<Record<ProductKey, boolean>>,
      ): Partial<Record<ProductKey, boolean>> => {
        const next: Partial<Record<ProductKey, boolean>> = { ...current };

        for (const product of categoryProducts) {
          delete next[product];
        }

        return next;
      },
    );
  };

  const renderPreset: (preset: ProjectProductsPreset) => ReactElement = (
    preset: ProjectProductsPreset,
  ): ReactElement => {
    const isCurrent: boolean = activePreset === preset;
    const availableCount: number = PROJECT_PRODUCTS_OF_PRESET[preset].filter(
      (product: ProductKey): boolean => {
        return !answer.offOnServer[product];
      },
    ).length;

    return (
      <div
        key={preset}
        data-testid={getProjectPresetTestId(preset)}
        data-current={isCurrent ? "true" : "false"}
        className={`flex flex-col justify-between gap-3 rounded-lg border p-4 ${
          isCurrent
            ? "border-indigo-500 bg-indigo-50 ring-1 ring-indigo-500"
            : "border-gray-200 bg-white"
        }`}
      >
        <div className="min-w-0">
          <div className="flex items-start justify-between gap-2">
            <h4 className="text-sm font-semibold text-gray-900">
              {translator.translateText(PROJECT_PRESET_LABELS[preset])}
            </h4>
            <span className="flex-none text-xs text-gray-500">
              {translator.translatePlural(
                ProductsSettingsCopy.presetProductCount,
                availableCount,
              )}
            </span>
          </div>
          <p className="mt-1 text-sm text-gray-600">
            {translator.translateText(PROJECT_PRESET_DESCRIPTIONS[preset])}
          </p>
        </div>
        <div>
          {isCurrent ? (
            <span
              className="inline-flex items-center gap-1 text-sm font-medium text-indigo-700"
              data-testid={`${getProjectPresetTestId(preset)}-current`}
            >
              <Icon icon={IconProp.Check} className="h-4 w-4" />
              {translator.translateText(ProductsSettingsCopy.presetCurrent)}
            </span>
          ) : canChoose ? (
            <Button
              title={ProductsSettingsCopy.applyPreset}
              buttonStyle={ButtonStyleType.OUTLINE}
              isLoading={savingPreset === preset}
              disabled={isBatchSaving}
              dataTestId={`${getProjectPresetTestId(preset)}-apply`}
              onClick={() => {
                applyPreset(preset).catch(() => {
                  // Said under the presets.
                });
              }}
            />
          ) : (
            <></>
          )}
        </div>
      </div>
    );
  };

  const categories: Array<MenuCategory> = groupItemsByCategory(
    navigation.moreMenuItems,
  );
  const normalizedQuery: string = searchQuery.trim().toLowerCase();
  const hasActiveFilter: boolean =
    normalizedQuery.length > 0 || statusFilter !== ProductsStatusFilter.All;

  const matchesItemFilters: (
    item: MoreMenuItem,
    categoryTitle: string,
  ) => boolean = (item: MoreMenuItem, categoryTitle: string): boolean => {
    const product: ProductKey | null = getItemProduct(item);
    if (!product) {
      return false;
    }

    if (statusFilter === ProductsStatusFilter.Shown) {
      if (answer.offOnServer[product] || !isShown(product)) {
        return false;
      }
    } else if (statusFilter === ProductsStatusFilter.Hidden) {
      if (answer.offOnServer[product] || isShown(product)) {
        return false;
      }
    } else if (statusFilter === ProductsStatusFilter.InUse) {
      if (answer.usage[product] !== ProductUsage.InUse) {
        return false;
      }
    }

    if (!normalizedQuery) {
      return true;
    }

    const haystacks: Array<string> = [
      item.title,
      item.description,
      categoryTitle,
      ...(item.keywords || []),
    ];

    return haystacks.some((text: string): boolean => {
      return text.toLowerCase().includes(normalizedQuery);
    });
  };

  const filteredCategories: Array<{
    category: MenuCategory;
    visibleItems: Array<MoreMenuItem>;
  }> = categories
    .map((category: MenuCategory) => {
      const visibleItems: Array<MoreMenuItem> = hasActiveFilter
        ? category.items.filter((item: MoreMenuItem): boolean => {
            return matchesItemFilters(item, category.title);
          })
        : category.items;
      return { category, visibleItems };
    })
    .filter(
      (entry: {
        category: MenuCategory;
        visibleItems: Array<MoreMenuItem>;
      }): boolean => {
        return !hasActiveFilter || entry.visibleItems.length > 0;
      },
    );

  const renderProduct: (item: MoreMenuItem) => ReactElement = (
    item: MoreMenuItem,
  ): ReactElement => {
    const product: ProductKey | null = getItemProduct(item);
    const key: string = product || item.route.toString();

    if (!product) {
      return <React.Fragment key={key} />;
    }

    const row: ReactElement = (
      <ProductSwitchRow
        key={key}
        title={item.title}
        description={item.description}
        icon={item.icon}
        iconColor={item.iconColor}
        isShown={isShown(product)}
        isAlwaysShown={!isHideableProduct(product)}
        lockedReason={lockedReason}
        saveState={saveStates[product] || ProductSwitchSaveState.Idle}
        error={errors[product]}
        isInUse={answer.usage[product] === ProductUsage.InUse}
        isNotSetUp={answer.usage[product] === ProductUsage.NotSetUp}
        neededPlan={answer.neededPlans[product]}
        offOnServerReason={answer.offOnServer[product]}
        dataTestId={getProductSwitchTestId(product)}
        onChange={(shown: boolean) => {
          change(product, shown).catch(() => {
            // Said on the row.
          });
        }}
      />
    );

    /*
     * Monitor Groups sits under Monitors, lined up with its name: one row
     * with it, no line between them.
     */
    if (
      product === ProductKey.Monitors &&
      props.currentProject &&
      !answer.offOnServer[product]
    ) {
      return (
        <div key={key} data-testid={MONITORS_WITH_GROUPS_TEST_ID}>
          {row}
          <div className="-mt-2 pl-8 sm:pl-14">
            <MonitorGroupsSwitchRow
              project={props.currentProject}
              iconColor={item.iconColor}
            />
          </div>
        </div>
      );
    }

    return row;
  };

  const hasTopActions: boolean =
    canChoose && (unusedShownProducts.length > 0 || answer.hidden.length > 0);

  return (
    <div data-testid={PRODUCTS_SETTINGS_TEST_ID}>
      <Card
        title="Products"
        description={ProductsSettingsCopy.cardDescription}
        rightElement={
          hasTopActions ? (
            <div className="flex flex-wrap items-center gap-2">
              {unusedShownProducts.length > 0 ? (
                <Button
                  title={ProductsSettingsCopy.hideUnusedProducts}
                  buttonStyle={ButtonStyleType.OUTLINE}
                  isLoading={isHidingUnused}
                  disabled={isBatchSaving}
                  dataTestId={HIDE_UNUSED_PRODUCTS_TEST_ID}
                  onClick={() => {
                    hideUnusedProducts().catch(() => {
                      // Said under the card.
                    });
                  }}
                />
              ) : (
                <></>
              )}
              {answer.hidden.length > 0 ? (
                <Button
                  title={ProductsSettingsCopy.showEveryProduct}
                  buttonStyle={ButtonStyleType.NORMAL}
                  isLoading={isShowingAll}
                  disabled={isBatchSaving}
                  dataTestId={SHOW_EVERY_PRODUCT_TEST_ID}
                  onClick={() => {
                    showEveryProduct().catch(() => {
                      // Said under the card.
                    });
                  }}
                />
              ) : (
                <></>
              )}
            </div>
          ) : undefined
        }
      >
        <div className="space-y-4 text-sm text-gray-600">
          <p>
            {translator.translateText(ProductsSettingsCopy.hiddenExplanation)}
          </p>
          {!canChoose ? (
            <p data-testid="products-settings-locked">
              {translator.translateText(ProductsSettingsCopy.lockedReason)}
            </p>
          ) : (
            <></>
          )}
          <div className="space-y-2 border-t border-gray-100 pt-4">
            <div>
              <h3 className="text-sm font-semibold text-gray-900">
                {translator.translateText(ProductsSettingsCopy.presetsHeading)}
              </h3>
              <p className="mt-0.5 text-sm text-gray-600">
                {translator.translateText(
                  ProductsSettingsCopy.presetsDescription,
                )}
              </p>
            </div>
            <div
              className="grid grid-cols-1 gap-3 pt-1 sm:grid-cols-2 lg:grid-cols-3"
              data-testid="products-settings-presets"
            >
              {PROJECT_PRODUCTS_PRESETS.map(renderPreset)}
            </div>
          </div>
          <div className="flex flex-col gap-3 border-t border-gray-100 pt-4 sm:flex-row sm:items-center sm:justify-between">
            <div className="group relative min-w-0 flex-1 sm:max-w-xs">
              <span
                aria-hidden="true"
                className="pointer-events-none absolute inset-y-0 start-0 flex items-center ps-3 text-gray-400 transition-colors duration-150 group-focus-within:text-indigo-500"
              >
                <Icon icon={IconProp.Search} className="h-4 w-4" />
              </span>
              <input
                data-unsaved-changes-ignore
                data-testid="products-settings-search"
                type="text"
                value={searchQuery}
                onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
                  setSearchQuery(event.target.value);
                }}
                onKeyDown={(event: React.KeyboardEvent<HTMLInputElement>) => {
                  if (event.key === "Escape" && searchQuery) {
                    event.preventDefault();
                    setSearchQuery("");
                  }
                }}
                placeholder={translator.translateText(
                  ProductsSettingsCopy.searchPlaceholder,
                )}
                aria-label={translator.translateText(
                  ProductsSettingsCopy.searchLabel,
                )}
                autoComplete="off"
                className={`w-full rounded-lg border border-gray-200 bg-white py-1.5 ps-9 text-sm text-gray-900 placeholder-gray-500 transition-colors focus:border-indigo-400 focus:outline-none focus:ring-1 focus:ring-indigo-500 ${
                  searchQuery ? "pe-8" : "pe-3"
                }`}
              />
              {searchQuery ? (
                <button
                  type="button"
                  data-testid="products-settings-search-clear"
                  aria-label={translator.translateText("Clear search")}
                  onClick={() => {
                    setSearchQuery("");
                  }}
                  className="absolute inset-y-0 end-1.5 my-auto flex h-6 w-6 items-center justify-center rounded-md text-gray-400 transition-colors hover:bg-gray-100 hover:text-gray-600 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                >
                  <Icon icon={IconProp.Close} className="h-3.5 w-3.5" />
                </button>
              ) : (
                <></>
              )}
            </div>
            <div
              role="group"
              aria-label={translator.translateText(
                ProductsSettingsCopy.filterByStatusLabel,
              )}
              data-testid="products-settings-status-filters"
              className="flex flex-wrap items-center gap-1.5"
            >
              {STATUS_FILTER_OPTIONS.map(
                (option: {
                  value: ProductsStatusFilter;
                  label: string;
                }): ReactElement => {
                  const isSelected: boolean = statusFilter === option.value;
                  return (
                    <button
                      key={option.value}
                      type="button"
                      aria-pressed={isSelected}
                      data-testid={`products-settings-filter-${option.value}`}
                      onClick={() => {
                        setStatusFilter(option.value);
                      }}
                      className={`inline-flex items-center rounded-full border px-3 py-1 text-xs font-medium transition-colors focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                        isSelected
                          ? "border-indigo-300 bg-indigo-50 text-indigo-700"
                          : "border-gray-200 bg-white text-gray-600 hover:bg-gray-50 hover:text-gray-900"
                      }`}
                    >
                      {translator.translateText(option.label)}
                    </button>
                  );
                },
              )}
            </div>
          </div>
          {showAllError ? <ErrorMessage message={showAllError} /> : <></>}
        </div>
      </Card>

      {hasActiveFilter && filteredCategories.length === 0 ? (
        <Card>
          <div
            data-testid="products-settings-filter-empty"
            className="flex flex-col items-center justify-center py-8 text-center"
          >
            <p className="text-sm font-medium text-gray-900">
              {translator.translateText(
                ProductsSettingsCopy.noMatchingProducts,
              )}
            </p>
            <p className="mt-1 text-sm text-gray-600">
              {translator.translateText(
                ProductsSettingsCopy.noMatchingProductsDescription,
              )}
            </p>
            <div className="mt-4">
              <Button
                title={ProductsSettingsCopy.clearFilters}
                buttonStyle={ButtonStyleType.OUTLINE}
                dataTestId="products-settings-clear-filters"
                onClick={() => {
                  setSearchQuery("");
                  setStatusFilter(ProductsStatusFilter.All);
                }}
              />
            </div>
          </div>
        </Card>
      ) : (
        filteredCategories.map(
          (entry: {
            category: MenuCategory;
            visibleItems: Array<MoreMenuItem>;
          }): ReactElement => {
            const { category, visibleItems } = entry;
            const hideable: Array<MoreMenuItem> = category.items.filter(
              (item: MoreMenuItem): boolean => {
                const product: ProductKey | null = getItemProduct(item);
                return Boolean(
                  product &&
                    isHideableProduct(product) &&
                    !answer.offOnServer[product],
                );
              },
            );
            const hideableProducts: Array<ProductKey> = hideable
              .map((item: MoreMenuItem): ProductKey | null => {
                return getItemProduct(item);
              })
              .filter((product: ProductKey | null): product is ProductKey => {
                return Boolean(product);
              });
            const isEveryProductOff: boolean =
              category.items.length > 0 &&
              category.items.every((item: MoreMenuItem): boolean => {
                const product: ProductKey | null = getItemProduct(item);
                return Boolean(product && answer.offOnServer[product]);
              });
            const shownCount: number = hideable.filter(
              (item: MoreMenuItem): boolean => {
                const product: ProductKey | null = getItemProduct(item);
                return Boolean(product && isShown(product));
              },
            ).length;
            const categorySlug: string = getCategorySlug(category.items);
            const categorySaveState: ProductSwitchSaveState =
              categorySaveStates[categorySlug] || ProductSwitchSaveState.Idle;
            const categoryError: string | undefined =
              categoryErrors[categorySlug];

            return (
              <Card
                key={category.title}
                title={category.title}
                description={
                  isEveryProductOff
                    ? translator.translateText(
                        ServerProductOffCopy.rowSwitchedOff,
                      )
                    : hideable.length > 0
                      ? translator.translatePlural(
                          ProductsSettingsCopy.shownCount,
                          hideable.length,
                          { shown: translator.formatNumber(shownCount) },
                        )
                      : translator.translateText(
                          ProductsSettingsCopy.alwaysShown,
                        )
                }
                rightElement={
                  hideableProducts.length > 0 && !isEveryProductOff ? (
                    <div className="flex items-center gap-3">
                      {categorySaveState === ProductSwitchSaveState.Saving ? (
                        <span
                          role="status"
                          className="text-sm text-gray-500"
                          data-testid={`${getCategorySwitchTestId(categorySlug)}-status`}
                        >
                          {translator.translateText("Saving…")}
                        </span>
                      ) : categorySaveState === ProductSwitchSaveState.Saved ? (
                        <span
                          role="status"
                          className="inline-flex items-center gap-1 text-sm text-emerald-700"
                          data-testid={`${getCategorySwitchTestId(categorySlug)}-status`}
                        >
                          <Icon icon={IconProp.Check} className="h-4 w-4" />
                          {translator.translateText("Saved")}
                        </span>
                      ) : (
                        <></>
                      )}
                      <Toggle
                        ariaLabel={translator.translateTemplate(
                          ProductsSettingsCopy.categoryToggleLabel,
                          { category: category.title },
                        )}
                        isAriaLabelTranslated={true}
                        value={shownCount > 0}
                        disabled={
                          !canChoose ||
                          isBatchSaving ||
                          categorySaveState === ProductSwitchSaveState.Saving
                        }
                        tooltip={lockedReason}
                        dataTestId={getCategorySwitchTestId(categorySlug)}
                        onChange={(shown: boolean) => {
                          changeCategory(
                            categorySlug,
                            hideableProducts,
                            shown,
                          ).catch(() => {
                            // Said on the card.
                          });
                        }}
                      />
                    </div>
                  ) : undefined
                }
              >
                {categoryError ? (
                  <div className="mb-3">
                    <ErrorMessage message={categoryError} />
                  </div>
                ) : (
                  <></>
                )}
                <div className="divide-y divide-gray-100">
                  {visibleItems.map(renderProduct)}
                </div>
              </Card>
            );
          },
        )
      )}
    </div>
  );
};

export default ProductsSettings;
