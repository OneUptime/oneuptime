import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import { buildInventoryScopeQueryString } from "../../Components/Inventory/InventoryScope";
import { INVENTORY_SOURCE_ORDER } from "../../Components/Inventory/InventorySource";
import EntitySource from "Common/Types/Telemetry/EntitySource";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import SideMenu, {
  SideMenuSectionProps,
} from "Common/UI/Components/SideMenu/SideMenu";
import Navigation from "Common/UI/Utils/Navigation";
import React, { FunctionComponent, ReactElement } from "react";
import InventoryItem from "Common/Models/DatabaseModels/InventoryItem";
import { addDeveloperSideMenuSection } from "../../Components/DeveloperDocs/DeveloperDocsMenuSection";
import { DeveloperDocsScope } from "../../Components/DeveloperDocs/DeveloperDocsPages";

/*
 * The Inventory product's left rail.
 *
 * The "By source" section is the one piece of navigation that was missing
 * most: the three kinds of row behave differently enough (only one of them is
 * really deletable, only one of them has a heartbeat) that "show me just the
 * ones I added by hand" is a routine thing to want, and hunting for it in a
 * filter dropdown every time is not navigation.
 */

type SourceIconFunction = (source: EntitySource) => IconProp;

const getSourceIcon: SourceIconFunction = (source: EntitySource): IconProp => {
  if (source === EntitySource.Discovered) {
    return IconProp.Sparkles;
  }

  if (source === EntitySource.Inventory) {
    return IconProp.Copy;
  }

  return IconProp.User;
};

type SourceTitleFunction = (source: EntitySource) => string;

const getSourceTitle: SourceTitleFunction = (source: EntitySource): string => {
  if (source === EntitySource.Discovered) {
    return "Discovered";
  }

  if (source === EntitySource.Inventory) {
    return "Mirrored";
  }

  return "Added by You";
};

type ScopedItemsRouteFunction = (queryString: string) => Route;

const getScopedItemsRoute: ScopedItemsRouteFunction = (
  queryString: string,
): Route => {
  const base: Route = RouteUtil.populateRouteParams(
    RouteMap[PageMap.INVENTORY_ITEMS] as Route,
  );

  return new Route(`${base.toString()}${queryString}`);
};

const InventorySideMenu: FunctionComponent = (): ReactElement => {
  /*
   * An Esper connection's recommended monitors keep Managed Devices marked:
   * the connection is one of those listed there, and its row opens them.
   */
  const connectionRecommendationsRoute: Route = RouteUtil.populateRouteParams(
    RouteMap[
      PageMap.INVENTORY_MANAGED_DEVICE_CONNECTION_RECOMMENDATIONS
    ] as Route,
  );
  const isOnConnectionRecommendations: boolean = Navigation.isOnThisPage(
    connectionRecommendationsRoute,
  );

  const sections: SideMenuSectionProps[] = [
    {
      title: "Inventory",
      items: [
        {
          link: {
            title: "Overview",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY] as Route,
            ),
          },
          activeRoutes: [
            new Route(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.INVENTORY_ROOT] as Route,
              )
                .toString()
                .replace(/\/\*$/, ""),
            ),
          ],
          icon: IconProp.ChartBar,
        },
        {
          link: {
            title: "All Items",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY_ITEMS] as Route,
            ),
          },
          icon: IconProp.List,
        },
        /*
         * Unified Fleet console (#11670): every connected collector, agent,
         * custom probe, runner, and cloud/security/data connection in one view.
         */
        {
          link: {
            title: "Fleet",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY_FLEET] as Route,
            ),
          },
          icon: IconProp.Signal,
        },
        /*
         * The fleet a device management service such as Esper enrolls:
         * where it is connected, and every device it imports.
         */
        {
          link: {
            title: "Managed Devices",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY_MANAGED_DEVICES] as Route,
            ),
          },
          activeRoute: isOnConnectionRecommendations
            ? connectionRecommendationsRoute
            : undefined,
          icon: IconProp.DevicePhoneMobile,
        },
        {
          /*
           * Topology, as the products menu and the page's title name it:
           * this entry said "Topology Map", a second name for the page it
           * opens (#7474).
           */
          link: {
            title: "Topology",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.TOPOLOGY] as Route,
            ),
          },
          activeRoutes: [
            new Route(
              RouteUtil.populateRouteParams(
                RouteMap[PageMap.TOPOLOGY_ROOT] as Route,
              )
                .toString()
                .replace(/\/\*$/, ""),
            ),
          ],
          icon: IconProp.FlowDiagram,
        },
        {
          link: {
            title: "Gone Quiet",
            /*
             * Discovered items and managed devices alike: only items with
             * a heartbeat can go quiet (getInventoryLivenessSql).
             */
            to: getScopedItemsRoute(
              buildInventoryScopeQueryString({ staleOnly: true }),
            ),
          },
          icon: IconProp.ExclaimationCircle,
        },
      ],
    },
    {
      title: "By Source",
      defaultCollapsed: true,
      items: INVENTORY_SOURCE_ORDER.map((source: EntitySource) => {
        return {
          link: {
            title: getSourceTitle(source),
            to: getScopedItemsRoute(buildInventoryScopeQueryString({ source })),
          },
          icon: getSourceIcon(source),
        };
      }),
    },
    {
      title: "Settings",
      defaultCollapsed: true,
      items: [
        {
          link: {
            title: "Custom Fields",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY_SETTINGS_CUSTOM_FIELDS] as Route,
            ),
          },
          icon: IconProp.TableCells,
        },
      ],
    },
    {
      title: "Help",
      items: [
        {
          link: {
            title: "Documentation",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY_DOCUMENTATION] as Route,
            ),
          },
          icon: IconProp.Book,
        },
      ],
    },
    /*
     * The way back to archived inventory items, which the list leaves out. Few
     * visits need it, so it waits in Advanced: folded away until opened, and
     * open by itself on the Archived page.
     */
    {
      title: "Advanced",
      items: [
        {
          link: {
            title: "Archived",
            to: RouteUtil.populateRouteParams(
              RouteMap[PageMap.INVENTORY_ARCHIVED] as Route,
            ),
          },
          icon: IconProp.Archive,
        },
      ],
    },
  ];

  addDeveloperSideMenuSection(sections, {
    modelType: InventoryItem,
    scope: DeveloperDocsScope.List,
  });

  return <SideMenu sections={sections} />;
};

export default InventorySideMenu;
