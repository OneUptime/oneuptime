import React, {
  FunctionComponent,
  MutableRefObject,
  ReactElement,
  useState,
  useEffect,
  useRef,
} from "react";
import { createPortal } from "react-dom";
import Route from "../../../Types/API/Route";
import URL from "../../../Types/API/URL";
import IconProp from "../../../Types/Icon/IconProp";
import NavBarItem from "./NavBarItem";
import NavBarOfItems from "./NavBarOfItems";
import NavBarMenuModal from "./NavBarMenuModal";
import NavBarMobileMenu from "./NavBarMobileMenu";
import NavBarRecordName, { NavBarPhoneItem } from "./NavBarRecordName";
import { isMoreMenuItemActive } from "./NavBarMenuCatalog";
import {
  doesMenuShowRecentProducts,
  getVisitedProductRoute,
  rememberRecentProductRoute,
} from "./NavBarRecentProducts";
import Button, { ButtonStyleType } from "../Button/Button";
import Navigation from "../../Utils/Navigation";
import useComponentOutsideClick from "../../Types/UseComponentOutsideClick";
import useTranslateValue from "../../Utils/Translation";
import Icon, { ThickProp } from "../Icon/Icon";

/*
 * The id an app gives its Home item. The trail draws it first, and both the
 * trail and the phone's header light it only on Home itself.
 */
export const HOME_NAV_BAR_ITEM_ID: string = "home-nav-bar-item";

export interface NavItem {
  id: string;
  // In English, looked up where it is drawn.
  title: string;
  /*
   * The title is in the reader's words already: a front end's own keyed
   * text, as the Dashboard's are (t("navbar.home")). Drawn as given, never
   * looked up again (#7790).
   */
  isTitleTranslated?: boolean | undefined;
  icon: IconProp;
  route: Route;
  activeRoute?: Route | undefined;
  exact?: boolean | undefined;
  description?: string | undefined;
}

export interface MoreMenuHub {
  /*
   * Stable identifier for a cohesive product hub within a category (for
   * example "containers-and-clusters" inside Infrastructure), so sibling
   * platforms group cleanly without altering individual routes or ProductKeys.
   */
  id: string;
  // In English, looked up where it is drawn unless isTitleTranslated is true.
  title: string;
  isTitleTranslated?: boolean | undefined;
  // Short plain-English explanation of what this hub groups.
  description?: string | undefined;
  isDescriptionTranslated?: boolean | undefined;
  icon?: IconProp | undefined;
  iconColor?: string | undefined;
}

/*
 * How many things a product holds that need someone (#12790), drawn beside
 * its name wherever the menu draws it: red for things to fix, amber for
 * things to watch. OneUptime Health's findings, in the Admin Dashboard.
 */
export interface MoreMenuItemAttention {
  count: number;
  tone: "danger" | "warning";
  // What the count is, in the reader's words already: "2 things to fix".
  label: string;
}

export interface MoreMenuItem {
  /*
   * In English, looked up where it is drawn: the bar, its breadcrumb, a
   * pin, the products menu's card and the phone's menu.
   */
  title: string;
  /*
   * The title is in the reader's words already, as the Dashboard's
   * products are (t("navbar.items.networkTitle")): drawn as given, never
   * looked up again. In Spanish the Dashboard says "Red" for Network, and
   * "Red" looked up again is "Rojo" (#7790).
   */
  isTitleTranslated?: boolean | undefined;
  // In English, looked up where the products menu draws it.
  description: string;
  /*
   * The description is in the reader's words already, as the Dashboard's
   * are (t("navbar.items.networkDescription")): drawn as given (#8075).
   */
  isDescriptionTranslated?: boolean | undefined;
  /** Acronyms and alternate names users can search for in navigation. */
  keywords?: Array<string> | undefined;
  route: Route;
  icon: IconProp;
  iconColor?: string; // Tailwind color name like "blue", "purple", "amber"
  /*
   * The heading it is grouped under ("Essentials", "Management"): in
   * English, looked up where it is drawn.
   */
  category?: string;
  /*
   * The category is in the reader's words already, as the Dashboard's are
   * (t("navbar.categories.essentials")): drawn as given (#8075). The items
   * of one category say alike.
   */
  isCategoryTranslated?: boolean | undefined;
  activeRoute?: Route | undefined; // Route to check for active state
  additionalActiveRoutes?: Array<Route> | undefined; // Extra routes that also mark this item active
  /*
   * A name for the product that never changes and reads the same in every
   * language (the Dashboard's ProductKey): what pins and a project's hidden
   * products are kept by, and what tells two items apart.
   */
  key?: string | undefined;
  /*
   * Nothing in it yet, and it is something one sets up: a quiet "Not set
   * up" beside its name in the products menu.
   */
  isNotSetUp?: boolean | undefined;
  // Things in it that need someone, counted beside its name (#12790).
  attention?: MoreMenuItemAttention | undefined;
  /*
   * Optional hub this product belongs to inside its category (e.g. Containers
   * & Clusters inside Infrastructure). When idle, categories with hubs render
   * cohesive hub cards instead of a flat wall of peer cards while keeping
   * every product's direct route, pin button, and search aliases intact.
   */
  hub?: MoreMenuHub | undefined;
  /*
   * The plan that can use it, where the project's plan cannot: "Growth"
   * draws "Growth Plan" beside its name, before anyone opens it.
   */
  neededPlan?: string | undefined;
}

/*
 * Whether a products-menu item is the page the user is on. It lives with the
 * menu's other catalog rules in NavBarMenuCatalog.ts and is re-exported here,
 * where callers have always imported it from.
 */
export { isMoreMenuItemActive };

export interface ComponentProps {
  items?: NavItem[];
  rightElement?: NavItem;
  moreMenuItems?: MoreMenuItem[];
  /*
   * The categories the products menu opens on: open every time it opens,
   * whatever the browser remembers. Every category is a row that folds and
   * opens (its name, how many products it holds and what they are called),
   * these too, but folding one of these lasts until the menu closes; every
   * other category starts folded until the user opens it. Search still finds
   * every product, and the category holding the current page opens by
   * itself. Leave it unset to show every category open: a short menu has
   * nothing to fold. See NavBarMenuCatalog.ts.
   */
  moreMenuCategoriesOpenByDefault?: Array<string> | undefined;
  moreMenuTitle?: string; // Title for the more menu (default: "Products")
  moreMenuSearchPlaceholder?: string; // Placeholder for the menu search box
  // The menu search box's accessible name, without the placeholder's "…".
  moreMenuSearchLabel?: string | undefined;
  // The placeholder is in the reader's words already: drawn as given (#7682).
  isMoreMenuSearchPlaceholderTranslated?: boolean | undefined;
  moreMenuNoResultsText?: string; // Empty-state text when search matches nothing
  /*
   * Optional action rendered under the empty state when a products-menu search
   * returns zero product matches (#11668).
   */
  moreMenuNoResultsAction?:
    | ((query: string, closeMenu: () => void) => ReactElement)
    | undefined;
  /*
   * Optional action drawn in a footer strip continuously while a products-menu
   * search query is non-empty (both with and without matching products, #11991).
   */
  moreMenuSearchFooterAction?:
    | ((query: string, closeMenu: () => void) => ReactElement)
    | undefined;
  moreMenuKeyboardHint?: string; // Keyboard hint shown in the menu footer
  moreMenuRecentLabel?: string; // Heading for the recently-visited products row
  moreMenuFooter?: {
    title: string;
    description: string;
    link: URL;
  };
  /*
   * These texts are in the reader's words already, as the Dashboard's keyed
   * ones are: drawn as given, never looked up again (#7790). Left unset,
   * each is English, looked up where it is drawn.
   */
  isMoreMenuNoResultsTextTranslated?: boolean | undefined;
  isMoreMenuKeyboardHintTranslated?: boolean | undefined;
  isMoreMenuRecentLabelTranslated?: boolean | undefined;
  // The footer's title and its description.
  isMoreMenuFooterTranslated?: boolean | undefined;
  /*
   * When true, Cmd/Ctrl+K never opens or toggles the products menu — for apps
   * where another surface (e.g. a command palette) owns that shortcut. The
   * menu itself stays usable via its trigger button; if it is already open,
   * the owner's chord dismisses it without consuming the event. Defaults to
   * false so existing consumers keep the products shortcut.
   */
  disableCommandKShortcut?: boolean | undefined;
  /*
   * Rows of the phone's menu (below 768px, PHONE_MENU_BELOW_WIDTH_IN_PX,
   * where the products dialog never opens), drawn first, above Home. The
   * Dashboard puts its Search and then its Help there, which its header has
   * no room for on a phone (#6816) and draws itself from 768px up (#7037):
   * Help was drawn last, under every product, until #7473. They are handed
   * the function that closes the menu, for when they open something.
   */
  mobileMenuTop?: ((closeMenu: () => void) => ReactElement) | undefined;
  /*
   * The products the project hides (#6814): left out of the menu's
   * categories and its Recently visited row, and listed under one more row
   * at the foot of the menu, moreMenuHiddenTitle ("More products"). Search
   * finds them as it finds every other product, and the row opens by itself
   * on one of their pages. The title is English, looked up where it is
   * drawn, as the categories it sits under are.
   */
  moreMenuHiddenItems?: Array<MoreMenuItem> | undefined;
  moreMenuHiddenTitle?: string | undefined;
  /*
   * Drawn under the hidden products, once their row is open, handed the
   * function that closes the menu, for a link that leaves it.
   */
  moreMenuHiddenFooter?: ((closeMenu: () => void) => ReactElement) | undefined;
  /*
   * The products this person pinned, in order (#6814): drawn in the bar
   * beside Home and Products - their names from xl up, their icons alone
   * below - and first in the phone's menu, under pinnedLabel ("Pinned").
   */
  pinnedItems?: Array<MoreMenuItem> | undefined;
  pinnedLabel?: string | undefined;
  /*
   * Pins or unpins a product, from its card in the products menu. Leave it
   * unset for a menu without pins.
   */
  onTogglePin?: ((item: MoreMenuItem) => void) | undefined;
  // Whether another product can be pinned (fewer than the most).
  canPinMore?: boolean | undefined;
  /*
   * Called each time the products menu (by its button or Cmd/Ctrl+K) or the
   * phone's menu opens: for what the menu shows to be brought up to date as
   * it is read (the Dashboard's "Not set up" marks, #7465).
   */
  onMenuOpen?: (() => void) | undefined;
  className?: string;
  // Legacy support for children-based usage
  children?: ReactElement | Array<ReactElement>;
}

/*
 * Breathing room kept between the bottom of the open mobile menu and the bottom
 * of the viewport, and the smallest height we will ever shrink the menu to.
 */
const MOBILE_MENU_BOTTOM_GAP_IN_PX: number = 16;
const MOBILE_MENU_MIN_HEIGHT_IN_PX: number = 160;

/*
 * Below this width the nav bar is the phone's menu (a toggle that lists the
 * products, under mobileMenuTop); from it up, the
 * desktop row and the products dialog. Tailwind's md: a header entry the
 * phone's menu carries instead (the Dashboard's Search and Help) is drawn
 * from md (`max-md:hidden md:flex`), so at every width it is in exactly one
 * of the two.
 */
export const PHONE_MENU_BELOW_WIDTH_IN_PX: number = 768;

/*
 * Keep the products-menu shortcut and the dashboard command palette on the
 * same definition of Cmd/Ctrl+K. In particular, modified chords such as
 * Cmd+Shift+K must be left alone for the browser or another feature.
 */
const isCommandKShortcut: (event: KeyboardEvent) => boolean = (
  event: KeyboardEvent,
): boolean => {
  return (
    (event.metaKey || event.ctrlKey) &&
    !event.shiftKey &&
    !event.altKey &&
    event.key.toLowerCase() === "k"
  );
};

// The data-testid of a pinned product in the bar.
export const NAVBAR_PINNED_ITEM_TEST_ID: string = "navbar-pinned-item";

// A pinned product's element id in the bar: by its key, or its title.
export const getPinnedItemId: (item: MoreMenuItem) => string = (
  item: MoreMenuItem,
): string => {
  return `pinned-${item.key || item.title.toLowerCase().split(" ").join("-")}`;
};

const Navbar: FunctionComponent<ComponentProps> = (
  props: ComponentProps,
): ReactElement => {
  const { translateString } = useTranslateValue();
  /*
   * The bar's name, which a screen reader says as it lists the page's
   * landmarks: the main menu, the one that moves between Home and the
   * products (#7963). It had none, while a page's side menu was named
   * "Main navigation"; the side menu is "Pages in this section" now
   * (SideMenu), the trail "Breadcrumb", so the three are told apart. No
   * name holds the landmark's own word, navigation, which a screen reader
   * says after it (WAI-ARIA's landmark naming).
   */
  const mainMenuName: string = translateString("Main menu") || "Main menu";
  const [isMobile, setIsMobile] = useState<boolean>(false);
  const [isMobileMenuVisible, setIsMobileMenuVisible] =
    useState<boolean>(false);
  const [isMoreMenuVisible, setIsMoreMenuVisible] = useState<boolean>(false);
  const [mobileMenuMaxHeight, setMobileMenuMaxHeight] = useState<
    number | undefined
  >(undefined);
  const hasMoreMenu: boolean = Boolean(
    !props.children && props.moreMenuItems && props.moreMenuItems.length > 0,
  );

  /*
   * Every product of the menu, the hidden ones too (#6814): a page of a
   * product the project hides is still that product's page, named in the
   * bar and remembered as visited.
   */
  const allMenuItems: Array<MoreMenuItem> = [
    ...(props.moreMenuItems || []),
    ...(props.moreMenuHiddenItems || []),
  ];

  /*
   * The product of the page the user is on, remembered as visited however
   * they got here: a Home tile, Search, a link in a notification, the back
   * button or a typed address, not only a pick in the products menu. Its
   * Recently visited row (NavBarRecentProducts) used to know only the
   * products opened from the menu itself. A menu that shows no such row -
   * one that folds no categories, as the Admin Dashboard's six products -
   * remembers nothing (doesMenuShowRecentProducts).
   */
  const visitedProductRoute: string | undefined =
    hasMoreMenu &&
    doesMenuShowRecentProducts(props.moreMenuCategoriesOpenByDefault)
      ? getVisitedProductRoute(allMenuItems, isMoreMenuItemActive)
      : undefined;

  useEffect(() => {
    if (visitedProductRoute) {
      rememberRecentProductRoute(visitedProductRoute);
    }
  }, [visitedProductRoute]);

  // Use the existing outside click hook for mobile menu
  const {
    ref: mobileMenuRef,
    isComponentVisible: isMobileMenuOpen,
    setIsComponentVisible: setIsMobileMenuOpen,
  } = useComponentOutsideClick(false);

  const closeMobileMenu: () => void = (): void => {
    setIsMobileMenuOpen(false);
  };

  // Sync local state with hook state
  useEffect(() => {
    setIsMobileMenuVisible(isMobileMenuOpen);
  }, [isMobileMenuOpen]);

  /*
   * Whoever draws the bar hears a menu open (onMenuOpen), once per opening:
   * the latest callback, so a new function each render calls nothing more.
   */
  const onMenuOpenRef: MutableRefObject<(() => void) | undefined> = useRef<
    (() => void) | undefined
  >(props.onMenuOpen);
  onMenuOpenRef.current = props.onMenuOpen;

  useEffect(() => {
    if (isMoreMenuVisible) {
      onMenuOpenRef.current?.();
    }
  }, [isMoreMenuVisible]);

  useEffect(() => {
    if (isMobileMenuOpen) {
      onMenuOpenRef.current?.();
    }
  }, [isMobileMenuOpen]);

  // Check if we're on mobile
  useEffect(() => {
    const checkMobile: () => void = (): void => {
      setIsMobile(window.innerWidth < PHONE_MENU_BELOW_WIDTH_IN_PX);
    };

    checkMobile();
    window.addEventListener("resize", checkMobile);

    return () => {
      return window.removeEventListener("resize", checkMobile);
    };
  }, []);

  /*
   * The mobile menu is absolutely positioned inside a `sticky top-0` header, so
   * anything that overflows past the bottom of the viewport is unreachable —
   * scrolling the page just drags the sticky header (and the menu pinned to it)
   * along. Cap the menu to the space left below it so it scrolls on its own.
   */
  useEffect(() => {
    if (!isMobileMenuOpen) {
      return;
    }

    const updateMobileMenuMaxHeight: () => void = (): void => {
      const menuTop: number =
        mobileMenuRef.current?.getBoundingClientRect().top ?? 0;
      const viewportHeight: number =
        window.visualViewport?.height ?? window.innerHeight;

      setMobileMenuMaxHeight(
        Math.max(
          viewportHeight - menuTop - MOBILE_MENU_BOTTOM_GAP_IN_PX,
          MOBILE_MENU_MIN_HEIGHT_IN_PX,
        ),
      );
    };

    updateMobileMenuMaxHeight();

    window.addEventListener("resize", updateMobileMenuMaxHeight);
    window.addEventListener("orientationchange", updateMobileMenuMaxHeight);
    // The address bar collapsing on mobile only shows up on the visual viewport.
    window.visualViewport?.addEventListener(
      "resize",
      updateMobileMenuMaxHeight,
    );

    return () => {
      window.removeEventListener("resize", updateMobileMenuMaxHeight);
      window.removeEventListener(
        "orientationchange",
        updateMobileMenuMaxHeight,
      );
      window.visualViewport?.removeEventListener(
        "resize",
        updateMobileMenuMaxHeight,
      );
    };
  }, [isMobileMenuOpen]);

  // Open/close the products menu with Cmd/Ctrl + K from anywhere.
  useEffect(() => {
    if (props.disableCommandKShortcut || !hasMoreMenu) {
      // Another surface owns Cmd/Ctrl+K, or there is no products menu to open.
      return;
    }

    const handleGlobalKeyDown: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (!isCommandKShortcut(event) || event.defaultPrevented) {
        return;
      }

      event.preventDefault();
      setIsMoreMenuVisible((visible: boolean) => {
        return !visible;
      });
    };

    document.addEventListener("keydown", handleGlobalKeyDown);
    return () => {
      document.removeEventListener("keydown", handleGlobalKeyDown);
    };
  }, [hasMoreMenu, props.disableCommandKShortcut]);

  /*
   * When the dashboard has surrendered Cmd/Ctrl+K to its command palette, an
   * already-open products modal must get out of the way before the palette
   * opens. This close-only listener deliberately does not prevent or stop the
   * event: the real shortcut owner still needs to receive the same keydown.
   * It also ignores defaultPrevented so the result is deterministic regardless
   * of which document listener React registered first.
   */
  useEffect(() => {
    if (!props.disableCommandKShortcut || !hasMoreMenu || !isMoreMenuVisible) {
      return;
    }

    const closeProductsOnCommandK: (event: KeyboardEvent) => void = (
      event: KeyboardEvent,
    ): void => {
      if (isCommandKShortcut(event)) {
        setIsMoreMenuVisible(false);
      }
    };

    document.addEventListener("keydown", closeProductsOnCommandK);
    return () => {
      document.removeEventListener("keydown", closeProductsOnCommandK);
    };
  }, [hasMoreMenu, isMoreMenuVisible, props.disableCommandKShortcut]);

  // More menu open/close.
  const openMoreMenu: () => void = (): void => {
    setIsMoreMenuVisible(true);
  };

  const closeMoreMenu: () => void = (): void => {
    setIsMoreMenuVisible(false);
  };

  // Legacy support: if children are provided, render the old way
  if (props.children) {
    return (
      <NavBarOfItems
        className={props.className}
        rightElement={props.rightElement}
      >
        {props.children}
      </NavBarOfItems>
    );
  }

  // New props-based implementation
  if (!props.items || props.items.length === 0) {
    return <></>;
  }

  // Build all nav items including more menu items for mobile
  const allNavItems: Array<any> = [...props.items];
  if (allMenuItems.length > 0) {
    allNavItems.push(
      ...allMenuItems.map((item: any) => {
        return {
          id: `more-${item.title.toLowerCase().replace(/\s+/g, "-")}`,
          title: item.title,
          isTitleTranslated: item.isTitleTranslated,
          icon: item.icon,
          route: item.route,
          activeRoute: item.activeRoute,
          additionalActiveRoutes: item.additionalActiveRoutes,
          description: item.description,
        };
      }),
    );
  }

  // Add right element to mobile menu
  if (props.rightElement) {
    allNavItems.push({
      id: `right-${props.rightElement.title.toLowerCase().replace(/\s+/g, "-")}`,
      title: props.rightElement.title,
      isTitleTranslated: props.rightElement.isTitleTranslated,
      icon: props.rightElement.icon,
      route: props.rightElement.route,
      activeRoute: props.rightElement.activeRoute,
      exact: props.rightElement.exact,
    });
  }

  /*
   * Find the currently active item (with the same extra routes as desktop).
   * Home matches exactly, as the desktop's trail does: an app whose Home
   * starts every page's address (the Admin Dashboard's /admin) would
   * otherwise say "Home" on every page (#9043). A page no item claims still
   * falls back to the first item, Home.
   */
  const activeItem: any =
    allNavItems.find((item: any) => {
      const routeToCheck: any = item.activeRoute || item.route;
      return item.exact || item.id === HOME_NAV_BAR_ITEM_ID
        ? Navigation.isOnThisPage(routeToCheck)
        : isMoreMenuItemActive(item);
    }) || allNavItems[0];

  // Mobile view
  if (isMobile && activeItem) {
    return (
      /*
       * One landmark around the bar and the menu it opens, named as the
       * desktop bar is: the two were a navigation each, neither named.
       */
      <nav className="relative md:hidden" aria-label={mainMenuName}>
        <div className="bg-white text-center justify-between py-2 mt-5">
          {/* Mobile: Show only active item and hamburger menu */}
          <div className="flex items-center justify-between w-full">
            <NavBarPhoneItem
              id={activeItem.id}
              title={activeItem.title}
              isTitleTranslated={activeItem.isTitleTranslated}
              icon={activeItem.icon}
              exact={true}
              route={undefined}
              onClick={() => {
                return setIsMobileMenuOpen(!isMobileMenuVisible);
              }}
            />

            {/*
             * A square outline button round its icon (Button), named for a
             * screen reader - it has no words - and saying whether the menu
             * it opens is open.
             */}
            <Button
              buttonStyle={ButtonStyleType.OUTLINE}
              onClick={() => {
                return setIsMobileMenuOpen(!isMobileMenuVisible);
              }}
              className="ml-2"
              icon={isMobileMenuOpen ? IconProp.Close : IconProp.Bars3}
              ariaLabel="Navigation"
              ariaExpanded={isMobileMenuOpen}
              dataTestId="mobile-nav-toggle"
            />
          </div>
        </div>

        {/* Mobile dropdown menu */}
        {isMobileMenuOpen && (
          <div
            ref={mobileMenuRef}
            className="absolute top-full left-0 right-0 z-50 mt-1 origin-top ou-animate-menu-in"
          >
            <div
              className="bg-white rounded-lg shadow-lg px-3 py-3 space-y-1 border border-gray-200 overflow-y-auto overscroll-contain"
              // The open menu alone, inside the bar's one landmark.
              data-testid="mobile-nav-menu"
              style={
                mobileMenuMaxHeight
                  ? { maxHeight: `${mobileMenuMaxHeight}px` }
                  : undefined
              }
            >
              <NavBarMobileMenu
                items={props.items}
                moreMenuItems={props.moreMenuItems || []}
                categoriesOpenByDefault={props.moreMenuCategoriesOpenByDefault}
                rightElement={props.rightElement}
                recentLabel={props.moreMenuRecentLabel}
                isRecentLabelTranslated={props.isMoreMenuRecentLabelTranslated}
                topElement={props.mobileMenuTop?.(closeMobileMenu)}
                hiddenItems={props.moreMenuHiddenItems}
                hiddenTitle={props.moreMenuHiddenTitle}
                pinnedItems={props.pinnedItems}
                pinnedLabel={props.pinnedLabel}
                onTogglePin={props.onTogglePin}
                canPinMore={props.canPinMore}
                onNavigate={closeMobileMenu}
              />
            </div>
          </div>
        )}
      </nav>
    );
  }

  /*
   * Desktop view. `max-md:hidden md:flex`, never `hidden md:flex`: the bare
   * `hidden` class is the one name a browser extension, a user stylesheet or
   * an injected Bootstrap 3 / HTML5 Boilerplate sheet declares as
   * `.hidden { display: none !important }`, and that rule beats `md:flex` at
   * every width. A customer lost the whole navigation bar — and with it every
   * product — to exactly that. The max-width form never carries the class.
   */
  const className: string =
    props.className ||
    "bg-white flex text-center items-center lg:py-2 max-md:hidden md:flex";

  // Find active item in more menu items (needed for breadcrumb)
  const activeMoreItem: MoreMenuItem | undefined = allMenuItems.find(
    (item: MoreMenuItem) => {
      return isMoreMenuItemActive(item);
    },
  );

  /*
   * Find Home item from navItems. Match by id so this keeps working when the
   * title is translated to a non-English language.
   */
  const homeItem: NavItem | undefined = props.items.find((item: NavItem) => {
    return item.id === HOME_NAV_BAR_ITEM_ID;
  });
  const otherNavItems: NavItem[] = props.items.filter((item: NavItem) => {
    return item.id !== HOME_NAV_BAR_ITEM_ID;
  });

  return (
    <nav
      className={props.rightElement ? `flex justify-between items-center` : ""}
      aria-label={mainMenuName}
    >
      <div data-testid="nav-children" className={`${className} min-w-0 flex-1`}>
        {/* Combined Home > Product breadcrumb */}
        <div className="flex items-center">
          {/* Home link */}
          {homeItem && (
            <NavBarItem
              key={homeItem.id}
              id={homeItem.id}
              title={homeItem.title}
              isTitleTranslated={homeItem.isTitleTranslated}
              icon={homeItem.icon}
              activeRoute={homeItem.activeRoute}
              route={homeItem.route}
              exact={true}
            />
          )}

          {/* Separator and active product */}
          {activeMoreItem && (
            <>
              <span
                aria-hidden="true"
                className="mx-1.5 h-4 w-px bg-gray-200"
              />
              <button
                type="button"
                onClick={openMoreMenu}
                className="group rounded-md border border-indigo-200 bg-indigo-50 py-1.5 px-3 text-indigo-700 hover:bg-indigo-100 inline-flex items-center text-sm font-medium transition-colors cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
              >
                <Icon
                  icon={activeMoreItem.icon}
                  className="mr-1.5 h-4 w-4 text-indigo-600 transition-colors duration-150 ease-out"
                  thick={ThickProp.Thick}
                />
                {/*
                 * In the reader's words, as Home beside it and the menu it
                 * opens already are: the Admin Dashboard hands its sections
                 * over in English, and its page's own section ("Projects")
                 * was the one English word in its header in every language.
                 * The Dashboard's are in them already, and drawn as given:
                 * looked up again, its Network ("Red") read "Rojo" (#7790).
                 */}
                <span>
                  {activeMoreItem.isTitleTranslated
                    ? activeMoreItem.title
                    : translateString(activeMoreItem.title) ??
                      activeMoreItem.title}
                </span>
                <Icon
                  icon={IconProp.ChevronDown}
                  className={`ml-1.5 h-3 w-3 text-indigo-500 transition-transform duration-150 ease-out motion-reduce:transition-none ${
                    isMoreMenuVisible ? "rotate-180" : ""
                  }`}
                />
              </button>
            </>
          )}

          {/* Show Products button when no product is selected */}
          {!activeMoreItem &&
            props.moreMenuItems &&
            props.moreMenuItems.length > 0 && (
              <>
                <span
                  aria-hidden="true"
                  className="mx-1.5 h-4 w-px bg-gray-200"
                />
                <button
                  type="button"
                  onClick={openMoreMenu}
                  className="group rounded-md border border-gray-200 bg-gray-50 py-1.5 px-3 text-gray-700 hover:border-gray-300 hover:bg-gray-100 hover:text-gray-900 inline-flex items-center text-sm font-medium transition-colors cursor-pointer focus:outline-none focus-visible:ring-2 focus-visible:ring-indigo-500"
                >
                  <Icon
                    icon={IconProp.Squares}
                    className="mr-1.5 h-4 w-4 text-gray-500 transition-colors duration-150 ease-out group-hover:text-indigo-600"
                    thick={ThickProp.Thick}
                  />
                  {/*
                   * Callers pass a plain English literal here (or nothing, and
                   * take the default) — run it through the same flat-key lookup
                   * the side menu uses so the button is localised like every
                   * other label in the nav.
                   */}
                  <span>
                    {translateString(props.moreMenuTitle || "Products")}
                  </span>
                  <Icon
                    icon={IconProp.ChevronDown}
                    className={`ml-1.5 h-3 w-3 text-gray-500 transition-transform duration-150 ease-out motion-reduce:transition-none ${
                      isMoreMenuVisible ? "rotate-180" : ""
                    }`}
                  />
                </button>
              </>
            )}
        </div>

        {/*
         * The products this person pinned (#6814), beside Home and
         * Products: each one's name from xl up, its icon alone below, where
         * five names would not fit beside the breadcrumb.
         */}
        {props.pinnedItems && props.pinnedItems.length > 0 && (
          <div
            data-testid="navbar-pinned"
            role="group"
            aria-label={translateString(props.pinnedLabel || "Pinned")}
            className="ml-2 flex min-w-0 items-center gap-0.5 border-l border-gray-200 pl-2"
          >
            {props.pinnedItems.map((item: MoreMenuItem) => {
              return (
                <NavBarItem
                  key={item.key || item.route.toString()}
                  id={getPinnedItemId(item)}
                  title={item.title}
                  isTitleTranslated={item.isTitleTranslated}
                  icon={item.icon}
                  route={item.route}
                  isActive={isMoreMenuItemActive(item)}
                  labelClassName="max-xl:sr-only max-w-[10rem] truncate"
                  iconClassName="h-4 w-4 flex-shrink-0 xl:mr-1.5"
                  tooltip={item.title}
                  isTooltipTranslated={item.isTitleTranslated}
                  dataTestId={NAVBAR_PINNED_ITEM_TEST_ID}
                />
              );
            })}
          </div>
        )}

        {/* Other nav items */}
        {otherNavItems.map((item: NavItem) => {
          return (
            <NavBarItem
              key={item.id}
              id={item.id}
              title={item.title}
              isTitleTranslated={item.isTitleTranslated}
              icon={item.icon}
              activeRoute={item.activeRoute}
              route={item.route}
              exact={item.exact ?? false}
            />
          );
        })}

        {/* Whose page it is, once the page's title has scrolled away. */}
        <NavBarRecordName />
      </div>

      {props.rightElement && (
        <div className={className}>
          <NavBarItem
            title={props.rightElement.title}
            isTitleTranslated={props.rightElement.isTitleTranslated}
            icon={props.rightElement.icon}
            route={props.rightElement.route}
            activeRoute={props.rightElement.activeRoute}
            exact={props.rightElement.exact ?? false}
          />
        </div>
      )}

      {/*
       * Render the full-screen products modal in a portal on document.body so it
       * is not a flex child of this `justify-between` nav. Otherwise it counts as
       * a third flex item and shifts the right-side user/settings menu toward the
       * middle whenever the modal opens. The modal is `fixed inset-0`, so its
       * visual position is identical when portaled.
       */}
      {isMoreMenuVisible &&
        props.moreMenuItems &&
        props.moreMenuItems.length > 0 &&
        typeof document !== "undefined" &&
        createPortal(
          <NavBarMenuModal
            items={props.moreMenuItems}
            hiddenItems={props.moreMenuHiddenItems}
            hiddenTitle={props.moreMenuHiddenTitle}
            hiddenFooter={props.moreMenuHiddenFooter}
            pinnedItems={props.pinnedItems}
            onTogglePin={props.onTogglePin}
            canPinMore={props.canPinMore}
            categoriesOpenByDefault={props.moreMenuCategoriesOpenByDefault}
            footer={props.moreMenuFooter}
            isFooterTranslated={props.isMoreMenuFooterTranslated}
            searchPlaceholder={props.moreMenuSearchPlaceholder}
            searchLabel={props.moreMenuSearchLabel}
            isSearchPlaceholderTranslated={
              props.isMoreMenuSearchPlaceholderTranslated
            }
            noResultsText={props.moreMenuNoResultsText}
            isNoResultsTextTranslated={props.isMoreMenuNoResultsTextTranslated}
            noResultsAction={props.moreMenuNoResultsAction}
            searchFooterAction={props.moreMenuSearchFooterAction}
            showCommandKShortcutHint={!props.disableCommandKShortcut}
            keyboardHint={props.moreMenuKeyboardHint}
            isKeyboardHintTranslated={props.isMoreMenuKeyboardHintTranslated}
            recentLabel={props.moreMenuRecentLabel}
            isRecentLabelTranslated={props.isMoreMenuRecentLabelTranslated}
            onClose={closeMoreMenu}
          />,
          document.body,
        )}
    </nav>
  );
};

export default Navbar;
