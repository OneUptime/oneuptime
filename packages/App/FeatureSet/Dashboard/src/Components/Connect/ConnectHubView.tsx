import AppLink from "../AppLink/AppLink";
import {
  CONNECT_CATEGORIES,
  CONNECT_HUB_COPY,
  ConnectCategoryDefinition,
  ConnectCategoryGroup,
  ConnectCategoryId,
  ConnectSourceItem,
  getFilteredConnectGroups,
  isConnectSourceInUse,
} from "./ConnectHubCatalog";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { ProjectProductsState } from "../../Utils/ProjectProducts/ProjectProductsStore";
import useProjectProducts from "../../Utils/ProjectProducts/UseProjectProducts";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import ProductKey from "Common/Types/Product/ProductKey";
import { getOffProducts } from "Common/Types/Product/ServerProducts";
import Button, {
  ButtonSize,
  ButtonStyleType,
} from "Common/UI/Components/Button/Button";
import Icon from "Common/UI/Components/Icon/Icon";
import Pill, { PillSize } from "Common/UI/Components/Pill/Pill";
import { PillTone } from "Common/UI/Components/Pill/PillTone";
import UiAnalytics from "Common/UI/Utils/Analytics";
import ProjectUtil from "Common/UI/Utils/Project";
import { Translator } from "Common/UI/Utils/TranslateTemplate";
import useTranslator from "Common/UI/Utils/UseTranslator";
import React, {
  FunctionComponent,
  ReactElement,
  useMemo,
  useState,
} from "react";

/*
 * Unified "Connect / Data Sources" Hub view (#11670).
 *
 * Presents every way to connect data or integrations to OneUptime grouped by
 * real operational job, with instant search, category filter buttons, live
 * "In use" indicators from ProjectProducts, and a direct bridge to the Fleet
 * Console.
 */

const ConnectHubView: FunctionComponent = (): ReactElement => {
  const translator: Translator = useTranslator();
  const products: ProjectProductsState = useProjectProducts();
  const [searchQuery, setSearchQuery] = useState<string>("");
  const [selectedCategory, setSelectedCategory] =
    useState<ConnectCategoryId | null>(null);

  const offProducts: Array<ProductKey> = useMemo(() => {
    return getOffProducts(products.answer.offOnServer || {});
  }, [products.answer.offOnServer]);

  const translate: (text: string) => string = (text: string): string => {
    return translator.translateText(text) || text;
  };

  // Categories that actually have at least one enabled source on this server.
  const availableCategories: Array<ConnectCategoryDefinition> = useMemo(() => {
    const allGroups: Array<ConnectCategoryGroup> = getFilteredConnectGroups({
      offProducts: offProducts,
      selectedCategory: null,
      searchQuery: "",
    });
    const activeIds: Set<ConnectCategoryId> = new Set<ConnectCategoryId>(
      allGroups.map((group: ConnectCategoryGroup): ConnectCategoryId => {
        return group.category.id;
      }),
    );

    return CONNECT_CATEGORIES.filter(
      (category: ConnectCategoryDefinition): boolean => {
        return activeIds.has(category.id);
      },
    );
  }, [offProducts]);

  const groups: Array<ConnectCategoryGroup> = useMemo(() => {
    return getFilteredConnectGroups({
      offProducts: offProducts,
      selectedCategory: selectedCategory,
      searchQuery: searchQuery,
      translate: translate,
    });
  }, [offProducts, selectedCategory, searchQuery, translator]);

  const isFleetAvailable: boolean = !offProducts.includes(ProductKey.Inventory);
  const fleetRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.INVENTORY_FLEET] as Route,
  );

  const routeOf: (pageMap: PageMap) => Route = (pageMap: PageMap): Route => {
    return RouteUtil.populateRouteParams(RouteMap[pageMap] as Route);
  };

  const recordClick: (item: ConnectSourceItem) => void = (
    item: ConnectSourceItem,
  ): void => {
    const projectId: string | undefined =
      ProjectUtil.getCurrentProjectId()?.toString();
    if (projectId) {
      UiAnalytics.capture("dashboard/connect-hub/source-opened", {
        projectId: projectId,
        source: item.id,
        category: item.category,
      });
    }
  };

  return (
    <div data-testid="connect-hub-view" className="space-y-6">
      {/* Header & Search */}
      <div className="rounded-xl border border-gray-200 bg-white p-5 shadow-sm">
        <div className="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between">
          <div className="min-w-0">
            <h2 className="text-lg font-semibold text-gray-900">
              {translate(CONNECT_HUB_COPY.heading)}
            </h2>
            <p className="mt-1 text-sm text-gray-600">
              {translate(CONNECT_HUB_COPY.subheading)}
            </p>
          </div>
          {isFleetAvailable ? (
            <AppLink
              to={fleetRoute}
              dataTestId="connect-hub-view-fleet"
              className="inline-flex flex-none items-center gap-1.5 rounded-md border border-gray-300 bg-white px-3 py-2 text-sm font-medium text-gray-700 shadow-sm transition hover:bg-gray-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 focus-visible:ring-offset-2"
            >
              <Icon icon={IconProp.Signal} className="h-4 w-4 text-gray-500" />
              <span className="whitespace-nowrap">
                {translate(CONNECT_HUB_COPY.viewFleetButton)}
              </span>
            </AppLink>
          ) : (
            <></>
          )}
        </div>

        {/* Search box */}
        <div className="relative mt-4">
          <label htmlFor="connect-hub-search" className="sr-only">
            {translate(CONNECT_HUB_COPY.searchLabel)}
          </label>
          <div className="pointer-events-none absolute inset-y-0 left-0 flex items-center pl-3.5">
            <Icon icon={IconProp.Search} className="h-4 w-4 text-gray-400" />
          </div>
          <input
            id="connect-hub-search"
            type="search"
            value={searchQuery}
            onChange={(event: React.ChangeEvent<HTMLInputElement>) => {
              setSearchQuery(event.target.value);
            }}
            placeholder={translate(CONNECT_HUB_COPY.searchPlaceholder)}
            data-testid="connect-hub-search"
            className="block w-full rounded-lg border border-gray-300 bg-white py-2.5 pl-10 pr-4 text-sm text-gray-900 placeholder:text-gray-400 focus:border-indigo-500 focus:outline-none focus:ring-2 focus:ring-indigo-500/20"
          />
        </div>

        {/* Category filter bar */}
        <div
          className="mt-4 flex flex-wrap gap-2"
          role="group"
          aria-label={translate(CONNECT_HUB_COPY.heading)}
          data-testid="connect-hub-categories"
        >
          <button
            type="button"
            onClick={() => {
              setSelectedCategory(null);
            }}
            aria-pressed={selectedCategory === null}
            data-testid="connect-hub-category-all"
            className={`inline-flex items-center rounded-md border px-3 py-1.5 text-xs font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
              selectedCategory === null
                ? "border-indigo-600 bg-indigo-50 text-indigo-700"
                : "border-gray-200 bg-white text-gray-700 hover:bg-gray-50"
            }`}
          >
            {translate(CONNECT_HUB_COPY.allCategories)}
          </button>
          {availableCategories.map(
            (category: ConnectCategoryDefinition): ReactElement => {
              const isSelected: boolean = selectedCategory === category.id;

              return (
                <button
                  key={category.id}
                  type="button"
                  onClick={() => {
                    setSelectedCategory(isSelected ? null : category.id);
                  }}
                  aria-pressed={isSelected}
                  data-testid={`connect-hub-category-${category.id}`}
                  className={`inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-xs font-medium transition focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500 ${
                    isSelected
                      ? "border-indigo-600 bg-indigo-50 text-indigo-700"
                      : "border-gray-200 bg-white text-gray-700 hover:bg-gray-50"
                  }`}
                >
                  <Icon
                    icon={category.icon}
                    className={`h-3.5 w-3.5 ${
                      isSelected ? "text-indigo-600" : "text-gray-500"
                    }`}
                  />
                  <span>{translate(category.title)}</span>
                </button>
              );
            },
          )}
        </div>
      </div>

      {/* Category sections */}
      {groups.length === 0 ? (
        <div
          data-testid="connect-hub-empty"
          className="rounded-xl border border-gray-200 bg-white px-6 py-12 text-center shadow-sm"
        >
          <Icon
            icon={IconProp.Search}
            className="mx-auto h-8 w-8 text-gray-400"
          />
          <h3 className="mt-3 text-sm font-semibold text-gray-900">
            {translate(CONNECT_HUB_COPY.emptyTitle)}
          </h3>
          <p className="mt-1 text-sm text-gray-600">
            {translate(CONNECT_HUB_COPY.emptyDescription)}
          </p>
          <div className="mt-4 flex justify-center">
            <Button
              title={CONNECT_HUB_COPY.clearSearch}
              buttonStyle={ButtonStyleType.OUTLINE}
              buttonSize={ButtonSize.Small}
              onClick={() => {
                setSearchQuery("");
                setSelectedCategory(null);
              }}
            />
          </div>
        </div>
      ) : (
        <div className="space-y-6" data-testid="connect-hub-groups">
          {groups.map((group: ConnectCategoryGroup): ReactElement => {
            return (
              <section
                key={group.category.id}
                data-testid={`connect-hub-group-${group.category.id}`}
                aria-labelledby={`connect-hub-heading-${group.category.id}`}
                className="space-y-3"
              >
                <div className="flex items-center gap-2">
                  <Icon
                    icon={group.category.icon}
                    className="h-4 w-4 text-gray-500"
                  />
                  <h3
                    id={`connect-hub-heading-${group.category.id}`}
                    className="text-sm font-semibold text-gray-900"
                  >
                    {translate(group.category.title)}
                  </h3>
                  <span className="text-xs text-gray-500">
                    {translate(group.category.description)}
                  </span>
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                  {group.items.map((item: ConnectSourceItem): ReactElement => {
                    const isInUse: boolean = isConnectSourceInUse(
                      item,
                      products.answer.usage || {},
                    );

                    return (
                      <AppLink
                        key={item.id}
                        to={routeOf(item.pageMap)}
                        dataTestId={`connect-hub-source-${item.id}`}
                        onNavigateComplete={() => {
                          recordClick(item);
                        }}
                        className="group flex flex-col justify-between rounded-xl border border-gray-200 bg-white p-4 shadow-sm transition hover:border-indigo-300 hover:shadow-md focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                      >
                        <div className="flex items-start gap-3">
                          <span
                            className={`flex h-9 w-9 flex-shrink-0 items-center justify-center rounded-lg ${item.iconBackgroundClassName}`}
                          >
                            <Icon
                              icon={item.icon}
                              className={`h-4 w-4 ${item.iconColorClassName}`}
                            />
                          </span>
                          <div className="min-w-0 flex-1">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <span className="text-sm font-semibold text-gray-900 group-hover:text-indigo-700">
                                {translate(item.title)}
                              </span>
                            </div>
                            <p className="mt-1 text-xs leading-5 text-gray-600">
                              {translate(item.description)}
                            </p>
                          </div>
                        </div>
                        {item.isGuidedSetup || isInUse ? (
                          <div className="mt-3 flex flex-wrap items-center gap-1.5 pl-12">
                            {item.isGuidedSetup ? (
                              <Pill
                                text={CONNECT_HUB_COPY.guidedSetupBadge}
                                tone={PillTone.Info}
                                size={PillSize.Small}
                                isDotHidden={true}
                              />
                            ) : (
                              <></>
                            )}
                            {isInUse ? (
                              <Pill
                                text={CONNECT_HUB_COPY.connectedBadge}
                                tone={PillTone.Success}
                                size={PillSize.Small}
                              />
                            ) : (
                              <></>
                            )}
                          </div>
                        ) : (
                          <></>
                        )}
                      </AppLink>
                    );
                  })}
                </div>
              </section>
            );
          })}
        </div>
      )}
    </div>
  );
};

export default ConnectHubView;
