import AppLink from "../AppLink/AppLink";
import { HIDDEN_PRODUCTS_TITLE } from "../NavBar/NavBar";
import HiddenProductsMenuNote from "../NavBar/HiddenProductsMenuNote";
import { PRODUCT_ABOUT_BUTTON_CLASS_NAME } from "../ProductOnboarding/ProductAboutButton";
import { HOW_IT_WORKS_TITLE } from "./HowOneUptimeWorks";
import {
  HowOneUptimeWorksOpenedFrom,
  openHowOneUptimeWorks,
} from "./HowOneUptimeWorksDialog";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { useDashboardNavigationItems } from "../../Utils/NavigationItems";
import Route from "Common/Types/API/Route";
import {
  getItemPlacement,
  getListedItems,
  withProductMarks,
} from "../../Utils/ProjectProducts/ProductsMenu";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import IconProp from "Common/Types/Icon/IconProp";
import { ProductPlacement } from "Common/Types/Product/ProjectProducts";
import { ProjectProductsAnswer } from "Common/Types/Product/ProjectProductsAnswer";
import Card from "Common/UI/Components/Card/Card";
import Icon from "Common/UI/Components/Icon/Icon";
import { MoreMenuItem } from "Common/UI/Components/Navbar/NavBar";
import {
  categoryHasHubs,
  getHubDescription,
  getHubTitle,
  groupItemsByCategory,
  groupItemsByHub,
  MenuCategory,
  MenuHub,
} from "Common/UI/Components/Navbar/NavBarMenuCatalog";
import {
  ICON_COLOR_CLASSES,
  IconColorClasses,
} from "Common/UI/Components/Navbar/NavBarMenuModal";
import UiAnalytics from "Common/UI/Utils/Analytics";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";

/*
 * Everything OneUptime can do, one category at a time.
 *
 * The products menu holds every product, but behind a button most people
 * never open, so a team that set up monitors and incidents never finds out
 * that logs, traces, Kubernetes or workflows are one click away. This lays
 * the same catalog out on Home - the products menu's own list
 * (useDashboardNavigationItems), so a product added there shows up here,
 * with the same title, words and colour.
 *
 * One category is shown at a time, starting with Essentials, so the card
 * never puts forty products in front of anyone at once. Project settings
 * (Users, Teams, Settings) are left out: they are not products to explore.
 *
 * The products the project hides (Project Settings > Products, #6814) are
 * not left out of "everything": they move to the last tab, More products,
 * as they move under More products at the foot of the products menu, with
 * the menu's note that they still work (#7468). A category whose products
 * are all hidden has no tab of its own. A product the project's plan cannot
 * use says which plan can, before it is opened. A product switched off on
 * the server is nowhere.
 */

export interface ComponentProps {
  projectId: string;
}

// The button beside the card's title that opens How OneUptime works.
export const HOME_HOW_ONEUPTIME_WORKS_TEST_ID: string =
  "home-how-oneuptime-works";

// The note on the More products tab: they are hidden, and still work.
export const HOME_EXPLORE_HIDDEN_NOTE_TEST_ID: string = "home-explore-hidden";

// The products menu's categories, without the settings one.
export const getExploreCategories: (data: {
  items: ReadonlyArray<MoreMenuItem>;
  settingsCategory: string;
}) => Array<MenuCategory> = (data: {
  items: ReadonlyArray<MoreMenuItem>;
  settingsCategory: string;
}): Array<MenuCategory> => {
  return groupItemsByCategory(data.items).filter(
    (category: MenuCategory): boolean => {
      return category.title !== data.settingsCategory;
    },
  );
};

/*
 * The products the project hides, in the catalog's order, each with its
 * marks: what the More products tab lists (#7468). Never one switched off
 * on the server.
 */
export const getExploreHiddenItems: (data: {
  items: ReadonlyArray<MoreMenuItem>;
  answer: ProjectProductsAnswer;
}) => Array<MoreMenuItem> = (data: {
  items: ReadonlyArray<MoreMenuItem>;
  answer: ProjectProductsAnswer;
}): Array<MoreMenuItem> => {
  return data.items
    .filter((item: MoreMenuItem): boolean => {
      return (
        getItemPlacement({ item: item, answer: data.answer }) ===
        ProductPlacement.Hidden
      );
    })
    .map((item: MoreMenuItem): MoreMenuItem => {
      return withProductMarks(item, data.answer);
    });
};

/*
 * A tab's id: its place, so tabs named in a script with no Latin letters
 * (Persian, Japanese) never share one.
 */
const getTabId: (index: number) => string = (index: number): string => {
  return `home-explore-tab-${index}`;
};

const ExploreProducts: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const translator: Translator = useTranslator();
  const { t } = useTranslation();
  const { moreMenuItems } = useDashboardNavigationItems();
  const products: ProjectProductsState = useProjectProducts(props.projectId);

  const listedCategories: Array<MenuCategory> = getExploreCategories({
    items: getListedItems({
      items: moreMenuItems,
      answer: products.answer,
    }).map((item: MoreMenuItem): MoreMenuItem => {
      return withProductMarks(item, products.answer);
    }),
    settingsCategory: t("navbar.categories.settings"),
  });

  const hiddenItems: Array<MoreMenuItem> = getExploreHiddenItems({
    items: moreMenuItems,
    answer: products.answer,
  });

  // The hidden products last, under the products menu's name for them.
  const hiddenTitle: string =
    translator.translateText(HIDDEN_PRODUCTS_TITLE) || HIDDEN_PRODUCTS_TITLE;

  const categories: Array<MenuCategory> =
    hiddenItems.length > 0
      ? [...listedCategories, { title: hiddenTitle, items: hiddenItems }]
      : listedCategories;

  const [selectedIndex, setSelectedIndex] = useState<number>(0);
  const tabRefs: React.MutableRefObject<Array<HTMLButtonElement | null>> =
    useRef<Array<HTMLButtonElement | null>>([]);

  if (categories.length === 0) {
    return <></>;
  }

  // The language changed and the list with it: stay in range.
  const activeIndex: number = Math.min(selectedIndex, categories.length - 1);
  const activeCategory: MenuCategory = categories[activeIndex]!;
  const isHiddenTab: boolean =
    hiddenItems.length > 0 && activeIndex === categories.length - 1;

  const hasSwitchedCategoryRef: React.MutableRefObject<boolean> =
    useRef<boolean>(false);

  const selectTab: (index: number) => void = (index: number): void => {
    const next: number = (index + categories.length) % categories.length;
    if (next !== activeIndex) {
      hasSwitchedCategoryRef.current = true;
    }
    setSelectedIndex(next);
    tabRefs.current[next]?.focus();
  };

  // Arrow keys walk the tabs, as a tab list's keyboard pattern has it.
  const onTabKeyDown: (
    event: React.KeyboardEvent<HTMLButtonElement>,
    index: number,
  ) => void = (
    event: React.KeyboardEvent<HTMLButtonElement>,
    index: number,
  ): void => {
    if (event.key === "ArrowRight") {
      event.preventDefault();
      selectTab(index + 1);
    } else if (event.key === "ArrowLeft") {
      event.preventDefault();
      selectTab(index - 1);
    } else if (event.key === "Home") {
      event.preventDefault();
      selectTab(0);
    } else if (event.key === "End") {
      event.preventDefault();
      selectTab(categories.length - 1);
    }
  };

  const panelId: string = "home-explore-panel";

  const renderProductCard: (item: MoreMenuItem) => ReactElement = (
    item: MoreMenuItem,
  ): ReactElement => {
    const colors: IconColorClasses =
      ICON_COLOR_CLASSES[item.iconColor || "indigo"] ||
      ICON_COLOR_CLASSES["indigo"]!;

    return (
      <AppLink
        key={item.route.toString()}
        to={item.route}
        onNavigateComplete={() => {
          UiAnalytics.capture("dashboard/home/explore-product", {
            projectId: props.projectId,
            product: item.title,
          });
        }}
        className="group flex items-start gap-3 rounded-lg border border-gray-200 bg-white p-3 transition-[border-color,box-shadow] duration-150 ease-out motion-reduce:transition-none hover:border-indigo-300 hover:shadow-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
      >
        <span
          data-testid="home-explore-product"
          className="flex min-w-0 flex-1 items-start gap-3"
        >
          <span
            className={`flex h-9 w-9 flex-none items-center justify-center rounded-lg ring-1 ring-inset ${colors.bg} ${colors.ring}`}
          >
            <Icon icon={item.icon} className={`h-5 w-5 ${colors.text}`} />
          </span>
          <span className="min-w-0 flex-1">
            <span className="flex items-center gap-1.5 text-sm font-medium text-gray-900">
              <span className="truncate">{item.title}</span>
              {item.neededPlan ? (
                <span
                  data-testid="home-explore-plan"
                  className="flex-shrink-0 rounded-full bg-yellow-50 px-1.5 text-xs font-medium leading-4 text-yellow-800 ring-1 ring-inset ring-yellow-200"
                >
                  {translator.translateTemplate("{{planName}} Plan", {
                    planName: item.neededPlan,
                  })}
                </span>
              ) : (
                <></>
              )}
            </span>
            {item.description ? (
              <span className="mt-0.5 line-clamp-3 block text-xs leading-5 text-gray-500">
                {item.description}
              </span>
            ) : (
              <></>
            )}
          </span>
          <Icon
            icon={IconProp.ChevronRight}
            className="mt-0.5 h-4 w-4 flex-none text-gray-400 transition-transform duration-150 ease-out motion-reduce:transition-none group-hover:translate-x-0.5 [&:dir(rtl)]:group-hover:-translate-x-0.5"
          />
        </span>
      </AppLink>
    );
  };

  return (
    <div data-testid="home-explore-products">
      <Card
        title="Explore OneUptime"
        description="Everything OneUptime can do, by category. Open a product to see what it shows and how to set it up."
        bodyClassName="mt-4"
        className="!mb-0"
        /*
         * How the core products fit together, from Home at any time: the
         * Welcome checklist shows it only until it is done or dismissed.
         */
        rightElement={
          <div className="flex flex-wrap items-center gap-2">
            <AppLink
              to={RouteUtil.populateRouteParams(
                RouteMap[PageMap.HOME_CONNECT] as Route,
              )}
              className={PRODUCT_ABOUT_BUTTON_CLASS_NAME}
              dataTestId="home-connect-data-sources"
            >
              <Icon icon={IconProp.Link} className="h-4 w-4 flex-shrink-0" />
              <span>{translator.translateText("Connect Data Sources")}</span>
            </AppLink>
            <button
              type="button"
              className={PRODUCT_ABOUT_BUTTON_CLASS_NAME}
              aria-haspopup="dialog"
              data-testid={HOME_HOW_ONEUPTIME_WORKS_TEST_ID}
              onClick={() => {
                openHowOneUptimeWorks(HowOneUptimeWorksOpenedFrom.Home);
              }}
            >
              <Icon icon={IconProp.Map} className="h-4 w-4 flex-shrink-0" />
              <span>{translator.translateText(HOW_IT_WORKS_TITLE)}</span>
            </button>
          </div>
        }
      >
        {/*
         * The strip scrolls sideways on a phone, and a scroller clips what
         * reaches past its edges: it reaches 4px past the card's padding on
         * every side and pads that back, so a tab's focus ring shows whole
         * and the tabs still start under the title's first letter.
         */}
        <div
          role="tablist"
          aria-label={translator.translateText("Product categories")}
          className="-m-1 flex gap-1 overflow-x-auto p-1"
        >
          {categories.map(
            (category: MenuCategory, index: number): ReactElement => {
              const isSelected: boolean = index === activeIndex;

              return (
                <button
                  key={category.title}
                  ref={(element: HTMLButtonElement | null) => {
                    tabRefs.current[index] = element;
                  }}
                  type="button"
                  role="tab"
                  id={getTabId(index)}
                  aria-selected={isSelected}
                  aria-controls={panelId}
                  tabIndex={isSelected ? 0 : -1}
                  data-testid="home-explore-tab"
                  onClick={() => {
                    if (index !== activeIndex) {
                      hasSwitchedCategoryRef.current = true;
                    }
                    setSelectedIndex(index);
                    UiAnalytics.capture("dashboard/home/explore-category", {
                      projectId: props.projectId,
                      category: category.title,
                    });
                  }}
                  onKeyDown={(
                    event: React.KeyboardEvent<HTMLButtonElement>,
                  ) => {
                    onTabKeyDown(event, index);
                  }}
                  className={`flex-none whitespace-nowrap rounded-full px-3 py-1.5 text-sm font-medium transition-colors duration-150 ease-out focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    isSelected
                      ? "bg-indigo-50 text-indigo-700 ring-1 ring-inset ring-indigo-200"
                      : "text-gray-600 hover:bg-gray-100"
                  }`}
                >
                  {category.title}
                  <span
                    className={`ml-1.5 tabular-nums ${
                      isSelected ? "text-indigo-500" : "text-gray-500"
                    }`}
                  >
                    {translator.formatNumber(category.items.length)}
                  </span>
                </button>
              );
            },
          )}
        </div>
        <div
          key={activeCategory.title}
          id={panelId}
          role="tabpanel"
          aria-labelledby={getTabId(activeIndex)}
          data-testid="home-explore-panel"
          data-category={activeCategory.title}
          className={`mt-5${
            hasSwitchedCategoryRef.current ? " ou-animate-panel-in" : ""
          }`}
        >
          {isHiddenTab ? (
            /*
             * Why these are here, as the products menu says it under More
             * products: hidden, and still working - with the way to show
             * them again, for whoever may choose the project's products.
             */
            <div
              data-testid={HOME_EXPLORE_HIDDEN_NOTE_TEST_ID}
              className="mb-4 text-sm text-gray-600"
            >
              <HiddenProductsMenuNote
                canChooseProducts={products.answer.canChooseProducts}
                onNavigate={() => {
                  // Nothing to close: the link leaves Home.
                }}
              />
            </div>
          ) : (
            <></>
          )}
          {!isHiddenTab && categoryHasHubs(activeCategory.items) ? (
            <div className="space-y-5">
              {groupItemsByHub(activeCategory.items).map(
                (hubGroup: MenuHub): ReactElement => {
                  const hubTitle: string = getHubTitle(
                    hubGroup.hub,
                    (text: string): string => {
                      return translator.translateText(text) || text;
                    },
                  );
                  const hubDescription: string | undefined = getHubDescription(
                    hubGroup.hub,
                    (text: string): string => {
                      return translator.translateText(text) || text;
                    },
                  );

                  return (
                    <div
                      key={hubGroup.hub.id}
                      data-testid="home-explore-hub"
                      data-hub-id={hubGroup.hub.id}
                    >
                      <div className="mb-2">
                        <p className="text-xs font-semibold uppercase tracking-wider text-gray-600">
                          {hubTitle}
                        </p>
                        {hubDescription ? (
                          <p className="text-xs text-gray-500">
                            {hubDescription}
                          </p>
                        ) : (
                          <></>
                        )}
                      </div>
                      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">
                        {hubGroup.items.map(renderProductCard)}
                      </div>
                    </div>
                  );
                },
              )}
            </div>
          ) : (
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-3">
              {activeCategory.items.map(renderProductCard)}
            </div>
          )}
        </div>
      </Card>
    </div>
  );
};

export default ExploreProducts;
