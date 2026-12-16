import { STATUS_PAGE_NAVIGATION_PATH } from "Common/Models/DatabaseModels/StatusPageHeaderLink";
import { JSONObject } from "Common/Types/JSON";
import { useLocation } from "react-router-dom";
import PageMap from "../../Utils/PageMap";
import RouteMap, { RouteUtil } from "../../Utils/RouteMap";
import {
  getAllSubscribePages,
  getFirstEnabledSubscribePage,
} from "../../Pages/Subscribe/FirstEnabledSubscribeChannel";
import Route from "Common/Types/API/Route";
import IconProp from "Common/Types/Icon/IconProp";
import NavBarOfItems from "Common/UI/Components/Navbar/NavBarOfItems";
import NavBarItem from "Common/UI/Components/Navbar/NavBarItem";
import Navigation from "Common/UI/Utils/Navigation";
import React, {
  FunctionComponent,
  ReactElement,
  useEffect,
  useRef,
} from "react";
import { useTranslation } from "react-i18next";

export interface ComponentProps {
  show: boolean;
  isPreview: boolean;
  isPrivateStatusPage: boolean;
  enableEmailSubscribers: boolean;
  enableSMSSubscribers: boolean;
  enableSlackSubscribers?: boolean;
  enableMicrosoftTeamsSubscribers?: boolean;
  enableWebhookSubscribers?: boolean;
  showIncidentsOnStatusPage: boolean;
  showAnnouncementsOnStatusPage: boolean;
  showScheduledMaintenanceEventsOnStatusPage: boolean;
  showSubscriberPageOnStatusPage: boolean;
  hasForms?: boolean | undefined;
  headerLinks?: Array<JSONObject> | undefined;
}

interface NavItem {
  id: string;
  /*
   * The page's name in the reader's words (t("nav.*")): every NavBarItem
   * here says so, and draws it as given. Looked up again, a translation
   * that is itself an English word read as another word (#7790).
   */
  title: string;
  icon: IconProp;
  route: Route;
  isActive: boolean;
}

const DashboardNavbar: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { t } = useTranslation();
  const { search } = useLocation();
  const category: string | null = new URLSearchParams(search).get("category");
  const navContainerRef: React.RefObject<HTMLDivElement> =
    useRef<HTMLDivElement>(null);

  type GetRouteFunction = (livePage: PageMap, previewPage: PageMap) => Route;

  const getRoute: GetRouteFunction = (
    livePage: PageMap,
    previewPage: PageMap,
  ): Route => {
    return RouteUtil.populateRouteParams(
      props.isPreview
        ? (RouteMap[previewPage] as Route)
        : (RouteMap[livePage] as Route),
    );
  };

  type AddNavItemFunction = (item: {
    id: string;
    title: string;
    icon: IconProp;
    route: Route;
    /*
     * True for section list routes whose detail pages live beneath them
     * (/incidents/:id, /announcements/:id, /scheduled-events/:id) so the
     * section tab stays active while reading a detail page.
     */
    matchPrefix?: boolean | undefined;
  }) => void;

  const navItems: Array<NavItem> = [];

  if (props.show) {
    const addNavItem: AddNavItemFunction = (item: {
      id: string;
      title: string;
      icon: IconProp;
      route: Route;
      matchPrefix?: boolean | undefined;
    }): void => {
      const isActive: boolean = item.matchPrefix
        ? Navigation.isOnThisPage(item.route) ||
          Navigation.isStartWith(item.route)
        : Navigation.isOnThisPage(item.route);

      navItems.push({
        id: item.id,
        title: item.title,
        icon: item.icon,
        route:
          Navigation.isOnThisPage(item.route) && category
            ? new Route(item.route.toString() + "?")
            : item.route,
        isActive,
      });
    };

    addNavItem({
      id: "overview-nav-bar-item",
      title: t("nav.overview"),
      icon: IconProp.CheckCircle,
      route: getRoute(PageMap.OVERVIEW, PageMap.PREVIEW_OVERVIEW),
    });

    if (props.showIncidentsOnStatusPage) {
      addNavItem({
        id: "incidents-nav-bar-item",
        title: t("nav.incidents"),
        icon: IconProp.Alert,
        route: getRoute(PageMap.INCIDENT_LIST, PageMap.PREVIEW_INCIDENT_LIST),
        matchPrefix: true,
      });
    }

    if (props.showAnnouncementsOnStatusPage) {
      addNavItem({
        id: "announcements-nav-bar-item",
        title: t("nav.announcements"),
        icon: IconProp.Announcement,
        route: getRoute(
          PageMap.ANNOUNCEMENT_LIST,
          PageMap.PREVIEW_ANNOUNCEMENT_LIST,
        ),
        matchPrefix: true,
      });
    }

    if (props.showScheduledMaintenanceEventsOnStatusPage) {
      addNavItem({
        id: "scheduled-events-nav-bar-item",
        title: t("nav.scheduledEvents"),
        icon: IconProp.Clock,
        route: getRoute(
          PageMap.SCHEDULED_EVENT_LIST,
          PageMap.PREVIEW_SCHEDULED_EVENT_LIST,
        ),
        matchPrefix: true,
      });
    }

    for (const link of props.headerLinks || []) {
      const path: string = (link["navigationPath"] as string) || "";
      if (!STATUS_PAGE_NAVIGATION_PATH.test(path)) {
        continue;
      }

      const [pathname, query] = path.split("?") as [string, string?];
      // The built-in tab already knows whether this list is visible and its preview route.
      const destination: NavItem | undefined = navItems.find(
        (item: NavItem) => {
          return item.route.toString().split("?")[0]?.endsWith(pathname);
        },
      );
      if (!destination) {
        continue;
      }

      const isActive: boolean =
        destination.isActive &&
        Navigation.isOnThisPage(
          new Route(destination.route.toString().split("?")[0]!),
        ) &&
        new URLSearchParams(query).get("category") === category;
      if (isActive) {
        destination.isActive = false;
      }

      navItems.push({
        id: `status-view-${link["_id"]}`,
        title: link["title"] as string,
        icon: destination.icon,
        route: query
          ? new Route(`${destination.route.toString().split("?")[0]}?${query}`)
          : destination.route,
        isActive,
      });
    }

    if (props.hasForms) {
      addNavItem({
        id: "requests-nav-bar-item",
        title: t("nav.requests"),
        icon: IconProp.ClipboardDocumentCheck,
        route: getRoute(PageMap.REQUESTS, PageMap.PREVIEW_REQUESTS),
        matchPrefix: true,
      });
    }

    if (
      props.showSubscriberPageOnStatusPage &&
      (props.enableEmailSubscribers ||
        props.enableSMSSubscribers ||
        props.enableSlackSubscribers ||
        props.enableMicrosoftTeamsSubscribers ||
        props.enableWebhookSubscribers)
    ) {
      const firstEnabledSubscribePage: PageMap | null =
        getFirstEnabledSubscribePage({
          channels: {
            enableEmailSubscribers: props.enableEmailSubscribers,
            enableSMSSubscribers: props.enableSMSSubscribers,
            enableSlackSubscribers: props.enableSlackSubscribers,
            enableMicrosoftTeamsSubscribers:
              props.enableMicrosoftTeamsSubscribers,
            enableWebhookSubscribers: props.enableWebhookSubscribers,
          },
          isPreview: props.isPreview,
        });

      if (firstEnabledSubscribePage) {
        const subscribeRoute: Route = RouteUtil.populateRouteParams(
          RouteMap[firstEnabledSubscribePage] as Route,
        );
        const isOnAnySubscribePage: boolean = getAllSubscribePages(
          props.isPreview,
        ).some((page: PageMap): boolean => {
          return Navigation.isOnThisPage(
            RouteUtil.populateRouteParams(RouteMap[page] as Route),
          );
        });

        navItems.push({
          id: "subscribe-nav-bar-item",
          title: t("nav.subscribe"),
          icon: IconProp.Email,
          route: subscribeRoute,
          isActive: isOnAnySubscribePage,
        });
      }
    }

    if (props.isPrivateStatusPage) {
      addNavItem({
        id: "logout-nav-bar-item",
        title: t("nav.signOut"),
        icon: IconProp.Logout,
        route: getRoute(PageMap.LOGOUT, PageMap.PREVIEW_LOGOUT),
      });
    }
  }

  const activeItemId: string =
    navItems.find((item: NavItem) => {
      return item.isActive;
    })?.id || "";

  /*
   * On narrow screens the horizontal tab strip scrolls so every section is one
   * tap away. Bring the active tab into view when navigating to sections at the
   * far end (Scheduled Maintenance, Subscribe) so the visitor always sees where
   * they are without having to swipe first.
   *
   * Run once immediately and again on the next animation frame because Status
   * Page generates Tailwind utility CSS via the runtime script on a microtask
   * after initial DOM mount.
   */
  useEffect(() => {
    if (!props.show || !activeItemId || !navContainerRef.current) {
      return;
    }

    const scrollActiveTabIntoView: () => void = (): void => {
      const activeElement: HTMLElement | null =
        navContainerRef.current?.querySelector<HTMLElement>(
          '[aria-current="page"]',
        ) || null;

      if (activeElement && typeof activeElement.scrollIntoView === "function") {
        activeElement.scrollIntoView({
          behavior: "auto",
          inline: "center",
          block: "nearest",
        });
      }
    };

    scrollActiveTabIntoView();

    if (typeof window === "undefined" || !window.requestAnimationFrame) {
      return;
    }

    const frameId: number = window.requestAnimationFrame(() => {
      scrollActiveTabIntoView();
    });

    return () => {
      window.cancelAnimationFrame(frameId);
    };
  }, [props.show, activeItemId]);

  if (!props.show || navItems.length === 0) {
    return <></>;
  }

  /*
   * One responsive underline tab strip serves phones, tablets, and desktops
   * alike: every section stays 1-tap reachable on mobile with smooth
   * horizontal scrolling, avoiding a stacked hamburger bar below the header
   * and avoiding any `hidden` class that third-party stylesheets could target.
   */
  return (
    <div ref={navContainerRef} className="status-page-navbar -mb-px mt-0.5">
      <NavBarOfItems
        ariaLabel={t("a11y.navigation")}
        isAriaLabelTranslated={true}
        className="status-page-nav-strip -mx-4 flex items-center gap-0.5 overflow-x-auto px-4 sm:-mx-3 sm:gap-1 sm:px-0 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
      >
        {navItems.map((item: NavItem) => {
          return (
            <NavBarItem
              key={item.id}
              id={item.id}
              title={item.title}
              isTitleTranslated={true}
              icon={item.icon}
              exact={true}
              isActive={item.isActive}
              isNeutral={true}
              variant="underline"
              route={item.route}
            />
          );
        })}
      </NavBarOfItems>
    </div>
  );
};

export default DashboardNavbar;
